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
                DeviceProtocol.OPEN_URL_TYPE_URL,
            ),
            DeviceProtocol.advertisement().recordTypeUrlsList,
        )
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

    @Test
    fun openUrlRoundTripsAndValidates() {
        val url = "https://example.com/docs/v2?tab=overview&ref=anchor#top"
        val encoded = DeviceProtocol.encodeOpenUrl(url)
        assertEquals(url, DeviceProtocol.decodeOpenUrl(encoded))
        assertEquals("https://Example.COM/Path", DeviceProtocol.validateHandoffUrl("HTTPS://Example.COM/Path"))
        assertEquals("http://localhost:8080/a", DeviceProtocol.validateHandoffUrl("http://localhost:8080/a"))
        assertEquals("https://[::1]:8443/test", DeviceProtocol.validateHandoffUrl("https://[::1]:8443/test"))
    }

    @Test
    fun openUrlRejectsDangerousSchemesAndInjections() {
        val invalid = listOf(
            "",
            "   ",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "intent://scan/#Intent;end",
            "tel:+15551234567",
            "mailto:user@example.com",
            "https://",
            "https:///etc/passwd",
            "https://:8080/path",
            "https://evil.com@good.com",
            "https://example.com/a\nb",
            "https://example.com/a\u0000b",
            "https://example.com/$(whoami)",
            "https://example.com/`id`",
            "https://example.com/;rm",
            "https://example.com/|cat",
            "https://example.com/<script>",
            "https://example.com/\"quoted\"",
            "https://example.com/'quoted'",
        )
        for (bad in invalid) {
            assertEquals(null, DeviceProtocol.validateHandoffUrlOrNull(bad))
        }
        val prefix = "https://example.com/"
        val exact = prefix + "a".repeat(DeviceProtocol.MAX_HANDOFF_URL_BYTES - prefix.length)
        assertEquals(exact, DeviceProtocol.validateHandoffUrl(exact))
        assertEquals(null, DeviceProtocol.validateHandoffUrlOrNull(exact + "a"))
    }
}
