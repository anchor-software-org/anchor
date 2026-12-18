package com.anchor.plugin

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.Ringtone
import android.media.RingtoneManager
import android.util.Log
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.anchor.R
import com.anchor.core.Plugin
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.anchor.sdk.DeviceProtocol

private const val TAG = "anchor-find-phone"

/**
 * Handles Find My Phone / Remote Ring (`DeviceRing` over `org.anchor.device@1`).
 *
 * Plays the default alarm ringtone using [AudioAttributes.USAGE_ALARM] (so it
 * rings even when the phone is in silent/vibrate mode), posts a high-priority
 * notification with a "Found It / Stop Ringing" action, and auto-stops after
 * [AUTO_STOP_MS] ms. Stopping from the notification or on timeout sends
 * `DeviceRing(active = false)` back to the desktop so desktop UI stays in sync.
 */
class FindPhonePlugin(
    private val controller: AlarmController,
    private val onSendRingState: (active: Boolean, reason: String) -> Unit,
    private val autoStopMs: Long = AUTO_STOP_MS,
) : Plugin {

    constructor(
        context: Context,
        onSendRingState: (active: Boolean, reason: String) -> Unit,
    ) : this(
        controller = AndroidAlarmController(context.applicationContext),
        onSendRingState = onSendRingState,
    )

    interface AlarmController {
        fun registerStopListener(onStop: () -> Unit)
        fun unregisterStopListener()
        fun startAlarm(reason: String)
        fun stopAlarm()
    }

    override val pluginId: String = "find_phone"

    private var scope: CoroutineScope? = null
    private var autoStopJob: Job? = null

    @Volatile
    var isRinging: Boolean = false
        private set

    override fun start(scope: CoroutineScope) {
        this.scope = scope
        controller.registerStopListener {
            onUserStoppedRing()
        }
    }

    fun handleDeviceRing(ring: DeviceProtocol.Ring) {
        if (ring.active) {
            startRinging(ring.reason)
        } else {
            stopRinging(notifyDesktop = false, reason = "")
        }
    }

    fun onUserStoppedRing() {
        if (!isRinging) return
        stopRinging(notifyDesktop = true, reason = "found")
    }

    fun onTransportStopped() {
        if (isRinging) {
            stopRinging(notifyDesktop = false, reason = "")
        }
    }

    @Synchronized
    private fun startRinging(reason: String) {
        autoStopJob?.cancel()
        autoStopJob = null
        isRinging = true
        controller.startAlarm(reason.ifBlank { "Find My Phone" })

        val currentScope = scope
        if (currentScope != null && autoStopMs > 0L) {
            autoStopJob = currentScope.launch {
                delay(autoStopMs)
                if (isRinging) {
                    stopRinging(notifyDesktop = true, reason = "timeout")
                }
            }
        }
    }

    @Synchronized
    private fun stopRinging(notifyDesktop: Boolean, reason: String) {
        autoStopJob?.cancel()
        autoStopJob = null
        val wasRinging = isRinging
        isRinging = false
        controller.stopAlarm()
        if (notifyDesktop && wasRinging) {
            onSendRingState(false, reason)
        }
    }

    override fun stop() {
        stopRinging(notifyDesktop = false, reason = "")
        controller.unregisterStopListener()
        scope = null
    }

    companion object {
        const val AUTO_STOP_MS = 30_000L
        const val CHANNEL_ID = "anchor_find_phone"
        const val CHANNEL_NAME = "Find My Phone"
        const val NOTIFICATION_ID = 5027_42
        const val ACTION_STOP_RING = "com.anchor.action.STOP_FIND_PHONE_RING"
    }
}

internal class AndroidAlarmController(
    private val context: Context,
) : FindPhonePlugin.AlarmController {

    private var activeRingtone: Ringtone? = null
    private var stopReceiver: BroadcastReceiver? = null

    init {
        createNotificationChannel()
    }

    override fun registerStopListener(onStop: () -> Unit) {
        unregisterStopListener()
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                if (intent?.action == FindPhonePlugin.ACTION_STOP_RING) {
                    onStop()
                }
            }
        }
        stopReceiver = receiver
        ContextCompat.registerReceiver(
            context,
            receiver,
            IntentFilter(FindPhonePlugin.ACTION_STOP_RING),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
    }

    override fun unregisterStopListener() {
        val receiver = stopReceiver ?: return
        stopReceiver = null
        runCatching { context.unregisterReceiver(receiver) }
    }

    override fun startAlarm(reason: String) {
        stopRingtoneOnly()
        runCatching {
            val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM)
                ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
            if (uri != null) {
                val ringtone = RingtoneManager.getRingtone(context, uri)
                if (ringtone != null) {
                    ringtone.audioAttributes = AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_ALARM)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                    ringtone.isLooping = true
                    ringtone.play()
                    activeRingtone = ringtone
                }
            }
        }.onFailure { error ->
            Log.w(TAG, "Failed to play Find My Phone alarm: ${error.message}")
        }
        postNotification(reason)
    }

    override fun stopAlarm() {
        stopRingtoneOnly()
        runCatching {
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            nm.cancel(FindPhonePlugin.NOTIFICATION_ID)
        }
    }

    private fun stopRingtoneOnly() {
        activeRingtone?.let { ringtone ->
            runCatching {
                if (ringtone.isPlaying) {
                    ringtone.stop()
                }
            }
        }
        activeRingtone = null
    }

    private fun postNotification(reason: String) {
        runCatching {
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            val stopIntent = Intent(FindPhonePlugin.ACTION_STOP_RING).setPackage(context.packageName)
            val stopPendingIntent = PendingIntent.getBroadcast(
                context,
                FindPhonePlugin.NOTIFICATION_ID,
                stopIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val notification = NotificationCompat.Builder(context, FindPhonePlugin.CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_anchor)
                .setColor(com.anchor.ui.theme.ActiveAnchorPalette.accent.toArgb())
                .setContentTitle("Find My Phone")
                .setContentText(reason)
                .setCategory(NotificationCompat.CATEGORY_ALARM)
                .setPriority(NotificationCompat.PRIORITY_MAX)
                .setOngoing(true)
                .setAutoCancel(true)
                .setContentIntent(stopPendingIntent)
                .addAction(
                    R.drawable.ic_anchor,
                    "Found It / Stop Ringing",
                    stopPendingIntent,
                )
                .build()
            nm.notify(FindPhonePlugin.NOTIFICATION_ID, notification)
        }.onFailure { error ->
            Log.w(TAG, "Failed to post Find My Phone notification: ${error.message}")
        }
    }

    private fun createNotificationChannel() {
        runCatching {
            val channel = NotificationChannel(
                FindPhonePlugin.CHANNEL_ID,
                FindPhonePlugin.CHANNEL_NAME,
                NotificationManager.IMPORTANCE_HIGH,
            ).apply {
                description = "High-priority alerts when ringing your phone from desktop"
                setSound(null, null) // Audio is played directly via USAGE_ALARM RingtoneManager
            }
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            nm.createNotificationChannel(channel)
        }
    }
}
