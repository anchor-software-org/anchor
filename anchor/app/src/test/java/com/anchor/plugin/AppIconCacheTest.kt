package com.anchor.plugin

import android.app.Application
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.drawable.BitmapDrawable
import androidx.test.platform.app.InstrumentationRegistry
import kotlin.random.Random
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AppIconCacheTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val packages = shadowOf(context.packageManager)

    private fun install(name: String, updatedAt: Long, icon: Bitmap) {
        packages.installPackage(PackageInfo().apply {
            packageName = name
            lastUpdateTime = updatedAt
            applicationInfo = ApplicationInfo().apply { packageName = name }
        })
        packages.setApplicationIcon(name, BitmapDrawable(context.resources, icon))
    }

    private fun plain(color: Int, size: Int = 432) =
        Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888).apply { eraseColor(color) }

    private fun noise(size: Int) = Random(1).let { random ->
        Bitmap.createBitmap(IntArray(size * size) { random.nextInt() or (0xFF shl 24) }, size, size, Bitmap.Config.ARGB_8888)
    }

    private fun decode(png: ByteArray) = BitmapFactory.decodeByteArray(png, 0, png.size)

    @Test
    fun anIconIsReusedUntilItsAppUpdates() {
        val cache = AppIconCache(context.packageManager)
        install("a", 1, plain(Color.RED))
        val first = cache.png("a")!!
        assertSame(first, cache.png("a"))
        assertEquals(432, decode(first).width)

        install("a", 2, plain(Color.BLUE))
        val updated = cache.png("a")!!
        assertEquals(Color.BLUE, decode(updated).getPixel(0, 0))
        assertSame(updated, cache.png("a"))
    }

    @Test
    fun theOldestIconsAreDroppedAtTheLimit() {
        install("a", 1, noise(64))
        install("b", 1, noise(64))
        val size = encodeIcon(noise(64)).size
        val cache = AppIconCache(context.packageManager, maxBytes = size * 3 / 2)
        val a = cache.png("a")!!
        cache.png("b")
        assertNotSame(a, cache.png("a"))
        assertArrayEquals(a, cache.png("a"))
    }

    @Test
    fun onlyIconsThatAreTooBigToSendGetSmaller() {
        assertEquals(512, decode(encodeIcon(plain(Color.RED, 512))).width)

        val big = encodeIcon(noise(192))
        assertTrue("${big.size} bytes", big.size <= 65_536)
        assertTrue("shrunk to ${decode(big).width}", decode(big).width >= 120)
    }

    @Test
    fun aMissingAppHasNoIcon() {
        assertNull(AppIconCache(context.packageManager).png("missing"))
    }
}
