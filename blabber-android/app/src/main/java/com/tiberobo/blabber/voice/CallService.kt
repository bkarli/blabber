package com.tiberobo.blabber.voice

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import com.tiberobo.blabber.BlabberApplication
import com.tiberobo.blabber.MainActivity
import com.tiberobo.blabber.R
import com.tiberobo.blabber.push.Notifications

/**
 * Foreground service for the duration of a voice call: Android only lets an
 * app use the microphone in the background while one runs, and it keeps the
 * process alive. Shows an ongoing "In a call" notification with Hang up.
 * The audio itself lives in [VoiceEngine], owned by the service store.
 */
class CallService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val channel = intent?.getStringExtra(EXTRA_CHANNEL) ?: "Voice"
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0
        runCatching { ServiceCompat.startForeground(this, Notifications.CALL_ID, notification(channel), type) }
            .onFailure { stopSelf() } // e.g. no microphone permission on Android 14+
        return START_NOT_STICKY
    }

    private fun notification(channel: String): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val hangUp = PendingIntent.getBroadcast(
            this, 1, Intent(this, HangUpReceiver::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, Notifications.CHANNEL_CALL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("In a call")
            .setContentText(channel)
            .setOngoing(true)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setContentIntent(open)
            .addAction(0, "Hang up", hangUp)
            .build()
    }

    /** The notification's Hang up action. */
    class HangUpReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val service = BlabberApplication.instance.service
            service.launch { service.leaveChannel() }
        }
    }

    companion object {
        private const val EXTRA_CHANNEL = "channel"

        fun start(context: Context, channel: String) {
            val intent = Intent(context, CallService::class.java).putExtra(EXTRA_CHANNEL, channel)
            runCatching { context.startForegroundService(intent) }
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, CallService::class.java))
        }
    }
}
