package com.anchor.plugin

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import com.anchor.MainActivity
import com.anchor.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.ScreenProtocol
import org.anchor.sdk.ScreenProtocol.StartOutcome

private const val TAG = "anchor"
private const val CHANNEL_ID = "anchor_stream"
private const val NOTIFICATION_ID = 5027
/** How long opening the app may take. Android blocks it silently from the background. */
private const val OPEN_MS = 5_000L
/** How long a running stream may take to show again after its screen was opened. */
private const val RESUME_MS = 3_000L
private const val PICTURE_MS = 30_000L
private const val TAP_MS = 120_000L

/** Opens the stream screen, or asks the user to. */
interface StreamScreenOpener {
    /** Does nothing if Android doesn't allow it now. */
    fun open()
    /** Shows a notification that opens it when tapped. Returns whether it may. */
    fun askToOpen(): Boolean
    fun stopAsking()
}

/**
 * Starts a stream when the connected PC asks, as if the user had opened the stream screen and
 * tapped Start. Each request is answered with how it went. [VideoPlugin] still owns the stream.
 *
 * [scope] must run one thing at a time and in order, as the main thread does.
 */
class StreamRequests(
    private val video: VideoPlugin,
    private val scope: CoroutineScope,
    private val screen: StreamScreenOpener,
    private val openMs: Long = OPEN_MS,
    private val pictureMs: Long = PICTURE_MS,
) {
    private var send: (suspend (String, ByteArray) -> Unit)? = null
    private val starts = mutableSetOf<Job>()
    private var tap: Job? = null
    private val opened = MutableStateFlow(0)

    fun attachSdkSession(send: suspend (typeUrl: String, payload: ByteArray) -> Unit) {
        scope.launch { this@StreamRequests.send = send }
    }

    fun onTransportStopped() {
        scope.launch {
            cancelStarts()
            send = null
        }
    }

    fun handleSdkRecord(event: AnchorSessionEvent.CapabilityRecord) {
        when (event.typeUrl) {
            ScreenProtocol.START_REQUEST_TYPE_URL -> {
                val id = ScreenProtocol.decodeStartRequest(event.payload)
                scope.launch {
                    val job = coroutineContext.job
                    starts += job
                    try {
                        start(id)
                    } finally {
                        starts -= job
                    }
                }
            }
            ScreenProtocol.STOP_TYPE_URL -> scope.launch {
                cancelStarts()
                video.onStoppedByDesktop()
            }
        }
    }

    /** The stream screen was opened, by [StreamScreenOpener.open] or by a tap on the notification. */
    fun onScreenOpened() {
        opened.value++
    }

    private fun cancelStarts() {
        starts.toList().forEach { it.cancel() }
        tap?.cancel()
        screen.stopAsking()
    }

    private suspend fun start(id: Long) {
        suspend fun answer(outcome: StartOutcome, detail: String = "") {
            Log.i(TAG, "The PC asked for a stream: $outcome $detail")
            val send = send ?: return
            withContext(Dispatchers.IO) {
                runCatching {
                    send(ScreenProtocol.START_REPLY_TYPE_URL, ScreenProtocol.encodeStartReply(id, outcome, detail))
                }
            }
        }

        answer(StartOutcome.RECEIVED)
        if (!video.hasSurface.value) {
            val openedBefore = opened.value
            screen.open()
            if (withTimeoutOrNull(openMs) { video.hasSurface.first { it } } == null) {
                if (screen.askToOpen()) {
                    startWhenTapped(openedBefore)
                    answer(StartOutcome.NEEDS_TAP)
                } else {
                    answer(StartOutcome.BLOCKED)
                }
                return
            }
        }

        if (video.streamStatus.value == "stopping") {
            withTimeoutOrNull(RESUME_MS) { video.streamStatus.first { it != "stopping" } }
        }
        val wasStreaming = video.streamStatus.value == "streaming"
        val resumed = wasStreaming && withTimeoutOrNull(RESUME_MS) { video.showsPicture.first { it } } != null
        if (!resumed && video.streamStatus.value != "starting") video.startStreaming()
        val outcome = withTimeoutOrNull(pictureMs) {
            combine(video.streamStatus, video.showsPicture) { status, showsPicture ->
                when (status) {
                    "streaming" -> StartOutcome.PLAYING.takeIf { showsPicture }
                    "stopping" -> StartOutcome.STOPPED
                    "error" -> StartOutcome.FAILED
                    else -> null
                }
            }.first { it != null }
        } ?: StartOutcome.NO_PICTURE
        val error = video.streamError.value.orEmpty()
        // The PC may still be about to start.
        if (!wasStreaming && (outcome == StartOutcome.NO_PICTURE || outcome == StartOutcome.FAILED)) {
            video.stopStreaming()
        }
        answer(outcome, if (outcome == StartOutcome.FAILED) error else "")
    }

    private fun startWhenTapped(openedBefore: Int) {
        tap?.cancel()
        tap = scope.launch {
            val tapped = withTimeoutOrNull(TAP_MS) {
                opened.first { it != openedBefore }
                video.hasSurface.first { it }
            }
            screen.stopAsking()
            if (tapped != null && video.streamStatus.value !in setOf("starting", "streaming")) {
                video.startStreaming()
            }
        }
    }
}

class AndroidStreamScreenOpener(private val context: Context) : StreamScreenOpener {
    private val manager = context.getSystemService(NotificationManager::class.java)

    private val intent get() = Intent(context, MainActivity::class.java)
        .putExtra("open_screen", "stream")
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)

    override fun open() {
        runCatching { context.startActivity(intent) }
            .onFailure { Log.w(TAG, "Could not open the stream screen: ${it.message}") }
    }

    override fun askToOpen(): Boolean {
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL_ID, "Stream requests", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "When your desktop wants to show its screen here"
            },
        )
        val allowed = manager.areNotificationsEnabled() &&
            manager.getNotificationChannel(CHANNEL_ID).importance != NotificationManager.IMPORTANCE_NONE
        if (!allowed) return false
        val open = PendingIntent.getActivity(
            context,
            // Other notifications open the same activity, and use the lower numbers.
            NOTIFICATION_ID,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        manager.notify(
            NOTIFICATION_ID,
            NotificationCompat.Builder(context, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_anchor)
                .setColor(com.anchor.ui.theme.ActiveAnchorPalette.accent.toArgb())
                .setContentTitle("Show your desktop here")
                .setContentText("Tap to start the stream.")
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setContentIntent(open)
                .setAutoCancel(true)
                .setTimeoutAfter(TAP_MS)
                .build(),
        )
        return true
    }

    override fun stopAsking() = manager.cancel(NOTIFICATION_ID)
}
