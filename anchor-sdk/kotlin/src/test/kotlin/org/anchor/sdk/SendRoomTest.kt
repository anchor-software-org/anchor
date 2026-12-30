package org.anchor.sdk

import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SendRoomTest {
    private val room = SendRoom()

    @Test
    fun aSenderWaitsUntilThereIsRoom() = runBlocking {
        val free = AtomicBoolean()
        val sender = launch(start = CoroutineStart.UNDISPATCHED) { room.await(free::get) }
        room.wake()
        repeat(10) { kotlinx.coroutines.yield() }
        assertFalse(sender.isCompleted)

        free.set(true)
        room.wake()
        withTimeout(5_000) { sender.join() }
    }

    @Test
    fun roomMadeWhileAskingIsNotMissed() = runBlocking {
        val asked = AtomicInteger()
        withTimeout(5_000) {
            room.await { (asked.incrementAndGet() > 1).also { if (!it) room.wake() } }
        }
    }

    @Test
    fun closingWakesEverySender() = runBlocking {
        val closed = AtomicBoolean()
        val senders = List(8) {
            async(start = CoroutineStart.UNDISPATCHED) {
                runCatching { room.await { check(!closed.get()) { "transport is not connected" }; false } }
            }
        }
        closed.set(true)
        room.wake()
        withTimeout(5_000) { senders.forEach { assertTrue(it.await().isFailure) } }
    }

    @Test
    fun aWaitingSenderCanBeCancelled() = runBlocking {
        val sender = launch(start = CoroutineStart.UNDISPATCHED) { room.await { false } }
        withTimeout(5_000) { sender.cancelAndJoin() }
    }

    @Test
    fun wakesFromManyThreadsAreNotLost() = runBlocking {
        val queued = AtomicInteger()
        val sent = AtomicInteger()
        withTimeout(20_000) {
            val sender = launch(Dispatchers.Default) {
                repeat(50_000) { room.await { queued.get() < 4 }; queued.incrementAndGet(); sent.incrementAndGet() }
            }
            launch(Dispatchers.Default) {
                while (sender.isActive || queued.get() > 0) {
                    if (queued.get() > 0) { queued.decrementAndGet(); room.wake() }
                }
            }
        }
        assertTrue(sent.get() == 50_000)
    }
}
