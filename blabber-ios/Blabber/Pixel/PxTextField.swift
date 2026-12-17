import SwiftUI

/// Pixel-framed text field, the SwiftUI counterpart of `PxTextField.vue`.
/// Uses the `text` frame (with a `focused` sprite when editing, if present).
struct PxTextField: View {
    var placeholder: String = ""
    @Binding var text: String
    var isSecure: Bool = false
    var multiline: Bool = false
    /// Above 1: wrap long text and grow up to this many lines, then scroll.
    /// Return still submits (it doesn't insert a line break).
    var maxLines: Int = 1
    var submitLabel: SubmitLabel = .done
    var onSubmit: () -> Void = {}
    var onFocusChange: (Bool) -> Void = { _ in }

    @FocusState private var focused: Bool

    var body: some View {
        let prompt = Text(placeholder).foregroundStyle(Theme.mutedFg.opacity(0.6))
        Group {
            if isSecure {
                SecureField("", text: $text, prompt: prompt)
            } else if multiline {
                TextField("", text: $text, prompt: prompt, axis: .vertical)
                    .lineLimit(4...4)
            } else if maxLines > 1 {
                TextField("", text: $text, prompt: prompt, axis: .vertical)
                    .lineLimit(1...maxLines)
                    .padding(.vertical, 4)  // breathing room once it wraps
                    .onChange(of: text) { old, new in
                        // A vertical TextField turns Return into "\n" instead of
                        // submitting: catch exactly that keystroke and submit.
                        guard new.count == old.count + 1,
                              new.filter({ $0 == "\n" }).count == old.filter({ $0 == "\n" }).count + 1
                        else { return }
                        text = old
                        onSubmit()
                    }
            } else {
                TextField("", text: $text, prompt: prompt)
            }
        }
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled(true)
        .font(multiline ? .system(size: 13, design: .monospaced) : Theme.font(16))
        .foregroundStyle(Theme.foreground)
        .tint(Theme.foreground)
        .focused($focused)
        .submitLabel(submitLabel)
        .onSubmit(onSubmit)
        .frame(maxWidth: .infinity, alignment: .leading)
        .pxFrame(multiline ? "textarea" : maxLines > 1 ? "textgrow" : "text", state: focused ? .focused : .normal)
        .contentShape(Rectangle())
        .onTapGesture { focused = true }
        .onChange(of: focused) { _, isFocused in onFocusChange(isFocused) }
    }
}

/// A form label above a field (the shadcn `Label`).
struct PxLabel: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(Theme.font(15.5))
            .foregroundStyle(Theme.foreground)
    }
}
