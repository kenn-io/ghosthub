import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubWorkspace
import SwiftUI

public typealias SSHAuthenticationHandoff = @MainActor () -> Void

/// Snapshot data and display flags consumed by RootView.
public struct WorkspaceDisplayState {
    public let snapshot: WorkspaceSnapshot
    public let sidebarSectionCache: WorkspaceSidebarSectionCache?
    public let sidebarSnapshotRevision: UInt64
    public let isWorkspaceInventoryLoading: Bool
    public let isWorkspaceInventoryRefreshComplete: Bool
    public let workspaceInventoryError: String?
    public let workspaceInventoryWarning: String?
    public let workspaceInventoryWarningsByHost: [UUID: String]
    public let isWorkspaceRestorationPending: Bool
    public let suppressesAutomaticWorktreeSessionOpen: Bool
    public let activeTmuxSession: WorkspaceTmuxSessionSelection?
    public let activeTmuxSessionIsConnected: Bool
    public let connectedTmuxSessionIDs: Set<String>
    public let activeTmuxSessionCanApplyTheme: Bool
    public let availableApplicationShortcuts:
        Set<ApplicationShortcutAction>
    public let activeHerdrSession: WorkspaceHerdrSessionSelection?
    public let activeZellijSession: WorkspaceZellijSessionSelection?
    public let activeBackendTerminal: WorkspaceBackendTerminalSelection?
    public let activeT3Thread: WorkspaceT3ThreadSelection?
    public let isT3FinderAvailable: Bool
    public let t3FinderCatalogs: [T3ThreadFinderModel.HostCatalog]
    public let watchedT3Threads: [WatchedT3Thread]
    public let unwatchedT3AttentionCount: Int
    public let pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection>
    public let sessionConnectionRecoveryRequest:
        SessionConnectionRecoveryRequest?
    public let workingTmuxSessionIDs: Set<String>
    /// Agent attention keyed by `AgentAttentionStore.endpointKey`.
    public let agentAttentionByEndpoint: [String: AgentAttention]
    public let tmuxWindowCountsBySessionID: [String: Int]
    public let previewableTmuxSessionIDs: Set<String>
    public let sessionPreviewMode: SessionPreviewMode

    public init(
        snapshot: WorkspaceSnapshot,
        sidebarSectionCache: WorkspaceSidebarSectionCache? = nil,
        sidebarSnapshotRevision: UInt64 = 0,
        isWorkspaceInventoryLoading: Bool = false,
        isWorkspaceInventoryRefreshComplete: Bool = false,
        workspaceInventoryError: String? = nil,
        workspaceInventoryWarning: String? = nil,
        workspaceInventoryWarningsByHost: [UUID: String] = [:],
        isWorkspaceRestorationPending: Bool = false,
        suppressesAutomaticWorktreeSessionOpen: Bool = false,
        activeTmuxSession: WorkspaceTmuxSessionSelection? = nil,
        activeTmuxSessionIsConnected: Bool = false,
        connectedTmuxSessionIDs: Set<String> = [],
        activeTmuxSessionCanApplyTheme: Bool = false,
        availableApplicationShortcuts:
        Set<ApplicationShortcutAction> = [],
        activeHerdrSession: WorkspaceHerdrSessionSelection? = nil,
        activeZellijSession: WorkspaceZellijSessionSelection? = nil,
        activeBackendTerminal: WorkspaceBackendTerminalSelection? = nil,
        activeT3Thread: WorkspaceT3ThreadSelection? = nil,
        isT3FinderAvailable: Bool = false,
        t3FinderCatalogs: [T3ThreadFinderModel.HostCatalog] = [],
        watchedT3Threads: [WatchedT3Thread] = [],
        unwatchedT3AttentionCount: Int = 0,
        pendingHerdrSessions: Set<WorkspaceHerdrSessionSelection> = [],
        sessionConnectionRecoveryRequest:
        SessionConnectionRecoveryRequest? = nil,
        workingTmuxSessionIDs: Set<String> = [],
        agentAttentionByEndpoint: [String: AgentAttention] = [:],
        tmuxWindowCountsBySessionID: [String: Int] = [:],
        previewableTmuxSessionIDs: Set<String> = [],
        sessionPreviewMode: SessionPreviewMode = .off
    ) {
        self.snapshot = snapshot
        self.sidebarSectionCache = sidebarSectionCache
        self.sidebarSnapshotRevision = sidebarSnapshotRevision
        self.isWorkspaceInventoryLoading = isWorkspaceInventoryLoading
        self.isWorkspaceInventoryRefreshComplete =
            isWorkspaceInventoryRefreshComplete
        self.workspaceInventoryError = workspaceInventoryError
        self.workspaceInventoryWarning = workspaceInventoryWarning
        self.workspaceInventoryWarningsByHost =
            workspaceInventoryWarningsByHost
        self.isWorkspaceRestorationPending =
            isWorkspaceRestorationPending
        self.suppressesAutomaticWorktreeSessionOpen =
            suppressesAutomaticWorktreeSessionOpen
        self.activeTmuxSession = activeTmuxSession
        self.activeTmuxSessionIsConnected =
            activeTmuxSessionIsConnected
        self.connectedTmuxSessionIDs = connectedTmuxSessionIDs
        self.activeTmuxSessionCanApplyTheme =
            activeTmuxSessionCanApplyTheme
        self.availableApplicationShortcuts =
            availableApplicationShortcuts
        self.activeHerdrSession = activeHerdrSession
        self.activeZellijSession = activeZellijSession
        self.activeBackendTerminal = activeBackendTerminal
        self.activeT3Thread = activeT3Thread
        self.isT3FinderAvailable = isT3FinderAvailable
        self.t3FinderCatalogs = t3FinderCatalogs
        self.watchedT3Threads = watchedT3Threads
        self.unwatchedT3AttentionCount = unwatchedT3AttentionCount
        self.pendingHerdrSessions = pendingHerdrSessions
        self.sessionConnectionRecoveryRequest =
            sessionConnectionRecoveryRequest
        self.workingTmuxSessionIDs = workingTmuxSessionIDs
        self.agentAttentionByEndpoint = agentAttentionByEndpoint
        self.tmuxWindowCountsBySessionID = tmuxWindowCountsBySessionID
        self.previewableTmuxSessionIDs = previewableTmuxSessionIDs
        self.sessionPreviewMode = sessionPreviewMode
    }
}

public struct NativeSessionContentActions {
    public let reconnectNow: () -> Void
    public let reviewConnection: () -> Void

    public init(
        reconnectNow: @escaping () -> Void,
        reviewConnection: @escaping () -> Void
    ) {
        self.reconnectNow = reconnectNow
        self.reviewConnection = reviewConnection
    }
}

/// View factory closures and providers consumed by RootView.
public struct ContentBuilders {
    public let tmuxSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)?
    public let herdrSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)?
    public let zellijSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)?
    public let backendTerminalContentBuilder:
        ((HostSummary, WorkspaceBackendTerminalSelection, Bool, NativeSessionContentActions)
            -> AnyView?)?
    public let t3ThreadContentBuilder:
        ((HostSummary, WorkspaceT3ThreadSelection) -> AnyView?)?
    public let settingsSheetBuilder: ((SettingsStore) -> AnyView)?
    public let logViewerBuilder: (() -> AnyView?)?
    public let sshAuthenticationBuilder: ((UUID) -> AnyView?)?
    public let tmuxSessionPreviewBuilder:
        ((WorkspaceTmuxSessionSelection, @escaping () -> Void) -> AnyView?)?
    public let tmuxSessionPreviewParkingBuilder: (() -> AnyView?)?

    public init(
        tmuxSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)? = nil,
        herdrSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)? = nil,
        zellijSessionContentBuilder:
        ((HostSummary, String, Bool, NativeSessionContentActions) -> AnyView?)? = nil,
        backendTerminalContentBuilder:
        ((HostSummary, WorkspaceBackendTerminalSelection, Bool, NativeSessionContentActions)
            -> AnyView?)? = nil,
        t3ThreadContentBuilder:
        ((HostSummary, WorkspaceT3ThreadSelection) -> AnyView?)? = nil,
        settingsSheetBuilder: ((SettingsStore) -> AnyView)? = nil,
        logViewerBuilder: (() -> AnyView?)? = nil,
        sshAuthenticationBuilder: ((UUID) -> AnyView?)? = nil,
        tmuxSessionPreviewBuilder:
        ((WorkspaceTmuxSessionSelection, @escaping () -> Void) -> AnyView?)? = nil,
        tmuxSessionPreviewParkingBuilder: (() -> AnyView?)? = nil
    ) {
        self.tmuxSessionContentBuilder = tmuxSessionContentBuilder
        self.herdrSessionContentBuilder = herdrSessionContentBuilder
        self.zellijSessionContentBuilder = zellijSessionContentBuilder
        self.backendTerminalContentBuilder = backendTerminalContentBuilder
        self.t3ThreadContentBuilder = t3ThreadContentBuilder
        self.settingsSheetBuilder = settingsSheetBuilder
        self.logViewerBuilder = logViewerBuilder
        self.sshAuthenticationBuilder = sshAuthenticationBuilder
        self.tmuxSessionPreviewBuilder = tmuxSessionPreviewBuilder
        self.tmuxSessionPreviewParkingBuilder =
            tmuxSessionPreviewParkingBuilder
    }
}

/// Action callbacks consumed by RootView.
public struct TmuxSessionKillRequest: Equatable, Sendable {
    public let session: WorkspaceTmuxSessionSelection
    public let confirmedHost: HostSummary
    public let serverPID: String
    public let sessionID: String
    public let sessionCreatedAt: String
    public let routeIdentity: String?

    public init(
        session: WorkspaceTmuxSessionSelection,
        confirmedHost: HostSummary,
        serverPID: String,
        sessionID: String,
        sessionCreatedAt: String,
        routeIdentity: String? = nil
    ) {
        self.session = session
        self.confirmedHost = confirmedHost
        self.serverPID = serverPID
        self.sessionID = sessionID
        self.sessionCreatedAt = sessionCreatedAt
        self.routeIdentity = routeIdentity
    }
}

/// The session a rename sheet opened for. The rename runs only while the
/// session still has this identity, so a session that takes the name while
/// the sheet is open is never renamed.
public struct TmuxSessionRenameRequest: Equatable, Identifiable, Sendable {
    public let session: WorkspaceTmuxSessionSelection
    public let confirmedHost: HostSummary
    public let serverPID: String
    public let sessionID: String
    public let sessionCreatedAt: String

    public var id: String {
        session.id
    }

    public init(
        session: WorkspaceTmuxSessionSelection,
        confirmedHost: HostSummary,
        serverPID: String,
        sessionID: String,
        sessionCreatedAt: String
    ) {
        self.session = session
        self.confirmedHost = confirmedHost
        self.serverPID = serverPID
        self.sessionID = sessionID
        self.sessionCreatedAt = sessionCreatedAt
    }
}

public struct WorktreeRemovalRequest: Equatable, Sendable {
    public let worktree: WorktreeSummary
    public let project: ProjectSummary
    public let confirmedHost: HostSummary
    public let routeIdentity: String?
    public let sessionKillRequest: TmuxSessionKillRequest?
    public let changes: WorktreeChangeSummary
    public let changeInspectionComplete: Bool

    public var forceRemoval: Bool {
        changes.hasUncommittedChanges || !changeInspectionComplete
    }

    public init(
        worktree: WorktreeSummary,
        project: ProjectSummary,
        confirmedHost: HostSummary,
        routeIdentity: String? = nil,
        sessionKillRequest: TmuxSessionKillRequest? = nil,
        changes: WorktreeChangeSummary = .clean,
        changeInspectionComplete: Bool = true
    ) {
        self.worktree = worktree
        self.project = project
        self.confirmedHost = confirmedHost
        self.routeIdentity = routeIdentity
        self.sessionKillRequest = sessionKillRequest
        self.changes = changes
        self.changeInspectionComplete = changeInspectionComplete
    }

    var worktreeRemovalActionTitle: String {
        forceRemoval ? "Force Remove Worktree" : "Remove Worktree"
    }

    var worktreeRemovalMessage: String {
        let sessionMessage = sessionKillRequest == nil
            ? ""
            : " Its live tmux session will be terminated first,"
            + " including every window, pane, and process."
        let changesMessage: String
        if !changeInspectionComplete {
            changesMessage = " Kwt could not enumerate every changed file."
                + " Force removal may permanently discard staged, unstaged,"
                + " and untracked changes in this worktree."
        } else if forceRemoval {
            changesMessage = " This worktree has uncommitted changes."
                + " Force removal permanently discards every staged,"
                + " unstaged, and untracked change in it."
        } else {
            changesMessage = ""
        }
        return "This removes the worktree at \(worktree.path)."
            + sessionMessage
            + changesMessage
            + " The Git branch will be kept."
    }
}

public struct DirectoryRemovalRequest: Equatable, Sendable {
    public let directory: DirectoryWorkspaceSummary
    public let confirmedHost: HostSummary
    public let routeIdentity: String?

    public init(
        directory: DirectoryWorkspaceSummary,
        confirmedHost: HostSummary,
        routeIdentity: String?
    ) {
        self.directory = directory
        self.confirmedHost = confirmedHost
        self.routeIdentity = routeIdentity
    }
}

public struct ProjectRemovalRequest: Equatable, Sendable {
    public let project: ProjectSummary
    public let confirmedHost: HostSummary
    public let routeIdentity: String?

    public init(
        project: ProjectSummary,
        confirmedHost: HostSummary,
        routeIdentity: String? = nil
    ) {
        self.project = project
        self.confirmedHost = confirmedHost
        self.routeIdentity = routeIdentity
    }
}

public enum WorktreeRemovalResult: Equatable, Sendable {
    case removed
    case confirmationRequired(WorktreeRemovalRequest)
}

public enum SSHConnectionRecoveryResult: Equatable, Sendable {
    case hostKey(SSHHostKeyConfirmation)
    case authenticationRequired
    case inventoryIssue(String)
    case connectionIssue(String)
}

public enum SSHAuthenticationReadiness: Equatable, Sendable {
    case pending
    case reviewRequired
    case connected
}

public enum SSHHostKeyReviewRequirement: Equatable, Sendable {
    case none
    case confirmation(SSHHostKeyConfirmation)
    case authenticationRequired
}

public struct SessionConnectionRecoveryRequest:
    Identifiable, Equatable, Sendable {
    public let id: UUID
    public let hostID: UUID
    public let message: String

    public init(id: UUID = UUID(), hostID: UUID, message: String) {
        self.id = id
        self.hostID = hostID
        self.message = message
    }
}

struct SessionConnectionRecoveryRequestRouter {
    private(set) var reviewedRequestIDs: Set<UUID> = []
    private(set) var currentReviewRequest: SessionConnectionRecoveryRequest?

    mutating func take(
        _ request: SessionConnectionRecoveryRequest?,
        whileReviewIsPresented: Bool
    ) -> SessionConnectionRecoveryRequest? {
        guard let request, !reviewedRequestIDs.contains(request.id) else {
            return nil
        }
        guard !whileReviewIsPresented else { return nil }
        reviewedRequestIDs.insert(request.id)
        currentReviewRequest = request
        return request
    }

    mutating func recoveryRequestID(
        for hostID: UUID,
        activeRequest: SessionConnectionRecoveryRequest?
    ) -> UUID? {
        guard let activeRequest,
              reviewedRequestIDs.contains(activeRequest.id),
              activeRequest.hostID == hostID
        else { return nil }
        currentReviewRequest = activeRequest
        return activeRequest.id
    }

    mutating func reviewDidDismiss() {
        currentReviewRequest = nil
    }

    func recoveryRequestToResume(
        reviewedHostID: UUID?,
        reviewRequestID: UUID?
    ) -> SessionConnectionRecoveryRequest? {
        guard let reviewedHostID,
              let reviewRequestID,
              let currentReviewRequest,
              currentReviewRequest.hostID == reviewedHostID,
              currentReviewRequest.id == reviewRequestID
        else { return nil }
        return currentReviewRequest
    }
}

public struct WorkspaceTmuxSessionCreationRequest: Equatable, Sendable {
    public let selection: WorkspaceTmuxSessionSelection
    public let initialCommand: String?

    public init(
        selection: WorkspaceTmuxSessionSelection,
        initialCommand: String? = nil
    ) {
        self.selection = selection
        self.initialCommand = initialCommand
    }
}

public struct RexSessionRenameRequest: Equatable, Identifiable, Sendable {
    public let session: WorkspaceBackendTerminalSelection
    public let currentLabel: String

    public var id: String { session.id }

    public init(
        session: WorkspaceBackendTerminalSelection,
        currentLabel: String
    ) {
        self.session = session
        self.currentLabel = currentLabel
    }
}

public struct RexSessionKillRequest: Equatable, Sendable {
    public let authorityID: UUID
    public let session: WorkspaceBackendTerminalSelection
    public let displayTitle: String
    public let confirmedHost: HostSummary

    public init(
        authorityID: UUID,
        session: WorkspaceBackendTerminalSelection,
        displayTitle: String,
        confirmedHost: HostSummary
    ) {
        self.authorityID = authorityID
        self.session = session
        self.displayTitle = displayTitle
        self.confirmedHost = confirmedHost
    }
}

public struct ZellijSessionKillRequest: Equatable, Sendable {
    public let authorityID: UUID
    public let session: WorkspaceZellijSessionSelection
    public let confirmedHost: HostSummary

    public init(
        authorityID: UUID,
        session: WorkspaceZellijSessionSelection,
        confirmedHost: HostSummary
    ) {
        self.authorityID = authorityID
        self.session = session
        self.confirmedHost = confirmedHost
    }
}

public enum HerdrSessionDestructiveAction: Equatable, Sendable {
    case stop
    case delete
}

public struct HerdrSessionLifecycleRequest: Equatable, Sendable {
    public let authorityID: UUID
    public let session: WorkspaceHerdrSessionSelection
    public let confirmedHost: HostSummary
    public let isDefault: Bool
    public let confirmedSessionDirectory: String
    public let confirmedSocketPath: String
    public let action: HerdrSessionDestructiveAction

    public init(
        authorityID: UUID,
        session: WorkspaceHerdrSessionSelection,
        confirmedHost: HostSummary,
        isDefault: Bool,
        confirmedSessionDirectory: String,
        confirmedSocketPath: String,
        action: HerdrSessionDestructiveAction
    ) {
        self.authorityID = authorityID
        self.session = session
        self.confirmedHost = confirmedHost
        self.isDefault = isDefault
        self.confirmedSessionDirectory = confirmedSessionDirectory
        self.confirmedSocketPath = confirmedSocketPath
        self.action = action
    }
}

public struct InteractionHandlers {
    public let closeWindow: (() -> Void)?
    public let dismissLogViewer: (() -> Void)?
    public let reloadTerminalConfig: (() -> Void)?
    public let performApplicationShortcut:
        ((ApplicationShortcutAction) -> Void)?
    public let selectWorkspace: ((WorkspaceSelection) -> Void)?
    public let openTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)?
    public let hideTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)?
    public let openHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)?
    public let createHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)?
    public let restartHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)?
    public let closeTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)?
    public let closeHerdrSession: ((WorkspaceHerdrSessionSelection) -> Void)?
    public let openZellijSession: ((WorkspaceZellijSessionSelection) -> Void)?
    public let createZellijSession:
        ((WorkspaceZellijSessionSelection) async throws -> Void)?
    public let closeZellijSession: ((WorkspaceZellijSessionSelection) -> Void)?
    public let cancelPendingZellijPresentation: (() -> Void)?
    public let openBackendTerminal: ((WorkspaceBackendTerminalSelection) async throws -> Void)?
    public let closeBackendTerminal: ((WorkspaceBackendTerminalSelection) -> Void)?
    public let openT3Thread: ((WorkspaceT3ThreadSelection) -> Void)?
    public let openT3ThreadWithSummary:
        ((WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void)?
    public let openT3ThreadInNewWindow:
        ((WorkspaceT3ThreadSelection, T3ThreadSummary?) -> Void)?
    public let removeWatchedT3Thread: ((WorkspaceT3ThreadSelection) -> Void)?
    public let settleT3Thread: ((WorkspaceT3ThreadSelection) async throws -> Void)?
    public let createT3Thread:
        ((UUID, String?, String?, String?) async throws -> WorkspaceT3ThreadSelection)?
    public let searchT3ThreadsOnServers: T3ThreadFinderPopover.ServerSearchHandler?
    public let closeT3Thread: ((WorkspaceT3ThreadSelection) -> Void)?
    /// Opens a shell in a new Rex session on the host, optionally named,
    /// and returns its session selection for the sidebar to open.
    public let createRexSession:
        ((UUID, String?) async throws -> WorkspaceBackendTerminalSelection)?
    /// Opens a shell in a new window of the shown Rex session.
    public let createRexWindow: (() async throws -> WorkspaceBackendTerminalSelection)?
    public let renameRexSession:
        ((RexSessionRenameRequest, String) async throws -> Void)?
    public let prepareRexSessionKill:
        ((WorkspaceBackendTerminalSelection) async throws
            -> RexSessionKillRequest)?
    public let killRexSession:
        ((RexSessionKillRequest) async throws -> Void)?
    public let cancelRexSessionKill:
        ((RexSessionKillRequest) -> Void)?
    /// Cancels every session open that is still checking its target.
    public let cancelPendingSessionOpens: (() -> Void)?
    public let prepareZellijSessionKill:
        ((WorkspaceZellijSessionSelection) async throws
            -> ZellijSessionKillRequest)?
    public let killZellijSession:
        ((ZellijSessionKillRequest) async throws -> Void)?
    public let cancelZellijSessionKill:
        ((ZellijSessionKillRequest) -> Void)?
    public let prepareHerdrSessionLifecycle:
        ((WorkspaceHerdrSessionSelection, HerdrSessionDestructiveAction)
            async throws -> HerdrSessionLifecycleRequest)?
    public let performHerdrSessionLifecycle:
        ((HerdrSessionLifecycleRequest) async throws -> Void)?
    public let cancelHerdrSessionLifecycle:
        ((HerdrSessionLifecycleRequest) -> Void)?
    public let prepareTmuxSessionKill:
        ((WorkspaceTmuxSessionSelection) async throws
            -> TmuxSessionKillRequest)?
    public let killTmuxSession:
        ((TmuxSessionKillRequest) async throws -> Void)?
    public let renameTmuxSession:
        ((TmuxSessionRenameRequest, String) async throws -> Void)?
    public let applyTmuxSessionTheme:
        ((WorkspaceTmuxSessionSelection) async throws -> Void)?
    public let createTmuxSession:
        ((WorkspaceTmuxSessionCreationRequest) -> Void)?
    public let currentWorkspaceSnapshot: (() -> WorkspaceSnapshot)?
    public let loadWorktreeChanges: WorktreeChangesLoader?
    public let refreshWorkspaceInventory: (() -> Void)?
    /// Restores the given kwt saved-session entries on a host. True asks
    /// kwt to continue agents a restart cut short, whatever the setting.
    public let restoreSavedTmuxSessions:
        ((UUID, [String], Bool) async throws -> TmuxRestoreReport)?
    /// Deletes one kwt saved-session entry without restoring it.
    public let dismissSavedTmuxSession: ((UUID, String) async throws -> Void)?
    /// Changes with every navigation the scene handles itself.
    public let userNavigationRevision: (() -> UInt64)?
    public let reconnectActiveTmuxSessionNow: (() -> Void)?
    public let reconnectActiveHerdrSessionNow: (() -> Void)?
    public let reconnectActiveZellijSessionNow: (() -> Void)?
    public let reconnectActiveBackendTerminalNow: (() -> Void)?
    public let resumeSessionReconnectAfterSSHRecovery:
        ((SessionConnectionRecoveryRequest) -> Void)?
    public let reviewSSHHostKey:
        ((UUID, String) async -> SSHConnectionRecoveryResult)?
    public let trustSSHHostKey:
        ((UUID, SSHHostKeyConfirmation) async -> Result<
            SSHHostKeyConfirmation?, HostProbeError
        >)?
    public let isSSHAuthenticationReady:
        ((UUID) async -> SSHAuthenticationReadiness)?
    public let cancelSSHAuthentication: ((UUID) -> Void)?
    public let completeSSHAuthentication:
        ((UUID, SSHAuthenticationHandoff) async -> Void)?
    public let registerProject:
        ((HostSummary, String, String?) async -> Result<String, HostProbeError>)?
    public let registerDirectory:
        ((HostSummary, String, String?) async -> Result<String, HostProbeError>)?
    public let unregisterDirectory:
        ((DirectoryRemovalRequest) async -> Result<String, HostProbeError>)?
    public let prepareDirectoryRemoval:
        ((HostSummary, DirectoryWorkspaceSummary) async -> Result<
            DirectoryRemovalRequest,
            HostProbeError
        >)?
    public let browseDirectory:
        ((HostSummary, String) async -> Result<DirectoryListing, HostProbeError>)?
    public let recoverProject:
        ((HostSummary, ProjectSummary, String) async -> Result<String, HostProbeError>)?
    /// The kwt command that trusts the `.kwt.toml` at a path on a host.
    public let kwtConfigTrustCommand: ((UUID, String) -> String?)?
    public let prepareProjectRemoval:
        ((ProjectSummary, HostSummary) async throws
            -> ProjectRemovalRequest)?
    public let unregisterProject:
        ((ProjectRemovalRequest) async -> Result<String, HostProbeError>)?
    public let openProjectWorktreesAsTabs:
        ((ProjectSummary, [WorktreeSummary]) -> Void)?
    public let canOpenProjectWorktreesAsTabs:
        ((ProjectSummary, [WorktreeSummary]) -> Bool)?
    public let createWorktree:
        ((WorktreeCreateRequest) async throws -> Void)?
    public let listBranches:
        ((UUID) async throws -> [WorktreeBranchCandidate])?
    public let listPullRequests:
        ((UUID) async throws -> [PullRequestCandidate])?
    public let importPullRequest:
        ((PullRequestImportRequest) async throws -> Void)?
    public let prepareWorktreeRemoval:
        ((UUID) async throws -> WorktreeRemovalRequest)?
    public let removeWorktree:
        ((WorktreeRemovalRequest) async throws -> WorktreeRemovalResult)?
    public let setTmuxSessionPreviewExpanded:
        ((WorkspaceTmuxSessionSelection, Bool) -> Void)?
    public let setTmuxSessionPreviewSidebarVisible: ((Bool) -> Void)?

    public init(
        closeWindow: (() -> Void)? = nil,
        dismissLogViewer: (() -> Void)? = nil,
        reloadTerminalConfig: (() -> Void)? = nil,
        performApplicationShortcut:
        ((ApplicationShortcutAction) -> Void)? = nil,
        selectWorkspace: ((WorkspaceSelection) -> Void)? = nil,
        openTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)? = nil,
        hideTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)? = nil,
        openHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)? = nil,
        createHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)? = nil,
        restartHerdrSession:
        ((WorkspaceHerdrSessionSelection) async throws -> Void)? = nil,
        closeTmuxSession: ((WorkspaceTmuxSessionSelection) -> Void)? = nil,
        closeHerdrSession: ((WorkspaceHerdrSessionSelection) -> Void)? = nil,
        openZellijSession:
        ((WorkspaceZellijSessionSelection) -> Void)? = nil,
        createZellijSession:
        ((WorkspaceZellijSessionSelection) async throws -> Void)? = nil,
        closeZellijSession:
        ((WorkspaceZellijSessionSelection) -> Void)? = nil,
        cancelPendingZellijPresentation: (() -> Void)? = nil,
        openBackendTerminal: ((WorkspaceBackendTerminalSelection) async throws -> Void)? = nil,
        closeBackendTerminal: ((WorkspaceBackendTerminalSelection) -> Void)? = nil,
        openT3Thread: ((WorkspaceT3ThreadSelection) -> Void)? = nil,
        openT3ThreadWithSummary:
        ((WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void)? = nil,
        openT3ThreadInNewWindow:
        ((WorkspaceT3ThreadSelection, T3ThreadSummary?) -> Void)? = nil,
        removeWatchedT3Thread: ((WorkspaceT3ThreadSelection) -> Void)? = nil,
        settleT3Thread: ((WorkspaceT3ThreadSelection) async throws -> Void)? = nil,
        createT3Thread:
        ((UUID, String?, String?, String?) async throws -> WorkspaceT3ThreadSelection)? = nil,
        searchT3ThreadsOnServers: T3ThreadFinderPopover.ServerSearchHandler? = nil,
        closeT3Thread: ((WorkspaceT3ThreadSelection) -> Void)? = nil,
        createRexSession:
        ((UUID, String?) async throws -> WorkspaceBackendTerminalSelection)? = nil,
        createRexWindow: (() async throws -> WorkspaceBackendTerminalSelection)? = nil,
        renameRexSession:
        ((RexSessionRenameRequest, String) async throws -> Void)? = nil,
        prepareRexSessionKill:
        ((WorkspaceBackendTerminalSelection) async throws
            -> RexSessionKillRequest)? = nil,
        killRexSession:
        ((RexSessionKillRequest) async throws -> Void)? = nil,
        cancelRexSessionKill:
        ((RexSessionKillRequest) -> Void)? = nil,
        cancelPendingSessionOpens: (() -> Void)? = nil,
        prepareZellijSessionKill:
        ((WorkspaceZellijSessionSelection) async throws
            -> ZellijSessionKillRequest)? = nil,
        killZellijSession:
        ((ZellijSessionKillRequest) async throws -> Void)? = nil,
        cancelZellijSessionKill:
        ((ZellijSessionKillRequest) -> Void)? = nil,
        prepareHerdrSessionLifecycle:
        ((WorkspaceHerdrSessionSelection, HerdrSessionDestructiveAction)
            async throws -> HerdrSessionLifecycleRequest)? = nil,
        performHerdrSessionLifecycle:
        ((HerdrSessionLifecycleRequest) async throws -> Void)? = nil,
        cancelHerdrSessionLifecycle:
        ((HerdrSessionLifecycleRequest) -> Void)? = nil,
        prepareTmuxSessionKill:
        ((WorkspaceTmuxSessionSelection) async throws
            -> TmuxSessionKillRequest)? = nil,
        killTmuxSession:
        ((TmuxSessionKillRequest) async throws -> Void)? = nil,
        renameTmuxSession:
        ((TmuxSessionRenameRequest, String) async throws -> Void)? = nil,
        applyTmuxSessionTheme:
        ((WorkspaceTmuxSessionSelection) async throws -> Void)? = nil,
        createTmuxSession:
        ((WorkspaceTmuxSessionCreationRequest) -> Void)? = nil,
        currentWorkspaceSnapshot: (() -> WorkspaceSnapshot)? = nil,
        loadWorktreeChanges: WorktreeChangesLoader? = nil,
        refreshWorkspaceInventory: (() -> Void)? = nil,
        restoreSavedTmuxSessions:
        ((UUID, [String], Bool) async throws -> TmuxRestoreReport)? = nil,
        dismissSavedTmuxSession: ((UUID, String) async throws -> Void)? = nil,
        userNavigationRevision: (() -> UInt64)? = nil,
        reconnectActiveTmuxSessionNow: (() -> Void)? = nil,
        reconnectActiveHerdrSessionNow: (() -> Void)? = nil,
        reconnectActiveZellijSessionNow: (() -> Void)? = nil,
        reconnectActiveBackendTerminalNow: (() -> Void)? = nil,
        resumeSessionReconnectAfterSSHRecovery:
        ((SessionConnectionRecoveryRequest) -> Void)? = nil,
        reviewSSHHostKey:
        ((UUID, String) async -> SSHConnectionRecoveryResult)? = nil,
        trustSSHHostKey:
        ((UUID, SSHHostKeyConfirmation) async -> Result<
            SSHHostKeyConfirmation?, HostProbeError
        >)? = nil,
        isSSHAuthenticationReady:
        ((UUID) async -> SSHAuthenticationReadiness)? = nil,
        cancelSSHAuthentication: ((UUID) -> Void)? = nil,
        completeSSHAuthentication:
        ((UUID, SSHAuthenticationHandoff) async -> Void)? = nil,
        registerProject:
        ((HostSummary, String, String?) async -> Result<String, HostProbeError>)? = nil,
        registerDirectory:
        ((HostSummary, String, String?) async -> Result<String, HostProbeError>)? = nil,
        unregisterDirectory:
        ((DirectoryRemovalRequest) async -> Result<String, HostProbeError>)? = nil,
        prepareDirectoryRemoval:
        ((HostSummary, DirectoryWorkspaceSummary) async -> Result<
            DirectoryRemovalRequest,
            HostProbeError
        >)? = nil,
        browseDirectory:
        ((HostSummary, String) async -> Result<DirectoryListing, HostProbeError>)? = nil,
        recoverProject:
        ((HostSummary, ProjectSummary, String) async -> Result<String, HostProbeError>)? = nil,
        kwtConfigTrustCommand: ((UUID, String) -> String?)? = nil,
        prepareProjectRemoval:
        ((ProjectSummary, HostSummary) async throws
            -> ProjectRemovalRequest)? = nil,
        unregisterProject:
        ((ProjectRemovalRequest) async -> Result<String, HostProbeError>)? = nil,
        openProjectWorktreesAsTabs:
        ((ProjectSummary, [WorktreeSummary]) -> Void)? = nil,
        canOpenProjectWorktreesAsTabs:
        ((ProjectSummary, [WorktreeSummary]) -> Bool)? = nil,
        createWorktree:
        ((WorktreeCreateRequest) async throws -> Void)? = nil,
        listBranches:
        ((UUID) async throws -> [WorktreeBranchCandidate])? = nil,
        listPullRequests:
        ((UUID) async throws -> [PullRequestCandidate])? = nil,
        importPullRequest:
        ((PullRequestImportRequest) async throws -> Void)? = nil,
        prepareWorktreeRemoval:
        ((UUID) async throws -> WorktreeRemovalRequest)? = nil,
        removeWorktree:
        ((WorktreeRemovalRequest) async throws -> WorktreeRemovalResult)? = nil,
        setTmuxSessionPreviewExpanded:
        ((WorkspaceTmuxSessionSelection, Bool) -> Void)? = nil,
        setTmuxSessionPreviewSidebarVisible: ((Bool) -> Void)? = nil
    ) {
        self.closeWindow = closeWindow
        self.dismissLogViewer = dismissLogViewer
        self.reloadTerminalConfig = reloadTerminalConfig
        self.performApplicationShortcut = performApplicationShortcut
        self.selectWorkspace = selectWorkspace
        self.openTmuxSession = openTmuxSession
        self.hideTmuxSession = hideTmuxSession
        self.openHerdrSession = openHerdrSession
        self.createHerdrSession = createHerdrSession
        self.restartHerdrSession = restartHerdrSession
        self.closeTmuxSession = closeTmuxSession
        self.closeHerdrSession = closeHerdrSession
        self.openZellijSession = openZellijSession
        self.createZellijSession = createZellijSession
        self.closeZellijSession = closeZellijSession
        self.cancelPendingZellijPresentation = cancelPendingZellijPresentation
        self.openBackendTerminal = openBackendTerminal
        self.closeBackendTerminal = closeBackendTerminal
        self.openT3Thread = openT3Thread
        self.openT3ThreadWithSummary = openT3ThreadWithSummary
        self.openT3ThreadInNewWindow = openT3ThreadInNewWindow
        self.removeWatchedT3Thread = removeWatchedT3Thread
        self.settleT3Thread = settleT3Thread
        self.createT3Thread = createT3Thread
        self.searchT3ThreadsOnServers = searchT3ThreadsOnServers
        self.closeT3Thread = closeT3Thread
        self.createRexSession = createRexSession
        self.createRexWindow = createRexWindow
        self.renameRexSession = renameRexSession
        self.prepareRexSessionKill = prepareRexSessionKill
        self.killRexSession = killRexSession
        self.cancelRexSessionKill = cancelRexSessionKill
        self.cancelPendingSessionOpens = cancelPendingSessionOpens
        self.prepareZellijSessionKill = prepareZellijSessionKill
        self.killZellijSession = killZellijSession
        self.cancelZellijSessionKill = cancelZellijSessionKill
        self.prepareHerdrSessionLifecycle = prepareHerdrSessionLifecycle
        self.performHerdrSessionLifecycle = performHerdrSessionLifecycle
        self.cancelHerdrSessionLifecycle = cancelHerdrSessionLifecycle
        self.prepareTmuxSessionKill = prepareTmuxSessionKill
        self.killTmuxSession = killTmuxSession
        self.renameTmuxSession = renameTmuxSession
        self.applyTmuxSessionTheme = applyTmuxSessionTheme
        self.createTmuxSession = createTmuxSession
        self.currentWorkspaceSnapshot = currentWorkspaceSnapshot
        self.loadWorktreeChanges = loadWorktreeChanges
        self.refreshWorkspaceInventory = refreshWorkspaceInventory
        self.restoreSavedTmuxSessions = restoreSavedTmuxSessions
        self.dismissSavedTmuxSession = dismissSavedTmuxSession
        self.userNavigationRevision = userNavigationRevision
        self.reconnectActiveTmuxSessionNow = reconnectActiveTmuxSessionNow
        self.reconnectActiveHerdrSessionNow = reconnectActiveHerdrSessionNow
        self.reconnectActiveZellijSessionNow = reconnectActiveZellijSessionNow
        self.reconnectActiveBackendTerminalNow = reconnectActiveBackendTerminalNow
        self.resumeSessionReconnectAfterSSHRecovery =
            resumeSessionReconnectAfterSSHRecovery
        self.reviewSSHHostKey = reviewSSHHostKey
        self.trustSSHHostKey = trustSSHHostKey
        self.isSSHAuthenticationReady = isSSHAuthenticationReady
        self.cancelSSHAuthentication = cancelSSHAuthentication
        self.completeSSHAuthentication = completeSSHAuthentication
        self.registerProject = registerProject
        self.registerDirectory = registerDirectory
        self.unregisterDirectory = unregisterDirectory
        self.prepareDirectoryRemoval = prepareDirectoryRemoval
        self.browseDirectory = browseDirectory
        self.recoverProject = recoverProject
        self.kwtConfigTrustCommand = kwtConfigTrustCommand
        self.prepareProjectRemoval = prepareProjectRemoval
        self.unregisterProject = unregisterProject
        self.openProjectWorktreesAsTabs = openProjectWorktreesAsTabs
        self.canOpenProjectWorktreesAsTabs = canOpenProjectWorktreesAsTabs
        self.createWorktree = createWorktree
        self.listBranches = listBranches
        self.listPullRequests = listPullRequests
        self.importPullRequest = importPullRequest
        self.prepareWorktreeRemoval = prepareWorktreeRemoval
        self.removeWorktree = removeWorktree
        self.setTmuxSessionPreviewExpanded = setTmuxSessionPreviewExpanded
        self.setTmuxSessionPreviewSidebarVisible =
            setTmuxSessionPreviewSidebarVisible
    }
}
