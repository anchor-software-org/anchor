package com.anchor

import android.app.Application
import android.content.Context
import android.content.ContextWrapper
import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.anchor.data.ConnectionState
import com.anchor.data.ConnectionStatus
import com.anchor.data.PairedDeviceDisplay
import com.anchor.data.TrustedDeviceEntry
import com.anchor.plugin.ClipboardHistoryEntry
import com.anchor.plugin.CommandEntry
import com.anchor.plugin.MediaPlaybackState
import com.anchor.plugin.NotificationPlugin
import com.anchor.plugin.PairingPrompt
import com.anchor.plugin.TransferDirection
import com.anchor.plugin.TransferRecord
import com.anchor.plugin.VideoPlugin
import com.anchor.presentation.MainViewModel
import com.anchor.ui.AudioScreen
import com.anchor.ui.ClipboardScreen
import com.anchor.ui.CommandsScreen
import com.anchor.ui.ExtensionsScreen
import com.anchor.ui.FilesScreen
import com.anchor.ui.ThemesScreen
import com.anchor.ui.theme.AnchorTheme
import com.anchor.ui.theme.NordDark0
import kotlinx.coroutines.flow.MutableStateFlow
import org.anchor.sdk.v2.capabilities.ui.*
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/**
 * Draws every screen with long names, narrow phones and large text, and checks
 * that nothing is squeezed. Set LAYOUT_SHOTS to a folder to save the pictures.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class)
class LayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val app = AnchorApplication().also {
        ContextWrapper::class.java.getDeclaredMethod("attachBaseContext", Context::class.java)
            .apply { isAccessible = true }
            .invoke(it, org.robolectric.RuntimeEnvironment.getApplication())
    }

    /** Screens that ask for the app get the one with the mock data. */
    private val context by lazy {
        object : ContextWrapper(compose.activity) {
            override fun getApplicationContext(): Context = app
        }
    }

    private fun Any.fill(field: String, value: Any?) {
        @Suppress("UNCHECKED_CAST")
        val flow = javaClass.getDeclaredField(field).apply { isAccessible = true }.get(this) as MutableStateFlow<Any?>
        flow.value = value
    }

    private fun viewModel(connected: Boolean): MainViewModel {
        app.getSharedPreferences("anchor_prefs", Context.MODE_PRIVATE).edit().putString("auto_connect", "OFF").commit()
        val vm = MainViewModel(app)
        val name = "living-room-workstation.local"
        app.fill(
            "_connectionState",
            if (connected) ConnectionState(ConnectionStatus.CONNECTED, name, 5027, deviceId = "a")
            else ConnectionState(error = "Couldn't reach $name. Check that both devices are on the same network."),
        )
        app.fill("_latencyMs", 1234)
        app.fill("_desktopBattery", 100 to "Not charging")
        app.videoPlugin.handleStreamInfo(
            """{"type":"stream_status","state":"error","error":"The desktop couldn't capture this screen. Choose another one."}""",
        )
        app.videoPlugin.fill("_availableDisplays", listOf(
            VideoPlugin.Display(0, "Dell Inc. DELL U2723QE", 3840, 2160),
            VideoPlugin.Display(1, "Extended display for the phone", 1080, 2340),
        ))
        vm.fill("_savedDevices", listOf(
            TrustedDeviceEntry("a", name, "", 1, 1, "192.168.100.142"),
            TrustedDeviceEntry("b", "Work laptop", "", 1, 1, "192.168.100.143"),
        ))
        vm.fill("_pairedDevices", listOf(PairedDeviceDisplay("a1b2c3d4e5", name, "", 1, 1, isOnline = true)))
        app.mediaPlugin.fill("_permissionGranted", true)
        app.commandsPlugin.fill("_commands", listOf(
            CommandEntry("1", "Restart the media server and clear its cache", "Stops the service, clears its cache and starts it again.", true),
            CommandEntry("2", "Lock", "", false),
        ))
        app.fileTransferPlugin.fill("_history", listOf(
            TransferRecord("Screenshot_20260101_120000_anchor_extension_page.jpg", TransferDirection.RECEIVED, 123_456_789, 1_712_345_678_000, null, "image/jpeg"),
            TransferRecord("notes.pdf", TransferDirection.SENT, 88_000, 1_712_345_318_000, null, "application/pdf"),
        ))
        app.clipboardPlugin.fill("_history", listOf(
            ClipboardHistoryEntry("https://example.com/" + "a-very-long-path/".repeat(12), source = "desktop", timestamp = 1_712_345_678_000, compressed = true, sizeBytes = 123_456),
            ClipboardHistoryEntry("Hi", source = "local", timestamp = 1_712_345_678_000, compressed = false, sizeBytes = 2),
        ))
        val media = MediaPlaybackState(
            "desktop", "The Rime of the Ancient Mariner (Live at Long Beach Arena, 1998 Remaster)", "Iron Maiden and Friends",
            "Live After Death", "Firefox Developer Edition", "playing", 3_723_000, 7_446_000, true, true, true, true, true,
        )
        app.mediaPlugin.fill("_desktopPlayback", media)
        app.mediaPlugin.fill("_phonePlayback", media.copy(source = "phone"))
        app.extensionsPlugin.fill("_extensions", extensions)
        app.extensionsPlugin.fill("_pinnedIds", setOf("remote"))
        return vm
    }

    private fun node(build: UiNode.Builder.() -> Unit) = UiNode.newBuilder().apply(build).build()
    private fun text(text: String, emphasis: UiEmphasis = UiEmphasis.UI_EMPHASIS_BODY) =
        node { setText(UiText.newBuilder().setText(text).setEmphasis(emphasis)) }
    private fun badge(text: String) = node { setBadge(UiBadge.newBuilder().setText(text).setTone(UiTone.UI_TONE_SUCCESS)) }
    private fun button(label: String, size: UiSize = UiSize.UI_SIZE_DEFAULT, icon: String = "next") =
        node { setButton(UiButton.newBuilder().setId(label).setLabel(label).setIconName(icon).setSize(size)) }
    private fun metric(label: String, value: String, unit: String, size: UiSize = UiSize.UI_SIZE_DEFAULT) =
        node { setMetric(UiMetric.newBuilder().setLabel(label).setValue(value).setUnit(unit).setSize(size)) }
    private fun row(vararg children: UiNode) = node { setHstack(UiHStack.newBuilder().setGap(8).addAllChildren(children.asList())) }
    private fun grid(columns: Int, vararg children: UiNode) =
        node { setGrid(UiGrid.newBuilder().setColumns(columns).setGap(8).addAllChildren(children.asList())) }

    private val controls = mapOf(
        "row of name and badge" to row(text("Living room ceiling lights and lamps"), badge("Connected")),
        "row of badge and text" to row(badge("Up to date"), text("Last checked at 14:32 on Monday, 28 December")),
        "row of buttons" to row(button("Previous"), button("Play"), button("Next track")),
        "row of a button after text" to row(text("Bedroom lamp"), button("Turn everything off")),
        "row of a toggle and a badge" to row(
            node { setToggle(UiToggle.newBuilder().setId("t").setLabel("Bedroom").setChecked(true)) }, badge("Offline"),
        ),
        "two columns" to grid(2, button("Previous slide"), button("Next slide"), button("Black screen"), button("Start")),
        "three columns" to grid(3, button("Previous"), button("Play"), button("Next")),
        "four columns" to grid(4, button("Bright", icon = ""), button("Relax", icon = ""), button("Reading", icon = ""), button("Off", icon = "")),
        "four numbers" to grid(4, metric("Processor", "100", "%"), metric("Memory", "31.2", "GiB"), metric("Download", "118.4", "MB/s"), metric("Temperature", "72", "°C")),
        "two large numbers" to grid(2, metric("Time", "1:23:45", "", UiSize.UI_SIZE_EXTRA_LARGE), metric("Left", "0:36:15", "", UiSize.UI_SIZE_EXTRA_LARGE)),
        "large number" to metric("Requests", "1,234,567", "per minute", UiSize.UI_SIZE_EXTRA_LARGE),
        "toggle" to node { setToggle(UiToggle.newBuilder().setId("t").setLabel("Dim every light in the house when a film starts playing").setChecked(true)) },
        "progress" to node { setProgress(UiProgress.newBuilder().setLabel("Copying Screenshot_20260101_120000 to the living room PC").setValue(1f)) },
        "slider" to node { setSlider(UiSlider.newBuilder().setId("s").setLabel("Brightness of the living room ceiling lights").setMax(6500f).setValue(6500f).setUnit(" kelvin")) },
        "select" to node { setSelect(UiSelect.newBuilder().setId("c").setLabel("Scene").setSelected("a")
            .addOptions(UiSelectOption.newBuilder().setValue("a").setLabel("Late evening with the television on in the living room"))
            .addOptions(UiSelectOption.newBuilder().setValue("b").setLabel("Off"))) },
        "text input" to node { setTextInput(UiTextInput.newBuilder().setId("i").setPlaceholder("Address").setSubmitLabel("Search the network")) },
        "card" to node { setCard(UiCard.newBuilder().setTitle("Living room ceiling lights and lamps").setSubtitle("4 lights, 2 lamps, last changed at 14:32")
            .addChildren(row(text("Status", UiEmphasis.UI_EMPHASIS_TITLE), badge("Connected")))) },
        "extra large button" to button("Start the presentation", UiSize.UI_SIZE_EXTRA_LARGE),
    )

    private fun extension(id: String, name: String, status: ExtensionStatus, root: UiNode, error: String = "") =
        ExtensionDescriptor.newBuilder().setId(id).setName(name).setIconName("monitor").setStatus(status).setError(error)
            .setDescription("Change slides and keep time from your phone.")
            .setUiTree(UiTree.newBuilder().setRoot(root)).build()

    private val extensions = listOf(
        extension("remote", "Presentation Remote", ExtensionStatus.EXTENSION_STATUS_RUNNING, button("Next", UiSize.UI_SIZE_EXTRA_LARGE)),
        extension("lights", "Philips Hue Bridge Controller", ExtensionStatus.EXTENSION_STATUS_CRASH_LOOP, badge("Offline"),
            "The extension stopped 5 times in a minute: connection refused (os error 111)"),
    )

    private val desktopNotifications = listOf(
        NotificationPlugin.DesktopNotification(1, "Firefox Developer Edition Nightly", "Download finished: a-very-long-file-name.tar.gz", "Open the folder to see it.", 1_712_345_678_000),
        NotificationPlugin.DesktopNotification(2, "Mail", "Hi", "", 1_712_345_678_000),
    )

    private data class Problem(val screen: String, val config: String, val text: String, val what: String)

    private class Look(val width: Int, val scale: Float) {
        override fun toString() = "${width}dp x$scale"
    }

    private val looks = listOf(Look(360, 1f), Look(360, 1.3f), Look(320, 1.3f), Look(360, 2f))

    private fun check(screens: Map<String, @Composable () -> Unit>, looks: List<Look> = this.looks) {
        var shown by mutableStateOf<Pair<String, Look>?>(null)
        compose.mainClock.autoAdvance = false
        compose.setContent {
            shown?.let { (name, look) ->
                key(name, look) {
                    CompositionLocalProvider(
                        LocalDensity provides Density(LocalDensity.current.density, look.scale),
                        LocalContext provides context,
                    ) {
                        AnchorTheme(darkTheme = true) {
                            Box(Modifier.fillMaxSize().background(NordDark0)) {
                                Box(Modifier.width(look.width.dp).fillMaxHeight()) { screens.getValue(name)() }
                            }
                        }
                    }
                }
            }
        }
        val problems = mutableListOf<Problem>()
        for (name in screens.keys) for (look in looks) {
            compose.runOnUiThread {
                shown = name to look
                Snapshot.sendApplyNotifications()
            }
            repeat(3) { compose.mainClock.advanceTimeBy(500) }
            problems += squeezed().map { (text, what) -> Problem(name, look.toString(), text, what) }
            save("$name $look", look.width)
        }
        assertTrue(problems.joinToString("\n", "\n") { "${it.screen} [${it.config}] \"${it.text}\": ${it.what}" }, problems.isEmpty())
    }

    /** Text that's broken inside a short word, cut off, or drawn over other text. */
    private fun squeezed(): List<Pair<String, String>> {
        val texts = compose.onAllNodes(SemanticsMatcher("has text layout") { SemanticsActions.GetTextLayoutResult in it.config }, useUnmergedTree = true)
            .fetchSemanticsNodes(atLeastOneRootRequired = false)
            .mapNotNull { node -> layout(node)?.takeIf { it.layoutInput.text.isNotBlank() }?.let { node to it } }
        val found = texts.mapNotNull { (node, result) ->
            val text = result.layoutInput.text.text
            val broken = (0 until result.lineCount - 1).firstNotNullOfOrNull { line ->
                val end = result.getLineEnd(line)
                if (end <= 0 || end >= text.length || text[end - 1].isWhitespace() || text[end].isWhitespace()) null
                else (text.take(end).takeLastWhile { !it.isWhitespace() } + text.drop(end).takeWhile { !it.isWhitespace() })
                    .takeIf { it.length <= 16 }
            }
            val visible = node.boundsInRoot
            when {
                broken != null -> text to "breaks inside \"$broken\""
                result.didOverflowHeight && result.multiParagraph.height > result.size.height + 1 -> text to "is cut off at the bottom"
                visible.height > 0 && visible.width < node.size.width - 1 -> text to "is cut off at the side"
                else -> null
            }
        }
        // A text field's label sits on its border.
        val plain = texts.filterNot { (node, _) ->
            generateSequence(node) { it.parent }.any { SemanticsActions.SetText in it.config }
        }
        val overlaps = plain.flatMapIndexed { i, (a, one) ->
            plain.drop(i + 1).filter { (b, _) ->
                val both = a.boundsInRoot.intersect(b.boundsInRoot)
                both.width > 2 && both.height > 2
            }.map { (_, other) -> one.layoutInput.text.text to "overlaps \"${other.layoutInput.text.text}\"" }
        }
        val controls = compose.onAllNodes(hasClickAction(), useUnmergedTree = true)
            .fetchSemanticsNodes(atLeastOneRootRequired = false)
            .filter { it.boundsInRoot.height > 0 || it.size.width == 0 }
            .filter { it.size.width < 20 || it.boundsInRoot.width < it.size.width - 1 }
            .map { "${it.config.getOrNull(SemanticsProperties.Role) ?: "Control"}" to "is ${it.size.width} wide and ${it.boundsInRoot.width.toInt()} shows" }
        return found + overlaps + controls
    }

    private fun layout(node: SemanticsNode): TextLayoutResult? = mutableListOf<TextLayoutResult>().also {
        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(it)
    }.firstOrNull()

    private fun save(name: String, width: Int) {
        val folder = System.getenv("LAYOUT_SHOTS") ?: return
        compose.runOnUiThread {
            val view = compose.activity.window.decorView
            val px = (width * view.resources.displayMetrics.density).toInt()
            val bitmap = Bitmap.createBitmap(px, view.height, Bitmap.Config.ARGB_8888)
            view.draw(Canvas(bitmap))
            File(folder, "${name.replace(' ', '_')}.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
    }

    @Test
    @Config(qualifiers = "w400dp-h1400dp-mdpi")
    fun extensionControls() {
        val plugin = app.extensionsPlugin
        check(controls.mapValues { (_, node) -> { com.anchor.ui.RenderUiNode("test", node, plugin) } }, listOf(Look(300, 1f), Look(300, 1.3f)))
    }

    private fun screens(vm: MainViewModel, connected: Boolean): Map<String, @Composable () -> Unit> = mapOf(
        "main" to { MainContent(vm, {}, {}) },
        "pairing" to { PairingDialog(PairingPrompt("living-room-workstation.local", "012345"), {}, {}) },
        "pairing, confirmed here" to {
            PairingDialog(PairingPrompt("living-room-workstation.local", "012345", confirmed = true), {}, {})
        },
        "drawer" to { DrawerContent(vm, Screen.Main, drawerState = rememberDrawerState(DrawerValue.Open), onNavigate = {}) },
        "sideboat" to { SideboatScreen(vm, {}, {}) },
        "settings" to { SettingsScreen(vm, protocol = "Fix the picture on small phones (#123)") },
        "themes" to { ThemesScreen(vm.themeStore, connected, { true }, {}, {}) },
        "notifications" to { NotificationsScreen(vm) },
        "notification list" to {
            NotificationsScreenContent(connected, true, true, desktopNotifications, {}, {}, {}, {})
        },
        "no notifications" to { NotificationsScreenContent(connected, true, true, emptyList(), {}, {}, {}, {}) },
        "notification apps" to { NotificationAppsScreen(vm) },
        "sms" to { SmsAccessScreen() },
        "remote input" to { RemoteInputScreen(vm) },
        "clipboard" to { ClipboardScreen(vm.clipboardPlugin, connected, {}) },
        "files" to { FilesScreen(vm.fileTransferPlugin) {} },
        "camera" to { CameraScreen(vm, {}, {}) },
        "audio" to { AudioScreen(vm.audioPlugin, connected, {}, {}) },
        "media" to { MediaScreen(vm) },
        "commands" to { CommandsScreen(vm.commandsPlugin, connected, {}, {}) },
        "extensions" to { ExtensionsScreen(vm.extensionsPlugin, connected, null, false, {}, {}, {}) },
        "extension page" to { ExtensionsScreen(vm.extensionsPlugin, connected, "lights", false, {}, {}, {}) },
    )

    @Test
    @Config(qualifiers = "w400dp-h2600dp-mdpi")
    fun connectedScreens() = check(screens(viewModel(true), true).mapKeys { "on ${it.key}" })

    @Test
    @Config(qualifiers = "w400dp-h2600dp-mdpi")
    fun disconnectedScreens() = check(screens(viewModel(false), false).mapKeys { "off ${it.key}" })

    @Test
    @Config(qualifiers = "w780dp-h360dp-land-mdpi")
    fun landscapeScreens() = check(screens(viewModel(true), true).mapKeys { "land ${it.key}" }, listOf(Look(780, 1f), Look(780, 1.3f)))
}
