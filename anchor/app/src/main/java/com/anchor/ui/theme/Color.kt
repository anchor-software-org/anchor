package com.anchor.ui.theme

import androidx.compose.ui.graphics.Color

// Anchor v2 Nord slate palette — matches the desktop GPUI app.
val NordDark0 = Color(0xFF2E3440) // Primary background
val NordDark1 = Color(0xFF3B4252) // Surface / cards / hover
val NordDark2 = Color(0xFF434C5E) // Borders / active selection
val NordDark3 = Color(0xFF4C566A)

val AnchorSky = Color(0xFF5B9BEA)      // Primary accent
val AnchorSkyHover = Color(0xFF73AEF0)
val AnchorGreen = Color(0xFFA3BE8C)    // Connected border / status
val AnchorRed = Color(0xFFBF616A)      // Destructive / error
val AnchorAmber = Color(0xFFEBCB8B)    // Warning / OutcomeUnknown

val NordLight2 = Color(0xFFECEFF4)     // Primary text
val NordLight1 = Color(0xFFE5E9F0)     // Secondary interactive text
val NordLight0 = Color(0xFFD8DEE9)     // Muted metadata
val NordMuted = Color(0xFF9AA5B8)      // Faint hints

// Legacy symbol aliases kept so existing screens compile cleanly without churn.
val AnchorBlue80 = AnchorSky
val NavyBlue80 = NordDark2
val SeaGreen80 = AnchorGreen
val SandBeige80 = NordLight0
val CoralRed80 = AnchorRed

val AnchorBlue40 = AnchorSky
val NavyBlue40 = NordDark2
val SeaGreen40 = AnchorGreen
val SandBeige40 = NordMuted
val CoralRed40 = AnchorRed

val DeepOcean = NordDark2
val WaveBlue = AnchorSky
val SeaFoam = AnchorGreen
val Lighthouse = AnchorAmber
val RopeBeige = NordLight0
val AnchorGray = NordDark1

val PureWhite = NordLight2
val OffWhite = NordLight1
val LightGray = NordLight0
val MediumGray = NordMuted
val DarkGray = NordDark1
val CharcoalBlack = NordDark0
