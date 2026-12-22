import Foundation

final class Recorder: EventListener, @unchecked Sendable {
    private let lock = NSLock()
    private var events: [AppEventFfi] = []
    private(set) var offMainThread = false

    func onEvent(event: AppEventFfi) {
        lock.lock(); defer { lock.unlock() }
        if !Thread.isMainThread { offMainThread = true }
        events.append(event)
    }

    func any(_ match: (AppEventFfi) -> Bool) -> Bool {
        lock.lock(); defer { lock.unlock() }
        return events.contains(where: match)
    }

    func all() -> [AppEventFfi] {
        lock.lock(); defer { lock.unlock() }
        return events
    }
}

struct Failure: Error, CustomStringConvertible { let description: String }

func check(_ ok: Bool, _ message: String) throws {
    if !ok { throw Failure(description: message) }
}

func waitFor(_ seconds: Double = 60, _ condition: () -> Bool) -> Bool {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        if condition() { return true }
        Thread.sleep(forTimeInterval: 0.1)
    }
    return condition()
}

func message(of error: Error) -> String {
    if let e = error as? BlabberError, case let .Message(message) = e { return message }
    return "\(error)"
}

final class Peer {
    let client: BlabberClient
    let events = Recorder()
    let dir: URL

    init(_ name: String) throws {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("blabber-swift-\(UUID().uuidString)")
        client = try BlabberClient(dataDir: dir.path)
        client.setEventListener(listener: events)
        _ = try client.createIdentity(displayName: name, password: "pw")
    }

    deinit {
        try? client.logout()
        try? FileManager.default.removeItem(at: dir)
    }
}

func sharedSpace(_ a: Peer, _ b: Peer) throws -> String {
    let space = try a.client.createServer(name: "Test", encrypted: false)
    let joined = try b.client.joinSpace(ticket: try a.client.getInvite(spaceId: space.id))
    try check(joined.id == space.id, "joined a different space")
    let both = waitFor {
        [a, b].allSatisfy { p in
            (try? p.client.snapshot())?.spaces.first { $0.id == space.id }.map { $0.members.count >= 2 } ?? false
        }
    }
    try check(both, "peers never saw each other as members")
    return space.id
}

func identityAndErrors() throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("blabber-swift-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    let client = try BlabberClient(dataDir: dir.path)

    do { _ = try client.snapshot(); throw Failure(description: "snapshot worked without login") }
    catch let e as BlabberError { try check(message(of: e).contains("log in"), "unexpected error: \(message(of: e))") }

    try check(try client.createIdentity(displayName: " Alice ", password: "pw") == "Alice", "name not trimmed")
    try check(try client.listIdentities() == ["Alice"], "identity not listed")
    try client.logout()
    try check(client.verifyPassword(displayName: "Alice", password: "pw"), "right password rejected")
    try check(!client.verifyPassword(displayName: "Alice", password: "nope"), "wrong password accepted by verify")
    do { _ = try client.login(displayName: "Alice", password: "nope"); throw Failure(description: "wrong password accepted") }
    catch is BlabberError {}
    _ = try client.login(displayName: "Alice", password: "pw")

    do { try client.leaveSpace(spaceId: "nope"); throw Failure(description: "bad uuid accepted") }
    catch let e as BlabberError { try check(message(of: e).contains("invalid uuid"), "unexpected error: \(message(of: e))") }

    let snap = try client.snapshot()
    try check(snap.call == nil && snap.spaces.isEmpty, "fresh identity not empty")
    try check(try client.setMuted(muted: true) == nil, "muted outside a call")
    try check(client.renderVoiceFrames(count: 480).count == 480, "wrong render length")
    try check(!(try client.myEndpointId()).isEmpty, "no endpoint id")

    try client.deleteIdentity(displayName: "Alice")
    try check(try client.listIdentities().isEmpty, "identity not deleted")
}

func chatAndMedia() throws {
    let a = try Peer("Alice"), b = try Peer("Bob")
    let spaceId = try sharedSpace(a, b)
    let room = try a.client.createRoom(spaceId: spaceId, name: "general")
    try check(waitFor { b.events.any { if case .newRoom(_, room.id, "general") = $0 { return true }; return false } },
              "bob never got the room")

    try a.client.sendMessage(spaceId: spaceId, roomId: room.id, content: "héllo 👋")
    let payload = Data((0..<40_000).map { UInt8($0 % 251) })
    try a.client.sendFile(spaceId: spaceId, roomId: room.id, filename: "data.bin",
                          mime: "application/octet-stream", data: payload)

    var mediaKey: String?
    try check(waitFor {
        var text = false
        for case .newMessage(_, room.id, let m) in b.events.all() {
            switch m.content {
            case .text(let t): text = text || t == "héllo 👋"
            case .file(_, _, let size, let key): if size == UInt64(payload.count) { mediaKey = key }
            case .image: break
            }
        }
        return text && mediaKey != nil
    }, "bob never got the text and the file")

    var bytes: Data?
    try check(waitFor { bytes = try? b.client.getMedia(spaceId: spaceId, roomId: room.id, mediaKey: mediaKey!); return bytes != nil },
              "file bytes never synced")
    try check(bytes == payload, "file bytes differ")

    try check(try b.client.refreshUnread(maxSeconds: 10) == [room.id], "background refresh missed the unread room")
    let alice = try b.client.snapshot().spaces.first?.members.first { !$0.isMe }
    try check(alice?.displayName == "Alice", "alice not in bob's member list")
    try check(b.events.offMainThread, "events expected from a Rust thread")

    try b.client.leaveSpace(spaceId: spaceId)
    try check(waitFor(5) { b.events.any { if case .spaceRemoved(spaceId) = $0 { return true }; return false } },
              "no SpaceRemoved")
}

func voice() throws {
    let a = try Peer("Alice"), b = try Peer("Bob")
    let spaceId = try sharedSpace(a, b)
    let ch = try a.client.createCallRoom(spaceId: spaceId, name: "voice")
    try check(waitFor { b.events.any { if case .newCallRoom(_, ch.id, _) = $0 { return true }; return false } },
              "bob never got the channel")

    let state = try a.client.joinCallRoom(spaceId: spaceId, roomId: ch.id)
    try check(state.roomId == ch.id && !state.muted, "bad call state")
    try check(waitFor(5) { a.events.any { if case .soundEffect("call-join") = $0 { return true }; return false } },
              "no call-join sound event")
    _ = try b.client.joinCallRoom(spaceId: spaceId, roomId: ch.id)

    var phase: Float = 0
    func loudest(_ ms: Int) -> Float {
        var best: Float = 0
        for _ in 0..<(ms / 20) {
            let frame: [Float] = (0..<960).map { _ in
                phase += 2 * .pi * 440 / 48_000
                return 0.5 * sin(phase)
            }
            a.client.pushVoiceFrames(samples: frame)
            let out = b.client.renderVoiceFrames(count: 960)
            best = max(best, (out.map { $0 * $0 }.reduce(0, +) / Float(out.count)).squareRoot())
            Thread.sleep(forTimeInterval: 0.02)
        }
        return best
    }

    var heard: Float = 0
    try check(waitFor(30) { heard = loudest(1000); return heard > 0.05 }, "bob never heard alice (rms \(heard))")

    try check(try a.client.setMuted(muted: true)?.muted == true, "mute not reported")
    _ = loudest(600)
    let silent = loudest(1000)
    try check(silent < 0.01, "audio while muted (rms \(silent))")

    try a.client.leaveCallRoom()
    try check(try a.client.snapshot().call == nil, "still in a call after leaving")
    try b.client.leaveCallRoom()
}

let voiceEnabled = ProcessInfo.processInfo.environment["BLABBER_VOICE"] == "1"
var tests: [(String, () throws -> Void)] = [("identity and errors", identityAndErrors), ("chat and media", chatAndMedia)]
if voiceEnabled { tests.append(("voice", voice)) }

var failed = 0
for (name, test) in tests {
    let start = Date()
    do {
        try test()
        print("ok    \(name) (\(String(format: "%.1f", Date().timeIntervalSince(start)))s)")
    } catch {
        failed += 1
        print("FAIL  \(name): \(error)")
    }
}
if !voiceEnabled { print("skip  voice (library built without ios-voice)") }
print(failed == 0 ? "all Swift bridge tests passed" : "\(failed) Swift bridge test(s) failed")
exit(failed == 0 ? 0 : 1)
