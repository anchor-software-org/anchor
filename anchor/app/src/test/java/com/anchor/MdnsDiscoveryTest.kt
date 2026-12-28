package com.anchor

import com.anchor.data.DiscoveredDevice
import com.anchor.data.addFound
import org.junit.Assert.assertEquals
import org.junit.Test

class MdnsDiscoveryTest {
    private val wifi = DiscoveredDevice("A", "pc", "192.168.1.10", 5027)
    private val cable = wifi.copy(ip = "10.20.105.198")

    @Test
    fun wifiAddressWinsInEitherOrder() {
        assertEquals(listOf(wifi), addFound(addFound(emptyList(), cable, true), wifi, false))
        assertEquals(listOf(wifi), addFound(addFound(emptyList(), wifi, false), cable, true))
        assertEquals(listOf(cable), addFound(emptyList(), cable, true))
    }

    @Test
    fun replacesAnOldAddressAndKeepsOtherDesktops() {
        val other = wifi.copy(deviceId = "B", ip = "10.0.0.7")
        val moved = wifi.copy(ip = "10.0.0.99")
        assertEquals(listOf(other, moved), addFound(listOf(wifi, other), moved, false))
    }
}
