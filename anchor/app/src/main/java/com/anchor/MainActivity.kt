package com.anchor

import android.content.Context
import android.os.Bundle
import android.os.SystemClock
import android.util.Log
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.viewinterop.AndroidView
import com.anchor.R
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DrawerState
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.animation.core.spring
import androidx.compose.foundation.Image
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.viewmodel.compose.viewModel
import com.anchor.data.ConnectionState
import com.anchor.data.AutoConnect
import com.anchor.data.ConnectionStatus
import com.anchor.data.PairedDeviceDisplay
import com.anchor.presentation.MainViewModel
import com.anchor.ui.AnchorCheckbox
import com.anchor.ui.AnchorDangerButton
import com.anchor.ui.AnchorPrimaryButton
import com.anchor.ui.AnchorQuietButton
import com.anchor.ui.AnchorChoice
import com.anchor.ui.AnchorSwitch
import com.anchor.ui.AnchorTextButton
import com.anchor.ui.FitText
import com.anchor.ui.Haptics
import com.anchor.ui.TouchpadSurface
import com.anchor.ui.VideoSurface
import com.anchor.ui.anchorPanel
import com.anchor.ui.rememberHaptics
import com.anchor.ui.theme.*
import android.Manifest
import android.content.ComponentName
import android.content.Intent
import android.net.Uri
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.anchor.plugin.AnchorNotificationListener
import com.anchor.plugin.InputPlugin
import com.anchor.plugin.MediaPlaybackState
import kotlinx.coroutines.launch
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.produceState
import androidx.core.graphics.drawable.toBitmap
import kotlin.math.abs

// ─── Navigation ─────────────────────────────────────────────────────────

enum class Screen { Main, Sideboat, Settings, Themes, Notifications, NotificationApps, Sms, RemoteInput, Clipboard, Camera, Audio, Media, Commands, Extensions, Files }

private const val TIMING_TAG = "anchor.timing"
private const val STREAM_TOUCH_MOTION_INTERVAL_NS = 33_000_000L

// ─── Activity ───────────────────────────────────────────────────────────

class MainActivity : ComponentActivity() {
    /** Screen requested by an inbound intent (e.g. media notification tap). */
    private val pendingScreen = mutableStateOf<Screen?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        pendingScreen.value = screenFromIntent(intent)
        // Ensure persisted theme is loaded into ActiveAnchorPalette before first frame.
        (application as? AnchorApplication)?.themeStore
        setContent { AnchorTheme { AnchorApp(pendingScreen) } }
    }

    override fun onStop() {
        super.onStop()
        com.anchor.ui.theme.LauncherIconManager.applyPendingIfNeeded(this)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        screenFromIntent(intent)?.let { pendingScreen.value = it }
    }

    private fun screenFromIntent(intent: Intent?): Screen? = when (intent?.getStringExtra("open_screen")) {
        "media" -> Screen.Media
        "audio" -> Screen.Audio
        else -> null
    }

}

// ─── Immersive mode (keep) ──────────────────────────────────────────────

@Composable
fun ImmersiveMode(enabled: Boolean) {
    val view = LocalView.current
    DisposableEffect(enabled) {
        val window = (view.context as? ComponentActivity)?.window ?: return@DisposableEffect onDispose {}
        val controller = WindowCompat.getInsetsController(window, view)
        if (enabled) {
            controller.hide(WindowInsetsCompat.Type.systemBars())
            controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        } else {
            controller.show(WindowInsetsCompat.Type.systemBars())
            controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_DEFAULT
        }
        onDispose {
            controller.show(WindowInsetsCompat.Type.systemBars())
            controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_DEFAULT
        }
    }
}

// ─── Stream touch input ─────────────────────────────────────────────────

/**
 * Touch handling for the sideboat video surface, in one of two modes:
 *
 * * **absolute** (`touchpadMode = false`): the finger position maps directly to
 *   the desktop cursor (normalized by the view size). A short tap clicks; a
 *   long-press-then-drag holds the button down while moving.
 * * **touchpad** (`touchpadMode = true`): like a laptop touchpad — dragging
 *   moves the cursor *relatively* (finger position is not the cursor position);
 *   a tap clicks.
 *
 * [haptics] fires a click on each discrete button press.
 */
private fun Modifier.streamTouchInput(
    inputPlugin: InputPlugin,
    touchpadMode: Boolean,
    sensitivity: Float,
    haptics: Haptics
): Modifier = pointerInput(touchpadMode) {
    if (touchpadMode) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            var prevX = down.position.x
            var prevY = down.position.y
            var moved = false
            var lastSendTime = 0L
            val tapThreshold = 12f

            do {
                val event = awaitPointerEvent()
                val pointer = event.changes.firstOrNull() ?: break
                val dx = pointer.position.x - prevX
                val dy = pointer.position.y - prevY
                if (abs(dx) > 1f || abs(dy) > 1f) {
                    moved = true
                    val now = System.nanoTime()
                    if (now - lastSendTime >= STREAM_TOUCH_MOTION_INTERVAL_NS) {
                        inputPlugin.sendMotion(dx * sensitivity, dy * sensitivity)
                        lastSendTime = now
                        prevX = pointer.position.x
                        prevY = pointer.position.y
                    }
                }
                pointer.consume()
            } while (event.changes.any { it.pressed })

            val travelled = abs(down.position.x - prevX) > tapThreshold ||
                abs(down.position.y - prevY) > tapThreshold
            if (!moved || !travelled) {
                haptics.click()
                inputPlugin.sendButton(pressed = true)
                inputPlugin.sendButton(pressed = false)
            }
        }
    } else {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            val viewW = size.width.toFloat()
            val viewH = size.height.toFloat()

            val downTime = System.currentTimeMillis()
            val downElapsedMs = SystemClock.elapsedRealtime()
            var dragging = false
            var buttonDown = false
            var lastSendTime: Long
            var moveSamples = 0

            val dx = (down.position.x / viewW).coerceIn(0f, 1f)
            val dy = (down.position.y / viewH).coerceIn(0f, 1f)
            Log.d(
                TIMING_TAG,
                "[input] gesture_down x=${"%.3f".format(dx)} y=${"%.3f".format(dy)} view=${viewW.toInt()}x${viewH.toInt()}"
            )
            inputPlugin.sendMotionAbsolute(dx, dy)
            lastSendTime = System.nanoTime()
            var lastSentX = dx
            var lastSentY = dy
            var latestX = dx
            var latestY = dy

            try {
                do {
                    val event = awaitPointerEvent()
                    val pointer = event.changes.firstOrNull() ?: break
                    latestX = (pointer.position.x / viewW).coerceIn(0f, 1f)
                    latestY = (pointer.position.y / viewH).coerceIn(0f, 1f)

                    val now = System.nanoTime()
                    if (now - lastSendTime >= STREAM_TOUCH_MOTION_INTERVAL_NS) {
                        moveSamples++
                        val sendGapMs = (now - lastSendTime) / 1_000_000.0
                        if (moveSamples % 30 == 0 || sendGapMs > 40.0) {
                            Log.d(
                                TIMING_TAG,
                                "[input] gesture_move count=$moveSamples since_down_ms=${SystemClock.elapsedRealtime() - downElapsedMs} send_gap_ms=${"%.1f".format(sendGapMs)} x=${"%.3f".format(latestX)} y=${"%.3f".format(latestY)}"
                            )
                        }
                        inputPlugin.sendMotionAbsolute(latestX, latestY)
                        lastSentX = latestX
                        lastSentY = latestY
                        lastSendTime = now
                    }

                    if (!dragging && System.currentTimeMillis() - downTime > 300) {
                        dragging = true
                        Log.d(
                            TIMING_TAG,
                            "[input] drag_start after_ms=${SystemClock.elapsedRealtime() - downElapsedMs}"
                        )
                        haptics.click()
                        buttonDown = true
                        inputPlugin.sendButton(pressed = true)
                    }

                    pointer.consume()
                } while (event.changes.any { it.pressed })

                if (dragging) {
                    if (abs(latestX - lastSentX) > 0.0001f || abs(latestY - lastSentY) > 0.0001f) {
                        Log.d(
                            TIMING_TAG,
                            "[input] drag_end_flush x=${"%.3f".format(latestX)} y=${"%.3f".format(latestY)}"
                        )
                        inputPlugin.sendMotionAbsolute(latestX, latestY)
                    }
                    Log.d(
                        TIMING_TAG,
                        "[input] drag_end duration_ms=${SystemClock.elapsedRealtime() - downElapsedMs} moves=$moveSamples"
                    )
                    inputPlugin.sendButton(pressed = false)
                    buttonDown = false
                } else {
                    // A tap is any gesture that did not cross the long-press
                    // threshold. Do not leave a duration gap where a normal
                    // tap emits no click at all.
                    Log.d(
                        TIMING_TAG,
                        "[input] tap duration_ms=${SystemClock.elapsedRealtime() - downElapsedMs}"
                    )
                    haptics.click()
                    inputPlugin.sendButton(pressed = true)
                    inputPlugin.sendButton(pressed = false)
                }
            } finally {
                // Pointer input can be cancelled when the surface loses focus,
                // is replaced, or the app backgrounds. Never leave the host
                // compositor with a logically pressed button.
                if (buttonDown) {
                    Log.w("anchor.input", "[input] gesture cancelled; releasing pointer button")
                    inputPlugin.sendButton(pressed = false)
                    buttonDown = false
                }
            }
        }
    }
}

// ─── Root ───────────────────────────────────────────────────────────────

@Composable
fun AnchorApp(pendingScreen: MutableState<Screen?> = mutableStateOf(null)) {
    val viewModel = viewModel<MainViewModel>()
    var currentScreen by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(Screen.Main) }
    com.anchor.ui.MicrophonePermission(viewModel.audioPlugin)
    var focusedExtensionId by remember { mutableStateOf<String?>(null) }

    // Route deep-link intents (e.g. media notification tap) to the requested screen.
    LaunchedEffect(pendingScreen.value) {
        pendingScreen.value?.let {
            currentScreen = it
            pendingScreen.value = null
        }
    }
    var isFullscreen by remember { mutableStateOf(false) }
    val drawerState = rememberDrawerState(DrawerValue.Closed)
    val scope = rememberCoroutineScope()

    // Back button handling
    BackHandler(enabled = isFullscreen || drawerState.isOpen || currentScreen != Screen.Main) {
        when {
            isFullscreen -> isFullscreen = false
            drawerState.isOpen -> scope.launch { drawerState.close() }
            focusedExtensionId != null -> focusedExtensionId = null
            currentScreen != Screen.Main -> currentScreen = Screen.Main
        }
    }

    ImmersiveMode(enabled = isFullscreen)

    val connectionState by viewModel.connectionState.collectAsState()
    val touchInputEnabled by viewModel.touchInputOnStream.collectAsState()
    val sideboatTouchpadMode by viewModel.sideboatTouchpadMode.collectAsState()
    val streamSensitivity by viewModel.touchpadSensitivity.collectAsState()
    val hapticsEnabled by viewModel.hapticsEnabled.collectAsState()
    val streamHaptics = rememberHaptics(hapticsEnabled)

    // Fullscreen: video with optional touch input overlay
    if (isFullscreen) {
        Box(Modifier.fillMaxSize()) {
            VideoSurface(
                videoPlugin = viewModel.videoPlugin,
                modifier = if (touchInputEnabled) {
                    Modifier.fillMaxSize().streamTouchInput(
                        inputPlugin = viewModel.inputPlugin,
                        touchpadMode = sideboatTouchpadMode,
                        sensitivity = streamSensitivity,
                        haptics = streamHaptics
                    )
                } else {
                    Modifier.fillMaxSize()
                },
                isFullscreen = true,
                onToggleFullscreen = if (touchInputEnabled) { {} } else { { isFullscreen = false } }
            )

            // Exit button — always visible in fullscreen
            FilledIconButton(
                onClick = { isFullscreen = false },
                shape = RectangleShape,
                colors = IconButtonDefaults.filledIconButtonColors(
                    containerColor = NordDark0.copy(alpha = 0.85f),
                    contentColor = NordLight2
                ),
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .padding(16.dp)
                    .size(38.dp)
                    .border(1.dp, NordDark2, RectangleShape)
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_close),
                    contentDescription = "Exit fullscreen",
                    modifier = Modifier.size(18.dp)
                )
            }
        }
    } else {
        ModalNavigationDrawer(
            drawerState = drawerState,
            drawerContent = {
                ModalDrawerSheet(
                    drawerContainerColor = NordDark0,
                    drawerShape = RectangleShape,
                    modifier = Modifier.border(BorderStroke(1.dp, NordDark2), RectangleShape)
                ) {
                    DrawerContent(
                        viewModel = viewModel,
                        currentScreen = currentScreen,
                        focusedExtensionId = focusedExtensionId,
                        drawerState = drawerState,
                        onNavigate = { screen ->
                            focusedExtensionId = null
                            currentScreen = screen
                            scope.launch { drawerState.close() }
                        },
                        onOpenPinnedExtension = { extId ->
                            focusedExtensionId = extId
                            currentScreen = Screen.Extensions
                            scope.launch { drawerState.close() }
                        }
                    )
                }
            }
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(NordDark0)
                    .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            ) {
            when (currentScreen) {
                Screen.Main -> MainContent(
                    viewModel = viewModel,
                    onMenuClick = { scope.launch { drawerState.open() } },
                    onSideboat = { currentScreen = Screen.Sideboat }
                )
                Screen.Sideboat -> SideboatScreen(
                    viewModel = viewModel,
                    onMenuClick = { scope.launch { drawerState.open() } },
                    onFullscreen = { isFullscreen = true }
                )
                Screen.Settings -> SettingsScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } },
                    onOpenIgnoredApps = { currentScreen = Screen.NotificationApps }
                )
                Screen.Themes -> com.anchor.ui.ThemesScreen(
                    themeStore = viewModel.themeStore,
                    isConnected = connectionState.status == ConnectionStatus.CONNECTED,
                    onSyncToDesktop = { applyOnDesktop -> viewModel.syncThemesToDesktop(applyOnDesktop) },
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } },
                )
                Screen.NotificationApps -> NotificationAppsScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Settings },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Notifications -> NotificationsScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Sms -> SmsAccessScreen(
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.RemoteInput -> RemoteInputScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Clipboard -> com.anchor.ui.ClipboardScreen(
                    clipboardPlugin = viewModel.clipboardPlugin,
                    isConnected = connectionState.status == ConnectionStatus.CONNECTED,
                    onBack = { currentScreen = Screen.Main }
                )
                Screen.Files -> com.anchor.ui.FilesScreen(
                    fileTransferPlugin = viewModel.fileTransferPlugin,
                    onBack = { currentScreen = Screen.Main }
                )
                Screen.Camera -> CameraScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Audio -> com.anchor.ui.AudioScreen(
                    audio = viewModel.audioPlugin,
                    connected = connectionState.status == ConnectionStatus.CONNECTED,
                    onMenuClick = { scope.launch { drawerState.open() } },
                    onBack = { currentScreen = Screen.Main },
                )
                Screen.Media -> MediaScreen(
                    viewModel = viewModel,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Commands -> com.anchor.ui.CommandsScreen(
                    commandsPlugin = viewModel.commandsPlugin,
                    isConnected = connectionState.status == ConnectionStatus.CONNECTED,
                    onBack = { currentScreen = Screen.Main },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
                Screen.Extensions -> com.anchor.ui.ExtensionsScreen(
                    extensionsPlugin = viewModel.extensionsPlugin,
                    isConnected = connectionState.status == ConnectionStatus.CONNECTED,
                    focusedExtensionId = focusedExtensionId,
                    hapticsEnabled = hapticsEnabled,
                    onOpen = { focusedExtensionId = it },
                    onBack = {
                        if (focusedExtensionId == null) currentScreen = Screen.Main
                        focusedExtensionId = null
                    },
                    onMenuClick = { scope.launch { drawerState.open() } }
                )
            }
            }
        }
    }
}

// ─── Drawer ─────────────────────────────────────────────────────────────

@Composable
fun DrawerContent(
    viewModel: MainViewModel,
    currentScreen: Screen,
    focusedExtensionId: String? = null,
    drawerState: DrawerState,
    onNavigate: (Screen) -> Unit,
    onOpenPinnedExtension: (String) -> Unit = {},
) {
    val connectionState by viewModel.connectionState.collectAsState()
    val extensions by viewModel.extensionsPlugin.extensions.collectAsState()
    val pinnedIds by viewModel.extensionsPlugin.pinnedIds.collectAsState()
    val pinnedExtensions = remember(extensions, pinnedIds) {
        extensions.filter { pinnedIds.contains(it.id) }
    }
    DrawerContentLayout(
        deviceLabel = android.os.Build.MODEL,
        isConnected = connectionState.status == ConnectionStatus.CONNECTED,
        host = connectionState.host,
        currentScreen = currentScreen,
        focusedExtensionId = focusedExtensionId,
        pinnedExtensions = pinnedExtensions,
        drawerOpen = drawerState.isOpen,
        onNavigate = onNavigate,
        onOpenPinnedExtension = onOpenPinnedExtension,
    )
}

@Composable
private fun DrawerContentLayout(
    deviceLabel: String,
    isConnected: Boolean,
    host: String,
    currentScreen: Screen = Screen.Main,
    focusedExtensionId: String? = null,
    pinnedExtensions: List<org.anchor.sdk.v2.capabilities.ui.ExtensionDescriptor> = emptyList(),
    drawerOpen: Boolean,
    onNavigate: (Screen) -> Unit,
    onOpenPinnedExtension: (String) -> Unit = {},
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(NordDark0)
            .verticalScroll(rememberScrollState())
    ) {
        // Flat Nord header with crisp bottom hairline + swinging minimal anchor line-art
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(NordDark0)
                .padding(start = 20.dp, end = 20.dp, top = 52.dp, bottom = 18.dp)
        ) {
            Column {
                Text("Anchor", fontSize = 20.sp, fontWeight = FontWeight.SemiBold, color = NordLight2)
                Spacer(Modifier.height(2.dp))
                Text(
                    deviceLabel,
                    fontSize = 12.sp,
                    fontFamily = AnchorMono,
                    color = NordMuted
                )
            }
            val targetAngle = if (drawerOpen) 0f else 22f
            val animatedAngle by androidx.compose.animation.core.animateFloatAsState(
                targetValue = targetAngle,
                animationSpec = spring(
                    dampingRatio = 0.35f,
                    stiffness = 15f
                ),
                label = "anchorSwing"
            )

            Image(
                painter = painterResource(id = R.drawable.anchor_logo),
                contentDescription = null,
                alpha = 0.22f,
                colorFilter = androidx.compose.ui.graphics.ColorFilter.tint(AnchorIconColor),
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .offset(y = (-10).dp)
                    .size(80.dp)
                    .graphicsLayer {
                        transformOrigin = TransformOrigin(0.5f, 0.2f)
                        rotationZ = animatedAngle
                    }
            )
        }
        HorizontalDivider(thickness = 1.dp, color = NordDark2)

        if (isConnected) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(12.dp)
                    .anchorPanel(connected = true)
                    .clickable { onNavigate(Screen.Main) }
                    .padding(12.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .background(NordDark0, RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_monitor),
                        contentDescription = null,
                        tint = AnchorGreen,
                        modifier = Modifier.size(18.dp)
                    )
                }
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(host.ifEmpty { "Desktop" }, fontSize = 13.5.sp, fontWeight = FontWeight.Normal, color = NordLight2)
                    Text("Connected", fontSize = 11.sp, color = AnchorGreen)
                }
            }
        } else {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(12.dp)
                    .anchorPanel(connected = false)
                    .clickable { onNavigate(Screen.Main) }
                    .padding(12.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .background(NordDark0, RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_link_off),
                        contentDescription = null,
                        tint = AnchorRed,
                        modifier = Modifier.size(18.dp)
                    )
                }
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text("No device", fontSize = 13.5.sp, fontWeight = FontWeight.Normal, color = NordLight2)
                    Text("Tap to connect", fontSize = 11.sp, color = NordMuted)
                }
            }
        }

        DrawerItem(R.drawable.ic_bell, "Notifications", currentScreen == Screen.Notifications) { onNavigate(Screen.Notifications) }
        DrawerItem(R.drawable.ic_message, "SMS sync", currentScreen == Screen.Sms) { onNavigate(Screen.Sms) }
        DrawerItem(R.drawable.ic_clipboard, "Clipboard", currentScreen == Screen.Clipboard) { onNavigate(Screen.Clipboard) }
        DrawerItem(R.drawable.ic_folder, "Files", currentScreen == Screen.Files) { onNavigate(Screen.Files) }
        DrawerItem(R.drawable.ic_sailboat, "Sideboat", currentScreen == Screen.Sideboat) { onNavigate(Screen.Sideboat) }
        DrawerItem(R.drawable.ic_mouse_pointer, "Remote Input", currentScreen == Screen.RemoteInput) { onNavigate(Screen.RemoteInput) }
        DrawerItem(R.drawable.ic_camera, "Camera", currentScreen == Screen.Camera) { onNavigate(Screen.Camera) }
        DrawerItem(R.drawable.ic_audio, "Audio", currentScreen == Screen.Audio) { onNavigate(Screen.Audio) }
        DrawerItem(R.drawable.ic_music, "Media", currentScreen == Screen.Media) { onNavigate(Screen.Media) }
        DrawerItem(R.drawable.ic_terminal, "Commands", currentScreen == Screen.Commands) { onNavigate(Screen.Commands) }
        DrawerItem(R.drawable.ic_sliders, "Extensions", currentScreen == Screen.Extensions && focusedExtensionId == null) { onNavigate(Screen.Extensions) }
        pinnedExtensions.forEach { ext ->
            val selected = currentScreen == Screen.Extensions && focusedExtensionId == ext.id
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(if (selected) NordDark2 else Color.Transparent)
                    .clickable { onOpenPinnedExtension(ext.id) }
                    .padding(horizontal = 16.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                com.anchor.ui.ExtensionIcon(
                    iconName = ext.iconName,
                    iconPng = ext.iconPng.toByteArray(),
                )
                Text(
                    text = ext.name,
                    fontSize = 14.sp,
                    color = if (selected) ActiveAnchorPalette.textPrimary else NordLight2,
                )
            }
        }

        HorizontalDivider(modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp), thickness = 1.dp, color = NordDark2)

        DrawerItem(R.drawable.ic_palette, "Themes", currentScreen == Screen.Themes) { onNavigate(Screen.Themes) }
        DrawerItem(R.drawable.ic_sliders, "Settings", currentScreen == Screen.Settings) { onNavigate(Screen.Settings) }

        Spacer(Modifier.height(16.dp))
    }
}

@Composable
fun DrawerItem(
    iconRes: Int,
    label: String,
    selected: Boolean = false,
    badge: Int? = null,
    onClick: () -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(if (selected) NordDark2 else NordDark0, RectangleShape)
            .clickable(onClick = onClick)
            .padding(end = 18.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Box(
            modifier = Modifier
                .width(2.dp)
                .height(42.dp)
                .background(if (selected) AnchorSky else Color.Transparent)
        )
        Spacer(Modifier.width(16.dp))
        Icon(
            painter = painterResource(iconRes),
            contentDescription = label,
            tint = if (selected) AnchorSky else NordLight0,
            modifier = Modifier.size(18.dp)
        )
        Spacer(Modifier.width(14.dp))
        Text(
            label,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.Normal,
            color = if (selected) NordLight2 else NordLight1,
            modifier = Modifier.weight(1f)
        )
        if (badge != null && badge > 0) {
            Box(
                modifier = Modifier
                    .background(AnchorRed, RectangleShape)
                    .padding(horizontal = 5.dp, vertical = 1.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(badge.toString(), fontSize = 10.sp, fontFamily = AnchorMono, color = NordLight2)
            }
        }
    }
}

// ─── Main content ───────────────────────────────────────────────────────

@Composable
fun MainContent(viewModel: MainViewModel, onMenuClick: () -> Unit, onSideboat: () -> Unit) {
    val connectionState by viewModel.connectionState.collectAsState()
    val desktopIp by viewModel.desktopIp.collectAsState()
    val fps by viewModel.videoPlugin.fps.collectAsState()
    val isReceiving by viewModel.videoPlugin.isReceiving.collectAsState()
    val latencyMs by viewModel.latencyMs.collectAsState()
    val desktopBattery by viewModel.desktopBattery.collectAsState()
    val streamStatus by viewModel.videoPlugin.streamStatus.collectAsState()
    val streamError by viewModel.videoPlugin.streamError.collectAsState()
    val availableDisplays by viewModel.videoPlugin.availableDisplays.collectAsState()
    val selectedDisplayIndex by viewModel.videoPlugin.selectedDisplayIndex.collectAsState()
    val deviceList by viewModel.deviceList.collectAsState()
    val canTakeOver by viewModel.canTakeOver.collectAsState()
    val isConnected = connectionState.status == ConnectionStatus.CONNECTED

    Column(modifier = Modifier.fillMaxSize().background(NordDark0)) {
        // Top bar
        AnchorTopBar(connectionState = connectionState, onMenuClick = onMenuClick, onDisconnect = { viewModel.disconnect() })

        if (isConnected) {
            ConnectedMainPanel(
                isReceiving = isReceiving,
                fps = fps,
                latencyMs = latencyMs,
                desktopBattery = desktopBattery,
                streamStatus = streamStatus,
                streamError = streamError,
                availableDisplays = availableDisplays,
                selectedDisplayIndex = selectedDisplayIndex,
                onSelectDisplay = { viewModel.videoPlugin.selectOutput(it) },
                onStart = { viewModel.videoPlugin.startStreaming() },
                onStop = { viewModel.videoPlugin.stopStreaming() },
                onSideboat = onSideboat
            )
        } else {
            DisconnectedMainPanel(
                connectionState = connectionState,
                canTakeOver = canTakeOver,
                desktopIp = desktopIp,
                devices = deviceList,
                onDesktopIpChange = viewModel::setDesktopIp,
                onConnect = { viewModel.connectToPc(desktopIp) },
                onConnectToDevice = { ip -> viewModel.connectToPc(ip) },
                onPairNearby = viewModel::pairNearbyDesktop,
            )
        }
    }
}

@Composable
private fun ConnectedMainPanel(
    isReceiving: Boolean,
    fps: Int,
    latencyMs: Int,
    desktopBattery: Pair<Int, String>?,
    streamStatus: String,
    streamError: String?,
    availableDisplays: List<com.anchor.plugin.VideoPlugin.Display>,
    selectedDisplayIndex: Int,
    onSelectDisplay: (Int) -> Unit,
    onStart: () -> Unit,
    onStop: () -> Unit,
    onSideboat: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 14.dp),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            StatCard(
                value = if (isReceiving) "$fps" else "--",
                label = "FPS",
                color = AnchorSky,
                modifier = Modifier.weight(1f)
            )
            StatCard(
                value = if (latencyMs > 0) "${latencyMs}ms" else "--",
                label = "Latency",
                color = AnchorGreen,
                modifier = Modifier.weight(1f)
            )
            if (desktopBattery != null) {
                StatCard(
                    value = "${desktopBattery!!.first}%",
                    label = desktopBattery!!.second,
                    color = when {
                        desktopBattery!!.first <= 20 -> AnchorRed
                        desktopBattery!!.first <= 50 -> NordLight2
                        else -> AnchorGreen
                    },
                    modifier = Modifier.weight(1f)
                )
            }
        }

        Spacer(Modifier.height(14.dp))

        // Stream controls
        StreamControls(
            streamStatus = streamStatus,
            streamError = streamError,
            availableDisplays = availableDisplays,
            selectedDisplayIndex = selectedDisplayIndex,
            onSelectDisplay = onSelectDisplay,
            onStart = onStart,
            onStop = onStop,
            onSideboat = onSideboat
        )

        Spacer(Modifier.height(16.dp))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun StreamControls(
    streamStatus: String,
    streamError: String?,
    availableDisplays: List<com.anchor.plugin.VideoPlugin.Display>,
    selectedDisplayIndex: Int,
    onSelectDisplay: (Int) -> Unit,
    onStart: () -> Unit,
    onStop: () -> Unit,
    onSideboat: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel(connected = streamStatus == "streaming")
            .padding(horizontal = 16.dp, vertical = 14.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(
                modifier = Modifier
                    .size(34.dp)
                    .background(NordDark2, RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_sailboat),
                    contentDescription = null,
                    tint = if (streamStatus == "streaming") AnchorGreen else NordLight2,
                    modifier = Modifier.size(18.dp)
                )
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f).padding(end = 8.dp)) {
                Text("Sideboat", fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = NordLight2)
                if (streamStatus != "idle") {
                    Text(
                        when (streamStatus) {
                            "starting" -> "Starting…"
                            "streaming" -> "Streaming"
                            "switching" -> "Switching screen…"
                            "stopping" -> "Stopping…"
                            "error" -> streamError ?: "Error"
                            else -> streamStatus
                        },
                        fontSize = 12.sp,
                        color = when (streamStatus) {
                            "error" -> AnchorRed
                            "streaming" -> AnchorGreen
                            else -> NordLight0
                        }
                    )
                }
            }
            when (streamStatus) {
                "idle", "error" -> AnchorPrimaryButton(
                    onClick = onStart,
                    contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp)
                ) {
                    Text("Start", fontSize = 13.sp, fontWeight = FontWeight.Normal)
                }
                "starting", "switching", "stopping" -> {
                    AnchorQuietButton(
                        onClick = {},
                        enabled = false,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp)
                    ) {
                        Text("…", fontSize = 13.sp)
                    }
                }
                "streaming" -> {
                    AnchorTextButton(onClick = onSideboat) {
                        Text("View", fontSize = 12.5.sp)
                    }
                    Spacer(Modifier.width(6.dp))
                    AnchorDangerButton(
                        onClick = onStop,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp)
                    ) {
                        Text("Stop", fontSize = 13.sp, fontWeight = FontWeight.Normal)
                    }
                }
            }
        }

        // Screen selection below the controls
        if (availableDisplays.isNotEmpty()) {
            Spacer(Modifier.height(10.dp))
            Text("Screen", fontSize = 11.sp, color = NordMuted)
            Spacer(Modifier.height(6.dp))
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                availableDisplays.forEachIndexed { idx, d ->
                    val sel = idx == selectedDisplayIndex
                    Box(
                        modifier = Modifier
                            .background(if (sel) NordDark2 else NordDark0, RectangleShape)
                            .border(1.dp, if (sel) AnchorSky else NordDark2, RectangleShape)
                            .clickable { onSelectDisplay(idx) }
                            .padding(horizontal = 8.dp, vertical = 5.dp)
                    ) {
                        Text(
                            "${d.name} (${d.width}x${d.height})",
                            fontSize = 11.sp,
                            fontFamily = AnchorMono,
                            color = if (sel) NordLight2 else NordLight0
                        )
                    }
                }
            }
        }
    }
}

/** Deep-link to USB tethering settings; OEMs expose it under different activities. */
private fun openTetherSettings(context: Context) {
    val intents = listOf(
        Intent().setClassName("com.android.settings", "com.android.settings.TetherSettings"),
        Intent().setClassName("com.android.settings", "com.android.settings.Settings\$TetherSettingsActivity"),
        Intent("android.settings.TETHER_SETTINGS"),
        Intent(Settings.ACTION_WIRELESS_SETTINGS),
    )
    for (intent in intents) {
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (runCatching { context.startActivity(intent) }.isSuccess) return
    }
}

@Composable
private fun DisconnectedMainPanel(
    connectionState: com.anchor.data.ConnectionState,
    canTakeOver: Boolean,
    desktopIp: String,
    devices: List<com.anchor.data.DeviceListEntry>,
    onDesktopIpChange: (String) -> Unit,
    onConnect: () -> Unit,
    onConnectToDevice: (String) -> Unit,
    onPairNearby: (com.anchor.data.DeviceListEntry) -> Unit,
) {
    var nearbyPairingTarget by remember { mutableStateOf<com.anchor.data.DeviceListEntry?>(null) }
    // An automatic attempt doesn't get in the way of connecting by hand.
    val connecting = !canTakeOver && (connectionState.status == ConnectionStatus.CONNECTING ||
        connectionState.status == ConnectionStatus.PAIRING)
    Box(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 20.dp, vertical = 14.dp),
        contentAlignment = Alignment.TopCenter
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .widthIn(max = 340.dp)
                .verticalScroll(rememberScrollState())
        ) {
            // --- Discovered + saved devices, grouped by reachability ---
            val nearby = devices.filter { it.isOnline }
            val savedOffline = devices.filter { !it.isOnline }

            if (devices.isEmpty()) {
                Text(
                    "Devices",
                    color = NordMuted,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(start = 2.dp, bottom = 6.dp)
                )
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .anchorPanel()
                        .padding(14.dp)
                ) {
                    Text(
                        "Searching for nearby desktops…",
                        color = NordMuted,
                        fontSize = 12.5.sp
                    )
                }
            }

            if (nearby.isNotEmpty()) {
                DeviceSection(
                    title = "NEARBY",
                    devices = nearby,
                    connecting = connecting,
                    onConnectToDevice = { device ->
                        if (device.isPaired) onConnectToDevice(device.ip) else nearbyPairingTarget = device
                    }
                )
            }

            if (savedOffline.isNotEmpty()) {
                if (nearby.isNotEmpty()) Spacer(Modifier.height(14.dp))
                DeviceSection(
                    title = "SAVED · OFFLINE",
                    devices = savedOffline,
                    connecting = connecting,
                    onConnectToDevice = { device ->
                        if (device.isPaired) onConnectToDevice(device.ip) else nearbyPairingTarget = device
                    }
                )
            }

            Spacer(Modifier.height(18.dp))

            // --- Direct address ---
            Text(
                "CONNECT OR PAIR BY ADDRESS",
                color = NordMuted,
                fontSize = 11.sp,
                letterSpacing = 1.sp,
                modifier = Modifier.padding(start = 2.dp, bottom = 6.dp)
            )
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(14.dp)
            ) {
                run {
                    val trimmed = desktopIp.trim()
                    val isBlank = trimmed.isBlank()
                    val isValid = run {
                        if (isBlank) return@run false
                        if (trimmed.contains(":") || trimmed.contains("/") || trimmed.contains(" ")) return@run false
                        val ipv4Regex = Regex("^((25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\\.){3}(25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)$")
                        if (ipv4Regex.matches(trimmed)) return@run true
                        if (trimmed.equals("localhost", ignoreCase = true)) return@run true
                        if (trimmed.matches(Regex("^[0-9]+$"))) return@run false
                        if (trimmed.length < 2) return@run false
                        val hostRegex = Regex("^[A-Za-z0-9]([A-Za-z0-9\\-\\.]*[A-Za-z0-9])?$")
                        if (!hostRegex.matches(trimmed)) return@run false
                        if (!trimmed.contains(".") && trimmed.length < 3) return@run false
                        true
                    }
                    val showError = desktopIp.isNotEmpty() && (isBlank || !isValid)
                    OutlinedTextField(
                        value = desktopIp,
                        onValueChange = onDesktopIpChange,
                        label = { Text("Desktop address") },
                        placeholder = { Text("192.168.1.10 or desktop.tailnet", color = NordMuted) },
                        modifier = Modifier.fillMaxWidth(),
                        singleLine = true,
                        isError = showError,
                        shape = RectangleShape,
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedTextColor = NordLight2,
                            unfocusedTextColor = NordLight2,
                            focusedContainerColor = NordDark0,
                            unfocusedContainerColor = NordDark0,
                            cursorColor = AnchorSky,
                            focusedBorderColor = AnchorSky,
                            unfocusedBorderColor = NordDark2,
                            focusedLabelColor = AnchorSky,
                            unfocusedLabelColor = NordMuted,
                            errorBorderColor = AnchorRed,
                            errorLabelColor = AnchorRed,
                            errorCursorColor = AnchorRed
                        ),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                        keyboardActions = KeyboardActions(onGo = {
                            if (!isBlank && isValid) onConnect()
                        })
                    )

                    if (showError) {
                        Text(
                            text = if (isBlank) "Enter a desktop address" else "Use an IP, hostname, or Tailscale address — without a port",
                            fontSize = 11.sp,
                            color = AnchorRed,
                            modifier = Modifier.padding(top = 6.dp)
                        )
                    } else if (!connecting) {
                        Text(
                            "Use an alternate LAN or Tailscale address for a paired desktop, or pair a new one.",
                            fontSize = 11.5.sp,
                            color = NordMuted,
                            modifier = Modifier.padding(top = 6.dp)
                        )
                    }

                    Spacer(Modifier.height(12.dp))

                    AnchorPrimaryButton(
                        onClick = onConnect,
                        enabled = !connecting && !isBlank && isValid,
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Text(
                            if (connecting) "Connecting…" else "Connect / pair",
                            fontWeight = FontWeight.Normal
                        )
                    }
                }

                if (!connectionState.error.isNullOrBlank()) {
                    Spacer(Modifier.height(10.dp))
                    Text(
                        text = connectionState.error!!,
                        fontSize = 11.5.sp,
                        color = AnchorRed
                    )
                }
            }

        }
    }
    nearbyPairingTarget?.let { device ->
        val safetyNumber = com.anchor.data.pairingSafetyNumber(device.certificateDer)
        AlertDialog(
            onDismissRequest = { nearbyPairingTarget = null },
            shape = RectangleShape,
            containerColor = NordDark1,
            titleContentColor = NordLight2,
            textContentColor = NordLight0,
            title = { Text("Pair with ${device.name}?", fontWeight = FontWeight.SemiBold) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        "Anchor will ask for approval on ${device.name}. No data is shared unless you accept here and on the desktop.",
                        color = NordLight0,
                    )
                    if (safetyNumber != null) {
                        Spacer(Modifier.height(4.dp))
                        Text("Safety number", color = NordMuted, fontSize = 12.sp)
                        Text(safetyNumber, color = NordLight2, fontFamily = AnchorMono, fontSize = 22.sp)
                        Text("Accept only if this same number appears on the desktop.", color = NordMuted, fontSize = 12.sp)
                    }
                }
            },
            confirmButton = {
                AnchorPrimaryButton(onClick = {
                    nearbyPairingTarget = null
                    onPairNearby(device)
                }) { Text("Accept & request pairing", fontWeight = FontWeight.Normal) }
            },
            dismissButton = {
                AnchorQuietButton(onClick = { nearbyPairingTarget = null }) {
                    Text("Cancel", fontWeight = FontWeight.Normal)
                }
            },
        )
    }
}

@Composable
private fun DeviceSection(
    title: String,
    devices: List<com.anchor.data.DeviceListEntry>,
    connecting: Boolean,
    onConnectToDevice: (com.anchor.data.DeviceListEntry) -> Unit
) {
    Text(
        title,
        color = NordMuted,
        fontSize = 11.sp,
        letterSpacing = 1.sp,
        modifier = Modifier.padding(start = 2.dp, bottom = 6.dp)
    )
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel()
    ) {
        devices.forEachIndexed { index, device ->
            DeviceRow(
                device = device,
                enabled = !connecting,
                onClick = { if (device.ip.isNotEmpty()) onConnectToDevice(device) }
            )
            if (index < devices.lastIndex) {
                HorizontalDivider(
                    thickness = 1.dp,
                    color = NordDark2
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DeviceRow(
    device: com.anchor.data.DeviceListEntry,
    enabled: Boolean,
    onClick: () -> Unit
) {
    val tappable = enabled && device.ip.isNotEmpty()
    val contentColor = if (tappable) NordLight2 else NordMuted
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = tappable, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_monitor),
            contentDescription = null,
            tint = if (device.isOnline) AnchorSky else NordMuted,
            modifier = Modifier.size(18.dp)
        )
        Spacer(Modifier.width(12.dp))
        // The address goes below a name that doesn't leave room for it.
        FlowRow(modifier = Modifier.weight(1f), horizontalArrangement = Arrangement.SpaceBetween) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.align(Alignment.CenterVertically).padding(end = 8.dp),
            ) {
                Text(
                    device.name,
                    color = contentColor,
                    fontSize = 14.sp,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (!device.isPaired) {
                    Box(
                        modifier = Modifier
                            .background(NordDark0, RectangleShape)
                            .border(1.dp, AnchorSky, RectangleShape)
                            .padding(horizontal = 5.dp, vertical = 1.dp)
                    ) {
                        Text("NEW", color = AnchorSky, fontSize = 9.sp, fontFamily = AnchorMono, letterSpacing = 0.5.sp)
                    }
                }
            }
            Text(
                when {
                    device.ip.isEmpty() -> "no address"
                    device.wired -> "wired · ${device.ip}"
                    else -> device.ip
                },
                color = NordMuted,
                fontSize = 11.sp,
                fontFamily = AnchorMono,
                modifier = Modifier.align(Alignment.CenterVertically),
            )
        }
    }
}

@Composable
private fun StatCard(value: String, label: String, color: Color, modifier: Modifier = Modifier) {
    Column(
        modifier = modifier
            .anchorPanel()
            .padding(horizontal = 6.dp, vertical = 14.dp),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        FitText(value, color = color, fontSize = 20.sp, fontWeight = FontWeight.SemiBold, fontFamily = AnchorMono)
        Spacer(Modifier.height(3.dp))
        FitText(label, color = NordMuted, fontSize = 11.sp)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SideboatScreen(
    viewModel: MainViewModel,
    onMenuClick: () -> Unit,
    onFullscreen: () -> Unit
) {
    val connectionState by viewModel.connectionState.collectAsState()
    val fps by viewModel.videoPlugin.fps.collectAsState()
    val isReceiving by viewModel.videoPlugin.isReceiving.collectAsState()
    val streamStatus by viewModel.videoPlugin.streamStatus.collectAsState()
    val latencyMs by viewModel.latencyMs.collectAsState()
    val desktopBattery by viewModel.desktopBattery.collectAsState()

    LaunchedEffect(Unit) {
        viewModel.videoPlugin.requestKeyframe()
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(NordDark0)
            .navigationBarsPadding()
    ) {
        AnchorTopBar(
            connectionState = connectionState,
            onMenuClick = onMenuClick,
            onDisconnect = { viewModel.disconnect() }
        )

        if (connectionState.status == ConnectionStatus.CONNECTED) {
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(12.dp)
                    .border(1.dp, NordDark2, RectangleShape)
                    .background(NordDark0, RectangleShape)
            ) {
                VideoSurface(
                    videoPlugin = viewModel.videoPlugin,
                    modifier = Modifier.fillMaxSize(),
                    isFullscreen = false,
                    onToggleFullscreen = onFullscreen
                )

                if (isReceiving) {
                    Box(
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .padding(bottom = 12.dp)
                            .background(NordDark0.copy(alpha = 0.85f), RectangleShape)
                            .border(1.dp, NordDark2, RectangleShape)
                            .padding(horizontal = 12.dp, vertical = 5.dp)
                    ) {
                        Text("Double-tap for fullscreen", fontSize = 11.5.sp, color = NordLight0)
                    }
                }
            }

            FlowRow(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(20.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    StatItem(if (isReceiving) "$fps" else "--", "FPS", AnchorSky)
                    StatItem(if (latencyMs > 0) "${latencyMs}ms" else "--", "Latency", AnchorGreen)
                    val bat = desktopBattery
                    if (bat != null) {
                        StatItem(
                            "${bat.first}%",
                            bat.second,
                            when {
                                bat.first <= 20 -> AnchorRed
                                bat.first <= 50 -> NordLight2
                                else -> AnchorGreen
                            }
                        )
                    }
                }
                when (streamStatus) {
                    "idle", "error" -> AnchorPrimaryButton(
                        onClick = { viewModel.videoPlugin.startStreaming() },
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                    ) {
                        Text("Start", fontSize = 12.5.sp, fontWeight = FontWeight.Normal)
                    }
                    "streaming" -> AnchorDangerButton(
                        onClick = { viewModel.videoPlugin.stopStreaming() },
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                    ) {
                        Text("Stop", fontSize = 12.5.sp, fontWeight = FontWeight.Normal)
                    }
                    else -> AnchorQuietButton(
                        onClick = {},
                        enabled = false,
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                    ) {
                        Text("…", fontSize = 12.5.sp)
                    }
                }
            }

            Spacer(Modifier.height(8.dp))
        } else {
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(32.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(
                    "Connect to a desktop to view stream.",
                    color = NordMuted,
                    fontSize = 13.sp
                )
            }
        }
    }
}

@Composable
fun AnchorTopBar(connectionState: com.anchor.data.ConnectionState, onMenuClick: () -> Unit, onDisconnect: () -> Unit = {}) {
    val statusColor = when (connectionState.status) {
        ConnectionStatus.CONNECTED -> AnchorGreen
        ConnectionStatus.CONNECTING -> AnchorSky
        ConnectionStatus.PAIRING -> AnchorSky
        ConnectionStatus.DISCONNECTED -> NordMuted
    }
    val statusText = when (connectionState.status) {
        ConnectionStatus.CONNECTED -> "Connected"
        ConnectionStatus.CONNECTING -> "Connecting…"
        ConnectionStatus.PAIRING -> "Waiting for desktop approval…"
        ConnectionStatus.DISCONNECTED -> "Disconnected"
    }
    val deviceName = if (connectionState.host.isNotEmpty()) connectionState.host else "Anchor"

    Column(modifier = Modifier.fillMaxWidth().background(NordDark0)) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 4.dp, end = 14.dp, top = 48.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(onClick = onMenuClick) {
                Icon(
                    painter = painterResource(R.drawable.ic_menu),
                    contentDescription = "Menu",
                    tint = NordLight1,
                    modifier = Modifier.size(20.dp)
                )
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    deviceName,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = NordLight2,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(statusText, fontSize = 12.sp, color = statusColor)
            }
            if (connectionState.status != ConnectionStatus.DISCONNECTED) {
                Spacer(Modifier.width(8.dp))
                AnchorQuietButton(
                    onClick = onDisconnect,
                    modifier = Modifier.heightIn(min = 32.dp),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 0.dp)
                ) {
                    Text(
                        if (connectionState.status == ConnectionStatus.CONNECTED) "Disconnect" else "Cancel",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Normal,
                    )
                }
            }
        }
        HorizontalDivider(thickness = 1.dp, color = NordDark2)
    }
}

@Composable
fun StatItem(value: String, label: String, color: Color) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(value, fontSize = 17.sp, fontFamily = AnchorMono, fontWeight = FontWeight.SemiBold, color = color)
        Text(label, fontSize = 10.5.sp, color = NordMuted, letterSpacing = 0.5.sp)
    }
}

// ─── Media Playback ──────────────────────────────────────────────────────

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MediaScreen(viewModel: MainViewModel = viewModel(), onBack: () -> Unit = {}, onMenuClick: () -> Unit = {}) {
    val desktopPlayback by viewModel.mediaPlugin.desktopPlayback.collectAsState()
    val phonePlayback by viewModel.mediaPlugin.phonePlayback.collectAsState()
    val desktopArt by viewModel.mediaPlugin.desktopArt.collectAsState()
    val phoneArt by viewModel.mediaPlugin.phoneArt.collectAsState()
    val permissionGranted by viewModel.mediaPlugin.permissionGranted.collectAsState()

    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("Media", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp)
        ) {
            // Desktop playback section
            Text(
                "DESKTOP",
                fontSize = 11.sp,
                fontWeight = FontWeight.Normal,
                letterSpacing = 1.sp,
                color = NordMuted,
                modifier = Modifier.padding(bottom = 8.dp)
            )
            PlaybackCard(playback = desktopPlayback, art = desktopArt, source = "desktop") { cmd ->
                viewModel.mediaPlugin.sendTransportCommand(cmd, "desktop")
            }

            Spacer(Modifier.height(22.dp))

            // Phone playback section
            Text(
                "PHONE",
                fontSize = 11.sp,
                fontWeight = FontWeight.Normal,
                letterSpacing = 1.sp,
                color = NordMuted,
                modifier = Modifier.padding(bottom = 8.dp)
            )
            if (!permissionGranted) {
                MediaPermissionCallout(
                    onGrant = { viewModel.mediaPlugin.openNotificationListenerSettings() }
                )
                Spacer(Modifier.height(8.dp))
            }
            PlaybackCard(playback = phonePlayback, art = phoneArt, source = "android") { cmd ->
                viewModel.mediaPlugin.sendTransportCommand(cmd, "android")
            }
        }
    }
}

@Composable
private fun MediaPermissionCallout(onGrant: () -> Unit) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel()
            .padding(14.dp)
    ) {
        Text(
            "Notification access required",
            color = NordLight2,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold
        )
        Spacer(Modifier.height(4.dp))
        Text(
            "Anchor needs Notification Listener access to read what's playing on this phone and forward it to the desktop.",
            color = NordLight0,
            fontSize = 12.sp
        )
        Spacer(Modifier.height(10.dp))
        AnchorTextButton(onClick = onGrant) {
            Text("Open settings", fontWeight = FontWeight.Normal)
        }
    }
}

@Composable
private fun PlaybackCard(
    playback: MediaPlaybackState?,
    art: android.graphics.Bitmap?,
    source: String,
    onCommand: (String) -> Unit = {}
) {
    if (playback == null) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .anchorPanel()
                .padding(vertical = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_music),
                contentDescription = null,
                tint = NordMuted,
                modifier = Modifier.size(32.dp)
            )
            Spacer(Modifier.height(10.dp))
            Text("Nothing playing", color = NordMuted, fontSize = 13.sp)
        }
        return
    }

    val isPlaying = playback.state == "playing"
    val accent = if (isPlaying) AnchorGreen else AnchorSky

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel(connected = isPlaying)
            .padding(16.dp)
    ) {
        // App chip (top-right)
        if (playback.app.isNotEmpty()) {
            Row(modifier = Modifier.fillMaxWidth()) {
                Spacer(Modifier.weight(1f))
                Box(
                    modifier = Modifier
                        .background(NordDark0, RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape)
                        .padding(horizontal = 8.dp, vertical = 3.dp)
                ) {
                    Text(
                        playback.app,
                        fontSize = 11.sp,
                        fontFamily = AnchorMono,
                        color = NordLight0,
                        maxLines = 1
                    )
                }
            }
            Spacer(Modifier.height(10.dp))
        }

        // Album art + title
        Row(verticalAlignment = Alignment.CenterVertically) {
            AlbumArtThumbnail(bitmap = art, size = 68.dp)
            Spacer(Modifier.width(14.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    playback.title.ifEmpty { "Unknown" },
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = NordLight2,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
                if (playback.artist.isNotEmpty()) {
                    Spacer(Modifier.height(2.dp))
                    Text(
                        playback.artist,
                        fontSize = 13.sp,
                        color = NordLight0,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                if (playback.album.isNotEmpty()) {
                    Text(
                        playback.album,
                        fontSize = 12.sp,
                        color = NordMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        }

        Spacer(Modifier.height(14.dp))

        // Progress bar
        if (playback.durationMs > 0) {
            val progress = (playback.positionMs.toFloat() / playback.durationMs).coerceIn(0f, 1f)
            LinearProgressIndicator(
                progress = { progress },
                modifier = Modifier
                    .fillMaxWidth()
                    .height(3.dp),
                color = accent,
                trackColor = NordDark2
            )
            Spacer(Modifier.height(6.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(formatDuration(playback.positionMs), fontSize = 11.sp, fontFamily = AnchorMono, color = NordMuted)
                Text(formatDuration(playback.durationMs), fontSize = 11.sp, fontFamily = AnchorMono, color = NordMuted)
            }
        }

        Spacer(Modifier.height(12.dp))

        // Transport buttons — sharp rectangular controls
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(
                onClick = { onCommand("previous") },
                enabled = playback.canPrev,
                modifier = Modifier
                    .size(44.dp)
                    .background(NordDark0, RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_skip_prev),
                    contentDescription = "Previous",
                    tint = if (playback.canPrev) NordLight2 else NordMuted.copy(alpha = 0.45f),
                    modifier = Modifier.size(20.dp)
                )
            }
            Spacer(Modifier.width(16.dp))
            Box(
                modifier = Modifier
                    .size(54.dp)
                    .background(accent, RectangleShape)
                    .clickable {
                        val cmd = if (isPlaying) "pause" else "play"
                        onCommand(cmd)
                    },
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    painter = painterResource(if (isPlaying) R.drawable.ic_pause else R.drawable.ic_play),
                    contentDescription = if (isPlaying) "Pause" else "Play",
                    tint = NordDark0,
                    modifier = Modifier.size(24.dp)
                )
            }
            Spacer(Modifier.width(16.dp))
            IconButton(
                onClick = { onCommand("next") },
                enabled = playback.canNext,
                modifier = Modifier
                    .size(44.dp)
                    .background(NordDark0, RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_skip_next),
                    contentDescription = "Next",
                    tint = if (playback.canNext) NordLight2 else NordMuted.copy(alpha = 0.45f),
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

private fun formatDuration(ms: Long): String {
    val totalSec = (ms / 1000).coerceAtLeast(0)
    val min = totalSec / 60
    val sec = totalSec % 60
    return "%d:%02d".format(min, sec)
}

@Composable
private fun AlbumArtThumbnail(bitmap: android.graphics.Bitmap?, size: androidx.compose.ui.unit.Dp = 56.dp) {
    if (bitmap != null) {
        Image(
            bitmap = bitmap.asImageBitmap(),
            contentDescription = "Album art",
            modifier = Modifier
                .size(size)
                .border(1.dp, NordDark2, RectangleShape)
        )
    } else {
        Box(
            modifier = Modifier
                .size(size)
                .background(NordDark0, RectangleShape)
                .border(1.dp, NordDark2, RectangleShape),
            contentAlignment = Alignment.Center
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_music),
                contentDescription = null,
                tint = NordMuted,
                modifier = Modifier.size(size * 0.42f)
            )
        }
    }
}

// ─── Settings ───────────────────────────────────────────────────────────

@Composable
private fun SmsPermissionControls() {
    val context = LocalContext.current
    val application = context.applicationContext as AnchorApplication
    var showSmsDisclosure by remember { mutableStateOf(false) }
    var showContactsDisclosure by remember { mutableStateOf(false) }
    var smsAccessEnabled by remember { mutableStateOf(application.hasSmsPermissions()) }
    var contactsAccessEnabled by remember { mutableStateOf(application.hasContactsPermission()) }

    val smsPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) {
        smsAccessEnabled = application.hasSmsPermissions()
        if (smsAccessEnabled) application.ensureSmsPluginStarted()
    }
    val contactsPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) {
        contactsAccessEnabled = application.hasContactsPermission()
    }

    if (showSmsDisclosure) {
        AlertDialog(
            onDismissRequest = { showSmsDisclosure = false },
            shape = RectangleShape,
            containerColor = NordDark1,
            titleContentColor = NordLight2,
            textContentColor = NordLight0,
            title = { Text("SMS and MMS access", fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "While a paired desktop is connected, Anchor reads your SMS and MMS conversations " +
                        "and automatically forwards new message content to that desktop, including while " +
                        "Anchor is closed or not in use. Anchor sends messages only when you initiate a " +
                        "reply. Transfers use an encrypted, certificate-authenticated connection. The " +
                        "desktop keeps a local message cache until you clear it there.",
                    color = NordLight0
                )
            },
            confirmButton = {
                AnchorPrimaryButton(
                    onClick = {
                        showSmsDisclosure = false
                        smsPermissionLauncher.launch(
                            arrayOf(Manifest.permission.READ_SMS, Manifest.permission.SEND_SMS)
                        )
                    }
                ) { Text("Agree and continue", fontWeight = FontWeight.Normal) }
            },
            dismissButton = {
                AnchorQuietButton(onClick = { showSmsDisclosure = false }) {
                    Text("Not now", fontWeight = FontWeight.Normal)
                }
            }
        )
    }

    if (showContactsDisclosure) {
        AlertDialog(
            onDismissRequest = { showContactsDisclosure = false },
            shape = RectangleShape,
            containerColor = NordDark1,
            titleContentColor = NordLight2,
            textContentColor = NordLight0,
            title = { Text("Contacts access", fontWeight = FontWeight.SemiBold) },
            text = {
                Text(
                    "Anchor optionally reads contact names and photos for phone numbers in your message " +
                        "conversations. Those names and photos are shown in Anchor and sent over the encrypted " +
                        "connection to your paired desktop. You can use SMS sync without contacts access.",
                    color = NordLight0
                )
            },
            confirmButton = {
                AnchorPrimaryButton(
                    onClick = {
                        showContactsDisclosure = false
                        contactsPermissionLauncher.launch(Manifest.permission.READ_CONTACTS)
                    }
                ) { Text("Agree and continue", fontWeight = FontWeight.Normal) }
            },
            dismissButton = {
                AnchorQuietButton(onClick = { showContactsDisclosure = false }) {
                    Text("Not now", fontWeight = FontWeight.Normal)
                }
            }
        )
    }

    Column {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(enabled = !smsAccessEnabled) { showSmsDisclosure = true }
                .padding(vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(Modifier.weight(1f)) {
                Text("SMS and MMS", color = NordLight2)
                Text(
                    if (smsAccessEnabled) "Sync enabled on this phone" else "Off until you enable it",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted
                )
            }
            Text(
                if (smsAccessEnabled) "Allowed" else "Enable",
                color = if (smsAccessEnabled) AnchorGreen else AnchorSky,
                fontSize = 13.sp
            )
        }
        HorizontalDivider(thickness = 1.dp, color = NordDark2)
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(enabled = !contactsAccessEnabled) { showContactsDisclosure = true }
                .padding(vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(Modifier.weight(1f)) {
                Text("Contact names and photos", color = NordLight2)
                Text(
                    if (contactsAccessEnabled) "Shown with message conversations" else "Optional",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted
                )
            }
            Text(
                if (contactsAccessEnabled) "Allowed" else "Enable",
                color = if (contactsAccessEnabled) AnchorGreen else AnchorSky,
                fontSize = 13.sp
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SmsAccessScreen(onBack: () -> Unit = {}, onMenuClick: () -> Unit = {}) {
    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("SMS sync", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 640.dp)
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Messages on your desktop", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(8.dp))
                Text(
                    "Choose whether Anchor may sync conversations with desktops you explicitly pair. " +
                        "SMS access is optional and the rest of Anchor works without it.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = NordLight0
                )
                Spacer(Modifier.height(14.dp))
                SmsPermissionControls()
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun SettingsScreen(
    viewModel: MainViewModel = viewModel(),
    onBack: () -> Unit = {},
    onMenuClick: () -> Unit = {},
    onOpenIgnoredApps: () -> Unit = {}
) {
    val context = LocalContext.current
    val connectionState by viewModel.connectionState.collectAsState()
    val pairedDevices by viewModel.pairedDevices.collectAsState()
    val autoConnect by viewModel.autoConnect.collectAsState()
    val discoveryUsbActive by viewModel.usbTetherActive.collectAsState()
    val connectedOverUsb by viewModel.connectedOverUsb.collectAsState()
    var liveUsbActive by remember { mutableStateOf(discoveryUsbActive) }
    LaunchedEffect(Unit) {
        while (true) {
            liveUsbActive = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                runCatching { com.anchor.data.WiredProbe.tetheredInterfaces().isNotEmpty() }
                    .getOrDefault(false)
            }
            kotlinx.coroutines.delay(1500)
        }
    }
    val usbTetherActive = discoveryUsbActive || liveUsbActive

    val statusColor = when (connectionState.status) {
        ConnectionStatus.CONNECTED -> AnchorGreen
        ConnectionStatus.CONNECTING -> AnchorSky
        ConnectionStatus.PAIRING -> AnchorSky
        ConnectionStatus.DISCONNECTED -> NordMuted
    }
    val statusText = when (connectionState.status) {
        ConnectionStatus.CONNECTED -> "Connected"
        ConnectionStatus.CONNECTING -> "Connecting…"
        ConnectionStatus.PAIRING -> "Waiting for desktop approval…"
        ConnectionStatus.DISCONNECTED -> "Disconnected"
    }

    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("Settings", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(NordDark0)
                .padding(padding)
                .padding(horizontal = 16.dp)
                .verticalScroll(rememberScrollState())
        ) {
            Spacer(Modifier.height(12.dp))

            // Connection Status
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel(connected = connectionState.status == ConnectionStatus.CONNECTED)
                    .padding(16.dp)
            ) {
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("Connection Status", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                    Text(statusText, style = MaterialTheme.typography.bodyMedium, color = statusColor)
                }
                Spacer(Modifier.height(8.dp))
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
                Spacer(Modifier.height(8.dp))
                SettingsRow("Host", if (connectionState.host.isNotEmpty()) connectionState.host else "--")
                if (connectionState.error != null) {
                    Spacer(Modifier.height(8.dp))
                    Text(connectionState.error!!, style = MaterialTheme.typography.bodySmall, color = AnchorRed)
                }
            }

            Spacer(Modifier.height(12.dp))

            // USB Link / USB Tethering
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel(connected = connectedOverUsb)
                    .padding(16.dp)
            ) {
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("USB Tethering", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                    Text(
                        when {
                            connectedOverUsb -> "In use"
                            usbTetherActive -> "On, not in use"
                            else -> "Off"
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = if (connectedOverUsb) AnchorGreen else NordMuted
                    )
                }
                Spacer(Modifier.height(8.dp))
                Text(
                    "Enable USB Tethering for a direct low-latency QUIC link over USB — no ADB required.",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted
                )
                Spacer(Modifier.height(12.dp))
                AnchorQuietButton(
                    onClick = { openTetherSettings(context) },
                    modifier = Modifier.fillMaxWidth(),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp)
                ) {
                    Text(
                        "Open USB Tethering Settings",
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium
                    )
                }
            }

            Spacer(Modifier.height(12.dp))

            // Paired Desktops
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Paired Desktops", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(12.dp))
                if (pairedDevices.isEmpty()) {
                    Text("No paired desktops.", style = MaterialTheme.typography.bodyMedium, color = NordMuted)
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        pairedDevices.forEach { device ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(NordDark0, RectangleShape)
                                    .border(
                                        width = if (device.isOnline) 2.dp else 1.dp,
                                        color = if (device.isOnline) AnchorGreen else NordDark2,
                                        shape = RectangleShape
                                    )
                                    .padding(horizontal = 12.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Column(Modifier.weight(1f)) {
                                    Text(device.deviceName, style = MaterialTheme.typography.bodyLarge, color = NordLight2)
                                    Text(
                                        "ID: ${device.deviceId.take(8)}…",
                                        style = MaterialTheme.typography.bodySmall,
                                        fontFamily = AnchorMono,
                                        color = NordMuted
                                    )
                                }
                                AnchorQuietButton(
                                    onClick = { viewModel.unpairDevice(device.deviceId) },
                                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp)
                                ) { Text("Unpair", fontSize = 12.5.sp, fontWeight = FontWeight.Normal) }
                            }
                        }
                    }
                }
            }

            Spacer(Modifier.height(12.dp))

            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Connect automatically", color = NordLight2)
                AnchorChoice(
                    options = listOf(
                        AutoConnect.OFF to "Off",
                        AutoConnect.RECONNECT to "Reconnect",
                        AutoConnect.ON to "On",
                    ),
                    selected = autoConnect,
                    onSelect = viewModel::setAutoConnect,
                    modifier = Modifier.padding(top = 10.dp),
                )
                Text(
                    when (autoConnect) {
                        AutoConnect.OFF -> "Connects only when you ask."
                        AutoConnect.RECONNECT -> "If the connection drops, tries that desktop again for about two minutes."
                        AutoConnect.ON -> "Connects to the last desktop you used when you open the app, when it appears, or if the connection drops."
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted,
                    modifier = Modifier.padding(top = 8.dp)
                )
            }

            Spacer(Modifier.height(12.dp))

            // Touch input on stream
            val touchInput by viewModel.touchInputOnStream.collectAsState()
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Touch input on stream", color = NordLight2, modifier = Modifier.weight(1f))
                    AnchorSwitch(checked = touchInput, onCheckedChange = { viewModel.setTouchInputOnStream(it) })
                }
                Text(
                    "When enabled, tapping the fullscreen video controls the desktop pointer instead of exiting fullscreen.",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted,
                    modifier = Modifier.padding(top = 6.dp)
                )
            }

            Spacer(Modifier.height(12.dp))

            // Touchpad sensitivity
            val sens by viewModel.touchpadSensitivity.collectAsState()
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Touchpad sensitivity", color = NordLight2, modifier = Modifier.weight(1f))
                    Text(
                        String.format("%.1fx", sens),
                        style = MaterialTheme.typography.bodyMedium,
                        fontFamily = AnchorMono,
                        softWrap = false,
                        color = NordLight0
                    )
                }
                Slider(
                    value = sens,
                    onValueChange = { viewModel.setTouchpadSensitivity(it) },
                    valueRange = 0.5f..4.0f,
                    colors = SliderDefaults.colors(
                        thumbColor = AnchorSky,
                        activeTrackColor = AnchorSky,
                        inactiveTrackColor = NordDark2
                    ),
                    modifier = Modifier.fillMaxWidth()
                )
                Text(
                    "Controls pointer speed on the Remote Input touchpad.",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted
                )
            }

            Spacer(Modifier.height(12.dp))

            // Haptic feedback
            val haptics by viewModel.hapticsEnabled.collectAsState()
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Haptic feedback", color = NordLight2, modifier = Modifier.weight(1f))
                    AnchorSwitch(checked = haptics, onCheckedChange = { viewModel.setHapticsEnabled(it) })
                }
                Text(
                    "Vibrate on clicks, and tick like a dial while scrolling on the touchpad.",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted,
                    modifier = Modifier.padding(top = 6.dp)
                )
            }

            Spacer(Modifier.height(12.dp))

            // Sideboat input mode
            val sideboatTouchpad by viewModel.sideboatTouchpadMode.collectAsState()
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Sideboat touchpad mode", color = NordLight2, modifier = Modifier.weight(1f))
                    AnchorSwitch(checked = sideboatTouchpad, onCheckedChange = { viewModel.setSideboatTouchpadMode(it) })
                }
                Text(
                    "Off: tapping the stream moves the cursor to that exact spot. On: drag like a " +
                        "laptop touchpad — the cursor moves relative to your finger. Switch anytime " +
                        "from the toggle on the fullscreen stream.",
                    style = MaterialTheme.typography.bodySmall,
                    color = NordMuted,
                    modifier = Modifier.padding(top = 6.dp)
                )
            }

            Spacer(Modifier.height(12.dp))

            // Notifications
            val notifSend by viewModel.notifSendEnabled.collectAsState()
            val notifReceive by viewModel.notifReceiveEnabled.collectAsState()
            val ignoredApps by viewModel.ignoredNotifApps.collectAsState()
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Notifications", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Send phone notifications to desktop", color = NordLight1, modifier = Modifier.weight(1f))
                    Spacer(Modifier.width(8.dp))
                    AnchorSwitch(checked = notifSend, onCheckedChange = { viewModel.setNotifSendEnabled(it) })
                }
                Spacer(Modifier.height(6.dp))
                Row(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Show desktop notifications on phone", color = NordLight1, modifier = Modifier.weight(1f))
                    Spacer(Modifier.width(8.dp))
                    AnchorSwitch(checked = notifReceive, onCheckedChange = { viewModel.setNotifReceiveEnabled(it) })
                }
                HorizontalDivider(modifier = Modifier.padding(vertical = 10.dp), thickness = 1.dp, color = NordDark2)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable(enabled = notifSend) { onOpenIgnoredApps() }
                        .padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            "Ignored apps",
                            color = if (notifSend) NordLight2 else NordMuted
                        )
                        Text(
                            if (ignoredApps.isEmpty()) "None — all apps forwarded"
                            else "${ignoredApps.size} app${if (ignoredApps.size == 1) "" else "s"} ignored",
                            style = MaterialTheme.typography.bodySmall,
                            color = NordMuted
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    Icon(
                        painter = painterResource(R.drawable.ic_chevron_right),
                        contentDescription = null,
                        tint = if (notifSend) NordMuted else NordMuted.copy(alpha = 0.4f),
                        modifier = Modifier.size(16.dp)
                    )
                }
            }

            Spacer(Modifier.height(12.dp))

            // Privacy and data
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Privacy & data", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(8.dp))
                Text(
                    "Anchor has no accounts, ads, app analytics, or cloud storage for your personal content. " +
                        "Feature data is kept on your devices and sent directly to desktops you approve.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = NordLight0
                )
                HorizontalDivider(modifier = Modifier.padding(vertical = 12.dp), thickness = 1.dp, color = NordDark2)
                SmsPermissionControls()
                HorizontalDivider(modifier = Modifier.padding(vertical = 6.dp), thickness = 1.dp, color = NordDark2)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            context.startActivity(
                                Intent(Intent.ACTION_VIEW, Uri.parse("https://anchor-software.org/privacy"))
                            )
                        }
                        .padding(vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Privacy policy", color = NordLight1, modifier = Modifier.weight(1f))
                    Icon(painter = painterResource(R.drawable.ic_chevron_right), contentDescription = null, tint = NordMuted, modifier = Modifier.size(16.dp))
                }
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            context.startActivity(
                                Intent(Intent.ACTION_VIEW, Uri.parse("https://anchor-software.org/terms"))
                            )
                        }
                        .padding(vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Terms of service", color = NordLight1, modifier = Modifier.weight(1f))
                    Icon(painter = painterResource(R.drawable.ic_chevron_right), contentDescription = null, tint = NordMuted, modifier = Modifier.size(16.dp))
                }
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            val subject = Uri.encode(
                                "Anchor Android feedback (v${BuildConfig.VERSION_NAME}, ${BuildConfig.GIT_HASH})"
                            )
                            context.startActivity(
                                Intent(
                                    Intent.ACTION_SENDTO,
                                    Uri.parse("mailto:devs@anchor-software.org?subject=$subject")
                                )
                            )
                        }
                        .padding(vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Support & feedback", color = NordLight1)
                        Text(
                            "Email devs@anchor-software.org. Please omit private messages and credentials.",
                            style = MaterialTheme.typography.bodySmall,
                            color = NordMuted
                        )
                    }
                    Icon(painter = painterResource(R.drawable.ic_chevron_right), contentDescription = null, tint = NordMuted, modifier = Modifier.size(16.dp))
                }
            }

            Spacer(Modifier.height(12.dp))

            // About
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("About", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(10.dp))
                SettingsRow("Commit", BuildConfig.GIT_HASH)
                SettingsRow("Protocol", BuildConfig.PROTOCOL)
            }

            Spacer(Modifier.height(24.dp))
        }
    }
}

// ─── Notifications ──────────────────────────────────────────────────────

private fun isNotificationListenerEnabled(context: android.content.Context): Boolean {
    val flat = Settings.Secure.getString(context.contentResolver, "enabled_notification_listeners") ?: return false
    val component = ComponentName(context, AnchorNotificationListener::class.java).flattenToString()
    return flat.split(':').any { it == component }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NotificationsScreen(viewModel: MainViewModel = viewModel(), onBack: () -> Unit = {}, onMenuClick: () -> Unit = {}) {
    val connectionState by viewModel.connectionState.collectAsState()
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current

    var hasNotifPermission by remember {
        mutableStateOf(
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU)
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
            else true
        )
    }
    var hasListenerAccess by remember { mutableStateOf(isNotificationListenerEnabled(context)) }

    // Re-check both permissions when the user returns from the Settings app.
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    hasNotifPermission = ContextCompat.checkSelfPermission(
                        context, Manifest.permission.POST_NOTIFICATIONS
                    ) == PackageManager.PERMISSION_GRANTED
                }
                hasListenerAccess = isNotificationListenerEnabled(context)
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    val desktopNotifications by viewModel.notificationPlugin.desktopNotifications.collectAsState()
    val permLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        hasNotifPermission = granted
    }
    NotificationsScreenContent(
        isConnected = connectionState.status == ConnectionStatus.CONNECTED,
        hasNotifPermission = hasNotifPermission,
        hasListenerAccess = hasListenerAccess,
        desktopNotifications = desktopNotifications,
        onClearNotifications = { viewModel.notificationPlugin.clearDesktopNotifications() },
        onBack = onBack,
        onMenuClick = onMenuClick,
        onSendTestNotification = { viewModel.sendTestFoghornNotification() },
        onRequestPermission = { permLauncher.launch(Manifest.permission.POST_NOTIFICATIONS) },
        onOpenListenerSettings = {
            context.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
        }
    )
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun NotificationsScreenContent(
    isConnected: Boolean,
    hasNotifPermission: Boolean,
    hasListenerAccess: Boolean = true,
    desktopNotifications: List<com.anchor.plugin.NotificationPlugin.DesktopNotification> = emptyList(),
    onClearNotifications: () -> Unit = {},
    onBack: () -> Unit,
    onMenuClick: () -> Unit,
    onSendTestNotification: () -> Unit,
    onRequestPermission: () -> Unit = {},
    onOpenListenerSettings: () -> Unit = {}
) {
    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("Notifications", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        if (!hasNotifPermission || !hasListenerAccess) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .verticalScroll(rememberScrollState())
                    .padding(16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_bell),
                    contentDescription = null,
                    tint = NordMuted,
                    modifier = Modifier.size(40.dp)
                )
                Spacer(Modifier.height(16.dp))
                Text(
                    "Permissions needed",
                    style = MaterialTheme.typography.titleMedium,
                    color = NordLight2
                )
                Spacer(Modifier.height(16.dp))
                if (!hasNotifPermission) {
                    Text(
                        "Post notifications — lets Anchor display alerts on this device.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = NordLight0,
                        modifier = Modifier.padding(horizontal = 32.dp)
                    )
                    Spacer(Modifier.height(12.dp))
                    AnchorPrimaryButton(onClick = onRequestPermission) {
                        Text("Grant Notification Permission", fontWeight = FontWeight.Normal)
                    }
                    Spacer(Modifier.height(24.dp))
                }
                if (!hasListenerAccess) {
                    Text(
                        "Notification access lets Anchor read notification app names, titles, text, and icons, " +
                            "plus active media titles and playback state. While a paired desktop is connected, " +
                            "Anchor automatically forwards this data over its encrypted connection, including " +
                            "while Anchor is closed or not in use. You can exclude individual apps in Settings.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = NordLight0,
                        modifier = Modifier.padding(horizontal = 32.dp)
                    )
                    Spacer(Modifier.height(12.dp))
                    AnchorPrimaryButton(onClick = onOpenListenerSettings) {
                        Text("Open Notification Access Settings", fontWeight = FontWeight.Normal)
                    }
                }
            }
        } else if (isConnected) {
            if (desktopNotifications.isEmpty()) {
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(padding)
                        .verticalScroll(rememberScrollState())
                        .padding(16.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_bell),
                        contentDescription = null,
                        tint = AnchorGreen,
                        modifier = Modifier.size(36.dp)
                    )
                    Spacer(Modifier.height(14.dp))
                    Text("Notification sync is active", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                    Spacer(Modifier.height(8.dp))
                    Text(
                        "Phone notifications are forwarded to your desktop. Desktop notifications appear here.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = NordLight0,
                        modifier = Modifier.padding(horizontal = 32.dp)
                    )
                    Spacer(Modifier.height(20.dp))
                    Box(
                        modifier = Modifier
                            .background(AnchorSky, RectangleShape)
                            .clickable(onClick = onSendTestNotification)
                            .padding(horizontal = 14.dp, vertical = 8.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text("Send test notification", fontSize = 12.5.sp, fontWeight = FontWeight.Normal, color = NordDark0)
                    }
                }
            } else {
                val timeFmt = remember { java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault()) }
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(padding)
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    FlowRow(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            Text(
                                "Desktop notifications",
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = NordLight2
                            )
                            Box(
                                modifier = Modifier
                                    .background(NordDark1, RectangleShape)
                                    .border(1.dp, NordDark2, RectangleShape)
                                    .padding(horizontal = 6.dp, vertical = 1.dp)
                            ) {
                                Text(
                                    desktopNotifications.size.toString(),
                                    fontSize = 11.sp,
                                    fontFamily = AnchorMono,
                                    color = AnchorSky
                                )
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            Box(
                                modifier = Modifier
                                    .background(NordDark1, RectangleShape)
                                    .border(1.dp, AnchorSky.copy(alpha = 0.65f), RectangleShape)
                                    .clickable(onClick = onSendTestNotification)
                                    .padding(horizontal = 10.dp, vertical = 4.dp),
                                contentAlignment = Alignment.Center
                            ) {
                                Text("Test", fontSize = 12.sp, fontWeight = FontWeight.Normal, color = AnchorSky)
                            }
                            Box(
                                modifier = Modifier
                                    .background(NordDark1, RectangleShape)
                                    .border(1.dp, NordDark2, RectangleShape)
                                    .clickable(onClick = onClearNotifications)
                                    .padding(horizontal = 10.dp, vertical = 4.dp),
                                contentAlignment = Alignment.Center
                            ) {
                                Text("Clear", fontSize = 12.sp, fontWeight = FontWeight.Normal, color = NordLight0)
                            }
                        }
                    }

                    desktopNotifications.forEach { notif ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(androidx.compose.foundation.layout.IntrinsicSize.Min)
                                .background(NordDark1, RectangleShape)
                                .border(1.dp, NordDark2, RectangleShape)
                        ) {
                            Box(
                                modifier = Modifier
                                    .width(2.dp)
                                    .fillMaxHeight()
                                    .background(AnchorSky)
                            )
                            Column(
                                modifier = Modifier
                                    .weight(1f)
                                    .padding(horizontal = 12.dp, vertical = 10.dp),
                                verticalArrangement = Arrangement.spacedBy(5.dp)
                            ) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .weight(1f, fill = false)
                                            .background(NordDark0, RectangleShape)
                                            .border(1.dp, NordDark2, RectangleShape)
                                            .padding(horizontal = 6.dp, vertical = 2.dp)
                                    ) {
                                        Text(
                                            notif.appName.ifBlank { "Desktop" },
                                            fontSize = 11.sp,
                                            fontFamily = AnchorMono,
                                            color = AnchorSky,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis
                                        )
                                    }
                                    Spacer(Modifier.width(8.dp))
                                    Text(
                                        timeFmt.format(java.util.Date(notif.timestampMs)),
                                        softWrap = false,
                                        fontSize = 11.sp,
                                        fontFamily = AnchorMono,
                                        color = NordMuted
                                    )
                                }
                                if (notif.title.isNotBlank()) {
                                    Text(
                                        notif.title,
                                        fontSize = 13.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                        color = NordLight2,
                                        lineHeight = 18.sp
                                    )
                                }
                                if (notif.body.isNotBlank()) {
                                    Text(
                                        notif.body,
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Normal,
                                        color = NordLight0,
                                        lineHeight = 18.sp
                                    )
                                }
                            }
                        }
                    }
                }
            }
        } else {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .padding(32.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(
                    "Connect to a desktop to sync notifications.",
                    color = NordMuted,
                    fontSize = 13.sp
                )
            }
        }
    }
}

// ─── Notification app picker ────────────────────────────────────────────

private data class InstalledApp(val pkg: String, val label: String)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NotificationAppsScreen(
    viewModel: MainViewModel,
    onBack: () -> Unit = {},
    onMenuClick: () -> Unit = {}
) {
    val context = LocalContext.current
    val ignored by viewModel.ignoredNotifApps.collectAsState()
    var query by remember { mutableStateOf("") }
    var apps by remember { mutableStateOf<List<InstalledApp>?>(null) }

    LaunchedEffect(Unit) {
        apps = withContext(Dispatchers.IO) {
            val pm = context.packageManager
            pm.getInstalledApplications(0)
                .map { InstalledApp(it.packageName, pm.getApplicationLabel(it).toString()) }
                .sortedBy { it.label.lowercase() }
        }
    }

    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("Ignored apps", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        Column(modifier = Modifier.fillMaxSize().padding(padding)) {
            Text(
                "Checked apps won't forward their notifications to your desktop.",
                style = MaterialTheme.typography.bodySmall,
                color = NordMuted,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp)
            )
            OutlinedTextField(
                value = query,
                onValueChange = { query = it },
                placeholder = { Text("Search apps", color = NordMuted) },
                singleLine = true,
                shape = RectangleShape,
                colors = OutlinedTextFieldDefaults.colors(
                    focusedTextColor = NordLight2,
                    unfocusedTextColor = NordLight2,
                    focusedContainerColor = NordDark1,
                    unfocusedContainerColor = NordDark1,
                    cursorColor = AnchorSky,
                    focusedBorderColor = AnchorSky,
                    unfocusedBorderColor = NordDark2,
                ),
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp)
            )
            Spacer(Modifier.height(8.dp))

            val list = apps
            if (list == null) {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator(color = AnchorSky)
                }
            } else {
                val filtered = remember(list, query) {
                    if (query.isBlank()) list
                    else list.filter {
                        it.label.contains(query, ignoreCase = true) ||
                            it.pkg.contains(query, ignoreCase = true)
                    }
                }
                LazyColumn(modifier = Modifier.fillMaxSize()) {
                    items(filtered, key = { it.pkg }) { app ->
                        AppIgnoreRow(
                            app = app,
                            ignored = app.pkg in ignored,
                            onToggle = { viewModel.setAppIgnored(app.pkg, it) }
                        )
                        HorizontalDivider(thickness = 1.dp, color = NordDark2)
                    }
                }
            }
        }
    }
}

@Composable
private fun AppIgnoreRow(app: InstalledApp, ignored: Boolean, onToggle: (Boolean) -> Unit) {
    val context = LocalContext.current
    val icon by produceState<androidx.compose.ui.graphics.ImageBitmap?>(null, app.pkg) {
        value = withContext(Dispatchers.IO) {
            try {
                context.packageManager.getApplicationIcon(app.pkg)
                    .toBitmap(width = 96, height = 96)
                    .asImageBitmap()
            } catch (_: Exception) {
                null
            }
        }
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable { onToggle(!ignored) }
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        val bmp = icon
        if (bmp != null) {
            Image(bitmap = bmp, contentDescription = null, modifier = Modifier.size(34.dp))
        } else {
            Box(Modifier.size(34.dp))
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(app.label, color = NordLight2, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(app.pkg, color = NordMuted, fontSize = 11.sp, fontFamily = AnchorMono, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Spacer(Modifier.width(8.dp))
        AnchorCheckbox(checked = ignored, onCheckedChange = { onToggle(it) })
    }
}

// ─── Remote Input (Touchpad) ────────────────────────────────────────────

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RemoteInputScreen(viewModel: MainViewModel, onBack: () -> Unit = {}, onMenuClick: () -> Unit = {}) {
    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = { Text("Remote Input", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                    navigationIcon = {
                        IconButton(onClick = onMenuClick) {
                            Icon(painter = painterResource(R.drawable.ic_menu), contentDescription = "Menu", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    actions = {
                        IconButton(onClick = onBack) {
                            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", tint = NordLight1, modifier = Modifier.size(20.dp))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        val sens by viewModel.touchpadSensitivity.collectAsState()
        val hapticsEnabled by viewModel.hapticsEnabled.collectAsState()
        val haptics = rememberHaptics(hapticsEnabled)
        TouchpadSurface(
            inputPlugin = viewModel.inputPlugin,
            sensitivity = sens,
            onSensitivityChange = { viewModel.setTouchpadSensitivity(it) },
            haptics = haptics,
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                // Consume the Scaffold inset so TouchpadSurface's imePadding()
                // lifts the key bar flush onto the keyboard instead of stacking
                // on top of the (unconsumed) nav-bar inset.
                .consumeWindowInsets(padding)
        )
    }
}

// ─── Camera ─────────────────────────────────────────────────────────────

/**
 * CameraX handles all orientation, mirroring, and scaling internally via PreviewView.
 * No manual Matrix transform needed — this is how Signal does it.
 */
@Composable
fun CameraScreen(viewModel: MainViewModel, onBack: () -> Unit, onMenuClick: () -> Unit) {
    val isStreaming by viewModel.cameraPlugin.isStreaming.collectAsState()
    val cameraError by viewModel.cameraPlugin.cameraError.collectAsState()
    val isSwitching by viewModel.cameraPlugin.isSwitching.collectAsState()
    val fps by viewModel.cameraPlugin.fps.collectAsState()
    val streamFps by viewModel.cameraPlugin.streamFps.collectAsState()
    val streamBitrate by viewModel.cameraPlugin.streamBitrate.collectAsState()
    val userOverride by viewModel.cameraPlugin.userOverride.collectAsState()
    val connectionState by viewModel.connectionState.collectAsState()
    val isConnected = connectionState.status == ConnectionStatus.CONNECTED
    val ctx = LocalContext.current
    var cameraPermissionGranted by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(ctx, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
        )
    }
    val cameraPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted -> cameraPermissionGranted = granted }

    var settingsExpanded by remember { mutableStateOf(false) }

    DisposableEffect(Unit) {
        onDispose { viewModel.cameraPlugin.closePreview() }
    }

    Box(modifier = Modifier.fillMaxSize().background(NordDark0)) {

        // ── Full-bleed CameraX PreviewView ────────────────────────────
        if (cameraPermissionGranted) {
            AndroidView(
                factory = { fctx ->
                    androidx.camera.view.PreviewView(fctx).also { previewView ->
                        previewView.implementationMode = androidx.camera.view.PreviewView.ImplementationMode.COMPATIBLE
                        previewView.scaleType = androidx.camera.view.PreviewView.ScaleType.FILL_CENTER
                        viewModel.cameraPlugin.bindPreviewView(previewView, fctx)
                    }
                },
                update = { previewView ->
                    // Re-bind when camera facing changes
                    viewModel.cameraPlugin.bindPreviewView(previewView, ctx)
                },
                modifier = Modifier.fillMaxSize()
            )
        } else {
            Column(
                modifier = Modifier
                    .align(Alignment.Center)
                    .verticalScroll(rememberScrollState())
                    .padding(32.dp)
                    .widthIn(max = 420.dp),
                horizontalAlignment = Alignment.CenterHorizontally
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_camera),
                    contentDescription = null,
                    tint = NordMuted,
                    modifier = Modifier.size(40.dp)
                )
                Spacer(Modifier.height(16.dp))
                Text("Allow camera access", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(8.dp))
                Text(
                    "Anchor uses the camera only while you preview or stream it to a desktop you approve. " +
                        "Video is sent directly to that paired desktop and is not stored by Anchor.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = NordLight0
                )
                Spacer(Modifier.height(20.dp))
                AnchorPrimaryButton(onClick = { cameraPermissionLauncher.launch(Manifest.permission.CAMERA) }) {
                    Text("Continue", fontWeight = FontWeight.Normal)
                }
            }
        }

        // ── Back button (top-left) ────────────────────────────────────
        FilledIconButton(
            onClick = onBack,
            shape = RectangleShape,
            colors = IconButtonDefaults.filledIconButtonColors(
                containerColor = NordDark0.copy(alpha = 0.85f),
                contentColor = NordLight2
            ),
            modifier = Modifier
                .align(Alignment.TopStart)
                .padding(start = 16.dp, top = 48.dp)
                .size(42.dp)
                .border(1.dp, NordDark2, RectangleShape)
        ) {
            Icon(painter = painterResource(R.drawable.ic_arrow_back), contentDescription = "Back", modifier = Modifier.size(18.dp))
        }

        // ── Sliders (stream settings) top-right ───────────────────────
        FilledIconButton(
            onClick = { settingsExpanded = !settingsExpanded },
            shape = RectangleShape,
            colors = IconButtonDefaults.filledIconButtonColors(
                containerColor = NordDark0.copy(alpha = 0.85f),
                contentColor = if (userOverride) AnchorSky else NordLight2
            ),
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(end = 16.dp, top = 48.dp)
                .size(42.dp)
                .border(1.dp, if (userOverride) AnchorSky else NordDark2, RectangleShape)
        ) {
            Icon(painter = painterResource(R.drawable.ic_sliders), contentDescription = "Stream settings", modifier = Modifier.size(18.dp))
        }

        // ── Stream settings panel (slides down from top-right) ────────
        if (settingsExpanded) {
            Column(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(top = 98.dp, end = 16.dp, start = 16.dp)
                    .widthIn(max = 320.dp)
                    .background(NordDark0.copy(alpha = 0.94f), RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Text(
                    "Stream settings",
                    fontSize = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = NordLight2
                )

                // FPS selector
                Text("FPS: $streamFps", fontSize = 12.sp, fontFamily = AnchorMono, color = NordLight0)
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    listOf(15, 24, 30, 48, 60).forEach { f ->
                        val selected = streamFps == f
                        Box(
                            modifier = Modifier
                                .background(if (selected) NordDark2 else NordDark1, RectangleShape)
                                .border(1.dp, if (selected) AnchorSky else NordDark2, RectangleShape)
                                .clickable {
                                    viewModel.cameraPlugin.setStreamParamsFromUi(
                                        fps = f,
                                        bitrateBps = streamBitrate
                                    )
                                }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                            contentAlignment = Alignment.Center
                        ) {
                            Text("$f", fontSize = 12.sp, fontFamily = AnchorMono, color = if (selected) NordLight2 else NordLight0)
                        }
                    }
                }

                // Bitrate slider — 500 to 8000 kbps
                val kbps = streamBitrate / 1000
                Text("Bitrate: ${kbps} kbps", fontSize = 12.sp, fontFamily = AnchorMono, color = NordLight0)
                Slider(
                    value = kbps.toFloat(),
                    onValueChange = { v ->
                        viewModel.cameraPlugin.setStreamParamsFromUi(
                            fps = streamFps,
                            bitrateBps = (v.toInt().coerceIn(500, 8000)) * 1000
                        )
                    },
                    valueRange = 500f..8000f,
                    steps = 14, // ~500-kbps steps
                    colors = SliderDefaults.colors(
                        thumbColor = AnchorSky,
                        activeTrackColor = AnchorSky,
                        inactiveTrackColor = NordDark2
                    )
                )

                if (userOverride) {
                    AnchorQuietButton(
                        onClick = { viewModel.cameraPlugin.clearUserOverride() },
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Text("Use desktop defaults", fontSize = 12.sp, fontWeight = FontWeight.Normal)
                    }
                } else {
                    Text(
                        "Using desktop defaults",
                        fontSize = 11.5.sp,
                        color = NordMuted
                    )
                }
            }
        }

        // The controls would cover the button that allows the camera.
        if (!cameraPermissionGranted) return@Box

        // ── Bottom controls overlay ───────────────────────────────────
        Column(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .background(NordDark0.copy(alpha = 0.85f))
                .border(1.dp, NordDark2, RectangleShape)
                .navigationBarsPadding()
                .padding(horizontal = 24.dp, vertical = 20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(20.dp)
        ) {
            // Status row — sharp square indicator
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .background(when { cameraError != null -> AnchorRed; isStreaming && fps > 0 -> AnchorGreen; isConnected -> AnchorSky; else -> AnchorRed }, RectangleShape)
                )
                Text(
                    text = cameraError ?: when {
                        isStreaming && fps > 0 -> "$fps fps · streaming"
                        isStreaming -> "Waiting for camera frames…"
                        isConnected -> "Connected · camera idle"
                        else -> "Not connected"
                    },
                    fontSize = 12.5.sp,
                    fontFamily = if (isStreaming) AnchorMono else AnchorSans,
                    color = NordLight2
                )
            }

            // 3-col action row: [spacer] [stream button] [flip button]
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                // Left spacer — mirrors flip button size so stream button stays centred
                Spacer(Modifier.size(48.dp))

                // Main stream button — sharp square
                val streamEnabled = isConnected && !isSwitching
                FilledIconButton(
                    onClick = {
                        if (isStreaming) viewModel.cameraPlugin.stopStreaming()
                        else viewModel.cameraPlugin.startStreaming()
                    },
                    enabled = streamEnabled,
                    shape = RectangleShape,
                    colors = IconButtonDefaults.filledIconButtonColors(
                        containerColor = if (isStreaming) AnchorRed else AnchorGreen,
                        contentColor = NordDark0,
                        disabledContainerColor = NordDark2,
                        disabledContentColor = NordMuted
                    ),
                    modifier = Modifier
                        .size(64.dp)
                        .border(1.dp, if (isStreaming) AnchorRed else if (streamEnabled) AnchorGreen else NordDark2, RectangleShape)
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_camera),
                        contentDescription = if (isStreaming) "Stop streaming" else "Start streaming",
                        modifier = Modifier.size(26.dp)
                    )
                }

                // Flip button — sharp square
                FilledIconButton(
                    onClick = { viewModel.cameraPlugin.switchCamera() },
                    enabled = !isSwitching,
                    shape = RectangleShape,
                    colors = IconButtonDefaults.filledIconButtonColors(
                        containerColor = NordDark1.copy(alpha = 0.85f),
                        contentColor = NordLight2,
                        disabledContainerColor = NordDark1.copy(alpha = 0.5f),
                        disabledContentColor = NordMuted
                    ),
                    modifier = Modifier
                        .size(48.dp)
                        .border(1.dp, NordDark2, RectangleShape)
                ) {
                    if (isSwitching) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), color = NordLight2, strokeWidth = 1.5.dp)
                    } else {
                        Icon(painter = painterResource(R.drawable.ic_camera_flip), contentDescription = "Switch camera", modifier = Modifier.size(20.dp))
                    }
                }
            }
        }
    }
}

// ─── Utility (keep) ─────────────────────────────────────────────────────

@Composable
fun SettingsRow(label: String, value: String) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 3.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Text(label, style = MaterialTheme.typography.bodyMedium, color = NordMuted)
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            fontFamily = AnchorMono,
            color = NordLight2,
            textAlign = TextAlign.End,
            modifier = Modifier.weight(1f),
        )
    }
}

@Preview(name = "Main Connected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun MainConnectedPreview() {
    AnchorTheme(darkTheme = true) {
        Column(modifier = Modifier.fillMaxSize().background(NordDark0)) {
            AnchorTopBar(
                connectionState = ConnectionState(
                    status = ConnectionStatus.CONNECTED,
                    host = "studio-mac.local",
                    port = 5027
                ),
                onMenuClick = {},
                onDisconnect = {}
            )
            ConnectedMainPanel(
                isReceiving = true,
                fps = 60,
                latencyMs = 24,
                desktopBattery = null,
                streamStatus = "idle",
                streamError = null,
                availableDisplays = emptyList(),
                selectedDisplayIndex = 0,
                onSelectDisplay = {},
                onStart = {},
                onStop = {},
                onSideboat = {}
            )
        }
    }
}

@Preview(name = "Main Disconnected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun MainDisconnectedPreview() {
    AnchorTheme(darkTheme = true) {
        Column(modifier = Modifier.fillMaxSize().background(NordDark0)) {
            AnchorTopBar(
                connectionState = ConnectionState(
                    status = ConnectionStatus.DISCONNECTED,
                    error = "Desktop not reachable"
                ),
                onMenuClick = {}
            )
            DisconnectedMainPanel(
                connectionState = ConnectionState(
                    status = ConnectionStatus.DISCONNECTED,
                    error = "Desktop not reachable"
                ),
                canTakeOver = false,
                desktopIp = "192.168.1.42",
                devices = listOf(
                    com.anchor.data.DeviceListEntry(
                        deviceId = "abc123",
                        name = "matias-desktop",
                        ip = "192.168.1.42",
                        isPaired = true,
                        isOnline = true
                    ),
                    com.anchor.data.DeviceListEntry(
                        deviceId = "def456",
                        name = "living-room-pc",
                        ip = "192.168.42.10",
                        isPaired = false,
                        isOnline = true,
                        wired = true
                    )
                ),
                onDesktopIpChange = {},
                onConnect = {},
                onConnectToDevice = {},
                onPairNearby = {}
            )
        }
    }
}

@Preview(name = "Drawer", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 320, heightDp = 915)
@Composable
private fun DrawerPreview() {
    AnchorTheme(darkTheme = true) {
        ModalDrawerSheet(drawerContainerColor = NordDark0, drawerShape = RectangleShape) {
            DrawerContentLayout(
                deviceLabel = "Pixel Preview",
                isConnected = true,
                host = "desk.local",
                drawerOpen = true,
                onNavigate = {}
            )
        }
    }
}

@Preview(name = "Settings", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun SettingsCardPreview() {
    AnchorTheme(darkTheme = true) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(NordDark0)
                .padding(16.dp)
                .verticalScroll(rememberScrollState())
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .anchorPanel()
                    .padding(16.dp)
            ) {
                Text("Paired Desktops", style = MaterialTheme.typography.titleMedium, color = NordLight2)
                Spacer(Modifier.height(12.dp))
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf(
                        PairedDeviceDisplay(
                            deviceId = "desktop-alpha-001",
                            deviceName = "Office Mac",
                            fingerprint = "AA:BB:CC",
                            pairedAt = 0,
                            lastSeen = 0,
                            isOnline = true
                        ),
                        PairedDeviceDisplay(
                            deviceId = "desktop-beta-002",
                            deviceName = "Render Box",
                            fingerprint = "DD:EE:FF",
                            pairedAt = 0,
                            lastSeen = 0,
                            isOnline = false
                        )
                    ).forEach { device ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .background(NordDark0, RectangleShape)
                                .border(
                                    width = if (device.isOnline) 2.dp else 1.dp,
                                    color = if (device.isOnline) AnchorGreen else NordDark2,
                                    shape = RectangleShape
                                )
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween
                        ) {
                            Column(Modifier.weight(1f)) {
                                Text(device.deviceName, style = MaterialTheme.typography.bodyLarge, color = NordLight2)
                                Text(
                                    "ID: ${device.deviceId.take(8)}…",
                                    style = MaterialTheme.typography.bodySmall,
                                    fontFamily = AnchorMono,
                                    color = NordMuted
                                )
                            }
                            AnchorQuietButton(onClick = {}) { Text("Unpair", fontWeight = FontWeight.Normal) }
                        }
                    }
                }
            }
        }
    }
}

@Preview(name = "Notifications Connected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun NotificationsPreview() {
    AnchorTheme(darkTheme = true) {
        NotificationsScreenContent(
            isConnected = true,
            hasNotifPermission = true,
            onBack = {},
            onMenuClick = {},
            onSendTestNotification = {}
        )
    }
}

@Preview(name = "Notifications Disconnected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun NotificationsDisconnectedPreview() {
    AnchorTheme(darkTheme = true) {
        NotificationsScreenContent(
            isConnected = false,
            hasNotifPermission = true,
            onBack = {},
            onMenuClick = {},
            onSendTestNotification = {}
        )
    }
}

@Preview(name = "Sideboat Connected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun SideboatPreview() {
    AnchorTheme(darkTheme = true) {
        Column(modifier = Modifier.fillMaxSize().background(NordDark0)) {
            AnchorTopBar(
                connectionState = ConnectionState(
                    status = ConnectionStatus.CONNECTED,
                    host = "studio-mac.local",
                    port = 2025
                ),
                onMenuClick = {},
                onDisconnect = {}
            )

            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(12.dp)
                    .border(1.dp, NordDark2, RectangleShape)
                    .background(NordDark0, RectangleShape)
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color.Black)
                )

                Text(
                    "58 fps",
                    style = MaterialTheme.typography.labelSmall,
                    color = NordLight2,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(12.dp)
                        .background(NordDark0.copy(alpha = 0.8f), RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape)
                        .padding(horizontal = 6.dp, vertical = 2.dp)
                )

                Box(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(bottom = 12.dp)
                        .background(NordDark0.copy(alpha = 0.85f), RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape)
                        .padding(horizontal = 12.dp, vertical = 5.dp)
                ) {
                    Text("Double-tap for fullscreen", fontSize = 11.5.sp, color = NordLight0)
                }
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.SpaceAround
            ) {
                StatItem("58", "FPS", AnchorSky)
                StatItem("22ms", "Latency", AnchorGreen)
            }

            Spacer(Modifier.height(8.dp))
        }
    }
}

@Preview(name = "Sideboat Disconnected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun SideboatDisconnectedPreview() {
    AnchorTheme(darkTheme = true) {
        Column(modifier = Modifier.fillMaxSize().background(NordDark0)) {
            AnchorTopBar(
                connectionState = ConnectionState(
                    status = ConnectionStatus.DISCONNECTED,
                    host = "",
                    port = 0
                ),
                onMenuClick = {},
                onDisconnect = {}
            )

            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .padding(32.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(
                    "Connect to a desktop to view stream.",
                    color = NordMuted,
                    fontSize = 13.sp
                )
            }
        }
    }
}

@Preview(name = "Sideboat Fullscreen", showBackground = true, backgroundColor = 0xFF000000, widthDp = 412, heightDp = 915)
@Composable
private fun SideboatFullscreenPreview() {
    AnchorTheme(darkTheme = true) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black)
        ) {
            Text(
                "58 fps",
                style = MaterialTheme.typography.labelSmall,
                color = NordLight2,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(16.dp)
                    .background(NordDark0.copy(alpha = 0.8f), RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
                    .padding(horizontal = 6.dp, vertical = 2.dp)
            )

            Box(
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .padding(16.dp)
                    .size(38.dp)
                    .background(NordDark0.copy(alpha = 0.85f), RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_close),
                    contentDescription = "Exit fullscreen",
                    tint = NordLight2,
                    modifier = Modifier.size(18.dp)
                )
            }
        }
    }
}
