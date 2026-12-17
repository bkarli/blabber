package com.tiberobo.blabber.ui

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.tiberobo.blabber.BlabberService
import com.tiberobo.blabber.Prefs
import com.tiberobo.blabber.SoundPlayer
import com.tiberobo.blabber.blabberMessage
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.blabber_ffi.RoomInfoFfi
import uniffi.blabber_ffi.SpaceInfoFfi

/**
 * The logged-in home screen (mockup page 3): the space column and the
 * selected space's rooms / channels / profile bar.
 */
@Composable
fun HomeScreen(
    service: BlabberService,
    activeRoomBySpace: Map<String, String>,
    openRoom: (spaceId: String, room: RoomInfoFfi) -> Unit,
) {
    val context = LocalContext.current
    var selectedSpaceId by rememberSaveable { mutableStateOf(Prefs.lastSpaceId(context).orEmpty()) }
    var showAddSpace by remember { mutableStateOf(false) }
    var showCreateRoom by remember { mutableStateOf(false) }
    var showCreateChannel by remember { mutableStateOf(false) }
    var showLeave by remember { mutableStateOf(false) }
    var showSettings by remember { mutableStateOf(false) }

    val currentSpace = service.spaces.firstOrNull { it.id == selectedSpaceId } ?: service.spaces.firstOrNull()
    fun select(id: String) { selectedSpaceId = id; Prefs.setLastSpaceId(context, id) }

    Box(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxSize().padding(start = 6.dp, end = 6.dp, bottom = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            SpaceColumn(service, currentSpace?.id, ::select) { showAddSpace = true }
            Column(Modifier.weight(1f).fillMaxHeight().pxFrame("segment")) {
                if (currentSpace != null) {
                    RoomColumnHeader(service, currentSpace) { showLeave = true }
                    PxLine()
                    RoomList(
                        service, currentSpace.id, activeRoomBySpace[currentSpace.id],
                        open = { openRoom(currentSpace.id, it) },
                        createRoom = { showCreateRoom = true },
                        createChannel = { showCreateChannel = true },
                        modifier = Modifier.weight(1f),
                    )
                } else {
                    Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                        EmptyState("message-square", "Select a space to get started, or create one.")
                    }
                }
                PxLine()
                ProfileBar(service) { showSettings = true }
            }
        }
        SettingsDrawer(service, showSettings) { showSettings = false }
    }

    if (showAddSpace) PxDialog("Add a space", { showAddSpace = false }) {
        AddSpaceForm(service) { space -> select(space.id); showAddSpace = false }
    }
    if (showCreateRoom && currentSpace != null) PxDialog("Create a room", { showCreateRoom = false }) {
        CreateNamedForm("Room name", "general", "Create Room") { name ->
            service.createRoom(currentSpace.id, name); showCreateRoom = false
        }
    }
    if (showCreateChannel && currentSpace != null) PxDialog("Create a channel", { showCreateChannel = false }) {
        CreateNamedForm("Channel name", "voice", "Create Channel") { name ->
            service.createChannel(currentSpace.id, name); showCreateChannel = false
        }
    }
    if (showLeave && currentSpace != null) PxDialog("Leave \"${currentSpace.name}\"?", { showLeave = false }) {
        LeaveSpaceForm(service, currentSpace.id) { showLeave = false }
    }
}

// -- space column -------------------------------------------------------------

@Composable
private fun SpaceColumn(service: BlabberService, selectedId: String?, select: (String) -> Unit, add: () -> Unit) {
    Column(
        Modifier.width(64.dp).fillMaxHeight().pxFrame("segment"),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(top = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            service.spaces.forEach { space ->
                PxButton({ select(space.id) }, frame = "spacebutton", selected = space.id == selectedId, fill = false) {
                    Text(initials(space.name), style = Theme.font(15f, bold = true, color = Color.Unspecified))
                }
            }
        }
        PxButton(add, Modifier.padding(vertical = 8.dp), frame = "spacebutton", fill = false) {
            PxIcon("plus", scale = 2f / 3f)
        }
    }
}

// -- room column --------------------------------------------------------------

@Composable
private fun RoomColumnHeader(service: BlabberService, space: SpaceInfoFfi, leave: () -> Unit) {
    val clipboard = LocalClipboardManager.current
    val scope = rememberCoroutineScope()
    var copied by remember { mutableStateOf(false) }
    var relayCopied by remember { mutableStateOf(false) }

    fun copy(relay: Boolean) = scope.launch {
        val ticket = runCatching {
            if (relay) service.getRelayInvite(space.id) else service.getInvite(space.id)
        }.getOrNull() ?: return@launch
        clipboard.setText(AnnotatedString(ticket))
        if (relay) relayCopied = true else copied = true
        delay(1500)
        if (relay) relayCopied = false else copied = false
    }

    Row(Modifier.height(60.dp).padding(end = 2.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(
            space.name, style = Theme.font(20f, bold = true, color = Theme.titleSpace), maxLines = 1,
            modifier = Modifier.padding(start = 14.dp).weight(1f),
        )
        PxIconButton(if (copied) "check" else "share-2", color = if (copied) Theme.primary else Theme.foreground) { copy(false) }
        PxIconButton(if (relayCopied) "check" else "server", color = if (relayCopied) Theme.primary else Theme.foreground) { copy(true) }
        PxIconButton("log-out", onClick = leave)
    }
}

@Composable
private fun RoomList(
    service: BlabberService,
    spaceId: String,
    activeRoomId: String?,
    open: (RoomInfoFfi) -> Unit,
    createRoom: () -> Unit,
    createChannel: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val join = rememberMicJoin(service)
    Column(modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 8.dp, end = 8.dp, bottom = 12.dp)) {
        Spacer(Modifier.height(8.dp))
        SectionHeader("Rooms", Theme.titleRooms, createRoom)
        val rooms = service.rooms(spaceId)
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            rooms.forEach { room ->
                GhostRow(selected = room.id == activeRoomId, onClick = { open(room) }) {
                    RowContent("hash", room.name, room.id == activeRoomId, service.isUnread(room.id))
                }
            }
        }
        if (rooms.isEmpty()) EmptyText("No rooms yet.")

        Spacer(Modifier.height(10.dp))
        SectionHeader("Channels", Theme.titleChannels, createChannel)
        val channels = service.channels(spaceId)
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            channels.forEach { ch ->
                val inCall = service.call?.roomId == ch.id
                GhostRow(selected = inCall, onClick = {
                    if (inCall) service.callMinimized = false else join(spaceId, ch.id)
                }) { RowContent("volume-2", ch.name, inCall) }
                val participants = service.participantsByRoom[ch.id].orEmpty()
                if (participants.isNotEmpty()) {
                    Row(Modifier.padding(start = 40.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        participants.take(5).forEachIndexed { i, pid ->
                            Box(Modifier.offset(x = (-6 * i).dp)) {
                                PxAvatar(initials(service.participantName(spaceId, pid)), size = 22.dp, fontSize = 9f)
                            }
                        }
                        if (participants.size > 5) {
                            Text("+${participants.size - 5}", style = Theme.font(13f, color = Theme.mutedFg))
                        }
                    }
                }
            }
        }
        if (channels.isEmpty()) EmptyText("No channels yet.")
    }
}

/**
 * Joins a voice channel, asking for the microphone first. Without it the
 * call still joins, listen-only.
 */
@Composable
fun rememberMicJoin(service: BlabberService): (String, String) -> Unit {
    val context = LocalContext.current
    var pending by remember { mutableStateOf<Pair<String, String>?>(null) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        pending?.let { (s, r) -> service.launch { service.joinChannel(s, r) } }
        pending = null
    }
    return { spaceId, roomId ->
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            service.launch { service.joinChannel(spaceId, roomId) }
        } else {
            pending = spaceId to roomId
            launcher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
}

@Composable
private fun SectionHeader(title: String, color: Color, add: () -> Unit) {
    Row(Modifier.height(44.dp).padding(start = 14.dp, end = 2.dp), verticalAlignment = Alignment.CenterVertically) {
        SectionTitle(title, color)
        Spacer(Modifier.weight(1f))
        PxIconButton("plus", scale = 2f / 3f, onClick = add)
    }
}

/** A room / channel row: the `ghostrow` frame, highlighted when selected or held. */
@Composable
private fun GhostRow(selected: Boolean, onClick: () -> Unit, content: @Composable () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    LaunchedEffect(pressed) { if (pressed) SoundPlayer.play(SoundPlayer.Effect.CLICK) }
    Box(
        Modifier.fillMaxWidth()
            .clickableNoRipple(interaction, onClick)
            .pxFrame("ghostrow", if (pressed) PxState.CLICKED else if (selected) PxState.SELECTED else PxState.NORMAL),
        contentAlignment = Alignment.CenterStart,
    ) { content() }
}

private fun Modifier.clickableNoRipple(interaction: MutableInteractionSource, onClick: () -> Unit) =
    clickable(interaction, indication = null, onClick = onClick)

@Composable
private fun RowContent(icon: String, name: String, active: Boolean, unread: Boolean = false) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        PxIcon(icon, Modifier.offset(x = (-2).dp), color = if (active) Theme.foreground else Theme.mutedFg)
        Text(name, style = Theme.font(17f, color = if (active) Theme.foreground else Theme.mutedFg), maxLines = 1,
            modifier = Modifier.weight(1f))
        if (unread) Box(Modifier.size(8.dp).background(Theme.online, CircleShape))
    }
}

@Composable
private fun EmptyText(text: String) =
    Text(text, style = Theme.font(15f, color = Theme.mutedFg), modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp))

// -- profile bar --------------------------------------------------------------

@Composable
private fun ProfileBar(service: BlabberService, openSettings: () -> Unit) {
    Row(
        Modifier.height(68.dp).padding(start = 12.dp, end = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        PxAvatar("Me", own = true, size = 44.dp, fontSize = 16f, bold = true)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(service.displayName.ifEmpty { "You" }, style = Theme.font(17f), maxLines = 1)
            Text(if (service.online) "Online" else "Offline", style = Theme.font(14f, color = Theme.mutedFg))
        }
        PxIconButton("settings", onClick = openSettings)
    }
}

// -- dialog forms -------------------------------------------------------------

/** "Add a space": create one, or join with an invite code. */
@Composable
private fun AddSpaceForm(service: BlabberService, done: (SpaceInfoFfi) -> Unit) {
    var join by remember { mutableStateOf(false) }
    var name by remember { mutableStateOf("") }
    var ticket by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun submit() {
        error = null
        val value = (if (join) ticket else name).trim()
        if (value.isEmpty()) { error = if (join) "Paste an invite code." else "Enter a space name."; return }
        busy = true
        scope.launch {
            try { done(if (join) service.joinSpace(value) else service.createSpace(value)) }
            catch (e: Exception) { error = e.blabberMessage }
            busy = false
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PxButton("Create", { join = false; error = null }, Modifier.weight(1f), frame = "tab", selected = !join)
            PxButton("Join", { join = true; error = null }, Modifier.weight(1f), frame = "tab", selected = join)
        }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (!join) {
                PxLabel("Space name")
                PxTextField(name, { name = it }, placeholder = "My Space", imeAction = ImeAction.Go, onSubmit = ::submit)
            } else {
                PxLabel("Invite code")
                PxTextField(ticket, { ticket = it }, placeholder = "Paste an invite code...", multiline = true)
            }
        }
        ErrorText(error)
        PxButton(
            when {
                busy && join -> "Joining..."
                busy -> "Creating..."
                join -> "Join Space"
                else -> "Create Space"
            },
            ::submit, enabled = !busy,
        )
    }
}

/** A single-name form (create room / create channel). */
@Composable
private fun CreateNamedForm(label: String, placeholder: String, button: String, create: suspend (String) -> Unit) {
    var name by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun submit() {
        val value = name.trim()
        if (value.isEmpty()) { error = "Enter a name."; return }
        busy = true
        scope.launch {
            try { create(value) } catch (e: Exception) { error = e.blabberMessage }
            busy = false
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            PxLabel(label)
            PxTextField(name, { name = it }, placeholder = placeholder, imeAction = ImeAction.Go, onSubmit = ::submit)
        }
        ErrorText(error)
        PxButton(if (busy) "Creating..." else button, ::submit, enabled = !busy)
    }
}

@Composable
private fun LeaveSpaceForm(service: BlabberService, spaceId: String, close: () -> Unit) {
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Text("You will lose access to all rooms and channels unless you are invited back.",
            style = Theme.font(15f, color = Theme.mutedFg))
        ErrorText(error)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PxButton("Cancel", close, Modifier.weight(1f), enabled = !busy)
            PxButton(
                if (busy) "Leaving..." else "Leave Space",
                {
                    busy = true
                    scope.launch {
                        try { service.leaveSpace(spaceId); close() } catch (e: Exception) { error = e.blabberMessage }
                        busy = false
                    }
                },
                Modifier.weight(1f), enabled = !busy, color = Theme.destructive,
            )
        }
    }
}
