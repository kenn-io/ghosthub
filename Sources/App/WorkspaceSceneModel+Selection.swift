import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubUI
import GhosthubWorkspace

enum ApplicationShortcutInvocation: Equatable {
    case keyEvent
    case menu
}

extension WorkspaceSceneModel {

    var selectedProject: ProjectSummary? {
        guard let project = WorkspaceSelectionResolver.selectedProject(
            in: snapshot,
            selection: selection
        ), snapshot.canCreateWorktree(in: project) else { return nil }
        return project
    }

    var canCreateWorktreeInSelectedProject: Bool {
        selectedProject != nil
    }

    var canImportPullRequestInSelectedProject: Bool {
        guard let project = WorkspaceSelectionResolver.selectedProject(
            in: snapshot,
            selection: selection
        ) else { return false }
        return snapshot.canImportPullRequest(in: project)
    }

    func installShortcutMonitor() {
        let monitor = ShortcutMonitor(
            shortcuts: {
                SettingsStore.shared.shortcutPreferences.resolved
            },
            perform: { [weak self] action in
                self?.performApplicationShortcut(
                    action,
                    invocation: .keyEvent
                ) == true
            }
        )
        monitor.install()
        shortcutMonitor = monitor
    }

    func performApplicationShortcut(
        _ action: ApplicationShortcutAction,
        invocation: ApplicationShortcutInvocation = .keyEvent
    ) -> Bool {
        guard invocation == .menu || acceptsApplicationShortcutKeyEvents
        else { return false }
        if ApplicationShortcutMenuModel.menuOwnedActions.contains(action),
           hasAttachedApplicationSheet {
            return false
        }
        switch action {
        case .nextSibling:
            return navigateSibling(step: 1)
        case .previousSibling:
            return navigateSibling(step: -1)
        case .selectSibling1, .selectSibling2, .selectSibling3,
             .selectSibling4, .selectSibling5, .selectSibling6,
             .selectSibling7, .selectSibling8, .selectSibling9:
            guard let index = action.siblingIndex else { return false }
            return navigateSibling(index: index)
        case .commandPalette:
            isCommandPalettePresented = true
            return true
        case .toggleSidebar:
            return postShortcutRequest(action)
        case .newWorktree:
            guard let project = selectedProject,
                  snapshot.canCreateWorktree(in: project) else { return false }
            return postShortcutRequest(action)
        case .importPullRequest:
            guard let project = WorkspaceSelectionResolver.selectedProject(
                in: snapshot,
                selection: selection
            ),
                snapshot.canImportPullRequest(in: project) else {
                return false
            }
            return postShortcutRequest(action)
        case .newTmuxSession:
            guard snapshot.host(id: selection.selectedHostID) != nil else {
                return false
            }
            return postShortcutRequest(action)
        case .newHerdrSession:
            guard snapshot.host(id: selection.selectedHostID)?
                .herdrAvailable == true else { return false }
            return postShortcutRequest(action)
        case .findT3Thread:
            guard isT3FinderAvailable else { return false }
            if columnVisibility == .detailOnly {
                columnVisibility = .all
            }
            isT3ThreadFinderPresented = true
            return true
        case .closeT3Thread:
            return closeAndRemoveActiveT3Thread()
        case .find:
            guard let controller = activeTerminalFindController,
                  controller.isAvailable else { return false }
            controller.open()
            return true
        case .findNext:
            guard let controller = activeTerminalFindController,
                  controller.canNavigate else { return false }
            controller.findNext()
            return true
        case .findPrevious:
            guard let controller = activeTerminalFindController,
                  controller.canNavigate else { return false }
            controller.findPrevious()
            return true
        case .hideFindBar:
            guard let surface = activeTerminalFindSurface,
                  surface.terminalFindController.isOpen else { return false }
            let controller = surface.terminalFindController
            controller.close()
            DispatchQueue.main.async { [weak surface] in
                surface?.requestKeyboardFocus()
            }
            return true
        case .splitRight:
            guard canSplitActivePane,
                  invocation == .menu || hasFocusedTerminalSurface
            else { return false }
            splitActivePane(
                .right,
                requiresKeyboardFocus: invocation == .keyEvent
            )
            return true
        case .splitDown:
            guard canSplitActivePane,
                  invocation == .menu || hasFocusedTerminalSurface
            else { return false }
            splitActivePane(
                .down,
                requiresKeyboardFocus: invocation == .keyEvent
            )
            return true
        case .focusPaneLeft:
            return moveRexPaneFocus(.left)
        case .focusPaneRight:
            return moveRexPaneFocus(.right)
        case .focusPaneUp:
            return moveRexPaneFocus(.up)
        case .focusPaneDown:
            return moveRexPaneFocus(.down)
        case .focusNextPane:
            return moveRexPaneFocus(.next)
        case .focusPreviousPane:
            return moveRexPaneFocus(.previous)
        case .zoomPane:
            return withShownRexWindow(changingLayout: false) { $0.toggleZoom() }
        case .closePane:
            return requestRexPaneClose()
        case .newFloatingPane:
            return withShownRexWindow { $0.newFloatingPane() }
        case .toggleFloatingPane:
            return withShownRexWindow { $0.toggleFloating() }
        case .minimizeFloatingWindow:
            return withShownRexWindow { $0.minimizeFloatingWindow() }
        case .newRexWindow:
            guard let window = shownRexWindow, window.isRexSession else { return false }
            window.newWindow()
            return true
        case .nextRexWindow:
            guard let window = shownRexWindow, window.isRexSession, window.windows.count > 1 else {
                return false
            }
            window.focusNextWindow()
            return true
        case .previousRexWindow:
            guard let window = shownRexWindow, window.isRexSession, window.windows.count > 1 else {
                return false
            }
            window.focusPreviousWindow()
            return true
        case .reloadConfiguration:
            reloadTerminalConfig()
            return true
        case .openApplicationLog:
            isLogViewerPresented = true
            return true
        }
    }

    private var hasFocusedTerminalSurface: Bool {
        terminalCoordinator.surfaceEntries().contains {
            $0.view.hasEffectiveKeyboardFocus
        }
    }

    private var hasAttachedApplicationSheet: Bool {
        workspaceWindow?.attachedSheet != nil
    }

    private var activeNavigationTarget: WorkspaceNavigationTarget {
        if let pending = pendingZellijPresentationSelection {
            return .zellijSession(hostID: pending.hostID, name: pending.name)
        }
        if let pending = pendingHerdrShortcutSelection {
            return .herdrSession(
                hostID: pending.hostID,
                name: pending.name
            )
        }
        if let pending = pendingBackendTerminalShortcutSelection {
            return .backendTerminal(
                hostID: pending.hostID, kind: pending.kind, address: pending.address
            )
        }
        if let active = activeBorrowedHerdrSelection {
            return .herdrSession(hostID: active.hostID, name: active.name)
        }
        if let active = activeBorrowedZellijSelection {
            return .zellijSession(hostID: active.hostID, name: active.name)
        }
        if let active = activeBackendTerminalSelection {
            return .backendTerminal(
                hostID: active.hostID, kind: active.kind, address: active.address
            )
        }
        if let active = activeT3ThreadSelection {
            return .t3Thread(
                hostID: active.hostID,
                environmentID: active.environmentID,
                threadID: active.threadID
            )
        }
        if let active = activeBorrowedTmuxSelection {
            if let worktreeID = active.worktreeID {
                return .worktree(worktreeID)
            }
            if let directoryID = active.directoryWorkspaceID {
                return .directoryWorkspace(directoryID)
            }
            return .tmuxSession(
                hostID: active.hostID,
                name: active.name,
                socketName: active.socketName
            )
        }
        return selection.navigationTarget
    }

    private var keyboardNavigationContext: KeyboardNavigationContext {
        let tmuxSessionVisibility = TmuxSessionVisibility(
            hiddenPatterns: SettingsStore.shared.tmuxSessionPreferences
                .hiddenSessionPatterns,
            hideKwtManagedSessions: SettingsStore.shared
                .worktreePreferences.hideKwtManagedSessions
        )
        let worktreeOrderRawValue = WorkspaceSidebarOrderStorage
            .worktreeRawValue()
        let sessionOrderRawValue = WorkspaceSidebarOrderStorage
            .sessionRawValue()
        let sessionSort = SettingsStore.shared.sidebarPreferences.sessionSort
        let groupsProjectsByFolder = SettingsStore.shared.sidebarPreferences
            .groupsProjectsByFolder
        let agentAttentionByEndpoint = agentAttentionStore
            .attentionByEndpoint(in: snapshot)
        let sidebarSections = sidebarSectionCache.sections(
            in: snapshot,
            snapshotRevision: sidebarSnapshotRevision,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            connectedTmuxSessionIDs: connectedBorrowedTmuxSessionIDs,
            liveTmuxWindowCounts: tmuxWindowCountsBySessionID,
            hostOrderRawValue: WorkspaceSidebarOrderStorage.hostRawValue(),
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue,
            sessionSort: sessionSort,
            groupsProjectsByFolder: groupsProjectsByFolder,
            agentAttentionByEndpoint: agentAttentionByEndpoint
        )
        return KeyboardNavigationContext(
            snapshot: snapshot,
            sidebarSections: sidebarSections,
            visibility: worktreeVisibility,
            tmuxSessionVisibility: tmuxSessionVisibility,
            worktreeOrderRawValue: worktreeOrderRawValue,
            sessionOrderRawValue: sessionOrderRawValue,
            sessionSort: sessionSort,
            groupsProjectsByFolder: groupsProjectsByFolder,
            agentAttentionByEndpoint: agentAttentionByEndpoint
        )
    }

    func canPerformSiblingShortcut(
        _ action: ApplicationShortcutAction
    ) -> Bool {
        availableSiblingShortcuts.contains(action)
    }

    var availableSiblingShortcuts: Set<ApplicationShortcutAction> {
        let targets = KeyboardNavigationModel.siblingTargets(
            for: activeNavigationTarget,
            in: keyboardNavigationContext
        )
        guard targets.count >= 2 else { return [] }
        return Set(ApplicationShortcutAction.allCases.filter { action in
            switch action {
            case .nextSibling, .previousSibling:
                true
            default:
                action.siblingIndex.map { $0 <= targets.count } == true
            }
        })
    }

    var availablePaletteApplicationShortcuts:
        Set<ApplicationShortcutAction> {
        var actions = availableSiblingShortcuts
        if canSplitActivePane {
            actions.formUnion([.splitRight, .splitDown])
        }
        if shownRexWindow?.hasPaneLayout == true {
            actions.insert(.zoomPane)
        }
        if let window = shownRexWindow {
            if window.isLayoutEditable {
                actions.formUnion([.closePane, .newFloatingPane, .toggleFloatingPane])
                if window.canMinimizeFocusedFloatingWindow {
                    actions.insert(.minimizeFloatingWindow)
                }
            }
            if window.isRexSession {
                actions.insert(.newRexWindow)
                if window.windows.count > 1 {
                    actions.formUnion([.nextRexWindow, .previousRexWindow])
                }
            }
        }
        if let controller = activeTerminalFindController,
           controller.isAvailable {
            actions.insert(.find)
            if controller.canNavigate {
                actions.formUnion([.findNext, .findPrevious])
            }
            if controller.isOpen {
                actions.insert(.hideFindBar)
            }
        }
        if isT3FinderAvailable {
            actions.insert(.findT3Thread)
        }
        if canCloseActiveT3Thread {
            actions.insert(.closeT3Thread)
        }
        return actions
    }

    private func navigateSibling(step: Int) -> Bool {
        guard let target = KeyboardNavigationModel.steppedTarget(
            from: activeNavigationTarget,
            step: step,
            in: keyboardNavigationContext
        ) else { return false }
        return openKeyboardNavigationTarget(target)
    }

    private func navigateSibling(index: Int) -> Bool {
        guard let target = KeyboardNavigationModel.targetForShortcutIndex(
            index,
            from: activeNavigationTarget,
            in: keyboardNavigationContext
        ) else { return false }
        return openKeyboardNavigationTarget(target)
    }

    private func openKeyboardNavigationTarget(
        _ target: WorkspaceNavigationTarget
    ) -> Bool {
        switch target {
        case .worktree, .directoryWorkspace:
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            return true
        case let .tmuxSession(hostID, name, socketName):
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            openBorrowedTmuxSession(.init(hostID: hostID, name: name, socketName: socketName))
            return true
        case let .herdrSession(hostID, name):
            guard snapshot.host(id: hostID)?.herdrSessions.contains(
                where: { $0.name == name && $0.state == .running }
            ) == true else { return false }
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            startHerdrShortcutNavigation(.init(
                hostID: hostID,
                name: name
            ))
            return true
        case let .zellijSession(hostID, name):
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            openBorrowedZellijSession(.init(hostID: hostID, name: name))
            return true
        case let .backendTerminal(hostID, kind, address):
            let terminal = WorkspaceBackendTerminalSelection(
                hostID: hostID, kind: kind, address: address
            )
            guard snapshot.host(id: hostID)?.backendTerminals.contains(
                where: { $0.matches(terminal) }
            ) == true else { return false }
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            startBackendTerminalShortcutNavigation(terminal)
            return true
        case let .t3Thread(hostID, environmentID, threadID):
            let thread = WorkspaceT3ThreadSelection(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
            guard snapshot.host(id: hostID)?.t3Threads.contains(
                where: { $0.matches(thread) }
            ) == true else { return false }
            var updated = selection
            updated.select(target, in: snapshot, visibility: worktreeVisibility)
            selectFromUser(updated)
            openT3Thread(thread)
            return true
        case .host, .project:
            return false
        }
    }

    private func startHerdrShortcutNavigation(
        _ selection: WorkspaceHerdrSessionSelection
    ) {
        herdrShortcutNavigationTask?.cancel()
        let navigationID = UUID()
        herdrShortcutNavigationID = navigationID
        pendingHerdrShortcutSelection = selection
        herdrShortcutNavigationTask = Task { @MainActor [weak self] in
            let failure = await Self.openFailure {
                try await self?.openBorrowedHerdrSession(selection)
            }
            guard self?.herdrShortcutNavigationID == navigationID else {
                return
            }
            self?.shortcutOpenFailure = failure
            self?.pendingHerdrShortcutSelection = nil
            self?.herdrShortcutNavigationTask = nil
            self?.herdrShortcutNavigationID = nil
        }
    }

    /// The pending terminal stays the navigation cursor until its open
    /// finishes, so repeated shortcuts walk past it. Any later navigation
    /// cancels it before it can open.
    private func startBackendTerminalShortcutNavigation(
        _ terminal: WorkspaceBackendTerminalSelection
    ) {
        cancelPendingBackendTerminalShortcutNavigation()
        let navigationID = UUID()
        backendTerminalShortcutNavigationID = navigationID
        pendingBackendTerminalShortcutSelection = terminal
        backendTerminalShortcutNavigationTask = Task { @MainActor [weak self] in
            let failure = await Self.openFailure {
                try await self?.openBackendTerminal(terminal)
            }
            guard self?.backendTerminalShortcutNavigationID == navigationID else {
                return
            }
            self?.shortcutOpenFailure = failure
            self?.pendingBackendTerminalShortcutSelection = nil
            self?.backendTerminalShortcutNavigationTask = nil
            self?.backendTerminalShortcutNavigationID = nil
        }
    }

    /// The message for a failed open, or nil when it succeeded or a later
    /// navigation replaced it.
    private static func openFailure(
        _ open: @MainActor () async throws -> Void
    ) async -> String? {
        do {
            try await open()
            return nil
        } catch is CancellationError {
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    func cancelPendingBackendTerminalShortcutNavigation() {
        backendTerminalShortcutNavigationTask?.cancel()
        backendTerminalShortcutNavigationTask = nil
        backendTerminalShortcutNavigationID = nil
        pendingBackendTerminalShortcutSelection = nil
    }

    func cancelPendingHerdrShortcutNavigation() {
        herdrShortcutNavigationTask?.cancel()
        herdrShortcutNavigationTask = nil
        herdrShortcutNavigationID = nil
        pendingHerdrShortcutSelection = nil
    }

    private func postShortcutRequest(
        _ action: ApplicationShortcutAction
    ) -> Bool {
        NotificationCenter.default.post(
            name: .ghosthubApplicationShortcutRequest,
            object: self,
            userInfo: [applicationShortcutActionUserInfoKey: action.rawValue]
        )
        return true
    }

}
