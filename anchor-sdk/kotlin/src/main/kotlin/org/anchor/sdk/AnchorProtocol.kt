package org.anchor.sdk

import com.google.protobuf.ByteString
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.StreamHeader
import java.security.MessageDigest
import java.security.SecureRandom

/** Application-facing invitation data. The generated protobuf stays inside the SDK. */
data class PairingInvitation(
    val invitationId: ByteArray,
    val endpoint: String,
    val inviterNodeId: ByteArray,
    val inviterCertificateFingerprint: ByteArray,
    val expiresAtUnixMs: Long,
    val pairingNonce: ByteArray,
    val inviterCertificateDer: ByteArray,
)

/** Application-facing pairing hello data. The generated protobuf stays inside the SDK. */
data class PairingHello(
    val invitationId: ByteArray = ByteArray(0),
    val nodeId: ByteArray,
    val displayName: String,
    val deviceKindValue: Int,
    val transcriptHash: ByteArray,
)

/** Native Kotlin protocol helpers for Anchor v2 (`anchor/2`). */
object AnchorProtocol {
    const val ALPN = "anchor/2"
    const val SDK_VERSION = "2.0.0"
    const val PROTOCOL_MAJOR = 2
    const val PROTOCOL_MINOR = 0
    const val MAX_STREAM_HEADER_BYTES = 4096
    private const val NODE_ID_BYTES = 32
    private const val INVITATION_ID_BYTES = 16
    private const val SHA256_BYTES = 32

    /** Creates a v2 nearby-pairing invitation from discovery identity material. */
    fun createPairingInvitation(
        endpoint: String,
        inviterNodeId: ByteArray,
        inviterCertificateDer: ByteArray,
        expiresAtUnixMs: Long,
        random: SecureRandom = SecureRandom(),
    ): PairingInvitation {
        require(inviterNodeId.size == NODE_ID_BYTES) { "inviterNodeId must be 32 bytes" }
        val invitationId = ByteArray(INVITATION_ID_BYTES).also(random::nextBytes)
        val pairingNonce = ByteArray(SHA256_BYTES).also(random::nextBytes)
        return PairingInvitation(
            invitationId = invitationId,
            endpoint = endpoint,
            inviterNodeId = inviterNodeId.copyOf(),
            inviterCertificateFingerprint = sha256(inviterCertificateDer),
            expiresAtUnixMs = expiresAtUnixMs,
            pairingNonce = pairingNonce,
            inviterCertificateDer = inviterCertificateDer.copyOf(),
        )
    }

    fun validatePairingInvitation(invitation: PairingInvitation, nowUnixMs: Long): ProtocolValidation {
        validateLength("invitation_id", invitation.invitationId.size, INVITATION_ID_BYTES)?.let { return it }
        if (invitation.endpoint.isBlank()) return ProtocolValidation.EmptyEndpoint
        validateLength("inviter_node_id", invitation.inviterNodeId.size, NODE_ID_BYTES)?.let { return it }
        validateLength("inviter_certificate_fingerprint", invitation.inviterCertificateFingerprint.size, SHA256_BYTES)?.let { return it }
        if (invitation.inviterCertificateDer.isEmpty() || invitation.inviterCertificateDer.size > 4096) {
            return ProtocolValidation.InvalidLength("inviter_certificate_der", 4096, invitation.inviterCertificateDer.size)
        }
        if (!sha256(invitation.inviterCertificateDer).contentEquals(invitation.inviterCertificateFingerprint)) {
            return ProtocolValidation.CertificateFingerprintMismatch
        }
        validateLength("pairing_nonce", invitation.pairingNonce.size, SHA256_BYTES)?.let { return it }
        if (invitation.expiresAtUnixMs <= nowUnixMs) return ProtocolValidation.InvitationExpired
        return ProtocolValidation.Valid
    }

    /**
     * The number both devices show while pairing, so the user can see that each has the other's certificate.
     * Every SDK must work it out the same way.
     */
    fun pairingNumber(askingFingerprint: ByteArray, askedFingerprint: ByteArray): String {
        require(askingFingerprint.size == SHA256_BYTES && askedFingerprint.size == SHA256_BYTES) {
            "certificate fingerprint must be 32 bytes"
        }
        val digest = sha256("anchor/pairing-number/v1".toByteArray(Charsets.UTF_8) + askingFingerprint + askedFingerprint)
        val start = java.nio.ByteBuffer.wrap(digest).int.toLong() and 0xffffffffL
        return "%06d".format(java.util.Locale.ROOT, start % 1_000_000)
    }

    /** Binds a nearby invitation to the local client certificate pin. */
    fun pairingTranscriptHash(invitation: PairingInvitation, localCertificateFingerprint: ByteArray): ByteArray {
        require(localCertificateFingerprint.size == SHA256_BYTES) { "certificate fingerprint must be 32 bytes" }
        return sha256(invitation.toWire().toByteArray() + localCertificateFingerprint)
    }

    /** Binds a direct-address pairing request to its target and local client pin. */
    fun directPairingTranscriptHash(host: String, nonce: ByteArray, localCertificateFingerprint: ByteArray): ByteArray {
        require(localCertificateFingerprint.size == SHA256_BYTES) { "certificate fingerprint must be 32 bytes" }
        return sha256(
            "anchor/direct-pairing/v2".toByteArray(Charsets.UTF_8) +
                host.toByteArray(Charsets.UTF_8) + nonce + localCertificateFingerprint,
        )
    }

    internal fun validateControlEnvelope(envelope: ControlEnvelope): ProtocolValidation {
        if (envelope.requestId != 0L && envelope.responseTo != 0L) return ProtocolValidation.AmbiguousCorrelation
        if (envelope.bodyCase == ControlEnvelope.BodyCase.BODY_NOT_SET) return ProtocolValidation.MissingBody
        return ProtocolValidation.Valid
    }

    private fun validateLength(field: String, actual: Int, expected: Int): ProtocolValidation.InvalidLength? =
        if (actual == expected) null else ProtocolValidation.InvalidLength(field, expected, actual)

    internal fun PairingInvitation.toWire(): org.anchor.sdk.v2.PairingInvitation =
        org.anchor.sdk.v2.PairingInvitation.newBuilder()
            .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(PROTOCOL_MAJOR).setMinor(PROTOCOL_MINOR))
            .setInvitationId(ByteString.copyFrom(invitationId))
            .setEndpoint(endpoint)
            .setInviterNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(inviterNodeId)))
            .setInviterCertificateFingerprint(ByteString.copyFrom(inviterCertificateFingerprint))
            .setExpiresAtUnixMs(expiresAtUnixMs)
            .setPairingNonce(ByteString.copyFrom(pairingNonce))
            .setInviterCertificateDer(ByteString.copyFrom(inviterCertificateDer))
            .build()

    internal fun PairingHello.toWire(): org.anchor.sdk.v2.PairingHello =
        org.anchor.sdk.v2.PairingHello.newBuilder()
            .setInvitationId(ByteString.copyFrom(invitationId))
            .setNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(nodeId)))
            .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName(displayName).setDeviceKindValue(deviceKindValue))
            .setTranscriptHash(ByteString.copyFrom(transcriptHash))
            .build()

    private fun sha256(value: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(value)
}

/** Encodes and decodes in-band `StreamHeader` prefixes on v2 data streams. */
object StreamHeaderFraming {
    fun encode(capabilitySessionId: Long, payloadTypeUrl: String): ByteArray {
        require(capabilitySessionId != 0L) { "capabilitySessionId must be non-zero" }
        require(payloadTypeUrl.isNotBlank()) { "payloadTypeUrl must not be blank" }
        val payload = StreamHeader.newBuilder()
            .setCapabilitySessionId(capabilitySessionId)
            .setPayloadTypeUrl(payloadTypeUrl)
            .build()
            .toByteArray()
        require(payload.size <= AnchorProtocol.MAX_STREAM_HEADER_BYTES) { "stream header exceeds limit" }
        return encodeVarint(payload.size) + payload
    }

    /** Returns `(StreamHeader, bytesConsumed)` or `null` if more bytes are needed. */
    fun decode(input: ByteArray): Pair<StreamHeader, Int>? {
        var value = 0L
        var lengthBytes = 0
        for (index in 0 until minOf(10, input.size)) {
            val b = input[index].toInt() and 0xff
            lengthBytes++
            if (index == 9 && b > 1) throw AnchorSessionException("stream header length overflow")
            value = value or ((b and 0x7f).toLong() shl (index * 7))
            if (b and 0x80 == 0) {
                if (value > AnchorProtocol.MAX_STREAM_HEADER_BYTES.toLong()) {
                    throw AnchorSessionException("stream header exceeds limit")
                }
                val len = value.toInt()
                val end = lengthBytes + len
                if (input.size < end) return null
                val header = StreamHeader.parseFrom(input.copyOfRange(lengthBytes, end))
                if (header.capabilitySessionId == 0L || header.payloadTypeUrl.isBlank()) {
                    throw AnchorSessionException("malformed stream header")
                }
                return header to end
            }
        }
        if (input.size >= 10) throw AnchorSessionException("stream header length overflow")
        return null
    }

    private fun encodeVarint(input: Int): ByteArray {
        var value = input
        val out = ArrayList<Byte>()
        while (value >= 0x80) {
            out += ((value and 0x7f) or 0x80).toByte()
            value = value ushr 7
        }
        out += value.toByte()
        return out.toByteArray()
    }
}

sealed interface ProtocolValidation {
    data object Valid : ProtocolValidation
    data class UnsupportedMajor(val major: Int) : ProtocolValidation
    data class InvalidLength(val field: String, val expected: Int, val actual: Int) : ProtocolValidation
    data object EmptyEndpoint : ProtocolValidation
    data object InvitationExpired : ProtocolValidation
    data object CertificateFingerprintMismatch : ProtocolValidation
    data object AmbiguousCorrelation : ProtocolValidation
    data object MissingBody : ProtocolValidation
}
