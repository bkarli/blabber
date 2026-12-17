import Foundation
import AVFoundation

/// Native voice backend. Bridges `AVAudioEngine` capture and playback to the
/// cpal-free voice bridge in blabber-core (`pushVoiceFrames` / `renderVoiceFrames`).
/// Audio crosses the FFI as mono 32-bit float at the 48 kHz wire rate; the Rust
/// side owns the Opus codec, jitter buffers and the iroh mesh transport.
///
/// Used from the main thread only. Survives audio interruptions (a phone call,
/// Siri) and route/configuration changes (AirPods connecting) by rebuilding the
/// engine graph, and restores the app's normal `.ambient` session on `stop()`.
final class VoiceEngine {
    private let client: BlabberClient
    private let engine = AVAudioEngine()
    private var sourceNode: AVAudioSourceNode?
    private var running = false
    /// Whether this engine put the session into voice-chat mode (to undo on stop).
    private var sessionConfigured = false
    /// Set by `stop()`; a start still waiting for mic permission then does nothing.
    private var cancelled = false
    private var observers: [NSObjectProtocol] = []
    /// Loudspeaker (true) or earpiece like a phone call (false). Headphones
    /// and Bluetooth always win over both.
    private var speakerOn: Bool

    init(client: BlabberClient, speakerOn: Bool) {
        self.client = client
        self.speakerOn = speakerOn
    }

    /// Switches between loudspeaker and earpiece during a call.
    func setSpeaker(_ on: Bool) {
        speakerOn = on
        applyOutputRoute()
    }

    /// The codec/mesh wire format: mono f32, 48 kHz.
    private let wireFormat = AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 1, interleaved: false)!

    /// Requests mic permission, configures the session for VoIP, and starts
    /// capture + playback. `completion(true)` once audio is flowing.
    func start(completion: @escaping (Bool) -> Void) {
        AVAudioApplication.requestRecordPermission { [weak self] granted in
            DispatchQueue.main.async {
                guard let self, !self.cancelled else { completion(false); return }
                guard granted else {
                    print("[voice] microphone permission denied")
                    completion(false); return
                }
                do {
                    try self.configureSession()
                    try self.buildAndRun()
                    self.observe()
                    completion(true)
                } catch {
                    print("[voice] start failed: \(error)")
                    self.teardownGraph()
                    completion(false)
                }
            }
        }
    }

    func stop() {
        cancelled = true
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        teardownGraph()
        guard sessionConfigured else { return }
        sessionConfigured = false
        let session = AVAudioSession.sharedInstance()
        try? session.setActive(false, options: [.notifyOthersOnDeactivation])
        // Back to the category SoundPlayer uses outside calls; otherwise
        // .playAndRecord/.voiceChat stays in force for the UI sounds.
        try? session.setCategory(.ambient, options: [.mixWithOthers])
    }

    // MARK: - Session and graph

    private func configureSession() throws {
        let session = AVAudioSession.sharedInstance()
        // `.allowBluetooth` was renamed `.allowBluetoothHFP` in the iOS 26 SDK
        // (Xcode 26 / Swift 6.2); keep building on older Xcode too.
        #if compiler(>=6.2)
        let bluetooth: AVAudioSession.CategoryOptions = .allowBluetoothHFP
        #else
        let bluetooth: AVAudioSession.CategoryOptions = .allowBluetooth
        #endif
        // No `.defaultToSpeaker`: the earpiece is the base route, and
        // `applyOutputRoute` switches to the loudspeaker when it's on.
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [bluetooth])
        sessionConfigured = true
        try session.setActive(true)
        applyOutputRoute()
    }

    /// Loudspeaker or earpiece, unless headphones or Bluetooth are connected:
    /// then audio stays on them. Re-applied after every route change, since
    /// iOS drops the speaker override when the route changes.
    private func applyOutputRoute() {
        guard sessionConfigured else { return }
        let session = AVAudioSession.sharedInstance()
        let builtIn: Set<AVAudioSession.Port> = [.builtInReceiver, .builtInSpeaker]
        let external = session.currentRoute.outputs.contains { !builtIn.contains($0.portType) }
        do {
            try session.overrideOutputAudioPort(speakerOn && !external ? .speaker : .none)
        } catch {
            print("[voice] couldn't switch the output: \(error)")
        }
    }

    /// Wires mic → Rust and Rust → speaker for the current hardware format,
    /// then starts the engine. Safe to call again after `teardownGraph()`.
    private func buildAndRun() throws {
        let input = engine.inputNode
        // Hardware echo cancellation / noise suppression / auto gain, if available.
        try? input.setVoiceProcessingEnabled(true)

        // --- Playback: pull mixed peer audio from Rust on the render thread ---
        let source = AVAudioSourceNode(format: wireFormat) { [client] _, _, frameCount, ablPtr -> OSStatus in
            let abl = UnsafeMutableAudioBufferListPointer(ablPtr)
            let samples = client.renderVoiceFrames(count: UInt32(frameCount))
            let n = Int(frameCount)
            for buffer in abl {
                guard let data = buffer.mData else { continue }
                let ptr = data.assumingMemoryBound(to: Float.self)
                for i in 0..<n { ptr[i] = i < samples.count ? samples[i] : 0 }
            }
            return noErr
        }
        engine.attach(source)
        engine.connect(source, to: engine.mainMixerNode, format: wireFormat)
        sourceNode = source

        // --- Capture: convert mic input to the wire format and push to Rust ---
        let inFormat = input.inputFormat(forBus: 0)
        guard inFormat.sampleRate > 0, inFormat.channelCount > 0,
              let converter = AVAudioConverter(from: inFormat, to: wireFormat) else {
            throw NSError(domain: "voice", code: 1,
                          userInfo: [NSLocalizedDescriptionKey: "no converter \(inFormat) -> \(wireFormat)"])
        }
        let ratio = wireFormat.sampleRate / inFormat.sampleRate
        // Capture only what the tap needs: capturing `self` here would keep this
        // engine (and the mic) alive after it was replaced.
        let outFormat = wireFormat
        input.installTap(onBus: 0, bufferSize: 960, format: inFormat) { [client] buffer, _ in
            let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 16
            guard let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: capacity) else { return }
            var consumed = false
            var err: NSError?
            converter.convert(to: out, error: &err) { _, status in
                if consumed { status.pointee = .noDataNow; return nil }
                consumed = true
                status.pointee = .haveData
                return buffer
            }
            guard err == nil, out.frameLength > 0, let ch = out.floatChannelData else { return }
            let samples = Array(UnsafeBufferPointer(start: ch[0], count: Int(out.frameLength)))
            client.pushVoiceFrames(samples: samples)
        }

        engine.prepare()
        try engine.start()
        running = true
    }

    private func teardownGraph() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        if let s = sourceNode { engine.detach(s); sourceNode = nil }
        running = false
    }

    /// Rebuilds the graph for the current hardware (new route, new formats).
    private func restart(reactivateSession: Bool) {
        guard !cancelled else { return }
        teardownGraph()
        do {
            if reactivateSession { try configureSession() }
            try buildAndRun()
        } catch {
            print("[voice] restart failed: \(error)")
        }
    }

    // MARK: - Interruptions and configuration changes

    private func observe() {
        let center = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()

        // A phone call / Siri / alarm stops the engine; start again when it ends.
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification,
                                            object: session, queue: .main) { [weak self] note in
            guard let self,
                  let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: raw) else { return }
            switch type {
            case .began: self.teardownGraph()
            case .ended: self.restart(reactivateSession: true)
            @unknown default: break
            }
        })

        // Route or format changes (AirPods, a wired headset, Bluetooth HFP)
        // stop the engine and invalidate the tap's input format.
        observers.append(center.addObserver(forName: .AVAudioEngineConfigurationChange,
                                            object: engine, queue: .main) { [weak self] _ in
            self?.restart(reactivateSession: false)
        })

        // Headphones in or out: keep the chosen speaker/earpiece mode. Our own
        // override also posts this (reason .override); ignore that one.
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification,
                                            object: session, queue: .main) { [weak self] note in
            let raw = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt
            guard let self, raw.flatMap(AVAudioSession.RouteChangeReason.init) != .override else { return }
            self.applyOutputRoute()
        })

        // The media server crashed: every audio object must be set up again.
        observers.append(center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification,
                                            object: session, queue: .main) { [weak self] _ in
            self?.restart(reactivateSession: true)
        })
    }
}
