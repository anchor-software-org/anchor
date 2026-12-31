package com.anchor.plugin

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamStateTest {
    private val state = StreamState()

    @Test
    fun aPictureAfterTheEndDoesNotCount() {
        for (end in listOf("stopping", "idle", "error")) {
            state.setStatus("streaming")
            state.pictureArrived()
            assertTrue(state.isReceiving.value)

            state.setStatus(end)
            assertFalse(state.pictureArrived())
            assertFalse("a late picture after $end", state.isReceiving.value)
            assertEquals(end, state.status.value)
        }
    }

    @Test
    fun theFirstPictureConfirmsTheStart() {
        state.setStatus("starting")
        assertTrue(state.pictureArrived())
        assertEquals("streaming", state.status.value)
        assertTrue(state.isReceiving.value)
        assertFalse(state.pictureArrived())
    }

    @Test
    fun aStreamCanStartAgain() {
        state.setStatus("streaming")
        state.setStatus("idle")
        state.pictureArrived()
        state.setStatus("streaming")
        state.pictureArrived()
        assertTrue(state.isReceiving.value)
    }
}
