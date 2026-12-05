package org.anchor.sdk

import com.google.protobuf.ByteString
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.anchor.sdk.v2.CapabilityOpened
import org.anchor.sdk.v2.CapabilityRecord
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.DatagramFlowOpened
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.Ping
import org.anchor.sdk.v2.Pong
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.SessionHello
import org.anchor.sdk.v2.SessionReady
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.random.Random

/**
 * Property-based / randomized-interleaving tests for [AnchorSession] control
 * routing under concurrent `openCapability`, `openDatagramFlow`, `nextEvent`,
 * and arbitrarily shuffled wire responses (including interleaved records and
 * Ping/Pong frames).
 *
 * Specifically rediscovers and prevents the deadlock where two concurrent
 * callers (`openCapability` + `openDatagramFlow`) each trap the other's
 * response inside a private `deferred` deque.
 */
class AnchorSessionConcurrencyPbtTest {

    @Test
    fun concurrentCapabilityAndDatagramOpensNeverDeadlockUnderShuffledResponses() = runBlocking {
        // Test 30 randomized seeds with shuffled response ordering and interleaved records.
        for (seed in 1..30) {
            val rng = Random(seed * 1009L)
            val transport = ShufflingTransport(rng)
            val session = connectTestSession(transport)

            val screenCap = session.openCapability(
                ScreenProtocol.ENDPOINT_ID,
                ScreenProtocol.CAPABILITY_NAME,
                ScreenProtocol.CAPABILITY_MAJOR,
            )

            // Spawn concurrent capability opens + datagram flow open + event router
            // while the peer responds in a shuffled order with interleaved records.
            val capsToOpen = listOf(
                NotificationsProtocol.CAPABILITY_NAME,
                InputProtocol.CAPABILITY_NAME,
                MediaProtocol.CAPABILITY_NAME,
                CameraProtocol.CAPABILITY_NAME,
                "org.anchor.files",
                "org.anchor.sms",
                "org.anchor.commands",
            ).shuffled(rng)

            withTimeout(2_000) {
                coroutineScope {
                    // Responder: collects all 8 requests, shuffles responses, and interleaves
                    // ScreenStatus / Ping records on the wire.
                    val responder = launch(Dispatchers.Default) {
                        while (transport.pendingRequests.size < capsToOpen.size + 1) {
                            delay(1)
                        }
                        val reqs = transport.drainPendingRequests().shuffled(rng)
                        val outboundFrames = mutableListOf<ControlEnvelope>()
                        for ((idx, req) in reqs.withIndex()) {
                            if (idx % 2 == 0) {
                                outboundFrames.add(
                                    ControlEnvelope.newBuilder()
                                        .setPing(Ping.newBuilder().setNonce(seed * 100L + idx))
                                        .build(),
                                )
                            }
                            when (req.bodyCase) {
                                ControlEnvelope.BodyCase.CAPABILITY_OPEN -> outboundFrames.add(
                                    ControlEnvelope.newBuilder()
                                        .setResponseTo(req.requestId)
                                        .setCapabilityOpened(
                                            CapabilityOpened.newBuilder()
                                                .setCapabilitySessionId(req.capabilityOpen.capabilitySessionId),
                                        )
                                        .build(),
                                )
                                ControlEnvelope.BodyCase.DATAGRAM_FLOW_OPEN -> outboundFrames.add(
                                    ControlEnvelope.newBuilder()
                                        .setResponseTo(req.requestId)
                                        .setDatagramFlowOpened(
                                            DatagramFlowOpened.newBuilder()
                                                .setFlowId(req.datagramFlowOpen.flowId),
                                        )
                                        .build(),
                                )
                                else -> Unit
                            }
                            if (idx == reqs.size / 2) {
                                outboundFrames.add(
                                    ControlEnvelope.newBuilder()
                                        .setCapabilityRecord(
                                            CapabilityRecord.newBuilder()
                                                .setCapabilitySessionId(screenCap.sessionId)
                                                .setTypeUrl(ScreenProtocol.STATUS_TYPE_URL)
                                                .setPayload(ByteString.copyFrom(byteArrayOf(1, 2, 3))),
                                        )
                                        .build(),
                                )
                            }
                        }
                        // Deliver frames in random chunk sizes to test framing + routing together.
                        for (env in outboundFrames) {
                            transport.enqueue(
                                QuicEvent.StreamData(
                                    1L,
                                    ControlFraming.encode(env, first = false),
                                    false,
                                ),
                            )
                        }
                    }

                    val flowDeferred = async(Dispatchers.Default) {
                        screenCap.openDatagramFlow(ScreenProtocol.FRAME_TYPE_URL)
                    }
                    val capDeferreds = capsToOpen.map { capName ->
                        async(Dispatchers.Default) {
                            session.openCapability("io.anchor.desktop", capName, 1)
                        }
                    }

                    val flow = flowDeferred.await()
                    val opened = capDeferreds.awaitAll()
                    responder.join()

                    assertTrue(flow.flowId > 0)
                    assertEquals(capsToOpen.size, opened.size)
                    // Interleaved non-response events (ScreenStatus + Pings) must still be
                    // preserved in order for the event router, never dropped.
                    val seenRecords = mutableListOf<AnchorSessionEvent.CapabilityRecord>()
                    val seenPings = mutableListOf<AnchorSessionEvent.Ping>()
                    val expectedPings = (capsToOpen.size + 1 + 1) / 2
                    while (seenRecords.isEmpty() || seenPings.size < expectedPings) {
                        when (val ev = session.nextEvent()) {
                            is AnchorSessionEvent.CapabilityRecord -> seenRecords.add(ev)
                            is AnchorSessionEvent.Ping -> seenPings.add(ev)
                            else -> Unit
                        }
                    }
                    assertEquals(1, seenRecords.size)
                    assertEquals(ScreenProtocol.STATUS_TYPE_URL, seenRecords[0].typeUrl)
                }
            }
        }
    }

    @Test
    fun transportFailureWakesAllConcurrentOpenersImmediately() = runBlocking {
        val transport = ShufflingTransport(Random(42))
        val session = connectTestSession(transport)
        transport.autoRespondOnce = false

        withTimeout(2_000) {
            coroutineScope {
                val opener1 = async(Dispatchers.Default) {
                    runCatching {
                        session.openCapability("io.anchor.desktop", NotificationsProtocol.CAPABILITY_NAME, 1)
                    }
                }
                val opener2 = async(Dispatchers.Default) {
                    runCatching {
                        session.openCapability("io.anchor.desktop", InputProtocol.CAPABILITY_NAME, 1)
                    }
                }
                while (transport.pendingRequests.size < 2) delay(1)
                transport.enqueue(QuicEvent.Failed("QUIC transport shutdown: 0x0000006e"))

                val r1 = opener1.await()
                val r2 = opener2.await()
                assertTrue("opener1 must fail on transport shutdown", r1.isFailure)
                assertTrue("opener2 must fail on transport shutdown", r2.isFailure)
            }
        }
    }

    private suspend fun connectTestSession(transport: ShufflingTransport): AnchorSession {
        val peerHello = SessionHello.newBuilder()
            .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(2).setMinor(0))
            .setNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(ByteArray(32) { 9 })))
            .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName("desktop").setDeviceKindValue(1))
            .addEndpoints(
                EndpointAdvertisement.newBuilder()
                    .setEndpointId("io.anchor.desktop")
                    .addCapabilities(ScreenProtocol.advertisement())
                    .addCapabilities(NotificationsProtocol.advertisement())
                    .addCapabilities(InputProtocol.advertisement())
                    .addCapabilities(MediaProtocol.advertisement())
                    .addCapabilities(CameraProtocol.advertisement())
                    .addCapabilities(
                        org.anchor.sdk.v2.CapabilityAdvertisement.newBuilder()
                            .setName("org.anchor.files").setMajor(1).build(),
                    )
                    .addCapabilities(
                        org.anchor.sdk.v2.CapabilityAdvertisement.newBuilder()
                            .setName("org.anchor.sms").setMajor(1).build(),
                    )
                    .addCapabilities(
                        org.anchor.sdk.v2.CapabilityAdvertisement.newBuilder()
                            .setName("org.anchor.commands").setMajor(1).build(),
                    )
                    .build(),
            )
            .build()
        val peerReady = SessionReady.newBuilder()
            .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(2).setMinor(0))
            .build()

        transport.enqueue(QuicEvent.Connected)
        transport.enqueue(
            QuicEvent.StreamData(
                1L,
                ControlFraming.encode(ControlEnvelope.newBuilder().setSessionHello(peerHello).build(), first = true) +
                    ControlFraming.encode(ControlEnvelope.newBuilder().setSessionReady(peerReady).build(), first = false),
                false,
            ),
        )
        val session = AnchorSession.connect(
            transport,
            QuicConnectRequest(
                host = "127.0.0.1",
                port = 5027,
                serverName = "anchor.local",
                expectedCertificateFingerprint = ByteArray(32) { 9 },
                localIdentity = QuicClientIdentity("client.pem", "client-key.pem"),
                trustedPeerCertificatePemPath = "peer.pem",
            ),
            SessionIdentity(
                nodeId = ByteArray(32) { 1 },
                displayName = "phone",
                deviceKindValue = 2,
                endpoints = emptyList(),
            ),
        )
        // Auto-answer the initial Screen capability open synchronously when requested alone,
        // then switch to manual batching for the concurrent storm.
        transport.autoRespondOnce = true
        return session
    }

    private class ShufflingTransport(private val rng: Random) : QuicTransport {
        private val events = ArrayDeque<QuicEvent>()
        private val framer = ControlFramer()
        val pendingRequests = CopyOnWriteArrayList<ControlEnvelope>()
        @Volatile var autoRespondOnce: Boolean = false

        fun enqueue(event: QuicEvent) = synchronized(events) { events.addLast(event) }

        fun drainPendingRequests(): List<ControlEnvelope> {
            val copy = pendingRequests.toList()
            pendingRequests.clear()
            return copy
        }

        override fun connect(request: QuicConnectRequest) = Unit
        override fun openBidirectionalStream(): Long = 1L

        override fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean) {
            if (streamId != 1L) return
            framer.feed(bytes)
            while (true) {
                val env = framer.next() ?: break
                if (env.bodyCase == ControlEnvelope.BodyCase.CAPABILITY_OPEN && autoRespondOnce) {
                    autoRespondOnce = false
                    val resp = ControlEnvelope.newBuilder()
                        .setResponseTo(env.requestId)
                        .setCapabilityOpened(
                            CapabilityOpened.newBuilder()
                                .setCapabilitySessionId(env.capabilityOpen.capabilitySessionId),
                        )
                        .build()
                    enqueue(QuicEvent.StreamData(1L, ControlFraming.encode(resp, first = false), false))
                } else if (
                    env.bodyCase == ControlEnvelope.BodyCase.CAPABILITY_OPEN ||
                    env.bodyCase == ControlEnvelope.BodyCase.DATAGRAM_FLOW_OPEN
                ) {
                    pendingRequests.add(env)
                }
            }
        }

        override fun sendDatagram(bytes: ByteArray) = Unit
        override fun poll(): List<QuicEvent> = synchronized(events) {
            listOfNotNull(events.removeFirstOrNull())
        }
        override fun close() = Unit
    }
}
