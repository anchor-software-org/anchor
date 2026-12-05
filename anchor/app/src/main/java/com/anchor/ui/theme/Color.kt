package com.anchor.ui.theme

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp

/**
 * Live Compose-observable color palette backed by the active [AnchorThemeConfig].
 * Updating this object via [apply] immediately recomposes every screen and
 * component in the Android app.
 */
object ActiveAnchorPalette {
    var bg by mutableStateOf(Color(0xFF2E3440))
    var surface by mutableStateOf(Color(0xFF3B4252))
    var border by mutableStateOf(Color(0xFF434C5E))
    var surfaceHigh by mutableStateOf(Color(0xFF4C566A))

    var accent by mutableStateOf(Color(0xFF5B9BEA))
    var accentHover by mutableStateOf(Color(0xFF73AEF0))
    var icon by mutableStateOf(Color(0xFF5B9BEA))
    var connected by mutableStateOf(Color(0xFFA3BE8C))
    var danger by mutableStateOf(Color(0xFFBF616A))
    var warning by mutableStateOf(Color(0xFFEBCB8B))

    var textPrimary by mutableStateOf(Color(0xFFECEFF4))
    var textSecondary by mutableStateOf(Color(0xFFE5E9F0))
    var textMuted by mutableStateOf(Color(0xFFD8DEE9))
    var textFaint by mutableStateOf(Color(0xFF9AA5B8))

    fun apply(config: AnchorThemeConfig) {
        val c = config.colors
        val parsedBg = ThemeSchema.parseHexColor(c.bg) ?: Color(0xFF2E3440)
        val parsedSurface = ThemeSchema.parseHexColor(c.surface) ?: Color(0xFF3B4252)
        val parsedBorder = ThemeSchema.parseHexColor(c.border) ?: Color(0xFF434C5E)
        val parsedMuted = ThemeSchema.parseHexColor(c.text_muted) ?: Color(0xFFD8DEE9)

        bg = parsedBg
        surface = parsedSurface
        border = parsedBorder
        surfaceHigh = lerp(parsedBorder, Color.White, 0.08f)

        val parsedAccent = ThemeSchema.parseHexColor(c.accent) ?: Color(0xFF5B9BEA)
        accent = parsedAccent
        accentHover = ThemeSchema.parseHexColor(c.accent_hover) ?: Color(0xFF73AEF0)
        icon = ThemeSchema.parseHexColor(c.icon) ?: parsedAccent
        connected = ThemeSchema.parseHexColor(c.connected) ?: Color(0xFFA3BE8C)
        danger = ThemeSchema.parseHexColor(c.danger) ?: Color(0xFFBF616A)
        warning = ThemeSchema.parseHexColor(c.warning) ?: Color(0xFFEBCB8B)

        textPrimary = ThemeSchema.parseHexColor(c.text_primary) ?: Color(0xFFECEFF4)
        textSecondary = ThemeSchema.parseHexColor(c.text_secondary) ?: Color(0xFFE5E9F0)
        textMuted = parsedMuted
        textFaint = if (config.id == ThemeSchema.DEFAULT_THEME_ID && c.bg == "#2E3440" && c.text_muted == "#D8DEE9") {
            Color(0xFF9AA5B8)
        } else {
            lerp(parsedBg, parsedMuted, 0.62f)
        }
        LauncherIconManager.scheduleForTheme(config)
    }
}

// Dynamic theme getters — every existing screen automatically reacts to theme changes.
val NordDark0: Color get() = ActiveAnchorPalette.bg
val NordDark1: Color get() = ActiveAnchorPalette.surface
val NordDark2: Color get() = ActiveAnchorPalette.border
val NordDark3: Color get() = ActiveAnchorPalette.surfaceHigh

val AnchorSky: Color get() = ActiveAnchorPalette.accent
val AnchorSkyHover: Color get() = ActiveAnchorPalette.accentHover
val AnchorIconColor: Color get() = ActiveAnchorPalette.icon
val AnchorGreen: Color get() = ActiveAnchorPalette.connected
val AnchorRed: Color get() = ActiveAnchorPalette.danger
val AnchorAmber: Color get() = ActiveAnchorPalette.warning

val NordLight2: Color get() = ActiveAnchorPalette.textPrimary
val NordLight1: Color get() = ActiveAnchorPalette.textSecondary
val NordLight0: Color get() = ActiveAnchorPalette.textMuted
val NordMuted: Color get() = ActiveAnchorPalette.textFaint

// Legacy symbol aliases kept so existing screens compile cleanly without churn.
val AnchorBlue80: Color get() = AnchorSky
val NavyBlue80: Color get() = NordDark2
val SeaGreen80: Color get() = AnchorGreen
val SandBeige80: Color get() = NordLight0
val CoralRed80: Color get() = AnchorRed

val AnchorBlue40: Color get() = AnchorSky
val NavyBlue40: Color get() = NordDark2
val SeaGreen40: Color get() = AnchorGreen
val SandBeige40: Color get() = NordMuted
val CoralRed40: Color get() = AnchorRed

val DeepOcean: Color get() = NordDark2
val WaveBlue: Color get() = AnchorSky
val SeaFoam: Color get() = AnchorGreen
val Lighthouse: Color get() = AnchorAmber
val RopeBeige: Color get() = NordLight0
val AnchorGray: Color get() = NordDark1

val PureWhite: Color get() = NordLight2
val OffWhite: Color get() = NordLight1
val LightGray: Color get() = NordLight0
val MediumGray: Color get() = NordMuted
val DarkGray: Color get() = NordDark1
val CharcoalBlack: Color get() = NordDark0
