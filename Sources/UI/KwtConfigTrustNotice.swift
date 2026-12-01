import AppKit
import GhosthubWorkspace
import SwiftUI

/// Marks a project or directory workspace whose `.kwt.toml` kwt skipped, and
/// shows how to trust it. kwt stays the only owner of trust decisions.
struct KwtConfigTrustNoticeButton: View {
    let trust: KwtConfigTrust
    let name: String
    let hostName: String
    /// The kwt command that reviews and trusts the file on its host.
    let trustCommand: String?
    @State private var isPresented = false

    var body: some View {
        Button {
            isPresented = true
        } label: {
            Image(systemName: "exclamationmark.shield")
                .foregroundStyle(.orange)
                .frame(width: 28, height: 30)
        }
        .buttonStyle(.plain)
        .help("kwt ignored .kwt.toml")
        .accessibilityLabel("Ignored .kwt.toml for \(name)")
        .accessibilityIdentifier("kwt-config-trust-notice")
        .popover(isPresented: $isPresented, arrowEdge: .trailing) {
            KwtConfigTrustNotice(
                trust: trust,
                name: name,
                hostName: hostName,
                trustCommand: trustCommand
            )
        }
    }
}

struct KwtConfigTrustNotice: View {
    let trust: KwtConfigTrust
    let name: String
    let hostName: String
    let trustCommand: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(trust == .unsafe ? "kwt ignored .kwt.toml" : "kwt ignored an untrusted .kwt.toml")
                .font(.headline)
            if trust == .unsafe {
                Text("The file is a symlink or not a regular file, so kwt never applies it.")
            } else {
                Text(
                    "Its settings don't apply when Ghosthub opens \(name). To review and trust it, run this in a terminal on \(hostName):"
                )
                if let trustCommand {
                    HStack(alignment: .top, spacing: 8) {
                        Text(trustCommand)
                            .font(.system(.body, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Button("Copy") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(trustCommand, forType: .string)
                        }
                    }
                }
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(width: 380, alignment: .leading)
        .padding(16)
    }
}
