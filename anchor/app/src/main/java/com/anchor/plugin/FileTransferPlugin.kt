package com.anchor.plugin

import androidx.compose.ui.graphics.toArgb

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.app.NotificationCompat
import com.anchor.R
import com.anchor.core.AnchorEvent
import com.anchor.core.AnchorMessage
import com.anchor.core.AnchorTarget
import com.anchor.core.FileTransferProtocol
import com.anchor.core.MessageBroker
import com.anchor.core.Plugin
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.channels.FileChannel
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.AnchorStream
import org.anchor.sdk.FilesProtocol

private const val TAG = "anchor.filetransfer"
private const val CHANNEL_ID = "anchor_filetransfer"
private const val HISTORY_CAP = 50

/** A transfer with no traffic for this long is dead (desktop vanished
 *  mid-send); its partial temp file is discarded. */
private const val STALE_AFTER_MS = 60_000L

/** Files read from the network at once, and files copied to Downloads at once.
 *  They are separate so slow storage never leaves incoming data in memory. */
private const val MAX_RECEIVING = 16
private const val MAX_SENDING = 16

/** How much of a received file is written at a time. Each write to Downloads is slow, however small. */
private const val WRITE_BUFFER_SIZE = 512 * 1024

/** How much of a file is read and sent at a time. */
private const val SEND_CHUNK_SIZE = 64 * 1024

/** Larger files wait this long for the PC to take them. Older versions may not answer. */
private const val SEND_AT_ONCE = 4L * 1024 * 1024
private const val OFFER_WAIT_MS = 2_000L

private const val REFUSED = "the PC refused it"

/** Files that finish within this long of each other share a notification. */
private const val NOTIFY_AFTER_MS = 500L

enum class TransferDirection { SENT, RECEIVED }

/** A recent transfer surfaced in the Files screen. [uri] (when non-null) is
 *  openable via ACTION_VIEW — the MediaStore item for received files, or the
 *  shared source URI for sent ones. */
data class TransferRecord(
    val name: String,
    val direction: TransferDirection,
    val sizeBytes: Long,
    val timestamp: Long,
    val uri: Uri?,
    val mime: String?,
)

/**
 * AirDrop-style file transfer — mirrors the desktop `FileTransferPlugin`.
 *
 * Inbound (desktop → phone): file_offer / file_chunk / file_complete are
 * streamed to a temp file via [FileTransferProtocol.Assembler], verified for
 * completeness + SHA-256, then published to shared Downloads.
 *
 * Outbound (phone → desktop): [sendFile] streams a shared content URI back as
 * the same three messages. Chunks use the broker's *suspending* send, so the
 * 64-slot SharedFlow provides backpressure — small chunks mean at most ~1 MB is
 * ever queued ahead of latency-sensitive input on the shared control channel.
 */
class FileTransferPlugin(
    private val broker: MessageBroker,
    private val context: Context,
) : Plugin {

    override val pluginId = "filetransfer"

    private var scope: CoroutineScope? = null
    @Volatile private var connection: Connection? = null
    private val sdkCapability: AnchorCapability? get() = connection?.capability

    /** What is still expected on one connection. Stream IDs repeat on the next one. */
    private class Connection(val capability: AnchorCapability) {
        val offers = ConcurrentHashMap<String, FilesProtocol.Offer>()
        val streams = ConcurrentHashMap<Long, CompletableDeferred<AnchorStream>>()
        /** Whether the PC takes each file being sent. */
        val decisions = ConcurrentHashMap<String, CompletableDeferred<Boolean>>()

        /** A stream and the record naming it can come in either order, so whichever is first adds it. */
        fun stream(id: Long): CompletableDeferred<AnchorStream> =
            streams.computeIfAbsent(id) { CompletableDeferred() }
    }

    fun attachSdkSession(capability: AnchorCapability) {
        onTransportStopped()
        connection = Connection(capability)
        Log.i(TAG, "SDK files capability attached (session=${capability.sessionId})")
    }

    /** Fails whatever can no longer arrive. Files that are already here are still saved. */
    fun onTransportStopped() {
        val ended = connection ?: return
        connection = null
        for (id in ended.offers.keys) {
            ended.offers.remove(id)?.let { reportResult(FileTransferProtocol.sanitize(it.filename), saved = false) }
        }
        val closed = IOException("the connection closed")
        ended.streams.values.forEach { it.completeExceptionally(closed) }
        ended.decisions.values.forEach { it.completeExceptionally(closed) }
    }
    private var listenJob: Job? = null
    private val incoming = HashMap<String, Incoming>()
    private val receivingSlots = Semaphore(MAX_RECEIVING)
    private val sendingSlots = Semaphore(MAX_SENDING)

    private val _history = MutableStateFlow<List<TransferRecord>>(emptyList())
    /** Recent transfers, newest first — observed by the Files screen. */
    val history: StateFlow<List<TransferRecord>> = _history.asStateFlow()

    private val sending = AtomicInteger()
    private val receiving = AtomicInteger()

    /** True while a file is being sent or received. */
    val isBusy: Boolean
        get() = sending.get() > 0 || receiving.get() > 0 || runCatching {
            val now = System.currentTimeMillis()
            incoming.values.any { now - it.lastActivityMs < STALE_AFTER_MS }
        }.getOrDefault(true)

    fun clearHistory() {
        _history.value = emptyList()
    }

    private fun record(rec: TransferRecord) {
        _history.update { (listOf(rec) + it).take(HISTORY_CAP) }
    }

    private class Incoming(
        val name: String,
        val temp: File,
        val out: FileOutputStream,
        val assembler: FileTransferProtocol.Assembler,
        var lastActivityMs: Long = System.currentTimeMillis(),
    )

    override fun start(scope: CoroutineScope) {
        this.scope = scope
        createChannel()
        listenJob = scope.launch {
            broker.events.collect { event ->
                val target = event.target
                if (target is AnchorTarget.Service && target.id == pluginId) {
                val msg = event.message
                    if (msg is AnchorMessage.Json) {
                        val json = runCatching { JSONObject(msg.payload) }.getOrNull()
                        if (json?.optString("type") == "sdk_sms_attachment") {
                            val partId = json.optLong("part_id", -1)
                            val transferId = json.optString("transfer_id").takeIf { it.isNotBlank() }
                            if (partId > 0) sendFile(Uri.parse("content://mms/part/$partId"), transferId)
                        } else handleIncoming(msg.payload)
                    }
                }
            }
        }
        scope.launch(Dispatchers.IO) { deleteLeftovers() }
        Log.i(TAG, "FileTransferPlugin started")
    }

    override fun stop() {
        listenJob?.cancel()
        listenJob = null
        incoming.values.forEach { runCatching { it.out.close() }; it.temp.delete() }
        incoming.clear()
        onTransportStopped()
    }

    /** Receives a peer-opened v2 in-band stream already validated by `AnchorSession.acceptStream()`. */
    fun onSdkStreamAccepted(accepted: org.anchor.sdk.AcceptedAnchorStream) {
        val connection = connection ?: return
        if (connection.capability.sessionId != accepted.capabilitySessionId) return
        connection.stream(accepted.stream.streamId).complete(accepted.stream)
    }

    suspend fun handleSdkEvent(event: AnchorSessionEvent) {
        val connection = connection ?: return
        val capability = connection.capability
        if (event !is AnchorSessionEvent.CapabilityRecord || event.capabilitySessionId != capability.sessionId) return
        when (event.typeUrl) {
            FilesProtocol.OFFER_TYPE_URL -> {
                val offer = runCatching { FilesProtocol.decodeOffer(event.payload) }.getOrNull()
                val valid = offer != null && offer.transferId.size == 16 &&
                    offer.sha256.size == 32 && offer.filename.isNotBlank()
                if (offer != null && valid) {
                    connection.offers[FileTransferProtocol.toHex(offer.transferId)] = offer
                }
                runCatching {
                    capability.sendRecord(
                        FilesProtocol.DECISION_TYPE_URL,
                        FilesProtocol.encodeDecision(offer?.transferId ?: ByteArray(0), valid),
                    )
                }.onFailure { error -> Log.w(TAG, "SDK file decision failed: ${error.message}") }
            }
            FilesProtocol.DECISION_TYPE_URL -> {
                val decision = runCatching { FilesProtocol.decodeDecision(event.payload) }.getOrNull() ?: return
                connection.decisions[FileTransferProtocol.toHex(decision.transferId)]?.complete(decision.accepted)
            }
            FilesProtocol.CONTENT_START_TYPE_URL -> {
                val start = runCatching { FilesProtocol.decodeContentStart(event.payload) }.getOrNull() ?: return
                val offer = connection.offers.remove(FileTransferProtocol.toHex(start.transferId))
                if (offer == null) {
                    Log.w(TAG, "Ignoring file content that was never offered")
                    return
                }
                // On its own coroutine, so a large file never holds up the control stream.
                val scope = scope ?: return reportResult(offer.filename, saved = false)
                receiving.incrementAndGet()
                scope.launch(Dispatchers.IO) {
                    receiveSdkFile(connection, offer, start.quicStreamId)
                }.invokeOnCompletion { receiving.decrementAndGet() }
            }
            // FileComplete adds nothing: the stream marks its own end, and the offer has the hash.
        }
    }

    private suspend fun receiveSdkFile(connection: Connection, offer: FilesProtocol.Offer, streamId: Long) {
        val name = FileTransferProtocol.sanitize(offer.filename)
        var stream: AnchorStream? = null
        try {
            stream = withTimeoutOrNull(STALE_AFTER_MS) { connection.stream(streamId).await() }
                ?: throw IOException("its data never came")
            receivingSlots.withPermit {
                var size = 0L
                val uri = saveToDownloads(name) { out ->
                    val assembler = FileTransferProtocol.Assembler(out, 0)
                    do {
                        val chunk = withTimeoutOrNull(STALE_AFTER_MS) { stream.receive() }
                            ?: throw IOException("its data stopped coming")
                        assembler.pushBytes(chunk.bytes)
                        size += chunk.bytes.size
                    } while (!chunk.finished)
                    val outcome = assembler.finish(FileTransferProtocol.toHex(offer.sha256))
                    if (outcome != FileTransferProtocol.Outcome.Complete) throw IOException("its checksum is wrong")
                }
                recordReceived(name, size, uri)
            }
            reportResult(name, saved = true)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            Log.w(TAG, "Could not receive \"$name\": ${error.message}")
            reportResult(name, saved = false)
        } finally {
            connection.streams.remove(streamId)
            stream?.discardIncoming()
        }
    }

    private val savedNames = mutableListOf<String>()
    private val failedNames = mutableListOf<String>()
    private val unsentNames = mutableListOf<String>()
    private var refused = false
    private var notifyJob: Job? = null

    private fun reportResult(name: String, saved: Boolean) =
        report { (if (saved) savedNames else failedNames).add(name) }

    private fun reportUnsent(name: String, refusedByPc: Boolean = false) = report {
        unsentNames.add(name)
        refused = refused || refusedByPc
    }

    /** Android shows an app's first 50 notifications only, so a burst gets one in total. */
    private fun report(add: () -> Unit) {
        synchronized(savedNames) {
            add()
            notifyJob?.cancel()
            notifyJob = scope?.launch {
                delay(NOTIFY_AFTER_MS)
                notifyResults()
            }
        }
    }

    private fun notifyResults() = synchronized(savedNames) {
        when (savedNames.size) {
            0 -> Unit
            1 -> notify("File received", "${savedNames.single()} saved to Downloads")
            else -> notify("${savedNames.size} files received", "Saved to Downloads")
        }
        when (failedNames.size) {
            0 -> Unit
            1 -> notify("File not received", failedNames.single())
            else -> notify("${failedNames.size} files not received", failedNames.take(20).joinToString())
        }
        if (unsentNames.isNotEmpty()) {
            val title = if (unsentNames.size == 1) "File not sent" else "${unsentNames.size} files not sent"
            val names = unsentNames.take(20).joinToString()
            notify(title, if (refused) "Too large for the PC, or its disk is full: $names" else names)
        }
        savedNames.clear()
        failedNames.clear()
        unsentNames.clear()
        refused = false
    }

    // ── Inbound: desktop → Downloads ─────────────────────────────────────

    private fun handleIncoming(payload: String) {
        val json = runCatching { JSONObject(payload) }.getOrNull() ?: return
        val transferId = json.optString("transfer_id").ifEmpty { return }
        reapStale(exclude = transferId)
        when (json.optString("type")) {
            "file_offer" -> beginIncoming(transferId, json)
            "file_chunk" -> appendChunk(transferId, json)
            "file_complete" -> finishIncoming(transferId, json)
        }
    }

    private fun beginIncoming(transferId: String, json: JSONObject) {
        val name = FileTransferProtocol.sanitize(json.optString("name", "file"))
        val chunks = json.optLong("chunks", 0)
        // Drop any stale transfer reusing this id.
        incoming.remove(transferId)?.let { runCatching { it.out.close() }; it.temp.delete() }
        try {
            val temp = File.createTempFile("anchor-ft-", ".part", context.cacheDir)
            val out = FileOutputStream(temp)
            incoming[transferId] = Incoming(
                name = name,
                temp = temp,
                out = out,
                assembler = FileTransferProtocol.Assembler(out, chunks),
            )
            Log.i(TAG, "Receiving \"$name\" ($chunks chunks) from desktop")
        } catch (e: Exception) {
            Log.e(TAG, "Cannot begin transfer $transferId: ${e.message}")
        }
    }

    /** Drops transfers with no traffic for [STALE_AFTER_MS] (runs on the single
     *  event-collect coroutine, so no synchronization needed). */
    private fun reapStale(exclude: String) {
        val now = System.currentTimeMillis()
        val stale = incoming.filterValues { now - it.lastActivityMs > STALE_AFTER_MS }
            .filterKeys { it != exclude }
        for ((id, inc) in stale) {
            Log.w(TAG, "\"${inc.name}\" stalled — discarding partial")
            runCatching { inc.out.close() }
            inc.temp.delete()
            incoming.remove(id)
        }
    }

    private fun appendChunk(transferId: String, json: JSONObject) {
        val inc = incoming[transferId] ?: return
        inc.lastActivityMs = System.currentTimeMillis()
        val data = json.optString("data").ifEmpty { return }
        try {
            inc.assembler.pushChunkB64(data)
        } catch (e: Exception) {
            Log.w(TAG, "Bad chunk for $transferId: ${e.message}")
        }
    }

    private fun finishIncoming(transferId: String, json: JSONObject) {
        val inc = incoming.remove(transferId) ?: return
        val outcome = runCatching { inc.assembler.finish(json.optString("sha256")) }
            .getOrElse {
                Log.w(TAG, "Finalize failed for \"${inc.name}\": ${it.message}")
                FileTransferProtocol.Outcome.ChecksumMismatch
            }
        runCatching { inc.out.close() }

        when (outcome) {
            is FileTransferProtocol.Outcome.Incomplete -> {
                Log.w(TAG, "\"${inc.name}\" incomplete (${outcome.received}/${outcome.expected}) — discarding")
                inc.temp.delete()
            }
            is FileTransferProtocol.Outcome.ChecksumMismatch -> {
                Log.w(TAG, "\"${inc.name}\" checksum mismatch — discarding")
                inc.temp.delete()
            }
            is FileTransferProtocol.Outcome.Complete -> {
                reportResult(inc.name, saved = publish(inc.temp, inc.name))
                inc.temp.delete()
            }
        }
    }

    private fun publish(temp: File, name: String): Boolean {
        val uri = runCatching { saveToDownloads(name) { out -> temp.inputStream().use { it.copyTo(out) } } }
            .onFailure { Log.e(TAG, "Cannot save \"$name\": ${it.message}") }
            .getOrNull() ?: return false
        recordReceived(name, temp.length(), uri)
        return true
    }

    /** Deletes the hidden, unfinished files of an Anchor that was killed. */
    private fun deleteLeftovers() {
        val runningFor = SystemClock.elapsedRealtime() - Process.getStartElapsedRealtime()
        val started = (System.currentTimeMillis() - runningFor) / 1000
        val unfinished = Bundle().apply {
            putInt(MediaStore.QUERY_ARG_MATCH_PENDING, MediaStore.MATCH_ONLY)
            putString(
                ContentResolver.QUERY_ARG_SQL_SELECTION,
                "${MediaStore.MediaColumns.OWNER_PACKAGE_NAME} = ? AND ${MediaStore.MediaColumns.DATE_ADDED} < ?",
            )
            putStringArray(ContentResolver.QUERY_ARG_SQL_SELECTION_ARGS, arrayOf(context.packageName, "$started"))
        }
        runCatching { context.contentResolver.delete(MediaStore.Downloads.EXTERNAL_CONTENT_URI, unfinished) }
            .onSuccess { if (it > 0) Log.i(TAG, "Deleted $it unfinished files") }
            .onFailure { Log.w(TAG, "Cannot delete unfinished files: ${it.message}") }
    }

    private fun recordReceived(name: String, size: Long, uri: Uri) {
        Log.i(TAG, "Saved \"$name\" to Downloads")
        record(
            TransferRecord(
                name = name,
                direction = TransferDirection.RECEIVED,
                sizeBytes = size,
                timestamp = System.currentTimeMillis(),
                uri = uri,
                mime = guessMime(name),
            )
        )
    }

    /** Saves what [write] writes in shared Downloads, where it's hidden until it's complete.
     *  Returns its MediaStore URI, openable via ACTION_VIEW. */
    private inline fun saveToDownloads(name: String, write: (OutputStream) -> Unit): Uri {
        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, name)
            put(MediaStore.Downloads.MIME_TYPE, guessMime(name))
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val item = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: throw IOException("cannot create it")
        try {
            val out = resolver.openOutputStream(item)
                ?: throw IllegalStateException("cannot open output stream")
            out.buffered(WRITE_BUFFER_SIZE).use { write(it) }
            values.clear()
            values.put(MediaStore.Downloads.IS_PENDING, 0)
            resolver.update(item, values, null, null)
            return item
        } catch (e: Exception) {
            // Never leave an invisible IS_PENDING orphan behind.
            resolver.delete(item, null, null)
            throw e
        }
    }

    // ── Outbound: share sheet → desktop ──────────────────────────────────

    /** Stream a shared content URI to the desktop. Safe to call off the UI thread.
     *  When [smsTransferId] is provided (MMS attachment flow), it is preserved as
     *  the filename hint so the desktop can correlate the Files transfer back to
     *  the SMS `unique_identifier` without changing the Files wire protocol. */
    fun sendFile(uri: Uri, smsTransferId: String? = null) {
        Log.i(TAG, "sendFile requested for $uri (sdk=${sdkCapability != null}, started=${scope != null})")
        val scope = this.scope
        if (scope == null) {
            Log.w(TAG, "sendFile before plugin started — ignoring")
            return
        }
        scope.launch(Dispatchers.IO) {
            val connection = connection
            if (connection != null) {
                sending.incrementAndGet()
                try {
                    sendFileSdk(uri, connection, smsTransferId)
                } finally {
                    sending.decrementAndGet()
                }
                return@launch
            }
            val resolver = context.contentResolver
            val name = FileTransferProtocol.sanitize(queryName(uri) ?: "file")
            val size = querySize(uri)
            val transferId = "ph-${System.nanoTime()}"

            broker.sendSuspend(device(JSONObject().apply {
                put("plugin_id", pluginId)
                put("type", "file_offer")
                put("transfer_id", transferId)
                put("name", name)
                put("size", size)
                put("chunks", FileTransferProtocol.chunkCount(size))
            }))

            val digest = MessageDigest.getInstance("SHA-256")
            var seq = 0L
            var total = 0L
            try {
                resolver.openInputStream(uri)?.use { input ->
                    val buf = ByteArray(FileTransferProtocol.CHUNK_SIZE)
                    while (true) {
                        val n = readFully(input, buf)
                        if (n <= 0) break
                        total += n
                        digest.update(buf, 0, n)
                        val data = FileTransferProtocol.encodeChunk(buf, 0, n)
                        broker.sendSuspend(device(JSONObject().apply {
                            put("plugin_id", pluginId)
                            put("type", "file_chunk")
                            put("transfer_id", transferId)
                            put("seq", seq)
                            put("data", data)
                        }))
                        seq++
                    }
                } ?: run {
                    Log.e(TAG, "Cannot open $uri for reading")
                    return@launch
                }
            } catch (e: Exception) {
                Log.e(TAG, "sendFile failed for \"$name\": ${e.message}")
                return@launch
            }

            broker.sendSuspend(device(JSONObject().apply {
                put("plugin_id", pluginId)
                put("type", "file_complete")
                put("transfer_id", transferId)
                put("sha256", FileTransferProtocol.toHex(digest.digest()))
            }))
            Log.i(TAG, "Sent \"$name\" to desktop ($seq chunks)")
            record(
                TransferRecord(
                    name = name,
                    direction = TransferDirection.SENT,
                    sizeBytes = total,
                    timestamp = System.currentTimeMillis(),
                    uri = uri,
                    mime = guessMime(name),
                )
            )
        }
    }

    /** Reliable SDK transfer: typed offer/control records plus a bound QUIC stream.
     *  When [smsTransferId] is set, the offer filename is derived from it (preserving
     *  the original extension) so the desktop's pending-attachment map can claim the
     *  correct SMS row even with concurrent requests. */
    private suspend fun sendFileSdk(uri: Uri, connection: Connection, smsTransferId: String? = null) {
        val sdk = connection.capability
        val rawName = queryName(uri) ?: "file"
        val smsHint = smsTransferId?.let { FileTransferProtocol.sanitize(it) }
        val name = when {
            smsHint != null && smsHint.isNotBlank() -> {
                val origExt = rawName.substringAfterLast('.', "").takeIf { it.isNotEmpty() && rawName.contains('.') }
                    ?: guessExtensionFromUri(uri)
                if (origExt != null && !smsHint.contains('.')) "$smsHint.$origExt" else smsHint
            }
            else -> FileTransferProtocol.sanitize(rawName)
        }
        val id = ByteArray(16).also { java.security.SecureRandom().nextBytes(it) }
        val decision = CompletableDeferred<Boolean>()
        connection.decisions[FileTransferProtocol.toHex(id)] = decision
        var source: Source? = null
        var unfinished: AnchorStream? = null
        try {
            // Before waiting for a turn: permission to read a shared file ends soon after sharing it.
            val file = Source(context.contentResolver.openInputStream(uri) ?: throw IOException("cannot open it"))
            source = file
            sendingSlots.withPermit {
                file.prepare(context.cacheDir)
                Log.i(TAG, "SDK file offer name=$name bytes=${file.size}")
                sdk.sendRecord(FilesProtocol.OFFER_TYPE_URL, FilesProtocol.encodeOffer(id, name, guessMime(name), file.size, file.sha256))
                if (file.size > SEND_AT_ONCE && withTimeoutOrNull(OFFER_WAIT_MS) { decision.await() } == false) {
                    throw IOException(REFUSED)
                }
                val stream = sdk.openFileStream(FilesProtocol.CONTENT_STREAM_TYPE_URL).also { unfinished = it }
                sdk.sendRecord(FilesProtocol.CONTENT_START_TYPE_URL, FilesProtocol.encodeContentStart(id, stream.streamId))
                sendContent(stream, file, decision)
                stream.awaitAcknowledged()
                unfinished = null
            }
            sdk.sendRecord(FilesProtocol.COMPLETE_TYPE_URL, FilesProtocol.encodeComplete(id, file.sha256))
            // A busy PC can take a while to answer. This ends with the connection.
            if (!decision.await()) throw IOException(REFUSED)
            Log.i(TAG, "Sent \"$name\" through Anchor SDK (${file.size} bytes)")
            record(TransferRecord(name, TransferDirection.SENT, file.size, System.currentTimeMillis(), uri, guessMime(name)))
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            // The PC also stops the stream when it refuses, which can be noticed first.
            val refusedByPc = runCatching { withTimeoutOrNull(1_000) { decision.await() } }.getOrNull() == false
            Log.e(TAG, "SDK file send failed for \"$name\": ${error.message}")
            reportUnsent(name, refusedByPc)
        } finally {
            unfinished?.abort()
            connection.decisions.remove(FileTransferProtocol.toHex(id))
            source?.close()
        }
    }

    /** A file to send. It's opened once, as some apps make different data each time. */
    private class Source(var input: InputStream) {
        private var copy: File? = null
        var size = 0L
            private set
        lateinit var sha256: ByteArray
            private set

        /** Reads it for its size and checksum, then goes back to the start. What can't go back is copied. */
        fun prepare(cache: File) {
            val file = seekable(input)
            val start = file?.position() ?: 0
            if (file == null) copy = File.createTempFile("anchor-sdk-send-", ".part", cache)
            val digest = MessageDigest.getInstance("SHA-256")
            val buffer = ByteArray(SEND_CHUNK_SIZE)
            copy?.outputStream().use { out ->
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    digest.update(buffer, 0, count)
                    out?.write(buffer, 0, count)
                    size += count
                }
            }
            sha256 = digest.digest()
            if (file != null) {
                file.position(start)
            } else {
                input.close()
                input = copy!!.inputStream()
            }
        }

        /** Subclasses can keep a position of their own, so only plain files count. */
        private fun seekable(input: InputStream): FileChannel? {
            if (input.javaClass != ParcelFileDescriptor.AutoCloseInputStream::class.java &&
                input.javaClass != FileInputStream::class.java
            ) return null
            return runCatching {
                (input as FileInputStream).channel.also { it.position(it.position()) }
            }.getOrNull()
        }

        fun close() {
            runCatching { input.close() }
            copy?.delete()
        }
    }

    /** Sends [source], and marks the end only when it's still what was offered. */
    private suspend fun sendContent(stream: AnchorStream, source: Source, decision: CompletableDeferred<Boolean>) {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(SEND_CHUNK_SIZE)
        var left = source.size
        do {
            if (decision.isCompleted && !decision.await()) throw IOException(REFUSED)
            val count = readFully(source.input, buffer)
            digest.update(buffer, 0, count)
            left -= count
            val last = left <= 0
            val unchanged = when {
                last -> left == 0L && source.input.read() < 0 && digest.digest().contentEquals(source.sha256)
                else -> count == buffer.size
            }
            if (!unchanged) throw IOException("it changed while it was being sent")
            stream.sendWhenRoom(if (count == buffer.size) buffer else buffer.copyOf(count), finish = last)
        } while (!last)
    }

    // ── Helpers ──────────────────────────────────────────────────────────

    private fun device(json: JSONObject) =
        AnchorEvent(AnchorTarget.Device, AnchorMessage.Json(json.toString()))

    private fun queryName(uri: Uri): String? {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
            ?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) return c.getString(idx)
                }
            }
        return uri.lastPathSegment
    }

    private fun querySize(uri: Uri): Long {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)
            ?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(OpenableColumns.SIZE)
                    if (idx >= 0 && !c.isNull(idx)) return c.getLong(idx)
                }
            }
        return -1
    }

    private fun readFully(input: InputStream, buf: ByteArray): Int {
        var off = 0
        while (off < buf.size) {
            val r = input.read(buf, off, buf.size - off)
            if (r < 0) break
            off += r
        }
        return off
    }

    private fun guessMime(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
            ?: "application/octet-stream"
    }

    private fun guessExtensionFromUri(uri: Uri): String? {
        return try {
            val mime = context.contentResolver.getType(uri) ?: return null
            MimeTypeMap.getSingleton().getExtensionFromMimeType(mime)
        } catch (_: Exception) { null }
    }

    private fun createChannel() {
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channel = NotificationChannel(
            CHANNEL_ID,
            "File transfers",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply { description = "Files received from your computer" }
        nm.createNotificationChannel(channel)
    }

    private fun notify(title: String, text: String) {
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val n = NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_anchor)
            .setColor(com.anchor.ui.theme.ActiveAnchorPalette.accent.toArgb())
            .setContentTitle(title)
            .setContentText(text)
            .setAutoCancel(true)
            .build()
        nm.notify(System.nanoTime().toInt(), n)
    }
}
