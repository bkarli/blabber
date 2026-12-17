package com.tiberobo.blabber

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import com.tiberobo.blabber.push.Notifications
import com.tiberobo.blabber.ui.RootScreen
import com.tiberobo.blabber.ui.Theme
import androidx.compose.ui.graphics.toArgb

class MainActivity : ComponentActivity() {
    private val service get() = (application as BlabberApplication).service

    override fun onCreate(savedInstanceState: Bundle?) {
        // always dark: the pixel sprites only exist in their dark colors
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Theme.chat.toArgb()),
            navigationBarStyle = SystemBarStyle.dark(Theme.chat.toArgb()),
        )
        super.onCreate(savedInstanceState)
        handleNotificationTap(intent)
        setContent { RootScreen(service) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleNotificationTap(intent)
    }

    /** A tapped push notification: open its room (after login, if needed). */
    private fun handleNotificationTap(intent: Intent?) {
        val spaceId = intent?.getStringExtra(Notifications.EXTRA_SPACE_ID) ?: return
        val roomId = intent.getStringExtra(Notifications.EXTRA_ROOM_ID) ?: return
        intent.removeExtra(Notifications.EXTRA_SPACE_ID)
        service.openFromNotification(spaceId, roomId)
    }
}
