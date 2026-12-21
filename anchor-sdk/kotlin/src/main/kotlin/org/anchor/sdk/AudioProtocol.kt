package org.anchor.sdk

import com.google.protobuf.ByteString
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.audio.AudioCodecConfig
import org.anchor.sdk.v2.capabilities.audio.AudioControl
import org.anchor.sdk.v2.capabilities.audio.AudioStart
import org.anchor.sdk.v2.capabilities.audio.AudioStatus
import org.anchor.sdk.v2.capabilities.audio.AudioStop

/** Typed bidirectional audio control/status records (`org.anchor.audio@1`). */
object AudioProtocol {
    const val DIRECTION_UNSPECIFIED = 0
    const val DIRECTION_PHONE_TO_DESKTOP = 1
    const val DIRECTION_DESKTOP_TO_PHONE = 2

    const val CODEC_UNSPECIFIED = 0
    const val CODEC_OPUS = 1
    const val CODEC_PCM_S16LE = 2

    const val STATE_UNSPECIFIED = 0
    const val STATE_STOPPED = 1
    const val STATE_STARTING = 2
    const val STATE_STREAMING = 3
    const val STATE_FAILED = 4

    const val CONTROL_UNSPECIFIED = 0
    const val CONTROL_START = 1
    const val CONTROL_STOP = 2
    const val CONTROL_SET_MUTE = 3
    const val CONTROL_SET_AEC = 4
    const val CONTROL_SET_GAIN = 5

    data class StartConfig(
        val directionValue: Int,
        val codecValue: Int,
        val sampleRateHz: Int,
        val channels: Int,
        val frameDurationMs: Int,
        val targetBitrateKbps: Int,
        val aecEnabled: Boolean,
        val targetNode: String,
    )

    data class StopConfig(
        val directionValue: Int,
    )

    data class Status(
        val directionValue: Int,
        val stateValue: Int,
        val codecValue: Int,
        val sampleRateHz: Int,
        val channels: Int,
        val bitrateKbps: Int,
        val muted: Boolean,
        val errorMessage: String,
    )

    data class CodecConfig(
        val directionValue: Int,
        val codecValue: Int,
        val configId: Long,
        val sampleRateHz: Int,
        val channels: Int,
        val frameDurationMs: Int,
        val codecConfig: ByteArray,
    )

    data class Control(
        val kindValue: Int,
        val directionValue: Int,
        val muted: Boolean,
        val aecEnabled: Boolean,
        val gain: Float,
        val codecValue: Int,
        val sampleRateHz: Int,
        val channels: Int,
        val targetBitrateKbps: Int,
    )

    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.audio"
    const val CAPABILITY_MAJOR = 1

    const val START_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStart"
    const val STOP_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStop"
    const val STATUS_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStatus"
    const val CODEC_CONFIG_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioCodecConfig"
    const val CONTROL_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioControl"
    const val FRAME_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.audio.AudioFrame"

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(START_TYPE_URL)
        .addRecordTypeUrls(STOP_TYPE_URL)
        .addRecordTypeUrls(STATUS_TYPE_URL)
        .addRecordTypeUrls(CODEC_CONFIG_TYPE_URL)
        .addRecordTypeUrls(CONTROL_TYPE_URL)
        .addRecordTypeUrls(FRAME_TYPE_URL)
        .setSupportsDatagrams(true)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun encodeStart(
        directionValue: Int,
        codecValue: Int = CODEC_OPUS,
        sampleRateHz: Int = 48_000,
        channels: Int = 1,
        frameDurationMs: Int = 20,
        targetBitrateKbps: Int = 64,
        aecEnabled: Boolean = true,
        targetNode: String = "",
    ): ByteArray = AudioStart.newBuilder()
        .setDirectionValue(directionValue)
        .setCodecValue(codecValue)
        .setSampleRateHz(sampleRateHz)
        .setChannels(channels)
        .setFrameDurationMs(frameDurationMs)
        .setTargetBitrateKbps(targetBitrateKbps)
        .setAecEnabled(aecEnabled)
        .setTargetNode(targetNode)
        .build()
        .toByteArray()

    fun decodeStart(bytes: ByteArray): StartConfig = AudioStart.parseFrom(bytes).let {
        StartConfig(
            directionValue = it.directionValue,
            codecValue = it.codecValue,
            sampleRateHz = it.sampleRateHz,
            channels = it.channels,
            frameDurationMs = it.frameDurationMs,
            targetBitrateKbps = it.targetBitrateKbps,
            aecEnabled = it.aecEnabled,
            targetNode = it.targetNode,
        )
    }

    fun encodeStop(directionValue: Int): ByteArray = AudioStop.newBuilder()
        .setDirectionValue(directionValue)
        .build()
        .toByteArray()

    fun decodeStop(bytes: ByteArray): StopConfig = AudioStop.parseFrom(bytes).let {
        StopConfig(directionValue = it.directionValue)
    }

    fun encodeStatus(
        directionValue: Int,
        stateValue: Int,
        codecValue: Int = CODEC_OPUS,
        sampleRateHz: Int = 48_000,
        channels: Int = 1,
        bitrateKbps: Int = 0,
        muted: Boolean = false,
        errorMessage: String = "",
    ): ByteArray = AudioStatus.newBuilder()
        .setDirectionValue(directionValue)
        .setStateValue(stateValue)
        .setCodecValue(codecValue)
        .setSampleRateHz(sampleRateHz)
        .setChannels(channels)
        .setBitrateKbps(bitrateKbps)
        .setMuted(muted)
        .setErrorMessage(errorMessage)
        .build()
        .toByteArray()

    fun decodeStatus(bytes: ByteArray): Status = AudioStatus.parseFrom(bytes).let {
        Status(
            directionValue = it.directionValue,
            stateValue = it.stateValue,
            codecValue = it.codecValue,
            sampleRateHz = it.sampleRateHz,
            channels = it.channels,
            bitrateKbps = it.bitrateKbps,
            muted = it.muted,
            errorMessage = it.errorMessage,
        )
    }

    fun encodeCodecConfig(
        directionValue: Int,
        codecValue: Int,
        configId: Long,
        sampleRateHz: Int,
        channels: Int,
        frameDurationMs: Int = 20,
        codecConfig: ByteArray = ByteArray(0),
    ): ByteArray = AudioCodecConfig.newBuilder()
        .setDirectionValue(directionValue)
        .setCodecValue(codecValue)
        .setConfigId(configId)
        .setSampleRateHz(sampleRateHz)
        .setChannels(channels)
        .setFrameDurationMs(frameDurationMs)
        .setCodecConfig(ByteString.copyFrom(codecConfig))
        .build()
        .toByteArray()

    fun decodeCodecConfig(bytes: ByteArray): CodecConfig = AudioCodecConfig.parseFrom(bytes).let {
        CodecConfig(
            directionValue = it.directionValue,
            codecValue = it.codecValue,
            configId = it.configId,
            sampleRateHz = it.sampleRateHz,
            channels = it.channels,
            frameDurationMs = it.frameDurationMs,
            codecConfig = it.codecConfig.toByteArray(),
        )
    }

    fun encodeControl(
        kindValue: Int,
        directionValue: Int,
        muted: Boolean = false,
        aecEnabled: Boolean = true,
        gain: Float = 1.0f,
        codecValue: Int = CODEC_OPUS,
        sampleRateHz: Int = 48_000,
        channels: Int = 1,
        targetBitrateKbps: Int = 64,
    ): ByteArray = AudioControl.newBuilder()
        .setKindValue(kindValue)
        .setDirectionValue(directionValue)
        .setMuted(muted)
        .setAecEnabled(aecEnabled)
        .setGain(gain)
        .setCodecValue(codecValue)
        .setSampleRateHz(sampleRateHz)
        .setChannels(channels)
        .setTargetBitrateKbps(targetBitrateKbps)
        .build()
        .toByteArray()

    fun decodeControl(bytes: ByteArray): Control = AudioControl.parseFrom(bytes).let {
        Control(
            kindValue = it.kindValue,
            directionValue = it.directionValue,
            muted = it.muted,
            aecEnabled = it.aecEnabled,
            gain = it.gain,
            codecValue = it.codecValue,
            sampleRateHz = it.sampleRateHz,
            channels = it.channels,
            targetBitrateKbps = it.targetBitrateKbps,
        )
    }
}
