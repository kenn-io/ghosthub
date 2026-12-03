import Foundation
import GhosthubWorkspace

struct WorkspaceAccessibilityDescriptor: Equatable, Sendable {
    let label: String
    let value: String?
    let hint: String?

    init(
        label: String,
        value: String? = nil,
        hint: String? = nil
    ) {
        self.label = label
        self.value = value
        self.hint = hint
    }
}

enum WorkspaceAccessibilityModel {
    static func descriptor(for command: WorkspaceCommandItem)
        -> WorkspaceAccessibilityDescriptor {
        WorkspaceAccessibilityDescriptor(
            label: command.title,
            value: command.shortcut?.displayText,
            hint: command.subtitle
        )
    }

    static func commandPaletteSearchDescriptor() -> WorkspaceAccessibilityDescriptor {
        WorkspaceAccessibilityDescriptor(
            label: "Command Palette Search",
            hint: "Type to filter commands, hosts, projects, and worktrees."
        )
    }

    static func descriptor(
        for row: WorkspaceSidebarRow,
        isSelected: Bool,
        hasRecentTmuxOutput: Bool = false,
        agentAttention: AgentAttention? = nil,
        isWorktreeFlagged: Bool = false
    ) -> WorkspaceAccessibilityDescriptor {
        var values: [String] = []
        if let backend = row.sessionBackend {
            values.append(backend.title)
        }
        if let agentAttention {
            values.append(agentAttention.label)
        }
        if isWorktreeFlagged {
            values.append("Flagged")
            if row.icon == .primaryWorktree {
                values.append("Primary checkout")
            }
        }
        if let subtitle = row.subtitle, !subtitle.isEmpty {
            values.append(subtitle)
        }
        if let status = row.worktreeStatus {
            values.append(contentsOf: worktreeStatusValues(status))
        }
        if row.sessionIsRunning {
            values.append("Session running")
        }
        if hasRecentTmuxOutput {
            values.append("Recent tmux output")
        }
        if isSelected {
            values.append("Selected")
        }
        let hint: String
        switch row.target {
        case .host:
            hint = "Select this host."
        case .project:
            hint = "Select this project."
        case .worktree:
            hint = "Select this worktree."
        case .directoryWorkspace:
            hint = "Open this directory workspace."
        case .tmuxSession:
            hint = row.savedTmuxSessionID == nil
                ? "Attach to this tmux session."
                : "Restore and attach to this saved tmux session."
        case let .backendTerminal(_, kind, address):
            hint = if kind == .rex {
                "Open this Rex window."
            } else if WorkspaceBackendTerminalSelection.isHerdrCoreTabAddress(address) {
                "Open this Herdr tab."
            } else {
                "Attach to this Herdr terminal."
            }
        case .herdrSession:
            hint = row.herdrSessionState == .stopped
                ? "Restart and attach to this Herdr TUI session."
                : "Attach to this Herdr TUI session."
        case .zellijSession:
            hint = "Attach to this Zellij session."
        case .t3Thread:
            hint = "Open this T3 Code thread."
        }
        return WorkspaceAccessibilityDescriptor(
            label: row.title,
            value: values.isEmpty ? nil : values.joined(separator: ", "),
            hint: hint
        )
    }

    private static func worktreeStatusValues(
        _ status: WorktreeRowStatus
    ) -> [String] {
        var values: [String] = []
        if let added = status.diffAdded {
            values.append("\(added) \(lineLabel(added)) added")
        }
        if let removed = status.diffRemoved {
            values.append("\(removed) \(lineLabel(removed)) removed")
        }
        if let ahead = status.syncAhead {
            values.append("\(ahead) \(commitLabel(ahead)) ahead")
        }
        if let behind = status.syncBehind {
            values.append("\(behind) \(commitLabel(behind)) behind")
        }
        if let label = status.tmuxWindowLabel {
            values.append(label)
        }
        if status.isRunning, status.isAgentRunning {
            values.append("Agent running")
        } else if status.showsGenericRunningIndicator {
            values.append("Session running")
        }
        if status.showsSecondLine {
            if let number = status.prNumber {
                values.append("Pull request #\(number)")
            }
            if let title = status.prTitle, !title.isEmpty {
                values.append(title)
            }
            if status.isDraft {
                values.append("Draft")
            }
            if let checks = status.checks {
                switch checks {
                case .success:
                    values.append("Checks passed")
                case .failure:
                    values.append("Checks failed")
                case .pending:
                    values.append("Checks pending")
                }
            }
        }
        return values
    }

    private static func lineLabel(_ count: Int) -> String {
        count == 1 ? "line" : "lines"
    }

    private static func commitLabel(_ count: Int) -> String {
        count == 1 ? "commit" : "commits"
    }

    static func disclosureDescriptor(
        title: String,
        isExpanded: Bool
    ) -> WorkspaceAccessibilityDescriptor {
        WorkspaceAccessibilityDescriptor(
            label: "\(isExpanded ? "Collapse" : "Expand") \(title)",
            value: isExpanded ? "Expanded" : "Collapsed",
            hint: "Show or hide the items in \(title)."
        )
    }
}
