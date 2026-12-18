package com.anchor.plugin

import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.BitmapDrawable
import android.os.Bundle
import android.provider.Settings
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import android.util.Log
import org.anchor.sdk.NotificationsProtocol
import java.io.ByteArrayOutputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

private const val TAG = "anchor"
private const val DEDUP_WINDOW_MS = 5_000L
private const val MAX_CACHED_NOTIFICATIONS = 128
private const val MAX_ACTIONS_PER_NOTIFICATION = 8
private const val MAX_REPLY_TEXT_BYTES = 4096

/**
 * System-level notification listener. Requires user to grant access in
 * Settings -> Notifications -> Notification access -> Anchor.
 *
 * Caches active notification PendingIntents & RemoteInputs (bounded to 128 entries)
 * keyed by `StatusBarNotification.key` so the desktop can invoke action buttons,
 * send inline replies, or dismiss notifications remotely.
 */
class AnchorNotificationListener : NotificationListenerService() {

    data class CachedAction(
        val id: String,
        val label: String,
        val pendingIntent: PendingIntent,
        val remoteInput: RemoteInput? = null,
        val replyPlaceholder: String = "",
    )

    data class CachedNotification(
        val key: String,
        val cachedAtMs: Long,
        val actions: List<CachedAction>,
    )

    data class PostedNotificationPayload(
        val key: String,
        val packageName: String,
        val appName: String,
        val title: String,
        val body: String,
        val iconBase64: String?,
        val actions: List<NotificationsProtocol.Action>,
        val dismissible: Boolean,
    )

    data class ActionOutcome(val ok: Boolean, val error: String = "")

    companion object {
        /** Static callback set by NotificationPlugin when it starts. */
        var onNotificationPostedCallback: ((PostedNotificationPayload) -> Unit)? = null

        /** Static callback invoked when a notification is removed on Android. */
        var onNotificationDismissedCallback: ((String) -> Unit)? = null

        @Volatile
        private var activeInstance: AnchorNotificationListener? = null

        private val cachedNotifications = ConcurrentHashMap<String, CachedNotification>()

        private fun putCachedNotification(entry: CachedNotification) {
            if (!cachedNotifications.containsKey(entry.key) &&
                cachedNotifications.size >= MAX_CACHED_NOTIFICATIONS
            ) {
                val oldestKey = cachedNotifications.entries
                    .minByOrNull { it.value.cachedAtMs }
                    ?.key
                if (oldestKey != null) {
                    cachedNotifications.remove(oldestKey)
                }
            }
            cachedNotifications[entry.key] = entry
        }

        /** Invoke a cached notification action button by `sbn.key` and `actionId`. */
        fun invokeAction(notificationKey: String, actionId: String): ActionOutcome {
            val cached = cachedNotifications[notificationKey]
                ?: return ActionOutcome(false, "expired")
            val action = cached.actions.firstOrNull { it.id == actionId }
                ?: return ActionOutcome(false, "action not found")
            return try {
                action.pendingIntent.send()
                Log.i(TAG, "Invoked notification action '${action.label}' for $notificationKey")
                ActionOutcome(true)
            } catch (_: PendingIntent.CanceledException) {
                cachedNotifications.remove(notificationKey)
                ActionOutcome(false, "expired")
            } catch (e: Exception) {
                Log.w(TAG, "Failed to invoke notification action '$actionId': ${e.message}")
                ActionOutcome(false, e.message ?: "action failed")
            }
        }

        /** Send an inline reply via Android `RemoteInput` for a cached notification. */
        fun sendInlineReply(
            notificationKey: String,
            actionId: String,
            replyText: String,
        ): ActionOutcome {
            if (replyText.isBlank()) {
                return ActionOutcome(false, "reply text is empty")
            }
            if (replyText.toByteArray(Charsets.UTF_8).size > MAX_REPLY_TEXT_BYTES) {
                return ActionOutcome(false, "reply text exceeds 4096 bytes")
            }
            val cached = cachedNotifications[notificationKey]
                ?: return ActionOutcome(false, "expired")
            val action = cached.actions.firstOrNull { it.id == actionId }
                ?: return ActionOutcome(false, "action not found")
            val remoteInput = action.remoteInput
                ?: return ActionOutcome(false, "action does not support reply")
            val ctx = activeInstance?.applicationContext
                ?: return ActionOutcome(false, "listener disconnected")

            return try {
                val fillIn = Intent()
                val results = Bundle().apply {
                    putCharSequence(remoteInput.resultKey, replyText)
                }
                RemoteInput.addResultsToIntent(arrayOf(remoteInput), fillIn, results)
                action.pendingIntent.send(ctx, 0, fillIn)
                Log.i(TAG, "Sent inline reply via '${action.label}' for $notificationKey")
                ActionOutcome(true)
            } catch (_: PendingIntent.CanceledException) {
                cachedNotifications.remove(notificationKey)
                ActionOutcome(false, "expired")
            } catch (e: Exception) {
                Log.w(TAG, "Failed to send inline reply '$actionId': ${e.message}")
                ActionOutcome(false, e.message ?: "reply failed")
            }
        }

        /** Dismiss a notification on Android by `sbn.key`. */
        fun dismissNotification(notificationKey: String): Boolean {
            cachedNotifications.remove(notificationKey)
            val svc = activeInstance ?: return false
            return runCatching {
                svc.cancelNotification(notificationKey)
                true
            }.getOrDefault(false)
        }

        /**
         * Invoke an active call notification's Answer or Hang-up / Decline PendingIntent.
         * Covers VoIP apps (WhatsApp, Discord, Signal, Meet, Messenger) that Android's
         * `TelecomManager.endCall()` cannot terminate directly.
         */
        fun invokeCallNotificationAction(answer: Boolean): Boolean {
            val svc = activeInstance ?: return false
            val keywords = if (answer) {
                listOf("answer", "accept", "join", "pick up")
            } else {
                listOf("hang up", "hangup", "end call", "end", "decline", "reject", "leave", "disconnect")
            }
            val list = runCatching { svc.activeNotifications }.getOrNull() ?: return false
            for (sbn in list) {
                val notif = sbn.notification ?: continue
                val isCall = notif.category == Notification.CATEGORY_CALL || sbn.isOngoing
                if (!isCall) continue
                val actions = notif.actions ?: continue
                for (act in actions) {
                    val label = act.title?.toString()?.trim()?.lowercase() ?: continue
                    if (keywords.any { kw -> label == kw || label.contains(kw) }) {
                        val ok = runCatching {
                            act.actionIntent?.send()
                            true
                        }.getOrDefault(false)
                        if (ok) {
                            Log.i(TAG, "Invoked call notification action '${act.title}' for ${sbn.packageName}")
                            return true
                        }
                    }
                }
            }
            return false
        }

        fun isNotificationAccessEnabled(context: Context): Boolean {
            val flat = Settings.Secure.getString(
                context.contentResolver,
                "enabled_notification_listeners"
            ) ?: return false
            val expected = ComponentName(context, AnchorNotificationListener::class.java).flattenToString()
            return flat.split(':').any { it == expected }
        }
    }

    // Dedup: sbn.key -> (title, body, sentAt)
    private val lastSent = mutableMapOf<String, Triple<String, String, Long>>()
    private val iconExecutor = Executors.newSingleThreadExecutor()

    override fun onCreate() {
        super.onCreate()
        Log.i(
            TAG,
            "Foghorn listener created; accessEnabled=${isNotificationAccessEnabled(applicationContext)} callbackSet=${onNotificationPostedCallback != null}"
        )
    }

    override fun onListenerConnected() {
        super.onListenerConnected()
        activeInstance = this
        Log.i(
            TAG,
            "Foghorn listener connected; accessEnabled=${isNotificationAccessEnabled(applicationContext)} callbackSet=${onNotificationPostedCallback != null}"
        )
    }

    override fun onListenerDisconnected() {
        Log.w(
            TAG,
            "Foghorn listener disconnected; accessEnabled=${isNotificationAccessEnabled(applicationContext)} callbackSet=${onNotificationPostedCallback != null}"
        )
        if (activeInstance === this) {
            activeInstance = null
        }
        cachedNotifications.clear()
        super.onListenerDisconnected()
    }

    override fun onDestroy() {
        Log.w(
            TAG,
            "Foghorn listener destroyed; accessEnabled=${isNotificationAccessEnabled(applicationContext)} callbackSet=${onNotificationPostedCallback != null}"
        )
        if (activeInstance === this) {
            activeInstance = null
        }
        cachedNotifications.clear()
        iconExecutor.shutdownNow()
        super.onDestroy()
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        val key = sbn?.key ?: return
        cachedNotifications.remove(key)
        lastSent.remove(key)
        onNotificationDismissedCallback?.invoke(key)
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        if (sbn == null) return

        Log.d(
            TAG,
            "Foghorn listener event pkg=${sbn.packageName} id=${sbn.id} tag=${sbn.tag ?: ""} callbackSet=${onNotificationPostedCallback != null}"
        )

        // Skip notifications posted by foghorn itself (desktop → phone) to prevent loops.
        val notification = sbn.notification ?: return
        if (sbn.packageName == applicationContext.packageName &&
            android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O &&
            (notification.channelId == "anchor_desktop_notifications" ||
             notification.channelId == "anchor_media")) {
            Log.d(TAG, "Foghorn: skipping Anchor self-notification (channel=${notification.channelId})")
            return
        }
        val extras = notification.extras ?: return

        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() ?: ""
        val body = extras.getCharSequence(Notification.EXTRA_TEXT)?.toString() ?: ""

        // Skip empty notifications
        if (title.isEmpty() && body.isEmpty()) {
            Log.d(TAG, "Foghorn: skipping empty notification from ${sbn.packageName}")
            return
        }

        val key = sbn.key
        val now = System.currentTimeMillis()
        val last = lastSent[key]
        if (last != null && last.first == title && last.second == body && now - last.third < DEDUP_WINDOW_MS) {
            Log.d(TAG, "Foghorn: deduped notification from ${sbn.packageName}: $title")
            return
        }
        lastSent[key] = Triple(title, body, now)

        // Extract actions & RemoteInput for inline reply.
        val cachedActions = mutableListOf<CachedAction>()
        val protocolActions = mutableListOf<NotificationsProtocol.Action>()
        notification.actions?.take(MAX_ACTIONS_PER_NOTIFICATION)?.forEachIndexed { idx, act ->
            val pendingIntent = act.actionIntent ?: return@forEachIndexed
            val label = act.title?.toString()?.trim().orEmpty()
            if (label.isEmpty()) return@forEachIndexed
            val remoteInput = act.remoteInputs?.firstOrNull()
            val placeholder = remoteInput?.label?.toString()?.trim().orEmpty()
            val actionId = "act-$idx"
            cachedActions.add(
                CachedAction(
                    id = actionId,
                    label = label,
                    pendingIntent = pendingIntent,
                    remoteInput = remoteInput,
                    replyPlaceholder = placeholder,
                ),
            )
            protocolActions.add(
                NotificationsProtocol.Action(
                    id = actionId,
                    label = label,
                    supportsReply = remoteInput != null,
                    replyPlaceholder = placeholder,
                ),
            )
        }
        putCachedNotification(
            CachedNotification(
                key = key,
                cachedAtMs = now,
                actions = cachedActions,
            ),
        )

        val dismissible = !sbn.isOngoing && (notification.flags and Notification.FLAG_NO_CLEAR) == 0

        val appName = try {
            packageManager.getApplicationLabel(
                packageManager.getApplicationInfo(sbn.packageName, 0)
            ).toString()
        } catch (_: Exception) {
            sbn.packageName
        }

        iconExecutor.execute {
            val iconBase64 = try {
                val drawable = packageManager.getApplicationIcon(sbn.packageName)
                val bitmap = if (drawable is BitmapDrawable) {
                    drawable.bitmap
                } else {
                    val bmp = Bitmap.createBitmap(
                        drawable.intrinsicWidth.coerceAtLeast(1),
                        drawable.intrinsicHeight.coerceAtLeast(1),
                        Bitmap.Config.ARGB_8888
                    )
                    val canvas = Canvas(bmp)
                    drawable.setBounds(0, 0, canvas.width, canvas.height)
                    drawable.draw(canvas)
                    bmp
                }
                val out = ByteArrayOutputStream()
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
                Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
            } catch (_: Exception) {
                null
            }

            Log.i(TAG, "Foghorn: local notification from $appName: $title (${protocolActions.size} actions)")
            if (onNotificationPostedCallback == null) {
                Log.w(TAG, "Foghorn: dropping notification because callback is not set")
            }
            onNotificationPostedCallback?.invoke(
                PostedNotificationPayload(
                    key = key,
                    packageName = sbn.packageName,
                    appName = appName,
                    title = title,
                    body = body,
                    iconBase64 = iconBase64,
                    actions = protocolActions,
                    dismissible = dismissible,
                ),
            )
        }
    }
}
