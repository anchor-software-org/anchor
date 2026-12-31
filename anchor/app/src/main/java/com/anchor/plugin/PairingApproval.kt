package com.anchor.plugin

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update

/** What to ask the user. Both devices show [number], and it's only the same if nothing is between them. */
data class PairingPrompt(val desktopName: String, val number: String, val confirmed: Boolean = false)

/** Pairing needs a yes on both devices, in either order. */
class PairingApproval {
    private val _prompt = MutableStateFlow<PairingPrompt?>(null)
    val prompt = _prompt.asStateFlow()

    fun confirm() = _prompt.update { it?.copy(confirmed = true) }

    /** Asks here while [desktop] waits for the desktop's answer. Returns that answer, or null if it was no. */
    suspend fun <T : Any> ask(desktopName: String, number: String, desktop: suspend () -> T?): T? {
        _prompt.value = PairingPrompt(desktopName, number)
        try {
            val answer = desktop() ?: return null
            _prompt.first { it?.confirmed == true }
            return answer
        } finally {
            _prompt.value = null
        }
    }
}
