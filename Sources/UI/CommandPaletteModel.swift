import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubWorkspace

public enum WorkspaceCommandAction: Equatable, Sendable {
    case toggleSidebar
    case openConfigDirectory
    case reloadTerminalConfig
    case newTmuxSession(UUID)
    case newHerdrSession(UUID)
    case newZellijSession(UUID)
    case newRexSession(UUID)
    case newT3Thread(UUID)
    case addProject(UUID)
    case restoreSavedTmuxSessions(UUID)
    case restoreSavedTmuxSession(WorkspaceSavedTmuxSessionSelection)
    case restoreAndContinueSavedTmuxSession(WorkspaceSavedTmuxSessionSelection)
    case setContinueInterruptedAgents(Bool)
    case dismissSavedTmuxSession(WorkspaceSavedTmuxSessionSelection)
    case openTmuxSession(WorkspaceTmuxSessionSelection)
    case openHerdrSession(WorkspaceHerdrSessionSelection)
    case openBackendTerminal(WorkspaceBackendTerminalSelection)
    case openT3Thread(WorkspaceT3ThreadSelection)
    case settleT3Thread(WorkspaceT3ThreadSelection)
    case openZellijSession(WorkspaceZellijSessionSelection)
    case restartHerdrSession(WorkspaceHerdrSessionSelection)
    case stopHerdrSession(WorkspaceHerdrSessionSelection)
    case deleteHerdrSession(WorkspaceHerdrSessionSelection)
    case killTmuxSession(WorkspaceTmuxSessionSelection)
    case renameTmuxSession(WorkspaceTmuxSessionSelection)
    case killZellijSession(WorkspaceZellijSessionSelection)
    case renameRexSession(WorkspaceBackendTerminalSelection)
    case killRexSession(WorkspaceBackendTerminalSelection)
    case applyThemeToCurrentTmuxSession(
        WorkspaceTmuxSessionSelection
    )
    case newWorktree(UUID)
    case importPullRequest(UUID)
    case openSettings(SettingsDomain)
    case setInterfaceAppearance(AppearancePreference)
    case select(WorkspaceNavigationTarget)
    case showLogViewer
    case showWelcome
    case applicationShortcut(ApplicationShortcutAction)
}

public struct WorkspaceCommandItem: Identifiable, Equatable, Sendable {
    public let id: String
    public let title: String
    public let subtitle: String
    public let keywords: [String]
    public let shortcutAction: ApplicationShortcutAction?
    public let shortcut: ApplicationKeyBinding?
    public let action: WorkspaceCommandAction

    public init(
        id: String,
        title: String,
        subtitle: String,
        keywords: [String] = [],
        shortcutAction: ApplicationShortcutAction? = nil,
        shortcut: ApplicationKeyBinding? = nil,
        action: WorkspaceCommandAction
    ) {
        self.id = id
        self.title = title
        self.subtitle = subtitle
        self.keywords = keywords
        self.shortcutAction = shortcutAction
        self.shortcut = shortcut
        self.action = action
    }
}

public enum CommandPaletteSelection: Sendable {
    public enum Direction: Sendable {
        case up, down
    }

    /// The ID one step from `selectedID`. Without a selection, or when the
    /// selected row is gone, the step starts at the matching end.
    public static func moved(
        from selectedID: String?,
        direction: Direction,
        in ids: [String]
    ) -> String? {
        let index = selectedID.flatMap(ids.firstIndex(of:))
        switch direction {
        case .down:
            guard let index, index + 1 < ids.count else { return ids.first }
            return ids[index + 1]
        case .up:
            guard let index, index > 0 else { return ids.last }
            return ids[index - 1]
        }
    }

    /// What Return runs: the selected row, or the first one when nothing is
    /// selected. A selected row that is gone runs nothing, so a refresh
    /// cannot put another command under the key.
    public static func resolved(selectedID: String?, in ids: [String]) -> String? {
        guard let selectedID else { return ids.first }
        return ids.contains(selectedID) ? selectedID : nil
    }
}

public enum CommandPaletteModel {
    public static func commands(
        in snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection,
        activeTmuxSession: WorkspaceTmuxSessionSelection? = nil,
        activeTmuxSessionIsConnected: Bool = false,
        activeTmuxSessionCanApplyTheme: Bool = false,
        isWorkspacesRoute: Bool = true,
        isSidebarVisible: Bool,
        isSidePanelVisible: Bool,
        interfaceAppearance: AppearancePreference = .system,
        continuesInterruptedAgents: Bool = false,
        worktreeVisibility: WorktreeVisibility = .default,
        tmuxSessionVisibility: TmuxSessionVisibility = TmuxSessionVisibility(),
        supportsSettings: Bool = true,
        worktreeOrderRawValue: String = "",
        sessionOrderRawValue: String = "",
        availableApplicationShortcuts: Set<ApplicationShortcutAction> = [
            .previousSibling,
            .nextSibling,
            .splitRight,
            .splitDown,
        ],
        pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection> = [],
        shortcuts: ResolvedApplicationShortcuts =
            ApplicationShortcutCatalog.compiledDefaults
    ) -> [WorkspaceCommandItem] {
        var commands = [
            WorkspaceCommandItem(
                id: "toggle-sidebar",
                title: isSidebarVisible ? "Hide Sidebar" : "Show Sidebar",
                subtitle: "Toggle the project and worktree navigation sidebar.",
                keywords: ["sidebar", "navigation", "toggle"],
                shortcutAction: .toggleSidebar,
                shortcut: shortcuts[.toggleSidebar],
                action: .toggleSidebar
            ),
            WorkspaceCommandItem(
                id: "open-config-directory",
                title: "Open Ghosthub config directory",
                subtitle: "Open ~/.config/ghosthub in Finder.",
                keywords: ["open", "ghosthub", "config", "directory", "finder", "settings"],
                action: .openConfigDirectory
            ),
            WorkspaceCommandItem(
                id: "reload-terminal-config",
                title: "Reload Configuration",
                subtitle: "Reload the active Ghosthub terminal configuration.",
                keywords: [
                    "reload", "terminal", "config", "ghostty.conf",
                ],
                shortcutAction: .reloadConfiguration,
                shortcut: shortcuts[.reloadConfiguration],
                action: .reloadTerminalConfig
            ),
            WorkspaceCommandItem(
                id: "show-log-viewer",
                title: "Show Application Log",
                subtitle: "Open a terminal viewing the Ghosthub log file.",
                keywords: ["log", "viewer", "debug", "diagnostic", "tail"],
                shortcutAction: .openApplicationLog,
                shortcut: shortcuts[.openApplicationLog],
                action: .showLogViewer
            ),
            WorkspaceCommandItem(
                id: "show-welcome",
                title: "Show Welcome",
                subtitle: "Add hosts and set up agent hooks.",
                keywords: ["welcome", "onboarding", "setup", "getting started", "agent", "hooks"],
                action: .showWelcome
            ),
            WorkspaceCommandItem(
                id: "find-in-terminal",
                title: "Find in Terminal",
                subtitle: "Search the active terminal pane's history.",
                keywords: ["find", "search", "terminal", "history"],
                shortcutAction: .find,
                shortcut: shortcuts[.find],
                action: .applicationShortcut(.find)
            ),
            WorkspaceCommandItem(
                id: "previous-sibling",
                title: "Previous Sibling",
                subtitle: "Cycle backward within the current session group.",
                keywords: ["previous", "session", "sibling", "cycle"],
                shortcutAction: .previousSibling,
                shortcut: shortcuts[.previousSibling],
                action: .applicationShortcut(.previousSibling)
            ),
            WorkspaceCommandItem(
                id: "next-sibling",
                title: "Next Sibling",
                subtitle: "Cycle forward within the current session group.",
                keywords: ["next", "session", "sibling", "cycle"],
                shortcutAction: .nextSibling,
                shortcut: shortcuts[.nextSibling],
                action: .applicationShortcut(.nextSibling)
            ),
            WorkspaceCommandItem(
                id: "split-right",
                title: "Split Right",
                subtitle: "Split the active tmux, Herdr TUI, or Rex pane to the right.",
                shortcutAction: .splitRight,
                shortcut: shortcuts[.splitRight],
                action: .applicationShortcut(.splitRight)
            ),
            WorkspaceCommandItem(
                id: "split-down",
                title: "Split Down",
                subtitle: "Split the active tmux, Herdr TUI, or Rex pane downward.",
                shortcutAction: .splitDown,
                shortcut: shortcuts[.splitDown],
                action: .applicationShortcut(.splitDown)
            ),
            WorkspaceCommandItem(
                id: "zoom-pane",
                title: "Zoom Pane",
                subtitle: "Show the focused Rex pane over its window, or show every pane again.",
                keywords: ["zoom", "pane", "rex", "maximize"],
                shortcutAction: .zoomPane,
                shortcut: shortcuts[.zoomPane],
                action: .applicationShortcut(.zoomPane)
            ),
            WorkspaceCommandItem(
                id: "close-pane",
                title: "Close Pane…",
                subtitle: "End the program in the focused Rex pane and remove the pane.",
                keywords: ["close", "pane", "rex", "kill"],
                shortcutAction: .closePane,
                shortcut: shortcuts[.closePane],
                action: .applicationShortcut(.closePane)
            ),
            WorkspaceCommandItem(
                id: "new-floating-pane",
                title: "New Floating Pane",
                subtitle: "Open a shell in a floating window over the Rex window.",
                keywords: ["new", "floating", "pane", "window", "rex", "popup", "scratchpad"],
                shortcutAction: .newFloatingPane,
                shortcut: shortcuts[.newFloatingPane],
                action: .applicationShortcut(.newFloatingPane)
            ),
            WorkspaceCommandItem(
                id: "toggle-floating-pane",
                title: "Float or Tile Pane",
                subtitle: "Move the focused Rex pane into a floating window, or back into the layout.",
                keywords: ["float", "tile", "dock", "undock", "pane", "window", "rex"],
                shortcutAction: .toggleFloatingPane,
                shortcut: shortcuts[.toggleFloatingPane],
                action: .applicationShortcut(.toggleFloatingPane)
            ),
            WorkspaceCommandItem(
                id: "minimize-floating-window",
                title: "Minimize Floating Window",
                subtitle: "Hide the focused floating window. Its capsule shows it again.",
                keywords: ["minimize", "hide", "floating", "window", "pane", "rex"],
                shortcutAction: .minimizeFloatingWindow,
                shortcut: shortcuts[.minimizeFloatingWindow],
                action: .applicationShortcut(.minimizeFloatingWindow)
            ),
            WorkspaceCommandItem(
                id: "new-rex-window",
                title: "New Rex Window",
                subtitle: "Open a shell in a new window of the shown Rex session.",
                keywords: ["new", "window", "rex", "shell"],
                shortcutAction: .newRexWindow,
                shortcut: shortcuts[.newRexWindow],
                action: .applicationShortcut(.newRexWindow)
            ),
            WorkspaceCommandItem(
                id: "next-rex-window",
                title: "Next Rex Window",
                subtitle: "Switch to the next window in the shown Rex session.",
                keywords: ["next", "window", "tab", "rex"],
                shortcutAction: .nextRexWindow,
                shortcut: shortcuts[.nextRexWindow],
                action: .applicationShortcut(.nextRexWindow)
            ),
            WorkspaceCommandItem(
                id: "previous-rex-window",
                title: "Previous Rex Window",
                subtitle: "Switch to the previous window in the shown Rex session.",
                keywords: ["previous", "window", "tab", "rex"],
                shortcutAction: .previousRexWindow,
                shortcut: shortcuts[.previousRexWindow],
                action: .applicationShortcut(.previousRexWindow)
            ),
            WorkspaceCommandItem(
                id: "find-t3-thread",
                title: "Find T3 Thread…",
                subtitle: "Search T3 Code threads across hosts and watch one in the sidebar.",
                keywords: ["t3", "t3code", "thread", "find", "search", "watch"],
                shortcutAction: .findT3Thread,
                shortcut: shortcuts[.findT3Thread],
                action: .applicationShortcut(.findT3Thread)
            ),
            WorkspaceCommandItem(
                id: "close-t3-thread",
                title: "Close T3 Thread",
                subtitle: "Close the active T3 Code thread view and remove it from the sidebar.",
                keywords: ["t3", "t3code", "thread", "close", "unwatch", "remove"],
                shortcutAction: .closeT3Thread,
                shortcut: shortcuts[.closeT3Thread],
                action: .applicationShortcut(.closeT3Thread)
            ),
        ]

        commands.removeAll { command in
            guard case let .applicationShortcut(action) = command.action
            else { return false }
            return !availableApplicationShortcuts.contains(action)
        }

        commands.append(contentsOf: appearanceCommands(current: interfaceAppearance))
        commands.append(continueInterruptedAgentsCommand(
            enabled: continuesInterruptedAgents
        ))
        commands.append(contentsOf: settingsCommands(
            supportsSettings: supportsSettings
        ))
        commands.append(contentsOf: hostCommands(in: snapshot))
        commands.append(contentsOf: hostActionCommands(
            in: snapshot,
            selection: selection,
            shortcuts: shortcuts
        ))
        commands.append(contentsOf: activeTmuxThemeCommands(
            activeSelection: activeTmuxSession,
            activeSelectionIsConnected:
            activeTmuxSessionIsConnected,
            canApplyTheme: activeTmuxSessionCanApplyTheme
        ))
        commands.append(contentsOf: tmuxSessionCommands(
            in: snapshot,
            activeSelection: activeTmuxSession,
            activeSelectionIsConnected: activeTmuxSessionIsConnected,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ))
        commands.append(contentsOf: savedTmuxSessionCommands(
            in: snapshot,
            continuesInterruptedAgents: continuesInterruptedAgents,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ))
        commands.append(contentsOf: herdrSessionCommands(
            in: snapshot,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue,
            pendingHerdrSessions: pendingHerdrSessions
        ))
        commands.append(contentsOf: backendTerminalCommands(
            in: snapshot,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ))
        commands.append(contentsOf: t3ThreadCommands(
            in: snapshot,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ))
        commands.append(contentsOf: zellijSessionCommands(
            in: snapshot,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ))
        commands.append(contentsOf: newWorktreeCommands(
            in: snapshot,
            selection: selection,
            shortcuts: shortcuts
        ))
        commands.append(contentsOf: importPullRequestCommands(
            in: snapshot,
            selection: selection,
            shortcuts: shortcuts
        ))
        commands.append(contentsOf: projectCommands(
            in: snapshot,
            visibility: worktreeVisibility
        ))
        commands.append(contentsOf: worktreeCommands(
            in: snapshot,
            visibility: worktreeVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue
        ))
        return commands
    }

    private static func selectedProjectID(
        from selection: WorkspaceSelection,
        in snapshot: WorkspaceSnapshot
    ) -> UUID? {
        WorkspaceSelectionResolver.selectedProjectID(
            in: snapshot,
            selection: selection
        )
    }

    private static func orderedSidebarProjects(
        in snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection
    ) -> [WorkspaceSidebarProject] {
        let selectedProjectID = selectedProjectID(from: selection, in: snapshot)
        let projects = WorkspaceSidebarModel.sections(in: snapshot)
            .flatMap(\.projects)

        return projects.sorted { lhs, rhs in
            switch (
                lhs.project.id == selectedProjectID,
                rhs.project.id == selectedProjectID
            ) {
            case (true, false):
                return true
            case (false, true):
                return false
            default:
                return lhs.project.name.localizedCaseInsensitiveCompare(
                    rhs.project.name
                ) == .orderedAscending
            }
        }
    }

    public static func filteredCommands(
        _ commands: [WorkspaceCommandItem],
        query: String
    ) -> [WorkspaceCommandItem] {
        let tokens = query
            .lowercased()
            .split(whereSeparator: \.isWhitespace)
            .map(String.init)

        guard !tokens.isEmpty else {
            return commands
        }

        let matches = commands.enumerated().compactMap {
            index, command -> (index: Int, command: WorkspaceCommandItem)? in
            let haystack = ([command.title, command.subtitle] + command.keywords)
                .joined(separator: " ")
                .lowercased()
            guard tokens.allSatisfy({ haystack.contains($0) }) else {
                return nil
            }
            return (index, command)
        }

        return matches.map(\.command)
    }

    private static func appearanceCommands(
        current: AppearancePreference
    ) -> [WorkspaceCommandItem] {
        [
            WorkspaceCommandItem(
                id: "appearance-system",
                title: current == .system ? "Follow System Appearance" : "Use System Appearance",
                subtitle: current == .system ? "Ghosthub is already following macOS appearance." :
                    "Match the app chrome to macOS Light or Dark mode.",
                keywords: ["appearance", "theme", "system", "light", "dark", "mode"],
                action: .setInterfaceAppearance(.system)
            ),
            WorkspaceCommandItem(
                id: "appearance-light",
                title: current == .light ? "Use Light Appearance (Current)" :
                    "Use Light Appearance",
                subtitle: "Force Ghosthub’s app chrome into Light mode.",
                keywords: ["appearance", "theme", "light", "mode"],
                action: .setInterfaceAppearance(.light)
            ),
            WorkspaceCommandItem(
                id: "appearance-dark",
                title: current == .dark ? "Use Dark Appearance (Current)" : "Use Dark Appearance",
                subtitle: "Force Ghosthub’s app chrome into Dark mode.",
                keywords: ["appearance", "theme", "dark", "mode"],
                action: .setInterfaceAppearance(.dark)
            ),
        ]
    }

    private static func continueInterruptedAgentsCommand(
        enabled: Bool
    ) -> WorkspaceCommandItem {
        WorkspaceCommandItem(
            id: "continue-interrupted-agents",
            title: enabled
                ? "Stop Continuing Interrupted Agents After a Restart"
                : "Continue Interrupted Agents After a Restart",
            subtitle: enabled
                ? "Restored agents that were mid-turn wait for your next prompt."
                : "Restored agents that were mid-turn get a prompt to check their"
                + " work and continue, except in worktree and directory sessions.",
            keywords: [
                "continue", "interrupted", "agents", "restart", "reboot",
                "restore", "resume", "claude", "codex", "settings",
            ],
            action: .setContinueInterruptedAgents(!enabled)
        )
    }

    private static func settingsCommands(
        supportsSettings: Bool
    ) -> [WorkspaceCommandItem] {
        let domainCommands: [WorkspaceCommandItem]
        if supportsSettings {
            let domains: [SettingsDomain] = [
                .appearance,
                .sidebar,
                .terminal,
                .t3Code,
                .keyboard,
                .worktrees,
                .agents,
                .hosts,
                .integrations,
            ]
            domainCommands = domains.map { domain in
                WorkspaceCommandItem(
                    id: "settings-\(domain.rawValue)",
                    title: "Open \(domain.title) Settings",
                    subtitle: "Open the \(domain.title.lowercased()) section in Options.",
                    keywords: ["settings", "options", domain.title.lowercased()],
                    action: .openSettings(domain)
                )
            }
        } else {
            domainCommands = []
        }

        return domainCommands
    }

    private static func hostCommands(in snapshot: WorkspaceSnapshot) -> [WorkspaceCommandItem] {
        snapshot.hosts.map { host in
            WorkspaceCommandItem(
                id: "host-\(host.id.uuidString)",
                title: "Select Host: \(host.name)",
                subtitle: host.commandPaletteSubtitle,
                keywords: host.searchKeywords,
                action: .select(.host(host.id))
            )
        }
    }

    private static func hostActionCommands(
        in snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection,
        shortcuts: ResolvedApplicationShortcuts
    ) -> [WorkspaceCommandItem] {
        snapshot.hosts.flatMap { host in
            var commands = [
                WorkspaceCommandItem(
                    id: "new-tmux-session-\(host.id.uuidString)",
                    title: "New tmux session on \(host.name)",
                    subtitle: "Create and attach on \(host.commandPaletteSubtitle)",
                    keywords: [
                        "new", "create", "tmux", "session",
                        host.name, host.sshDestination ?? "",
                    ],
                    shortcutAction: host.id == selection.selectedHostID
                        ? .newTmuxSession : nil,
                    shortcut: host.id == selection.selectedHostID
                        ? shortcuts[.newTmuxSession] : nil,
                    action: .newTmuxSession(host.id)
                ),
            ]
            if host.herdrAvailable {
                commands.append(WorkspaceCommandItem(
                    id: "new-herdr-session-\(host.id.uuidString)",
                    title: "New Herdr TUI session on \(host.name)",
                    subtitle: "Create and attach on \(host.commandPaletteSubtitle)",
                    keywords: [
                        "new", "create", "herdr", "session",
                        host.name, host.sshDestination ?? "",
                    ],
                    shortcutAction: host.id == selection.selectedHostID
                        ? .newHerdrSession : nil,
                    shortcut: host.id == selection.selectedHostID
                        ? shortcuts[.newHerdrSession] : nil,
                    action: .newHerdrSession(host.id)
                ))
            }
            if host.zellijAvailable {
                commands.append(WorkspaceCommandItem(
                    id: "new-zellij-session-\(host.id.uuidString)",
                    title: "New Zellij session on \(host.name)",
                    subtitle: "Create and attach on \(host.commandPaletteSubtitle)",
                    keywords: [
                        "new", "create", "zellij", "session",
                        host.name, host.sshDestination ?? "",
                    ],
                    action: .newZellijSession(host.id)
                ))
            }
            if !host.savedTmuxSessions.isEmpty {
                commands.append(WorkspaceCommandItem(
                    id: "restore-saved-tmux-sessions-\(host.id.uuidString)",
                    title: "\(host.restoreSavedTmuxSessionsTitle) on \(host.name)",
                    subtitle: host.savedTmuxSessions.map(\.session)
                        .joined(separator: ", "),
                    keywords: [
                        "restore", "saved", "reboot", "tmux", "session",
                        host.name, host.sshDestination ?? "",
                    ],
                    action: .restoreSavedTmuxSessions(host.id)
                ))
            }
            if host.rexAvailable {
                commands.append(WorkspaceCommandItem(
                    id: "new-rex-session-\(host.id.uuidString)",
                    title: "New Rex session on \(host.name)",
                    subtitle: "Open a shell in a new Rex session on \(host.commandPaletteSubtitle)",
                    keywords: [
                        "new", "create", "rex", "session", "window",
                        host.name, host.sshDestination ?? "",
                    ],
                    action: .newRexSession(host.id)
                ))
            }
            if host.t3Available {
                commands.append(WorkspaceCommandItem(
                    id: "new-t3-thread-\(host.id.uuidString)",
                    title: "New T3 thread on \(host.name)",
                    subtitle: "Create and open a new T3 Code thread on \(host.commandPaletteSubtitle)",
                    keywords: [
                        "new", "create", "t3", "t3code", "thread",
                        host.name, host.sshDestination ?? "",
                    ],
                    action: .newT3Thread(host.id)
                ))
            }
            if host.canRegisterProjects {
                commands.append(WorkspaceCommandItem(
                    id: "add-project-\(host.id.uuidString)",
                    title: "Add Project on \(host.name)",
                    subtitle: "Register an existing checkout with kwt.",
                    keywords: [
                        "add", "register", "project", "repository", "kwt",
                        host.name, host.sshDestination ?? "",
                    ],
                    action: .addProject(host.id)
                ))
            }
            return commands
        }
    }

    private static func tmuxSessionCommands(
        in snapshot: WorkspaceSnapshot,
        activeSelection: WorkspaceTmuxSessionSelection?,
        activeSelectionIsConnected: Bool,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String
    ) -> [WorkspaceCommandItem] {
        let sections = WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        )
        let sessions = sections.flatMap { section -> [(
            session: WorkspaceTmuxSessionSelection,
            hostName: String,
            canRequestKill: Bool,
            keywords: [String]
        )] in
            let discovered: [(
                session: WorkspaceTmuxSessionSelection,
                hostName: String,
                canRequestKill: Bool,
                keywords: [String]
            )] = section.sessionRows(for: .tmux).compactMap { row in
                // A saved session is not running; it has its own commands.
                guard row.savedTmuxSessionID == nil,
                      case let .tmuxSession(hostID, name, socketName) = row.target
                else {
                    return nil
                }
                let session = WorkspaceTmuxSessionSelection(
                    hostID: hostID,
                    name: name,
                    socketName: socketName
                )
                return (
                    session,
                    section.host.name,
                    WorkspaceSidebarModel.canRequestKill(
                        session,
                        in: snapshot,
                        activeSelection: activeSelection,
                        activeSelectionIsConnected:
                        activeSelectionIsConnected
                    ),
                    [row.title, row.subtitle ?? "", section.row.title]
                )
            }
            let worktrees: [(
                session: WorkspaceTmuxSessionSelection,
                hostName: String,
                canRequestKill: Bool,
                keywords: [String]
            )] = section.projects.flatMap { project in
                project.worktrees.compactMap { worktree in
                    guard let session = WorkspaceSidebarModel
                        .tmuxSessionSelection(for: worktree)
                    else { return nil }
                    return (
                        session,
                        section.host.name,
                        WorkspaceSidebarModel.canRequestKill(
                            session,
                            in: snapshot,
                            activeSelection: activeSelection,
                            activeSelectionIsConnected:
                            activeSelectionIsConnected
                        ),
                        [
                            worktree.name,
                            worktree.path,
                            project.project.name,
                            section.row.title,
                        ]
                    )
                }
            }
            let directories: [(
                session: WorkspaceTmuxSessionSelection,
                hostName: String,
                canRequestKill: Bool,
                keywords: [String]
            )] = section.directoryWorkspaceRows.compactMap { row in
                guard case let .directoryWorkspace(directoryID) = row.target,
                      let directory = snapshot.directoryWorkspace(
                          id: directoryID
                      )
                else { return nil }
                let session = WorkspaceSidebarModel.tmuxSessionSelection(
                    for: directory
                )
                return (
                    session,
                    section.host.name,
                    WorkspaceSidebarModel.canRequestKill(
                        session,
                        in: snapshot,
                        activeSelection: activeSelection,
                        activeSelectionIsConnected: activeSelectionIsConnected
                    ),
                    [
                        directory.name,
                        directory.path,
                        section.row.title,
                    ]
                )
            }
            let workspaceSessions = worktrees + directories
            let workspaceSessionIDs = Set(
                workspaceSessions.map { $0.session.id }
            )
            return workspaceSessions + discovered.filter {
                !workspaceSessionIDs.contains($0.session.id)
            }
        }

        return sessions.flatMap {
            session, hostName, canRequestKill, keywords in
            var commands = [
                WorkspaceCommandItem(
                    id: "open-tmux-session-\(session.id)",
                    title: "Open tmux session: \(session.name)",
                    subtitle: "Attach on \(hostName).",
                    keywords: ["open", "attach", "tmux", "session"]
                        + keywords,
                    action: .openTmuxSession(session)
                ),
            ]
            if WorkspaceSidebarModel.canRequestRename(session, in: snapshot) {
                commands.append(WorkspaceCommandItem(
                    id: "rename-tmux-session-\(session.id)",
                    title: "Rename tmux session: \(session.name)",
                    subtitle: "Rename on \(hostName).",
                    keywords: ["rename", "tmux", "session"] + keywords,
                    action: .renameTmuxSession(session)
                ))
            }
            if canRequestKill {
                commands.append(WorkspaceCommandItem(
                    id: "kill-tmux-session-\(session.id)",
                    title: "Kill tmux session: \(session.name)",
                    subtitle: "Terminate every pane and process on \(hostName).",
                    keywords: [
                        "kill", "terminate", "stop", "tmux", "session",
                    ] + keywords,
                    action: .killTmuxSession(session)
                ))
            }
            return commands
        }
    }

    private static func activeTmuxThemeCommands(
        activeSelection: WorkspaceTmuxSessionSelection?,
        activeSelectionIsConnected: Bool,
        canApplyTheme: Bool
    ) -> [WorkspaceCommandItem] {
        guard let activeSelection,
              activeSelectionIsConnected,
              canApplyTheme
        else { return [] }
        return [
            WorkspaceCommandItem(
                id: "apply-theme-to-current-tmux-session",
                title: "Apply Theme to Current Session",
                subtitle: "Apply the selected theme to \(activeSelection.name) and every attached client.",
                keywords: [
                    "apply", "retheme", "theme", "tmux", "session",
                    activeSelection.name,
                ],
                action: .applyThemeToCurrentTmuxSession(
                    activeSelection
                )
            ),
        ]
    }

    /// Each saved session's row, as palette commands.
    private static func savedTmuxSessionCommands(
        in snapshot: WorkspaceSnapshot,
        continuesInterruptedAgents: Bool,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ).flatMap { section in
            section.sessionRows(for: .tmux).flatMap { row -> [WorkspaceCommandItem] in
                guard let saved = row.savedTmuxSession,
                      !row.savedTmuxSessionIsRestoring
                else { return [] }
                let name = saved.session.name
                let keywords = [
                    "tmux", "session", "saved", "reboot", name,
                    section.host.name, section.row.title,
                ]
                var commands = [
                    WorkspaceCommandItem(
                        id: "restore-saved-tmux-session-\(saved.entryID)",
                        title: "Restore tmux session: \(name)",
                        subtitle: "Rebuild it and resume its agents on \(section.host.name).",
                        keywords: ["restore", "attach"] + keywords,
                        action: .restoreSavedTmuxSession(saved)
                    ),
                ]
                if saved.canContinue, !continuesInterruptedAgents {
                    commands.append(WorkspaceCommandItem(
                        id: "restore-and-continue-saved-tmux-session-\(saved.entryID)",
                        title: "Restore and continue tmux session: \(name)",
                        subtitle: "Resume it and tell its interrupted agents to continue"
                            + " on \(section.host.name).",
                        keywords: ["restore", "continue", "interrupted", "attach"] + keywords,
                        action: .restoreAndContinueSavedTmuxSession(saved)
                    ))
                }
                return commands + [
                    WorkspaceCommandItem(
                        id: "dismiss-saved-tmux-session-\(saved.entryID)",
                        title: "Dismiss saved tmux session: \(name)",
                        subtitle: "Stop offering it for restore on \(section.host.name).",
                        keywords: ["dismiss", "forget", "delete"] + keywords,
                        action: .dismissSavedTmuxSession(saved)
                    ),
                ]
            }
        }
    }

    private static func herdrSessionCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String,
        pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection>
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ).flatMap { section in
            section.sessionRows(for: .herdrTUI).flatMap { row -> [WorkspaceCommandItem] in
                guard case let .herdrSession(hostID, name) = row.target else {
                    return []
                }
                let session = WorkspaceHerdrSessionSelection(hostID: hostID, name: name)
                guard !pendingHerdrSessions.contains(session) else { return [] }
                let keywords = [
                    "herdr", "session", name,
                    section.host.name, section.row.title,
                ]
                switch row.herdrSessionState {
                case .running:
                    return [
                        WorkspaceCommandItem(
                            id: "open-herdr-session-\(session.id)",
                            title: "Open Herdr TUI session: \(name)",
                            subtitle: "Attach on \(section.host.name).",
                            keywords: ["open", "attach"] + keywords,
                            action: .openHerdrSession(session)
                        ),
                        WorkspaceCommandItem(
                            id: "stop-herdr-session-\(session.id)",
                            title: "Stop Herdr TUI session: \(name)",
                            subtitle: "Stop every process on \(section.host.name).",
                            keywords: ["stop", "terminate"] + keywords,
                            action: .stopHerdrSession(session)
                        ),
                    ]
                case .stopped:
                    var commands = [WorkspaceCommandItem(
                        id: "restart-herdr-session-\(session.id)",
                        title: "Restart Herdr TUI session: \(name)",
                        subtitle: "Restore its saved shape and attach on \(section.host.name).",
                        keywords: ["restart", "start", "attach"] + keywords,
                        action: .restartHerdrSession(session)
                    )]
                    if row.herdrSessionIsDefault != true {
                        commands.append(WorkspaceCommandItem(
                            id: "delete-herdr-session-\(session.id)",
                            title: "Delete Herdr TUI session: \(name)",
                            subtitle: "Permanently remove its saved state on \(section.host.name).",
                            keywords: ["delete", "remove"] + keywords,
                            action: .deleteHerdrSession(session)
                        ))
                    }
                    return commands
                case nil:
                    return []
                }
            }
        }
    }

    private static func backendTerminalCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ).flatMap { section in
            (section.sessionRows(for: .herdrTerminal) + section.sessionRows(for: .rex))
                .flatMap { row -> [WorkspaceCommandItem] in
                    guard case let .backendTerminal(hostID, kind, address) = row.target else {
                        return []
                    }
                    let terminal = WorkspaceBackendTerminalSelection(
                        hostID: hostID, kind: kind, address: address
                    )
                    let backend = kind == .rex ? "Rex" : "Herdr"
                    let noun = if kind == .rex {
                        "session"
                    } else if terminal.showsWindow {
                        "tab"
                    } else {
                        "terminal"
                    }
                    let keywords = [
                        backend.lowercased(), noun, "terminal",
                        row.title, address, section.host.name, section.row.title,
                    ]
                    var items = [
                        WorkspaceCommandItem(
                            id: "open-backend-terminal-\(terminal.id)",
                            title: "Open \(backend) \(noun): \(row.title)",
                            subtitle: "\(row.subtitle ?? address) on \(section.host.name)",
                            keywords: ["open", "attach"] + keywords,
                            action: .openBackendTerminal(terminal)
                        ),
                    ]
                    if kind == .rex {
                        items.append(WorkspaceCommandItem(
                            id: "rename-rex-session-\(terminal.id)",
                            title: "Rename Rex session: \(row.title)",
                            subtitle: "Change this session's label on \(section.host.name).",
                            keywords: ["rename", "label"] + keywords,
                            action: .renameRexSession(terminal)
                        ))
                        items.append(WorkspaceCommandItem(
                            id: "kill-rex-session-\(terminal.id)",
                            title: "Kill Rex session: \(row.title)",
                            subtitle: "End every window and program in this session on \(section.host.name).",
                            keywords: ["kill", "terminate", "delete", "close"] + keywords,
                            action: .killRexSession(terminal)
                        ))
                    }
                    return items
                }
        }
    }

    private static func t3ThreadCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ).flatMap { section in
            section.sessionRows(for: .t3Thread)
                .flatMap { row -> [WorkspaceCommandItem] in
                    guard case let .t3Thread(hostID, environmentID, threadID) = row.target else {
                        return []
                    }
                    let thread = WorkspaceT3ThreadSelection(
                        hostID: hostID,
                        environmentID: environmentID,
                        threadID: threadID
                    )
                    var items = [
                        WorkspaceCommandItem(
                            id: "open-t3-thread-\(thread.id)",
                            title: "Open T3 thread: \(row.title)",
                            subtitle: "\(row.subtitle ?? threadID) on \(section.host.name)",
                            keywords: [
                                "t3", "t3code", "thread", "open",
                                row.title, threadID, section.host.name, section.row.title,
                            ],
                            action: .openT3Thread(thread)
                        ),
                    ]
                    if !row.t3ThreadIsOffline, !row.t3ThreadIsSettled {
                        items.append(
                            WorkspaceCommandItem(
                                id: "settle-t3-thread-\(thread.id)",
                                title: "Settle T3 thread: \(row.title)",
                                subtitle: "Mark settled in T3 Code on \(section.host.name)",
                                keywords: [
                                    "t3", "t3code", "thread", "settle", "done", "archive",
                                    row.title, threadID, section.host.name, section.row.title,
                                ],
                                action: .settleT3Thread(thread)
                            )
                        )
                    }
                    return items
                }
        }
    }

    private static func zellijSessionCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility,
        worktreeOrderRawValue: String,
        sessionOrderRawValue: String
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue
        ).flatMap { section in
            section.sessionRows(for: .zellij).flatMap { row -> [WorkspaceCommandItem] in
                guard case let .zellijSession(hostID, name) = row.target else {
                    return []
                }
                let session = WorkspaceZellijSessionSelection(
                    hostID: hostID,
                    name: name
                )
                let keywords = [
                    "zellij", "session", name,
                    section.host.name, section.row.title,
                ]
                return [
                    WorkspaceCommandItem(
                        id: "open-zellij-session-\(session.id)",
                        title: "Open Zellij session: \(name)",
                        subtitle: "Attach on \(section.host.name).",
                        keywords: ["open", "attach"] + keywords,
                        action: .openZellijSession(session)
                    ),
                    WorkspaceCommandItem(
                        id: "kill-zellij-session-\(session.id)",
                        title: "Kill Zellij session: \(name)",
                        subtitle: "Terminate every pane and process on \(section.host.name).",
                        keywords: ["kill", "terminate", "stop"] + keywords,
                        action: .killZellijSession(session)
                    ),
                ]
            }
        }
    }

    private static func newWorktreeCommands(
        in snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection,
        shortcuts: ResolvedApplicationShortcuts
    ) -> [WorkspaceCommandItem] {
        orderedSidebarProjects(in: snapshot, selection: selection)
            .filter { snapshot.canCreateWorktree(in: $0.project) }
            .map { sidebarProject in
                let project = sidebarProject.project
                let projectName = sidebarProject.row.title
                let host = snapshot.host(id: project.hostID)
                return WorkspaceCommandItem(
                    id: "new-worktree-\(project.id.uuidString)",
                    title: "New Worktree in \(projectName)",
                    subtitle: host.map { "Create with kwt on \($0.name)." }
                        ?? "Create with kwt.",
                    keywords: [
                        "new", "create", "worktree", "kwt",
                        projectName, project.rootPath,
                    ],
                    shortcutAction: project.id == selectedProjectID(
                        from: selection,
                        in: snapshot
                    ) ? .newWorktree : nil,
                    shortcut: project.id == selectedProjectID(
                        from: selection,
                        in: snapshot
                    ) ? shortcuts[.newWorktree] : nil,
                    action: .newWorktree(project.id)
                )
            }
    }

    private static func importPullRequestCommands(
        in snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection,
        shortcuts: ResolvedApplicationShortcuts
    ) -> [WorkspaceCommandItem] {
        orderedSidebarProjects(in: snapshot, selection: selection)
            .filter {
                snapshot.canImportPullRequest(in: $0.project)
            }
            .map { sidebarProject in
                let project = sidebarProject.project
                let projectName = sidebarProject.row.title
                let host = snapshot.host(id: project.hostID)
                return WorkspaceCommandItem(
                    id: "import-pr-\(project.id.uuidString)",
                    title: "Import Pull Request in \(projectName)",
                    subtitle: host.map {
                        "Discover and import with kwt on \($0.name)."
                    } ?? "Discover and import with kwt.",
                    keywords: [
                        "import", "pull", "request", "pr", "kwt",
                        projectName, project.rootPath,
                    ],
                    shortcutAction: project.id == selectedProjectID(
                        from: selection,
                        in: snapshot
                    ) ? .importPullRequest : nil,
                    shortcut: project.id == selectedProjectID(
                        from: selection,
                        in: snapshot
                    ) ? shortcuts[.importPullRequest] : nil,
                    action: .importPullRequest(project.id)
                )
            }
    }

    private static func projectCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility = .default
    ) -> [WorkspaceCommandItem] {
        WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility
        ).flatMap { section in
            section.projects.map { sidebarProject in
                let row = sidebarProject.row
                return WorkspaceCommandItem(
                    id: "project-\(sidebarProject.project.id.uuidString)",
                    title: "Select Project: \(row.title)",
                    subtitle: row.subtitle ?? "",
                    keywords: [
                        row.title,
                        row.subtitle ?? "",
                        sidebarProject.project.rootPath,
                        section.row.title,
                    ],
                    action: row.selectAction
                )
            }
        }
    }

    private static func worktreeCommands(
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility = .default,
        worktreeOrderRawValue: String = ""
    ) -> [WorkspaceCommandItem] {
        let rows = WorkspaceSidebarModel.sections(
            in: snapshot,
            visibility: visibility,
            worktreeOrderRawValue: worktreeOrderRawValue
        )
        .flatMap { section in
            section.projects.flatMap { sidebarProject in
                sidebarProject.worktreeRows.map {
                    (row: $0, section: section, project: sidebarProject)
                }
            }
        }

        return rows.compactMap { item in
            guard case let .worktree(worktreeID) = item.row.target,
                  let worktree = snapshot.worktree(id: worktreeID)
            else {
                return nil
            }
            let projectName = snapshot.project(id: worktree.projectID)?.name ?? ""
            let hostName = snapshot.host(id: worktree.hostID)?.name ?? ""
            return WorkspaceCommandItem(
                id: "worktree-\(worktree.id.uuidString)",
                title: "Switch to Worktree: \(item.row.title)",
                subtitle: "\(worktree.branch) · \(worktree.path)",
                keywords: [
                    item.row.title,
                    worktree.sidebarSubtitle,
                    worktree.branch,
                    worktree.path,
                    projectName,
                    hostName,
                    item.project.row.title,
                    item.section.row.title,
                ],
                action: item.row.selectAction
            )
        }
    }

}

private extension WorkspaceSidebarRow {
    var selectAction: WorkspaceCommandAction {
        .select(target)
    }
}
