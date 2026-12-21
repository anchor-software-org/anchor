package org.anchor.sdk

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class ClipboardProtocolTest {
    @Test
    fun fragmentedStreamRequiresDigestLengthAndFin() = kotlinx.coroutines.runBlocking {
        val png = ClipboardProtocol.PNG_MAGIC.copyOf(1024 * 1024)
        val header = byteArrayOf(0,0,0,0,0,0,0,9, 0,16,0,0) +
            java.security.MessageDigest.getInstance("SHA-256").digest(png)
        suspend fun decode(bytes: ByteArray): ClipboardProtocol.Publication {
            val chunks = ArrayDeque(listOf(
                AnchorStreamData(bytes.copyOfRange(0, 3), false),
                AnchorStreamData(bytes.copyOfRange(3, 55), false),
                AnchorStreamData(bytes.copyOfRange(55, bytes.size), false),
                AnchorStreamData(byteArrayOf(), true)
            ))
            return ClipboardProtocol.receiveStream(ByteArray(32)) { chunks.removeFirst() }
        }
        val result = decode(header + png)
        assertEquals(9L, result.revision)
        assertArrayEquals(png, result.png)
        for (bad in listOf(header + png + 1.toByte(), header + png.copyOf(png.size - 1),
            header + png.also { it[20] = 1 }, header.also { it[8] = 5 } + png)) {
            check(runCatching { decode(bad) }.exceptionOrNull() is IllegalArgumentException)
        }
    }

    @Test
    fun textRoundTrip() {
        val origin = ByteArray(32) { 7 }
        val decoded = ClipboardProtocol.decodePublish(
            ClipboardProtocol.encodeText(origin, 4, "hello")
        )
        assertArrayEquals(origin, decoded.originNodeId)
        assertEquals(4, decoded.revision)
        assertEquals("hello", decoded.text)
    }

    @Test
    fun clearRoundTrip() {
        val origin = ByteArray(32) { 9 }
        val decoded = ClipboardProtocol.decodeClear(ClipboardProtocol.encodeClear(origin, 8))
        assertArrayEquals(origin, decoded.originNodeId)
        assertEquals(8, decoded.revision)
    }

    @Test
    fun pngRoundTripAndContentDecode() {
        val origin = ByteArray(32) { 5 }
        val png = ClipboardProtocol.PNG_MAGIC + byteArrayOf(0, 0, 0, 13, 'I'.code.toByte(), 'H'.code.toByte(), 'D'.code.toByte(), 'R'.code.toByte())
        val encoded = ClipboardProtocol.encodePublishPng(origin, 12, png)
        val decoded = ClipboardProtocol.decodePublish(encoded)
        assertArrayEquals(origin, decoded.originNodeId)
        assertEquals(12, decoded.revision)
        assertArrayEquals(png, decoded.png)
        assertEquals(ClipboardProtocol.ClipboardContent.Png(png), decoded.content())
        assertEquals(ClipboardProtocol.ClipboardContent.Png(png), ClipboardProtocol.decodePublishContent(encoded))

        val textEncoded = ClipboardProtocol.encodeText(origin, 13, "hello")
        assertEquals(
            ClipboardProtocol.ClipboardContent.Text("hello"),
            ClipboardProtocol.decodePublishContent(textEncoded),
        )
    }

    @Test(expected = IllegalArgumentException::class)
    fun encodePublishPngRejectsInvalidMagic() {
        val origin = ByteArray(32) { 1 }
        ClipboardProtocol.encodePublishPng(origin, 1, "not a png".toByteArray())
    }

    @Test(expected = IllegalArgumentException::class)
    fun encodePublishPngRejectsOversizedPayload() {
        val origin = ByteArray(32) { 1 }
        val oversized = ByteArray(ClipboardProtocol.MAX_PNG_BYTES + 1)
        ClipboardProtocol.PNG_MAGIC.copyInto(oversized)
        ClipboardProtocol.encodePublishPng(origin, 1, oversized)
    }
}
