import SwiftUI

/// Login / create-identity screen (mockup pages 1 and 2), ported from `LoginView.vue`.
struct LoginView: View {
    @EnvironmentObject var service: BlabberService

    enum Tab { case login, create }
    @State private var tab: Tab = .login

    // Login
    @State private var selectedIdentity = ""
    @State private var loginPassword = ""

    // Create
    @State private var newDisplayName = ""
    @State private var newPassword = ""
    @State private var confirmPassword = ""

    @State private var localError: String?

    private var busy: Bool { service.session == .busy }

    var body: some View {
        GeometryReader { geo in
            ScrollView {
                VStack(spacing: 21) {
                    logo
                    card
                }
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity, minHeight: geo.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .background(Theme.chat.ignoresSafeArea())
        .task {
            await service.loadIdentities()
            if selectedIdentity.isEmpty, let first = service.identities.first { selectedIdentity = first }
            if ProcessInfo.processInfo.environment["BLABBER_UITEST_SCREEN"] == "create" { tab = .create }
        }
        .onChange(of: tab) { _, _ in localError = nil; service.errorMessage = nil }
    }

    private var logo: some View {
        Group {
            if let logo = UIImage(named: "logo") {
                Image(uiImage: logo)
                    .interpolation(.none)
                    .resizable()
                    .frame(width: 160, height: 160)
            }
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Welcome to Blabber")
                .font(Theme.font(20, bold: true))
                .foregroundStyle(Theme.title)
            Text("Create a new identity or log in to an existing one.")
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
                .padding(.top, 11)

            HStack(spacing: 8) {
                tabButton("Login", .login)
                tabButton("Create Identity", .create)
            }
            .padding(.top, 22)

            // Both tabs are laid out on top of each other so the card keeps the
            // height of the taller one: switching tabs never resizes it, and
            // the action button below stays put (only its label changes).
            ZStack(alignment: .topLeading) {
                tabContent(.login) { loginTab }
                tabContent(.create) { createTab }
            }
            .padding(.top, 20)

            PxButton(actionTitle, isEnabled: !busy && !(tab == .login && service.identities.isEmpty),
                     action: tab == .login ? submitLogin : submitCreate)
                .padding(.top, 22)

            // Reserve two lines for errors so one appearing doesn't grow the card.
            ZStack(alignment: .topLeading) {
                Text(" \n ").hidden()
                if let err = localError ?? service.errorMessage {
                    Text(err).foregroundStyle(Theme.destructive)
                }
            }
            .font(Theme.font(14))
            .padding(.top, 12)
        }
        .padding(.horizontal, 18)
        .padding(.top, 24)
        .padding(.bottom, 23)
        .frame(maxWidth: .infinity, alignment: .leading)
        .pxFrame("panel")
        .frame(maxWidth: 420)
    }

    private var actionTitle: String {
        switch tab {
        case .login: return busy ? "Logging in..." : "Login"
        case .create: return busy ? "Creating..." : "Create Identity"
        }
    }

    private func tabContent<Content: View>(_ value: Tab, @ViewBuilder content: () -> Content) -> some View {
        let active = tab == value
        return content()
            .opacity(active ? 1 : 0)
            .allowsHitTesting(active)
            .accessibilityHidden(!active)
    }

    private func tabButton(_ title: String, _ value: Tab) -> some View {
        PxButton(title, frame: "tab", selected: tab == value) { tab = value }
    }

    @ViewBuilder
    private var loginTab: some View {
        if service.identities.isEmpty {
            Text("No identities found on this device yet. Create one instead.")
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
        } else {
            VStack(alignment: .leading, spacing: 0) {
                field("Identity") { identityPicker }
                field("Password") {
                    PxTextField(text: $loginPassword, isSecure: true, submitLabel: .go, onSubmit: submitLogin)
                }
                .padding(.top, 17)
            }
        }
    }

    private var createTab: some View {
        VStack(alignment: .leading, spacing: 0) {
            field("Identity") {
                PxTextField(text: $newDisplayName, submitLabel: .next)
            }
            field("Password") {
                PxTextField(text: $newPassword, isSecure: true, submitLabel: .next)
            }
            .padding(.top, 17)
            field("Confirm password") {
                PxTextField(text: $confirmPassword, isSecure: true, submitLabel: .go, onSubmit: submitCreate)
            }
            .padding(.top, 17)
        }
    }

    private func field<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            PxLabel(label)
            content()
        }
    }

    private var identityPicker: some View {
        Menu {
            ForEach(service.identities, id: \.self) { name in
                Button(name) { selectedIdentity = name }
            }
        } label: {
            HStack {
                Text(selectedIdentity.isEmpty ? "Select an identity" : selectedIdentity)
                    .font(Theme.font(16))
                    .foregroundStyle(selectedIdentity.isEmpty ? Theme.mutedFg : Theme.foreground)
                Spacer()
                PxIcon("chevron-down", scale: 2.0 / 3.0, color: Theme.mutedFg.opacity(0.7))
            }
            .padding(.trailing, -4)
            .pxFrame("select")
        }
    }

    private func submitLogin() {
        localError = nil
        guard !selectedIdentity.isEmpty, !loginPassword.isEmpty else {
            localError = "Select an identity and enter your password."
            return
        }
        Task { await service.login(name: selectedIdentity, password: loginPassword) }
    }

    private func submitCreate() {
        localError = nil
        let name = newDisplayName.trimmingCharacters(in: .whitespaces)
        guard !name.isEmpty, !newPassword.isEmpty else {
            localError = "Display name and password are required."
            return
        }
        guard newPassword == confirmPassword else {
            localError = "Passwords do not match."
            return
        }
        Task { await service.createIdentity(name: name, password: newPassword) }
    }
}
