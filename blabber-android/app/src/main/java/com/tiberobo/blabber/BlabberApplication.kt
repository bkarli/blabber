package com.tiberobo.blabber

import android.app.Application
import com.tiberobo.blabber.push.Notifications

class BlabberApplication : Application() {
    /** The one session for the whole process: UI, push and background work share it. */
    lateinit var service: BlabberService
        private set

    override fun onCreate() {
        super.onCreate()
        instance = this
        SoundPlayer.init(this)
        SoundPlayer.enabled = Prefs.soundEffects(this)
        Notifications.createChannels(this)
        service = BlabberService(this)
    }

    companion object {
        lateinit var instance: BlabberApplication
            private set
    }
}
