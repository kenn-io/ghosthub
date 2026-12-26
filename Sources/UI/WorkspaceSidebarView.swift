import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubWorkspace
import Observation
import SwiftUI

private struct ProjectRemovalButton: View {
    let project: ProjectSummary
    let isRowHovered: Bool
    let onRemove: (ProjectSummary) -> Void

    @FocusState private var isFocused: Bool
    @State private var isHovered = false

    var body: some View {
        let presentation = WorkspaceProjectRemovalActionPresentation(
            isRemovable: true,
            isRowHovered: isRowHovered,
            isActionHovered: isHovered,
            isFocused: isFocused
        )
        Button {
            onRemove(project)
        } label: {
            ZStack {
                Color.clear
                if presentation.isVisible {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                }
            }
            .frame(
                width: presentation.hitTargetWidth,
                height: 30
            )
            .background {
                if presentation.isVisible {
                    RoundedRectangle(cornerRadius: 5)
                        .fill(
                            Color.primary.opacity(
                                isHovered ? 0.14 : 0.05
                            )
                        )
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .focused($isFocused)
        .onHover { isHovered = $0 }
        .help("Remove Project…")
        .accessibilityLabel(
            "Remove project \(project.sidebarTitle)"
        )
    }
}

/// Hover state for one sidebar row and its trailing action control.
struct SidebarRowHover {
    var isRowHovered = false
    var isControlHovered = false
    var setControlHovered: (Bool) -> Void = { _ in }
}

/// Keeps hover state inside one row. Rows slide under a resting pointer
/// while the sidebar scrolls, and hover state on the sidebar itself would
/// rebuild every visible row on each crossing.
///
/// Leaving the row hides its controls after `dismissDelay`, unless the
/// pointer reached the row's action control first.
private struct SidebarHoverRow<Content: View>: View {
    var tracksHover = true
    var dismissDelay: Duration = .milliseconds(150)
    @ViewBuilder let content: (SidebarRowHover) -> Content

    @State private var isRowHovered = false
    @State private var isControlHovered = false
    @State private var dismissTask: Task<Void, Never>?

    var body: some View {
        content(SidebarRowHover(
            isRowHovered: isRowHovered,
            isControlHovered: isControlHovered,
            setControlHovered: setControlHovered
        ))
        .onHover { isHovered in
            guard tracksHover else { return }
            if isHovered {
                dismissTask?.cancel()
                isRowHovered = true
            } else {
                scheduleDismiss()
            }
        }
    }

    private func setControlHovered(_ isHovered: Bool) {
        if isHovered {
            dismissTask?.cancel()
            isControlHovered = true
        } else if isControlHovered {
            isControlHovered = false
            scheduleDismiss()
        }
    }

    private func scheduleDismiss() {
        dismissTask?.cancel()
        guard dismissDelay > .zero else {
            if !isControlHovered {
                isRowHovered = false
            }
            return
        }
        dismissTask = Task { @MainActor in
            try? await Task.sleep(for: dismissDelay)
            guard !Task.isCancelled, !isControlHovered else { return }
            isRowHovered = false
        }
    }
}

/// Owns its focus state so focusable rows appearing during a scroll do not
/// invalidate the whole sidebar, as a `@FocusState` on the sidebar would.
private struct WorktreeActionsButton: View {
    let worktree: WorktreeSummary
    let hasFlagKey: Bool
    let groups: [[NativePopupMenuAction]]
    let isRowHovered: Bool
    let isActionHovered: Bool
    let isSelected: Bool
    let onHover: (Bool) -> Void

    @FocusState private var isFocused: Bool

    var body: some View {
        let presentation = WorkspaceWorktreeActionPresentation(
            isRowHovered: isRowHovered,
            isActionHovered: isActionHovered,
            isSelected: isSelected,
            isFocused: isFocused
        )
        NativePopupMenuButton(groups: groups) {
            ZStack {
                Color.clear
                if presentation.isVisible {
                    Image(systemName: "ellipsis")
                        .font(.system(size: 10, weight: .semibold))
                }
            }
            .frame(width: presentation.hitTargetWidth, height: 30)
            .background {
                if presentation.isVisible {
                    RoundedRectangle(cornerRadius: 5)
                        .fill(Color.primary.opacity(
                            isActionHovered ? 0.14 : 0.05
                        ))
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .focused($isFocused)
        .onHover(perform: onHover)
        .help(hasFlagKey
            ? "Worktree actions"
            : "Refresh worktree inventory to enable flagging.")
        .accessibilityLabel("Worktree actions for \(worktree.name)")
        .accessibilityIdentifier("worktree-actions-\(worktree.id.uuidString)")
        .accessibilityHint(hasFlagKey
            ? "Includes flagging and available worktree actions."
            : "Flagging requires a verified worktree identity from inventory.")
    }
}

/// The sidebar row being dragged. Every window shares it, so rows in
/// another window's sidebar attach their drop targets and accept the drop.
@MainActor @Observable
private final class WorkspaceSidebarDragState {
    static let shared = WorkspaceSidebarDragState()
    var item: WorkspaceSidebarDragItem?
}

private enum WorkspaceSidebarDragItem: Equatable {
    case host(String)
    case worktree(UUID)
    case tmuxSession(hostID: UUID, name: String, socketName: String?)
    case herdrSession(hostID: UUID, name: String)
    case backendTerminal(hostID: UUID, kind: BackendTerminalKind, address: String)
    case t3Thread(hostID: UUID, environmentID: String, threadID: String)
    case zellijSession(hostID: UUID, name: String)

    init?(rawValue: String) {
        if rawValue.hasPrefix("host:") {
            let id = String(rawValue.dropFirst(5))
            guard !id.isEmpty else { return nil }
            self = .host(id)
            return
        }
        let parts = rawValue.split(
            separator: ":",
            maxSplits: 2,
            omittingEmptySubsequences: false
        )
        guard let kind = parts.first else { return nil }
        switch kind {
        case "worktree":
            guard parts.count == 2,
                  let id = UUID(uuidString: String(parts[1]))
            else { return nil }
            self = .worktree(id)
        case "tmux":
            guard parts.count == 3,
                  let hostID = UUID(uuidString: String(parts[1]))
            else { return nil }
            let endpoint = parts[2].split(
                separator: ":",
                maxSplits: 1,
                omittingEmptySubsequences: false
            )
            guard endpoint.count == 2 else { return nil }
            self = .tmuxSession(
                hostID: hostID,
                name: String(endpoint[1]),
                socketName: endpoint[0].isEmpty ? nil : String(endpoint[0])
            )
        case "herdr":
            guard parts.count == 3,
                  let hostID = UUID(uuidString: String(parts[1]))
            else { return nil }
            self = .herdrSession(hostID: hostID, name: String(parts[2]))
        case "herdr-core", "rex":
            guard parts.count == 3,
                  let hostID = UUID(uuidString: String(parts[1]))
            else { return nil }
            self = .backendTerminal(
                hostID: hostID,
                kind: kind == "rex" ? .rex : .herdrCore,
                address: String(parts[2])
            )
        case "t3":
            guard parts.count == 3,
                  let hostID = UUID(uuidString: String(parts[1]))
            else { return nil }
            let threadParts = parts[2].split(
                separator: ":",
                maxSplits: 1,
                omittingEmptySubsequences: false
            )
            guard threadParts.count == 2 else { return nil }
            self = .t3Thread(
                hostID: hostID,
                environmentID: String(threadParts[0]),
                threadID: String(threadParts[1])
            )
        case "zellij":
            guard parts.count == 3,
                  let hostID = UUID(uuidString: String(parts[1]))
            else { return nil }
            self = .zellijSession(
                hostID: hostID,
                name: String(parts[2])
            )
        default:
            return nil
        }
    }

    var rawValue: String {
        switch self {
        case let .host(id):
            return "host:\(id)"
        case let .worktree(id):
            return "worktree:\(id.uuidString)"
        case let .tmuxSession(hostID, name, socketName):
            return "tmux:\(hostID.uuidString):\(socketName ?? ""):\(name)"
        case let .herdrSession(hostID, name):
            return WorkspaceSidebarModel.herdrSessionOrderID(hostID: hostID, name: name)
        case let .backendTerminal(hostID, kind, address):
            return WorkspaceSidebarModel.backendTerminalOrderID(
                hostID: hostID, kind: kind, address: address
            )
        case let .t3Thread(hostID, environmentID, threadID):
            return WorkspaceSidebarModel.t3ThreadOrderID(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
        case let .zellijSession(hostID, name):
            return "zellij:\(hostID.uuidString):\(name)"
        }
    }

    var orderID: String {
        switch self {
        case let .host(id):
            return id
        case let .worktree(id):
            return id.uuidString
        case let .tmuxSession(hostID, name, socketName):
            return WorkspaceSidebarModel.tmuxSessionOrderID(
                hostID: hostID,
                name: name,
                socketName: socketName
            )
        case let .herdrSession(hostID, name):
            return WorkspaceSidebarModel.herdrSessionOrderID(hostID: hostID, name: name)
        case let .backendTerminal(hostID, kind, address):
            return WorkspaceSidebarModel.backendTerminalOrderID(
                hostID: hostID, kind: kind, address: address
            )
        case let .t3Thread(hostID, environmentID, threadID):
            return WorkspaceSidebarModel.t3ThreadOrderID(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
        case let .zellijSession(hostID, name):
            return WorkspaceSidebarModel.zellijSessionOrderID(
                hostID: hostID,
                name: name
            )
        }
    }
}

private struct WorkspaceSidebarReorderIndicator: Equatable {
    let item: WorkspaceSidebarDragItem
    let placement: WorkspaceSidebarDropPlacement
}

// MARK: - WorkspaceSidebarView

private struct WorktreeFlagContent<Content: View>: View {
    let state: WorktreeFlagState
    let content: (Bool) -> Content

    var body: some View {
        content(state.isFlagged)
    }
}

struct WorkspaceSidebarView: View {
    @Environment(\.accessibilityDifferentiateWithoutColor)
    private var differentiateWithoutColor
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast
    @Environment(\.terminalBackgroundAppearance)
    private var backgroundAppearance
    let snapshot: WorkspaceSnapshot
    let sectionCache: WorkspaceSidebarSectionCache?
    let snapshotRevision: UInt64
    private let worktreeFlagStore: WorktreeFlagStore
    private let pullRequestLinks: PullRequestLinkStore
    private let onOpenPullRequest: (URL) -> Void
    private let onWorktreeFlagFailure: (WorktreeSummary, String) -> Void
    @Binding var selection: WorkspaceSelection
    let visibility: WorktreeVisibility
    let tmuxSessionVisibility: TmuxSessionVisibility
    let onOpen: (WorktreeSummary) -> Void
    let activeTmuxSession: WorkspaceTmuxSessionSelection?
    let activeHerdrSession: WorkspaceHerdrSessionSelection?
    let activeBackendTerminal: WorkspaceBackendTerminalSelection?
    let activeT3Thread: WorkspaceT3ThreadSelection?
    let activeZellijSession: WorkspaceZellijSessionSelection?
    let activeTmuxSessionIsConnected: Bool
    let connectedTmuxSessionIDs: Set<String>
    let workingTmuxSessionIDs: Set<String>
    let agentAttentionByEndpoint: [String: AgentAttention]
    let tmuxWindowCountsBySessionID: [String: Int]
    let previewableTmuxSessionIDs: Set<String>
    let sessionPreviewMode: SessionPreviewMode
    let tmuxSessionPreviewBuilder:
        ((WorkspaceTmuxSessionSelection, @escaping () -> Void) -> AnyView?)?
    let onTmuxSessionPreviewExpanded:
        (WorkspaceTmuxSessionSelection, Bool) -> Void
    let onOpenTmuxSession:
        (WorkspaceTmuxSessionSelection, WorkspaceSelection) -> Void
    let onOpenHerdrSession: (WorkspaceHerdrSessionSelection) -> Void
    let onOpenBackendTerminal: (WorkspaceBackendTerminalSelection) -> Void
    let onOpenT3Thread: (WorkspaceT3ThreadSelection) -> Void
    let onOpenT3ThreadWithSummary: (WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void
    let onOpenT3ThreadInNewWindow: (WorkspaceT3ThreadSelection, T3ThreadSummary?) -> Void
    let onRemoveWatchedT3Thread: (WorkspaceT3ThreadSelection) -> Void
    let onSettleT3Thread: (WorkspaceT3ThreadSelection) -> Void
    let isT3FinderAvailable: Bool
    let t3FinderCatalogs: [T3ThreadFinderModel.HostCatalog]
    let watchedT3Threads: [WatchedT3Thread]
    let unwatchedT3AttentionCount: Int
    let onSearchT3ThreadsOnServers: T3ThreadFinderPopover.ServerSearchHandler?
    @Binding private var isT3ThreadFinderPresented: Bool
    let onOpenZellijSession: (WorkspaceZellijSessionSelection) -> Void
    let pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection>
    let onRestartHerdrSession: (WorkspaceHerdrSessionSelection) -> Void
    let onRequestHerdrSessionLifecycle:
        (WorkspaceHerdrSessionSelection, HerdrSessionDestructiveAction) -> Void
    let onNavigateAwayFromSession: () -> Void
    let onRequestKillTmuxSession: (WorkspaceTmuxSessionSelection) -> Void
    let onRequestRenameTmuxSession: (WorkspaceTmuxSessionSelection) -> Void
    let onRequestKillZellijSession: (WorkspaceZellijSessionSelection) -> Void
    let onRequestRenameRexSession: (WorkspaceBackendTerminalSelection) -> Void
    let onRequestKillRexSession: (WorkspaceBackendTerminalSelection) -> Void
    let onRequestRemoveWorktree: (WorktreeSummary) -> Void
    let isWorktreeChangesPollingEligible: Bool
    let currentSnapshot: @MainActor () -> WorkspaceSnapshot
    let loadWorktreeChanges: WorktreeChangesLoader?
    let worktreeChangesSleep: WorktreeChangesSleep
    let onRequestRemoveProject: (ProjectSummary) -> Void
    let onLocateProject: (ProjectSummary) -> Void
    /// The kwt command that trusts the `.kwt.toml` at a path on a host.
    let kwtConfigTrustCommand: (UUID, String) -> String?
    let onOpenProjectWorktreesAsTabs:
        (ProjectSummary, [WorktreeSummary]) -> Void
    let canOpenProjectWorktreesAsTabs:
        (ProjectSummary, [WorktreeSummary]) -> Bool
    let onNewWorktree: (ProjectSummary) -> Void
    let onImportPullRequest: (ProjectSummary) -> Void
    let onNewTmuxSession: (HostSummary) -> Void
    let onNewHerdrSession: (HostSummary) -> Void
    let onNewZellijSession: (HostSummary) -> Void
    let onNewRexSession: (HostSummary) -> Void
    let onNewT3Thread: (HostSummary) -> Void
    let onAddProject: (HostSummary) -> Void
    let browseDirectory: DirectoryBrowserLoader?
    let registerDirectory: DirectoryRegistration?
    let unregisterDirectory: DirectoryRemoval?
    let prepareDirectoryRemoval: DirectoryRemovalPreparation?
    let registerProject: DirectoryRegistration?
    let onRestoreSavedTmuxSessions: (HostSummary) -> Void
    let onRestoreSavedTmuxSession: (WorkspaceSavedTmuxSessionSelection) -> Void
    let onRestoreAndContinueSavedTmuxSession: (WorkspaceSavedTmuxSessionSelection) -> Void
    /// Every restore already continues interrupted agents, so the one-off
    /// action would repeat Restore Session.
    let savedRestoresContinue: Bool
    let onRequestDismissSavedTmuxSession: (WorkspaceSavedTmuxSessionSelection) -> Void
    let onRefreshInventory: () -> Void
    let onOpenHostSettings: () -> Void
    let onReviewSSHHostKey: (UUID, String) -> Void
    let inventoryWarning: String?
    let inventoryWarningsByHost: [UUID: String]
    let inventoryRefreshComplete: Bool
    @State private var presentedInventoryWarning:
        PresentedInventoryWarning?
    @State private var worktreeChanges = WorktreeChangesStore()
    @Bindable private var dragState = WorkspaceSidebarDragState.shared
    @State private var reorderIndicator:
        WorkspaceSidebarReorderIndicator?
    @State private var tmuxPreviewExpansion =
        TmuxSessionPreviewExpansionState()
    @State private var tmuxPreviewMountState = TmuxSessionPreviewMountState()
    @State private var disclosureState = WorkspaceSidebarDisclosureState()
    @Binding private var hostOrderRawValue: String
    @Binding private var worktreeOrderRawValue: String
    @Binding private var sessionOrderRawValue: String
    let sidebarPreferences: SidebarPreferences
    let onSidebarOptionChange: (SidebarOptionChange) -> Void

    init(
        snapshot: WorkspaceSnapshot,
        sectionCache: WorkspaceSidebarSectionCache? = nil,
        snapshotRevision: UInt64 = 0,
        worktreeFlagStore: WorktreeFlagStore = .shared,
        pullRequestLinks: PullRequestLinkStore = .shared,
        selection: Binding<WorkspaceSelection>,
        visibility: WorktreeVisibility,
        tmuxSessionVisibility: TmuxSessionVisibility = TmuxSessionVisibility(),
        activeTmuxSession: WorkspaceTmuxSessionSelection? = nil,
        activeHerdrSession: WorkspaceHerdrSessionSelection? = nil,
        activeBackendTerminal: WorkspaceBackendTerminalSelection? = nil,
        activeT3Thread: WorkspaceT3ThreadSelection? = nil,
        activeZellijSession: WorkspaceZellijSessionSelection? = nil,
        activeTmuxSessionIsConnected: Bool = false,
        connectedTmuxSessionIDs: Set<String> = [],
        workingTmuxSessionIDs: Set<String> = [],
        agentAttentionByEndpoint: [String: AgentAttention] = [:],
        tmuxWindowCountsBySessionID: [String: Int] = [:],
        previewableTmuxSessionIDs: Set<String> = [],
        sessionPreviewMode: SessionPreviewMode = .off,
        tmuxSessionPreviewBuilder:
        ((WorkspaceTmuxSessionSelection, @escaping () -> Void) -> AnyView?)? = nil,
        onTmuxSessionPreviewExpanded: @escaping (
            WorkspaceTmuxSessionSelection,
            Bool
        ) -> Void = { _, _ in },
        onOpenTmuxSession: @escaping (
            WorkspaceTmuxSessionSelection,
            WorkspaceSelection
        ) -> Void = { _, _ in },
        onOpenHerdrSession: @escaping (
            WorkspaceHerdrSessionSelection
        ) -> Void = { _ in },
        onOpenBackendTerminal: @escaping (
            WorkspaceBackendTerminalSelection
        ) -> Void = { _ in },
        onOpenT3Thread: @escaping (
            WorkspaceT3ThreadSelection
        ) -> Void = { _ in },
        onOpenT3ThreadWithSummary: @escaping (
            WorkspaceT3ThreadSelection,
            T3ThreadSummary
        ) -> Void = { _, _ in },
        onOpenT3ThreadInNewWindow: @escaping (
            WorkspaceT3ThreadSelection,
            T3ThreadSummary?
        ) -> Void = { _, _ in },
        onRemoveWatchedT3Thread: @escaping (
            WorkspaceT3ThreadSelection
        ) -> Void = { _ in },
        onSettleT3Thread: @escaping (
            WorkspaceT3ThreadSelection
        ) -> Void = { _ in },
        isT3FinderAvailable: Bool = false,
        t3FinderCatalogs: [T3ThreadFinderModel.HostCatalog] = [],
        watchedT3Threads: [WatchedT3Thread] = [],
        unwatchedT3AttentionCount: Int = 0,
        onSearchT3ThreadsOnServers: T3ThreadFinderPopover.ServerSearchHandler? = nil,
        isT3ThreadFinderPresented: Binding<Bool> = .constant(false),
        onOpenZellijSession: @escaping (
            WorkspaceZellijSessionSelection
        ) -> Void = { _ in },
        pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection> = [],
        onRestartHerdrSession: @escaping (
            WorkspaceHerdrSessionSelection
        ) -> Void = { _ in },
        onRequestHerdrSessionLifecycle: @escaping (
            WorkspaceHerdrSessionSelection,
            HerdrSessionDestructiveAction
        ) -> Void = { _, _ in },
        onNavigateAwayFromSession: @escaping () -> Void = {},
        onRequestKillTmuxSession: @escaping (
            WorkspaceTmuxSessionSelection
        ) -> Void = { _ in },
        onRequestRenameTmuxSession: @escaping (
            WorkspaceTmuxSessionSelection
        ) -> Void = { _ in },
        onRequestKillZellijSession: @escaping (
            WorkspaceZellijSessionSelection
        ) -> Void = { _ in },
        onRequestRenameRexSession: @escaping (
            WorkspaceBackendTerminalSelection
        ) -> Void = { _ in },
        onRequestKillRexSession: @escaping (
            WorkspaceBackendTerminalSelection
        ) -> Void = { _ in },
        onRequestRemoveWorktree: @escaping (
            WorktreeSummary
        ) -> Void = { _ in },
        isWorktreeChangesPollingEligible: Bool = false,
        currentSnapshot: (@MainActor () -> WorkspaceSnapshot)? = nil,
        loadWorktreeChanges: WorktreeChangesLoader? = nil,
        worktreeChangesSleep: @escaping WorktreeChangesSleep = {
            try await Task.sleep(for: $0)
        },
        onRequestRemoveProject: @escaping (
            ProjectSummary
        ) -> Void = { _ in },
        onLocateProject: @escaping (ProjectSummary) -> Void = { _ in },
        kwtConfigTrustCommand: @escaping (UUID, String) -> String? = { _, _ in nil },
        onOpenProjectWorktreesAsTabs: @escaping (
            ProjectSummary,
            [WorktreeSummary]
        ) -> Void = { _, _ in },
        canOpenProjectWorktreesAsTabs: @escaping (
            ProjectSummary,
            [WorktreeSummary]
        ) -> Bool = { _, _ in false },
        onNewWorktree: @escaping (ProjectSummary) -> Void = { _ in },
        onImportPullRequest: @escaping (ProjectSummary) -> Void = { _ in },
        onNewTmuxSession: @escaping (HostSummary) -> Void = { _ in },
        onNewHerdrSession: @escaping (HostSummary) -> Void = { _ in },
        onNewZellijSession: @escaping (HostSummary) -> Void = { _ in },
        onNewRexSession: @escaping (HostSummary) -> Void = { _ in },
        onNewT3Thread: @escaping (HostSummary) -> Void = { _ in },
        onAddProject: @escaping (HostSummary) -> Void = { _ in },
        browseDirectory: DirectoryBrowserLoader? = nil,
        registerDirectory: DirectoryRegistration? = nil,
        unregisterDirectory: DirectoryRemoval? = nil,
        prepareDirectoryRemoval: DirectoryRemovalPreparation? = nil,
        registerProject: DirectoryRegistration? = nil,
        onRestoreSavedTmuxSessions: @escaping (HostSummary) -> Void = { _ in },
        onRestoreSavedTmuxSession: @escaping (WorkspaceSavedTmuxSessionSelection) -> Void = { _ in
        },
        onRestoreAndContinueSavedTmuxSession:
        @escaping (WorkspaceSavedTmuxSessionSelection) -> Void = { _ in },
        savedRestoresContinue: Bool = false,
        onRequestDismissSavedTmuxSession:
        @escaping (WorkspaceSavedTmuxSessionSelection) -> Void = { _ in },
        onRefreshInventory: @escaping () -> Void = {},
        onOpenHostSettings: @escaping () -> Void = {},
        onReviewSSHHostKey: @escaping (UUID, String) -> Void = { _, _ in },
        inventoryWarning: String? = nil,
        inventoryWarningsByHost: [UUID: String] = [:],
        inventoryRefreshComplete: Bool = false,
        hostOrderRawValue: Binding<String> = .constant(WorkspaceSidebarOrderStorage
            .defaultHostOrder),
        worktreeOrderRawValue: Binding<String> = .constant(""),
        sessionOrderRawValue: Binding<String> = .constant(""),
        sidebarPreferences: SidebarPreferences = SidebarPreferences(),
        onSidebarOptionChange: @escaping (SidebarOptionChange) -> Void = { _ in },
        onWorktreeFlagFailure: @escaping (WorktreeSummary, String) -> Void = { _, _ in },
        onOpenPullRequest: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) },
        onOpen: @escaping (WorktreeSummary) -> Void = { _ in }
    ) {
        self.worktreeFlagStore = worktreeFlagStore
        self.pullRequestLinks = pullRequestLinks
        self.onOpenPullRequest = onOpenPullRequest
        self.onWorktreeFlagFailure = onWorktreeFlagFailure
        self.snapshot = snapshot
        self.sectionCache = sectionCache
        self.snapshotRevision = snapshotRevision
        _selection = selection
        self.visibility = visibility
        self.tmuxSessionVisibility = tmuxSessionVisibility
        self.activeTmuxSession = activeTmuxSession
        self.activeHerdrSession = activeHerdrSession
        self.activeBackendTerminal = activeBackendTerminal
        self.activeT3Thread = activeT3Thread
        self.activeZellijSession = activeZellijSession
        self.activeTmuxSessionIsConnected = activeTmuxSessionIsConnected
        self.connectedTmuxSessionIDs = connectedTmuxSessionIDs
        self.workingTmuxSessionIDs = workingTmuxSessionIDs
        self.agentAttentionByEndpoint = agentAttentionByEndpoint
        self.tmuxWindowCountsBySessionID = tmuxWindowCountsBySessionID
        self.previewableTmuxSessionIDs = previewableTmuxSessionIDs
        self.sessionPreviewMode = sessionPreviewMode
        self.tmuxSessionPreviewBuilder = tmuxSessionPreviewBuilder
        self.onTmuxSessionPreviewExpanded = onTmuxSessionPreviewExpanded
        self.onOpenTmuxSession = onOpenTmuxSession
        self.onOpenHerdrSession = onOpenHerdrSession
        self.onOpenBackendTerminal = onOpenBackendTerminal
        self.onOpenT3Thread = onOpenT3Thread
        self.onOpenT3ThreadWithSummary = onOpenT3ThreadWithSummary
        self.onOpenT3ThreadInNewWindow = onOpenT3ThreadInNewWindow
        self.onRemoveWatchedT3Thread = onRemoveWatchedT3Thread
        self.onSettleT3Thread = onSettleT3Thread
        self.isT3FinderAvailable = isT3FinderAvailable
        self.t3FinderCatalogs = t3FinderCatalogs
        self.watchedT3Threads = watchedT3Threads
        self.unwatchedT3AttentionCount = unwatchedT3AttentionCount
        self.onSearchT3ThreadsOnServers = onSearchT3ThreadsOnServers
        _isT3ThreadFinderPresented = isT3ThreadFinderPresented
        self.onOpenZellijSession = onOpenZellijSession
        self.pendingHerdrSessions = pendingHerdrSessions
        self.onRestartHerdrSession = onRestartHerdrSession
        self.onRequestHerdrSessionLifecycle = onRequestHerdrSessionLifecycle
        self.onNavigateAwayFromSession = onNavigateAwayFromSession
        self.onRequestKillTmuxSession = onRequestKillTmuxSession
        self.onRequestRenameTmuxSession = onRequestRenameTmuxSession
        self.onRequestKillZellijSession = onRequestKillZellijSession
        self.onRequestRenameRexSession = onRequestRenameRexSession
        self.onRequestKillRexSession = onRequestKillRexSession
        self.onRequestRemoveWorktree = onRequestRemoveWorktree
        self.isWorktreeChangesPollingEligible =
            isWorktreeChangesPollingEligible
        self.currentSnapshot = currentSnapshot ?? { snapshot }
        self.loadWorktreeChanges = loadWorktreeChanges
        self.worktreeChangesSleep = worktreeChangesSleep
        self.onRequestRemoveProject = onRequestRemoveProject
        self.onLocateProject = onLocateProject
        self.kwtConfigTrustCommand = kwtConfigTrustCommand
        self.onOpenProjectWorktreesAsTabs = onOpenProjectWorktreesAsTabs
        self.canOpenProjectWorktreesAsTabs =
            canOpenProjectWorktreesAsTabs
        self.onNewWorktree = onNewWorktree
        self.onImportPullRequest = onImportPullRequest
        self.onNewTmuxSession = onNewTmuxSession
        self.onNewHerdrSession = onNewHerdrSession
        self.onNewZellijSession = onNewZellijSession
        self.onNewRexSession = onNewRexSession
        self.onNewT3Thread = onNewT3Thread
        self.onAddProject = onAddProject
        self.browseDirectory = browseDirectory
        self.registerDirectory = registerDirectory
        self.unregisterDirectory = unregisterDirectory
        self.prepareDirectoryRemoval = prepareDirectoryRemoval
        self.registerProject = registerProject
        self.onRestoreSavedTmuxSessions = onRestoreSavedTmuxSessions
        self.onRestoreSavedTmuxSession = onRestoreSavedTmuxSession
        self.onRestoreAndContinueSavedTmuxSession = onRestoreAndContinueSavedTmuxSession
        self.savedRestoresContinue = savedRestoresContinue
        self.onRequestDismissSavedTmuxSession = onRequestDismissSavedTmuxSession
        self.onRefreshInventory = onRefreshInventory
        self.onOpenHostSettings = onOpenHostSettings
        self.onReviewSSHHostKey = onReviewSSHHostKey
        self.inventoryWarning = inventoryWarning
        self.inventoryWarningsByHost = inventoryWarningsByHost
        self.inventoryRefreshComplete = inventoryRefreshComplete
        _hostOrderRawValue = hostOrderRawValue
        _worktreeOrderRawValue = worktreeOrderRawValue
        _sessionOrderRawValue = sessionOrderRawValue
        self.sidebarPreferences = sidebarPreferences
        self.onSidebarOptionChange = onSidebarOptionChange
        self.onOpen = onOpen
    }

    // MARK: - Computed

    private var sections: [WorkspaceSidebarSection] {
        if let sectionCache {
            sectionCache.sections(
                in: snapshot,
                snapshotRevision: snapshotRevision,
                visibility: visibility,
                tmuxSessionVisibility: tmuxSessionVisibility,
                connectedTmuxSessionIDs: connectedTmuxSessionIDs,
                liveTmuxWindowCounts: tmuxWindowCountsBySessionID,
                hostOrderRawValue: hostOrderRawValue,
                worktreeOrderRawValue: worktreeOrderRawValue,
                sessionOrderRawValue: sessionOrderRawValue,
                sessionSort: sidebarPreferences.sessionSort,
                groupsProjectsByFolder: sidebarPreferences.groupsProjectsByFolder,
                agentAttentionByEndpoint: agentAttentionByEndpoint
            )
        } else {
            WorkspaceSidebarModel.sections(
                in: snapshot,
                visibility: visibility,
                tmuxSessionVisibility: tmuxSessionVisibility,
                connectedTmuxSessionIDs: connectedTmuxSessionIDs,
                liveTmuxWindowCounts: tmuxWindowCountsBySessionID,
                hostOrderRawValue: hostOrderRawValue,
                worktreeOrderRawValue: worktreeOrderRawValue,
                sessionOrderRawValue: sessionOrderRawValue,
                sessionSort: sidebarPreferences.sessionSort,
                groupsProjectsByFolder: sidebarPreferences.groupsProjectsByFolder,
                agentAttentionByEndpoint: agentAttentionByEndpoint
            )
        }
    }

    // MARK: - Body

    var body: some View {
        VStack(spacing: 0) {
            header
            if sections.isEmpty {
                emptyState
            } else {
                ScrollView {
                    VStack(
                        alignment: .leading,
                        spacing: 12
                    ) {
                        ForEach(sections) { section in
                            hostSection(section)
                        }
                    }
                    .padding(.top, 2)
                    .padding(.bottom, 10)
                    .padding(.horizontal, 8)
                }
            }
        }
        .onAppear {
            remapLegacyRexSidebarOrder()
        }
        .onChange(of: snapshot.hosts) { _, _ in
            remapLegacyRexSidebarOrder()
        }
        .onChange(of: inventoryRefreshComplete) { _, isComplete in
            if isComplete {
                pruneSidebarOrders()
            }
        }
        .alert(
            "Workspace Inventory Issue",
            isPresented: inventoryWarningIsPresented,
            presenting: presentedInventoryWarning
        ) { warning in
            if warning.isHostScoped {
                Button("Host Settings") {
                    onOpenHostSettings()
                }
            }
            Button("Retry") {
                onRefreshInventory()
            }
            Button("Dismiss", role: .cancel) {}
        } message: { warning in
            Text(warning.message)
        }
    }

    private func hostSection(_ section: WorkspaceSidebarSection) -> some View {
        let hostKey = WorkspaceSidebarDisclosureState.host(section.host.id)
        let item = WorkspaceSidebarDragItem.host(
            WorkspaceSidebarModel.hostOrderID(section.host)
        )
        return reorderableRow(
            VStack(alignment: .leading, spacing: 1) {
                hostHeader(section, disclosureKey: hostKey)
                    .onDrag {
                        dragState.item = item
                        return NSItemProvider(object: item.rawValue as NSString)
                    }
                    .accessibilityAction(named: "Move host up") {
                        moveHost(section.host, by: -1)
                    }
                    .accessibilityAction(named: "Move host down") {
                        moveHost(section.host, by: 1)
                    }
                hostContents(section, disclosureKey: hostKey)
            },
            item: item,
            groupItems: sections.map { .host(WorkspaceSidebarModel.hostOrderID($0.host)) },
            orderRawValue: hostOrderRawValue,
            allowsDragging: false,
            acceptsDropsOnlyWhileDragging: false
        ) { hostOrderRawValue = $0 }
    }

    private func moveHost(_ host: HostSummary, by offset: Int) {
        let ids = sections.map { WorkspaceSidebarModel.hostOrderID($0.host) }
        let id = WorkspaceSidebarModel.hostOrderID(host)
        guard let index = ids.firstIndex(of: id), ids.indices.contains(index + offset)
        else { return }
        var order = WorkspaceSidebarOrder(rawValue: hostOrderRawValue)
        if order.move(id, to: ids[index + offset], within: ids) {
            hostOrderRawValue = order.rawValue
        }
    }

    /// Host name, dimmed detail, and connection dot. Clicking the row
    /// collapses or expands the host without changing the active session.
    /// The chevron is a hint: it shows on hover and stays while collapsed.
    private func hostHeader(
        _ section: WorkspaceSidebarSection,
        disclosureKey: String
    ) -> some View {
        let host = section.host
        let expanded = isExpanded(disclosureKey)
        let warning = inventoryWarningsByHost[host.id]
        let isSelected = Self.isRowSelected(
            section.row,
            selection: selection,
            activeTmuxSession: activeTmuxSession,
            activeHerdrSession: activeHerdrSession,
            activeZellijSession: activeZellijSession
        )
        // The status dot and name sit flush with the sidebar title. The
        // chevron trails the name, as in macOS sidebar sections, and the
        // + menu stays visible so session creation is discoverable.
        return SidebarHoverRow(dismissDelay: .zero) { hover in
            let isHovered = hover.isRowHovered
            HStack(spacing: 2) {
                Button {
                    toggle(disclosureKey)
                } label: {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(
                                warning == nil && host.lastKnownReachable
                                    ? Color.green : Color.orange
                            )
                            .frame(width: 6, height: 6)
                            .accessibilityHidden(true)
                        Text(host.sidebarTitle)
                            .font(.system(size: 11.5, weight: .semibold))
                            .foregroundStyle(
                                colorSchemeContrast == .increased || isSelected
                                    ? Color.primary : Color.secondary
                            )
                            .lineLimit(1)
                            .layoutPriority(1)
                        if let subtitle = host.sidebarSubtitle, !subtitle.isEmpty {
                            Text(subtitle)
                                .font(.system(size: 11))
                                .foregroundStyle(.tertiary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .bold))
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                            .foregroundStyle(.tertiary)
                            .opacity(isHovered || !expanded ? 1 : 0)
                            .accessibilityHidden(true)
                    }
                    .padding(.horizontal, 4)
                    .frame(height: 26)
                    .background { SidebarRowSelectionBackground(isSelected: isSelected) }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .workspaceAccessibility(
                    WorkspaceAccessibilityModel.disclosureDescriptor(
                        title: host.sidebarTitle,
                        isExpanded: expanded
                    )
                )
                .accessibilityIdentifier("sidebar-host-\(host.id.uuidString)")

                if let warning {
                    inventoryWarningButton(
                        warning,
                        host: host,
                        accessibilityLabel:
                        "Show connection issue for \(host.sidebarTitle)"
                    )
                }

                hostMenuButton(host)
            }
        }
        .contextMenu {
            ForEach(
                Array(WorkspaceSidebarHostMenuModel.entries(for: host).enumerated()),
                id: \.offset
            ) { index, group in
                if index > 0 {
                    Divider()
                }
                ForEach(group, id: \.title) { entry in
                    Button(entry.title) {
                        performHostMenuItem(entry.item, host: host)
                    }
                    .disabled(!entry.isEnabled)
                }
            }
        }
    }

    private func hostMenuButton(_ host: HostSummary) -> some View {
        NativePopupMenuButton(
            groups: WorkspaceSidebarHostMenuModel.entries(for: host).map { group in
                group.map { entry in
                    NativePopupMenuAction(
                        entry.title,
                        isEnabled: entry.isEnabled,
                        help: entry.help
                    ) {
                        performHostMenuItem(entry.item, host: host)
                    }
                }
            }
        ) {
            Image(systemName: "plus")
                .font(.system(size: 11, weight: .semibold))
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("New on \(host.sidebarTitle)")
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .help("New tmux, Zellij, or Herdr session, or add a project")
        .accessibilityIdentifier("sidebar-host-menu-\(host.id.uuidString)")
    }

    private func performHostMenuItem(
        _ item: WorkspaceSidebarHostMenuItem,
        host: HostSummary
    ) {
        switch item {
        case .newTmuxSession: onNewTmuxSession(host)
        case .newZellijSession: onNewZellijSession(host)
        case .newRexSession: onNewRexSession(host)
        case .newT3Thread: onNewT3Thread(host)
        case .newHerdrSession: onNewHerdrSession(host)
        case .restoreSavedTmuxSessions: onRestoreSavedTmuxSessions(host)
        case .addProject: onAddProject(host)
        }
    }

    @ViewBuilder
    private func hostContents(
        _ section: WorkspaceSidebarSection,
        disclosureKey: String
    ) -> some View {
        if isExpanded(disclosureKey) {
            VStack(alignment: .leading, spacing: 1) {
                let groupItems = sidebarDragItems(section.sessionRows)
                let rows = ForEach(section.sessionRows) { row in
                    sessionButton(row, groupItems: groupItems)
                }
                if sessionPreviewMode == .off {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        rows
                    }
                } else {
                    rows
                }
                if !section.projects.isEmpty
                    || !section.directoryWorkspaceRows.isEmpty {
                    projectsGroup(section)
                }
            }
        }
    }

    @ViewBuilder
    private func projectsGroup(_ section: WorkspaceSidebarSection) -> some View {
        let projectsKey = WorkspaceSidebarDisclosureState
            .projects(section.host.id)
        let expanded = isExpanded(projectsKey)
        Button {
            toggle(projectsKey)
        } label: {
            HStack(spacing: 4) {
                Text("Projects")
                Image(systemName: "chevron.right")
                    .font(.system(size: 8, weight: .bold))
                    .rotationEffect(.degrees(expanded ? 90 : 0))
                Spacer(minLength: 0)
            }
            .font(.system(size: 10.5, weight: .medium))
            .foregroundStyle(
                colorSchemeContrast == .increased
                    ? Color.secondary : Color(nsColor: .tertiaryLabelColor)
            )
            .padding(.leading, 8)
            .padding(.top, 8)
            .padding(.bottom, 2)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .workspaceAccessibility(
            WorkspaceAccessibilityModel.disclosureDescriptor(
                title: "Projects",
                isExpanded: expanded
            )
        )
        .accessibilityIdentifier("sidebar-section-disclosure-\(projectsKey)")
        if expanded {
            if let browseDirectory, section.host.canRegisterProjects {
                let directories = snapshot.directoryWorkspaces
                    .filter { $0.hostID == section.host.id }
                ForEach(DirectoryBrowserModel.roots(
                    directories,
                    projects: section.projects,
                    groupedByFolder: sidebarPreferences.groupsProjectsByFolder
                )) { entry in
                    DirectoryBrowserRow(
                        host: section.host,
                        entry: entry,
                        directories: directories,
                        projects: section.projects,
                        load: browseDirectory,
                        registerDirectory: registerDirectory,
                        registerProject: registerProject,
                        directoryContent: { directory in
                            let row = WorkspaceSidebarRow(
                                target: .directoryWorkspace(directory.id),
                                icon: .directoryWorkspace,
                                title: directory.name,
                                subtitle: directory.path,
                                sessionIsRunning: directory.sessionLive
                            )
                            return tmuxPreviewRow(
                                row,
                                content: AnyView(directoryRowContent(
                                    directory,
                                    sidebarButton(row, showsSessionMenu: false)
                                ))
                            )
                        },
                        directoryActions: { AnyView(directorySessionActions($0)) },
                        projectContent: {
                            AnyView(projectGroup($0, folderActions: $1, folderExpansion: $2))
                        },
                        projectExpansion: { id in
                            let key = WorkspaceSidebarDisclosureState.project(id)
                            return Binding(
                                get: { isExpanded(key) },
                                set: { value in
                                    if value != isExpanded(key) {
                                        toggle(key)
                                    }
                                }
                            )
                        },
                        unregisterDirectory: unregisterDirectory,
                        prepareDirectoryRemoval: prepareDirectoryRemoval,
                        groupsByFolder: sidebarPreferences.groupsProjectsByFolder
                    )
                    .id("\(entry.id.base64EncodedString())-\(section.host.sshDestination ?? "")")
                }
            } else {
                ForEach(section.projects) { project in
                    projectGroup(project)
                }
                ForEach(section.directoryWorkspaceRows) { row in
                    tmuxPreviewRow(
                        row,
                        content: AnyView(directoryRowContent(
                            directoryWorkspace(for: row),
                            sidebarButton(row)
                        ))
                    )
                }
            }
        }
    }

    @ViewBuilder
    private func projectGroup(
        _ project: WorkspaceSidebarProject,
        folderActions: [NativePopupMenuAction] = [],
        folderExpansion: Binding<Bool>? = nil
    ) -> some View {
        let projectKey = WorkspaceSidebarDisclosureState
            .project(project.project.id)
        projectHierarchyRow(
            project, disclosureKey: projectKey, folderActions: folderActions,
            folderExpansion: folderExpansion
        )
        .contextMenu {
            Button("New Worktree…") {
                onNewWorktree(project.project)
            }
            .disabled(!snapshot.canCreateWorktree(in: project.project))
            Button("Import Pull Request…") {
                onImportPullRequest(project.project)
            }
            .disabled(!snapshot.canImportPullRequest(in: project.project))
            Divider()
            Button("Open All Worktrees as Tabs") {
                onOpenProjectWorktreesAsTabs(
                    project.project,
                    project.worktrees
                )
            }
            .disabled(
                !canOpenProjectWorktreesAsTabs(
                    project.project,
                    project.worktrees
                )
            )
            if snapshot.host(id: project.project.hostID)?
                .canRegisterProjects == true {
                Divider()
                if project.project.pathIssue != nil {
                    Button("Locate Folder…") {
                        onLocateProject(project.project)
                    }
                }
                Button("Remove Project…", role: .destructive) {
                    onRequestRemoveProject(project.project)
                }
            }
        }
        if folderExpansion?.wrappedValue ?? isExpanded(projectKey) {
            let groupItems = sidebarDragItems(project.worktreeRows)
            VStack(alignment: .leading, spacing: 1) {
                if sessionPreviewMode == .off {
                    ForEach(WorkspaceSidebarRowRun.runs(
                        project.worktreeRows,
                        isExpanded: isWorktreeChangesExpanded
                    )) { run in
                        if run.isExpanded {
                            worktreeButton(
                                run.rows[0], groupItems: groupItems, isExpanded: true
                            )
                        } else {
                            LazyVStack(alignment: .leading, spacing: 1) {
                                ForEach(run.rows) { row in
                                    worktreeButton(
                                        row, groupItems: groupItems, isExpanded: false
                                    )
                                }
                            }
                        }
                    }
                } else {
                    // Preview mounts control capture and parking eligibility;
                    // retain them while expanded, including offscreen tiles.
                    ForEach(project.worktreeRows) { row in
                        worktreeButton(
                            row,
                            groupItems: groupItems,
                            isExpanded: isWorktreeChangesExpanded(row)
                        )
                    }
                }
            }
        }
    }

    private func isWorktreeChangesExpanded(_ row: WorkspaceSidebarRow) -> Bool {
        guard case let .worktree(id) = row.target else { return false }
        return worktreeChanges.isExpanded(id)
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: 6) {
            Text("Workspaces")
                .font(.headline)
                .lineLimit(1)
            Spacer()
            if let inventoryWarning {
                Button {
                    resolveInventoryWarning(
                        inventoryWarning,
                        host: nil
                    )
                } label: {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Show workspace inventory issue")
                .accessibilityLabel("Show workspace inventory issue")
                .accessibilityValue(inventoryWarning)
            }
            if isT3FinderAvailable {
                Button {
                    isT3ThreadFinderPresented.toggle()
                } label: {
                    HStack(spacing: 3) {
                        Text("T3")
                            .font(.caption2.weight(.semibold))
                        if unwatchedT3AttentionCount > 0 {
                            Circle()
                                .fill(Color.accentColor)
                                .frame(width: 5, height: 5)
                        }
                    }
                    .padding(.horizontal, 6)
                    .padding(.vertical, 3)
                    .background(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .fill(Color.primary.opacity(
                                isT3ThreadFinderPresented ? 0.16 : 0.08
                            ))
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Find T3 Thread… (⌘⇧T)")
                .accessibilityLabel("Find T3 Thread")
                .popover(
                    isPresented: $isT3ThreadFinderPresented,
                    arrowEdge: .bottom
                ) {
                    T3ThreadFinderPopover(
                        catalogs: t3FinderCatalogs,
                        watched: watchedT3Threads,
                        onOpen: { target, summary in
                            selection.select(
                                .t3Thread(
                                    hostID: target.hostID,
                                    environmentID: target.environmentID,
                                    threadID: target.threadID
                                ),
                                in: snapshot,
                                visibility: visibility
                            )
                            onOpenT3ThreadWithSummary(target, summary)
                        },
                        onOpenInNewWindow: { target, summary in
                            onOpenT3ThreadInNewWindow(target, summary)
                        },
                        onSearchServers: onSearchT3ThreadsOnServers,
                        onNewThread: {
                            if let preferredHost = snapshot.hosts.first(where: {
                                $0.id == selection.selectedHostID && $0.t3Available
                            }) ?? snapshot.hosts.first(where: \.t3Available) {
                                onNewT3Thread(preferredHost)
                            }
                        },
                        onDismiss: {
                            isT3ThreadFinderPresented = false
                        }
                    )
                }
            }
            SidebarOptionsMenu(
                preferences: sidebarPreferences,
                hidesWorktreeSessions: tmuxSessionVisibility.hideKwtManagedSessions,
                hidesRootCheckout: visibility.hideRootWorktrees,
                showsHiddenWorktrees: visibility.showHiddenWorktrees,
                showsT3Options: isT3FinderAvailable,
                onChange: onSidebarOptionChange
            )
        }
        .padding(.leading, 12)
        .padding(.trailing, 8)
        .padding(.vertical, 8)
    }

    // MARK: - Empty state

    private var emptyState: some View {
        VStack(spacing: 10) {
            Spacer()
            Image(systemName: "terminal")
                .font(.system(size: 24, weight: .regular))
                .foregroundStyle(.secondary)
            Text("No kwt projects, directory workspaces, or tmux sessions")
                .font(.callout.weight(.semibold))
            Text(
                "Register a project or directory in kwt, or start a tmux session, then refresh Ghosthub."
            )
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(18)
    }

    // MARK: - Row builders

    private func sidebarDragItems(_ rows: [WorkspaceSidebarRow]) -> [WorkspaceSidebarDragItem] {
        let items: [WorkspaceSidebarDragItem] = rows.compactMap { row in
            switch row.target {
            case let .worktree(id): .worktree(id)
            case let .tmuxSession(hostID, name, socketName): .tmuxSession(
                    hostID: hostID,
                    name: name,
                    socketName: socketName
                )
            case let .herdrSession(hostID, name): .herdrSession(hostID: hostID, name: name)
            case let .backendTerminal(hostID, kind, address): .backendTerminal(
                    hostID: hostID, kind: kind, address: address
                )
            case let .t3Thread(hostID, environmentID, threadID): .t3Thread(
                    hostID: hostID,
                    environmentID: environmentID,
                    threadID: threadID
                )
            case let .zellijSession(hostID, name): .zellijSession(hostID: hostID, name: name)
            default: nil
            }
        }
        RenderWorkCounters.countSidebarDragItems(items.count)
        return items
    }

    /// One session row of any backend. Dragging reorders the host's shared
    /// session list and is available only in the Manual sort.
    private func sessionButton(
        _ row: WorkspaceSidebarRow,
        groupItems: [WorkspaceSidebarDragItem]
    ) -> AnyView {
        let item: WorkspaceSidebarDragItem? = switch row.target {
        case let .tmuxSession(hostID, name, socketName):
            .tmuxSession(hostID: hostID, name: name, socketName: socketName)
        case let .herdrSession(hostID, name):
            .herdrSession(hostID: hostID, name: name)
        case let .backendTerminal(hostID, kind, address):
            .backendTerminal(hostID: hostID, kind: kind, address: address)
        case let .t3Thread(hostID, environmentID, threadID):
            .t3Thread(hostID: hostID, environmentID: environmentID, threadID: threadID)
        case let .zellijSession(hostID, name):
            .zellijSession(hostID: hostID, name: name)
        default:
            nil
        }
        guard let item else { return AnyView(sidebarButton(row)) }
        let content = AnyView(reorderableRow(
            sidebarButton(row),
            item: item,
            groupItems: groupItems,
            orderRawValue: sessionOrderRawValue,
            allowsDragging: sidebarPreferences.sessionSort == .manual
        ) { updatedRawValue in
            sessionOrderRawValue = updatedRawValue
        })
        guard case .tmuxSession = row.target else {
            return previewChevronSpacer(content)
        }
        return tmuxPreviewRow(row, content: content, reservesChevron: true)
    }

    /// Keeps names aligned with previewable rows while previews are on.
    private func previewChevronSpacer(_ content: AnyView) -> AnyView {
        guard sessionPreviewMode != .off else { return content }
        return AnyView(HStack(spacing: 0) {
            Color.clear.frame(width: 14)
            content
        })
    }

    @ViewBuilder
    private func directoryRowContent(
        _ directory: DirectoryWorkspaceSummary?,
        _ button: some View
    ) -> some View {
        if let directory, let trust = directory.configTrust, trust.isIgnored {
            HStack(spacing: 0) {
                button
                kwtConfigTrustNotice(
                    trust,
                    name: directory.name,
                    hostID: directory.hostID,
                    path: directory.path
                )
            }
        } else {
            button
        }
    }

    private func directoryWorkspace(
        for row: WorkspaceSidebarRow
    ) -> DirectoryWorkspaceSummary? {
        guard case let .directoryWorkspace(id) = row.target else { return nil }
        return snapshot.directoryWorkspace(id: id)
    }

    private func kwtConfigTrustNotice(
        _ trust: KwtConfigTrust,
        name: String,
        hostID: UUID,
        path: String
    ) -> some View {
        KwtConfigTrustNoticeButton(
            trust: trust,
            name: name,
            hostName: snapshot.host(id: hostID)?.name ?? "its host",
            trustCommand: kwtConfigTrustCommand(hostID, path)
        )
    }

    @ViewBuilder
    private func directorySessionActions(_ directory: DirectoryWorkspaceSummary) -> some View {
        let session = WorkspaceSidebarModel.tmuxSessionSelection(for: directory)
        if WorkspaceSidebarModel.canRequestKill(
            session, in: snapshot,
            activeSelection: activeTmuxSession,
            activeSelectionIsConnected: activeTmuxSessionIsConnected
        ) {
            Divider()
            Button("Kill Session…", role: .destructive) {
                onRequestKillTmuxSession(session)
            }
        }
    }

    private func sidebarButton(
        _ row: WorkspaceSidebarRow,
        showsSessionMenu: Bool = true,
        reservedTrailingActionWidth: CGFloat = 0,
        isWorktreeFlagged: Bool = false
    ) -> some View {
        RenderWorkCounters.countSidebarRowEvaluation()
        let flagPresentation = WorktreeFlagPresentation(
            isFlagged: isWorktreeFlagged, isPrimary: row.icon == .primaryWorktree
        )
        let tmuxSession = tmuxSessionSelection(for: row)
        let ownsWorktreeActions = if case .worktree = row.target {
            true
        } else {
            false
        }
        let runningTmuxSession: WorkspaceTmuxSessionSelection? = tmuxSession.flatMap {
            guard !ownsWorktreeActions else { return nil }
            return WorkspaceSidebarModel.canRequestKill(
                $0,
                in: snapshot,
                activeSelection: activeTmuxSession,
                activeSelectionIsConnected:
                activeTmuxSessionIsConnected
            ) ? $0 : nil
        }
        let renamableTmuxSession = tmuxSession.flatMap {
            WorkspaceSidebarModel.canRequestRename($0, in: snapshot)
                ? $0 : nil
        }
        let herdrActions: [WorkspaceSidebarRowAction]
        if case .herdrSession = row.target {
            herdrActions = WorkspaceSidebarRowActionModel.actions(
                for: row,
                in: snapshot,
                pendingHerdrSessions: pendingHerdrSessions
            )
        } else {
            herdrActions = []
        }
        let herdrSelection: WorkspaceHerdrSessionSelection? = {
            guard case let .herdrSession(hostID, name) = row.target else {
                return nil
            }
            return WorkspaceHerdrSessionSelection(hostID: hostID, name: name)
        }()
        let zellijSelection: WorkspaceZellijSessionSelection? = {
            guard case let .zellijSession(hostID, name) = row.target else {
                return nil
            }
            return WorkspaceZellijSessionSelection(hostID: hostID, name: name)
        }()
        let herdrOperationIsPending = herdrSelection.map {
            pendingHerdrSessions.contains($0)
        } ?? false
        let isSelected = Self.isRowSelected(
            row,
            selection: selection,
            rowTmuxSession: tmuxSession,
            activeTmuxSession: activeTmuxSession,
            activeHerdrSession: activeHerdrSession,
            activeBackendTerminal: activeBackendTerminal,
            activeT3Thread: activeT3Thread,
            activeZellijSession: activeZellijSession
        )
        let isTmuxSessionWorking = tmuxSession.map {
            workingTmuxSessionIDs.contains($0.id)
        } ?? false
        let rexSelection: WorkspaceBackendTerminalSelection? = {
            guard case let .backendTerminal(hostID, .rex, address) = row.target else {
                return nil
            }
            return WorkspaceBackendTerminalSelection(
                hostID: hostID,
                kind: .rex,
                address: address
            )
        }()
        let agentAttention: AgentAttention? = if let tmuxSession {
            agentAttentionByEndpoint[AgentAttentionStore.endpointKey(
                hostID: tmuxSession.hostID,
                name: tmuxSession.name,
                socketName: tmuxSession.socketName
            )]
        } else if let rexSelection {
            agentAttentionByEndpoint[AgentAttentionStore.rexEndpointKey(
                hostID: rexSelection.hostID,
                sessionID: rexSelection.address
            )]
        } else {
            nil
        }
        let t3ThreadSelection: WorkspaceT3ThreadSelection? = {
            guard case let .t3Thread(hostID, environmentID, threadID) = row.target else {
                return nil
            }
            return WorkspaceT3ThreadSelection(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
        }()
        let canSettleT3Thread = t3ThreadSelection != nil
            && !row.t3ThreadIsOffline
            && !row.t3ThreadIsSettled
        let t3RemoveTitle: String? = t3ThreadSelection.flatMap { selection in
            guard isT3ThreadWatched(selection) else { return nil }
            let remainsListedAsActive = sidebarPreferences.t3ThreadVisibility == .activeAndWatched
                && row.t3ThreadIsSidebarActive
            return remainsListedAsActive ? "Unwatch" : "Remove from Sidebar"
        }
        let sessionActionGroups = sessionActionGroups(
            renamableTmuxSession: row.sessionBackend == nil
                ? nil : renamableTmuxSession,
            runningTmuxSession: runningTmuxSession,
            savedTmuxSession: row.savedTmuxSessionIsRestoring
                ? nil : row.savedTmuxSession,
            zellijSelection: zellijSelection,
            rexSelection: rexSelection,
            herdrActions: herdrActions,
            t3ThreadSelection: t3ThreadSelection,
            canSettleT3Thread: canSettleT3Thread,
            t3RemoveTitle: t3RemoveTitle
        )
        let hasSessionActions = showsSessionMenu && !sessionActionGroups.isEmpty
        return SidebarHoverRow(tracksHover: hasSessionActions) { hover in
            let isActionHovered = hasSessionActions && hover.isControlHovered
            let actionPresentation = WorkspaceSessionActionPresentation(
                hasActions: hasSessionActions,
                isRowHovered: hover.isRowHovered,
                isActionHovered: isActionHovered,
                isSelected: isSelected
            )
            HStack(spacing: 0) {
                Button {
                    if case let .backendTerminal(hostID, kind, address) = row.target {
                        selection.select(row.target, in: snapshot, visibility: visibility)
                        onOpenBackendTerminal(WorkspaceBackendTerminalSelection(
                            hostID: hostID, kind: kind, address: address
                        ))
                        return
                    }
                    if case let .t3Thread(hostID, environmentID, threadID) = row.target {
                        selection.select(row.target, in: snapshot, visibility: visibility)
                        onOpenT3Thread(WorkspaceT3ThreadSelection(
                            hostID: hostID,
                            environmentID: environmentID,
                            threadID: threadID
                        ))
                        return
                    }
                    if case let .herdrSession(hostID, name) = row.target {
                        let herdrSelection = WorkspaceHerdrSessionSelection(
                            hostID: hostID,
                            name: name
                        )
                        selection.select(
                            row.target,
                            in: snapshot,
                            visibility: visibility
                        )
                        if row.herdrSessionState == .stopped {
                            onRestartHerdrSession(herdrSelection)
                        } else {
                            onOpenHerdrSession(herdrSelection)
                        }
                        return
                    }
                    if case let .zellijSession(hostID, name) = row.target {
                        let zellijSelection = WorkspaceZellijSessionSelection(
                            hostID: hostID,
                            name: name
                        )
                        selection.select(
                            row.target,
                            in: snapshot,
                            visibility: visibility
                        )
                        onOpenZellijSession(zellijSelection)
                        return
                    }
                    if let saved = row.savedTmuxSession {
                        selection.select(row.target, in: snapshot, visibility: visibility)
                        onRestoreSavedTmuxSession(saved)
                        return
                    }
                    if case let .tmuxSession(hostID, name, socketName) = row.target {
                        let tmuxSelection = WorkspaceTmuxSessionSelection(
                            hostID: hostID,
                            name: name,
                            socketName: socketName
                        )
                        Self.activateTmuxSession(
                            tmuxSelection,
                            rowTarget: row.target,
                            selection: $selection,
                            snapshot: snapshot,
                            visibility: visibility,
                            onOpen: onOpenTmuxSession
                        )
                        return
                    }
                    if case let .worktree(worktreeID) = row.target,
                       let worktree = snapshot.worktree(id: worktreeID),
                       let tmuxSelection = WorkspaceSidebarModel
                       .tmuxSessionSelection(for: worktree) {
                        Self.activateTmuxSession(
                            tmuxSelection,
                            rowTarget: row.target,
                            selection: $selection,
                            snapshot: snapshot,
                            visibility: visibility,
                            onOpen: onOpenTmuxSession
                        )
                        return
                    }
                    if case let .directoryWorkspace(directoryWorkspaceID) =
                        row.target,
                        let workspace = snapshot.directoryWorkspace(
                            id: directoryWorkspaceID
                        ) {
                        Self.activateTmuxSession(
                            WorkspaceSidebarModel.tmuxSessionSelection(
                                for: workspace
                            ),
                            rowTarget: row.target,
                            selection: $selection,
                            snapshot: snapshot,
                            visibility: visibility,
                            onOpen: onOpenTmuxSession
                        )
                        return
                    }
                    onNavigateAwayFromSession()
                    selection.select(
                        row.target,
                        in: snapshot,
                        visibility: visibility
                    )
                } label: {
                    HStack(spacing: 6) {
                        if let backend = row.sessionBackend {
                            SidebarSessionRowContent(
                                title: row.title,
                                detail: row.sessionDetail,
                                backend: backend,
                                labelStyle: sidebarPreferences.backendLabelStyle,
                                agentAttention: agentAttention,
                                showsRecentOutput: isTmuxSessionWorking,
                                inactiveLabel: row.inactiveLabel,
                                isSelected: isSelected
                            )
                            .padding(.trailing, actionPresentation.reservedWidth)
                        } else {
                            if let status = row.worktreeStatus {
                                SidebarWorktreeRowContent(
                                    title: row.title,
                                    status: status,
                                    titleColor: flagPresentation.titleColor,
                                    isFlagged: isWorktreeFlagged
                                )
                            } else {
                                legacyRowContent(
                                    title: row.title,
                                    subtitle: row.subtitle,
                                    sessionIsRunning: row.sessionIsRunning
                                )
                            }
                            if let agentAttention {
                                AgentStateBadge(attention: agentAttention)
                            } else if isTmuxSessionWorking {
                                tmuxSessionActivityIndicator
                            }
                        }
                        if isSelected, differentiateWithoutColor {
                            Image(systemName: "checkmark")
                                .font(.system(size: 10, weight: .bold))
                                .accessibilityHidden(true)
                        }
                    }
                    .contentShape(Rectangle())
                    .padding(
                        .leading,
                        WorkspaceSidebarHierarchy.indent(
                            level: row.indentLevel
                        )
                    )
                    .padding(.horizontal, 8)
                    .padding(.trailing, reservedTrailingActionWidth)
                    .frame(minHeight: sidebarPreferences.rowHeight.points)
                    .background {
                        SidebarRowSelectionBackground(isSelected: isSelected)
                    }
                }
                .help(Self.rowHelp(row))
                .buttonStyle(.plain)
                .disabled(herdrOperationIsPending || row.savedTmuxSessionIsRestoring)
                .opacity(row.isInactive && !isSelected ? 0.68 : 1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .workspaceAccessibility(
                    WorkspaceAccessibilityModel.descriptor(
                        for: row,
                        isSelected: isSelected,
                        hasRecentTmuxOutput: isTmuxSessionWorking
                            && agentAttention == nil,
                        agentAttention: agentAttention,
                        isWorktreeFlagged: isWorktreeFlagged
                    )
                )
                .accessibilityAddTraits(isSelected ? .isSelected : [])
            }
            .overlay(alignment: .trailing) {
                if hasSessionActions {
                    NativePopupMenuButton(groups: sessionActionGroups) {
                        sessionActionLabel(
                            actionPresentation,
                            isActionHovered: isActionHovered
                        )
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel("Session actions for \(row.title)")
                    }
                    .buttonStyle(.plain)
                    .onHover(perform: hover.setControlHovered)
                    .help("Session actions")
                    .padding(
                        .trailing,
                        WorkspaceSessionActionPresentation.trailingInset
                            + reservedTrailingActionWidth
                    )
                }
            }
        }
        .contextMenu {
            if let t3ThreadSelection {
                Button("Open in New Window") {
                    onOpenT3ThreadInNewWindow(t3ThreadSelection, nil)
                }
                if canSettleT3Thread {
                    Button("Settle Thread") {
                        onSettleT3Thread(t3ThreadSelection)
                    }
                }
                if let t3RemoveTitle {
                    Button(t3RemoveTitle) {
                        onRemoveWatchedT3Thread(t3ThreadSelection)
                    }
                }
            }
            if let renamableTmuxSession {
                Button("Rename Session…") {
                    onRequestRenameTmuxSession(renamableTmuxSession)
                }
            }
            if let tmuxSession = runningTmuxSession {
                Button("Kill Session…", role: .destructive) {
                    onRequestKillTmuxSession(tmuxSession)
                }
            }
            if let zellijSelection {
                Button("Kill Session…", role: .destructive) {
                    onRequestKillZellijSession(zellijSelection)
                }
            }
            if let rexSelection {
                Button("Rename Session…") {
                    onRequestRenameRexSession(rexSelection)
                }
                Button("Kill Session…", role: .destructive) {
                    onRequestKillRexSession(rexSelection)
                }
            }
            ForEach(herdrActions, id: \.self) { action in
                herdrContextMenuButton(action)
            }
        }
        .accessibilityActions {
            if let t3ThreadSelection {
                Button("Open in New Window") {
                    onOpenT3ThreadInNewWindow(t3ThreadSelection, nil)
                }
                if canSettleT3Thread {
                    Button("Settle Thread") {
                        onSettleT3Thread(t3ThreadSelection)
                    }
                }
                if let t3RemoveTitle {
                    Button(t3RemoveTitle) {
                        onRemoveWatchedT3Thread(t3ThreadSelection)
                    }
                }
            }
            if let renamableTmuxSession {
                Button("Rename Session") {
                    onRequestRenameTmuxSession(renamableTmuxSession)
                }
            }
            if let tmuxSession = runningTmuxSession {
                Button("Kill Session") {
                    onRequestKillTmuxSession(tmuxSession)
                }
            }
            if let zellijSelection {
                Button("Kill Session") {
                    onRequestKillZellijSession(zellijSelection)
                }
            }
            if let rexSelection {
                Button("Rename Session") {
                    onRequestRenameRexSession(rexSelection)
                }
                Button("Kill Session") {
                    onRequestKillRexSession(rexSelection)
                }
            }
            ForEach(herdrActions, id: \.self) { action in
                herdrAccessibilityButton(action)
            }
        }
    }

    @ViewBuilder
    private func herdrContextMenuButton(
        _ action: WorkspaceSidebarRowAction
    ) -> some View {
        switch action {
        case let .stopHerdrSession(selection):
            Button("Stop Session…", role: .destructive) {
                onRequestHerdrSessionLifecycle(selection, .stop)
            }
        case let .restartHerdrSession(selection):
            Button("Restart") {
                onRestartHerdrSession(selection)
            }
        case let .deleteHerdrSession(selection):
            Button("Delete Session…", role: .destructive) {
                onRequestHerdrSessionLifecycle(selection, .delete)
            }
        case .killTmuxSession:
            EmptyView()
        case let .killZellijSession(selection):
            Button("Kill Session…", role: .destructive) {
                onRequestKillZellijSession(selection)
            }
        case let .renameRexSession(selection):
            Button("Rename Session…") {
                onRequestRenameRexSession(selection)
            }
        case let .killRexSession(selection):
            Button("Kill Session…", role: .destructive) {
                onRequestKillRexSession(selection)
            }
        }
    }

    private func herdrPopupMenuAction(
        _ action: WorkspaceSidebarRowAction
    ) -> NativePopupMenuAction? {
        switch action {
        case let .stopHerdrSession(selection):
            NativePopupMenuAction("Stop Session…", role: .destructive) {
                onRequestHerdrSessionLifecycle(selection, .stop)
            }
        case let .restartHerdrSession(selection):
            NativePopupMenuAction("Restart") {
                onRestartHerdrSession(selection)
            }
        case let .deleteHerdrSession(selection):
            NativePopupMenuAction("Delete Session…", role: .destructive) {
                onRequestHerdrSessionLifecycle(selection, .delete)
            }
        case .killTmuxSession:
            nil
        case let .killZellijSession(selection):
            NativePopupMenuAction("Kill Session…", role: .destructive) {
                onRequestKillZellijSession(selection)
            }
        case let .renameRexSession(selection):
            NativePopupMenuAction("Rename Session…") {
                onRequestRenameRexSession(selection)
            }
        case let .killRexSession(selection):
            NativePopupMenuAction("Kill Session…", role: .destructive) {
                onRequestKillRexSession(selection)
            }
        }
    }

    @ViewBuilder
    private func herdrAccessibilityButton(
        _ action: WorkspaceSidebarRowAction
    ) -> some View {
        switch action {
        case let .stopHerdrSession(selection):
            Button("Stop Session") {
                onRequestHerdrSessionLifecycle(selection, .stop)
            }
        case let .restartHerdrSession(selection):
            Button("Restart") {
                onRestartHerdrSession(selection)
            }
        case let .deleteHerdrSession(selection):
            Button("Delete Session") {
                onRequestHerdrSessionLifecycle(selection, .delete)
            }
        case .killTmuxSession:
            EmptyView()
        case let .killZellijSession(selection):
            Button("Kill Session") {
                onRequestKillZellijSession(selection)
            }
        case let .renameRexSession(selection):
            Button("Rename Session") {
                onRequestRenameRexSession(selection)
            }
        case let .killRexSession(selection):
            Button("Kill Session") {
                onRequestKillRexSession(selection)
            }
        }
    }

    /// Details dropped from the one-line row, such as the window count.
    static func rowHelp(_ row: WorkspaceSidebarRow) -> String {
        [row.sessionBackend?.title, row.subtitle]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }

    static func isRowSelected(
        _ row: WorkspaceSidebarRow,
        selection: WorkspaceSelection,
        rowTmuxSession: WorkspaceTmuxSessionSelection? = nil,
        activeTmuxSession: WorkspaceTmuxSessionSelection?,
        activeHerdrSession: WorkspaceHerdrSessionSelection?,
        activeBackendTerminal: WorkspaceBackendTerminalSelection? = nil,
        activeT3Thread: WorkspaceT3ThreadSelection? = nil,
        activeZellijSession: WorkspaceZellijSessionSelection? = nil
    ) -> Bool {
        if case let .herdrSession(hostID, name) = row.target {
            return activeHerdrSession == WorkspaceHerdrSessionSelection(
                hostID: hostID,
                name: name
            )
        }
        if case let .backendTerminal(hostID, kind, address) = row.target {
            return activeBackendTerminal == WorkspaceBackendTerminalSelection(
                hostID: hostID, kind: kind, address: address
            )
        }
        if case let .t3Thread(hostID, environmentID, threadID) = row.target {
            return activeT3Thread == WorkspaceT3ThreadSelection(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
        }
        if case let .tmuxSession(hostID, name, socketName) = row.target {
            return activeTmuxSession == WorkspaceTmuxSessionSelection(
                hostID: hostID,
                name: name,
                socketName: socketName
            )
        }
        if case let .zellijSession(hostID, name) = row.target {
            return activeZellijSession == WorkspaceZellijSessionSelection(
                hostID: hostID,
                name: name
            )
        }
        if let rowTmuxSession, let activeTmuxSession,
           sameTmuxPresentationEndpoint(rowTmuxSession, activeTmuxSession) {
            return true
        }
        if case let .worktree(worktreeID) = row.target,
           activeTmuxSession?.worktreeID == worktreeID {
            return true
        }
        if case let .directoryWorkspace(directoryWorkspaceID) = row.target,
           activeTmuxSession?.directoryWorkspaceID == directoryWorkspaceID {
            return true
        }
        return activeTmuxSession == nil
            && activeHerdrSession == nil
            && activeBackendTerminal == nil
            && activeT3Thread == nil
            && activeZellijSession == nil
            && selection.navigationTarget == row.target
    }

    private static func sameTmuxPresentationEndpoint(
        _ lhs: WorkspaceTmuxSessionSelection,
        _ rhs: WorkspaceTmuxSessionSelection
    ) -> Bool {
        let lhsMode = lhs.tmuxAttachMode == .direct ? nil : lhs.tmuxAttachMode
        let rhsMode = rhs.tmuxAttachMode == .direct ? nil : rhs.tmuxAttachMode
        return lhs.hostID == rhs.hostID
            && lhs.name == rhs.name
            && lhs.socketName == rhs.socketName
            && lhsMode == rhsMode
    }

    private func sessionActionLabel(
        _ presentation: WorkspaceSessionActionPresentation,
        isActionHovered: Bool
    ) -> some View {
        ZStack {
            if isActionHovered {
                RoundedRectangle(cornerRadius: 4)
                    .fill(Color.primary.opacity(0.12))
                    .frame(width: 16, height: 16)
            }
            if presentation.isVisible {
                Image(systemName: "ellipsis")
                    .font(.system(size: 10, weight: .bold))
                    .foregroundStyle(
                        isActionHovered ? .primary : .secondary
                    )
            }
        }
        .frame(
            width: presentation.hitTargetWidth,
            height: sidebarPreferences.rowHeight.points
        )
        .contentShape(Rectangle())
    }

    /// One menu for every backend, in the context menu's order.
    private func isT3ThreadWatched(_ selection: WorkspaceT3ThreadSelection) -> Bool {
        let hostKey: String
        if let catalogMatch = t3FinderCatalogs.first(where: { $0.hostID == selection.hostID }) {
            hostKey = catalogMatch.hostKey
        } else if let host = snapshot.host(id: selection.hostID) {
            if host.kind == .selfHost {
                hostKey = "local"
            } else {
                let trimmed = host.configKey.trimmingCharacters(in: .whitespacesAndNewlines)
                hostKey = "ssh:\(trimmed.isEmpty ? host.id.uuidString : trimmed)"
            }
        } else {
            return false
        }
        return watchedT3Threads.contains {
            $0.matches(
                hostKey: hostKey,
                environmentID: selection.environmentID,
                threadID: selection.threadID
            )
        }
    }

    private func sessionActionGroups(
        renamableTmuxSession: WorkspaceTmuxSessionSelection?,
        runningTmuxSession: WorkspaceTmuxSessionSelection?,
        savedTmuxSession: WorkspaceSavedTmuxSessionSelection?,
        zellijSelection: WorkspaceZellijSessionSelection?,
        rexSelection: WorkspaceBackendTerminalSelection?,
        herdrActions: [WorkspaceSidebarRowAction],
        t3ThreadSelection: WorkspaceT3ThreadSelection?,
        canSettleT3Thread: Bool,
        t3RemoveTitle: String?
    ) -> [[NativePopupMenuAction]] {
        var groups: [[NativePopupMenuAction]] = []
        if let savedTmuxSession {
            var saved = [NativePopupMenuAction("Restore Session") {
                onRestoreSavedTmuxSession(savedTmuxSession)
            }]
            if savedTmuxSession.canContinue, !savedRestoresContinue {
                saved.append(NativePopupMenuAction("Restore and Continue") {
                    onRestoreAndContinueSavedTmuxSession(savedTmuxSession)
                })
            }
            saved.append(NativePopupMenuAction(
                "Dismiss Saved Session…",
                role: .destructive
            ) {
                onRequestDismissSavedTmuxSession(savedTmuxSession)
            })
            groups.append(saved)
        }
        if let renamableTmuxSession {
            groups.append([NativePopupMenuAction("Rename Session…") {
                onRequestRenameTmuxSession(renamableTmuxSession)
            }])
        }
        if let runningTmuxSession {
            groups.append([NativePopupMenuAction(
                "Kill Session…",
                role: .destructive
            ) {
                onRequestKillTmuxSession(runningTmuxSession)
            }])
        }
        if let zellijSelection {
            groups.append([NativePopupMenuAction(
                "Kill Session…",
                role: .destructive
            ) {
                onRequestKillZellijSession(zellijSelection)
            }])
        }
        if let rexSelection {
            groups.append([NativePopupMenuAction("Rename Session…") {
                onRequestRenameRexSession(rexSelection)
            }])
            groups.append([NativePopupMenuAction(
                "Kill Session…",
                role: .destructive
            ) {
                onRequestKillRexSession(rexSelection)
            }])
        }
        let herdrItems = herdrActions.compactMap(herdrPopupMenuAction)
        if !herdrItems.isEmpty {
            groups.append(herdrItems)
        }
        if let t3ThreadSelection {
            groups.append([NativePopupMenuAction("Open in New Window") {
                onOpenT3ThreadInNewWindow(t3ThreadSelection, nil)
            }])
            if canSettleT3Thread {
                groups.append([NativePopupMenuAction("Settle Thread") {
                    onSettleT3Thread(t3ThreadSelection)
                }])
            }
            if let t3RemoveTitle {
                groups.append([NativePopupMenuAction(t3RemoveTitle) {
                    onRemoveWatchedT3Thread(t3ThreadSelection)
                }])
            }
        }
        return groups
    }

    private func tmuxSessionSelection(
        for row: WorkspaceSidebarRow
    ) -> WorkspaceTmuxSessionSelection? {
        switch row.target {
        case let .tmuxSession(hostID, name, socketName):
            return WorkspaceTmuxSessionSelection(
                hostID: hostID,
                name: name,
                socketName: socketName
            )
        case let .worktree(worktreeID):
            guard let worktree = snapshot.worktree(id: worktreeID) else {
                return nil
            }
            return WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
        case let .directoryWorkspace(directoryWorkspaceID):
            guard let workspace = snapshot.directoryWorkspace(
                id: directoryWorkspaceID
            ) else { return nil }
            return WorkspaceSidebarModel.tmuxSessionSelection(for: workspace)
        case .host, .project, .herdrSession, .backendTerminal, .t3Thread, .zellijSession:
            return nil
        }
    }

    /// The caller passes `isExpanded` because a row that read it would open its
    /// panel in the lazy stack before the row moves out, and load twice.
    private func worktreeButton(
        _ row: WorkspaceSidebarRow,
        groupItems: [WorkspaceSidebarDragItem],
        isExpanded: Bool
    ) -> some View {
        WorktreeFlagContent(state: worktreeFlagStore.state(for: row.worktreeFlagKey)) { isFlagged in
            worktreeContent(
                row, groupItems: groupItems, isFlagged: isFlagged, isExpanded: isExpanded
            )
        }
    }

    private func worktreeContent(
        _ row: WorkspaceSidebarRow,
        groupItems: [WorkspaceSidebarDragItem],
        isFlagged: Bool,
        isExpanded: Bool
    ) -> AnyView {
        guard case let .worktree(worktreeID) = row.target,
              let worktree = snapshot.worktree(id: worktreeID)
        else {
            return AnyView(sidebarButton(row))
        }
        let isRemovable = snapshot.canRemoveWorktree(worktree)
        let runningTmuxSession = WorkspaceSidebarModel.killableTmuxSession(
            for: worktree,
            in: snapshot,
            activeSelection: activeTmuxSession,
            activeSelectionIsConnected: activeTmuxSessionIsConnected
        )
        let actionGroups = WorktreeMenuAction.groups(
            flagKey: row.worktreeFlagKey,
            isFlagged: isFlagged,
            isExpanded: isExpanded,
            pullRequestURL: PullRequestLinkStore.webURL(
                worktree.pullRequestURL
                    ?? row.worktreeFlagKey.flatMap { pullRequestLinks.link(for: $0) }
            ),
            canKill: runningTmuxSession != nil,
            canRemove: isRemovable
        )
        let performAction: (WorktreeMenuAction) -> Void = { action in
            performWorktreeAction(
                action,
                worktree: worktree,
                runningTmuxSession: runningTmuxSession
            )
        }
        let isSelected = Self.isRowSelected(
            row,
            selection: selection,
            rowTmuxSession: tmuxSessionSelection(for: row),
            activeTmuxSession: activeTmuxSession,
            activeHerdrSession: activeHerdrSession,
            activeBackendTerminal: activeBackendTerminal,
            activeT3Thread: activeT3Thread,
            activeZellijSession: activeZellijSession
        )
        let disclosurePresentation =
            WorkspaceWorktreeDisclosurePresentation(
                rowIndentLevel: row.indentLevel
            )
        var contentRow = row
        contentRow.indentLevel = disclosurePresentation.contentIndentLevel
        let worktreeRow = AnyView(
            SidebarHoverRow { hover in
                sidebarButton(
                    contentRow,
                    reservedTrailingActionWidth:
                    WorkspaceWorktreeActionPresentation.controlWidth,
                    isWorktreeFlagged: isFlagged
                )
                .overlay(alignment: .trailing) {
                    WorktreeActionsButton(
                        worktree: worktree,
                        hasFlagKey: row.worktreeFlagKey != nil,
                        groups: actionGroups.map { group in
                            group.map { action in
                                NativePopupMenuAction(
                                    action.title,
                                    role: action.isDestructive ? .destructive : nil,
                                    isEnabled: action.isEnabled
                                ) {
                                    performAction(action)
                                }
                            }
                        },
                        isRowHovered: hover.isRowHovered,
                        isActionHovered: hover.isControlHovered,
                        isSelected: isSelected,
                        onHover: hover.setControlHovered
                    )
                }
            }
            .contextMenu {
                ForEach(Array(actionGroups.enumerated()), id: \.offset) { index, group in
                    if index > 0 {
                        Divider()
                    }
                    ForEach(group) { action in
                        Button(action.title, role: action.isDestructive ? .destructive : nil) {
                            performAction(action)
                        }
                        .disabled(!action.isEnabled)
                    }
                }
            }
            .accessibilityActions {
                ForEach(actionGroups.flatMap { $0 }) { action in
                    Button(action.title) { performAction(action) }
                        .disabled(!action.isEnabled)
                }
            }
            .modifier(
                WorkspaceSidebarReorderModifier(
                    item: .worktree(worktreeID),
                    groupItems: groupItems,
                    orderRawValue: worktreeOrderRawValue,
                    draggedItem: $dragState.item,
                    indicator: $reorderIndicator,
                    acceptsDropsOnlyWhileDragging: true,
                    updateOrder: { updatedRawValue in
                        worktreeOrderRawValue = updatedRawValue
                    }
                )
            )
        )
        let content = AnyView(
            HStack(spacing: 0) {
                worktreeChangesDisclosureButton(
                    worktree,
                    isExpanded: isExpanded
                )
                worktreeRow
            }
            .padding(.leading, disclosurePresentation.leadingIndent)
        )
        let rowContent = tmuxPreviewRow(row, content: content)
        guard isExpanded else { return rowContent }
        return AnyView(
            VStack(alignment: .leading, spacing: 4) {
                rowContent
                worktreeChangesPanel(for: worktree)
                    .padding(.leading, 28)
                    .padding(.trailing, 6)
            }
        )
    }

    private func performWorktreeAction(
        _ action: WorktreeMenuAction,
        worktree: WorktreeSummary,
        runningTmuxSession: WorkspaceTmuxSessionSelection?
    ) {
        switch action {
        case let .setFlagged(key?, flagged):
            do {
                try worktreeFlagStore.setFlagged(
                    flagged, for: key, worktreeID: worktree.id, in: currentSnapshot()
                )
            } catch let error as WorktreeFlagUpdateError {
                onWorktreeFlagFailure(worktree, error.localizedDescription)
            } catch {
                onWorktreeFlagFailure(worktree, "The worktree flag couldn't be saved. Try again.")
            }
        case .setFlagged(nil, _):
            break
        case let .setChangesExpanded(expanded):
            worktreeChanges.setExpanded(expanded, worktreeID: worktree.id)
        case let .openPullRequest(url):
            onOpenPullRequest(url)
        case .killSession:
            if let runningTmuxSession {
                onRequestKillTmuxSession(runningTmuxSession)
            }
        case .removeWorktree:
            onRequestRemoveWorktree(worktree)
        }
    }

    private func worktreeChangesDisclosureButton(
        _ worktree: WorktreeSummary,
        isExpanded: Bool
    ) -> some View {
        Button {
            worktreeChanges.setExpanded(
                !isExpanded,
                worktreeID: worktree.id
            )
        } label: {
            hierarchyDisclosureIcon(isExpanded: isExpanded)
        }
        .buttonStyle(.plain)
        .workspaceAccessibility(
            WorkspaceAccessibilityModel.disclosureDescriptor(
                title: "Changes for \(worktree.name)",
                isExpanded: isExpanded
            )
        )
        .help(isExpanded ? "Hide changes" : "Show changes")
        .accessibilityIdentifier(
            "worktree-changes-disclosure-\(worktree.id.uuidString)"
        )
    }

    private func worktreeChangesPanel(
        for worktree: WorktreeSummary
    ) -> AnyView {
        guard let identity = WorktreeChangesIdentity.resolve(
            worktreeID: worktree.id,
            in: snapshot
        ) else {
            var entry = WorktreeChangesEntry()
            entry.errorMessage = "Changed files are unavailable for this worktree."
            return AnyView(WorktreeChangesView(
                entry: entry,
                onRefresh: onRefreshInventory
            ))
        }
        guard let loadWorktreeChanges else {
            var entry = WorktreeChangesEntry()
            entry.errorMessage = "Changed-file loading is unavailable."
            return AnyView(WorktreeChangesView(
                entry: entry,
                onRefresh: nil
            ))
        }
        return AnyView(WorktreeChangesPanel(
            identity: identity,
            worktree: worktree,
            store: worktreeChanges,
            isEligible: isWorktreeChangesPollingEligible,
            currentSnapshot: currentSnapshot,
            load: loadWorktreeChanges,
            sleep: worktreeChangesSleep,
            refreshInventory: onRefreshInventory
        ))
    }

    private func tmuxPreviewRow(
        _ row: WorkspaceSidebarRow,
        content: AnyView,
        reservesChevron: Bool = false
    ) -> AnyView {
        guard sessionPreviewMode != .off else { return content }
        guard let tmuxSession = tmuxSessionSelection(for: row),
              TmuxSessionPreviewRowPresentation.canDisclose(
                  mode: sessionPreviewMode,
                  sessionID: tmuxSession.id,
                  previewableSessionIDs: previewableTmuxSessionIDs
              )
        else {
            return reservesChevron ? previewChevronSpacer(content) : content
        }
        let isExpanded = TmuxSessionPreviewRowPresentation.isExpanded(
            mode: sessionPreviewMode,
            sessionID: tmuxSession.id,
            expansion: tmuxPreviewExpansion
        )
        return AnyView(
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 0) {
                    Button {
                        tmuxPreviewExpansion.setExpanded(
                            !isExpanded,
                            sessionID: tmuxSession.id,
                            defaultExpanded:
                            sessionPreviewMode.expandsEverySession
                        )
                        onTmuxSessionPreviewExpanded(
                            tmuxSession,
                            !isExpanded
                        )
                    } label: {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .bold))
                            .foregroundStyle(.tertiary)
                            .rotationEffect(.degrees(isExpanded ? 90 : 0))
                            .frame(
                                width: 14,
                                height: sidebarPreferences.rowHeight.points
                            )
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(
                        isExpanded
                            ? "Hide session preview for \(tmuxSession.name)"
                            : "Show session preview for \(tmuxSession.name)"
                    )
                    .accessibilityIdentifier(
                        "tmux-preview-disclosure-\(tmuxSession.id)"
                    )

                    content
                }
                if TmuxSessionPreviewRowPresentation.isVisible(
                    mode: sessionPreviewMode,
                    sessionID: tmuxSession.id,
                    previewableSessionIDs: previewableTmuxSessionIDs,
                    expansion: tmuxPreviewExpansion
                ),
                    let preview = tmuxSessionPreviewBuilder?(
                        tmuxSession,
                        {
                            Self.activateTmuxSession(
                                tmuxSession,
                                rowTarget: row.target,
                                selection: $selection,
                                snapshot: snapshot,
                                visibility: visibility,
                                onOpen: onOpenTmuxSession
                            )
                        }
                    ) {
                    preview
                        .modifier(TmuxSessionPreviewMountModifier(
                            session: tmuxSession,
                            onMountChanged: tmuxSessionPreviewMountChanged
                        ))
                        .padding(.leading, 14)
                        .padding(.trailing, 8)
                        .accessibilityIdentifier(
                            "tmux-preview-\(tmuxSession.id)"
                        )
                }
            }
        )
    }

    private func tmuxSessionPreviewMountChanged(
        _ session: WorkspaceTmuxSessionSelection,
        mountID: UUID,
        mounted: Bool
    ) {
        guard let expanded = tmuxPreviewMountState.setMounted(
            mounted,
            sessionID: session.id,
            mountID: mountID
        ) else { return }
        onTmuxSessionPreviewExpanded(session, expanded)
    }

    static func activateTmuxSession(
        _ tmuxSession: WorkspaceTmuxSessionSelection,
        rowTarget: WorkspaceNavigationTarget,
        selection: Binding<WorkspaceSelection>,
        snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility,
        onOpen: (WorkspaceTmuxSessionSelection, WorkspaceSelection) -> Void
    ) {
        var routeSelection = selection.wrappedValue
        routeSelection.select(
            rowTarget,
            in: snapshot,
            visibility: visibility
        )
        selection.wrappedValue = routeSelection
        onOpen(tmuxSession, routeSelection)
    }

    private func reorderableRow<Content: View>(
        _ content: Content,
        item: WorkspaceSidebarDragItem,
        groupItems: [WorkspaceSidebarDragItem],
        orderRawValue: String,
        allowsDragging: Bool = true,
        acceptsDropsOnlyWhileDragging: Bool = true,
        updateOrder: @escaping (String) -> Void
    ) -> some View {
        content.modifier(
            WorkspaceSidebarReorderModifier(
                item: item,
                groupItems: groupItems,
                orderRawValue: orderRawValue,
                draggedItem: $dragState.item,
                indicator: $reorderIndicator,
                allowsDragging: allowsDragging,
                acceptsDropsOnlyWhileDragging: acceptsDropsOnlyWhileDragging,
                updateOrder: updateOrder
            )
        )
    }

    private struct WorkspaceSidebarReorderModifier: ViewModifier {
        let item: WorkspaceSidebarDragItem
        let groupItems: [WorkspaceSidebarDragItem]
        let orderRawValue: String
        @Binding var draggedItem: WorkspaceSidebarDragItem?
        @Binding var indicator: WorkspaceSidebarReorderIndicator?
        var allowsDragging = true
        /// Rows attach their drop target only while an item from their
        /// group is being dragged. SwiftUI merges every drop target's
        /// configuration on each scroll frame, which made the drop targets
        /// the costliest part of a scrolling row. A view that wraps live
        /// state, such as a host section with previews, keeps its target
        /// attached, because switching it rebuilds the wrapped views.
        var acceptsDropsOnlyWhileDragging = false
        let updateOrder: (String) -> Void

        private var acceptsDrops: Bool {
            guard acceptsDropsOnlyWhileDragging else { return true }
            return draggedItem.map(groupItems.contains) == true
        }

        func body(content: Content) -> some View {
            if acceptsDrops {
                dropTarget(content)
            } else {
                draggableContent(content)
            }
        }

        private func dropTarget(_ content: Content) -> some View {
            draggableContent(content)
                .dropDestination(for: String.self) { values, _ in
                    guard let rawValue = values.first,
                          let source = WorkspaceSidebarDragItem(
                              rawValue: rawValue
                          ), groupItems.contains(source)
                    else {
                        clearDragState()
                        return false
                    }
                    var order = WorkspaceSidebarOrder(
                        rawValue: orderRawValue
                    )
                    let moved = order.move(
                        source.orderID,
                        to: item.orderID,
                        within: groupItems.map(\.orderID)
                    )
                    if moved {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            updateOrder(order.rawValue)
                        }
                    }
                    clearDragState()
                    return moved
                } isTargeted: { isTargeted in
                    updateIndicator(isTargeted: isTargeted)
                }
                .overlay {
                    insertionIndicator
                }
        }

        @ViewBuilder
        private func draggableContent(_ content: Content) -> some View {
            if allowsDragging {
                content.onDrag {
                    draggedItem = item
                    return NSItemProvider(object: item.rawValue as NSString)
                }
            } else {
                content
            }
        }

        @ViewBuilder
        private var insertionIndicator: some View {
            if let indicator, indicator.item == item {
                VStack(spacing: 0) {
                    if indicator.placement == .after {
                        Spacer(minLength: 0)
                    }
                    Capsule()
                        .fill(Color.accentColor)
                        .frame(height: 3)
                        .padding(.horizontal, 6)
                    if indicator.placement == .before {
                        Spacer(minLength: 0)
                    }
                }
                .allowsHitTesting(false)
                .accessibilityHidden(true)
                .transition(.opacity)
            }
        }

        private func updateIndicator(isTargeted: Bool) {
            guard isTargeted else {
                if indicator?.item == item {
                    indicator = nil
                }
                return
            }
            guard let draggedItem,
                  let placement = WorkspaceSidebarDropPlacement.resolve(
                      sourceID: draggedItem.orderID,
                      targetID: item.orderID,
                      orderedIDs: groupItems.map(\.orderID)
                  )
            else {
                indicator = nil
                return
            }
            indicator = WorkspaceSidebarReorderIndicator(
                item: item,
                placement: placement
            )
        }

        private func clearDragState() {
            draggedItem = nil
            indicator = nil
        }
    }

    private func projectHierarchyRow(
        _ project: WorkspaceSidebarProject,
        disclosureKey: String,
        folderActions: [NativePopupMenuAction] = [],
        folderExpansion: Binding<Bool>? = nil
    ) -> some View {
        let canCreate = snapshot.canCreateWorktree(in: project.project)
        let canImport = snapshot.canImportPullRequest(in: project.project)
        let canRemove = snapshot.host(
            id: project.project.hostID
        )?.canRegisterProjects == true
        return SidebarHoverRow(dismissDelay: .zero) { hover in
            HStack(spacing: 0) {
                hierarchyDisclosureButton(
                    project.row,
                    disclosureKey: disclosureKey,
                    expansion: folderExpansion
                )

                sidebarButton(project.row)

                if !folderActions.isEmpty {
                    NativePopupMenuButton(groups: [folderActions]) {
                        Image(systemName: "ellipsis")
                            .frame(width: 24, height: 28)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(.secondary)
                    .help("Folder actions")
                    .accessibilityLabel("Folder actions for \(project.project.sidebarTitle)")
                    .accessibilityActions {
                        ForEach(Array(folderActions.enumerated()), id: \.offset) { _, action in
                            Button(action.title) { action.action() }
                        }
                    }
                }

                if project.project.pathIssue != nil {
                    Button {
                        onLocateProject(project.project)
                    } label: {
                        Image(systemName: "folder.badge.questionmark")
                            .foregroundStyle(.orange)
                            .frame(width: 28, height: 30)
                    }
                    .buttonStyle(.plain)
                    .help("Folder unavailable. Locate its new location.")
                    .accessibilityLabel("Locate folder for \(project.project.name)")
                    .accessibilityIdentifier("locate-project-folder")
                    .disabled(!canRemove)
                }

                if let trust = project.project.configTrust, trust.isIgnored {
                    kwtConfigTrustNotice(
                        trust,
                        name: project.project.name,
                        hostID: project.project.hostID,
                        path: project.project.rootPath
                    )
                }

                NativePopupMenuButton(
                    groups: [
                        [
                            NativePopupMenuAction(
                                "New Worktree…",
                                isEnabled: canCreate
                            ) {
                                onNewWorktree(project.project)
                            },
                            NativePopupMenuAction(
                                "Import Pull Request…",
                                isEnabled: canImport
                            ) {
                                onImportPullRequest(project.project)
                            },
                        ],
                    ]
                ) {
                    Image(systemName: "plus")
                        .font(.system(size: 11, weight: .semibold))
                        .frame(width: 24, height: 28)
                        .contentShape(Rectangle())
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(
                            "Project actions for \(project.project.sidebarTitle)"
                        )
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                .help(projectActionHelp(for: project.project))
                .accessibilityHint(
                    canCreate || canImport
                        ? "Create a kwt worktree or import a pull request."
                        : projectActionHelp(for: project.project)
                )
                .accessibilityIdentifier("project-actions")

                if canRemove {
                    ProjectRemovalButton(
                        project: project.project,
                        isRowHovered: hover.isRowHovered,
                        onRemove: onRequestRemoveProject
                    )
                }
            }
        }
    }

    private func hierarchyDisclosureButton(
        _ row: WorkspaceSidebarRow,
        disclosureKey: String,
        expansion: Binding<Bool>? = nil
    ) -> some View {
        let expanded = expansion?.wrappedValue ?? isExpanded(disclosureKey)
        return Button {
            if let expansion {
                expansion.wrappedValue.toggle()
            } else {
                toggle(disclosureKey)
            }
        } label: {
            hierarchyDisclosureIcon(isExpanded: expanded)
        }
        .buttonStyle(.plain)
        .workspaceAccessibility(
            WorkspaceAccessibilityModel.disclosureDescriptor(
                title: row.title,
                isExpanded: expanded
            )
        )
    }

    private func hierarchyDisclosureIcon(isExpanded: Bool) -> some View {
        Image(systemName: "chevron.right")
            .font(.system(size: 9, weight: .bold))
            .rotationEffect(.degrees(isExpanded ? 90 : 0))
            .foregroundStyle(
                colorSchemeContrast == .increased
                    ? Color.primary : Color(nsColor: .tertiaryLabelColor)
            )
            .frame(width: 16, height: sidebarPreferences.rowHeight.points)
            .contentShape(Rectangle())
    }

    private func projectActionHelp(
        for project: ProjectSummary
    ) -> String {
        if snapshot.canCreateWorktree(in: project)
            || snapshot.canImportPullRequest(in: project) {
            return "Project actions for \(project.sidebarTitle)"
        }
        let host = snapshot.host(id: project.hostID)
        return host?.createWorktreeUnavailableReason
            ?? host?.importPullRequestUnavailableReason
            ?? "This project cannot create worktrees."
    }

    private func inventoryWarningButton(
        _ warning: String,
        host: HostSummary?,
        accessibilityLabel: String
    ) -> some View {
        Button {
            resolveInventoryWarning(warning, host: host)
        } label: {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.orange)
                .frame(width: 28, height: 30)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(
            host?.kind == .remote
                ? "Resolve connection issue"
                : "Show inventory issue details"
        )
        .accessibilityLabel(accessibilityLabel)
        .accessibilityValue(
            host?.kind == .remote
                ? "Connection needs attention." : warning
        )
        .accessibilityIdentifier("host-inventory-warning")
    }

    private var inventoryWarningIsPresented: Binding<Bool> {
        Binding(
            get: { presentedInventoryWarning != nil },
            set: { isPresented in
                if !isPresented {
                    presentedInventoryWarning = nil
                }
            }
        )
    }

    private func resolveInventoryWarning(
        _ message: String,
        host: HostSummary?
    ) {
        switch InventoryWarningDestination(message: message, host: host) {
        case let .connectionRecovery(hostID, inventoryWarning):
            onReviewSSHHostKey(hostID, inventoryWarning)
        case let .details(warning):
            presentedInventoryWarning = warning
        }
    }

    // MARK: - Row content

    private func isExpanded(_ key: String) -> Bool {
        disclosureState.isExpanded(key)
    }

    private func toggle(_ key: String) {
        disclosureState.toggle(key)
    }

    nonisolated static func legacyRexOrderRemap(in snapshot: WorkspaceSnapshot)
        -> [String: String] {
        var legacyRexMap: [String: String] = [:]
        for host in snapshot.hosts {
            for terminal in host.backendTerminals where terminal.kind == .rex {
                let targetID = WorkspaceSidebarModel.backendTerminalOrderID(
                    hostID: host.id,
                    kind: .rex,
                    address: terminal.address
                )
                for windowID in terminal.rexWindowIDs {
                    let oldID = WorkspaceSidebarModel.backendTerminalOrderID(
                        hostID: host.id,
                        kind: .rex,
                        address: windowID
                    )
                    legacyRexMap[oldID] = targetID
                }
            }
        }
        return legacyRexMap
    }

    @discardableResult
    private func remapLegacyRexSidebarOrder() -> WorkspaceSidebarOrder {
        var sessionOrder = WorkspaceSidebarOrder(rawValue: sessionOrderRawValue)
        let legacyRexMap = Self.legacyRexOrderRemap(in: snapshot)
        if !legacyRexMap.isEmpty, sessionOrder.remap(legacyRexMap) {
            sessionOrderRawValue = sessionOrder.rawValue
        }
        return sessionOrder
    }

    private func pruneSidebarOrders() {
        var sessionOrder = remapLegacyRexSidebarOrder()
        // Missing inventory is not proof of deletion. Preserve order while
        // any host is unreachable or reporting an inventory failure, and
        // prune only from a complete authoritative fleet snapshot.
        guard WorkspaceSidebarPruningPolicy.shouldPrune(
            refreshComplete: inventoryRefreshComplete,
            inventoryWarning: inventoryWarning,
            inventoryWarningsByHost: inventoryWarningsByHost
        )
        else { return }
        worktreeChanges.prune(in: snapshot)
        var worktreeOrder = WorkspaceSidebarOrder(
            rawValue: worktreeOrderRawValue
        )
        let worktreeIDs = Set(
            snapshot.worktrees
                .filter { !$0.isStale }
                .map { $0.id.uuidString }
        )
        if worktreeOrder.prune(keeping: worktreeIDs) {
            worktreeOrderRawValue = worktreeOrder.rawValue
        }

        let sessionIDs = Set(snapshot.hosts.flatMap { host -> [String] in
            var ids: [String] = host.tmuxSessions.map {
                WorkspaceSidebarModel.tmuxSessionOrderID(
                    hostID: host.id,
                    name: $0.name,
                    socketName: $0.socketName
                )
            }
            ids += host.herdrSessions.map {
                WorkspaceSidebarModel.herdrSessionOrderID(hostID: host.id, name: $0.name)
            }
            ids += host.backendTerminals.map {
                WorkspaceSidebarModel.backendTerminalOrderID(
                    hostID: host.id,
                    kind: $0.kind,
                    address: $0.address
                )
            }
            ids += host.t3Threads.map {
                WorkspaceSidebarModel.t3ThreadOrderID(
                    hostID: host.id,
                    environmentID: $0.environmentID,
                    threadID: $0.threadID
                )
            }
            ids += host.zellijSessions.map {
                WorkspaceSidebarModel.zellijSessionOrderID(hostID: host.id, name: $0.name)
            }
            return ids
        })
        if sessionOrder.prune(keeping: sessionIDs) {
            sessionOrderRawValue = sessionOrder.rawValue
        }
    }

    /// Project and directory workspace rows: name plus dimmed path.
    private func legacyRowContent(
        title: String,
        subtitle: String?,
        sessionIsRunning: Bool
    ) -> some View {
        HStack(spacing: 6) {
            Text(title)
                .font(.system(size: 13))
                .lineLimit(1)
                .layoutPriority(1)
            if let subtitle, !subtitle.isEmpty {
                Text(subtitle)
                    .font(.system(size: 11))
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                    .truncationMode(.head)
            }
            Spacer(minLength: 0)
            if sessionIsRunning {
                Image(systemName: "play.circle.fill")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var tmuxSessionActivityIndicator: some View {
        Image(
            systemName: differentiateWithoutColor
                ? "waveform" : "circle.fill"
        )
        .font(.system(size: 8, weight: .semibold))
        .foregroundStyle(Color.accentColor)
        .help("Recent tmux output")
        .accessibilityLabel("Recent tmux output")
    }
}

enum InventoryWarningDestination: Equatable {
    case connectionRecovery(UUID, String)
    case details(PresentedInventoryWarning)

    init(message: String, host: HostSummary?) {
        if let host, host.kind == .remote {
            self = .connectionRecovery(host.id, message)
        } else {
            self = .details(PresentedInventoryWarning(
                message: message,
                isHostScoped: host != nil
            ))
        }
    }
}

struct PresentedInventoryWarning: Equatable {
    let message: String
    let isHostScoped: Bool
}
