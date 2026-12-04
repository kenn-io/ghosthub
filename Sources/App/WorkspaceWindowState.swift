import Foundation
import GhosthubBackendTerminal
import GhosthubUI
import GhosthubWorkspace

enum WorktreeGeneration {
    /// Returns the value only when it is a durable kwt generation
    /// (32 lowercase hex characters); any other value is not identity.
    static func canonical(_ value: String?) -> String? {
        guard let value,
              value.range(
                  of: #"^[0-9a-f]{32}$"#,
                  options: .regularExpression
              ) != nil
        else { return nil }
        return value
    }

    static func isCanonical(_ value: String?) -> Bool {
        canonical(value) != nil
    }
}

private func isValidOptionalWorktreeGeneration(_ value: String?) -> Bool {
    value == nil || WorktreeGeneration.isCanonical(value)
}

struct WorkspaceNavigationDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var projectKey: String?
    var worktreeGeneration: String?
    var directoryWorkspacePath: String?

    init(
        hostKey: String,
        projectKey: String? = nil,
        worktreeGeneration: String? = nil,
        directoryWorkspacePath: String? = nil
    ) {
        self.hostKey = hostKey
        self.projectKey = projectKey
        self.worktreeGeneration = worktreeGeneration
        self.directoryWorkspacePath = directoryWorkspacePath
    }
}

enum WorkspaceTmuxOwnerDescriptor: Codable, Hashable, Sendable {
    case unbound
    case worktree(generation: String)
    case directoryWorkspace(path: String)
}

struct WorkspaceTmuxDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var sessionName: String
    var socketName: String?
    var tmuxAttachMode: TmuxAttachMode?
    var owner: WorkspaceTmuxOwnerDescriptor

    init(
        hostKey: String,
        sessionName: String,
        socketName: String?,
        tmuxAttachMode: TmuxAttachMode? = nil,
        owner: WorkspaceTmuxOwnerDescriptor
    ) {
        self.hostKey = hostKey
        self.sessionName = sessionName
        self.socketName = socketName
        self.tmuxAttachMode = Self.persistedAttachMode(
            tmuxAttachMode,
            owner: owner
        )
        self.owner = owner
    }

    private enum CodingKeys: String, CodingKey {
        case hostKey
        case sessionName
        case socketName
        case tmuxAttachMode
        case owner
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        hostKey = try container.decode(String.self, forKey: .hostKey)
        sessionName = try container.decode(String.self, forKey: .sessionName)
        socketName = try container.decodeIfPresent(
            String.self,
            forKey: .socketName
        )
        owner = try container.decode(
            WorkspaceTmuxOwnerDescriptor.self,
            forKey: .owner
        )
        tmuxAttachMode = try container.decodeIfPresent(
            TmuxAttachMode.self,
            forKey: .tmuxAttachMode
        )
    }

    private static func persistedAttachMode(
        _ mode: TmuxAttachMode?,
        owner: WorkspaceTmuxOwnerDescriptor
    ) -> TmuxAttachMode? {
        if let mode {
            return mode
        }
        return switch owner {
        case .unbound:
            nil
        case .worktree, .directoryWorkspace:
            .direct
        }
    }
}

struct WorkspaceHerdrDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var sessionName: String
}

struct WorkspaceZellijDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var sessionName: String
}

struct WorkspaceBackendTerminalDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var kind: BackendTerminalKind
    var address: String
}

struct WorkspaceT3ThreadDescriptor: Codable, Hashable, Sendable {
    var hostKey: String
    var hostKind: HostKind? = nil
    var environmentID: String
    var threadID: String
}

enum WorkspaceWindowLaunchIntent: Hashable, Sendable {
    case openWorktree
}

enum WorkspaceWindowTitle {
    static func normalized(_ value: String?) -> String? {
        guard let title = value?.trimmingCharacters(
            in: .whitespacesAndNewlines
        ), !title.isEmpty else {
            return nil
        }
        return title
    }
}

struct WorkspaceWindowFrame: Codable, Hashable, Sendable {
    var x: Double
    var y: Double
    var width: Double
    var height: Double
}

struct WorkspaceWindowState: Codable, Hashable, Sendable {
    var windowID: UUID
    var navigation: WorkspaceNavigationDescriptor?
    var tmux: WorkspaceTmuxDescriptor?
    var herdr: WorkspaceHerdrDescriptor? = nil
    var zellij: WorkspaceZellijDescriptor? = nil
    var backendTerminal: WorkspaceBackendTerminalDescriptor? = nil
    var t3Thread: WorkspaceT3ThreadDescriptor? = nil
    var customTitle: String? = nil
    /// Captured immediately before an update, independently of native Resume.
    var frame: WorkspaceWindowFrame? = nil

    private enum CodingKeys: String, CodingKey {
        case windowID, navigation, tmux, herdr, zellij, backendTerminal, t3Thread
        case customTitle, frame
    }

    static func fresh(windowID: UUID = UUID()) -> Self {
        Self(windowID: windowID, navigation: nil, tmux: nil)
    }

    static func capture(
        windowID: UUID,
        selection: WorkspaceSelection,
        activeTmux: WorkspaceTmuxSessionSelection?,
        activeHerdr: WorkspaceHerdrSessionSelection? = nil,
        activeZellij: WorkspaceZellijSessionSelection? = nil,
        activeBackendTerminal: WorkspaceBackendTerminalSelection? = nil,
        activeT3Thread: WorkspaceT3ThreadSelection? = nil,
        snapshot: WorkspaceSnapshot
    ) -> Self {
        let host = snapshot.host(id: selection.selectedHostID)
        let project = selection.selectedProjectID.flatMap {
            snapshot.project(id: $0)
        }
        let worktree = selection.selectedWorktreeID.flatMap {
            snapshot.worktree(id: $0)
        }
        let directoryWorkspace = selection.selectedDirectoryWorkspaceID
            .flatMap { snapshot.directoryWorkspace(id: $0) }
        let observedGeneration = activeTmux.flatMap { active -> String? in
            guard active.worktreeID == selection.selectedWorktreeID,
                  active.worktreeGeneration != nil
            else { return nil }
            return WorktreeGeneration.canonical(active.worktreeGeneration)
        }
        let worktreeGeneration: String?
        if activeTmux?.worktreeID == selection.selectedWorktreeID,
           activeTmux?.worktreeGeneration != nil {
            worktreeGeneration = observedGeneration
        } else {
            worktreeGeneration = WorktreeGeneration.canonical(
                worktree?.generation
            )
        }
        let navigation = host.map {
            WorkspaceNavigationDescriptor(
                hostKey: $0.configKey,
                projectKey: project?.scopedKey,
                worktreeGeneration: worktreeGeneration,
                directoryWorkspacePath: directoryWorkspace?.path
            )
        }
        // A session can outlive navigation elsewhere for one frame before
        // the lifecycle modifier detaches it. Persist a tmux descriptor
        // only when its host and worktree ownership match the captured
        // navigation; otherwise keep the navigation alone rather than
        // emitting a combination the resolver rejects outright.
        let hasContradictoryPresentations = [
            activeTmux != nil,
            activeHerdr != nil,
            activeZellij != nil,
            activeBackendTerminal != nil,
            activeT3Thread != nil,
        ].filter { $0 }.count > 1
        let tmux = activeTmux.flatMap { active -> WorkspaceTmuxDescriptor? in
            guard !hasContradictoryPresentations else { return nil }
            guard let activeHost = snapshot.host(id: active.hostID),
                  let navigation,
                  activeHost.configKey == navigation.hostKey
            else { return nil }
            let owner: WorkspaceTmuxOwnerDescriptor
            if let directoryWorkspaceID = active.directoryWorkspaceID {
                guard let workspace = snapshot.directoryWorkspace(
                    id: directoryWorkspaceID
                ),
                    workspace.id == selection.selectedDirectoryWorkspaceID,
                    workspace.path == navigation.directoryWorkspacePath,
                    active.workspacePath == workspace.path,
                    active.socketName == workspace.tmuxSocketName,
                    active.tmuxAttachMode == workspace.tmuxAttachMode
                else { return nil }
                owner = .directoryWorkspace(path: workspace.path)
            } else if let worktreeID = active.worktreeID {
                guard let workspace = snapshot.worktree(id: worktreeID),
                      active.socketName == workspace.tmuxSocketName,
                      active.tmuxAttachMode == workspace.tmuxAttachMode
                else { return nil }
                let generation = active.worktreeGeneration == nil
                    ? WorktreeGeneration.canonical(
                        workspace.generation
                    )
                    : WorktreeGeneration.canonical(
                        active.worktreeGeneration
                    )
                guard let generation,
                      generation == navigation.worktreeGeneration
                else { return nil }
                owner = .worktree(generation: generation)
            } else {
                guard selection.selectedProjectID == nil,
                      selection.selectedWorktreeID == nil,
                      selection.selectedDirectoryWorkspaceID == nil,
                      active.tmuxAttachMode == nil
                else { return nil }
                owner = .unbound
            }
            return WorkspaceTmuxDescriptor(
                hostKey: activeHost.configKey,
                sessionName: active.name,
                socketName: active.socketName,
                tmuxAttachMode: active.tmuxAttachMode,
                owner: owner
            )
        }
        let herdr = activeHerdr.flatMap {
            active -> WorkspaceHerdrDescriptor? in
            guard !hasContradictoryPresentations,
                  let activeHost = snapshot.host(id: active.hostID),
                  let navigation,
                  activeHost.configKey == navigation.hostKey,
                  selection.selectedProjectID == nil,
                  selection.selectedWorktreeID == nil,
                  selection.selectedDirectoryWorkspaceID == nil,
                  !active.name.trimmingCharacters(
                      in: .whitespacesAndNewlines
                  ).isEmpty
            else { return nil }
            return WorkspaceHerdrDescriptor(
                hostKey: activeHost.configKey,
                sessionName: active.name
            )
        }
        let zellij = activeZellij.flatMap {
            active -> WorkspaceZellijDescriptor? in
            guard !hasContradictoryPresentations,
                  let activeHost = snapshot.host(id: active.hostID),
                  let navigation,
                  activeHost.configKey == navigation.hostKey,
                  selection.selectedProjectID == nil,
                  selection.selectedWorktreeID == nil,
                  selection.selectedDirectoryWorkspaceID == nil,
                  !active.name.trimmingCharacters(
                      in: .whitespacesAndNewlines
                  ).isEmpty
            else { return nil }
            return WorkspaceZellijDescriptor(
                hostKey: activeHost.configKey,
                sessionName: active.name
            )
        }
        let backendTerminal = activeBackendTerminal.flatMap {
            active -> WorkspaceBackendTerminalDescriptor? in
            guard !hasContradictoryPresentations,
                  let activeHost = snapshot.host(id: active.hostID),
                  let navigation,
                  activeHost.configKey == navigation.hostKey,
                  selection.selectedProjectID == nil,
                  selection.selectedWorktreeID == nil,
                  selection.selectedDirectoryWorkspaceID == nil,
                  !active.address.trimmingCharacters(
                      in: .whitespacesAndNewlines
                  ).isEmpty
            else { return nil }
            return WorkspaceBackendTerminalDescriptor(
                hostKey: activeHost.configKey,
                kind: active.kind,
                address: active.address
            )
        }
        let t3Thread = activeT3Thread.flatMap {
            active -> WorkspaceT3ThreadDescriptor? in
            guard !hasContradictoryPresentations,
                  let activeHost = snapshot.host(id: active.hostID),
                  let navigation,
                  activeHost.id == host?.id,
                  activeHost.configKey == navigation.hostKey,
                  selection.selectedProjectID == nil,
                  selection.selectedWorktreeID == nil,
                  selection.selectedDirectoryWorkspaceID == nil,
                  !active.environmentID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  !active.threadID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { return nil }
            return WorkspaceT3ThreadDescriptor(
                hostKey: activeHost.configKey,
                hostKind: activeHost.kind,
                environmentID: active.environmentID,
                threadID: active.threadID
            )
        }
        return Self(
            windowID: windowID,
            navigation: navigation,
            tmux: tmux,
            herdr: herdr,
            zellij: zellij,
            backendTerminal: backendTerminal,
            t3Thread: t3Thread
        )
    }

    func withCustomTitle(_ value: String?) -> Self {
        var copy = self
        copy.customTitle = WorkspaceWindowTitle.normalized(value)
        return copy
    }
}

enum ProjectWorktreeWindowPlan {
    static func isAvailable(
        project: ProjectSummary,
        host: HostSummary,
        worktrees: [WorktreeSummary]
    ) -> Bool {
        guard !worktrees.isEmpty,
              !project.isStale,
              project.hostID == host.id,
              !host.configKey.trimmingCharacters(
                  in: .whitespacesAndNewlines
              ).isEmpty,
              !project.scopedKey.trimmingCharacters(
                  in: .whitespacesAndNewlines
              ).isEmpty
        else { return false }

        return worktrees.allSatisfy { worktree in
            worktree.hostID == host.id
                && worktree.projectID == project.id
                && !worktree.isStale
                && WorktreeGeneration.canonical(worktree.generation) != nil
                && worktree.tmuxSessionName.map {
                    !$0.trimmingCharacters(
                        in: .whitespacesAndNewlines
                    ).isEmpty
                } == true
                && (worktree.tmuxSocketName.map {
                    !$0.trimmingCharacters(
                        in: .whitespacesAndNewlines
                    ).isEmpty
                } ?? true)
        }
    }

    static func states(
        project: ProjectSummary,
        host: HostSummary,
        worktrees: [WorktreeSummary]
    ) -> [WorkspaceWindowState]? {
        guard isAvailable(
            project: project,
            host: host,
            worktrees: worktrees
        ) else { return nil }

        return worktrees.map { worktree in
            let generation = WorktreeGeneration.canonical(
                worktree.generation
            )!
            let sessionName = worktree.tmuxSessionName!

            return WorkspaceWindowState(
                windowID: UUID(),
                navigation: WorkspaceNavigationDescriptor(
                    hostKey: host.configKey,
                    projectKey: project.scopedKey,
                    worktreeGeneration: generation
                ),
                tmux: WorkspaceTmuxDescriptor(
                    hostKey: host.configKey,
                    sessionName: sessionName,
                    socketName: worktree.tmuxSocketName,
                    tmuxAttachMode: worktree.tmuxAttachMode,
                    owner: .worktree(generation: generation)
                )
            )
        }
    }
}

enum UpdateRelaunchStatePolicy {
    static func replacement(
        presented: WorkspaceWindowState?,
        current: WorkspaceWindowState
    ) -> WorkspaceWindowState? {
        guard let presented, presented != current else { return nil }
        return current
    }
}

struct WorkspaceWindowStateBuffer {
    private(set) var retained: WorkspaceWindowState
    private var pendingPresentations: [WorkspaceWindowState] = []
    private var awaitsLateRestoration = false

    init(retained: WorkspaceWindowState = .fresh()) {
        self.retained = retained
    }

    mutating func beginAppearance(
        with presented: WorkspaceWindowState?
    ) -> WorkspaceWindowState? {
        awaitsLateRestoration = presented == nil
        guard let presented else { return nil }
        retained = presented
        return presented
    }

    mutating func prepareToPresent(_ state: WorkspaceWindowState) {
        retained = state
        pendingPresentations.append(state)
    }

    mutating func receive(
        _ presented: WorkspaceWindowState?
    ) -> WorkspaceWindowState? {
        guard let presented else { return nil }

        if let index = pendingPresentations.firstIndex(of: presented) {
            pendingPresentations.remove(at: index)
            return nil
        }

        retained = presented
        guard awaitsLateRestoration else { return nil }
        awaitsLateRestoration = false
        return presented
    }

    func resolved(_ presented: WorkspaceWindowState?) -> WorkspaceWindowState {
        presented ?? retained
    }
}

enum WorkspaceRestoredPresentation: Equatable, Sendable {
    case tmux(WorkspaceTmuxSessionSelection)
    case herdr(WorkspaceHerdrSessionSelection)
    case zellij(WorkspaceZellijSessionSelection)
    case backendTerminal(WorkspaceBackendTerminalSelection)
    case t3Thread(WorkspaceT3ThreadSelection)
}

enum WorkspaceRestorationResolution: Equatable, Sendable {
    case invalid
    case pending(selection: WorkspaceSelection?)
    case ready(
        selection: WorkspaceSelection,
        presentation: WorkspaceRestoredPresentation?
    )
    case needsExactTmuxProbe(
        selection: WorkspaceSelection,
        tmux: WorkspaceTmuxSessionSelection
    )
}

enum WorkspaceWindowRestorationResolver {
    static func resolve(
        _ state: WorkspaceWindowState,
        in snapshot: WorkspaceSnapshot,
        launchIntent: WorkspaceWindowLaunchIntent? = nil,
        herdrFreshHostIDs: Set<UUID> = [],
        zellijFreshHostIDs: Set<UUID> = [],
        backendTerminalFreshHostIDs: Set<UUID> = [],
        t3ThreadFreshHostIDs: Set<UUID> = [],
        pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection> = []
    ) -> WorkspaceRestorationResolution {
        guard let navigation = state.navigation,
              isNonblank(navigation.hostKey),
              isValidOptional(navigation.projectKey),
              isValidOptionalWorktreeGeneration(
                  navigation.worktreeGeneration
              ),
              navigation.worktreeGeneration == nil
              || navigation.projectKey != nil,
              navigation.directoryWorkspacePath == nil
              || (navigation.projectKey == nil
                  && navigation.worktreeGeneration == nil),
              isValidOptional(navigation.directoryWorkspacePath)
        else { return .invalid }

        let presentationCount = [
            state.tmux != nil,
            state.herdr != nil,
            state.zellij != nil,
            state.backendTerminal != nil,
            state.t3Thread != nil,
        ].filter { $0 }.count
        guard presentationCount <= 1 else {
            return .invalid
        }
        if launchIntent == .openWorktree {
            guard let tmux = state.tmux,
                  case .worktree = tmux.owner
            else { return .invalid }
        }

        if let tmux = state.tmux {
            guard isNonblank(tmux.hostKey),
                  isNonblank(tmux.sessionName),
                  isValidOptional(tmux.socketName),
                  tmux.hostKey == navigation.hostKey
            else { return .invalid }
            switch tmux.owner {
            case .unbound:
                guard navigation.worktreeGeneration == nil,
                      navigation.directoryWorkspacePath == nil,
                      tmux.tmuxAttachMode == nil
                else { return .invalid }
            case let .worktree(generation):
                guard WorktreeGeneration.canonical(generation) != nil,
                      generation == navigation.worktreeGeneration,
                      navigation.directoryWorkspacePath == nil
                else { return .invalid }
            case let .directoryWorkspace(path):
                guard isNonblank(path),
                      path == navigation.directoryWorkspacePath,
                      navigation.projectKey == nil,
                      navigation.worktreeGeneration == nil
                else { return .invalid }
            }
        }

        if let herdr = state.herdr {
            guard isNonblank(herdr.hostKey),
                  isNonblank(herdr.sessionName),
                  herdr.hostKey == navigation.hostKey,
                  navigation.projectKey == nil,
                  navigation.worktreeGeneration == nil,
                  navigation.directoryWorkspacePath == nil
            else { return .invalid }
        }
        if let zellij = state.zellij {
            guard isNonblank(zellij.hostKey),
                  isNonblank(zellij.sessionName),
                  zellij.hostKey == navigation.hostKey,
                  navigation.projectKey == nil,
                  navigation.worktreeGeneration == nil,
                  navigation.directoryWorkspacePath == nil
            else { return .invalid }
        }

        if let terminal = state.backendTerminal {
            guard isNonblank(terminal.hostKey),
                  isNonblank(terminal.address),
                  terminal.hostKey == navigation.hostKey,
                  navigation.projectKey == nil,
                  navigation.worktreeGeneration == nil,
                  navigation.directoryWorkspacePath == nil
            else { return .invalid }
        }

        if let thread = state.t3Thread {
            guard isNonblank(thread.hostKey),
                  isNonblank(thread.environmentID),
                  isNonblank(thread.threadID),
                  thread.hostKey == navigation.hostKey,
                  navigation.projectKey == nil,
                  navigation.worktreeGeneration == nil,
                  navigation.directoryWorkspacePath == nil
            else { return .invalid }
        }

        guard let host = snapshot.hosts.first(where: { candidate in
            candidate.configKey == navigation.hostKey
                && (state.t3Thread?.hostKind == nil || candidate.kind == state.t3Thread?.hostKind)
        }) else {
            return .pending(selection: nil)
        }
        var selection = WorkspaceSelection(selectedHostID: host.id)

        if let projectKey = navigation.projectKey {
            guard let project = snapshot.projects.first(where: {
                $0.hostID == host.id
                    && $0.scopedKey == projectKey
                    && !$0.isStale
            }) else {
                return .pending(selection: selection)
            }
            selection.selectedProjectID = project.id

            if let worktreeGeneration = navigation.worktreeGeneration {
                guard let worktree = snapshot.worktrees.first(where: {
                    $0.hostID == host.id
                        && $0.projectID == project.id
                        && $0.generation == worktreeGeneration
                        && !$0.isStale
                }) else {
                    return .pending(selection: selection)
                }
                selection.selectedWorktreeID = worktree.id
            }
        } else if let directoryWorkspacePath =
            navigation.directoryWorkspacePath {
            guard let workspace = snapshot.directoryWorkspaces.first(where: {
                $0.hostID == host.id
                    && $0.path == directoryWorkspacePath
            }) else {
                return .pending(selection: selection)
            }
            selection.selectedDirectoryWorkspaceID = workspace.id
        }

        if let herdr = state.herdr {
            let herdrSelection = WorkspaceHerdrSessionSelection(
                hostID: host.id,
                name: herdr.sessionName
            )
            guard herdrFreshHostIDs.contains(host.id),
                  !pendingHerdrSessions.contains(herdrSelection),
                  host.herdrSessions.contains(where: {
                      $0.name == herdr.sessionName
                          && $0.state == .running
                  })
            else { return .pending(selection: selection) }
            return .ready(
                selection: selection,
                presentation: .herdr(herdrSelection)
            )
        }

        if let zellij = state.zellij {
            let zellijSelection = WorkspaceZellijSessionSelection(
                hostID: host.id,
                name: zellij.sessionName
            )
            guard zellijFreshHostIDs.contains(host.id),
                  host.zellijSessions.contains(where: {
                      $0.name == zellij.sessionName
                  })
            else { return .pending(selection: selection) }
            return .ready(
                selection: selection,
                presentation: .zellij(zellijSelection)
            )
        }

        if let terminal = state.backendTerminal {
            guard backendTerminalFreshHostIDs.contains(host.id) else {
                return .pending(selection: selection)
            }
            // Migrate saved Ghosthub 0.14 Rex `window:` selections to their
            // owning `session:` row before checking exact address matches.
            if terminal.kind == .rex, RexInventory.isWindowID(terminal.address) {
                guard let owningSession = host.backendTerminals.first(where: {
                    $0.kind == .rex && $0.rexWindowIDs.contains(terminal.address)
                }) else {
                    return .pending(selection: selection)
                }
                let migratedSelection = WorkspaceBackendTerminalSelection(
                    hostID: host.id,
                    kind: .rex,
                    address: owningSession.address
                )
                return .ready(
                    selection: selection,
                    presentation: .backendTerminal(migratedSelection)
                )
            }
            let terminalSelection = WorkspaceBackendTerminalSelection(
                hostID: host.id,
                kind: terminal.kind,
                address: terminal.address
            )
            guard host.backendTerminals.contains(where: {
                $0.matches(terminalSelection)
            })
            else { return .pending(selection: selection) }
            return .ready(
                selection: selection,
                presentation: .backendTerminal(terminalSelection)
            )
        }

        if let thread = state.t3Thread {
            let threadSelection = WorkspaceT3ThreadSelection(
                hostID: host.id,
                environmentID: thread.environmentID,
                threadID: thread.threadID
            )
            guard t3ThreadFreshHostIDs.contains(host.id),
                  host.t3Threads.contains(where: { $0.matches(threadSelection) })
            else { return .pending(selection: selection) }
            return .ready(
                selection: selection,
                presentation: .t3Thread(threadSelection)
            )
        }

        guard let tmux = state.tmux else {
            return .ready(selection: selection, presentation: nil)
        }
        let worktreeGeneration: String?
        switch tmux.owner {
        case .unbound:
            worktreeGeneration = nil
        case let .worktree(generation):
            worktreeGeneration = generation
        case .directoryWorkspace:
            worktreeGeneration = nil
        }
        let owner = worktreeGeneration.flatMap { worktreeGeneration in
            snapshot.worktrees.first {
                $0.hostID == host.id
                    && $0.projectID == selection.selectedProjectID
                    && $0.generation == worktreeGeneration
                    && !$0.isStale
            }
        }
        if worktreeGeneration != nil, owner == nil {
            return .pending(selection: selection)
        }
        if let owner {
            guard owner.tmuxSessionName == tmux.sessionName,
                  owner.tmuxSocketName == tmux.socketName,
                  tmux.tmuxAttachMode.map({
                      owner.tmuxAttachMode == $0
                  }) ?? true
            else {
                return .pending(selection: selection)
            }
        }
        let directoryOwner: DirectoryWorkspaceSummary?
        if case let .directoryWorkspace(path) = tmux.owner {
            directoryOwner = snapshot.directoryWorkspaces.first {
                $0.hostID == host.id
                    && $0.id == selection.selectedDirectoryWorkspaceID
                    && $0.path == path
            }
            guard directoryOwner?.tmuxSessionName == tmux.sessionName,
                  directoryOwner?.tmuxSocketName == tmux.socketName,
                  tmux.tmuxAttachMode.map({
                      directoryOwner?.tmuxAttachMode == $0
                  }) ?? true
            else {
                return .pending(selection: selection)
            }
        } else {
            directoryOwner = nil
        }
        let tmuxSelection = WorkspaceTmuxSessionSelection(
            hostID: host.id,
            name: tmux.sessionName,
            worktreeID: owner?.id,
            directoryWorkspaceID: directoryOwner?.id,
            workspacePath: owner?.path ?? directoryOwner?.path,
            worktreeGeneration: worktreeGeneration,
            socketName: tmux.socketName,
            tmuxAttachMode: tmux.tmuxAttachMode
                ?? owner?.tmuxAttachMode
                ?? directoryOwner?.tmuxAttachMode
        )

        if launchIntent == .openWorktree {
            return .ready(
                selection: selection,
                presentation: .tmux(tmuxSelection)
            )
        }
        if host.kind == .remote, host.connectionState == .offline {
            return .pending(selection: selection)
        }

        if tmuxSelection.socketName != nil {
            return .needsExactTmuxProbe(
                selection: selection,
                tmux: tmuxSelection
            )
        }
        if tmuxSelection.tmuxAttachMode == .protected {
            return .pending(selection: selection)
        }
        guard host.tmuxSessions.contains(where: {
            $0.name == tmux.sessionName && $0.socketName == tmux.socketName
        }) else {
            return .pending(selection: selection)
        }
        return .ready(
            selection: selection,
            presentation: .tmux(tmuxSelection)
        )
    }

    private static func isNonblank(_ value: String) -> Bool {
        !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private static func isValidOptional(_ value: String?) -> Bool {
        value.map(isNonblank) ?? true
    }
}

extension WorkspaceWindowState {
    /// Ghosthub 0.13 saved a Herdr desktop terminal as a Herdr session with
    /// `backend: "core"`. Its name is a terminal address, not a session name,
    /// so restoring it as a session could attach an unrelated Herdr session
    /// with the same name. Such an entry is dropped; the window reopens
    /// without it.
    private struct SavedHerdrBackend: Decodable {
        var backend: String?
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        windowID = try container.decode(UUID.self, forKey: .windowID)
        navigation = try container.decodeIfPresent(
            WorkspaceNavigationDescriptor.self, forKey: .navigation
        )
        tmux = try container.decodeIfPresent(WorkspaceTmuxDescriptor.self, forKey: .tmux)
        let savedBackend = try container.decodeIfPresent(
            SavedHerdrBackend.self, forKey: .herdr
        )?.backend
        herdr = savedBackend == nil
            ? try container.decodeIfPresent(WorkspaceHerdrDescriptor.self, forKey: .herdr)
            : nil
        zellij = try container.decodeIfPresent(WorkspaceZellijDescriptor.self, forKey: .zellij)
        backendTerminal = try container.decodeIfPresent(
            WorkspaceBackendTerminalDescriptor.self, forKey: .backendTerminal
        )
        t3Thread = try container.decodeIfPresent(
            WorkspaceT3ThreadDescriptor.self, forKey: .t3Thread
        )
        customTitle = try container.decodeIfPresent(String.self, forKey: .customTitle)
        frame = try container.decodeIfPresent(WorkspaceWindowFrame.self, forKey: .frame)
    }
}
