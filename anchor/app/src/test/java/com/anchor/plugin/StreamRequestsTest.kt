package com.anchor.plugin

import com.anchor.core.MessageBroker
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.ScreenProtocol
import org.anchor.sdk.ScreenProtocol.StartOutcome
import org.anchor.sdk.v2.capabilities.screen.ScreenStartReply
import org.anchor.sdk.v2.capabilities.screen.ScreenStartRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Every request ends in one answer that is true, and none keeps a later one from working. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class StreamRequestsTest {
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default.limitedParallelism(1))
    private val video = VideoPlugin(MessageBroker())
    private val screen = FakeScreen()
    private val requests = StreamRequests(video, scope, screen, openMs = 300, pictureMs = 1_000)
    private val answers = Channel<Pair<Long, StartOutcome>>(Channel.UNLIMITED)

    private inner class FakeScreen : StreamScreenOpener {
        @Volatile var mayOpen = true
        @Volatile var mayNotify = true
        @Volatile var asking = false

        override fun open() {
            if (mayOpen) appear()
        }

        override fun askToOpen(): Boolean {
            asking = mayNotify
            return mayNotify
        }

        override fun stopAsking() {
            asking = false
        }

        fun appear() {
            video.fill("_hasSurface", true)
            requests.onScreenOpened()
        }
    }

    init {
        connect()
    }

    @After
    fun stop() = scope.cancel()

    private fun VideoPlugin.read(field: String): Any? =
        javaClass.getDeclaredField(field).apply { isAccessible = true }.get(this)

    private fun VideoPlugin.fill(field: String, value: Any?) {
        @Suppress("UNCHECKED_CAST")
        (read(field) as MutableStateFlow<Any?>).value = value
    }

    private fun VideoPlugin.setStatus(status: String) = (read("stream") as StreamState).setStatus(status)

    private fun connect() = requests.attachSdkSession { _, payload ->
        val reply = ScreenStartReply.parseFrom(payload)
        answers.send(reply.requestId to StartOutcome.valueOf(reply.outcome.name.removePrefix("SCREEN_START_OUTCOME_")))
    }

    private fun record(typeUrl: String, payload: ByteArray = ByteArray(0)) =
        requests.handleSdkRecord(AnchorSessionEvent.CapabilityRecord(1, typeUrl, payload))

    private fun ask(id: Long) =
        record(ScreenProtocol.START_REQUEST_TYPE_URL, ScreenStartRequest.newBuilder().setRequestId(id).build().toByteArray())

    private fun stopFromPc() = record(ScreenProtocol.STOP_TYPE_URL, ScreenProtocol.encodeStop())

    private suspend fun expect(id: Long, outcome: StartOutcome) =
        assertEquals(id to outcome, withTimeout(5_000) { answers.receive() })

    private suspend fun expectNothingMore() = assertNull(withTimeoutOrNull(300) { answers.receive() })

    private suspend fun awaitStatus(status: String) = withTimeout(5_000) { video.streamStatus.first { it == status } }

    private fun pictureArrives() {
        video.setStatus("streaming")
        video.fill("_showsPicture", true)
    }

    private suspend fun startsNormally(id: Long) {
        ask(id)
        expect(id, StartOutcome.RECEIVED)
        awaitStatus("starting")
        pictureArrives()
        expect(id, StartOutcome.PLAYING)
    }

    @Test
    fun aStartSucceedsOnceThereIsAPicture() = runBlocking {
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        awaitStatus("starting")
        // The PC says it is streaming before it has captured anything.
        video.setStatus("streaming")
        expectNothingMore()
        video.fill("_showsPicture", true)
        expect(1, StartOutcome.PLAYING)
        assertTrue(video.hasSurface.value)
    }

    @Test
    fun askingAgainWhileStreamingChangesNothing() = runBlocking {
        startsNormally(1)
        ask(2)
        expect(2, StartOutcome.RECEIVED)
        expect(2, StartOutcome.PLAYING)
        assertEquals("streaming", video.streamStatus.value)
    }

    @Test
    fun askingTwiceAtOnceStartsOneStream() = runBlocking {
        ask(1)
        ask(2)
        awaitStatus("starting")
        pictureArrives()
        val all = withTimeout(5_000) { List(4) { answers.receive() } }
        for (id in 1L..2L) {
            assertEquals(listOf(StartOutcome.RECEIVED, StartOutcome.PLAYING), all.filter { it.first == id }.map { it.second })
        }
    }

    @Test
    fun inTheBackgroundItAsksForATapAndThenStarts() = runBlocking {
        screen.mayOpen = false
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        expect(1, StartOutcome.NEEDS_TAP)
        assertTrue(screen.asking)
        assertEquals("idle", video.streamStatus.value)

        // Opening the app some other way isn't agreeing to the stream.
        video.fill("_hasSurface", true)
        assertNull(withTimeoutOrNull(300) { video.streamStatus.first { it == "starting" } })

        screen.appear()
        awaitStatus("starting")
        withTimeout(5_000) { while (screen.asking) kotlinx.coroutines.delay(10) }
        expectNothingMore()
    }

    @Test
    fun withoutNotificationsItSaysItIsBlockedAndNeverStartsLater() = runBlocking {
        screen.mayOpen = false
        screen.mayNotify = false
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        expect(1, StartOutcome.BLOCKED)
        screen.appear()
        assertNull(withTimeoutOrNull(300) { video.streamStatus.first { it == "starting" } })
        startsNormally(2)
    }

    @Test
    fun aStopFromThePcTakesBackTheNotification() = runBlocking {
        screen.mayOpen = false
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        expect(1, StartOutcome.NEEDS_TAP)
        stopFromPc()
        withTimeout(5_000) { while (screen.asking) kotlinx.coroutines.delay(10) }
        screen.appear()
        assertNull(withTimeoutOrNull(300) { video.streamStatus.first { it == "starting" } })
    }

    @Test
    fun aStartRightAfterAStopWaitsForTheNewPicture() = runBlocking {
        startsNormally(1)
        stopFromPc()
        ask(2)
        expect(2, StartOutcome.RECEIVED)
        awaitStatus("starting")
        assertFalse(video.showsPicture.value)
        expectNothingMore()
        pictureArrives()
        expect(2, StartOutcome.PLAYING)
    }

    @Test
    fun failuresAreReportedAndTheNextStartWorks() = runBlocking {
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        expect(1, StartOutcome.NO_PICTURE)

        // Otherwise it still says "starting" from the first one.
        video.setStatus("idle")
        ask(2)
        expect(2, StartOutcome.RECEIVED)
        awaitStatus("starting")
        video.fill("_streamError", "Desktop did not confirm the stream")
        video.setStatus("error")
        expect(2, StartOutcome.FAILED)

        ask(3)
        expect(3, StartOutcome.RECEIVED)
        awaitStatus("starting")
        video.setStatus("stopping")
        expect(3, StartOutcome.STOPPED)

        video.setStatus("idle")
        startsNormally(4)
    }

    @Test
    fun aLostConnectionCancelsTheStartAndTheNextOneWorks() = runBlocking {
        screen.mayOpen = false
        ask(1)
        expect(1, StartOutcome.RECEIVED)
        requests.onTransportStopped()
        video.onTransportStopped()
        connect()
        expectNothingMore()
        assertFalse(screen.asking)
        screen.mayOpen = true
        startsNormally(2)
    }

    @Test
    fun theNotificationIsOnlyPromisedWhenItCanBeShown() {
        val context = org.robolectric.RuntimeEnvironment.getApplication()
        val manager = context.getSystemService(android.app.NotificationManager::class.java)
        val opener = AndroidStreamScreenOpener(context)
        assertTrue(opener.askToOpen())
        val shown = org.robolectric.Shadows.shadowOf(manager)
        assertEquals(1, shown.allNotifications.size)
        opener.stopAsking()
        assertEquals(0, shown.allNotifications.size)
        shown.setNotificationsEnabled(false)
        assertFalse(opener.askToOpen())
        assertEquals(0, shown.allNotifications.size)
    }
}
