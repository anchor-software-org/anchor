package com.anchor.plugin

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Whether the PC's screen is being shown. Statuses and pictures arrive separately, and in any order. */
internal class StreamState {
    /** idle, starting, streaming, switching, stopping or error */
    private val _status = MutableStateFlow("idle")
    val status = _status.asStateFlow()

    private val _isReceiving = MutableStateFlow(false)
    val isReceiving = _isReceiving.asStateFlow()

    @Synchronized
    fun setStatus(status: String) {
        _status.value = status
        if (hasEnded()) _isReceiving.value = false
    }

    /** Returns true if this picture shows that the stream has started. */
    @Synchronized
    fun pictureArrived(): Boolean {
        // The last ones can come after the stream has ended.
        if (hasEnded()) return false
        _isReceiving.value = true
        if (_status.value != "starting" && _status.value != "switching") return false
        _status.value = "streaming"
        return true
    }

    private fun hasEnded() = _status.value in setOf("idle", "stopping", "error")
}
