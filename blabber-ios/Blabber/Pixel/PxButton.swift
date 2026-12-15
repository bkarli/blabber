import SwiftUI

/// Pixel-framed button style, the SwiftUI counterpart of `PxButton.vue`.
/// Shows the `clicked` (pressed) sprite while held, the `selected` sprite when
/// selected and the `disabled` sprite when disabled, with the per-state shift.
struct PxButtonStyle: ButtonStyle {
    var frame: String = "button"
    var selected: Bool = false
    var fill: Bool = false
    var sound: Bool = true

    func makeBody(configuration: Configuration) -> some View {
        PxButtonBody(configuration: configuration, frame: frame, selected: selected, fill: fill, sound: sound)
    }
}

private struct PxButtonBody: View {
    let configuration: ButtonStyleConfiguration
    let frame: String
    let selected: Bool
    let fill: Bool
    let sound: Bool
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        let state: PxState = !isEnabled ? .disabled
            : configuration.isPressed ? .clicked
            : selected ? .selected : .normal
        configuration.label
            .font(Theme.font(16))
            .foregroundStyle(isEnabled ? Theme.foreground : Theme.mutedFg)
            .lineLimit(1)
            .frame(maxWidth: fill ? .infinity : nil)
            .pxFrame(frame, state: state)
            .contentShape(Rectangle())
            .onChange(of: configuration.isPressed) { _, pressed in
                if pressed && sound { SoundPlayer.shared.play(.click) }
            }
    }
}

/// Convenience pixel button with a text or custom label.
struct PxButton<Label: View>: View {
    var frame: String = "button"
    var selected: Bool = false
    var fill: Bool = true
    var isEnabled: Bool = true
    let action: () -> Void
    @ViewBuilder var label: () -> Label

    var body: some View {
        Button(action: action, label: label)
            .buttonStyle(PxButtonStyle(frame: frame, selected: selected, fill: fill))
            .disabled(!isEnabled)
    }
}

extension PxButton where Label == Text {
    init(_ title: String, frame: String = "button", selected: Bool = false, fill: Bool = true,
         isEnabled: Bool = true, action: @escaping () -> Void) {
        self.init(frame: frame, selected: selected, fill: fill, isEnabled: isEnabled, action: action) { Text(title) }
    }
}
