package org.anchor.sdk

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class ClipboardProtocolTest {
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
