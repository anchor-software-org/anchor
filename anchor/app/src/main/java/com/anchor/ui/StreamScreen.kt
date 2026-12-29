package com.anchor.ui

import android.content.pm.ActivityInfo
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.splineBasedDecay
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.plugin.InputPlugin
import com.anchor.plugin.StreamQuality
import com.anchor.plugin.VideoPlugin
import com.anchor.presentation.MainViewModel
import com.anchor.ui.theme.AnchorMono
import com.anchor.ui.theme.AnchorSky
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark2
import com.anchor.ui.theme.NordLight0
import com.anchor.ui.theme.NordLight1
import com.anchor.ui.theme.NordLight2
import com.anchor.ui.theme.NordMuted
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

private const val HIDE_AFTER_MS = 4_000L
private const val MESSAGE_MS = 2_500L
private val BAR_WIDTH = 52.dp
private val TICK_EVERY = 24.dp

/** Letting go slower than this, each second, stops the scroll there. */
private val GLIDE_FROM = 60.dp
private val BUTTON_MAX = 48.dp

/** What the buttons on the stream show. */
data class StreamControlsState(
    val mode: StreamMode = StreamMode.TOUCH,
    val displays: List<VideoPlugin.Display> = emptyList(),
    val selectedDisplay: Int = 0,
    val quality: StreamQuality = StreamQuality.AUTO,
    val fps: Int = 0,
    val sound: Boolean = false,
    val soundError: String? = null,
)

interface StreamActions {
    fun exit()
    fun setMode(mode: StreamMode)
    fun selectDisplay(index: Int)
    fun setQuality(quality: StreamQuality)
    fun setSound(on: Boolean)
    fun rotate()
}

/** The PC's screen, filling the phone, with its controls. */
@Composable
fun StreamScreen(viewModel: MainViewModel, onExit: () -> Unit) {
    val video = viewModel.videoPlugin
    val audio = viewModel.audioPlugin
    val input = viewModel.inputPlugin
    val touchEnabled by viewModel.touchInputOnStream.collectAsState()
    val touchpad by viewModel.sideboatTouchpadMode.collectAsState()
    val sensitivity by viewModel.touchpadSensitivity.collectAsState()
    val scrollSpeed by viewModel.scrollSpeed.collectAsState()
    val hapticsEnabled by viewModel.hapticsEnabled.collectAsState()
    val displays by video.availableDisplays.collectAsState()
    val selected by video.selectedDisplayIndex.collectAsState()
    val quality by video.quality.collectAsState()
    val fps by video.fps.collectAsState()
    val size by video.videoSize.collectAsState()
    val playing by audio.isDesktopAudioPlaying.collectAsState()
    val starting by audio.playbackStarting.collectAsState()
    val soundError by audio.lastError.collectAsState()
    val haptics = rememberHaptics(hapticsEnabled)

    val activity = LocalActivity.current
    DisposableEffect(activity) {
        onDispose { activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED }
    }
    val landscape by rememberUpdatedState(isLandscape())
    val exit by rememberUpdatedState(onExit)
    val actions = remember(viewModel, activity) {
        object : StreamActions {
            override fun exit() = exit()
            override fun setMode(mode: StreamMode) {
                viewModel.setTouchInputOnStream(mode != StreamMode.WATCH)
                if (mode != StreamMode.WATCH) viewModel.setSideboatTouchpadMode(mode == StreamMode.MOUSE)
            }
            override fun selectDisplay(index: Int) = video.selectOutput(index)
            override fun setQuality(quality: StreamQuality) = viewModel.setStreamQuality(quality)
            override fun setSound(on: Boolean) = audio.requestDesktopPlayback(on)
            override fun rotate() {
                activity?.requestedOrientation = if (landscape) {
                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                } else {
                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                }
            }
        }
    }
    val keys = remember(input) {
        StreamKeys(object : KeySink {
            override fun text(text: String) = input.sendText(text)
            override fun key(name: String) = input.sendKey(name)
            override fun combo(modifiers: List<String>, key: String) = input.sendKeyCombo(modifiers, key)
        })
    }
    StreamFrame(
        state = StreamControlsState(
            mode = when {
                !touchEnabled -> StreamMode.WATCH
                touchpad -> StreamMode.MOUSE
                else -> StreamMode.TOUCH
            },
            displays = displays,
            selectedDisplay = selected,
            quality = quality,
            fps = fps,
            sound = playing || starting,
            soundError = soundError,
        ),
        actions = actions,
        pictureSize = Size(size.width.toFloat(), size.height.toFloat()),
        keys = keys,
        input = remember(input, haptics) { PcPointer(input, haptics) }.also { it.sensitivity = sensitivity; it.scrollSpeed = scrollSpeed },
        haptics = haptics,
    ) { viewport ->
        VideoSurface(
            videoPlugin = video,
            modifier = Modifier.fillMaxSize(),
            isFullscreen = true,
            onToggleFullscreen = { if (!touchEnabled) onExit() },
            zoom = viewport.zoom,
            pan = viewport.pan,
        )
    }
}

@Composable
private fun isLandscape(): Boolean =
    androidx.compose.ui.platform.LocalConfiguration.current.let { it.screenWidthDp > it.screenHeightDp }

/** Where touches on the picture go once they're in the PC's terms. */
interface StreamPointer {
    fun moveTo(x: Float, y: Float)
    fun moveBy(distance: Offset)
    fun leftButton(pressed: Boolean)
    fun rightClick()

    /** [distance] the content moves, in the PC's pixels. */
    fun scroll(distance: Offset)
    fun scrollStop()
}

private class PcPointer(private val input: InputPlugin, private val haptics: Haptics) : StreamPointer {
    var sensitivity = 1f
    var scrollSpeed = 1f
    private var leftover = Offset.Zero

    override fun moveTo(x: Float, y: Float) = input.sendMotionAbsolute(x, y)
    override fun moveBy(distance: Offset) = input.sendMotion(distance.x * sensitivity, distance.y * sensitivity)
    override fun leftButton(pressed: Boolean) {
        if (pressed) haptics.click()
        input.sendButton(InputPlugin.BTN_LEFT, pressed)
    }

    override fun rightClick() {
        haptics.click()
        input.sendButton(InputPlugin.BTN_RIGHT, true)
        input.sendButton(InputPlugin.BTN_RIGHT, false)
    }

    override fun scroll(distance: Offset) {
        // A wheel notch is 120 and moves the PC 15 pixels. Turning it down moves the content up.
        val total = leftover - distance * (scrollSpeed * 120f / 15f)
        val x = total.x.toInt()
        val y = total.y.toInt()
        leftover = total - Offset(x.toFloat(), y.toFloat())
        if (x != 0 || y != 0) input.sendScroll(x, y)
    }

    override fun scrollStop() {
        leftover = Offset.Zero
        input.sendScroll(0, 0)
    }
}

private enum class Panel { QUALITY, SCREENS }

/** The [picture] with gestures, keyboard and buttons over it. */
@Composable
internal fun StreamFrame(
    state: StreamControlsState,
    actions: StreamActions,
    pictureSize: Size,
    keys: StreamKeys,
    input: StreamPointer,
    haptics: Haptics? = null,
    phoneKeyboardHeight: Dp = phoneKeyboardHeight(),
    startWithKeyboard: Boolean = false,
    startWithQuality: Boolean = false,
    picture: @Composable (StreamViewport) -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black)) {
        val density = LocalDensity.current
        val view = Size(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
        val landscape = view.width > view.height
        var zoomed by remember { mutableStateOf(StreamViewport(view, pictureSize)) }
        // Turning the phone, or another screen, starts from the whole picture.
        if (zoomed.view != view || zoomed.picture != pictureSize) zoomed = StreamViewport(view, pictureSize)

        var keyboard by remember { mutableStateOf(startWithKeyboard) }
        var panel by remember { mutableStateOf(if (startWithQuality) Panel.QUALITY else null) }
        var barShown by remember { mutableStateOf(true) }
        var uses by remember { mutableIntStateOf(0) }
        var message by remember { mutableStateOf<String?>(null) }
        var lastTouch by remember { mutableStateOf<Float?>(null) }
        var lift by remember { mutableStateOf(0f) }

        val keyboardHeight = with(density) { (phoneKeyboardHeight + KEY_ROW_HEIGHT).toPx() }
        LaunchedEffect(keyboard, keyboardHeight) {
            lift = if (keyboard) liftAbove(lastTouch, view.height, keyboardHeight) else 0f
        }
        BackHandler(enabled = keyboard || panel != null) {
            if (panel != null) panel = null else keyboard = false
        }

        val scope = rememberCoroutineScope()
        val feel by rememberUpdatedState(haptics)
        val touch = remember(input, density) {
            object : StreamTouch {
                private var glide: Job? = null
                private var sinceTick = 0f

                override fun down(): Boolean = (glide?.isActive == true).also { glide?.cancel() }
                override fun moveTo(position: Offset) {
                    lastTouch = position.y
                    zoomed.onPicture(position).let { input.moveTo(it.x, it.y) }
                }
                override fun moveBy(distance: Offset) = input.moveBy(distance / zoomed.zoom)
                override fun leftButton(pressed: Boolean) = input.leftButton(pressed)
                override fun rightClick() = input.rightClick()
                override fun scroll(distance: Offset) {
                    input.scroll(zoomed.toPicturePixels(distance))
                    sinceTick += distance.getDistance()
                    val step = with(density) { TICK_EVERY.toPx() }
                    if (sinceTick >= step) {
                        sinceTick %= step
                        feel?.tick()
                    }
                }
                override fun scrollEnd(velocity: Offset) {
                    glide = scope.launch {
                        var last = Offset.Zero
                        try {
                            if (velocity.getDistance() > with(density) { GLIDE_FROM.toPx() }) {
                                AnimationState(Offset.VectorConverter, Offset.Zero, velocity)
                                    .animateDecay(splineBasedDecay(density)) {
                                        scroll(value - last)
                                        last = value
                                    }
                            }
                        } finally {
                            input.scrollStop()
                        }
                    }
                }
                override fun zoom(factor: Float, center: Offset, drag: Offset) {
                    zoomed = zoomed.zoomedBy(factor, center, drag)
                }
            }
        }
        Box(
            Modifier
                .fillMaxSize()
                .offset { IntOffset(0, -lift.roundToInt()) }
                .streamGestures(state.mode, touch),
        ) { picture(zoomed) }

        // Beside the picture the buttons are in nobody's way, so they stay.
        val barPx = with(density) { BAR_WIDTH.toPx() }
        val roomForBar = if (landscape) zoomed.shown.left >= barPx else zoomed.shown.top >= barPx
        val patience = LocalAccessibilityManager.current
            ?.calculateRecommendedTimeoutMillis(HIDE_AFTER_MS, containsControls = true) ?: HIDE_AFTER_MS
        LaunchedEffect(barShown, roomForBar, panel, keyboard, uses) {
            if (barShown && !roomForBar && panel == null && !keyboard) {
                delay(patience)
                barShown = false
            }
        }
        LaunchedEffect(message) {
            if (message != null) {
                delay(MESSAGE_MS)
                message = null
            }
        }
        LaunchedEffect(state.soundError) { state.soundError?.let { message = it } }

        if (panel != null) {
            Box(Modifier.fillMaxSize().pointerInput(Unit) { detectTapGestures { panel = null } })
        }

        val edge = if (landscape) Alignment.CenterEnd else Alignment.TopCenter
        // Sideways, the keyboard needs the whole width.
        val barHidden = !barShown || (landscape && keyboard)
        AnimatedVisibility(
            !barHidden,
            Modifier.align(edge),
            enter = fadeIn() + if (landscape) slideInHorizontally { it } else slideInVertically { -it },
            exit = fadeOut() + if (landscape) slideOutHorizontally { it } else slideOutVertically { -it },
        ) {
            StreamBar(
                landscape = landscape,
                buttons = barButtons(
                    state = state,
                    keyboard = keyboard,
                    panel = panel,
                    landscape = landscape,
                    actions = actions,
                    onKeyboard = { keyboard = !keyboard; panel = null },
                    onPanel = { panel = if (panel == it) null else it },
                    onMode = {
                        actions.setMode(it)
                        message = it.explained
                    },
                    onHide = { panel = null; barShown = false },
                ),
                onUse = { uses++ },
            )
        }
        if (!barShown && !(landscape && keyboard)) {
            BarHandle(landscape, Modifier.align(edge)) { barShown = true }
        }

        panel?.let {
            StreamPanel(
                it,
                state,
                Modifier
                    .align(edge)
                    .windowInsetsPadding(WindowInsets.displayCutout)
                    .padding(if (landscape) PaddingValues(end = BAR_WIDTH + 8.dp)
                        else PaddingValues(top = BAR_WIDTH + 12.dp)),
                onQuality = { quality -> actions.setQuality(quality); panel = null },
                onDisplay = { index -> actions.selectDisplay(index); panel = null },
            )
        }

        message?.let {
            Text(
                it,
                color = NordLight2,
                fontSize = 13.sp,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 24.dp)
                    .padding(bottom = if (keyboard) phoneKeyboardHeight + KEY_ROW_HEIGHT + 12.dp else 20.dp)
                    .background(NordDark0.copy(alpha = 0.9f))
                    .border(1.dp, NordDark2)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            )
        }

        if (keyboard) {
            PhoneKeyboard(keys, onClosed = { keyboard = false })
            StreamKeyRow(
                keys,
                haptics,
                onHide = { keyboard = false },
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = phoneKeyboardHeight)
                    .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Horizontal)),
            )
        }
    }
}

private val StreamMode.label
    get() = when (this) {
        StreamMode.TOUCH -> "Touch"
        StreamMode.MOUSE -> "Mouse"
        StreamMode.WATCH -> "Watch only"
    }

private val StreamMode.explained
    get() = when (this) {
        StreamMode.TOUCH -> "Touch: tap and drag where you want to click"
        StreamMode.MOUSE -> "Mouse: drag to move the pointer, tap to click, hold to drag"
        StreamMode.WATCH -> "Watch only: touches don't reach the PC"
    }

private class BarButton(
    val description: String,
    @param:DrawableRes val icon: Int,
    val on: Boolean = false,
    val turn: Float = 0f,
    val onClick: () -> Unit,
)

private fun barButtons(
    state: StreamControlsState,
    keyboard: Boolean,
    panel: Panel?,
    landscape: Boolean,
    actions: StreamActions,
    onKeyboard: () -> Unit,
    onPanel: (Panel) -> Unit,
    onMode: (StreamMode) -> Unit,
    onHide: () -> Unit,
): List<BarButton> = buildList {
    add(BarButton("Exit fullscreen", R.drawable.ic_close, onClick = actions::exit))
    add(BarButton("Keyboard", R.drawable.ic_keyboard, keyboard, onClick = onKeyboard))
    val next = StreamMode.entries[(state.mode.ordinal + 1) % StreamMode.entries.size]
    add(
        BarButton(
            "${state.mode.label}. Change to ${next.label}",
            when (state.mode) {
                StreamMode.TOUCH -> R.drawable.ic_touch
                StreamMode.MOUSE -> R.drawable.ic_mouse_pointer
                StreamMode.WATCH -> R.drawable.ic_eye
            },
        ) { onMode(next) },
    )
    if (state.displays.size > 1) {
        add(BarButton("Choose a screen", R.drawable.ic_monitor, panel == Panel.SCREENS) { onPanel(Panel.SCREENS) })
    }
    add(BarButton("Quality", R.drawable.ic_sliders, panel == Panel.QUALITY) { onPanel(Panel.QUALITY) })
    add(
        BarButton(if (state.sound) "Stop the PC's sound" else "Play the PC's sound here", R.drawable.ic_speaker, state.sound) {
            actions.setSound(!state.sound)
        },
    )
    add(BarButton("Rotate", R.drawable.ic_rotate, onClick = actions::rotate))
    add(BarButton("Hide the buttons", R.drawable.ic_chevron_right, turn = if (landscape) 0f else -90f, onClick = onHide))
}

@Composable
private fun StreamBar(landscape: Boolean, buttons: List<BarButton>, onUse: () -> Unit) {
    val button: @Composable (BarButton, Modifier) -> Unit = { it, size ->
        Box(
            size
                .background(if (it.on) NordDark2.copy(alpha = 0.92f) else overControls)
                .border(1.dp, if (it.on) AnchorSky else NordDark2)
                .clickable(role = Role.Button) { onUse(); it.onClick() }
                .semantics { contentDescription = it.description; selected = it.on },
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(it.icon), null, Modifier.size(21.dp).rotate(it.turn), tint = if (it.on) NordLight2 else NordLight1)
        }
    }
    val room = Modifier.windowInsetsPadding(WindowInsets.displayCutout).padding(4.dp)
    if (landscape) {
        Column(room.fillMaxHeight(), Arrangement.spacedBy(3.dp, Alignment.CenterVertically)) {
            for (it in buttons) button(it, Modifier.width(BAR_WIDTH - 8.dp).weight(1f, fill = false).heightIn(max = BUTTON_MAX).fillMaxHeight())
        }
    } else {
        Row(room.fillMaxWidth(), Arrangement.spacedBy(3.dp, Alignment.CenterHorizontally)) {
            for (it in buttons) button(it, Modifier.weight(1f, fill = false).widthIn(max = BUTTON_MAX).fillMaxWidth().heightIn(min = BAR_WIDTH - 8.dp))
        }
    }
}

/** Brings the buttons back, with a tap or by pulling it away from the edge. */
@Composable
private fun BarHandle(landscape: Boolean, modifier: Modifier, onShow: () -> Unit) {
    val show by rememberUpdatedState(onShow)
    Box(
        modifier
            .windowInsetsPadding(WindowInsets.displayCutout)
            .size(if (landscape) 56.dp else 144.dp, if (landscape) 144.dp else 56.dp)
            // Pulling it isn't Android's back swipe.
            .systemGestureExclusion()
            .clickable(interactionSource = null, indication = null, role = Role.Button) { show() }
            .pointerInput(landscape) {
                var pulled = 0f
                detectDragGestures(onDragStart = { pulled = 0f }) { change, drag ->
                    change.consume()
                    pulled += if (landscape) -drag.x else drag.y
                    if (pulled > 8.dp.toPx()) show()
                }
            }
            .semantics { contentDescription = "Show the buttons" },
        contentAlignment = if (landscape) Alignment.CenterEnd else Alignment.TopCenter,
    ) {
        Box(
            Modifier
                .size(if (landscape) 24.dp else 72.dp, if (landscape) 72.dp else 24.dp)
                .background(overControls)
                .border(1.dp, NordDark2),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(R.drawable.ic_chevron_right),
                null,
                Modifier.size(18.dp).rotate(if (landscape) 180f else 90f),
                tint = NordLight1,
            )
        }
    }
}

@Composable
private fun StreamPanel(
    panel: Panel,
    state: StreamControlsState,
    modifier: Modifier,
    onQuality: (StreamQuality) -> Unit,
    onDisplay: (Int) -> Unit,
) {
    Column(
        modifier
            .width(230.dp)
            .background(NordDark0.copy(alpha = 0.94f))
            .border(1.dp, NordDark2)
            .verticalScroll(rememberScrollState()),
    ) {
        when (panel) {
            Panel.QUALITY -> {
                PanelTitle("Quality", if (state.fps > 0) "${state.fps} fps now" else "")
                for (it in StreamQuality.entries) PanelRow(it.label, it.detail, it == state.quality) { onQuality(it) }
            }
            Panel.SCREENS -> {
                PanelTitle("Screen", "")
                state.displays.forEachIndexed { i, it ->
                    PanelRow(it.name, "${it.width}×${it.height}", i == state.selectedDisplay) { onDisplay(i) }
                }
            }
        }
    }
}

@Composable
private fun PanelTitle(title: String, detail: String) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)) {
        Text(title, Modifier.weight(1f), color = NordMuted, fontSize = 12.sp)
        Text(detail, color = NordMuted, fontSize = 12.sp, fontFamily = AnchorMono)
    }
}

@Composable
private fun PanelRow(title: String, detail: String, chosen: Boolean, onClick: () -> Unit) {
    Column(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .background(if (chosen) NordDark2 else Color.Transparent)
            .clickable(role = Role.RadioButton, onClick = onClick)
            .semantics { selected = chosen }
            .padding(horizontal = 12.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Text(title, color = NordLight2, fontSize = 14.sp)
        Text(detail, color = NordLight0, fontSize = 11.5.sp)
    }
}
