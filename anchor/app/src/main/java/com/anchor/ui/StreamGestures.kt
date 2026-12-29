package com.anchor.ui

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChangedIgnoreConsumed
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.unit.Velocity
import kotlin.math.abs

enum class StreamMode {
    /** A finger is the pointer: it presses where it lands. */
    TOUCH,

    /** The picture is a touchpad. */
    MOUSE,

    /** Nothing is sent to the PC. */
    WATCH,
}

/** What the fingers on the picture do. Positions and distances are in the view's pixels. */
interface StreamTouch {
    /** A finger landed. True if that stopped the scrolling, so it isn't a click. */
    fun down(): Boolean = false
    fun moveTo(position: Offset)
    fun moveBy(distance: Offset)
    fun leftButton(pressed: Boolean)
    fun rightClick()
    fun scroll(distance: Offset)

    /** The fingers let go while moving at [velocity], in pixels a second. */
    fun scrollEnd(velocity: Offset)
    fun zoom(factor: Float, center: Offset, drag: Offset)
}

private const val HOLD_MS = 300L
private const val REST_MS = 60L
private const val SEND_EVERY_MS = 8L

private enum class Gesture { TAP, MOVE, DRAG, TWO_FINGERS, SCROLL, ZOOM, OVER }

/**
 * One finger moves the pointer, taps to click and drags: straight away in
 * [StreamMode.TOUCH], after a short hold in [StreamMode.MOUSE]. Two fingers
 * scroll, tap to right-click, or pinch to zoom the picture on the phone.
 */
fun Modifier.streamGestures(mode: StreamMode, touch: StreamTouch): Modifier = pointerInput(mode, touch) {
    val slop = viewConfiguration.touchSlop
    val controls = mode != StreamMode.WATCH
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        val caught = touch.down()
        var gesture = Gesture.TAP
        var pressed = false
        var moved = false
        var sent = down.position
        var latest = down.position
        var sentAt = down.uptimeMillis
        var fingers = 1
        var startCenter = down.position
        var startSpread = 0f
        var lastCenter = down.position
        var lastSpread = 0f
        var now = down.uptimeMillis
        val speed = VelocityTracker()
        var movedAt = now
        // A scroll that starts straight stays straight.
        var along = Offset(1f, 1f)

        fun press(down: Boolean) {
            if (pressed != down) touch.leftButton(down)
            pressed = down
        }

        fun scrollTo(center: Offset) {
            val distance = center - lastCenter
            if (distance != Offset.Zero) touch.scroll(Offset(distance.x * along.x, distance.y * along.y))
            lastCenter = center
            sentAt = now
        }

        fun endScroll() {
            // Fingers that rest send nothing, so the tracker still has the speed from before.
            val velocity = if (now - movedAt > REST_MS) Velocity.Zero else speed.calculateVelocity()
            touch.scrollEnd(Offset(velocity.x * along.x, velocity.y * along.y))
            gesture = Gesture.OVER
        }

        fun sendMove() {
            if (latest == sent) return
            if (mode == StreamMode.TOUCH) touch.moveTo(latest) else touch.moveBy(latest - sent)
            sent = latest
            sentAt = now
        }

        if (mode == StreamMode.TOUCH) touch.moveTo(down.position)
        try {
            while (true) {
                val event = if (gesture == Gesture.TAP && controls) {
                    withTimeoutOrNull((HOLD_MS - (now - down.uptimeMillis)).coerceAtLeast(1)) { awaitPointerEvent() }
                } else {
                    awaitPointerEvent()
                }
                if (event == null) {
                    gesture = Gesture.DRAG
                    press(true)
                    continue
                }
                now = event.changes.maxOf { it.uptimeMillis }
                val touching = event.changes.filter { it.pressed }
                event.changes.forEach { it.consume() }
                if (touching.isEmpty()) break

                if (touching.size >= 2) {
                    val center = touching.center()
                    val spread = touching.spread(center)
                    if (touching.size != fingers) {
                        // Fingers came or went: measure from here.
                        press(false)
                        if (gesture in setOf(Gesture.TAP, Gesture.MOVE, Gesture.DRAG)) {
                            moved = gesture != Gesture.TAP
                            gesture = Gesture.TWO_FINGERS
                        }
                        speed.resetTracking()
                        startCenter = center
                        startSpread = spread
                        lastCenter = center
                        lastSpread = spread
                    } else if (gesture == Gesture.TWO_FINGERS) {
                        if (abs(spread - startSpread) > slop) {
                            gesture = Gesture.ZOOM
                        } else if ((center - startCenter).getDistance() > slop) {
                            gesture = if (controls) Gesture.SCROLL else Gesture.ZOOM
                            val way = center - startCenter
                            along = when {
                                abs(way.y) > 2 * abs(way.x) -> Offset(0f, 1f)
                                abs(way.x) > 2 * abs(way.y) -> Offset(1f, 0f)
                                else -> Offset(1f, 1f)
                            }
                        }
                    }
                    if (gesture == Gesture.ZOOM && lastSpread > 0) {
                        touch.zoom(spread / lastSpread, lastCenter, center - lastCenter)
                        lastCenter = center
                        lastSpread = spread
                    } else if (gesture == Gesture.SCROLL) {
                        speed.addPosition(now, center)
                        if (event.changes.any { it.positionChangedIgnoreConsumed() }) movedAt = now
                        if (now - sentAt >= SEND_EVERY_MS) scrollTo(center)
                    }
                } else if (fingers > 1) {
                    // The other finger lifted; this one doesn't move the pointer.
                    if (gesture == Gesture.SCROLL) endScroll() else if (gesture != Gesture.TWO_FINGERS) gesture = Gesture.OVER
                } else if (controls) {
                    latest = touching.first().position
                    if (gesture == Gesture.TAP && (latest - down.position).getDistance() > slop) {
                        if (mode == StreamMode.TOUCH) {
                            gesture = Gesture.DRAG
                            press(true)
                        } else {
                            gesture = Gesture.MOVE
                        }
                    }
                    if (gesture != Gesture.TAP && now - sentAt >= SEND_EVERY_MS) sendMove()
                }
                if (touching.size >= 2) fingers = touching.size
            }
            if (controls) when (gesture) {
                Gesture.TAP -> if (!caught) {
                    press(true)
                    press(false)
                }
                Gesture.TWO_FINGERS -> if (!moved && now - down.uptimeMillis < HOLD_MS) touch.rightClick()
                Gesture.MOVE, Gesture.DRAG -> sendMove()
                Gesture.SCROLL -> endScroll()
                else -> Unit
            }
        } finally {
            // Also when the gesture is cut short, so the PC isn't left dragging.
            press(false)
        }
    }
}

private fun List<PointerInputChange>.center(): Offset =
    fold(Offset.Zero) { sum, it -> sum + it.position } / size.toFloat()

private fun List<PointerInputChange>.spread(center: Offset): Float =
    map { (it.position - center).getDistance() }.average().toFloat()
