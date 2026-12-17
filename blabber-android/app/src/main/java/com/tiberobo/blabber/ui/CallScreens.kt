package com.tiberobo.blabber.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import com.tiberobo.blabber.BlabberService
import uniffi.blabber_ffi.CallStateFfi
import kotlin.math.roundToInt

/** Fullscreen voice call (mockup page 6): Minimize, participants, mute + hang up. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun CallFullscreen(service: BlabberService, call: CallStateFfi) {
    val participants = service.participantsByRoom[call.roomId].orEmpty()
    BackHandler { service.callMinimized = true }
    Box(Modifier.fillMaxSize().background(Theme.background).plainClickable {}.systemBarsPadding()) {
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 24.dp, vertical = 80.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            FlowRow(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(24.dp, Alignment.CenterHorizontally),
                verticalArrangement = Arrangement.spacedBy(24.dp),
            ) {
                participants.forEach { pid ->
                    val name = service.participantName(call.spaceId, pid)
                    Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        PxAvatar(initials(name), size = 112.dp, fontSize = 25f)
                        Text(name, style = Theme.font(16f, color = Theme.mutedFg), maxLines = 1,
                            textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 120.dp))
                    }
                }
            }
            if (participants.isEmpty()) Text("You're the only one here.", style = Theme.font(15f, color = Theme.mutedFg))
        }

        Row(
            Modifier.align(Alignment.BottomCenter).padding(bottom = 14.dp),
            horizontalArrangement = Arrangement.spacedBy(26.dp),
        ) {
            PxButton({ service.launch { service.toggleMute() } }, frame = "bigbutton", fill = false) {
                PxIcon(if (call.muted) "mic-off" else "mic", Modifier.padding(horizontal = 20.dp), 4f / 3f,
                    if (call.muted) Theme.destructive else Theme.foreground)
            }
            PxButton({ service.launch { service.leaveChannel() } }, frame = "bigbutton", fill = false) {
                PxIcon("phone-off", Modifier.padding(horizontal = 20.dp), 4f / 3f, Theme.destructive)
            }
        }

        PxButton({ service.callMinimized = true }, Modifier.align(Alignment.TopEnd).padding(end = 16.dp, top = 5.dp), fill = false) {
            Row(Modifier.padding(start = 5.dp, end = 9.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                PxIcon("minimize-2", scale = 2f / 3f)
                Text("Minimize")
            }
        }
    }
}

/** The minimized, draggable call pill (`CallMinimizedPill.vue`). */
@Composable
fun CallPill(service: BlabberService, call: CallStateFfi) {
    val participants = service.participantsByRoom[call.roomId].orEmpty()
    var offset by remember { mutableStateOf(Offset.Zero) }
    val density = LocalDensity.current
    Box(Modifier.fillMaxSize().systemBarsPadding().padding(start = 24.dp, bottom = 110.dp), contentAlignment = Alignment.BottomStart) {
        Row(
            Modifier
                .offset { IntOffset(offset.x.roundToInt(), offset.y.roundToInt()) }
                .pxFrame("panel")
                .padding(horizontal = 18.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                Modifier.pointerInput(Unit) { detectDragGestures { change, drag -> change.consume(); offset += drag } },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                PxIcon("grip-vertical", color = Theme.mutedFg.copy(alpha = 0.6f))
                Row {
                    participants.take(3).forEachIndexed { i, pid ->
                        Box(Modifier.offset(x = with(density) { (-14 * i).dp })) {
                            PxAvatar(initials(service.participantName(call.spaceId, pid)), size = 44.dp)
                        }
                    }
                }
                if (participants.size > 3) Text("+${participants.size - 3}", style = Theme.font(14f, color = Theme.mutedFg))
                if (participants.isEmpty()) Text("Call", style = Theme.font(14f, color = Theme.mutedFg))
            }
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                PxIconButton("maximize-2", color = Theme.mutedFg, size = 40.dp) { service.callMinimized = false }
                PxIconButton(if (call.muted) "mic-off" else "mic", color = if (call.muted) Theme.destructive else Theme.mutedFg,
                    size = 40.dp) { service.launch { service.toggleMute() } }
                PxIconButton("phone-off", color = Theme.destructive, size = 40.dp) { service.launch { service.leaveChannel() } }
            }
        }
    }
}
