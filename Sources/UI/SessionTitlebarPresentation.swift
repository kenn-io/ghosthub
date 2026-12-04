import Foundation
import GhosthubWorkspace

public struct SessionTitlebarPresentation: Equatable, Sendable {
    public let displayName: String
    public let hostname: String
    public let icon: WorkspaceSidebarRowIcon

    public init(
        displayName: String,
        hostname: String,
        icon: WorkspaceSidebarRowIcon
    ) {
        self.displayName = displayName
        self.hostname = hostname
        self.icon = icon
    }

    public var title: String {
        "\(displayName) · \(hostname)"
    }

    public static func resolve(
        activeTmuxSession: WorkspaceTmuxSessionSelection?,
        activeHerdrSession: WorkspaceHerdrSessionSelection?,
        activeZellijSession: WorkspaceZellijSessionSelection? = nil,
        activeBackendTerminal: WorkspaceBackendTerminalSelection? = nil,
        activeT3Thread: WorkspaceT3ThreadSelection? = nil,
        in snapshot: WorkspaceSnapshot
    ) -> SessionTitlebarPresentation? {
        let activeCount = [
            activeTmuxSession != nil,
            activeHerdrSession != nil,
            activeZellijSession != nil,
            activeBackendTerminal != nil,
            activeT3Thread != nil,
        ].filter { $0 }.count
        guard activeCount <= 1 else {
            return nil
        }
        if let activeT3Thread {
            return resolve(activeT3Thread: activeT3Thread, in: snapshot)
        }
        if let activeBackendTerminal {
            return resolve(activeBackendTerminal: activeBackendTerminal, in: snapshot)
        }
        if let activeZellijSession,
           let host = snapshot.host(id: activeZellijSession.hostID) {
            return SessionTitlebarPresentation(
                displayName: activeZellijSession.name,
                hostname: hostname(for: host),
                icon: .zellijSession
            )
        }
        if let activeHerdrSession {
            return resolve(
                activeHerdrSession: activeHerdrSession,
                in: snapshot
            )
        }
        return resolve(activeSession: activeTmuxSession, in: snapshot)
    }

    public static func resolve(
        activeSession: WorkspaceTmuxSessionSelection?,
        in snapshot: WorkspaceSnapshot
    ) -> SessionTitlebarPresentation? {
        guard let activeSession,
              let host = snapshot.host(id: activeSession.hostID)
        else { return nil }

        let icon: WorkspaceSidebarRowIcon
        if let worktreeID = activeSession.worktreeID {
            if let worktree = snapshot.worktree(id: worktreeID) {
                icon = worktree.isPrimary ? .primaryWorktree : .worktree
            } else {
                icon = .worktree
            }
        } else {
            icon = .tmuxSession
        }

        return SessionTitlebarPresentation(
            displayName: tmuxDisplayName(
                activeSession: activeSession,
                in: snapshot
            ),
            hostname: hostname(for: host),
            icon: icon
        )
    }

    public static func resolve(
        activeHerdrSession: WorkspaceHerdrSessionSelection?,
        in snapshot: WorkspaceSnapshot
    ) -> SessionTitlebarPresentation? {
        guard let activeHerdrSession,
              let host = snapshot.host(id: activeHerdrSession.hostID)
        else { return nil }
        return SessionTitlebarPresentation(
            displayName: host.herdrSessions.first { $0.matches(activeHerdrSession) }?
                .title ?? activeHerdrSession.name,
            hostname: hostname(for: host),
            icon: .herdrSession
        )
    }

    public static func resolve(
        activeBackendTerminal: WorkspaceBackendTerminalSelection?,
        in snapshot: WorkspaceSnapshot
    ) -> SessionTitlebarPresentation? {
        guard let activeBackendTerminal,
              let host = snapshot.host(id: activeBackendTerminal.hostID)
        else { return nil }
        return SessionTitlebarPresentation(
            displayName: host.backendTerminals.first { $0.matches(activeBackendTerminal) }?
                .title ?? activeBackendTerminal.address,
            hostname: hostname(for: host),
            icon: activeBackendTerminal.kind == .rex ? .rexTerminal : .herdrTerminal
        )
    }

    public static func resolve(
        activeT3Thread: WorkspaceT3ThreadSelection?,
        in snapshot: WorkspaceSnapshot
    ) -> SessionTitlebarPresentation? {
        guard let activeT3Thread,
              let host = snapshot.host(id: activeT3Thread.hostID)
        else { return nil }
        return SessionTitlebarPresentation(
            displayName: host.t3Threads.first { $0.matches(activeT3Thread) }?
                .title ?? activeT3Thread.threadID,
            hostname: hostname(for: host),
            icon: .t3Thread
        )
    }

    private static func tmuxDisplayName(
        activeSession: WorkspaceTmuxSessionSelection,
        in snapshot: WorkspaceSnapshot
    ) -> String {
        guard let worktreeID = activeSession.worktreeID,
              let worktree = snapshot.worktree(id: worktreeID),
              let worktreeName = nonempty(worktree.name)
        else { return activeSession.name }
        guard let project = snapshot.project(id: worktree.projectID),
              let projectName = nonempty(project.name)
        else { return worktreeName }
        return "\(projectName) / \(worktreeName)"
    }

    private static func hostname(for host: HostSummary) -> String {
        if host.kind == .selfHost {
            return nonempty(host.name) ?? "localhost"
        }
        if let remoteHostname = nonempty(host.remoteHostname) {
            return remoteHostname
        }
        if let destination = nonempty(host.sshDestination) {
            return destinationHostname(destination)
        }
        return nonempty(host.name) ?? "remote host"
    }

    private static func destinationHostname(_ destination: String) -> String {
        let hostAndPort = destination.split(
            separator: "@",
            maxSplits: 1,
            omittingEmptySubsequences: false
        ).last.map(String.init) ?? destination

        if hostAndPort.hasPrefix("["),
           let closingBracket = hostAndPort.firstIndex(of: "]") {
            let start = hostAndPort.index(after: hostAndPort.startIndex)
            return String(hostAndPort[start ..< closingBracket])
        }

        if hostAndPort.filter({ $0 == ":" }).count == 1,
           let colon = hostAndPort.firstIndex(of: ":") {
            return String(hostAndPort[..<colon])
        }
        return hostAndPort
    }

    private static func nonempty(_ value: String?) -> String? {
        guard let value = value?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty
        else { return nil }
        return value
    }
}
