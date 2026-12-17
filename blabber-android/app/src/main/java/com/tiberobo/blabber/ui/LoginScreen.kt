package com.tiberobo.blabber.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.tiberobo.blabber.BlabberService

/** Login / create identity (mockup pages 1 and 2), as `LoginView.vue`. */
@Composable
fun LoginScreen(service: BlabberService) {
    var createTab by rememberSaveable { mutableStateOf(false) }
    var selected by rememberSaveable { mutableStateOf("") }
    var loginPassword by remember { mutableStateOf("") }
    var newName by rememberSaveable { mutableStateOf("") }
    var newPassword by remember { mutableStateOf("") }
    var confirm by remember { mutableStateOf("") }
    var localError by remember { mutableStateOf<String?>(null) }
    val busy = service.session == BlabberService.Session.Busy

    LaunchedEffect(Unit) {
        service.loadIdentities()
        if (selected.isEmpty()) service.identities.firstOrNull()?.let { selected = it }
    }
    LaunchedEffect(createTab) { localError = null; service.errorMessage = null }

    fun submitLogin() {
        localError = null
        if (selected.isEmpty() || loginPassword.isEmpty()) {
            localError = "Select an identity and enter your password."; return
        }
        service.launch { service.login(selected, loginPassword) }
    }

    fun submitCreate() {
        localError = null
        val name = newName.trim()
        when {
            name.isEmpty() || newPassword.isEmpty() -> localError = "Display name and password are required."
            newPassword != confirm -> localError = "Passwords do not match."
            else -> service.launch { service.createIdentity(name, newPassword) }
        }
    }

    Box(
        Modifier.fillMaxSize().background(Theme.chat).systemBarsPadding().imePadding()
            .verticalScroll(rememberScrollState()),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            Modifier.padding(horizontal = 12.dp, vertical = 24.dp).widthIn(max = 420.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(21.dp),
        ) {
            PixelSprite.logo()?.let {
                Image(it, contentDescription = "Blabber", modifier = Modifier.size(160.dp), filterQuality = FilterQuality.None)
            }
            Column(
                Modifier.fillMaxWidth().pxFrame("panel").padding(start = 18.dp, end = 18.dp, top = 24.dp, bottom = 23.dp),
            ) {
                Text("Welcome to Blabber", style = Theme.font(20f, bold = true, color = Theme.title))
                Spacer(Modifier.height(11.dp))
                Text("Create a new identity or log in to an existing one.", style = Theme.font(15f, color = Theme.mutedFg))
                Spacer(Modifier.height(22.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PxButton("Login", { createTab = false }, Modifier.weight(1f), frame = "tab", selected = !createTab)
                    PxButton("Create Identity", { createTab = true }, Modifier.weight(1f), frame = "tab", selected = createTab)
                }
                Spacer(Modifier.height(20.dp))
                if (!createTab) {
                    if (service.identities.isEmpty()) {
                        Text("No identities found on this device yet. Create one instead.", style = Theme.font(15f, color = Theme.mutedFg))
                    } else {
                        Field("Identity") { IdentityPicker(service.identities, selected) { selected = it } }
                        Spacer(Modifier.height(17.dp))
                        Field("Password") {
                            PxTextField(loginPassword, { loginPassword = it }, secure = true, imeAction = ImeAction.Go, onSubmit = ::submitLogin)
                        }
                        Spacer(Modifier.height(22.dp))
                        PxButton(if (busy) "Logging in..." else "Login", ::submitLogin, enabled = !busy)
                    }
                } else {
                    Field("Identity") { PxTextField(newName, { newName = it }, imeAction = ImeAction.Next) }
                    Spacer(Modifier.height(17.dp))
                    Field("Password") { PxTextField(newPassword, { newPassword = it }, secure = true, imeAction = ImeAction.Next) }
                    Spacer(Modifier.height(17.dp))
                    Field("Confirm password") {
                        PxTextField(confirm, { confirm = it }, secure = true, imeAction = ImeAction.Go, onSubmit = ::submitCreate)
                    }
                    Spacer(Modifier.height(22.dp))
                    PxButton(if (busy) "Creating..." else "Create Identity", ::submitCreate, enabled = !busy)
                }
                (localError ?: service.errorMessage)?.let {
                    Spacer(Modifier.height(12.dp))
                    ErrorText(it)
                }
            }
        }
    }
}

@Composable
private fun Field(label: String, content: @Composable () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        PxLabel(label)
        content()
    }
}

@Composable
private fun IdentityPicker(identities: List<String>, selected: String, onSelect: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        Row(
            Modifier.fillMaxWidth().plainClickable { open = true }.pxFrame("select"),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                selected.ifEmpty { "Select an identity" },
                style = Theme.font(16f, color = if (selected.isEmpty()) Theme.mutedFg else Theme.foreground),
                modifier = Modifier.weight(1f),
                maxLines = 1,
            )
            PxIcon("chevron-down", scale = 2f / 3f, color = Theme.mutedFg.copy(alpha = 0.7f))
        }
        DropdownMenu(open, { open = false }, Modifier.background(Theme.background)) {
            identities.forEach { name ->
                DropdownMenuItem(
                    text = { Text(name, style = Theme.font(16f)) },
                    onClick = { onSelect(name); open = false },
                )
            }
        }
    }
}
