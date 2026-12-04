import SwiftUI

/// Renames a Rex session or window. Rejects empty/whitespace-only labels,
/// labels longer than Rex's 128-character limit, and control characters.
public struct RenameRexLabelSheet: View {
    let heading: String
    let placeholder: String
    let currentLabel: String
    let accessibilityIdentifier: String
    let onRename: (String) async throws -> Void
    let onDismiss: () -> Void

    @State private var label: String
    @State private var isRenaming = false
    @State private var failureMessage: String?
    @FocusState private var isFocused: Bool

    public init(
        heading: String,
        placeholder: String,
        currentLabel: String,
        accessibilityIdentifier: String = "rename-rex-label",
        onRename: @escaping (String) async throws -> Void,
        onDismiss: @escaping () -> Void
    ) {
        self.heading = heading
        self.placeholder = placeholder
        self.currentLabel = currentLabel
        self.accessibilityIdentifier = accessibilityIdentifier
        self.onRename = onRename
        self.onDismiss = onDismiss
        _label = State(initialValue: currentLabel)
    }

    private var normalizedLabel: String {
        label.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var isUnchanged: Bool {
        normalizedLabel == currentLabel.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var isValid: Bool {
        !normalizedLabel.isEmpty
            && normalizedLabel.count <= 128
            && !normalizedLabel.unicodeScalars
            .contains { CharacterSet.controlCharacters.contains($0) }
    }

    private var validationMessage: String? {
        if let failureMessage {
            return failureMessage
        }
        if isUnchanged || normalizedLabel.isEmpty {
            return nil
        }
        if !isValid {
            return "Use 1–128 characters without control characters."
        }
        return nil
    }

    private var canRename: Bool {
        !isRenaming && !isUnchanged && isValid
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(heading)
                .font(.headline)
                .padding(.horizontal, 16)
                .padding(.vertical, 12)

            Divider()

            HStack(spacing: 10) {
                Image(systemName: "rectangle.split.2x1")
                    .foregroundStyle(.secondary)
                TextField(placeholder, text: $label)
                    .textFieldStyle(.plain)
                    .font(.system(size: 16))
                    .focused($isFocused)
                    .disabled(isRenaming)
                    .onSubmit(rename)
                    .onChange(of: label) { _, _ in
                        failureMessage = nil
                    }
                    .accessibilityIdentifier(accessibilityIdentifier)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 13)

            if let validationMessage {
                Text(validationMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 12)
            }

            Divider()

            HStack {
                Spacer()
                if isRenaming {
                    ProgressView()
                        .controlSize(.small)
                }
                Button("Cancel", action: onDismiss)
                    .keyboardShortcut(.cancelAction)
                    .disabled(isRenaming)
                Button("Rename", action: rename)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canRename)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
        }
        .frame(width: 420)
        .fixedSize(horizontal: false, vertical: true)
        .background(.regularMaterial)
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        .interactiveDismissDisabled(isRenaming)
        .onAppear { isFocused = true }
    }

    private func rename() {
        guard canRename else { return }
        let target = normalizedLabel
        isRenaming = true
        failureMessage = nil
        Task { @MainActor in
            do {
                try await onRename(target)
                onDismiss()
            } catch {
                failureMessage = error.localizedDescription
                isRenaming = false
            }
        }
    }
}
