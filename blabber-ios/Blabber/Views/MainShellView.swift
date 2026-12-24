import SwiftUI
import UIKit

/// Navigation route for a text room.
struct RouteRoom: Hashable { let spaceId: String; let roomId: String; let name: String }

/// Root of the logged-in experience: home (spaces + rooms) → chat, with the
/// voice call shown fullscreen or as a floating pill above everything.
struct MainShellView: View {
    @EnvironmentObject var service: BlabberService

    @State private var path = NavigationPath()
    @State private var activeRoomBySpace: [String: String] = [:]
    @State private var showRemovedNotice = false

    var body: some View {
        ZStack {
            NavigationStack(path: $path) {
                HomeView(path: $path, activeRoomBySpace: $activeRoomBySpace)
                    .navigationDestination(for: RouteRoom.self) { route in
                        ChatView(spaceId: route.spaceId, roomId: route.roomId, roomName: route.name)
                    }
            }

            if let call = service.call {
                if service.callMinimized {
                    CallPillView(call: call)
                } else {
                    CallFullscreenView(call: call)
                }
            }
        }
        .animation(.easeOut(duration: 0.2), value: service.call?.roomId)
        .animation(.easeOut(duration: 0.2), value: service.callMinimized)
        .task { await debugDeepLink() }
        .onChange(of: service.removedRoom) { _, removed in
            guard let removed else { return }
            if activeRoomBySpace[removed.spaceId] == removed.roomId { activeRoomBySpace[removed.spaceId] = nil }
            guard removed.open else { return }
            path = NavigationPath()
            showRemovedNotice = removed.notice
        }
        .pxDialog(isPresented: $showRemovedNotice, title: "Private room removed") {
            Text("This private room was removed by the admin.")
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
        }
        // a tapped notification: show that room on top of home
        .onChange(of: service.pendingRoute, initial: true) { _, route in
            guard let route else { return }
            service.pendingRoute = nil
            activeRoomBySpace[route.spaceId] = route.roomId
            path = NavigationPath()
            path.append(route)
        }
    }

    /// UI-test deep links (`BLABBER_UITEST_SCREEN=home|settings|chat|members|call|pill`, or the
    /// older `BLABBER_UITEST=1` / `BLABBER_UITEST_VOICE=1`); never used normally.
    private func debugDeepLink() async {
        let env = ProcessInfo.processInfo.environment
        var screen = env["BLABBER_UITEST_SCREEN"] ?? ""
        if env["BLABBER_UITEST"] == "1" { screen = "chat" }
        if env["BLABBER_UITEST_VOICE"] == "1" { screen = "call" }
        guard ["home", "settings", "chat", "members", "call", "pill"].contains(screen) else { return }

        for _ in 0..<40 where service.spaces.isEmpty
            || service.rooms(service.spaces.first?.id ?? "").isEmpty
            || service.channels(service.spaces.first?.id ?? "").isEmpty {
            try? await Task.sleep(nanoseconds: 250_000_000)
        }
        guard let space = service.spaces.first else { return }
        if screen == "home" || screen == "settings", let room = service.rooms(space.id).first {
            activeRoomBySpace[space.id] = room.id
        } else if screen == "call" || screen == "pill", let ch = service.channels(space.id).first {
            try? await Task.sleep(nanoseconds: 400_000_000)
            await service.joinChannel(spaceId: space.id, roomId: ch.id)
            if screen == "pill" { service.callMinimized = true }
        } else if let room = service.rooms(space.id).first {
            activeRoomBySpace[space.id] = room.id
            path.append(RouteRoom(spaceId: space.id, roomId: room.id, name: room.name))
        }
    }
}

/// Keeps the edge-swipe "back" gesture working while the navigation bar is
/// hidden (the screens draw their own pixel headers).
extension UINavigationController: @retroactive UIGestureRecognizerDelegate {
    override open func viewDidLoad() {
        super.viewDidLoad()
        interactivePopGestureRecognizer?.delegate = self
    }

    public func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        viewControllers.count > 1
    }
}
