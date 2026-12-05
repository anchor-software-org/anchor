package com.anchor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.R
import com.anchor.plugin.CommandEntry
import com.anchor.plugin.CommandResult
import com.anchor.plugin.CommandsPlugin
import com.anchor.ui.theme.*

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CommandsScreen(
    commandsPlugin: CommandsPlugin,
    isConnected: Boolean,
    onBack: () -> Unit,
    onMenuClick: () -> Unit
) {
    val commands by commandsPlugin.commands.collectAsState()
    val lastResult by commandsPlugin.lastResult.collectAsState()
    val snackbarHostState = remember { SnackbarHostState() }

    // Refresh the list when the screen opens and a device is connected.
    LaunchedEffect(isConnected) {
        if (isConnected) commandsPlugin.requestList()
    }

    // Surface execution status as a snackbar.
    LaunchedEffect(lastResult) {
        val r = lastResult ?: return@LaunchedEffect
        val text = when (r.status) {
            CommandResult.Status.STARTED -> "${r.name}: started"
            CommandResult.Status.DONE -> "${r.name}: done"
            CommandResult.Status.FAILED ->
                "${r.name}: failed" + (r.error?.let { " ($it)" }
                    ?: r.exitCode?.let { " (exit $it)" } ?: "")
        }
        snackbarHostState.showSnackbar(text)
        commandsPlugin.clearLastResult()
    }

    Scaffold(
        containerColor = NordDark0,
        snackbarHost = {
            SnackbarHost(snackbarHostState) { data ->
                Snackbar(
                    snackbarData = data,
                    shape = RectangleShape,
                    containerColor = NordDark1,
                    contentColor = NordLight2,
                )
            }
        },
        topBar = {
            Column {
                TopAppBar(
                    title = {
                        Text(
                            "Commands",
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
                        IconButton(onClick = onMenuClick) {
                            Icon(
                                painter = painterResource(R.drawable.ic_menu),
                                contentDescription = "Menu",
                                tint = NordLight1,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = NordDark0)
                )
                HorizontalDivider(thickness = 1.dp, color = NordDark2)
            }
        }
    ) { padding ->
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            when {
                !isConnected -> CenteredHint("Connect to a desktop to use commands.")
                commands.isEmpty() -> CenteredHint("No commands yet.\nAdd them on the desktop.")
                else -> LazyVerticalGrid(
                    columns = GridCells.Adaptive(minSize = 160.dp),
                    contentPadding = PaddingValues(12.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.fillMaxSize()
                ) {
                    items(commands, key = { it.id }) { cmd ->
                        CommandCard(cmd = cmd, onClick = { commandsPlugin.runCommand(cmd.id) })
                    }
                }
            }
        }
    }
}

@Composable
private fun CommandCard(cmd: CommandEntry, onClick: () -> Unit) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .anchorPanel()
            .clickable(onClick = onClick)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(
                modifier = Modifier
                    .size(30.dp)
                    .background(NordDark0, RectangleShape)
                    .border(1.dp, NordDark2, RectangleShape),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_play),
                    contentDescription = null,
                    tint = AnchorSky,
                    modifier = Modifier.size(16.dp)
                )
            }
            Spacer(Modifier.width(10.dp))
            Text(
                cmd.name,
                color = NordLight2,
                fontSize = 14.sp,
                fontWeight = FontWeight.Normal,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
        }
        if (cmd.description.isNotEmpty()) {
            Text(
                cmd.description,
                color = NordLight0,
                fontSize = 12.sp,
                fontWeight = FontWeight.Normal,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis
            )
        }
        if (cmd.detach) {
            Text(
                "detached",
                color = AnchorSky,
                fontSize = 11.sp,
                fontFamily = AnchorMono,
                fontWeight = FontWeight.Normal,
            )
        }
    }
}

@Composable
private fun CenteredHint(text: String) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Text(text, color = NordMuted, fontSize = 13.sp)
    }
}
