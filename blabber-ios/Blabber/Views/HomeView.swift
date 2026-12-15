import SwiftUI
import UIKit

/// The logged-in home screen (mockup page 3): the space column on the left and
/// the selected space's rooms / channels / profile bar on the right. Mirrors
/// `SpaceSidebar.vue` + `RoomSidebar.vue` + `UserProfileBar.vue`.
struct HomeView: View {
    @EnvironmentObject var service: BlabberService
    @Binding var path: NavigationPath
    /// Last room opened per space, shown highlighted like the desktop's active room.
    @Binding var activeRoomBySpace: [String: String]

    @AppStorage("lastSpaceId") private var selectedSpaceId = ""

    @State private var showAddSpace = false
    @State private var showCreateRoom = false
    @State private var showCreateChannel = false
    @State private var showLeave = false
    @State private var showSettings = false

    private var currentSpace: SpaceInfoFfi? {
        service.spaces.first { $0.id == selectedSpaceId } ?? service.spaces.first
    }

    var body: some View {
        ZStack {
            HStack(spacing: 6) {
                SpaceColumn(selectedId: currentSpace?.id, select: { selectedSpaceId = $0 },
                            add: { showAddSpace = true })
                    .frame(width: 64)
                roomColumn
            }
            .padding(.horizontal, 6)
            // Stay inside the bottom safe area: closer to the edge, the
            // iPhone's rounded display corners cut off the panel corners.
            .padding(.bottom, 6)

            SettingsDrawer(isPresented: $showSettings)
        }
        .task {
            if ProcessInfo.processInfo.environment["BLABBER_UITEST_SCREEN"] == "settings" {
                try? await Task.sleep(nanoseconds: 3_000_000_000)
                showSettings = true
            }
        }
        .background(Theme.chat.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        .pxDialog(isPresented: $showAddSpace, title: "Add a space") {
            AddSpaceForm { space in
                selectedSpaceId = space.id
                showAddSpace = false
            }
        }
        .pxDialog(isPresented: $showCreateRoom, title: "Create a room") {
            if let space = currentSpace {
                CreateNamedForm(label: "Room name", placeholder: "general", button: "Create Room") { name in
                    _ = try await service.createRoom(spaceId: space.id, name: name)
                    showCreateRoom = false
                }
            }
        }
        .pxDialog(isPresented: $showCreateChannel, title: "Create a channel") {
            if let space = currentSpace {
                CreateNamedForm(label: "Channel name", placeholder: "voice", button: "Create Channel") { name in
                    _ = try await service.createChannel(spaceId: space.id, name: name)
                    showCreateChannel = false
                }
            }
        }
        .pxDialog(isPresented: $showLeave, title: "Leave \"\(currentSpace?.name ?? "this space")\"?") {
            if let space = currentSpace {
                LeaveSpaceForm(spaceId: space.id) { showLeave = false }
            }
        }
    }

    @ViewBuilder
    private var roomColumn: some View {
        VStack(spacing: 0) {
            if let space = currentSpace {
                RoomColumnHeader(space: space, leave: { showLeave = true })
                PxLine()
                RoomList(spaceId: space.id,
                         activeRoomId: activeRoomBySpace[space.id],
                         open: { room in
                             activeRoomBySpace[space.id] = room.id
                             path.append(RouteRoom(spaceId: space.id, roomId: room.id, name: room.name))
                         },
                         createRoom: { showCreateRoom = true },
                         createChannel: { showCreateChannel = true })
            } else {
                Spacer()
                EmptyState(icon: "message-square", text: "Select a space to get started, or create one.")
                Spacer()
            }
            PxLine()
            ProfileBar(openSettings: { showSettings = true })
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .pxFrame("segment")
    }
}

// MARK: - Space column

/// The narrow left column of space buttons (initials) with "+" at the bottom.
private struct SpaceColumn: View {
    @EnvironmentObject var service: BlabberService
    let selectedId: String?
    let select: (String) -> Void
    let add: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            ScrollView(showsIndicators: false) {
                VStack(spacing: 8) {
                    ForEach(service.spaces) { space in
                        Button { select(space.id) } label: {
                            Text(initials(space.name))
                                .font(Theme.font(15, bold: true))
                        }
                        .buttonStyle(PxButtonStyle(frame: "spacebutton", selected: space.id == selectedId))
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.top, 8)
            }
            Button(action: add) {
                PxIcon("plus", scale: 2.0 / 3.0)
            }
            .buttonStyle(PxButtonStyle(frame: "spacebutton"))
            .padding(.top, 8)
            .padding(.bottom, 8)
        }
        .frame(maxHeight: .infinity)
        .pxFrame("segment")
    }
}

// MARK: - Room column

private struct RoomColumnHeader: View {
    @EnvironmentObject var service: BlabberService
    let space: SpaceInfoFfi
    let leave: () -> Void

    @State private var copied = false
    @State private var relayCopied = false

    var body: some View {
        HStack(spacing: 0) {
            Text(space.name)
                .font(Theme.font(20, bold: true))
                .foregroundStyle(Theme.titleSpace)
                .lineLimit(1)
                .padding(.leading, 14)
            Spacer(minLength: 8)
            headerButton(copied ? "check" : "share-2", color: copied ? Theme.primary : Theme.foreground) {
                Task { await copyInvite(relay: false) }
            }
            headerButton(relayCopied ? "check" : "server", color: relayCopied ? Theme.primary : Theme.foreground) {
                Task { await copyInvite(relay: true) }
            }
            headerButton("log-out", color: Theme.foreground, action: leave)
        }
        .padding(.trailing, 2)
        .frame(height: 60)
    }

    /// 27pt icon in a 44pt-wide tap target (icons sit 44pt apart in the mockup).
    private func headerButton(_ icon: String, color: Color, action: @escaping () -> Void) -> some View {
        PxIconButton(icon: icon, color: color, action: action)
            .frame(width: 44, height: 44)
    }

    private func copyInvite(relay: Bool) async {
        let ticket = relay ? try? await service.getRelayInvite(spaceId: space.id)
                           : try? await service.getInvite(spaceId: space.id)
        guard let ticket else { return }
        UIPasteboard.general.string = ticket
        if relay { relayCopied = true } else { copied = true }
        try? await Task.sleep(nanoseconds: 1_500_000_000)
        if relay { relayCopied = false } else { copied = false }
    }
}

private struct RoomList: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let activeRoomId: String?
    let open: (RoomInfoFfi) -> Void
    let createRoom: () -> Void
    let createChannel: () -> Void

    var body: some View {
        ScrollView(showsIndicators: false) {
            VStack(alignment: .leading, spacing: 0) {
                sectionHeader("Rooms", color: Theme.titleRooms, add: createRoom)
                    .padding(.top, 8)
                let rooms = service.rooms(spaceId)
                VStack(spacing: 2) {
                    ForEach(rooms) { room in
                        Button { open(room) } label: {
                            row(icon: "hash", name: room.name, active: room.id == activeRoomId,
                                unread: service.isUnread(room.id))
                        }
                        .buttonStyle(RowStyle(selected: room.id == activeRoomId))
                    }
                }
                if rooms.isEmpty { emptyText("No rooms yet.") }

                sectionHeader("Channels", color: Theme.titleChannels, add: createChannel)
                    .padding(.top, 10)
                let channels = service.channels(spaceId)
                VStack(spacing: 2) {
                    ForEach(channels) { ch in
                        channelRow(ch)
                    }
                }
                if channels.isEmpty { emptyText("No channels yet.") }
            }
            .padding(.horizontal, 8)
            .padding(.bottom, 12)
        }
        .frame(maxHeight: .infinity)
    }

    private func sectionHeader(_ title: String, color: Color, add: @escaping () -> Void) -> some View {
        HStack {
            SectionTitle(text: title, color: color)
            Spacer()
            PxIconButton(icon: "plus", scale: 2.0 / 3.0, action: add)
                .frame(width: 44, height: 44)
        }
        .padding(.leading, 14)
        .padding(.trailing, 2)
        .frame(height: 44)
    }

    private func row(icon: String, name: String, active: Bool, unread: Bool = false) -> some View {
        HStack(spacing: 8) {
            PxIcon(icon, color: active ? Theme.foreground : Theme.mutedFg)
                .padding(.leading, -2)
            Text(name)
                .font(Theme.font(17))
                .foregroundStyle(active ? Theme.foreground : Theme.mutedFg)
                .lineLimit(1)
            Spacer(minLength: 0)
            if unread {
                Circle().fill(Theme.online).frame(width: 8, height: 8)
            }
        }
    }

    @ViewBuilder
    private func channelRow(_ ch: RoomInfoFfi) -> some View {
        let participants = service.participantsByRoom[ch.id] ?? []
        let inCall = service.call?.roomId == ch.id
        VStack(alignment: .leading, spacing: 0) {
            Button {
                if inCall { service.callMinimized = false }
                else { Task { await service.joinChannel(spaceId: spaceId, roomId: ch.id) } }
            } label: {
                row(icon: "volume-2", name: ch.name, active: inCall)
            }
            .buttonStyle(RowStyle(selected: inCall))

            if !participants.isEmpty {
                HStack(spacing: 6) {
                    HStack(spacing: -6) {
                        ForEach(participants.prefix(5), id: \.self) { pid in
                            PxAvatar(text: initials(service.members(spaceId).first { $0.endpointId == pid }?.displayName
                                                    ?? service.participantName(spaceId: spaceId, endpointId: pid)),
                                     size: 22, fontSize: 9)
                        }
                    }
                    if participants.count > 5 {
                        Text("+\(participants.count - 5)")
                            .font(Theme.font(13))
                            .foregroundStyle(Theme.mutedFg)
                    }
                }
                .padding(.leading, 40)
                .padding(.vertical, 4)
            }
        }
    }

    private func emptyText(_ text: String) -> some View {
        Text(text)
            .font(Theme.font(15))
            .foregroundStyle(Theme.mutedFg)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
    }
}

/// A room / channel row: `ghostrow` frame, highlighted when selected or held.
private struct RowStyle: ButtonStyle {
    var selected = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.leading, 0)
            .frame(maxWidth: .infinity, alignment: .leading)
            .pxFrame("ghostrow", state: configuration.isPressed ? .clicked : selected ? .selected : .normal)
            .contentShape(Rectangle())
            .onChange(of: configuration.isPressed) { _, pressed in
                if pressed { SoundPlayer.shared.play(.click) }
            }
    }
}

// MARK: - Profile bar

/// The bottom identity bar ("Me" avatar, name, online state, settings).
private struct ProfileBar: View {
    @EnvironmentObject var service: BlabberService
    let openSettings: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            PxAvatar(text: "Me", own: true, size: 44, fontSize: 16, bold: true)
            VStack(alignment: .leading, spacing: 3) {
                Text(service.displayName.isEmpty ? "You" : service.displayName)
                    .font(Theme.font(17))
                    .foregroundStyle(Theme.foreground)
                    .lineLimit(1)
                Text(service.online ? "Online" : "Offline")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
            }
            Spacer(minLength: 0)
            PxIconButton(icon: "settings", action: openSettings)
                .frame(width: 44, height: 44)
        }
        .padding(.leading, 12)
        .padding(.trailing, 2)
        .frame(height: 68)
    }
}

// MARK: - Dialog forms

/// "Add a space": create a new space or join one with an invite code.
private struct AddSpaceForm: View {
    @EnvironmentObject var service: BlabberService
    let done: (SpaceInfoFfi) -> Void

    enum Mode { case create, join }
    @State private var mode: Mode = .create
    @State private var name = ""
    @State private var ticket = ""
    @State private var error: String?
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 8) {
                PxButton("Create", frame: "tab", selected: mode == .create) { mode = .create; error = nil }
                PxButton("Join", frame: "tab", selected: mode == .join) { mode = .join; error = nil }
            }
            VStack(alignment: .leading, spacing: 8) {
                if mode == .create {
                    PxLabel("Space name")
                    PxTextField(placeholder: "My Space", text: $name, submitLabel: .go, onSubmit: submit)
                } else {
                    PxLabel("Invite code")
                    PxTextField(placeholder: "Paste an invite code...", text: $ticket, multiline: true)
                }
            }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            PxButton(busy ? (mode == .create ? "Creating..." : "Joining...")
                          : (mode == .create ? "Create Space" : "Join Space"),
                     isEnabled: !busy, action: submit)
        }
    }

    private func submit() {
        error = nil
        let value = (mode == .create ? name : ticket).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            error = mode == .create ? "Enter a space name." : "Paste an invite code."
            return
        }
        busy = true
        Task {
            do {
                let space = mode == .create ? try await service.createSpace(name: value)
                                            : try await service.joinSpace(ticket: value)
                done(space)
            } catch {
                self.error = error.blabberMessage
            }
            busy = false
        }
    }
}

/// A single-name form (create room / create channel).
private struct CreateNamedForm: View {
    let label: String
    let placeholder: String
    let button: String
    let create: (String) async throws -> Void

    @State private var name = ""
    @State private var error: String?
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 8) {
                PxLabel(label)
                PxTextField(placeholder: placeholder, text: $name, submitLabel: .go, onSubmit: submit)
            }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            PxButton(busy ? "Creating..." : button, isEnabled: !busy, action: submit)
        }
    }

    private func submit() {
        let value = name.trimmingCharacters(in: .whitespaces)
        guard !value.isEmpty else { error = "Enter a name."; return }
        busy = true
        Task {
            do { try await create(value) } catch { self.error = error.blabberMessage }
            busy = false
        }
    }
}

private struct LeaveSpaceForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let close: () -> Void

    @State private var error: String?
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("You will lose access to all rooms and channels unless you are invited back.")
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            HStack(spacing: 8) {
                PxButton("Cancel", isEnabled: !busy, action: close)
                PxButton(frame: "button", isEnabled: !busy) {
                    busy = true
                    Task {
                        do { try await service.leaveSpace(spaceId); close() }
                        catch { self.error = error.blabberMessage }
                        busy = false
                    }
                } label: {
                    Text(busy ? "Leaving..." : "Leave Space").foregroundStyle(Theme.destructive)
                }
            }
        }
    }
}
