import SwiftUI

/// Switches between the login screen and the main app shell based on session state.
struct RootView: View {
    @EnvironmentObject var service: BlabberService

    var body: some View {
        Group {
            switch service.session {
            case .loggedIn:
                MainShellView()
            default:
                LoginView()
            }
        }
        .task {
            // UI-test hooks only: log in (or create) the mockup's "Alice" identity.
            let env = ProcessInfo.processInfo.environment
            let screen = env["BLABBER_UITEST_SCREEN"] ?? ""
            if env["BLABBER_UITEST"] == "1" || env["BLABBER_UITEST_VOICE"] == "1"
                || ["home", "settings", "chat", "members", "call", "pill"].contains(screen) {
                await service.debugBootstrap()
            }
        }
    }
}
