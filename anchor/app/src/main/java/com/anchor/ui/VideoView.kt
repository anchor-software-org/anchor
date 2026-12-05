package com.anchor.ui

import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.anchor.R
import com.anchor.plugin.VideoPlugin
import com.anchor.ui.theme.AnchorMono
import com.anchor.ui.theme.AnchorSky
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark1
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
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(NordDark0, RectangleShape),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    modifier = Modifier
                        .padding(horizontal = 24.dp)
                        .widthIn(max = 320.dp)
                        .fillMaxWidth()
                        .background(NordDark1, RectangleShape)
                        .border(1.dp, NordDark2, RectangleShape),
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(2.dp)
                            .background(AnchorSky, RectangleShape),
                    )
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 20.dp, vertical = 18.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .background(NordDark0, RectangleShape)
                                .border(1.dp, NordDark2, RectangleShape),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_sailboat),
                                contentDescription = null,
                                tint = NordLight2,
                                modifier = Modifier.size(22.dp),
                            )
                        }
                        Text(
                            text = "Waiting for stream",
                            color = NordLight2,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = "SIDEBOAT · AWAITING H.264 KEYFRAME",
                            color = NordMuted,
                            fontSize = 10.5.sp,
                            fontFamily = AnchorMono,
                            letterSpacing = 0.8.sp,
                        )
                        Spacer(Modifier.height(2.dp))
                        LinearProgressIndicator(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(2.dp),
                            color = AnchorSky,
                            trackColor = NordDark2,
                        )
                    }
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
