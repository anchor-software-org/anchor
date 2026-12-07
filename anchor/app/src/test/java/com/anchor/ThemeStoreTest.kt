package com.anchor

import com.anchor.ui.theme.AnchorThemeConfig
import com.anchor.ui.theme.ThemeSchema
import com.anchor.ui.theme.ThemeStore
import org.anchor.sdk.DeviceProtocol
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ThemeStoreTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun sampleTheme(id: String, name: String, accent: String): AnchorThemeConfig {
        val base = ThemeSchema.BUILTIN_THEMES.first()
        return base.copy(
            id = id,
            name = name,
            colors = base.colors.copy(accent = accent, icon = accent),
        )
    }

    @Test
    fun validJsonRoundTripsAndNormalizesHexUppercase() {
        val raw = """
            {
              "schema_version": 1,
              "id": "ocean-slate",
              "name": "  Ocean Slate  ",
              "colors": {
                "bg": "#1a2b3c",
                "surface": "#233445",
                "border": "#344556",
                "accent": "#5b9bea",
                "accent_hover": "#73aef0",
                "connected": "#a3be8c",
                "danger": "#bf616a",
                "warning": "#ebcb8b",
                "text_primary": "#eceff4",
                "text_secondary": "#e5e9f0",
                "text_muted": "#d8dee9"
              }
            }
        """.trimIndent()

        val parsed = ThemeSchema.parseJson(raw).getOrThrow()
        assertEquals("ocean-slate", parsed.id)
        assertEquals("Ocean Slate", parsed.name)
        assertEquals("#1A2B3C", parsed.colors.bg)
        assertEquals("#5B9BEA", parsed.colors.accent)

        val serialized = ThemeSchema.toJsonPretty(parsed).getOrThrow()
        val reparsed = ThemeSchema.parseJson(serialized).getOrThrow()
        assertEquals(parsed, reparsed)
    }

    @Test
    fun invalidHexColorsAreRejected() {
        val badValues = listOf("#123", "2E3440", "#GGGGGG", "#12345678", "", "#2E344")
        for (bad in badValues) {
            val result = ThemeSchema.validateAndNormalize(sampleTheme("bad-hex", "Bad Hex", bad))
            assertTrue("Expected failure for hex '$bad'", result.isFailure)
        }
    }

    @Test
    fun pathTraversalAndMalformedIdsAreRejected() {
        val badIds = listOf(
            "../etc/passwd",
            "..\\evil",
            "foo/bar",
            "-leading-dash",
            "_leading_under",
            "UpperCase",
            "has space",
            "",
            "a".repeat(65),
        )
        for (badId in badIds) {
            val result = ThemeSchema.validateAndNormalize(sampleTheme(badId, "Evil", "#5B9BEA"))
            assertTrue("Expected failure for id '$badId'", result.isFailure)
        }
    }

    @Test
    fun oversizedJsonIsRejectedBeforeParsing() {
        val huge = " ".repeat(ThemeSchema.MAX_THEME_JSON_BYTES + 1)
        val result = ThemeSchema.parseJson(huge)
        assertTrue(result.isFailure)
        assertTrue(result.exceptionOrNull()?.message?.contains("too large") == true)
    }

    @Test
    fun unsupportedSchemaVersionIsRejected() {
        val future = sampleTheme("future-theme", "Future", "#5B9BEA").copy(schema_version = 99)
        val result = ThemeSchema.validateAndNormalize(future)
        assertTrue(result.isFailure)
    }

    @Test
    fun duplicateIdUpsertsInPlaceAndPersistsAcrossReload() {
        val themesDir = tempFolder.newFolder("themes")
        var persistedActive: String? = null

        val store = ThemeStore(
            themesDir = themesDir,
            readActiveId = { persistedActive },
            writeActiveId = { persistedActive = it },
            applyToPalette = {},
        )
        val initialCount = store.installedThemes.value.size
        assertEquals(5, initialCount)

        val v1 = sampleTheme("my-custom", "My Custom v1", "#112233")
        store.upsertTheme(v1).getOrThrow()
        assertEquals(initialCount + 1, store.installedThemes.value.size)

        val v2 = sampleTheme("my-custom", "My Custom v2", "#445566")
        store.upsertTheme(v2).getOrThrow()
        assertEquals(initialCount + 1, store.installedThemes.value.size)
        assertEquals("My Custom v2", store.installedThemes.value.first { it.id == "my-custom" }.name)

        store.applyTheme("my-custom").getOrThrow()
        assertEquals("my-custom", persistedActive)

        // Reload from disk
        val reloaded = ThemeStore(
            themesDir = themesDir,
            readActiveId = { persistedActive },
            writeActiveId = { persistedActive = it },
            applyToPalette = {},
        )
        assertEquals("my-custom", reloaded.activeTheme.value.id)
        assertEquals("#445566", reloaded.activeTheme.value.colors.accent)

        // Built-in theme cannot be deleted
        assertTrue(reloaded.deleteTheme("anchor-nord").isFailure)

        // Custom theme can be deleted and falls back to default
        reloaded.deleteTheme("my-custom").getOrThrow()
        assertEquals(ThemeSchema.DEFAULT_THEME_ID, reloaded.activeTheme.value.id)
        assertFalse(reloaded.installedThemes.value.any { it.id == "my-custom" })
    }

    @Test
    fun remoteCatalogIgnoresInvalidEntriesAndExposesValidDesktopThemes() {
        val themesDir = tempFolder.newFolder("themes_remote")
        val store = ThemeStore(
            themesDir = themesDir,
            readActiveId = { null },
            writeActiveId = {},
            applyToPalette = {},
        )
        val valid = sampleTheme("desktop-ember", "Desktop Ember", "#FF6633")
        val validJson = ThemeSchema.toJsonCompact(valid).getOrThrow()

        store.onRemoteCatalogReceived(
            entries = listOf(
                DeviceProtocol.ThemeItem(
                    id = "../evil",
                    name = "Evil",
                    json = """{"schema_version":1,"id":"../evil","name":"Evil","colors":{}}""",
                ),
                DeviceProtocol.ThemeItem(
                    id = valid.id,
                    name = valid.name,
                    json = validJson,
                ),
            ),
            remoteActiveId = "desktop-ember",
        )

        assertEquals(1, store.desktopThemes.value.size)
        assertEquals(valid, store.desktopThemes.value.first())
        assertEquals("desktop-ember", store.desktopActiveThemeId.value)
    }

    @Test
    fun deviceProtocolThemeCatalogRoundTrips() {
        val valid = sampleTheme("sync-test", "Sync Test", "#5B9BEA")
        val json = ThemeSchema.toJsonCompact(valid).getOrThrow()
        val encoded = DeviceProtocol.encodeThemeCatalog(
            themes = listOf(DeviceProtocol.ThemeItem(valid.id, valid.name, json)),
            activeThemeId = valid.id,
        )
        val decoded = DeviceProtocol.decodeThemeCatalog(encoded)
        assertEquals("sync-test", decoded.activeThemeId)
        assertEquals(1, decoded.themes.size)
        assertEquals(valid.id, decoded.themes[0].id)
        assertEquals(json, decoded.themes[0].json)
        assertTrue(
            DeviceProtocol.advertisement().recordTypeUrlsList.contains(
                DeviceProtocol.THEME_CATALOG_TYPE_URL
            )
        )
    }
}
