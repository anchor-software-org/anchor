package com.anchor.plugin

import android.telephony.TelephonyManager
import org.anchor.sdk.v2.capabilities.calls.CallStatePhase
import org.junit.Assert.assertEquals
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
}
