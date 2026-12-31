package org.anchor.sdk

import android.content.ContextWrapper
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.MessageDigest
import java.security.cert.CertificateFactory
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class PairingInstrumentedTest {
    /** Over real QUIC, as fakes can't show that a certificate is missing. */
    @Test
    fun bothDevicesSeeEachOthersCertificateAndTheSameNumber() = runBlocking {
        val phone = identity("pairing-phone")
        val desktop = identity("pairing-desktop")
        MsQuicListener().use { listener ->
            listener.listen(QuicListenRequest("127.0.0.1", 0, desktop.quic()))
            AnchorPairingSession.connect(
                MsQuicTransport(),
                QuicConnectRequest(
                    host = "127.0.0.1",
                    port = listener.localPort(),
                    serverName = "anchor.local",
                    expectedCertificateFingerprint = ByteArray(0),
                    localIdentity = phone.quic(),
                    trustedPeerCertificatePemPath = "",
                    pairingBootstrap = true,
                ),
                PairingHello(
                    nodeId = ByteArray(32) { 1 },
                    displayName = "Phone",
                    deviceKindValue = 2,
                    transcriptHash = ByteArray(32) { 2 },
                ),
            ).use { pairing ->
                val accepted = withTimeout(5_000) {
                    var connection = listener.accept()
                    while (connection == null) {
                        delay(20)
                        connection = listener.accept()
                    }
                    connection
                }
                assertArrayEquals(desktop.certificateDer(), pairing.peerCertificateDer)
                assertArrayEquals(phone.certificateDer(), accepted.peerCertificateDer)
                assertEquals(
                    AnchorProtocol.pairingNumber(sha256(accepted.peerCertificateDer), desktop.certificateFingerprint),
                    pairing.number(phone.certificateFingerprint),
                )
                accepted.transport.close()
            }
        }
    }

    private fun identity(name: String): SdkIdentity {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(context.filesDir, name).apply { deleteRecursively(); mkdirs() }
        return SdkIdentityStore(object : ContextWrapper(context) {
            override fun getFilesDir() = directory
        }).ensure()
    }

    private fun SdkIdentity.quic() = QuicClientIdentity(certificatePemPath, privateKeyPemPath)

    private fun SdkIdentity.certificateDer(): ByteArray = File(certificatePemPath).inputStream().use {
        CertificateFactory.getInstance("X.509").generateCertificate(it).encoded
    }

    private fun sha256(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes)
}
