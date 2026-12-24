import SwiftUI

/// Identity settings drawer (`IdentitySettingsDrawer.vue`), opened from the
/// profile bar's gear. Audio device selection is left to iOS (system routes).
struct SettingsDrawer: View {
    @EnvironmentObject var service: BlabberService
    @Binding var isPresented: Bool

    @AppStorage("soundEffectsEnabled") private var soundEffects = true
    @State private var endpointId: String?
    @State private var confirmDelete = false
    @State private var deleteError: String?
    @State private var deleting = false
    @State private var askBackgroundPassword = false
    @State private var backgroundPassword = ""
    @State private var backgroundError: String?
    @State private var enablingBackground = false
    @State private var enablingPush = false
    @State private var pushError: String?

    var body: some View {
        PxDrawer(isPresented: $isPresented) {
            Text("Identity settings")
                .font(Theme.font(18, bold: true))
                .foregroundStyle(Theme.title)
                .lineLimit(1)
        } content: {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    section("Sound Effects", color: Theme.titleSound) {
                        Button { soundEffects.toggle() } label: {
                            HStack {
                                PxLabel("Play UI sounds")
                                Spacer()
                                PxIcon(soundEffects ? "check" : "square", scale: 2.0 / 3.0)
                                    .frame(width: 26, height: 26)
                                    .pxFrame("text")
                            }
                        }
                        .buttonStyle(.plain)
                    }
                    PxLine()
                    section("Background", color: Theme.titleAudio) {
                        Button {
                            if service.backgroundChecksEnabled { service.disableBackgroundChecks() }
                            else { backgroundPassword = ""; backgroundError = nil; askBackgroundPassword = true }
                        } label: {
                            HStack {
                                PxLabel("Check for new messages")
                                Spacer()
                                PxIcon(service.backgroundChecksEnabled ? "check" : "square", scale: 2.0 / 3.0)
                                    .frame(width: 26, height: 26)
                                    .pxFrame("text")
                            }
                        }
                        .buttonStyle(.plain)
                        Text("Now and then iOS lets Blabber sync in the background and show your unread rooms on the app icon. Your password is kept in this device's Keychain while this is on.")
                            .font(Theme.font(13))
                            .foregroundStyle(Theme.mutedFg)
                    }
                    PxLine()
                    section("Notifications", color: Theme.titleAudio) {
                        Button { togglePush() } label: {
                            HStack {
                                PxLabel(enablingPush ? "Turning on..." : "Notify me of new messages")
                                Spacer()
                                PxIcon(service.pushEnabled ? "check" : "square", scale: 2.0 / 3.0)
                                    .frame(width: 26, height: 26)
                                    .pxFrame("text")
                            }
                        }
                        .buttonStyle(.plain)
                        .disabled(enablingPush)
                        if let pushError {
                            Text(pushError).font(Theme.font(14)).foregroundStyle(Theme.destructive)
                        }
                        Text("Spaces with a push-enabled root node tell this device when a message arrives. The root node can't read it, the notification only says which room has activity.")
                            .font(Theme.font(13))
                            .foregroundStyle(Theme.mutedFg)
                    }
                    PxLine()
                    section("Identity", color: Theme.titleIdentity) {
                        row("Display name", service.displayName)
                        row("Endpoint ID", endpointId ?? "Loading...", mono: true)
                    }
                    PxLine()
                    section("Danger Zone", color: Theme.destructive) {
                        PxButton(fill: true, action: { Task { await service.logout() } }) {
                            Text("Log Out").foregroundStyle(Theme.destructive)
                        }
                        PxButton(fill: true, action: { confirmDelete = true }) {
                            HStack(spacing: 8) {
                                PxIcon("trash-2", color: Theme.destructive)
                                Text("Delete Identity")
                            }
                            .foregroundStyle(Theme.destructive)
                        }
                    }
                }
                .padding(16)
            }
        }
        .task(id: isPresented) {
            if isPresented && endpointId == nil { endpointId = await service.myEndpointId() ?? "Unavailable" }
        }
        .onChange(of: soundEffects) { _, on in SoundPlayer.shared.enabled = on }
        .onAppear { SoundPlayer.shared.enabled = soundEffects }
        .pxDialog(isPresented: $askBackgroundPassword, title: "Check in the background") {
            VStack(alignment: .leading, spacing: 16) {
                PxLabel("Password for \"\(service.displayName)\"")
                PxTextField(text: $backgroundPassword, isSecure: true, submitLabel: .go, onSubmit: enableBackground)
                if let backgroundError {
                    Text(backgroundError).font(Theme.font(14)).foregroundStyle(Theme.destructive)
                }
                PxButton(enablingBackground ? "Checking..." : "Turn on", isEnabled: !enablingBackground && !backgroundPassword.isEmpty) {
                    enableBackground()
                }
            }
        }
        .pxDialog(isPresented: $confirmDelete, title: "Delete this identity?") {
            VStack(alignment: .leading, spacing: 16) {
                Text("This will permanently delete \"\(service.displayName)\" from this device. This action cannot be undone, and you will lose access to this identity's spaces unless you have another way to rejoin them.")
                    .font(Theme.font(15))
                    .foregroundStyle(Theme.mutedFg)
                if let deleteError {
                    Text(deleteError).font(Theme.font(14)).foregroundStyle(Theme.destructive)
                }
                HStack(spacing: 8) {
                    PxButton("Cancel", isEnabled: !deleting) { confirmDelete = false }
                    PxButton(frame: "button", isEnabled: !deleting) {
                        deleting = true
                        Task {
                            do { try await service.deleteIdentity() }
                            catch { deleteError = error.blabberMessage }
                            deleting = false
                        }
                    } label: {
                        Text(deleting ? "Deleting..." : "Delete").foregroundStyle(Theme.destructive)
                    }
                }
            }
        }
    }

    private func togglePush() {
        pushError = nil
        if service.pushEnabled { service.disablePush(); return }
        enablingPush = true
        Task {
            do { try await service.enablePush() }
            catch { pushError = error.blabberMessage }
            enablingPush = false
        }
    }

    private func enableBackground() {
        guard !enablingBackground, !backgroundPassword.isEmpty else { return }
        enablingBackground = true
        backgroundError = nil
        Task {
            do {
                try await service.enableBackgroundChecks(password: backgroundPassword)
                askBackgroundPassword = false
            } catch {
                backgroundError = error.blabberMessage
            }
            backgroundPassword = ""
            enablingBackground = false
        }
    }

    private func section<Content: View>(_ title: String, color: Color,
                                        @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title)
                .font(Theme.font(15, bold: true))
                .foregroundStyle(color)
            content()
        }
    }

    private func row(_ label: String, _ value: String, mono: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(label).font(Theme.font(15)).foregroundStyle(Theme.mutedFg)
            Spacer(minLength: 12)
            Text(value)
                .font(mono ? .system(size: 12, design: .monospaced) : Theme.font(15, bold: true))
                .foregroundStyle(Theme.foreground)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        }
    }
}
