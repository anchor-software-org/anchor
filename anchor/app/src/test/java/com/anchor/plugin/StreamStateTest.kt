package com.anchor.plugin

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.random.Random

class StreamStateTest {
    @Test
    fun lateFramesDoNotBringBackAnEndedStream() {
        for (ended in listOf("idle", "stopping", "error")) {
            val s = StreamState()
            s.set("streaming")
            s.onFrame()
            assertTrue(s.isReceiving.value)
            s.set(ended)
            s.onFrame()
            assertFalse(ended, s.isReceiving.value)
            s.set("streaming")
            s.onFrame()
            assertTrue(s.isReceiving.value)
        }
    }

    /** Any order of messages and frames: video shows only after a frame of a live stream. */
    @Test
    fun videoShowsOnlyWhileAStreamIsLive() {
        val states = listOf("idle", "starting", "streaming", "switching", "paused", "stopping", "error")
        val live = setOf("starting", "streaming", "switching", "paused")
        val random = Random(125)
        repeat(2_000) {
            val s = StreamState()
            var status = "idle"
            var showing = false
            repeat(30) {
                if (random.nextBoolean()) {
                    status = states.random(random)
                    s.set(status)
                    showing = showing && status in live
                } else {
                    val confirmed = s.onFrame()
                    assertEquals(status == "starting" || status == "switching", confirmed)
                    if (confirmed) status = "streaming"
                    showing = status in live
                }
                assertEquals(status, s.status.value)
                assertEquals(showing, s.isReceiving.value)
            }
        }
    }
}
