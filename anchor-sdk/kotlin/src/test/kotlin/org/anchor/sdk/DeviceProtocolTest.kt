package org.anchor.sdk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class DeviceProtocolTest {
    @Test
    fun stateRoundTripAndAdvertisementStayCanonical() {
        val bytes = DeviceProtocol.encodeState(
            87,
            charging = true,
            onWifi = true,
            deviceName = "SM-S931W",
            displayWidth = 1440,
            displayHeight = 3120,
        )
        val state = DeviceProtocol.decodeState(bytes)

        assertEquals(87, state.batteryPercent)
        assertTrue(state.charging)
        assertTrue(state.onWifi)
        assertEquals("SM-S931W", state.deviceName)
        assertEquals(1440, state.displayWidth)
        assertEquals(3120, state.displayHeight)
        assertEquals(DeviceProtocol.CAPABILITY_NAME, DeviceProtocol.advertisement().name)
        assertEquals(
            listOf(
                DeviceProtocol.STATE_TYPE_URL,
                DeviceProtocol.THEME_CATALOG_TYPE_URL,
                DeviceProtocol.RING_TYPE_URL,
            ),
            DeviceProtocol.advertisement().recordTypeUrlsList,
        )
    }

    @Test
    fun deviceRingRoundTrips() {
        val startBytes = DeviceProtocol.encodeRing(active = true, reason = "Find My Phone")
        val start = DeviceProtocol.decodeRing(startBytes)
        assertTrue(start.active)
        assertEquals("Find My Phone", start.reason)

        val stopBytes = DeviceProtocol.encodeRing(active = false, reason = "found")
        val stop = DeviceProtocol.decodeRing(stopBytes)
        assertEquals(false, stop.active)
        assertEquals("found", stop.reason)
    }

    @Test
    fun themeCatalogRoundTrips() {
        val bytes = DeviceProtocol.encodeThemeCatalog(
            themes = listOf(
                DeviceProtocol.ThemeItem(
                    id = "anchor-nord",
                    name = "Anchor Nord",
                    json = """{"schema_version":1,"id":"anchor-nord"}""",
                )
            ),
            activeThemeId = "anchor-nord",
        )
        val decoded = DeviceProtocol.decodeThemeCatalog(bytes)
        assertEquals("anchor-nord", decoded.activeThemeId)
        assertEquals(1, decoded.themes.size)
        assertEquals("anchor-nord", decoded.themes[0].id)
        assertEquals("Anchor Nord", decoded.themes[0].name)
    }
}
