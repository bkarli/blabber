import Foundation
import AVFoundation

/// Native voice backend. Bridges `AVAudioEngine` capture and playback to the
/// cpal-free voice bridge in blabber-core (`pushVoiceFrames` / `renderVoiceFrames`).
/// Audio crosses the FFI as mono 32-bit float at the 48 kHz wire rate; the Rust
/// side owns the Opus codec, jitter buffers and the iroh mesh transport.
final class VoiceEngine {
    private let client: BlabberClient
    private let engine = AVAudioEngine()
    private var sourceNode: AVAudioSourceNode?
    private var started = false

    /// The codec/mesh wire format: mono f32, 48 kHz.
    private let wireFormat = AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 1, interleaved: false)!

    init(client: BlabberClient) { self.client = client }

    /// Requests mic permission, configures the session for VoIP, and starts
    /// capture + playback. `completion(true)` once audio is flowing.
    func start(completion: @escaping (Bool) -> Void) {
        AVAudioApplication.requestRecordPermission { [weak self] granted in
            DispatchQueue.main.async {
                guard let self else { completion(false); return }
                guard granted else {
                    print("[voice] microphone permission denied")
                    completion(false); return
                }
                do { try self.configureAndRun(); completion(true) }
                catch { print("[voice] start failed: \(error)"); completion(false) }
            }
        }
    }

    private func configureAndRun() throws {
        let session = AVAudioSession.sharedInstance()
        // `.allowBluetooth` was renamed `.allowBluetoothHFP` in the iOS 26 SDK
        // (Xcode 26 / Swift 6.2); keep building on older Xcode too.
        #if compiler(>=6.2)
        let bluetooth: AVAudioSession.CategoryOptions = .allowBluetoothHFP
        #else
        let bluetooth: AVAudioSession.CategoryOptions = .allowBluetooth
        #endif
        try session.setCategory(.playAndRecord, mode: .voiceChat,
                                options: [bluetooth, .defaultToSpeaker])
        try session.setActive(true)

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
        guard let converter = AVAudioConverter(from: inFormat, to: wireFormat) else {
            throw NSError(domain: "voice", code: 1,
                          userInfo: [NSLocalizedDescriptionKey: "no converter \(inFormat) -> \(wireFormat)"])
        }
        let ratio = wireFormat.sampleRate / inFormat.sampleRate
        input.installTap(onBus: 0, bufferSize: 960, format: inFormat) { [client] buffer, _ in
            let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 16
            guard let out = AVAudioPCMBuffer(pcmFormat: self.wireFormat, frameCapacity: capacity) else { return }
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
        started = true
    }

    func stop() {
        guard started else { return }
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        if let s = sourceNode { engine.detach(s); sourceNode = nil }
        try? AVAudioSession.sharedInstance().setActive(false, options: [.notifyOthersOnDeactivation])
        started = false
    }
}
