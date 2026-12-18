package com.anchor.plugin

import android.telephony.TelephonyManager
import org.anchor.sdk.CallsProtocol
import org.anchor.sdk.v2.capabilities.calls.CallCommandAction
import org.anchor.sdk.v2.capabilities.calls.CallStatePhase
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CallsPluginTest {

    @Test
    fun mapTelephonyStateCoversAllStandardCallStates() {
        assertEquals(
            CallStatePhase.CALL_STATE_PHASE_RINGING,
            CallsPlugin.mapTelephonyState(TelephonyManager.CALL_STATE_RINGING),
        )
        assertEquals(
            CallStatePhase.CALL_STATE_PHASE_ACTIVE,
            CallsPlugin.mapTelephonyState(TelephonyManager.CALL_STATE_OFFHOOK),
        )
        assertEquals(
            CallStatePhase.CALL_STATE_PHASE_ENDED,
            CallsPlugin.mapTelephonyState(TelephonyManager.CALL_STATE_IDLE),
        )
        assertEquals(
            CallStatePhase.CALL_STATE_PHASE_IDLE,
            CallsPlugin.mapTelephonyState(-99),
        )
    }

    @Test
    fun sanitizeDialNumberAcceptsValidNumbersAndRejectsInvalidInput() {
        assertEquals("+1 (555) 014-2000", CallsPlugin.sanitizeDialNumber("  +1 (555) 014-2000  "))
        assertEquals("*67 555-0199#", CallsPlugin.sanitizeDialNumber("*67 555-0199#"))
        assertNull(CallsPlugin.sanitizeDialNumber(""))
        assertNull(CallsPlugin.sanitizeDialNumber("   "))
        assertNull(CallsPlugin.sanitizeDialNumber("not-a-number"))
        assertNull(CallsPlugin.sanitizeDialNumber("+++---"))
    }

    @Test
    fun dialCommandRoundTripsThroughCallsProtocol() {
        val bytes = CallsProtocol.encodeCommand(
            callId = "",
            action = CallCommandAction.CALL_COMMAND_ACTION_DIAL,
            audioOnPc = true,
            phoneNumber = "+1 555-0199",
        )
        val decoded = CallsProtocol.decodeCommand(bytes)
        assertEquals(CallCommandAction.CALL_COMMAND_ACTION_DIAL, decoded.action)
        assertEquals("+1 555-0199", decoded.phoneNumber)
        assertTrue(decoded.audioOnPc)
    }
}
