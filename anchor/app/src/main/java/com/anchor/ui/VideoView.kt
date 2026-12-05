package com.anchor.ui

import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.anchor.R
import com.anchor.plugin.VideoPlugin
import com.anchor.ui.theme.AnchorMono
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark2
import com.anchor.ui.theme.NordLight2
import com.anchor.ui.theme.NordMuted

@Composable
fun VideoSurface(
    videoPlugin: VideoPlugin,
    modifier: Modifier = Modifier,
    isFullscreen: Boolean = false,
    onToggleFullscreen: () -> Unit = {}
) {
    val isReceiving by videoPlugin.isReceiving.collectAsState()
    val fps by videoPlugin.fps.collectAsState()

    Box(
        modifier = modifier
            .background(if (isFullscreen) Color.Black else NordDark0, RectangleShape)
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = { onToggleFullscreen() })
            }
    ) {
        AndroidView(
            factory = { context ->
                SurfaceView(context).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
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
            modifier = Modifier.fillMaxSize()
        )

        if (!isReceiving) {
            val infiniteTransition = rememberInfiniteTransition(label = "anchorSpin")
            val rotation by infiniteTransition.animateFloat(
                initialValue = 0f,
                targetValue = 360f,
                animationSpec = infiniteRepeatable(
                    animation = tween(durationMillis = 2800, easing = LinearEasing),
                    repeatMode = RepeatMode.Restart,
                ),
                label = "anchorRotation",
            )
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(NordDark0, RectangleShape),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Image(
                        painter = painterResource(id = R.drawable.anchor_logo),
                        contentDescription = "Waiting for stream",
                        modifier = Modifier
                            .size(56.dp)
                            .graphicsLayer { rotationZ = rotation },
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

        // FPS counter — always visible when receiving
        if (isReceiving) {
            Text(
                text = "$fps fps",
                style = MaterialTheme.typography.labelSmall,
                color = NordLight2,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(if (isFullscreen) 16.dp else 12.dp)
                    .background(NordDark0.copy(alpha = 0.8f), RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape)
                    .padding(horizontal = 6.dp, vertical = 2.dp)
            )
        }
    }
}
