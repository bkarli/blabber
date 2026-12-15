import SwiftUI

/// A pixel icon from `Resources/icons/*.png`, rendered nearest-neighbor and
/// tinted (the icons are white-on-transparent masks, like the web app's
/// `PxIcon`). Its size is the png's size times `Theme.iconPx`, times `scale`.
struct PxIcon: View {
    let name: String
    var scale: CGFloat = 1
    var color: Color = Theme.foreground

    init(_ name: String, scale: CGFloat = 1, color: Color = Theme.foreground) {
        self.name = name
        self.scale = scale
        self.color = color
    }

    var body: some View {
        if let img = UIImage(named: name) {
            let k = Theme.iconPx * scale / img.scale
            Image(uiImage: img.withRenderingMode(.alwaysTemplate))
                .interpolation(.none)
                .resizable()
                .frame(width: img.size.width * img.scale * k, height: img.size.height * img.scale * k)
                .foregroundStyle(color)
        }
    }
}

/// A borderless icon button (the web app's `ghostbutton` PxButton): the icon in
/// a comfortable tap target, with the click sound.
struct PxIconButton: View {
    let icon: String
    var color: Color = Theme.foreground
    var scale: CGFloat = 1
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            PxIcon(icon, scale: scale, color: color)
        }
        .buttonStyle(PxPlainPressStyle())
    }
}

/// Plays the click sound on press and dims slightly, without any frame.
struct PxPlainPressStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.6 : 1)
            .contentShape(Rectangle())
            .onChange(of: configuration.isPressed) { _, pressed in
                if pressed { SoundPlayer.shared.play(.click) }
            }
    }
}
