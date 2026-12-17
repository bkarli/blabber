package com.tiberobo.blabber.voice

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import android.os.Process
import android.util.Log
import uniffi.blabber_ffi.BlabberClient

/**
 * Native voice backend, the Android counterpart of the iOS `VoiceEngine`.
 * Bridges [AudioRecord] capture and [AudioTrack] playback to the cpal-free
 * voice bridge in blabber-core (`pushVoiceFrames` / `renderVoiceFrames`).
 * Audio crosses the FFI as mono 32-bit float at the 48 kHz wire rate; Rust
 * owns the Opus codec, jitter buffers and the iroh mesh.
 *
 * Capture runs with the platform's echo canceller and noise suppressor
 * (`VOICE_COMMUNICATION` source); each direction has its own audio thread.
 */
class VoiceEngine(private val context: Context, private val client: BlabberClient) {
    private val audio = context.getSystemService(AudioManager::class.java)
    @Volatile private var running = false
    private var record: AudioRecord? = null
    private var track: AudioTrack? = null
    private var captureThread: Thread? = null
    private var playbackThread: Thread? = null
    private var effects = listOf<android.media.audiofx.AudioEffect>()
    private var previousMode = AudioManager.MODE_NORMAL

    fun start() {
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            Log.w(TAG, "no microphone permission; the call is listen-only")
        }
        previousMode = audio.mode
        audio.mode = AudioManager.MODE_IN_COMMUNICATION
        routeToSpeakerUnlessHeadset()
        running = true
        startPlayback()
        startCapture()
    }

    fun stop() {
        running = false
        captureThread?.join(500); captureThread = null
        playbackThread?.join(500); playbackThread = null
        effects.forEach { runCatching { it.release() } }; effects = emptyList()
        record?.let { runCatching { it.stop() }; it.release() }; record = null
        track?.let { runCatching { it.stop() }; it.release() }; track = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) audio.clearCommunicationDevice()
        @Suppress("DEPRECATION")
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) audio.isSpeakerphoneOn = false
        audio.mode = previousMode
    }

    /** Like the iOS app's `.defaultToSpeaker`: loudspeaker, unless a headset is connected. */
    private fun routeToSpeakerUnlessHeadset() {
        val headsets = setOf(
            AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
            AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_BLE_HEADSET,
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = audio.availableCommunicationDevices
            val device = devices.firstOrNull { it.type in headsets }
                ?: devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
            device?.let { audio.setCommunicationDevice(it) }
        } else {
            val outputs = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
            @Suppress("DEPRECATION")
            audio.isSpeakerphoneOn = outputs.none { it.type in headsets }
        }
    }

    @SuppressLint("MissingPermission") // checked in start(); without it read() just fails
    private fun startCapture() {
        val minBytes = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_FLOAT)
        if (minBytes <= 0) { Log.w(TAG, "capture format unsupported"); return }
        val rec = runCatching {
            AudioRecord(
                MediaRecorder.AudioSource.VOICE_COMMUNICATION, RATE,
                AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_FLOAT, maxOf(minBytes, FRAME * 4 * 4),
            )
        }.getOrNull()
        if (rec == null || rec.state != AudioRecord.STATE_INITIALIZED) {
            Log.w(TAG, "microphone unavailable"); rec?.release(); return
        }
        record = rec
        effects = listOfNotNull(
            if (AcousticEchoCanceler.isAvailable()) AcousticEchoCanceler.create(rec.audioSessionId) else null,
            if (NoiseSuppressor.isAvailable()) NoiseSuppressor.create(rec.audioSessionId) else null,
        ).onEach { it.enabled = true }
        rec.startRecording()
        captureThread = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            val buffer = FloatArray(FRAME)
            while (running) {
                val n = rec.read(buffer, 0, FRAME, AudioRecord.READ_BLOCKING)
                if (n <= 0) continue
                // encodes whole 20 ms frames and broadcasts them; a no-op when muted
                client.pushVoiceFrames(buffer.asList().subList(0, n))
            }
        }, "blabber-capture").apply { start() }
    }

    private fun startPlayback() {
        val minBytes = AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_FLOAT)
        val t = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setSampleRate(RATE)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                    .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                    .build()
            )
            .setBufferSizeInBytes(maxOf(minBytes, CHUNK * 4 * 4))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .build()
        track = t
        t.play()
        playbackThread = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            while (running) {
                // mixed peer audio (silence when nobody talks); write() blocks
                // until the track has room, which paces this loop
                val samples = client.renderVoiceFrames(CHUNK.toUInt()).toFloatArray()
                t.write(samples, 0, samples.size, AudioTrack.WRITE_BLOCKING)
            }
        }, "blabber-playback").apply { start() }
    }

    companion object {
        private const val TAG = "BlabberVoice"
        /** The codec/mesh wire rate. */
        const val RATE = 48_000
        /** One 20 ms Opus frame. */
        const val FRAME = 960
        /** 10 ms of playback per pull. */
        const val CHUNK = 480
    }
}
