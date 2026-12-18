package com.anchor.plugin

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.anchor.sdk.DeviceProtocol
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FindPhonePluginTest {

    private class FakeAlarmController : FindPhonePlugin.AlarmController {
        var startedReasons = mutableListOf<String>()
        var stopCount = 0
        var stopCallback: (() -> Unit)? = null

        override fun registerStopListener(onStop: () -> Unit) {
            stopCallback = onStop
        }

        override fun unregisterStopListener() {
            stopCallback = null
        }

        override fun startAlarm(reason: String) {
            startedReasons.add(reason)
        }

        override fun stopAlarm() {
            stopCount += 1
        }
    }

    @Test
    fun startAndUserDismissSendsStopAckToDesktop() {
        val controller = FakeAlarmController()
        val sent = mutableListOf<Pair<Boolean, String>>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val plugin = FindPhonePlugin(
            controller = controller,
            onSendRingState = { active, reason -> sent.add(active to reason) },
            autoStopMs = 30_000L,
        )
        plugin.start(scope)

        plugin.handleDeviceRing(DeviceProtocol.Ring(active = true, reason = "Find My Phone"))
        assertTrue(plugin.isRinging)
        assertEquals(listOf("Find My Phone"), controller.startedReasons)

        // Simulate tapping "Found It / Stop Ringing" notification action.
        controller.stopCallback?.invoke()
        assertFalse(plugin.isRinging)
        assertEquals(1, controller.stopCount)
        assertEquals(listOf(false to "found"), sent)

        plugin.stop()
        scope.cancel()
    }

    @Test
    fun remoteStopAndDisconnectDoNotEchoBack() {
        val controller = FakeAlarmController()
        val sent = mutableListOf<Pair<Boolean, String>>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val plugin = FindPhonePlugin(
            controller = controller,
            onSendRingState = { active, reason -> sent.add(active to reason) },
            autoStopMs = 30_000L,
        )
        plugin.start(scope)

        plugin.handleDeviceRing(DeviceProtocol.Ring(active = true, reason = ""))
        assertTrue(plugin.isRinging)
        assertEquals(listOf("Find My Phone"), controller.startedReasons)

        plugin.handleDeviceRing(DeviceProtocol.Ring(active = false, reason = "Stopped from desktop"))
        assertFalse(plugin.isRinging)
        assertTrue(sent.isEmpty())

        // Disconnect while ringing stops alarm cleanly without trying to send.
        plugin.handleDeviceRing(DeviceProtocol.Ring(active = true, reason = "Again"))
        assertTrue(plugin.isRinging)
        plugin.onTransportStopped()
        assertFalse(plugin.isRinging)
        assertTrue(sent.isEmpty())

        plugin.stop()
        scope.cancel()
    }

    @Test
    fun autoStopsAfterTimeoutAndNotifiesDesktop() = runBlocking {
        val controller = FakeAlarmController()
        val sent = mutableListOf<Pair<Boolean, String>>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val plugin = FindPhonePlugin(
            controller = controller,
            onSendRingState = { active, reason -> sent.add(active to reason) },
            autoStopMs = 50L,
        )
        plugin.start(scope)

        plugin.handleDeviceRing(DeviceProtocol.Ring(active = true, reason = "Timeout test"))
        assertTrue(plugin.isRinging)

        delay(150L)
        assertFalse(plugin.isRinging)
        assertEquals(listOf(false to "timeout"), sent)

        plugin.stop()
        scope.cancel()
    }
}
