package com.anchor.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import kotlin.math.max
import kotlin.math.min

/** Where the PC's picture is drawn: as large as fits, then zoomed and moved by the viewer. */
data class StreamViewport(
    val view: Size,
    val picture: Size,
    val zoom: Float = 1f,
    val pan: Offset = Offset.Zero,
) {
    private val scale = if (picture.minDimension > 0) min(view.width / picture.width, view.height / picture.height) else 0f

    /** The picture before zooming. */
    val fitted: Rect = Size(picture.width * scale, picture.height * scale).let {
        Rect(Offset((view.width - it.width) / 2, (view.height - it.height) / 2), it)
    }

    val shown: Rect = Size(fitted.width * zoom, fitted.height * zoom).let {
        Rect(Offset((view.width - it.width) / 2, (view.height - it.height) / 2) + pan, it)
    }

    /** [point] as a fraction of the PC's screen; the nearest edge when it's beside the picture. */
    fun onPicture(point: Offset): Offset {
        if (shown.isEmpty) return Offset.Zero
        return Offset(
            ((point.x - shown.left) / shown.width).coerceIn(0f, 1f),
            ((point.y - shown.top) / shown.height).coerceIn(0f, 1f),
        )
    }

    /** A distance on the phone in the PC's pixels. */
    fun toPicturePixels(distance: Offset): Offset =
        if (scale > 0) distance / (scale * zoom) else Offset.Zero

    /** Zooms by [factor], keeping what was under [center] there, and moves by [drag]. */
    fun zoomedBy(factor: Float, center: Offset, drag: Offset): StreamViewport {
        val next = (zoom * factor).coerceIn(1f, MAX_ZOOM)
        val middle = Offset(view.width / 2, view.height / 2)
        val moved = center + drag - (center - middle - pan) * (next / zoom) - middle
        val roomX = max(0f, (fitted.width * next - view.width) / 2)
        val roomY = max(0f, (fitted.height * next - view.height) / 2)
        return copy(zoom = next, pan = Offset(moved.x.coerceIn(-roomX, roomX), moved.y.coerceIn(-roomY, roomY)))
    }

    companion object {
        const val MAX_ZOOM = 6f
    }
}

/** How far to move the picture up so that [target] stays visible above a keyboard. */
fun liftAbove(target: Float?, viewHeight: Float, keyboardHeight: Float): Float {
    val visible = viewHeight - keyboardHeight
    if (target == null || target < visible * 0.85f) return 0f
    return (target - visible / 2).coerceIn(0f, keyboardHeight)
}
