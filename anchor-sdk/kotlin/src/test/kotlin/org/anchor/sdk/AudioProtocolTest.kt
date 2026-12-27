package org.anchor.sdk

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioProtocolTest {
    @Test
    fun advertisementIncludesAllAudioTypeUrlsAndDatagrams() {
        val ad = AudioProtocol.advertisement()
        assertEquals(AudioProtocol.CAPABILITY_NAME, ad.name)
        assertEquals(AudioProtocol.CAPABILITY_MAJOR, ad.major)
        assertTrue(ad.supportsDatagrams)
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.START_TYPE_URL))
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.STOP_TYPE_URL))
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.STATUS_TYPE_URL))
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.CODEC_CONFIG_TYPE_URL))
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.CONTROL_TYPE_URL))
        assertTrue(ad.recordTypeUrlsList.contains(AudioProtocol.FRAME_TYPE_URL))
    }

    @Test
    fun audioRecordsRoundTrip() {
        val start = AudioProtocol.decodeStart(
            AudioProtocol.encodeStart(
                directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                codecValue = AudioProtocol.CODEC_OPUS,
                sampleRateHz = 48_000,
                channels = 1,
                frameDurationMs = 20,
                targetBitrateKbps = 64,
                aecEnabled = true,
                targetNode = "",
            ),
        )
        assertEquals(AudioProtocol.DIRECTION_PHONE_TO_DESKTOP, start.directionValue)
        assertEquals(AudioProtocol.CODEC_OPUS, start.codecValue)
        assertEquals(48_000, start.sampleRateHz)
        assertEquals(1, start.channels)
        assertEquals(20, start.frameDurationMs)
        assertEquals(64, start.targetBitrateKbps)
        assertTrue(start.aecEnabled)

        val stop = AudioProtocol.decodeStop(
            AudioProtocol.encodeStop(AudioProtocol.DIRECTION_DESKTOP_TO_PHONE),
        )
        assertEquals(AudioProtocol.DIRECTION_DESKTOP_TO_PHONE, stop.directionValue)

        val status = AudioProtocol.decodeStatus(
            AudioProtocol.encodeStatus(
                directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                stateValue = AudioProtocol.STATE_STREAMING,
                codecValue = AudioProtocol.CODEC_PCM_S16LE,
                sampleRateHz = 48_000,
                channels = 1,
                bitrateKbps = 768,
                muted = true,
                errorMessage = "",
            ),
        )
        assertEquals(AudioProtocol.STATE_STREAMING, status.stateValue)
        assertEquals(AudioProtocol.CODEC_PCM_S16LE, status.codecValue)
        assertTrue(status.muted)

        val cfg = AudioProtocol.decodeCodecConfig(
            AudioProtocol.encodeCodecConfig(
                directionValue = AudioProtocol.DIRECTION_DESKTOP_TO_PHONE,
                codecValue = AudioProtocol.CODEC_OPUS,
                configId = 42L,
                sampleRateHz = 48_000,
                channels = 2,
                frameDurationMs = 20,
                codecConfig = byteArrayOf(1, 2, 3, 4),
            ),
        )
        assertEquals(42L, cfg.configId)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), cfg.codecConfig)

        val control = AudioProtocol.decodeControl(
            AudioProtocol.encodeControl(
                kindValue = AudioProtocol.CONTROL_SET_MUTE,
                directionValue = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                muted = true,
                aecEnabled = false,
                gain = 0.75f,
                codecValue = AudioProtocol.CODEC_OPUS,
                sampleRateHz = 48_000,
                channels = 1,
                targetBitrateKbps = 64,
            ),
        )
        assertEquals(AudioProtocol.CONTROL_SET_MUTE, control.kindValue)
        assertTrue(control.muted)
        assertEquals(0.75f, control.gain, 0.001f)
    }

    @Test
    fun videoFrameProtocolSupportsAudioKindAndFlags() {
        val payload = ByteArray(1920) { (it and 0xff).toByte() }
        val flags = VideoFrameProtocol.FLAG_AUDIO_PCM_S16LE or VideoFrameProtocol.FLAG_AUDIO_DISCONTINUITY
        val packets = VideoFrameProtocol.fragment(
            kind = VideoFrameProtocol.KIND_AUDIO,
            flags = flags,
            capabilitySessionId = 5,
            flowId = 11,
            sequence = 9,
            presentationTimeUs = 20_000,
            codecConfigId = 1,
            payload = payload,
        )
        assertEquals(2, packets.size)
        val rebuilt = packets.flatMap { packet ->
            val decoded = VideoFrameProtocol.decode(packet)
            assertNotNull(decoded)
            assertEquals(VideoFrameProtocol.KIND_AUDIO, decoded!!.header.kind)
            assertEquals(flags, decoded.header.flags)
            assertEquals(11L, VideoFrameProtocol.datagramFlowId(packet))
            decoded.payload.asIterable()
        }.toByteArray()
        assertArrayEquals(payload, rebuilt)
    }
}
