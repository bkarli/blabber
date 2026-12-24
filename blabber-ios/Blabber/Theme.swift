import SwiftUI

/// The Blabber visual theme: the dark palette from `blabber-app/src/main.css`
/// plus the mobile metrics measured from `mockup/mobile.pdf`.
///
/// The pixel sprites only exist in their dark colors, so the app always runs in
/// dark mode (see `BlabberApp`).
enum Theme {
    /// `--px`: points per source sprite pixel for frames (9-slice sprites, lines).
    static let px: CGFloat = 2
    /// Points per source pixel for icons. The mobile mockup draws icons 1.5x
    /// larger than the desktop app (a 9x9 icon is 27pt).
    static let iconPx: CGFloat = 3

    // Colors (the `.dark` block of main.css).
    static let background = Color(Theme.hsl(228, 5.49, 17.84))   // #2B2C30
    static let foreground = Color(Theme.hsl(227, 68.25, 87.65))  // text
    static let primary    = Color(Theme.hsl(171, 46.84, 69.02))  // teal
    static let primaryFg  = Color(Theme.hsl(228, 7.69, 12.75))   // #1E1F23
    static let muted      = Color(Theme.hsl(230, 18.80, 26.08))
    static let mutedFg    = Color(Theme.hsl(228, 39.22, 80.00))  // subtext1
    static let border     = Color(Theme.hsl(231, 15.61, 33.92))
    static let destructive = Color(Theme.hsl(351, 73.91, 72.94))
    /// Chat panel / page background (#1E1F23).
    static let chat       = Color(Theme.hsl(228, 7.69, 12.75))
    /// Panel divider color (`normal_divider_*.png`, the segment outline).
    static let line       = Color(hex: 0x596F7D)
    /// Online status dot (Tailwind green-500) and relayed (orange-500) / offline (red-500).
    static let online     = Color(hex: 0x00C950)
    static let relayed    = Color(hex: 0xFF8904)
    static let offline    = Color(hex: 0xFB2C36)

    // Bold title accents (identical in both themes), from main.css.
    static let titleSpace    = Color(hex: 0xDBB597)
    static let titleRooms    = Color(hex: 0xCA97DB)
    static let titleChannels = Color(hex: 0xCA97DB)
    static let titleAudio    = Color(hex: 0xDBD18E)
    static let titleSound    = Color(hex: 0xDBA097)
    static let titleIdentity = Color(hex: 0xA197DB)
    static let titleAdmin    = Color(hex: 0xE3BE5B)
    static let title         = Color(hex: 0xC6DB97)
    static let titleName     = Color(hex: 0x97D2DB)
    static let titleYou      = Color(hex: 0xC6DB97)

    // Typography: the mockup is set in Arial.
    static func font(_ size: CGFloat, bold: Bool = false) -> Font {
        .custom(bold ? "Arial-BoldMT" : "ArialMT", fixedSize: size)
    }

    // Helpers -----------------------------------------------------------

    /// Build a UIColor from HSL (h in degrees, s/l in percent), matching CSS `hsl()`.
    static func hsl(_ h: Double, _ s: Double, _ l: Double) -> UIColor {
        let s = s / 100, l = l / 100
        let c = (1 - abs(2 * l - 1)) * s
        let hp = h / 60
        let x = c * (1 - abs(hp.truncatingRemainder(dividingBy: 2) - 1))
        var (r, g, b): (Double, Double, Double)
        switch hp {
        case 0..<1: (r, g, b) = (c, x, 0)
        case 1..<2: (r, g, b) = (x, c, 0)
        case 2..<3: (r, g, b) = (0, c, x)
        case 3..<4: (r, g, b) = (0, x, c)
        case 4..<5: (r, g, b) = (x, 0, c)
        default:    (r, g, b) = (c, 0, x)
        }
        let m = l - c / 2
        return UIColor(red: r + m, green: g + m, blue: b + m, alpha: 1)
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }
}

/// Two-letter initials for avatars, ported from `initials()` in `lib/utils.ts`.
func initials(_ name: String) -> String {
    let words = name.split(whereSeparator: { $0.isWhitespace })
    guard let first = words.first else { return "??" }
    if words.count == 1 { return String(first.prefix(2)).uppercased() }
    return (String(first.prefix(1)) + String(words[1].prefix(1))).uppercased()
}
