package com.anchor.ui

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.anchor.R
import com.anchor.plugin.AudioPlugin
import com.anchor.ui.theme.*

// A desktop request may arrive on any screen or while the phone is locked.
@Composable
fun MicrophonePermission(audio: AudioPlugin) {
    val request by audio.micPermissionRequest.collectAsState()
    val state by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    var launched by rememberSaveable { mutableStateOf<Long?>(null) }
    var denied by rememberSaveable { mutableStateOf(false) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        launched?.let { id ->
            if (audio.micPermissionRequest.value == id) {
                audio.finishMicPermission(id, granted)
                denied = !granted
            }
        }
        launched = null
    }
    LaunchedEffect(request, state, launched) {
        if (request != null && launched == null && state == Lifecycle.State.RESUMED) {
            launched = request
            launcher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    if (denied) {
        val context = LocalContext.current
        AlertDialog(
            onDismissRequest = { denied = false },
            title = { Text("Microphone is off") },
            text = { Text("To use this phone as a microphone, allow microphone access in Anchor’s app permissions, then start the mic again.") },
            confirmButton = {
                AnchorTextButton(onClick = {
                    denied = false
                    context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}")))
                }) { Text("App settings") }
            },
            dismissButton = { AnchorTextButton(onClick = { denied = false }) { Text("Close") } },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun AudioScreen(audio: AudioPlugin, connected: Boolean, onMenuClick: () -> Unit, onBack: () -> Unit) {
    val playing by audio.isDesktopAudioPlaying.collectAsState()
    val receiving by audio.playbackStarting.collectAsState()
    val recording by audio.isMicStreaming.collectAsState()
    val muted by audio.isMicMuted.collectAsState()
    val permission by audio.micPermissionRequest.collectAsState()
    val starting by audio.micStarting.collectAsState()
    val error by audio.lastError.collectAsState()
    Scaffold(
        containerColor = NordDark0,
        topBar = {
            TopAppBar(
                title = { Text("Audio", color = NordLight2, fontSize = 16.sp, fontWeight = FontWeight.SemiBold) },
                navigationIcon = {
                    IconButton(onClick = onMenuClick) {
                        Icon(painterResource(R.drawable.ic_menu), "Menu", Modifier.size(20.dp), NordLight1)
                    }
                },
                actions = {
                    IconButton(onClick = onBack) {
                        Icon(painterResource(R.drawable.ic_arrow_back), "Back", Modifier.size(20.dp), NordLight1)
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0),
            )
        },
    ) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (!connected) Text("Connect to a desktop to use audio.", color = NordLight1)
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                FlowRow(
                    maxItemsInEachRow = if (maxWidth >= 560.dp) 2 else 1,
                    horizontalArrangement = Arrangement.spacedBy(16.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    AudioControl(
                        modifier = Modifier.weight(1f),
                        title = "Desktop audio",
                        detail = if (playing) "Playing on this phone" else "Listen to your desktop on this phone.",
                        active = playing, pending = receiving, connected = connected,
                        startLabel = "Stream to phone", stopLabel = "Stop audio",
                        onStart = { audio.requestDesktopPlayback(true) },
                        onStop = { audio.requestDesktopPlayback(false) },
                    )
                    AudioControl(
                        modifier = Modifier.weight(1f),
                        title = "Phone microphone",
                        detail = when {
                            recording && muted -> "Microphone active · Muted on desktop"
                            recording -> "Sending microphone audio to desktop"
                            else -> "Use this phone as your desktop microphone."
                        },
                        active = recording, pending = starting || permission != null, connected = connected,
                        startLabel = "Use as mic", stopLabel = "Stop mic",
                        onStart = { audio.startMicStreaming() },
                        onStop = { audio.stopMicStreaming() },
                    )
                }
            }
            error?.let { Text(it, color = AnchorRed) }
        }
    }
}

@Composable
private fun AudioControl(
    modifier: Modifier,
    title: String, detail: String, active: Boolean, pending: Boolean, connected: Boolean,
    startLabel: String, stopLabel: String, onStart: () -> Unit, onStop: () -> Unit,
) {
    Surface(modifier = modifier, color = NordDark1, shape = MaterialTheme.shapes.medium) {
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(title, color = NordLight2, fontWeight = FontWeight.SemiBold)
            Text(if (pending) "Starting…" else detail, color = if (active) AnchorGreen else NordLight1, fontSize = 14.sp)
            if (active || pending) {
                AnchorDangerButton(onClick = onStop, modifier = Modifier.fillMaxWidth()) {
                    Text(if (active) stopLabel else "Cancel")
                }
            } else {
                AnchorPrimaryButton(onClick = onStart, enabled = connected, modifier = Modifier.fillMaxWidth()) {
                    Text(startLabel)
                }
            }
        }
    }
}
