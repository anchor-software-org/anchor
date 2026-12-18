package org.anchor.sdk

import org.anchor.sdk.v2.capabilities.calls.CallCommandAction
import org.anchor.sdk.v2.capabilities.calls.CallStatePhase
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CallsProtocolTest {

    @Test
    fun advertisementIncludesStateAndCommandRecords() {
        val adv = CallsProtocol.advertisement()
        assertEquals(CallsProtocol.CAPABILITY_NAME, adv.name)
        assertEquals(CallsProtocol.CAPABILITY_MAJOR, adv.major)
        assertTrue(adv.recordTypeUrlsList.contains(CallsProtocol.STATE_TYPE_URL))
        assertTrue(adv.recordTypeUrlsList.contains(CallsProtocol.COMMAND_TYPE_URL))
    }

    @Test
    fun callStateRoundTripPreservesAllFields() {
        val encoded = CallsProtocol.encodeState(
            callId = "call-42",
            callerName = "Alex Rivera",
            callerNumber = "+1 555-0142",
            phase = CallStatePhase.CALL_STATE_PHASE_RINGING,
            muted = false,
            audioOnPc = true,
            startedAtUnixMs = 1_700_000_123_000L,
            canAnswer = true,
            canHangup = true,
        )
        val decoded = CallsProtocol.decodeState(encoded)
        assertEquals("call-42", decoded.callId)
        assertEquals("Alex Rivera", decoded.callerName)
        assertEquals("+1 555-0142", decoded.callerNumber)
        assertEquals(CallStatePhase.CALL_STATE_PHASE_RINGING, decoded.phase)
        assertEquals(false, decoded.muted)
        assertEquals(true, decoded.audioOnPc)
        assertEquals(1_700_000_123_000L, decoded.startedAtUnixMs)
        assertTrue(decoded.canAnswer)
        assertTrue(decoded.canHangup)
    }

    @Test
    fun callCommandRoundTripPreservesActionAndFlags() {
        val encoded = CallsProtocol.encodeCommand(
            callId = "call-42",
            action = CallCommandAction.CALL_COMMAND_ACTION_SET_AUDIO_ROUTE,
            muted = true,
            audioOnPc = true,
        )
        val decoded = CallsProtocol.decodeCommand(encoded)
        assertEquals("call-42", decoded.callId)
        assertEquals(CallCommandAction.CALL_COMMAND_ACTION_SET_AUDIO_ROUTE, decoded.action)
        assertTrue(decoded.muted)
        assertTrue(decoded.audioOnPc)
        assertEquals("", decoded.phoneNumber)
    }

    @Test
    fun dialCommandRoundTripPreservesPhoneNumber() {
        val encoded = CallsProtocol.encodeCommand(
            callId = "",
            action = CallCommandAction.CALL_COMMAND_ACTION_DIAL,
            audioOnPc = true,
            phoneNumber = "+1 555-0199",
        )
        val decoded = CallsProtocol.decodeCommand(encoded)
        assertEquals("", decoded.callId)
        assertEquals(CallCommandAction.CALL_COMMAND_ACTION_DIAL, decoded.action)
        assertTrue(decoded.audioOnPc)
        assertEquals("+1 555-0199", decoded.phoneNumber)
    }
}
