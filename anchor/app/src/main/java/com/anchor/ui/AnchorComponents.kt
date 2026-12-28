package com.anchor.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.anchor.ui.theme.AnchorGreen
import com.anchor.ui.theme.AnchorRed
import com.anchor.ui.theme.AnchorSky
import com.anchor.ui.theme.NordDark0
import com.anchor.ui.theme.NordDark1
import com.anchor.ui.theme.NordDark2
import com.anchor.ui.theme.NordLight0
import com.anchor.ui.theme.NordLight1
import com.anchor.ui.theme.NordLight2
import com.anchor.ui.theme.NordMuted

/**
 * Primary sky-blue action button matching desktop `primary_btn`:
 * sharp zero-radius corners, `#5B9BEA` fill, `#2E3440` ink text.
 */
@Composable
fun AnchorPrimaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    contentPadding: PaddingValues = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
    content: @Composable RowScope.() -> Unit,
) {
    Button(
        onClick = onClick,
        modifier = modifier,
        enabled = enabled,
        shape = RectangleShape,
        colors = ButtonDefaults.buttonColors(
            containerColor = AnchorSky,
            contentColor = NordDark0,
            disabledContainerColor = NordDark2,
            disabledContentColor = NordMuted,
        ),
        contentPadding = contentPadding,
        content = content,
    )
}

/**
 * Quiet bordered secondary action button matching desktop `quiet_btn`:
 * sharp zero-radius corners, `NordDark1` fill, 1dp `NordDark2` border, `NordLight1` text.
 */
@Composable
fun AnchorQuietButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    contentPadding: PaddingValues = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
    content: @Composable RowScope.() -> Unit,
) {
    OutlinedButton(
        onClick = onClick,
        modifier = modifier,
        enabled = enabled,
        shape = RectangleShape,
        border = BorderStroke(1.dp, NordDark2),
        colors = ButtonDefaults.outlinedButtonColors(
            containerColor = NordDark1,
            contentColor = NordLight1,
            disabledContentColor = NordMuted,
        ),
        contentPadding = contentPadding,
        content = content,
    )
}

/**
 * Destructive action button (Stop stream, etc.) with sharp zero-radius corners.
 */
@Composable
fun AnchorDangerButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    contentPadding: PaddingValues = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
    content: @Composable RowScope.() -> Unit,
) {
    Button(
        onClick = onClick,
        modifier = modifier,
        enabled = enabled,
        shape = RectangleShape,
        colors = ButtonDefaults.buttonColors(
            containerColor = AnchorRed,
            contentColor = NordLight2,
            disabledContainerColor = NordDark2,
            disabledContentColor = NordMuted,
        ),
        contentPadding = contentPadding,
        content = content,
    )
}

/**
 * Borderless text button with sharp rectangular hit/ripple shape.
 */
@Composable
fun AnchorTextButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    contentColor: Color = AnchorSky,
    contentPadding: PaddingValues = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
    content: @Composable RowScope.() -> Unit,
) {
    TextButton(
        onClick = onClick,
        modifier = modifier,
        enabled = enabled,
        shape = RectangleShape,
        colors = ButtonDefaults.textButtonColors(
            contentColor = contentColor,
            disabledContentColor = NordMuted,
        ),
        contentPadding = contentPadding,
        content = content,
    )
}

/**
 * Sharp, zero-radius toggle switch matching Anchor v2's flat rectangular aesthetic.
 */
@Composable
fun AnchorSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val trackBg = when {
        !enabled -> NordDark0
        checked -> AnchorSky
        else -> NordDark0
    }
    val trackBorder = when {
        !enabled -> NordDark2
        checked -> AnchorSky
        else -> NordDark2
    }
    val thumbColor = when {
        !enabled -> NordMuted
        checked -> NordDark0
        else -> NordLight0
    }

    Box(
        modifier = modifier
            .width(40.dp)
            .height(22.dp)
            .background(trackBg, RectangleShape)
            .border(1.dp, trackBorder, RectangleShape)
            .clickable(enabled = enabled, role = Role.Switch) { onCheckedChange(!checked) }
            .padding(3.dp),
        contentAlignment = if (checked) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Box(
            modifier = Modifier
                .size(14.dp)
                .background(thumbColor, RectangleShape)
        )
    }
}

/** One line of text that gets smaller instead of breaking or being cut off. */
@Composable
fun FitText(
    text: String,
    color: Color,
    fontSize: TextUnit,
    modifier: Modifier = Modifier,
    fontWeight: FontWeight? = null,
    fontFamily: FontFamily? = null,
) {
    var scale by remember(text.length, fontSize) { mutableFloatStateOf(1f) }
    Text(
        text,
        modifier = modifier,
        color = color,
        fontSize = fontSize * scale,
        lineHeight = fontSize * scale * 1.2f,
        fontWeight = fontWeight,
        fontFamily = fontFamily,
        softWrap = false,
        onTextLayout = { if (it.didOverflowWidth && scale > 0.4f) scale *= 0.9f },
    )
}

/** A row of options, one of which is selected. */
@Composable
fun <T> AnchorChoice(
    options: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
) {
    // Every option is as tall as the tallest, in case a label wraps.
    Row(modifier.fillMaxWidth().height(IntrinsicSize.Min).border(1.dp, NordDark2, RectangleShape)) {
        for ((value, label) in options) {
            val isSelected = value == selected
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .background(if (isSelected) AnchorSky else NordDark0, RectangleShape)
                    .selectable(isSelected, role = Role.RadioButton) { onSelect(value) }
                    .padding(horizontal = 4.dp, vertical = 10.dp),
                contentAlignment = Alignment.Center,
            ) {
                FitText(label, color = if (isSelected) NordDark0 else NordLight0, fontSize = 12.5.sp)
            }
        }
    }
}

/**
 * Sharp, zero-radius checkbox matching Anchor v2's flat rectangular aesthetic.
 */
@Composable
fun AnchorCheckbox(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    Box(
        modifier = modifier
            .size(20.dp)
            .background(if (checked) AnchorSky else NordDark0, RectangleShape)
            .border(1.dp, if (checked) AnchorSky else NordDark2, RectangleShape)
            .clickable(enabled = enabled, role = Role.Checkbox) { onCheckedChange(!checked) },
        contentAlignment = Alignment.Center,
    ) {
        if (checked) {
            Canvas(modifier = Modifier.size(12.dp)) {
                val w = size.width
                val h = size.height
                drawLine(
                    color = NordDark0,
                    start = Offset(w * 0.12f, h * 0.52f),
                    end = Offset(w * 0.42f, h * 0.82f),
                    strokeWidth = 2.dp.toPx(),
                    cap = StrokeCap.Square,
                )
                drawLine(
                    color = NordDark0,
                    start = Offset(w * 0.42f, h * 0.82f),
                    end = Offset(w * 0.88f, h * 0.22f),
                    strokeWidth = 2.dp.toPx(),
                    cap = StrokeCap.Square,
                )
            }
        }
    }
}

/**
 * Helper modifier for a standard Anchor v2 container box:
 * 2dp green border when connected, 1dp NordDark2 border otherwise, on NordDark1 surface.
 */
fun Modifier.anchorPanel(connected: Boolean = false): Modifier = this
    .background(NordDark1, RectangleShape)
    .border(
        width = if (connected) 2.dp else 1.dp,
        color = if (connected) AnchorGreen else NordDark2,
        shape = RectangleShape,
    )
