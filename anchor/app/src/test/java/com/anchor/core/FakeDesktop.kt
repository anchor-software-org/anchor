package com.anchor.core

import com.google.protobuf.ByteString
import java.io.ByteArrayOutputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentLinkedQueue
import kotlin.random.Random
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.DeviceProtocol
import org.anchor.sdk.QuicConnectRequest
import org.anchor.sdk.QuicEvent
import org.anchor.sdk.QuicTransport
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.CapabilityOpened
import org.anchor.sdk.v2.CapabilityRecord
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.Ping
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.SessionClose
import org.anchor.sdk.v2.SessionHello
import org.anchor.sdk.v2.SessionReady
import org.junit.Assert.assertTrue

internal const val CONTROL = 0L
private const val RECORD = "test.record"
internal val FEATURES = listOf(
    "clipboard", "notifications", "input", "media", "calls", "screen", "camera", "audio", "files", "sms", "commands", "ui",
)

internal suspend fun soon(what: String, condition: () -> Boolean) {
    val done = withTimeoutOrNull(2_000) { while (!condition()) delay(2); true }
    assertTrue("never: $what", done == true)
}

/** Runs [run] with many seeds, some at the same time. */
internal fun manyTimes(run: suspend (Int) -> Unit) = runBlocking {
    (1..200).chunked(8).forEach { seeds -> seeds.map { async(Dispatchers.IO) { run(it) } }.awaitAll() }
}

/** Answers each capability at some moment, in any order, and uses it at once. */
internal class FakeDesktop(
    private val random: Random,
    private val silent: String? = null,
    private val records: Int = 0,
    private val answerWithinMs: Long = 5,
) : QuicTransport {
    private val incoming = ConcurrentLinkedQueue<QuicEvent>()
    private val scope = CoroutineScope(Dispatchers.IO)
    val opened = ConcurrentHashMap<String, Long>()
    val pongs = ConcurrentLinkedQueue<Long>()
    private var ended = false

    init {
        val version = ProtocolVersion.newBuilder().setMajor(2)
        val offers = (FEATURES + "device").map {
            CapabilityAdvertisement.newBuilder().setName("org.anchor.$it").setMajor(1)
                .addRecordTypeUrls(RECORD).addRecordTypeUrls(DeviceProtocol.STATE_TYPE_URL).build()
        }
        control(
            ControlEnvelope.newBuilder().setSessionHello(
                SessionHello.newBuilder().setProtocolVersion(version)
                    .setNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(ByteArray(32) { 9 })))
                    .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName("desktop").setDeviceKindValue(1))
                    .addEndpoints(EndpointAdvertisement.newBuilder().setEndpointId("io.anchor.desktop").addAllCapabilities(offers)),
            ),
            preface = "ANCR".toByteArray() + byteArrayOf(2, 0),
        )
        control(ControlEnvelope.newBuilder().setSessionReady(SessionReady.newBuilder().setProtocolVersion(version)))
    }

    private fun control(envelope: ControlEnvelope.Builder, preface: ByteArray = byteArrayOf()) {
        val out = ByteArrayOutputStream().apply { write(preface) }
        envelope.build().writeDelimitedTo(out)
        incoming += QuicEvent.StreamData(CONTROL, out.toByteArray(), false)
    }

    fun record(name: String, value: Int) = control(
        ControlEnvelope.newBuilder().setCapabilityRecord(
            CapabilityRecord.newBuilder().setCapabilitySessionId(opened.getValue(name))
                .setTypeUrl(RECORD).setPayload(ByteString.copyFrom(byteArrayOf(value.toByte()))),
        ),
    )

    fun ping(nonce: Long) = control(ControlEnvelope.newBuilder().setPing(Ping.newBuilder().setNonce(nonce)))

    /** Closes the session, or just goes away. */
    @Synchronized
    fun end(politely: Boolean) {
        ended = true
        if (politely) control(ControlEnvelope.newBuilder().setSessionClose(SessionClose.newBuilder().setReasonValue(1)))
        else incoming += QuicEvent.Failed("the network went away")
    }

    @Synchronized
    private fun answer(requestId: Long, id: Long, name: String) {
        if (ended) return
        control(
            ControlEnvelope.newBuilder().setResponseTo(requestId)
                .setCapabilityOpened(CapabilityOpened.newBuilder().setCapabilitySessionId(id)),
        )
        opened[name] = id
        if (name != "device") repeat(records) { record(name, it) }
    }

    override fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean) {
        if (streamId != CONTROL || bytes.first() == 'A'.code.toByte()) return
        val sent = ControlEnvelope.parseDelimitedFrom(bytes.inputStream())
        if (sent.hasPong()) pongs += sent.pong.nonce
        if (!sent.hasCapabilityOpen()) return
        val name = sent.capabilityOpen.capabilityName.removePrefix("org.anchor.")
        if (name == silent) return
        val wait = synchronized(random) { random.nextLong(answerWithinMs) }
        scope.launch {
            delay(wait)
            answer(sent.requestId, sent.capabilityOpen.capabilitySessionId, name)
        }
    }

    override fun poll(): List<QuicEvent> = generateSequence { incoming.poll() }.toList()
    override fun connect(request: QuicConnectRequest) = Unit
    override fun openBidirectionalStream(): Long = 1
    override fun sendDatagram(bytes: ByteArray) = Unit
    override fun close() = Unit
}
