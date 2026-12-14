package com.anchor.ui.theme

import android.content.ComponentName
import android.content.Context
import android.content.pm.PackageManager
import android.util.Log

/**
 * Zero-jank Android home-screen launcher icon switcher using `<activity-alias>`.
 *
 * Instead of toggling component enabled states immediately while the user is
 * still inside the Themes screen (which makes Samsung One UI and some AOSP
 * launchers kill/recreate the foreground activity), [scheduleForTheme] records
 * the desired alias and [applyPendingIfNeeded] commits it in `MainActivity.onStop()`
 * with `DONT_KILL_APP` as soon as the user backgrounds the app.
 */
object LauncherIconManager {
    private const val TAG = "anchor"

    enum class IconPreset(
        val aliasSuffix: String,
        val shareAliasSuffix: String,
        val themeId: String,
        val rgb: Triple<Int, Int, Int>,
    ) {
        NORD("com.anchor.AnchorLauncherNord", "com.anchor.AnchorShareNord", "anchor-nord", Triple(0x5B, 0x9B, 0xEA)),
        CATPPUCCIN("com.anchor.AnchorLauncherCatppuccin", "com.anchor.AnchorShareCatppuccin", "catppuccin-mocha", Triple(0x89, 0xB4, 0xFA)),
        TOKYO("com.anchor.AnchorLauncherTokyo", "com.anchor.AnchorShareTokyo", "tokyo-night", Triple(0x7A, 0xA2, 0xF7)),
        GRUVBOX("com.anchor.AnchorLauncherGruvbox", "com.anchor.AnchorShareGruvbox", "gruvbox-dark", Triple(0x83, 0xA5, 0x98)),
        EVERFOREST("com.anchor.AnchorLauncherEverforest", "com.anchor.AnchorShareEverforest", "everforest-dark", Triple(0x7F, 0xBB, 0xB3)),
    }

    @Volatile
    private var pendingPreset: IconPreset? = null

    fun presetForTheme(config: AnchorThemeConfig): IconPreset {
        IconPreset.entries.firstOrNull { it.themeId == config.id }?.let { return it }
        val hex = config.colors.icon.ifBlank { config.colors.accent }
        val rgb = parseRgb(hex) ?: return IconPreset.NORD
        return IconPreset.entries.minBy { preset ->
            val dr = rgb.first - preset.rgb.first
            val dg = rgb.second - preset.rgb.second
            val db = rgb.third - preset.rgb.third
            dr * dr + dg * dg + db * db
        }
    }

    fun scheduleForTheme(config: AnchorThemeConfig) {
        pendingPreset = presetForTheme(config)
    }

    fun applyPendingIfNeeded(context: Context) {
        val target = pendingPreset ?: return
        pendingPreset = null
        val pm = context.packageManager
        val pkg = context.packageName

        // Check if target is already the sole enabled launcher + share alias.
        val targetComp = ComponentName(pkg, target.aliasSuffix)
        val targetShareComp = ComponentName(pkg, target.shareAliasSuffix)
        val alreadyActive = runCatching {
            val targetEnabled = isAliasEnabled(pm, targetComp, defaultEnabled = target == IconPreset.NORD) &&
                isAliasEnabled(pm, targetShareComp, defaultEnabled = target == IconPreset.NORD)
            val othersDisabled = IconPreset.entries.filter { it != target }.all { other ->
                !isAliasEnabled(pm, ComponentName(pkg, other.aliasSuffix), defaultEnabled = other == IconPreset.NORD) &&
                    !isAliasEnabled(pm, ComponentName(pkg, other.shareAliasSuffix), defaultEnabled = other == IconPreset.NORD)
            }
            targetEnabled && othersDisabled
        }.getOrDefault(false)
        if (alreadyActive) return

        runCatching {
            // Enable the new aliases FIRST so the launcher/share sheet never sees zero entries.
            pm.setComponentEnabledSetting(
                targetComp,
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED,
                PackageManager.DONT_KILL_APP,
            )
            pm.setComponentEnabledSetting(
                targetShareComp,
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED,
                PackageManager.DONT_KILL_APP,
            )
            for (other in IconPreset.entries) {
                if (other != target) {
                    pm.setComponentEnabledSetting(
                        ComponentName(pkg, other.aliasSuffix),
                        PackageManager.COMPONENT_ENABLED_STATE_DISABLED,
                        PackageManager.DONT_KILL_APP,
                    )
                    pm.setComponentEnabledSetting(
                        ComponentName(pkg, other.shareAliasSuffix),
                        PackageManager.COMPONENT_ENABLED_STATE_DISABLED,
                        PackageManager.DONT_KILL_APP,
                    )
                }
            }
            Log.i(TAG, "Switched launcher & share icon aliases to ${target.aliasSuffix}")
        }.onFailure { err ->
            Log.w(TAG, "Launcher icon switch skipped: ${err.message}")
        }
    }

    private fun isAliasEnabled(pm: PackageManager, comp: ComponentName, defaultEnabled: Boolean): Boolean {
        return when (pm.getComponentEnabledSetting(comp)) {
            PackageManager.COMPONENT_ENABLED_STATE_ENABLED -> true
            PackageManager.COMPONENT_ENABLED_STATE_DISABLED -> false
            else -> defaultEnabled
        }
    }

    private fun parseRgb(hex: String): Triple<Int, Int, Int>? {
        if (hex.length != 7 || hex[0] != '#') return null
        val v = hex.substring(1).toIntOrNull(16) ?: return null
        return Triple((v shr 16) and 0xFF, (v shr 8) and 0xFF, v and 0xFF)
    }
}
