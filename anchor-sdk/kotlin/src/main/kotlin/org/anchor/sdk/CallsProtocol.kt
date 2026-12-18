package org.anchor.sdk

import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.calls.BluetoothPairOffer
import org.anchor.sdk.v2.capabilities.calls.BluetoothPairStatus
import org.anchor.sdk.v2.capabilities.calls.CallCommand
import org.anchor.sdk.v2.capabilities.calls.CallCommandAction
import org.anchor.sdk.v2.capabilities.calls.CallState
import org.anchor.sdk.v2.capabilities.calls.CallStatePhase

/** Canonical v1 calls capability helpers (`org.anchor.calls@1`). */
object CallsProtocol {
    data class State(
        val callId: String,
        val callerName: String,
        val callerNumber: String,
        val phase: CallStatePhase,
        val muted: Boolean,
        val audioOnPc: Boolean,
        val startedAtUnixMs: Long,
        val canAnswer: Boolean,
        val canHangup: Boolean,
    )

    data class Command(
        val callId: String,
        val action: CallCommandAction,
        val muted: Boolean,
        val audioOnPc: Boolean,
        val phoneNumber: String = "",
    )

    data class PairOffer(
        val adapterMac: String,
        val adapterName: String,
        val timeoutSecs: Int,
    )

    data class PairStatus(
        val paired: Boolean,
        val connected: Boolean,
        val deviceName: String,
        val error: String,
    )

    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.calls"
    const val CAPABILITY_MAJOR = 1
    const val STATE_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.calls.CallState"
    const val COMMAND_TYPE_URL = "type.googleapis.com/anchor.v2.capabilities.calls.CallCommand"
    const val BT_PAIR_OFFER_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.calls.BluetoothPairOffer"
    const val BT_PAIR_STATUS_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.calls.BluetoothPairStatus"

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(STATE_TYPE_URL)
        .addRecordTypeUrls(COMMAND_TYPE_URL)
        .addRecordTypeUrls(BT_PAIR_OFFER_TYPE_URL)
        .addRecordTypeUrls(BT_PAIR_STATUS_TYPE_URL)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun encodeState(
        callId: String,
        callerName: String,
        callerNumber: String,
        phase: CallStatePhase,
        muted: Boolean = false,
        audioOnPc: Boolean = false,
        startedAtUnixMs: Long = 0L,
        canAnswer: Boolean = phase == CallStatePhase.CALL_STATE_PHASE_RINGING,
        canHangup: Boolean = phase == CallStatePhase.CALL_STATE_PHASE_RINGING ||
            phase == CallStatePhase.CALL_STATE_PHASE_ACTIVE ||
            phase == CallStatePhase.CALL_STATE_PHASE_HELD,
    ): ByteArray = CallState.newBuilder()
        .setCallId(callId)
        .setCallerName(callerName)
        .setCallerNumber(callerNumber)
        .setPhase(phase)
        .setMuted(muted)
        .setAudioOnPc(audioOnPc)
        .setStartedAtUnixMs(startedAtUnixMs)
        .setCanAnswer(canAnswer)
        .setCanHangup(canHangup)
        .build()
        .toByteArray()

    fun decodeState(bytes: ByteArray): State = CallState.parseFrom(bytes).let {
        State(
            callId = it.callId,
            callerName = it.callerName,
            callerNumber = it.callerNumber,
            phase = it.phase,
            muted = it.muted,
            audioOnPc = it.audioOnPc,
            startedAtUnixMs = it.startedAtUnixMs,
            canAnswer = it.canAnswer,
            canHangup = it.canHangup,
        )
    }

    fun encodeCommand(
        callId: String,
        action: CallCommandAction,
        muted: Boolean = false,
        audioOnPc: Boolean = false,
        phoneNumber: String = "",
    ): ByteArray = CallCommand.newBuilder()
        .setCallId(callId)
        .setAction(action)
        .setMuted(muted)
        .setAudioOnPc(audioOnPc)
        .setPhoneNumber(phoneNumber)
        .build()
        .toByteArray()

    fun decodeCommand(bytes: ByteArray): Command = CallCommand.parseFrom(bytes).let {
        Command(
            callId = it.callId,
            action = it.action,
            muted = it.muted,
            audioOnPc = it.audioOnPc,
            phoneNumber = it.phoneNumber,
        )
    }

    fun encodePairOffer(
        adapterMac: String,
        adapterName: String,
        timeoutSecs: Int = 60,
    ): ByteArray = BluetoothPairOffer.newBuilder()
        .setAdapterMac(adapterMac)
        .setAdapterName(adapterName)
        .setTimeoutSecs(timeoutSecs)
        .build()
        .toByteArray()

    fun decodePairOffer(bytes: ByteArray): PairOffer = BluetoothPairOffer.parseFrom(bytes).let {
        PairOffer(
            adapterMac = it.adapterMac,
            adapterName = it.adapterName,
            timeoutSecs = it.timeoutSecs,
        )
    }

    fun encodePairStatus(
        paired: Boolean,
        connected: Boolean = false,
        deviceName: String = "",
        error: String = "",
    ): ByteArray = BluetoothPairStatus.newBuilder()
        .setPaired(paired)
        .setConnected(connected)
        .setDeviceName(deviceName)
        .setError(error)
        .build()
        .toByteArray()

    fun decodePairStatus(bytes: ByteArray): PairStatus = BluetoothPairStatus.parseFrom(bytes).let {
        PairStatus(
            paired = it.paired,
            connected = it.connected,
            deviceName = it.deviceName,
            error = it.error,
        )
    }
}
