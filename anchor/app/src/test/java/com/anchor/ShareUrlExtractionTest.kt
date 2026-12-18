package com.anchor

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ShareUrlExtractionTest {
    @Test
    fun extractsBareHttpAndHttpsUrls() {
        assertEquals(
            "https://example.com/article?id=42",
            ShareActivity.extractSharedUrl("https://example.com/article?id=42"),
        )
        assertEquals(
            "http://localhost:3000/demo",
            ShareActivity.extractSharedUrl("http://localhost:3000/demo"),
        )
    }

    @Test
    fun extractsUrlFromTitlePlusUrlShare() {
        assertEquals(
            "https://anchor.example.org/docs",
            ShareActivity.extractSharedUrl("Anchor Docs\nhttps://anchor.example.org/docs"),
        )
    }

    @Test
    fun rejectsDangerousSchemesAndPlainText() {
        assertNull(ShareActivity.extractSharedUrl("file:///etc/passwd"))
        assertNull(ShareActivity.extractSharedUrl("javascript:alert(1)"))
        assertNull(ShareActivity.extractSharedUrl("intent://scan/#Intent;end"))
        assertNull(ShareActivity.extractSharedUrl("Just a note without a link"))
        assertNull(ShareActivity.extractSharedUrl("https://example.com/$(whoami)"))
    }
}
