package com.anchor

import androidx.compose.ui.graphics.toArgb

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat

private const val TAG = "anchor"
private const val CHANNEL_ID = "anchor_connection"
private const val NOTIFICATION_ID = 1

/**
 * Foreground service that keeps the app alive while connected to the desktop.
 *
 * Without this, Samsung's FreecessHandler (and stock Android's app standby)
 * will freeze/kill the app when it goes to the background, dropping the
 * TLS socket connection.
 *
 * Started when the device connects, stopped when it disconnects.
 */
class AnchorConnectionService : Service() {

    private var currentHost: String = "desktop"
    private var micFgsActive: Boolean = false

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP_MIC -> (application as AnchorApplication).audioPlugin.stopMicStreaming()
            ACTION_START -> {
                currentHost = intent.getStringExtra(EXTRA_HOST) ?: "desktop"
                micFgsActive = false
                promoteForeground()
            }
            ACTION_ENABLE_MIC_FGS -> {
                micFgsActive = true
                promoteForeground()
            }
            ACTION_DISABLE_MIC_FGS -> {
                micFgsActive = false
                promoteForeground()
            }
            ACTION_STOP -> {
                micFgsActive = false
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                Log.i(TAG, "Foreground service stopped")
            }
        }
        return START_REDELIVER_INTENT
    }

    private fun promoteForeground() {
        val notification = buildNotification(currentHost, micFgsActive)
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val hasMicPerm = checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
                val fgsType = if (micFgsActive && hasMicPerm) {
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE or
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
                } else {
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                }
                startForeground(NOTIFICATION_ID, notification, fgsType)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            Log.i(TAG, "Foreground service updated (host=$currentHost, micFgs=$micFgsActive)")
        } catch (e: Exception) {
            Log.e(TAG, "Failed to start/update foreground service: ${e.message}")
            if (!micFgsActive) stopSelf()
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onTaskRemoved(rootIntent: Intent?) {
        // User swiped app from recents — keep the service alive.
        // The notification stays, tapping it re-opens the activity.
        Log.i(TAG, "App swiped from recents — foreground service staying alive")
        super.onTaskRemoved(rootIntent)
    }

    private fun createNotificationChannel() {
        val channel = NotificationChannel(
            CHANNEL_ID,
            "Anchor Connection",
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = "Keeps the connection to your desktop alive"
            setShowBadge(false)
        }
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(host: String, micActive: Boolean = false): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP
            if (micActive) putExtra("open_screen", "audio")
        }
        val pendingIntent = PendingIntent.getActivity(
            this, 0, openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val subtitle = if (micActive) {
            "Connected to $host · Microphone active"
        } else {
            "Connected to $host"
        }

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_anchor)
            .setColor(com.anchor.ui.theme.ActiveAnchorPalette.accent.toArgb())
            .setContentTitle("Anchor")
            .setContentText(subtitle)
            .setOngoing(true)
            .setSilent(true)
            .setContentIntent(pendingIntent)
            .apply {
                if (micActive) {
                    val stop = Intent(this@AnchorConnectionService, AnchorConnectionService::class.java)
                        .setAction(ACTION_STOP_MIC)
                    addAction(0, "Stop mic", PendingIntent.getService(
                        this@AnchorConnectionService, 1, stop, PendingIntent.FLAG_IMMUTABLE
                    ))
                }
            }
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    companion object {
        private const val ACTION_STOP_MIC = "com.anchor.STOP_MIC"
        const val ACTION_START = "com.anchor.START_FOREGROUND"
        const val ACTION_STOP = "com.anchor.STOP_FOREGROUND"
        const val ACTION_ENABLE_MIC_FGS = "com.anchor.ENABLE_MIC_FGS"
        const val ACTION_DISABLE_MIC_FGS = "com.anchor.DISABLE_MIC_FGS"
        const val EXTRA_HOST = "host"

        fun start(context: android.content.Context, host: String) {
            val intent = Intent(context, AnchorConnectionService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_HOST, host)
            }
            context.startForegroundService(intent)
        }

        fun enableMicForeground(context: android.content.Context) {
            val intent = Intent(context, AnchorConnectionService::class.java).apply {
                action = ACTION_ENABLE_MIC_FGS
            }
            runCatching { context.startService(intent) }
        }

        fun disableMicForeground(context: android.content.Context) {
            val intent = Intent(context, AnchorConnectionService::class.java).apply {
                action = ACTION_DISABLE_MIC_FGS
            }
            runCatching { context.startService(intent) }
        }

        fun stop(context: android.content.Context) {
            val intent = Intent(context, AnchorConnectionService::class.java).apply {
                action = ACTION_STOP
            }
            context.startService(intent)
        }
    }
}
