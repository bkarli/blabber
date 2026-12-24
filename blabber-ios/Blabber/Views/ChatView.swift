import SwiftUI
import PhotosUI
import UniformTypeIdentifiers

/// A text room (mockup pages 4 and 5): header, message list, input bar, and
/// the members drawer. Mirrors `ChatHeader` + `MessageList` + `MessageInput` +
/// `MemberList`.
struct ChatView: View {
    @EnvironmentObject var service: BlabberService
    @Environment(\.dismiss) private var dismiss
    let spaceId: String
    let roomId: String
    let roomName: String

    @State private var draft = ""
    @State private var sending = false
    @State private var photoItem: PhotosPickerItem?
    @State private var showPhotoPicker = false
    @State private var showFileImporter = false
    @State private var showMembers = false
    @State private var memberAction: MemberViewFfi?
    @State private var promoting: MemberViewFfi?
    @State private var lightbox: UIImage?
    @State private var showArchiveDetails = false
    @State private var showRemove = false
    @State private var archiveBusy = false
    @State private var archiveError: String?
    /// Bumped to make the message list jump to the newest message.
    @State private var scrollToBottom = 0

    private var archive: ArchiveViewFfi? { service.archivesByRoom[roomId] }
    private var messages: [MessageViewFfi] { archive?.hidesHistory == true ? [] : service.messages(roomId) }
    private var blocked: String? { archive?.inputBlockedText }

    var body: some View {
        ZStack {
            VStack(spacing: 0) {
                header
                PxLine()
                MessageList(spaceId: spaceId, roomId: roomId, messages: messages,
                            emptyText: archive?.hidesHistory == true ? archiveLockedText : "No messages yet. Say hello!",
                            emptyIcon: archive?.hidesHistory == true ? "eye-off" : nil,
                            scrollToBottom: scrollToBottom, openImage: openImage)
                    .background(Theme.chat)
                PxLine()
                inputBar
            }
            .pxFrame("segment")
            .padding(.horizontal, 6)
            // Stay inside the bottom safe area: closer to the edge, the
            // iPhone's rounded display corners cut off the panel corners.
            .padding(.bottom, 6)

            PxDrawer(isPresented: $showMembers) {
                let count = service.members(spaceId).filter { !$0.isRelay }.count
                let relays = service.members(spaceId).filter { $0.isRelay }.count
                SectionTitle(text: "\(count) Members" + (relays > 0 ? " · \(relays) Root Node\(relays > 1 ? "s" : "")" : ""),
                             color: Theme.title)
            } content: {
                MemberList(spaceId: spaceId, act: { memberAction = $0 }, promote: { promoting = $0 })
            }

            if let lightbox {
                ZStack {
                    Color.black.opacity(0.8).ignoresSafeArea()
                    Image(uiImage: lightbox)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .padding(2)
                        .pxFrame("media")
                        .padding(16)
                }
                .onTapGesture { self.lightbox = nil }
                .transition(.opacity)
            }
        }
        .background(Theme.chat.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        .task {
            await service.setActiveRoom(spaceId: spaceId, roomId: roomId)
            await service.loadMessages(spaceId: spaceId, roomId: roomId)
            if ProcessInfo.processInfo.environment["BLABBER_UITEST_SCREEN"] == "members" {
                try? await Task.sleep(nanoseconds: 300_000_000)
                showMembers = true
            }
        }
        .onDisappear { Task { await service.leaveActiveRoom(roomId) } }
        .onChange(of: archive?.status) { _, _ in archiveError = nil }
        .pxDialog(isPresented: memberActionBinding, title: memberAction.map { $0.isRelay ? "Remove root node \"\($0.displayName)\"?" : "Remove \"\($0.displayName)\"?" } ?? "") {
            if let member = memberAction {
                MemberActionForm(spaceId: spaceId, member: member) { memberAction = nil }
                    .id(member.authorId)
            }
        }
        .pxDialog(isPresented: promotingBinding, title: promoting.map { "Make \"\($0.displayName)\" admin?" } ?? "") {
            if let member = promoting {
                PromoteForm(spaceId: spaceId, member: member) { promoting = nil }
                    .id(member.authorId)
            }
        }
        .pxDialog(isPresented: $showArchiveDetails, title: roomName) {
            if let archive {
                ArchiveDetails(spaceId: spaceId, archive: archive)
            }
        }
        .pxDialog(isPresented: $showRemove, title: "Private rooms") {
            PrivateRoomsForm(spaceId: spaceId, roomId: roomId) { showRemove = false }
        }
        .photosPicker(isPresented: $showPhotoPicker, selection: $photoItem, matching: .images)
        .onChange(of: photoItem) { _, item in Task { await attach(item) } }
        .fileImporter(isPresented: $showFileImporter, allowedContentTypes: [.item]) { result in
            if case let .success(url) = result { Task { await attachFile(url) } }
        }
    }

    private var memberActionBinding: Binding<Bool> {
        Binding(get: { memberAction != nil }, set: { if !$0 { memberAction = nil } })
    }

    private var promotingBinding: Binding<Bool> {
        Binding(get: { promoting != nil }, set: { if !$0 { promoting = nil } })
    }

    private var header: some View {
        HStack(spacing: 0) {
            Button { dismiss() } label: {
                PxIcon("chevron-down").rotationEffect(.degrees(90))
                    .frame(width: 38, height: 44, alignment: .leading)
            }
            .buttonStyle(PxPlainPressStyle())
            .padding(.leading, 11)
            PxIcon(archive == nil ? "hash" : "lock")
                .padding(.trailing, 6)
            VStack(alignment: .leading, spacing: 0) {
                Text(roomName)
                    .font(Theme.font(20, bold: true))
                    .foregroundStyle(Theme.titleName)
                    .lineLimit(1)
                if let archive {
                    Button { showArchiveDetails = true } label: {
                        VStack(alignment: .leading, spacing: 0) {
                            HStack(spacing: 4) {
                                if let icon = archive.statusIcon {
                                    PxIcon(icon, scale: 2.0 / 3.0, color: icon == "triangle-alert" ? Theme.destructive : Theme.mutedFg)
                                }
                                Text(archive.statusText)
                                    .font(Theme.font(12))
                                    .foregroundStyle(Theme.mutedFg)
                                    .lineLimit(1)
                            }
                            if let warning = archive.warningText {
                                HStack(spacing: 4) {
                                    PxIcon("triangle-alert", scale: 2.0 / 3.0, color: Theme.destructive)
                                    Text(warning)
                                        .font(Theme.font(12))
                                        .foregroundStyle(Theme.destructive)
                                        .lineLimit(1)
                                }
                            }
                            if let archiveError {
                                Text(archiveError)
                                    .font(Theme.font(12))
                                    .foregroundStyle(Theme.destructive)
                                    .lineLimit(1)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                }
            }
            Spacer(minLength: 8)
            if let archive {
                switch archive.status {
                case .locked:
                    PxIconButton(icon: "lock-open") { toggleLock(unlock: true) }
                        .frame(width: 44, height: 44)
                        .disabled(archiveBusy)
                case .unlocking, .unlocked:
                    PxIconButton(icon: "lock") { toggleLock(unlock: false) }
                        .frame(width: 44, height: 44)
                        .disabled(archiveBusy)
                case .settingUp, .failed:
                    EmptyView()
                }
                if service.isAdmin(spaceId) {
                    PxIconButton(icon: "trash-2") { showRemove = true }
                        .frame(width: 44, height: 44)
                }
            }
            PxIconButton(icon: "users") { showMembers = true }
                .frame(width: 44, height: 44)
                .padding(.trailing, 5)
        }
        .frame(height: 60)
    }

    private var inputBar: some View {
        HStack(alignment: .bottom, spacing: 0) {
            PxIconButton(icon: "image") { showPhotoPicker = true }
                .frame(width: 44, height: 44)
                .disabled(sending || blocked != nil)
            PxIconButton(icon: "paperclip") { showFileImporter = true }
                .frame(width: 44, height: 44)
                .disabled(sending || blocked != nil)
            PxTextField(placeholder: blocked ?? "", text: $draft, maxLines: 3, submitLabel: .send, onSubmit: send,
                        onFocusChange: { if $0 { scrollToBottom += 1 } })
                .padding(.leading, 3)
                .padding(.trailing, 6)
                .disabled(blocked != nil)
            Button(action: send) {
                PxIcon("send", color: Theme.primaryFg)
            }
            .buttonStyle(PxButtonStyle(frame: "sendbutton", sound: false))
            .disabled(sending || blocked != nil)
            .padding(.trailing, 9)
        }
        .padding(.leading, 6)
        .padding(.vertical, 14)
        .frame(minHeight: 76)
    }

    private func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !sending, blocked == nil else { return }
        draft = ""
        Task { await service.sendMessage(spaceId: spaceId, roomId: roomId, content: text) }
    }

    private func toggleLock(unlock: Bool) {
        guard !archiveBusy else { return }
        archiveBusy = true
        archiveError = nil
        Task {
            do {
                if unlock {
                    try await service.requestUnlock(spaceId: spaceId, roomId: roomId)
                } else {
                    try await service.lockArchive(spaceId: spaceId, roomId: roomId)
                }
            } catch {
                archiveError = error.blabberMessage
            }
            archiveBusy = false
        }
    }

    private func openImage(_ mediaKey: String) {
        Task {
            if let data = await service.getMedia(spaceId: spaceId, roomId: roomId, mediaKey: mediaKey),
               let img = UIImage(data: data) {
                withAnimation { lightbox = img }
            }
        }
    }

    private func attach(_ item: PhotosPickerItem?) async {
        guard let item else { return }
        sending = true
        defer { sending = false; photoItem = nil }
        if let data = try? await item.loadTransferable(type: Data.self) {
            let type = item.supportedContentTypes.first
            let ext = type?.preferredFilenameExtension ?? "jpg"
            let mime = type?.preferredMIMEType ?? "image/jpeg"
            await service.sendImage(spaceId: spaceId, roomId: roomId, filename: "image.\(ext)", mime: mime, data: data)
        }
    }

    private func attachFile(_ url: URL) async {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let data = try? Data(contentsOf: url) else { return }
        sending = true
        defer { sending = false }
        let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
        await service.sendFile(spaceId: spaceId, roomId: roomId, filename: url.lastPathComponent, mime: mime, data: data)
    }
}

let archiveLockedText = "This private room is locked. Unlock it to read and write."

extension ArchiveViewFfi {
    var statusText: String {
        switch status {
        case .settingUp: return "Setting up, waiting for every member to come online"
        case .failed: return "Key setup failed, ask the admin to create a new room"
        case .locked: return "History locked"
        case .unlocking(let approvals, let needed): return "Unlocking \(approvals) of \(needed)"
        case .unlocked: return "Unlocked"
        }
    }

    var statusIcon: String? {
        switch status {
        case .settingUp, .unlocking: return "hourglass"
        case .failed: return "triangle-alert"
        case .locked, .unlocked: return nil
        }
    }

    var warningText: String? {
        reopenable ? nil : "Only \(available) of the \(k) needed members are left, the history can't be reopened"
    }

    var hidesHistory: Bool {
        switch status {
        case .locked, .unlocking: return true
        case .settingUp, .failed, .unlocked: return false
        }
    }

    var inputBlockedText: String? {
        switch status {
        case .locked: return archiveLockedText
        case .settingUp, .failed, .unlocking: return statusText
        case .unlocked: return nil
        }
    }
}

private struct ArchiveDetails: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let archive: ArchiveViewFfi

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(archive.statusText).font(Theme.font(15)).foregroundStyle(Theme.foreground)
            if let warning = archive.warningText {
                Text(warning).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            if let fingerprint = archive.fingerprint {
                Text("Fingerprint: \(fingerprint)")
                    .font(.system(size: 13, design: .monospaced))
                    .foregroundStyle(Theme.titleName)
                    .textSelection(.enabled)
            }
            Text("Members: " + archive.shareholders.map { service.displayName(spaceId: spaceId, authorId: $0) }
                    .joined(separator: ", "))
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            if case .unlocking = archive.status {
                Text("Requests expire after 24 hours, lock and unlock to ask again.")
                    .font(Theme.font(13))
                    .foregroundStyle(Theme.mutedFg)
            }
        }
    }
}

// MARK: - Messages

/// Consecutive messages by one author, shown under a single name + time header.
private struct MessageGroup: Identifiable {
    let id: String
    let author: String
    let sentAt: UInt64
    var items: [MessageViewFfi]
}

private struct MessageList: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let roomId: String
    let messages: [MessageViewFfi]
    let emptyText: String
    var emptyIcon: String? = nil
    let scrollToBottom: Int
    let openImage: (String) -> Void

    private var groups: [MessageGroup] {
        var out: [MessageGroup] = []
        for m in messages {
            if let last = out.last, last.author == m.author {
                out[out.count - 1].items.append(m)
            } else {
                out.append(MessageGroup(id: m.id, author: m.author, sentAt: m.sentAt, items: [m]))
            }
        }
        return out
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 16) {
                    ForEach(groups) { group in
                        GroupView(spaceId: spaceId, group: group, openImage: openImage)
                            .id(group.id)
                    }
                    if messages.isEmpty {
                        VStack(spacing: 8) {
                            if let emptyIcon { PxIcon(emptyIcon, scale: 2, color: Theme.mutedFg) }
                            Text(emptyText)
                                .font(Theme.font(15))
                                .foregroundStyle(Theme.mutedFg)
                                .multilineTextAlignment(.center)
                        }
                        .padding(.vertical, 32)
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .padding(.leading, 10)
                .padding(.trailing, 12)
                .padding(.top, 19)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: messages.count) { _, _ in
                withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: scrollToBottom) { _, _ in
                // Once immediately, and again after the keyboard has finished
                // sliding in and shrunk the list.
                withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
                Task {
                    try? await Task.sleep(nanoseconds: 350_000_000)
                    withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
                }
            }
            .onAppear { proxy.scrollTo("bottom", anchor: .bottom) }
        }
    }
}

private struct GroupView: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let group: MessageGroup
    let openImage: (String) -> Void

    private var own: Bool { service.member(spaceId: spaceId, authorId: group.author)?.isMe ?? false }

    var body: some View {
        HStack(alignment: .bottom, spacing: 8) {
            if own { Spacer(minLength: 40) } else { avatar }
            VStack(alignment: own ? .trailing : .leading, spacing: 8) {
                HStack(alignment: .firstTextBaseline, spacing: 7) {
                    Text(service.displayName(spaceId: spaceId, authorId: group.author))
                        .font(Theme.font(15, bold: true))
                        .foregroundStyle(own ? Theme.titleYou : Theme.titleName)
                    Text(Self.time(group.sentAt))
                        .font(Theme.font(13))
                        .foregroundStyle(Theme.mutedFg)
                }
                .padding(.bottom, 5)
                ForEach(group.items) { msg in
                    MessageContentView(message: msg, own: own, openImage: openImage)
                }
            }
            if own { avatar } else { Spacer(minLength: 40) }
        }
    }

    private var avatar: some View {
        let name = service.member(spaceId: spaceId, authorId: group.author)?.displayName
            ?? service.displayName(spaceId: spaceId, authorId: group.author)
        return PxAvatar(text: initials(name), own: own, size: 36, fontSize: 14)
    }

    private static let formatter: DateFormatter = {
        let f = DateFormatter()
        f.timeStyle = .short
        f.dateStyle = .none
        return f
    }()

    static func time(_ ms: UInt64) -> String {
        formatter.string(from: Date(timeIntervalSince1970: TimeInterval(ms) / 1000))
    }
}

private struct MessageContentView: View {
    let message: MessageViewFfi
    let own: Bool
    let openImage: (String) -> Void

    var body: some View {
        switch message.content {
        case .text(let text):
            Text(text)
                .font(Theme.font(16))
                .foregroundStyle(own ? Theme.primaryFg : Theme.foreground)
                .textSelection(.enabled)
                .pxFrame(own ? "ownbubble" : "bubble")
                .frame(maxWidth: 280, alignment: own ? .trailing : .leading)
        case .image(let filename, _, let thumbnailBase64, let mediaKey):
            Group {
                if let data = Data(base64Encoded: thumbnailBase64), let ui = UIImage(data: data) {
                    Image(uiImage: ui)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(maxWidth: 220, maxHeight: 220)
                } else {
                    Text(filename).font(Theme.font(15)).foregroundStyle(Theme.foreground)
                }
            }
            .pxFrame(own ? "ownmedia" : "media")
            .onTapGesture { openImage(mediaKey) }
        case .file(let filename, _, let size, _):
            HStack(spacing: 8) {
                PxIcon("file", color: own ? Theme.primaryFg : Theme.foreground)
                    .opacity(0.7)
                VStack(alignment: .leading, spacing: 2) {
                    Text(filename).font(Theme.font(15, bold: true)).lineLimit(1)
                    Text(String(format: "%.1f KB", Double(size) / 1024))
                        .font(Theme.font(13))
                        .opacity(0.7)
                }
            }
            .foregroundStyle(own ? Theme.primaryFg : Theme.foreground)
            .pxFrame(own ? "ownbubble" : "bubble")
        }
    }
}

// MARK: - Members

/// Members of a space (mockup page 5), sorted people first, relays last.
private struct MemberList: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let act: (MemberViewFfi) -> Void
    let promote: (MemberViewFfi) -> Void

    private var members: [MemberViewFfi] {
        service.members(spaceId).sorted {
            if $0.isRelay != $1.isRelay { return !$0.isRelay }
            return $0.displayName.localizedCaseInsensitiveCompare($1.displayName) == .orderedAscending
        }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(members, id: \.authorId) { m in
                    HStack(spacing: 12) {
                        ZStack(alignment: .bottomTrailing) {
                            if m.isRelay {
                                PxIcon("server", color: Theme.mutedFg)
                                    .frame(width: 44, height: 44)
                                    .pxFrame("avatar")
                            } else {
                                PxAvatar(text: initials(m.displayName), size: 44, fontSize: 14)
                            }
                            StatusDot(member: m)
                                .offset(x: 4, y: 4)
                        }
                        (Text(m.displayName).foregroundColor(Theme.foreground)
                         + Text(m.isMe ? " (you)" : m.isRelay ? " (root node)" : "").foregroundColor(m.isMe ? Theme.titleYou : Theme.primary)
                         + Text(service.isSpaceAdmin(spaceId, authorId: m.authorId) ? " (admin)" : "").foregroundColor(Theme.titleSpace))
                            .font(Theme.font(17))
                            .lineLimit(1)
                        Spacer(minLength: 0)
                        if service.isAdmin(spaceId) && !service.isSpaceAdmin(spaceId, authorId: m.authorId) {
                            if !m.isRelay {
                                PxIconButton(icon: "crown", color: Theme.mutedFg, scale: 2.0 / 3.0) { promote(m) }
                                    .frame(width: 36, height: 36)
                            }
                            PxIconButton(icon: m.isRelay ? "trash-2" : "user-minus", color: Theme.mutedFg, scale: 2.0 / 3.0) { act(m) }
                                .frame(width: 36, height: 36)
                        }
                    }
                }
                if members.isEmpty {
                    Text("No members yet.")
                        .font(Theme.font(15))
                        .foregroundStyle(Theme.mutedFg)
                }
            }
            .padding(.leading, 16)
            .padding(.trailing, 12)
            .padding(.top, 18)
        }
    }
}

/// Hands the admin role to a member (`MemberList.vue`'s "Make admin" dialog).
private struct PromoteForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let member: MemberViewFfi
    let close: () -> Void

    @State private var busy = false
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Give that device the admin role for good.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            PxButton(busy ? "Handing over..." : "Make admin", isEnabled: !busy) {
                busy = true
                error = nil
                Task {
                    do {
                        try await service.makeAdmin(spaceId: spaceId, device: member.authorId, wait: false)
                        close()
                    } catch {
                        self.error = error.blabberMessage
                    }
                    busy = false
                }
            }
            PxButton("Cancel", isEnabled: !busy, action: close)
        }
    }
}

/// What the admin of an encrypted space can do with a member or relay
/// (`MemberList.vue`'s remove dialog).
private struct MemberActionForm: View {
    @EnvironmentObject var service: BlabberService
    let spaceId: String
    let member: MemberViewFfi
    let close: () -> Void

    @State private var busy = false
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(member.isRelay
                 ? "Members no longer list it or fetch from it first, and it can't be approved again. It keeps what it already synced."
                 : "A removed device reads nothing sent after its removal and gets no new rooms. To come back it has to ask to join again. \"All their devices\" removes every device this person was admitted with.")
                .font(Theme.font(14))
                .foregroundStyle(Theme.mutedFg)
            if let error {
                Text(error).font(Theme.font(14)).foregroundStyle(Theme.destructive)
            }
            if member.isRelay {
                destructive("Remove root node") { try await service.removeRelay(spaceId: spaceId, endpoint: member.endpointId) }
            } else {
                destructive("This device") { try await service.removeDevice(spaceId: spaceId, device: member.authorId) }
                destructive("All their devices") { try await service.removeMember(spaceId: spaceId, identity: member.endpointId) }
            }
            PxButton("Cancel", isEnabled: !busy, action: close)
        }
    }

    private func destructive(_ title: String, _ action: @escaping () async throws -> Void) -> some View {
        PxButton(frame: "button", isEnabled: !busy) {
            busy = true
            error = nil
            Task {
                do {
                    try await action()
                    close()
                } catch {
                    self.error = error.blabberMessage
                }
                busy = false
            }
        } label: {
            Text(busy ? "Removing..." : title).foregroundStyle(Theme.destructive)
        }
    }
}
