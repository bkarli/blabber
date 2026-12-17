import SwiftUI

/// Fullscreen voice call (mockup page 6), ported from `CallFullscreen.vue`:
/// Minimize top-right, participants centered, mute + hang-up at the bottom.
struct CallFullscreenView: View {
    @EnvironmentObject var service: BlabberService
    let call: CallStateFfi

    private var participants: [String] { service.participantsByRoom[call.roomId] ?? [] }

    var body: some View {
        ZStack {
            Theme.background.ignoresSafeArea()

            // Participants, centered on the screen.
            ScrollView {
                VStack(spacing: 24) {
                    CenteredFlow(spacing: 24) {
                        ForEach(participants, id: \.self) { pid in
                            let member = service.members(call.spaceId).first { $0.endpointId == pid }
                            let name = member?.displayName ?? service.participantName(spaceId: call.spaceId, endpointId: pid)
                            VStack(spacing: 14) {
                                PxAvatar(text: initials(name), size: 112, fontSize: 25)
                                Text(name)
                                    .font(Theme.font(16))
                                    .foregroundStyle(Theme.mutedFg)
                                    .lineLimit(1)
                                    .frame(maxWidth: 120)
                            }
                        }
                    }
                    if participants.isEmpty {
                        Text("You're the only one here.")
                            .font(Theme.font(15))
                            .foregroundStyle(Theme.mutedFg)
                    }
                }
                .padding(.horizontal, 24)
                .containerRelativeFrame(.vertical, alignment: .center)
            }
            .scrollBounceBehavior(.basedOnSize)
            .padding(.bottom, 26)

            VStack {
                Spacer()
                HStack(spacing: 18) {
                    PxButton(frame: "bigbutton", fill: false, action: { Task { await service.toggleMute() } }) {
                        PxIcon(call.muted ? "mic-off" : "mic", scale: 4.0 / 3.0,
                               color: call.muted ? Theme.destructive : Theme.foreground)
                            .frame(width: 58)
                    }
                    // Loudspeaker (lit) or earpiece like a phone call (dimmed).
                    PxButton(frame: "bigbutton", selected: service.speakerOn, fill: false,
                             action: { service.toggleSpeaker() }) {
                        PxIcon("volume-2", scale: 4.0 / 3.0,
                               color: service.speakerOn ? Theme.foreground : Theme.mutedFg.opacity(0.5))
                            .frame(width: 58)
                    }
                    .accessibilityLabel(service.speakerOn ? "Speaker on" : "Speaker off")
                    PxButton(frame: "bigbutton", fill: false, action: { Task { await service.leaveChannel() } }) {
                        PxIcon("phone-off", scale: 4.0 / 3.0, color: Theme.destructive)
                            .frame(width: 58)
                    }
                }
                .padding(.bottom, 14)
            }

            // Top bar last, so it sits above the participants scroll view
            // (which covers the whole screen and would swallow its taps).
            VStack(spacing: 0) {
                HStack {
                    Spacer()
                    PxButton(fill: false, action: { service.callMinimized = true }) {
                        HStack(spacing: 3) {
                            PxIcon("minimize-2", scale: 2.0 / 3.0)
                            Text("Minimize").font(Theme.font(16))
                        }
                        .padding(.leading, 5)
                        .padding(.trailing, 9)
                    }
                }
                .padding(.trailing, 16)
                .padding(.top, 5)
                Spacer()
            }
        }
        .transition(.opacity)
    }
}

/// The minimized, draggable call pill (`CallMinimizedPill.vue`).
struct CallPillView: View {
    @EnvironmentObject var service: BlabberService
    let call: CallStateFfi

    @State private var offset: CGSize = .zero
    @GestureState private var drag: CGSize = .zero

    private var participants: [String] { service.participantsByRoom[call.roomId] ?? [] }

    var body: some View {
        VStack {
            Spacer()
            HStack(spacing: 12) {
                HStack(spacing: 10) {
                    PxIcon("grip-vertical", color: Theme.mutedFg.opacity(0.6))
                    HStack(spacing: -14) {
                        ForEach(participants.prefix(3), id: \.self) { pid in
                            PxAvatar(text: initials(service.members(call.spaceId).first { $0.endpointId == pid }?.displayName
                                                    ?? service.participantName(spaceId: call.spaceId, endpointId: pid)),
                                     size: 44, fontSize: 14)
                        }
                    }
                    if participants.count > 3 {
                        Text("+\(participants.count - 3)").font(Theme.font(14)).foregroundStyle(Theme.mutedFg)
                    }
                    if participants.isEmpty {
                        Text("Call").font(Theme.font(14)).foregroundStyle(Theme.mutedFg)
                    }
                }
                .contentShape(Rectangle())
                .gesture(
                    DragGesture()
                        .updating($drag) { value, state, _ in state = value.translation }
                        .onEnded { value in
                            offset.width += value.translation.width
                            offset.height += value.translation.height
                        }
                )
                HStack(spacing: 4) {
                    PxIconButton(icon: "maximize-2", color: Theme.mutedFg) { service.callMinimized = false }
                        .frame(width: 40, height: 40)
                    PxIconButton(icon: call.muted ? "mic-off" : "mic",
                                 color: call.muted ? Theme.destructive : Theme.mutedFg) {
                        Task { await service.toggleMute() }
                    }
                    .frame(width: 40, height: 40)
                    PxIconButton(icon: "volume-2",
                                 color: service.speakerOn ? Theme.foreground : Theme.mutedFg.opacity(0.5)) {
                        service.toggleSpeaker()
                    }
                    .frame(width: 40, height: 40)
                    .accessibilityLabel(service.speakerOn ? "Speaker on" : "Speaker off")
                    PxIconButton(icon: "phone-off", color: Theme.destructive) {
                        Task { await service.leaveChannel() }
                    }
                    .frame(width: 40, height: 40)
                }
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
            .pxFrame("panel")
            .fixedSize()
            .offset(x: offset.width + drag.width, y: offset.height + drag.height)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, 24)
            .padding(.bottom, 110)
        }
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }
}

/// Wraps its children into centered rows (participant tiles).
struct CenteredFlow: Layout {
    var spacing: CGFloat = 16

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
        let height = rows.reduce(0) { $0 + $1.height } + spacing * CGFloat(max(rows.count - 1, 0))
        let width = rows.map(\.width).max() ?? 0
        return CGSize(width: proposal.width ?? width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in arrange(width: bounds.width, subviews: subviews) {
            var x = bounds.midX - row.width / 2
            for i in row.indices {
                let size = subviews[i].sizeThatFits(.unspecified)
                subviews[i].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private struct Row { var indices: [Int] = []; var width: CGFloat = 0; var height: CGFloat = 0 }

    private func arrange(width: CGFloat, subviews: Subviews) -> [Row] {
        var rows: [Row] = []
        var row = Row()
        for (i, sub) in subviews.enumerated() {
            let size = sub.sizeThatFits(.unspecified)
            let needed = row.indices.isEmpty ? size.width : row.width + spacing + size.width
            if needed > width, !row.indices.isEmpty {
                rows.append(row)
                row = Row()
            }
            row.width = row.indices.isEmpty ? size.width : row.width + spacing + size.width
            row.height = max(row.height, size.height)
            row.indices.append(i)
        }
        if !row.indices.isEmpty { rows.append(row) }
        return rows
    }
}
