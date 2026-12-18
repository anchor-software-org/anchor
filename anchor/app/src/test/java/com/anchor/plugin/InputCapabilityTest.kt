package com.anchor.plugin

import com.anchor.core.MessageBroker
import org.anchor.sdk.DeviceProtocol
import org.anchor.sdk.InputProtocol
import org.anchor.sdk.ScreenProtocol
import org.anchor.sdk.SessionPeer
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class InputCapabilityTest {

    private fun peerWithCapabilities(
        endpointId: String = InputProtocol.ENDPOINT_ID,
        vararg capabilities: CapabilityAdvertisement,
    ): SessionPeer = SessionPeer(
        nodeId = ByteArray(32) { 1 },
        displayName = "Test Desktop",
        deviceKindValue = 1,
        endpoints = listOf(
            EndpointAdvertisement.newBuilder()
                .setEndpointId(endpointId)
                .addAllCapabilities(capabilities.toList())
                .build()
        ),
    )

    @Test
    fun isInputAvailableStartsFalse() {
        val tracker = PeerCapabilityTracker()
        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun peerAdvertisingInputSetsIsInputAvailableTrue() {
        val tracker = PeerCapabilityTracker()
        val peer = peerWithCapabilities(
            capabilities = arrayOf(
                DeviceProtocol.advertisement(),
                InputProtocol.advertisement(),
            ),
        )

        tracker.onPeerConnected(peer)

        assertTrue(tracker.isInputAvailable.value)
    }

    @Test
    fun peerOmittingInputSetsIsInputAvailableFalse() {
        val tracker = PeerCapabilityTracker()
        val peerWithoutInput = peerWithCapabilities(
            capabilities = arrayOf(
                DeviceProtocol.advertisement(),
                ScreenProtocol.advertisement(),
            ),
        )

        tracker.onPeerConnected(peerWithoutInput)

        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun wrongMajorOrEndpointDoesNotEnableInput() {
        val tracker = PeerCapabilityTracker()
        val wrongMajor = CapabilityAdvertisement.newBuilder()
            .setName(InputProtocol.CAPABILITY_NAME)
            .setMajor(InputProtocol.CAPABILITY_MAJOR + 1)
            .build()

        tracker.onPeerConnected(peerWithCapabilities(capabilities = arrayOf(wrongMajor)))
        assertFalse(tracker.isInputAvailable.value)

        tracker.onPeerConnected(
            peerWithCapabilities(
                endpointId = "io.anchor.other",
                capabilities = arrayOf(InputProtocol.advertisement()),
            ),
        )
        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun disconnectResetsIsInputAvailableToFalse() {
        val tracker = PeerCapabilityTracker()
        val peerWithInput = peerWithCapabilities(
            capabilities = arrayOf(InputProtocol.advertisement()),
        )

        tracker.onPeerConnected(peerWithInput)
        assertTrue(tracker.isInputAvailable.value)

        tracker.onDisconnected()
        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun capabilityOpenFailureResetsIsInputAvailableToFalse() {
        val tracker = PeerCapabilityTracker()
        val peerWithInput = peerWithCapabilities(
            capabilities = arrayOf(InputProtocol.advertisement()),
        )

        tracker.onPeerConnected(peerWithInput)
        assertTrue(tracker.isInputAvailable.value)

        tracker.onInputCapabilityOpenFailed()
        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun reconnectingToPeerWithoutInputKeepsIsInputAvailableFalse() {
        val tracker = PeerCapabilityTracker()
        val swayPeer = peerWithCapabilities(
            capabilities = arrayOf(DeviceProtocol.advertisement(), InputProtocol.advertisement()),
        )
        val unsupportedPeer = peerWithCapabilities(
            capabilities = arrayOf(DeviceProtocol.advertisement()),
        )

        tracker.onPeerConnected(swayPeer)
        assertTrue(tracker.isInputAvailable.value)

        tracker.onDisconnected()
        assertFalse(tracker.isInputAvailable.value)

        tracker.onPeerConnected(unsupportedPeer)
        assertFalse(tracker.isInputAvailable.value)
    }

    @Test
    fun inputPluginDropsPacketsWhenUnavailable() {
        val broker = MessageBroker()
        val plugin = InputPlugin(broker)

        assertFalse(plugin.isAvailable.value)

        // All input methods should safely no-op when no SDK input capability is attached.
        plugin.sendMotion(12f, -8f)
        plugin.sendMotionAbsolute(0.5f, 0.5f)
        plugin.sendButton(InputPlugin.BTN_LEFT, true)
        plugin.sendButton(InputPlugin.BTN_LEFT, false)
        plugin.sendAxis(InputPlugin.AXIS_VERTICAL, 4f)
        plugin.sendText("hello")
        plugin.sendKey("Return")
        plugin.sendKeyCombo(listOf("ctrl"), "c")

        plugin.onTransportStopped()
        assertFalse(plugin.isAvailable.value)
    }
}
