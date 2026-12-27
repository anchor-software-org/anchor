package com.anchor.plugin

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DisplayPickerTest {
    private fun picker(vararg names: String) = DisplayPicker().apply { onList(names.toList()) }

    @Test
    fun pickFollowsTheMonitorWhenPositionsShift() {
        val p = picker("DP-1", "DP-2", "HDMI-A-1")
        assertEquals("DP-2", p.pick(1))
        p.onList(listOf("DP-2", "HDMI-A-1"))
        assertEquals(0, p.selectedIndex)
        assertEquals("DP-2", p.selectedName)
    }

    @Test
    fun stoppingKeepsThePick() {
        val p = picker("DP-1", "DP-2")
        p.pick(1)
        p.onStatus("streaming", 1)
        p.onStatus("idle", null)
        assertEquals("DP-2", p.selectedName)
    }

    @Test
    fun replugRestoresThePick() {
        val p = picker("DP-1", "DP-2")
        p.pick(1)
        p.onList(listOf("DP-1"))
        assertEquals("DP-1", p.selectedName)
        p.onList(listOf("DP-1", "DP-2"))
        assertEquals("DP-2", p.selectedName)
    }

    @Test
    fun virtualDisplayFromThePcDoesNotReplaceThePick() {
        val p = picker("DP-1", "DP-2")
        p.pick(1)
        p.onList(listOf("DP-1", "DP-2", "HEADLESS-1"))
        p.onStatus("streaming", 2)
        assertEquals("HEADLESS-1", p.selectedName)
        p.onStatus("idle", null)
        assertEquals("DP-2", p.selectedName)
    }

    @Test
    fun emptyListLetsTheDesktopChoose() {
        val p = picker()
        assertNull(p.pick(0))
        assertEquals("", p.selectedName)
        assertEquals(0, p.selectedIndex)
    }
}
