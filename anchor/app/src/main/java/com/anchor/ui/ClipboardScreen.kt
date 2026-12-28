package com.anchor.ui

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.plugin.ClipboardHistoryEntry
import com.anchor.plugin.ClipboardPlugin
import com.anchor.ui.theme.*
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ClipboardScreen(
    clipboardPlugin: ClipboardPlugin,
    isConnected: Boolean,
    onBack: () -> Unit
) {
    val history by clipboardPlugin.history.collectAsState()
    val offer by clipboardPlugin.fileOffer.collectAsState()
    if (offer != null) {
        AlertDialog(
            onDismissRequest = { clipboardPlugin.resolveOffer(false) },
            title = { Text("Send original as a file?") },
            text = { Text("This image couldn’t be sent through the clipboard. The PNG limit is 64 MiB.") },
            confirmButton = {
                TextButton(onClick = { clipboardPlugin.resolveOffer(true) }) { Text("Send file") }
            },
            dismissButton = {
                TextButton(onClick = { clipboardPlugin.resolveOffer(false) }) { Text("Cancel") }
            },
        )
    }

    ClipboardScreenContent(
        history = history,
        isConnected = isConnected,
        onBack = onBack,
        onClearHistory = clipboardPlugin::clearHistory,
        onSendClipboard = clipboardPlugin::sendCurrentClipboard
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ClipboardScreenContent(
    history: List<ClipboardHistoryEntry>,
    isConnected: Boolean,
    onBack: () -> Unit,
    onClearHistory: () -> Unit,
    onSendClipboard: () -> Unit
) {
    Scaffold(
        containerColor = NordDark0,
        topBar = {
            Column {
                TopAppBar(
                    title = {
                        Text(
                            "Clipboard",
                            color = NordLight2,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = onBack) {
                            Icon(
                                painter = painterResource(R.drawable.ic_arrow_back),
                                contentDescription = "Back",
                                tint = NordLight1,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    actions = {
                        if (isConnected && history.isNotEmpty()) {
                            IconButton(onClick = onClearHistory) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_trash),
                                    contentDescription = "Clear history",
                                    tint = NordLight0,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        },
        bottomBar = {
            if (isConnected) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(NordDark0)
                        .navigationBarsPadding()
                ) {
                    HorizontalDivider(thickness = 1.dp, color = NordDark2)
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        AnchorPrimaryButton(
                            onClick = onSendClipboard,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 42.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_send),
                                contentDescription = null,
                                tint = NordDark0,
                                modifier = Modifier.size(16.dp)
                            )
                            Spacer(Modifier.width(8.dp))
                            Text("Send to Desktop", fontSize = 13.sp, fontWeight = FontWeight.Normal)
                        }
                    }
                }
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            when {
                !isConnected -> {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(32.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            "Connect to a desktop to sync clipboard.",
                            color = NordMuted,
                            fontSize = 13.sp
                        )
                    }
                }

                history.isEmpty() -> {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(32.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            "Copy text on your desktop or send from below.",
                            color = NordMuted,
                            fontSize = 13.sp
                        )
                    }
                }

                else -> {
                    val listState = rememberLazyListState()

                    LaunchedEffect(history.size) {
                        if (history.isNotEmpty()) listState.animateScrollToItem(0)
                    }

                    LazyColumn(
                        state = listState,
                        modifier = Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(12.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        items(history, key = { "${it.timestamp}_${it.source}" }) { entry ->
                            ClipboardHistoryCard(entry = entry)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ClipboardHistoryCard(entry: ClipboardHistoryEntry) {
    val isLocal = entry.source == "local"
    val context = LocalContext.current
    val clipboardManager = LocalClipboardManager.current
    val timeStr = remember(entry.timestamp) {
        SimpleDateFormat("HH:mm:ss", Locale.getDefault()).format(Date(entry.timestamp))
    }

    val bitmap = remember(entry.imageBytes) {
        entry.imageBytes?.let { bytes ->
            val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
            options.inJustDecodeBounds = false
            while (maxOf(options.outWidth, options.outHeight) / options.inSampleSize.coerceAtLeast(1) > 768) {
                options.inSampleSize = options.inSampleSize.coerceAtLeast(1) * 2
            }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)?.asImageBitmap()
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel()
            .clickable {
                if (entry.isImage && entry.imageBytes != null) {
                    try {
                        val file = java.io.File(context.cacheDir, "clipboard_image.png")
                        file.outputStream().use { out ->
                            out.write(entry.imageBytes)
                        }
                        val uri = androidx.core.content.FileProvider.getUriForFile(
                            context,
                            "${context.packageName}.fileprovider",
                            file
                        )
                        val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE)
                            as android.content.ClipboardManager
                        val clip = android.content.ClipData.newUri(
                            context.contentResolver,
                            "anchor image",
                            uri
                        )
                        cm.setPrimaryClip(clip)
                    } catch (_: Exception) {
                    }
                } else if (entry.text != null) {
                    clipboardManager.setText(AnnotatedString(entry.text))
                }
            }
            .padding(12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = if (isLocal) "Sent" else "Received",
                color = if (isLocal) AnchorSky else AnchorGreen,
                fontSize = 11.sp,
                fontWeight = FontWeight.Normal,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Text(formatSize(entry.sizeBytes), color = NordMuted, fontSize = 11.sp, fontFamily = AnchorMono)
                Text("·", color = NordMuted, fontSize = 11.sp)
                Text(timeStr, color = NordMuted, fontSize = 11.sp, fontFamily = AnchorMono)
            }
        }

        Spacer(Modifier.height(8.dp))

        if (entry.isImage && bitmap != null) {
            Image(
                bitmap = bitmap,
                contentDescription = "Clipboard image",
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = 200.dp),
                contentScale = ContentScale.FillWidth
            )
        } else if (entry.text != null) {
            Text(
                text = entry.text,
                color = NordLight2,
                fontSize = 13.sp,
                maxLines = 4,
                overflow = TextOverflow.Ellipsis,
                lineHeight = 18.sp
            )
        }
    }
}

@Preview(name = "Clipboard Filled", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun ClipboardScreenPreview() {
    AnchorTheme(darkTheme = true) {
        ClipboardScreenContent(
            history = listOf(
                ClipboardHistoryEntry(
                    text = "git status\ncargo run --release\n./gradlew installDebug",
                    source = "local",
                    timestamp = 1_712_345_678_000,
                    compressed = true,
                    sizeBytes = 68
                ),
                ClipboardHistoryEntry(
                    text = "Desktop copied a longer block of text so we can verify truncation, spacing, and the card layout in preview mode.",
                    source = "desktop",
                    timestamp = 1_712_345_318_000,
                    compressed = false,
                    sizeBytes = 118
                )
            ),
            isConnected = true,
            onBack = {},
            onClearHistory = {},
            onSendClipboard = {}
        )
    }
}

@Preview(name = "Clipboard Empty", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun ClipboardScreenEmptyPreview() {
    AnchorTheme(darkTheme = true) {
        ClipboardScreenContent(
            history = emptyList(),
            isConnected = true,
            onBack = {},
            onClearHistory = {},
            onSendClipboard = {}
        )
    }
}

@Preview(name = "Clipboard Disconnected", showBackground = true, backgroundColor = 0xFF2E3440, widthDp = 412, heightDp = 915)
@Composable
private fun ClipboardScreenDisconnectedPreview() {
    AnchorTheme(darkTheme = true) {
        ClipboardScreenContent(
            history = emptyList(),
            isConnected = false,
            onBack = {},
            onClearHistory = {},
            onSendClipboard = {}
        )
    }
}

private fun formatSize(bytes: Int): String = when {
    bytes < 1024 -> "${bytes}B"
    bytes < 1024 * 1024 -> "${bytes / 1024}KB"
    else -> "${"%.1f".format(bytes / (1024.0 * 1024.0))}MB"
}
