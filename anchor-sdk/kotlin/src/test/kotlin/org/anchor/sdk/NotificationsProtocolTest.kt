package org.anchor.sdk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NotificationsProtocolTest {
    @Test
    fun postedRoundTripUsesCanonicalType() {
        val actions = listOf(
            NotificationsProtocol.Action(
                id = "act-0",
                label = "Reply",
                supportsReply = true,
                replyPlaceholder = "Type a message",
            ),
            NotificationsProtocol.Action(
                id = "act-1",
                label = "Mark read",
            ),
        )
        val message = NotificationsProtocol.decodePosted(
            NotificationsProtocol.encodePosted(
                notificationId = "n-1",
                applicationId = "org.example.app",
                applicationName = "Example",
                title = "Hello",
                body = "Your OTP code is 123456",
                postedAtUnixMs = 42,
                actions = actions,
                otpCode = "123456",
                dismissible = true,
            ),
        )
        assertEquals("n-1", message.notificationId)
        assertEquals("org.example.app", message.applicationId)
        assertEquals("Example", message.applicationName)
        assertEquals("Hello", message.title)
        assertEquals("Your OTP code is 123456", message.body)
        assertEquals(42, message.postedAtUnixMs)
        assertEquals("123456", message.otpCode)
        assertTrue(message.dismissible)
        assertEquals(actions, message.actions)

        val urls = NotificationsProtocol.advertisement().recordTypeUrlsList
        assertTrue(urls.contains(NotificationsProtocol.POSTED_TYPE_URL))
        assertTrue(urls.contains(NotificationsProtocol.DISMISSED_TYPE_URL))
        assertTrue(urls.contains(NotificationsProtocol.INVOKE_ACTION_TYPE_URL))
        assertTrue(urls.contains(NotificationsProtocol.REPLY_TYPE_URL))
        assertTrue(urls.contains(NotificationsProtocol.ACTION_RESULT_TYPE_URL))
    }

    @Test
    fun replyActionResultDismissedAndInvokeRoundTrip() {
        val reply = NotificationsProtocol.decodeReply(
            NotificationsProtocol.encodeReply("sbn:1", "act-0", "On my way"),
        )
        assertEquals(NotificationsProtocol.Reply("sbn:1", "act-0", "On my way"), reply)

        val result = NotificationsProtocol.decodeActionResult(
            NotificationsProtocol.encodeActionResult("sbn:1", "act-0", false, "expired"),
        )
        assertEquals(NotificationsProtocol.ActionResult("sbn:1", "act-0", false, "expired"), result)

        val dismissed = NotificationsProtocol.decodeDismissed(
            NotificationsProtocol.encodeDismissed("sbn:1"),
        )
        assertEquals(NotificationsProtocol.Dismissed("sbn:1"), dismissed)

        val invoke = NotificationsProtocol.decodeInvokeAction(
            NotificationsProtocol.encodeInvokeAction("sbn:1", "act-1"),
        )
        assertEquals(NotificationsProtocol.InvokeAction("sbn:1", "act-1"), invoke)
    }

    @Test
    fun legacyPostedDefaultsNewFieldsCleanly() {
        val decoded = NotificationsProtocol.decodePosted(
            NotificationsProtocol.encodePosted(
                notificationId = "n-old",
                applicationId = "org.legacy",
                applicationName = "Legacy",
                title = "Hi",
                body = "Plain body",
                postedAtUnixMs = 7,
            ),
        )
        assertEquals("", decoded.otpCode)
        assertFalse(decoded.dismissible)
        assertTrue(decoded.actions.isEmpty())
    }
}
