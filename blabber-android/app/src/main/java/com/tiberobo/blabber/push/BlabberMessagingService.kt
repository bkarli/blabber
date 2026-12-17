package com.tiberobo.blabber.push

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import com.tiberobo.blabber.BlabberApplication
import com.tiberobo.blabber.Prefs

/**
 * Receives the relays' FCM data messages. A relay can't read messages: a push
 * only says "activity in room R of space S" (`data = {space_id, room_id}`),
 * and this turns it into a notification with the room's name.
 */
class BlabberMessagingService : FirebaseMessagingService() {
    override fun onMessageReceived(message: RemoteMessage) {
        val spaceId = message.data["space_id"] ?: return
        val roomId = message.data["room_id"] ?: return
        val service = BlabberApplication.instance.service
        // no notification for the room the user is reading
        if (service.isForeground && service.activeRoomId == roomId) return
        // the room may belong to a space this device left meanwhile
        if (Prefs.name(this, spaceId) == null) return
        Notifications.showRoomActivity(this, spaceId, roomId)
    }

    override fun onNewToken(token: String) {
        val service = BlabberApplication.instance.service
        android.os.Handler(mainLooper).post { service.pushTokenArrived(token) }
    }
}
