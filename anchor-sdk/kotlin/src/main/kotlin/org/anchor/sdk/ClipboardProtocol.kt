package org.anchor.sdk

import com.google.protobuf.ByteString
import org.anchor.sdk.v2.NodeId
import org.anchor.sdk.v2.CapabilityAdvertisement
import org.anchor.sdk.v2.EndpointAdvertisement
import org.anchor.sdk.v2.capabilities.clipboard.ClipboardClear
import org.anchor.sdk.v2.capabilities.clipboard.ClipboardPublish

/** Canonical v1 clipboard capability names and protobuf helpers. */
object ClipboardProtocol {
    const val ENDPOINT_ID = "io.anchor.desktop"
    const val CAPABILITY_NAME = "org.anchor.clipboard"
    const val CAPABILITY_MAJOR = 1
    const val PUBLISH_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardPublish"
    const val CLEAR_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardClear"

    const val INLINE_PNG_BYTES = 900 * 1024
    const val MAX_PNG_BYTES = 64 * 1024 * 1024
    const val PNG_STREAM_TYPE_URL =
        "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardPngStream"

    fun sendStream(capability: AnchorCapability, revision: Long, png: ByteArray) {
        require(png.size > INLINE_PNG_BYTES && isValidPng(png))
        val header = java.nio.ByteBuffer.allocate(44).putLong(revision).putInt(png.size)
            .put(java.security.MessageDigest.getInstance("SHA-256").digest(png))
        val stream = capability.openStream(PNG_STREAM_TYPE_URL)
        stream.send(header.array())
        for (offset in png.indices step 65536) {
            val end = minOf(offset + 65536, png.size)
            stream.send(png.copyOfRange(offset, end), finish = end == png.size)
        }
    }

    suspend fun receiveStream(peer: ByteArray, receive: suspend () -> AnchorStreamData): Publication {
        val header = java.nio.ByteBuffer.allocate(44)
        var body: java.nio.ByteBuffer? = null
        do {
            val chunk = receive()
            val n = minOf(header.remaining(), chunk.bytes.size)
            header.put(chunk.bytes, 0, n)
            if (!header.hasRemaining()) {
                if (body == null) {
                    val size = header.getInt(8)
                    require(size in (INLINE_PNG_BYTES + 1)..MAX_PNG_BYTES)
                    body = java.nio.ByteBuffer.allocate(size)
                }
                require(chunk.bytes.size - n <= body.remaining())
                body.put(chunk.bytes, n, chunk.bytes.size - n)
            }
        } while (!chunk.finished)
        val png = requireNotNull(body).also { require(!it.hasRemaining()) }.array()
        validatePng(png)
        require(java.security.MessageDigest.getInstance("SHA-256").digest(png)
            .contentEquals(header.array().copyOfRange(12, 44)))
        return Publication(peer, header.getLong(0), png = png)
    }

    /** Canonical 8-byte PNG signature (`\x89PNG\r\n\x1a\n`). */
    val PNG_MAGIC = byteArrayOf(
        0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
    )

    sealed class ClipboardContent {
        data class Text(val text: String) : ClipboardContent()
        data class Png(val bytes: ByteArray) : ClipboardContent() {
            override fun equals(other: Any?): Boolean =
                this === other || (other is Png && bytes.contentEquals(other.bytes))

            override fun hashCode(): Int = bytes.contentHashCode()
        }
    }

    fun isValidPng(bytes: ByteArray): Boolean {
        if (bytes.size < PNG_MAGIC.size || bytes.size > MAX_PNG_BYTES) return false
        for (i in PNG_MAGIC.indices) {
            if (bytes[i] != PNG_MAGIC[i]) return false
        }
        return true
    }

    fun validatePng(bytes: ByteArray) {
        require(bytes.size <= MAX_PNG_BYTES) {
            "PNG payload too large (${bytes.size} bytes, max $MAX_PNG_BYTES bytes)"
        }
        require(isValidPng(bytes)) {
            "payload does not start with PNG magic bytes"
        }
    }

    fun advertisement(): CapabilityAdvertisement = CapabilityAdvertisement.newBuilder()
        .setName(CAPABILITY_NAME)
        .setMajor(CAPABILITY_MAJOR)
        .addRecordTypeUrls(PUBLISH_TYPE_URL)
        .addRecordTypeUrls(CLEAR_TYPE_URL)
        .addRecordTypeUrls(PNG_STREAM_TYPE_URL)
        .build()

    fun endpointAdvertisement(): EndpointAdvertisement = EndpointAdvertisement.newBuilder()
        .setEndpointId(ENDPOINT_ID)
        .addCapabilities(advertisement())
        .build()

    fun encodeText(originNodeId: ByteArray, revision: Long, text: String): ByteArray {
        require(originNodeId.size == 32) { "originNodeId must be exactly 32 bytes" }
        return ClipboardPublish.newBuilder()
            .setOriginNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(originNodeId)))
            .setRevision(revision)
            .setTextUtf8(text)
            .build()
            .toByteArray()
    }

    fun encodePng(originNodeId: ByteArray, revision: Long, png: ByteArray): ByteArray {
        require(png.size <= INLINE_PNG_BYTES)
        require(originNodeId.size == 32) { "originNodeId must be exactly 32 bytes" }
        return ClipboardPublish.newBuilder()
            .setOriginNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(originNodeId)))
            .setRevision(revision)
            .setPng(ByteString.copyFrom(png))
            .build()
            .toByteArray()
    }

    fun encodePublishPng(originNodeId: ByteArray, revision: Long, png: ByteArray): ByteArray {
        validatePng(png)
        return encodePng(originNodeId, revision, png)
    }

    data class Publication(
        val originNodeId: ByteArray,
        val revision: Long,
        val text: String? = null,
        val png: ByteArray? = null,
    ) {
        fun content(): ClipboardContent? = when {
            text != null -> ClipboardContent.Text(text)
            png != null -> ClipboardContent.Png(png)
            else -> null
        }
    }

    data class Clear(val originNodeId: ByteArray, val revision: Long)

    fun decodePublish(bytes: ByteArray): Publication {
        val publish = ClipboardPublish.parseFrom(bytes)
        return Publication(
            originNodeId = publish.originNodeId.value.toByteArray(),
            revision = publish.revision,
            text = publish.textUtf8.takeIf { publish.hasTextUtf8() },
            png = publish.png.toByteArray().takeIf { publish.hasPng() },
        )
    }

    fun decodePublishContent(bytes: ByteArray): ClipboardContent? = decodePublish(bytes).content()

    fun encodeClear(originNodeId: ByteArray, revision: Long): ByteArray {
        require(originNodeId.size == 32) { "originNodeId must be exactly 32 bytes" }
        return ClipboardClear.newBuilder()
            .setOriginNodeId(NodeId.newBuilder().setValue(ByteString.copyFrom(originNodeId)))
            .setRevision(revision)
            .build()
            .toByteArray()
    }

    fun decodeClear(bytes: ByteArray): Clear = ClipboardClear.parseFrom(bytes).let {
        Clear(it.originNodeId.value.toByteArray(), it.revision)
    }
}
