package com.anchor.core

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.AcceptedQuicConnection
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.SessionIdentity
import org.anchor.sdk.v2.CapabilityRecord
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Runs the real session code against a desktop that answers in any order, slowly or never. */
class SessionEngineTest {
    private class Phone(val desktop: FakeDesktop, private val attaching: (String) -> Unit) {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        private val names = ConcurrentHashMap<Long, String>()
        val handled = FEATURES.associateWith { CopyOnWriteArrayList<Int>() }
        val tooEarly = ConcurrentLinkedQueue<Long>()
        val attached = ConcurrentLinkedQueue<String>()
        lateinit var engine: SessionEngine

        /** Completes with why the session ended. */
        lateinit var reading: Deferred<String?>

        /** Runs before a feature handles a record. */
        @Volatile var work: suspend (String) -> Unit = {}

        suspend fun connect() {
            val identity = SessionIdentity(ByteArray(32) { 1 }, "phone", 2, emptyList())
            val session = AnchorSession.accept(AcceptedQuicConnection(desktop, ByteArray(32), CONTROL), identity)
            engine = SessionEngine(session, scope, onEvent = { event ->
                val record = event as AnchorSessionEvent.CapabilityRecord
                val name = names[record.capabilitySessionId]
                if (name == null) tooEarly += record.capabilitySessionId
                else {
                    work(name)
                    handled.getValue(name) += record.payload[0].toInt()
                }
            })
            reading = scope.async { engine.read() }
            for (name in FEATURES) scope.launch {
                engine.open("org.anchor.$name") {
                    attaching(name)
                    names[it.sessionId] = name
                    attached += name
                }
            }
        }
    }

    private suspend fun with(desktop: FakeDesktop, attaching: (String) -> Unit = {}, body: suspend (Phone) -> Unit) {
        val phone = Phone(desktop, attaching)
        try {
            phone.connect()
            body(phone)
            assertEquals("handled before the feature was ready", emptyList<Long>(), phone.tooEarly.toList())
        } finally {
            phone.engine.end()
            phone.scope.cancel()
        }
    }

    private fun test(desktop: FakeDesktop, attaching: (String) -> Unit = {}, body: suspend (Phone) -> Unit) =
        runBlocking { with(desktop, attaching, body) }

    @Test
    fun aSlowFeatureHoldsUpNothingElse() = test(FakeDesktop(Random(1))) { phone ->
        val release = CompletableDeferred<Unit>()
        phone.work = { name -> if (name == "sms") release.await() }
        soon("everything opens") { phone.desktop.opened.size == FEATURES.size }

        phone.desktop.record("sms", 1)
        phone.desktop.record("sms", 2)
        (FEATURES - "sms").forEach { phone.desktop.record(it, 7) }
        phone.desktop.ping(99)

        soon("the others handle theirs") { (FEATURES - "sms").all { phone.handled.getValue(it) == listOf(7) } }
        soon("the ping is answered") { 99L in phone.desktop.pongs }
        assertTrue(phone.handled.getValue("sms").isEmpty())
        release.complete(Unit)
        soon("the slow one catches up in order") { phone.handled.getValue("sms") == listOf(1, 2) }
    }

    @Test
    fun aFeatureTheDesktopNeverAnswersHoldsUpNothingElse() =
        test(FakeDesktop(Random(2), silent = "clipboard", records = 3)) { phone ->
            soon("the others work") { (FEATURES - "clipboard").all { phone.handled.getValue(it) == listOf(0, 1, 2) } }
        }

    @Test
    fun aRecordThatFailsDoesNotStopTheNext() = test(FakeDesktop(Random(3))) { phone ->
        var failed = false
        phone.work = { name -> if (name == "files" && !failed) { failed = true; error("bad record") } }
        soon("everything opens") { phone.desktop.opened.size == FEATURES.size }
        phone.desktop.record("files", 1)
        phone.desktop.record("files", 2)
        soon("the next is handled") { phone.handled.getValue("files") == listOf(2) }
        assertTrue(phone.reading.isActive)
    }

    @Test
    fun everythingArrivesInOrderHoweverTheDesktopAnswers() = manyTimes { seed ->
        val random = Random(seed)
        with(FakeDesktop(random, records = 20, answerWithinMs = random.nextLong(1, 40))) { phone ->
            phone.work = { if (Random.nextInt(4) == 0) delay(Random.nextLong(3)) }
            soon("all of it is handled (seed $seed)") { phone.handled.values.all { it.size == 20 } }
            phone.handled.forEach { (name, records) -> assertEquals("$name (seed $seed)", (0..19).toList(), records) }
        }
    }

    @Test
    fun whateverArrivedBeforeTheEndIsHandled() = manyTimes { seed ->
        val random = Random(seed)
        with(FakeDesktop(random, records = 5, answerWithinMs = 15)) { phone ->
            delay(random.nextLong(40))
            val politely = random.nextBoolean()
            phone.desktop.end(politely)
            val why = withTimeoutOrNull(2_000) { phone.reading.await() ?: "closed by the desktop" }
            assertEquals("seed $seed", if (politely) "closed by the desktop" else "the network went away", why)
            for (name in phone.attached) {
                assertEquals("$name (seed $seed)", (0..4).toList(), phone.handled.getValue(name).toList())
            }
        }
    }

    @Test
    fun aFeatureStillAttachingAtTheEndGetsItsMessages() =
        test(FakeDesktop(Random(5), records = 5), attaching = { if (it == "sms") Thread.sleep(100) }) { phone ->
            soon("sms is answered") { phone.desktop.opened.containsKey("sms") }
            phone.desktop.end(politely = true)
            phone.reading.await()
            assertEquals((0..4).toList(), phone.handled.getValue("sms").toList())
        }

    @Test
    fun aStuckFeatureDoesNotKeepAnEndedSessionOpen() = test(FakeDesktop(Random(4))) { phone ->
        phone.work = { awaitCancellation() }
        soon("everything opens") { phone.desktop.opened.size == FEATURES.size }
        phone.desktop.record("sms", 1)
        phone.desktop.end(politely = true)
        soon("it ends") { phone.reading.isCompleted }
    }

    @Test
    fun nothingIsAttachedAfterTheEnd() = manyTimes { seed ->
        val random = Random(seed)
        with(FakeDesktop(random, answerWithinMs = 10)) { phone ->
            delay(random.nextLong(15))
            phone.engine.end()
            val attached = phone.attached.size
            delay(15)
            assertEquals("seed $seed", attached, phone.attached.size)
        }
    }
}
