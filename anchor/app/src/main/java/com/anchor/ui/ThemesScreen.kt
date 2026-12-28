package com.anchor.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.ui.theme.*
import kotlin.math.roundToInt

private enum class ThemeColorSlot(val key: String, val label: String) {
    BG("bg", "Background"),
    SURFACE("surface", "Surface"),
    BORDER("border", "Border"),
    ACCENT("accent", "Accent"),
    ACCENT_HOVER("accent_hover", "Accent Hover"),
    ICON("icon", "App Icon"),
    CONNECTED("connected", "Connected"),
    DANGER("danger", "Danger"),
    WARNING("warning", "Warning"),
    TEXT_PRIMARY("text_primary", "Text Primary"),
    TEXT_SECONDARY("text_secondary", "Text Secondary"),
    TEXT_MUTED("text_muted", "Text Muted");

    fun get(c: AnchorThemeColors): String = when (this) {
        BG -> c.bg
        SURFACE -> c.surface
        BORDER -> c.border
        ACCENT -> c.accent
        ACCENT_HOVER -> c.accent_hover
        ICON -> c.icon.ifBlank { c.accent }
        CONNECTED -> c.connected
        DANGER -> c.danger
        WARNING -> c.warning
        TEXT_PRIMARY -> c.text_primary
        TEXT_SECONDARY -> c.text_secondary
        TEXT_MUTED -> c.text_muted
    }

    fun set(c: AnchorThemeColors, value: String): AnchorThemeColors = when (this) {
        BG -> c.copy(bg = value)
        SURFACE -> c.copy(surface = value)
        BORDER -> c.copy(border = value)
        ACCENT -> c.copy(accent = value)
        ACCENT_HOVER -> c.copy(accent_hover = value)
        ICON -> c.copy(icon = value)
        CONNECTED -> c.copy(connected = value)
        DANGER -> c.copy(danger = value)
        WARNING -> c.copy(warning = value)
        TEXT_PRIMARY -> c.copy(text_primary = value)
        TEXT_SECONDARY -> c.copy(text_secondary = value)
        TEXT_MUTED -> c.copy(text_muted = value)
    }
}

private fun parseRgbTriplet(hex: String): Triple<Int, Int, Int> {
    if (hex.length == 7 && hex[0] == '#') {
        val v = hex.substring(1).toIntOrNull(16)
        if (v != null) {
            return Triple((v shr 16) and 0xFF, (v shr 8) and 0xFF, v and 0xFF)
        }
    }
    return Triple(0x2E, 0x34, 0x40)
}

private fun formatHex(r: Int, g: Int, b: Int): String =
    "#%02X%02X%02X".format(r.coerceIn(0, 255), g.coerceIn(0, 255), b.coerceIn(0, 255))

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ThemesScreen(
    themeStore: ThemeStore,
    isConnected: Boolean,
    onSyncToDesktop: (applyOnDesktop: Boolean) -> Boolean,
    onBack: () -> Unit,
    onMenuClick: () -> Unit,
) {
    val context = LocalContext.current
    val activeTheme by themeStore.activeTheme.collectAsState()
    val installedThemes by themeStore.installedThemes.collectAsState()
    val desktopThemes by themeStore.desktopThemes.collectAsState()
    val desktopActiveId by themeStore.desktopActiveThemeId.collectAsState()

    var statusText by remember { mutableStateOf<String?>(null) }
    var statusIsError by remember { mutableStateOf(false) }

    LaunchedEffect(statusText) {
        if (statusText != null) {
            kotlinx.coroutines.delay(3000)
            statusText = null
        }
    }

    // Custom Theme Maker state
    var draftName by remember { mutableStateOf("${activeTheme.name} Custom") }
    var draftId by remember { mutableStateOf("${activeTheme.id}-custom") }
    var draftColors by remember { mutableStateOf(activeTheme.colors) }
    var selectedSlot by remember { mutableStateOf(ThemeColorSlot.ACCENT) }
    var pendingExportTheme by remember { mutableStateOf<AnchorThemeConfig?>(null) }

    fun showStatus(msg: String, isError: Boolean = false) {
        statusText = msg
        statusIsError = isError
    }

    fun loadIntoMaker(cfg: AnchorThemeConfig) {
        if (ThemeSchema.isBuiltinId(cfg.id)) {
            draftName = "${cfg.name} Custom"
            draftId = "${cfg.id}-custom"
        } else {
            draftName = cfg.name
            draftId = cfg.id
        }
        draftColors = cfg.colors
        showStatus("Loaded '${cfg.name}' into theme maker")
    }

    // SAF Import JSON
    val importLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument()
    ) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        runCatching {
            val bytes = context.contentResolver.openInputStream(uri)?.use { input ->
                val buf = ByteArray(ThemeSchema.MAX_THEME_JSON_BYTES + 1)
                var total = 0
                while (total < buf.size) {
                    val read = input.read(buf, total, buf.size - total)
                    if (read <= 0) break
                    total += read
                }
                if (total > ThemeSchema.MAX_THEME_JSON_BYTES) {
                    error("Theme file exceeds ${ThemeSchema.MAX_THEME_JSON_BYTES} bytes limit")
                }
                buf.copyOf(total)
            } ?: error("Could not read selected file")
            val raw = bytes.toString(Charsets.UTF_8)
            themeStore.importJson(raw).getOrThrow()
        }.onSuccess { imported ->
            themeStore.applyTheme(imported.id)
            if (isConnected) onSyncToDesktop(false)
            showStatus("Imported & applied '${imported.name}' (${imported.id})")
        }.onFailure { err ->
            showStatus(err.message ?: "Import failed", isError = true)
        }
    }

    // SAF Export JSON
    val exportLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.CreateDocument("application/json")
    ) { uri: Uri? ->
        val themeToExport = pendingExportTheme
        pendingExportTheme = null
        if (uri == null || themeToExport == null) return@rememberLauncherForActivityResult
        runCatching {
            val json = ThemeSchema.toJsonPretty(themeToExport).getOrThrow()
            context.contentResolver.openOutputStream(uri)?.use { out ->
                out.write(json.toByteArray(Charsets.UTF_8))
            } ?: error("Could not open destination file")
        }.onSuccess {
            showStatus("Exported '${themeToExport.name}' JSON")
        }.onFailure { err ->
            showStatus(err.message ?: "Export failed", isError = true)
        }
    }

    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = {
                        Text(
                            "Themes",
                            color = NordLight2,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = onBack) {
                            Icon(
                                painter = painterResource(R.drawable.ic_arrow_back),
                                contentDescription = "Back",
                                tint = NordLight1,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    actions = {
                        IconButton(onClick = onMenuClick) {
                            Icon(
                                painter = painterResource(R.drawable.ic_menu),
                                contentDescription = "Menu",
                                tint = NordLight1,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = NordDark0,
                    ),
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .background(NordDark0),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Top action bar: Import JSON + Sync themes + Sync & Apply
            item {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AnchorQuietButton(
                            onClick = { importLauncher.launch(arrayOf("application/json", "text/plain", "*/*")) },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Import JSON", fontSize = 12.sp)
                        }
                        AnchorQuietButton(
                            onClick = {
                                if (onSyncToDesktop(false)) {
                                    showStatus("Synced ${installedThemes.size} themes to Desktop")
                                } else {
                                    showStatus("Connect to Desktop to sync themes", isError = true)
                                }
                            },
                            enabled = isConnected,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Sync themes", fontSize = 12.sp)
                        }
                    }
                    AnchorPrimaryButton(
                        onClick = {
                            if (onSyncToDesktop(true)) {
                                showStatus("Synced & applied '${activeTheme.name}' on Desktop")
                            } else {
                                showStatus("Connect to Desktop to sync themes", isError = true)
                            }
                        },
                        enabled = isConnected,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Sync & apply '${activeTheme.name}' on Desktop", fontSize = 12.sp)
                    }
                }
            }

            // Feedback Banner
            if (statusText != null) {
                item {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(NordDark1, RectangleShape)
                            .border(1.dp, if (statusIsError) AnchorRed else AnchorGreen, RectangleShape)
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                    ) {
                        Text(
                            text = statusText!!,
                            color = if (statusIsError) AnchorRed else NordLight2,
                            fontSize = 12.sp,
                        )
                    }
                }
            }

            // Installed Themes (shown first so phone's active theme is immediately visible)
            item {
                Text(
                    text = "INSTALLED THEMES (${installedThemes.size})",
                    fontSize = 11.sp,
                    color = NordMuted,
                    letterSpacing = 1.sp,
                )
            }
            items(installedThemes, key = { "installed-${it.id}" }) { theme ->
                val isActive = theme.id == activeTheme.id
                val isBuiltin = ThemeSchema.isBuiltinId(theme.id)
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .anchorPanel(connected = isActive)
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(Modifier.weight(1f)) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                ThemeSwatchStrip(theme.colors)
                                Text(
                                    text = theme.name,
                                    color = NordLight2,
                                    fontSize = 14.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Spacer(Modifier.height(2.dp))
                            Text(
                                text = buildString {
                                    append(theme.id)
                                    if (isActive) append(" · active")
                                    else if (isBuiltin) append(" · built-in")
                                },
                                color = if (isActive) AnchorGreen else NordMuted,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        if (!isActive) {
                            AnchorPrimaryButton(
                                onClick = {
                                    themeStore.applyTheme(theme.id).onSuccess {
                                        showStatus("Applied '${theme.name}'")
                                    }
                                },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                Text("Apply", fontSize = 11.5.sp)
                            }
                        }
                        AnchorQuietButton(
                            onClick = { loadIntoMaker(theme) },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                        ) {
                            Text("Edit", fontSize = 11.5.sp)
                        }
                        AnchorQuietButton(
                            onClick = {
                                pendingExportTheme = theme
                                exportLauncher.launch("${theme.id}.json")
                            },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                        ) {
                            Text("Export", fontSize = 11.5.sp)
                        }
                        if (!isBuiltin) {
                            AnchorTextButton(
                                onClick = {
                                    themeStore.deleteTheme(theme.id)
                                        .onSuccess {
                                            if (isConnected) onSyncToDesktop(false)
                                            showStatus("Deleted '${theme.id}'")
                                        }
                                        .onFailure { err ->
                                            showStatus(err.message ?: "Delete failed", isError = true)
                                        }
                                },
                                contentColor = AnchorRed,
                                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 6.dp),
                            ) {
                                Text("Delete", fontSize = 11.5.sp)
                            }
                        }
                    }
                }
            }

            // Desktop Themes (Sync & Install)
            if (desktopThemes.isNotEmpty()) {
                item {
                    Spacer(Modifier.height(4.dp))
                    Text(
                        text = "DESKTOP THEMES (SYNC & INSTALL)",
                        fontSize = 11.sp,
                        color = NordMuted,
                        letterSpacing = 1.sp,
                    )
                }
                items(desktopThemes, key = { "desktop-${it.id}" }) { theme ->
                    val isActiveLocally = theme.id == activeTheme.id
                    val isDesktopActive = theme.id == desktopActiveId
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .anchorPanel(connected = isActiveLocally)
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(Modifier.weight(1f)) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    ThemeSwatchStrip(theme.colors)
                                    Text(
                                        text = theme.name,
                                        color = NordLight2,
                                        fontSize = 13.5.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                Spacer(Modifier.height(2.dp))
                                Text(
                                    text = buildString {
                                        append(theme.id)
                                        if (isActiveLocally) append(" · active on phone")
                                        else if (isDesktopActive) append(" · active on desktop")
                                    },
                                    color = if (isActiveLocally) AnchorGreen else NordMuted,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            if (!isActiveLocally) {
                                AnchorPrimaryButton(
                                    onClick = {
                                        themeStore.upsertTheme(theme)
                                            .onSuccess { saved ->
                                                themeStore.applyTheme(saved.id)
                                                showStatus("Installed & applied '${saved.name}' from Desktop")
                                            }
                                            .onFailure { err ->
                                                showStatus(err.message ?: "Install failed", isError = true)
                                            }
                                    },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                                ) {
                                    Text("Install & Apply", fontSize = 11.5.sp)
                                }
                            }
                        }
                    }
                }
            }

            // Custom Theme Maker
            item {
                Spacer(Modifier.height(4.dp))
                Text(
                    text = "CUSTOM THEME MAKER",
                    fontSize = 11.sp,
                    color = NordMuted,
                    letterSpacing = 1.sp,
                )
            }
            item {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .anchorPanel()
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    val fieldColors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = AnchorSky,
                        unfocusedBorderColor = NordDark2,
                        focusedContainerColor = NordDark0,
                        unfocusedContainerColor = NordDark0,
                        focusedTextColor = NordLight2,
                        unfocusedTextColor = NordLight2,
                        cursorColor = AnchorSky,
                        focusedLabelColor = AnchorSky,
                        unfocusedLabelColor = NordMuted,
                    )

                    OutlinedTextField(
                        value = draftName,
                        onValueChange = { if (it.length <= 64) draftName = it },
                        label = { Text("Theme name", fontSize = 11.5.sp) },
                        singleLine = true,
                        shape = RectangleShape,
                        colors = fieldColors,
                        textStyle = TextStyle(fontSize = 13.sp, color = NordLight2),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = draftId,
                        onValueChange = { raw ->
                            val filtered = raw.lowercase().filter {
                                it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_'
                            }.take(64)
                            draftId = filtered
                        },
                        label = { Text("Unique ID (a-z, 0-9, -, _)", fontSize = 11.5.sp) },
                        singleLine = true,
                        shape = RectangleShape,
                        colors = fieldColors,
                        textStyle = TextStyle(
                            fontSize = 12.5.sp,
                            fontFamily = FontFamily.Monospace,
                            color = NordLight2,
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    HorizontalDivider(thickness = 1.dp, color = NordDark2)

                    // Selectable color slots
                    Text(
                        text = "Tap a color to customize:",
                        fontSize = 11.5.sp,
                        color = NordMuted,
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        ThemeColorSlot.entries.forEach { slot ->
                            val hex = slot.get(draftColors)
                            val parsed = ThemeSchema.parseHexColor(hex)
                            val isSelected = selectedSlot == slot
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(if (isSelected) NordDark2 else NordDark0, RectangleShape)
                                    .border(
                                        1.dp,
                                        if (isSelected) AnchorSky else NordDark2,
                                        RectangleShape,
                                    )
                                    .clickable { selectedSlot = slot }
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Row(
                                    modifier = Modifier.weight(1f),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(16.dp)
                                            .background(parsed ?: AnchorRed, RectangleShape)
                                            .border(1.dp, NordDark2, RectangleShape)
                                    )
                                    Text(
                                        text = slot.label,
                                        color = NordLight2,
                                        fontSize = 12.5.sp,
                                    )
                                }
                                Text(
                                    text = hex,
                                    color = if (parsed != null) NordLight0 else AnchorRed,
                                    fontSize = 12.sp,
                                    softWrap = false,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                        }
                    }

                    HorizontalDivider(thickness = 1.dp, color = NordDark2)

                    // Active slot editor: live preview swatch + #RRGGBB hex field + RGB sliders
                    val currentHex = selectedSlot.get(draftColors)
                    val parsedColor = ThemeSchema.parseHexColor(currentHex)
                    val (r, g, b) = parseRgbTriplet(currentHex)

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(48.dp)
                                .background(parsedColor ?: AnchorRed, RectangleShape)
                                .border(1.dp, NordDark2, RectangleShape)
                        )
                        OutlinedTextField(
                            value = currentHex,
                            onValueChange = { raw ->
                                val cleaned = raw.uppercase().filter {
                                    it == '#' || it in '0'..'9' || it in 'A'..'F'
                                }.take(7)
                                draftColors = selectedSlot.set(draftColors, cleaned)
                            },
                            label = { Text("${selectedSlot.label} (#RRGGBB)", fontSize = 11.sp) },
                            singleLine = true,
                            shape = RectangleShape,
                            colors = fieldColors,
                            textStyle = TextStyle(
                                fontSize = 13.sp,
                                fontFamily = FontFamily.Monospace,
                                color = NordLight2,
                            ),
                            modifier = Modifier.weight(1f),
                        )
                    }

                    RgbChannelSlider("R", r, Color(0xFFBF616A)) { newR ->
                        draftColors = selectedSlot.set(draftColors, formatHex(newR, g, b))
                    }
                    RgbChannelSlider("G", g, Color(0xFFA3BE8C)) { newG ->
                        draftColors = selectedSlot.set(draftColors, formatHex(r, newG, b))
                    }
                    RgbChannelSlider("B", b, Color(0xFF5B9BEA)) { newB ->
                        draftColors = selectedSlot.set(draftColors, formatHex(r, g, newB))
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        AnchorQuietButton(
                            onClick = { loadIntoMaker(activeTheme) },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Reset", fontSize = 12.5.sp)
                        }
                        AnchorPrimaryButton(
                            onClick = {
                                val cfg = AnchorThemeConfig(
                                    schema_version = ThemeSchema.SCHEMA_VERSION,
                                    id = draftId.trim(),
                                    name = draftName.trim(),
                                    colors = draftColors,
                                )
                                themeStore.upsertTheme(cfg)
                                    .onSuccess { saved ->
                                        themeStore.applyTheme(saved.id)
                                        draftId = saved.id
                                        draftName = saved.name
                                        draftColors = saved.colors
                                        if (isConnected) onSyncToDesktop(false)
                                        showStatus("Saved & applied '${saved.name}' (${saved.id})")
                                    }
                                    .onFailure { err ->
                                        showStatus(err.message ?: "Invalid theme", isError = true)
                                    }
                            },
                            modifier = Modifier.weight(1.5f),
                        ) {
                            Text("Save & Apply", fontSize = 12.5.sp)
                        }
                    }
                }
            }

            item { Spacer(Modifier.height(24.dp)) }
        }
    }
}

@Composable
private fun ThemeSwatchStrip(colors: AnchorThemeColors) {
    val swatches = listOf(colors.bg, colors.surface, colors.accent, colors.connected, colors.text_primary)
    Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        swatches.forEach { hex ->
            val c = ThemeSchema.parseHexColor(hex) ?: NordDark2
            Box(
                modifier = Modifier
                    .size(12.dp)
                    .background(c, RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
            )
        }
    }
}

@Composable
private fun RgbChannelSlider(
    label: String,
    value: Int,
    tint: Color,
    onChange: (Int) -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            text = label,
            color = NordLight0,
            fontSize = 11.5.sp,
            fontFamily = FontFamily.Monospace,
            softWrap = false,
            modifier = Modifier.widthIn(min = 16.dp),
        )
        Slider(
            value = value.toFloat(),
            onValueChange = { onChange(it.roundToInt()) },
            valueRange = 0f..255f,
            colors = SliderDefaults.colors(
                thumbColor = tint,
                activeTrackColor = tint,
                inactiveTrackColor = NordDark2,
            ),
            modifier = Modifier.weight(1f),
        )
        Text(
            text = value.toString().padStart(3, ' '),
            color = NordLight0,
            fontSize = 11.5.sp,
            fontFamily = FontFamily.Monospace,
            softWrap = false,
            modifier = Modifier.widthIn(min = 30.dp),
        )
    }
}
