package org.anchor.sdk

import java.io.FileInputStream
import java.security.MessageDigest
import java.security.cert.CertificateFactory
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay

/**
 * The byte-oriented QUIC boundary used by the generated protocol layer.
 *
 * A connection is not usable until [QuicEvent.Connected] is reported.
 * Implementations must use [AnchorProtocol.ALPN] and reject an unpinned peer
 * before emitting that state.
 */
interface QuicTransport : AutoCloseable {
    /** Closes and tells the peer. [close] says nothing, so the peer waits for its timeout. */
    fun closeAndNotify() = close()

    fun connect(request: QuicConnectRequest)

    /** The certificate the peer proved it has the key for. Null until connected. */
    fun peerCertificateDer(): ByteArray? = null

    fun openBidirectionalStream(): Long

    /** Opens a stream for a file. Everything else is sent ahead of it. */
    fun openFileStream(): Long = openBidirectionalStream()

    fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean = false)

    /** Suspends while too much is waiting to be sent. Returns when the stream is gone, so the next send fails. */
    suspend fun awaitSendRoom(streamId: Long) = Unit

    /**
     * Waits until everything sent on a finished file stream has reached the peer, and throws if it never will.
     * The peer may still fail to check or save it.
     */
    suspend fun awaitAcknowledged(streamId: Long) = Unit

    /** Drops what's waiting on a stream and tells the peer it won't be finished. */
    fun abortStream(streamId: Long) = Unit

    fun sendDatagram(bytes: ByteArray)
    fun poll(): List<QuicEvent>

    /**
     * Suspends until [poll] may have something new. It can return early, and
     * only one caller may wait at a time. The default checks every millisecond.
     */
    suspend fun awaitEvents() = delay(1)

    /**
     * Return native ingress-queue counters without consuming any events.
     * Implementations without a native queue may return [QuicTransportMetrics.ZERO].
     */
    fun metrics(): QuicTransportMetrics = QuicTransportMetrics.ZERO
}

/** Symmetric inbound QUIC listener boundary for peer-to-peer connections. */
data class QuicListenRequest(
    val bindHost: String = "0.0.0.0",
    val port: Int = 5027,
    val localIdentity: QuicClientIdentity,
) {
    init {
        require(bindHost.isNotBlank()) { "bindHost must not be blank" }
        require(port in 0..65535) { "port must be in 0..65535" }
    }
}

/** An accepted inbound QUIC connection with its transport-verified leaf certificate DER. */
data class AcceptedQuicConnection(
    val transport: QuicTransport,
    val peerCertificateDer: ByteArray,
    val controlStreamId: Long,
)

interface QuicListener : AutoCloseable {
    fun listen(request: QuicListenRequest)
    fun localPort(): Int
    fun accept(): AcceptedQuicConnection?

    /** Suspends until [accept] may have a connection. It can return early. */
    suspend fun awaitConnection() = delay(50)
}

data class QuicConnectRequest(
    val host: String,
    val port: Int,
    /** DNS name carried by the peer certificate; it need not be the endpoint's IP address. */
    val serverName: String,
    /** SHA-256 of the certificate DER agreed during pairing. */
    val expectedCertificateFingerprint: ByteArray,
    val localIdentity: QuicClientIdentity,
    /** PEM encoding of the exact self-signed peer certificate accepted at pairing. */
    val trustedPeerCertificatePemPath: String,
    /**
     * A one-shot enrollment connection to an address the user supplied. This
     * is never valid for a normal Anchor session: callers must use only the
     * pairing-only API and persist the returned pin before reconnecting.
     */
    val pairingBootstrap: Boolean = false,
    /** Network interface to connect through, or 0 to let the system choose. */
    val interfaceIndex: Int = 0,
) {
    init {
        require(host.isNotBlank()) { "host must not be blank" }
        require(port in 1..65535) { "port must be in 1..65535" }
        require(serverName.isNotBlank()) { "serverName must not be blank" }
        if (pairingBootstrap) {
            require(expectedCertificateFingerprint.isEmpty()) {
                "a pairing bootstrap must not carry a pre-existing peer pin"
            }
            require(trustedPeerCertificatePemPath.isEmpty()) {
                "a pairing bootstrap must not carry a peer trust-store path"
            }
        } else {
            require(expectedCertificateFingerprint.size == 32) {
                "expectedCertificateFingerprint must be a SHA-256 digest"
            }
            require(trustedPeerCertificatePemPath.isNotBlank()) {
                "trustedPeerCertificatePemPath must not be blank"
            }
        }
    }
}

/**
 * File references are app-private Android storage paths. The host application
 * creates and protects the key material; the SDK only gives MsQuic the exact
 * files needed for the mutually authenticated TLS handshake.
 */
data class QuicClientIdentity(
    val certificatePemPath: String,
    val privateKeyPemPath: String,
) {
    init {
        require(certificatePemPath.isNotBlank()) { "certificatePemPath must not be blank" }
        require(privateKeyPemPath.isNotBlank()) { "privateKeyPemPath must not be blank" }
    }
}

sealed interface QuicEvent {
    data object Connected : QuicEvent
    data class StreamData(val streamId: Long, val bytes: ByteArray, val finished: Boolean) : QuicEvent
    data class Datagram(val bytes: ByteArray) : QuicEvent
    data class Closed(val code: Long, val reason: String) : QuicEvent
    data class Failed(val reason: String) : QuicEvent
}

/** Senders waiting until there is room to send more. */
internal class SendRoom {
    private val waiting = ConcurrentHashMap.newKeySet<CompletableDeferred<Unit>>()

    /** Waits until [hasRoom]. It must be followed by a [wake] whenever it returned false and that may have changed. */
    suspend fun await(hasRoom: () -> Boolean) {
        while (true) {
            // Added before asking, so a wake in between isn't missed.
            val waiter = CompletableDeferred<Unit>().also(waiting::add)
            try {
                if (hasRoom()) return
                waiter.await()
            } finally {
                waiting.remove(waiter)
            }
        }
    }

    fun wake() = waiting.forEach { it.complete(Unit) }
}

/**
 * Android's native MsQuic adapter. The library is loaded lazily so protocol and
 * pairing-only consumers do not require native code at class-load time.
 */
class MsQuicTransport : QuicTransport {
    private var handle = 0L
    private val sendRoom = SendRoom()
    /** Whether the peer got all of each file stream. */
    private val acknowledged = ConcurrentHashMap<Long, CompletableDeferred<Boolean>>()
    /** MsQuic is thread-safe, but keeping JNI calls serialized gives every
     * platform adapter the same ordering guarantees for a stream's writes. */
    private val nativeLock = Any()
    private val wakeups = Channel<Unit>(Channel.CONFLATED)

    internal constructor(acceptedHandle: Long) {
        require(acceptedHandle != 0L) { "acceptedHandle must not be zero" }
        loaded = true
        handle = acceptedHandle
        nativeSetWaker(acceptedHandle)
    }

    constructor()

    override fun connect(request: QuicConnectRequest) {
        synchronized(nativeLock) {
            ensureLoaded()
            check(handle == 0L) { "transport is already connected or connecting" }
            if (!request.pairingBootstrap) verifyPeerCertificatePin(request)
            handle = nativeCreate(
                request.host,
                request.port,
                request.serverName,
                request.expectedCertificateFingerprint,
                request.localIdentity.certificatePemPath,
                request.localIdentity.privateKeyPemPath,
                request.trustedPeerCertificatePemPath,
                request.pairingBootstrap,
                request.interfaceIndex,
            )
            check(handle != 0L) { "MsQuic could not create a connection" }
            nativeSetWaker(handle)
        }
    }

    override fun peerCertificateDer(): ByteArray? = synchronized(nativeLock) {
        nativePeerCertificate(requireHandle())
    }

    override fun openBidirectionalStream(): Long = synchronized(nativeLock) {
        nativeOpenBidirectionalStream(requireHandle(), false)
    }

    override fun openFileStream(): Long = synchronized(nativeLock) {
        nativeOpenBidirectionalStream(requireHandle(), true).also { acknowledged[it] = CompletableDeferred() }
    }

    override suspend fun awaitAcknowledged(streamId: Long) {
        val all = try {
            acknowledged[streamId]?.await()
        } finally {
            acknowledged.remove(streamId)
        }
        check(all == true) { "the connection closed before everything was sent" }
    }

    override suspend fun awaitSendRoom(streamId: Long) = sendRoom.await {
        synchronized(nativeLock) { nativeHasSendRoom(requireHandle(), streamId) }
    }

    override fun abortStream(streamId: Long) {
        acknowledged.remove(streamId)
        synchronized(nativeLock) { if (handle != 0L) nativeAbortStream(handle, streamId) }
    }

    override fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean) {
        require(bytes.isNotEmpty() || finish) { "an empty non-final stream write is meaningless" }
        synchronized(nativeLock) {
            nativeSendStream(requireHandle(), streamId, bytes, finish)
        }
    }

    override fun sendDatagram(bytes: ByteArray) {
        require(bytes.isNotEmpty()) { "datagrams must not be empty" }
        synchronized(nativeLock) {
            nativeSendDatagram(requireHandle(), bytes)
        }
    }

    override fun poll(): List<QuicEvent> = synchronized(nativeLock) {
        nativePoll(requireHandle())
    }

    override suspend fun awaitEvents() = wakeups.receive()

    /** Called by JNI on one of MsQuic's threads, so it must not block. */
    @Suppress("unused")
    private fun onNativeEvents() {
        wakeups.trySend(Unit)
    }

    /** Called by JNI on one of MsQuic's threads, so it must not block. */
    @Suppress("unused")
    private fun onSendRoom() = sendRoom.wake()

    /** Called by JNI on one of MsQuic's threads, so it must not block. The first call for a stream counts. */
    @Suppress("unused")
    private fun onStreamSent(streamId: Long, all: Boolean) {
        acknowledged[streamId]?.complete(all)
    }

    override fun metrics(): QuicTransportMetrics = synchronized(nativeLock) {
        // Existing installed APKs can contain a JNI library from before
        // `nativeMetrics` was added. Telemetry must not make an otherwise
        // compatible session fail; a rebuilt bridge supplies real values.
        try {
            val values = nativeMetrics(requireHandle())
            check(values.size == METRICS_FIELD_COUNT) { "invalid native metrics snapshot" }
            QuicTransportMetrics(
                queuedEvents = values[0],
                queuedBytes = values[1],
                queueHighWaterEvents = values[2],
                queueHighWaterBytes = values[3],
                enqueuedEvents = values[4],
                enqueuedBytes = values[5],
                dequeuedEvents = values[6],
                dequeuedBytes = values[7],
                pollCalls = values[8],
                polledEvents = values[9],
                polledBytes = values[10],
                available = true,
            )
        } catch (_: UnsatisfiedLinkError) {
            QuicTransportMetrics.ZERO
        }
    }

    override fun close() = close(notify = false)

    override fun closeAndNotify() = close(notify = true)

    private fun close(notify: Boolean) {
        synchronized(nativeLock) {
            if (handle != 0L) nativeClose(handle, notify)
            handle = 0L
            acknowledged.values.forEach { it.complete(false) }
        }
        sendRoom.wake()
    }

    private fun requireHandle(): Long = checkNotNull(handle.takeIf { it != 0L }) { "transport is not connected" }

    private fun verifyPeerCertificatePin(request: QuicConnectRequest) {
        val certificate = FileInputStream(request.trustedPeerCertificatePemPath).use {
            CertificateFactory.getInstance("X.509").generateCertificate(it)
        }
        val actualFingerprint = MessageDigest.getInstance("SHA-256").digest(certificate.encoded)
        require(actualFingerprint.contentEquals(request.expectedCertificateFingerprint)) {
            "trusted peer certificate does not match the pairing pin"
        }
    }

    private fun ensureLoaded() {
        if (!loaded) {
            synchronized(MsQuicTransport::class.java) {
                if (!loaded) {
                    MsQuicRuntime.libraryVersion()
                    loaded = true
                }
            }
        }
    }

    private external fun nativeCreate(
        host: String,
        port: Int,
        serverName: String,
        expectedCertificateFingerprint: ByteArray,
        certificatePemPath: String,
        privateKeyPemPath: String,
        trustedPeerCertificatePemPath: String,
        pairingBootstrap: Boolean,
        interfaceIndex: Int,
    ): Long
    private external fun nativePeerCertificate(handle: Long): ByteArray?
    private external fun nativeOpenBidirectionalStream(handle: Long, file: Boolean): Long
    private external fun nativeHasSendRoom(handle: Long, streamId: Long): Boolean
    private external fun nativeAbortStream(handle: Long, streamId: Long)
    private external fun nativeSendStream(handle: Long, streamId: Long, bytes: ByteArray, finish: Boolean)
    private external fun nativeSendDatagram(handle: Long, bytes: ByteArray)
    private external fun nativeSetWaker(handle: Long)
    private external fun nativePoll(handle: Long): List<QuicEvent>
    private external fun nativeMetrics(handle: Long): LongArray
    private external fun nativeClose(handle: Long, notify: Boolean)

    private companion object {
        const val METRICS_FIELD_COUNT = 11
        @Volatile private var loaded = false
    }
}

/**
 * Android's native MsQuic server listener for symmetric peer-to-peer
 * connections (e.g. desktop dialing phone on UDP 5027).
 */
class MsQuicListener : QuicListener {
    private var handle = 0L
    private val nativeLock = Any()
    private val wakeups = Channel<Unit>(Channel.CONFLATED)

    override suspend fun awaitConnection() = wakeups.receive()

    /** Called by JNI on one of MsQuic's threads, so it must not block. */
    @Suppress("unused")
    private fun onNativeEvents() {
        wakeups.trySend(Unit)
    }

    override fun listen(request: QuicListenRequest) {
        synchronized(nativeLock) {
            ensureLoaded()
            check(handle == 0L) { "listener is already started" }
            handle = nativeCreate(
                request.bindHost,
                request.port,
                request.localIdentity.certificatePemPath,
                request.localIdentity.privateKeyPemPath,
            )
            check(handle != 0L) { "MsQuic could not start a listener on ${request.bindHost}:${request.port}" }
            nativeSetWaker(handle)
        }
    }

    override fun localPort(): Int = synchronized(nativeLock) {
        nativeLocalPort(requireHandle())
    }

    override fun accept(): AcceptedQuicConnection? = synchronized(nativeLock) {
        val current = handle
        if (current == 0L) return null
        val accepted = nativePollAccepted(current) ?: return null
        AcceptedQuicConnection(
            transport = MsQuicTransport(accepted.handle),
            peerCertificateDer = accepted.peerCertificateDer,
            controlStreamId = accepted.controlStreamId,
        )
    }

    override fun close() {
        synchronized(nativeLock) {
            if (handle != 0L) nativeClose(handle)
            handle = 0L
        }
    }

    private fun requireHandle(): Long = checkNotNull(handle.takeIf { it != 0L }) { "listener is not started" }

    private fun ensureLoaded() {
        if (!loaded) {
            synchronized(MsQuicListener::class.java) {
                if (!loaded) {
                    MsQuicRuntime.libraryVersion()
                    loaded = true
                }
            }
        }
    }

    /** Constructed from JNI in `MsQuicListener_nativePollAccepted`. */
    class NativeAccepted(
        val handle: Long,
        val peerCertificateDer: ByteArray,
        val controlStreamId: Long,
    )

    private external fun nativeCreate(
        bindHost: String,
        port: Int,
        certificatePemPath: String,
        privateKeyPemPath: String,
    ): Long
    private external fun nativeLocalPort(handle: Long): Int
    private external fun nativeSetWaker(handle: Long)
    private external fun nativePollAccepted(handle: Long): NativeAccepted?
    private external fun nativeClose(handle: Long)

    private companion object {
        @Volatile private var loaded = false
    }
}
