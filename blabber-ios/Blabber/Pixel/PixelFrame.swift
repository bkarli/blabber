import SwiftUI
import UIKit

/// Visual state of a pixel frame. Mirrors `PxState` in `pixel-ui.ts`.
/// (iOS has no hover; `hovered` is reused for `selected` fallbacks.)
enum PxState: String {
    case normal, hovered, clicked, disabled, selected, focused

    /// Source-filename token for this state (files use `pressed` for `clicked`).
    var token: String { self == .clicked ? "pressed" : rawValue }
}

/// Four-sided inset in *source sprite pixels* (order mirrors CSS: top,right,bottom,left).
struct PxInsets {
    var t: CGFloat = 0, r: CGFloat = 0, b: CGFloat = 0, l: CGFloat = 0
    init(_ t: CGFloat, _ r: CGFloat, _ b: CGFloat, _ l: CGFloat) { (self.t, self.r, self.b, self.l) = (t, r, b, l) }
    init() {}
}

/// A 9-slice frame definition, ported from `FRAMES` in `pixel-ui.ts`.
struct FrameDef {
    var sprite: String?              // sprite name if different from the frame name
    var stateAliases: [PxState: PxState] = [:]
    var slice = PxInsets()
    var padding = PxInsets()
    var minHeight: CGFloat?
    var height: CGFloat?
    var size: CGSize?
    var shift: [PxState: CGFloat] = [:]

    /// Resolve the sprite state actually drawn for a requested state, applying
    /// aliases and the same fallbacks as `drawnState()` in pixel-ui.ts.
    func drawnState(for state: PxState, spriteName: String) -> PxState {
        let want = stateAliases[state] ?? state
        if PixelSprite.exists(frame: spriteName, state: want) { return want }
        if state == .selected { return drawnState(for: .hovered, spriteName: spriteName) }
        return stateAliases[.normal] ?? .normal
    }
}

/// Frame registry, ported from `FRAMES` in `pixel-ui.ts` with the mobile
/// metrics measured from the mockup (taller 27px buttons, 26px fields, ...).
enum Frames {
    static let all: [String: FrameDef] = [
        // The button sprites are 20px tall with 10/10 caps in the web app; on
        // iOS the stretched row must be one without stray shading pixels
        // (row 10 has a lone dark pixel that would become a vertical seam), so
        // the caps are 8/11 and row 8 stretches.
        "button": FrameDef(slice: PxInsets(8, 9, 11, 6), padding: PxInsets(1, 5, 5, 5),
                           height: 27, shift: [.hovered: 1, .clicked: 3]),
        "bigbutton": FrameDef(sprite: "button", slice: PxInsets(8, 9, 11, 6), padding: PxInsets(1, 5, 5, 5),
                              height: 34, shift: [.hovered: 1, .clicked: 3]),
        "tab": FrameDef(sprite: "button", stateAliases: [.selected: .clicked],
                        slice: PxInsets(8, 9, 11, 6), padding: PxInsets(1, 5, 5, 5),
                        height: 27, shift: [.hovered: 1, .clicked: 3]),
        "spacebutton": FrameDef(sprite: "button", stateAliases: [.selected: .clicked],
                                slice: PxInsets(8, 9, 11, 6), padding: PxInsets(1, 0, 5, 0),
                                size: CGSize(width: 24, height: 27), shift: [.hovered: 1, .clicked: 3]),
        "ghostbutton": FrameDef(stateAliases: [.clicked: .hovered], padding: PxInsets(),
                                size: CGSize(width: 12, height: 12)),
        "ghostrow": FrameDef(sprite: "ghostbutton", stateAliases: [.clicked: .hovered],
                             slice: PxInsets(3, 3, 3, 3), padding: PxInsets(0, 5, 0, 5), height: 24),
        "bubble": FrameDef(slice: PxInsets(1, 1, 1, 1), padding: PxInsets(6, 7, 6, 7)),
        "ownbubble": FrameDef(slice: PxInsets(1, 1, 1, 1), padding: PxInsets(6, 7, 6, 7)),
        "media": FrameDef(sprite: "bubble", slice: PxInsets(1, 1, 1, 1), padding: PxInsets(1, 1, 1, 1)),
        "ownmedia": FrameDef(sprite: "ownbubble", slice: PxInsets(1, 1, 1, 1), padding: PxInsets(1, 1, 1, 1)),
        "avatar": FrameDef(sprite: "bubble", slice: PxInsets(1, 1, 1, 1)),
        "ownavatar": FrameDef(sprite: "ownbubble", slice: PxInsets(1, 1, 1, 1)),
        "select": FrameDef(slice: PxInsets(3, 3, 3, 3), padding: PxInsets(3, 8, 3, 8), height: 26),
        "selectlist": FrameDef(slice: PxInsets(3, 3, 3, 3), padding: PxInsets(2, 2, 2, 2)),
        "panel": FrameDef(slice: PxInsets(3, 4, 4, 3)),
        "segment": FrameDef(slice: PxInsets(3, 3, 3, 3), padding: PxInsets(1, 1, 1, 1)),
        "chatsegment": FrameDef(slice: PxInsets(3, 3, 3, 3), padding: PxInsets(1, 1, 1, 1)),
        "text": FrameDef(slice: PxInsets(3, 3, 3, 3), padding: PxInsets(3, 8, 3, 8), height: 26),
        // `text` that grows with its content (wrapping inputs), never below one line.
        "textgrow": FrameDef(sprite: "text", slice: PxInsets(3, 3, 3, 3), padding: PxInsets(3, 8, 3, 8), minHeight: 26),
        "textarea": FrameDef(sprite: "text", slice: PxInsets(3, 3, 3, 3), padding: PxInsets(5, 8, 5, 8)),
        "sendbutton": FrameDef(stateAliases: [.disabled: .clicked], padding: PxInsets(6, 0, 9.5, 0),
                               size: CGSize(width: 23, height: 29), shift: [.hovered: 1, .clicked: 3]),
    ]
}

/// Loads and caches pixel sprites, scaled so 1 source pixel == `Theme.px` points
/// and rendered with nearest-neighbor (matching `image-rendering: pixelated`).
enum PixelSprite {
    private static var cache: [String: UIImage?] = [:]

    private static func key(_ frame: String, _ state: PxState) -> String { "\(frame)_\(state.token)" }

    static func exists(frame: String, state: PxState) -> Bool { image(frame: frame, state: state) != nil }

    static func image(frame: String, state: PxState) -> UIImage? {
        let name = key(frame, state)
        if let cached = cache[name] { return cached }
        let base = UIImage(named: name)
        // Re-tag at scale 1/px so point size == pixelSize * px (crisp 2x pixel art).
        let scaled = base?.cgImage.map { UIImage(cgImage: $0, scale: 1 / Theme.px, orientation: .up) }
        cache[name] = scaled
        return scaled
    }
}

/// Background view drawing a frame's sprite as a stretchable 9-slice.
private struct PxFrameBackground: View {
    let spriteName: String
    let state: PxState
    let slice: PxInsets

    var body: some View {
        if let img = PixelSprite.image(frame: spriteName, state: state) {
            Image(uiImage: img)
                .interpolation(.none)
                .resizable(capInsets: EdgeInsets(
                    top: Theme.px * slice.t,
                    leading: Theme.px * slice.l,
                    bottom: Theme.px * slice.b,
                    trailing: Theme.px * slice.r
                ), resizingMode: .stretch)
        } else {
            Color.clear
        }
    }
}

extension View {
    /// Wrap this view in the named pixel frame (9-slice background + padding +
    /// per-state vertical "shift", mirroring `frameStyle()` in pixel-ui.ts).
    func pxFrame(_ name: String, state: PxState = .normal) -> some View {
        modifier(PxFrameModifier(name: name, state: state))
    }
}

private struct PxFrameModifier: ViewModifier {
    let name: String
    let state: PxState

    func body(content: Content) -> some View {
        let def = Frames.all[name] ?? FrameDef()
        let spriteName = def.sprite ?? name
        let drawn = def.drawnState(for: state, spriteName: spriteName)
        let dy = def.shift[drawn] ?? 0
        let px = Theme.px

        return content
            .padding(.top, px * (def.padding.t + dy))
            .padding(.trailing, px * def.padding.r)
            .padding(.bottom, px * (def.padding.b - dy))
            .padding(.leading, px * def.padding.l)
            .modifier(SizeModifier(def: def, px: px))
            .background(PxFrameBackground(spriteName: spriteName, state: drawn, slice: def.slice))
    }
}

/// Applies a frame's fixed size / height / minHeight (in px-scaled points).
private struct SizeModifier: ViewModifier {
    let def: FrameDef
    let px: CGFloat

    func body(content: Content) -> some View {
        if let s = def.size {
            content.frame(width: px * s.width, height: px * s.height)
        } else if let h = def.height {
            content.frame(height: px * h)
        } else if let mh = def.minHeight {
            content.frame(minHeight: px * mh)
        } else {
            content
        }
    }
}

/// A 1-art-px panel divider (`normal_divider_h/v.png`, plain #596F7D), the
/// counterpart of the web app's `px-line-*` utilities.
struct PxLine: View {
    var vertical = false

    var body: some View {
        Theme.line
            .frame(width: vertical ? Theme.px : nil, height: vertical ? nil : Theme.px)
    }
}
