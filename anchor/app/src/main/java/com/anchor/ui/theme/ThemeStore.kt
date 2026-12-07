package com.anchor.ui.theme

import android.content.Context
import androidx.compose.ui.graphics.Color
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.anchor.sdk.DeviceProtocol
import java.io.File

@Serializable
data class AnchorThemeColors(
    val bg: String,
    val surface: String,
    val border: String,
    val accent: String,
    val accent_hover: String,
    val connected: String,
    val danger: String,
    val warning: String,
    val text_primary: String,
    val text_secondary: String,
    val text_muted: String,
    val icon: String = "",
)

@Serializable
data class AnchorThemeConfig(
    val schema_version: Int = ThemeSchema.SCHEMA_VERSION,
    val id: String,
    val name: String,
    val colors: AnchorThemeColors,
)

object ThemeSchema {
    const val SCHEMA_VERSION = 1
    const val MAX_THEME_JSON_BYTES = 32 * 1024
    const val DEFAULT_THEME_ID = "anchor-nord"

    private val ID_REGEX = Regex("^[a-z0-9][a-z0-9_-]{0,63}$")
    private val HEX_REGEX = Regex("^#[0-9A-Fa-f]{6}$")

    private val prettyJson = Json {
        prettyPrint = true
        encodeDefaults = true
        ignoreUnknownKeys = false
    }

    private val compactJson = Json {
        prettyPrint = false
        encodeDefaults = true
        ignoreUnknownKeys = false
    }

    val BUILTIN_THEMES: List<AnchorThemeConfig> = listOf(
        AnchorThemeConfig(
            schema_version = SCHEMA_VERSION,
            id = "anchor-nord",
            name = "Anchor Nord",
            colors = AnchorThemeColors(
                bg = "#2E3440",
                surface = "#3B4252",
                border = "#434C5E",
                accent = "#5B9BEA",
                accent_hover = "#73AEF0",
                connected = "#A3BE8C",
                danger = "#BF616A",
                warning = "#EBCB8B",
                text_primary = "#ECEFF4",
                text_secondary = "#E5E9F0",
                text_muted = "#D8DEE9",
            ),
        ),
        AnchorThemeConfig(
            schema_version = SCHEMA_VERSION,
            id = "catppuccin-mocha",
            name = "Catppuccin Mocha",
            colors = AnchorThemeColors(
                bg = "#1E1E2E",
                surface = "#313244",
                border = "#45475A",
                accent = "#89B4FA",
                accent_hover = "#B4BEFE",
                connected = "#A6E3A1",
                danger = "#F38BA8",
                warning = "#F9E2AF",
                text_primary = "#CDD6F4",
                text_secondary = "#BAC2DE",
                text_muted = "#A6ADC8",
            ),
        ),
        AnchorThemeConfig(
            schema_version = SCHEMA_VERSION,
            id = "tokyo-night",
            name = "Tokyo Night",
            colors = AnchorThemeColors(
                bg = "#1A1B26",
                surface = "#24283B",
                border = "#414868",
                accent = "#7AA2F7",
                accent_hover = "#89B4FA",
                connected = "#9ECE6A",
                danger = "#F7768E",
                warning = "#E0AF68",
                text_primary = "#C0CAF5",
                text_secondary = "#A9B1D6",
                text_muted = "#9AA5CE",
            ),
        ),
        AnchorThemeConfig(
            schema_version = SCHEMA_VERSION,
            id = "gruvbox-dark",
            name = "Gruvbox Dark",
            colors = AnchorThemeColors(
                bg = "#282828",
                surface = "#3C3836",
                border = "#504945",
                accent = "#83A598",
                accent_hover = "#8EC07C",
                connected = "#B8BB26",
                danger = "#FB4934",
                warning = "#FABD2F",
                text_primary = "#EBDBB2",
                text_secondary = "#D5C4A1",
                text_muted = "#BDAE93",
            ),
        ),
        AnchorThemeConfig(
            schema_version = SCHEMA_VERSION,
            id = "everforest-dark",
            name = "Everforest Dark",
            colors = AnchorThemeColors(
                bg = "#2D353B",
                surface = "#343F44",
                border = "#475258",
                accent = "#7FBBB3",
                accent_hover = "#83C092",
                connected = "#A7C080",
                danger = "#E67E80",
                warning = "#DBBC7F",
                text_primary = "#D3C6AA",
                text_secondary = "#C5B9A0",
                text_muted = "#9DA9A0",
            ),
        ),
    )

    private val BUILTIN_IDS: Set<String> = BUILTIN_THEMES.map { it.id }.toSet()

    fun isBuiltinId(id: String): Boolean = id in BUILTIN_IDS

    fun validateId(id: String): Result<String> {
        if (!ID_REGEX.matches(id)) {
            return Result.failure(
                IllegalArgumentException(
                    "Invalid theme id '$id': must be 1–64 chars matching ^[a-z0-9][a-z0-9_-]{0,63}$"
                )
            )
        }
        return Result.success(id)
    }

    fun sanitizeName(name: String): Result<String> {
        val cleaned = buildString(name.length) {
            for (ch in name) {
                if (!Character.isISOControl(ch)) append(ch)
            }
        }.trim()
        if (cleaned.isEmpty()) {
            return Result.failure(IllegalArgumentException("Theme name must not be empty"))
        }
        if (cleaned.length > 64) {
            return Result.failure(IllegalArgumentException("Theme name must be at most 64 characters"))
        }
        return Result.success(cleaned)
    }

    fun validateHex(field: String, value: String): Result<String> {
        if (!HEX_REGEX.matches(value)) {
            return Result.failure(
                IllegalArgumentException("Invalid hex color for '$field': '$value' (expected #RRGGBB)")
            )
        }
        return Result.success(value.uppercase())
    }

    fun parseHexColor(hex: String): Color? {
        if (!HEX_REGEX.matches(hex)) return null
        val rgb = hex.substring(1).toIntOrNull(16) ?: return null
        return Color(0xFF000000L or rgb.toLong())
    }

    fun validateAndNormalize(config: AnchorThemeConfig): Result<AnchorThemeConfig> {
        if (config.schema_version != SCHEMA_VERSION) {
            return Result.failure(
                IllegalArgumentException(
                    "Unsupported theme schema_version ${config.schema_version} (expected $SCHEMA_VERSION)"
                )
            )
        }
        val id = validateId(config.id).getOrElse { return Result.failure(it) }
        val name = sanitizeName(config.name).getOrElse { return Result.failure(it) }
        val c = config.colors
        val normalizedAccent = validateHex("accent", c.accent).getOrElse { return Result.failure(it) }
        val normalizedIcon = if (c.icon.isBlank()) {
            normalizedAccent
        } else {
            validateHex("icon", c.icon).getOrElse { return Result.failure(it) }
        }
        val normalizedColors = AnchorThemeColors(
            bg = validateHex("bg", c.bg).getOrElse { return Result.failure(it) },
            surface = validateHex("surface", c.surface).getOrElse { return Result.failure(it) },
            border = validateHex("border", c.border).getOrElse { return Result.failure(it) },
            accent = normalizedAccent,
            accent_hover = validateHex("accent_hover", c.accent_hover).getOrElse { return Result.failure(it) },
            connected = validateHex("connected", c.connected).getOrElse { return Result.failure(it) },
            danger = validateHex("danger", c.danger).getOrElse { return Result.failure(it) },
            warning = validateHex("warning", c.warning).getOrElse { return Result.failure(it) },
            text_primary = validateHex("text_primary", c.text_primary).getOrElse { return Result.failure(it) },
            text_secondary = validateHex("text_secondary", c.text_secondary).getOrElse { return Result.failure(it) },
            text_muted = validateHex("text_muted", c.text_muted).getOrElse { return Result.failure(it) },
            icon = normalizedIcon,
        )
        return Result.success(
            AnchorThemeConfig(
                schema_version = SCHEMA_VERSION,
                id = id,
                name = name,
                colors = normalizedColors,
            )
        )
    }

    fun parseJson(raw: String): Result<AnchorThemeConfig> {
        val byteSize = raw.toByteArray(Charsets.UTF_8).size
        if (byteSize > MAX_THEME_JSON_BYTES) {
            return Result.failure(
                IllegalArgumentException(
                    "Theme JSON too large ($byteSize bytes; max $MAX_THEME_JSON_BYTES bytes)"
                )
            )
        }
        val decoded = try {
            compactJson.decodeFromString<AnchorThemeConfig>(raw)
        } catch (e: Exception) {
            return Result.failure(IllegalArgumentException("Invalid theme JSON: ${e.message}"))
        }
        return validateAndNormalize(decoded)
    }

    fun toJsonPretty(config: AnchorThemeConfig): Result<String> {
        val normalized = validateAndNormalize(config).getOrElse { return Result.failure(it) }
        return Result.success(prettyJson.encodeToString(normalized))
    }

    fun toJsonCompact(config: AnchorThemeConfig): Result<String> {
        val normalized = validateAndNormalize(config).getOrElse { return Result.failure(it) }
        return Result.success(compactJson.encodeToString(normalized))
    }
}

class ThemeStore(
    private val themesDir: File,
    private val readActiveId: () -> String?,
    private val writeActiveId: (String) -> Unit,
    private val applyToPalette: (AnchorThemeConfig) -> Unit = { ActiveAnchorPalette.apply(it) },
) {
    constructor(context: Context) : this(
        themesDir = File(context.filesDir, "themes"),
        readActiveId = {
            context.getSharedPreferences("anchor_prefs", Context.MODE_PRIVATE)
                .getString("active_theme_id", ThemeSchema.DEFAULT_THEME_ID)
        },
        writeActiveId = { id ->
            context.getSharedPreferences("anchor_prefs", Context.MODE_PRIVATE)
                .edit()
                .putString("active_theme_id", id)
                .apply()
        },
    )

    private val lock = Any()
    private val themesMap = LinkedHashMap<String, AnchorThemeConfig>()

    private val _installedThemes = MutableStateFlow<List<AnchorThemeConfig>>(ThemeSchema.BUILTIN_THEMES)
    val installedThemes: StateFlow<List<AnchorThemeConfig>> = _installedThemes.asStateFlow()

    private val _activeTheme = MutableStateFlow(ThemeSchema.BUILTIN_THEMES.first())
    val activeTheme: StateFlow<AnchorThemeConfig> = _activeTheme.asStateFlow()

    private val _desktopThemes = MutableStateFlow<List<AnchorThemeConfig>>(emptyList())
    val desktopThemes: StateFlow<List<AnchorThemeConfig>> = _desktopThemes.asStateFlow()

    private val _desktopActiveThemeId = MutableStateFlow<String?>(null)
    val desktopActiveThemeId: StateFlow<String?> = _desktopActiveThemeId.asStateFlow()

    init {
        loadFromDisk()
    }

    private fun loadFromDisk() {
        synchronized(lock) {
            themesMap.clear()
            for (preset in ThemeSchema.BUILTIN_THEMES) {
                themesMap[preset.id] = preset
            }
            if (themesDir.exists() && themesDir.isDirectory) {
                themesDir.listFiles()?.forEach { file ->
                    if (!file.isFile || !file.name.endsWith(".json")) return@forEach
                    if (file.length() > ThemeSchema.MAX_THEME_JSON_BYTES) return@forEach
                    val raw = runCatching { file.readText(Charsets.UTF_8) }.getOrNull() ?: return@forEach
                    ThemeSchema.parseJson(raw).onSuccess { cfg ->
                        themesMap[cfg.id] = cfg
                    }
                }
            }
            val savedId = readActiveId()?.trim()
            val chosen = (savedId?.let { themesMap[it] }) ?: themesMap[ThemeSchema.DEFAULT_THEME_ID]!!
            _installedThemes.value = sortedThemeList()
            _activeTheme.value = chosen
            applyToPalette(chosen)
        }
    }

    private fun sortedThemeList(): List<AnchorThemeConfig> {
        val builtins = ThemeSchema.BUILTIN_THEMES.mapNotNull { themesMap[it.id] }
        val custom = themesMap.values
            .filter { !ThemeSchema.isBuiltinId(it.id) }
            .sortedWith(compareBy<AnchorThemeConfig> { it.name.lowercase() }.thenBy { it.id })
        return builtins + custom
    }

    fun applyTheme(id: String): Result<AnchorThemeConfig> = synchronized(lock) {
        val cfg = themesMap[id]
            ?: return Result.failure(IllegalArgumentException("Theme '$id' not found"))
        writeActiveId(cfg.id)
        _activeTheme.value = cfg
        applyToPalette(cfg)
        Result.success(cfg)
    }

    fun upsertTheme(config: AnchorThemeConfig): Result<AnchorThemeConfig> = synchronized(lock) {
        val normalized = ThemeSchema.validateAndNormalize(config).getOrElse { return Result.failure(it) }
        val json = ThemeSchema.toJsonPretty(normalized).getOrElse { return Result.failure(it) }
        try {
            if (!themesDir.exists()) themesDir.mkdirs()
            val target = File(themesDir, "${normalized.id}.json")
            target.writeText(json, Charsets.UTF_8)
        } catch (e: Exception) {
            return Result.failure(IllegalStateException("Failed to save theme: ${e.message}", e))
        }
        themesMap[normalized.id] = normalized
        _installedThemes.value = sortedThemeList()
        if (_activeTheme.value.id == normalized.id) {
            _activeTheme.value = normalized
            applyToPalette(normalized)
        }
        Result.success(normalized)
    }

    fun importJson(raw: String): Result<AnchorThemeConfig> {
        val parsed = ThemeSchema.parseJson(raw).getOrElse { return Result.failure(it) }
        return upsertTheme(parsed)
    }

    fun deleteTheme(id: String): Result<Unit> = synchronized(lock) {
        val validId = ThemeSchema.validateId(id).getOrElse { return Result.failure(it) }
        if (ThemeSchema.isBuiltinId(validId)) {
            return Result.failure(IllegalArgumentException("Cannot delete built-in theme '$validId'"))
        }
        if (themesMap.remove(validId) == null) {
            return Result.failure(IllegalArgumentException("Theme '$validId' not found"))
        }
        runCatching { File(themesDir, "$validId.json").delete() }
        _installedThemes.value = sortedThemeList()
        if (_activeTheme.value.id == validId) {
            val fallback = themesMap[ThemeSchema.DEFAULT_THEME_ID] ?: ThemeSchema.BUILTIN_THEMES.first()
            writeActiveId(fallback.id)
            _activeTheme.value = fallback
            applyToPalette(fallback)
        }
        Result.success(Unit)
    }

    fun onRemoteCatalogReceived(
        entries: List<DeviceProtocol.ThemeItem>,
        remoteActiveId: String,
    ) {
        val valid = LinkedHashMap<String, AnchorThemeConfig>()
        for (entry in entries.take(64)) {
            ThemeSchema.parseJson(entry.json).onSuccess { cfg ->
                valid[cfg.id] = cfg
            }
        }
        _desktopThemes.value = valid.values.toList()
        _desktopActiveThemeId.value = remoteActiveId.takeIf { it.isNotBlank() }
    }

    fun clearRemoteCatalog() {
        _desktopThemes.value = emptyList()
        _desktopActiveThemeId.value = null
    }

    fun buildOutboundCatalog(): Pair<List<DeviceProtocol.ThemeItem>, String> = synchronized(lock) {
        val items = sortedThemeList().mapNotNull { cfg ->
            val json = ThemeSchema.toJsonCompact(cfg).getOrNull() ?: return@mapNotNull null
            DeviceProtocol.ThemeItem(
                id = cfg.id,
                name = cfg.name,
                json = json,
            )
        }
        Pair(items, _activeTheme.value.id)
    }
}
