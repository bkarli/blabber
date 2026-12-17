package com.tiberobo.blabber.ui

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.tiberobo.blabber.BlabberService
import com.tiberobo.blabber.Prefs
import com.tiberobo.blabber.SoundPlayer
import com.tiberobo.blabber.blabberMessage
import kotlinx.coroutines.launch

/** Identity settings drawer, opened from the profile bar's gear. */
@Composable
fun SettingsDrawer(service: BlabberService, visible: Boolean, close: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var soundEffects by remember { mutableStateOf(Prefs.soundEffects(context)) }
    var endpointId by remember { mutableStateOf<String?>(null) }
    var confirmDelete by remember { mutableStateOf(false) }
    var askPassword by remember { mutableStateOf(false) }
    var pushError by remember { mutableStateOf<String?>(null) }
    var enablingPush by remember { mutableStateOf(false) }

    LaunchedEffect(visible) { if (visible && endpointId == null) endpointId = service.myEndpointId() ?: "Unavailable" }

    fun turnOnPush() {
        enablingPush = true
        scope.launch {
            try { service.enablePush() } catch (e: Exception) { pushError = e.blabberMessage }
            enablingPush = false
        }
    }
    val notificationPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) turnOnPush() else pushError = "Allow notifications for Blabber in the Android settings first"
    }

    fun togglePush() {
        pushError = null
        if (service.pushEnabled) { service.disablePush(); return }
        val needsPermission = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        if (needsPermission) notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS) else turnOnPush()
    }

    PxDrawer(visible, close, header = {
        Text("Identity settings", style = Theme.font(18f, bold = true, color = Theme.title), maxLines = 1)
    }) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Section("Sound Effects", Theme.titleSound) {
                Toggle("Play UI sounds", soundEffects) {
                    soundEffects = !soundEffects
                    Prefs.setSoundEffects(context, soundEffects)
                    SoundPlayer.enabled = soundEffects
                }
            }
            PxLine()
            Section("Background", Theme.titleAudio) {
                Toggle("Check for new messages", service.backgroundChecksEnabled) {
                    if (service.backgroundChecksEnabled) service.disableBackgroundChecks() else askPassword = true
                }
                HintText("Now and then Android lets Blabber sync in the background and tells you which rooms have new messages. Your password is kept encrypted on this device while this is on.")
            }
            PxLine()
            Section("Notifications", Theme.titleAudio) {
                Toggle(if (enablingPush) "Turning on..." else "Notify me of new messages", service.pushEnabled, ::togglePush)
                ErrorText(pushError)
                HintText(
                    if (service.pushAvailable) "Spaces with a push-enabled relay tell this device when a message arrives. The relay can't read it: the notification only says which room has activity."
                    else "This build has no Firebase configuration, so push notifications are unavailable."
                )
            }
            PxLine()
            Section("Identity", Theme.titleIdentity) {
                InfoRow("Display name", service.displayName)
                InfoRow("Endpoint ID", endpointId ?: "Loading...", mono = true)
            }
            PxLine()
            Section("Danger Zone", Theme.destructive) {
                PxButton("Log Out", { service.launch { service.logout() } }, color = Theme.destructive)
                PxButton({ confirmDelete = true }) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        PxIcon("trash-2", color = Theme.destructive)
                        Text("Delete Identity", color = Theme.destructive)
                    }
                }
            }
        }
    }

    if (askPassword) BackgroundPasswordDialog(service) { askPassword = false }
    if (confirmDelete) DeleteIdentityDialog(service) { confirmDelete = false }
}

@Composable
private fun Section(title: String, color: Color, content: @Composable () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        SectionTitle(title, color)
        content()
    }
}

@Composable
private fun Toggle(label: String, on: Boolean, toggle: () -> Unit) {
    Row(Modifier.fillMaxWidth().plainClickable {
        SoundPlayer.play(SoundPlayer.Effect.CLICK); toggle()
    }, verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f)) { PxLabel(label) }
        Box(Modifier.size(52.dp).pxFrame("text"), contentAlignment = Alignment.Center) {
            PxIcon(if (on) "check" else "square", scale = 2f / 3f)
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String, mono: Boolean = false) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, style = Theme.font(14f, color = Theme.mutedFg))
        Text(value, style = Theme.font(if (mono) 13f else 16f).let { if (mono) it.copy(fontFamily = FontFamily.Monospace) else it })
    }
}

@Composable
private fun BackgroundPasswordDialog(service: BlabberService, close: () -> Unit) {
    var password by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    fun submit() {
        if (busy || password.isEmpty()) return
        busy = true; error = null
        scope.launch {
            try { service.enableBackgroundChecks(password); close() } catch (e: Exception) { error = e.blabberMessage }
            password = ""; busy = false
        }
    }
    PxDialog("Check in the background", close) {
        PxLabel("Password for \"${service.displayName}\"")
        PxTextField(password, { password = it }, secure = true, imeAction = ImeAction.Go, onSubmit = ::submit)
        ErrorText(error)
        PxButton(if (busy) "Checking..." else "Turn on", ::submit, enabled = !busy && password.isNotEmpty())
    }
}

@Composable
private fun DeleteIdentityDialog(service: BlabberService, close: () -> Unit) {
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    PxDialog("Delete this identity?", close) {
        Text(
            "This will permanently delete \"${service.displayName}\" from this device. This action cannot be undone, and you will lose access to this identity's spaces unless you have another way to rejoin them.",
            style = Theme.font(15f, color = Theme.mutedFg),
        )
        ErrorText(error)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PxButton("Cancel", close, Modifier.weight(1f), enabled = !busy)
            PxButton(
                if (busy) "Deleting..." else "Delete",
                {
                    busy = true
                    scope.launch {
                        try { service.deleteIdentity() } catch (e: Exception) { error = e.blabberMessage }
                        busy = false
                    }
                },
                Modifier.weight(1f), enabled = !busy, color = Theme.destructive,
            )
        }
    }
}
