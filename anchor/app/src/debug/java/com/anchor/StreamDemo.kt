package com.anchor

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.sp
import com.anchor.plugin.StreamQuality
import com.anchor.plugin.VideoPlugin
import com.anchor.ui.KeySink
import com.anchor.ui.StreamActions
import com.anchor.ui.StreamControlsState
import com.anchor.ui.StreamFrame
import com.anchor.ui.StreamKeys
import com.anchor.ui.StreamMode
import com.anchor.ui.StreamPointer
import com.anchor.ui.theme.AnchorTheme
import com.anchor.ui.theme.ThemeSchema
import com.anchor.ui.theme.ThemeStore

/** The stream's controls over a drawn desktop, to try them without a PC. */
class StreamDemoActivity : ComponentActivity() {
    private var typed by mutableStateOf("")
    private var last by mutableStateOf("Tap, drag, scroll, pinch or type")
    private var pointer by mutableStateOf(Offset(0.5f, 0.5f))
    private var pressed by mutableStateOf(false)
    private var scroll by mutableFloatStateOf(0f)
    private var state by mutableStateOf(
        StreamControlsState(
            displays = listOf(
                VideoPlugin.Display(0, "Main screen", 1920, 1080),
                VideoPlugin.Display(1, "Second screen", 2560, 1440),
            ),
            fps = 60,
        ),
    )

    private val keys = StreamKeys(object : KeySink {
        override fun text(text: String) { typed = (typed + text).takeLast(60); last = "typed \"$text\"" }
        override fun key(name: String) {
            typed = when (name) {
                "Backspace" -> typed.dropLast(1)
                "Enter" -> ""
                else -> typed
            }
            last = name
        }
        override fun combo(modifiers: List<String>, key: String) { last = (modifiers + key).joinToString(" + ") }
    })
    private val input = object : StreamPointer {
        override fun moveTo(x: Float, y: Float) { pointer = Offset(x, y) }
        override fun moveBy(distance: Offset) {
            pointer = Offset((pointer.x + distance.x / 1500).coerceIn(0f, 1f), (pointer.y + distance.y / 850).coerceIn(0f, 1f))
        }
        override fun leftButton(pressed: Boolean) { this@StreamDemoActivity.pressed = pressed; if (pressed) last = "left click" }
        override fun rightClick() { last = "right click" }
        override fun scroll(distance: Offset) { scroll = (scroll + distance.y).coerceIn(-1000f, 0f); last = "scroll" }
        override fun scrollStop() { last = "scroll stopped" }
    }
    private val actions = object : StreamActions {
        override fun exit() = finish()
        override fun setMode(mode: StreamMode) { state = state.copy(mode = mode) }
        override fun selectDisplay(index: Int) { state = state.copy(selectedDisplay = index) }
        override fun setQuality(quality: StreamQuality) { state = state.copy(quality = quality) }
        override fun setSound(on: Boolean) { state = state.copy(sound = on) }
        override fun rotate() {
            requestedOrientation = if (resources.configuration.run { screenWidthDp > screenHeightDp }) {
                android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            } else {
                android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        intent.getStringExtra("theme")?.let { ThemeStore(this).applyTheme(it) }
        setContent {
            AnchorTheme {
                ImmersiveMode(enabled = true)
                val measurer = rememberTextMeasurer()
                StreamFrame(state, actions, Size(1920f, 1080f), keys, input) { viewport ->
                    Canvas(Modifier.fillMaxSize()) {
                        val at = viewport.shown
                        desktop(at, scroll)
                        withTransform({
                            translate(at.left, at.top)
                            scale(at.width / 1920f, at.height / 1080f, Offset.Zero)
                        }) {
                            val px = 30 / density / fontScale
                            drawText(measurer.measure("$typed|", TextStyle(Color.White, px.sp)), topLeft = Offset(1210f, 940f))
                            drawText(measurer.measure(last, TextStyle(Color.White, px.sp * 0.8f)), topLeft = Offset(80f, 86f))
                            val dot = Offset(pointer.x * 1920, pointer.y * 1080)
                            drawCircle(Color.White, if (pressed) 22f else 14f, dot)
                            drawCircle(Color.Black, if (pressed) 22f else 14f, dot, style = Stroke(4f))
                        }
                    }
                }
            }
        }
    }
}

/** A made-up desktop: a code editor, a browser and a panel. */
internal fun DrawScope.desktop(at: Rect, scroll: Float = 0f) = withTransform({
    translate(at.left, at.top)
    scale(at.width / 1920f, at.height / 1080f, Offset.Zero)
}) {
    clipRect(0f, 0f, 1920f, 1080f) {
        fun box(x: Int, y: Int, w: Int, h: Int, color: Long) =
            drawRect(Color(color), Offset(x.toFloat(), y.toFloat()), Size(w.toFloat(), h.toFloat()))
        drawRect(Brush.linearGradient(listOf(Color(0xFF3B5B7E), Color(0xFF7C5C8A), Color(0xFFD08770)), Offset.Zero, Offset(1920f, 1080f)), size = Size(1920f, 1080f))
        box(0, 0, 1920, 36, 0xF0242933)
        repeat(5) { box(16 + it * 40, 10, 24, 16, if (it == 0) 0xFF88C0D0 else 0xFF4C566A) }
        box(900, 11, 120, 14, 0xFFD8DEE9)
        box(60, 80, 1080, 900, 0xFF2E3440)
        box(60, 80, 1080, 44, 0xFF3B4252)
        box(60, 124, 220, 856, 0xFF292E39)
        repeat(14) { box(84, 150 + it * 38, 90 + (it * 47) % 80, 12, 0xFF7B88A1) }
        val colors = longArrayOf(0xFF81A1C1, 0xFFA3BE8C, 0xFFD8DEE9, 0xFFB48EAD, 0xFFEBCB8B)
        repeat(22) { line ->
            var x = 320 + (line * 7 % 4) * 36
            repeat(2 + line * 5 % 4) { word ->
                val w = 50 + (line * 31 + word * 53) % 130
                box(x, 152 + line * 36, w, 14, colors[(line + word) % 5])
                x += w + 16
            }
        }
        box(1180, 80, 690, 560, 0xFFECEFF4)
        box(1180, 80, 690, 44, 0xFFD8DEE9)
        box(1280, 92, 480, 20, 0xFFFFFFFF)
        clipRect(1180f, 124f, 1870f, 640f) {
            translate(0f, scroll) {
            box(1220, 160, 610, 220, 0xFF88C0D0)
            repeat(40) { box(1220, 410 + it * 34, 600 - (it * 83) % 220, 14, 0xFF6B7385) }
            }
        }
        box(1180, 680, 690, 300, 0xE61E222A)
        repeat(7) { box(1210, 715 + it * 34, 140 + (it * 97) % 360, 14, if (it % 3 == 0) 0xFFA3BE8C else 0xFFB8C0CF) }
    }
}
