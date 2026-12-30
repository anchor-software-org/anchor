package com.anchor.plugin

import android.app.Application
import android.app.NotificationManager
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.ContextWrapper
import android.database.Cursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import androidx.test.platform.app.InstrumentationRegistry
import com.anchor.core.MessageBroker
import com.google.protobuf.ByteString
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.atomic.AtomicLong
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.anchor.sdk.AcceptedQuicConnection
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.FilesProtocol
import org.anchor.sdk.QuicConnectRequest
import org.anchor.sdk.QuicEvent
import org.anchor.sdk.QuicTransport
import org.anchor.sdk.SessionIdentity
import org.anchor.sdk.StreamHeaderFraming
import org.anchor.sdk.v2.CapabilityRecord
import org.anchor.sdk.v2.ControlEnvelope
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.PeerDisplayInfo
import org.anchor.sdk.v2.ProtocolVersion
import org.anchor.sdk.v2.SessionHello
import org.anchor.sdk.v2.SessionReady
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

private const val CONTROL_STREAM = 0L
private const val FILES_CAPABILITY = 1L

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class FileTransferPluginTest {
    private val context = GrantingContext(InstrumentationRegistry.getInstrumentation().targetContext)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val transport = FakeTransport()
    private val plugin = FileTransferPlugin(MessageBroker(), context)
    private lateinit var downloads: FakeDownloads
    private lateinit var session: AnchorSession
    private lateinit var capability: AnchorCapability

    @Before
    fun connect() = runBlocking {
        downloads = Robolectric.buildContentProvider(FakeDownloads::class.java)
            .create(MediaStore.AUTHORITY).get()
        val version = ProtocolVersion.newBuilder().setMajor(2)
        transport.control(
            ControlEnvelope.newBuilder().setSessionHello(
                SessionHello.newBuilder().setProtocolVersion(version)
                    .setNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(ByteArray(32) { 9 })))
                    .setDisplay(PeerDisplayInfo.newBuilder().setDisplayName("desktop").setDeviceKindValue(1)),
            ),
            preface = "ANCR".toByteArray() + byteArrayOf(2, 0),
        )
        transport.control(
            ControlEnvelope.newBuilder().setSessionReady(SessionReady.newBuilder().setProtocolVersion(version)),
        )
        session = AnchorSession.accept(
            AcceptedQuicConnection(transport, ByteArray(32), CONTROL_STREAM),
            SessionIdentity(ByteArray(32) { 1 }, "phone", 2, listOf(FilesProtocol.endpointAdvertisement())),
        )
        plugin.start(scope)
        capability = session.acceptCapability(1, FILES_CAPABILITY, FilesProtocol.ENDPOINT_ID, FilesProtocol.CAPABILITY_NAME, 1)
        plugin.attachSdkSession(capability)
    }

    @After
    fun disconnect() {
        plugin.onTransportStopped()
        session.close()
        scope.cancel()
    }

    @Test
    fun everyFileInABurstArrivesIntact() = runBlocking {
        routeLikeNetworkPlugin()
        val files = (1..500).map { TestFile(it, Random(it).nextBytes(20_000)) }
        for (file in files) {
            // Lost packets can put the start record ahead of its stream.
            if (file.number % 10 != 0) transport.sendContent(file)
            transport.sendRecords(file)
            if (file.number % 10 == 0) transport.sendContent(file)
            delay(1)
        }

        waitUntil { downloads.finished().size == files.size && !plugin.isBusy }

        val saved = downloads.finished()
        assertEquals(files.size, saved.size)
        for (file in files) assertArrayEquals(file.name, file.bytes, saved[file.name])
        assertNothingLeftBehind()
    }

    @Test
    fun aFileArrivesWhenItsStartRecordIsHandledBeforeItsStream() = runBlocking {
        val file = TestFile(1, Random(1).nextBytes(100_000))
        transport.sendRecords(file)
        repeat(3) { plugin.handleSdkEvent(session.nextEvent()) }
        transport.sendContent(file)
        plugin.onSdkStreamAccepted(session.acceptStream())

        waitUntil { downloads.finished().isNotEmpty() }

        assertArrayEquals(file.bytes, downloads.finished()[file.name])
    }

    @Test
    fun filesThatFailAreReportedAndLeaveNothingBehind() = runBlocking {
        routeLikeNetworkPlugin()
        val damaged = TestFile(1, Random(1).nextBytes(1_000))
        transport.sendRecords(damaged)
        transport.sendContent(damaged, bytes = ByteArray(1_000))
        // More than are written at once, so none may keep a place for good.
        val unfinished = (2..40).map { TestFile(it, Random(it).nextBytes(1_000)) }
        for (file in unfinished) {
            transport.sendRecords(file)
            if (file.number % 2 == 0) transport.sendContent(file, finished = false)
        }
        waitUntil { plugin.isBusy }
        delay(200)
        plugin.onTransportStopped()
        session.close()

        waitUntil { !plugin.isBusy && notifications().isNotEmpty() }

        assertFalse(plugin.isBusy)
        assertEquals(listOf("40 files not received"), notifications())
        assertTrue(downloads.finished().isEmpty())
        assertNothingLeftBehind()
    }

    @Test
    fun aRefusedFileIsReportedAndLeavesNothingBehind() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = false
        plugin.sendFile(source("huge.bin", ByteArray(500_000)))

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }

        assertEquals(listOf("File not sent"), notifications())
        assertTrue(plugin.history.value.isEmpty())
        assertNothingLeftBehind()
    }

    @Test
    fun anAcceptedFileIsListedAsSent() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        plugin.sendFile(source("fine.bin", ByteArray(500_000)))

        waitUntil { plugin.history.value.isNotEmpty() && !plugin.isBusy }

        assertEquals(listOf("fine.bin" to 500_000L), plugin.history.value.map { it.name to it.sizeBytes })
        assertTrue(notifications().isEmpty())
        assertNothingLeftBehind()
    }

    @Test
    fun filesOfEverySizeAreSentIntact() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        val files = listOf(0, 1, 65_535, 65_536, 65_537, 300_000).associate { "file-$it.bin" to Random(it).nextBytes(it) }
        for ((name, bytes) in files) plugin.sendFile(source(name, bytes))

        waitUntil { plugin.history.value.size == files.size && !plugin.isBusy }

        assertEquals(files.size, plugin.history.value.size)
        val sent = transport.sent()
        for ((name, bytes) in files) assertArrayEquals(name, bytes, sent[name])
        assertNothingLeftBehind()
    }

    @Test
    fun aFileMadeWhenItsOpenedIsSent() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        val opened = AtomicLong()
        val versions = List(2) { Random(it).nextBytes(300_000) }
        plugin.sendFile(source("export.zip") { versions[opened.getAndIncrement().toInt()].inputStream() })

        waitUntil { plugin.history.value.isNotEmpty() && !plugin.isBusy }

        assertArrayEquals(versions[0], transport.sent()["export.zip"])
        assertNothingLeftBehind()
    }

    @Test
    fun aFileOnDiskIsSentWithoutACopy() = runBlocking {
        routeLikeNetworkPlugin()
        val bytes = Random(1).nextBytes(5_000_000)
        val file = onDisk(bytes)
        plugin.sendFile(source("video.mp4") { openOnDisk(file) })

        waitUntil { transport.offered() == 1 }
        assertNothingLeftBehind()
        transport.answer(true)
        waitUntil { plugin.history.value.isNotEmpty() && !plugin.isBusy }

        assertArrayEquals(bytes, transport.sent()["video.mp4"])
    }

    @Test
    fun aFileThatChangesWhileItsSentIsNotSent() = runBlocking {
        routeLikeNetworkPlugin()
        val changes = listOf(ByteArray(5_000_000) { 1 }, ByteArray(4_500_000), ByteArray(5_500_000), ByteArray(0))
        val files = changes.map { onDisk(ByteArray(5_000_000)) }
        files.forEachIndexed { index, file -> plugin.sendFile(source("changed-$index.bin") { openOnDisk(file) }) }
        waitUntil { transport.offered() == 4 }
        files.zip(changes).forEach { (file, changed) -> file.writeBytes(changed) }
        transport.answer(true)

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }

        assertEquals(listOf("4 files not sent"), notifications())
        assertTrue(plugin.history.value.isEmpty())
        assertTrue(transport.sent().isEmpty())
        assertEquals(4, transport.aborted.size)
        assertNothingLeftBehind()
    }

    @Test
    fun manySharedFilesAreOpenedBeforePermissionEnds() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        transport.room = CompletableDeferred()
        val opened = AtomicLong()
        val sources = List(40) { index ->
            source("$index.jpg") { opened.incrementAndGet(); ByteArray(1_000).inputStream() }
        }
        sources.forEach { plugin.sendFile(it) }

        waitUntil { opened.get() == 40L }
        assertEquals("opened while others are being sent", 40L, opened.get())

        transport.room!!.complete(Unit)
        waitUntil { plugin.history.value.size == 40 && !plugin.isBusy }
        assertEquals("sent", 40, transport.sent().size)
        assertNothingLeftBehind()
    }

    @Test
    fun aSharedAlbumIsSentAfterTheShareScreenCloses() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        val album = List(100) { shared("$it.jpg", ByteArray(1_000)) }

        // The same photo can be picked twice.
        plugin.sendShared(album + album.first())
        context.closeShareScreen()

        waitUntil { transport.opened() == 101 && !plugin.isBusy }
        assertEquals(emptyList<String>(), notifications())
        assertEquals(100, transport.sent().size)
        assertEquals("sent, including the repeated one", 101, transport.opened())
        assertNothingLeftBehind()
        assertEquals("still readable", emptySet<Uri>(), context.kept())
    }

    @Test
    fun filesThatCannotBeReadAreReportedAndTheRestAreSent() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        val gone = source("gone.jpg") { throw SecurityException("no access") }
        plugin.sendShared(listOf(gone, shared("fine.jpg", ByteArray(1_000))))
        context.closeShareScreen()

        waitUntil { notifications().isNotEmpty() && plugin.history.value.isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertEquals(setOf("fine.jpg"), transport.sent().keys)
        assertEquals(emptySet<Uri>(), context.kept())
    }

    @Test
    fun anAlbumCutOffByADisconnectIsReportedAndTheNextOneIsSent() = runBlocking {
        routeLikeNetworkPlugin()
        val closed = AtomicLong()
        val photo = ByteArray(5_000_000)
        val album = List(40) { index ->
            shared("$index.jpg") {
                object : ByteArrayInputStream(photo) {
                    override fun close() { closed.incrementAndGet() }
                }
            }
        }
        plugin.sendShared(album)
        context.closeShareScreen()
        waitUntil { transport.offered() >= 16 }
        plugin.onTransportStopped()

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("40 files not sent"), notifications())
        assertEquals("closed", 40L, closed.get())
        assertEquals(emptySet<Uri>(), context.kept())
        assertNothingLeftBehind()

        plugin.attachSdkSession(capability)
        transport.decision = true
        plugin.sendShared(listOf(shared("next.jpg", ByteArray(1_000))))
        context.closeShareScreen()
        waitUntil { transport.sent().containsKey("next.jpg") }
        assertTrue(transport.sent().containsKey("next.jpg"))
    }

    @Test
    fun aFileSharedBeforeThePcIsReadyIsReported() = runBlocking {
        plugin.onTransportStopped()
        plugin.sendShared(listOf(shared("early.jpg", ByteArray(1_000))))

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertTrue(plugin.history.value.isEmpty())
        assertEquals(emptySet<Uri>(), context.kept())
    }

    @Test
    fun aFileThatNeverFullyArrivesIsNotListedAsSent() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = true
        transport.acknowledged = CompletableDeferred()
        plugin.sendFile(source("photo.jpg", ByteArray(1_000)))
        waitUntil { transport.sent().isNotEmpty() }
        delay(100)
        assertTrue(plugin.isBusy)
        assertTrue(plugin.history.value.isEmpty())

        transport.acknowledged!!.completeExceptionally(IllegalStateException("the connection closed"))

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertTrue(plugin.history.value.isEmpty())
    }

    @Test
    fun aFileIsOnlyListedAsSentOnceThePcAnswers() = runBlocking {
        routeLikeNetworkPlugin()
        plugin.sendFile(source("late.bin", ByteArray(1_000)))
        waitUntil { transport.sent().isNotEmpty() }
        delay(5_500)
        assertTrue(plugin.isBusy)
        assertTrue(plugin.history.value.isEmpty())

        transport.answer(false)

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertTrue(plugin.history.value.isEmpty())
    }

    @Test
    fun aLargeFileIsOnlySentOnceThePcTakesIt() = runBlocking {
        routeLikeNetworkPlugin()
        transport.decision = false
        plugin.sendFile(source("huge.bin", ByteArray(5_000_000)))
        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertEquals(0, transport.opened())

        transport.decision = true
        plugin.sendFile(source("large.bin", ByteArray(5_000_000)))
        waitUntil { plugin.history.value.isNotEmpty() && !plugin.isBusy }
        assertEquals(5_000_000, transport.sent()["large.bin"]?.size)
    }

    @Test
    fun aLargeFileIsSentAnywayWhenThePcDoesNotAnswer() = runBlocking {
        routeLikeNetworkPlugin()
        plugin.sendFile(source("large.bin", ByteArray(5_000_000)))

        waitUntil { transport.sent().isNotEmpty() }

        assertEquals(5_000_000, transport.sent()["large.bin"]?.size)
    }

    @Test
    fun aLargeFileStopsWaitingWhenTheConnectionEnds() = runBlocking {
        routeLikeNetworkPlugin()
        plugin.sendFile(source("large.bin", ByteArray(5_000_000)))
        waitUntil { transport.offered() == 1 }
        plugin.onTransportStopped()

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }

        assertEquals(listOf("File not sent"), notifications())
        assertEquals(0, transport.opened())
    }

    @Test
    fun aSenderWaitingForRoomStopsWhenItsStreamFails() = runBlocking {
        routeLikeNetworkPlugin()
        transport.room = CompletableDeferred()
        plugin.sendFile(source("stuck.bin", ByteArray(500_000)))
        waitUntil { transport.waiting.get() == 1L }
        assertTrue(plugin.isBusy)

        transport.sendError = "MsQuic stream send failed"
        transport.room!!.complete(Unit)

        waitUntil { notifications().isNotEmpty() && !plugin.isBusy }
        assertEquals(listOf("File not sent"), notifications())
        assertEquals(1, transport.aborted.size)
        assertNothingLeftBehind()
    }

    /** A file that can be read only while the share screen is open, or while Anchor keeps its permission. */
    private fun shared(name: String, open: () -> InputStream): Uri {
        val uri = Uri.parse("content://test/$name")
        context.share(uri)
        return source(name) {
            if (!context.canRead(uri)) throw SecurityException("no access to $uri")
            open()
        }
    }

    private fun shared(name: String, bytes: ByteArray): Uri = shared(name) { bytes.inputStream() }

    private fun source(name: String, bytes: ByteArray): Uri = source(name) { bytes.inputStream() }

    private fun onDisk(bytes: ByteArray) = File.createTempFile("source-", null, context.filesDir).apply { writeBytes(bytes) }

    /** As Android opens a file that another app shares. */
    private fun openOnDisk(file: File): InputStream = ParcelFileDescriptor.AutoCloseInputStream(
        ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY),
    )
    private fun source(name: String, open: () -> InputStream): Uri = Uri.parse("content://test/$name").also {
        shadowOf(context.contentResolver).registerInputStreamSupplier(it, open)
    }

    private fun routeLikeNetworkPlugin() {
        scope.launch { while (true) plugin.onSdkStreamAccepted(session.acceptStream()) }
        scope.launch { while (true) plugin.handleSdkEvent(session.nextEvent()) }
    }

    private fun assertNothingLeftBehind() {
        assertEquals(emptyList<String>(), context.cacheDir.list().orEmpty().filter { it.startsWith("anchor-") })
        assertEquals(0L, session.queueMetrics().streamQueueBytes)
    }

    private fun notifications(): List<String> {
        val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        return shadowOf(manager).allNotifications.map { it.extras.getString("android.title").orEmpty() }
    }

    private suspend fun waitUntil(condition: () -> Boolean) {
        withTimeoutOrNull(15_000) { while (!condition()) delay(20) }
    }
}

/** Gives and takes back permission to read shared files as Android does. */
private class GrantingContext(base: Context) : ContextWrapper(base) {
    private val shared = mutableSetOf<Uri>()
    private val kept = mutableSetOf<Uri>()

    @Synchronized fun share(uri: Uri) { shared += uri }
    @Synchronized fun closeShareScreen() = shared.clear()
    @Synchronized fun canRead(uri: Uri) = uri in shared || uri in kept
    @Synchronized fun kept(): Set<Uri> = kept.toSet()

    @Synchronized
    override fun grantUriPermission(toPackage: String, uri: Uri, modeFlags: Int) {
        if (!canRead(uri)) throw SecurityException("no access to $uri")
        kept += uri
    }

    @Synchronized
    override fun revokeUriPermission(targetPackage: String, uri: Uri, modeFlags: Int) {
        kept -= uri
    }
}

private class TestFile(val number: Int, val bytes: ByteArray) {
    val name = "file-$number.bin"
    val streamId = number * 4L
    val transferId = ByteArray(16) { (number shr (it * 8 % 32)).toByte() }
    val sha256: ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)
}

private class FakeTransport : QuicTransport {
    private val incoming = ConcurrentLinkedQueue<QuicEvent>()
    private val nextStream = AtomicLong(1)

    /** The PC's answer to each file it's offered, if any. */
    @Volatile var decision: Boolean? = null

    /** When set, file data waits for it. */
    @Volatile var room: CompletableDeferred<Unit>? = null
    @Volatile var sendError: String? = null

    /** When set, files are only acknowledged once it completes. */
    @Volatile var acknowledged: CompletableDeferred<Unit>? = null
    val waiting = AtomicLong()
    val aborted = ConcurrentLinkedQueue<Long>()

    private val names = ConcurrentHashMap<ByteString, String>()
    private val streams = ConcurrentHashMap<Long, String>()
    private val content = ConcurrentHashMap<Long, ByteArrayOutputStream>()
    private val finished = ConcurrentHashMap.newKeySet<Long>()

    fun offered() = names.size

    /** Answers every file offered so far. */
    fun answer(accepted: Boolean) = names.keys.forEach {
        record(FilesProtocol.DECISION_TYPE_URL, FilesProtocol.encodeDecision(it.toByteArray(), accepted))
    }

    fun opened() = content.size

    /** Files sent to the PC in full. */
    fun sent(): Map<String, ByteArray> = finished.associate { streams.getValue(it) to content.getValue(it).toByteArray() }

    fun control(envelope: ControlEnvelope.Builder, preface: ByteArray = byteArrayOf()) {
        val out = ByteArrayOutputStream().apply { write(preface) }
        envelope.build().writeDelimitedTo(out)
        incoming += QuicEvent.StreamData(CONTROL_STREAM, out.toByteArray(), false)
    }

    fun sendRecords(file: TestFile) {
        record(
            FilesProtocol.OFFER_TYPE_URL,
            FilesProtocol.encodeOffer(file.transferId, file.name, "", file.bytes.size.toLong(), file.sha256),
        )
        record(
            FilesProtocol.CONTENT_START_TYPE_URL,
            FilesProtocol.encodeContentStart(file.transferId, file.streamId),
        )
        record(FilesProtocol.COMPLETE_TYPE_URL, FilesProtocol.encodeComplete(file.transferId, file.sha256))
    }

    fun sendContent(file: TestFile, bytes: ByteArray = file.bytes, finished: Boolean = true) {
        val header = StreamHeaderFraming.encode(FILES_CAPABILITY, FilesProtocol.CONTENT_STREAM_TYPE_URL)
        incoming += QuicEvent.StreamData(file.streamId, header, false)
        val half = bytes.size / 2
        incoming += QuicEvent.StreamData(file.streamId, bytes.copyOf(half), false)
        incoming += QuicEvent.StreamData(file.streamId, bytes.copyOfRange(half, bytes.size), finished)
    }

    private fun record(typeUrl: String, payload: ByteArray) = control(
        ControlEnvelope.newBuilder().setCapabilityRecord(
            CapabilityRecord.newBuilder().setCapabilitySessionId(FILES_CAPABILITY)
                .setTypeUrl(typeUrl).setPayload(ByteString.copyFrom(payload)),
        ),
    )

    override fun poll(): List<QuicEvent> = generateSequence { incoming.poll() }.toList()
    override fun connect(request: QuicConnectRequest) = Unit
    override fun openBidirectionalStream(): Long = nextStream.getAndAdd(4)
    override fun sendStream(streamId: Long, bytes: ByteArray, finish: Boolean) {
        if (streamId != CONTROL_STREAM) {
            // The first write is the stream's header.
            val file = content[streamId] ?: return Unit.also { content[streamId] = ByteArrayOutputStream() }
            sendError?.let { error(it) }
            file.write(bytes)
            if (finish) finished += streamId
            return
        }
        // The handshake starts with a preface.
        if (bytes.first() == 'A'.code.toByte()) return
        val sent = ControlEnvelope.parseDelimitedFrom(bytes.inputStream()).capabilityRecord
        if (sent.typeUrl == FilesProtocol.CONTENT_START_TYPE_URL) {
            val start = FilesProtocol.decodeContentStart(sent.payload.toByteArray())
            streams[start.quicStreamId] = names.getValue(ByteString.copyFrom(start.transferId))
        }
        if (sent.typeUrl != FilesProtocol.OFFER_TYPE_URL) return
        val offer = FilesProtocol.decodeOffer(sent.payload.toByteArray())
        names[ByteString.copyFrom(offer.transferId)] = offer.filename
        val accepted = decision ?: return
        record(FilesProtocol.DECISION_TYPE_URL, FilesProtocol.encodeDecision(offer.transferId, accepted))
    }
    override suspend fun awaitSendRoom(streamId: Long) {
        waiting.incrementAndGet()
        room?.await()
    }
    override suspend fun awaitAcknowledged(streamId: Long) {
        acknowledged?.await()
    }
    override fun abortStream(streamId: Long) {
        aborted += streamId
    }
    override fun sendDatagram(bytes: ByteArray) = Unit
    override fun close() = Unit
}

/** Stands in for the system's Downloads. */
class FakeDownloads : ContentProvider() {
    private class Item(val name: String, val file: File) {
        @Volatile var pending = true
    }

    private val nextId = AtomicLong()
    private val items = ConcurrentHashMap<Long, Item>()

    fun finished(): Map<String, ByteArray> =
        items.values.filter { !it.pending }.associate { it.name to it.file.readBytes() }

    override fun insert(uri: Uri, values: ContentValues?): Uri {
        val id = nextId.incrementAndGet()
        val file = File.createTempFile("download-", null, context!!.filesDir)
        items[id] = Item(values!!.getAsString(MediaStore.Downloads.DISPLAY_NAME), file)
        return Uri.withAppendedPath(uri, id.toString())
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
        ParcelFileDescriptor.open(item(uri)!!.file, ParcelFileDescriptor.MODE_READ_WRITE)

    override fun update(uri: Uri, values: ContentValues?, where: String?, args: Array<String>?): Int {
        item(uri)!!.pending = false
        return 1
    }

    override fun delete(uri: Uri, where: String?, args: Array<String>?): Int =
        if (items.remove(uri.lastPathSegment!!.toLong()) == null) 0 else 1

    private fun item(uri: Uri) = items[uri.lastPathSegment!!.toLong()]

    override fun onCreate() = true
    override fun getType(uri: Uri): String? = null
    override fun query(
        uri: Uri, projection: Array<String>?, selection: String?, args: Array<String>?, order: String?,
    ): Cursor? = null
}
