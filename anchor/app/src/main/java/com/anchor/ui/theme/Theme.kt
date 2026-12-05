package com.anchor.ui.theme

import android.app.Activity
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat

private fun buildActiveColorScheme(): ColorScheme = darkColorScheme(
    primary = AnchorSky,
    onPrimary = NordDark0,
    primaryContainer = NordDark2,
    onPrimaryContainer = NordLight2,

    secondary = AnchorGreen,
    onSecondary = NordDark0,
    secondaryContainer = NordDark2,
    onSecondaryContainer = AnchorGreen,

    tertiary = AnchorAmber,
    onTertiary = NordDark0,
    tertiaryContainer = NordDark2,
    onTertiaryContainer = AnchorAmber,

    background = NordDark0,
    onBackground = NordLight2,
    surface = NordDark1,
    onSurface = NordLight2,
    surfaceContainerLowest = NordDark0,
    surfaceContainerLow = NordDark0,
    surfaceContainer = NordDark1,
    surfaceContainerHigh = NordDark1,
    surfaceContainerHighest = NordDark2,

    surfaceVariant = NordDark1,
    onSurfaceVariant = NordLight0,

    outline = NordDark2,
    outlineVariant = NordDark2,

    error = AnchorRed,
    onError = NordLight2,
    errorContainer = NordDark2,
    onErrorContainer = AnchorRed,
)

// Sharp, zero-radius corners matching the desktop GPUI shell.
private val AnchorV2Shapes = Shapes(
    extraSmall = RoundedCornerShape(0.dp),
    small = RoundedCornerShape(0.dp),
    medium = RoundedCornerShape(0.dp),
    large = RoundedCornerShape(0.dp),
    extraLarge = RoundedCornerShape(0.dp),
)

@Composable
fun AnchorTheme(
    darkTheme: Boolean = true,
    dynamicColor: Boolean = false,
    content: @Composable () -> Unit,
) {
    val colorScheme = buildActiveColorScheme()
    val statusBarBg = NordDark0
    val view = LocalView.current
    if (!view.isInEditMode) {
        SideEffect {
            val window = (view.context as? Activity)?.window ?: return@SideEffect
            @Suppress("DEPRECATION")
            window.statusBarColor = statusBarBg.toArgb()
            @Suppress("DEPRECATION")
            window.navigationBarColor = statusBarBg.toArgb()
            val insetsController = WindowCompat.getInsetsController(window, view)
            insetsController.isAppearanceLightStatusBars = false
            insetsController.isAppearanceLightNavigationBars = false
        }
    }

    MaterialTheme(
        colorScheme = colorScheme,
        shapes = AnchorV2Shapes,
        typography = Typography,
        content = content,
    )
}
