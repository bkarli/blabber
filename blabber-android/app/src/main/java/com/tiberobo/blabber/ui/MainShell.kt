package com.tiberobo.blabber.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.tiberobo.blabber.BlabberService
import com.tiberobo.blabber.RouteRoom

/** Switches between login and the logged-in shell. */
@Composable
fun RootScreen(service: BlabberService) {
    Box(Modifier.fillMaxSize().background(Theme.chat)) {
        if (service.session is BlabberService.Session.LoggedIn) MainShell(service) else LoginScreen(service)
    }
}

/**
 * The logged-in experience: home (spaces + rooms) → chat, with the voice call
 * fullscreen or as a floating pill above everything.
 */
@Composable
fun MainShell(service: BlabberService) {
    var route by remember { mutableStateOf<RouteRoom?>(null) }
    val activeRoomBySpace = remember { mutableStateMapOf<String, String>() }

    // a tapped notification: show that room on top of home
    LaunchedEffect(service.pendingRoute) {
        val pending = service.pendingRoute ?: return@LaunchedEffect
        service.pendingRoute = null
        activeRoomBySpace[pending.spaceId] = pending.roomId
        route = pending
    }

    Box(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxSize().systemBarsPadding().imePadding()) {
            AnimatedContent(
                route,
                transitionSpec = {
                    if (targetState != null) slideInHorizontally { it } togetherWith fadeOut()
                    else fadeIn() togetherWith slideOutHorizontally { it }
                },
                label = "route",
            ) { current ->
                if (current == null) {
                    HomeScreen(service, activeRoomBySpace) { spaceId, room ->
                        activeRoomBySpace[spaceId] = room.id
                        route = RouteRoom(spaceId, room.id, room.name)
                    }
                } else {
                    ChatScreen(service, current.spaceId, current.roomId, current.name) { route = null }
                }
            }
        }

        val call = service.call
        AnimatedVisibility(call != null && !service.callMinimized, enter = fadeIn(), exit = fadeOut()) {
            service.call?.let { CallFullscreen(service, it) }
        }
        if (call != null && service.callMinimized) CallPill(service, call)
    }
}
