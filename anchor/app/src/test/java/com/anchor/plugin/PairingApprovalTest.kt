package com.anchor.plugin

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

class PairingApprovalTest {
    private val approval = PairingApproval()
    private val desktop = CompletableDeferred<String?>()

    @Test
    fun bothDevicesMustSayYes() = runBlocking {
        for (phoneFirst in listOf(true, false)) {
            val desktop = CompletableDeferred<String?>()
            val paired = async(Dispatchers.Unconfined, CoroutineStart.UNDISPATCHED) {
                approval.ask("PC", "012345") { desktop.await() }
            }
            assertEquals(PairingPrompt("PC", "012345"), approval.prompt.value)

            if (phoneFirst) approval.confirm() else desktop.complete("certificate")
            assertFalse("one yes is not enough", paired.isCompleted)

            if (phoneFirst) desktop.complete("certificate") else approval.confirm()
            assertEquals("certificate", paired.await())
            assertNull(approval.prompt.value)
        }
    }

    @Test
    fun aNoFromTheDesktopEndsIt() = runBlocking {
        val paired = async(start = CoroutineStart.UNDISPATCHED) { approval.ask("PC", "012345") { desktop.await() } }
        approval.confirm()
        desktop.complete(null)
        assertNull(paired.await())
        assertNull(approval.prompt.value)
    }

    @Test
    fun cancellingHereClosesThePromptAndLeavesNoYesForTheNextOne() = runBlocking {
        val first = async(start = CoroutineStart.UNDISPATCHED) { approval.ask("PC", "012345") { desktop.await() } }
        approval.confirm()
        first.cancel()
        first.join()
        assertNull(approval.prompt.value)
        approval.confirm()

        val second = async(start = CoroutineStart.UNDISPATCHED) { approval.ask("PC", "678901") { "certificate" } }
        assertFalse(second.isCompleted)
        assertEquals(PairingPrompt("PC", "678901"), approval.prompt.value)
        second.cancel()
    }
}
