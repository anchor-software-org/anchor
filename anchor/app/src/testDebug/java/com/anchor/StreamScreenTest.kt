package com.anchor

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.activity.ComponentActivity
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.anchor.ui.Typed
import com.anchor.ui.theme.ThemeSchema
import com.anchor.ui.theme.ThemeStore
import com.anchor.ui.typed
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import com.anchor.plugin.StreamQuality
import com.anchor.plugin.VideoPlugin
import com.anchor.ui.KeySink
import com.anchor.ui.StreamActions
import com.anchor.ui.StreamControlsState
import com.anchor.ui.StreamFrame
import com.anchor.ui.StreamKeys
import com.anchor.ui.StreamMode
import com.anchor.ui.StreamPointer
import com.anchor.ui.StreamViewport
import com.anchor.ui.theme.AnchorTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import kotlin.math.abs

/** The fullscreen stream over a drawn desktop. Set LAYOUT_SHOTS to a folder to save the pictures. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class)
class StreamScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val sent = mutableListOf<String>()
    private var state by mutableStateOf(
        StreamControlsState(
            displays = listOf(
                VideoPlugin.Display(0, "Main screen", 1920, 1080),
                VideoPlugin.Display(1, "Second screen", 2560, 1440),
            ),
            fps = 60,
        ),
    )
    private var viewport: StreamViewport? = null

    private val actions = object : StreamActions {
        override fun exit() { sent += "exit" }
        override fun setMode(mode: StreamMode) { state = state.copy(mode = mode) }
        override fun selectDisplay(index: Int) { sent += "screen $index" }
        override fun setQuality(quality: StreamQuality) { state = state.copy(quality = quality) }
        override fun setSound(on: Boolean) { state = state.copy(sound = on) }
        override fun rotate() { sent += "rotate" }
    }
    private val pointer = object : StreamPointer {
        override fun moveTo(x: Float, y: Float) { sent += "to %.2f %.2f".format(x, y) }
        override fun moveBy(distance: Offset) { sent += "by" }
        override fun leftButton(pressed: Boolean) { sent += if (pressed) "press" else "release" }
        override fun rightClick() { sent += "right" }
        override fun scroll(distance: Offset) { sent += if (abs(distance.y) < abs(distance.x)) "sideways" else if (distance.y < 0) "content up" else "content down" }
        override fun scrollStop() { sent += "stop" }
    }
    private val keys = StreamKeys(object : KeySink {
        override fun text(text: String) { sent += "text $text" }
        override fun key(name: String) { sent += "key $name" }
        override fun combo(modifiers: List<String>, key: String) { sent += "combo ${modifiers.joinToString("+")}+$key" }
    })

    private fun show(keyboard: Dp? = null, quality: Boolean = false) = compose.setContent {
        AnchorTheme(darkTheme = true) {
            StreamFrame(
                state, actions, Size(1920f, 1080f), keys, pointer,
                phoneKeyboardHeight = keyboard ?: 0.dp,
                startWithKeyboard = keyboard != null,
                startWithQuality = quality,
            ) {
                viewport = it
                Canvas(Modifier.fillMaxSize()) { desktop(it.shown) }
            }
            keyboard?.let { PhoneKeyboardStandIn(it) }
        }
    }

    private fun save(name: String) {
        val folder = System.getenv("LAYOUT_SHOTS") ?: return
        compose.waitForIdle()
        compose.runOnUiThread {
            val view = compose.activity.window.decorView
            val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
            view.draw(Canvas(bitmap))
            File(folder, "stream_$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
    }

    private fun tap(label: String) = compose.onNodeWithContentDescription(label).performClick()

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun sidewaysButtons() { show(); save("land_buttons") }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun sidewaysKeyboard() { show(keyboard = 200.dp); save("land_keyboard") }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun sidewaysQuality() { show(quality = true); save("land_quality") }

    @Test
    @Config(qualifiers = "w390dp-h844dp-port-xhdpi")
    fun uprightButtons() { show(); save("port_buttons") }

    @Test
    @Config(qualifiers = "w390dp-h844dp-port-xhdpi")
    fun uprightKeyboard() { show(keyboard = 290.dp); save("port_keyboard") }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun everyTheme() {
        val themes = ThemeStore(compose.activity)
        show(keyboard = 200.dp)
        for (theme in ThemeSchema.BUILTIN_THEMES) {
            compose.runOnUiThread { themes.applyTheme(theme.id).getOrThrow() }
            save("theme_${theme.id}")
        }
        compose.runOnUiThread { themes.applyTheme(ThemeSchema.DEFAULT_THEME_ID) }
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun extraKeysAndTheirCombinations() {
        show(keyboard = 200.dp)
        tap("Escape"); tap("ctrl"); tap("shift"); tap("Left"); tap("Tab")
        assertEquals(listOf("key Escape", "combo ctrl+shift+Left", "key Tab"), sent)
        sent.clear()
        tap("ctrl")
        compose.runOnUiThread { assertTrue(keys.type(typed(" ", " c"))) }
        compose.runOnUiThread { keys.type(typed(" ", " ñ")) }
        assertEquals(listOf("combo ctrl+c", "text ñ"), sent)
    }

    @Test
    fun correctionsOnlyReplaceWhatChanged() {
        assertEquals(Typed(0, "a"), typed(" ", " a"))
        assertEquals(Typed(2, "he "), typed(" teh", " the "))
        assertEquals(Typed(1, ""), typed(" ", ""))
        assertEquals(Typed(3, ""), typed(" abc", ""))
        // One emoji is two characters of text, and one Backspace.
        assertEquals(Typed(1, "😁"), typed(" 😀", " 😁"))
        keys.type(typed(" ab", " ab\ncd"))
        assertEquals(listOf("key Enter", "text cd"), sent)
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun oneFingerClicksAndDragsWhereItTouches() {
        show()
        compose.onRoot().performTouchInput { down(center); up() }
        compose.waitForIdle()
        assertEquals(listOf("to 0.50 0.50", "press", "release"), sent)
        sent.clear()
        compose.onRoot().performTouchInput { down(center); repeat(5) { moveBy(Offset(16f, 0f), 20) }; up() }
        compose.waitForIdle()
        assertEquals("to 0.50 0.50", sent[0])
        assertEquals("press", sent[1])
        assertEquals("to 0.63 0.50", sent[sent.lastIndex - 1])
        assertEquals("release", sent.last())
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun twoFingersScrollRightClickAndZoom() {
        show()
        fun two(then: androidx.compose.ui.test.TouchInjectionScope.() -> Unit) {
            sent.clear()
            compose.onRoot().performTouchInput {
                down(0, center - Offset(40f, 0f)); down(1, center + Offset(40f, 0f))
                then()
                up(0); up(1)
            }
            compose.waitForIdle()
            sent.removeAll { it.startsWith("to ") }
        }
        two { advanceEventTime(50) }
        assertEquals(listOf("right"), sent)

        two { repeat(6) { updatePointerBy(0, Offset(0f, -12f)); updatePointerBy(1, Offset(0f, -12f)); move(16) } }
        assertTrue("$sent", sent.size > 7 && sent.dropLast(1).all { it == "content up" })
        assertEquals("one stop, after gliding", "stop", sent.last())
        two { repeat(6) { updatePointerBy(0, Offset(0f, -12f)); updatePointerBy(1, Offset(0f, -12f)); move(16) }; advanceEventTime(500); move(16) }
        assertTrue("resting before letting go doesn't glide: $sent", sent.size <= 7 && sent.last() == "stop")
        assertEquals(1f, viewport!!.zoom)

        two { repeat(6) { updatePointerBy(0, Offset(-20f, 0f)); updatePointerBy(1, Offset(20f, 0f)); move(16) } }
        assertEquals(emptyList<String>(), sent)
        assertTrue("${viewport!!.zoom}", viewport!!.zoom > 2f)
        save("land_zoomed")
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun mouseModeMovesThenHoldsToDrag() {
        state = state.copy(mode = StreamMode.MOUSE)
        show()
        compose.onRoot().performTouchInput { down(center); repeat(5) { moveBy(Offset(16f, 0f), 20) }; up() }
        compose.waitForIdle()
        assertTrue("$sent", sent.isNotEmpty() && sent.all { it == "by" })
        sent.clear()
        compose.onRoot().performTouchInput { down(center); advanceEventTime(400); repeat(3) { moveBy(Offset(16f, 0f), 20) }; up() }
        compose.waitForIdle()
        assertEquals("press", sent.first())
        assertEquals("release", sent.last())
        assertTrue("by" in sent)
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun watchingSendsNothing() {
        state = state.copy(mode = StreamMode.WATCH)
        show()
        compose.onRoot().performTouchInput { down(center); repeat(5) { moveBy(Offset(16f, 0f), 20) }; up() }
        compose.waitForIdle()
        assertEquals(emptyList<String>(), sent)
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun buttonsHideAndComeBack() {
        show()
        tap("Hide the buttons")
        compose.waitForIdle()
        compose.onNode(hasContentDescription("Quality")).assertDoesNotExist()
        tap("Show the buttons")
        tap("Quality")
        compose.onNodeWithText("Low").performClick()
        assertEquals(StreamQuality.LOW, state.quality)
        tap("Choose a screen")
        compose.onNodeWithText("Second screen").performClick()
        assertEquals(listOf("screen 1"), sent)
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-xhdpi")
    fun pullingTheHandleBringsTheButtonsBack() {
        show()
        tap("Hide the buttons")
        compose.waitForIdle()
        save("land_hidden")
        // Well away from the visible part of the handle.
        compose.onNodeWithContentDescription("Show the buttons").performTouchInput {
            down(Offset(10f, 10f)); repeat(4) { moveBy(Offset(-20f, 0f), 16) }; up()
        }
        compose.waitForIdle()
        compose.onNode(hasContentDescription("Quality")).assertExists()
        assertEquals("the PC must not see it", emptyList<String>(), sent)
    }

    @Test
    @Config(qualifiers = "w360dp-h780dp-port-xhdpi")
    fun uprightHandle() {
        show()
        tap("Hide the buttons")
        compose.waitForIdle()
        save("port_hidden")
        tap("Show the buttons")
        compose.onNode(hasContentDescription("Quality")).assertExists()
    }

    @Test
    @Config(qualifiers = "w800dp-h360dp-land-mdpi")
    fun aTouchStopsTheGlideWithoutClicking() {
        show()
        compose.mainClock.autoAdvance = false
        compose.onRoot().performTouchInput {
            down(0, center - Offset(40f, 0f)); down(1, center + Offset(40f, 0f))
            repeat(6) { updatePointerBy(0, Offset(0f, -20f)); updatePointerBy(1, Offset(0f, -20f)); move(16) }
            up(0); up(1)
        }
        compose.mainClock.advanceTimeBy(64)
        assertTrue("still gliding: $sent", "stop" !in sent)
        compose.onRoot().performTouchInput { down(center); up() }
        compose.mainClock.advanceTimeBy(64)
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertEquals(1, sent.count { it == "stop" })
        assertTrue("$sent", "press" !in sent)
    }

    /** Robolectric has no keyboard to show, so this draws one as see-through as the real one is made. */
    @Composable
    private fun PhoneKeyboardStandIn(height: Dp) = Box(Modifier.fillMaxSize(), Alignment.BottomCenter) {
        Column(
            Modifier.fillMaxWidth().height(height).alpha(0.62f).background(Color(0xFF1B1B1F)).padding(6.dp),
            Arrangement.spacedBy(6.dp),
        ) {
            for (row in listOf("1234567890", "qwertyuiop", "asdfghjklñ", "⇧zxcvbnm⌫", "☺ , español . ⏎")) {
                Row(Modifier.weight(1f).fillMaxWidth(), Arrangement.spacedBy(5.dp)) {
                    for (key in if (' ' in row) row.split(' ') else row.map { it.toString() }) {
                        Box(
                            Modifier.weight(if (key.length > 1) 5f else 1f).fillMaxHeight().background(Color(0xFF43434A), RoundedCornerShape(6.dp)),
                            Alignment.Center,
                        ) { Text(key, color = Color.White) }
                    }
                }
            }
        }
    }
}
