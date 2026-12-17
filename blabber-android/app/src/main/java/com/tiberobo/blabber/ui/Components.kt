package com.tiberobo.blabber.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import uniffi.blabber_ffi.ConnectionKindFfi
import uniffi.blabber_ffi.MemberViewFfi

/** Square pixel avatar with initials (the `avatar` / `ownavatar` frames). */
@Composable
fun PxAvatar(text: String, own: Boolean = false, size: Dp = 36.dp, fontSize: Float = 14f, bold: Boolean = false) {
    Box(Modifier.size(size).pxFrame(if (own) "ownavatar" else "avatar"), contentAlignment = Alignment.Center) {
        Text(text, style = Theme.font(fontSize, bold, if (own) Theme.primaryFg else Theme.foreground), maxLines = 1)
    }
}

/** Presence dot: green direct, orange relayed, red offline; ringed in the panel color. */
@Composable
fun StatusDot(member: MemberViewFfi, modifier: Modifier = Modifier, size: Dp = 14.dp) {
    val color = when {
        !member.online -> Theme.offline
        member.connection == ConnectionKindFfi.RELAYED -> Theme.relayed
        else -> Theme.online
    }
    Box(modifier.size(size).background(Theme.background, CircleShape).padding(2.dp)) {
        Box(Modifier.fillMaxSize().background(color, CircleShape))
    }
}

/** A tap target without ripple (the pixel UI has its own pressed states). */
@Composable
fun Modifier.plainClickable(onClick: () -> Unit): Modifier =
    clickable(remember { MutableInteractionSource() }, indication = null, onClick = onClick)

/**
 * A centered pixel-panel dialog over a dimmed backdrop: title in the title
 * color and a close button.
 */
@Composable
fun PxDialog(title: String, onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Box(
            Modifier.fillMaxSize().imePadding().plainClickable(onDismiss),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                Modifier
                    .padding(horizontal = 16.dp)
                    .widthIn(max = 440.dp)
                    .fillMaxWidth()
                    .plainClickable {} // taps inside don't dismiss
                    .pxFrame("panel")
                    .padding(22.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Row(verticalAlignment = Alignment.Top) {
                    Text(title, style = Theme.font(18f, bold = true, color = Theme.title), modifier = Modifier.weight(1f))
                    Spacer(Modifier.width(12.dp))
                    PxIconButton("x", color = Theme.mutedFg, scale = 2f / 3f, size = 28.dp, onClick = onDismiss)
                }
                content()
            }
        }
    }
}

/**
 * A right-side drawer over a dimmed backdrop: a segment frame with a 60dp
 * header (title + close) and a divider. Place it last in a full-size Box.
 */
@Composable
fun PxDrawer(
    visible: Boolean,
    onDismiss: () -> Unit,
    header: @Composable RowScope.() -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    BackHandler(visible, onDismiss)
    Box(Modifier.fillMaxSize()) {
        AnimatedVisibility(visible, enter = fadeIn(), exit = fadeOut()) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.25f)).plainClickable(onDismiss))
        }
        AnimatedVisibility(
            visible,
            modifier = Modifier.align(Alignment.CenterEnd),
            enter = slideInHorizontally { it },
            exit = slideOutHorizontally { it },
        ) {
            Column(
                Modifier
                    .systemBarsPadding()
                    .padding(end = 6.dp, bottom = 6.dp)
                    .width(296.dp)
                    .fillMaxHeight()
                    .plainClickable {}
                    .pxFrame("segment"),
            ) {
                Row(
                    Modifier.height(60.dp).padding(start = 17.dp, end = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, content = header)
                    PxIconButton("x", onClick = onDismiss)
                }
                PxLine()
                Column(Modifier.fillMaxSize(), content = content)
            }
        }
    }
}

/** An empty-state block: icon in an avatar frame plus a muted message. */
@Composable
fun EmptyState(icon: String, text: String) {
    Column(Modifier.padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.size(64.dp).pxFrame("avatar"), contentAlignment = Alignment.Center) {
            PxIcon(icon, scale = 4f / 3f, color = Theme.mutedFg)
        }
        Spacer(Modifier.height(12.dp))
        Text(text, style = Theme.font(15f, color = Theme.mutedFg), textAlign = TextAlign.Center)
    }
}

/** Error text in the destructive color. */
@Composable
fun ErrorText(text: String?) {
    if (text != null) Text(text, style = Theme.font(14f, color = Theme.destructive))
}

/** A muted explanation under a setting. */
@Composable
fun HintText(text: String) = Text(text, style = Theme.font(13f, color = Theme.mutedFg))
