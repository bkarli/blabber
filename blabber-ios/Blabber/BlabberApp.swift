import SwiftUI

@main
struct BlabberApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var service: BlabberService
    @Environment(\.scenePhase) private var scenePhase

    init() {
        // Construct first (handling the throw), then hand the value to StateObject,
        // whose `wrappedValue:` is a non-throwing autoclosure.
        let service: BlabberService
        do {
            service = try BlabberService()
        } catch {
            fatalError("Failed to start BlabberService: \(error)")
        }
        _service = StateObject(wrappedValue: service)
        PushNotifications.shared.service = service
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(service)
                .preferredColorScheme(.dark) // the pixel sprites only exist in dark colors
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background && service.backgroundChecksEnabled { BackgroundRefresh.schedule() }
            // connections died while suspended, and nothing re-dials them by itself
            if phase == .active { service.resync() }
        }
        .backgroundTask(.appRefresh(BackgroundRefresh.taskId)) { [service] in
            await service.backgroundRefresh()
        }
    }
}
