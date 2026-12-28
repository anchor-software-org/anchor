package com.anchor.ui

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.plugin.ExtensionsPlugin
import com.anchor.ui.theme.*
import org.anchor.sdk.v2.capabilities.ui.*

private val LocalHaptics = staticCompositionLocalOf<Haptics?> { null }

private fun Haptics.play(haptic: UiHaptic) = when (haptic) {
    UiHaptic.UI_HAPTIC_TICK -> tick()
    UiHaptic.UI_HAPTIC_CLICK -> click()
    UiHaptic.UI_HAPTIC_HEAVY -> heavy()
    UiHaptic.UI_HAPTIC_DOUBLE -> double()
    else -> Unit
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ExtensionsScreen(
    extensionsPlugin: ExtensionsPlugin,
    isConnected: Boolean,
    focusedExtensionId: String? = null,
    hapticsEnabled: Boolean,
    onOpen: (String) -> Unit,
    onBack: () -> Unit,
    onMenuClick: () -> Unit,
) {
    val extensions by extensionsPlugin.extensions.collectAsState()
    val pinnedIds by extensionsPlugin.pinnedIds.collectAsState()
    val lastToast by extensionsPlugin.lastToast.collectAsState()
    val snackbarHostState = remember { SnackbarHostState() }

    val visibleExtensions = remember(extensions, focusedExtensionId) {
        if (focusedExtensionId != null) {
            extensions.filter { it.id == focusedExtensionId }
        } else {
            extensions
        }
    }
    val topTitle = remember(visibleExtensions, focusedExtensionId) {
        if (focusedExtensionId != null) {
            visibleExtensions.firstOrNull()?.name ?: "Extension"
        } else {
            "Extensions"
        }
    }

    val haptics = rememberHaptics(hapticsEnabled)
    LaunchedEffect(focusedExtensionId) {
        extensionsPlugin.haptics.collect { (id, haptic) ->
            if (focusedExtensionId == null || focusedExtensionId == id) haptics.play(haptic)
        }
    }

    LaunchedEffect(isConnected) {
        if (isConnected) extensionsPlugin.refresh()
    }

    LaunchedEffect(lastToast) {
        val toast = lastToast ?: return@LaunchedEffect
        if (toast.message.isNotEmpty()) {
            snackbarHostState.showSnackbar(toast.message)
        }
        extensionsPlugin.clearToast()
    }

    Scaffold(
        containerColor = NordDark0,
        snackbarHost = { SnackbarHost(snackbarHostState) },
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        topTitle,
                        color = ActiveAnchorPalette.textPrimary,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_arrow_back),
                            contentDescription = "Back",
                            tint = ActiveAnchorPalette.textPrimary,
                        )
                    }
                },
                actions = {
                    if (isConnected) {
                        TextButton(onClick = { extensionsPlugin.refresh() }) {
                            Text("Refresh", color = AnchorSky)
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0),
            )
        },
    ) { padding ->
        if (!isConnected) {
            Box(
                modifier = Modifier.fillMaxSize().padding(padding),
                contentAlignment = Alignment.Center,
            ) {
                Text("Connect to a desktop to use extensions.", color = NordLight2, fontSize = 14.sp)
            }
            return@Scaffold
        }

        if (visibleExtensions.isEmpty()) {
            Box(
                modifier = Modifier.fillMaxSize().padding(padding).padding(24.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    "No desktop extensions enabled. Enable an extension in Anchor Desktop -> Extensions.",
                    color = NordLight2,
                    fontSize = 14.sp,
                )
            }
            return@Scaffold
        }

        if (focusedExtensionId != null) {
            CompositionLocalProvider(LocalHaptics provides haptics) {
                ExtensionPage(visibleExtensions.first(), extensionsPlugin, Modifier.padding(padding))
            }
            return@Scaffold
        }

        LazyColumn(
            modifier = Modifier.fillMaxSize().padding(padding),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            items(visibleExtensions, key = { it.id }) { ext ->
                CompositionLocalProvider(LocalHaptics provides haptics) {
                    ExtensionCard(
                        ext = ext,
                        pinned = pinnedIds.contains(ext.id),
                        plugin = extensionsPlugin,
                        onOpen = { onOpen(ext.id) },
                    )
                }
            }
        }
    }
}

/** One extension with the whole screen to itself. */
@Composable
private fun ExtensionPage(ext: ExtensionDescriptor, plugin: ExtensionsPlugin, modifier: Modifier) {
    Column(
        modifier = modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        if (ext.status != ExtensionStatus.EXTENSION_STATUS_RUNNING) {
            Text(
                ext.error.ifEmpty { "${ext.name} isn't running." },
                color = ActiveAnchorPalette.danger,
                fontSize = 14.sp,
            )
            Button(
                onClick = { plugin.restartExtension(ext.id) },
                shape = RectangleShape,
                colors = ButtonDefaults.buttonColors(containerColor = AnchorSky, contentColor = NordDark0),
            ) { Text("Restart") }
        }
        if (ext.hasUiTree() && ext.uiTree.hasRoot()) {
            RenderUiNode(extId = ext.id, node = ext.uiTree.root, plugin = plugin)
        }
    }
}

@Composable
private fun ExtensionCard(
    ext: ExtensionDescriptor,
    pinned: Boolean,
    plugin: ExtensionsPlugin,
    onOpen: () -> Unit,
) {
    val (statusLabel, statusColor) = when (ext.status) {
        ExtensionStatus.EXTENSION_STATUS_RUNNING -> "Running" to ActiveAnchorPalette.connected
        ExtensionStatus.EXTENSION_STATUS_ERROR -> "Error" to ActiveAnchorPalette.danger
        ExtensionStatus.EXTENSION_STATUS_CRASH_LOOP -> "Crash loop" to ActiveAnchorPalette.danger
        else -> "Stopped" to ActiveAnchorPalette.textFaint
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(NordDark1)
            .border(1.dp, NordDark2)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            ExtensionIcon(iconName = ext.iconName, iconPng = ext.iconPng.toByteArray())
            Text(
                ext.name,
                color = ActiveAnchorPalette.textPrimary,
                fontWeight = FontWeight.SemiBold,
                fontSize = 15.sp,
                modifier = Modifier.weight(1f),
            )
            Text(
                statusLabel,
                color = statusColor,
                fontSize = 11.sp,
                softWrap = false,
                modifier = Modifier.background(NordDark0).padding(horizontal = 6.dp, vertical = 2.dp),
            )
        }
        if (ext.description.isNotEmpty()) {
            Text(ext.description, color = NordLight2, fontSize = 12.sp)
        }
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
            if (ext.status == ExtensionStatus.EXTENSION_STATUS_ERROR ||
                ext.status == ExtensionStatus.EXTENSION_STATUS_CRASH_LOOP
            ) {
                TextButton(onClick = { plugin.restartExtension(ext.id) }) {
                    Text("Restart", color = AnchorSky, fontSize = 12.sp)
                }
            }
            TextButton(onClick = { plugin.togglePinned(ext.id) }) {
                Text(
                    if (pinned) "Unpin" else "Pin",
                    color = if (pinned) AnchorSky else NordLight2,
                    fontSize = 12.sp,
                )
            }
            TextButton(onClick = onOpen) { Text("Open", color = AnchorSky, fontSize = 12.sp) }
        }

        if (ext.error.isNotEmpty()) {
            Text(
                text = ext.error,
                color = ActiveAnchorPalette.danger,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(NordDark0)
                    .padding(10.dp),
            )
        }

        if (ext.hasUiTree() && ext.uiTree.hasRoot()) {
            HorizontalDivider(thickness = 1.dp, color = NordDark2)
            RenderUiNode(extId = ext.id, node = ext.uiTree.root, plugin = plugin)
        }
    }
}

@Composable
fun ExtensionIcon(iconName: String, iconPng: ByteArray) {
    val bitmap = remember(iconPng.contentHashCode()) {
        if (iconPng.isNotEmpty()) {
            runCatching {
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeByteArray(iconPng, 0, iconPng.size, bounds)
                val maxDim = maxOf(bounds.outWidth, bounds.outHeight)
                if (maxDim <= 0 || maxDim > 1024) {
                    null
                } else {
                    var sample = 1
                    while (maxDim / sample > 96) sample *= 2
                    val opts = BitmapFactory.Options().apply { inSampleSize = sample }
                    BitmapFactory.decodeByteArray(iconPng, 0, iconPng.size, opts)?.asImageBitmap()
                }
            }.getOrNull()
        } else {
            null
        }
    }
    if (bitmap != null) {
        Image(
            bitmap = bitmap,
            contentDescription = iconName,
            modifier = Modifier.size(22.dp),
        )
        return
    }
    Icon(
        painter = painterResource(extensionIconRes(iconName)),
        contentDescription = iconName,
        tint = AnchorSky,
        modifier = Modifier.size(20.dp),
    )
}

private fun extensionIconRes(iconName: String): Int =
    when (iconName.trim().lowercase()) {
        "bell", "notif", "notifications" -> R.drawable.ic_bell
        "camera", "video" -> R.drawable.ic_camera
        "clipboard", "copy" -> R.drawable.ic_clipboard
        "folder", "files" -> R.drawable.ic_folder
        "message", "chat" -> R.drawable.ic_message
        "monitor", "display", "screen" -> R.drawable.ic_monitor
        "mouse", "pointer" -> R.drawable.ic_mouse_pointer
        "music", "audio", "media" -> R.drawable.ic_music
        "palette", "color", "lightbulb", "light", "lamp" -> R.drawable.ic_palette
        "next" -> R.drawable.ic_skip_next
        "pause" -> R.drawable.ic_pause
        "play", "power", "bolt" -> R.drawable.ic_play
        "previous" -> R.drawable.ic_skip_prev
        "send" -> R.drawable.ic_send
        "terminal", "shell", "cpu", "code" -> R.drawable.ic_terminal
        else -> R.drawable.ic_sliders
    }

private fun toneColor(tone: UiTone): Color = when (tone) {
    UiTone.UI_TONE_PRIMARY -> ActiveAnchorPalette.accent
    UiTone.UI_TONE_SUCCESS -> ActiveAnchorPalette.connected
    UiTone.UI_TONE_WARNING -> ActiveAnchorPalette.warning
    UiTone.UI_TONE_DANGER -> ActiveAnchorPalette.danger
    UiTone.UI_TONE_MUTED -> ActiveAnchorPalette.textFaint
    else -> ActiveAnchorPalette.textPrimary
}

/** Text, badges and buttons that sit side by side until they don't fit. */
private fun UiNode.isInline() = when (kindCase) {
    UiNode.KindCase.TEXT, UiNode.KindCase.BADGE -> true
    UiNode.KindCase.BUTTON -> button.size == UiSize.UI_SIZE_DEFAULT
    else -> false
}

/** Columns of the same width. There are fewer of them if a word or number wouldn't fit. */
@Composable
private fun FittingGrid(
    columns: Int,
    gap: Dp,
    alignment: Alignment.Vertical = Alignment.Top,
    content: @Composable () -> Unit,
) {
    Layout(content, Modifier.fillMaxWidth()) { measurables, constraints ->
        val space = gap.roundToPx()
        val needed = measurables.maxOfOrNull { it.minIntrinsicWidth(Constraints.Infinity) } ?: 0
        fun width(count: Int) = (constraints.maxWidth - space * (count - 1)) / count
        var count = columns
        while (count > 1 && width(count) < needed) count = (count + 1) / 2

        val rows = measurables.map { it.measure(Constraints.fixedWidth(maxOf(0, width(count)))) }.chunked(count)
        val heights = rows.map { row -> row.maxOf { it.height } }
        layout(constraints.maxWidth, heights.sum() + space * maxOf(0, rows.size - 1)) {
            var y = 0
            rows.forEachIndexed { i, row ->
                row.forEachIndexed { column, child ->
                    child.place(column * (width(count) + space), y + alignment.align(child.height, heights[i]))
                }
                y += heights[i] + space
            }
        }
    }
}

/** [fillWidth] makes a button as wide as the grid column it's in. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun RenderUiNode(
    extId: String,
    node: UiNode,
    plugin: ExtensionsPlugin,
    fillWidth: Boolean = false,
) {
    when (node.kindCase) {
        UiNode.KindCase.VSTACK -> {
            val v = node.vstack
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(v.gap.coerceIn(2, 24).dp),
            ) {
                v.childrenList.forEach { RenderUiNode(extId, it, plugin) }
            }
        }
        UiNode.KindCase.HSTACK -> {
            val h = node.hstack
            val gap = h.gap.coerceIn(2, 24).dp
            if (h.childrenList.all { it.isInline() }) {
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(gap),
                    verticalArrangement = Arrangement.spacedBy(gap),
                ) {
                    h.childrenList.forEach {
                        Box(modifier = Modifier.align(Alignment.CenterVertically)) { RenderUiNode(extId, it, plugin) }
                    }
                }
            } else {
                FittingGrid(h.childrenCount, gap, Alignment.CenterVertically) {
                    h.childrenList.forEach { Box { RenderUiNode(extId, it, plugin) } }
                }
            }
        }
        UiNode.KindCase.GRID -> {
            val g = node.grid
            val cols = if (g.columns in 1..4) g.columns else 2
            FittingGrid(cols, g.gap.coerceIn(4, 20).dp) {
                g.childrenList.forEach { Box { RenderUiNode(extId, it, plugin, fillWidth = true) } }
            }
        }
        UiNode.KindCase.CARD -> {
            val c = node.card
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(NordDark0)
                    .border(1.dp, NordDark2)
                    .padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (c.title.isNotEmpty()) {
                    Text(c.title, color = ActiveAnchorPalette.textPrimary, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
                }
                if (c.subtitle.isNotEmpty()) {
                    Text(c.subtitle, color = NordLight2, fontSize = 12.sp)
                }
                c.childrenList.forEach { RenderUiNode(extId, it, plugin) }
            }
        }
        UiNode.KindCase.TEXT -> {
            val t = node.text
            val size = when (t.emphasis) {
                UiEmphasis.UI_EMPHASIS_TITLE -> 16.sp
                UiEmphasis.UI_EMPHASIS_SUBTITLE -> 14.sp
                UiEmphasis.UI_EMPHASIS_CAPTION -> 11.sp
                else -> 13.sp
            }
            val weight = when (t.emphasis) {
                UiEmphasis.UI_EMPHASIS_TITLE -> FontWeight.SemiBold
                UiEmphasis.UI_EMPHASIS_SUBTITLE -> FontWeight.Medium
                else -> FontWeight.Normal
            }
            Text(
                text = t.text,
                color = toneColor(t.tone),
                fontSize = size,
                fontWeight = weight,
                fontFamily = if (t.emphasis == UiEmphasis.UI_EMPHASIS_MONO) FontFamily.Monospace else FontFamily.Default,
            )
        }
        UiNode.KindCase.BADGE -> {
            val b = node.badge
            val col = toneColor(b.tone)
            Text(
                text = b.text,
                color = col,
                fontSize = 11.sp,
                modifier = Modifier
                    .background(NordDark1)
                    .border(1.dp, col)
                    .padding(horizontal = 8.dp, vertical = 2.dp),
            )
        }
        UiNode.KindCase.PROGRESS -> {
            val p = node.progress
            val v = p.value.coerceIn(0f, 1f)
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(p.label, color = NordLight2, fontSize = 12.sp, modifier = Modifier.weight(1f))
                    Text("${(v * 100).toInt()}%", color = ActiveAnchorPalette.textPrimary, fontSize = 12.sp, softWrap = false)
                }
                LinearProgressIndicator(
                    progress = { v },
                    modifier = Modifier.fillMaxWidth().height(6.dp),
                    color = toneColor(p.tone),
                    trackColor = NordDark2,
                )
            }
        }
        UiNode.KindCase.METRIC -> {
            val m = node.metric
            Column(
                modifier = Modifier.fillMaxWidth().background(NordDark1).padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(m.label, color = NordLight2, fontSize = 11.sp)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    FitText(
                        m.value,
                        color = toneColor(m.tone),
                        fontWeight = FontWeight.SemiBold,
                        fontSize = when (m.size) {
                            UiSize.UI_SIZE_LARGE -> 28.sp
                            UiSize.UI_SIZE_EXTRA_LARGE -> 48.sp
                            else -> 18.sp
                        },
                    )
                    if (m.unit.isNotEmpty()) {
                        Text(m.unit, color = NordLight2, fontSize = 12.sp, modifier = Modifier.align(Alignment.Bottom))
                    }
                }
            }
        }
        UiNode.KindCase.DIVIDER -> {
            HorizontalDivider(thickness = 1.dp, color = NordDark2)
        }
        UiNode.KindCase.BUTTON -> {
            val btn = node.button
            val bg = if (btn.tone == UiTone.UI_TONE_PRIMARY || btn.tone == UiTone.UI_TONE_SUCCESS) {
                toneColor(btn.tone)
            } else {
                NordDark2
            }
            val fg = if (btn.tone == UiTone.UI_TONE_PRIMARY || btn.tone == UiTone.UI_TONE_SUCCESS) {
                NordDark0
            } else {
                toneColor(btn.tone)
            }
            val (height, textSize) = when (btn.size) {
                UiSize.UI_SIZE_LARGE -> 80.dp to 18.sp
                UiSize.UI_SIZE_EXTRA_LARGE -> 200.dp to 28.sp
                else -> 48.dp to 14.sp
            }
            val fill = fillWidth || height > 48.dp
            val haptics = LocalHaptics.current
            Button(
                onClick = {
                    haptics?.play(btn.haptic)
                    plugin.sendClick(extId, btn.id)
                },
                modifier = Modifier
                    .then(if (fill) Modifier.fillMaxWidth() else Modifier)
                    .heightIn(min = height),
                enabled = !btn.disabled,
                shape = RectangleShape,
                colors = ButtonDefaults.buttonColors(containerColor = bg, contentColor = fg),
                contentPadding = PaddingValues(horizontal = if (fill) 8.dp else 20.dp, vertical = 8.dp),
            ) {
                if (btn.iconName.isNotEmpty()) {
                    Icon(
                        painter = painterResource(extensionIconRes(btn.iconName)),
                        contentDescription = null,
                        modifier = Modifier.size(with(LocalDensity.current) { textSize.toDp() } + 4.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                }
                Text(btn.label, fontSize = textSize, lineHeight = textSize * 1.3f, textAlign = TextAlign.Center)
            }
        }
        UiNode.KindCase.TOGGLE -> {
            val tog = node.toggle
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    tog.label,
                    color = ActiveAnchorPalette.textPrimary,
                    fontSize = 14.sp,
                    modifier = Modifier.weight(1f),
                )
                Switch(
                    checked = tog.checked,
                    enabled = !tog.disabled,
                    onCheckedChange = { plugin.sendToggle(extId, tog.id, it) },
                )
            }
        }
        UiNode.KindCase.SLIDER -> {
            val sl = node.slider
            val min = if (sl.min.isFinite()) sl.min else 0f
            val max = if (sl.max.isFinite() && sl.max > min) sl.max else min + 1f
            val step = if (sl.step.isFinite() && sl.step > 0f) sl.step else 0f
            fun quantize(v: Float): Float {
                val clamped = v.coerceIn(min, max)
                return if (step > 0f) {
                    (min + kotlin.math.round((clamped - min) / step) * step).coerceIn(min, max)
                } else {
                    clamped
                }
            }
            val initial = if (sl.value.isFinite()) quantize(sl.value) else min
            var localValue by remember(sl.id, initial) { mutableFloatStateOf(initial) }
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(
                        sl.label,
                        color = ActiveAnchorPalette.textPrimary,
                        fontSize = 13.sp,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        "${localValue.toInt()}${sl.unit}",
                        color = AnchorSky,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 13.sp,
                        softWrap = false,
                    )
                }
                Slider(
                    value = localValue,
                    enabled = !sl.disabled,
                    valueRange = min..max,
                    onValueChange = {
                        val q = quantize(it)
                        if (q != localValue) {
                            localValue = q
                            if (sl.optimistic) {
                                plugin.sendSlider(extId, sl.id, q)
                            }
                        }
                    },
                    onValueChangeFinished = {
                        plugin.sendSlider(extId, sl.id, localValue)
                    },
                )
            }
        }
        UiNode.KindCase.SELECT -> {
            val sel = node.select
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                if (sel.label.isNotEmpty()) {
                    Text(sel.label, color = NordLight2, fontSize = 12.sp)
                }
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    sel.optionsList.forEach { opt ->
                        val active = opt.value == sel.selected
                        Text(
                            text = opt.label,
                            color = if (active) NordDark0 else ActiveAnchorPalette.textPrimary,
                            fontSize = 14.sp,
                            modifier = Modifier
                                .heightIn(min = 48.dp)
                                .background(if (active) AnchorSky else NordDark2)
                                .clickable(enabled = !sel.disabled) {
                                    plugin.sendSelect(extId, sel.id, opt.value)
                                }
                                .padding(horizontal = 14.dp, vertical = 6.dp)
                                .wrapContentHeight(),
                        )
                    }
                }
            }
        }
        UiNode.KindCase.TEXT_INPUT -> {
            val inp = node.textInput
            var draft by remember(inp.id, inp.value) { mutableStateOf(inp.value) }
            FlowRow(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    enabled = !inp.disabled,
                    singleLine = true,
                    placeholder = { Text(inp.placeholder, color = NordLight2) },
                    modifier = Modifier.weight(1f).widthIn(min = 160.dp),
                )
                Button(
                    onClick = { plugin.sendText(extId, inp.id, draft) },
                    modifier = Modifier.align(Alignment.CenterVertically),
                    enabled = !inp.disabled,
                    shape = RectangleShape,
                    colors = ButtonDefaults.buttonColors(containerColor = AnchorSky, contentColor = NordDark0),
                ) {
                    Text(inp.submitLabel.ifEmpty { "Send" })
                }
            }
        }
        else -> {}
    }
}
