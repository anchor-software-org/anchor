package com.anchor

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.anchor.plugin.ExtensionsPlugin
import com.anchor.ui.ExtensionCard
import com.anchor.ui.RenderUiNode
import org.anchor.sdk.v2.capabilities.ui.ExtensionDescriptor
import org.anchor.sdk.v2.capabilities.ui.ExtensionStatus
import org.anchor.sdk.v2.capabilities.ui.UiButton
import org.anchor.sdk.v2.capabilities.ui.UiGrid
import org.anchor.sdk.v2.capabilities.ui.UiNode
import org.anchor.sdk.v2.capabilities.ui.UiSelect
import org.anchor.sdk.v2.capabilities.ui.UiSelectOption
import org.anchor.sdk.v2.capabilities.ui.UiSize
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Extension controls have to be easy to hit on a phone. */
@RunWith(AndroidJUnit4::class)
class ExtensionUiTest {
    @get:Rule
    val compose = createComposeRule()

    private fun show(node: UiNode) {
        val plugin = ExtensionsPlugin(InstrumentationRegistry.getInstrumentation().targetContext)
        compose.setContent {
            Box(Modifier.width(308.dp)) { RenderUiNode("test", node, plugin) }
        }
    }

    private fun button(label: String, size: UiSize = UiSize.UI_SIZE_DEFAULT) =
        UiNode.newBuilder()
            .setButton(UiButton.newBuilder().setId(label).setLabel(label).setIconName("next").setSize(size))
            .build()

    @Test
    fun gridButtonsFillTheirColumn() {
        val grid = UiGrid.newBuilder().setColumns(2).setGap(8)
            .addChildren(button("A")).addChildren(button("Longer label"))
        show(UiNode.newBuilder().setGrid(grid).build())
        for (label in listOf("A", "Longer label")) {
            compose.onNodeWithText(label).assertWidthIsEqualTo(150.dp).assertHeightIsAtLeast(48.dp)
        }
    }

    @Test
    fun largeButtonsFillTheWidth() {
        show(button("Previous", UiSize.UI_SIZE_LARGE))
        compose.onNodeWithText("Previous").assertWidthIsEqualTo(308.dp).assertHeightIsAtLeast(80.dp)
    }

    @Test
    fun extraLargeButtonsAreTheTallest() {
        show(button("Next", UiSize.UI_SIZE_EXTRA_LARGE))
        compose.onNodeWithText("Next").assertWidthIsEqualTo(308.dp).assertHeightIsAtLeast(200.dp)
    }

    @Test
    fun everySelectOptionIsVisible() {
        val labels = listOf("No limit") + listOf(5, 10, 15, 20, 30, 45, 60).map { "$it min" }
        val select = UiSelect.newBuilder().setId("length").setSelected("5 min")
            .addAllOptions(labels.map { UiSelectOption.newBuilder().setValue(it).setLabel(it).build() })
        show(UiNode.newBuilder().setSelect(select).build())
        labels.forEach { compose.onNodeWithText(it).assertIsDisplayed().assertHeightIsAtLeast(48.dp) }
    }

    @Test
    fun cardStatusStaysOnOneLineInPortrait() {
        val plugin = ExtensionsPlugin(InstrumentationRegistry.getInstrumentation().targetContext)
        val ext = ExtensionDescriptor.newBuilder().setId("test").setName("Presentation Remote")
            .setDescription("Change slides and keep time from your phone.")
            .setStatus(ExtensionStatus.EXTENSION_STATUS_CRASH_LOOP).build()
        compose.setContent {
            Box(Modifier.width(328.dp)) { ExtensionCard(ext, pinned = true, plugin = plugin, onOpen = {}) }
        }
        val status = compose.onNodeWithText("Crash loop").getUnclippedBoundsInRoot()
        assertTrue("status is ${status.height} tall", status.height < 40.dp)
        listOf("Restart", "Unpin", "Open").forEach { compose.onNodeWithText(it).assertIsDisplayed() }
    }
}
