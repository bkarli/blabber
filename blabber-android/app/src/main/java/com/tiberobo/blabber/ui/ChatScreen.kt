package com.tiberobo.blabber.ui

import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.OpenableColumns
import android.text.format.DateFormat
import android.util.Base64
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.tiberobo.blabber.BlabberService
import com.tiberobo.blabber.SoundPlayer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.blabber_ffi.MessageContentFfi
import uniffi.blabber_ffi.MessageViewFfi
import java.util.Date

/**
 * A text room (mockup pages 4 and 5): header, message list, input bar, and
 * the members drawer.
 */
@Composable
fun ChatScreen(service: BlabberService, spaceId: String, roomId: String, roomName: String, back: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var draft by remember { mutableStateOf("") }
    var sending by remember { mutableStateOf(false) }
    var showMembers by remember { mutableStateOf(false) }
    var lightbox by remember { mutableStateOf<ImageBitmap?>(null) }
    var scrollToBottom by remember { mutableIntStateOf(0) }
    val messages = service.messages(roomId)

    LaunchedEffect(roomId) {
        service.setActiveRoom(spaceId, roomId)
        service.loadMessages(spaceId, roomId)
    }
    DisposableEffect(roomId) { onDispose { service.launch { service.setActiveRoom(null, null) } } }
    BackHandler(!showMembers, back)

    val pickImage = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
        if (uri != null) scope.launch {
            sending = true
            readAttachment(context, uri, "image.jpg", "image/jpeg")?.let { (name, mime, data) ->
                service.sendImage(spaceId, roomId, name, mime, data)
            }
            sending = false
        }
    }
    val pickFile = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) scope.launch {
            sending = true
            readAttachment(context, uri, "file", "application/octet-stream")?.let { (name, mime, data) ->
                service.sendFile(spaceId, roomId, name, mime, data)
            }
            sending = false
        }
    }

    fun send() {
        val text = draft.trim()
        if (text.isEmpty() || sending) return
        draft = ""
        // core cues the send sound (AppEventFfi.SoundEffect)
        service.launch { service.sendMessage(spaceId, roomId, text) }
    }

    fun openImage(mediaKey: String) = scope.launch {
        val data = service.getMedia(spaceId, roomId, mediaKey) ?: return@launch
        lightbox = withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(data, 0, data.size)?.asImageBitmap() }
    }

    Box(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().padding(start = 6.dp, end = 6.dp, bottom = 6.dp).pxFrame("segment")) {
            // header
            Row(Modifier.height(60.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.padding(start = 11.dp).size(38.dp, 44.dp).plainClickable {
                        SoundPlayer.play(SoundPlayer.Effect.CLICK); back()
                    },
                    contentAlignment = Alignment.CenterStart,
                ) { PxIcon("chevron-down", Modifier.rotate(90f)) }
                PxIcon("hash", Modifier.padding(end = 6.dp))
                Text(roomName, style = Theme.font(20f, bold = true, color = Theme.titleName), maxLines = 1,
                    modifier = Modifier.weight(1f))
                PxIconButton("users", Modifier.padding(end = 5.dp)) { showMembers = true }
            }
            PxLine()
            MessageList(service, spaceId, messages, scrollToBottom, ::openImage, Modifier.weight(1f).background(Theme.chat))
            PxLine()
            // input bar
            Row(Modifier.height(76.dp).padding(start = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                PxIconButton("image", enabled = !sending) {
                    pickImage.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                }
                PxIconButton("paperclip", enabled = !sending) { pickFile.launch(arrayOf("*/*")) }
                PxTextField(
                    draft, { draft = it },
                    Modifier.weight(1f).padding(start = 3.dp, end = 6.dp),
                    imeAction = ImeAction.Send, onSubmit = ::send,
                    onFocusChange = { if (it) scrollToBottom++ },
                )
                PxButton(::send, Modifier.padding(end = 9.dp), frame = "sendbutton", fill = false, enabled = !sending, sound = false) {
                    PxIcon("send", color = Theme.primaryFg)
                }
            }
        }

        val members = service.members(spaceId)
        val people = members.count { !it.isRelay }
        val relays = members.count { it.isRelay }
        PxDrawer(showMembers, { showMembers = false }, header = {
            SectionTitle("$people Members" + if (relays > 0) " · $relays Relay${if (relays > 1) "s" else ""}" else "", Theme.title)
        }) { MemberList(service, spaceId) }
    }

    lightbox?.let { img ->
        Dialog({ lightbox = null }, DialogProperties(usePlatformDefaultWidth = false)) {
            Box(Modifier.fillMaxSize().plainClickable { lightbox = null }, contentAlignment = Alignment.Center) {
                Image(img, null, Modifier.padding(16.dp).pxFrame("media").padding(2.dp), contentScale = ContentScale.Fit)
            }
        }
    }
}

/** Reads a picked file: (name, mime, bytes). */
private suspend fun readAttachment(context: Context, uri: Uri, fallbackName: String, fallbackMime: String) =
    withContext(Dispatchers.IO) {
        runCatching {
            val resolver = context.contentResolver
            val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            } ?: fallbackName
            val mime = resolver.getType(uri) ?: fallbackMime
            val data = resolver.openInputStream(uri)?.use { it.readBytes() } ?: return@runCatching null
            Triple(name, mime, data)
        }.getOrNull()
    }

// -- messages -----------------------------------------------------------------

/** Consecutive messages by one author, under a single name + time header. */
private data class MessageGroup(val id: String, val author: String, val sentAt: ULong, val items: List<MessageViewFfi>)

private fun groups(messages: List<MessageViewFfi>): List<MessageGroup> {
    val out = mutableListOf<MessageGroup>()
    for (m in messages) {
        val last = out.lastOrNull()
        if (last != null && last.author == m.author) out[out.size - 1] = last.copy(items = last.items + m)
        else out += MessageGroup(m.id, m.author, m.sentAt, listOf(m))
    }
    return out
}

@Composable
private fun MessageList(
    service: BlabberService,
    spaceId: String,
    messages: List<MessageViewFfi>,
    scrollToBottom: Int,
    openImage: (String) -> Unit,
    modifier: Modifier,
) {
    val state = rememberLazyListState()
    val groups = remember(messages) { groups(messages) }
    LaunchedEffect(messages.size) { if (groups.isNotEmpty()) state.animateScrollToItem(groups.size) }
    LaunchedEffect(scrollToBottom) {
        if (scrollToBottom == 0 || groups.isEmpty()) return@LaunchedEffect
        // once now, and again after the keyboard has finished sliding in
        state.animateScrollToItem(groups.size)
        delay(350)
        state.animateScrollToItem(groups.size)
    }
    LazyColumn(
        modifier.fillMaxWidth(),
        state = state,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(start = 10.dp, end = 12.dp, top = 19.dp, bottom = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        items(groups, key = { it.id }) { GroupView(service, spaceId, it, openImage) }
        if (messages.isEmpty()) item {
            Box(Modifier.fillMaxWidth().padding(vertical = 32.dp), contentAlignment = Alignment.Center) {
                Text("No messages yet. Say hello!", style = Theme.font(15f, color = Theme.mutedFg))
            }
        }
        item { Spacer(Modifier.height(1.dp)) }
    }
}

@Composable
private fun GroupView(service: BlabberService, spaceId: String, group: MessageGroup, openImage: (String) -> Unit) {
    val context = LocalContext.current
    val own = service.member(spaceId, group.author)?.isMe ?: false
    val name = service.member(spaceId, group.author)?.displayName ?: service.displayName(spaceId, group.author)
    val avatar = @Composable { PxAvatar(initials(name), own = own) }
    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (own) Spacer(Modifier.weight(1f).widthIn(min = 40.dp)) else avatar()
        Column(
            Modifier.weight(1f, fill = false),
            horizontalAlignment = if (own) Alignment.End else Alignment.Start,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(Modifier.padding(bottom = 5.dp), horizontalArrangement = Arrangement.spacedBy(7.dp),
                verticalAlignment = Alignment.Bottom) {
                Text(service.displayName(spaceId, group.author),
                    style = Theme.font(15f, bold = true, color = if (own) Theme.titleYou else Theme.titleName))
                Text(DateFormat.getTimeFormat(context).format(Date(group.sentAt.toLong())),
                    style = Theme.font(13f, color = Theme.mutedFg))
            }
            group.items.forEach { MessageContent(it, own, openImage) }
        }
        if (own) avatar() else Spacer(Modifier.weight(1f).widthIn(min = 40.dp))
    }
}

@Composable
private fun MessageContent(message: MessageViewFfi, own: Boolean, openImage: (String) -> Unit) {
    val fg = if (own) Theme.primaryFg else Theme.foreground
    when (val content = message.content) {
        is MessageContentFfi.Text -> SelectionContainer {
            Text(content.text, style = Theme.font(16f, color = fg),
                modifier = Modifier.widthIn(max = 280.dp).pxFrame(if (own) "ownbubble" else "bubble"))
        }
        is MessageContentFfi.Image -> {
            val thumb = remember(content.thumbnailBase64) {
                runCatching {
                    val bytes = Base64.decode(content.thumbnailBase64, Base64.DEFAULT)
                    BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                }.getOrNull()
            }
            Box(Modifier.pxFrame(if (own) "ownmedia" else "media").plainClickable { openImage(content.mediaKey) }) {
                if (thumb != null) {
                    Image(thumb, content.filename, Modifier.widthIn(max = 220.dp).heightIn(max = 220.dp), contentScale = ContentScale.Fit)
                } else {
                    Text(content.filename, style = Theme.font(15f), modifier = Modifier.padding(8.dp))
                }
            }
        }
        is MessageContentFfi.File -> Row(
            Modifier.pxFrame(if (own) "ownbubble" else "bubble"),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            PxIcon("file", Modifier.alpha(0.7f), color = fg)
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(content.filename, style = Theme.font(15f, bold = true, color = fg), maxLines = 1)
                Text("%.1f KB".format(content.size.toDouble() / 1024), style = Theme.font(13f, color = fg.copy(alpha = 0.7f)))
            }
        }
    }
}

// -- members ------------------------------------------------------------------

/** Members of a space (mockup page 5): people first, relays last. */
@Composable
private fun MemberList(service: BlabberService, spaceId: String) {
    val members = service.members(spaceId).sortedWith(
        compareBy({ it.isRelay }, { it.displayName.lowercase() })
    )
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 12.dp, top = 18.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        members.forEach { m ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Box {
                    if (m.isRelay) {
                        Box(Modifier.size(44.dp).pxFrame("avatar"), contentAlignment = Alignment.Center) {
                            PxIcon("server", color = Theme.mutedFg)
                        }
                    } else {
                        PxAvatar(initials(m.displayName), size = 44.dp)
                    }
                    StatusDot(m, Modifier.align(Alignment.BottomEnd).offset(4.dp, 4.dp))
                }
                Text(
                    buildAnnotatedString {
                        append(m.displayName)
                        withStyle(SpanStyle(color = Theme.mutedFg)) {
                            append(if (m.isMe) " (you)" else if (m.isRelay) " (relay)" else "")
                        }
                    },
                    style = Theme.font(17f), maxLines = 1,
                )
            }
        }
        if (members.isEmpty()) Text("No members yet.", style = Theme.font(15f, color = Theme.mutedFg))
    }
}
