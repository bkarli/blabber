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
    @State private var showJoinRequests = false
    @State private var showAddRelay = false
    @State private var showUnlockRequests = false
    @State private var showPrivateRooms = false
    @State private var showAdmin = false
    @State private var showSpaceInfo = false
    @State private var brokenSpaceId: String?

    private var currentSpace: SpaceInfoFfi? {
        service.spaces.first { $0.id == selectedSpaceId } ?? service.spaces.first
    }

    var body: some View {
        ZStack {
            HStack(spacing: 6) {
                SpaceColumn(selectedId: currentSpace?.id, select: { selectedSpaceId = $0 },
                            add: { showAddSpace = true }, openBroken: { brokenSpaceId = $0 })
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
                if service.isEncrypted(space.id) {
                    CreateRoomForm(spaceId: space.id) { room in
                        showCreateRoom = false
                        if let room {
                            activeRoomBySpace[space.id] = room.id
                            path.append(RouteRoom(spaceId: space.id, roomId: room.id, name: room.name))
                        }
                    }
                } else {
                    CreateNamedForm(label: "Room name", placeholder: "general", button: "Create Room") { name in
                        _ = try await service.createRoom(spaceId: space.id, name: name)
                        showCreateRoom = false
                    }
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
        .pxDialog(isPresented: $showJoinRequests, title: "Join requests") {
            if let space = currentSpace {
                JoinRequestsForm(spaceId: space.id)
            }
        }
        .pxDialog(isPresented: $showAddRelay, title: "Add root node") {
            if let space = currentSpace {
                AddRelayForm(spaceId: space.id)
            }
        }
        .pxDialog(isPresented: $showUnlockRequests, title: "Unlock requests") {
            if let space = currentSpace {
                UnlockRequestsForm(spaceId: space.id)
            }
        }
        .pxDialog(isPresented: $showSpaceInfo, title: currentSpace?.name ?? "Space") {
            if let space = currentSpace {
                SpaceInfoForm(spaceId: space.id)
            }
        }
        .pxDialog(isPresented: $showAdmin, title: "Admin") {
            if let space = currentSpace {
                AdminPanelForm(spaceId: space.id) { action in
                    showAdmin = false
                    switch action {
                    case .requests: showJoinRequests = true
                    case .relay: showAddRelay = true
                    case .privateRooms: showPrivateRooms = true
                    }
                }
            }
        }
        .pxDialog(isPresented: $showPrivateRooms, title: "Private rooms") {
            if let space = currentSpace {
                PrivateRoomsForm(spaceId: space.id) { showPrivateRooms = false }
            }
        }
        .pxDialog(isPresented: brokenBinding, title: "\"\(brokenSpace?.name ?? "This space")\" can't be opened") {
            if let broken = brokenSpace {
                BrokenSpaceForm(broken: broken) { brokenSpaceId = nil }
                    .id(broken.id)
            }
        }
    }

    private var brokenSpace: BrokenSpaceFfi? {
        service.brokenSpaces.first { $0.id == brokenSpaceId }
    }

    private var brokenBinding: Binding<Bool> {
        Binding(get: { brokenSpace != nil }, set: { if !$0 { brokenSpaceId = nil } })
    }

    @ViewBuilder
    private var roomColumn: some View {
        VStack(spacing: 0) {
            if let space = currentSpace {
                RoomColumnHeader(space: space, leave: { showLeave = true },
                                 openAdmin: { showAdmin = true },
                                 openUnlockRequests: { showUnlockRequests = true })
                PxLine()
                if service.isPending(space.id) {
                    PendingView()
                } else {
                    RoomList(spaceId: space.id,
                             activeRoomId: activeRoomBySpace[space.id],
                             canCreate: !service.isEncrypted(space.id) || service.isAdmin(space.id),
                             open: { room in
                                 activeRoomBySpace[space.id] = room.id
                                 path.append(RouteRoom(spaceId: space.id, roomId: room.id, name: room.name))
                             },
                             createRoom: { showCreateRoom = true },
                             createChannel: { showCreateChannel = true })
                }
            } else {
                Spacer()
                EmptyState(icon: "message-square", text: "Select a space to get started, or create one.")
                Spacer()
            }
            PxLine()
            ProfileBar(openInfo: currentSpace == nil ? nil : { showSpaceInfo = true },
                       openSettings: { showSettings = true })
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
    let openBroken: (String) -> Void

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
                    ForEach(service.brokenSpaces) { broken in
                        Button { openBroken(broken.id) } label: {
                            Text(initials(broken.name))
                                .font(Theme.font(15, bold: true))
                                .foregroundStyle(Theme.destructive)
                        }
                        .buttonStyle(PxButtonStyle(frame: "spacebutton"))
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
    let openAdmin: () -> Void
    let openUnlockRequests: () -> Void

    @State private var copied = false
    @State private var relayCopied = false

    var body: some View {
        let encrypted = service.isEncrypted(space.id)
        let admin = service.isAdmin(space.id)
        HStack(spacing: 0) {
            Text(space.name)
                .font(Theme.font(20, bold: true))
                .foregroundStyle(Theme.titleSpace)
                .lineLimit(1)
                .padding(.leading, 14)
            Spacer(minLength: 8)
            if admin {
                countButton("crown", color: Theme.titleAdmin,
                            count: service.joinRequestsBySpace[space.id]?.count ?? 0, action: openAdmin)
            }
            if service.hasArchives(space.id) {
                countButton("key", count: service.unlockRequestsBySpace[space.id]?.count ?? 0, action: openUnlockRequests)
            }
            headerButton(copied ? "check" : "share-2", color: copied ? Theme.primary : Theme.foreground) {
                Task { await copyInvite(relay: false) }
            }
            if !encrypted {
                headerButton(relayCopied ? "check" : "server", color: relayCopied ? Theme.primary : Theme.foreground) {
                    Task { await copyInvite(relay: true) }
                }
            }
            headerButton("log-out", color: Theme.foreground, action: leave)
        }
        .padding(.trailing, 2)
        .frame(height: 60)
    }

    private func countButton(_ icon: String, color: Color? = nil, count: Int, action: @escaping () -> Void) -> some View {
        ZStack(alignment: .topTrailing) {
            headerButton(icon, color: color ?? (count > 0 ? Theme.primary : Theme.foreground), action: action)
            if count > 0 {
                Text("\(count)")
                    .font(Theme.font(11, bold: true))
                    .foregroundStyle(Theme.primaryFg)
                    .padding(.horizontal, 4)
                    .background(Theme.primary)
                    .offset(x: -4, y: 4)
            }
        }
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
    let canCreate: Bool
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
                            row(icon: service.archivesByRoom[room.id] == nil ? "hash" : "lock", name: room.name,
                                active: room.id == activeRoomId,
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
            if canCreate {
                PxIconButton(icon: "plus", scale: 2.0 / 3.0, action: add)
                    .frame(width: 44, height: 44)
            }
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
                PixelDot(color: Theme.online)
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

enum AdminAction { case requests, relay, privateRooms }

private struct SpaceInfoForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String

    var body: some View {
        let encrypted = service.isEncrypted(spaceId)
        let members = service.membersBySpace[spaceId] ?? []
        let people = members.filter { !$0.isRelay }.count
        let rootNodes = members.filter { $0.isRelay }.count
        let adminId = service.spaces.first { $0.id == spaceId }?.admin
        let admin = adminId.map { id in
            members.first { $0.authorId == id }.map { $0.isMe ? "You" : $0.displayName } ?? String(id.prefix(8))
        }
        VStack(alignment: .leading, spacing: 10) {
            Text(encrypted ? "Encrypted space" : "Legacy encryption space")
                .font(Theme.font(16, bold: true))
                .foregroundStyle(Theme.foreground)
            Text(encrypted
                 ? "Every device is admitted by the admin. Messages are encrypted for the current members only: a removed device can't read what comes after, and a newcomer can't read what came before."
                 : "All members share one space key. Anyone holding an invite can read the whole history, and everyone who ever had the key keeps it.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            if service.isPending(spaceId) {
                Text("This device is waiting for the admin to admit it.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
            }
            if let admin {
                line("Admin", admin)
            }
            line("Members", rootNodes > 0 ? "\(people) · \(rootNodes) root node\(rootNodes == 1 ? "" : "s")" : "\(people)")
        }
    }

    private func line(_ label: String, _ value: String) -> some View {
        HStack(spacing: 12) {
            Text(label).foregroundStyle(Theme.mutedFg).frame(width: 90, alignment: .leading)
            Text(value).foregroundStyle(Theme.foreground).lineLimit(1)
        }
        .font(Theme.font(15))
    }
}

private struct AdminPanelForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let pick: (AdminAction) -> Void

    var body: some View {
        let requests = service.joinRequestsBySpace[spaceId]?.count ?? 0
        VStack(alignment: .leading, spacing: 10) {
            Text("Only you can do these as the space's admin.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            VStack(spacing: 2) {
                Button { pick(.requests) } label: {
                    item("user-plus", "Join requests", color: requests > 0 ? Theme.primary : Theme.foreground,
                         count: requests)
                }
                .buttonStyle(RowStyle())
                Button { pick(.relay) } label: { item("server", "Add root node", color: Theme.foreground) }
                    .buttonStyle(RowStyle())
                if !(service.removableArchivesBySpace[spaceId] ?? []).isEmpty {
                    Button { pick(.privateRooms) } label: {
                        item("trash-2", "Remove private rooms", color: Theme.destructive)
                    }
                    .buttonStyle(RowStyle())
                }
            }
        }
    }

    private func item(_ icon: String, _ title: String, color: Color, count: Int = 0) -> some View {
        HStack(spacing: 8) {
            PxIcon(icon, scale: 2.0 / 3.0, color: color)
            Text(title).font(Theme.font(16)).foregroundStyle(color).lineLimit(1)
            Spacer(minLength: 0)
            if count > 0 {
                Text("\(count)").font(Theme.font(14, bold: true)).foregroundStyle(color)
            }
        }
        .padding(.vertical, 8)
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
    let openInfo: (() -> Void)?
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
            if let openInfo {
                PxIconButton(icon: "circle-help", action: openInfo)
                    .frame(width: 44, height: 44)
            }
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
    @State private var encrypted = true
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
                    Button { encrypted.toggle() } label: {
                        HStack {
                            PxLabel("Encrypted space")
                            Spacer()
                            PxIcon(encrypted ? "check" : "square", scale: 2.0 / 3.0)
                                .frame(width: 26, height: 26)
                                .pxFrame("text")
                        }
                    }
                    .buttonStyle(.plain)
                    .padding(.top, 4)
                    Text(encrypted
                         ? "Every endpoint needs to be admitted into the space, kick members and make them admin"
                         : "Anyone with the invite can read the chat forever")
                        .font(Theme.font(13))
                        .foregroundStyle(Theme.mutedFg)
                } else {
                    PxLabel("Invite code")
                    PxTextField(placeholder: "Paste an invite code...", text: $ticket, multiline: true)
                    .font(Theme.font(13))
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
                let space = mode == .create ? try await service.createSpace(name: value, encrypted: encrypted)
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
    @State private var successor: String?

    private var successors: [MemberViewFfi] {
        guard service.isAdmin(spaceId), service.isEncrypted(spaceId) else { return [] }
        let device = service.spaces.first { $0.id == spaceId }?.device
        return (service.membersBySpace[spaceId] ?? []).filter { !$0.isRelay && $0.authorId != device }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("You will lose access to all rooms and channels unless you are invited back.")
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
            if !successors.isEmpty {
                Text("Pick a member to take on the admin role after you, they need to be online to confirm.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                ForEach(successors, id: \.authorId) { member in
                    PxButton(member.displayName, frame: "ghostrow", selected: successor == member.authorId, isEnabled: !busy) {
                        successor = member.authorId
                    }
                }
            }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            HStack(spacing: 8) {
                PxButton("Cancel", isEnabled: !busy, action: close)
                PxButton(frame: "button", isEnabled: !busy && (successors.isEmpty || successor != nil)) {
                    busy = true
                    error = nil
                    Task {
                        do {
                            if !successors.isEmpty, let successor {
                                try await service.makeAdmin(spaceId: spaceId, device: successor, wait: true)
                            }
                            try await service.leaveSpace(spaceId)
                            close()
                        } catch {
                            self.error = error.blabberMessage
                        }
                        busy = false
                    }
                } label: {
                    Text(busy ? "Leaving..." : "Leave Space")
                }
            }
        }
    }
}

// MARK: - Encrypted spaces

/// Shown instead of the room list while this device waits for the admin
/// (`MainView.vue`'s pending state).
private struct PendingView: View {
    @EnvironmentObject var service: BlabberService
    @State private var endpointId: String?

    var body: some View {
        ScrollView(showsIndicators: false) {
            VStack(spacing: 12) {
                PxIcon("lock", scale: 4.0 / 3.0, color: Theme.mutedFg)
                    .frame(width: 64, height: 64)
                    .pxFrame("avatar")
                Text("Waiting for approval.")
                    .font(Theme.font(16))
                    .foregroundStyle(Theme.title)
                    .multilineTextAlignment(.center)
                Text("Encrypted space. The admin has to admit you. Compare the endpoint ids for authentication.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                    .multilineTextAlignment(.center)
                if let endpointId {
                    Text(endpointId)
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(Theme.titleName)
                        .multilineTextAlignment(.center)
                        .textSelection(.enabled)
                }
                Text("If you have been removed from the space, you need to leave it and ask for a new invitation.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                    .multilineTextAlignment(.center)
            }
            .padding(20)
            .frame(maxWidth: .infinity)
        }
        .frame(maxHeight: .infinity)
        .task { endpointId = await service.myEndpointId() }
    }
}

/// The admin's join requests (`JoinRequestsDialog.vue`).
private struct JoinRequestsForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String

    @State private var admitting: String?
    @State private var error: String?

    var body: some View {
        let requests = service.joinRequestsBySpace[spaceId] ?? []
        VStack(alignment: .leading, spacing: 12) {
            Text("Compare endpoint ids and if they match admit the user into the space.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(requests) { request in
                        RequestRow(name: request.displayName, label: "Admit", busyLabel: "Admitting...",
                                   busy: admitting == request.device, isEnabled: admitting == nil,
                                   act: { admit(request) }) {
                            Text(request.endpointId)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(Theme.mutedFg)
                                .lineLimit(2)
                                .textSelection(.enabled)
                            if request.knownIdentity {
                                Text("Another device of a current member")
                                    .font(Theme.font(12))
                                    .foregroundStyle(Theme.mutedFg)
                            }
                        }
                    }
                    if requests.isEmpty {
                        Text("No pending requests.")
                            .font(Theme.font(14))
                            .foregroundStyle(Theme.mutedFg)
                    }
                }
            }
            .frame(maxHeight: 320)
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
        }
        .task { await service.loadJoinRequests(spaceId: spaceId) }
    }

    private func admit(_ request: JoinRequestFfi) {
        error = nil
        admitting = request.device
        Task {
            do { try await service.admit(spaceId: spaceId, request: request) }
            catch { self.error = error.blabberMessage }
            admitting = nil
        }
    }
}

private struct RequestRow<Details: View>: View {
    let name: String
    let label: String
    let busyLabel: String
    let busy: Bool
    let isEnabled: Bool
    let act: () -> Void
    @ViewBuilder let details: () -> Details

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(name)
                    .font(Theme.font(16))
                    .foregroundStyle(Theme.titleName)
                    .lineLimit(1)
                details()
            }
            Spacer(minLength: 0)
            PxButton(busy ? busyLabel : label, fill: false, isEnabled: isEnabled, action: act)
        }
    }
}

struct CreateRoomForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let done: (RoomInfoFfi?) -> Void

    private static let maxShareholders = 16

    @State private var name = ""
    @State private var isPrivate = false
    @State private var picked: [String] = []
    @State private var k = 1
    @State private var kEdited = false
    @State private var error: String?
    @State private var busy = false

    private var myDevice: String? { service.spaces.first { $0.id == spaceId }?.device }
    private var candidates: [MemberViewFfi] { service.members(spaceId).filter { !$0.isRelay } }
    private var n: Int { picked.count }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 8) {
                PxLabel("Room name")
                PxTextField(placeholder: "general", text: $name, submitLabel: .go, onSubmit: submit)
            }
            Button { setPrivate(!isPrivate) } label: {
                HStack {
                    PxLabel("Private room")
                    Spacer()
                    PxIcon(isPrivate ? "check" : "square", scale: 2.0 / 3.0)
                        .frame(width: 26, height: 26)
                        .pxFrame("text")
                }
            }
            .buttonStyle(.plain)
            if isPrivate { privateOptions }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            PxButton(busy ? "Creating..." : "Create Room", isEnabled: !busy, action: submit)
        }
    }

    @ViewBuilder
    private var privateOptions: some View {
        HStack {
            PxLabel("Who can access the room?")
            Spacer()
            Text("\(n) selected").font(Theme.font(13)).foregroundStyle(Theme.mutedFg)
        }
        ScrollView {
            VStack(spacing: 2) {
                ForEach(candidates, id: \.authorId) { member in
                    let on = picked.contains(member.authorId)
                    Button { toggle(member.authorId) } label: {
                        HStack(spacing: 8) {
                            PxIcon(on ? "check" : "square", scale: 2.0 / 3.0)
                            Text(member.displayName).font(Theme.font(15)).lineLimit(1)
                            Spacer(minLength: 4)
                            Text(String(member.authorId.prefix(8)))
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(Theme.mutedFg)
                        }
                    }
                    .buttonStyle(RowStyle(selected: on))
                    .disabled(!on && n >= Self.maxShareholders)
                }
            }
        }
        .frame(maxHeight: 200)
        if n > 0 { reopenOptions }
        if let myDevice, !picked.contains(myDevice) {
            Text("You will not be able to read this room.").font(Theme.font(13)).foregroundStyle(Theme.destructive)
        }
    }

    @ViewBuilder
    private var reopenOptions: some View {
        HStack(spacing: 8) {
            PxLabel("Needed to reopen")
            Spacer()
            PxIconButton(icon: "minus") { step(-1) }
                .frame(width: 44, height: 44)
                .disabled(k <= 1)
            Text("\(k) of \(n)").font(Theme.font(15)).frame(minWidth: 48)
            PxIconButton(icon: "plus") { step(1) }
                .frame(width: 44, height: 44)
                .disabled(k >= n)
        }
        Text("Only the chosen devices can read the room. Other devices of the same people can't and no further devices can be added. Its history reopens after a restart only when \(k) of them confirm. If too many of these devices are lost or deny, the history is gone.")
            .font(Theme.font(13))
            .foregroundStyle(Theme.mutedFg)
        if k == 1 {
            Text("Any one of them can reopen the history alone because k = 1.").font(Theme.font(13)).foregroundStyle(Theme.mutedFg)
        }
    }

    private func setPrivate(_ on: Bool) {
        isPrivate = on
        picked = on ? (myDevice.map { [$0] } ?? []) : []
        kEdited = false
        k = picked.count / 2 + 1
    }

    private func toggle(_ device: String) {
        if picked.contains(device) { picked.removeAll { $0 == device } } else { picked.append(device) }
        k = kEdited ? min(max(k, 1), max(n, 1)) : n / 2 + 1
    }

    private func step(_ delta: Int) {
        kEdited = true
        k = min(max(k + delta, 1), max(n, 1))
    }

    private func submit() {
        guard !busy else { return }
        error = nil
        let value = name.trimmingCharacters(in: .whitespaces)
        guard !value.isEmpty else { error = "Enter a name."; return }
        if isPrivate && picked.isEmpty { error = "Pick at least one device."; return }
        busy = true
        Task {
            do {
                if isPrivate {
                    done(try await service.createArchiveRoom(spaceId: spaceId, name: value, k: UInt8(k), shareholders: picked))
                } else {
                    _ = try await service.createRoom(spaceId: spaceId, name: value)
                    done(nil)
                }
            } catch {
                self.error = error.blabberMessage
            }
            busy = false
        }
    }
}

struct PrivateRoomsForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let roomId: String?
    let close: () -> Void

    @State private var confirming: String?
    @State private var removing = false
    @State private var error: String?

    init(spaceId: String, roomId: String? = nil, close: @escaping () -> Void) {
        self.spaceId = spaceId
        self.roomId = roomId
        self.close = close
        _confirming = State(initialValue: roomId)
    }

    private var rooms: [RoomInfoFfi] { service.removableArchivesBySpace[spaceId] ?? [] }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let confirming {
                Text("Every device deletes this room and its history. This can't be undone.")
                    .font(Theme.font(15))
                    .foregroundStyle(Theme.mutedFg)
                Text(name(of: confirming)).font(Theme.font(16)).foregroundStyle(Theme.titleName)
                HStack(spacing: 8) {
                    PxButton("Cancel", isEnabled: !removing) {
                        error = nil
                        if roomId != nil { close() } else { self.confirming = nil }
                    }
                    PxButton(frame: "button", isEnabled: !removing) { remove(confirming) } label: {
                        Text(removing ? "Removing..." : "Remove")
                    }
                }
            } else {
                Text("Removing a private room deletes it and its history on every device.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(rooms) { room in
                            HStack(spacing: 8) {
                                PxIcon("lock", color: Theme.mutedFg)
                                Text(room.name).font(Theme.font(16)).foregroundStyle(Theme.titleName).lineLimit(1)
                                Spacer(minLength: 0)
                                PxButton(frame: "button", fill: false) { confirming = room.id } label: {
                                    Text("Remove")
                                }
                            }
                        }
                        if rooms.isEmpty {
                            Text("No private rooms.").font(Theme.font(14)).foregroundStyle(Theme.mutedFg)
                        }
                    }
                }
                .frame(maxHeight: 320)
            }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
        }
    }

    private func name(of id: String) -> String {
        rooms.first { $0.id == id }?.name ?? service.rooms(spaceId).first { $0.id == id }?.name ?? ""
    }

    private func remove(_ id: String) {
        guard !removing else { return }
        error = nil
        removing = true
        Task {
            do {
                try await service.removeArchiveRoom(spaceId: spaceId, roomId: id)
                confirming = nil
                if roomId != nil || rooms.isEmpty { close() }
            } catch {
                self.error = error.blabberMessage
            }
            removing = false
        }
    }
}

private struct UnlockRequestsForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String

    @State private var sending: String?
    @State private var collapsed: Set<String> = []
    @State private var error: String?

    private var groups: [(roomId: String, name: String, requests: [UnlockRequestFfi])] {
        let requests = service.unlockRequestsBySpace[spaceId] ?? []
        var order: [String] = []
        var byRoom: [String: [UnlockRequestFfi]] = [:]
        for request in requests {
            if byRoom[request.roomId] == nil { order.append(request.roomId) }
            byRoom[request.roomId, default: []].append(request)
        }
        let rooms = service.rooms(spaceId)
        return order.map { id in
            (id, rooms.first { $0.id == id }?.name ?? String(id.prefix(8)), byRoom[id] ?? [])
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("These devices want to reopen a private room's history. Only share if you're sure the request is theirs.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(groups, id: \.roomId) { group in
                        HStack(spacing: 6) {
                            Button {
                                if collapsed.contains(group.roomId) { collapsed.remove(group.roomId) }
                                else { collapsed.insert(group.roomId) }
                            } label: {
                                HStack(spacing: 6) {
                                    PxIcon("lock", color: Theme.mutedFg)
                                    Text(group.name).font(Theme.font(16, bold: true)).foregroundStyle(Theme.title).lineLimit(1)
                                    PxIcon("chevron-down", color: Theme.mutedFg)
                                        .rotationEffect(.degrees(collapsed.contains(group.roomId) ? 0 : 180))
                                }
                            }
                            .buttonStyle(.plain)
                            Spacer(minLength: 0)
                            PxButton(sending == group.roomId ? "Sharing..." : "Share all", fill: false, isEnabled: sending == nil) {
                                share(group.roomId, group.requests.map(\.request))
                            }
                        }
                        if !collapsed.contains(group.roomId) {
                            ForEach(group.requests) { request in
                                RequestRow(name: request.displayName.isEmpty ? String(request.device.prefix(8)) : request.displayName,
                                           label: "Share", busyLabel: "Sharing...", busy: sending == request.request,
                                           isEnabled: sending == nil, act: { share(request.request, [request.request]) }) {
                                    Text("\(String(request.device.prefix(8))) · \(ago(request.receivedAt))")
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(Theme.mutedFg)
                                }
                                .padding(.leading, 8)
                            }
                        }
                    }
                    if groups.isEmpty {
                        Text("No pending requests.").font(Theme.font(14)).foregroundStyle(Theme.mutedFg)
                    }
                }
            }
            .frame(maxHeight: 320)
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
        }
        .task { await service.loadUnlockRequests(spaceId: spaceId) }
    }

    private func ago(_ ms: UInt64) -> String {
        let minutes = Int((Date().timeIntervalSince1970 * 1000 - Double(ms)) / 60000)
        if minutes < 1 { return "just now" }
        if minutes < 60 { return "\(minutes) min ago" }
        return "\(minutes / 60) h ago"
    }

    private func share(_ key: String, _ requests: [String]) {
        guard sending == nil else { return }
        error = nil
        sending = key
        Task {
            do { try await service.shareUnlock(spaceId: spaceId, requests: requests) }
            catch { self.error = error.blabberMessage }
            sending = nil
        }
    }
}

/// The admin approves a relay by its endpoint id (`AddRelayDialog.vue`).
private struct AddRelayForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String

    @State private var endpoint = ""
    @State private var name = ""
    @State private var busy = false
    @State private var approved = false
    @State private var copied = false
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Run blabber-root, paste the endpoint id it shows and give a name. Members then sync through it. it can not read anything.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            VStack(alignment: .leading, spacing: 8) {
                PxLabel("Root node endpoint id")
                PxTextField(placeholder: "Endpoint id", text: $endpoint)
                PxLabel("Name")
                PxTextField(placeholder: "root", text: $name, submitLabel: .go, onSubmit: approve)
            }
            if approved || copied {
                Text((approved ? "Approved. " : "") + (copied ? "Root node invite copied, add it to the root node's config." : ""))
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
            }
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            HStack(spacing: 8) {
                PxButton("Copy root node invite", isEnabled: !busy) { Task { await copyInvite() } }
                if !approved {
                    PxButton(busy ? "Approving..." : "Approve and copy invite", isEnabled: !busy, action: approve)
                }
            }
        }
    }

    private func approve() {
        guard !busy, !approved else { return }
        error = nil
        let endpoint = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !endpoint.isEmpty, !name.isEmpty else { error = "Enter the endpoint id and a name."; return }
        busy = true
        Task {
            do {
                try await service.approveRelay(spaceId: spaceId, endpoint: endpoint, name: name)
                approved = true
            } catch {
                self.error = error.blabberMessage
                busy = false
                return
            }
            busy = false
            await copyInvite()
        }
    }

    private func copyInvite() async {
        do {
            UIPasteboard.general.string = try await service.getRelayInvite(spaceId: spaceId)
            copied = true
        } catch {
            self.error = error.blabberMessage
        }
    }
}

/// A space that could not be loaded on this device (`BrokenSpaceDialog.vue`).
private struct BrokenSpaceForm: View {
    @EnvironmentObject var service: BlabberService
    let broken: BrokenSpaceFfi
    let close: () -> Void

    @State private var busy = false
    @State private var confirmRemove = false
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("The space couldnt be opened correctly, check out the error below.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                Text(broken.error)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(Theme.mutedFg)
                    .textSelection(.enabled)
                if broken.admin {
                    Text("This device is the space admin, the space will be left without one for good.")
                        .font(Theme.font(14))
                        .foregroundStyle(Theme.destructive)
                } else {
                    Text("The space and its history will be removed from this device, you will need to be admitted again.")
                        .font(Theme.font(14))
                        .foregroundStyle(Theme.mutedFg)
                }
                Text("If the space still works on another device restored from the same backup, removing or rejoining it here also removes it there, because both use the same device key.")
                    .font(Theme.font(14))
                    .foregroundStyle(Theme.mutedFg)
                if let error {
                    Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
                }
                HStack(spacing: 8) {
                    PxButton(frame: "button", isEnabled: !busy, action: remove) {
                        Text(confirmRemove ? "Remove for good" : "Remove")
                    }
                    if !broken.admin {
                        PxButton(busy ? "Working..." : "Rejoin", isEnabled: !busy, action: rejoin)
                    }
                }
            }
        }
        .frame(maxHeight: 460)
    }

    private func remove() {
        if broken.admin && !confirmRemove {
            confirmRemove = true
            return
        }
        error = nil
        busy = true
        Task {
            do {
                try await service.removeBrokenSpace(spaceId: broken.id)
                close()
            } catch {
                self.error = error.blabberMessage
            }
            busy = false
        }
    }

    private func rejoin() {
        error = nil
        busy = true
        Task {
            do {
                _ = try await service.rejoinBrokenSpace(spaceId: broken.id)
                close()
            } catch {
                self.error = error.blabberMessage
            }
            busy = false
        }
    }
}
