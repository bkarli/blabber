package com.tiberobo.blabber.push

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import com.tiberobo.blabber.MainActivity
import com.tiberobo.blabber.Prefs
import com.tiberobo.blabber.R

/** Notification channels and the notifications the app posts. */
object Notifications {
    const val CHANNEL_MESSAGES = "messages"
    const val CHANNEL_CALL = "call"
    const val CHANNEL_UNREAD = "unread"
    const val CALL_ID = 1
    private const val UNREAD_ID = 2

    const val EXTRA_SPACE_ID = "space_id"
    const val EXTRA_ROOM_ID = "room_id"

    fun createChannels(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannels(
            listOf(
                NotificationChannel(CHANNEL_MESSAGES, "Messages", NotificationManager.IMPORTANCE_HIGH)
                    .apply { description = "New messages in your spaces (from push-enabled relays)" },
                NotificationChannel(CHANNEL_CALL, "Ongoing call", NotificationManager.IMPORTANCE_LOW)
                    .apply { description = "Shown while you are in a voice channel" },
                NotificationChannel(CHANNEL_UNREAD, "Background checks", NotificationManager.IMPORTANCE_DEFAULT)
                    .apply { description = "Unread rooms found by a background check" },
            )
        )
    }

    private fun roomTag(roomId: String) = "room:$roomId"

    /**
     * "New message in #room" for a push from a relay. The push only carries
     * ids; the names come from the last time the app was open.
     */
    fun showRoomActivity(context: Context, spaceId: String, roomId: String) {
        val room = Prefs.name(context, roomId)
        val space = Prefs.name(context, spaceId)
        val tap = Intent(context, MainActivity::class.java)
            .putExtra(EXTRA_SPACE_ID, spaceId)
            .putExtra(EXTRA_ROOM_ID, roomId)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        val pending = PendingIntent.getActivity(
            context, roomId.hashCode(), tap, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = NotificationCompat.Builder(context, CHANNEL_MESSAGES)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(space ?: "Blabber")
            .setContentText(if (room != null) "New message in #$room" else "New activity")
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setContentIntent(pending)
            .build()
        notify(context, roomTag(roomId), 0, notification)
    }

    fun cancelRoom(context: Context, roomId: String) =
        NotificationManagerCompat.from(context).cancel(roomTag(roomId), 0)

    /** A background check found unread rooms. */
    fun showUnread(context: Context, count: Int) {
        val pending = PendingIntent.getActivity(
            context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = NotificationCompat.Builder(context, CHANNEL_UNREAD)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Blabber")
            .setContentText(if (count == 1) "1 room has new messages" else "$count rooms have new messages")
            .setNumber(count)
            .setAutoCancel(true)
            .setContentIntent(pending)
            .build()
        notify(context, null, UNREAD_ID, notification)
    }

    fun clearUnread(context: Context) = NotificationManagerCompat.from(context).cancel(UNREAD_ID)

    private fun notify(context: Context, tag: String?, id: Int, notification: android.app.Notification) {
        val manager = NotificationManagerCompat.from(context)
        if (!manager.areNotificationsEnabled()) return
        try { manager.notify(tag, id, notification) } catch (_: SecurityException) { }
    }
}
