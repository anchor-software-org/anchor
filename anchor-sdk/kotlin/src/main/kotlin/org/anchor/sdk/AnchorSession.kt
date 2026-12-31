package org.anchor.sdk

import com.google.protobuf.ByteString
import java.io.ByteArrayOutputStream
import java.util.ArrayDeque
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.CapabilityClose
import org.anchor.sdk.v2.CapabilityOpen
import org.anchor.sdk.v2.CapabilityOpened
import org.anchor.sdk.v2.CapabilityRecord
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.DatagramFlowClose
import org.anchor.sdk.v2.DatagramFlowOpen
import org.anchor.sdk.v2.DatagramFlowOpened
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.Ping
import org.anchor.sdk.v2.Pong
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.SessionHello
import org.anchor.sdk.v2.SessionReady

private const val PROTOCOL_MAJOR = AnchorProtocol.PROTOCOL_MAJOR
private const val PROTOCOL_MINOR = AnchorProtocol.PROTOCOL_MINOR
private const val NODE_ID_BYTES = 32
private const val MAX_CONTROL_RECORD_BYTES = 1024 * 1024
private const val MAX_QUEUED_DATAGRAMS = 8192
private val CONTROL_MAGIC = byteArrayOf('A'.code.toByte(), 'N'.code.toByte(), 'C'.code.toByte(), 'R'.code.toByte())

data class SessionIdentity(
    val nodeId: ByteArray,
    val displayName: String,
    val deviceKindValue: Int,
    val endpoints: List<EndpointAdvertisement>,
) {
    init {
        require(nodeId.size == NODE_ID_BYTES) { "nodeId must be exactly 32 bytes" }
        require(displayName.isNotBlank()) { "displayName must not be blank" }
    }

    internal fun hello(): SessionHello = SessionHello.newBuilder()
        .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(PROTOCOL_MAJOR).setMinor(PROTOCOL_MINOR))
        .setNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(nodeId)))
        .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName(displayName).setDeviceKindValue(deviceKindValue))
        .addAllEndpoints(endpoints)
        .build()
}

data class SessionPeer(
    val nodeId: ByteArray,
    val displayName: String,
    val deviceKindValue: Int,
    val endpoints: List<EndpointAdvertisement>,
) {
    /** Return the `(endpointId, CapabilityAdvertisement)` if this peer offers `(capabilityName, capabilityMajor)`. */
    fun findCapability(
        endpointId: String?,
        capabilityName: String,
        capabilityMajor: Int,
    ): Pair<String, CapabilityAdvertisement>? {
        for (endpoint in endpoints) {
            if (endpointId != null && endpoint.endpointId != endpointId) continue
            val cap = endpoint.capabilitiesList.firstOrNull {
                it.name == capabilityName && it.major == capabilityMajor
            }
            if (cap != null) return endpoint.endpointId to cap
        }
        return null
    }

    /** Return true if this peer advertises `(capabilityName, capabilityMajor)` on `endpointId` (or any endpoint when null). */
    fun advertises(
        endpointId: String?,
        capabilityName: String,
        capabilityMajor: Int,
    ): Boolean = findCapability(endpointId, capabilityName, capabilityMajor) != null
}

sealed interface AnchorSessionEvent {
    data class CapabilityOpenRequested(
        val requestId: Long,
        val capabilitySessionId: Long,
        val endpointId: String,
        val capabilityName: String,
        val capabilityMajor: Int,
    ) : AnchorSessionEvent
    data class CapabilityOpened(val responseTo: Long, val capabilitySessionId: Long) : AnchorSessionEvent
    data class CapabilityClosed(val capabilitySessionId: Long, val reasonValue: Int) : AnchorSessionEvent
    data class CapabilityRecord(val capabilitySessionId: Long, val typeUrl: String, val payload: ByteArray) : AnchorSessionEvent
    data class DatagramFlowOpenRequested(
        val requestId: Long,
        val capabilitySessionId: Long,
        val flowId: Long,
        val payloadTypeUrl: String,
    ) : AnchorSessionEvent
    data class DatagramFlowOpened(val responseTo: Long, val flowId: Long) : AnchorSessionEvent
    data class DatagramFlowClosed(val flowId: Long) : AnchorSessionEvent
    data class Ping(val nonce: Long) : AnchorSessionEvent
    data class Pong(val nonce: Long) : AnchorSessionEvent
    data class ProtocolError(val responseTo: Long, val codeValue: Int, val message: String) : AnchorSessionEvent
    data class SessionClosed(val reasonValue: Int) : AnchorSessionEvent
}

data class AcceptedAnchorStream(
    val capabilitySessionId: Long,
    val payloadTypeUrl: String,
    val stream: AnchorStream,
)

class AnchorSessionException(message: String) : Exception(message)

/** Symmetric Anchor v2 session supporting both outbound connect and inbound accept. */
class AnchorSession private constructor(
    internal val transport: QuicTransport,
    internal val controlStreamId: Long,
    private val localIdentity: SessionIdentity,
    val peer: SessionPeer,
    private val framer: ControlFramer,
    initialId: Long,
) : AutoCloseable {
    private val queuedEvents = ArrayDeque<AnchorSessionEvent>()
    private val pendingResponses = mutableMapOf<Long, CompletableDeferred<AnchorSessionEvent>>()
    private val queuedStreamData = mutableMapOf<Long, ArrayDeque<AnchorStreamData>>()
    private val inboundStreamBuffers = mutableMapOf<Long, ByteArrayOutputStream>()
    private val acceptedInboundStreams = ArrayDeque<AcceptedAnchorStream>()
    private val knownDataStreams = mutableSetOf<Long>()
    private val discardedStreams = mutableSetOf<Long>()
    private val queuedDatagrams = mutableMapOf<Long, ArrayDeque<ByteArray>>()
    private val datagramRoutes = mutableSetOf<Long>()
    private val queueLock = Any()
    private val eventQueueAccounting = QueueAccounting()
    private val streamQueueAccounting = QueueAccounting()
    private val datagramQueueAccounting = QueueAccounting()
    private var droppedDatagrams = 0L
    private val readers = mutableMapOf<ReaderKey, MutableList<CompletableDeferred<Unit>>>()
    private val receiver = CoroutineScope(Dispatchers.IO)
    private val sendMutex = Mutex()
    private var nextRequestId = initialId
    private var nextCapabilityId = initialId
    private var nextFlowId = initialId
    @Volatile
    private var closedReason: Int? = null
    @Volatile
    private var failedReason: String? = null

    /** The peer said goodbye, so it answers nothing more. What it sent before can still be read. */
    private var peerLeft = false
    private val capabilities = mutableMapOf<Long, CapabilityState>()
    private val finishedStreams = mutableSetOf<Long>()
    private val invalidStreams = mutableSetOf<Long>()

    private sealed interface ReaderKey {
        data object Events : ReaderKey
        data object AcceptedStreams : ReaderKey
        data class Stream(val id: Long) : ReaderKey
        data class DatagramFlow(val id: Long) : ReaderKey
    }

    private data class CapabilityState(
        val allowedTypeUrls: List<String>,
        val supportsDatagrams: Boolean,
        var open: Boolean,
    )

    // After every field above, as it uses them from another thread.
    init {
        receiver.launch { receive() }
    }

    suspend fun nextEvent(): AnchorSessionEvent = readEvent()

    suspend fun openCapabilityIfAdvertised(
        endpointId: String,
        capabilityName: String,
        capabilityMajor: Int,
    ): AnchorCapability? {
        if (!peer.advertises(endpointId, capabilityName, capabilityMajor)) {
            return null
        }
        return openCapability(endpointId, capabilityName, capabilityMajor)
    }

    suspend fun openCapability(endpointId: String, capabilityName: String, capabilityMajor: Int): AnchorCapability {
        val advertisement = peer.endpoints.firstOrNull { it.endpointId == endpointId }
            ?.capabilitiesList?.firstOrNull { it.name == capabilityName && it.major == capabilityMajor }
            ?: throw AnchorSessionException("peer does not advertise $capabilityName@$capabilityMajor")
        val sessionId = allocateCapabilityId()
        val requestId = allocateRequestId()
        // Before asking, as the peer may use it as soon as it has answered.
        synchronized(queueLock) {
            capabilities[sessionId] = CapabilityState(
                advertisement.recordTypeUrlsList,
                advertisement.supportsDatagrams,
                true,
            )
        }
        val waiter = registerPendingResponse(requestId)
        try {
            send(requestId, ControlEnvelope.newBuilder().setCapabilityOpen(
                CapabilityOpen.newBuilder()
                    .setCapabilitySessionId(sessionId)
                    .setEndpointId(endpointId)
                    .setCapabilityName(capabilityName)
                    .setCapabilityMajor(capabilityMajor),
            ).build())
            return when (val event = awaitResponse(requestId, waiter, "opening $capabilityName")) {
                is AnchorSessionEvent.CapabilityOpened -> {
                    if (event.capabilitySessionId != sessionId) {
                        throw AnchorSessionException("mismatched capability session ID for $capabilityName")
                    }
                    AnchorCapability(this, sessionId, advertisement.recordTypeUrlsList, advertisement.supportsDatagrams)
                }
                is AnchorSessionEvent.ProtocolError ->
                    throw AnchorSessionException("peer rejected $capabilityName: ${event.message}")
                else -> throw AnchorSessionException("unexpected response while opening $capabilityName: $event")
            }
        } catch (t: Throwable) {
            cancelPendingResponse(requestId)
            synchronized(queueLock) { capabilities.remove(sessionId) }
            throw t
        }
    }

    /** Approve an incoming capability open request and register its advertised type URLs. */
    suspend fun acceptCapability(
        requestId: Long,
        capabilitySessionId: Long,
        endpointId: String,
        capabilityName: String,
        capabilityMajor: Int,
    ): AnchorCapability {
        val advertisement = localIdentity.endpoints.firstOrNull { it.endpointId == endpointId }
            ?.capabilitiesList?.firstOrNull { it.name == capabilityName && it.major == capabilityMajor }
            ?: throw AnchorSessionException("local endpoint does not advertise $capabilityName@$capabilityMajor")
        synchronized(queueLock) {
            capabilities[capabilitySessionId] = CapabilityState(
                advertisement.recordTypeUrlsList,
                advertisement.supportsDatagrams,
                true,
            )
        }
        sendResponse(requestId, ControlEnvelope.newBuilder().setCapabilityOpened(
            CapabilityOpened.newBuilder().setCapabilitySessionId(capabilitySessionId),
        ).build())
        return AnchorCapability(this, capabilitySessionId, advertisement.recordTypeUrlsList, advertisement.supportsDatagrams)
    }

    suspend fun sendCapabilityOpened(requestId: Long, capabilitySessionId: Long) {
        sendResponse(requestId, ControlEnvelope.newBuilder().setCapabilityOpened(
            CapabilityOpened.newBuilder().setCapabilitySessionId(capabilitySessionId),
        ).build())
    }

    /** Accept the next peer-opened data stream whose in-band `StreamHeader` is valid. */
    suspend fun acceptStream(): AcceptedAnchorStream =
        awaitItem(ReaderKey.AcceptedStreams) { acceptedInboundStreams.takeFirstOrNull() }

    suspend fun sendCapabilityClosed(capabilitySessionId: Long, reasonValue: Int) {
        synchronized(queueLock) { capabilities[capabilitySessionId]?.open = false }
        send(0, ControlEnvelope.newBuilder().setCapabilityClose(
            CapabilityClose.newBuilder()
                .setCapabilitySessionId(capabilitySessionId)
                .setReasonValue(reasonValue),
        ).build())
    }

    suspend fun sendDatagramFlowOpened(requestId: Long, flowId: Long) {
        sendResponse(requestId, ControlEnvelope.newBuilder().setDatagramFlowOpened(
            DatagramFlowOpened.newBuilder().setFlowId(flowId),
        ).build())
    }

    /** Accept a peer-initiated datagram flow and register it for inbound demuxing. */
    suspend fun acceptDatagramFlow(requestId: Long, flowId: Long): AnchorDatagramFlow {
        registerDatagramFlow(flowId)
        sendDatagramFlowOpened(requestId, flowId)
        return AnchorDatagramFlow(this, flowId)
    }

    suspend fun sendDatagramFlowClosed(flowId: Long) {
        send(0, ControlEnvelope.newBuilder().setDatagramFlowClose(
            DatagramFlowClose.newBuilder().setFlowId(flowId),
        ).build())
    }

    suspend fun sendPing(nonce: Long) {
        send(0, ControlEnvelope.newBuilder().setPing(Ping.newBuilder().setNonce(nonce)).build())
    }

    suspend fun sendPong(nonce: Long) {
        send(0, ControlEnvelope.newBuilder().setPong(Pong.newBuilder().setNonce(nonce)).build())
    }

    internal suspend fun sendRecord(sessionId: Long, typeUrl: String, payload: ByteArray) {
        requireCapability(sessionId, typeUrl, requiresDatagrams = false)
        send(0, ControlEnvelope.newBuilder().setCapabilityRecord(
            CapabilityRecord.newBuilder()
                .setCapabilitySessionId(sessionId)
                .setTypeUrl(typeUrl)
                .setPayload(ByteString.copyFrom(payload)),
        ).build())
    }

    /** Open a 0-RTT data stream with an in-band `StreamHeader` prefix. */
    internal fun openStream(capabilitySessionId: Long, payloadTypeUrl: String, file: Boolean = false): AnchorStream {
        requireCapability(capabilitySessionId, payloadTypeUrl, requiresDatagrams = false)
        val streamId = if (file) transport.openFileStream() else transport.openBidirectionalStream()
        synchronized(queueLock) { knownDataStreams.add(streamId) }
        val header = StreamHeaderFraming.encode(capabilitySessionId, payloadTypeUrl)
        transport.sendStream(streamId, header, finish = false)
        return AnchorStream(this, streamId)
    }

    fun sendDatagram(bytes: ByteArray) {
        require(bytes.isNotEmpty()) { "datagrams must not be empty" }
        transport.sendDatagram(bytes)
    }

    override fun close() {
        stopReceiving()
        transport.close()
    }

    /** Closes and tells the peer, for when the user ends the session. */
    fun closeAndNotify() {
        stopReceiving()
        transport.closeAndNotify()
    }

    private fun stopReceiving() {
        receiver.cancel()
        fail("session closed")
    }

    internal fun registerPendingResponse(requestId: Long): CompletableDeferred<AnchorSessionEvent> {
        val waiter = CompletableDeferred<AnchorSessionEvent>()
        synchronized(queueLock) {
            endReason()?.let { throw AnchorSessionException(it) }
            if (peerLeft) throw AnchorSessionException("the peer closed the session")
            pendingResponses[requestId] = waiter
        }
        return waiter
    }

    internal fun cancelPendingResponse(requestId: Long) {
        synchronized(queueLock) {
            pendingResponses.remove(requestId)
        }
    }

    /** The only reader of the transport. It hands everything to whoever is waiting for it. */
    private suspend fun receive() {
        try {
            while (true) {
                val events = transport.poll()
                dispatch(events)
                routeControlRecords()
                if (closedReason != null) return endSession()
                if (events.isEmpty()) transport.awaitEvents()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            fail(error.message ?: "QUIC transport failed")
        }
    }

    private fun routeControlRecords() {
        while (true) {
            val decoded = decodeEvent(framer.next() ?: return)
            val responseTo = when (decoded) {
                is AnchorSessionEvent.CapabilityOpened -> decoded.responseTo
                is AnchorSessionEvent.DatagramFlowOpened -> decoded.responseTo
                is AnchorSessionEvent.ProtocolError -> decoded.responseTo
                else -> null
            }
            synchronized(queueLock) {
                val waiter = responseTo?.let(pendingResponses::remove)
                if (waiter != null) {
                    waiter.complete(decoded)
                } else {
                    queuedEvents.addLast(decoded)
                    eventQueueAccounting.enqueue()
                    wake(ReaderKey.Events)
                }
                if (decoded is AnchorSessionEvent.SessionClosed) {
                    peerLeft = true
                    failPending("the peer closed the session")
                }
            }
        }
    }

    private fun endReason(): String? =
        failedReason ?: closedReason?.let { "session closed (reason=$it)" }

    private fun fail(reason: String) {
        synchronized(queueLock) { if (failedReason == null) failedReason = reason }
        endSession()
    }

    /** Wakes everyone, so they see why the session ended. */
    private fun endSession() = synchronized(queueLock) {
        failPending(endReason() ?: "session closed")
        readers.keys.toList().forEach(::wake)
    }

    /** Must hold [queueLock]. */
    private fun failPending(reason: String) {
        val error = AnchorSessionException(reason)
        pendingResponses.values.forEach { it.completeExceptionally(error) }
        pendingResponses.clear()
    }

    /** Must hold [queueLock]. */
    private fun wake(key: ReaderKey) {
        readers.remove(key)?.forEach { it.complete(Unit) }
    }

    /** Waits for [take], which runs under [queueLock], to have something. Queued items outlive the session. */
    private suspend fun <T : Any> awaitItem(key: ReaderKey, take: () -> T?): T {
        while (true) {
            currentCoroutineContext().ensureActive()
            val waiter = synchronized(queueLock) {
                take()?.let { return it }
                failedReason?.let { throw AnchorSessionException(it) }
                if (closedReason != null) throw AnchorSessionException("QUIC transport closed")
                CompletableDeferred<Unit>().also { readers.getOrPut(key) { mutableListOf() }.add(it) }
            }
            try {
                waiter.await()
            } catch (error: CancellationException) {
                synchronized(queueLock) {
                    readers[key]?.let { waiting ->
                        waiting.remove(waiter)
                        if (waiting.isEmpty()) readers.remove(key)
                    }
                }
                throw error
            }
        }
    }

    internal suspend fun awaitResponse(
        requestId: Long,
        waiter: CompletableDeferred<AnchorSessionEvent>,
        label: String,
    ): AnchorSessionEvent = try {
        waiter.await()
    } catch (error: AnchorSessionException) {
        throw AnchorSessionException("${error.message} while $label")
    }

    internal suspend fun readEvent(): AnchorSessionEvent = validateEvent(
        awaitItem(ReaderKey.Events) {
            queuedEvents.takeFirstOrNull()?.also { eventQueueAccounting.dequeue() }
                ?: closedReason?.takeIf { failedReason == null }?.let(AnchorSessionEvent::SessionClosed)
        },
    )

    internal suspend fun readStream(streamId: Long): AnchorStreamData = awaitItem(ReaderKey.Stream(streamId)) {
        if (streamId in invalidStreams) throw AnchorSessionException("stream received data after FIN")
        queuedStreamData[streamId]?.takeFirstOrNull()?.also { streamQueueAccounting.dequeue(it.bytes.size) }
    }

    internal suspend fun readDatagram(flowId: Long): ByteArray = awaitItem(ReaderKey.DatagramFlow(flowId)) {
        val queue = queuedDatagrams[flowId] ?: return@awaitItem null
        queue.pollFirst()?.also {
            datagramQueueAccounting.dequeue(it.size)
            if (queue.isEmpty()) queuedDatagrams.remove(flowId)
        }
    }

    private fun dispatch(events: List<QuicEvent>) {
        for (event in events) {
            when (event) {
                is QuicEvent.StreamData -> if (event.streamId == controlStreamId) {
                    framer.feed(event.bytes)
                } else {
                    handleDataStreamChunk(event)
                }
                is QuicEvent.Datagram -> synchronized(queueLock) {
                    val flowId = VideoFrameProtocol.datagramFlowId(event.bytes)?.takeIf { it in datagramRoutes }
                    val queue = flowId?.let { queuedDatagrams.getOrPut(it) { ArrayDeque() } }
                    if (queue == null) {
                        droppedDatagrams++
                    } else {
                        while (queue.size >= MAX_QUEUED_DATAGRAMS) {
                            queue.pollFirst()?.let { dropped ->
                                datagramQueueAccounting.dequeue(dropped.size)
                                droppedDatagrams++
                            }
                        }
                        queue.addLast(event.bytes)
                        datagramQueueAccounting.enqueue(event.bytes.size)
                        wake(ReaderKey.DatagramFlow(flowId))
                    }
                }
                // What came before the end goes first, or a reader could see the end and miss it.
                is QuicEvent.Failed -> {
                    routeControlRecords()
                    throw AnchorSessionException(event.reason)
                }
                is QuicEvent.Closed -> {
                    routeControlRecords()
                    if (closedReason == null) closedReason = event.code.toInt()
                }
                QuicEvent.Connected -> Unit
            }
        }
    }

    internal fun discardStream(streamId: Long) {
        synchronized(queueLock) {
            queuedStreamData.remove(streamId)?.forEach { streamQueueAccounting.dequeue(it.bytes.size) }
            if (streamId !in finishedStreams) discardedStreams.add(streamId)
        }
    }

    private fun handleDataStreamChunk(event: QuicEvent.StreamData) {
        synchronized(queueLock) {
            if (event.streamId in discardedStreams) {
                if (event.finished) {
                    discardedStreams.remove(event.streamId)
                    finishedStreams.add(event.streamId)
                }
                return
            }
            if (finishedStreams.contains(event.streamId)) {
                invalidStreams.add(event.streamId)
                wake(ReaderKey.Stream(event.streamId))
                return
            }
            if (!knownDataStreams.contains(event.streamId)) {
                // New peer-opened data stream: buffer until the in-band StreamHeader decodes.
                val buf = inboundStreamBuffers.getOrPut(event.streamId) { ByteArrayOutputStream() }
                buf.write(event.bytes)
                val accumulated = buf.toByteArray()
                // A bad stream is dropped on its own. The rest of the session is fine.
                val decoded = try {
                    StreamHeaderFraming.decode(accumulated)?.also { (header, _) ->
                        requireCapability(header.capabilitySessionId, header.payloadTypeUrl, requiresDatagrams = false)
                    }
                } catch (_: Exception) {
                    inboundStreamBuffers.remove(event.streamId)
                    (if (event.finished) finishedStreams else discardedStreams).add(event.streamId)
                    return
                }
                if (decoded == null) {
                    if (event.finished) {
                        inboundStreamBuffers.remove(event.streamId)
                        invalidStreams.add(event.streamId)
                    }
                    return
                }
                inboundStreamBuffers.remove(event.streamId)
                val (header, consumed) = decoded
                knownDataStreams.add(event.streamId)
                acceptedInboundStreams.addLast(
                    AcceptedAnchorStream(
                        capabilitySessionId = header.capabilitySessionId,
                        payloadTypeUrl = header.payloadTypeUrl,
                        stream = AnchorStream(this, event.streamId),
                    ),
                )
                val remainder = accumulated.copyOfRange(consumed, accumulated.size)
                if (remainder.isNotEmpty() || event.finished) {
                    queuedStreamData.getOrPut(event.streamId) { ArrayDeque() }
                        .addLast(AnchorStreamData(remainder, event.finished))
                    streamQueueAccounting.enqueue(remainder.size)
                    if (event.finished) finishedStreams.add(event.streamId)
                }
                wake(ReaderKey.AcceptedStreams)
                return
            }
            queuedStreamData.getOrPut(event.streamId) { ArrayDeque() }
                .addLast(AnchorStreamData(event.bytes, event.finished))
            streamQueueAccounting.enqueue(event.bytes.size)
            if (event.finished) finishedStreams.add(event.streamId)
            wake(ReaderKey.Stream(event.streamId))
        }
    }

    internal suspend fun send(requestId: Long, envelope: ControlEnvelope) {
        sendMutex.withLock {
            val bytes = ControlFraming.encode(
                envelope.toBuilder().setRequestId(requestId).setResponseTo(0).build(),
                first = false,
            )
            transport.sendStream(controlStreamId, bytes)
        }
    }

    private suspend fun sendResponse(responseTo: Long, envelope: ControlEnvelope) {
        require(responseTo != 0L) { "responseTo must be non-zero" }
        sendMutex.withLock {
            val builder = envelope.toBuilder().setResponseTo(responseTo).setRequestId(0)
            transport.sendStream(controlStreamId, ControlFraming.encode(builder.build(), first = false))
        }
    }

    internal fun allocateRequestId(): Long = synchronized(queueLock) { nextRequestId.also { nextRequestId += 2 } }
    private fun allocateCapabilityId(): Long = synchronized(queueLock) { nextCapabilityId.also { nextCapabilityId += 2 } }
    internal fun allocateFlowId(): Long = synchronized(queueLock) { nextFlowId.also { nextFlowId += 2 } }

    internal fun requireCapability(sessionId: Long, typeUrl: String, requiresDatagrams: Boolean) {
        val capability = synchronized(queueLock) { capabilities[sessionId] }
            ?: throw AnchorSessionException("capability session is not open")
        if (!capability.open) throw AnchorSessionException("capability session is not open")
        if (!capability.allowedTypeUrls.contains(typeUrl)) {
            throw AnchorSessionException("record type URL was not advertised")
        }
        if (requiresDatagrams && !capability.supportsDatagrams) {
            throw AnchorSessionException("capability does not advertise datagrams")
        }
    }

    private fun validateEvent(event: AnchorSessionEvent): AnchorSessionEvent {
        when (event) {
            is AnchorSessionEvent.CapabilityClosed -> {
                val capability = synchronized(queueLock) { capabilities[event.capabilitySessionId] }
                    ?: throw AnchorSessionException("unknown capability session")
                capability.open = false
            }
            is AnchorSessionEvent.CapabilityRecord -> requireCapability(
                event.capabilitySessionId,
                event.typeUrl,
                requiresDatagrams = false,
            )
            is AnchorSessionEvent.DatagramFlowOpenRequested -> requireCapability(
                event.capabilitySessionId,
                event.payloadTypeUrl,
                requiresDatagrams = true,
            )
            else -> Unit
        }
        return event
    }

    fun queueMetrics(): AnchorSessionQueueMetrics = synchronized(queueLock) {
        AnchorSessionQueueMetrics(
            eventQueueItems = eventQueueAccounting.currentItems,
            eventQueueHighWaterItems = eventQueueAccounting.highWaterItems,
            streamQueueItems = streamQueueAccounting.currentItems,
            streamQueueBytes = streamQueueAccounting.currentBytes,
            streamQueueHighWaterItems = streamQueueAccounting.highWaterItems,
            streamQueueHighWaterBytes = streamQueueAccounting.highWaterBytes,
            datagramQueueItems = datagramQueueAccounting.currentItems,
            datagramQueueBytes = datagramQueueAccounting.currentBytes,
            datagramQueueHighWaterItems = datagramQueueAccounting.highWaterItems,
            datagramQueueHighWaterBytes = datagramQueueAccounting.highWaterBytes,
            droppedDatagrams = droppedDatagrams,
            enqueuedItems = streamQueueAccounting.enqueuedItems + datagramQueueAccounting.enqueuedItems + eventQueueAccounting.enqueuedItems,
            enqueuedBytes = streamQueueAccounting.enqueuedBytes + datagramQueueAccounting.enqueuedBytes,
            dequeuedItems = streamQueueAccounting.dequeuedItems + datagramQueueAccounting.dequeuedItems + eventQueueAccounting.dequeuedItems,
            dequeuedBytes = streamQueueAccounting.dequeuedBytes + datagramQueueAccounting.dequeuedBytes,
        )
    }

    fun transportMetrics(): QuicTransportMetrics = transport.metrics()

    internal fun registerDatagramFlow(flowId: Long) = synchronized(queueLock) {
        datagramRoutes.add(flowId)
    }

    internal fun unregisterDatagramFlow(flowId: Long) = synchronized(queueLock) {
        datagramRoutes.remove(flowId)
        queuedDatagrams.remove(flowId)?.forEach { datagramQueueAccounting.dequeue(it.size) }
    }

    companion object {
        /** Outbound dialer handshake (allocates odd IDs: 1, 3, 5, ...). */
        suspend fun connect(
            transport: QuicTransport,
            request: QuicConnectRequest,
            local: SessionIdentity,
            timeoutMs: Long = 5_000,
        ): AnchorSession = withContext(Dispatchers.IO) {
            transport.connect(request)
            awaitConnected(transport, timeoutMs)
            val controlStream = transport.openBidirectionalStream()
            val framer = ControlFramer()
            val helloFrame = ControlFraming.encode(ControlEnvelope.newBuilder().setSessionHello(local.hello()).build(), first = true)
            val readyFrame = ControlFraming.encode(ControlEnvelope.newBuilder().setSessionReady(
                SessionReady.newBuilder().setProtocolVersion(ProtocolVersion.newBuilder().setMajor(PROTOCOL_MAJOR).setMinor(PROTOCOL_MINOR)),
            ).build(), first = false)
            transport.sendStream(controlStream, helloFrame + readyFrame)
            val peerHello = awaitEnvelope(transport, controlStream, framer, timeoutMs)
            val peer = peerFromHello(peerHello)
            val ready = awaitEnvelope(transport, controlStream, framer, timeoutMs)
            if (ready.bodyCase != ControlEnvelope.BodyCase.SESSION_READY) throw AnchorSessionException("expected SessionReady")
            if (!ready.sessionReady.hasProtocolVersion()
                || ready.sessionReady.protocolVersion.major != PROTOCOL_MAJOR
                || ready.sessionReady.protocolVersion.minor > PROTOCOL_MINOR
            ) throw AnchorSessionException("unsupported protocol version")
            AnchorSession(transport, controlStream, local, peer, framer, initialId = 1L)
        }

        /** Inbound listener handshake (allocates even IDs: 2, 4, 6, ...). */
        suspend fun accept(
            connection: AcceptedQuicConnection,
            local: SessionIdentity,
            timeoutMs: Long = 5_000,
        ): AnchorSession = withContext(Dispatchers.IO) {
            val framer = ControlFramer()
            val peerHello = awaitEnvelope(connection.transport, connection.controlStreamId, framer, timeoutMs)
            val peer = peerFromHello(peerHello)
            val helloFrame = ControlFraming.encode(ControlEnvelope.newBuilder().setSessionHello(local.hello()).build(), first = true)
            val readyFrame = ControlFraming.encode(ControlEnvelope.newBuilder().setSessionReady(
                SessionReady.newBuilder().setProtocolVersion(ProtocolVersion.newBuilder().setMajor(PROTOCOL_MAJOR).setMinor(PROTOCOL_MINOR)),
            ).build(), first = false)
            connection.transport.sendStream(connection.controlStreamId, helloFrame + readyFrame)
            val ready = awaitEnvelope(connection.transport, connection.controlStreamId, framer, timeoutMs)
            if (ready.bodyCase != ControlEnvelope.BodyCase.SESSION_READY) throw AnchorSessionException("expected SessionReady")
            if (!ready.sessionReady.hasProtocolVersion()
                || ready.sessionReady.protocolVersion.major != PROTOCOL_MAJOR
                || ready.sessionReady.protocolVersion.minor > PROTOCOL_MINOR
            ) throw AnchorSessionException("unsupported protocol version")
            AnchorSession(connection.transport, connection.controlStreamId, local, peer, framer, initialId = 2L)
        }

        private suspend fun awaitConnected(transport: QuicTransport, timeoutMs: Long) {
            val deadline = System.nanoTime() + timeoutMs * 1_000_000
            while (System.nanoTime() < deadline) {
                for (event in transport.poll()) {
                    when (event) {
                        QuicEvent.Connected -> return
                        is QuicEvent.Failed -> throw AnchorSessionException(event.reason)
                        is QuicEvent.Closed -> throw AnchorSessionException("QUIC transport closed: ${event.reason}")
                        else -> Unit
                    }
                }
                transport.awaitEventsUntil(deadline)
            }
            throw AnchorSessionException("QUIC connection timed out")
        }

        private suspend fun awaitEnvelope(transport: QuicTransport, streamId: Long, framer: ControlFramer, timeoutMs: Long): ControlEnvelope {
            val deadline = System.nanoTime() + timeoutMs * 1_000_000
            while (System.nanoTime() < deadline) {
                framer.next()?.let { return it }
                transport.poll().forEach {
                    when (it) {
                        is QuicEvent.StreamData -> if (it.streamId == streamId) framer.feed(it.bytes)
                        is QuicEvent.Failed -> throw AnchorSessionException(it.reason)
                        is QuicEvent.Closed -> throw AnchorSessionException("QUIC transport closed: ${it.reason}")
                        else -> Unit
                    }
                }
                framer.next()?.let { return it }
                transport.awaitEventsUntil(deadline)
            }
            throw AnchorSessionException("control handshake timed out")
        }

        private fun peerFromHello(envelope: ControlEnvelope): SessionPeer {
            if (envelope.bodyCase != ControlEnvelope.BodyCase.SESSION_HELLO) throw AnchorSessionException("expected SessionHello")
            val hello = envelope.sessionHello
            if (!hello.hasProtocolVersion() || hello.protocolVersion.major != PROTOCOL_MAJOR || hello.protocolVersion.minor > PROTOCOL_MINOR) throw AnchorSessionException("unsupported protocol version")
            if (!hello.hasNodeId() || hello.nodeId.value.size() != NODE_ID_BYTES) throw AnchorSessionException("SessionHello has invalid node ID")
            if (!hello.hasDisplay()) throw AnchorSessionException("SessionHello has no display info")
            return SessionPeer(hello.nodeId.value.toByteArray(), hello.display.displayName, hello.display.deviceKindValue, hello.endpointsList)
        }
    }
}

class AnchorCapability internal constructor(
    private val session: AnchorSession,
    val sessionId: Long,
    private val allowedTypeUrls: List<String>,
    private val supportsDatagrams: Boolean,
) {
    suspend fun sendRecord(typeUrl: String, payload: ByteArray) {
        require(allowedTypeUrls.contains(typeUrl)) { "record type URL was not advertised" }
        session.sendRecord(sessionId, typeUrl, payload)
    }

    fun openStream(payloadTypeUrl: String): AnchorStream {
        require(allowedTypeUrls.contains(payloadTypeUrl)) { "stream type URL was not advertised" }
        return session.openStream(sessionId, payloadTypeUrl)
    }

    /** Like [openStream], but everything else is sent ahead of it. */
    fun openFileStream(payloadTypeUrl: String): AnchorStream {
        require(allowedTypeUrls.contains(payloadTypeUrl)) { "stream type URL was not advertised" }
        return session.openStream(sessionId, payloadTypeUrl, file = true)
    }

    suspend fun openDatagramFlow(payloadTypeUrl: String): AnchorDatagramFlow {
        require(supportsDatagrams) { "capability does not advertise datagrams" }
        require(allowedTypeUrls.contains(payloadTypeUrl)) { "datagram type URL was not advertised" }
        session.requireCapability(sessionId, payloadTypeUrl, requiresDatagrams = true)
        val flowId = session.allocateFlowId()
        session.registerDatagramFlow(flowId)
        val requestId = session.allocateRequestId()
        val waiter = session.registerPendingResponse(requestId)
        try {
            session.send(requestId, ControlEnvelope.newBuilder().setDatagramFlowOpen(
                DatagramFlowOpen.newBuilder()
                    .setCapabilitySessionId(sessionId)
                    .setFlowId(flowId)
                    .setPayloadTypeUrl(payloadTypeUrl),
            ).build())
            return when (val event = session.awaitResponse(requestId, waiter, "opening datagram flow")) {
                is AnchorSessionEvent.DatagramFlowOpened -> {
                    if (event.flowId != flowId) {
                        session.unregisterDatagramFlow(flowId)
                        throw AnchorSessionException("mismatched datagram flow ID")
                    }
                    AnchorDatagramFlow(session, flowId)
                }
                is AnchorSessionEvent.ProtocolError -> {
                    session.unregisterDatagramFlow(flowId)
                    throw AnchorSessionException("peer rejected datagram flow: ${event.message}")
                }
                else -> {
                    session.unregisterDatagramFlow(flowId)
                    throw AnchorSessionException("unexpected response while opening datagram flow: $event")
                }
            }
        } catch (t: Throwable) {
            session.cancelPendingResponse(requestId)
            session.unregisterDatagramFlow(flowId)
            throw t
        }
    }
}

class AnchorDatagramFlow internal constructor(
    private val session: AnchorSession,
    val flowId: Long,
) {
    private var closed = false

    fun send(bytes: ByteArray) {
        check(!closed) { "datagram flow is closed" }
        session.sendDatagram(bytes)
    }

    suspend fun receive(): ByteArray = session.readDatagram(flowId)

    suspend fun close() {
        check(!closed) { "datagram flow is closed" }
        session.unregisterDatagramFlow(flowId)
        session.sendDatagramFlowClosed(flowId)
        closed = true
    }
}

class AnchorStream internal constructor(private val session: AnchorSession, val streamId: Long) {
    /** Release queued and future inbound chunks when abandoning a receive. */
    fun discardIncoming() = session.discardStream(streamId)

    fun send(bytes: ByteArray, finish: Boolean = false) = session.transport.sendStream(streamId, bytes, finish)

    /** Sends once there is room, so a large file never piles up in memory. [bytes] can be reused afterwards. */
    suspend fun sendWhenRoom(bytes: ByteArray, finish: Boolean = false) {
        session.transport.awaitSendRoom(streamId)
        send(bytes, finish)
    }

    /**
     * Once the stream is finished, waits until all of it has reached the peer, and throws if it never will.
     * The peer may still fail to check or save it. Only for streams from [AnchorCapability.openFileStream].
     */
    suspend fun awaitAcknowledged() = session.transport.awaitAcknowledged(streamId)

    /** Gives up on the stream and tells the peer. */
    fun abort() = session.transport.abortStream(streamId)

    suspend fun receive(): AnchorStreamData = session.readStream(streamId)
}

data class AnchorStreamData(val bytes: ByteArray, val finished: Boolean)

/** Waits for something to poll, but not past [deadline], in [System.nanoTime] terms. */
internal suspend fun QuicTransport.awaitEventsUntil(deadline: Long) {
    withTimeoutOrNull((deadline - System.nanoTime()) / 1_000_000) { awaitEvents() }
}

internal class ControlFramer {
    private val bytes = ArrayDeque<Byte>()
    private val records = ArrayDeque<ControlEnvelope>()
    private var first = true

    fun feed(chunk: ByteArray) {
        chunk.forEach(bytes::addLast)
        while (true) {
            if (first && bytes.size < CONTROL_MAGIC.size + 2) return
            if (first) {
                repeat(CONTROL_MAGIC.size) { if (bytes.removeFirst() != CONTROL_MAGIC[it]) throw AnchorSessionException("invalid ANCR control preface") }
                val major = bytes.removeFirst().toInt() and 0xff
                val minor = bytes.removeFirst().toInt() and 0xff
                if (major != PROTOCOL_MAJOR || minor > PROTOCOL_MINOR) throw AnchorSessionException("unsupported control version")
                first = false
            }
            val (length, lengthBytes) = readVarint() ?: return
            if (length > MAX_CONTROL_RECORD_BYTES) throw AnchorSessionException("control record exceeds 1 MiB")
            if (bytes.size < lengthBytes + length) return
            repeat(lengthBytes) { bytes.removeFirst() }
            val payload = ByteArray(length) { bytes.removeFirst() }
            val envelope = ControlEnvelope.parseFrom(payload)
            if (AnchorProtocol.validateControlEnvelope(envelope) !is ProtocolValidation.Valid) {
                throw AnchorSessionException("invalid control envelope")
            }
            records.addLast(envelope)
        }
    }

    fun next(): ControlEnvelope? = if (records.isEmpty()) null else records.removeFirst()

    private fun readVarint(): Pair<Int, Int>? {
        var value = 0L
        var consumed = 0
        val iterator = bytes.iterator()
        for (index in 0 until 10) {
            if (!iterator.hasNext()) return null
            val byte = iterator.next().toInt() and 0xff
            consumed++
            if (index == 9 && byte > 1) throw AnchorSessionException("invalid control length")
            value = value or ((byte and 0x7f).toLong() shl (index * 7))
            if (byte and 0x80 == 0) {
                if (value > MAX_CONTROL_RECORD_BYTES.toLong() || value > Int.MAX_VALUE) {
                    throw AnchorSessionException("control record exceeds 1 MiB")
                }
                return value.toInt() to consumed
            }
        }
        throw AnchorSessionException("invalid control length")
    }
}

internal object ControlFraming {
    fun encode(envelope: ControlEnvelope, first: Boolean): ByteArray {
        check(AnchorProtocol.validateControlEnvelope(envelope) is ProtocolValidation.Valid) { "invalid control envelope" }
        val payload = envelope.toByteArray()
        require(payload.size <= MAX_CONTROL_RECORD_BYTES) { "control record exceeds 1 MiB" }
        val prefix = if (first) CONTROL_MAGIC + byteArrayOf(PROTOCOL_MAJOR.toByte(), PROTOCOL_MINOR.toByte()) else byteArrayOf()
        return prefix + varint(payload.size) + payload
    }

    private fun varint(input: Int): ByteArray {
        var value = input
        val output = ArrayList<Byte>()
        while (value >= 0x80) { output += ((value and 0x7f) or 0x80).toByte(); value = value ushr 7 }
        output += value.toByte()
        return output.toByteArray()
    }
}

private fun <T> ArrayDeque<T>.takeFirstOrNull(): T? = if (isEmpty()) null else removeFirst()

private fun decodeEvent(envelope: ControlEnvelope): AnchorSessionEvent = when (envelope.bodyCase) {
    ControlEnvelope.BodyCase.CAPABILITY_OPEN -> envelope.capabilityOpen.let { AnchorSessionEvent.CapabilityOpenRequested(envelope.requestId, it.capabilitySessionId, it.endpointId, it.capabilityName, it.capabilityMajor) }
    ControlEnvelope.BodyCase.CAPABILITY_OPENED -> AnchorSessionEvent.CapabilityOpened(envelope.responseTo, envelope.capabilityOpened.capabilitySessionId)
    ControlEnvelope.BodyCase.CAPABILITY_CLOSE -> AnchorSessionEvent.CapabilityClosed(envelope.capabilityClose.capabilitySessionId, envelope.capabilityClose.reasonValue)
    ControlEnvelope.BodyCase.CAPABILITY_RECORD -> envelope.capabilityRecord.let { AnchorSessionEvent.CapabilityRecord(it.capabilitySessionId, it.typeUrl, it.payload.toByteArray()) }
    ControlEnvelope.BodyCase.DATAGRAM_FLOW_OPEN -> envelope.datagramFlowOpen.let {
        AnchorSessionEvent.DatagramFlowOpenRequested(
            envelope.requestId,
            it.capabilitySessionId,
            it.flowId,
            it.payloadTypeUrl,
        )
    }
    ControlEnvelope.BodyCase.DATAGRAM_FLOW_OPENED -> AnchorSessionEvent.DatagramFlowOpened(
        envelope.responseTo,
        envelope.datagramFlowOpened.flowId,
    )
    ControlEnvelope.BodyCase.DATAGRAM_FLOW_CLOSE -> AnchorSessionEvent.DatagramFlowClosed(
        envelope.datagramFlowClose.flowId,
    )
    ControlEnvelope.BodyCase.PING -> AnchorSessionEvent.Ping(envelope.ping.nonce)
    ControlEnvelope.BodyCase.PONG -> AnchorSessionEvent.Pong(envelope.pong.nonce)
    ControlEnvelope.BodyCase.PROTOCOL_ERROR -> envelope.protocolError.let { AnchorSessionEvent.ProtocolError(envelope.responseTo, it.codeValue, it.message) }
    ControlEnvelope.BodyCase.SESSION_CLOSE -> AnchorSessionEvent.SessionClosed(envelope.sessionClose.reasonValue)
    else -> throw AnchorSessionException("unexpected control record ${envelope.bodyCase}")
}
