import Foundation
import Combine

/// Observable store wrapping the Rust `BlabberClient`. Owns the client, runs its
/// (blocking) calls off the main thread, and maintains the same state model and
/// event dispatch as the Vue app's Pinia store (`stores/app.ts`).
@MainActor
final class BlabberService: ObservableObject {
    enum Session: Equatable {
        case loggedOut
        case busy
        case loggedIn(name: String)
    }

    // Auth
    @Published var session: Session = .loggedOut
    @Published var identities: [String] = []
    @Published var errorMessage: String?

    // Session state (mirrors the Pinia store)
    @Published var spaces: [SpaceInfoFfi] = []
    @Published var roomsBySpace: [String: [RoomInfoFfi]] = [:]
    @Published var channelsBySpace: [String: [RoomInfoFfi]] = [:]
    @Published var membersBySpace: [String: [MemberViewFfi]] = [:]
    @Published var messagesByRoom: [String: [MessageViewFfi]] = [:]
    @Published var unreadRoomIds: Set<String> = []
    @Published var participantsByRoom: [String: [String]] = [:]
    @Published var call: CallStateFfi? {
        didSet { if call == nil { callMinimized = false } }
    }
    /// The call UI is shown fullscreen unless minimized to the floating pill.
    @Published var callMinimized = false
    /// Display name of the logged-in identity.
    @Published var displayName = ""
    @Published var online = false

    private let client: BlabberClient
    /// Native voice backend while in a call; `nil` otherwise.
    private var voice: VoiceEngine?
    private let work = DispatchQueue(label: "com.blabber.ffi", qos: .userInitiated)
    /// While non-nil, incoming events are queued until the initial snapshot is applied.
    private var eventQueue: [AppEventFfi]? = nil

    init() throws {
        let support = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask,
            appropriateFor: nil, create: true
        ).appendingPathComponent("blabber", isDirectory: true)
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)

        client = try BlabberClient(dataDir: support.path)
        client.setEventListener(listener: EventBridge(service: self))
    }

    // Run a blocking client call on the background queue.
    private func run<T>(_ body: @escaping @Sendable () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { cont in
            work.async {
                do { cont.resume(returning: try body()) }
                catch { cont.resume(throwing: error) }
            }
        }
    }

    // MARK: - Identities / auth

    func loadIdentities() async {
        do { identities = try await run { [client] in try client.listIdentities() } }
        catch { errorMessage = error.blabberMessage }
    }

    func login(name: String, password: String) async {
        errorMessage = nil
        session = .busy
        do {
            let display = try await run { [client] in try client.login(displayName: name, password: password) }
            displayName = display
            await initializeSession()
            session = .loggedIn(name: display)
        } catch {
            errorMessage = error.blabberMessage
            session = .loggedOut
        }
    }

    func createIdentity(name: String, password: String) async {
        errorMessage = nil
        session = .busy
        do {
            let display = try await run { [client] in try client.createIdentity(displayName: name, password: password) }
            displayName = display
            await initializeSession()
            session = .loggedIn(name: display)
        } catch {
            errorMessage = error.blabberMessage
            session = .loggedOut
        }
    }

    func logout() async {
        try? await run { [client] in try client.logout() }
        resetState()
        session = .loggedOut
        await loadIdentities()
    }

    /// Logs out and permanently deletes the current identity from this device.
    func deleteIdentity() async throws {
        let name = displayName
        try? await run { [client] in try client.logout() }
        resetState()
        session = .loggedOut
        try await run { [client] in try client.deleteIdentity(displayName: name) }
        await loadIdentities()
    }

    func myEndpointId() async -> String? {
        try? await run { [client] in try client.myEndpointId() }
    }

    /// Loads the initial snapshot, then drains any events that arrived meanwhile.
    private func initializeSession() async {
        eventQueue = []
        if let snap = try? await run({ [client] in try client.snapshot() }) {
            applySnapshot(snap)
        }
        let pending = eventQueue ?? []
        eventQueue = nil
        for e in pending { dispatch(e) }
    }

    private func resetState() {
        stopVoice()
        spaces = []; roomsBySpace = [:]; channelsBySpace = [:]; membersBySpace = [:]
        messagesByRoom = [:]; unreadRoomIds = []; participantsByRoom = [:]
        call = nil; online = false; eventQueue = nil; displayName = ""
    }

    private func applySnapshot(_ snap: SnapshotFfi) {
        spaces = snap.spaces.map { SpaceInfoFfi(id: $0.id, name: $0.name) }
        roomsBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.rooms) })
        channelsBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.callRooms) })
        membersBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.members) })
        participantsByRoom = snap.spaces.reduce(into: [:]) { acc, s in
            for (roomId, members) in s.participants { acc[roomId] = members }
        }
        call = snap.call
        unreadRoomIds = Set(snap.unread)
        online = snap.online
    }

    // MARK: - Event dispatch (mirrors app.ts dispatch)

    fileprivate func handle(_ event: AppEventFfi) {
        if eventQueue != nil { eventQueue?.append(event); return }
        dispatch(event)
    }

    private func dispatch(_ event: AppEventFfi) {
        switch event {
        case .newMessage(let spaceId, let roomId, let message):
            var list = messagesByRoom[roomId] ?? []
            if !list.contains(where: { $0.id == message.id }) {
                list.append(message)
                list.sort { $0.sentAt < $1.sentAt }
                messagesByRoom[roomId] = list
                // Play receive sound for messages from others.
                let mine = member(spaceId: spaceId, authorId: message.author)?.isMe ?? false
                if !mine { SoundPlayer.shared.play(.messageReceive) }
            }
        case .roomUnreadChanged(_, let roomId, let unread):
            if unread { unreadRoomIds.insert(roomId) } else { unreadRoomIds.remove(roomId) }
        case .onlineChanged(let isOnline):
            online = isOnline
        case .memberChanged(let spaceId, let member):
            var list = membersBySpace[spaceId] ?? []
            if let i = list.firstIndex(where: { $0.authorId == member.authorId }) { list[i] = member }
            else { list.append(member) }
            membersBySpace[spaceId] = list
        case .memberLeft(let spaceId, let authorId):
            membersBySpace[spaceId]?.removeAll { $0.authorId == authorId }
        case .newRoom(let spaceId, let roomId, let roomName):
            addRoom(&roomsBySpace, spaceId, roomId, roomName)
        case .newCallRoom(let spaceId, let roomId, let roomName):
            addRoom(&channelsBySpace, spaceId, roomId, roomName)
        case .newCallParticipant(_, let roomId, let endpointId):
            var list = participantsByRoom[roomId] ?? []
            if !list.contains(endpointId) { list.append(endpointId); participantsByRoom[roomId] = list }
        case .callParticipantLeft(_, let roomId, let endpointId):
            participantsByRoom[roomId]?.removeAll { $0 == endpointId }
        case .spaceAdded(let spaceId, let spaceName):
            replaceOrAddSpace(SpaceInfoFfi(id: spaceId, name: spaceName))
        case .spaceRemoved(let spaceId):
            removeSpace(spaceId)
        case .callStateChanged(let newCall):
            call = newCall
        }
    }

    private func addRoom(_ dict: inout [String: [RoomInfoFfi]], _ spaceId: String, _ roomId: String, _ name: String) {
        var list = dict[spaceId] ?? []
        if !list.contains(where: { $0.id == roomId }) {
            list.append(RoomInfoFfi(id: roomId, name: name))
            dict[spaceId] = list
        }
    }

    private func replaceOrAddSpace(_ info: SpaceInfoFfi) {
        if let i = spaces.firstIndex(where: { $0.id == info.id }) { spaces[i] = info }
        else { spaces.append(info) }
    }

    private func removeSpace(_ spaceId: String) {
        spaces.removeAll { $0.id == spaceId }
        for room in roomsBySpace[spaceId] ?? [] { messagesByRoom[room.id] = nil; unreadRoomIds.remove(room.id) }
        for ch in channelsBySpace[spaceId] ?? [] { participantsByRoom[ch.id] = nil }
        roomsBySpace[spaceId] = nil; channelsBySpace[spaceId] = nil; membersBySpace[spaceId] = nil
    }

    // MARK: - Actions

    func createSpace(name: String) async throws -> SpaceInfoFfi {
        let info = try await run { [client] in try client.createServer(name: name) }
        replaceOrAddSpace(info); return info
    }

    func joinSpace(ticket: String) async throws -> SpaceInfoFfi {
        let info = try await run { [client] in try client.joinSpace(ticket: ticket) }
        replaceOrAddSpace(info); return info
    }

    func leaveSpace(_ spaceId: String) async throws {
        try await run { [client] in try client.leaveSpace(spaceId: spaceId) }
        removeSpace(spaceId)
    }

    func createRoom(spaceId: String, name: String) async throws -> RoomInfoFfi {
        let room = try await run { [client] in try client.createRoom(spaceId: spaceId, name: name) }
        addRoom(&roomsBySpace, spaceId, room.id, room.name); return room
    }

    func createChannel(spaceId: String, name: String) async throws -> RoomInfoFfi {
        let ch = try await run { [client] in try client.createCallRoom(spaceId: spaceId, name: name) }
        addRoom(&channelsBySpace, spaceId, ch.id, ch.name); return ch
    }

    func getInvite(spaceId: String) async throws -> String {
        try await run { [client] in try client.getInvite(spaceId: spaceId) }
    }

    func getRelayInvite(spaceId: String) async throws -> String {
        try await run { [client] in try client.getRelayInvite(spaceId: spaceId) }
    }

    func loadMessages(spaceId: String, roomId: String) async {
        do {
            let msgs = try await run { [client] in try client.listMessages(spaceId: spaceId, roomId: roomId) }
            var merged = Dictionary(uniqueKeysWithValues: (messagesByRoom[roomId] ?? []).map { ($0.id, $0) })
            for m in msgs { merged[m.id] = m }
            messagesByRoom[roomId] = merged.values.sorted { $0.sentAt < $1.sentAt }
        } catch { errorMessage = error.blabberMessage }
    }

    func sendMessage(spaceId: String, roomId: String, content: String) async {
        do {
            try await run { [client] in try client.sendMessage(spaceId: spaceId, roomId: roomId, content: content) }
            SoundPlayer.shared.play(.messageSend)
        }
        catch { errorMessage = error.blabberMessage }
    }

    func sendImage(spaceId: String, roomId: String, filename: String, mime: String, data: Data) async {
        do { try await run { [client] in try client.sendImage(spaceId: spaceId, roomId: roomId, filename: filename, mime: mime, data: data) } }
        catch { errorMessage = error.blabberMessage }
    }

    func sendFile(spaceId: String, roomId: String, filename: String, mime: String, data: Data) async {
        do { try await run { [client] in try client.sendFile(spaceId: spaceId, roomId: roomId, filename: filename, mime: mime, data: data) } }
        catch { errorMessage = error.blabberMessage }
    }

    func getMedia(spaceId: String, roomId: String, mediaKey: String) async -> Data? {
        try? await run { [client] in try client.getMedia(spaceId: spaceId, roomId: roomId, mediaKey: mediaKey) }
    }

    func setActiveRoom(spaceId: String?, roomId: String?) async {
        try? await run { [client] in try client.setActiveRoom(spaceId: spaceId, roomId: roomId) }
    }

    // MARK: - Voice calls

    /// Joins a call room: connects the iroh mesh (signaling + peer audio) and
    /// starts the native AVAudioEngine capture/playback.
    func joinChannel(spaceId: String, roomId: String) async {
        do {
            let state = try await run { [client] in try client.joinCallRoom(spaceId: spaceId, roomId: roomId) }
            call = state
            callMinimized = false
            startVoice()
            SoundPlayer.shared.play(.callJoin)
        } catch { errorMessage = error.blabberMessage }
    }

    func leaveChannel() async {
        stopVoice()
        try? await run { [client] in try client.leaveCallRoom() }
        call = nil
        SoundPlayer.shared.play(.callLeave)
    }

    func toggleMute() async {
        let newMuted = !(call?.muted ?? false)
        do {
            let state = try await run { [client] in try client.setMuted(muted: newMuted) }
            call = state
            SoundPlayer.shared.play(newMuted ? .mute : .unmute)
        } catch { errorMessage = error.blabberMessage }
    }

    private func startVoice() {
        // UI-test screenshots only: no audio engine (and no mic prompt) on the simulator.
        if ["call", "pill"].contains(ProcessInfo.processInfo.environment["BLABBER_UITEST_SCREEN"]) { return }
        let engine = VoiceEngine(client: client)
        voice = engine
        engine.start { ok in
            if !ok { print("[voice] engine did not start (permission or audio error)") }
        }
    }

    private func stopVoice() {
        voice?.stop()
        voice = nil
    }

    // MARK: - Lookups (mirror app.ts getters)

    func rooms(_ spaceId: String) -> [RoomInfoFfi] { roomsBySpace[spaceId] ?? [] }
    func channels(_ spaceId: String) -> [RoomInfoFfi] { channelsBySpace[spaceId] ?? [] }
    func members(_ spaceId: String) -> [MemberViewFfi] { membersBySpace[spaceId] ?? [] }
    func messages(_ roomId: String) -> [MessageViewFfi] { messagesByRoom[roomId] ?? [] }
    func isUnread(_ roomId: String) -> Bool { unreadRoomIds.contains(roomId) }
    func spaceName(_ spaceId: String) -> String { spaces.first { $0.id == spaceId }?.name ?? "" }

    func member(spaceId: String, authorId: String) -> MemberViewFfi? {
        members(spaceId).first { $0.authorId == authorId }
    }
    /// Name of a call participant, looked up by endpoint id.
    func participantName(spaceId: String, endpointId: String) -> String {
        if let m = members(spaceId).first(where: { $0.endpointId == endpointId }) {
            return m.isMe ? "You" : m.displayName
        }
        return String(endpointId.prefix(8))
    }
    func displayName(spaceId: String, authorId: String) -> String {
        if let m = member(spaceId: spaceId, authorId: authorId) {
            return m.isMe ? "You" : m.displayName
        }
        return String(authorId.prefix(8))
    }

    // MARK: - Debug bootstrap (only when BLABBER_UITEST=1; never in normal use)

    /// Exercises the full create path headlessly so the UI can be verified on
    /// the simulator with the same data as `mockup/mobile.pdf`: identity "Alice"
    /// → space "Test" with room "test" + channel "test" → four "a" messages.
    /// Idempotent.
    func debugBootstrap() async {
        await loadIdentities()
        if identities.contains("Alice") {
            await login(name: "Alice", password: "password")
        } else {
            await createIdentity(name: "Alice", password: "password")
        }
        guard case .loggedIn = session else { return }
        if spaces.isEmpty, let s = try? await createSpace(name: "Test") {
            _ = try? await createChannel(spaceId: s.id, name: "test")
            if let r = try? await createRoom(spaceId: s.id, name: "test") {
                for _ in 0..<4 { await sendMessage(spaceId: s.id, roomId: r.id, content: "a") }
            }
        }
    }
}

/// Non-isolated bridge implementing the Rust `EventListener`. Rust calls
/// `onEvent` from a tokio worker thread; we hop to the main actor.
private final class EventBridge: EventListener, @unchecked Sendable {
    weak var service: BlabberService?
    init(service: BlabberService) { self.service = service }

    func onEvent(event: AppEventFfi) {
        let service = self.service
        Task { @MainActor in service?.handle(event) }
    }
}

extension Error {
    /// Extracts the message from a `BlabberError`, falling back to the system description.
    var blabberMessage: String {
        if let e = self as? BlabberError, case let .Message(message) = e { return message }
        return localizedDescription
    }
}

// SwiftUI list identity for the generated FFI records.
extension SpaceInfoFfi: @retroactive Identifiable {}
extension RoomInfoFfi: @retroactive Identifiable {}
extension MessageViewFfi: @retroactive Identifiable {}
