package org.anchor.sdk

import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.notifications.NotificationAction
import org.anchor.sdk.v2.capabilities.notifications.NotificationActionResult
import org.anchor.sdk.v2.capabilities.notifications.NotificationDismissed
import org.anchor.sdk.v2.capabilities.notifications.NotificationInvokeAction
import org.anchor.sdk.v2.capabilities.notifications.NotificationPosted
import org.anchor.sdk.v2.capabilities.notifications.NotificationReply

/** Canonical v1 notification capability names and protobuf helpers. */
object NotificationsProtocol {
    data class Action(
        val id: String,
        val label: String,
        val supportsReply: Boolean = false,
        val replyPlaceholder: String = "",
    )

    data class Posted(
        val notificationId: String,
        val applicationId: String,
        val applicationName: String,
        val title: String,
        val body: String,
        val postedAtUnixMs: Long,
        val actions: List<Action> = emptyList(),
        val otpCode: String = "",
        val dismissible: Boolean = false,
    )

    data class Dismissed(val notificationId: String)
    data class InvokeAction(val notificationId: String, val actionId: String)
    data class Reply(val notificationId: String, val actionId: String, val replyText: String)
    data class ActionResult(
        val notificationId: String,
        val actionId: String,
        val ok: Boolean,
        val error: String = "",
    )

    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.notifications"
    const val CAPABILITY_MAJOR = 1
    const val POSTED_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationPosted"
    const val DISMISSED_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationDismissed"
    const val INVOKE_ACTION_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationInvokeAction"
    const val REPLY_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationReply"
    const val ACTION_RESULT_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationActionResult"

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(POSTED_TYPE_URL)
        .addRecordTypeUrls(DISMISSED_TYPE_URL)
        .addRecordTypeUrls(INVOKE_ACTION_TYPE_URL)
        .addRecordTypeUrls(REPLY_TYPE_URL)
        .addRecordTypeUrls(ACTION_RESULT_TYPE_URL)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun encodePosted(
        notificationId: String,
        applicationId: String,
        applicationName: String,
        title: String,
        body: String,
        postedAtUnixMs: Long,
        appIconPng: ByteArray = ByteArray(0),
        actions: List<Action> = emptyList(),
        otpCode: String = "",
        dismissible: Boolean = false,
    ): ByteArray = NotificationPosted.newBuilder()
        .setNotificationId(notificationId)
        .setApplicationId(applicationId)
        .setApplicationName(applicationName)
        .setTitle(title)
        .setBody(body)
        .setPostedAtUnixMs(postedAtUnixMs)
        .setOtpCode(otpCode)
        .setDismissible(dismissible)
        .apply {
            actions.take(8).forEach { action ->
                addActions(
                    NotificationAction.newBuilder()
                        .setActionId(action.id)
                        .setLabel(action.label)
                        .setSupportsReply(action.supportsReply)
                        .setReplyPlaceholder(action.replyPlaceholder)
                        .build(),
                )
            }
            if (appIconPng.isNotEmpty() && appIconPng.size <= 65_536) {
                setAppIconPng(com.google.protobuf.ByteString.copyFrom(appIconPng))
            }
        }
        .build()
        .toByteArray()

    fun decodePosted(bytes: ByteArray): Posted = NotificationPosted.parseFrom(bytes).let {
        Posted(
            notificationId = it.notificationId,
            applicationId = it.applicationId,
            applicationName = it.applicationName,
            title = it.title,
            body = it.body,
            postedAtUnixMs = it.postedAtUnixMs,
            actions = it.actionsList.map { action ->
                Action(
                    id = action.actionId,
                    label = action.label,
                    supportsReply = action.supportsReply,
                    replyPlaceholder = action.replyPlaceholder,
                )
            },
            otpCode = it.otpCode,
            dismissible = it.dismissible,
        )
    }

    fun encodeDismissed(notificationId: String): ByteArray = NotificationDismissed.newBuilder()
        .setNotificationId(notificationId)
        .build()
        .toByteArray()

    fun decodeDismissed(bytes: ByteArray): Dismissed = NotificationDismissed.parseFrom(bytes)
        .let { Dismissed(it.notificationId) }

    fun encodeInvokeAction(notificationId: String, actionId: String): ByteArray =
        NotificationInvokeAction.newBuilder()
            .setNotificationId(notificationId)
            .setActionId(actionId)
            .build()
            .toByteArray()

    fun decodeInvokeAction(bytes: ByteArray): InvokeAction = NotificationInvokeAction.parseFrom(bytes)
        .let { InvokeAction(it.notificationId, it.actionId) }

    fun encodeReply(notificationId: String, actionId: String, replyText: String): ByteArray =
        NotificationReply.newBuilder()
            .setNotificationId(notificationId)
            .setActionId(actionId)
            .setReplyText(replyText)
            .build()
            .toByteArray()

    fun decodeReply(bytes: ByteArray): Reply = NotificationReply.parseFrom(bytes)
        .let { Reply(it.notificationId, it.actionId, it.replyText) }

    fun encodeActionResult(
        notificationId: String,
        actionId: String,
        ok: Boolean,
        error: String = "",
    ): ByteArray = NotificationActionResult.newBuilder()
        .setNotificationId(notificationId)
        .setActionId(actionId)
        .setOk(ok)
        .setError(error)
        .build()
        .toByteArray()

    fun decodeActionResult(bytes: ByteArray): ActionResult = NotificationActionResult.parseFrom(bytes)
        .let { ActionResult(it.notificationId, it.actionId, it.ok, it.error) }
}
