package com.anchor

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.util.Log
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.core.content.IntentCompat
import com.anchor.data.ConnectionStatus
import org.anchor.sdk.DeviceProtocol

/**
 * Invisible entry point for the system share sheet.
 *
 * - If a `text/plain` share contains a valid `http(s)://` URL, sends it via
 *   Instant URL Handoff (`OpenUrl` on `org.anchor.device@1`) so the desktop
 *   opens it directly in its default browser.
 * - Otherwise grabs the shared content URI(s), hands them to
 *   [com.anchor.plugin.FileTransferPlugin.sendFile], and finishes immediately.
 */
class ShareActivity : ComponentActivity() {

    companion object {
        private const val TAG = "anchor.share"

        /**
         * Extract the first valid `http://` or `https://` URL from shared text.
         * Handles both bare URLs and "Title\nhttps://example.com" shares.
         */
        fun extractSharedUrl(text: String?): String? {
            if (text.isNullOrBlank()) return null
            DeviceProtocol.validateHandoffUrlOrNull(text)?.let { return it }
            for (rawToken in text.split(Regex("\\s+"))) {
                val candidate = rawToken.trim().trimEnd(',', '.', ')', ']', '>', '"', '\'')
                if (candidate.startsWith("http://", ignoreCase = true) ||
                    candidate.startsWith("https://", ignoreCase = true)
                ) {
                    DeviceProtocol.validateHandoffUrlOrNull(candidate)?.let { return it }
                }
            }
            return null
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val app = application as AnchorApplication
        app.ensurePluginsStarted()

        val sharedUrl = extractSharedTextUrl(intent)
        val uris = extractUris(intent)
        Log.i(TAG, "Share intent action=${intent.action} type=${intent.type} hasUrl=${sharedUrl != null} uris=${uris.size} state=${app.connectionState.value.status}")
        when {
            sharedUrl != null -> {
                if (app.connectionState.value.status != ConnectionStatus.CONNECTED) {
                    toast("Open Anchor and connect to your computer first")
                } else if (app.networkPlugin.sendOpenUrl(sharedUrl)) {
                    Log.i(TAG, "Dispatched OpenUrl handoff to desktop")
                    toast("Opening link on your computer…")
                } else {
                    toast("Computer is not ready to open links")
                }
            }
            uris.isEmpty() ->
                toast("Nothing to send to your computer")
            app.connectionState.value.status != ConnectionStatus.CONNECTED ->
                toast("Open Anchor and connect to your computer first")
            else -> {
                Log.i(TAG, "Dispatching ${uris.size} URI(s) to FileTransferPlugin")
                uris.forEach { app.fileTransferPlugin.sendFile(it) }
                toast(
                    if (uris.size == 1) "Sending to your computer…"
                    else "Sending ${uris.size} files to your computer…"
                )
            }
        }
        finish()
    }

    private fun extractSharedTextUrl(intent: Intent): String? {
        if (intent.action != Intent.ACTION_SEND) return null
        val mime = intent.type ?: return null
        if (!mime.startsWith("text/", ignoreCase = true)) return null
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)
            ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()
        return extractSharedUrl(text)
    }

    private fun extractUris(intent: Intent): List<Uri> = when (intent.action) {
        Intent.ACTION_SEND ->
            listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
                .ifEmpty { intent.clipData?.let { clip -> (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri } } ?: emptyList() }
        Intent.ACTION_SEND_MULTIPLE ->
            IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                ?: intent.clipData?.let { clip -> (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri } }
                ?: emptyList()
        else -> emptyList()
    }

    private fun toast(text: String) =
        Toast.makeText(this, text, Toast.LENGTH_SHORT).show()
}
