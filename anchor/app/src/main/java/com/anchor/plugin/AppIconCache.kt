package com.anchor.plugin

import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.util.LruCache
import androidx.core.graphics.drawable.toBitmap
import androidx.core.graphics.scale
import java.io.ByteArrayOutputStream

/** Ready-to-send app icons, kept until the app updates. */
internal class AppIconCache(
    private val packageManager: PackageManager,
    maxBytes: Int = 4 * 1024 * 1024,
) {
    private class Entry(val updatedAt: Long, val png: ByteArray)

    private val entries = object : LruCache<String, Entry>(maxBytes) {
        override fun sizeOf(key: String, value: Entry) = value.png.size
    }

    fun png(packageName: String): ByteArray? = runCatching {
        val updatedAt = packageManager.getPackageInfo(packageName, 0).lastUpdateTime
        entries.get(packageName)?.takeIf { it.updatedAt == updatedAt }?.png
            ?: encodeIcon(bitmapOf(packageManager.getApplicationIcon(packageName)))
                .also { entries.put(packageName, Entry(updatedAt, it)) }
    }.getOrNull()

    private fun bitmapOf(icon: Drawable): Bitmap =
        (icon as? BitmapDrawable)?.bitmap
            ?: icon.toBitmap(icon.intrinsicWidth.coerceAtLeast(1), icon.intrinsicHeight.coerceAtLeast(1))
}

/** The PC drops icons over 64 KiB. Those are made just small enough; the rest keep their size. */
internal fun encodeIcon(icon: Bitmap, maxBytes: Int = 65_536): ByteArray {
    var png = icon.toPng()
    var percent = 95
    while (png.size > maxBytes && percent > 0) {
        png = icon.scale(
            (icon.width * percent / 100).coerceAtLeast(1),
            (icon.height * percent / 100).coerceAtLeast(1),
        ).toPng()
        percent -= 5
    }
    return png
}

private fun Bitmap.toPng(): ByteArray =
    ByteArrayOutputStream().also { compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
