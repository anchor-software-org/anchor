package com.anchor.ui

import android.content.Context
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.roundToIntRect
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.viewinterop.AndroidView
import com.anchor.R
import com.anchor.plugin.VideoPlugin
import com.anchor.ui.theme.AnchorMono
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark2
import com.anchor.ui.theme.NordLight2
import com.anchor.ui.theme.NordMuted

/** Keeps the picture's shape. A SurfaceView moves smoothly only when it's changed as a View. */
private class PictureFrame(context: Context) : FrameLayout(context) {
    val surface = SurfaceView(context).also { addView(it) }
    private var picture = IntSize.Zero

    fun show(size: IntSize, zoom: Float, pan: Offset) {
        surface.scaleX = zoom
        surface.scaleY = zoom
        surface.translationX = pan.x
        surface.translationY = pan.y
        if (picture != size) {
            picture = size
            requestLayout()
        }
    }

    private fun fitted(width: Int, height: Int) =
        StreamViewport(Size(width.toFloat(), height.toFloat()), picture.toSize()).fitted.roundToIntRect()

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val height = MeasureSpec.getSize(heightMeasureSpec)
        setMeasuredDimension(width, height)
        val fitted = fitted(width, height)
        surface.measure(
            MeasureSpec.makeMeasureSpec(fitted.width, MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(fitted.height, MeasureSpec.EXACTLY),
        )
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        val fitted = fitted(right - left, bottom - top)
        surface.layout(fitted.left, fitted.top, fitted.right, fitted.bottom)
    }
}

@Composable
fun VideoSurface(
    videoPlugin: VideoPlugin,
    modifier: Modifier = Modifier,
    isFullscreen: Boolean = false,
    onToggleFullscreen: () -> Unit = {},
    zoom: Float = 1f,
    pan: Offset = Offset.Zero,
) {
    val isReceiving by videoPlugin.isReceiving.collectAsState()
    val fps by videoPlugin.fps.collectAsState()
    val size by videoPlugin.videoSize.collectAsState()

    Box(
        modifier = modifier
            .background(if (isFullscreen) Color.Black else NordDark0, RectangleShape)
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = { onToggleFullscreen() })
            }
    ) {
        AndroidView(
            factory = { context ->
                PictureFrame(context).apply {
                    surface.holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) {
                            videoPlugin.setSurface(holder.surface)
                        }

                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            videoPlugin.clearSurface()
                        }
                    })
                }
            },
            update = { it.show(size, zoom, pan) },
            modifier = Modifier.fillMaxSize()
        )

        if (!isReceiving) {
            var targetRotation by remember { mutableFloatStateOf(0f) }
            val rotation by animateFloatAsState(
                targetValue = targetRotation,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioMediumBouncy,
                    stiffness = Spring.StiffnessLow,
                ),
                label = "anchorTapSpin",
            )
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(NordDark0, RectangleShape)
                    .pointerInput(Unit) {
                        detectTapGestures(
                            onTap = { targetRotation += 360f },
                            onDoubleTap = { onToggleFullscreen() },
                        )
                    },
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Image(
                        painter = painterResource(id = R.drawable.anchor_logo),
                        contentDescription = "Waiting for stream",
                        colorFilter = androidx.compose.ui.graphics.ColorFilter.tint(com.anchor.ui.theme.AnchorIconColor),
                        modifier = Modifier
                            .size(56.dp)
                            .graphicsLayer { rotationZ = rotation }
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) {
                                targetRotation += 360f
                            },
                    )
                    Text(
                        text = "Waiting for stream",
                        color = NordMuted,
                        fontSize = 12.sp,
                        fontFamily = AnchorMono,
                    )
                }
            }
        }

        // In fullscreen this is with the quality choices.
        if (isReceiving && !isFullscreen) {
            Text(
                text = "$fps fps",
                style = MaterialTheme.typography.labelSmall,
                color = NordLight2,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(12.dp)
                    .background(NordDark0.copy(alpha = 0.8f), RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
                    .padding(horizontal = 6.dp, vertical = 2.dp)
            )
        }
    }
}
