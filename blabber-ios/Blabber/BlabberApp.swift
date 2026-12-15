import SwiftUI

@main
struct BlabberApp: App {
    @StateObject private var service: BlabberService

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
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(service)
                .preferredColorScheme(.dark) // the pixel sprites only exist in dark colors
        }
    }
}
