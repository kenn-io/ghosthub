import Foundation
import GhosthubTestSupport
import GhosthubTransport
import GhosthubWorkspace
import Testing
@testable import GhosthubApp

@Suite("kwt .kwt.toml trust")
struct KwtConfigTrustTests {
    @Test("inventory carries kwt's .kwt.toml trust onto projects and directories")
    func inventoryReportsConfigTrust() async throws {
        let fixture = try TempDirectoryFixture()
        let widget = try fixture.createSubdirectory("widget").path
        let gadget = try fixture.createSubdirectory("gadget").path
        let project = { (name: String, path: String, trust: String?) in
            let field = trust.map { ",\"config_trust\":\"\($0)\"" } ?? ""
            return "{\"repository\":\"github.com/acme/\(name)\",\"name\":\"\(name)\","
                + "\"path\":\"\(path)\",\"registration_fingerprint\":\"v1:\(name)\"\(field)}"
        }
        let directory = { (name: String, trust: String?) in
            let field = trust.map { ",\"config_trust\":\"\($0)\"" } ?? ""
            return "{\"name\":\"\(name)\",\"path\":\"/srv/\(name)\","
                + "\"session_name\":\"kwt-workspace-dir-\(name)\",\"session_live\":false,"
                + "\"tmux_socket_name\":\"kwt\",\"tmux_attach_mode\":\"direct\"\(field)}"
        }
        let projects = "[" + [
            project("widget", widget, "untrusted"),
            project("gadget", gadget, nil),
        ].joined(separator: ",") + "]"
        let directories = "[" + [
            directory("notes", "unsafe"),
            directory("scratch", "trusted"),
            directory("future", "reviewed-later"),
        ].joined(separator: ",") + "]"
        let binary = try fixture.write("""
        #!/bin/sh
        case "$1 $2" in
          'projects --json') printf '%s\\n' '\(projects)' ;;
          'list --json') printf '[]\\n' ;;
          'workspace list') printf '%s\\n' '\(directories)' ;;
          *) exit 9 ;;
        esac
        """, toRelativePath: "kwt")
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700], ofItemAtPath: binary.path
        )
        let client = KwtInventoryClient(
            localRunner: { _, command in
                let result = AccountCommandRunner.runProcess(
                    executable: "/bin/sh", arguments: ["-c", command], timeout: 5
                )
                return (result.status, result.stdout)
            },
            localBinaryPath: binary.path
        )

        let inventory = try await client.load(from: .local)
        let hostID = UUID()
        let merged = KwtSnapshotMerger.merge(
            inventory, hostID: hostID,
            into: WorkspaceSnapshot(hosts: [], projects: [], worktrees: [])
        )

        let projectTrust = Dictionary(
            uniqueKeysWithValues: merged.projects.map { ($0.name, $0.configTrust) }
        )
        #expect(projectTrust["widget"] == .untrusted)
        #expect(projectTrust["gadget"] == .some(nil))
        let directoryTrust = Dictionary(
            uniqueKeysWithValues: merged.directoryWorkspaces.map { ($0.name, $0.configTrust) }
        )
        #expect(directoryTrust["notes"] == .unsafe)
        #expect(directoryTrust["scratch"] == .trusted)
        #expect(directoryTrust["future"] == .some(nil))
    }
}

@Suite("kwt config trust command")
struct KwtConfigTrustCommandTests {
    private let revision = String(repeating: "ab", count: 20)

    @Test("This Mac uses the kwt bundled in Ghosthub")
    func localUsesBundledHelper() {
        let command = KwtBinaryLocator.configTrustCommand(
            host: HostSummary(id: UUID(), name: "This Mac", kind: .selfHost, platform: .macOS),
            path: "/Users/user-a/code/my widget",
            bundleURL: URL(fileURLWithPath: "/Applications/Ghosthub.app"),
            remoteRevision: revision
        )
        #expect(command == "'/Applications/Ghosthub.app/Contents/Helpers/kwt' config trust "
            + "'/Users/user-a/code/my widget'")
    }

    @Test("SSH hosts use the managed helper, which may not be on PATH")
    func remoteUsesManagedHelper() {
        let command = KwtBinaryLocator.configTrustCommand(
            host: HostSummary(id: UUID(), name: "builder", kind: .remote, platform: .linux),
            path: "/srv/widget",
            bundleURL: URL(fileURLWithPath: "/Applications/Ghosthub.app"),
            remoteRevision: revision
        )
        #expect(command == "~/.ghosthub/helpers/kwt/\(revision)/kwt config trust '/srv/widget'")
    }

    @Test("Windows hosts get a PowerShell command for the managed helper")
    func windowsUsesManagedHelper() {
        let command = KwtBinaryLocator.configTrustCommand(
            host: HostSummary(id: UUID(), name: "desk", kind: .remote, platform: .windows),
            path: #"C:\code\it's"#,
            bundleURL: URL(fileURLWithPath: "/Applications/Ghosthub.app"),
            remoteRevision: revision
        )
        #expect(command == #"& "$HOME\.ghosthub\helpers\kwt\"# + revision
            + #"\kwt.exe" config trust 'C:\code\it''s'"#)
    }
}
