package com.anchor.ui

import android.view.WindowInsets as AndroidInsets
import android.view.WindowInsetsAnimationControlListener
import android.view.WindowInsetsAnimationController
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.ui.theme.AnchorMono
import com.anchor.ui.theme.AnchorSky
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark2
import com.anchor.ui.theme.NordLight1
import com.anchor.ui.theme.NordLight2
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first

/** Where typing goes. */
interface KeySink {
    fun text(text: String)
    fun key(name: String)
    fun combo(modifiers: List<String>, key: String)
}

/** Android counts a keyboard below 0.5 as hidden. */
private const val KEYBOARD_ALPHA = 0.62f

/** Always at the start of the field, so Backspace has something to delete. */
private const val START = " "
private const val LONGEST = 400

/** What to do on the PC to get from [old] to [new], both starting with [START]. */
internal data class Typed(val backspaces: Int, val text: String)

internal fun typed(old: String, new: String): Typed {
    var same = old.commonPrefixWith(new).length
    if (same > 0 && old[same - 1].isHighSurrogate()) same--
    val removed = old.codePointCount(same, old.length)
    // Clearing the whole field takes START along with the text.
    val start = if (same == 0 && old.length > START.length) 1 else 0
    return Typed(removed - start, new.substring(same))
}

/** The held modifiers, and what typing sends with them. */
class StreamKeys(private val sink: KeySink) {
    var held by mutableStateOf(emptySet<String>())
        private set

    fun toggle(name: String) {
        held = if (name in held) held - name else held + name
    }

    /** Modifiers stay down for one key. */
    fun press(name: String) {
        if (held.isEmpty()) sink.key(name) else sink.combo(MODIFIERS.filter { it in held }, name)
        held = emptySet()
    }

    /** Sends a change made by the phone's keyboard. True if the field no longer matches the PC. */
    internal fun type(change: Typed): Boolean {
        repeat(change.backspaces) { press("Backspace") }
        if (held.isNotEmpty() && change.text.isNotEmpty()) {
            val char = change.text.first()
            press(if (char == ' ') "Space" else if (char == '\n') "Enter" else char.toString())
            return true
        }
        change.text.split('\n').forEachIndexed { i, line ->
            if (i > 0) sink.key("Enter")
            if (line.isNotEmpty()) sink.text(line)
        }
        return '\n' in change.text
    }

    private companion object {
        val MODIFIERS = listOf("ctrl", "alt", "super", "shift")
    }
}

/** Opens the phone's keyboard, lets the picture show through it and sends what's typed. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PhoneKeyboard(keys: StreamKeys, onClosed: () -> Unit) {
    val empty = TextFieldValue(START, TextRange(START.length))
    var field by remember { mutableStateOf(empty) }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val view = LocalView.current
    val density = LocalDensity.current
    val now by rememberUpdatedState(WindowInsets.ime.getBottom(density))
    val target by rememberUpdatedState(WindowInsets.imeAnimationTarget.getBottom(density))
    val closed by rememberUpdatedState(onClosed)

    BasicTextField(
        value = field,
        onValueChange = { next ->
            field = if (next.text == field.text) {
                // Typing always goes on at the end, where the PC's cursor is.
                next.copy(selection = TextRange(next.text.length))
            } else {
                val differs = keys.type(typed(field.text, next.text))
                val full = next.text.length > LONGEST && next.text.endsWith(' ')
                if (differs || full || !next.text.startsWith(START)) empty else next
            }
        },
        modifier = Modifier.size(1.dp).alpha(0f).focusRequester(focus),
        textStyle = TextStyle(color = Color.Transparent, fontSize = 1.sp),
        cursorBrush = SolidColor(Color.Transparent),
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None),
    )
    LaunchedEffect(Unit) {
        focus.requestFocus()
        keyboard?.show()
    }
    LaunchedEffect(Unit) {
        // Fading makes the height drop to 0 and come back. Fading again for that would never end.
        snapshotFlow { if (now == target) target else 0 }
            .filter { it > 0 }
            .distinctUntilChanged()
            .collectLatest {
                delay(50)
                view.fadeKeyboard(KEYBOARD_ALPHA)
            }
    }
    LaunchedEffect(Unit) {
        snapshotFlow { now }.first { it > 0 }
        snapshotFlow { now }.collectLatest {
            if (it == 0) {
                delay(200)
                closed()
            }
        }
    }
}

/** The height of the phone's keyboard, without the short drops to 0 while it's being faded. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun phoneKeyboardHeight(): Dp {
    val density = LocalDensity.current
    val target by rememberUpdatedState(WindowInsets.imeAnimationTarget.getBottom(density))
    var height by remember { mutableStateOf(target) }
    LaunchedEffect(Unit) {
        snapshotFlow { target }.collectLatest {
            if (it == 0) delay(200)
            height = it
        }
    }
    return with(density) { height.toDp() }
}

/** Meant for animating the keyboard in. The opacity stays as it was when that ends. */
private fun android.view.View.fadeKeyboard(alpha: Float) {
    windowInsetsController?.controlWindowInsetsAnimation(
        AndroidInsets.Type.ime(), -1, null, null,
        object : WindowInsetsAnimationControlListener {
            override fun onReady(controller: WindowInsetsAnimationController, types: Int) {
                controller.setInsetsAndAlpha(controller.shownStateInsets, alpha, 1f)
                controller.finish(true)
            }

            override fun onFinished(controller: WindowInsetsAnimationController) = Unit
            override fun onCancelled(controller: WindowInsetsAnimationController?) = Unit
        },
    )
}

private class ExtraKey(val label: String, val name: String, val modifier: Boolean = false, val repeats: Boolean = false)

private val EXTRA_KEYS = listOf(
    ExtraKey("Esc", "Escape"),
    ExtraKey("Tab", "Tab"),
    ExtraKey("Ctrl", "ctrl", modifier = true),
    ExtraKey("Alt", "alt", modifier = true),
    ExtraKey("Super", "super", modifier = true),
    ExtraKey("Shift", "shift", modifier = true),
    ExtraKey("←", "Left", repeats = true),
    ExtraKey("↑", "Up", repeats = true),
    ExtraKey("↓", "Down", repeats = true),
    ExtraKey("→", "Right", repeats = true),
    ExtraKey("Del", "Delete", repeats = true),
    ExtraKey("Home", "Home"),
    ExtraKey("End", "End"),
    ExtraKey("PgUp", "PageUp", repeats = true),
    ExtraKey("PgDn", "PageDown", repeats = true),
) + (1..12).map { ExtraKey("F$it", "F$it") }

internal val KEY_ROW_HEIGHT = 44.dp

/** The keys a phone's keyboard doesn't have. The row slides sideways for more. */
@Composable
internal fun StreamKeyRow(keys: StreamKeys, haptics: Haptics?, onHide: () -> Unit, modifier: Modifier = Modifier) {
    Row(
        modifier
            .fillMaxWidth()
            .height(KEY_ROW_HEIGHT)
            // A tap between two keys isn't a tap on the picture.
            .pointerInput(Unit) {
                awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } }
            }
            .padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        KeyCap("Hide keyboard", false, false, haptics, onHide) {
            Icon(painterResource(R.drawable.ic_chevron_down), null, Modifier.size(18.dp), tint = NordLight1)
        }
        Row(
            Modifier.weight(1f).horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            for (key in EXTRA_KEYS) {
                val held = key.modifier && key.name in keys.held
                KeyCap(key.name, held, key.repeats, haptics, { if (key.modifier) keys.toggle(key.name) else keys.press(key.name) }) {
                    Text(
                        key.label,
                        color = if (held) NordLight2 else NordLight1,
                        fontSize = 13.sp,
                        fontFamily = AnchorMono,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun KeyCap(
    description: String,
    held: Boolean,
    repeats: Boolean,
    haptics: Haptics?,
    onPress: () -> Unit,
    content: @Composable () -> Unit,
) {
    var down by remember { mutableStateOf(false) }
    val press by rememberUpdatedState(onPress)
    Box(
        Modifier
            .fillMaxHeight()
            .widthIn(min = 42.dp)
            .background(if (held || down) NordDark2.copy(alpha = 0.92f) else overControls)
            .border(1.dp, if (held) AnchorSky else NordDark2)
            .semantics {
                role = Role.Button
                contentDescription = description
                selected = held
                onClick { press(); true }
            }
            .pointerInput(repeats) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    down = true
                    try {
                        var wait = 400L
                        var repeated = false
                        while (true) {
                            val event = if (repeats) withTimeoutOrNull(wait) { awaitPointerEvent() } else awaitPointerEvent()
                            if (event == null) {
                                press()
                                repeated = true
                                wait = 45L
                                continue
                            }
                            // The row is being slid.
                            if (event.changes.any { it.isConsumed }) break
                            if (event.changes.none { it.pressed }) {
                                haptics?.tick()
                                if (!repeated) press()
                                break
                            }
                        }
                    } finally {
                        down = false
                    }
                }
            }
            .padding(horizontal = 8.dp),
        contentAlignment = Alignment.Center,
    ) { content() }
}

/** The theme's background, with some of the picture showing through. */
internal val overControls: Color get() = NordDark0.copy(alpha = 0.72f)
