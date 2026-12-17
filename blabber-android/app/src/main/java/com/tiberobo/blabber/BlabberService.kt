package com.tiberobo.blabber

import android.app.Application
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import com.tiberobo.blabber.background.BackgroundCheck
import com.tiberobo.blabber.background.BackgroundCredentials
import com.tiberobo.blabber.push.Notifications
import com.tiberobo.blabber.voice.CallService
import com.tiberobo.blabber.voice.VoiceEngine
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import uniffi.blabber_ffi.AppEventFfi
import uniffi.blabber_ffi.BlabberClient
import uniffi.blabber_ffi.BlabberException
import uniffi.blabber_ffi.CallStateFfi
import uniffi.blabber_ffi.EventListener
import uniffi.blabber_ffi.MemberViewFfi
import uniffi.blabber_ffi.MessageViewFfi
import uniffi.blabber_ffi.RoomInfoFfi
import uniffi.blabber_ffi.SnapshotFfi
import uniffi.blabber_ffi.SpaceInfoFfi
import java.io.File
import kotlin.coroutines.resume

/** Navigation route for a text room. */
data class RouteRoom(val spaceId: String, val roomId: String, val name: String)

/** A message for the user, from an FFI error or anything else. */
val Throwable.blabberMessage: String
    get() = (this as? BlabberException)?.message ?: message ?: toString()

/**
 * Observable store wrapping the Rust [BlabberClient], the counterpart of the
 * iOS `BlabberService`: owns the client, runs its blocking calls on one
 * background thread (in order), and keeps the same state model and event
 * dispatch as the Vue app's Pinia store. State changes happen on the main
 * thread; Compose reads them directly.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class BlabberService(private val app: Application) {
    sealed interface Session {
        data object LoggedOut : Session
        data object Busy : Session
        data class LoggedIn(val name: String) : Session
    }

    // Auth
    var session by mutableStateOf<Session>(Session.LoggedOut)
        private set
    var identities by mutableStateOf(listOf<String>())
        private set
    var errorMessage by mutableStateOf<String?>(null)

    // Session state (mirrors the Pinia store)
    var spaces by mutableStateOf(listOf<SpaceInfoFfi>())
        private set
    val roomsBySpace = mutableStateMapOf<String, List<RoomInfoFfi>>()
    val channelsBySpace = mutableStateMapOf<String, List<RoomInfoFfi>>()
    val membersBySpace = mutableStateMapOf<String, List<MemberViewFfi>>()
    val messagesByRoom = mutableStateMapOf<String, List<MessageViewFfi>>()
    var unreadRoomIds by mutableStateOf(setOf<String>())
        private set
    val participantsByRoom = mutableStateMapOf<String, List<String>>()

    /**
     * The current call. Every way a call starts or ends goes through
     * [updateCall], so the voice engine and the call service are started and
     * stopped in this one place.
     */
    var call by mutableStateOf<CallStateFfi?>(null)
        private set
    /** The call UI is shown fullscreen unless minimized to the floating pill. */
    var callMinimized by mutableStateOf(false)
    var displayName by mutableStateOf("")
        private set
    var online by mutableStateOf(false)
        private set
    /** Whether this identity may be logged in in the background to check for messages. */
    var backgroundChecksEnabled by mutableStateOf(false)
        private set
    /** Whether this identity gets push notifications from the space relays. */
    var pushEnabled by mutableStateOf(false)
        private set
    /** The room on screen, so its notifications aren't shown. */
    var activeRoomId by mutableStateOf<String?>(null)
        private set
    /** A room to open, set by tapping a notification. */
    var pendingRoute by mutableStateOf<RouteRoom?>(null)

    val client: BlabberClient
    private val main = Handler(Looper.getMainLooper())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    /** One thread for the blocking client calls, so they run in order. */
    private val ffi = Dispatchers.IO.limitedParallelism(1)
    private var voice: VoiceEngine? = null
    private var joining = false
    /** True while the Rust side is still leaving; stale "in call" events are ignored. */
    private var leaving = false
    /** While non-null, incoming events are queued until the initial snapshot is applied. */
    private var eventQueue: MutableList<AppEventFfi>? = null
    private var deviceToken: String? = null
    private var pendingTarget: Pair<String, String>? = null

    init {
        val dir = File(app.filesDir, "blabber").apply { mkdirs() }
        client = BlabberClient(dir.absolutePath)
        client.setEventListener(EventBridge())
    }

    private suspend fun <T> run(block: () -> T): T = withContext(ffi) { block() }

    val isForeground: Boolean
        get() = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)

    // -- identities / auth ---------------------------------------------------

    suspend fun loadIdentities() {
        try { identities = run { client.listIdentities() } } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    suspend fun login(name: String, password: String) {
        errorMessage = null
        session = Session.Busy
        try {
            val display = run { client.login(name, password) }
            displayName = display
            initializeSession()
            backgroundChecksEnabled = BackgroundCredentials.storedName(app) == display
            session = Session.LoggedIn(display)
            syncPush()
        } catch (e: Exception) {
            errorMessage = e.blabberMessage
            session = Session.LoggedOut
        }
    }

    suspend fun createIdentity(name: String, password: String) {
        errorMessage = null
        session = Session.Busy
        try {
            val display = run { client.createIdentity(name, password) }
            displayName = display
            initializeSession()
            session = Session.LoggedIn(display)
            syncPush()
        } catch (e: Exception) {
            errorMessage = e.blabberMessage
            session = Session.LoggedOut
        }
    }

    /** Logging out on purpose also ends background checks and push for this identity. */
    suspend fun logout() {
        forgetBackgroundCredentials()
        runCatching { run { client.logout() } }
        resetState()
        session = Session.LoggedOut
        loadIdentities()
    }

    /** Logs out and permanently deletes the current identity from this device. */
    suspend fun deleteIdentity() {
        val name = displayName
        forgetBackgroundCredentials()
        Prefs.forgetPush(app, name)
        runCatching { run { client.logout() } }
        resetState()
        session = Session.LoggedOut
        run { client.deleteIdentity(name) }
        loadIdentities()
    }

    suspend fun myEndpointId(): String? = runCatching { run { client.myEndpointId() } }.getOrNull()

    /** Loads the initial snapshot, then drains any events that arrived meanwhile. */
    private suspend fun initializeSession() {
        eventQueue = mutableListOf()
        runCatching { run { client.snapshot() } }.getOrNull()?.let(::applySnapshot)
        val pending = eventQueue.orEmpty().toList()
        eventQueue = null
        pending.forEach(::dispatch)
        resolvePendingTarget()
    }

    private fun resetState() {
        spaces = emptyList(); roomsBySpace.clear(); channelsBySpace.clear(); membersBySpace.clear()
        messagesByRoom.clear(); setUnread(emptySet()); participantsByRoom.clear()
        updateCall(null); online = false; eventQueue = null; displayName = ""
        backgroundChecksEnabled = false; pushEnabled = false
        activeRoomId = null; pendingRoute = null
        Prefs.clearNames(app)
    }

    private fun setUnread(ids: Set<String>) {
        unreadRoomIds = ids
        if (ids.isEmpty()) Notifications.clearUnread(app)
    }

    // -- background checks ---------------------------------------------------

    /**
     * Turns on background checks for the logged-in identity. The password is
     * checked first and then kept in encrypted storage, so a check can log in.
     */
    suspend fun enableBackgroundChecks(password: String) {
        val name = displayName
        val valid = run { client.verifyPassword(name, password) }
        if (!valid) throw IllegalArgumentException("Wrong password")
        BackgroundCredentials.save(app, name, password)
        backgroundChecksEnabled = true
        BackgroundCheck.schedule(app)
    }

    fun disableBackgroundChecks() = forgetBackgroundCredentials()

    private fun forgetBackgroundCredentials() {
        if (BackgroundCredentials.storedName(app) != displayName) return
        BackgroundCredentials.delete(app)
        BackgroundCheck.cancel(app)
        backgroundChecksEnabled = false
    }

    /**
     * One background check: log in with the stored password if there is no
     * session, sync for a few seconds, and return the unread rooms (or null).
     */
    suspend fun backgroundRefresh(seconds: UInt): Set<String>? {
        if (session !is Session.LoggedIn) {
            val stored = BackgroundCredentials.load(app) ?: return null
            login(stored.first, stored.second)
        }
        if (session !is Session.LoggedIn || !backgroundChecksEnabled) return null
        val unread = runCatching { run { client.refreshUnread(seconds) } }.getOrNull() ?: return null
        setUnread(unread.toSet())
        return unread.toSet()
    }

    // -- push notifications --------------------------------------------------

    /** False in a build without Firebase config (no google-services.json). */
    val pushAvailable: Boolean get() = FirebaseApp.getApps(app).isNotEmpty()

    /**
     * Turns on notifications for the logged-in identity. The caller has asked
     * for the notification permission; the FCM token goes to the relays.
     */
    suspend fun enablePush() {
        if (!pushAvailable) throw IllegalStateException("This build has no Firebase configuration, so push is unavailable")
        Prefs.setPushEnabled(app, displayName, true)
        pushEnabled = true
        fetchToken()?.let(::pushTokenArrived)
    }

    /** Stops notifications for the logged-in identity: the relays forget this device. */
    fun disablePush() {
        Prefs.setPushEnabled(app, displayName, false)
        pushEnabled = false
        setPushToken(null)
    }

    /** After login: re-registers if this identity has push on. */
    private suspend fun syncPush() {
        pushEnabled = Prefs.pushEnabled(app, displayName)
        if (!pushEnabled || !pushAvailable) return
        (deviceToken ?: fetchToken())?.let(::pushTokenArrived)
    }

    private suspend fun fetchToken(): String? = suspendCancellableCoroutine { cont ->
        FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
            cont.resume(if (task.isSuccessful) task.result else null)
        }
    }

    /** From [FirebaseMessaging] (also when the token rotates). */
    fun pushTokenArrived(token: String) {
        deviceToken = token
        if (session !is Session.LoggedIn || !pushEnabled) return
        setPushToken(token)
    }

    /** Returns at once; the client contacts the relays in the background. */
    private fun setPushToken(token: String?) {
        scope.launch { run { client.setPushToken(token) } }
    }

    /** A tapped notification: open its room now, or once it is loaded. */
    fun openFromNotification(spaceId: String, roomId: String) {
        pendingTarget = spaceId to roomId
        resolvePendingTarget()
    }

    private fun resolvePendingTarget() {
        val (spaceId, roomId) = pendingTarget ?: return
        if (session !is Session.LoggedIn) return
        val room = rooms(spaceId).firstOrNull { it.id == roomId } ?: return
        pendingTarget = null
        pendingRoute = RouteRoom(spaceId, room.id, room.name)
    }

    /** Keeps the names a push notification shows in step with the spaces. */
    private fun saveNames() {
        val names = HashMap<String, String>()
        spaces.forEach { names[it.id] = it.name }
        roomsBySpace.values.flatten().forEach { names[it.id] = it.name }
        Prefs.saveNames(app, names)
    }

    private fun applySnapshot(snap: SnapshotFfi) {
        spaces = snap.spaces.map { SpaceInfoFfi(it.id, it.name) }
        roomsBySpace.clear(); roomsBySpace.putAll(snap.spaces.associate { it.id to it.rooms })
        channelsBySpace.clear(); channelsBySpace.putAll(snap.spaces.associate { it.id to it.callRooms })
        membersBySpace.clear(); membersBySpace.putAll(snap.spaces.associate { it.id to it.members })
        participantsByRoom.clear()
        snap.spaces.forEach { s -> participantsByRoom.putAll(s.participants) }
        updateCall(snap.call)
        setUnread(snap.unread.toSet())
        online = snap.online
        saveNames()
    }

    // -- event dispatch (mirrors app.ts dispatch) ----------------------------

    private fun handle(event: AppEventFfi) {
        // sounds are played as they come, not held back with the state events
        if (event is AppEventFfi.SoundEffect) {
            if (isForeground) SoundPlayer.Effect.named(event.name)?.let(SoundPlayer::play)
            return
        }
        eventQueue?.let { it.add(event); return }
        dispatch(event)
    }

    private fun dispatch(event: AppEventFfi) {
        when (event) {
            is AppEventFfi.NewMessage -> {
                val list = messagesByRoom[event.roomId].orEmpty()
                if (list.none { it.id == event.message.id }) {
                    messagesByRoom[event.roomId] = (list + event.message).sortedBy { it.sentAt }
                }
            }
            is AppEventFfi.RoomUnreadChanged ->
                setUnread(if (event.unread) unreadRoomIds + event.roomId else unreadRoomIds - event.roomId)
            is AppEventFfi.OnlineChanged -> online = event.online
            is AppEventFfi.MemberChanged -> {
                val list = membersBySpace[event.spaceId].orEmpty().toMutableList()
                val i = list.indexOfFirst { it.authorId == event.member.authorId }
                if (i >= 0) list[i] = event.member else list.add(event.member)
                membersBySpace[event.spaceId] = list
            }
            is AppEventFfi.MemberLeft ->
                membersBySpace[event.spaceId] = membersBySpace[event.spaceId].orEmpty().filter { it.authorId != event.authorId }
            is AppEventFfi.NewRoom -> {
                addRoom(roomsBySpace, event.spaceId, event.roomId, event.roomName)
                saveNames()
                resolvePendingTarget()
            }
            is AppEventFfi.NewCallRoom -> addRoom(channelsBySpace, event.spaceId, event.roomId, event.roomName)
            is AppEventFfi.NewCallParticipant -> {
                val list = participantsByRoom[event.roomId].orEmpty()
                if (event.endpointId !in list) participantsByRoom[event.roomId] = list + event.endpointId
            }
            is AppEventFfi.CallParticipantLeft ->
                participantsByRoom[event.roomId] = participantsByRoom[event.roomId].orEmpty() - event.endpointId
            is AppEventFfi.SpaceAdded -> {
                replaceOrAddSpace(SpaceInfoFfi(event.spaceId, event.spaceName))
                saveNames()
            }
            is AppEventFfi.SpaceRemoved -> removeSpace(event.spaceId)
            is AppEventFfi.SoundEffect -> {} // handled in `handle`
            is AppEventFfi.CallStateChanged -> {
                // an event queued before a hang-up must not bring the call back
                if (!(leaving && event.call != null)) updateCall(event.call)
            }
        }
    }

    private fun addRoom(map: MutableMap<String, List<RoomInfoFfi>>, spaceId: String, roomId: String, name: String) {
        val list = map[spaceId].orEmpty()
        if (list.none { it.id == roomId }) map[spaceId] = list + RoomInfoFfi(roomId, name)
    }

    private fun replaceOrAddSpace(info: SpaceInfoFfi) {
        spaces = if (spaces.any { it.id == info.id }) spaces.map { if (it.id == info.id) info else it } else spaces + info
    }

    private fun removeSpace(spaceId: String) {
        spaces = spaces.filter { it.id != spaceId }
        roomsBySpace[spaceId].orEmpty().forEach { messagesByRoom.remove(it.id) }
        setUnread(unreadRoomIds - roomsBySpace[spaceId].orEmpty().map { it.id }.toSet())
        channelsBySpace[spaceId].orEmpty().forEach { participantsByRoom.remove(it.id) }
        roomsBySpace.remove(spaceId); channelsBySpace.remove(spaceId); membersBySpace.remove(spaceId)
        saveNames()
    }

    // -- actions -------------------------------------------------------------

    suspend fun createSpace(name: String): SpaceInfoFfi =
        run { client.createServer(name) }.also { replaceOrAddSpace(it); saveNames() }

    suspend fun joinSpace(ticket: String): SpaceInfoFfi =
        run { client.joinSpace(ticket) }.also { replaceOrAddSpace(it); saveNames() }

    suspend fun leaveSpace(spaceId: String) {
        run { client.leaveSpace(spaceId) }
        removeSpace(spaceId)
    }

    suspend fun createRoom(spaceId: String, name: String): RoomInfoFfi =
        run { client.createRoom(spaceId, name) }.also { addRoom(roomsBySpace, spaceId, it.id, it.name); saveNames() }

    suspend fun createChannel(spaceId: String, name: String): RoomInfoFfi =
        run { client.createCallRoom(spaceId, name) }.also { addRoom(channelsBySpace, spaceId, it.id, it.name) }

    suspend fun getInvite(spaceId: String): String = run { client.getInvite(spaceId) }
    suspend fun getRelayInvite(spaceId: String): String = run { client.getRelayInvite(spaceId) }

    suspend fun loadMessages(spaceId: String, roomId: String) {
        try {
            val msgs = run { client.listMessages(spaceId, roomId) }
            val merged = messagesByRoom[roomId].orEmpty().associateBy { it.id }.toMutableMap()
            msgs.forEach { merged[it.id] = it }
            messagesByRoom[roomId] = merged.values.sortedBy { it.sentAt }
        } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    suspend fun sendMessage(spaceId: String, roomId: String, content: String) {
        try { run { client.sendMessage(spaceId, roomId, content) } } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    suspend fun sendImage(spaceId: String, roomId: String, filename: String, mime: String, data: ByteArray) {
        try { run { client.sendImage(spaceId, roomId, filename, mime, data) } } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    suspend fun sendFile(spaceId: String, roomId: String, filename: String, mime: String, data: ByteArray) {
        try { run { client.sendFile(spaceId, roomId, filename, mime, data) } } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    suspend fun getMedia(spaceId: String, roomId: String, mediaKey: String): ByteArray? =
        runCatching { run { client.getMedia(spaceId, roomId, mediaKey) } }.getOrNull()

    suspend fun setActiveRoom(spaceId: String?, roomId: String?) {
        activeRoomId = roomId
        if (roomId != null) Notifications.cancelRoom(app, roomId)
        runCatching { run { client.setActiveRoom(spaceId, roomId) } }
    }

    // -- voice calls ---------------------------------------------------------

    /**
     * Joins a call room: connects the iroh mesh and starts native capture and
     * playback. The caller has the microphone permission.
     */
    suspend fun joinChannel(spaceId: String, roomId: String) {
        if (call?.roomId == roomId) { callMinimized = false; return }
        if (joining) return
        joining = true
        try {
            val state = run { client.joinCallRoom(spaceId, roomId) }
            updateCall(state)
            callMinimized = false
        } catch (e: Exception) {
            errorMessage = e.blabberMessage
        } finally {
            joining = false
        }
    }

    suspend fun leaveChannel() {
        if (call == null) return
        // update the UI and stop audio right away; the Rust side may take a moment
        leaving = true
        try {
            updateCall(null)
            runCatching { run { client.leaveCallRoom() } }
        } finally {
            leaving = false
        }
    }

    suspend fun toggleMute() {
        val newMuted = !(call?.muted ?: false)
        try { updateCall(run { client.setMuted(newMuted) }) } catch (e: Exception) { errorMessage = e.blabberMessage }
    }

    private fun updateCall(newCall: CallStateFfi?) {
        val old = call
        call = newCall
        if (newCall == null) callMinimized = false
        if (newCall?.roomId != old?.roomId) {
            stopVoice()
            if (newCall != null) startVoice(newCall)
        }
    }

    private fun startVoice(call: CallStateFfi) {
        stopVoice()
        val name = channels(call.spaceId).firstOrNull { it.id == call.roomId }?.name ?: "Voice"
        CallService.start(app, name)
        voice = VoiceEngine(app, client).also { it.start() }
    }

    private fun stopVoice() {
        voice?.stop()
        voice = null
        CallService.stop(app)
    }

    // -- lookups (mirror app.ts getters) -------------------------------------

    fun rooms(spaceId: String) = roomsBySpace[spaceId].orEmpty()
    fun channels(spaceId: String) = channelsBySpace[spaceId].orEmpty()
    fun members(spaceId: String) = membersBySpace[spaceId].orEmpty()
    fun messages(roomId: String) = messagesByRoom[roomId].orEmpty()
    fun isUnread(roomId: String) = roomId in unreadRoomIds
    fun spaceName(spaceId: String) = spaces.firstOrNull { it.id == spaceId }?.name.orEmpty()
    fun member(spaceId: String, authorId: String) = members(spaceId).firstOrNull { it.authorId == authorId }

    /** Name of a call participant, looked up by endpoint id. */
    fun participantName(spaceId: String, endpointId: String): String {
        val m = members(spaceId).firstOrNull { it.endpointId == endpointId } ?: return endpointId.take(8)
        return if (m.isMe) "You" else m.displayName
    }

    fun displayName(spaceId: String, authorId: String): String {
        val m = member(spaceId, authorId) ?: return authorId.take(8)
        return if (m.isMe) "You" else m.displayName
    }

    /** Runs a suspend action from UI callbacks. */
    fun launch(block: suspend () -> Unit) = scope.launch { block() }

    /** Rust calls this from a tokio worker; hop to the main thread, in order. */
    private inner class EventBridge : EventListener {
        override fun onEvent(event: AppEventFfi) {
            main.post { handle(event) }
        }
    }
}
