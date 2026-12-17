import UIKit
import UserNotifications

/// Remote notifications from the space relays (blabber-root built with push).
///
/// A relay can't read messages: a push only says "activity in room R of space
/// S" (`userInfo["blabber"] = {space_id, room_id}`) with a generic text. The
/// app registers its APNs token with the relays through `BlabberClient`
/// (`setPushToken`), which proves membership with each space's push key.
final class PushNotifications: NSObject, UNUserNotificationCenterDelegate {
    static let shared = PushNotifications()

    /// Set by `BlabberApp` once the service exists.
    @MainActor weak var service: BlabberService?

    /// Asks once for alerts, sounds and badges (the badge is also used by
    /// background checks). False if the user declined.
    static func requestAuthorization() async -> Bool {
        (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])) ?? false
    }

    static func isAuthorized() async -> Bool {
        let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
        return status == .authorized || status == .provisional || status == .ephemeral
    }

    /// The (space, room) a push is about, if it came from a relay.
    static func target(of userInfo: [AnyHashable: Any]) -> (spaceId: String, roomId: String)? {
        guard let ids = userInfo["blabber"] as? [String: Any],
              let spaceId = ids["space_id"] as? String,
              let roomId = ids["room_id"] as? String else { return nil }
        return (spaceId, roomId)
    }

    // MARK: UNUserNotificationCenterDelegate

    /// In the foreground: no banner for the room the user is reading.
    func userNotificationCenter(_ center: UNUserNotificationCenter,
                                willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        let target = Self.target(of: notification.request.content.userInfo)
        let reading = await MainActor.run { service?.activeRoomId }
        if let target, target.roomId == reading { return [] }
        return [.banner, .list, .sound]
    }

    /// Tapped: open that room (after login, if needed).
    func userNotificationCenter(_ center: UNUserNotificationCenter,
                                didReceive response: UNNotificationResponse) async {
        guard let target = Self.target(of: response.notification.request.content.userInfo) else { return }
        await MainActor.run { service?.openFromNotification(spaceId: target.spaceId, roomId: target.roomId) }
    }
}

/// Receives the APNs token, which only the app delegate gets.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        // before launch finishes, so a tap that launched the app is delivered
        UNUserNotificationCenter.current().delegate = PushNotifications.shared
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        let hex = deviceToken.map { String(format: "%02x", $0) }.joined()
        Task { @MainActor in PushNotifications.shared.service?.pushTokenArrived(hex) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        print("[push] APNs registration failed: \(error)")
    }
}
