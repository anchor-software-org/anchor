package com.anchor.plugin

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.AudioProtocol
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioPluginTest {
    @Test
    fun boostPreservesSignedPcmAndSaturatesInsteadOfWrapping() {
        val pcm = java.nio.ByteBuffer.allocate(10).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        pcm.asShortBuffer().put(shortArrayOf(-20000, -257, 0, 257, 20000))
        assertEquals(32768, amplifyMicPcm(pcm.array(), 2f))
        val result = ShortArray(5)
        pcm.asShortBuffer().get(result)
        org.junit.Assert.assertArrayEquals(shortArrayOf(-32768, -514, 0, 514, 32767), result)
        assertEquals(0, amplifyMicPcm(pcm.array(), 0f))
        assertTrue(pcm.array().all { it == 0.toByte() })
    }

    @Test
    fun micWaitsForPermissionAndIgnoresCancelledRequest() {
        val fgsEvents = mutableListOf<Boolean>()
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val plugin = AudioPlugin(
                context = null,
                hasRecordPermission = { false },
                onMicFgsChange = { fgsEvents += it },
            )
            plugin.start(scope)

            val payload = AudioProtocol.encodeControl(
                kindValue = AudioProtocol.CONTROL_START,
                directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                codecValue = AudioProtocol.CODEC_OPUS,
            )
            plugin.handleSdkRecord(
                AnchorSessionEvent.CapabilityRecord(
                    capabilitySessionId = 1L,
                    typeUrl = AudioProtocol.CONTROL_TYPE_URL,
                    payload = payload,
                ),
            )

            assertFalse(plugin.isMicStreaming.value)
            val first = checkNotNull(plugin.micPermissionRequest.value)
            plugin.stopMicStreaming()
            plugin.startMicStreaming()
            val retry = checkNotNull(plugin.micPermissionRequest.value)
            plugin.finishMicPermission(first, true)
            assertEquals(retry, plugin.micPermissionRequest.value)
            plugin.finishMicPermission(retry, false)
            assertEquals(null, plugin.micPermissionRequest.value)
            assertNotNull(plugin.lastError.value)
            assertFalse(plugin.isMicStreaming.value)
            assertTrue(fgsEvents.isEmpty())
        } finally {
            scope.cancel()
        }
    }

    @Test
    fun controlRecordsUpdateMuteAecAndGain() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        try {
            val plugin = AudioPlugin(
                context = null,
                hasRecordPermission = { false },
                onMicFgsChange = {},
            )
            plugin.start(scope)

            plugin.handleSdkRecord(
                AnchorSessionEvent.CapabilityRecord(
                    capabilitySessionId = 1L,
                    typeUrl = AudioProtocol.CONTROL_TYPE_URL,
                    payload = AudioProtocol.encodeControl(
                        kindValue = AudioProtocol.CONTROL_SET_MUTE,
                        directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                        muted = true,
                    ),
                ),
            )
            assertTrue(plugin.isMicMuted.value)

            plugin.handleSdkRecord(
                AnchorSessionEvent.CapabilityRecord(
                    capabilitySessionId = 1L,
                    typeUrl = AudioProtocol.CONTROL_TYPE_URL,
                    payload = AudioProtocol.encodeControl(
                        kindValue = AudioProtocol.CONTROL_SET_AEC,
                        directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                        aecEnabled = false,
                    ),
                ),
            )
            assertFalse(plugin.isAecEnabled.value)

            plugin.handleSdkRecord(
                AnchorSessionEvent.CapabilityRecord(
                    capabilitySessionId = 1L,
                    typeUrl = AudioProtocol.CONTROL_TYPE_URL,
                    payload = AudioProtocol.encodeControl(
                        kindValue = AudioProtocol.CONTROL_SET_GAIN,
                        directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                        gain = 1.5f,
                    ),
                ),
            )
            assertEquals(1.5f, plugin.micGain.value, 0.001f)
        } finally {
            scope.cancel()
        }
    }
}
