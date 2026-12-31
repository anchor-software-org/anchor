package com.anchor.plugin

import android.app.Application
import android.content.Context
import androidx.test.platform.app.InstrumentationRegistry
import com.anchor.core.AnchorMessage
import com.anchor.core.CONTROL
import com.anchor.core.FakeDesktop
import com.anchor.core.MessageBroker
import com.anchor.core.manyTimes
import com.anchor.core.soon
import com.anchor.data.TrustedStore
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.random.Random
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.anchor.sdk.AcceptedQuicConnection
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A phone and a desktop that can go away at any moment while they connect. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class NetworkPluginTest {
    private val context: Context = InstrumentationRegistry.getInstrumentation().targetContext

    @Test
    fun theEndIsReportedOnceAndLast() = manyTimes { seed ->
        val random = Random(seed)
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        val broker = MessageBroker()
        val statuses = CopyOnWriteArrayList<String>()
        scope.launch(Dispatchers.Unconfined) {
            broker.events.collect { event ->
                val message = (event.message as? AnchorMessage.Json)?.payload ?: return@collect
                Regex(""""status":"(\w+)"""").find(message)?.let { statuses += it.groupValues[1] }
            }
        }
        val plugin = NetworkPlugin(broker, VideoPlugin(broker), store, "phone", "Phone", context)
        plugin.processScope = scope
        val desktop = FakeDesktop(random, records = 2, answerWithinMs = 15)
        try {
            plugin.handleInboundConnection(AcceptedQuicConnection(desktop, CERTIFICATE, CONTROL))
            delay(random.nextLong(40))
            desktop.end(politely = random.nextBoolean())
            soon("it says it ended (seed $seed)") { "disconnected" in statuses }
            delay(20)
            assertEquals("seed $seed: $statuses", "disconnected", statuses.last())
            assertEquals("seed $seed: $statuses", 1, statuses.count { it == "disconnected" })
        } finally {
            scope.cancel()
        }
    }

    private val store by lazy {
        TrustedStore(context).apply {
            val pem = Base64.getEncoder().encodeToString(CERTIFICATE)
            addDevice("desktop", "Desktop", "-----BEGIN CERTIFICATE-----\n$pem\n-----END CERTIFICATE-----\n")
        }
    }

    private companion object {
        val CERTIFICATE = ByteArray(64) { it.toByte() }
    }
}
