import Foundation
import Combine
import UIKit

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
    @Published var brokenSpaces: [BrokenSpaceFfi] = []
    @Published var joinRequestsBySpace: [String: [JoinRequestFfi]] = [:]
    @Published var archivesByRoom: [String: ArchiveViewFfi] = [:]
    @Published var unlockRequestsBySpace: [String: [UnlockRequestFfi]] = [:]
    @Published var removableArchivesBySpace: [String: [RoomInfoFfi]] = [:]
    @Published var removedRoom: RemovedRoom?
    @Published var roomsBySpace: [String: [RoomInfoFfi]] = [:]
    @Published var channelsBySpace: [String: [RoomInfoFfi]] = [:]
    @Published var membersBySpace: [String: [MemberViewFfi]] = [:]
    @Published var messagesByRoom: [String: [MessageViewFfi]] = [:]
    /// The app icon badge always shows how many of these there are.
    @Published var unreadRoomIds: Set<String> = [] {
        didSet { if unreadRoomIds.count != oldValue.count { BackgroundRefresh.setBadge(unreadRoomIds.count) } }
    }
    @Published var participantsByRoom: [String: [String]] = [:]
    /// The current call. Every way a call starts or ends (join, hang-up,
    /// leaving the space, logout, core events) goes through here, so the
    /// native audio engine is started and stopped in this one place.
    @Published var call: CallStateFfi? {
        didSet {
            if call == nil { callMinimized = false }
            if call?.roomId != oldValue?.roomId {
                stopVoice()
                if call != nil { startVoice() }
            }
        }
    }
    /// The call UI is shown fullscreen unless minimized to the floating pill.
    @Published var callMinimized = false
    /// Display name of the logged-in identity.
    @Published var displayName = ""
    @Published var online = false
    /// Whether this identity may be logged in in the background to check for messages.
    @Published var backgroundChecksEnabled = false
    /// Whether this identity gets push notifications from the space relays.
    @Published var pushEnabled = false
    /// The room on screen, so its notifications aren't shown as banners.
    @Published private(set) var activeRoomId: String?
    /// A room to open, set by tapping a notification; `MainShellView` opens it
    /// once the room is known.
    @Published var pendingRoute: RouteRoom?

    private let client: BlabberClient
    /// Calls play on the loudspeaker (true) or the earpiece (false). Remembered.
    @Published var speakerOn: Bool = UserDefaults.standard.object(forKey: "speakerOn") as? Bool ?? true

    /// Native voice backend while in a call; `nil` otherwise.
    private var voice: VoiceEngine?
    /// True while a join is in flight, so a double tap can't start two calls.
    private var joining = false
    /// True while the Rust side is still leaving; stale "in call" events are ignored.
    private var leaving = false
    private var terminateObserver: NSObjectProtocol?
    private let work = DispatchQueue(label: "com.blabber.ffi", qos: .userInitiated)
    /// While non-nil, incoming events are queued until the initial snapshot is applied.
    private var eventQueue: [AppEventFfi]? = nil
    /// This device's APNs token, once iOS handed it over.
    private var deviceToken: String?
    /// A notification tapped before the room list was loaded.
    private var pendingTarget: (spaceId: String, roomId: String)?

    init() throws {
        let support = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask,
            appropriateFor: nil, create: true
        ).appendingPathComponent("blabber", isDirectory: true)
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)

        client = try BlabberClient(dataDir: support.path)
        client.setEventListener(listener: EventBridge(service: self))

        // Best effort: publish our call departure when the app is killed, so
        // peers don't keep showing us in the channel.
        terminateObserver = NotificationCenter.default.addObserver(
            forName: UIApplication.willTerminateNotification, object: nil, queue: .main
        ) { [client] _ in
            try? client.leaveCallRoom()
        }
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
            backgroundChecksEnabled = BackgroundCredentials.storedName() == display
            session = .loggedIn(name: display)
            await syncPush()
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
            await syncPush()
        } catch {
            errorMessage = error.blabberMessage
            session = .loggedOut
        }
    }

    /// Logging out on purpose also ends background checks for this identity.
    func logout() async {
        forgetBackgroundCredentials()
        try? await run { [client] in try client.logout() }
        resetState()
        session = .loggedOut
        await loadIdentities()
    }

    /// Logs out and permanently deletes the current identity from this device.
    func deleteIdentity() async throws {
        let name = displayName
        forgetBackgroundCredentials()
        UserDefaults.standard.removeObject(forKey: Self.pushKey(name))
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
        resolvePendingTarget()
    }

    private func resetState() {
        spaces = []; brokenSpaces = []; joinRequestsBySpace = [:]; loads = [:]; sessionEpoch += 1
        archivesByRoom = [:]; unlockRequestsBySpace = [:]; removableArchivesBySpace = [:]; removedRoom = nil
        archiveGenerations = [:]; liveDuringLoad = [:]; nextCollector = 0; ownRemovals = []
        roomsBySpace = [:]; channelsBySpace = [:]; membersBySpace = [:]
        messagesByRoom = [:]; unreadRoomIds = []; participantsByRoom = [:]
        call = nil; online = false; eventQueue = nil; displayName = ""
        backgroundChecksEnabled = false; pushEnabled = false
        activeRoomId = nil; pendingRoute = nil
    }

    // MARK: - Background checks

    /// Turns on background checks for the logged-in identity. The password is
    /// checked first and then kept in the Keychain, so a refresh can log in.
    func enableBackgroundChecks(password: String) async throws {
        let name = displayName
        let valid = try await run { [client] in client.verifyPassword(displayName: name, password: password) }
        guard valid else { throw BlabberError.Message(message: "Wrong password") }
        guard await BackgroundRefresh.requestBadgePermission() else {
            throw BlabberError.Message(message: "Allow badges for Blabber in the iOS Settings app first")
        }
        try BackgroundCredentials.save(name: name, password: password)
        backgroundChecksEnabled = true
        BackgroundRefresh.setBadge(unreadRoomIds.count)
        BackgroundRefresh.schedule()
    }

    func disableBackgroundChecks() {
        forgetBackgroundCredentials()
    }

    private func forgetBackgroundCredentials() {
        guard BackgroundCredentials.storedName() == displayName else { return }
        BackgroundCredentials.delete()
        BackgroundRefresh.cancel()
        backgroundChecksEnabled = false
    }

    /// Reconnects to every peer after the app was suspended (its connections
    /// are dead by then). Returns at once; syncing continues in the background.
    func resync() {
        guard case .loggedIn = session else { return }
        Task { _ = try? await run({ [client] in try client.resync() }) }
    }

    /// One background refresh: log in from the Keychain if there is no session,
    /// sync for a few seconds and update the unread rooms (and with them the badge).
    func backgroundRefresh() async {
        if case .loggedIn = session {
        } else if let stored = BackgroundCredentials.load() {
            await login(name: stored.name, password: stored.password)
        }
        guard case .loggedIn = session, backgroundChecksEnabled else { return }
        BackgroundRefresh.schedule()
        let seconds = BackgroundRefresh.syncSeconds
        if let unread = try? await run({ [client] in try client.refreshUnread(maxSeconds: seconds) }) {
            unreadRoomIds = Set(unread)
        }
    }

    // MARK: - Push notifications

    private static func pushKey(_ name: String) -> String { "pushEnabled.\(name)" }

    /// Turns on notifications for the logged-in identity: asks iOS for
    /// permission, then registers with APNs; the token goes to the relays
    /// once it arrives (`pushTokenArrived`).
    func enablePush() async throws {
        guard await PushNotifications.requestAuthorization() else {
            throw BlabberError.Message(message: "Allow notifications for Blabber in the iOS Settings app first")
        }
        UserDefaults.standard.set(true, forKey: Self.pushKey(displayName))
        pushEnabled = true
        if let deviceToken { setPushToken(deviceToken) }
        UIApplication.shared.registerForRemoteNotifications()
    }

    /// Stops notifications for the logged-in identity: the relays forget this device.
    func disablePush() {
        UserDefaults.standard.set(false, forKey: Self.pushKey(displayName))
        pushEnabled = false
        setPushToken(nil)
    }

    /// After login: re-registers if this identity has push on. iOS hands out
    /// the token on every launch (it can change), see `pushTokenArrived`.
    private func syncPush() async {
        pushEnabled = UserDefaults.standard.bool(forKey: Self.pushKey(displayName))
        guard pushEnabled, await PushNotifications.isAuthorized() else { return }
        if let deviceToken { setPushToken(deviceToken) }
        UIApplication.shared.registerForRemoteNotifications()
    }

    func pushTokenArrived(_ token: String) {
        deviceToken = token
        guard case .loggedIn = session, pushEnabled else { return }
        setPushToken(token)
    }

    /// Returns at once; the client contacts the relays in the background.
    private func setPushToken(_ token: String?) {
        work.async { [client] in client.setPushToken(token: token) }
    }

    /// A tapped notification: open its room now, or once it is loaded.
    func openFromNotification(spaceId: String, roomId: String) {
        pendingTarget = (spaceId, roomId)
        resolvePendingTarget()
    }

    private func resolvePendingTarget() {
        guard let target = pendingTarget, case .loggedIn = session,
              let room = rooms(target.spaceId).first(where: { $0.id == target.roomId }) else { return }
        pendingTarget = nil
        pendingRoute = RouteRoom(spaceId: target.spaceId, roomId: room.id, name: room.name)
    }

    private func applySnapshot(_ snap: SnapshotFfi) {
        spaces = snap.spaces.map { SpaceInfoFfi(id: $0.id, name: $0.name, admin: $0.admin, device: $0.device) }
        brokenSpaces = snap.broken
        roomsBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.rooms) })
        channelsBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.callRooms) })
        membersBySpace = Dictionary(uniqueKeysWithValues: snap.spaces.map { ($0.id, $0.members) })
        participantsByRoom = snap.spaces.reduce(into: [:]) { acc, s in
            for (roomId, members) in s.participants { acc[roomId] = members }
        }
        call = snap.call
        unreadRoomIds = Set(snap.unread)
        online = snap.online
        archivesByRoom = snap.spaces.reduce(into: [:]) { acc, s in
            for (roomId, view) in s.archives { acc[roomId] = view }
        }
        for space in spaces where isAdmin(space.id) { Task { await loadJoinRequests(spaceId: space.id) } }
        for space in snap.spaces {
            if !space.archives.isEmpty { Task { await loadUnlockRequests(spaceId: space.id) } }
            Task { await loadRemovableArchives(spaceId: space.id) }
        }
    }

    // MARK: - Event dispatch (mirrors app.ts dispatch)

    fileprivate func handle(_ event: AppEventFfi) {
        // Sounds are played as they come, not held back with the state events.
        if case .soundEffect(let name) = event {
            // a background refresh must not make noise
            guard UIApplication.shared.applicationState == .active else { return }
            if let effect = SoundPlayer.Effect(rawValue: name) { SoundPlayer.shared.play(effect) }
            return
        }
        if eventQueue != nil { eventQueue?.append(event); return }
        dispatch(event)
    }

    private func dispatch(_ event: AppEventFfi) {
        switch event {
        case .newMessage(_, let roomId, let message):
            if var collectors = liveDuringLoad[roomId] {
                for key in collectors.keys { collectors[key]?.append(message) }
                liveDuringLoad[roomId] = collectors
            }
            var list = messagesByRoom[roomId] ?? []
            if !list.contains(where: { $0.id == message.id }) {
                list.append(message)
                list.sort { $0.sentAt < $1.sentAt }
                messagesByRoom[roomId] = list
                // The receive sound comes from core (`.soundEffect`), once per
                // batch, not once per message (history replays many at once).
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
            resolvePendingTarget()
        case .newCallRoom(let spaceId, let roomId, let roomName):
            addRoom(&channelsBySpace, spaceId, roomId, roomName)
        case .newCallParticipant(_, let roomId, let endpointId):
            var list = participantsByRoom[roomId] ?? []
            if !list.contains(endpointId) { list.append(endpointId); participantsByRoom[roomId] = list }
        case .callParticipantLeft(_, let roomId, let endpointId):
            participantsByRoom[roomId]?.removeAll { $0 == endpointId }
        case .spaceAdded(let spaceId, let spaceName, let admin, let device):
            replaceOrAddSpace(SpaceInfoFfi(id: spaceId, name: spaceName, admin: admin, device: device))
        case .joinRequestsChanged(let spaceId):
            Task { await loadJoinRequests(spaceId: spaceId) }
        case .spaceRemoved(let spaceId):
            removeSpace(spaceId)
        case .archiveChanged(let spaceId, let roomId, let archive):
            handleArchiveChanged(spaceId: spaceId, roomId: roomId, archive: archive)
        case .unlockRequestsChanged(let spaceId):
            Task { await loadUnlockRequests(spaceId: spaceId) }
        case .roomRemoved(let spaceId, let roomId):
            handleRoomRemoved(spaceId: spaceId, roomId: roomId, notice: !ownRemovals.contains(roomId))
        case .archiveRoomsChanged(let spaceId):
            Task { await loadRemovableArchives(spaceId: spaceId) }
        case .soundEffect:
            break // handled in `handle`
        case .callStateChanged(let newCall):
            // An event queued before a hang-up must not bring the call back.
            if leaving && newCall != nil { break }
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

    private func handleArchiveChanged(spaceId: String, roomId: String, archive: ArchiveViewFfi) {
        archiveGenerations[roomId, default: 0] += 1
        archivesByRoom[roomId] = archive
        switch archive.status {
        case .locked:
            messagesByRoom[roomId] = []
            Task { await reloadArchiveMessages(spaceId: spaceId, roomId: roomId) }
        case .unlocked:
            Task { await reloadArchiveMessages(spaceId: spaceId, roomId: roomId) }
        case .settingUp, .failed, .unlocking:
            break
        }
        Task { await loadUnlockRequests(spaceId: spaceId) }
    }

    private func reloadArchiveMessages(spaceId: String, roomId: String) async {
        let epoch = sessionEpoch
        let generation = archiveGenerations[roomId] ?? 0
        let token = nextCollector
        nextCollector += 1
        liveDuringLoad[roomId, default: [:]][token] = []
        let msgs = try? await run { [client] in try client.listMessages(spaceId: spaceId, roomId: roomId) }
        let seen = liveDuringLoad[roomId]?[token] ?? []
        liveDuringLoad[roomId]?[token] = nil
        if liveDuringLoad[roomId]?.isEmpty == true { liveDuringLoad[roomId] = nil }
        guard let msgs, epoch == sessionEpoch, archiveGenerations[roomId] == generation,
              archivesByRoom[roomId] != nil else { return }
        var merged = Dictionary(msgs.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
        for m in seen { merged[m.id] = m }
        messagesByRoom[roomId] = merged.values.sorted { ($0.sentAt, $0.id) < ($1.sentAt, $1.id) }
    }

    private func handleRoomRemoved(spaceId: String, roomId: String, notice: Bool) {
        let listed = rooms(spaceId).contains { $0.id == roomId }
        if listed { roomsBySpace[spaceId]?.removeAll { $0.id == roomId } }
        archiveGenerations[roomId, default: 0] += 1
        messagesByRoom[roomId] = nil
        archivesByRoom[roomId] = nil
        unreadRoomIds.remove(roomId)
        unlockRequestsBySpace[spaceId]?.removeAll { $0.roomId == roomId }
        if listed {
            removedRoom = RemovedRoom(spaceId: spaceId, roomId: roomId, open: activeRoomId == roomId, notice: notice)
        }
    }

    private func replaceOrAddSpace(_ info: SpaceInfoFfi) {
        if let i = spaces.firstIndex(where: { $0.id == info.id }) { spaces[i] = info }
        else { spaces.append(info) }
        if isAdmin(info.id) { Task { await loadJoinRequests(spaceId: info.id) } }
    }

    private func removeSpace(_ spaceId: String) {
        spaces.removeAll { $0.id == spaceId }
        joinRequestsBySpace[spaceId] = nil
        unlockRequestsBySpace[spaceId] = nil
        removableArchivesBySpace[spaceId] = nil
        for room in roomsBySpace[spaceId] ?? [] {
            messagesByRoom[room.id] = nil; unreadRoomIds.remove(room.id); archivesByRoom[room.id] = nil
        }
        for ch in channelsBySpace[spaceId] ?? [] { participantsByRoom[ch.id] = nil }
        roomsBySpace[spaceId] = nil; channelsBySpace[spaceId] = nil; membersBySpace[spaceId] = nil
    }

    // MARK: - Actions

    func createSpace(name: String, encrypted: Bool = false) async throws -> SpaceInfoFfi {
        let info = try await run { [client] in try client.createServer(name: name, encrypted: encrypted) }
        replaceOrAddSpace(info); return info
    }

    func isEncrypted(_ spaceId: String) -> Bool { spaces.first { $0.id == spaceId }?.admin != nil }

    func isAdmin(_ spaceId: String) -> Bool {
        guard let space = spaces.first(where: { $0.id == spaceId }), let admin = space.admin else { return false }
        return admin == space.device
    }

    func isPending(_ spaceId: String) -> Bool {
        guard let space = spaces.first(where: { $0.id == spaceId }), let admin = space.admin else { return false }
        if admin == space.device { return false }
        return !(membersBySpace[spaceId] ?? []).contains { $0.authorId == space.device }
    }

    func isSpaceAdmin(_ spaceId: String, authorId: String) -> Bool {
        spaces.first { $0.id == spaceId }?.admin == authorId
    }

    private var loads: [String: Bool] = [:]
    private var sessionEpoch = 0
    private var archiveGenerations: [String: Int] = [:]
    private var liveDuringLoad: [String: [Int: [MessageViewFfi]]] = [:]
    private var nextCollector = 0
    private var ownRemovals: Set<String> = []

    private func coalesced(_ key: String, _ load: (Int) async -> Void) async {
        if loads[key] != nil { loads[key] = true; return }
        let epoch = sessionEpoch
        repeat {
            loads[key] = false
            await load(epoch)
            guard epoch == sessionEpoch else { return }
        } while loads[key] == true
        loads[key] = nil
    }

    func loadJoinRequests(spaceId: String) async {
        guard isAdmin(spaceId) else { return }
        await coalesced("join requests of \(spaceId)") { epoch in
            let requests = try? await run({ [client] in try client.joinRequests(spaceId: spaceId) })
            if let requests, epoch == sessionEpoch, spaces.contains(where: { $0.id == spaceId }) {
                joinRequestsBySpace[spaceId] = requests
            }
        }
    }

    func loadUnlockRequests(spaceId: String) async {
        await coalesced("unlock requests of \(spaceId)") { epoch in
            let requests = try? await run({ [client] in try client.unlockRequests(spaceId: spaceId) })
            if let requests, epoch == sessionEpoch, spaces.contains(where: { $0.id == spaceId }) {
                unlockRequestsBySpace[spaceId] = requests
            }
        }
    }

    func loadRemovableArchives(spaceId: String) async {
        await coalesced("private rooms of \(spaceId)") { epoch in
            let rooms = try? await run({ [client] in try client.archiveRooms(spaceId: spaceId) })
            if let rooms, epoch == sessionEpoch, spaces.contains(where: { $0.id == spaceId }) {
                removableArchivesBySpace[spaceId] = rooms
            }
        }
    }

    func createArchiveRoom(spaceId: String, name: String, k: UInt8, shareholders: [String]) async throws -> RoomInfoFfi? {
        let room = try await run { [client] in
            try client.createArchiveRoom(spaceId: spaceId, name: name, k: k, shareholders: shareholders)
        }
        if let room { addRoom(&roomsBySpace, spaceId, room.id, room.name) }
        return room
    }

    func lockArchive(spaceId: String, roomId: String) async throws {
        try await run { [client] in try client.lockArchive(spaceId: spaceId, roomId: roomId) }
    }

    func requestUnlock(spaceId: String, roomId: String) async throws {
        _ = try await run { [client] in try client.requestUnlock(spaceId: spaceId, roomId: roomId) }
    }

    func shareUnlock(spaceId: String, requests: [String]) async throws {
        let answered = Set(try await run { [client] in try client.shareUnlock(spaceId: spaceId, requests: requests) })
        unlockRequestsBySpace[spaceId]?.removeAll { answered.contains($0.request) }
        if answered.count < requests.count { await loadUnlockRequests(spaceId: spaceId) }
    }

    func removeArchiveRoom(spaceId: String, roomId: String) async throws {
        ownRemovals.insert(roomId)
        do {
            try await run { [client] in try client.removeArchiveRoom(spaceId: spaceId, roomId: roomId) }
        } catch {
            ownRemovals.remove(roomId)
            throw error
        }
        removableArchivesBySpace[spaceId]?.removeAll { $0.id == roomId }
        handleRoomRemoved(spaceId: spaceId, roomId: roomId, notice: false)
    }

    func admit(spaceId: String, request: JoinRequestFfi) async throws {
        try await run { [client] in try client.admit(spaceId: spaceId, device: request.device, identity: request.endpointId) }
        await loadJoinRequests(spaceId: spaceId)
    }

    func makeAdmin(spaceId: String, device: String, wait: Bool) async throws {
        try await run { [client] in try client.makeAdmin(spaceId: spaceId, device: device, wait: wait) }
    }

    func removeDevice(spaceId: String, device: String) async throws {
        try await run { [client] in try client.removeDevice(spaceId: spaceId, device: device) }
    }

    func removeMember(spaceId: String, identity: String) async throws {
        _ = try await run { [client] in try client.removeMember(spaceId: spaceId, identity: identity) }
    }

    func approveRelay(spaceId: String, endpoint: String, name: String) async throws {
        try await run { [client] in try client.approveRelay(spaceId: spaceId, endpoint: endpoint, name: name) }
    }

    func removeRelay(spaceId: String, endpoint: String) async throws {
        try await run { [client] in try client.removeRelay(spaceId: spaceId, endpoint: endpoint) }
    }

    func removeBrokenSpace(spaceId: String) async throws {
        try await run { [client] in try client.removeBrokenSpace(spaceId: spaceId) }
        brokenSpaces.removeAll { $0.id == spaceId }
    }

    func rejoinBrokenSpace(spaceId: String) async throws -> SpaceInfoFfi {
        let info: SpaceInfoFfi
        do {
            info = try await run { [client] in try client.rejoinBrokenSpace(spaceId: spaceId) }
        } catch {
            if spaces.contains(where: { $0.id == spaceId }) { brokenSpaces.removeAll { $0.id == spaceId } }
            throw error
        }
        brokenSpaces.removeAll { $0.id == spaceId }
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
        if archivesByRoom[roomId] != nil { return await reloadArchiveMessages(spaceId: spaceId, roomId: roomId) }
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

    func leaveActiveRoom(_ roomId: String) async {
        guard activeRoomId == roomId else { return }
        await setActiveRoom(spaceId: nil, roomId: nil)
    }

    func setActiveRoom(spaceId: String?, roomId: String?) async {
        activeRoomId = roomId
        try? await run { [client] in try client.setActiveRoom(spaceId: spaceId, roomId: roomId) }
    }

    // MARK: - Voice calls

    /// Joins a call room: connects the iroh mesh (signaling + peer audio) and
    /// starts the native AVAudioEngine capture/playback.
    func joinChannel(spaceId: String, roomId: String) async {
        if call?.roomId == roomId { callMinimized = false; return }
        guard !joining else { return }
        joining = true
        defer { joining = false }
        do {
            // Setting `call` starts the audio engine (see its didSet); core
            // cues the join sound.
            let state = try await run { [client] in try client.joinCallRoom(spaceId: spaceId, roomId: roomId) }
            call = state
            callMinimized = false
        } catch { errorMessage = error.blabberMessage }
    }

    func leaveChannel() async {
        guard call != nil else { return }
        // Update the UI and stop audio immediately; the Rust side (closing peer
        // connections, publishing the departure) may wait behind other work.
        leaving = true
        defer { leaving = false }
        call = nil // stops the audio engine; core cues the leave sound
        try? await run { [client] in try client.leaveCallRoom() }
    }

    func toggleMute() async {
        let newMuted = !(call?.muted ?? false)
        do {
            // Core reports the real mute state (here and in its event) and
            // cues the mute/unmute sound.
            let state = try await run { [client] in try client.setMuted(muted: newMuted) }
            call = state
        } catch { errorMessage = error.blabberMessage }
    }

    func toggleSpeaker() {
        speakerOn.toggle()
        UserDefaults.standard.set(speakerOn, forKey: "speakerOn")
        voice?.setSpeaker(speakerOn)
    }

    private func startVoice() {
        stopVoice() // never two engines at once
        // UI-test screenshots only: no audio engine (and no mic prompt) on the simulator.
        if ["call", "pill"].contains(ProcessInfo.processInfo.environment["BLABBER_UITEST_SCREEN"]) { return }
        let engine = VoiceEngine(client: client, speakerOn: speakerOn)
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
    func hasArchives(_ spaceId: String) -> Bool { rooms(spaceId).contains { archivesByRoom[$0.id] != nil } }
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
        // The main queue keeps events in order (separate Tasks need not run in
        // order, and a late call-state event must not overwrite a newer one).
        DispatchQueue.main.async { [weak service] in
            MainActor.assumeIsolated { service?.handle(event) }
        }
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
extension SpaceInfoFfi: Identifiable {}
extension BrokenSpaceFfi: Identifiable {}
extension JoinRequestFfi: Identifiable { public var id: String { device } }
extension RoomInfoFfi: Identifiable {}
extension UnlockRequestFfi: Identifiable { public var id: String { request } }

struct RemovedRoom: Equatable { let spaceId: String; let roomId: String; let open: Bool; let notice: Bool }
extension MessageViewFfi: Identifiable {}
