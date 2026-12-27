package com.anchor.plugin

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Whether video is on screen. Control messages and frames travel separately, so
 * a few frames can land after the stream has ended. They must not bring back
 * the last picture.
 */
internal class StreamState {
    private val _status = MutableStateFlow("idle")
    val status = _status.asStateFlow()
    private val _isReceiving = MutableStateFlow(false)
    val isReceiving = _isReceiving.asStateFlow()

    @Synchronized
    fun set(status: String) {
        _status.value = status
        if (status in ENDED) _isReceiving.value = false
    }

    /** Returns true if this frame confirmed a stream that was still starting. */
    @Synchronized
    fun onFrame(): Boolean {
        val status = _status.value
        if (status in ENDED) return false
        _isReceiving.value = true
        if (status != "starting" && status != "switching") return false
        _status.value = "streaming"
        return true
    }

    private companion object {
        val ENDED = setOf("idle", "stopping", "error")
    }
}
