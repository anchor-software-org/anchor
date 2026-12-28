package com.anchor

import com.anchor.data.DiscoveredDevice
import com.anchor.data.ReconnectPolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ReconnectPolicyTest {

    private fun dev(id: String?, ip: String, name: String = id ?: "?", wired: Boolean = false, preferUsb: Boolean = true) =
        DiscoveredDevice(deviceId = id, name = name, ip = ip, port = 5027, wired = wired, preferUsb = preferUsb)

    // --- Priority 1: last device visible on mDNS ---

    @Test
    fun lastDeviceOnMdnsUsesFreshIp() {
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev("A", "10.0.0.5")),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99" // stale stored IP must be ignored
        )
        assertEquals("10.0.0.5", target)
    }

    @Test
    fun lastDeviceTakesPrecedenceOverOtherSaved() {
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev("B", "10.0.0.6"), dev("A", "10.0.0.5")),
            savedDeviceIds = setOf("A", "B"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = null
        )
        assertEquals("10.0.0.5", target)
    }

    @Test
    fun neverPicksAnotherSavedDesktop() {
        val other = listOf(dev("B", "10.0.0.6"), dev("B", "192.168.42.11", wired = true))
        fun target(last: String?, ip: String?) =
            ReconnectPolicy.pickTarget(other, setOf("A", "B"), last, ip)

        assertEquals("10.0.0.99", target("A", "10.0.0.99"))
        assertNull(target("A", null))
        assertNull(target(null, null))
    }

    @Test
    fun unpairedDiscoveredDevicesAreNotAutoConnected() {
        // "C" is discovered but NOT in savedDeviceIds → must be ignored.
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev("C", "10.0.0.7"), dev(null, "10.0.0.8")),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99"
        )
        assertEquals("10.0.0.99", target) // falls through to stored IP, not C
    }

    // --- Priority 2: blind stored-IP attempt ---

    @Test
    fun nothingOnMdnsUsesStoredIp() {
        val target = ReconnectPolicy.pickTarget(
            discovered = emptyList(),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99"
        )
        assertEquals("10.0.0.99", target)
    }

    @Test
    fun storedIpIsNotUsedAfterTheLastDeviceWasUnpaired() {
        val target = ReconnectPolicy.pickTarget(
            discovered = emptyList(),
            savedDeviceIds = emptySet(),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.42"
        )
        assertNull(target)
    }

    // --- Wired path preference ---

    @Test
    fun lastDeviceOnWiredAndWifiPrefersWiredIp() {
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(
                dev("A", "10.0.0.5"),
                dev("A", "192.168.42.10", wired = true),
            ),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99"
        )
        assertEquals("192.168.42.10", target)
    }

    @Test
    fun wiredFallbackBeatsStoredIp() {
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev("A", "192.168.42.10", wired = true)),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99"
        )
        assertEquals("192.168.42.10", target)
    }

    @Test
    fun wifiFirstUsesWifiWhenBothWork() {
        val usb = dev("A", "192.168.42.10", wired = true, preferUsb = false)
        fun target(vararg found: DiscoveredDevice) =
            ReconnectPolicy.pickTarget(found.toList(), setOf("A"), "A", "10.0.0.99")

        assertEquals("10.0.0.5", target(usb, dev("A", "10.0.0.5")))
        assertEquals("192.168.42.10", target(usb))
        // The cable's address found by mDNS isn't Wi-Fi.
        assertEquals("192.168.42.10", target(usb, dev("A", "192.168.42.10")))
    }

    @Test
    fun waitsForWifiOnlyWhenItIsPreferredAndMissing() {
        val usb = dev("A", "192.168.42.10", wired = true, preferUsb = false)
        assertEquals(true, ReconnectPolicy.shouldWaitForWifi(listOf(usb)))
        assertEquals(true, ReconnectPolicy.shouldWaitForWifi(listOf(usb, dev("B", "10.0.0.6"))))
        assertEquals(false, ReconnectPolicy.shouldWaitForWifi(listOf(usb, dev("A", "10.0.0.5"))))
        assertEquals(false, ReconnectPolicy.shouldWaitForWifi(listOf(usb.copy(preferUsb = true))))
        assertEquals(false, ReconnectPolicy.shouldWaitForWifi(emptyList()))
    }

    @Test
    fun leavesUsbOnlyWhenThatDesktopPrefersWifi() {
        val usb = dev("A", "192.168.42.10", wired = true, preferUsb = false)
        assertEquals(true, ReconnectPolicy.prefersWifi(listOf(usb), "A"))
        assertEquals(false, ReconnectPolicy.prefersWifi(listOf(usb), "B"))
        assertEquals(false, ReconnectPolicy.prefersWifi(listOf(usb.copy(preferUsb = true)), "A"))
        assertEquals(false, ReconnectPolicy.prefersWifi(emptyList(), "A"))
    }

    // --- Moving a live connection to USB ---

    @Test
    fun liveConnectionMovesToUsbOnlyWhenPreferredAndTheSameDesktop() {
        val usb = dev("A", "192.168.42.10", wired = true)
        fun move(found: DiscoveredDevice, id: String? = "A", host: String = "my-pc") =
            ReconnectPolicy.usbUpgrade(listOf(found), id, host)

        assertEquals("192.168.42.10", move(usb))
        assertNull("already on USB", move(usb, host = "192.168.42.10"))
        assertNull("another desktop", move(usb, id = "B"))
        assertNull("unknown desktop", move(dev(null, "192.168.42.10", wired = true), id = null))
        assertNull("Wi-Fi first", move(usb.copy(preferUsb = false)))
        assertNull("not a cable", move(dev("A", "10.0.0.5")))
    }

    // --- Nothing to do ---

    @Test
    fun returnsNullWhenNothingKnown() {
        val target = ReconnectPolicy.pickTarget(
            discovered = emptyList(),
            savedDeviceIds = emptySet(),
            lastConnectedDeviceId = null,
            lastConnectedIp = null
        )
        assertNull(target)
    }

    @Test
    fun emptyStoredIpTreatedAsAbsent() {
        val target = ReconnectPolicy.pickTarget(
            discovered = emptyList(),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = ""
        )
        assertNull(target)
    }

    @Test
    fun discoveredDeviceWithEmptyIpIsSkipped() {
        // A is on mDNS but advertised an empty address → fall back to stored IP.
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev("A", "")),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = "A",
            lastConnectedIp = "10.0.0.99"
        )
        assertEquals("10.0.0.99", target)
    }

    @Test
    fun nullDeviceIdInDiscoveryIsIgnoredForSavedMatch() {
        val target = ReconnectPolicy.pickTarget(
            discovered = listOf(dev(null, "10.0.0.8")),
            savedDeviceIds = setOf("A"),
            lastConnectedDeviceId = null,
            lastConnectedIp = null
        )
        assertNull(target)
    }

    @Test
    fun manualAddressUsesLastPairedDeviceForAlternateAddress() {
        val deviceId = ReconnectPolicy.manualAddressDeviceId(
            address = "desktop.tailnet",
            discovered = emptyList(),
            savedDeviceLastIps = mapOf("A" to "192.168.1.42", "B" to "192.168.1.77"),
            lastConnectedDeviceId = "A",
        )
        assertEquals("A", deviceId)
    }

    @Test
    fun manualAddressUsesExactKnownDeviceBeforeLastDevice() {
        val deviceId = ReconnectPolicy.manualAddressDeviceId(
            address = "10.0.0.8",
            discovered = listOf(dev("B", "10.0.0.8")),
            savedDeviceLastIps = mapOf("A" to "192.168.1.42", "B" to "192.168.1.77"),
            lastConnectedDeviceId = "A",
        )
        assertEquals("B", deviceId)
    }

    @Test
    fun manualAddressUsesSolePairedDevice() {
        val deviceId = ReconnectPolicy.manualAddressDeviceId(
            address = "desktop.tailnet",
            discovered = emptyList(),
            savedDeviceLastIps = mapOf("A" to "192.168.1.42"),
            lastConnectedDeviceId = null,
        )
        assertEquals("A", deviceId)
    }

    @Test
    fun manualAddressWithoutTrustedIdentityMustPair() {
        val deviceId = ReconnectPolicy.manualAddressDeviceId(
            address = "new-desktop.local",
            discovered = emptyList(),
            savedDeviceLastIps = mapOf("A" to "192.168.1.42", "B" to "192.168.1.77"),
            lastConnectedDeviceId = null,
        )
        assertNull(deviceId)
    }
}
