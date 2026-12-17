package com.tiberobo.blabber

import android.content.Context
import android.media.AudioAttributes
import android.media.SoundPool

/**
 * The pixel UI sound effects (the same mp3s as the iOS app), played with a
 * [SoundPool] so rapid taps overlap. Core cues the message and call sounds
 * through `AppEventFfi.SoundEffect`; the app plays them here.
 */
object SoundPlayer {
    enum class Effect(val file: String) {
        CLICK("click"), MESSAGE_SEND("message-send"), MESSAGE_RECEIVE("message-receive"),
        CALL_JOIN("call-join"), CALL_LEAVE("call-leave"), MUTE("mute"), UNMUTE("unmute");

        companion object {
            fun named(name: String) = entries.firstOrNull { it.file == name }
        }
    }

    @Volatile var enabled = true
    private var pool: SoundPool? = null
    private val ids = HashMap<Effect, Int>()

    fun init(context: Context) {
        val pool = SoundPool.Builder()
            .setMaxStreams(4)
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build()
            )
            .build()
        for (effect in Effect.entries) {
            runCatching {
                context.assets.openFd("sounds/${effect.file}.mp3").use { ids[effect] = pool.load(it, 1) }
            }
        }
        this.pool = pool
    }

    fun play(effect: Effect) {
        if (!enabled) return
        val id = ids[effect] ?: return
        pool?.play(id, 1f, 1f, 1, 0, 1f)
    }
}
