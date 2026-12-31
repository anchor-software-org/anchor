package org.anchor.sdk

import com.google.protobuf.ByteString
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.anchor.sdk.v2.CapabilityOpened
import org.anchor.sdk.v2.CapabilityClose
import org.anchor.sdk.v2.CapabilityRecord
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.DatagramFlowOpened
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PairingApprove
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.Ping
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.SessionClose
import org.anchor.sdk.v2.SessionHello
import org.anchor.sdk.v2.SessionReady
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AnchorSessionRoutingTest {
    @Test
    fun waitingReadersEachGetTheirOwnVideoFilesClipboardAndHeartbeat() = runBlocking {
        val transport = ScriptedTransport()
        val endpoint = ScreenProtocol.endpointAdvertisement().toBuilder()
            .addCapabilities(FilesProtocol.advertisement())
            .addCapabilities(ClipboardProtocol.advertisement())
            .addCapabilities(InputProtocol.advertisement()).build()
        val session = connectSession(transport, endpoint)
        val screen = session.openCapability(endpoint.endpointId, ScreenProtocol.CAPABILITY_NAME, 1)
        val flow = screen.openDatagramFlow(ScreenProtocol.FRAME_TYPE_URL)
        val files = session.openCapability(endpoint.endpointId, FilesProtocol.CAPABILITY_NAME, 1)
        val clipboard = session.openCapability(endpoint.endpointId, ClipboardProtocol.CAPABILITY_NAME, 1)
        val input = session.openCapability(endpoint.endpointId, InputProtocol.CAPABILITY_NAME, 1)
        val header = StreamHeaderFraming.encode(files.sessionId, FilesProtocol.CONTENT_STREAM_TYPE_URL)
        val packets = VideoFrameProtocol.fragment(
            VideoFrameProtocol.KIND_SCREEN, 0, screen.sessionId, flow.flowId, 1, 0, 1, ByteArray(1500) { it.toByte() },
        )
        val publish = CapabilityRecord.newBuilder().setCapabilitySessionId(clipboard.sessionId)
            .setTypeUrl(ClipboardProtocol.PUBLISH_TYPE_URL)
            .setPayload(ByteString.copyFrom(ClipboardProtocol.encodeText(ByteArray(32), 1, "hello")))
        val control = ControlFraming.encode(ControlEnvelope.newBuilder().setCapabilityRecord(publish).build(), false) +
            ControlFraming.encode(ControlEnvelope.newBuilder().setPing(Ping.newBuilder().setNonce(42)).build(), false)

        withTimeout(2_000) {
            // Both readers are already waiting when the screen starts, just as on Android.
            val file = async(start = CoroutineStart.UNDISPATCHED) { session.acceptStream() }
            val video = async(start = CoroutineStart.UNDISPATCHED) { flow.receive() }
            transport.enqueue(QuicEvent.StreamData(41, header.copyOf(1), false))
            transport.enqueue(QuicEvent.Datagram(packets.first()))
            transport.enqueue(QuicEvent.StreamData(1, control, false))
            transport.enqueue(QuicEvent.StreamData(41, header.drop(1).toByteArray() + byteArrayOf(1, 2), false))
            transport.enqueue(QuicEvent.Datagram(packets.last()))
            transport.enqueue(QuicEvent.StreamData(41, byteArrayOf(3, 4), true))

            val record = session.nextEvent() as AnchorSessionEvent.CapabilityRecord
            assertEquals("hello", ClipboardProtocol.decodePublish(record.payload).text)
            val ping = session.nextEvent() as AnchorSessionEvent.Ping
            session.sendPong(ping.nonce)
            assertEquals(42L, transport.sentEnvelopes.last().pong.nonce)
            input.sendRecord(InputProtocol.KEY_TYPE_URL, InputProtocol.encodeKey(4, true))
            assertEquals(input.sessionId, transport.sentEnvelopes.last().capabilityRecord.capabilitySessionId)
            assertArrayEquals(packets.first(), video.await())
            assertArrayEquals(packets.last(), flow.receive())
            val accepted = file.await()
            assertEquals(files.sessionId, accepted.capabilitySessionId)
            val first = accepted.stream.receive()
            val last = accepted.stream.receive()
            assertFalse(first.finished)
            assertTrue(last.finished)
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), first.bytes + last.bytes)

            val nextFile = async(start = CoroutineStart.UNDISPATCHED) { session.acceptStream() }
            transport.enqueue(QuicEvent.StreamData(45, header + byteArrayOf(5), true))
            assertArrayEquals(byteArrayOf(5), nextFile.await().stream.receive().bytes)
            val queues = session.queueMetrics()
            assertEquals(0L, queues.droppedDatagrams)
            assertEquals(queues.enqueuedItems, queues.dequeuedItems)
        }
    }

    @Test
    fun cancellingAnIdleVideoReadDoesNotStrandAWaitingFileReader() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport, ScreenProtocol.endpointAdvertisement())
        val screen = session.openCapability(ScreenProtocol.ENDPOINT_ID, ScreenProtocol.CAPABILITY_NAME, 1)
        val flow = screen.openDatagramFlow(ScreenProtocol.FRAME_TYPE_URL)
        withTimeout(2_000) {
            val accept = async(start = CoroutineStart.UNDISPATCHED) { expectSessionFailure { session.acceptStream() } }
            val video = async(start = CoroutineStart.UNDISPATCHED) { flow.receive() }
            video.cancelAndJoin()
            transport.enqueue(QuicEvent.Closed(0, "peer closed"))
            assertEquals("QUIC transport closed", accept.await().message)
        }
    }

    @Test
    fun anIdleSessionLeavesTheTransportAloneUntilItIsWoken() = runBlocking {
        val transport = ScriptedTransport(wakes = true)
        val session = connectSession(transport)
        withTimeout(2_000) {
            val event = async(start = CoroutineStart.UNDISPATCHED) { session.nextEvent() }
            val stream = async(start = CoroutineStart.UNDISPATCHED) { runCatching { session.acceptStream() } }
            delay(100)
            val polls = transport.polls
            delay(200)
            assertEquals(polls, transport.polls)

            transport.enqueue(ping(7))
            assertEquals(AnchorSessionEvent.Ping(7), event.await())

            session.close()
            assertTrue(stream.await().isFailure)
            assertTrue(runCatching { session.nextEvent() }.isFailure)
        }
    }

    @Test
    fun aStreamForNothingWeOpenedIsDroppedOnItsOwn() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport)
        val clipboard = session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )
        val type = ClipboardProtocol.PNG_STREAM_TYPE_URL
        withTimeout(2_000) {
            transport.enqueue(QuicEvent.StreamData(41, StreamHeaderFraming.encode(999, type) + byteArrayOf(1), false))
            transport.enqueue(QuicEvent.StreamData(41, byteArrayOf(2), true))
            transport.enqueue(
                QuicEvent.StreamData(45, StreamHeaderFraming.encode(clipboard.sessionId, type) + byteArrayOf(3), true),
            )
            transport.enqueue(ping(8))
            assertArrayEquals(byteArrayOf(3), session.acceptStream().stream.receive().bytes)
            assertEquals(AnchorSessionEvent.Ping(8), session.nextEvent())
        }
    }

    @Test
    fun whatArrivedBeforeTheCloseIsStillRead() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport)
        transport.enqueue(ping(9))
        transport.enqueue(QuicEvent.Closed(3, "bye"))
        withTimeout(2_000) {
            delay(50)
            assertEquals(AnchorSessionEvent.Ping(9), session.nextEvent())
            assertEquals(AnchorSessionEvent.SessionClosed(3), session.nextEvent())
        }
    }

    @Test
    fun whatArrivedTogetherWithTheEndIsStillRead() = runBlocking {
        withTimeout(2_000) {
            val closed = ScriptedTransport()
            val closing = connectSession(closed)
            closed.enqueue(ping(1), ping(2), QuicEvent.Closed(3, "bye"))
            assertEquals(AnchorSessionEvent.Ping(1), closing.nextEvent())
            assertEquals(AnchorSessionEvent.Ping(2), closing.nextEvent())
            assertEquals(AnchorSessionEvent.SessionClosed(3), closing.nextEvent())

            val failed = ScriptedTransport()
            val failing = connectSession(failed)
            failed.enqueue(ping(1), ping(2), QuicEvent.Failed("the network went away"))
            assertEquals(AnchorSessionEvent.Ping(1), failing.nextEvent())
            assertEquals(AnchorSessionEvent.Ping(2), failing.nextEvent())
            assertEquals("the network went away", expectSessionFailure { failing.nextEvent() }.message)
        }
    }

    @Test
    fun nothingWaitsForAnAnswerAfterThePeerSaysItIsClosing() = runBlocking {
        val transport = ScriptedTransport().apply { answers = false }
        val session = connectSession(transport)
        suspend fun open() = expectSessionFailure {
            session.openCapability(ClipboardProtocol.ENDPOINT_ID, ClipboardProtocol.CAPABILITY_NAME, 1)
        }
        withTimeout(2_000) {
            val waiting = async(start = CoroutineStart.UNDISPATCHED) { open() }
            val close = ControlEnvelope.newBuilder().setSessionClose(SessionClose.newBuilder().setReasonValue(1)).build()
            transport.enqueue(QuicEvent.StreamData(1, ControlFraming.encode(close, false), false))
            waiting.await()
            open()
            assertEquals(AnchorSessionEvent.SessionClosed(1), session.nextEvent())
        }
    }

    private fun ping(nonce: Long) = QuicEvent.StreamData(
        1,
        ControlFraming.encode(ControlEnvelope.newBuilder().setPing(Ping.newBuilder().setNonce(nonce)).build(), false),
        false,
    )

    @Test
    fun remotelyClosedCapabilityHandleCannotSendAnotherRecord() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport)
        val capability = session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )
        transport.enqueue(
            QuicEvent.StreamData(
                1,
                ControlFraming.encode(
                    ControlEnvelope.newBuilder().setCapabilityClose(
                        CapabilityClose.newBuilder().setCapabilitySessionId(capability.sessionId),
                    ).build(),
                    first = false,
                ),
                false,
            ),
        )
        assertTrue(session.nextEvent() is AnchorSessionEvent.CapabilityClosed)

        expectSessionFailure {
            capability.sendRecord(ClipboardProtocol.PUBLISH_TYPE_URL, "after-close".encodeToByteArray())
        }

        assertFalse(
            "a remotely closed capability must not send another record",
            transport.sentEnvelopes.any {
                it.bodyCase == ControlEnvelope.BodyCase.CAPABILITY_RECORD
            },
        )
    }

    @Test
    fun pairingSessionRequiresAnUnpinnedBootstrapRequest() = runBlocking {
        val transport = ScriptedTransport()
        transport.enqueue(QuicEvent.Connected)

        val error = try {
            AnchorPairingSession.connect(
                transport,
                request(),
                PairingHello(
                    nodeId = ByteArray(32) { 1 },
                    displayName = "phone",
                    deviceKindValue = 2,
                    transcriptHash = ByteArray(32) { 2 },
                ),
                timeoutMs = 100,
            )
            null
        } catch (failure: IllegalArgumentException) {
            failure
        }

        assertTrue("pairing must reject a normal pinned connection request", error != null)
        assertEquals(0, transport.connectCalls)
    }

    @Test
    fun pairingApprovalMustBeForThisRequestAndFromThisDevice() = runBlocking {
        val transcript = ByteArray(32) { 2 }
        assertArrayEquals(DESKTOP_CERTIFICATE, approve(transcript, DESKTOP_CERTIFICATE).certificateDer)

        for ((hash, certificate) in listOf(
            ByteArray(31) to DESKTOP_CERTIFICATE,
            ByteArray(32) { 3 } to DESKTOP_CERTIFICATE,
            transcript to ByteArray(0),
            transcript to byteArrayOf(9),
        )) {
            val error = expectSessionFailure { approve(hash, certificate) }
            assertTrue(error.message!!.contains("pairing approval"))
        }
    }

    private suspend fun approve(hash: ByteArray, certificate: ByteArray): PairingResolution.Approved {
        val transport = ScriptedTransport()
        transport.enqueue(QuicEvent.Connected)
        val pairing = AnchorPairingSession.connect(
            transport,
            pairingRequest(),
            PairingHello(
                nodeId = ByteArray(32) { 1 },
                displayName = "phone",
                deviceKindValue = 2,
                transcriptHash = ByteArray(32) { 2 },
            ),
            timeoutMs = 100,
        )
        val approval = ControlEnvelope.newBuilder().setPairingApprove(
            PairingApprove.newBuilder()
                .setTranscriptHash(com.google.protobuf.ByteString.copyFrom(hash))
                .setApproverCertificateDer(com.google.protobuf.ByteString.copyFrom(certificate)),
        ).build()
        transport.enqueue(QuicEvent.StreamData(1, ControlFraming.encode(approval, first = true), false))
        return pairing.awaitResolution(timeoutMs = 100) as PairingResolution.Approved
    }

    @Test
    fun pairingCloseIsReportedImmediatelyWhileAwaitingApproval() = runBlocking {
        val transport = ScriptedTransport()
        transport.enqueue(QuicEvent.Connected)
        val pairing = AnchorPairingSession.connect(
            transport,
            pairingRequest(),
            PairingHello(
                nodeId = ByteArray(32) { 1 },
                displayName = "phone",
                deviceKindValue = 2,
                transcriptHash = ByteArray(32) { 2 },
            ),
            timeoutMs = 100,
        )
        transport.enqueue(QuicEvent.Closed(23, "desktop stopped pairing"))

        val error = expectSessionFailure { pairing.awaitResolution(timeoutMs = 100) }
        assertEquals("pairing connection closed: desktop stopped pairing", error.message)
    }

    @Test
    fun abandonedClipboardStreamReleasesChunksAndAllowsNextImage() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport)
        val capability = session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )
        val header = StreamHeaderFraming.encode(capability.sessionId, ClipboardProtocol.PNG_STREAM_TYPE_URL)
        transport.enqueue(QuicEvent.StreamData(41, header + ByteArray(128), false))
        session.acceptStream().stream.discardIncoming()
        transport.enqueue(QuicEvent.StreamData(41, ByteArray(256), true))
        transport.enqueue(QuicEvent.StreamData(45, header + byteArrayOf(7), true))
        assertArrayEquals(byteArrayOf(7), session.acceptStream().stream.receive().bytes)
        assertEquals(0L, session.queueMetrics().streamQueueBytes.toLong())
    }

    @Test
    fun finishedReliableStreamDoesNotDeliverDataAfterItsFin() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport)
        val capability = session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )
        val header = StreamHeaderFraming.encode(capability.sessionId, ClipboardProtocol.PUBLISH_TYPE_URL)
        transport.enqueue(QuicEvent.StreamData(41, header + "last".encodeToByteArray(), finished = true))
        val accepted = session.acceptStream()
        assertEquals(capability.sessionId, accepted.capabilitySessionId)
        assertEquals(ClipboardProtocol.PUBLISH_TYPE_URL, accepted.payloadTypeUrl)
        assertEquals("last", accepted.stream.receive().bytes.decodeToString())
        transport.enqueue(QuicEvent.StreamData(41, "after-fin".encodeToByteArray(), finished = false))

        val failure = try {
            withTimeout(100) { accepted.stream.receive() }
            null
        } catch (error: AnchorSessionException) {
            error
        }
        assertTrue("a stream must reject data after FIN", failure != null)
    }

    @Test
    fun symmetricAcceptAssignsEvenIdsAndAcceptsInBandStream() = runBlocking {
        val transport = ScriptedTransport()
        transport.enqueue(
            QuicEvent.StreamData(
                0,
                ControlFraming.encode(peerHello(), first = true) +
                    ControlFraming.encode(sessionReady(major = 2, minor = 0), first = false),
                false,
            ),
        )
        val session = AnchorSession.accept(
            AcceptedQuicConnection(transport, ByteArray(32) { 5 }, controlStreamId = 0),
            SessionIdentity(ByteArray(32) { 2 }, "tablet", 3, listOf(ClipboardProtocol.endpointAdvertisement())),
            timeoutMs = 100,
        )
        val capability = session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )
        assertEquals(2L, capability.sessionId)
    }

    @Test
    fun closedDatagramFlowCannotSendAnotherDatagram() = runBlocking {
        val transport = ScriptedTransport()
        val session = connectSession(transport, CameraProtocol.endpointAdvertisement())
        val capability = session.openCapability(
            CameraProtocol.ENDPOINT_ID,
            CameraProtocol.CAPABILITY_NAME,
            CameraProtocol.CAPABILITY_MAJOR,
        )
        val flow = capability.openDatagramFlow(CameraProtocol.FRAME_TYPE_URL)

        flow.close()
        val error = try {
            flow.send(byteArrayOf(1, 2, 3))
            null
        } catch (failure: IllegalStateException) {
            failure
        }

        assertTrue(
            "a flow closed on the control plane must not put a datagram on the transport",
            error != null && transport.sentDatagrams.isEmpty(),
        )
    }

    @Test
    fun connectionFailureFromTheFirstPollIsReportedInsteadOfTimingOut() = runBlocking {
        val transport = ScriptedTransport()
        transport.enqueue(QuicEvent.Failed("certificate rejected"))

        val error = expectSessionFailure {
            AnchorSession.connect(
                transport,
                request(),
                SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList()),
                timeoutMs = 20,
            )
        }

        assertEquals("certificate rejected", error.message)
    }

    @Test
    fun connectionCloseDuringTheControlHandshakeIsReportedInsteadOfTimingOut() = runBlocking {
        val transport = ScriptedTransport()
        transport.enqueue(QuicEvent.Connected)
        transport.enqueue(QuicEvent.Closed(42, "peer rejected the session"))

        val error = expectSessionFailure {
            AnchorSession.connect(
                transport,
                request(),
                SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList()),
                timeoutMs = 20,
            )
        }

        assertEquals("QUIC transport closed: peer rejected the session", error.message)
    }

    @Test
    fun futureSessionReadyMinorCannotMakeTheSessionUsable() = runBlocking {
        val transport = ScriptedTransport()
        val controlStreamId = 1L
        transport.enqueue(QuicEvent.Connected)
        transport.enqueue(
            QuicEvent.StreamData(
                controlStreamId,
                ControlFraming.encode(peerHello(), first = true) +
                    ControlFraming.encode(sessionReady(major = 2, minor = 1), first = false),
                false,
            ),
        )

        val error = expectSessionFailure {
            AnchorSession.connect(
                transport,
                request(),
                SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList()),
                timeoutMs = 100,
            )
        }

        assertEquals("unsupported protocol version", error.message)
    }

    @Test
    fun unadvertisedRecordTypeIsNeverExposedAsCapabilityEvent() = runBlocking {
        val transport = ScriptedTransport()
        val controlStreamId = 1L
        val peerHello = peerHello()
        val peerReady = sessionReady(major = 2, minor = 0)
        transport.enqueue(QuicEvent.Connected)
        transport.enqueue(
            QuicEvent.StreamData(
                controlStreamId,
                ControlFraming.encode(peerHello, first = true) + ControlFraming.encode(peerReady, first = false),
                false,
            ),
        )

        val session = AnchorSession.connect(
            transport,
            request(),
            SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList()),
            timeoutMs = 100,
        )
        session.openCapability(
            ClipboardProtocol.ENDPOINT_ID,
            ClipboardProtocol.CAPABILITY_NAME,
            ClipboardProtocol.CAPABILITY_MAJOR,
        )

        val malicious = ControlEnvelope.newBuilder().setCapabilityRecord(
            org.anchor.sdk.v2.CapabilityRecord.newBuilder()
                .setCapabilitySessionId(1)
                .setTypeUrl(MediaProtocol.STATE_TYPE_URL)
                .setPayload(com.google.protobuf.ByteString.copyFrom(byteArrayOf(0))),
        ).build()
        transport.enqueue(
            QuicEvent.StreamData(
                controlStreamId,
                ControlFraming.encode(malicious, first = false),
                false,
            ),
        )

        expectSessionFailure {
            session.nextEvent()
            Unit
        }
        Unit
    }

    @Test
    fun peerCatalogLookupAndOpenIfAdvertisedSupportsCustomCapabilities() = runBlocking {
        val customTypeUrl = "type.googleapis.com/dev.anchor.test.echo.v1.Echo"
        val customCap = org.anchor.sdk.v2.CapabilityAdvertisement.newBuilder()
            .setName("dev.anchor.test.echo")
            .setMajor(1)
            .addRecordTypeUrls(customTypeUrl)
            .setSupportsDatagrams(false)
            .build()
        val endpoint = EndpointAdvertisement.newBuilder()
            .setEndpointId("io.anchor.desktop")
            .addCapabilities(ClipboardProtocol.advertisement())
            .addCapabilities(customCap)
            .build()
        val transport = ScriptedTransport()
        val session = connectSession(transport, endpoint)

        assertTrue(session.peer.advertises("io.anchor.desktop", ClipboardProtocol.CAPABILITY_NAME, 1))
        assertTrue(session.peer.advertises(null, "dev.anchor.test.echo", 1))
        assertFalse(session.peer.advertises("io.anchor.desktop", "dev.anchor.test.echo", 2))
        assertFalse(session.peer.advertises("io.anchor.other", "dev.anchor.test.echo", 1))
        assertFalse(session.peer.advertises("io.anchor.desktop", ScreenProtocol.CAPABILITY_NAME, 1))

        val envelopesBefore = transport.sentEnvelopes.size
        val missing = session.openCapabilityIfAdvertised(
            "io.anchor.desktop",
            ScreenProtocol.CAPABILITY_NAME,
            1,
        )
        assertEquals(null, missing)
        assertEquals(envelopesBefore, transport.sentEnvelopes.size)

        val custom = session.openCapabilityIfAdvertised(
            "io.anchor.desktop",
            "dev.anchor.test.echo",
            1,
        )
        assertTrue(custom != null)
        custom!!.sendRecord(customTypeUrl, byteArrayOf(1, 2, 3))
        assertEquals(customTypeUrl, transport.sentEnvelopes.last().capabilityRecord.typeUrl)
        assertArrayEquals(byteArrayOf(1, 2, 3), transport.sentEnvelopes.last().capabilityRecord.payload.toByteArray())
    }

    private fun request() = QuicConnectRequest(
        host = "192.0.2.1",
        port = 4242,
        serverName = "anchor.test",
        expectedCertificateFingerprint = ByteArray(32),
        localIdentity = QuicClientIdentity("client.pem", "client-key.pem"),
        trustedPeerCertificatePemPath = "peer.pem",
    )

    private fun pairingRequest() = QuicConnectRequest(
        host = "192.0.2.1",
        port = 4242,
        serverName = "anchor.test",
        expectedCertificateFingerprint = ByteArray(0),
        localIdentity = QuicClientIdentity("client.pem", "client-key.pem"),
        trustedPeerCertificatePemPath = "",
        pairingBootstrap = true,
    )

    private fun peerHello(): ControlEnvelope = ControlEnvelope.newBuilder().setSessionHello(
        SessionHello.newBuilder()
            .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(2).setMinor(0))
            .setNodeId(NodeId.newBuilder().setValue(com.google.protobuf.ByteString.copyFrom(ByteArray(32) { 9 })))
            .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName("scripted peer").setDeviceKindValue(2))
            .addEndpoints(ClipboardProtocol.endpointAdvertisement())
            .build(),
    ).build()

    private suspend fun connectSession(
        transport: ScriptedTransport,
        endpoint: EndpointAdvertisement = ClipboardProtocol.endpointAdvertisement(),
    ): AnchorSession {
        transport.enqueue(QuicEvent.Connected)
        transport.enqueue(
            QuicEvent.StreamData(
                1,
                ControlFraming.encode(peerHello(endpoint), first = true) +
                    ControlFraming.encode(sessionReady(major = 2, minor = 0), first = false),
                false,
            ),
        )
        return AnchorSession.connect(
            transport,
            request(),
            SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList()),
            timeoutMs = 100,
        )
    }

    private fun peerHello(endpoint: EndpointAdvertisement): ControlEnvelope = ControlEnvelope.newBuilder().setSessionHello(
        SessionHello.newBuilder()
            .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(2).setMinor(0))
            .setNodeId(NodeId.newBuilder().setValue(com.google.protobuf.ByteString.copyFrom(ByteArray(32) { 9 })))
            .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName("scripted peer").setDeviceKindValue(2))
            .addEndpoints(endpoint)
            .build(),
    ).build()

    private fun sessionReady(major: Int, minor: Int): ControlEnvelope =
        ControlEnvelope.newBuilder().setSessionReady(
            SessionReady.newBuilder()
                .setProtocolVersion(ProtocolVersion.newBuilder().setMajor(major).setMinor(minor))
                .build(),
        ).build()

    private suspend fun expectSessionFailure(block: suspend () -> Unit): AnchorSessionException {
        try {
            block()
        } catch (error: AnchorSessionException) {
            return error
        }
        throw AssertionError("expected the session operation to fail")
    }

    /** With [wakes], it says when there is something to poll, as the real one does. */
    private class ScriptedTransport(private val wakes: Boolean = false) : QuicTransport {
        private val wakeups = Channel<Unit>(Channel.CONFLATED)
        @Volatile var polls = 0
        private val incoming = ArrayDeque<List<QuicEvent>>()
        private val sentControl = ControlFramer()
        val sentDatagrams = mutableListOf<ByteArray>()
        val sentEnvelopes = mutableListOf<ControlEnvelope>()
        var connectCalls = 0
        @Volatile var answers = true

        /** One poll returns all of [events]. */
        fun enqueue(vararg events: QuicEvent) {
            synchronized(incoming) { incoming.addLast(events.toList()) }
            wakeups.trySend(Unit)
        }

        override suspend fun awaitEvents() = if (wakes) wakeups.receive() else super.awaitEvents()

        override fun connect(request: QuicConnectRequest) {
            connectCalls++
        }

        override fun peerCertificateDer() = DESKTOP_CERTIFICATE

        override fun openBidirectionalStream(): Long = 1

        override fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean) {
            sentControl.feed(bytes)
            while (true) {
                val envelope = sentControl.next() ?: return
                sentEnvelopes += envelope
                if (!answers) continue
                if (envelope.bodyCase == ControlEnvelope.BodyCase.CAPABILITY_OPEN) {
                    enqueue(
                        QuicEvent.StreamData(
                            streamId,
                            ControlFraming.encode(
                                ControlEnvelope.newBuilder().setResponseTo(envelope.requestId)
                                    .setCapabilityOpened(
                                        CapabilityOpened.newBuilder()
                                            .setCapabilitySessionId(envelope.capabilityOpen.capabilitySessionId),
                                    )
                                    .build(),
                                first = false,
                            ),
                            false,
                        ),
                    )
                }
                if (envelope.bodyCase == ControlEnvelope.BodyCase.DATAGRAM_FLOW_OPEN) {
                    enqueue(
                        QuicEvent.StreamData(
                            streamId,
                            ControlFraming.encode(
                                ControlEnvelope.newBuilder().setResponseTo(envelope.requestId)
                                    .setDatagramFlowOpened(
                                        DatagramFlowOpened.newBuilder()
                                            .setFlowId(envelope.datagramFlowOpen.flowId),
                                    )
                                    .build(),
                                first = false,
                            ),
                            false,
                        ),
                    )
                }
            }
        }

        override fun sendDatagram(bytes: ByteArray) {
            sentDatagrams += bytes.copyOf()
        }

        override fun poll(): List<QuicEvent> = synchronized(incoming) {
            polls++
            if (incoming.isEmpty()) emptyList() else incoming.removeFirst()
        }

        override fun close() = Unit
    }
}

private val DESKTOP_CERTIFICATE = byteArrayOf(4, 5, 6)
