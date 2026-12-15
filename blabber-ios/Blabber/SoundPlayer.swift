import Foundation
import AVFoundation

/// Plays the app's pixel UI sound effects (bundled from `blabber-core/assets/sounds`).
/// The counterpart of the web app's `pressSound` + core sound effects, done
/// natively so it works regardless of the (disabled) core `audio` feature.
final class SoundPlayer {
    static let shared = SoundPlayer()

    enum Effect: String {
        case click, messageSend = "message-send", messageReceive = "message-receive"
        case callJoin = "call-join", callLeave = "call-leave", mute, unmute
    }

    /// A small pool per effect so rapid taps can overlap.
    private var pools: [String: [AVAudioPlayer]] = [:]
    private var cursor: [String: Int] = [:]
    private let poolSize = 3
    var enabled = true

    private init() {
        try? AVAudioSession.sharedInstance().setCategory(.ambient, options: [.mixWithOthers])
        for e in [Effect.click, .messageSend, .messageReceive, .callJoin, .callLeave, .mute, .unmute] {
            preload(e)
        }
    }

    private func preload(_ effect: Effect) {
        guard let url = Bundle.main.url(forResource: effect.rawValue, withExtension: "mp3") else { return }
        var pool: [AVAudioPlayer] = []
        for _ in 0..<poolSize {
            if let p = try? AVAudioPlayer(contentsOf: url) { p.prepareToPlay(); pool.append(p) }
        }
        pools[effect.rawValue] = pool
        cursor[effect.rawValue] = 0
    }

    func play(_ effect: Effect) {
        guard enabled, let pool = pools[effect.rawValue], !pool.isEmpty else { return }
        let i = (cursor[effect.rawValue] ?? 0) % pool.count
        cursor[effect.rawValue] = i + 1
        let player = pool[i]
        player.currentTime = 0
        player.play()
    }
}
