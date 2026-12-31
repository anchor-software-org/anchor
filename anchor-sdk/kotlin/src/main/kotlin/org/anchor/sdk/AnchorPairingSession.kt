package org.anchor.sdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.anchor.sdk.v2.ControlEnvelope
import java.security.MessageDigest

/** The only operations available during a pairing-only QUIC connection. */
sealed interface PairingResolution {
    /** The approval was for this request, and [certificateDer] is the one the connection was made with. */
    data class Approved(val certificateDer: ByteArray) : PairingResolution
    data object Rejected : PairingResolution
}

/**
 * A constrained QUIC control stream used before a peer is trusted. It has no
 * capability, datagram, or content-stream surface by construction.
 */
class AnchorPairingSession private constructor(
    private val transport: QuicTransport,
    private val streamId: Long,
    private val framer: ControlFramer,
    private val transcriptHash: ByteArray,
    /** The certificate of the device being paired with. It isn't trusted yet. */
    val peerCertificateDer: ByteArray,
) : AutoCloseable {
    /** The number to show to the user. The other device shows the same one. */
    fun number(localCertificateFingerprint: ByteArray): String = AnchorProtocol.pairingNumber(
        localCertificateFingerprint,
        MessageDigest.getInstance("SHA-256").digest(peerCertificateDer),
    )

    suspend fun awaitResolution(timeoutMs: Long = 60_000): PairingResolution = withContext(Dispatchers.IO) {
        val deadline = System.nanoTime() + timeoutMs * 1_000_000
        while (System.nanoTime() < deadline) {
            framer.next()?.let { return@withContext decodeResolution(it) }
            for (event in transport.poll()) {
                when (event) {
                    is QuicEvent.StreamData -> if (event.streamId == streamId) framer.feed(event.bytes)
                    is QuicEvent.Failed -> throw AnchorSessionException(event.reason)
                    is QuicEvent.Closed -> throw AnchorSessionException("pairing connection closed: ${event.reason}")
                    else -> Unit
                }
            }
            framer.next()?.let { return@withContext decodeResolution(it) }
            transport.awaitEventsUntil(deadline)
        }
        throw AnchorSessionException("pairing approval timed out")
    }

    /** Tells the other device, so that it stops asking its user. */
    override fun close() = transport.closeAndNotify()

    private fun decodeResolution(envelope: ControlEnvelope): PairingResolution = when (envelope.bodyCase) {
        ControlEnvelope.BodyCase.PAIRING_APPROVE -> {
            val approval = envelope.pairingApprove
            if (!approval.transcriptHash.toByteArray().contentEquals(transcriptHash)) {
                throw AnchorSessionException("pairing approval was not for this request")
            }
            if (!approval.approverCertificateDer.toByteArray().contentEquals(peerCertificateDer)) {
                throw AnchorSessionException("pairing approval came from a different device")
            }
            PairingResolution.Approved(peerCertificateDer)
        }
        ControlEnvelope.BodyCase.PAIRING_REJECT -> PairingResolution.Rejected
        else -> throw AnchorSessionException("pairing connection received a non-pairing record")
    }

    companion object {
        suspend fun connect(
            transport: QuicTransport,
            request: QuicConnectRequest,
            hello: PairingHello,
            timeoutMs: Long = 5_000,
        ): AnchorPairingSession = withContext(Dispatchers.IO) {
            require(hello.nodeId.size == 32) { "PairingHello node_id must be 32 bytes" }
            require(hello.displayName.isNotBlank()) { "PairingHello needs display metadata" }
            require(hello.transcriptHash.size == 32) { "PairingHello transcript hash must be 32 bytes" }
            require(request.pairingBootstrap) { "pairing requires an unpinned bootstrap request" }
            transport.connect(request)
            val deadline = System.nanoTime() + timeoutMs * 1_000_000
            var connected = false
            while (System.nanoTime() < deadline && !connected) {
                for (event in transport.poll()) {
                    when (event) {
                        QuicEvent.Connected -> connected = true
                        is QuicEvent.Failed -> throw AnchorSessionException(event.reason)
                        is QuicEvent.Closed -> throw AnchorSessionException("pairing connection closed: ${event.reason}")
                        else -> Unit
                    }
                }
                if (!connected) transport.awaitEventsUntil(deadline)
            }
            if (!connected) throw AnchorSessionException("QUIC connection timed out")
            val peerCertificate = transport.peerCertificateDer()
                ?: throw AnchorSessionException("the other device sent no certificate")
            val streamId = transport.openBidirectionalStream()
            val envelope = ControlEnvelope.newBuilder().setPairingHello(AnchorProtocol.run { hello.toWire() }).build()
            transport.sendStream(streamId, ControlFraming.encode(envelope, first = true))
            AnchorPairingSession(transport, streamId, ControlFramer(), hello.transcriptHash, peerCertificate)
        }
    }
}
