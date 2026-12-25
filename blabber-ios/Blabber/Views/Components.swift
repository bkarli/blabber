import SwiftUI

/// Square pixel avatar with initials (shadcn `Avatar` + the `avatar` /
/// `ownavatar` frames).
struct PxAvatar: View {
    let text: String
    var own = false
    var size: CGFloat = 36
    var fontSize: CGFloat = 14
    var bold = false

    var body: some View {
        Text(text)
            .font(Theme.font(fontSize, bold: bold))
            .foregroundStyle(own ? Theme.primaryFg : Theme.foreground)
            .lineLimit(1)
            .minimumScaleFactor(0.5)
            .frame(width: size, height: size)
            .pxFrame(own ? "ownavatar" : "avatar")
    }
}

/// Member presence dot: green direct, orange relayed, red offline; ringed in
/// the panel color like the web app's `border-2 border-sidebar`.
struct StatusDot: View {
    let member: MemberViewFfi

    var body: some View {
        PixelDot(color: color)
    }

    private var color: Color {
        if !member.online { return Theme.offline }
        return member.connection == .relayed ? Theme.relayed : Theme.online
    }
}

struct PixelDot: View {
    let color: Color

    private static let cells = [(1, 0), (2, 0), (0, 1), (1, 1), (2, 1), (3, 1), (0, 2), (1, 2), (2, 2), (3, 2), (1, 3), (2, 3)]

    var body: some View {
        Canvas { context, _ in
            for (x, y) in Self.cells {
                let rect = CGRect(x: CGFloat(x) * Theme.px, y: CGFloat(y) * Theme.px, width: Theme.px, height: Theme.px)
                context.fill(Path(rect), with: .color(color))
            }
        }
        .frame(width: 4 * Theme.px, height: 4 * Theme.px)
    }
}

/// Uppercase section heading (ROOMS / CHANNELS / N MEMBERS).
struct SectionTitle: View {
    let text: String
    let color: Color
    var size: CGFloat = 14

    var body: some View {
        Text(text.uppercased())
            .font(Theme.font(size, bold: true))
            .tracking(0.6)
            .foregroundStyle(color)
            .lineLimit(1)
    }
}

// MARK: - Dialog

extension View {
    /// A centered pixel-panel dialog over a dimmed backdrop (shadcn `Dialog`
    /// with the `panel` frame): title in the title color and a close button.
    func pxDialog<Content: View>(isPresented: Binding<Bool>, title: String,
                                 @ViewBuilder content: @escaping () -> Content) -> some View {
        overlay {
            if isPresented.wrappedValue {
                PxDialog(isPresented: isPresented, title: title, content: content)
            }
        }
        .animation(.easeOut(duration: 0.15), value: isPresented.wrappedValue)
    }
}

private struct PxDialog<Content: View>: View {
    @Binding var isPresented: Bool
    let title: String
    @ViewBuilder let content: () -> Content

    var body: some View {
        ZStack {
            Color.black.opacity(0.5)
                .ignoresSafeArea()
                .onTapGesture { isPresented = false }
            VStack(alignment: .leading, spacing: 16) {
                HStack(alignment: .top) {
                    Text(title)
                        .font(Theme.font(18, bold: true))
                        .foregroundStyle(Theme.title)
                    Spacer(minLength: 12)
                    PxIconButton(icon: "x", color: Theme.mutedFg, scale: 2.0 / 3.0) { isPresented = false }
                }
                content()
            }
            .padding(22)
            .frame(maxWidth: .infinity, alignment: .leading)
            .pxFrame("panel")
            .padding(.horizontal, 16)
            .frame(maxWidth: 440)
        }
        .transition(.opacity)
    }
}

// MARK: - Drawer

/// A right-side drawer over a dimmed backdrop (mockup page 5): a segment frame
/// with a 60pt header (title + close) and a divider, like the members list.
struct PxDrawer<Header: View, Content: View>: View {
    @Binding var isPresented: Bool
    @ViewBuilder let header: () -> Header
    @ViewBuilder let content: () -> Content

    var body: some View {
        ZStack(alignment: .trailing) {
            if isPresented {
                Color.black.opacity(0.25)
                    .ignoresSafeArea()
                    .onTapGesture { isPresented = false }
                    .transition(.opacity)

                VStack(spacing: 0) {
                    HStack(spacing: 8) {
                        header()
                        Spacer(minLength: 0)
                        PxIconButton(icon: "x") { isPresented = false }
                            .frame(width: 44, height: 44)
                    }
                    .padding(.leading, 17)
                    .padding(.trailing, 4)
                    .frame(height: 60)
                    PxLine()
                    content()
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                }
                .pxFrame("segment")
                .frame(width: 296)
                .padding(.trailing, 6)
                .padding(.bottom, 6)
                .transition(.move(edge: .trailing))
            }
        }
        .animation(.easeOut(duration: 0.22), value: isPresented)
    }
}

/// An empty-state block: icon in an avatar frame plus a muted message.
struct EmptyState: View {
    let icon: String
    let text: String

    var body: some View {
        VStack(spacing: 12) {
            PxIcon(icon, scale: 4.0 / 3.0, color: Theme.mutedFg)
                .frame(width: 64, height: 64)
                .pxFrame("avatar")
            Text(text)
                .font(Theme.font(15))
                .foregroundStyle(Theme.mutedFg)
                .multilineTextAlignment(.center)
        }
        .padding(24)
    }
}
