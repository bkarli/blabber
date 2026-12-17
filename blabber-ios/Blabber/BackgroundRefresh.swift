import BackgroundTasks
import Foundation
import Security
import UserNotifications

/// Background app refresh: iOS wakes the app now and then (when is up to the
/// system), it syncs for a few seconds and the icon badge shows the unread rooms.
enum BackgroundRefresh {
    /// Also listed under `BGTaskSchedulerPermittedIdentifiers` in Info.plist.
    static let taskId = "com.tiberobo.blabber.refresh"
    /// Seconds one run may sync; iOS gives a refresh task about 30 in total.
    static let syncSeconds: UInt32 = 15

    static func schedule() {
        let request = BGAppRefreshTaskRequest(identifier: taskId)
        request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
        do { try BGTaskScheduler.shared.submit(request) }
        catch { print("[refresh] could not schedule: \(error)") }
    }

    static func cancel() {
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: taskId)
    }

    /// Asks once for permission to show a badge. False if the user declined.
    /// iOS asks only once, so this asks for alerts too: push notifications
    /// need them, and asking for the badge alone would rule them out later.
    static func requestBadgePermission() async -> Bool {
        await PushNotifications.requestAuthorization()
    }

    /// Without permission iOS ignores this, so it is safe to call any time.
    static func setBadge(_ count: Int) {
        UNUserNotificationCenter.current().setBadgeCount(count) { _ in }
    }
}

/// The one identity allowed to log in without the user: its password in the
/// Keychain, readable after the first unlock since boot, never synced off the device.
enum BackgroundCredentials {
    private static let service = "com.tiberobo.blabber.background"

    static func save(name: String, password: String) throws {
        delete()
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: name,
            kSecValueData as String: Data(password.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let status = SecItemAdd(item as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(status),
                          userInfo: [NSLocalizedDescriptionKey: "Could not store the password (\(status))"])
        }
    }

    static func load() -> (name: String, password: String)? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true,
            kSecReturnData as String: true,
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let item = result as? [String: Any],
              let name = item[kSecAttrAccount as String] as? String,
              let data = item[kSecValueData as String] as? Data,
              let password = String(data: data, encoding: .utf8) else { return nil }
        return (name, password)
    }

    static func storedName() -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecMatchLimit as String: kSecMatchLimitOne,
            kSecReturnAttributes as String: true,
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let item = result as? [String: Any] else { return nil }
        return item[kSecAttrAccount as String] as? String
    }

    static func delete() {
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        SecItemDelete(query as CFDictionary)
    }
}
