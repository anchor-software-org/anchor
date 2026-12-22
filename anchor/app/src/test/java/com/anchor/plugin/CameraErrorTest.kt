package com.anchor.plugin

import androidx.camera.core.CameraState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CameraErrorTest {
    @Test fun onlyContentionErrorsReportBusy() {
        assertNull(cameraStateError(null))
        val busy = cameraStateError(CameraState.ERROR_CAMERA_IN_USE)
        assertTrue(busy!!.contains("busy"))
        assertEquals(busy, cameraStateError(CameraState.ERROR_MAX_CAMERAS_IN_USE))
        assertTrue(cameraStateError(CameraState.ERROR_CAMERA_DISABLED)!!.contains("disabled"))
        assertTrue(cameraStateError(CameraState.ERROR_STREAM_CONFIG)!!.contains("30 fps"))
        assertTrue(cameraStateError(-1)!!.contains("unavailable"))
    }
}
