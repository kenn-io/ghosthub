import GhosthubTransport
@preconcurrency import Combine
import Foundation
import GhosthubBackendTerminal
import GhosthubHerdr
import OSLog
import SwiftUI
import GhosthubPersistence
import GhosthubSettings
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTmux
import GhosthubZellij
import GhosthubUI
import GhosthubWorkspace
#if canImport(AppKit)
import AppKit
#endif

#if canImport(AppKit)
@MainActor
private func presentGhosthubAlert(
    _ alert: NSAlert
) -> NSApplication.ModalResponse {
    guard let window = NSApp.keyWindow ?? NSApp.mainWindow else {
        return alert.runModal()
    }

    var response: NSApplication.ModalResponse?
    alert.beginSheetModal(for: window) { modalResponse in
        response = modalResponse
    }

    while response == nil {
        _ = RunLoop.current.run(
            mode: .default,
            before: Date(timeIntervalSinceNow: 0.01)
        )
    }

    return response ?? .abort
}
#endif

@MainActor
final class WorkspaceSceneModel: ObservableObject {
    nonisolated static func runReconnectValidationProbe<Value: Sendable>(
        _ operation: @escaping @Sendable () -> Value
    ) async -> Value {
        await BlockingTask.run(operation)
    }

    typealias KwtInventoryLoader = @Sendable (
        CommandHost
    ) async throws -> KwtHostInventory
    typealias KwtConditionalInventoryLoader = @Sendable (
        CommandHost, String?
    ) async throws -> KwtHostInventory
    typealias KwtRemoteProvisioner = @Sendable (
        SSHHost
    ) async throws -> Void
    typealias KwtRemoteInstalling = @Sendable (
        SSHHost
    ) async throws -> Void
    typealias KwtWorktreeCreator = @Sendable (
        WorktreeCreateRequest, String, CommandHost
    ) async throws -> Void
    typealias KwtWorktreeRemover = @Sendable (
        String, KwtRemovalConditions, String, String?, CommandHost
    ) async throws -> Void
    typealias KwtWorktreeChangeReader = @Sendable (
        String, String, String, String?, CommandHost
    ) async throws -> WorktreeChangeSummary
    typealias KwtWorktreeChangesReader = WorktreeChangesLoaderAuthority.Reader
    typealias SSHRouteIdentityResolver = @Sendable (
        SSHHostInfo
    ) async throws -> String
    typealias KwtBranchLister = @Sendable (
        String, CommandHost
    ) async throws -> [WorktreeBranchCandidate]
    typealias KwtPullRequestLister = @Sendable (
        String, CommandHost
    ) async throws -> [PullRequestCandidate]
    typealias KwtPullRequestImporter = @Sendable (
        String, String, CommandHost
    ) async throws -> KwtPullRequestImportResult
    typealias KwtProjectRegistration = @Sendable (
        String, CommandHost
    ) async throws -> KwtProjectRecord
    typealias KwtProjectRecovery = @Sendable (
        ProjectSummary, String, String?, CommandHost
    ) async throws -> KwtProjectRecord
    typealias KwtProjectRemoval = @Sendable (
        String, String, String, String?, CommandHost
    ) async throws -> KwtProjectRecord
    typealias TmuxSessionDiscovery = @Sendable (
        CommandHost
    ) async -> Result<[DiscoveredTmuxSession], TmuxBinaryError>
    typealias TmuxSessionValidationDiscovery = @Sendable (
        CommandHost, [String]
    ) async -> Result<[DiscoveredTmuxSession], TmuxBinaryError>
    typealias HerdrSessionDiscovery = @Sendable (
        CommandHost
    ) async -> HerdrDiscoveryResult
    typealias ZellijSessionDiscovery = @Sendable (
        CommandHost
    ) async -> ZellijDiscoveryResult
    typealias BackendTerminalDiscovery = @Sendable (
        CommandHost
    ) async -> [BackendTerminalKind: BackendTerminalDiscoveryResult]
    /// Lists one backend's terminals over a frozen SSH connection, so the
    /// attach that follows can require the same route.
    typealias BackendTerminalValidationDiscovery = @Sendable (
        CommandHost, BackendTerminalKind, [String]
    ) async -> BackendTerminalDiscoveryResult
    /// Opens a shell in a new Rex window over a frozen SSH connection and
    /// returns both its session and window IDs.
    typealias RexWindowCreation = @Sendable (
        CommandHost, RexWindowRequest, [String]
    ) async -> Result<RexInventory.CreatedWindow, BackendTerminalCommandError>
    /// Renames a Rex session over a frozen SSH connection and returns Rex's
    /// effective stored label.
    typealias RexSessionRenamer = @Sendable (
        CommandHost, String, String, [String]
    ) async -> Result<String, BackendTerminalCommandError>
    /// Kills a Rex session over a frozen SSH connection.
    typealias RexSessionKiller = @Sendable (
        CommandHost, String, [String]
    ) async -> RexInventory.KillResult
    typealias ZellijSessionValidationDiscovery = @Sendable (
        CommandHost, [String]
    ) async -> ZellijDiscoveryResult
    typealias ZellijSessionKilling = @Sendable (
        String, CommandHost, [String]
    ) async -> Result<Void, ZellijCommandError>
    typealias HerdrSessionValidationDiscovery = @Sendable (
        CommandHost, [String]
    ) async -> HerdrDiscoveryResult
    typealias HerdrSessionExactProbe = @Sendable (
        String, CommandHost, [String]
    ) async -> HerdrSessionProbeOutcome
    typealias HerdrSessionRecordReading = @Sendable (
        String, CommandHost, [String]
    ) async -> Result<HerdrSessionRecord, HerdrSessionLifecycleError>
    typealias HerdrSessionMutating = @Sendable (
        HerdrSessionLifecycleAction, HerdrSessionRecord, CommandHost, [String]
    ) async -> Result<HerdrSessionRecord, HerdrSessionLifecycleError>
    typealias TmuxSessionExactProbe = @Sendable (
        TmuxSessionProbeTarget
    ) async -> Result<Bool, TmuxBinaryError>
    typealias TmuxSessionValidationExactProbe = @Sendable (
        TmuxSessionProbeTarget, [String]
    ) async -> Result<Bool, TmuxBinaryError>
    typealias SSHConnectionSnapshotProvider = @Sendable (
        SSHHostInfo
    ) async -> SSHConnectionArgumentsSnapshot
    typealias TmuxSessionKilling = @Sendable (
        WorkspaceTmuxSessionSelection, TmuxSessionIdentity, CommandHost
    ) async throws -> Void
    typealias ReviewedTmuxSessionKilling = @Sendable (
        WorkspaceTmuxSessionSelection, TmuxSessionIdentity, String?, CommandHost
    ) async throws -> Void
    typealias TmuxSessionIdentityReading = @Sendable (
        WorkspaceTmuxSessionSelection, CommandHost
    ) async throws -> TmuxSessionIdentity
    typealias TmuxRoutedSessionIdentityReading = @Sendable (
        WorkspaceTmuxSessionSelection, CommandHost, [String]
    ) async throws -> TmuxSessionIdentity
    typealias TmuxSessionIdentityReviewReading = @Sendable (
        WorkspaceTmuxSessionSelection, TmuxSessionIdentity?, CommandHost
    ) async throws -> ReviewedTmuxSessionIdentity
    typealias TmuxSessionStyling = @Sendable (
        TmuxPresentationStyle, WorkspaceTmuxSessionSelection,
        TmuxSessionIdentity, CommandHost
    ) async throws -> Void
    typealias TmuxSessionRenaming = @Sendable (
        WorkspaceTmuxSessionSelection, String, TmuxSessionIdentity,
        CommandHost
    ) async throws -> Void
    typealias SSHHostProbeRunner = @Sendable (
        SSHHostInfo, [String], String
    ) -> (status: Int32, stdout: String, stderr: String)
    typealias HostSSHConnectionProvider = @MainActor @Sendable (
        SSHHostInfo, String
    ) async throws -> KwtSSHConnection
    typealias HostSSHSessionProvider = @MainActor @Sendable (
        SSHHostInfo, String
    ) -> KwtSSHConnectionSession

    @Published var snapshot: WorkspaceSnapshot {
        didSet {
            sidebarSnapshotRevision &+= 1
            publishProtectedTmuxEndpoints()
            reconcileInventoryHosts()
        }
    }
    /// Remembers finished agent turns the user has seen; replaceable in tests.
    var agentAttentionStore: AgentAttentionStore = .shared
    /// The session tmux last reported the active client shows; it can differ
    /// from the selection after a switch made with tmux's own keys.
    @Published private(set) var shownTmuxSessionIdentity: TmuxSessionIdentity?
    private var shownTmuxSessionProbe: Task<Void, Never>?
    /// Set when state changes during a probe, so it is checked again after.
    private var shownTmuxSessionRecheck = false
    let sidebarSectionCache = WorkspaceSidebarSectionCache()
    private(set) var sidebarSnapshotRevision: UInt64 = 0
    private var tmuxDiscoveryEnabled = false
    private var isApplyingInventoryOverlay = false
    private var inventoryHosts: [UUID: CommandHost] = [:]
    private var tmuxSessionsByHost: [UUID: [TmuxSessionSummary]] = [:]
    private var tmuxReachabilityByHost: [UUID: Bool] = [:]
    private var tmuxLastSeenByHost: [UUID: Date] = [:]
    private var tmuxDiscoveryFailuresByHost: [UUID: String] = [:]
    private var tmuxFreshHostIDs: Set<UUID> = []
    private var isTmuxDiscoveryLoading = false
    private(set) var inventoryRefreshProgress =
        WorkspaceInventoryRefreshProgress()
    private var tmuxDiscoveryObservationSequence: UInt64 = 0
    private var latestTmuxDiscoveryObservationByHost: [UUID: UInt64] = [:]
    private var herdrDiscoveryEnabled = false
    private var herdrSessionsByHost: [UUID: [HerdrSessionSummary]] = [:]
    private var herdrAvailabilityByHost: [UUID: Bool] = [:]
    private var herdrDiscoveryFailuresByHost: [UUID: String] = [:]
    private var isHerdrDiscoveryLoading = false
    private var herdrDiscoveryGeneration = 0
    private var herdrDiscoveryTask: Task<Void, Never>?
    private var herdrFreshHostIDs: Set<UUID> = []
    private var zellijDiscoveryEnabled = false
    private var zellijSessionsByHost: [UUID: [ZellijSessionSummary]] = [:]
    private var zellijAvailabilityByHost: [UUID: Bool] = [:]
    private var zellijDiscoveryFailuresByHost: [UUID: String] = [:]
    private var isZellijDiscoveryLoading = false
    private var zellijDiscoveryGeneration = 0
    private var zellijDiscoveryTask: Task<Void, Never>?
    private var zellijCreationDiscoveryRetryTask: Task<Void, Never>?
    private var zellijCreationDiscoveryRetryID: UUID?
    private var zellijCreationDiscoveryRetryAttempt = 0
    private var zellijFreshHostIDs: Set<UUID> = []
    /// Sessions kwt saved from stopped tmux servers; see the saved tmux
    /// session extension at the end of this file.
    private var savedTmuxSessionsByHost: [UUID: [SavedTmuxSession]] = [:]
    /// Saved-session entries any window is restoring now.
    private let savedTmuxSessionRestores: SavedTmuxSessionRestores
    /// Whether every restore, including a window bringing back its own
    /// session after a reboot, continues the turns the reboot cut short.
    var continuesInterruptedAgents: @MainActor () -> Bool = {
        SettingsStore.shared.continueInterruptedAgents
    }
    private var savedTmuxSessionDiscoveryTasks: [UUID: Task<Void, Never>] = [:]
    /// Windows restoring their ended session from a saved copy, by handle.
    @Published private(set) var savedTmuxWindowRestores: [UUID: SavedTmuxWindowRestore] = [:]
    /// Why kwt could not list a host's saved sessions, until a listing
    /// succeeds. Until then no window can tell that its session has no saved
    /// copy.
    @Published private var savedTmuxSessionListingFailures: [UUID: String] = [:]
    private var savedTmuxWindowRestoreTasks: [UUID: Task<Void, Never>] = [:]
    private let kwtSessionClient: KwtSessionClient
    // Backend terminals (Herdr Core and Rex); see the extension at the end
    // of this file.
    private var backendTerminalsByHost: [UUID: [BackendTerminalSummary]] = [:]
    private var t3ThreadsByHost: [UUID: [T3ThreadSummary]] = [:]
    private var t3CatalogByHost: [UUID: [T3ThreadSummary]] = [:]
    private var t3ProjectsByHost: [UUID: [T3ProjectSummary]] = [:]
    private var t3AvailableHostIDs: Set<UUID> = []
    private var t3AvailabilityByHost: [UUID: Bool] = [:]
    private var t3ThreadFreshHostIDs: Set<UUID> = []
    private var t3CodeDiscoveryGeneration = 0
    private var t3CodeDiscoveryTask: Task<Void, Never>?
    private var t3CodeDiscoveryTargets: [UUID: CommandHost] = [:]
    private var t3MutationEpochByHost: [UUID: UInt64] = [:]
    private let t3CodeDiscovery: @Sendable (_ hostKey: String, _ host: CommandHost) async
        -> T3CodeDiscoveryResult
    typealias T3WebViewModelFactory = @MainActor (
        _ selection: WorkspaceT3ThreadSelection,
        _ hostKey: String,
        _ commandHost: CommandHost,
        _ title: String
    ) -> T3ThreadWebViewModel
    private let t3WebViewModelFactory: T3WebViewModelFactory
    private let t3CodeServerSearch: @Sendable (
        _ query: String,
        _ targets: [(hostID: UUID, hostKey: String, hostName: String)]
    ) async -> T3ServerSearchResult
    private let t3CodeThreadSettler: @Sendable (
        _ hostKey: String,
        _ threadID: String,
        _ expectedEnvironmentID: String
    ) async -> Result<Void, T3CodeSettleError>
    private let t3CodeThreadCreator: @Sendable (
        _ hostKey: String,
        _ commandHost: CommandHost,
        _ projectID: String?,
        _ workspaceRoot: String?,
        _ title: String?
    ) async -> Result<T3ThreadSummary, T3CodeCreateThreadError>
    private let t3WatchlistStore: T3CodeWatchlistStore
    private var t3WatchlistObserver: NSObjectProtocol?
    private var t3SettlementObserver: NSObjectProtocol?
    private(set) var watchedT3Threads: [WatchedT3Thread] = []
    private(set) var t3SidebarVisibility: SidebarT3ThreadVisibility
    var openWorkspaceWindowHandler: ((WorkspaceWindowState) -> Void)?
    /// Whether each host's last Rex listing found a running server.
    private var rexAvailabilityByHost: [UUID: Bool] = [:]
    private var backendTerminalDiscoveryFailuresByHost: [UUID: String] = [:]
    private var backendTerminalFreshHostIDs: Set<UUID> = []
    private var backendTerminalDiscoveryGeneration = 0
    private var backendTerminalDiscoveryTask: Task<Void, Never>?
    /// A host needs listing again after the running sweep, which may have
    /// listed it already.
    private var backendTerminalDiscoveryRerunPending = false
    private var backendTerminalDiscoveryTargets: [UUID: CommandHost] = [:]
    private let backendTerminalReconnectSupervisor: SessionReconnectSupervisor
    /// The SSH route the active backend terminal was opened over. A
    /// reconnect never moves it to a different route.
    private var activeBackendTerminalRouteIdentity: String?
    private var backendTerminalRestorationTask: Task<Void, Never>?
    private var backendTerminalPresentationValidationID: UUID?
    /// The terminal whose reconnect waits while another terminal is checked.
    private var pausedBackendTerminalReconnect: WorkspaceBackendTerminalSelection?
    /// The approval request a backend terminal reconnect is waiting on.
    private var backendTerminalRecoveryRequest: SessionConnectionRecoveryRequest?
    private let backendTerminalDiscovery: BackendTerminalDiscovery
    private let backendTerminalValidationDiscovery: BackendTerminalValidationDiscovery
    private let rexWindowCreation: RexWindowCreation
    private let rexSessionRenamer: RexSessionRenamer
    private let rexSessionKiller: RexSessionKiller
    private var createdSessionDiscoveryTasks: [UUID: Task<Void, Never>] = [:]
    private var exhaustedCreatedTmuxSessionHandles: Set<UUID> = []
    private var endedCreatedTmuxSessionHandles: Set<UUID> = []
    private var confirmedEndedTmuxSessionHandles: Set<UUID> = []
    private let createdSessionDiscoveryDelays: [Duration]
    private let kwtEndpointConfirmationTimeout: Duration
    private var awaitingKwtClientIdentityHandles: Set<UUID> = []
    private let tmuxSessionProbeBroker: TmuxSessionProbeBroker
    private let herdrSessionProbeBroker: HerdrSessionProbeBroker
    private let herdrSessionValidationDiscovery:
        HerdrSessionValidationDiscovery
    private let herdrSessionExactProbe: HerdrSessionExactProbe
    private let tmuxReconnectIntervals: [Duration]
    private let tmuxReconnectProbeDeadline: Duration
    private let tmuxReconnectProbeSleep: SessionReconnectSupervisor.Sleep
    private let herdrReconnectSupervisor: SessionReconnectSupervisor
    private let zellijReconnectSupervisor: SessionReconnectSupervisor
    @Published private(set) var workspaceInventoryState:
        WorkspaceInventoryState = .loading
    @Published private(set) var workspaceInventoryWarning: String?
    @Published private(set) var workspaceInventoryWarningsByHost:
        [UUID: String] = [:]
    private var publishedInventoryRefreshComplete = false
    private var kwtInventoryEnabled = false
    private var kwtInventoriesByHost: [UUID: KwtHostInventory] = [:]
    private var kwtAvailabilityByHost: [UUID: Bool] = [:]
    private var kwtInventoryFailuresByHost: [UUID: String] = [:]
    private var isKwtInventoryLoading = false
    private struct SharedInventoryApplicationKey: Hashable {
        let hostID: UUID
        let commandHost: CommandHost
    }
    private let workspaceInventoryStore: WorkspaceInventoryStore
    private let workspaceInventorySubscriberID = UUID()
    private var workspaceInventoryCancellable: AnyCancellable?
    private var scheduledInventoryRefreshCancellable: AnyCancellable?
    private var appliedKwtInventoryRevisions:
        [SharedInventoryApplicationKey: UInt64] = [:]
    private var appliedKwtObservationRevisions:
        [SharedInventoryApplicationKey: UInt64] = [:]
    private var appliedTmuxInventoryRevisions:
        [SharedInventoryApplicationKey: UInt64] = [:]
    private var appliedTmuxObservationRevisions:
        [SharedInventoryApplicationKey: UInt64] = [:]
    private var isConsumingSharedInventory = false
    private var ownsWorktreeMutation = false
    private let worktreeMutationCoordinator: WorktreeMutationCoordinator
    private let worktreeMutationParticipantID = UUID()
    private let herdrLifecycleCoordinator: HerdrSessionLifecycleCoordinator
    private let zellijSessionKillCoordinator: ZellijSessionKillCoordinator
    private let rexSessionKillCoordinator: RexSessionKillCoordinator
    private let herdrSessionRecordReader: HerdrSessionRecordReading
    private let herdrSessionMutator: HerdrSessionMutating
    private let herdrSSHConnectionSnapshotProvider:
        SSHConnectionSnapshotProvider
    private struct HerdrLifecycleAuthority {
        var host: CommandHost
        var routeIdentity: String?
    }
    private struct HerdrSessionValidation {
        var session: HerdrSessionSummary?
        var host: CommandHost
        var connection: SSHConnectionArgumentsSnapshot
    }
    private struct HerdrSessionProbeValidation {
        var outcome: HerdrSessionProbeOutcome
        var validation: HerdrSessionValidation
    }
    private var herdrLifecycleAuthorities:
        [UUID: HerdrLifecycleAuthority] = [:]
    private var fencedWorktreeMutationScopes:
        Set<WorktreeMutationCoordinator.Scope> = []

    var isWorkspaceInventoryRefreshComplete: Bool {
        inventoryRefreshProgress.kwtCompleted
            && inventoryRefreshProgress.tmuxCompleted
            && (!herdrDiscoveryEnabled
                || inventoryRefreshProgress.herdrCompleted
                && isBackendTerminalDiscoveryComplete)
            && (!zellijDiscoveryEnabled
                || inventoryRefreshProgress.zellijCompleted)
            && !isKwtInventoryLoading
            && !isTmuxDiscoveryLoading
            && !isHerdrDiscoveryLoading
            && !isZellijDiscoveryLoading
            && kwtInventoryFailuresByHost.isEmpty
            && tmuxDiscoveryFailuresByHost.isEmpty
            && herdrDiscoveryFailuresByHost.isEmpty
            && zellijDiscoveryFailuresByHost.isEmpty
    }

    let panelRoutingService: PanelRoutingService

    var isSidePanelVisible: Bool {
        panelRoutingService.isSidePanelVisible
    }
    @Published private var borrowedTmuxConnectionStates:
        [UUID: ConnectionState] = [:] {
        didSet {
            refreshConnectedBorrowedTmuxSessionIDs()
            if let id = activeBorrowedTmuxHandle?.id,
               oldValue[id] != borrowedTmuxConnectionStates[id] {
                refreshShownTmuxSession()
            }
        }
    }
    private(set) var connectedBorrowedTmuxSessionIDs:
        Set<String> = []
    private struct PendingTmuxSessionCreation: Equatable {
        var request: WorkspaceTmuxSessionCreationRequest
        var commandReplayAuthorized: Bool

        var selection: WorkspaceTmuxSessionSelection {
            request.selection
        }

        var initialCommand: String? {
            request.initialCommand
        }
    }
    private var pendingCreatedTmuxSessions:
        [UUID: PendingTmuxSessionCreation] = [:]
    var pendingCreatedTmuxSessionCount: Int {
        pendingCreatedTmuxSessions.count
    }
    var exhaustedCreatedTmuxSessionCount: Int {
        exhaustedCreatedTmuxSessionHandles.count
    }
    @Published private(set) var activeBorrowedTmuxSelection:
        WorkspaceTmuxSessionSelection? {
        didSet { refreshShownTmuxSession() }
    }
    private var activeBorrowedTmuxHandle: BorrowedTmuxSessionHandle? {
        didSet {
            if activeBorrowedTmuxHandle?.id != oldValue?.id {
                shownTmuxSessionIdentity = nil
            }
            refreshShownTmuxSession()
        }
    }
    private(set) var activeBorrowedTmuxLaunchMode:
        TmuxAttachmentLaunchMode?
    @Published private(set) var activeBorrowedTmuxRecoveryState:
        NativeSessionRecoveryState?
    @Published private var borrowedHerdrConnectionStates:
        [UUID: ConnectionState] = [:]
    @Published private(set) var activeBorrowedHerdrSelection:
        WorkspaceHerdrSessionSelection?
    private var activeBorrowedHerdrHandle: BorrowedHerdrSessionHandle?
    private var herdrPresentationValidationID: UUID?
    var pendingHerdrShortcutSelection: WorkspaceHerdrSessionSelection?
    var herdrShortcutNavigationTask: Task<Void, Never>?
    var herdrShortcutNavigationID: UUID?
    var backendTerminalShortcutNavigationTask: Task<Void, Never>?
    var backendTerminalShortcutNavigationID: UUID?
    var pendingBackendTerminalShortcutSelection: WorkspaceBackendTerminalSelection?
    /// Why the session a keyboard shortcut chose did not open. The window
    /// shows it, because the keyboard goes back to the previous session.
    @Published var shortcutOpenFailure: String?
    var activeBorrowedHerdrConnectionState: ConnectionState? {
        guard let activeBorrowedHerdrHandle else { return nil }
        return borrowedHerdrConnectionStates[activeBorrowedHerdrHandle.id]
    }
    private struct PendingHerdrLaunch {
        let operation: HerdrSessionLifecycleCoordinator.Operation
        var authority: HerdrAttachmentAuthority?
    }
    private var pendingHerdrLaunchOperations: [UUID: PendingHerdrLaunch] = [:]
    private var herdrLaunchConfirmationTasks:
        [UUID: Task<Void, Never>] = [:]
    private struct FailedHerdrLaunchIntent: Equatable {
        var selection: WorkspaceHerdrSessionSelection
        var kind: HerdrSessionLifecycleCoordinator.OperationKind
    }
    private var failedHerdrLaunchIntent: FailedHerdrLaunchIntent?
    @Published private(set) var activeBorrowedHerdrRecoveryState:
        NativeSessionRecoveryState?
    @Published private var borrowedZellijConnectionStates:
        [UUID: ConnectionState] = [:]
    @Published private(set) var activeBorrowedZellijSelection:
        WorkspaceZellijSessionSelection?
    private var activeBorrowedZellijHandle: BorrowedZellijSessionHandle?
    @Published private var backendTerminalConnectionStates: [UUID: ConnectionState] = [:]
    @Published private(set) var activeBackendTerminalSelection: WorkspaceBackendTerminalSelection?
    @Published private(set) var activeT3ThreadSelection: WorkspaceT3ThreadSelection?
    private(set) var t3ThreadWebViewModel: T3ThreadWebViewModel?
    /// One warm WKWebView per Ghosthub host in this window so switching between
    /// threads on the same host uses T3's client-side SPA router (zero reload),
    /// and switching to tmux and back re-attaches without tearing down the SPA.
    private var retainedT3WebViewModelsByHostKey: [String: T3ThreadWebViewModel] = [:]
    @Published private(set) var activeBackendTerminalRecoveryState:
        NativeSessionRecoveryState?
    private var activeBackendTerminalHandle: BorrowedBackendTerminalHandle?
    /// The Rex window on screen. `activeBackendTerminalHandle` stands for the
    /// whole window, and its connection state is the window's
    /// `kwt rex control` channel.
    private var activeRexWindow: RexWindowPresentation?
    private var rexWindowLaunchTask: Task<Void, Never>?
    /// A Rex pane the user asked to close, waiting for confirmation.
    @Published var rexPaneCloseRequest: RexPaneCloseRequest?
    private let rexControlChannelFactory: RexControlChannelFactory
    private let herdrTabChannelFactory: HerdrTabChannelFactory
    private var backendTerminalExecutableProvider:
        NativeBackendTerminalCoordinator.ExecutableProvider = { _, _, _ in
            .failure(.unavailable(.rex))
        }
    private var backendTerminalSurfaceStore: (any NativeSessionSurfaceStoring)?
    var activeTerminalFindSurface:
        (any NativeSessionPaneSurfacing)? {
        let entries = terminalCoordinator.surfaceEntries()
        if isLogViewerPresented,
           let logSurface = entries.first(where: {
               $0.key.target == .logViewer
           })?.view {
            return logSurface
        }
        if activeBorrowedTmuxSelection != nil {
            guard let activeBorrowedTmuxHandle else { return nil }
            return nativeTmuxSessionCoordinator.findSurface(
                activeBorrowedTmuxHandle
            )
        }
        if activeBorrowedHerdrSelection != nil {
            guard let activeBorrowedHerdrHandle else { return nil }
            return nativeHerdrSessionCoordinator.surface(
                handle: activeBorrowedHerdrHandle
            )
        }
        if activeBorrowedZellijSelection != nil {
            guard let activeBorrowedZellijHandle else { return nil }
            return nativeZellijSessionCoordinator.surface(
                handle: activeBorrowedZellijHandle
            )
        }
        if activeBackendTerminalSelection != nil {
            guard let activeBackendTerminalHandle else { return nil }
            return nativeBackendTerminalCoordinator.surface(
                handle: activeBackendTerminalHandle
            )
        }
        if activeT3ThreadSelection != nil {
            return nil
        }
        if let openController = entries.first(where: {
            $0.view.terminalFindController.isOpen
        })?.view {
            return openController
        }
        return entries.first {
            $0.view.hasEffectiveKeyboardFocus
        }?.view
    }
    var activeTerminalFindController: TerminalFindController? {
        activeTerminalFindSurface?.terminalFindController
    }
    @Published private(set) var activeBorrowedZellijRecoveryState:
        NativeSessionRecoveryState?
    private var zellijPresentationTask: Task<Void, Never>?
    /// Every view a pending session check stopped taking keystrokes. All of
    /// them get input back together when the last check ends, so a check
    /// that replaces another cannot strand the views the first one held.
    private var sessionCheckHold = SessionCheckHold()
    private struct ZellijPresentationIntent {
        var id: UUID
        var selection: WorkspaceZellijSessionSelection
        var navigationRevision: UInt64
        var revision: UInt64
        var host: CommandHost
    }
    private var zellijPresentationIntent: ZellijPresentationIntent?
    private var zellijPresentationRevision: UInt64 = 0
    var pendingZellijPresentationSelection:
        WorkspaceZellijSessionSelection? {
        zellijPresentationIntent?.selection
    }
    private struct SuppressedZellijKillPresentation {
        var selection: WorkspaceZellijSessionSelection
        var navigationRevision: UInt64
        var host: CommandHost
        var restoresActivePresentation: Bool
        var presentationIntent: ZellijPresentationIntent?
    }
    private var suppressedZellijKillPresentations:
        [UUID: SuppressedZellijKillPresentation] = [:]
    var activeBorrowedZellijConnectionState: ConnectionState? {
        guard let activeBorrowedZellijHandle else { return nil }
        return borrowedZellijConnectionStates[activeBorrowedZellijHandle.id]
    }
    private struct ActiveZellijReconnectContext: Equatable {
        var selection: WorkspaceZellijSessionSelection
        var handleID: UUID
        var host: CommandHost
        var routeIdentity: String?
        var surfaceExitCode: UInt32?
        /// The previous attempt failed before the terminal client could start,
        /// so there is no exit code to inspect and reattachment is still safe.
        var surfaceLaunchFailed = false

    }
    private var activeZellijReconnectContext: ActiveZellijReconnectContext?
    private struct ZellijSessionValidation {
        var result: ZellijDiscoveryResult
        var host: CommandHost
        var connection: SSHConnectionArgumentsSnapshot
        var executablePath: String?
    }
    private struct ZellijKillAuthority {
        var hostID: UUID
        var host: CommandHost
        var routeIdentity: String?
    }
    private struct RexKillAuthority {
        var hostID: UUID
        var host: CommandHost
        var routeIdentity: String?
    }

    private var zellijKillAuthorities: [UUID: ZellijKillAuthority] = [:]
    private var rexKillAuthorities: [UUID: RexKillAuthority] = [:]
    private var pendingCreatedZellijSessions:
        [UUID: WorkspaceZellijSessionSelection] = [:]
    private var failedZellijCreationIntent:
        WorkspaceZellijSessionSelection?
    var zellijReconnectSupervisorIsRunning: Bool {
        zellijReconnectSupervisor.isRunning
    }
    var backendTerminalReconnectSupervisorIsRunning: Bool {
        backendTerminalReconnectSupervisor.isRunning
    }
    private struct SuppressedHerdrStop {
        var selection: WorkspaceHerdrSessionSelection
        var reconnectContext: ActiveHerdrReconnectContext?
    }
    private var suppressedHerdrStops:
        [UUID: SuppressedHerdrStop] = [:]
    var herdrReconnectSupervisorIsRunning: Bool {
        herdrReconnectSupervisor.isRunning
    }

    /// tmux supervisors are per presentation, so unlike Herdr and Zellij this
    /// reports whether any retained presentation is still recovering.
    var anyTmuxReconnectSupervisorIsRunning: Bool {
        retainedTmuxPresentations.values.contains {
            $0.reconnectSupervisor.isRunning
        }
    }
    @Published private(set) var sessionConnectionRecoveryRequest:
        SessionConnectionRecoveryRequest?
    @Published private(set) var presentationSSHSession:
        KwtSSHConnectionSession?
    private var presentationSSHSessionID: UUID?
    private var presentationSSHSessions:
        [UUID: KwtSSHConnectionSession] = [:]
    private var presentationSSHSessionOrder: [UUID] = []
    private enum RemoteTmuxEstablishmentPhase: Equatable {
        case establishingWorkspace
        case establishingProfile(initialCommand: String)
        case attachOnly
    }
    private struct TmuxReconnectContext: Equatable {
        var selection: WorkspaceTmuxSessionSelection
        var handleID: UUID
        var host: CommandHost
        var routeIdentity: String?
        var phase: RemoteTmuxEstablishmentPhase
        var surfaceExitCode: UInt32?
        var usesKwtWorkspaceCommand = false
        /// The previous attempt failed before the terminal client could start,
        /// so there is no exit code to inspect and replay is still safe.
        var surfaceLaunchFailed = false
    }

    private struct TmuxReconnectProbeResult {
        var outcome: TmuxSessionProbeOutcome
        var discovery: (
            sequence: UInt64,
            epoch: UInt64?,
            result: Result<[DiscoveredTmuxSession], TmuxBinaryError>
        )?
    }
    private struct TmuxPresentationKey: Hashable {
        var hostID: UUID
        var name: String
        var socketName: String?
        var tmuxAttachMode: TmuxAttachMode?

        init(_ selection: WorkspaceTmuxSessionSelection) {
            hostID = selection.hostID
            name = selection.name
            socketName = selection.socketName
            tmuxAttachMode = selection.tmuxAttachMode == .direct
                ? nil : selection.tmuxAttachMode
        }

        var previewKey: TmuxPreviewKey {
            TmuxPreviewKey(
                hostID: hostID,
                name: name,
                socketName: socketName
            )
        }

        var sessionID: String {
            WorkspaceTmuxSessionSelection.canonicalEndpointID(
                hostID: hostID,
                name: name,
                socketName: socketName,
                tmuxAttachMode: tmuxAttachMode
            )
        }
    }
    private enum RetainedTmuxSizingIntent {
        case interactive
        case hidden
    }
    private final class RetainedTmuxPresentation {
        var selection: WorkspaceTmuxSessionSelection
        var handle: BorrowedTmuxSessionHandle
        var launchMode: TmuxAttachmentLaunchMode
        var reconnectContext: TmuxReconnectContext?
        var recoveryState: NativeSessionRecoveryState?
        var recoveryRequest: SessionConnectionRecoveryRequest?
        let reconnectSupervisor: SessionReconnectSupervisor
        var establishmentConfirmationTask: Task<Void, Never>?
        var kwtEndpointConfirmationDeadline: ContinuousClock.Instant?
        var kwtEndpointConfirmationRetryIndex = 0
        var verifiedPreviewIdentity: TmuxSessionIdentity?
        var reconnectExpectedIdentity: TmuxSessionIdentity?
        var previewIdentityUnavailable = false
        var previewPromotionID: UUID?
        var previewPromotionTask: Task<Void, Never>?
        var previewPromotionNavigationRevision: UInt64?
        var pendingPreviewPromotionNavigationRevision: UInt64?
        var sizingIntent: RetainedTmuxSizingIntent = .interactive
        var sizingTransitionID: UUID?
        var sizingTransitionTask: Task<Void, Never>?
        var pendingSizingActivationNavigationRevision: UInt64?
        var hiddenSizingReconnectPending = false
        var hiddenSizingProvisioningPending = false
        /// Fixed per attachment: kwt launches the client and cannot apply
        /// hidden sizing first, so it must be applied after launch. The
        /// reconnect phase is not a substitute because discovery can advance
        /// it while the attachment is still provisioning.
        var launchesThroughKwtWorkspace = false

        var previewPromotionIsPending: Bool {
            previewPromotionTask != nil
                || pendingPreviewPromotionNavigationRevision != nil
        }

        var expectedPreviewIdentity: TmuxSessionIdentity? {
            verifiedPreviewIdentity ?? reconnectExpectedIdentity
        }

        init(
            selection: WorkspaceTmuxSessionSelection,
            handle: BorrowedTmuxSessionHandle,
            launchMode: TmuxAttachmentLaunchMode,
            reconnectContext: TmuxReconnectContext?,
            reconnectSupervisor: SessionReconnectSupervisor,
            verifiedPreviewIdentity: TmuxSessionIdentity?
        ) {
            self.selection = selection
            self.handle = handle
            self.launchMode = launchMode
            self.reconnectContext = reconnectContext
            self.reconnectSupervisor = reconnectSupervisor
            self.verifiedPreviewIdentity = verifiedPreviewIdentity
        }
    }
    private struct PendingRemovalPresentation {
        var selection: WorkspaceTmuxSessionSelection
        var launchMode: TmuxAttachmentLaunchMode
        var requiresWorkspaceEstablishment: Bool
        var wasActive: Bool
        var userNavigationRevision: UInt64
    }
    private var retainedTmuxPresentations:
        [TmuxPresentationKey: RetainedTmuxPresentation] = [:]
    private var retainedTmuxPresentationKeysByHandle:
        [UUID: TmuxPresentationKey] = [:]
    private var alwaysLiveManagedTmuxPresentationKeys:
        Set<TmuxPresentationKey> = []
    private var alwaysLiveIneligibleTmuxPresentationIdentities:
        [TmuxPresentationKey: TmuxSessionIdentity] = [:]
    private var pendingAlwaysLiveTmuxSurfaceHandles:
        [BorrowedTmuxSessionHandle] = []
    private var pendingAlwaysLiveTmuxSurfaceHandleIDs: Set<UUID> = []
    private var alwaysLiveTmuxSurfaceLaunchTask: Task<Void, Never>?
    private var alwaysLiveTmuxSurfaceLaunchID: UUID?
    private var protectedTmuxAttachmentScopesByHandle:
        [UUID: WorktreeMutationCoordinator.Scope] = [:]
    private var pendingProtectedTmuxAttachmentScopesByHandle:
        [UUID: WorktreeMutationCoordinator.Scope] = [:]
    private struct ActiveHerdrReconnectContext: Equatable {
        var selection: WorkspaceHerdrSessionSelection
        var handleID: UUID
        var host: CommandHost
        var routeIdentity: String?
        var surfaceExitCode: UInt32?
        /// The previous attempt failed before the terminal client could start,
        /// so there is no exit code to inspect and reattachment is still safe.
        var surfaceLaunchFailed = false
    }
    private var activeHerdrReconnectContext: ActiveHerdrReconnectContext?
    @Published private(set) var isWorkspaceRestorationPending = false
    @Published private(set) var suppressesAutomaticWorktreeSessionOpen = false
    @Published private var explicitlyDismissedWorktreePresentationIDs:
        Set<UUID> = []
    @Published private var explicitlyDismissedDirectoryPresentationIDs:
        Set<UUID> = []
    @Published private var pendingWorktreeRemovals:
        [
            WorktreeMutationCoordinator.Scope:
                Set<WorktreeMutationCoordinator.RemovalTombstone>
        ] = [:]
    private var pendingRemovalPresentationRestorations:
        [WorktreeMutationCoordinator.Scope:
            [TmuxPresentationKey: PendingRemovalPresentation]] = [:]
    /// Every session check gives up once this changes, so their holds on
    /// the views behind them end with the navigation, not with the check.
    private(set) var userNavigationRevision: UInt64 = 0 {
        didSet { endSessionChecksSupersededByNavigation() }
    }
    private var isShutDown = false
    private var sceneActivityGeneration: UInt64 = 0
    var suppressesSelectedWorktreeSessionOpen: Bool {
        suppressesAutomaticWorktreeSessionOpen
            || selection.selectedWorktreeID.map {
                explicitlyDismissedWorktreePresentationIDs.contains($0)
            } == true
            || selection.selectedDirectoryWorkspaceID.map {
                explicitlyDismissedDirectoryPresentationIDs.contains($0)
            } == true
            || selectedWorktreeRemovalIsPending
    }
    private var pendingRestoration: WorkspaceWindowState?
    private var pendingRestorationLaunchIntent:
        WorkspaceWindowLaunchIntent?
    private var exactTmuxRestorationProbeTask: Task<Void, Never>?
    private var exactTmuxRestorationProbeID: UUID?
    private var exactTmuxRestorationRefreshPending = false
    private var herdrRestorationValidationTask: Task<Void, Never>?
    private var herdrRestorationValidationID: UUID?
    private var zellijRestorationValidationTask: Task<Void, Never>?
    private var zellijRestorationValidationID: UUID?
    private struct ZellijRestorationRoute {
        let id: UUID
        var state: WorkspaceWindowState
        var selection: WorkspaceZellijSessionSelection
        var host: CommandHost
        var routeIdentity: String?
    }
    private struct ZellijSuccessfulKillFence {
        var killRevision: UInt64
        var presentationRevision: UInt64
        var discoveryGeneration: Int
        var activeHandleID: UUID?
        var presentationIntentID: UUID?
        var pendingCreationHandleIDs: Set<UUID>
        var sessions: [ZellijSessionSummary]
        var restorationRouteID: UUID?
    }
    private var zellijRestorationRoute: ZellijRestorationRoute?
    var activeBorrowedTmuxConnectionState: ConnectionState? {
        guard let handle = activeBorrowedTmuxHandle else {
            return nil
        }
        return borrowedTmuxConnectionStates[handle.id]
    }

    var activeBorrowedTmuxSessionIsConnected: Bool {
        activeBorrowedTmuxConnectionState == .connected
    }
    private var canSplitActiveTmuxPane: Bool {
        guard let selection = activeBorrowedTmuxSelection,
              isConnectedActiveTmuxSession(selection),
              let handle = activeBorrowedTmuxHandle,
              nativeTmuxSessionCoordinator.supportsPaneSplitting(handle)
        else { return false }
        return true
    }

    private var canSplitActiveHerdrPane: Bool {
        guard let handle = activeBorrowedHerdrHandle,
              borrowedHerdrConnectionStates[handle.id] == .connected,
              nativeHerdrSessionCoordinator.supportsPaneSplitting(handle)
        else { return false }
        return true
    }

    var canSplitActivePane: Bool {
        canSplitActiveTmuxPane || canSplitActiveHerdrPane
            || shownRexWindow?.isLayoutEditable == true
    }

    func splitActivePane(
        _ shortcut: TerminalPaneSplitShortcut,
        requiresKeyboardFocus: Bool = false
    ) {
        if canSplitActiveTmuxPane, let handle = activeBorrowedTmuxHandle {
            nativeTmuxSessionCoordinator.requestPaneSplit(
                shortcut,
                handle: handle,
                requiresKeyboardFocus: requiresKeyboardFocus
            )
        } else if canSplitActiveHerdrPane,
                  let handle = activeBorrowedHerdrHandle {
            nativeHerdrSessionCoordinator.requestPaneSplit(
                shortcut,
                handle: handle,
                requiresKeyboardFocus: requiresKeyboardFocus
            )
        } else if let window = shownRexWindow, window.isLayoutEditable,
                  !requiresKeyboardFocus || window.hasKeyboardFocus {
            window.split(shortcut)
        }
    }

    var canApplyThemeToActiveTmuxSession: Bool {
        guard let selection = activeBorrowedTmuxSelection,
              isConnectedActiveTmuxSession(selection),
              let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary),
              Self.supportsTmuxSessionStyling(host),
              let handle = activeBorrowedTmuxHandle,
              tmuxPresentationStyleProvider(
                  nativeTmuxSessionCoordinator.surfaceIdentity(handle: handle)
              ) != nil
        else {
            return false
        }
        return true
    }
    var activeBorrowedTmuxSessionIsConfirmedEnded: Bool {
        guard let handle = activeBorrowedTmuxHandle else { return false }
        return confirmedEndedTmuxSessionHandles.contains(handle.id)
    }
    var activeBorrowedTmuxRetryRequiresConfirmation: Bool {
        guard let handle = activeBorrowedTmuxHandle,
              case .disconnected = borrowedTmuxConnectionStates[handle.id],
              let pending = activePendingTmuxCreation?.pending,
              pending.initialCommand != nil,
              !pending.commandReplayAuthorized
        else { return false }
        return true
    }

    var activeBorrowedTmuxRetryCommand: String? {
        guard activeBorrowedTmuxRetryRequiresConfirmation else { return nil }
        return activePendingTmuxCreation?.pending.initialCommand
    }

    private var activePendingTmuxCreation:
        (handleID: UUID, pending: PendingTmuxSessionCreation)? {
        guard let selection = activeBorrowedTmuxSelection else { return nil }
        if let handle = activeBorrowedTmuxHandle,
           let pending = pendingCreatedTmuxSessions[handle.id] {
            return (handle.id, pending)
        }
        return pendingCreatedTmuxSessions.first {
            Self.sameTmuxSession($0.value.selection, selection)
        }.map {
            ($0.key, $0.value)
        }
    }

    /// Set by `WorkspaceWindow` to indicate this scene model's
    /// window is the key window.  Used to disambiguate app-wide
    /// events (keyboard shortcuts, split actions without source
    /// identity) so only the focused window handles them.
    var isFocusedWindow = false {
        didSet {
            guard isFocusedWindow != oldValue else { return }
            tmuxSessionPreviewCoordinator.sceneWindowFocusDidChange(
                isKey: isFocusedWindow
            )
            refreshShownTmuxSession()
            acknowledgeShownRexAgentTurn()
            guard isFocusedWindow else { return }
            syncTerminalConfig()
        }
    }
    weak var workspaceWindow: NSWindow?
    var acceptsApplicationShortcutKeyEvents: Bool {
        workspaceWindow?.isKeyWindow ?? isFocusedWindow
    }
    @Published var selection: WorkspaceSelection {
        didSet {
            if selection != oldValue {
                tmuxSessionPreviewCoordinator.cancelPendingActivation()
            }
            syncTerminalConfig()
            if selection.selectedWorktreeID
                != oldValue.selectedWorktreeID {
                recordSelectedWorktreeView()
            }
            activityController.refreshActivityState(now: Date())
        }
    }
    /// Not @Published — NavigationSplitView writes back during layout,
    /// which would re-fire objectWillChange on every frame, creating an
    /// infinite update loop.  Manual deduplication avoids this.
    var columnVisibility: NavigationSplitViewVisibility = .all {
        didSet {
            guard oldValue != columnVisibility else { return }
            objectWillChange.send()
        }
    }
    var isCommandPalettePresented = false {
        didSet {
            guard oldValue != isCommandPalettePresented else { return }
            objectWillChange.send()
        }
    }
    var isT3ThreadFinderPresented = false {
        didSet {
            guard oldValue != isT3ThreadFinderPresented else { return }
            objectWillChange.send()
            if isT3ThreadFinderPresented {
                refreshT3CodeDiscoveryNow()
            }
        }
    }
    var isLogViewerPresented = false {
        didSet {
            guard oldValue != isLogViewerPresented else { return }
            objectWillChange.send()
        }
    }
    var isSettingsPresented = false {
        didSet {
            guard oldValue != isSettingsPresented else { return }
            objectWillChange.send()
        }
    }
    /// When true, the model was created with an override
    /// snapshot for testing. fetchEnrichedSnapshot returns
    /// the current in-memory snapshot instead of re-fetching
    /// from the empty test database.
    private var hasOverrideSnapshot = false

    private let database: WorkspaceDatabase
    private let panelPreferenceStore: PanelPreferenceStore
    private var workspaceConfiguration: WorkspaceConfiguration
    private let sceneSettings: WorkspaceSceneSettings
    let terminalRuntime: LibghosttyRuntime
    let terminalCoordinator: TerminalSurfaceCoordinator
    let tmuxSessionPreviewCoordinator: TmuxSessionPreviewCoordinator
    let localHostID: UUID
    private let notificationService: NotificationService
    private let tmuxSessionActivityController:
        TmuxSessionActivityController?
    private let kwtInventoryLoader: KwtInventoryLoader
    private let kwtConditionalInventoryLoader: KwtConditionalInventoryLoader
    private let kwtRemoteProvisioner: KwtRemoteProvisioner
    private let kwtRemoteInstaller: KwtRemoteInstalling
    private let kwtWorktreeCreator: KwtWorktreeCreator
    private let kwtWorktreeRemover: KwtWorktreeRemover
    private let kwtForceWorktreeRemover: KwtWorktreeRemover
    private let kwtWorktreeChangeReader: KwtWorktreeChangeReader
    private let kwtWorktreeChangesReader: KwtWorktreeChangesReader
    private let sshRouteIdentityResolver: SSHRouteIdentityResolver
    private let kwtBranchLister: KwtBranchLister
    private let kwtPullRequestLister: KwtPullRequestLister
    private let kwtPullRequestImporter: KwtPullRequestImporter
    private let kwtProjectRegistration: KwtProjectRegistration
    private let kwtProjectRecovery: KwtProjectRecovery
    private let kwtProjectRemoval: KwtProjectRemoval
    private let tmuxSessionDiscovery: TmuxSessionDiscovery
    private let tmuxSessionValidationDiscovery:
        TmuxSessionValidationDiscovery?
    private let tmuxSessionValidationExactProbe:
        TmuxSessionValidationExactProbe?
    private let zellijSessionDiscovery: ZellijSessionDiscovery
    private let zellijSessionValidationDiscovery:
        ZellijSessionValidationDiscovery
    private let zellijExecutableResolver:
        @Sendable (CommandHost, [String])
        -> Result<String, ZellijCommandError>
    private let zellijSessionKiller: ZellijSessionKilling
    private let zellijSSHConnectionSnapshotProvider:
        SSHConnectionSnapshotProvider
    private let presentationSSHConnectionProvider:
        (@MainActor @Sendable (UUID, SSHHostInfo) async throws
            -> KwtSSHConnection)?
    private let presentationSSHAcquisitionCoordinator:
        KwtSSHAcquisitionCoordinator
    private let presentationSSHEnvironment: [String: String]
    private let tmuxSessionKiller: ReviewedTmuxSessionKilling
    private let tmuxSessionIdentityReader: TmuxSessionIdentityReading
    private let tmuxRoutedSessionIdentityReader:
        TmuxRoutedSessionIdentityReading
    private let tmuxSessionIdentityReviewer:
        TmuxSessionIdentityReviewReading
    private let tmuxSessionStyler: TmuxSessionStyling
    private let tmuxSessionRenamer: TmuxSessionRenaming
    private let tmuxSessionRenameCoordinator: TmuxSessionRenameCoordinator
    private let sidebarOrderDefaults: UserDefaults
    private let pullRequestLinks: PullRequestLinkStore
    private let tmuxPresentationStyleProvider:
        (UInt?) -> TmuxPresentationStyle?
    /// Displays macOS currently reports as active. Zero means nothing can be
    /// rendered, so an attach cannot succeed; see `DisplayAvailability`.
    private let activeDisplayCount: @Sendable () -> Int
    private let sshHostProbeRunner: SSHHostProbeRunner
    private let hostSSHConnectionProvider: HostSSHConnectionProvider?
    private let hostSSHSessionProvider: HostSSHSessionProvider
    private var hostSSHSessionDestination: String?
    private var hostSSHSessionOwnerID: UUID?
    private var hostSSHSessionSurfaceID: UUID?
    @Published private(set) var hostSSHSession: KwtSSHConnectionSession?
    private let configuredSSHHostsProvider: () -> [SSHHost]
    private var configuredSSHHostsCancellable: AnyCancellable?
    private let configuredExeHostsProvider: () -> [ExeConfiguredHost]
    private let refreshExeHosts: () -> Void
    private let startExeHostInventory: () -> Void
    private var configuredExeHostsCancellable: AnyCancellable?
    private var terminalColorsCancellable: AnyCancellable?
    private var sessionPreviewModeCancellable: AnyCancellable?
    private var t3AppearanceCancellable: AnyCancellable?
    private var t3SidebarVisibilityCancellable: AnyCancellable?
    private var deferredTmuxPresentationTasks: [UUID: Task<Void, Never>] = [:]
    private var drainingDeferredTmuxPresentationTasks:
        [UUID: Task<Void, Never>] = [:]
    private var tmuxActivityEnrollmentTasks:
        [UUID: Task<Void, Never>] = [:]
    private let deferredTmuxPresentationRetryDelays: [Duration]
    private var worktreeMutationCancellable: AnyCancellable?
    private var herdrLifecycleCancellable: AnyCancellable?
    private var zellijSessionKillCancellable: AnyCancellable?
    private var rexSessionKillCancellable: AnyCancellable?
    private var tmuxSessionRenameCancellable: AnyCancellable?
    /// The rename log's sequence when this scene last applied a tmux listing
    /// for each host. A rename fences in-flight discovery, so a listing
    /// applied after an entry already shows that rename.
    private var tmuxRenameSequenceByHost: [UUID: UInt64] = [:]
    /// Hosts with a client still waiting to move to its session's new name.
    private var pendingTmuxRenameHostIDs: Set<UUID> = []
    /// Guarded tmux detaches of duplicate clients, by duplicate handle ID.
    private var tmuxClientDetaches: [UUID: Task<Void, Never>] = [:]
    private var activityControllerBacking: ActivityMonitoringController?
    var activityController: ActivityMonitoringController {
        guard let activityControllerBacking else {
            preconditionFailure(
                "activity controller was not initialized"
            )
        }
        return activityControllerBacking
    }
    private var nativeTmuxSessionCoordinatorBacking:
        NativeTmuxSessionCoordinator?
    private var nativeTmuxSessionCoordinator: NativeTmuxSessionCoordinator {
        guard let nativeTmuxSessionCoordinatorBacking else {
            preconditionFailure(
                "native tmux session coordinator was not initialized"
            )
        }
        return nativeTmuxSessionCoordinatorBacking
    }
    private var nativeHerdrSessionCoordinatorBacking:
        NativeHerdrSessionCoordinator?
    private var nativeHerdrSessionCoordinator: NativeHerdrSessionCoordinator {
        guard let nativeHerdrSessionCoordinatorBacking else {
            preconditionFailure(
                "native Herdr session coordinator was not initialized"
            )
        }
        return nativeHerdrSessionCoordinatorBacking
    }
    private var nativeZellijSessionCoordinatorBacking:
        NativeZellijSessionCoordinator?
    private var nativeBackendTerminalCoordinatorBacking:
        NativeBackendTerminalCoordinator?
    private var nativeBackendTerminalCoordinator: NativeBackendTerminalCoordinator {
        guard let nativeBackendTerminalCoordinatorBacking else {
            preconditionFailure(
                "native backend terminal coordinator was not initialized"
            )
        }
        return nativeBackendTerminalCoordinatorBacking
    }
    private var nativeZellijSessionCoordinator: NativeZellijSessionCoordinator {
        guard let nativeZellijSessionCoordinatorBacking else {
            preconditionFailure(
                "native Zellij session coordinator was not initialized"
            )
        }
        return nativeZellijSessionCoordinatorBacking
    }
    private var tmuxSessionActivityCancellable: AnyCancellable?
    private var panelRoutingCancellable: AnyCancellable?
    var isAppActive = true
    var childExitCancellable: AnyCancellable?
    var appDidBecomeActiveCancellable: AnyCancellable?
    var appDidResignActiveCancellable: AnyCancellable?
    var screenParametersCancellable: AnyCancellable?
    var shortcutMonitor: ShortcutMonitor?
    var openTerminalSurfaceCount: Int {
        terminalCoordinator.surfaceEntries().reduce(into: 0) { count, entry in
            if entry.view.error == nil {
                count += 1
            }
        }
    }
    var defaultIdleThresholdSeconds: Int {
        workspaceConfiguration.notifications.idleThresholdSeconds
    }
    /// Asks tmux which session the active client shows, publishes it, and
    /// then marks that session's finished turn as seen if the window is in
    /// front. The selection is not enough: switching sessions with tmux's own
    /// keys changes what the client shows, and a new session can take a
    /// renamed one's name. Runs when the attachment, selection, or focus
    /// changes and after each tmux discovery for the client's host, so it
    /// costs one tmux query per inventory refresh.
    func refreshShownTmuxSession() {
        guard shownTmuxSessionProbe == nil else {
            shownTmuxSessionRecheck = true
            return
        }
        shownTmuxSessionRecheck = false
        guard let handle = activeTmuxHandleMatchingSelection(),
              activeBorrowedTmuxSessionIsConnected,
              nativeTmuxSessionCoordinator.attachedSessionIdentity(handle) != nil
        else { return }
        shownTmuxSessionProbe = Task { [weak self] in
            guard let self else { return }
            let shown = await nativeTmuxSessionCoordinator
                .revalidateAttachedSessionIdentity(handle)
            shownTmuxSessionProbe = nil
            // A change during the probe may postdate tmux's answer, so
            // only a fresh probe may publish or mark a turn seen.
            if shownTmuxSessionRecheck {
                refreshShownTmuxSession()
            } else if activeBorrowedTmuxHandle == handle {
                shownTmuxSessionIdentity = shown
                acknowledgeShownAgentTurn()
            }
        }
    }

    /// The discovered session the active client shows, once tmux has said.
    var shownTmuxSession: TmuxSessionSummary? {
        guard let identity = shownTmuxSessionIdentity,
              let handle = activeTmuxHandleMatchingSelection(),
              let host = snapshot.host(id: handle.hostID)
        else { return nil }
        return tmuxSession(on: host, handle: handle, identity: identity)
    }

    /// A finished Rex agent turn counts as seen only once the control channel
    /// is connected and view-verified in the key window.
    private func acknowledgeShownRexAgentTurn() {
        guard isFocusedWindow,
              let handle = activeBackendTerminalHandle,
              handle.selection.kind == .rex,
              backendTerminalConnectionStates[handle.id] == .connected,
              let window = activeRexWindow,
              !window.isStopped,
              window.hasReceivedView,
              window.selection == handle.selection,
              let row = window.row
        else { return }
        agentAttentionStore.acknowledge(row, hostID: handle.hostID)
    }

    /// A finished agent turn counts as seen once tmux reports its session
    /// is what the connected active client of the key window shows.
    private func acknowledgeShownAgentTurn() {
        guard isFocusedWindow,
              activeBorrowedTmuxSessionIsConnected,
              let session = shownTmuxSession,
              let hostID = activeBorrowedTmuxHandle?.hostID
        else { return }
        agentAttentionStore.acknowledge(session, hostID: hostID)
    }

    /// Switching sessions updates the selection before the handle, so the
    /// handle counts only once it belongs to the selected session.
    private func activeTmuxHandleMatchingSelection()
        -> BorrowedTmuxSessionHandle? {
        guard let selection = activeBorrowedTmuxSelection,
              let handle = activeBorrowedTmuxHandle,
              handle.hostID == selection.hostID,
              handle.name == selection.name,
              handle.socketName == selection.socketName
        else { return nil }
        return handle
    }

    private func tmuxSession(
        on host: HostSummary,
        handle: BorrowedTmuxSessionHandle,
        identity: TmuxSessionIdentity
    ) -> TmuxSessionSummary? {
        host.tmuxSessions.first {
            $0.socketName == handle.socketName
                && $0.serverPID == identity.serverPID
                && $0.sessionID == identity.sessionID
                && $0.createdAt == identity.createdAt
        }
    }

    var workingTmuxSessionIDs: Set<String> {
        tmuxSessionActivityController?.workingSessionIDs ?? []
    }
    var tmuxWindowCountsBySessionID: [String: Int] {
        tmuxSessionActivityController?.windowCountsBySessionID ?? [:]
    }
    convenience init(terminalRuntime: LibghosttyRuntime = .shared) {
        do {
            let boot = try WorkspaceSceneBootstrap.resources()
            try self.init(
                database: boot.database,
                workspaceConfiguration: boot.workspaceConfiguration,
                terminalRuntime: terminalRuntime,
                notificationService: boot.notificationService,
                tmuxPresentationStyleProvider: { surfaceIdentity in
                    let preferences = SettingsStore.shared
                        .terminalAppearancePreferences
                    let resolvedColors = surfaceIdentity.flatMap {
                        terminalRuntime.resolvedTerminalColors(
                            forSurfaceIdentity: $0
                        )
                    }
                    return TmuxPresentationStyleResolver.resolve(
                        preferences: preferences,
                        resolvedColors: resolvedColors
                    )
                },
                appliesTmuxPresentationStyleToExistingSessionsProvider: {
                    SettingsStore.shared.terminalAppearancePreferences
                        .appliesThemeToTmuxSessions
                },
                tmuxSessionActivityController:
                boot.tmuxSessionActivityController,
                localHostID: boot.localHostID,
                startServices: true
            )
        } catch {
            fatalError(
                "Failed to bootstrap workspace scene: \(error)"
            )
        }
    }

    init(
        database: WorkspaceDatabase,
        workspaceConfiguration: WorkspaceConfiguration = .defaults(),
        terminalRuntime: LibghosttyRuntime = .shared,
        notificationService: NotificationService,
        nativeTmuxSurfaceStore: (any NativeSessionSurfaceStoring)? = nil,
        nativeHerdrSurfaceStore: (any NativeSessionSurfaceStoring)? = nil,
        nativeZellijSurfaceStore: (any NativeSessionSurfaceStoring)? = nil,
        nativeBackendTerminalSurfaceStore: (any NativeSessionSurfaceStoring)? = nil,
        nativeBackendTerminalExecutableProvider:
        NativeBackendTerminalCoordinator.ExecutableProvider? = nil,
        rexControlChannelFactory: @escaping RexControlChannelFactory = {
            try RexControlChannel.started(command: $0)
        },
        herdrTabChannelFactory: @escaping HerdrTabChannelFactory = { address, command, list in
            try HerdrTabChannel(
                tabAddress: address, events: HerdrCoreEventStream(command: command), list: list
            )
        },
        nativeTmuxPathProvider:
        (@Sendable () -> Result<ResolvedTmuxBinary, TmuxBinaryError>)? = nil,
        nativeHerdrPathProvider: (@Sendable (CommandHost)
            -> Result<String, HerdrCommandError>)? = nil,
        nativeZellijPathProvider: (@Sendable (CommandHost)
            -> Result<String, ZellijCommandError>)? = nil,
        herdrPaneSplitCapabilityProvider:
        NativeHerdrSessionCoordinator.PaneSplitCapabilityProvider? = nil,
        herdrPaneSplitter: HerdrPaneSplitter = HerdrPaneSplitter(),
        nativeTmuxPaneSplitter: TmuxPaneSplitter = TmuxPaneSplitter(),
        localKwtPathProvider: @escaping @Sendable () -> String? = {
            KwtBinaryLocator.bundledPath()
        },
        remoteTmuxPathProvider: @escaping @Sendable (SSHHostInfo, [String])
            -> Result<ResolvedTmuxBinary, TmuxBinaryError> = {
                TmuxBinaryResolver().resolveTmuxBinary(
                    on: $0,
                    sshConnectionArguments: $1
                )
            },
        tmuxPresentationStyleProvider:
        @escaping (UInt?) -> TmuxPresentationStyle? = { _ in nil },
        appliesTmuxPresentationStyleToExistingSessionsProvider:
        @escaping () -> Bool = { false },
        activeDisplayCount: @escaping @Sendable () -> Int = {
            DisplayAvailability.activeCount()
        },
        kwtInventoryLoader: @escaping KwtInventoryLoader = { host in
            try await KwtInventoryService().load(from: host)
        },
        kwtConditionalInventoryLoader:
        @escaping KwtConditionalInventoryLoader = {
            host, expectedRouteIdentity in
            try await KwtInventoryService().load(
                from: host,
                expectedRouteIdentity: expectedRouteIdentity
            )
        },
        kwtRemoteProvisioner: @escaping KwtRemoteProvisioner = { host in
            try await KwtRemoteProvisioningCoordinator.shared
                .ensureInstalled(on: host)
        },
        kwtRemoteInstaller: @escaping KwtRemoteInstalling = { host in
            try await KwtRemoteProvisioningCoordinator.shared
                .install(on: host)
        },
        kwtWorktreeCreator: @escaping KwtWorktreeCreator = {
            request, projectPath, host in
            try await KwtWorktreeClient().create(
                request: request,
                projectPath: projectPath,
                on: host
            )
        },
        kwtWorktreeRemover: @escaping KwtWorktreeRemover = {
            worktreePath, conditions, projectPath, routeIdentity, host in
            try await KwtWorktreeClient().remove(
                worktreePath: worktreePath,
                generation: conditions.generation,
                absentSession: conditions.absentSession,
                projectPath: projectPath,
                expectedRouteIdentity: routeIdentity,
                on: host
            )
        },
        kwtForceWorktreeRemover: @escaping KwtWorktreeRemover = {
            worktreePath, conditions, projectPath, routeIdentity, host in
            try await KwtWorktreeClient().remove(
                worktreePath: worktreePath,
                generation: conditions.generation,
                absentSession: conditions.absentSession,
                projectPath: projectPath,
                force: true,
                expectedRouteIdentity: routeIdentity,
                on: host
            )
        },
        kwtWorktreeChangeReader: @escaping KwtWorktreeChangeReader = {
            worktreePath, repository, generation, routeIdentity, host in
            try await KwtWorktreeClient().changes(
                worktreePath: worktreePath,
                expectedRepository: repository,
                expectedGeneration: generation,
                expectedRouteIdentity: routeIdentity,
                on: host
            ).summary
        },
        kwtWorktreeChangesReader: @escaping KwtWorktreeChangesReader = {
            worktreePath, repository, generation, routeIdentity, host in
            try await KwtWorktreeClient().changes(
                worktreePath: worktreePath,
                expectedRepository: repository,
                expectedGeneration: generation,
                expectedRouteIdentity: routeIdentity,
                on: host
            )
        },
        sshRouteIdentityResolver: @escaping SSHRouteIdentityResolver = {
            host in
            try await BlockingTask.runThrowing(priority: .userInitiated) {
                try KwtSSHRouteClient().resolve(host).routeIdentity
            }
        },
        worktreeMutationCoordinator: WorktreeMutationCoordinator = .shared,
        workspaceInventoryStore: WorkspaceInventoryStore = .shared,
        herdrLifecycleCoordinator: HerdrSessionLifecycleCoordinator = .shared,
        zellijSessionKillCoordinator: ZellijSessionKillCoordinator = .shared,
        rexSessionKillCoordinator: RexSessionKillCoordinator = .shared,
        herdrSessionRecordReader:
        @escaping HerdrSessionRecordReading = { name, host, arguments in
            await BlockingTask.runToCompletion(priority: .userInitiated) {
                HerdrSessionLifecycleClient().record(
                    named: name,
                    on: host,
                    sshConnectionArguments: arguments
                )
            }
        },
        herdrSessionMutator:
        @escaping HerdrSessionMutating = { action, record, host, arguments in
            await BlockingTask.runToCompletion(priority: .userInitiated) {
                let client = HerdrSessionLifecycleClient()
                return switch action {
                case .stop:
                    client.stop(
                        record,
                        on: host,
                        sshConnectionArguments: arguments
                    )
                case .delete:
                    client.delete(
                        record,
                        on: host,
                        sshConnectionArguments: arguments
                    )
                }
            }
        },
        herdrSSHConnectionSnapshotProvider:
        @escaping SSHConnectionSnapshotProvider =
            WorkspaceSceneModel.borrowedConnectionSnapshot,
        kwtBranchLister: @escaping KwtBranchLister = {
            projectPath, host in
            try await KwtWorktreeClient().branches(
                projectPath: projectPath,
                on: host
            )
        },
        kwtPullRequestLister: @escaping KwtPullRequestLister = {
            projectIdentity, host in
            try await KwtPullRequestClient().list(
                projectIdentity: projectIdentity,
                on: host
            )
        },
        kwtPullRequestImporter: @escaping KwtPullRequestImporter = {
            id, projectIdentity, host in
            try await KwtPullRequestClient().importPullRequest(
                id: id,
                projectIdentity: projectIdentity,
                on: host
            )
        },
        kwtProjectRegistration: @escaping KwtProjectRegistration = {
            projectPath, host in
            try await KwtProjectRegistryClient().register(
                projectPath: projectPath,
                on: host
            )
        },
        kwtProjectRecovery: @escaping KwtProjectRecovery = { project, destination, route, host in
            try await KwtProjectRegistryClient().recover(
                project: project, to: destination, expectedRouteIdentity: route, on: host
            )
        },
        kwtProjectRemoval: @escaping KwtProjectRemoval = {
            projectPath, expectedRepository, expectedRegistration,
            routeIdentity, host in
            try await KwtProjectRegistryClient().unregister(
                projectPath: projectPath,
                expectedRepository: expectedRepository,
                expectedRegistration: expectedRegistration,
                expectedRouteIdentity: routeIdentity,
                on: host
            )
        },
        tmuxSessionDiscovery: @escaping TmuxSessionDiscovery = { host in
            let resolver = TmuxBinaryResolver()
            return switch host {
            case .local:
                await Task.detached(priority: .utility) {
                    resolver.discoverSessions()
                }.value
            case let .ssh(info):
                await resolver.discoverSessions(on: info)
            }
        },
        tmuxSessionValidationDiscovery:
        TmuxSessionValidationDiscovery? = { host, arguments in
            let resolver = TmuxBinaryResolver()
            return await WorkspaceSceneModel.runReconnectValidationProbe {
                switch host {
                case .local:
                    resolver.discoverSessions()
                case let .ssh(info):
                    resolver.discoverSessions(
                        on: info,
                        sshConnectionArguments: arguments
                    )
                }
            }
        },
        herdrSessionDiscovery: @escaping HerdrSessionDiscovery = { host in
            await HerdrInventoryClient().discover(on: host)
        },
        backendTerminalDiscovery: @escaping BackendTerminalDiscovery = { host in
            await BackendTerminalInventoryClient().discover(on: host)
        },
        t3CodeDiscovery: @escaping @Sendable (_ hostKey: String, _ host: CommandHost) async
            -> T3CodeDiscoveryResult = {
                hostKey, host in
                await T3CodeHostEndpointManager.shared.discoverThreads(hostKey: hostKey, on: host)
            },
        t3CodeServerSearch: @escaping @Sendable (
            _ query: String,
            _ targets: [(hostID: UUID, hostKey: String, hostName: String)]
        ) async -> T3ServerSearchResult = { query, targets in
            await T3CodeHostEndpointManager.shared.searchThreads(
                query: query,
                targets: targets
            )
        },
        t3CodeThreadSettler: @escaping @Sendable (
            _ hostKey: String,
            _ threadID: String,
            _ expectedEnvironmentID: String
        ) async -> Result<Void, T3CodeSettleError> = { hostKey, threadID, environmentID in
            await T3CodeHostEndpointManager.shared.settleThread(
                hostKey: hostKey,
                threadID: threadID,
                expectedEnvironmentID: environmentID
            )
        },
        t3CodeThreadCreator: @escaping @Sendable (
            _ hostKey: String,
            _ commandHost: CommandHost,
            _ projectID: String?,
            _ workspaceRoot: String?,
            _ title: String?
        ) async -> Result<T3ThreadSummary, T3CodeCreateThreadError> = {
            hostKey, commandHost, projectID, workspaceRoot, title in
            await T3CodeHostEndpointManager.shared.createThread(
                hostKey: hostKey,
                on: commandHost,
                projectID: projectID,
                workspaceRoot: workspaceRoot,
                title: title
            )
        },
        t3SidebarVisibilityProvider: @MainActor () -> SidebarT3ThreadVisibility = {
            SettingsStore.shared.sidebarPreferences.t3ThreadVisibility
        },
        t3SidebarVisibilityPublisher: AnyPublisher<SidebarT3ThreadVisibility, Never>? = nil,
        t3WatchlistStore: T3CodeWatchlistStore = .shared,
        t3WebViewModelFactory: @escaping T3WebViewModelFactory = {
            selection, hostKey, commandHost, title in
            T3ThreadWebViewModel(
                selection: selection,
                hostKey: hostKey,
                commandHost: commandHost,
                title: title
            )
        },
        backendTerminalValidationDiscovery:
        @escaping BackendTerminalValidationDiscovery = { host, kind, arguments in
            await BlockingTask.run(priority: .userInitiated) {
                BackendTerminalInventoryClient().discover(
                    kind, on: host, sshConnectionArguments: arguments
                )
            }
        },
        rexWindowCreation: @escaping RexWindowCreation = { host, request, arguments in
            await BlockingTask.run(priority: .userInitiated) {
                BackendTerminalInventoryClient().createRexWindow(
                    on: host, label: request.label, sessionID: request.sessionID,
                    cwd: request.cwd, sshConnectionArguments: arguments
                )
            }
        },
        rexSessionRenamer: @escaping RexSessionRenamer = { host, sessionID, label, arguments in
            await BlockingTask.run(priority: .userInitiated) {
                BackendTerminalInventoryClient().renameRexSession(
                    on: host, sessionID: sessionID, label: label,
                    sshConnectionArguments: arguments
                )
            }
        },
        rexSessionKiller: @escaping RexSessionKiller = { host, sessionID, arguments in
            await BlockingTask.runToCompletion(priority: .userInitiated) {
                BackendTerminalInventoryClient().killRexSession(
                    on: host, sessionID: sessionID,
                    sshConnectionArguments: arguments
                )
            }
        },
        zellijSessionDiscovery: @escaping ZellijSessionDiscovery = { host in
            await ZellijInventoryClient().discover(on: host)
        },
        kwtSessionClient: KwtSessionClient = KwtSessionClient(),
        savedTmuxSessionRestores: SavedTmuxSessionRestores = .shared,
        zellijSessionValidationDiscovery:
        @escaping ZellijSessionValidationDiscovery = { host, arguments in
            await BlockingTask.run(priority: .utility) {
                ZellijInventoryClient().discover(
                    on: host,
                    sshConnectionArguments: arguments
                )
            }
        },
        zellijSessionKiller:
        @escaping ZellijSessionKilling = { name, host, arguments in
            await BlockingTask.runToCompletion(priority: .userInitiated) {
                ZellijInventoryClient().kill(
                    sessionName: name,
                    on: host,
                    sshConnectionArguments: arguments
                )
            }
        },
        zellijSSHConnectionSnapshotProvider:
        @escaping SSHConnectionSnapshotProvider =
            WorkspaceSceneModel.borrowedConnectionSnapshot,
        presentationSSHConnectionProvider:
        (@MainActor @Sendable (UUID, SSHHostInfo) async throws
            -> KwtSSHConnection)? = nil,
        presentationSSHAcquisitionCoordinator:
        KwtSSHAcquisitionCoordinator = .shared,
        presentationSSHEnvironment: [String: String] =
            ProcessInfo.processInfo.environment,
        herdrSessionValidationDiscovery:
        @escaping HerdrSessionValidationDiscovery = { host, arguments in
            await WorkspaceSceneModel.runReconnectValidationProbe {
                HerdrInventoryClient().discover(
                    on: host,
                    sshConnectionArguments: arguments
                )
            }
        },
        herdrSessionExactProbe: @escaping HerdrSessionExactProbe = {
            name, host, arguments in
            await WorkspaceSceneModel.runReconnectValidationProbe {
                HerdrSessionProbeOutcome.exact(
                    name: name,
                    discovery: HerdrInventoryClient().discover(
                        on: host,
                        sshConnectionArguments: arguments
                    )
                )
            }
        },
        tmuxExactSessionProbe: @escaping TmuxSessionExactProbe = { target in
            await TmuxBinaryResolver().sessionExists(
                name: target.name,
                socketName: target.socketName,
                on: target.host
            )
        },
        tmuxSessionValidationExactProbe:
        TmuxSessionValidationExactProbe? = { target, arguments in
            await WorkspaceSceneModel.runReconnectValidationProbe {
                TmuxBinaryResolver().sessionExists(
                    name: target.name,
                    socketName: target.socketName,
                    on: target.host,
                    sshConnectionArguments: arguments
                )
            }
        },
        tmuxSessionKiller: @escaping ReviewedTmuxSessionKilling = {
            selection, identity, routeIdentity, host in
            try await TmuxSessionKiller().killReviewed(
                selection,
                expectedIdentity: identity,
                expectedRouteIdentity: routeIdentity,
                on: host
            )
        },
        tmuxSessionIdentityReader: @escaping TmuxSessionIdentityReading = {
            selection, host in
            try await TmuxSessionKiller().sessionIdentity(
                selection,
                on: host
            )
        },
        tmuxRoutedSessionIdentityReader:
        @escaping TmuxRoutedSessionIdentityReading = {
            selection, host, arguments in
            try await TmuxSessionKiller().sessionIdentity(
                selection,
                on: host,
                sshConnectionArguments: arguments
            )
        },
        tmuxSessionIdentityReviewer:
        @escaping TmuxSessionIdentityReviewReading = {
            selection, knownIdentity, host in
            try await TmuxSessionKiller().reviewedIdentity(
                selection,
                knownIdentity: knownIdentity,
                on: host
            )
        },
        tmuxSessionStyler: @escaping TmuxSessionStyling = {
            style, selection, identity, host in
            try await TmuxSessionStyler().apply(
                style,
                to: selection,
                expectedIdentity: identity,
                on: host
            )
        },
        tmuxSessionRenamer: @escaping TmuxSessionRenaming = {
            selection, newName, identity, host in
            try await TmuxSessionRenamer().rename(
                selection,
                to: newName,
                expectedIdentity: identity,
                on: host
            )
        },
        tmuxSessionRenameCoordinator: TmuxSessionRenameCoordinator = .shared,
        sidebarOrderDefaults: UserDefaults = .standard,
        pullRequestLinks: PullRequestLinkStore = .shared,
        sshHostProbeRunner: @escaping SSHHostProbeRunner = {
            host, connectionArguments, command in
            let output = AccountCommandRunner(
                loginShellProvider: AccountCommandRunner.loginShell
            ).runRemoteLoginShell(
                host: host,
                connectionArguments: connectionArguments,
                command: command,
                timeout: 10,
                retryPolicy: .idempotent
            )
            return (output.status, output.stdout, output.stderr)
        },
        hostSSHConnectionProvider: HostSSHConnectionProvider? = nil,
        hostSSHSessionProvider: @escaping HostSSHSessionProvider = {
            KwtSSHConnectionSession(host: $0, destination: $1)
        },
        configuredSSHHostsProvider: @escaping () -> [SSHHost] = {
            SettingsStore.shared.sshHosts
        },
        configuredSSHHostsPublisher: AnyPublisher<[SSHHost], Never>? = nil,
        configuredExeHostsProvider: @escaping () -> [ExeConfiguredHost] = {
            ExeVMInventoryStore.shared.hosts
        },
        configuredExeHostsPublisher:
        AnyPublisher<[ExeConfiguredHost], Never>? = nil,
        refreshExeHosts: @escaping () -> Void = {
            _ = ExeVMInventoryStore.shared.refresh()
        },
        startExeHostInventory: @escaping () -> Void = {
            ExeVMInventoryStore.shared.start()
        },
        terminalColorsPublisher:
        AnyPublisher<[UInt: TerminalResolvedColors], Never>? = nil,
        sessionPreviewCoordinator: TmuxSessionPreviewCoordinator? = nil,
        sessionPreviewModePublisher:
        AnyPublisher<SessionPreviewMode, Never>? = nil,
        tmuxSessionActivityController:
        TmuxSessionActivityController? = nil,
        sceneSettings: WorkspaceSceneSettings = .live(),
        localHostID: UUID? = nil,
        overrideSnapshot: WorkspaceSnapshot? = nil,
        createdSessionDiscoveryDelays: [Duration] = [
            .milliseconds(500),
            .seconds(1),
            .seconds(2),
            .seconds(4),
        ],
        kwtEndpointConfirmationTimeout: Duration = .seconds(60),
        deferredTmuxPresentationRetryDelays: [Duration] = [
            .milliseconds(250), .milliseconds(500), .seconds(1), .seconds(2),
            .seconds(4), .seconds(8),
        ],
        tmuxReconnectIntervals: [Duration] = [
            .seconds(1), .seconds(2), .seconds(4), .seconds(8),
            .seconds(16), .seconds(30),
        ],
        tmuxReconnectProbeDeadline: Duration =
            SessionReconnectSupervisor.defaultProbeDeadline,
        tmuxReconnectProbeSleep: @escaping SessionReconnectSupervisor.Sleep =
            SessionReconnectSupervisor.defaultSleep,
        startServices: Bool = false
    ) throws {
        self.database = database
        panelPreferenceStore = PanelPreferenceStore(database: database)
        panelRoutingService = PanelRoutingService(
            preferenceStore: panelPreferenceStore
        )
        self.workspaceConfiguration = workspaceConfiguration
        self.worktreeMutationCoordinator = worktreeMutationCoordinator
        self.workspaceInventoryStore = workspaceInventoryStore
        self.herdrLifecycleCoordinator = herdrLifecycleCoordinator
        self.zellijSessionKillCoordinator = zellijSessionKillCoordinator
        self.herdrSessionRecordReader = herdrSessionRecordReader
        self.herdrSessionMutator = herdrSessionMutator
        self.herdrSSHConnectionSnapshotProvider =
            herdrSSHConnectionSnapshotProvider
        self.sceneSettings = sceneSettings
        self.terminalRuntime = terminalRuntime
        self.kwtInventoryLoader = kwtInventoryLoader
        self.kwtConditionalInventoryLoader = kwtConditionalInventoryLoader
        self.kwtRemoteProvisioner = kwtRemoteProvisioner
        self.kwtRemoteInstaller = kwtRemoteInstaller
        self.kwtWorktreeCreator = kwtWorktreeCreator
        self.kwtWorktreeRemover = kwtWorktreeRemover
        self.kwtForceWorktreeRemover = kwtForceWorktreeRemover
        self.kwtWorktreeChangeReader = kwtWorktreeChangeReader
        self.kwtWorktreeChangesReader = kwtWorktreeChangesReader
        self.sshRouteIdentityResolver = sshRouteIdentityResolver
        self.kwtBranchLister = kwtBranchLister
        self.kwtPullRequestLister = kwtPullRequestLister
        self.kwtPullRequestImporter = kwtPullRequestImporter
        self.kwtProjectRegistration = kwtProjectRegistration
        self.kwtProjectRecovery = kwtProjectRecovery
        self.kwtProjectRemoval = kwtProjectRemoval
        self.tmuxSessionDiscovery = tmuxSessionDiscovery
        self.tmuxSessionValidationDiscovery =
            tmuxSessionValidationDiscovery
        self.tmuxSessionValidationExactProbe =
            tmuxSessionValidationExactProbe
        self.zellijSessionDiscovery = zellijSessionDiscovery
        self.kwtSessionClient = kwtSessionClient
        self.savedTmuxSessionRestores = savedTmuxSessionRestores
        self.backendTerminalDiscovery = backendTerminalDiscovery
        self.t3CodeDiscovery = t3CodeDiscovery
        self.t3CodeServerSearch = t3CodeServerSearch
        self.t3CodeThreadSettler = t3CodeThreadSettler
        self.t3CodeThreadCreator = t3CodeThreadCreator
        t3SidebarVisibility = t3SidebarVisibilityProvider()
        self.t3WatchlistStore = t3WatchlistStore
        self.t3WebViewModelFactory = t3WebViewModelFactory
        watchedT3Threads = t3WatchlistStore.allWatched()
        self.backendTerminalValidationDiscovery = backendTerminalValidationDiscovery
        self.rexWindowCreation = rexWindowCreation
        self.rexSessionRenamer = rexSessionRenamer
        self.rexSessionKiller = rexSessionKiller
        self.rexSessionKillCoordinator = rexSessionKillCoordinator
        self.zellijSessionValidationDiscovery =
            zellijSessionValidationDiscovery
        let zellijExecutableResolver:
            @Sendable (CommandHost, [String])
            -> Result<String, ZellijCommandError> = { host, arguments in
                if let nativeZellijPathProvider {
                    return nativeZellijPathProvider(host)
                }
                return ZellijInventoryClient().resolveExecutable(
                    on: host,
                    sshConnectionArguments: arguments
                )
            }
        self.zellijExecutableResolver = zellijExecutableResolver
        self.zellijSessionKiller = zellijSessionKiller
        self.zellijSSHConnectionSnapshotProvider =
            zellijSSHConnectionSnapshotProvider
        self.presentationSSHConnectionProvider =
            presentationSSHConnectionProvider
        self.rexControlChannelFactory = rexControlChannelFactory
        self.herdrTabChannelFactory = herdrTabChannelFactory
        self.presentationSSHAcquisitionCoordinator =
            presentationSSHAcquisitionCoordinator
        self.presentationSSHEnvironment = presentationSSHEnvironment
        tmuxSessionProbeBroker = TmuxSessionProbeBroker(
            discover: { host in
                let probe = Task.detached(priority: .utility) {
                    await tmuxSessionDiscovery(host)
                }
                return await withTaskCancellationHandler {
                    await probe.value
                } onCancel: {
                    probe.cancel()
                }
            },
            exactProbe: { target in
                let probe = Task.detached(priority: .utility) {
                    await tmuxExactSessionProbe(target)
                }
                return await withTaskCancellationHandler {
                    await probe.value
                } onCancel: {
                    probe.cancel()
                }
            }
        )
        self.tmuxReconnectIntervals = tmuxReconnectIntervals
        self.tmuxReconnectProbeDeadline = tmuxReconnectProbeDeadline
        self.tmuxReconnectProbeSleep = tmuxReconnectProbeSleep
        herdrSessionProbeBroker = HerdrSessionProbeBroker(
            discover: { host in
                let probe = Task.detached(priority: .utility) {
                    await herdrSessionDiscovery(host)
                }
                return await withTaskCancellationHandler {
                    await probe.value
                } onCancel: {
                    probe.cancel()
                }
            }
        )
        self.herdrSessionValidationDiscovery =
            herdrSessionValidationDiscovery
        self.herdrSessionExactProbe = herdrSessionExactProbe
        herdrReconnectSupervisor = SessionReconnectSupervisor(
            intervals: tmuxReconnectIntervals,
            probeDeadline: tmuxReconnectProbeDeadline
        )
        zellijReconnectSupervisor = SessionReconnectSupervisor(
            intervals: tmuxReconnectIntervals,
            probeDeadline: tmuxReconnectProbeDeadline
        )
        backendTerminalReconnectSupervisor = SessionReconnectSupervisor(
            intervals: tmuxReconnectIntervals,
            probeDeadline: tmuxReconnectProbeDeadline
        )
        self.tmuxSessionKiller = tmuxSessionKiller
        self.tmuxSessionIdentityReader = tmuxSessionIdentityReader
        self.tmuxRoutedSessionIdentityReader =
            tmuxRoutedSessionIdentityReader
        self.tmuxSessionIdentityReviewer = tmuxSessionIdentityReviewer
        self.tmuxSessionStyler = tmuxSessionStyler
        self.tmuxSessionRenamer = tmuxSessionRenamer
        self.tmuxSessionRenameCoordinator = tmuxSessionRenameCoordinator
        self.sidebarOrderDefaults = sidebarOrderDefaults
        self.pullRequestLinks = pullRequestLinks
        self.tmuxPresentationStyleProvider =
            tmuxPresentationStyleProvider
        self.activeDisplayCount = activeDisplayCount
        self.sshHostProbeRunner = sshHostProbeRunner
        self.hostSSHConnectionProvider = hostSSHConnectionProvider
        self.hostSSHSessionProvider = hostSSHSessionProvider
        self.createdSessionDiscoveryDelays =
            createdSessionDiscoveryDelays
        self.kwtEndpointConfirmationTimeout = kwtEndpointConfirmationTimeout
        self.deferredTmuxPresentationRetryDelays =
            deferredTmuxPresentationRetryDelays
        self.configuredSSHHostsProvider = configuredSSHHostsProvider
        self.configuredExeHostsProvider = configuredExeHostsProvider
        self.refreshExeHosts = refreshExeHosts
        self.startExeHostInventory = startExeHostInventory
        let terminalCoordinator = TerminalSurfaceCoordinator(
            runtime: terminalRuntime
        )
        terminalCoordinator.applicationShortcutsProvider = {
            SettingsStore.shared.shortcutPreferences.resolved
        }
        self.terminalCoordinator = terminalCoordinator
        tmuxSessionPreviewCoordinator = sessionPreviewCoordinator
            ?? TmuxSessionPreviewCoordinator(
                mode: SettingsStore.shared.sessionPreviewMode,
                snapshotter: TerminalSurfaceSnapshotter()
            )
        self.notificationService = notificationService
        self.tmuxSessionActivityController =
            tmuxSessionActivityController

        var snapshot = try overrideSnapshot ?? database.fetchSessionSnapshot()
        let resolvedLocalHostID = localHostID
            ?? snapshot.hosts.first(where: { $0.kind == .selfHost })?.id
            ?? WorkspaceSceneBootstrap.fallbackLocalHostID
        if !snapshot.hosts.contains(where: { $0.kind == .selfHost }),
           snapshot.host(id: resolvedLocalHostID) == nil {
            snapshot.hosts.insert(
                HostSummary(
                    id: resolvedLocalHostID,
                    configKey: "local",
                    name: LocalHostName.current(),
                    kind: .selfHost,
                    platform: .macOS,
                    preferredTransport: .local,
                    decodedConnectionState: .local
                ),
                at: 0
            )
        }
        if startServices, overrideSnapshot == nil {
            snapshot = ConfiguredHostOverlay.apply(
                configuredSSHHostsProvider(),
                exeHosts: configuredExeHostsProvider(),
                to: snapshot
            )
            tmuxSessionActivityController?.reconcile(
                endpointsByHostID: Self.resolvedEndpoints(of: snapshot)
            )
        }
        self.snapshot = snapshot
        hasOverrideSnapshot = overrideSnapshot != nil
        self.localHostID = resolvedLocalHostID
        workspaceInventoryState = startServices ? .loading : .loaded
        let initialSelection = WorkspaceSelectionResolver.initialSelection(
            in: snapshot,
            localHostID: resolvedLocalHostID
        )
        let initialWorktreeVisibility =
            sceneSettings.worktreeVisibility()
        let normalizedSelection = initialSelection.normalized(
            in: snapshot,
            visibility: initialWorktreeVisibility
        )
        selection = normalizedSelection

        let tmuxResolver = TmuxBinaryResolver()
        let tmuxPathCache = TmuxPathCache(
            resolve: nativeTmuxPathProvider
                ?? tmuxResolver.resolveTmuxBinary
        )
        nativeTmuxSessionCoordinatorBacking = NativeTmuxSessionCoordinator(
            terminalCoordinator: nativeTmuxSurfaceStore
                ?? terminalCoordinator,
            tmuxPathProvider: {
                tmuxPathCache.resolveTmuxBinary()
            },
            localKwtPathProvider: localKwtPathProvider,
            presentationStyleProvider: {
                tmuxPresentationStyleProvider(nil)
            },
            appliesPresentationStyleToExistingSessionsProvider:
            appliesTmuxPresentationStyleToExistingSessionsProvider,
            remoteTmuxPathProvider: remoteTmuxPathProvider,
            previewConnectionProvider: previewSSHConnectionProvider,
            remoteConnectionProvider: { [weak self] hostID, info in
                guard let self else { throw CancellationError() }
                return try await acquirePresentationSSHConnection(
                    hostID: hostID,
                    info: info
                )
            },
            paneSplitter: nativeTmuxPaneSplitter
        )
        nativeTmuxSessionCoordinatorBacking?.onStateChanged = {
            [weak self] handle, state in
            self?.nativeTmuxStateChanged(handle: handle, state: state)
        }
        nativeTmuxSessionCoordinatorBacking?.onSurfaceReady = {
            [weak self] handle in
            self?.tmuxSurfaceBecameReady(handle)
        }
        nativeTmuxSessionCoordinatorBacking?
            .onAttachedSessionIdentityUnavailable = {
                [weak self] handle in
                self?.tmuxAttachedSessionIdentityBecameUnavailable(handle)
            }
        nativeHerdrSessionCoordinatorBacking = NativeHerdrSessionCoordinator(
            terminalCoordinator: nativeHerdrSurfaceStore
                ?? terminalCoordinator,
            herdrPathProvider: { host, arguments in
                if let nativeHerdrPathProvider {
                    return nativeHerdrPathProvider(host)
                }
                return HerdrInventoryClient().resolveExecutable(
                    on: host,
                    sshConnectionArguments: arguments
                )
            },
            previewConnectionProvider: previewSSHConnectionProvider,
            remoteConnectionProvider: { [weak self] hostID, info in
                guard let self else { throw CancellationError() }
                return try await acquirePresentationSSHConnection(
                    hostID: hostID,
                    info: info
                )
            },
            paneSplitCapabilityProvider:
            herdrPaneSplitCapabilityProvider ?? { host, arguments, path, name in
                HerdrInventoryClient().paneSplitCapability(
                    on: host,
                    herdrPath: path,
                    sessionName: name,
                    sshConnectionArguments: arguments
                )
            },
            paneSplitter: herdrPaneSplitter
        )
        nativeHerdrSessionCoordinatorBacking?.onStateChanged = {
            [weak self] handle, state in
            self?.nativeHerdrStateChanged(handle: handle, state: state)
        }
        nativeHerdrSessionCoordinatorBacking?.onSurfaceReady = {
            [weak self] handle in
            guard self?.activeBorrowedHerdrHandle == handle else { return }
            self?.objectWillChange.send()
            if self?.activeBorrowedHerdrRecoveryState != nil {
                self?.prepareActiveBorrowedHerdrSurface()
            }
        }
        nativeZellijSessionCoordinatorBacking = NativeZellijSessionCoordinator(
            terminalCoordinator: nativeZellijSurfaceStore
                ?? terminalCoordinator,
            zellijPathProvider: zellijExecutableResolver,
            previewConnectionProvider: previewSSHConnectionProvider,
            remoteConnectionProvider: { [weak self] hostID, info in
                guard let self else { throw CancellationError() }
                return try await acquirePresentationSSHConnection(
                    hostID: hostID,
                    info: info
                )
            }
        )
        backendTerminalExecutableProvider = nativeBackendTerminalExecutableProvider
            ?? { kind, host, arguments in
                BackendTerminalInventoryClient().resolveExecutable(
                    kind, on: host, sshConnectionArguments: arguments
                )
            }
        backendTerminalSurfaceStore = nativeBackendTerminalSurfaceStore ?? terminalCoordinator
        nativeBackendTerminalCoordinatorBacking = NativeBackendTerminalCoordinator(
            terminalCoordinator: nativeBackendTerminalSurfaceStore
                ?? terminalCoordinator,
            executableProvider: backendTerminalExecutableProvider,
            previewConnectionProvider: previewSSHConnectionProvider,
            remoteConnectionProvider: { [weak self] hostID, info in
                guard let self else { throw CancellationError() }
                return try await acquirePresentationSSHConnection(
                    hostID: hostID,
                    info: info
                )
            }
        )
        nativeBackendTerminalCoordinatorBacking?.onStateChanged = {
            [weak self] handle, state in
            self?.nativeBackendTerminalStateChanged(handle: handle, state: state)
        }
        nativeBackendTerminalCoordinatorBacking?.onSurfaceReady = {
            [weak self] handle in
            guard let self, activeBackendTerminalHandle == handle else { return }
            objectWillChange.send()
            prepareActiveBackendTerminalSurface()
        }
        nativeZellijSessionCoordinatorBacking?.onStateChanged = {
            [weak self] handle, state in
            self?.nativeZellijStateChanged(handle: handle, state: state)
        }
        nativeZellijSessionCoordinatorBacking?.onSurfaceReady = {
            [weak self] handle in
            guard let self, activeBorrowedZellijHandle == handle else { return }
            objectWillChange.send()
            prepareActiveBorrowedZellijSurface()
        }
        activityControllerBacking = ActivityMonitoringController(
            notificationService: notificationService,
            snapshotProvider: { [weak self] in
                self?.snapshot ?? WorkspaceSnapshot.empty
            },
            selectionProvider: { [weak self] in
                self?.selection ?? WorkspaceSelection(
                    selectedHostID: UUID()
                )
            },
            workspaceConfigurationProvider: { [weak self] in
                self?.workspaceConfiguration
                    ?? .defaults()
            },
            persistedSessionRecordsByIDProvider: { [:] },
            defaultIdleThresholdSecondsProvider: { [weak self] in
                self?.defaultIdleThresholdSeconds ?? 30
            },
            isApplicationActiveProvider: { [weak self] in
                self?.isApplicationActive
                    ?? true
            },
            surfaceKeyForIdentityProvider: {
                [weak self] identity in
                self?.terminalCoordinator.surfaceKey(
                    forSurfaceIdentity: identity
                )
            },
            sessionIDForKeyProvider: { _ in nil },
            updateLastOutputAtHandler: {
                [weak self] sessionID, date in
                try self?.database.terminalSessions
                    .updateLastOutputAt(
                        sessionID: sessionID,
                        at: date
                    )
            },
            updateLastViewedAtHandler: {
                [weak self] worktreeID, hostID, date in
                guard let self else { return }
                let wt = self.snapshot.worktree(id: worktreeID)
                let host = self.snapshot.host(id: hostID)
                let hostKey = host?.configKey ?? ""
                let scopedKey = wt?.scopedKey
                    ?? "worktree:\(worktreeID.uuidString)"
                try self.database.presentationState
                    .upsertLastViewedAt(
                        hostID: hostKey,
                        scopedKey: scopedKey,
                        at: date
                    )
            },
            fetchEnrichedSnapshotHandler: { [weak self] in
                guard let self else {
                    return WorkspaceSnapshot.empty
                }
                return try fetchEnrichedSnapshot()
            },
            applySnapshotHandler: { [weak self] snapshot in
                self?.snapshot = snapshot
            },
            renderTrackerDrainProvider: { [weak self] in
                self?.terminalRuntime.renderTracker.drain() ?? [:]
            }
        )
        tmuxSessionActivityCancellable = tmuxSessionActivityController?
            .objectWillChange.sink { [weak self] _ in
                self?.objectWillChange.send()
            }
        observeT3WatchlistChanges()
        rebuildWatchedT3ThreadsByHost()
        applyRuntimeInventoryOverlayIfNeeded()
        terminalColorsCancellable = (terminalColorsPublisher
            ?? terminalRuntime.$resolvedTerminalColorsBySurface
            .eraseToAnyPublisher())
            .dropFirst()
            .sink { [weak self] _ in
                DispatchQueue.main.async { [weak self] in
                    self?.terminalPresentationStyleDidChange()
                }
            }
        let previewModePublisher = sessionPreviewModePublisher
            ?? (sessionPreviewCoordinator == nil
                ? SettingsStore.shared.$sessionPreviewMode
                .eraseToAnyPublisher()
                : nil)
        // Forward panel routing changes to WSM's
        // objectWillChange so SwiftUI picks up state.
        panelRoutingCancellable = panelRoutingService
            .objectWillChange.sink { [weak self] _ in
                self?.objectWillChange.send()
            }
        worktreeMutationCancellable = worktreeMutationCoordinator.events.sink {
            [weak self] event in
            self?.worktreeMutationEvent(event)
        }
        workspaceInventoryCancellable = workspaceInventoryStore
            .snapshotPublisher
            .sink { [weak self] snapshot in
                self?.consumeSharedInventory(snapshot)
            }
        scheduledInventoryRefreshCancellable = workspaceInventoryStore
            .scheduledRefreshPublisher
            .sink { [weak self] in
                self?.scheduledInventoryRefresh()
            }
        publishProtectedTmuxEndpoints()
        herdrLifecycleCancellable = herdrLifecycleCoordinator.events.sink {
            [weak self] event in
            self?.herdrLifecycleEvent(event)
        }
        zellijSessionKillCancellable = zellijSessionKillCoordinator.events.sink {
            [weak self] event in
            self?.zellijSessionKillEvent(event)
        }
        rexSessionKillCancellable = rexSessionKillCoordinator.ended.sink {
            [weak self] key in
            self?.rexSessionEnded(key)
        }
        tmuxSessionRenameCancellable = tmuxSessionRenameCoordinator.renames
            .sink { [weak self] entry in
                self?.applyTmuxSessionRename(entry.rename)
            }
        let quarantinedScopes = Set(
            worktreeMutationCoordinator.quarantinedProjectRemovals.keys
        )
        fencedWorktreeMutationScopes = worktreeMutationCoordinator.scopes
            .subtracting(quarantinedScopes)
        pendingWorktreeRemovals = worktreeMutationCoordinator.pendingRemovals
        let sshHostsPublisher = configuredSSHHostsPublisher
            ?? SettingsStore.shared.$sshHosts.eraseToAnyPublisher()
        let exeHostsPublisher = configuredExeHostsPublisher
            ?? ExeVMInventoryStore.shared.$hosts.eraseToAnyPublisher()
        let sidebarT3VisibilityPublisher = t3SidebarVisibilityPublisher
            ?? SettingsStore.shared.$sidebarPreferences
            .map(\.t3ThreadVisibility)
            .removeDuplicates()
            .dropFirst()
            .eraseToAnyPublisher()
        // Defer post-init work that mutates @Published state to
        // avoid "Publishing changes from within view updates" when
        // @StateObject creates the model during body evaluation.
        DispatchQueue.main.async {
            [
                self,
                sshHostsPublisher,
                exeHostsPublisher,
                previewModePublisher,
                sidebarT3VisibilityPublisher
            ] in
            guard !isShutDown else { return }
            sessionPreviewModeCancellable = previewModePublisher?
                .removeDuplicates()
                .sink { [weak self] mode in
                    self?.sessionPreviewModeDidChange(mode)
                }
            t3SidebarVisibilityCancellable = sidebarT3VisibilityPublisher
                .removeDuplicates()
                .sink { [weak self] visibility in
                    self?.t3SidebarVisibilityDidChange(visibility)
                }
            t3AppearanceCancellable = Publishers.CombineLatest(
                SettingsStore.shared.$t3AppearancePreferences,
                SettingsStore.shared.$interfaceAppearance
            )
            .dropFirst()
            .sink { [weak self] preferences, interfaceAppearance in
                guard let self,
                      !self.isShutDown,
                      !self.retainedT3WebViewModelsByHostKey.isEmpty
                else {
                    return
                }
                let payload = T3DesktopClientSettingsReader.resolvedPayload(
                    preferences: preferences,
                    interfaceAppearance: interfaceAppearance
                )
                for model in retainedT3WebViewModelsByHostKey.values {
                    model.applyAppearance(payload)
                }
            }
            configuredSSHHostsCancellable = sshHostsPublisher.sink {
                [weak self] hosts in
                guard let self, !self.hasOverrideSnapshot else { return }
                let previousHosts = self.snapshot.hosts
                self.snapshot = applyingConfiguredSSHHosts(
                    hosts,
                    exeHosts: configuredExeHostsProvider(),
                    to: self.snapshot
                )
                reconcileT3HostsAfterSnapshotChange(
                    previousHosts: previousHosts,
                    currentHosts: self.snapshot.hosts
                )
            }
            configuredExeHostsCancellable = exeHostsPublisher.sink {
                [weak self] hosts in
                guard let self, !self.hasOverrideSnapshot else { return }
                self.snapshot = applyingConfiguredSSHHosts(
                    configuredSSHHostsProvider(),
                    exeHosts: hosts,
                    to: self.snapshot
                )
            }
            if startServices {
                startExeHostInventory()
                startTmuxSessionDiscovery()
                startHerdrSessionDiscovery()
                startZellijSessionDiscovery()
                startKwtInventory()
                syncTerminalConfig()
                activityController.startOutputFlushLoop()
                subscribeChildExitEvents()
                subscribeAppActivity()
                subscribeDisplayAvailability()
                installShortcutMonitor()
                Task {
                    await notificationService
                        .requestAuthorization()
                }
            } else {
                reconcileInventoryHosts()
            }
        }
    }

    deinit {
        // Cancel Combine subscriptions first so no new events
        // arrive from child controllers during teardown.
        tmuxSessionActivityCancellable?.cancel()
        panelRoutingCancellable?.cancel()
        configuredSSHHostsCancellable?.cancel()
        configuredExeHostsCancellable?.cancel()
        terminalColorsCancellable?.cancel()
        sessionPreviewModeCancellable?.cancel()
        t3AppearanceCancellable?.cancel()
        t3SidebarVisibilityCancellable?.cancel()
        workspaceInventoryCancellable?.cancel()
        scheduledInventoryRefreshCancellable?.cancel()
        let workspaceInventoryStore = workspaceInventoryStore
        let workspaceInventorySubscriberID = workspaceInventorySubscriberID
        Task { @MainActor in
            workspaceInventoryStore.removeSubscriber(
                id: workspaceInventorySubscriberID
            )
        }
        worktreeMutationCancellable?.cancel()
        let mutationCoordinator = worktreeMutationCoordinator
        let mutationParticipantID = worktreeMutationParticipantID
        Task { @MainActor in
            mutationCoordinator.retireProtectedEndpoints(
                for: mutationParticipantID
            )
        }
        herdrLifecycleCancellable?.cancel()
        zellijSessionKillCancellable?.cancel()
        rexSessionKillCancellable?.cancel()
        tmuxSessionRenameCancellable?.cancel()
        herdrDiscoveryTask?.cancel()
        herdrShortcutNavigationTask?.cancel()
        backendTerminalShortcutNavigationTask?.cancel()
        zellijDiscoveryTask?.cancel()
        zellijCreationDiscoveryRetryTask?.cancel()
        zellijCreationDiscoveryRetryTask = nil
        zellijCreationDiscoveryRetryID = nil
        zellijPresentationTask?.cancel()
        zellijRestorationValidationTask?.cancel()
        createdSessionDiscoveryTasks.values.forEach { $0.cancel() }
        herdrLaunchConfirmationTasks.values.forEach { $0.cancel() }
        deferredTmuxPresentationTasks.values.forEach { $0.cancel() }
        tmuxActivityEnrollmentTasks.values.forEach { $0.cancel() }
        childExitCancellable?.cancel()
        appDidBecomeActiveCancellable?.cancel()
        appDidResignActiveCancellable?.cancel()
        screenParametersCancellable?.cancel()
        shortcutMonitor?.uninstall()
        // Nil out controller backings so their deinits run now,
        // cancelling detached tasks that could fire closures
        // against this partially deallocated instance.
        activityControllerBacking = nil
    }

    func beginRestoration(
        _ state: WorkspaceWindowState,
        launchIntent: WorkspaceWindowLaunchIntent? = nil
    ) {
        guard state.navigation != nil || state.tmux != nil
            || state.herdr != nil || state.zellij != nil
            || state.backendTerminal != nil
            || state.t3Thread != nil else { return }
        if let launchIntent {
            pendingRestorationLaunchIntent = launchIntent
        } else if pendingRestoration?.windowID != state.windowID {
            pendingRestorationLaunchIntent = nil
        }
        zellijRestorationRoute = state.zellij.flatMap { descriptor in
            guard let hostSummary = snapshot.hosts.first(where: {
                $0.configKey == descriptor.hostKey
            }),
                let host = CommandHostResolver.resolve(hostSummary),
                Self.supportsZellij(host)
            else { return nil }
            return ZellijRestorationRoute(
                id: UUID(),
                state: state,
                selection: WorkspaceZellijSessionSelection(
                    hostID: hostSummary.id,
                    name: descriptor.sessionName
                ),
                host: host,
                routeIdentity: nil
            )
        }
        pendingRestoration = state
        isWorkspaceRestorationPending = true
        suppressesAutomaticWorktreeSessionOpen = true
        attemptPendingRestoration()
    }

    func cancelPendingRestoration() {
        pendingRestoration = nil
        pendingRestorationLaunchIntent = nil
        isWorkspaceRestorationPending = false
        suppressesAutomaticWorktreeSessionOpen = false
        exactTmuxRestorationProbeTask?.cancel()
        exactTmuxRestorationProbeTask = nil
        exactTmuxRestorationProbeID = nil
        exactTmuxRestorationRefreshPending = false
        herdrRestorationValidationTask?.cancel()
        herdrRestorationValidationTask = nil
        herdrRestorationValidationID = nil
        zellijRestorationValidationTask?.cancel()
        zellijRestorationValidationTask = nil
        zellijRestorationValidationID = nil
        zellijRestorationRoute = nil
        backendTerminalRestorationTask?.cancel()
        backendTerminalRestorationTask = nil
    }

    func restorationState(windowID: UUID) -> WorkspaceWindowState {
        if var pendingRestoration {
            pendingRestoration.windowID = windowID
            return pendingRestoration
        }
        return WorkspaceWindowState.capture(
            windowID: windowID,
            selection: selection,
            activeTmux: activeBorrowedTmuxSelection,
            activeHerdr: activeBorrowedHerdrSelection,
            activeZellij: activeBorrowedZellijSelection,
            activeBackendTerminal: activeBackendTerminalSelection,
            activeT3Thread: activeT3ThreadSelection,
            snapshot: snapshot
        )
    }

    func selectFromUser(_ newSelection: WorkspaceSelection) {
        cancelPendingRestoration()
        cancelPendingHerdrShortcutNavigation()
        cancelPendingBackendTerminalShortcutNavigation()
        invalidateZellijPresentationIntent()
        userNavigationRevision &+= 1
        cancelPendingTmuxPreviewActivations()
        if let worktreeID = newSelection.selectedWorktreeID {
            explicitlyDismissedWorktreePresentationIDs.remove(worktreeID)
        }
        if let directoryID = newSelection.selectedDirectoryWorkspaceID {
            explicitlyDismissedDirectoryPresentationIDs.remove(directoryID)
        }
        selection = newSelection
        attachReplacedWorktreeSessionIfNeeded()
    }

    /// An active presentation keeps the worktree generation it observed even
    /// when inventory replaces the worktree behind the same runtime ID.
    /// Explicitly reselecting that worktree is the user asking for the
    /// canonical target, so attach the replacement session.
    private func attachReplacedWorktreeSessionIfNeeded() {
        guard let active = activeBorrowedTmuxSelection,
              let activeGeneration = active.worktreeGeneration,
              let replacement = WorkspaceSidebarModel.tmuxSessionSelection(
                  for: selection,
                  in: snapshot
              ),
              replacement.worktreeID == active.worktreeID,
              let generation = WorktreeGeneration.canonical(
                  replacement.worktreeGeneration
              ),
              generation != activeGeneration
        else { return }
        invalidateBorrowedTmuxSession(active)
        openBorrowedTmuxSession(replacement)
    }

    func synchronizeSelection(_ newSelection: WorkspaceSelection) {
        guard newSelection != selection else { return }
        invalidateZellijPresentationIntent()
        selection = newSelection
    }

    func cancelPendingZellijPresentation() {
        invalidateZellijPresentationIntent()
    }

    private func invalidateZellijPresentationIntent() {
        zellijPresentationRevision &+= 1
        zellijPresentationTask?.cancel()
        zellijPresentationTask = nil
        zellijPresentationIntent = nil
        releaseSessionsAfterSessionCheck()
    }

    private func applyRestoredSelection(_ restored: WorkspaceSelection) {
        selection = restored
    }

    private func attemptPendingRestoration() {
        guard let pendingRestoration else { return }
        if exactTmuxRestorationProbeTask != nil {
            exactTmuxRestorationRefreshPending = true
            return
        }
        guard herdrRestorationValidationTask == nil,
              zellijRestorationValidationTask == nil,
              backendTerminalRestorationTask == nil else { return }
        switch WorkspaceWindowRestorationResolver.resolve(
            pendingRestoration,
            in: snapshot,
            launchIntent: pendingRestorationLaunchIntent,
            herdrFreshHostIDs: herdrFreshHostIDs,
            zellijFreshHostIDs: zellijFreshHostIDs,
            backendTerminalFreshHostIDs: backendTerminalFreshHostIDs,
            t3ThreadFreshHostIDs: t3ThreadFreshHostIDs,
            pendingHerdrSessions: pendingHerdrSessionSelections
        ) {
        case .invalid:
            cancelPendingRestoration()
        case let .pending(resolvedSelection):
            if let resolvedSelection {
                applyRestoredSelection(resolvedSelection)
            }
        case let .ready(resolvedSelection, presentation):
            switch presentation {
            case let .tmux(tmuxSelection):
                applyRestoredSelection(resolvedSelection)
                _ = presentTmuxSession(
                    tmuxSelection,
                    launchMode: .attach,
                    intent: pendingRestorationLaunchIntent == .openWorktree
                        ? .userInitiated
                        : .restoreOnly
                )
                suppressesAutomaticWorktreeSessionOpen = false
            case let .herdr(herdrSelection):
                beginHerdrRestorationValidation(
                    selection: resolvedSelection,
                    herdrSelection: herdrSelection,
                    expectedState: pendingRestoration
                )
                return
            case let .zellij(zellijSelection):
                beginZellijRestorationValidation(
                    selection: resolvedSelection,
                    zellijSelection: zellijSelection,
                    expectedState: pendingRestoration
                )
                return
            case let .backendTerminal(terminal):
                beginBackendTerminalRestoration(
                    selection: resolvedSelection,
                    terminal: terminal,
                    expectedState: pendingRestoration
                )
                return
            case let .t3Thread(thread):
                applyRestoredSelection(resolvedSelection)
                openT3Thread(thread, isRestoration: true)
            case nil:
                applyRestoredSelection(resolvedSelection)
            }
            self.pendingRestoration = nil
            pendingRestorationLaunchIntent = nil
            isWorkspaceRestorationPending = false
        case let .needsExactTmuxProbe(resolvedSelection, tmuxSelection):
            beginExactTmuxRestorationProbe(
                selection: resolvedSelection,
                tmuxSelection: tmuxSelection,
                expectedState: pendingRestoration
            )
        }
    }

    private func beginHerdrRestorationValidation(
        selection resolvedSelection: WorkspaceSelection,
        herdrSelection: WorkspaceHerdrSessionSelection,
        expectedState: WorkspaceWindowState
    ) {
        guard herdrRestorationValidationTask == nil else { return }
        let validationID = UUID()
        herdrRestorationValidationID = validationID
        herdrRestorationValidationTask = Task { [weak self] in
            guard let self else { return }
            let validation: HerdrSessionValidation
            do {
                validation = try await revalidatedHerdrSession(
                    herdrSelection
                )
            } catch HerdrSessionPresentationError
                .routeChangedDuringValidation {
                cancelHerdrRestorationValidation(
                    validationID,
                    expectedState: expectedState
                )
                return
            } catch {
                retryHerdrRestorationValidation(
                    validationID,
                    expectedState: expectedState,
                    hostID: herdrSelection.hostID
                )
                return
            }
            guard !Task.isCancelled,
                  herdrRestorationValidationID == validationID,
                  pendingRestoration == expectedState
            else { return }
            let currentResolution = WorkspaceWindowRestorationResolver.resolve(
                expectedState,
                in: snapshot,
                herdrFreshHostIDs: herdrFreshHostIDs,
                pendingHerdrSessions: pendingHerdrSessionSelections
            )
            if case .invalid = currentResolution {
                cancelHerdrRestorationValidation(
                    validationID,
                    expectedState: expectedState
                )
                return
            }
            guard case let .ready(
                currentSelection,
                currentPresentation
            ) = currentResolution,
                case let .herdr(currentHerdrSelection) =
                currentPresentation,
                currentSelection == resolvedSelection,
                currentHerdrSelection == herdrSelection,
                validation.session?.name == herdrSelection.name,
                validation.session?.state == .running
            else {
                retryHerdrRestorationValidation(
                    validationID,
                    expectedState: expectedState,
                    hostID: herdrSelection.hostID
                )
                return
            }
            herdrRestorationValidationTask = nil
            herdrRestorationValidationID = nil
            applyRestoredSelection(resolvedSelection)
            guard presentHerdrSession(
                herdrSelection,
                validation: validation
            ) != nil else {
                cancelPendingRestoration()
                return
            }
            pendingRestoration = nil
            isWorkspaceRestorationPending = false
            suppressesAutomaticWorktreeSessionOpen = false
        }
    }

    private func cancelHerdrRestorationValidation(
        _ validationID: UUID,
        expectedState: WorkspaceWindowState
    ) {
        guard herdrRestorationValidationID == validationID else { return }
        herdrRestorationValidationTask = nil
        herdrRestorationValidationID = nil
        guard pendingRestoration == expectedState else { return }
        cancelPendingRestoration()
    }

    private func retryHerdrRestorationValidation(
        _ validationID: UUID,
        expectedState: WorkspaceWindowState,
        hostID: UUID
    ) {
        guard herdrRestorationValidationID == validationID else { return }
        herdrRestorationValidationTask = nil
        herdrRestorationValidationID = nil
        guard pendingRestoration == expectedState else { return }
        herdrFreshHostIDs.remove(hostID)
        scheduleHerdrSessionDiscovery()
    }

    private func beginZellijRestorationValidation(
        selection resolvedSelection: WorkspaceSelection,
        zellijSelection: WorkspaceZellijSessionSelection,
        expectedState: WorkspaceWindowState
    ) {
        guard zellijRestorationValidationTask == nil,
              let hostSummary = snapshot.host(id: zellijSelection.hostID),
              let host = CommandHostResolver.resolve(hostSummary),
              Self.supportsZellij(host)
        else { return }
        let killKey = ZellijSessionKillCoordinator.Key(
            hostID: zellijSelection.hostID,
            sessionName: zellijSelection.name
        )
        if let route = zellijRestorationRoute,
           route.state == expectedState {
            guard route.selection == zellijSelection,
                  route.host == host
            else {
                cancelPendingRestoration()
                return
            }
        } else {
            zellijRestorationRoute = ZellijRestorationRoute(
                id: UUID(),
                state: expectedState,
                selection: zellijSelection,
                host: host,
                routeIdentity: nil
            )
        }
        let validationID = UUID()
        zellijRestorationValidationID = validationID
        zellijRestorationValidationTask = Task { [weak self] in
            guard let self else { return }
            let connection = await zellijConnectionSnapshot(on: host)
            guard !Task.isCancelled,
                  zellijRestorationValidationID == validationID,
                  pendingRestoration == expectedState
            else { return }
            guard snapshot.host(id: zellijSelection.hostID)
                .flatMap(CommandHostResolver.resolve) == host,
                var route = zellijRestorationRoute,
                route.state == expectedState,
                route.selection == zellijSelection,
                route.host == host
            else {
                cancelZellijRestorationValidation(
                    validationID,
                    expectedState: expectedState
                )
                return
            }
            if let frozenRouteIdentity = route.routeIdentity {
                guard frozenRouteIdentity == connection.routeIdentity else {
                    cancelZellijRestorationValidation(
                        validationID,
                        expectedState: expectedState
                    )
                    return
                }
            } else {
                route.routeIdentity = connection.routeIdentity
                zellijRestorationRoute = route
            }
            guard !zellijSessionKillCoordinator.isPending(killKey) else {
                zellijRestorationValidationTask = nil
                zellijRestorationValidationID = nil
                return
            }
            let killRevision = zellijSessionKillCoordinator.revision(
                for: killKey
            )
            let validation = await validatedZellijSession(
                on: host,
                connection: connection
            )
            guard !Task.isCancelled,
                  zellijRestorationValidationID == validationID,
                  pendingRestoration == expectedState
            else { return }
            guard let validation else {
                cancelZellijRestorationValidation(
                    validationID,
                    expectedState: expectedState
                )
                return
            }
            guard snapshot.host(id: zellijSelection.hostID)
                .flatMap(CommandHostResolver.resolve) == host else {
                cancelZellijRestorationValidation(
                    validationID,
                    expectedState: expectedState
                )
                return
            }
            let currentResolution = WorkspaceWindowRestorationResolver.resolve(
                expectedState,
                in: snapshot,
                zellijFreshHostIDs: zellijFreshHostIDs
            )
            guard case let .ready(
                currentSelection,
                currentPresentation
            ) = currentResolution,
                case let .zellij(currentZellijSelection) = currentPresentation,
                currentSelection == resolvedSelection,
                currentZellijSelection == zellijSelection,
                !zellijSessionKillCoordinator.isPending(killKey),
                killRevision
                == zellijSessionKillCoordinator.revision(for: killKey),
                case let .available(names) = validation.result,
                names.contains(zellijSelection.name)
            else {
                retryZellijRestorationValidation(
                    validationID,
                    expectedState: expectedState,
                    hostID: zellijSelection.hostID
                )
                return
            }
            zellijRestorationValidationTask = nil
            zellijRestorationValidationID = nil
            applyRestoredSelection(resolvedSelection)
            guard presentZellijSession(
                zellijSelection,
                validation: validation,
                expectedKillRevision: killRevision
            ) != nil else {
                cancelPendingRestoration()
                return
            }
            pendingRestoration = nil
            isWorkspaceRestorationPending = false
            suppressesAutomaticWorktreeSessionOpen = false
            zellijRestorationRoute = nil
        }
    }

    private func cancelZellijRestorationValidation(
        _ validationID: UUID,
        expectedState: WorkspaceWindowState
    ) {
        guard zellijRestorationValidationID == validationID else { return }
        zellijRestorationValidationTask = nil
        zellijRestorationValidationID = nil
        guard pendingRestoration == expectedState else { return }
        cancelPendingRestoration()
    }

    private func retryZellijRestorationValidation(
        _ validationID: UUID,
        expectedState: WorkspaceWindowState,
        hostID: UUID
    ) {
        guard zellijRestorationValidationID == validationID else { return }
        zellijRestorationValidationTask = nil
        zellijRestorationValidationID = nil
        guard pendingRestoration == expectedState else { return }
        zellijFreshHostIDs.remove(hostID)
        scheduleZellijSessionDiscovery()
    }

    private func beginExactTmuxRestorationProbe(
        selection resolvedSelection: WorkspaceSelection,
        tmuxSelection: WorkspaceTmuxSessionSelection,
        expectedState: WorkspaceWindowState
    ) {
        guard exactTmuxRestorationProbeTask == nil,
              let hostSummary = snapshot.host(id: tmuxSelection.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else { return }
        let probeID = UUID()
        exactTmuxRestorationProbeID = probeID
        exactTmuxRestorationProbeTask = Task { [weak self] in
            defer {
                if self?.exactTmuxRestorationProbeID == probeID {
                    self?.exactTmuxRestorationProbeTask = nil
                    self?.exactTmuxRestorationProbeID = nil
                }
            }
            let expectedAttachIdentity: TmuxSessionIdentity
            do {
                guard let identity = try await self?.tmuxSessionIdentityReader(
                    tmuxSelection,
                    host
                ) else { return }
                expectedAttachIdentity = identity
            } catch {
                self?.retryExactTmuxRestorationAfterProbeCleanupIfNeeded(
                    probeID
                )
                return
            }
            guard !Task.isCancelled,
                  let self,
                  exactTmuxRestorationProbeID == probeID else {
                return
            }
            guard pendingRestoration == expectedState,
                  case let .needsExactTmuxProbe(
                      currentSelection,
                      currentTmuxSelection
                  ) = WorkspaceWindowRestorationResolver.resolve(
                      expectedState,
                      in: snapshot
                  ),
                  let currentHostSummary = snapshot.host(
                      id: tmuxSelection.hostID
                  ),
                  let currentHost = CommandHostResolver.resolve(
                      currentHostSummary
                  )
            else {
                retryExactTmuxRestorationAfterProbeCleanupIfNeeded(probeID)
                return
            }
            guard currentSelection == resolvedSelection,
                  currentTmuxSelection == tmuxSelection,
                  currentHost == host else {
                retryExactTmuxRestorationAfterProbeCleanupIfNeeded(probeID)
                return
            }
            exactTmuxRestorationRefreshPending = false
            applyRestoredSelection(resolvedSelection)
            _ = presentTmuxSession(
                tmuxSelection,
                launchMode: .attach,
                intent: .restoreOnly,
                expectedAttachIdentity: expectedAttachIdentity
            )
            pendingRestoration = nil
            isWorkspaceRestorationPending = false
            suppressesAutomaticWorktreeSessionOpen = false
        }
    }

    private func retryExactTmuxRestorationAfterProbeCleanupIfNeeded(
        _ probeID: UUID
    ) {
        guard exactTmuxRestorationProbeID == probeID,
              exactTmuxRestorationRefreshPending else { return }
        exactTmuxRestorationRefreshPending = false
        Task { @MainActor [weak self] in
            await Task.yield()
            self?.attemptPendingRestoration()
        }
    }

    /// Releases per-window terminal connection resources while preserving the
    /// tmux server sessions they attach to. Called by `WorkspaceWindow` before
    /// the scene model leaves the app-level window registry.
    func shutdown() async {
        guard !isShutDown else { return }
        isShutDown = true
        cancelAllPresentationSSHAcquisitions()
        configuredSSHHostsCancellable?.cancel()
        configuredExeHostsCancellable?.cancel()
        workspaceInventoryCancellable?.cancel()
        scheduledInventoryRefreshCancellable?.cancel()
        workspaceInventoryStore.removeSubscriber(
            id: workspaceInventorySubscriberID
        )
        worktreeMutationCancellable?.cancel()
        worktreeMutationCoordinator.retireProtectedEndpoints(
            for: worktreeMutationParticipantID
        )
        sceneActivityGeneration &+= 1
        userNavigationRevision &+= 1
        alwaysLiveTmuxSurfaceLaunchTask?.cancel()
        alwaysLiveTmuxSurfaceLaunchTask = nil
        alwaysLiveTmuxSurfaceLaunchID = nil
        pendingAlwaysLiveTmuxSurfaceHandles.removeAll()
        pendingAlwaysLiveTmuxSurfaceHandleIDs.removeAll()
        cancelPendingRestoration()
        cancelPendingHerdrShortcutNavigation()
        for detach in tmuxClientDetaches.values {
            detach.cancel()
        }
        tmuxClientDetaches.removeAll()
        for presentation in retainedTmuxPresentations.values {
            presentation.previewPromotionID = nil
            presentation.previewPromotionNavigationRevision = nil
            presentation.previewPromotionTask?.cancel()
            presentation.previewPromotionTask = nil
            presentation.sizingTransitionID = nil
            presentation.pendingSizingActivationNavigationRevision = nil
            presentation.sizingTransitionTask?.cancel()
            presentation.sizingTransitionTask = nil
            tmuxSessionPreviewCoordinator.remove(
                TmuxPresentationKey(presentation.selection).previewKey,
                reason: .close
            )
            cancelTmuxReconnect(presentation)
        }
        tmuxSessionPreviewCoordinator.shutdown()
        releaseAllProtectedTmuxAttachmentScopes()
        retainedTmuxPresentations.removeAll()
        retainedTmuxPresentationKeysByHandle.removeAll()
        pendingRemovalPresentationRestorations.removeAll()
        activeBorrowedTmuxSelection = nil
        activeBorrowedTmuxHandle = nil
        activeBorrowedTmuxLaunchMode = nil
        cancelHerdrReconnect()
        failedHerdrLaunchIntent = nil
        herdrLifecycleAuthorities.removeAll()
        herdrLifecycleCancellable?.cancel()
        zellijSessionKillCancellable?.cancel()
        rexSessionKillCancellable?.cancel()
        tmuxSessionRenameCancellable?.cancel()
        herdrDiscoveryTask?.cancel()
        zellijDiscoveryTask?.cancel()
        zellijCreationDiscoveryRetryTask?.cancel()
        zellijCreationDiscoveryRetryTask = nil
        zellijCreationDiscoveryRetryID = nil
        createdSessionDiscoveryTasks.values.forEach { $0.cancel() }
        createdSessionDiscoveryTasks.removeAll()
        herdrLaunchConfirmationTasks.values.forEach { $0.cancel() }
        herdrLaunchConfirmationTasks.removeAll()
        deferredTmuxPresentationTasks.values.forEach { $0.cancel() }
        deferredTmuxPresentationTasks.removeAll()
        tmuxActivityEnrollmentTasks.values.forEach { $0.cancel() }
        tmuxActivityEnrollmentTasks.removeAll()
        drainingDeferredTmuxPresentationTasks.removeAll()
        exhaustedCreatedTmuxSessionHandles.removeAll()
        endedCreatedTmuxSessionHandles.removeAll()
        confirmedEndedTmuxSessionHandles.removeAll()
        savedTmuxWindowRestoreTasks.values.forEach { $0.cancel() }
        savedTmuxWindowRestoreTasks.removeAll()
        savedTmuxWindowRestores.removeAll()
        savedTmuxSessionListingFailures.removeAll()
        failPendingHerdrLaunchOperations { _ in true }
        invalidateZellijPresentationIntent()
        cancelZellijReconnect()
        zellijKillAuthorities.removeAll()
        rexKillAuthorities.removeAll()
        pendingCreatedZellijSessions.removeAll()
        failedZellijCreationIntent = nil
        suppressedZellijKillPresentations.removeAll()
        activeBorrowedZellijSelection = nil
        activeBorrowedZellijHandle = nil
        backendTerminalDiscoveryTask?.cancel()
        t3CodeDiscoveryTask?.cancel()
        t3CodeDiscoveryTask = nil
        if let t3WatchlistObserver {
            NotificationCenter.default.removeObserver(t3WatchlistObserver)
            self.t3WatchlistObserver = nil
        }
        if let t3SettlementObserver {
            NotificationCenter.default.removeObserver(t3SettlementObserver)
            self.t3SettlementObserver = nil
        }
        backendTerminalRestorationTask?.cancel()
        backendTerminalReconnectSupervisor.cancel()
        activeBackendTerminalSelection = nil
        activeBackendTerminalHandle = nil
        activeT3ThreadSelection = nil
        t3ThreadWebViewModel = nil
        for model in retainedT3WebViewModelsByHostKey.values {
            model.shutdown()
        }
        retainedT3WebViewModelsByHostKey.removeAll()
        rexWindowLaunchTask?.cancel()
        rexWindowLaunchTask = nil
        let rexWindow = activeRexWindow
        activeRexWindow = nil
        await rexWindow?.shutdown()
        await withTaskGroup(of: Void.self) { group in
            if let coordinator = nativeTmuxSessionCoordinatorBacking {
                group.addTask { await coordinator.shutdown() }
            }
            if let coordinator = nativeHerdrSessionCoordinatorBacking {
                group.addTask { await coordinator.shutdown() }
            }
            if let coordinator = nativeZellijSessionCoordinatorBacking {
                group.addTask { await coordinator.shutdown() }
            }
            if let coordinator = nativeBackendTerminalCoordinatorBacking {
                group.addTask { await coordinator.shutdown() }
            }
        }
        hostSSHSession?.cancel()
        hostSSHSession = nil
        hostSSHSessionDestination = nil
        hostSSHSessionOwnerID = nil
        hostSSHSessionSurfaceID = nil
    }

    /// Refreshes the sidebar from provider, kwt, and tmux inventories.
    func refreshWorkspaceInventory() {
        refreshHosts()
        refreshKwtInventory()
    }

    /// Refreshes the sidebar directly from each host's kwt and tmux inventory.
    func refreshKwtInventory() {
        workspaceInventoryStore.refreshAll(
            for: workspaceInventorySubscriberID
        )
        refreshHerdrSessionDiscovery()
        refreshZellijSessionDiscovery()
        refreshSavedTmuxSessions()
    }

    func startKwtInventory() {
        guard !kwtInventoryEnabled else { return }
        kwtInventoryEnabled = true
        reconcileInventoryHosts()
        updateSharedInventorySubscription()
        refreshSavedTmuxSessions()
    }

    func createWorktree(_ request: WorktreeCreateRequest) async throws {
        guard GitBranchName.isValid(request.branchName) else {
            throw KwtWorktreeError.invalidBranchName
        }
        guard let project = snapshot.project(id: request.projectID),
              snapshot.canCreateWorktree(in: project),
              let hostSummary = snapshot.host(id: project.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw KwtWorktreeError.projectUnavailable
        }

        let mutationHostID = project.hostID
        let mutationProjectIdentity = project.scopedKey
        guard !ownsWorktreeMutation else {
            throw KwtWorktreeError.creationInProgress
        }
        ownsWorktreeMutation = true
        guard worktreeMutationCoordinator.acquire(
            hostID: mutationHostID,
            projectIdentity: mutationProjectIdentity
        ) else {
            ownsWorktreeMutation = false
            throw KwtWorktreeError.creationInProgress
        }
        invalidateKwtInventoryRefresh()
        let mutation = kwtMutationPublication(hostID: mutationHostID)
        defer {
            ownsWorktreeMutation = false
            worktreeMutationCoordinator.release(
                hostID: mutationHostID,
                projectIdentity: mutationProjectIdentity
            )
        }

        do {
            try await ensureRemoteKwtForOperation(hostID: project.hostID)
            guard let current = validatedProjectOperationTarget(
                project,
                capturedHost: host
            ) else {
                throw KwtWorktreeError.projectUnavailable
            }
            try await kwtWorktreeCreator(
                request,
                current.project.rootPath,
                current.host
            )
            cancelPendingRestoration()

            let refreshed = try await kwtInventoryLoader(current.host)
            applyAuthoritativeKwtInventory(
                refreshed,
                hostID: current.project.hostID,
                mutation: mutation
            )
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }

        guard let created = snapshot.worktrees.first(where: {
            $0.projectID == project.id && $0.branch == request.branchName
        }) else {
            throw KwtWorktreeError.createdWorktreeMissing(
                branch: request.branchName
            )
        }
        var createdSelection = selection
        createdSelection.select(
            .worktree(created.id),
            in: snapshot,
            visibility: worktreeVisibility
        )
        selectFromUser(createdSelection)
    }

    func branches(
        for projectID: UUID
    ) async throws -> [WorktreeBranchCandidate] {
        guard let project = snapshot.project(id: projectID),
              snapshot.canCreateWorktree(in: project),
              let hostSummary = snapshot.host(id: project.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw KwtWorktreeError.projectUnavailable
        }
        do {
            try await ensureRemoteKwtForOperation(hostID: project.hostID)
            guard let current = validatedProjectOperationTarget(
                project,
                capturedHost: host
            ) else {
                throw KwtWorktreeError.projectUnavailable
            }
            return try await kwtBranchLister(
                current.project.rootPath,
                current.host
            )
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }
    }

    func loadWorktreeChanges(
        _ requested: WorktreeSummary
    ) async throws -> WorktreeFileChanges {
        guard let worktree = snapshot.worktree(id: requested.id),
              !worktree.isStale,
              worktree.hostID == requested.hostID,
              worktree.projectID == requested.projectID,
              WorktreeChangePath.matches(
                  worktree.path, requested.path,
                  usesWindowsPaths: snapshot.host(id: worktree.hostID)?.platform == .windows
              ),
              worktree.generation == requested.generation,
              let capturedHost = snapshot.host(id: worktree.hostID),
              let capturedTarget = CommandHostResolver.resolve(capturedHost)
        else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        do {
            try await ensureRemoteKwtForOperation(hostID: worktree.hostID)
            guard let currentHost = snapshot.host(id: worktree.hostID),
                  currentHost.platform == capturedHost.platform,
                  CommandHostResolver.resolve(currentHost) == capturedTarget
            else {
                throw KwtWorktreeError.worktreeUnavailable
            }
            return try await WorktreeChangesLoaderAuthority.load(
                requested: requested,
                in: snapshot,
                resolveRouteIdentity: { [sshRouteIdentityResolver] host in
                    switch host {
                    case .local:
                        nil
                    case let .ssh(info):
                        try await sshRouteIdentityResolver(info)
                    }
                },
                read: kwtWorktreeChangesReader
            )
        } catch {
            recordKwtUnavailability(error, hostID: worktree.hostID)
            throw error
        }
    }

    func prepareWorktreeRemoval(
        _ worktreeID: UUID,
        refreshSessionIdentity: Bool = false
    ) async throws -> WorktreeRemovalRequest {
        guard let worktree = snapshot.worktree(id: worktreeID),
              let project = snapshot.project(id: worktree.projectID),
              let hostSummary = snapshot.host(id: worktree.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        guard !worktree.isPrimary else {
            throw KwtWorktreeError.primaryWorktreeCannotBeRemoved
        }
        guard snapshot.canRemoveWorktree(worktree) else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        guard let generation = WorktreeGeneration.canonical(
            worktree.generation
        ) else {
            throw KwtWorktreeError.removalIdentityUnavailable
        }
        guard worktree.tmuxAttachMode != .protected
            || worktree.tmuxSocketName != nil
        else {
            throw KwtWorktreeError.removalIdentityUnavailable
        }
        let changeInspection: (
            summary: WorktreeChangeSummary,
            isComplete: Bool
        )
        let routeIdentity: String?
        do {
            try await ensureRemoteKwtForOperation(hostID: project.hostID)
            guard validatedProjectOperationTarget(
                project,
                capturedHost: host
            ) != nil else {
                throw KwtWorktreeError.removalHostChanged
            }
            switch host {
            case .local:
                routeIdentity = nil
            case let .ssh(info):
                routeIdentity = try await sshRouteIdentityResolver(info)
            }
            changeInspection = try await worktreeRemovalChangeInspection(
                worktree.path,
                project.scopedKey,
                generation,
                routeIdentity,
                host
            )
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }

        let sessionKillRequest: TmuxSessionKillRequest?
        if let session = WorkspaceSidebarModel.tmuxSessionSelection(
            for: worktree
        ) {
            if !refreshSessionIdentity,
               session.socketName == nil,
               WorkspaceSidebarModel.canRequestKill(
                   session,
                   in: snapshot,
                   activeSelection: activeBorrowedTmuxSelection,
                   activeSelectionIsConnected:
                   activeBorrowedTmuxSessionIsConnected
               ) {
                sessionKillRequest = try await prepareTmuxSessionKill(session)
            } else {
                do {
                    let review = try await tmuxSessionIdentityReviewer(
                        session,
                        nil,
                        host
                    )
                    sessionKillRequest = TmuxSessionKillRequest(
                        session: session,
                        confirmedHost: hostSummary,
                        serverPID: review.identity.serverPID,
                        sessionID: review.identity.sessionID,
                        sessionCreatedAt: review.identity.createdAt,
                        routeIdentity: review.routeIdentity
                    )
                } catch TmuxSessionKillError.sessionNotRunning {
                    sessionKillRequest = nil
                }
            }
        } else {
            sessionKillRequest = nil
        }
        if let sessionKillRequest,
           sessionKillRequest.routeIdentity != routeIdentity {
            throw KwtWorktreeError.removalHostChanged
        }
        guard validatedProjectOperationTarget(project, capturedHost: host) != nil,
              try await removalRouteIdentityMatches(routeIdentity, on: host)
        else {
            throw KwtWorktreeError.removalHostChanged
        }
        return WorktreeRemovalRequest(
            worktree: worktree,
            project: project,
            confirmedHost: hostSummary,
            routeIdentity: routeIdentity,
            sessionKillRequest: sessionKillRequest,
            changes: changeInspection.summary,
            changeInspectionComplete: changeInspection.isComplete
        )
    }

    func removeWorktree(
        _ request: WorktreeRemovalRequest
    ) async throws {
        guard let requestedWorktree = currentRemovalTarget(for: request) else {
            if currentRemovalTmuxEndpointOwner(for: request) != nil {
                throw KwtWorktreeError.removalTargetChanged
            }
            throw KwtWorktreeError.worktreeUnavailable
        }
        guard let requestedProject = snapshot.project(
            id: requestedWorktree.projectID
        ),
            let hostSummary = snapshot.host(id: requestedWorktree.hostID),
            CommandHostResolver.resolve(hostSummary) != nil
        else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        guard removalRequest(
            request,
            matches: requestedWorktree,
            project: requestedProject
        ) else {
            throw KwtWorktreeError.removalTargetChanged
        }
        guard snapshot.canRemoveWorktree(requestedWorktree) else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        guard removalHostEndpointMatches(request),
              let confirmedHost = CommandHostResolver.resolve(
                  request.confirmedHost
              )
        else {
            throw KwtWorktreeError.removalHostChanged
        }

        let mutationHostID = requestedProject.hostID
        let mutationProjectIdentity = requestedProject.scopedKey
        guard !ownsWorktreeMutation else {
            throw KwtWorktreeError.removalInProgress
        }
        ownsWorktreeMutation = true
        guard worktreeMutationCoordinator.acquire(
            hostID: mutationHostID,
            projectIdentity: mutationProjectIdentity
        ) else {
            ownsWorktreeMutation = false
            throw KwtWorktreeError.removalInProgress
        }
        var removalTombstones:
            Set<WorktreeMutationCoordinator.RemovalTombstone> = []
        var reconciledRestorationTargets:
            Set<WorkspaceTmuxSessionSelection>?
        var requiresWorkspaceReestablishment = false
        var terminatedSession = false
        invalidateKwtInventoryRefresh()
        let mutation = kwtMutationPublication(hostID: mutationHostID)
        defer {
            ownsWorktreeMutation = false
            worktreeMutationCoordinator.release(
                hostID: mutationHostID,
                projectIdentity: mutationProjectIdentity,
                removalTombstones: removalTombstones,
                reconciledRestorationTargets: reconciledRestorationTargets,
                requiresWorkspaceReestablishment:
                requiresWorkspaceReestablishment,
                projectPath: requestedProject.rootPath
            )
        }

        let preflight: KwtHostInventory
        do {
            try await ensureRemoteKwtForOperation(
                hostID: requestedProject.hostID
            )
            guard removalHostEndpointMatches(request) else {
                throw KwtWorktreeError.removalHostChanged
            }
            preflight = try await kwtInventoryLoader(confirmedHost)
        } catch {
            recordKwtUnavailability(
                error,
                hostID: requestedProject.hostID
            )
            throw error
        }
        guard removalHostEndpointMatches(request) else {
            throw KwtWorktreeError.removalHostChanged
        }
        guard try await removalRouteIdentityMatches(
            request.routeIdentity,
            on: confirmedHost
        ) else {
            throw KwtWorktreeError.removalHostChanged
        }
        let preflightTarget = try reconcileRemovalPreflight(
            preflight,
            request: request
        )
        let worktree = preflightTarget?.0 ?? request.worktree
        let project = preflightTarget?.1 ?? requestedProject
        let checkoutAlreadyAbsent = preflightTarget == nil
        guard let generation = worktree.generation else {
            throw KwtWorktreeError.removalTargetChanged
        }
        if !checkoutAlreadyAbsent {
            let currentChangeInspection: (
                summary: WorktreeChangeSummary,
                isComplete: Bool
            )
            do {
                currentChangeInspection = try await
                    worktreeRemovalChangeInspection(
                        worktree.path,
                        project.scopedKey,
                        generation,
                        request.routeIdentity,
                        confirmedHost
                    )
            } catch {
                recordKwtUnavailability(error, hostID: project.hostID)
                throw error
            }
            guard removalHostEndpointMatches(request) else {
                throw KwtWorktreeError.removalHostChanged
            }
            if !currentChangeInspection.isComplete
                || currentChangeInspection.summary.hasUncommittedChanges,
                !request.forceRemoval {
                throw KwtWorktreeError.removalChangesChanged
            }
        }
        let removalTombstone =
            WorktreeMutationCoordinator.RemovalTombstone(
                path: worktree.path,
                generation: generation
            )

        if request.sessionKillRequest == nil,
           let session = WorkspaceSidebarModel.tmuxSessionSelection(
               for: worktree
           ) {
            do {
                _ = try await tmuxSessionIdentityReader(
                    session,
                    confirmedHost
                )
                throw KwtWorktreeError.sessionStartedAfterConfirmation(
                    session: session.name
                )
            } catch TmuxSessionKillError.sessionNotRunning {
                // The confirmation remains accurate.
            }
        }

        worktreeMutationCoordinator.prepareRemoval(
            hostID: mutationHostID,
            projectIdentity: mutationProjectIdentity,
            worktrees: [removalTombstone],
            presentationTargets: Set(
                WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
                    .map { [$0] } ?? []
            )
        )

        do {
            if let sessionKillRequest = request.sessionKillRequest {
                try await killTmuxSession(sessionKillRequest)
                terminatedSession = true
                requiresWorkspaceReestablishment = true
            }
            guard removalHostEndpointMatches(request) else {
                throw KwtWorktreeError.removalHostChanged
            }
            if checkoutAlreadyAbsent {
                guard try await removalRouteIdentityMatches(
                    request.routeIdentity,
                    on: confirmedHost
                ) else {
                    throw KwtWorktreeError.removalHostChanged
                }
            } else {
                do {
                    let remover = request.forceRemoval
                        ? kwtForceWorktreeRemover
                        : kwtWorktreeRemover
                    try await remover(
                        worktree.path,
                        KwtRemovalConditions(
                            generation: generation,
                            absentSession: WorkspaceSidebarModel
                                .tmuxSessionSelection(for: worktree)
                        ),
                        project.rootPath,
                        request.routeIdentity,
                        confirmedHost
                    )
                } catch {
                    let removalError = error
                    requiresWorkspaceReestablishment = terminatedSession
                    let outcome = await classifyFailedRemoval(
                        request,
                        tombstone: removalTombstone,
                        hostID: project.hostID,
                        confirmedHost: confirmedHost,
                        mutation: mutation
                    )
                    reconciledRestorationTargets =
                        outcome.restorationTargets
                    if outcome.identityRemoved {
                        removalTombstones.insert(removalTombstone)
                        requiresWorkspaceReestablishment = false
                    }
                    if outcome.targetChanged {
                        throw KwtWorktreeError.removalTargetChanged
                    }
                    let killedRestorationTarget = terminatedSession
                        ? outcome.restorationTargets?.first
                        : nil
                    let shouldReadChanges: Bool
                    if !request.forceRemoval,
                       let worktreeError = removalError as? KwtWorktreeError,
                       case .removalFailed = worktreeError {
                        shouldReadChanges = true
                    } else {
                        shouldReadChanges = false
                    }
                    let changeInspection: (
                        summary: WorktreeChangeSummary,
                        isComplete: Bool
                    )?
                    if shouldReadChanges {
                        do {
                            changeInspection = try await
                                worktreeRemovalChangeInspection(
                                    worktree.path,
                                    project.scopedKey,
                                    generation,
                                    request.routeIdentity,
                                    confirmedHost
                                )
                        } catch {
                            recordKwtUnavailability(
                                error,
                                hostID: project.hostID
                            )
                            changeInspection = nil
                        }
                    } else {
                        changeInspection = nil
                    }
                    if shouldReadChanges,
                       let changeInspection,
                       removalHostEndpointMatches(request),
                       !terminatedSession || killedRestorationTarget != nil,
                       !changeInspection.isComplete
                       || changeInspection.summary.hasUncommittedChanges {
                        throw KwtWorktreeError.removalChangesChanged
                    }
                    throw removalError
                }
            }
            cancelPendingRestoration()
            removalTombstones.insert(removalTombstone)
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }

        removeWorktreeFromCachedState(
            worktree,
            hostID: project.hostID
        )
        guard !checkoutAlreadyAbsent else { return }

        do {
            let refreshed = try await kwtInventoryLoader(confirmedHost)
            applyAuthoritativeKwtInventory(
                refreshed,
                hostID: project.hostID,
                excludingWorktrees: [
                    KwtSnapshotMerger.removalTombstoneKey(
                        repository: project.scopedKey,
                        path: project.rootPath
                    ): [
                        KwtWorktreeIdentity(
                            path: worktree.path,
                            generation: generation
                        ),
                    ],
                ],
                mutation: mutation
            )
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            kwtInventoryFailuresByHost[project.hostID] =
                "The worktree was removed, but inventory refresh failed: "
                    + error.localizedDescription
            applyInventoryOverlayIfNeeded()
            updateWorkspaceInventoryState()
        }
    }

    func resolveWorktreeRemoval(
        _ request: WorktreeRemovalRequest
    ) async throws -> WorktreeRemovalResult {
        do {
            try await removeWorktree(request)
            return .removed
        } catch {
            guard let recovery = Self.removalRecovery(for: error) else {
                throw error
            }
            guard removalHostEndpointMatches(request) else {
                throw KwtWorktreeError.removalHostChanged
            }
            switch recovery {
            case .refreshSessionIdentity:
                return await .confirmationRequired(
                    try prepareWorktreeRemoval(
                        request.worktree.id,
                        refreshSessionIdentity: true
                    )
                )
            case .reconfirmChangedTarget:
                let updatedRequest = try await prepareCurrentWorktreeRemoval(
                    request
                )
                guard removalConfirmationChanged(
                    from: request,
                    to: updatedRequest
                ) else {
                    throw KwtWorktreeError.removalTargetChanged
                }
                return .confirmationRequired(updatedRequest)
            case .reconfirmStartedSession:
                return await .confirmationRequired(
                    try prepareWorktreeRemoval(request.worktree.id)
                )
            }
        }
    }

    private enum RemovalRecovery {
        case refreshSessionIdentity
        case reconfirmChangedTarget
        case reconfirmStartedSession
    }

    private static func removalRecovery(
        for error: Error
    ) -> RemovalRecovery? {
        switch error {
        case TmuxSessionKillError.sessionChanged,
             TmuxSessionKillError.sessionNotRunning:
            return .refreshSessionIdentity
        case KwtWorktreeError.removalTargetChanged:
            return .reconfirmChangedTarget
        case KwtWorktreeError.removalChangesChanged:
            return .reconfirmChangedTarget
        case KwtWorktreeError.sessionStartedAfterConfirmation:
            return .reconfirmStartedSession
        default:
            return nil
        }
    }

    /// Classifies a failed removal against a freshly loaded inventory so
    /// the caller can decide between tombstoning the removed identity and
    /// requiring a new confirmation. When the refresh confirms a surviving
    /// target, `restorationTargets` carries its current endpoints so every
    /// scene restores against the reconciled state rather than a saved
    /// preflight endpoint. Refresh or reconciliation errors leave both
    /// flags false and the targets `nil` to preserve the original removal
    /// failure and the saved endpoints.
    private func classifyFailedRemoval(
        _ request: WorktreeRemovalRequest,
        tombstone: WorktreeMutationCoordinator.RemovalTombstone,
        hostID: UUID,
        confirmedHost: CommandHost,
        mutation: WorkspaceInventoryStore.MutationPublication?
    ) async -> (
        identityRemoved: Bool,
        targetChanged: Bool,
        restorationTargets: Set<WorkspaceTmuxSessionSelection>?
    ) {
        do {
            let refreshed = try await removalReconciliationInventory(
                on: confirmedHost,
                expectedRouteIdentity: request.routeIdentity
            )
            guard removalHostEndpointMatches(request) else {
                return (false, false, nil)
            }
            do {
                if let (intact, _) = try reconcileRemovalPreflight(
                    refreshed,
                    request: request
                ) {
                    return (false, false, Set(
                        WorkspaceSidebarModel.tmuxSessionSelection(
                            for: intact
                        ).map { [$0] } ?? []
                    ))
                }
                applyAuthoritativeKwtInventory(
                    refreshed,
                    hostID: hostID,
                    excludingWorktrees: [
                        KwtSnapshotMerger.removalTombstoneKey(
                            repository: request.project.scopedKey,
                            path: request.project.rootPath
                        ): [tombstone],
                    ],
                    mutation: mutation
                )
                return (true, false, nil)
            } catch KwtWorktreeError.removalTargetChanged {
                // Survival is judged within the confirmed repository: the
                // identity lives on when its path is still present or when
                // its canonical generation reappears at a new path. The
                // same path or generation under another repository is no
                // longer this removal's target and must not keep stale
                // presentations restorable.
                let generation = WorktreeGeneration.canonical(
                    tombstone.generation
                )
                guard let item = refreshed.projects.first(where: {
                    $0.project.repository == request.project.scopedKey
                }) else {
                    return (true, true, nil)
                }
                // An incomplete worktree list cannot prove removal, but it
                // cannot vouch for a restoration endpoint either.
                guard item.isComplete else {
                    return (false, true, nil)
                }
                let survives = item.worktrees.contains { record in
                    tombstone.matches(
                        path: record.path,
                        generation: record.generation
                    )
                        || (generation != nil
                            && WorktreeGeneration.canonical(
                                record.generation
                            ) == generation)
                }
                guard survives else {
                    return (true, true, nil)
                }
                let target = generation.flatMap { generation in
                    scopedRestorationTarget(
                        generation: generation,
                        hostID: hostID,
                        projectIdentity: request.project.scopedKey
                    )
                }
                return (false, true, Set(target.map { [$0] } ?? []))
            } catch {
                return (false, false, nil)
            }
        } catch KwtSSHLeaseError.routeChanged {
            return (false, true, nil)
        } catch {
            return (false, false, nil)
        }
    }

    /// Resolves the current tmux endpoint for a surviving generation
    /// within the removal's repository scope after the snapshot was
    /// refreshed by reconciliation.
    private func scopedRestorationTarget(
        generation: String,
        hostID: UUID,
        projectIdentity: String
    ) -> WorkspaceTmuxSessionSelection? {
        let projectIDs = Set(
            snapshot.projects.filter {
                $0.hostID == hostID
                    && $0.scopedKey == projectIdentity
            }.map(\.id)
        )
        guard let worktree = snapshot.worktrees.first(where: {
            $0.hostID == hostID
                && projectIDs.contains($0.projectID)
                && WorktreeGeneration.canonical($0.generation) == generation
        }) else { return nil }
        return WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
    }

    private func reconcileRemovalPreflight(
        _ inventory: KwtHostInventory,
        request: WorktreeRemovalRequest
    ) throws -> (WorktreeSummary, ProjectSummary)? {
        let hostID = request.project.hostID
        if let warning = inventory.projectsWarning {
            throw KwtWorktreeError.removalPreflightUnavailable(
                host: request.confirmedHost.name,
                message: warning
            )
        }
        let repositoryItem = inventory.projects.first {
            $0.project.repository == request.project.scopedKey
        }
        let pathItem = inventory.projects.first {
            $0.project.path == request.project.rootPath
        }
        // An incomplete owning repository cannot prove anything about the
        // target, so its failure outranks every identity conclusion below,
        // including a repository/path conflict.
        if let repositoryItem, !repositoryItem.isComplete {
            throw KwtWorktreeError.removalPreflightUnavailable(
                host: request.confirmedHost.name,
                message: repositoryItem.warning
                    ?? "The folder for \(repositoryItem.project.name) is unavailable. Locate it before removing a worktree."
            )
        }
        if let repositoryItem,
           let pathItem,
           repositoryItem.project.repository != pathItem.project.repository {
            applyAuthoritativeKwtInventory(
                inventory,
                hostID: hostID,
                publishToStore: false
            )
            throw KwtWorktreeError.removalTargetChanged
        }
        guard let item = repositoryItem else {
            // A path-only match is a different repository at the confirmed
            // location; an incomplete inventory cannot verify that change.
            if let pathItem, !pathItem.isComplete {
                throw KwtWorktreeError.removalPreflightUnavailable(
                    host: request.confirmedHost.name,
                    message: pathItem.warning
                        ?? "The folder for \(pathItem.project.name) is unavailable. Locate it before removing a worktree."
                )
            }
            applyAuthoritativeKwtInventory(
                inventory,
                hostID: hostID,
                publishToStore: false
            )
            throw KwtWorktreeError.removalTargetChanged
        }
        guard item.project.path == request.project.rootPath else {
            applyAuthoritativeKwtInventory(
                inventory,
                hostID: hostID,
                publishToStore: false
            )
            throw KwtWorktreeError.removalTargetChanged
        }
        guard let record = item.worktrees.first(where: {
            $0.path == request.worktree.path
        }) else {
            let hostWorktrees = inventory.projects.flatMap(\.worktrees)
            if let confirmedGeneration = request.worktree.generation,
               hostWorktrees.contains(where: {
                   $0.generation == confirmedGeneration
               }) {
                applyAuthoritativeKwtInventory(
                    inventory,
                    hostID: hostID,
                    publishToStore: false
                )
                throw KwtWorktreeError.removalTargetChanged
            }
            if hostWorktrees.contains(where: {
                removalTmuxEndpoint(request.worktree, matches: $0)
            }) {
                applyAuthoritativeKwtInventory(
                    inventory,
                    hostID: hostID,
                    publishToStore: false
                )
                throw KwtWorktreeError.removalTargetChanged
            }
            if let incomplete = inventory.projects.first(where: { !$0.isComplete }) {
                throw KwtWorktreeError.removalPreflightUnavailable(
                    host: request.confirmedHost.name,
                    message: incomplete.warning
                        ?? "The folder for \(incomplete.project.name) is unavailable. Locate it before removing a worktree."
                )
            }
            return nil
        }
        applyAuthoritativeKwtInventory(
            inventory,
            hostID: hostID,
            publishToStore: false
        )
        guard let worktree = snapshot.worktree(id: request.worktree.id),
              let project = snapshot.project(id: request.project.id),
              record.repository == request.project.scopedKey,
              record.branch == request.worktree.branch,
              record.isMain == request.worktree.isPrimary,
              let confirmedGeneration = request.worktree.generation,
              record.generation == confirmedGeneration,
              record.sessionName == request.worktree.tmuxSessionName,
              removalRequest(
                  request,
                  matches: worktree,
                  project: project
              )
        else {
            throw KwtWorktreeError.removalTargetChanged
        }
        return (worktree, project)
    }

    private func prepareCurrentWorktreeRemoval(
        _ request: WorktreeRemovalRequest
    ) async throws -> WorktreeRemovalRequest {
        guard let worktree = currentRemovalTarget(for: request)
            ?? currentRemovalTmuxEndpointOwner(for: request)
        else {
            throw KwtWorktreeError.worktreeUnavailable
        }
        return try await prepareWorktreeRemoval(worktree.id)
    }

    private func worktreeRemovalChangeInspection(
        _ worktreePath: String,
        _ repository: String,
        _ generation: String,
        _ routeIdentity: String?,
        _ host: CommandHost
    ) async throws -> (
        summary: WorktreeChangeSummary,
        isComplete: Bool
    ) {
        let inspection: (summary: WorktreeChangeSummary, isComplete: Bool)
        do {
            inspection = try await (
                kwtWorktreeChangeReader(
                    worktreePath,
                    repository,
                    generation,
                    routeIdentity,
                    host
                ),
                true
            )
        } catch let error as KwtWorktreeError {
            guard case let .changeInspectionFailed(
                _, _, code, _, _, _
            ) = error,
                code == "response_too_large"
            else { throw error }
            inspection = (.clean, false)
        }
        guard try await removalRouteIdentityMatches(routeIdentity, on: host) else {
            throw KwtWorktreeError.removalHostChanged
        }
        return inspection
    }

    private func currentRemovalTarget(
        for request: WorktreeRemovalRequest
    ) -> WorktreeSummary? {
        if let generation = WorktreeGeneration.canonical(
            request.worktree.generation
        ) {
            return snapshot.worktrees.first {
                $0.hostID == request.worktree.hostID
                    && $0.projectID == request.project.id
                    && $0.generation == generation
            }
        }
        return snapshot.worktree(id: request.worktree.id)
    }

    private func currentRemovalTmuxEndpointOwner(
        for request: WorktreeRemovalRequest
    ) -> WorktreeSummary? {
        guard let sessionName = request.worktree.tmuxSessionName else {
            return nil
        }
        return snapshot.worktrees.first {
            $0.hostID == request.worktree.hostID
                && $0.projectID == request.project.id
                && $0.tmuxSessionName == sessionName
                && removalTmuxSocket(
                    request.worktree.tmuxSocketName,
                    mode: request.worktree.tmuxAttachMode,
                    matches: $0.tmuxSocketName,
                    candidateMode: $0.tmuxAttachMode
                )
        }
    }

    private func removalTmuxEndpoint(
        _ worktree: WorktreeSummary,
        matches record: KwtWorktreeRecord
    ) -> Bool {
        guard let sessionName = worktree.tmuxSessionName else { return false }
        return record.sessionName == sessionName
            && removalTmuxSocket(
                worktree.tmuxSocketName,
                mode: worktree.tmuxAttachMode,
                matches: record.tmuxSocketName,
                candidateMode: record.tmuxAttachMode
            )
    }

    private func removalTmuxSocket(
        _ confirmedSocket: String?,
        mode: TmuxAttachMode,
        matches candidateSocket: String?,
        candidateMode: TmuxAttachMode
    ) -> Bool {
        guard candidateMode == mode else { return false }
        return candidateSocket == confirmedSocket
            || (mode == .protected
                && confirmedSocket != nil
                && candidateSocket == nil)
    }

    private func removalRequest(
        _ request: WorktreeRemovalRequest,
        matches worktree: WorktreeSummary,
        project: ProjectSummary
    ) -> Bool {
        guard worktree.id == request.worktree.id,
              worktree.hostID == request.worktree.hostID,
              worktree.projectID == request.worktree.projectID,
              worktree.scopedKey == request.worktree.scopedKey,
              worktree.path == request.worktree.path,
              worktree.branch == request.worktree.branch,
              worktree.isPrimary == request.worktree.isPrimary,
              worktree.generation == request.worktree.generation,
              worktree.tmuxSessionName == request.worktree.tmuxSessionName,
              worktree.tmuxSocketName == request.worktree.tmuxSocketName,
              worktree.tmuxAttachMode == request.worktree.tmuxAttachMode,
              project.id == request.project.id,
              project.hostID == request.project.hostID,
              project.scopedKey == request.project.scopedKey,
              project.rootPath == request.project.rootPath
        else { return false }
        guard let killRequest = request.sessionKillRequest else { return true }
        return killRequest.session.hostID == worktree.hostID
            && killRequest.session.name == worktree.tmuxSessionName
            && killRequest.session.worktreeID == worktree.id
            && killRequest.session.workspacePath == worktree.path
            && killRequest.session.socketName == worktree.tmuxSocketName
            && killRequest.session.tmuxAttachMode == worktree.tmuxAttachMode
    }

    private func removalConfirmationChanged(
        from request: WorktreeRemovalRequest,
        to updatedRequest: WorktreeRemovalRequest
    ) -> Bool {
        !removalRequest(
            request,
            matches: updatedRequest.worktree,
            project: updatedRequest.project
        ) || updatedRequest.routeIdentity != request.routeIdentity
            || updatedRequest.sessionKillRequest != request.sessionKillRequest
            || updatedRequest.changes != request.changes
            || updatedRequest.changeInspectionComplete
            != request.changeInspectionComplete
    }

    private func removalHostEndpointMatches(
        _ request: WorktreeRemovalRequest
    ) -> Bool {
        guard request.confirmedHost.id == request.worktree.hostID,
              let currentSummary = snapshot.host(
                  id: request.worktree.hostID
              ),
              let currentHost = CommandHostResolver.resolve(currentSummary),
              let confirmedHost = CommandHostResolver.resolve(
                  request.confirmedHost
              )
        else {
            return false
        }
        return currentHost == confirmedHost
    }

    private func removalRouteIdentityMatches(
        _ expectedRouteIdentity: String?,
        on host: CommandHost
    ) async throws -> Bool {
        switch host {
        case .local:
            return expectedRouteIdentity == nil
        case let .ssh(info):
            return try await sshRouteIdentityResolver(info)
                == expectedRouteIdentity
        }
    }

    private func removeWorktreeFromCachedState(
        _ worktree: WorktreeSummary,
        hostID: UUID
    ) {
        closeRetainedTmuxPresentations(forWorktreeIDs: [worktree.id])
        explicitlyDismissedWorktreePresentationIDs.remove(worktree.id)
        if let inventory = kwtInventoriesByHost[hostID] {
            kwtInventoriesByHost[hostID] =
                inventory.removingWorktree(atPath: worktree.path)
        }
        snapshot.worktrees.removeAll { $0.id == worktree.id }
        snapshot.sessions.removeAll { $0.worktreeID == worktree.id }
        applyInventoryOverlayIfNeeded()
        let removalSelection = Self.selectionAfterWorktreeRemoval(
            selection,
            in: snapshot,
            visibility: worktreeVisibility
        )
        synchronizeSelection(removalSelection)
        updateWorkspaceInventoryState()
    }

    static func selectionAfterWorktreeRemoval(
        _ current: WorkspaceSelection,
        in snapshot: WorkspaceSnapshot,
        visibility: WorktreeVisibility
    ) -> WorkspaceSelection {
        current.normalized(
            in: snapshot,
            visibility: visibility
        )
    }

    private func recordKwtUnavailability(
        _ error: Error,
        hostID: UUID
    ) {
        guard isRemoteKwtUnavailable(error, hostID: hostID) else { return }
        markRemoteKwtUnavailable(hostID: hostID)
    }

    private func markRemoteKwtUnavailable(hostID: UUID) {
        kwtAvailabilityByHost[hostID] = false
        kwtInventoryFailuresByHost.removeValue(forKey: hostID)
        applyInventoryOverlayIfNeeded()
        updateWorkspaceInventoryState()
    }

    func pullRequests(
        for projectID: UUID
    ) async throws -> [PullRequestCandidate] {
        guard let project = snapshot.project(id: projectID),
              snapshot.canImportPullRequest(in: project),
              let hostSummary = snapshot.host(id: project.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw KwtPullRequestError.projectUnavailable
        }
        do {
            try await ensureRemoteKwtForOperation(hostID: project.hostID)
            guard let current = validatedProjectOperationTarget(
                project,
                capturedHost: host
            ) else {
                throw KwtPullRequestError.projectUnavailable
            }
            return try await kwtPullRequestLister(
                current.project.scopedKey,
                current.host
            )
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }
    }

    func importPullRequest(
        _ request: PullRequestImportRequest
    ) async throws {
        guard let project = snapshot.project(id: request.projectID),
              snapshot.canImportPullRequest(in: project),
              let hostSummary = snapshot.host(id: project.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw KwtPullRequestError.projectUnavailable
        }

        let mutationHostID = project.hostID
        let mutationProjectIdentity = project.scopedKey
        guard !ownsWorktreeMutation else {
            throw KwtPullRequestError.importInProgress
        }
        ownsWorktreeMutation = true
        guard worktreeMutationCoordinator.acquire(
            hostID: mutationHostID,
            projectIdentity: mutationProjectIdentity
        ) else {
            ownsWorktreeMutation = false
            throw KwtPullRequestError.importInProgress
        }
        invalidateKwtInventoryRefresh()
        let mutation = kwtMutationPublication(hostID: mutationHostID)
        defer {
            ownsWorktreeMutation = false
            worktreeMutationCoordinator.release(
                hostID: mutationHostID,
                projectIdentity: mutationProjectIdentity
            )
        }

        let operation: (
            result: KwtPullRequestImportResult,
            project: ProjectSummary,
            host: CommandHost
        )
        do {
            try await ensureRemoteKwtForOperation(hostID: project.hostID)
            guard let current = validatedProjectOperationTarget(
                project,
                capturedHost: host
            ) else {
                throw KwtPullRequestError.projectUnavailable
            }
            let result = try await kwtPullRequestImporter(
                request.pullRequestID,
                current.project.scopedKey,
                current.host
            )
            operation = (result, current.project, current.host)
            cancelPendingRestoration()
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            throw error
        }

        kwtAvailabilityByHost[operation.project.hostID] = true
        var refreshedSuccessfully = false
        var listedGeneration: String?
        do {
            let refreshed = try await kwtInventoryLoader(operation.host)
            // Read this before cached rows fill in for listings that failed.
            listedGeneration = refreshed.projects.lazy
                .flatMap(\.worktrees)
                .first {
                    self.normalizedWorkspacePath($0.path)
                        == self.normalizedWorkspacePath(operation.result.workspace.path)
                }?.generation
            applyAuthoritativeKwtInventory(
                refreshed,
                hostID: operation.project.hostID,
                publish: false,
                publishToStore: false
            )
            refreshedSuccessfully = true
        } catch {
            recordKwtUnavailability(
                error,
                hostID: operation.project.hostID
            )
            kwtInventoryFailuresByHost[operation.project.hostID] =
                error.localizedDescription
        }

        let mergedInventory = mergeImportedWorkspace(
            operation.result.workspace,
            project: operation.project,
            listedGeneration: listedGeneration
        )
        applyAuthoritativeKwtInventory(
            mergedInventory,
            hostID: operation.project.hostID,
            mutation: mutation,
            recordsSuccessfulLoad: refreshedSuccessfully
        )
        annotateImportedPullRequest(
            operation.result.pullRequest,
            workspace: operation.result.workspace,
            hostID: operation.project.hostID
        )
        updateWorkspaceInventoryState()

        guard let importedWorktree = snapshot.worktrees.first(where: {
            $0.hostID == operation.project.hostID
                && normalizedWorkspacePath($0.path)
                == normalizedWorkspacePath(operation.result.workspace.path)
        }) else {
            throw KwtPullRequestError.importedWorkspaceMissing(
                path: operation.result.workspace.path
            )
        }
        var importedSelection = selection
        importedSelection.select(
            .worktree(importedWorktree.id),
            in: snapshot,
            visibility: worktreeVisibility
        )
        selectFromUser(importedSelection)
    }

    private func mergeImportedWorkspace(
        _ workspace: PullRequestWorkspace,
        project: ProjectSummary,
        listedGeneration: String?
    ) -> KwtHostInventory {
        var inventory = kwtInventoriesByHost[project.hostID]
            ?? inventoryHosts[project.hostID].flatMap {
                workspaceInventoryStore.snapshot.kwtByHost[$0]?.inventory
            }
            ?? kwtInventoryFromSnapshot(hostID: project.hostID)
        let projectIndex = inventory.projects.firstIndex {
            $0.project.repository == project.scopedKey
                || normalizedWorkspacePath($0.project.path)
                == normalizedWorkspacePath(project.rootPath)
        }
        let worktree = KwtWorktreeRecord(
            path: workspace.path,
            branch: workspace.branch,
            commitHash: "",
            isMain: false,
            createdAt: nil,
            generation: workspace.generation,
            repository: workspace.repository,
            sessionName: workspace.sessionName,
            tmuxSocketName: workspace.tmuxSocketName,
            tmuxAttachMode: workspace.tmuxAttachMode
        )
        if let projectIndex {
            if let worktreeIndex = inventory.projects[
                projectIndex
            ].worktrees.firstIndex(where: {
                normalizedWorkspacePath($0.path)
                    == normalizedWorkspacePath(workspace.path)
            }) {
                inventory.projects[projectIndex].worktrees[
                    worktreeIndex
                ].sessionName = workspace.sessionName
                // A generation listed after the import is newer than its response;
                // a cached one may describe an earlier checkout at this path.
                if listedGeneration == nil, let generation = workspace.generation {
                    inventory.projects[projectIndex].worktrees[
                        worktreeIndex
                    ].generation = generation
                }
                inventory.projects[projectIndex].worktrees[
                    worktreeIndex
                ].tmuxSocketName = workspace.tmuxSocketName
                inventory.projects[projectIndex].worktrees[
                    worktreeIndex
                ].tmuxAttachMode = workspace.tmuxAttachMode
            } else {
                inventory.projects[projectIndex].worktrees.append(worktree)
            }
        } else {
            inventory.projects.append(KwtProjectInventory(
                project: KwtProjectRecord(
                    repository: project.scopedKey,
                    name: project.name,
                    path: project.rootPath,
                    lastTouched: nil,
                    registrationFingerprint:
                    project.registrationFingerprint
                ),
                worktrees: [worktree],
                warning: nil
            ))
        }
        kwtInventoriesByHost[project.hostID] = inventory
        return inventory
    }

    private func kwtInventoryFromSnapshot(hostID: UUID) -> KwtHostInventory {
        let projects = snapshot.projects.filter {
            $0.hostID == hostID && !$0.isSynthesized
        }.map { project in
            KwtProjectInventory(
                project: KwtProjectRecord(
                    repository: project.scopedKey,
                    name: project.name,
                    path: project.rootPath,
                    lastTouched: nil,
                    registrationFingerprint:
                    project.registrationFingerprint
                ),
                worktrees: snapshot.worktrees.filter {
                    $0.hostID == hostID && $0.projectID == project.id
                }.map { worktree in
                    KwtWorktreeRecord(
                        path: worktree.path,
                        branch: worktree.branch,
                        commitHash: "",
                        isMain: worktree.isPrimary,
                        createdAt: worktree.createdAt,
                        generation: worktree.generation,
                        repository: project.scopedKey,
                        sessionName: worktree.tmuxSessionName ?? "",
                        tmuxSocketName: worktree.tmuxSocketName,
                        tmuxAttachMode: worktree.tmuxAttachMode
                    )
                },
                warning: nil
            )
        }
        return KwtHostInventory(
            projects: projects,
            directoryWorkspaces: snapshot.directoryWorkspaces
                .filter { $0.hostID == hostID }
                .map(KwtDirectoryWorkspaceRecord.init)
        )
    }

    private func annotateImportedPullRequest(
        _ pullRequest: PullRequestCandidate,
        workspace: PullRequestWorkspace,
        hostID: UUID
    ) {
        guard let index = snapshot.worktrees.firstIndex(where: {
            $0.hostID == hostID
                && normalizedWorkspacePath($0.path)
                == normalizedWorkspacePath(workspace.path)
        }) else { return }
        // The refresh can already show a different checkout at this path.
        if let generation = workspace.generation,
           snapshot.worktrees[index].generation != generation {
            return
        }
        snapshot.worktrees[index].linkedPullRequestNumber =
            pullRequest.number
        snapshot.worktrees[index].pullRequestTitle = pullRequest.title
        snapshot.worktrees[index].pullRequestURL = pullRequest.url
        snapshot.worktrees[index].pullRequestState = pullRequest.isDraft
            ? .draft
            : PRState(rawValue: pullRequest.state)
        // Without an identity from the import, a saved link could belong to a
        // stale or replacement checkout, so it stays with this snapshot only.
        if workspace.generation != nil,
           let key = WorktreeFlagKey.resolve(
               worktreeID: snapshot.worktrees[index].id,
               in: snapshot
           ) {
            pullRequestLinks.record(pullRequest.url, for: key)
        }
    }

    private func normalizedWorkspacePath(_ path: String) -> String {
        URL(fileURLWithPath: path).standardizedFileURL.path
    }

    private func reconcileInventoryHosts() {
        guard !isApplyingInventoryOverlay else { return }
        let resolved = Dictionary(
            uniqueKeysWithValues: snapshot.hosts.compactMap { host in
                CommandHostResolver.resolve(host).map { (host.id, $0) }
            }
        )
        guard resolved != inventoryHosts else {
            updateSharedInventorySubscription()
            applyInventoryOverlayIfNeeded()
            return
        }

        let invalidatedHostIDs = Set(inventoryHosts.compactMap {
            hostID, previousHost in
            resolved[hostID] != previousHost ? hostID : nil
        })
        invalidateAlwaysLiveTmuxPresentations(for: invalidatedHostIDs)
        let retainedHostIDs = Set(resolved.compactMap { hostID, target in
            inventoryHosts[hostID] == target ? hostID : nil
        })
        let retainedHerdrHostIDs = Set(resolved.compactMap { hostID, target in
            inventoryHosts[hostID] == target && Self.supportsHerdr(target)
                ? hostID
                : nil
        })
        let retainedZellijHostIDs = Set(resolved.compactMap { hostID, target in
            inventoryHosts[hostID] == target && Self.supportsZellij(target)
                ? hostID
                : nil
        })
        for (hostID, previousHost) in inventoryHosts
            where resolved[hostID] != previousHost
            && Self.supportsHerdr(previousHost) {
            herdrSessionProbeBroker.invalidateSessions(on: previousHost)
        }
        kwtInventoriesByHost = kwtInventoriesByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        kwtAvailabilityByHost = kwtAvailabilityByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        kwtInventoryFailuresByHost = kwtInventoryFailuresByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        tmuxSessionsByHost = tmuxSessionsByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        tmuxReachabilityByHost = tmuxReachabilityByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        tmuxLastSeenByHost = tmuxLastSeenByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        tmuxDiscoveryFailuresByHost = tmuxDiscoveryFailuresByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        latestTmuxDiscoveryObservationByHost =
            latestTmuxDiscoveryObservationByHost.filter {
                retainedHostIDs.contains($0.key)
            }
        tmuxFreshHostIDs.formIntersection(retainedHostIDs)
        herdrSessionsByHost = herdrSessionsByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        herdrAvailabilityByHost = herdrAvailabilityByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        herdrDiscoveryFailuresByHost = herdrDiscoveryFailuresByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        herdrFreshHostIDs.formIntersection(retainedHerdrHostIDs)
        for (hostID, target) in resolved where !Self.supportsHerdr(target) {
            herdrSessionsByHost[hostID] = []
        }
        zellijSessionsByHost = zellijSessionsByHost.filter {
            retainedZellijHostIDs.contains($0.key)
        }
        zellijAvailabilityByHost = zellijAvailabilityByHost.filter {
            retainedZellijHostIDs.contains($0.key)
        }
        zellijDiscoveryFailuresByHost = zellijDiscoveryFailuresByHost.filter {
            retainedZellijHostIDs.contains($0.key)
        }
        zellijFreshHostIDs.formIntersection(retainedZellijHostIDs)
        for (hostID, target) in resolved where !Self.supportsZellij(target) {
            zellijSessionsByHost[hostID] = []
        }
        savedTmuxSessionsByHost = savedTmuxSessionsByHost.filter {
            retainedHostIDs.contains($0.key)
        }
        inventoryHosts = resolved
        appliedKwtInventoryRevisions = appliedKwtInventoryRevisions.filter {
            resolved[$0.key.hostID] == $0.key.commandHost
        }
        appliedKwtObservationRevisions =
            appliedKwtObservationRevisions.filter {
                resolved[$0.key.hostID] == $0.key.commandHost
            }
        appliedTmuxInventoryRevisions =
            appliedTmuxInventoryRevisions.filter {
                resolved[$0.key.hostID] == $0.key.commandHost
            }
        appliedTmuxObservationRevisions =
            appliedTmuxObservationRevisions.filter {
                resolved[$0.key.hostID] == $0.key.commandHost
            }
        updateSharedInventorySubscription()
        backendTerminalsByHost = backendTerminalsByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        t3CatalogByHost = t3CatalogByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        t3ProjectsByHost = t3ProjectsByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        t3AvailableHostIDs.formIntersection(retainedHerdrHostIDs)
        t3AvailabilityByHost = t3AvailabilityByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        rebuildWatchedT3ThreadsByHost()
        rexAvailabilityByHost = rexAvailabilityByHost.filter {
            retainedHerdrHostIDs.contains($0.key)
        }
        backendTerminalDiscoveryFailuresByHost =
            backendTerminalDiscoveryFailuresByHost.filter {
                retainedHerdrHostIDs.contains($0.key)
            }
        backendTerminalFreshHostIDs.formIntersection(retainedHerdrHostIDs)
        applyInventoryOverlayIfNeeded()
        scheduleHerdrSessionDiscovery()
        scheduleZellijSessionDiscovery()
        refreshSavedTmuxSessions()
    }

    private func applyInventoryOverlayIfNeeded() {
        let overlaid = applyingCachedInventories(to: snapshot)
        if overlaid != snapshot {
            isApplyingInventoryOverlay = true
            snapshot = overlaid
            isApplyingInventoryOverlay = false
        }
        attemptPendingRestoration()
    }

    private func applyRuntimeInventoryOverlayIfNeeded(hostID: UUID? = nil) {
        if let hostID {
            applyHostInventoryOverlayIfNeeded(
                hostID: hostID,
                includeKwtInventory: false
            )
            return
        }
        let overlaid = HostInventoryOverlay.applyRuntimeSessions(
            tmuxSessionsByHost: tmuxSessionsByHost,
            herdrSessionsByHost: herdrSessionsByHost,
            backendTerminalsByHost: backendTerminalsByHost,
            t3ThreadsByHost: t3ThreadsByHost,
            t3AvailabilityByHost: t3AvailabilityByHost,
            t3ProjectsByHost: t3ProjectsByHost,
            zellijSessionsByHost: zellijSessionsByHost,
            herdrAvailabilityByHost: herdrAvailabilityByHost,
            zellijAvailabilityByHost: zellijAvailabilityByHost,
            savedTmuxSessionsByHost: savedTmuxSessionsByHost,
            rexAvailabilityByHost: rexAvailabilityByHost,
            tmuxReachabilityByHost: tmuxReachabilityByHost,
            tmuxLastSeenByHost: tmuxLastSeenByHost,
            tmuxAuthoritativeHostIDs: tmuxFreshHostIDs,
            to: snapshot
        )
        if overlaid != snapshot {
            isApplyingInventoryOverlay = true
            snapshot = overlaid
            isApplyingInventoryOverlay = false
        }
        attemptPendingRestoration()
    }

    private func applyHostInventoryOverlayIfNeeded(
        hostID: UUID,
        includeKwtInventory: Bool
    ) {
        let overlaid = HostInventoryOverlay.apply(
            kwtInventoriesByHost: includeKwtInventory
                ? hostScopedValue(kwtInventoriesByHost, hostID: hostID)
                : [:],
            kwtAvailabilityByHost: hostScopedValue(
                kwtAvailabilityByHost,
                hostID: hostID
            ),
            tmuxSessionsByHost: hostScopedValue(
                tmuxSessionsByHost,
                hostID: hostID
            ),
            herdrSessionsByHost: hostScopedValue(
                herdrSessionsByHost,
                hostID: hostID
            ),
            backendTerminalsByHost: hostScopedValue(
                backendTerminalsByHost,
                hostID: hostID
            ),
            t3ThreadsByHost: hostScopedValue(
                t3ThreadsByHost,
                hostID: hostID
            ),
            t3AvailabilityByHost: hostScopedValue(
                t3AvailabilityByHost,
                hostID: hostID
            ),
            t3ProjectsByHost: hostScopedValue(
                t3ProjectsByHost,
                hostID: hostID
            ),
            zellijSessionsByHost: hostScopedValue(
                zellijSessionsByHost,
                hostID: hostID
            ),
            herdrAvailabilityByHost: hostScopedValue(
                herdrAvailabilityByHost,
                hostID: hostID
            ),
            zellijAvailabilityByHost: hostScopedValue(
                zellijAvailabilityByHost,
                hostID: hostID
            ),
            savedTmuxSessionsByHost: hostScopedValue(
                savedTmuxSessionsByHost,
                hostID: hostID
            ),
            rexAvailabilityByHost: hostScopedValue(
                rexAvailabilityByHost,
                hostID: hostID
            ),
            tmuxReachabilityByHost: hostScopedValue(
                tmuxReachabilityByHost,
                hostID: hostID
            ),
            tmuxLastSeenByHost: hostScopedValue(
                tmuxLastSeenByHost,
                hostID: hostID
            ),
            tmuxAuthoritativeHostIDs: tmuxFreshHostIDs.intersection([hostID]),
            to: snapshot
        )
        if overlaid != snapshot {
            isApplyingInventoryOverlay = true
            snapshot = overlaid
            isApplyingInventoryOverlay = false
        }
        attemptPendingRestoration()
    }

    private func hostScopedValue<Value>(
        _ values: [UUID: Value],
        hostID: UUID
    ) -> [UUID: Value] {
        guard let value = values[hostID] else { return [:] }
        return [hostID: value]
    }

    private func updateSharedInventorySubscription() {
        guard !isShutDown else { return }
        let configuredHosts = Dictionary(
            (configuredSSHHostsProvider()
                + configuredExeHostsProvider().map(\.sshHost))
                .map { ($0.configKey, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let registrations = inventoryHosts.map { hostID, commandHost in
            let provisioningHost: SSHHost? = {
                guard case .ssh = commandHost,
                      let summary = snapshot.host(id: hostID),
                      let host = configuredHosts[summary.configKey],
                      host.platform == .macOS || host.platform == .linux
                else { return nil }
                return host
            }()
            return WorkspaceInventoryStore.HostRegistration(
                hostID: hostID,
                commandHost: commandHost,
                provisioningHost: provisioningHost
            )
        }
        workspaceInventoryStore.updateSubscriber(
            id: workspaceInventorySubscriberID,
            registrations: registrations,
            wantsKwt: kwtInventoryEnabled,
            wantsTmux: tmuxDiscoveryEnabled
        )
        consumeSharedInventory(workspaceInventoryStore.snapshot)
    }

    private func consumeSharedInventory(
        _ shared: WorkspaceInventoryStore.Snapshot
    ) {
        guard !isShutDown, !isConsumingSharedInventory else { return }
        isConsumingSharedInventory = true
        defer { isConsumingSharedInventory = false }
        var successfulKwtHosts: [(UUID, CommandHost, KwtHostInventory)] = []
        var successfulTmuxHostIDs: Set<UUID> = []
        // A listing whose kwt pass failed still lists every default-server
        // session, so renames follow it even though kwt rows stay retained.
        var partialTmuxHostIDs: Set<UUID> = []
        var updatedKwtHostIDs: Set<UUID> = []
        var updatedHostIDs: Set<UUID> = []

        for (hostID, commandHost) in inventoryHosts {
            let applicationKey = SharedInventoryApplicationKey(
                hostID: hostID,
                commandHost: commandHost
            )
            if kwtInventoryEnabled,
               let entry = shared.kwtByHost[commandHost] {
                if entry.inventoryRevision
                    > appliedKwtInventoryRevisions[
                        applicationKey,
                        default: 0
                    ],
                    let inventory = entry.inventory {
                    appliedKwtInventoryRevisions[applicationKey] =
                        entry.inventoryRevision
                    let recordsSuccessfulLoad = entry.isFresh
                        && {
                            if case .loaded = entry.state {
                                return true
                            }
                            return false
                        }()
                    applyAuthoritativeKwtInventory(
                        inventory,
                        hostID: hostID,
                        publish: false,
                        publishToStore: false,
                        recordsSuccessfulLoad: recordsSuccessfulLoad
                    )
                    updatedKwtHostIDs.insert(hostID)
                    updatedHostIDs.insert(hostID)
                    if recordsSuccessfulLoad {
                        successfulKwtHosts.append((
                            hostID,
                            commandHost,
                            inventory
                        ))
                    }
                }
                if entry.observationRevision
                    > appliedKwtObservationRevisions[
                        applicationKey,
                        default: 0
                    ] {
                    appliedKwtObservationRevisions[applicationKey] =
                        entry.observationRevision
                    switch entry.state {
                    case .idle, .loading, .loaded:
                        break
                    case .provisioningFailed:
                        updatedHostIDs.insert(hostID)
                        kwtAvailabilityByHost[hostID] = false
                        kwtInventoryFailuresByHost.removeValue(
                            forKey: hostID
                        )
                    case let .failed(error):
                        if isRemoteKwtUnavailable(error, hostID: hostID) {
                            updatedHostIDs.insert(hostID)
                            kwtAvailabilityByHost[hostID] = false
                            kwtInventoryFailuresByHost.removeValue(
                                forKey: hostID
                            )
                        } else {
                            kwtInventoryFailuresByHost[hostID] =
                                error.localizedDescription
                        }
                    }
                }
            }

            if tmuxDiscoveryEnabled,
               let entry = shared.tmuxByHost[commandHost] {
                if entry.inventoryRevision
                    > appliedTmuxInventoryRevisions[
                        applicationKey,
                        default: 0
                    ],
                    let sessions = entry.sessions {
                    appliedTmuxInventoryRevisions[applicationKey] =
                        entry.inventoryRevision
                    if let status = entry.kwtFailureStatus {
                        // Seed retained rows for scenes joining a partial cache.
                        // Keep its warning even while the next refresh is loading.
                        tmuxSessionsByHost[hostID] = sessions.map(\.summary)
                        applyTmuxDiscoveryResult(
                            .failure(.kwtDiscoveryFailed(
                                sessions: sessions.filter { $0.socketName == nil },
                                status: status
                            )),
                            hostID: hostID,
                            publish: false
                        )
                        partialTmuxHostIDs.insert(hostID)
                    } else {
                        applyTmuxDiscoveryResult(
                            .success(sessions),
                            hostID: hostID,
                            publish: false
                        )
                        successfulTmuxHostIDs.insert(hostID)
                    }
                    updatedHostIDs.insert(hostID)
                }
                if entry.observationRevision
                    > appliedTmuxObservationRevisions[
                        applicationKey,
                        default: 0
                    ] {
                    appliedTmuxObservationRevisions[applicationKey] =
                        entry.observationRevision
                    _ = beginTmuxDiscoveryObservation(hostID: hostID)
                    if case let .failed(error) = entry.state {
                        updatedHostIDs.insert(hostID)
                        applyTmuxDiscoveryResult(
                            .failure(error),
                            hostID: hostID,
                            publish: false
                        )
                    }
                }
            }
        }

        applySharedInventoryProgress(shared)
        // Loading/progress publications carry no new rows. Reapply only the
        // hosts that changed, leaving successful-observation callbacks below
        // intact even when the returned inventory is equal to the cache.
        for hostID in updatedHostIDs {
            applyHostInventoryOverlayIfNeeded(
                hostID: hostID,
                includeKwtInventory: updatedKwtHostIDs.contains(hostID)
            )
        }
        if updatedHostIDs.isEmpty {
            attemptPendingRestoration()
        }
        for (hostID, commandHost, inventory) in successfulKwtHosts {
            reconcileRetainedTmuxPresentations(
                afterAuthoritativeInventoryFor: hostID
            )
            resolveQuarantinedProjectRemovals(
                after: inventory,
                hostID: hostID,
                sourceHost: commandHost
            )
        }
        if !successfulTmuxHostIDs.isEmpty {
            applyDeferredTmuxPresentationsIfReady()
            for hostID in successfulTmuxHostIDs {
                followTmuxRenames(hostID: hostID)
                reconcileAlwaysLiveTmuxPresentations(hostID: hostID)
            }
        }
        for hostID in partialTmuxHostIDs {
            followTmuxRenames(hostID: hostID)
        }
        updateWorkspaceInventoryState()
        if let hostID = activeBorrowedTmuxHandle?.hostID,
           updatedHostIDs.contains(hostID) {
            refreshShownTmuxSession()
        }
    }

    private func applySharedInventoryProgress(
        _ shared: WorkspaceInventoryStore.Snapshot
    ) {
        let commandHosts = Set(inventoryHosts.values)
        if kwtInventoryEnabled {
            let entries = commandHosts.map { shared.kwtByHost[$0] }
            isKwtInventoryLoading = entries.contains { entry in
                guard let entry else { return true }
                switch entry.state {
                case .idle, .loading:
                    return true
                case .loaded:
                    // Provisional rows are not a completed refresh.
                    return !entry.isFresh
                case .failed, .provisioningFailed:
                    return false
                }
            }
            inventoryRefreshProgress.kwtCompleted =
                !isKwtInventoryLoading
        }
        if tmuxDiscoveryEnabled {
            let entries = commandHosts.map { shared.tmuxByHost[$0] }
            isTmuxDiscoveryLoading = entries.contains { entry in
                guard let entry else { return true }
                if case .idle = entry.state {
                    return true
                }
                if case .loading = entry.state {
                    return true
                }
                return false
            }
            inventoryRefreshProgress.tmuxCompleted =
                !isTmuxDiscoveryLoading
        }
    }

    private func kwtMutationPublication(
        hostID: UUID
    ) -> WorkspaceInventoryStore.MutationPublication? {
        inventoryHosts[hostID].map {
            .init(
                hostID: hostID,
                host: $0,
                epoch: workspaceInventoryStore.kwtMutationEpoch(on: $0)
            )
        }
    }

    private func scheduleKwtInventory() {
        guard kwtInventoryEnabled,
              !ownsWorktreeMutation else { return }
        workspaceInventoryStore.refreshKwt(
            for: workspaceInventorySubscriberID
        )
    }

    private func invalidateKwtInventoryRefresh() {
        isKwtInventoryLoading = false
        inventoryRefreshProgress.kwtCompleted = false
        updateWorkspaceInventoryState()
    }

    private func worktreeMutationEvent(
        _ event: WorktreeMutationCoordinator.Event
    ) {
        switch event.phase {
        case .began:
            fencedWorktreeMutationScopes.insert(event.scope)
        case .willRemove:
            pendingWorktreeRemovals[event.scope, default: []]
                .formUnion(event.removalTombstones)
            retainPresentationsForFailedRemoval(event)
            return
        case .registered:
            return
        case .quarantined:
            fencedWorktreeMutationScopes.remove(event.scope)
        case .ended:
            if !worktreeMutationCoordinator.scopes.contains(event.scope) {
                fencedWorktreeMutationScopes.remove(event.scope)
            }
            pendingWorktreeRemovals.removeValue(forKey: event.scope)
            let pendingRestoration =
                pendingRemovalPresentationRestorations.removeValue(
                    forKey: event.scope
                )
            if !event.allowsRemovalRestoration, !event.removesProject {
                dismissSelectedWorktreePresentation(in: event.scope)
            }
            if event.removesProject {
                applyProjectRemoval(
                    scope: event.scope,
                    projectPath: event.projectPath
                )
            } else if !event.removalTombstones.isEmpty {
                applyRemovalTombstones(
                    event.removalTombstones,
                    scope: event.scope
                )
            } else if let pendingRestoration {
                if event.allowsRemovalRestoration {
                    adoptReconciledRestorationTargets(
                        event.reconciledRestorationTargets,
                        scope: event.scope
                    )
                    restorePresentationsAfterFailedRemoval(
                        pendingRestoration,
                        reconciledTargets: event.reconciledRestorationTargets,
                        requiresWorkspaceReestablishment:
                        event.requiresWorkspaceReestablishment
                    )
                } else {
                    explicitlyDismissedWorktreePresentationIDs.formUnion(
                        pendingRestoration.values.compactMap {
                            $0.selection.worktreeID
                        }
                    )
                }
            }
            if !event.removesProject {
                retryProtectedTmuxAttachments(after: event.scope)
            }
        }
        guard inventoryHosts[event.scope.hostID] != nil else { return }
        applySharedInventoryProgress(workspaceInventoryStore.snapshot)
        updateWorkspaceInventoryState()
    }

    private func retryProtectedTmuxAttachments(
        after scope: WorktreeMutationCoordinator.Scope
    ) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            let presentations = retainedTmuxPresentations.values.filter {
                protectedTmuxAttachmentScope(for: $0) == scope
                    && pendingProtectedTmuxAttachmentScopesByHandle[
                        $0.handle.id
                    ] == scope
            }
            for presentation in presentations {
                guard acquireProtectedTmuxAttachmentScopeIfNeeded(
                    for: presentation
                ) else { continue }
                _ = protectedTmuxSurface(handle: presentation.handle)
            }
        }
    }

    /// Removes the project a completed removal named, using the shared
    /// cache's rule: two non-empty identities compare by identity, and when
    /// either side is legacy-empty only the removed project's path applies.
    private func applyProjectRemoval(
        scope: WorktreeMutationCoordinator.Scope,
        projectPath: String?
    ) {
        let removedPath = projectPath.map(normalizedWorkspacePath)
        func removes(repository: String, path: String) -> Bool {
            let samePath = removedPath.map {
                normalizedWorkspacePath(path) == $0
            }
            if !scope.projectIdentity.isEmpty, !repository.isEmpty {
                return repository == scope.projectIdentity
                    && samePath != false
            }
            return samePath == true
        }
        if var inventory = kwtInventoriesByHost[scope.hostID] {
            inventory.projects.removeAll {
                removes(repository: $0.project.repository, path: $0.project.path)
            }
            kwtInventoriesByHost[scope.hostID] = inventory
        }
        let projectIDs = Set(snapshot.projects.compactMap { project in
            project.hostID == scope.hostID
                && removes(repository: project.scopedKey, path: project.rootPath)
                ? project.id : nil
        })
        let worktreeIDs = Set(snapshot.worktrees.compactMap { worktree in
            projectIDs.contains(worktree.projectID) ? worktree.id : nil
        })
        closeRetainedTmuxPresentations(forWorktreeIDs: worktreeIDs)
        explicitlyDismissedWorktreePresentationIDs.subtract(worktreeIDs)
        snapshot.sessions.removeAll { session in
            session.worktreeID.map(worktreeIDs.contains) == true
        }
        snapshot.worktrees.removeAll { worktreeIDs.contains($0.id) }
        snapshot.projects.removeAll { projectIDs.contains($0.id) }
        applyInventoryOverlayIfNeeded()
        selection = selection.normalized(
            in: snapshot,
            visibility: worktreeVisibility
        )
        updateWorkspaceInventoryState()
    }

    private func herdrLifecycleEvent(
        _ event: HerdrSessionLifecycleCoordinator.Event
    ) {
        let selection = WorkspaceHerdrSessionSelection(
            hostID: event.operation.key.hostID,
            name: event.operation.key.sessionName
        )
        switch event.phase {
        case .began:
            herdrFreshHostIDs.remove(selection.hostID)
            invalidateHerdrProbe(for: selection.hostID)
            objectWillChange.send()
        case .willStop:
            guard event.operation.kind == .stop,
                  activeBorrowedHerdrSelection == selection else { return }
            suppressedHerdrStops[event.operation.id] = SuppressedHerdrStop(
                selection: selection,
                reconnectContext: activeHerdrReconnectContext
            )
            herdrReconnectSupervisor.cancel()
            activeBorrowedHerdrRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
        case .succeeded:
            suppressedHerdrStops.removeValue(forKey: event.operation.id)
            switch event.operation.kind {
            case .create, .restart:
                refreshHerdrInventory(
                    hostID: selection.hostID
                )
            case .stop, .delete:
                applyHerdrLifecycleSuccess(
                    event.operation,
                    selection: selection
                )
            }
        case .failed:
            switch event.operation.kind {
            case .create, .restart:
                refreshHerdrInventory(
                    hostID: selection.hostID
                )
            case .stop, .delete:
                let suppressed = suppressedHerdrStops[event.operation.id]
                Task { [weak self] in
                    await self?.reconcileFailedHerdrLifecycle(
                        event.operation,
                        suppressed: suppressed
                    )
                }
            }
        }
    }

    private func zellijSessionKillEvent(
        _ event: ZellijSessionKillCoordinator.Event
    ) {
        let selection = WorkspaceZellijSessionSelection(
            hostID: event.operation.key.hostID,
            name: event.operation.key.sessionName
        )
        switch event.phase {
        case .began:
            let activePresentationHost = activeZellijReconnectContext?.host
                ?? snapshot.host(id: selection.hostID)
                .flatMap(CommandHostResolver.resolve)
            let restoresActivePresentation =
                activeBorrowedZellijSelection == selection
                    && activePresentationHost == event.operation.host
                    && (!event.operation.host.isRemote
                        || activeZellijReconnectContext?.routeIdentity
                        == event.operation.connectionCacheKey.routeIdentity)
            let presentationIntent = zellijPresentationIntent.flatMap {
                $0.selection == selection
                    && $0.navigationRevision == userNavigationRevision
                    && $0.host == event.operation.host
                    ? $0
                    : nil
            }
            guard restoresActivePresentation || presentationIntent != nil,
                  let host = presentationIntent?.host
                  ?? activePresentationHost
            else {
                return
            }
            suppressedZellijKillPresentations[event.operation.id] = .init(
                selection: selection,
                navigationRevision: userNavigationRevision,
                host: host,
                restoresActivePresentation: restoresActivePresentation,
                presentationIntent: presentationIntent
            )
            if restoresActivePresentation {
                closeBorrowedZellijSession(selection)
            }
        case .succeeded:
            suppressedZellijKillPresentations.removeValue(
                forKey: event.operation.id
            )
            zellijDiscoveryGeneration += 1
            zellijDiscoveryTask?.cancel()
            zellijDiscoveryTask = nil
            if zellijPresentationIntent?.selection == selection {
                invalidateZellijPresentationIntent()
            }
            let activePresentationHost = activeZellijReconnectContext?.host
                ?? snapshot.host(id: selection.hostID)
                .flatMap(CommandHostResolver.resolve)
            let activePresentationMatchesOperation =
                activeBorrowedZellijSelection == selection
                    && activePresentationHost == event.operation.host
                    && (!event.operation.host.isRemote
                        || activeZellijReconnectContext?.routeIdentity
                        == event.operation.connectionCacheKey.routeIdentity)
            if activePresentationMatchesOperation {
                closeBorrowedZellijSession(selection)
            } else if let route = zellijRestorationRoute,
                      route.selection == selection,
                      route.host == event.operation.host,
                      let routeIdentity = route.routeIdentity,
                      routeIdentity
                      == event.operation.connectionCacheKey.routeIdentity {
                cancelPendingRestoration()
            }
            let sessions = zellijSessionsByHost[selection.hostID]
                ?? snapshot.host(id: selection.hostID)?.zellijSessions
                ?? []
            let fence = ZellijSuccessfulKillFence(
                killRevision: zellijSessionKillCoordinator.revision(
                    for: event.operation.key
                ),
                presentationRevision: zellijPresentationRevision,
                discoveryGeneration: zellijDiscoveryGeneration,
                activeHandleID: activeBorrowedZellijSelection == selection
                    ? activeBorrowedZellijHandle?.id
                    : nil,
                presentationIntentID: zellijPresentationIntent?.selection
                    == selection
                    ? zellijPresentationIntent?.id
                    : nil,
                pendingCreationHandleIDs: Set(
                    pendingCreatedZellijSessions.compactMap { handleID, pending in
                        pending == selection ? handleID : nil
                    }
                ),
                sessions: sessions,
                restorationRouteID: zellijRestorationRoute?.id
            )
            Task { [weak self] in
                await self?.reconcileSuccessfulZellijKill(
                    event.operation,
                    selection: selection,
                    fence: fence
                )
            }
        case .failed:
            let suppressed = suppressedZellijKillPresentations.removeValue(
                forKey: event.operation.id
            )
            let pendingIntent = zellijPresentationIntent.flatMap {
                $0.selection == selection
                    && $0.navigationRevision == userNavigationRevision
                    ? $0
                    : nil
            }
            let resumableIntent = pendingIntent
                ?? suppressed?.presentationIntent
            let resumesValidation = resumableIntent.map {
                $0.selection == selection
                    && $0.navigationRevision == userNavigationRevision
                    && $0.revision == zellijPresentationRevision
                    && snapshot.host(id: selection.hostID)
                    .flatMap(CommandHostResolver.resolve) == $0.host
                    && activeBorrowedTmuxSelection == nil
                    && activeBorrowedHerdrSelection == nil
                    && (activeBorrowedZellijSelection == nil
                        || activeBorrowedZellijSelection == selection)
            } ?? false
            let restoresSuppressedPresentation =
                suppressed?.selection == selection
                    && suppressed?.navigationRevision == userNavigationRevision
                    && suppressed?.restoresActivePresentation == true
                    && snapshot.host(id: selection.hostID)
                    .flatMap(CommandHostResolver.resolve) == suppressed?.host
                    && activeBorrowedTmuxSelection == nil
                    && activeBorrowedHerdrSelection == nil
                    && activeBorrowedZellijSelection == nil
            if resumesValidation || restoresSuppressedPresentation {
                validateAndPresentZellijSession(selection)
                return
            }
            if let restoration = pendingRestoration?.zellij,
               let host = snapshot.host(id: selection.hostID),
               restoration.hostKey == host.configKey,
               restoration.sessionName == selection.name {
                if let route = zellijRestorationRoute,
                   CommandHostResolver.resolve(host) != route.host {
                    cancelPendingRestoration()
                    return
                }
                attemptPendingRestoration()
            }
        }
    }

    private func reconcileSuccessfulZellijKill(
        _ operation: ZellijSessionKillCoordinator.Operation,
        selection: WorkspaceZellijSessionSelection,
        fence: ZellijSuccessfulKillFence
    ) async {
        guard !isShutDown,
              let hostSummary = snapshot.host(id: selection.hostID),
              CommandHostResolver.resolve(hostSummary) == operation.host
        else {
            resumeZellijRouteAfterIgnoredKill(selection)
            return
        }
        let connection = await zellijConnectionSnapshot(on: operation.host)
        guard !Task.isCancelled, !isShutDown,
              let currentHostSummary = snapshot.host(id: selection.hostID),
              CommandHostResolver.resolve(currentHostSummary)
              == operation.host,
              connection.cacheKey == operation.connectionCacheKey
        else {
            resumeZellijRouteAfterIgnoredKill(selection)
            return
        }
        let activeHandleID = activeBorrowedZellijSelection == selection
            ? activeBorrowedZellijHandle?.id
            : nil
        let presentationIntentID = zellijPresentationIntent?.selection
            == selection
            ? zellijPresentationIntent?.id
            : nil
        let pendingCreationHandleIDs = Set(
            pendingCreatedZellijSessions.compactMap { handleID, pending in
                pending == selection ? handleID : nil
            }
        )
        let sessions = zellijSessionsByHost[selection.hostID]
            ?? snapshot.host(id: selection.hostID)?.zellijSessions
            ?? []
        if let restorationRouteID = fence.restorationRouteID,
           let route = zellijRestorationRoute,
           route.id == restorationRouteID,
           route.selection == selection,
           route.host == operation.host,
           route.routeIdentity == nil
           || route.routeIdentity
           == operation.connectionCacheKey.routeIdentity {
            cancelPendingRestoration()
        }
        let statePredatesKill =
            fence.killRevision
                == zellijSessionKillCoordinator.revision(for: operation.key)
                && fence.presentationRevision == zellijPresentationRevision
                && fence.discoveryGeneration == zellijDiscoveryGeneration
                && fence.activeHandleID == activeHandleID
                && fence.presentationIntentID == presentationIntentID
                && fence.pendingCreationHandleIDs
                == pendingCreationHandleIDs
                && fence.sessions == sessions
        guard statePredatesKill else {
            if fence.presentationIntentID != nil,
               zellijPresentationIntent?.id == fence.presentationIntentID {
                invalidateZellijPresentationIntent()
            }
            zellijFreshHostIDs.remove(selection.hostID)
            scheduleZellijSessionDiscovery()
            return
        }
        if zellijPresentationIntent?.selection == selection {
            invalidateZellijPresentationIntent()
        }
        zellijFreshHostIDs.remove(selection.hostID)
        pendingCreatedZellijSessions = pendingCreatedZellijSessions.filter {
            $0.value != selection
        }
        if failedZellijCreationIntent == selection {
            failedZellijCreationIntent = nil
        }
        if activeBorrowedZellijSelection == selection {
            closeBorrowedZellijSession(selection)
        }
        zellijSessionsByHost[selection.hostID] = sessions.filter {
            $0.name != selection.name
        }
        applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
        updateWorkspaceInventoryState()
        scheduleZellijSessionDiscovery()
    }

    private func resumeZellijRouteAfterIgnoredKill(
        _ selection: WorkspaceZellijSessionSelection
    ) {
        zellijFreshHostIDs.remove(selection.hostID)
        scheduleZellijSessionDiscovery()
        let currentHost = snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve)
        if let intent = zellijPresentationIntent,
           intent.selection == selection,
           intent.navigationRevision == userNavigationRevision,
           intent.revision == zellijPresentationRevision,
           intent.host == currentHost,
           activeBorrowedTmuxSelection == nil,
           activeBorrowedHerdrSelection == nil,
           activeBorrowedZellijSelection == nil {
            validateAndPresentZellijSession(selection)
            return
        }
        if let restorationState = pendingRestoration,
           restorationState.zellij?.sessionName == selection.name,
           let route = zellijRestorationRoute,
           route.state == restorationState,
           route.selection == selection,
           route.host == currentHost {
            attemptPendingRestoration()
        }
    }

    private func refreshHerdrInventory(
        hostID: UUID
    ) {
        guard !isShutDown else { return }
        objectWillChange.send()
        invalidateHerdrProbe(for: hostID)
        scheduleHerdrSessionDiscovery()
    }

    private func applyHerdrLifecycleSuccess(
        _ operation: HerdrSessionLifecycleCoordinator.Operation,
        selection target: WorkspaceHerdrSessionSelection
    ) {
        let wasActive = activeBorrowedHerdrSelection == target
        if wasActive {
            closeBorrowedHerdrSession(target)
        }
        var sessions = snapshot.host(id: target.hostID)?.herdrSessions ?? []
        switch operation.kind {
        case .stop:
            if let index = sessions.firstIndex(where: {
                $0.name == target.name
            }) {
                sessions[index].state = .stopped
            }
        case .delete:
            sessions.removeAll { $0.name == target.name }
        case .create, .restart:
            return
        }
        herdrSessionsByHost[target.hostID] = sessions
        herdrAvailabilityByHost[target.hostID] = true
        applyInventoryOverlayIfNeeded()
        updateWorkspaceInventoryState()
        if wasActive {
            selection.select(
                .host(target.hostID),
                in: snapshot,
                visibility: worktreeVisibility
            )
        }
        invalidateHerdrProbe(for: target.hostID)
        scheduleHerdrSessionDiscovery()
    }

    private func reconcileFailedHerdrLifecycle(
        _ operation: HerdrSessionLifecycleCoordinator.Operation,
        suppressed: SuppressedHerdrStop?
    ) async {
        defer {
            suppressedHerdrStops.removeValue(forKey: operation.id)
            objectWillChange.send()
        }
        guard operation.kind == .stop,
              let suppressed,
              let hostSummary = snapshot.host(id: operation.key.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            scheduleHerdrSessionDiscovery()
            return
        }
        let lifecycleRevision = herdrLifecycleCoordinator.revision(
            for: operation.key.hostID
        )
        guard !herdrLifecycleCoordinator.isPending(operation.key) else {
            return
        }
        let probe = await validatedHerdrSessionProbe(
            named: operation.key.sessionName,
            on: host
        )
        guard !Task.isCancelled else { return }
        guard let probe else {
            if activeBorrowedHerdrSelection == suppressed.selection {
                stopHerdrReconnectWithUnableToAttach(
                    "The SSH connection changed while Ghosthub was checking the Herdr session. Try again to use the current connection."
                )
            }
            scheduleHerdrSessionDiscovery()
            return
        }
        guard herdrLifecycleCoordinator.revision(
            for: operation.key.hostID
        ) == lifecycleRevision,
            !herdrLifecycleCoordinator.isPending(operation.key),
            snapshot.host(id: operation.key.hostID)
            .flatMap(CommandHostResolver.resolve) == host
        else { return }
        switch probe.outcome {
        case .present:
            guard activeBorrowedHerdrSelection == suppressed.selection else {
                return
            }
            activeHerdrReconnectContext = suppressed.reconnectContext
            if let handle = activeBorrowedHerdrHandle,
               nativeHerdrSessionCoordinator.attachmentClosure(handle) != nil {
                guard presentHerdrSession(
                    suppressed.selection,
                    validation: probe.validation
                ) != nil else {
                    return
                }
                prepareActiveBorrowedHerdrSurface()
            }
        case .absent:
            if activeBorrowedHerdrSelection == suppressed.selection {
                closeBorrowedHerdrSession(suppressed.selection)
            }
        case .unavailable:
            if activeBorrowedHerdrSelection == suppressed.selection {
                closeBorrowedHerdrSession(suppressed.selection)
            }
        case let .failure(.commandFailed(status, _)) where status == 255:
            guard activeBorrowedHerdrSelection == suppressed.selection,
                  var context = suppressed.reconnectContext
            else { return }
            context.surfaceExitCode = 255
            activeHerdrReconnectContext = context
            if herdrReconnectDecision(
                for: context,
                outcome: probe.outcome
            ) == .retry {
                startHerdrReconnect(context)
            }
        case let .failure(error):
            if activeBorrowedHerdrSelection == suppressed.selection {
                stopHerdrReconnectWithUnableToAttach(
                    error.localizedDescription
                )
            }
        }
        scheduleHerdrSessionDiscovery()
    }

    private func invalidateHerdrProbe(for hostID: UUID) {
        guard let hostSummary = snapshot.host(id: hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else { return }
        herdrSessionProbeBroker.invalidateSessions(on: host)
    }

    /// Tombstones identify a removal within one repository; the same path
    /// and generation under another repository is a different worktree and
    /// must stay visible.
    private func applyRemovalTombstones(
        _ tombstones: Set<WorktreeMutationCoordinator.RemovalTombstone>,
        scope: WorktreeMutationCoordinator.Scope
    ) {
        let matches: (String, String?) -> Bool = { path, generation in
            Self.removalTombstones(
                tombstones,
                matchPath: path,
                generation: generation
            )
        }
        if var inventory = kwtInventoriesByHost[scope.hostID] {
            for index in inventory.projects.indices
                where Self.removalScopeIncludesRepository(
                    inventory.projects[index].project.repository,
                    scope: scope
                ) {
                inventory.projects[index].worktrees.removeAll {
                    matches($0.path, $0.generation)
                }
            }
            kwtInventoriesByHost[scope.hostID] = inventory
        }
        let removedIDs = worktreeIDs(
            matching: tombstones,
            scope: scope
        )
        closeRetainedTmuxPresentations(forWorktreeIDs: removedIDs)
        explicitlyDismissedWorktreePresentationIDs.subtract(removedIDs)
        snapshot.worktrees.removeAll { removedIDs.contains($0.id) }
        snapshot.sessions.removeAll {
            guard let worktreeID = $0.worktreeID else { return false }
            return removedIDs.contains(worktreeID)
        }
        applyInventoryOverlayIfNeeded()
        selection = Self.selectionAfterWorktreeRemoval(
            selection,
            in: snapshot,
            visibility: worktreeVisibility
        )
        updateWorkspaceInventoryState()
    }

    private func retainPresentationsForFailedRemoval(
        _ event: WorktreeMutationCoordinator.Event
    ) {
        let presentations:
            [(RetainedTmuxPresentation, WorkspaceTmuxSessionSelection)] =
            retainedTmuxPresentations.values.compactMap { presentation in
                let selection = presentation.selection
                guard selection.hostID == event.scope.hostID else { return nil }
                let endpointTarget = event.removalPresentationTargets.first {
                    Self.sameTmuxEndpoint(selection, $0)
                }
                let pathMatches = selection.workspacePath.map { path in
                    Self.removalTombstones(
                        event.removalTombstones,
                        matchPath: path,
                        generation: selection.worktreeGeneration
                    )
                } == true
                if pathMatches {
                    guard let path = selection.workspacePath,
                          let pathTarget = event.removalPresentationTargets
                          .first(where: {
                              $0.hostID == selection.hostID
                                  && $0.workspacePath == path
                          })
                    else { return nil }
                    return (presentation, pathTarget)
                }
                guard let endpointTarget else { return nil }
                return (presentation, endpointTarget)
            }
        for (presentation, restorationSelection) in presentations {
            let key = TmuxPresentationKey(presentation.selection)
            pendingRemovalPresentationRestorations[
                event.scope, default: [:]
            ][key] = PendingRemovalPresentation(
                selection: restorationSelection,
                launchMode: presentation.launchMode,
                requiresWorkspaceEstablishment:
                presentation.reconnectContext?.phase
                    == .establishingWorkspace,
                wasActive: activeBorrowedTmuxHandle == presentation.handle
                    || tmuxPresentationActivationIsPending(presentation),
                userNavigationRevision: userNavigationRevision
            )
            invalidateBorrowedTmuxSession(presentation.selection)
        }
    }

    private func dismissSelectedWorktreePresentation(
        in scope: WorktreeMutationCoordinator.Scope
    ) {
        guard let worktreeID = selection.selectedWorktreeID,
              let worktree = snapshot.worktree(id: worktreeID),
              let project = snapshot.project(id: worktree.projectID),
              project.hostID == scope.hostID,
              project.scopedKey == scope.projectIdentity
        else { return }
        explicitlyDismissedWorktreePresentationIDs.insert(worktreeID)
    }

    private func restorePresentationsAfterFailedRemoval(
        _ restoration: [TmuxPresentationKey: PendingRemovalPresentation],
        reconciledTargets: Set<WorkspaceTmuxSessionSelection>?,
        requiresWorkspaceReestablishment: Bool
    ) {
        for presentation in restoration.values {
            guard let selection = Self.restorationSelection(
                for: presentation.selection,
                reconciledTargets: reconciledTargets
            ) else { continue }
            let establishesWorkspace = requiresWorkspaceReestablishment
                || presentation.requiresWorkspaceEstablishment
            let activatesPresentation = presentation.wasActive
                && presentation.userNavigationRevision
                == userNavigationRevision
            // Kwt cannot establish a missing workspace with a non-sizing
            // client. Leave inactive establishment for an explicit open,
            // which can safely use an interactive kwt attachment.
            guard activatesPresentation || !establishesWorkspace else {
                continue
            }
            _ = presentTmuxSession(
                selection,
                launchMode: establishesWorkspace
                    ? .attach : presentation.launchMode,
                intent: establishesWorkspace
                    ? .userInitiated : .restoreOnly,
                activatesPresentation: activatesPresentation,
                startsHidden: !activatesPresentation
            )
        }
    }

    /// The reconciled targets are authoritative for every scene, so a scene
    /// whose snapshot still carries the pre-removal endpoint adopts them
    /// before restoring. Otherwise the restoration's kwt identity check
    /// would compare the reconciled selection against the stale record and
    /// skip the presentation until the next inventory pass.
    private func adoptReconciledRestorationTargets(
        _ targets: Set<WorkspaceTmuxSessionSelection>?,
        scope: WorktreeMutationCoordinator.Scope
    ) {
        guard let targets, !targets.isEmpty else { return }
        for target in targets {
            guard let generation = WorktreeGeneration.canonical(
                target.worktreeGeneration
            ),
                let index = snapshot.worktrees.firstIndex(where: {
                    $0.hostID == scope.hostID
                        && WorktreeGeneration.canonical($0.generation)
                        == generation
                })
            else { continue }
            var worktree = snapshot.worktrees[index]
            worktree.path = target.workspacePath ?? worktree.path
            worktree.tmuxSessionName = target.name
            worktree.tmuxSocketName = target.socketName
            worktree.tmuxAttachMode =
                target.tmuxAttachMode ?? worktree.tmuxAttachMode
            guard worktree != snapshot.worktrees[index] else { continue }
            snapshot.worktrees[index] = worktree
        }
    }

    /// Reconciliation can refresh the surviving worktree's tmux session
    /// name or socket between removal preflight and restoration; restoring
    /// the saved endpoint would leave a presentation the next inventory
    /// pass immediately invalidates. The reconciled targets carried on the
    /// mutation event are authoritative for every scene, including scenes
    /// whose own snapshot is stale. Without reconciled targets the saved
    /// endpoint stands; with them, a saved endpoint whose generation no
    /// longer resolves has no trustworthy target and is skipped.
    private static func restorationSelection(
        for saved: WorkspaceTmuxSessionSelection,
        reconciledTargets: Set<WorkspaceTmuxSessionSelection>?
    ) -> WorkspaceTmuxSessionSelection? {
        guard let reconciledTargets,
              let generation = WorktreeGeneration.canonical(
                  saved.worktreeGeneration
              )
        else { return saved }
        return reconciledTargets.first {
            WorktreeGeneration.canonical($0.worktreeGeneration) == generation
        }
    }

    /// A removed identity is stripped from its own repository and from
    /// projects whose identity is legacy-empty, so scenes that have not
    /// yet resolved a repository identity still drop the removed worktree.
    /// A different non-empty repository identity is another project's
    /// worktree — for example a reassignment — and stays visible.
    private static func removalScopeIncludesRepository(
        _ repository: String,
        scope: WorktreeMutationCoordinator.Scope
    ) -> Bool {
        repository.isEmpty || repository == scope.projectIdentity
    }

    private func worktreeIDs(
        matching tombstones:
        Set<WorktreeMutationCoordinator.RemovalTombstone>,
        scope: WorktreeMutationCoordinator.Scope
    ) -> Set<UUID> {
        let projectIDs = Set(
            snapshot.projects.filter {
                $0.hostID == scope.hostID
                    && Self.removalScopeIncludesRepository(
                        $0.scopedKey,
                        scope: scope
                    )
            }.map(\.id)
        )
        return Set(snapshot.worktrees.compactMap { worktree in
            guard worktree.hostID == scope.hostID,
                  projectIDs.contains(worktree.projectID),
                  Self.removalTombstones(
                      tombstones,
                      matchPath: worktree.path,
                      generation: worktree.generation
                  )
            else { return nil }
            return worktree.id
        })
    }

    private static func removalTombstones(
        _ tombstones: Set<WorktreeMutationCoordinator.RemovalTombstone>,
        matchPath path: String,
        generation: String?
    ) -> Bool {
        tombstones.contains { tombstone in
            tombstone.matches(path: path, generation: generation)
        }
    }

    private func applyAuthoritativeKwtInventory(
        _ inventory: KwtHostInventory,
        hostID: UUID,
        excludingWorktrees: [String: Set<KwtWorktreeIdentity>] = [:],
        publish: Bool = true,
        publishToStore: Bool = true,
        mutation: WorkspaceInventoryStore.MutationPublication? = nil,
        recordsSuccessfulLoad: Bool = true
    ) {
        // A result that predates a later mutation on the host still shows
        // this scene its own mutation, but it is provisional: it is neither
        // authoritative here nor shared, and the fence-end reload replaces it.
        let isStaleMutation = mutation.map { mutation in
            inventoryHosts[hostID].map {
                $0 != mutation.host
                    || workspaceInventoryStore.kwtMutationEpoch(on: $0)
                    != mutation.epoch
            } ?? true
        } ?? false
        let recordsSuccessfulLoad = recordsSuccessfulLoad && !isStaleMutation
        let publishToStore = publishToStore && !isStaleMutation
        if recordsSuccessfulLoad {
            worktreeMutationCoordinator.reconcileRetiredProtectedEndpoints(
                after: inventory,
                hostID: hostID
            )
        }
        let previous = kwtInventoriesByHost[hostID]
        var exclusions = inventoryHosts[hostID].map {
            workspaceInventoryStore.removalTombstones(on: $0)
        } ?? [:]
        for (repository, identities) in excludingWorktrees {
            exclusions[repository, default: []].formUnion(identities)
        }
        var reconciled = inventory.retainingFailedProjectWorktrees(
            from: previous,
            excludingWorktrees: exclusions
        )
        if let commandHost = inventoryHosts[hostID] {
            let removedProjects = workspaceInventoryStore
                .projectRemovalTombstones(on: commandHost)
            reconciled.projects.removeAll { item in
                removedProjects.contains { $0.matches(item.project) }
            }
        }
        kwtInventoriesByHost[hostID] = reconciled
        if recordsSuccessfulLoad {
            // A remote host's first saved-session listing can run before
            // its managed kwt is installed; list again once kwt answers.
            if kwtAvailabilityByHost[hostID] != true {
                refreshSavedTmuxSessions(hostID: hostID)
            }
            kwtAvailabilityByHost[hostID] = true
            kwtInventoryFailuresByHost.removeValue(forKey: hostID)
        }
        if publish {
            applyInventoryOverlayIfNeeded()
            reconcileRetainedTmuxPresentations(
                afterAuthoritativeInventoryFor: hostID
            )
            updateWorkspaceInventoryState()
        }
        if publishToStore, let commandHost = inventoryHosts[hostID] {
            let wasConsumingSharedInventory = isConsumingSharedInventory
            isConsumingSharedInventory = true
            workspaceInventoryStore.publishKwtInventory(
                inventory,
                on: commandHost,
                excludingWorktrees: excludingWorktrees,
                mutation: mutation,
                recordsSuccessfulLoad: recordsSuccessfulLoad
            )
            isConsumingSharedInventory = wasConsumingSharedInventory
            if !wasConsumingSharedInventory {
                consumeSharedInventory(workspaceInventoryStore.snapshot)
            }
        }
    }

    private func resolveQuarantinedProjectRemovals(
        after inventory: KwtHostInventory,
        hostID: UUID,
        sourceHost: CommandHost
    ) {
        guard inventory.projectsWarning == nil else { return }
        let quarantines = worktreeMutationCoordinator
            .quarantinedProjectRemovals.filter { scope, _ in
                scope.hostID == hostID
            }
        for (scope, quarantine) in quarantines {
            guard quarantine.host.hasSameEndpoint(as: sourceHost)
            else {
                worktreeMutationCoordinator.release(
                    hostID: scope.hostID,
                    projectIdentity: scope.projectIdentity,
                    allowsRemovalRestoration: false
                )
                continue
            }
            let projectPath = quarantine.projectPath
            // The same repository healthy at another path is a different
            // project; only a survivor at the quarantined path restores.
            let survivor = inventory.projects.first {
                $0.project.repository == scope.projectIdentity
                    && normalizedWorkspacePath($0.project.path)
                    == normalizedWorkspacePath(projectPath)
            } ?? inventory.projects.first {
                $0.project.repository == scope.projectIdentity
                    && !$0.isComplete
            }
            if let item = survivor {
                if !item.isComplete {
                    guard normalizedWorkspacePath(item.project.path)
                        == normalizedWorkspacePath(projectPath)
                    else { continue }
                    worktreeMutationCoordinator.release(
                        hostID: scope.hostID,
                        projectIdentity: scope.projectIdentity,
                        allowsRemovalRestoration: false
                    )
                    continue
                }
                worktreeMutationCoordinator.release(
                    hostID: scope.hostID,
                    projectIdentity: scope.projectIdentity,
                    reconciledRestorationTargets:
                    projectRestorationTargets(
                        hostID: scope.hostID,
                        projectIdentity: scope.projectIdentity
                    )
                )
                continue
            }
            if let replacement = inventory.projects.first(where: {
                normalizedWorkspacePath($0.project.path)
                    == normalizedWorkspacePath(projectPath)
            }) {
                guard replacement.isComplete else { continue }
            }
            worktreeMutationCoordinator.release(
                hostID: scope.hostID,
                projectIdentity: scope.projectIdentity,
                removalTombstones: worktreeMutationCoordinator
                    .pendingRemovals[scope] ?? [],
                removesProject: true,
                allowsRemovalRestoration: false,
                projectPath: projectPath
            )
        }
    }

    private func projectRestorationTargets(
        hostID: UUID,
        projectIdentity: String
    ) -> Set<WorkspaceTmuxSessionSelection> {
        let projectIDs = Set(snapshot.projects.compactMap { project in
            project.hostID == hostID
                && project.scopedKey == projectIdentity
                ? project.id : nil
        })
        return Set(snapshot.worktrees.compactMap { worktree in
            guard worktree.hostID == hostID,
                  projectIDs.contains(worktree.projectID)
            else { return nil }
            return WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
        })
    }

    private func publishProtectedTmuxEndpoints() {
        guard !isShutDown else {
            worktreeMutationCoordinator.retireProtectedEndpoints(
                for: worktreeMutationParticipantID
            )
            return
        }
        let scopesByProjectID = Dictionary(
            uniqueKeysWithValues: snapshot.projects.map { project in
                (
                    project.id,
                    WorktreeMutationCoordinator.Scope(
                        hostID: project.hostID,
                        projectIdentity: project.scopedKey
                    )
                )
            }
        )
        var endpoints:
            [
                WorktreeMutationCoordinator.Scope:
                    Set<WorktreeMutationCoordinator.ProtectedEndpoint>
            ] = [:]
        for worktree in snapshot.worktrees
            where worktree.tmuxAttachMode == .protected {
            guard let scope = scopesByProjectID[worktree.projectID],
                  scope.hostID == worktree.hostID
            else { continue }
            endpoints[scope, default: []].insert(
                WorktreeMutationCoordinator.ProtectedEndpoint(
                    worktreeName: worktree.name,
                    worktreeIdentity: KwtWorktreeIdentity(
                        path: worktree.path,
                        generation: worktree.generation ?? ""
                    ),
                    selection: WorkspaceSidebarModel.tmuxSessionSelection(
                        for: worktree
                    )
                )
            )
        }
        worktreeMutationCoordinator.replaceProtectedEndpoints(
            endpoints,
            for: worktreeMutationParticipantID
        )
    }

    private func isRemoteKwtUnavailable(
        _ error: Error,
        hostID: UUID
    ) -> Bool {
        guard inventoryHosts[hostID]?.isRemote == true else { return false }
        if let inventoryError = error as? KwtInventoryError,
           case .commandFailed(_, 127) = inventoryError {
            return true
        }
        if let worktreeError = error as? KwtWorktreeError,
           case .commandFailed(_, 127) = worktreeError {
            return true
        }
        if let worktreeError = error as? KwtWorktreeError,
           case .removalFailed(_, 127, _) = worktreeError {
            return true
        }
        if let worktreeError = error as? KwtWorktreeError,
           case .changeInspectionFailed(_, 127, _, _, _, _) = worktreeError {
            return true
        }
        if let pullRequestError = error as? KwtPullRequestError,
           case .commandFailed(_, 127, _, _, _) = pullRequestError {
            return true
        }
        if let projectError = error as? KwtProjectCommandError,
           case .commandFailed(_, 127, _, _, _, _) = projectError {
            return true
        }
        return false
    }

    private func applyingCachedInventories(
        to source: WorkspaceSnapshot
    ) -> WorkspaceSnapshot {
        HostInventoryOverlay.apply(
            kwtInventoriesByHost: kwtInventoriesByHost,
            kwtAvailabilityByHost: kwtAvailabilityByHost,
            tmuxSessionsByHost: tmuxSessionsByHost,
            herdrSessionsByHost: herdrSessionsByHost,
            backendTerminalsByHost: backendTerminalsByHost,
            t3ThreadsByHost: t3ThreadsByHost,
            t3AvailabilityByHost: t3AvailabilityByHost,
            t3ProjectsByHost: t3ProjectsByHost,
            zellijSessionsByHost: zellijSessionsByHost,
            herdrAvailabilityByHost: herdrAvailabilityByHost,
            zellijAvailabilityByHost: zellijAvailabilityByHost,
            savedTmuxSessionsByHost: savedTmuxSessionsByHost,
            rexAvailabilityByHost: rexAvailabilityByHost,
            tmuxReachabilityByHost: tmuxReachabilityByHost,
            tmuxLastSeenByHost: tmuxLastSeenByHost,
            tmuxAuthoritativeHostIDs: tmuxFreshHostIDs,
            to: source
        )
    }

    func refreshTmuxSessionDiscovery() {
        scheduleTmuxSessionDiscovery()
    }

    func startTmuxSessionDiscovery() {
        guard !tmuxDiscoveryEnabled else { return }
        tmuxDiscoveryEnabled = true
        reconcileInventoryHosts()
        updateSharedInventorySubscription()
    }

    private func scheduleTmuxSessionDiscovery() {
        guard tmuxDiscoveryEnabled else { return }
        workspaceInventoryStore.refreshTmux(
            for: workspaceInventorySubscriberID
        )
    }

    private func beginTmuxDiscoveryObservation(hostID: UUID) -> UInt64 {
        tmuxDiscoveryObservationSequence &+= 1
        let sequence = tmuxDiscoveryObservationSequence
        latestTmuxDiscoveryObservationByHost[hostID] = sequence
        return sequence
    }

    private func isCurrentTmuxDiscoveryObservation(
        _ sequence: UInt64,
        hostID: UUID
    ) -> Bool {
        latestTmuxDiscoveryObservationByHost[hostID] == sequence
    }

    private func tmuxRefreshEpoch(hostID: UUID) -> UInt64? {
        inventoryHosts[hostID].map {
            workspaceInventoryStore.tmuxRefreshEpoch(on: $0)
        }
    }

    /// Herdr and Zellij inventories are scene-owned, so the shared cadence
    /// only announces its refresh. A sweep still in flight is left to finish
    /// rather than restarted, so a slow host's probe is never cut short.
    private func scheduledInventoryRefresh() {
        guard !isShutDown else { return }
        if !isHerdrDiscoveryLoading {
            scheduleHerdrSessionDiscovery()
        }
        if !isZellijDiscoveryLoading {
            scheduleZellijSessionDiscovery()
        }
        // A host that reboots while Ghosthub stays open has sessions to
        // restore once it is back.
        refreshSavedTmuxSessions(restarting: false)
    }

    func startHerdrSessionDiscovery() {
        guard !isShutDown, !herdrDiscoveryEnabled else { return }
        herdrDiscoveryEnabled = true
        let generation = herdrDiscoveryGeneration
        reconcileInventoryHosts()
        if generation == herdrDiscoveryGeneration {
            scheduleHerdrSessionDiscovery()
        }
    }

    private func refreshHerdrSessionDiscovery() {
        guard !isShutDown else { return }
        herdrFreshHostIDs.removeAll()
        backendTerminalFreshHostIDs.removeAll()
        t3ThreadFreshHostIDs.removeAll()
        for host in inventoryHosts.values where Self.supportsHerdr(host) {
            herdrSessionProbeBroker.invalidateSessions(on: host)
        }
        scheduleBackendTerminalDiscovery(restarting: true)
        scheduleT3CodeDiscovery(restarting: true)
        scheduleHerdrSessionDiscovery()
    }

    private func scheduleHerdrSessionDiscovery() {
        guard !isShutDown, herdrDiscoveryEnabled else { return }
        scheduleBackendTerminalDiscovery()
        scheduleT3CodeDiscovery()
        let targets = inventoryHosts.filter {
            Self.supportsHerdr($0.value)
        }
        herdrDiscoveryGeneration += 1
        let generation = herdrDiscoveryGeneration
        let revisions = Dictionary(uniqueKeysWithValues: targets.keys.map {
            ($0, herdrLifecycleCoordinator.revision(for: $0))
        })
        herdrDiscoveryTask?.cancel()
        inventoryRefreshProgress.herdrCompleted = false
        isHerdrDiscoveryLoading = true
        updateWorkspaceInventoryState()
        let broker = herdrSessionProbeBroker
        let lifecycleCoordinator = herdrLifecycleCoordinator
        herdrDiscoveryTask = Task { [weak self] in
            var needsFreshDiscovery = false
            await withTaskGroup(
                of: (UUID, HerdrDiscoveryResult).self
            ) { group in
                for (hostID, host) in targets {
                    group.addTask {
                        await (hostID, broker.sessions(on: host))
                    }
                }
                for await (hostID, result) in group {
                    guard let self, !Task.isCancelled,
                          generation == self.herdrDiscoveryGeneration else {
                        group.cancelAll()
                        return
                    }
                    guard revisions[hostID]
                        == lifecycleCoordinator.revision(for: hostID)
                    else {
                        needsFreshDiscovery = true
                        self.herdrFreshHostIDs.remove(hostID)
                        continue
                    }
                    guard !lifecycleCoordinator.pendingKeys.contains(
                        where: { $0.hostID == hostID }
                    ) else {
                        self.herdrFreshHostIDs.remove(hostID)
                        continue
                    }
                    if case .failure(.cancelled) = result {
                        needsFreshDiscovery = true
                        self.herdrFreshHostIDs.remove(hostID)
                        continue
                    }
                    self.applyHerdrDiscoveryResult(
                        result,
                        hostID: hostID
                    )
                }
            }
            guard let self, !Task.isCancelled, !isShutDown,
                  generation == herdrDiscoveryGeneration else { return }
            isHerdrDiscoveryLoading = false
            inventoryRefreshProgress.herdrCompleted = true
            updateWorkspaceInventoryState()
            if needsFreshDiscovery {
                Task { @MainActor [weak self] in
                    guard let self, !isShutDown else { return }
                    scheduleHerdrSessionDiscovery()
                }
            }
        }
    }

    private func applyHerdrDiscoveryResult(
        _ result: HerdrDiscoveryResult,
        hostID: UUID,
        publish: Bool = true
    ) {
        herdrFreshHostIDs.insert(hostID)
        switch result {
        case let .available(sessions):
            herdrSessionsByHost[hostID] = sessions
            herdrAvailabilityByHost[hostID] = true
            herdrDiscoveryFailuresByHost.removeValue(forKey: hostID)
        case .unavailable:
            herdrSessionsByHost[hostID] = []
            herdrAvailabilityByHost[hostID] = false
            herdrDiscoveryFailuresByHost.removeValue(forKey: hostID)
        case let .failure(error):
            herdrSessionsByHost[hostID] = []
            herdrAvailabilityByHost[hostID] = false
            let hostName = snapshot.host(id: hostID)?.name ?? "Unknown host"
            herdrDiscoveryFailuresByHost[hostID] =
                "\(hostName): \(error.localizedDescription)"
        }
        if publish {
            applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
            updateWorkspaceInventoryState()
        }
    }

    private static func supportsHerdr(_ host: CommandHost) -> Bool {
        switch host {
        case .local:
            true
        case let .ssh(info):
            info.platform == .posix
        }
    }

    func startZellijSessionDiscovery() {
        guard !isShutDown, !zellijDiscoveryEnabled else { return }
        zellijDiscoveryEnabled = true
        let generation = zellijDiscoveryGeneration
        reconcileInventoryHosts()
        if generation == zellijDiscoveryGeneration {
            scheduleZellijSessionDiscovery()
        }
    }

    private func refreshZellijSessionDiscovery() {
        guard !isShutDown else { return }
        zellijFreshHostIDs.removeAll()
        scheduleZellijSessionDiscovery()
    }

    private func scheduleZellijSessionDiscovery() {
        guard !isShutDown, zellijDiscoveryEnabled else { return }
        let targets = inventoryHosts.filter { _, host in
            Self.supportsZellij(host)
        }
        zellijCreationDiscoveryRetryTask?.cancel()
        zellijCreationDiscoveryRetryTask = nil
        zellijCreationDiscoveryRetryID = nil
        zellijDiscoveryGeneration += 1
        let generation = zellijDiscoveryGeneration
        zellijDiscoveryTask?.cancel()
        inventoryRefreshProgress.zellijCompleted = false
        isZellijDiscoveryLoading = true
        updateWorkspaceInventoryState()
        let discovery = zellijSessionDiscovery
        zellijDiscoveryTask = Task { [weak self] in
            let results = await withTaskGroup(
                of: (UUID, ZellijDiscoveryResult).self
            ) { group -> [(UUID, ZellijDiscoveryResult)] in
                for (hostID, host) in targets {
                    group.addTask {
                        let probe = Task.detached(priority: .utility) {
                            await discovery(host)
                        }
                        let result = await withTaskCancellationHandler {
                            await probe.value
                        } onCancel: {
                            probe.cancel()
                        }
                        return (hostID, result)
                    }
                }
                var results: [(UUID, ZellijDiscoveryResult)] = []
                for await result in group {
                    guard let self, !Task.isCancelled,
                          generation == self.zellijDiscoveryGeneration
                    else {
                        group.cancelAll()
                        return []
                    }
                    results.append(result)
                }
                return results
            }
            guard let self, !Task.isCancelled, !isShutDown,
                  generation == zellijDiscoveryGeneration else { return }
            for (hostID, result) in results {
                applyZellijDiscoveryResult(
                    result,
                    hostID: hostID,
                    publish: false
                )
            }
            applyRuntimeInventoryOverlayIfNeeded()
            isZellijDiscoveryLoading = false
            inventoryRefreshProgress.zellijCompleted = true
            updateWorkspaceInventoryState()
            reconcileZellijCreationDiscoveryRetry()
        }
    }

    private func applyZellijDiscoveryResult(
        _ result: ZellijDiscoveryResult,
        hostID: UUID,
        publish: Bool = true
    ) {
        zellijFreshHostIDs.insert(hostID)
        let pending = pendingCreatedZellijSessions.filter {
            $0.value.hostID == hostID
        }
        switch result {
        case let .available(names):
            var sessions = names.map {
                ZellijSessionSummary(name: $0)
            }
            for (handleID, selection) in pending {
                if names.contains(selection.name) {
                    pendingCreatedZellijSessions.removeValue(forKey: handleID)
                } else if !sessions.contains(where: {
                    $0.name == selection.name
                }) {
                    sessions.append(ZellijSessionSummary(name: selection.name))
                }
            }
            zellijSessionsByHost[hostID] = sessions
            zellijAvailabilityByHost[hostID] = true
            zellijDiscoveryFailuresByHost.removeValue(forKey: hostID)
        case .unavailable:
            zellijSessionsByHost[hostID] = pendingZellijSessionSummaries(
                pending
            )
            zellijAvailabilityByHost[hostID] = !pending.isEmpty
            zellijDiscoveryFailuresByHost.removeValue(forKey: hostID)
        case let .failure(error):
            zellijSessionsByHost[hostID] = pendingZellijSessionSummaries(
                pending
            )
            zellijAvailabilityByHost[hostID] = !pending.isEmpty
            let hostName = snapshot.host(id: hostID)?.name ?? "Unknown host"
            zellijDiscoveryFailuresByHost[hostID] =
                "\(hostName): \(error.localizedDescription)"
        }
        if publish {
            applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
            updateWorkspaceInventoryState()
        }
    }

    private func pendingZellijSessionSummaries(
        _ pending: [UUID: WorkspaceZellijSessionSelection]
    ) -> [ZellijSessionSummary] {
        pending.values
            .map { ZellijSessionSummary(name: $0.name) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    private func reconcileZellijCreationDiscoveryRetry() {
        let pendingHostIDs = Set(
            pendingCreatedZellijSessions.values.map(\.hostID)
        )
        guard !pendingHostIDs.isEmpty else {
            zellijCreationDiscoveryRetryTask?.cancel()
            zellijCreationDiscoveryRetryTask = nil
            zellijCreationDiscoveryRetryID = nil
            zellijCreationDiscoveryRetryAttempt = 0
            return
        }
        guard zellijCreationDiscoveryRetryTask == nil else { return }
        let delays = createdSessionDiscoveryDelays.isEmpty
            ? [.seconds(1)]
            : createdSessionDiscoveryDelays
        let delayIndex = min(
            zellijCreationDiscoveryRetryAttempt,
            delays.count - 1
        )
        let delay = delays[delayIndex]
        if zellijCreationDiscoveryRetryAttempt < delays.count - 1 {
            zellijCreationDiscoveryRetryAttempt += 1
        }
        let retryID = UUID()
        zellijCreationDiscoveryRetryID = retryID
        zellijCreationDiscoveryRetryTask = Task { [weak self] in
            defer {
                if let self, zellijCreationDiscoveryRetryID == retryID {
                    zellijCreationDiscoveryRetryTask = nil
                    zellijCreationDiscoveryRetryID = nil
                }
            }
            do {
                try await Task.sleep(for: delay)
            } catch {
                return
            }
            guard let self, !isShutDown,
                  zellijCreationDiscoveryRetryID == retryID else { return }
            let currentPendingHostIDs = Set(
                pendingCreatedZellijSessions.values.map(\.hostID)
            )
            guard !currentPendingHostIDs.isEmpty else {
                zellijCreationDiscoveryRetryAttempt = 0
                return
            }
            let targets = inventoryHosts.filter { hostID, host in
                Self.supportsZellij(host)
                    && currentPendingHostIDs.contains(hostID)
            }
            let discovery = zellijSessionDiscovery
            let results = await withTaskGroup(
                of: (UUID, ZellijDiscoveryResult).self
            ) { group -> [(UUID, ZellijDiscoveryResult)] in
                for (hostID, host) in targets {
                    group.addTask {
                        let probe = Task.detached(priority: .utility) {
                            await discovery(host)
                        }
                        let result = await withTaskCancellationHandler {
                            await probe.value
                        } onCancel: {
                            probe.cancel()
                        }
                        return (hostID, result)
                    }
                }
                var results: [(UUID, ZellijDiscoveryResult)] = []
                for await result in group {
                    guard !Task.isCancelled else {
                        group.cancelAll()
                        return []
                    }
                    results.append(result)
                }
                return results
            }
            guard !Task.isCancelled, !isShutDown,
                  zellijCreationDiscoveryRetryID == retryID else { return }
            for (hostID, result) in results {
                applyZellijDiscoveryResult(
                    result,
                    hostID: hostID,
                    publish: false
                )
            }
            applyRuntimeInventoryOverlayIfNeeded()
            updateWorkspaceInventoryState()
            zellijCreationDiscoveryRetryTask = nil
            zellijCreationDiscoveryRetryID = nil
            reconcileZellijCreationDiscoveryRetry()
        }
    }

    private static func supportsZellij(_ host: CommandHost) -> Bool {
        switch host {
        case .local:
            true
        case let .ssh(info):
            info.platform == .posix
        }
    }

    /// Applies a scene-local tmux discovery. Passing `publishingEpoch`, the
    /// store epoch captured before the probe started, shares the result with
    /// every window unless a newer shared refresh has begun since.
    private func applyTmuxDiscoveryResult(
        _ result: Result<[DiscoveredTmuxSession], TmuxBinaryError>,
        hostID: UUID,
        publish: Bool = true,
        publishingEpoch: UInt64? = nil
    ) {
        guard let discovered = recordTmuxDiscoveryState(
            result,
            hostID: hostID
        ) else {
            if publish {
                applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
                updateWorkspaceInventoryState()
            }
            return
        }
        let kwtUnavailable = if case .failure = result {
            true
        } else {
            false
        }
        reconcileEndedTmuxSession(discovered, hostID: hostID, kwtAvailable: !kwtUnavailable)
        tmuxSessionsByHost[hostID] = reconciledTmuxSessions(
            discovered,
            hostID: hostID,
            preservingKwtSessions: kwtUnavailable
        )
        tmuxRenameSequenceByHost[hostID] = tmuxSessionRenameCoordinator.sequence
        if let publishingEpoch, let commandHost = inventoryHosts[hostID] {
            workspaceInventoryStore.publishTmuxDiscovery(
                result,
                on: commandHost,
                epoch: publishingEpoch
            )
        }
        for presentation in retainedTmuxPresentations.values {
            guard var context = presentation.reconnectContext,
                  context.phase == .establishingWorkspace,
                  context.selection.hostID == hostID,
                  discovered.contains(where: {
                      $0.name == context.selection.name
                          && $0.socketName == context.selection.socketName
                  })
            else { continue }
            guard !Self.requiresKwtEndpointConfirmation(context) else {
                continue
            }
            context.phase = .attachOnly
            presentation.reconnectContext = context
            presentation.establishmentConfirmationTask?.cancel()
            presentation.establishmentConfirmationTask = nil
            releaseProtectedTmuxAttachmentScope(
                handleID: presentation.handle.id
            )
        }
        if publish {
            applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
            updateWorkspaceInventoryState()
            applyDeferredTmuxPresentationsIfReady()
            followTmuxRenames(hostID: hostID)
            reconcileAlwaysLiveTmuxPresentations(hostID: hostID)
            if activeBorrowedTmuxHandle?.hostID == hostID {
                refreshShownTmuxSession()
            }
        }
    }

    @discardableResult
    private func recordTmuxDiscoveryState(
        _ result: Result<[DiscoveredTmuxSession], TmuxBinaryError>,
        hostID: UUID
    ) -> [DiscoveredTmuxSession]? {
        switch result {
        case let .success(discovered):
            tmuxDiscoveryFailuresByHost.removeValue(forKey: hostID)
            tmuxFreshHostIDs.insert(hostID)
            tmuxReachabilityByHost[hostID] = true
            tmuxLastSeenByHost[hostID] = Date()
            return discovered
        case let .failure(error):
            tmuxFreshHostIDs.remove(hostID)
            tmuxReachabilityByHost[hostID] =
                !Self.isConfirmedSSHTransportFailure(error)
            let hostName = snapshot.host(id: hostID)?.name
                ?? "Unknown host"
            tmuxDiscoveryFailuresByHost[hostID] =
                "\(hostName): \(error.localizedDescription)"
            if case let .kwtDiscoveryFailed(sessions, _) = error {
                tmuxLastSeenByHost[hostID] = Date()
                return sessions
            }
            return nil
        }
    }

    private func reconcileEndedTmuxSession(
        _ discovered: [DiscoveredTmuxSession],
        hostID: UUID,
        kwtAvailable: Bool
    ) {
        var newlyEnded = false
        for presentation in retainedTmuxPresentations.values {
            let selection = presentation.selection
            let handle = presentation.handle
            guard selection.hostID == hostID,
                  selection.socketName == nil || (selection.socketName == "kwt" && kwtAvailable),
                  selection.tmuxAttachMode != .protected,
                  nativeTmuxSessionCoordinator.hasClosedAttachment(handle)
            else { continue }
            // A renamed session is still running; the rename follow moves
            // its presentation to the new name after this.
            let identity = Self.isPlainTmuxSession(selection)
                ? retainedTmuxSessionIdentity(presentation) : nil
            if discovered
                .contains(where: {
                    ($0.name == selection.name && $0.socketName == selection.socketName)
                        || (identity != nil && $0.socketName == nil
                            && Self.tmuxSessionIdentity($0.summary) == identity)
                }) {
                let returned = discovered.first(where: {
                    $0.name == selection.name && $0.socketName == selection.socketName
                })
                let returnedIdentity = returned.flatMap { Self.tmuxSessionIdentity($0.summary) }
                // The window's own session is listed nowhere, so it ended, as
                // in a reboot, even when this window noticed only after a
                // session of the same name came back.
                let replaced = identity != nil && returnedIdentity != nil
                    && !discovered.contains(where: {
                        $0.socketName == nil && Self.tmuxSessionIdentity($0.summary) == identity
                    })
                if confirmedEndedTmuxSessionHandles.remove(handle.id) != nil || replaced,
                   Self.isPlainTmuxSession(selection),
                   returned != nil {
                    attachToReturnedTmuxSession(presentation, identity: returnedIdentity)
                }
            } else if confirmedEndedTmuxSessionHandles.insert(handle.id).inserted {
                newlyEnded = true
            } else if savedTmuxWindowRestores[handle.id] == .restoring,
                      savedTmuxWindowRestoreTasks[handle.id] == nil {
                // kwt restored the session, but it ended before this window
                // attached. Another restore waits for Retry Restore.
                savedTmuxWindowRestores[handle.id] = .failed(
                    "The restored session ended before Ghosthub could attach."
                )
            }
        }
        if newlyEnded {
            restoreEndedTmuxSessionsFromSavedCopies(hostID: hostID, refreshing: true)
        }
    }

    private func fenceTmuxDiscoveryForCreationReconciliation(
        host: CommandHost
    ) {
        tmuxSessionProbeBroker.invalidateSessions(on: host)
        isTmuxDiscoveryLoading = false
        inventoryRefreshProgress.tmuxCompleted = false
        if tmuxDiscoveryEnabled {
            scheduleTmuxSessionDiscovery()
        } else {
            updateWorkspaceInventoryState()
        }
    }

    private static func isConfirmedSSHTransportFailure(
        _ error: TmuxBinaryError
    ) -> Bool {
        guard case let .sshConnectionFailed(_, classification) = error else {
            return false
        }
        return classification.kind == .transport
    }

    private func updateWorkspaceInventoryState() {
        // Completion is derived from private discovery state. Notify the UI
        // when it changes even if the rows, warnings, and load state are equal.
        let refreshComplete = isWorkspaceInventoryRefreshComplete
        if publishedInventoryRefreshComplete != refreshComplete {
            objectWillChange.send()
            publishedInventoryRefreshComplete = refreshComplete
        }
        let projectWarnings = kwtInventoriesByHost.values
            .flatMap(\.projects)
            .compactMap { item in
                item.warning.map { warning in
                    "\(item.project.name): \(warning)"
                }
            }
        let uniqueProjectWarnings = Array(Set(projectWarnings)).sorted()
        let projectListWarningsByHost = kwtInventoriesByHost.compactMapValues {
            $0.projectsWarning.map {
                "Projects: \($0)"
            }
        }
        let directoryWarningsByHost = kwtInventoriesByHost.compactMapValues {
            $0.directoryWorkspaceWarning.map {
                "Directory workspaces: \($0)"
            }
        }
        let hostIDs = Set(kwtInventoryFailuresByHost.keys)
            .union(tmuxDiscoveryFailuresByHost.keys)
            .union(projectListWarningsByHost.keys)
            .union(directoryWarningsByHost.keys)
            .union(herdrDiscoveryFailuresByHost.keys)
            .union(backendTerminalDiscoveryFailuresByHost.keys)
            .union(zellijDiscoveryFailuresByHost.keys)
        let warningsByHost = [UUID: String](
            uniqueKeysWithValues: hostIDs.compactMap { hostID in
                let warnings = [
                    kwtInventoryFailuresByHost[hostID],
                    tmuxDiscoveryFailuresByHost[hostID],
                    projectListWarningsByHost[hostID],
                    directoryWarningsByHost[hostID],
                    herdrDiscoveryFailuresByHost[hostID],
                    backendTerminalDiscoveryFailuresByHost[hostID],
                    zellijDiscoveryFailuresByHost[hostID],
                ].compactMap { $0 }
                let unique = Array(Set(warnings)).sorted()
                guard !unique.isEmpty else { return nil }
                return (hostID, unique.joined(separator: "\n"))
            }
        )
        if workspaceInventoryWarningsByHost != warningsByHost {
            workspaceInventoryWarningsByHost = warningsByHost
        }
        let warning = uniqueProjectWarnings.isEmpty
            ? nil
            : uniqueProjectWarnings.joined(separator: "\n")
        if workspaceInventoryWarning != warning {
            workspaceInventoryWarning = warning
        }
        let hasVisibleInventory = !snapshot.projects.isEmpty
            || !snapshot.directoryWorkspaces.isEmpty
            || snapshot.hosts.contains { !$0.tmuxSessions.isEmpty }
            || snapshot.hosts.contains { !$0.herdrSessions.isEmpty }
            || snapshot.hosts.contains { !$0.backendTerminals.isEmpty }
            || snapshot.hosts.contains { !$0.zellijSessions.isEmpty }
        let hasCachedInventory = hasVisibleInventory
            || !kwtInventoriesByHost.isEmpty
            || !tmuxSessionsByHost.isEmpty
            || herdrSessionsByHost.values.contains { !$0.isEmpty }
            || backendTerminalsByHost.values.contains { !$0.isEmpty }
            || t3ThreadsByHost.values.contains { !$0.isEmpty }
            || zellijSessionsByHost.values.contains { !$0.isEmpty }
        let hasPendingSources = isKwtInventoryLoading
            || isTmuxDiscoveryLoading
            || isHerdrDiscoveryLoading
            || isZellijDiscoveryLoading
        let localWarnings = [
            kwtInventoryFailuresByHost[localHostID],
            tmuxDiscoveryFailuresByHost[localHostID],
        ].compactMap { $0 }
        let state: WorkspaceInventoryState
        if hasPendingSources, !hasVisibleInventory {
            state = .loading
        } else if !hasPendingSources,
                  !hasCachedInventory,
                  !localWarnings.isEmpty {
            state = .failed(
                Array(Set(localWarnings)).sorted().joined(separator: "\n")
            )
        } else {
            // Remote discovery is additive. Its failure belongs to that host
            // and must never replace the workspace with a blocking error.
            state = .loaded
        }
        if workspaceInventoryState != state {
            workspaceInventoryState = state
        }
    }

    func logViewerTerminalView() -> AnyView? {
        guard let hostID = snapshot.hosts.first(
            where: { $0.kind == .selfHost }
        )?.id else {
            return nil
        }
        AppLogger.shared.ensureLogFileExists()
        let key = SurfaceKey(
            worktreeID: nil,
            hostID: hostID,
            target: .logViewer
        )
        let quotedPath = shellQuotedCommandArgument(AppLogger.logFilePath)
        guard let surface = terminalCoordinator.surface(
            for: key,
            configuration: TerminalSurfaceConfiguration(
                command: "tail -f \(quotedPath)",
                waitAfterCommand: true
            )
        ) else {
            return nil
        }
        return AnyView(
            TerminalSurfaceSwiftUIView(surfaceView: surface)
                .overlay(alignment: .top) {
                    if let message = surface.terminalOperationErrorMessage {
                        NativeTerminalOperationErrorOverlay(message: message)
                    }
                }
                .overlay(alignment: .topTrailing) {
                    TerminalFindOverlay(
                        controller: surface.terminalFindController,
                        restoreTerminalFocus: { [weak surface] in
                            surface?.requestKeyboardFocus()
                        }
                    )
                }
                .focusedSceneObject(surface.terminalFindController)
                .onDisappear {
                    surface.terminalFindController.close()
                }
        )
    }

    func dismissLogViewer() {
        isLogViewerPresented = false
        guard let hostID = snapshot.hosts.first(
            where: { $0.kind == .selfHost }
        )?.id else {
            return
        }
        let key = SurfaceKey(
            worktreeID: nil,
            hostID: hostID,
            target: .logViewer
        )
        terminalCoordinator.removeSurface(for: key)
    }

    private func recordSelectedWorktreeView() {
        guard let worktreeID = selection.selectedWorktreeID,
              let worktree = snapshot.worktree(id: worktreeID)
        else { return }
        activityController.updateLastViewedAt(
            worktreeID: worktreeID,
            hostID: worktree.hostID
        )
    }

    func refreshHosts() {
        refreshExeHosts()
        snapshot = applyingConfiguredSSHHosts(
            configuredSSHHostsProvider(),
            exeHosts: configuredExeHostsProvider(),
            to: snapshot
        )
    }

    private func applyingConfiguredSSHHosts(
        _ configuredHosts: [SSHHost],
        exeHosts: [ExeConfiguredHost],
        to source: WorkspaceSnapshot
    ) -> WorkspaceSnapshot {
        let updated = ConfiguredHostOverlay.apply(
            configuredHosts,
            exeHosts: exeHosts,
            to: source
        )
        let previousTargets = Self.resolvedEndpoints(of: source)
        let updatedTargets = Self.resolvedEndpoints(of: updated)
        let invalidatedHostIDs = Set(previousTargets.keys.filter { hostID in
            previousTargets[hostID] != updatedTargets[hostID]
        })
        tmuxSessionActivityController?.reconcile(
            endpointsByHostID: updatedTargets
        )
        invalidateNativeSessionAttachments(for: invalidatedHostIDs)
        releaseObsoleteProjectRemovalQuarantines(
            resolvedEndpoints: updatedTargets
        )
        return updated
    }

    private func releaseObsoleteProjectRemovalQuarantines(
        resolvedEndpoints: [UUID: CommandHost]
    ) {
        for (scope, quarantine) in worktreeMutationCoordinator
            .quarantinedProjectRemovals
            where resolvedEndpoints[scope.hostID]?.hasSameEndpoint(as: quarantine.host) != true {
            worktreeMutationCoordinator.release(
                hostID: scope.hostID,
                projectIdentity: scope.projectIdentity,
                allowsRemovalRestoration: false
            )
        }
    }

    private static func resolvedEndpoints(
        of snapshot: WorkspaceSnapshot
    ) -> [UUID: CommandHost] {
        Dictionary(
            uniqueKeysWithValues: snapshot.hosts.compactMap { host in
                CommandHostResolver.resolve(host).map { (host.id, $0) }
            }
        )
    }

    private func invalidateNativeSessionAttachments(for hostIDs: Set<UUID>) {
        guard !hostIDs.isEmpty else { return }
        failPendingHerdrLaunchOperations {
            hostIDs.contains($0.key.hostID)
        }
        for scope in pendingRemovalPresentationRestorations.keys
            where hostIDs.contains(scope.hostID) {
            pendingRemovalPresentationRestorations.removeValue(forKey: scope)
        }
        let pendingForInvalidatedHosts = pendingCreatedTmuxSessions.filter {
            hostIDs.contains($0.value.selection.hostID)
        }
        for (handleID, pending) in pendingForInvalidatedHosts {
            createdSessionDiscoveryTasks.removeValue(
                forKey: handleID
            )?.cancel()
            exhaustedCreatedTmuxSessionHandles.remove(handleID)
            endedCreatedTmuxSessionHandles.remove(handleID)
            pendingCreatedTmuxSessions.removeValue(forKey: handleID)
            borrowedTmuxConnectionStates.removeValue(forKey: handleID)
            removeOptimisticTmuxSession(pending.selection)
        }
        for hostID in hostIDs {
            let handles = nativeTmuxSessionCoordinator.detachAll(
                hostID: hostID
            )
            for handle in handles {
                releaseProtectedTmuxAttachmentScope(handleID: handle.id)
                if let key = retainedTmuxPresentationKeysByHandle
                    .removeValue(forKey: handle.id),
                    let presentation = retainedTmuxPresentations
                    .removeValue(forKey: key) {
                    alwaysLiveManagedTmuxPresentationKeys.remove(key)
                    tmuxSessionPreviewCoordinator.remove(
                        key.previewKey,
                        reason: .replacement
                    )
                    cancelTmuxReconnect(presentation)
                }
                cancelTmuxPresentationTasks(handleID: handle.id)
                borrowedTmuxConnectionStates.removeValue(forKey: handle.id)
                createdSessionDiscoveryTasks.removeValue(
                    forKey: handle.id
                )?.cancel()
                exhaustedCreatedTmuxSessionHandles.remove(handle.id)
                endedCreatedTmuxSessionHandles.remove(handle.id)
            }
            let herdrHandles = nativeHerdrSessionCoordinator.detachAll(
                hostID: hostID
            )
            for handle in herdrHandles {
                borrowedHerdrConnectionStates.removeValue(forKey: handle.id)
            }
            let zellijHandles = nativeZellijSessionCoordinator.detachAll(
                hostID: hostID
            )
            for handle in zellijHandles {
                borrowedZellijConnectionStates.removeValue(forKey: handle.id)
                pendingCreatedZellijSessions.removeValue(forKey: handle.id)
            }
            for handle in nativeBackendTerminalCoordinator.detachAll(hostID: hostID) {
                backendTerminalConnectionStates.removeValue(forKey: handle.id)
            }
        }
        if let active = activeBackendTerminalSelection,
           hostIDs.contains(active.hostID) {
            backendTerminalReconnectSupervisor.cancel()
            stopRexWindow()
            activeBackendTerminalSelection = nil
            activeBackendTerminalHandle = nil
            activeBackendTerminalRouteIdentity = nil
        }
        if let active = activeT3ThreadSelection,
           hostIDs.contains(active.hostID) {
            closeT3Thread(active)
        }
        retireT3HostState(forHostIDs: hostIDs, removePersistedCookie: true)
        zellijKillAuthorities = zellijKillAuthorities.filter {
            !hostIDs.contains($0.value.hostID)
        }
        if let activeHerdr = activeBorrowedHerdrSelection,
           hostIDs.contains(activeHerdr.hostID) {
            cancelHerdrReconnect()
            failedHerdrLaunchIntent = nil
            activeBorrowedHerdrSelection = nil
            activeBorrowedHerdrHandle = nil
        }
        if let intent = zellijPresentationIntent,
           hostIDs.contains(intent.selection.hostID) {
            invalidateZellijPresentationIntent()
        }
        if let activeZellij = activeBorrowedZellijSelection,
           hostIDs.contains(activeZellij.hostID) {
            invalidateZellijPresentationIntent()
            cancelZellijReconnect()
            if failedZellijCreationIntent == activeZellij {
                failedZellijCreationIntent = nil
            }
            activeBorrowedZellijSelection = nil
            activeBorrowedZellijHandle = nil
        }
        guard let active = activeBorrowedTmuxSelection,
              hostIDs.contains(active.hostID) else { return }
        activeBorrowedTmuxSelection = nil
        activeBorrowedTmuxHandle = nil
        activeBorrowedTmuxLaunchMode = nil
        activeBorrowedTmuxRecoveryState = nil
        sessionConnectionRecoveryRequest = nil
    }

    private func failPendingHerdrLaunchOperations(
        where shouldFail: (HerdrSessionLifecycleCoordinator.Operation) -> Bool
    ) {
        let matches = pendingHerdrLaunchOperations.filter {
            shouldFail($0.value.operation)
        }
        for (handleID, pending) in matches {
            herdrLaunchConfirmationTasks.removeValue(
                forKey: handleID
            )?.cancel()
            pendingHerdrLaunchOperations.removeValue(forKey: handleID)
            herdrLifecycleCoordinator.finish(
                pending.operation,
                outcome: .failed
            )
        }
    }

    func pendingSSHHostKeyConfirmation(
        for host: SSHHost,
        reviewID: UUID = UUID()
    ) async -> Result<SSHHostKeyReviewRequirement, HostProbeError> {
        guard let resolved = resolvedSSHHost(host) else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        return await mapSSHHostTrustRequirement(
            hostSSHSession(
                for: resolved,
                ownerID: reviewID
            ).pendingRequirement()
        )
    }

    func cancelPresentationSSHAcquisition() {
        guard let presentationSSHSessionID else { return }
        removePresentationSSHSession(
            presentationSSHSessionID,
            cancel: true
        )
    }

    /// Leases for file-preview downloads, which only run commands.
    private var previewSSHConnectionProvider: TerminalPreviewSource.Provider {
        { [weak self] hostID, info in
            guard let self else { throw CancellationError() }
            return try await acquirePresentationSSHConnection(
                hostID: hostID,
                info: info,
                purpose: .commands
            )
        }
    }

    /// Leases a connection for a presentation. Terminals reserve a place on
    /// a master; checks that only run commands, such as a reconnect probe,
    /// use `.commands` so they never take a terminal's place.
    func acquirePresentationSSHConnection(
        hostID: UUID,
        info: SSHHostInfo,
        purpose: KwtSSHConnectionPurpose = .terminal
    ) async throws -> KwtSSHConnection {
        let demoArguments = demoSSHIsolationArguments(
            environment: presentationSSHEnvironment
        )
        if !demoArguments.isEmpty {
            return KwtSSHConnection(
                arguments: demoArguments,
                routeIdentity: SSHDestination.demoRouteIdentity(info),
                generation: 0
            )
        }
        if let presentationSSHConnectionProvider {
            return try await presentationSSHConnectionProvider(hostID, info)
        }
        let destination = SSHDestination.render(info)
        let sessionID = UUID()
        let session = KwtSSHConnectionSession(
            host: info,
            destination: destination,
            coordinator: presentationSSHAcquisitionCoordinator,
            purpose: purpose,
            onPresentationRequired: { [weak self] in
                self?.presentationSSHSessionNeedsAttention(sessionID)
            }
        )
        presentationSSHSessions[sessionID] = session
        presentationSSHSessionOrder.append(sessionID)
        do {
            let connection = try await withTaskCancellationHandler {
                try await session.takeConnection(waitingAcrossRetries: true)
            } onCancel: { [weak self] in
                Task { @MainActor in
                    self?.removePresentationSSHSession(
                        sessionID,
                        cancel: true
                    )
                }
            }
            removePresentationSSHSession(sessionID, cancel: false)
            return connection
        } catch {
            if session.needsPresentation {
                presentationSSHSessionNeedsAttention(sessionID)
            } else {
                removePresentationSSHSession(sessionID, cancel: false)
            }
            throw error
        }
    }

    private func presentationSSHSessionNeedsAttention(_ sessionID: UUID) {
        guard presentationSSHSessions[sessionID]?.needsPresentation == true
        else { return }
        if let activeID = presentationSSHSessionID,
           presentationSSHSessions[activeID]?.needsPresentation == true {
            return
        }
        presentationSSHSessionID = sessionID
        presentationSSHSession = presentationSSHSessions[sessionID]
    }

    private func isWaitingForSSHBrowserAuthentication(on host: CommandHost) -> Bool {
        guard case let .ssh(info) = host else { return false }
        return presentationSSHSessions.values.contains {
            $0.finalHost == info && $0.isAwaitingBrowserAuthentication
        }
    }

    private func removePresentationSSHSession(
        _ sessionID: UUID,
        cancel: Bool
    ) {
        guard let session = presentationSSHSessions.removeValue(
            forKey: sessionID
        ) else { return }
        presentationSSHSessionOrder.removeAll { $0 == sessionID }
        if cancel {
            session.cancel()
        }
        guard presentationSSHSessionID == sessionID else { return }
        presentationSSHSessionID = nil
        presentationSSHSession = nil
        if let nextID = presentationSSHSessionOrder.first(where: {
            presentationSSHSessions[$0]?.needsPresentation == true
        }) {
            presentationSSHSessionID = nextID
            presentationSSHSession = presentationSSHSessions[nextID]
        }
    }

    private func cancelAllPresentationSSHAcquisitions() {
        let sessions = Array(presentationSSHSessions.values)
        presentationSSHSessions.removeAll()
        presentationSSHSessionOrder.removeAll()
        presentationSSHSessionID = nil
        presentationSSHSession = nil
        sessions.forEach { $0.cancel() }
    }

    func pendingSSHHostKeyConfirmation(
        forHostID hostID: UUID
    ) async -> Result<SSHHostKeyReviewRequirement, HostProbeError> {
        guard let host = configuredSSHHost(for: hostID) else {
            return .failure(.message(
                "The selected remote host is no longer configured."
            ))
        }
        return await pendingSSHHostKeyConfirmation(
            for: host,
            reviewID: hostID
        )
    }

    func sshConnectionRecovery(
        forHostID hostID: UUID,
        inventoryWarning: String
    ) async -> SSHConnectionRecoveryResult {
        guard let host = configuredSSHHost(for: hostID) else {
            return .connectionIssue(
                "The selected remote host is no longer configured."
            )
        }

        let trustResult = await pendingSSHHostKeyConfirmation(
            for: host,
            reviewID: hostID
        )
        switch trustResult {
        case let .success(requirement):
            switch requirement {
            case let .confirmation(confirmation):
                return .hostKey(confirmation)
            case .authenticationRequired:
                return .authenticationRequired
            case .none:
                break
            }
        case let .failure(error):
            return .connectionIssue(error.displayMessage)
        }

        switch await probeSSHHost(host, reviewID: hostID) {
        case let .success(summary):
            let diagnostic = summary.diagnostics.first.map {
                "\($0.summary) \($0.recoverySuggestion)"
            }
            if summary.host.lastKnownReachable {
                return .inventoryIssue(diagnostic ?? inventoryWarning)
            }
            if summary.diagnostics.first?.code == .sshAuthenticationFailed {
                return .authenticationRequired
            }
            return .connectionIssue(
                diagnostic ?? "Ghosthub could not reach this host over SSH."
            )
        case let .failure(error):
            return .connectionIssue(error.displayMessage)
        }
    }

    func trustSSHHostKey(
        _ confirmation: SSHHostKeyConfirmation,
        for host: SSHHost
    ) async -> Result<SSHHostKeyConfirmation?, HostProbeError> {
        guard let resolved = resolvedSSHHost(host) else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        let session = hostSSHSession(for: resolved)
        guard session.hostKeyConfirmation == confirmation else {
            return .failure(.message(
                "The SSH host-key requirement changed. Review it and try again."
            ))
        }
        session.trust(confirmation)
        return await mapSSHHostTrustRequirement(
            session.pendingRequirement()
        ).map { requirement in
            switch requirement {
            case let .confirmation(confirmation):
                return confirmation
            case .authenticationRequired, .none:
                return nil
            }
        }
    }

    func trustSSHHostKey(
        _ confirmation: SSHHostKeyConfirmation,
        forHostID hostID: UUID
    ) async -> Result<SSHHostKeyConfirmation?, HostProbeError> {
        guard let host = configuredSSHHost(for: hostID) else {
            return .failure(.message(
                "The selected remote host is no longer configured."
            ))
        }
        return await trustSSHHostKey(confirmation, for: host)
    }

    func sshAuthenticationView(
        surfaceID: UUID,
        for host: SSHHost
    ) -> AnyView? {
        guard let resolved = resolvedSSHHost(host) else { return nil }
        guard hostSSHSessionDestination == resolved.destination,
              let session = hostSSHSession,
              session.finalHost == resolved.info
        else { return nil }
        hostSSHSessionSurfaceID = surfaceID
        return AnyView(
            KwtSSHAuthenticationView(
                session: session,
                onCancel: { [weak self] in
                    self?.cancelSSHAuthentication(surfaceID: surfaceID)
                }
            )
            .id(ObjectIdentifier(session))
        )
    }

    func sshAuthenticationView(forHostID hostID: UUID) -> AnyView? {
        guard let host = configuredSSHHost(for: hostID) else { return nil }
        return sshAuthenticationView(surfaceID: hostID, for: host)
    }

    func isSSHAuthenticationReady(
        for host: SSHHost
    ) async -> SSHAuthenticationReadiness {
        guard let resolved = resolvedSSHHost(host) else { return .pending }
        guard hostSSHSessionDestination == resolved.destination,
              let session = hostSSHSession
        else { return .pending }
        guard session.finalHost == resolved.info else { return .reviewRequired }
        switch session.state {
        case .connected:
            return .connected
        case .configurationChanged:
            return .reviewRequired
        case .starting, .prompt, .browserAuthentication, .verifying, .failed:
            return .pending
        }
    }

    func isSSHAuthenticationReady(
        forHostID hostID: UUID
    ) async -> SSHAuthenticationReadiness {
        guard let host = configuredSSHHost(for: hostID) else { return .pending }
        return await isSSHAuthenticationReady(for: host)
    }

    func probeExeAccountConnection(
        _ account: ExeAccount,
        probe: @escaping @Sendable (
            ExeAccount, KwtSSHConnection?
        ) async -> ExeAccountConnectionProbeResult = { account, connection in
            await ExeVMClient().connectionProbe(
                for: account,
                connection: connection
            )
        }
    ) async -> ExeAccountConnectionProbeResult {
        let destination = account.sshDestination.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
        let retainedConnection: KwtSSHConnection?
        if hostSSHSessionDestination == destination,
           let session = hostSSHSession,
           session.state == .connected {
            do {
                retainedConnection = try await session.takeConnection()
                hostSSHSession = nil
                hostSSHSessionDestination = nil
                hostSSHSessionOwnerID = nil
                hostSSHSessionSurfaceID = nil
            } catch {
                return .failed(error.localizedDescription)
            }
        } else {
            retainedConnection = nil
        }

        let result = await probe(account, retainedConnection)
        guard let retainedConnection else { return result }
        do {
            try await retainedConnection.release()
            return result
        } catch {
            return .failed(
                "Ghosthub could not release the SSH connection: "
                    + error.localizedDescription
            )
        }
    }

    func cancelSSHAuthentication(surfaceID: UUID) {
        guard hostSSHSessionOwnerID == surfaceID
            || hostSSHSessionSurfaceID == surfaceID
        else { return }
        let session = hostSSHSession
        hostSSHSession = nil
        hostSSHSessionDestination = nil
        hostSSHSessionOwnerID = nil
        hostSSHSessionSurfaceID = nil
        session?.cancel()
    }

    func retainSSHAuthenticationForHandoff(surfaceID: UUID) {
        guard hostSSHSessionSurfaceID == surfaceID,
              hostSSHSession?.state == .connected
        else { return }
        hostSSHSessionSurfaceID = nil
    }

    func completeSSHAuthentication(
        surfaceID: UUID,
        startingNextOwner: @MainActor () -> Void
    ) async {
        guard hostSSHSessionSurfaceID == surfaceID,
              let session = hostSSHSession,
              session.state == .connected
        else {
            startingNextOwner()
            return
        }
        hostSSHSession = nil
        hostSSHSessionDestination = nil
        hostSSHSessionOwnerID = nil
        hostSSHSessionSurfaceID = nil
        do {
            let connection = try await session.takeConnection()
            await connection.handoffToNextOwner(starting: startingNextOwner)
        } catch {
            session.cancel()
            startingNextOwner()
        }
    }

    private func mapSSHHostTrustRequirement(
        _ result: Result<SSHHostTrustRequirement, HostProbeError>
    ) -> Result<SSHHostKeyReviewRequirement, HostProbeError> {
        switch result {
        case let .success(requirement):
            switch requirement {
            case let .confirmation(confirmation):
                return .success(.confirmation(confirmation))
            case .authentication:
                return .success(.authenticationRequired)
            case .none:
                return .success(.none)
            }
        case let .failure(error):
            return .failure(error)
        }
    }

    private func hostSSHSession(
        for resolved: (info: SSHHostInfo, destination: String),
        ownerID: UUID? = nil
    ) -> KwtSSHConnectionSession {
        if hostSSHSessionDestination == resolved.destination,
           let hostSSHSession,
           hostSSHSession.finalHost == resolved.info {
            switch hostSSHSession.state {
            case .failed, .configurationChanged:
                break
            case .starting, .prompt, .browserAuthentication, .verifying, .connected:
                if let ownerID {
                    hostSSHSessionOwnerID = ownerID
                }
                return hostSSHSession
            }
        }
        hostSSHSession?.cancel()
        let session = hostSSHSessionProvider(
            resolved.info,
            resolved.destination
        )
        hostSSHSession = session
        hostSSHSessionDestination = resolved.destination
        hostSSHSessionOwnerID = ownerID
        hostSSHSessionSurfaceID = nil
        return session
    }

    private func configuredSSHHost(for hostID: UUID) -> SSHHost? {
        guard let host = snapshot.host(id: hostID),
              host.kind == .remote,
              let destination = host.sshDestination else { return nil }
        return SSHHost(
            configKey: host.configKey,
            name: host.name,
            platform: host.platform,
            sshDestination: destination,
            compression: host.sshCompression,
            forwardAgent: host.sshForwardAgent
        )
    }

    private func ensureRemoteKwtForOperation(
        on host: SSHHost,
        hostID: UUID? = nil
    ) async throws {
        guard host.platform == .macOS || host.platform == .linux else {
            return
        }
        do {
            try await kwtRemoteProvisioner(host)
            if let hostID {
                kwtAvailabilityByHost[hostID] = true
                kwtInventoryFailuresByHost.removeValue(forKey: hostID)
                applyInventoryOverlayIfNeeded()
                updateWorkspaceInventoryState()
            }
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            if let hostID {
                markRemoteKwtUnavailable(hostID: hostID)
            }
            throw error
        }
    }

    private func ensureRemoteKwtForOperation(hostID: UUID) async throws {
        guard let host = configuredSSHHost(for: hostID) else { return }
        try await ensureRemoteKwtForOperation(on: host, hostID: hostID)
    }

    private func resolvedSSHHost(
        _ host: SSHHost
    ) -> (info: SSHHostInfo, destination: String)? {
        let destination = host.sshDestination.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
        guard let parsed = CommandHostResolver.parseSSHDestination(
            destination
        ) else {
            return nil
        }
        return (
            SSHHostInfo(
                user: parsed.user,
                hostname: parsed.hostname,
                port: parsed.port,
                platform: host.platform == .windows ? .windows : .posix,
                compression: host.compression,
                forwardAgent: host.forwardAgent
            ),
            destination
        )
    }

    func probeSSHHost(
        _ host: SSHHost,
        reviewID: UUID? = nil,
        protocolNonce: String = UUID().uuidString
    ) async -> Result<
        HostProbeSummary,
        HostProbeError
    > {
        guard let resolved = resolvedSSHHost(host) else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        let sshHost = resolved.info
        let sshHostProbeRunner = sshHostProbeRunner
        let kwtPrelude = KwtBinaryLocator.remoteCommandPrelude(
            revision: KwtBinaryLocator.bundledRemoteRevision()
        )
        let windowsKwtRelativePath =
            KwtBinaryLocator.windowsRemoteManagedRelativePath(
                revision: KwtBinaryLocator.bundledRemoteRevision()
            )
        let protocolStart = "GHOSTHUB_SSH_PROBE_\(protocolNonce)_START"
        let protocolEnd = "GHOSTHUB_SSH_PROBE_\(protocolNonce)_END"
        let probeCommand: String
        if host.platform == .windows {
            probeCommand = """
            $ErrorActionPreference = 'Stop'
            [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
            $OutputEncoding = [Console]::OutputEncoding
            [Console]::Out.WriteLine()
            Write-Output '\(protocolStart)'
            Write-Output 'GHOSTHUB_SSH_REACHED'
            $ghosthubMuxCommand = Get-Command tmux.exe -CommandType Application -ErrorAction SilentlyContinue
            if ($null -eq $ghosthubMuxCommand) {
                Write-Output 'GHOSTHUB_TMUX_UNAVAILABLE'
                Write-Output '\(protocolEnd)'
                exit 127
            }
            Write-Output 'GHOSTHUB_TMUX_AVAILABLE'
            $ghosthubMux = $ghosthubMuxCommand.Source
            & $ghosthubMux '-V' *> $null
            if ($LASTEXITCODE -ne 0) {
                Write-Output '\(protocolEnd)'
                exit $LASTEXITCODE
            }
            \(KwtPowerShellCommand.availabilityPrelude(
                managedRelativePath: windowsKwtRelativePath
            ))
            if ($ghosthubKwtAvailable) {
                Write-Output 'GHOSTHUB_KWT_AVAILABLE'
            } else {
                Write-Output 'GHOSTHUB_KWT_UNAVAILABLE'
            }
            Write-Output '\(protocolEnd)'
            """
        } else {
            probeCommand =
                "printf '\\n\(protocolStart)\\nGHOSTHUB_SSH_REACHED\\n'; "
                    + "ghosthub_tmux_path=$(command -v tmux) || { "
                    + "printf 'GHOSTHUB_TMUX_UNAVAILABLE\\n\(protocolEnd)\\n'; "
                    + "exit 127; }; "
                    + "printf 'GHOSTHUB_TMUX_AVAILABLE\\n'; "
                    + "\"$ghosthub_tmux_path\" -V >/dev/null || { "
                    + "ghosthub_probe_status=$?; "
                    + "printf '\(protocolEnd)\\n'; "
                    + "exit \"$ghosthub_probe_status\"; }; "
                    + "if ( \(kwtPrelude): ); then "
                    + "printf 'GHOSTHUB_KWT_AVAILABLE\\n'; "
                    + "else printf 'GHOSTHUB_KWT_UNAVAILABLE\\n'; fi; "
                    + "printf '\(protocolEnd)\\n'"
        }
        let connection: KwtSSHConnection
        if let hostSSHConnectionProvider {
            do {
                connection = try await hostSSHConnectionProvider(
                    sshHost,
                    resolved.destination
                )
            } catch {
                return .failure(.message(error.localizedDescription))
            }
        } else {
            let session = hostSSHSession(
                for: resolved,
                ownerID: reviewID
            )
            switch await session.pendingRequirement() {
            case .success(.confirmation):
                return Self.pendingSSHProbeSummary(
                    host: host,
                    diagnostic: RemoteHostDiagnostic(
                        code: .sshConnectionFailed,
                        severity: .error,
                        summary: "The SSH host key needs review.",
                        recoverySuggestion:
                        "Review and approve the host identity before reconnecting."
                    )
                )
            case .success(.authentication):
                return Self.pendingSSHProbeSummary(
                    host: host,
                    diagnostic: RemoteHostDiagnostic(
                        code: .sshAuthenticationFailed,
                        severity: .error,
                        summary: "SSH authentication is required.",
                        recoverySuggestion:
                        "Enter the password or verification code requested by OpenSSH."
                    )
                )
            case .success(.none):
                do {
                    connection = try await session.takeConnection()
                    if hostSSHSession === session {
                        hostSSHSession = nil
                        hostSSHSessionDestination = nil
                        hostSSHSessionOwnerID = nil
                        hostSSHSessionSurfaceID = nil
                    }
                } catch {
                    return .failure(.message(error.localizedDescription))
                }
            case let .failure(error):
                return .failure(error)
            }
        }
        let probe = await BlockingTask.run {
            let result = sshHostProbeRunner(
                sshHost,
                connection.arguments,
                probeCommand
            )
            let protocolLines = Self.sshProbeProtocolLines(
                result.stdout,
                start: protocolStart,
                end: protocolEnd
            ) ?? []
            let sshReached = protocolLines.contains("GHOSTHUB_SSH_REACHED")
            let tmuxAvailable = protocolLines.contains(
                "GHOSTHUB_TMUX_AVAILABLE"
            )
            let kwtAvailable = protocolLines.contains(
                "GHOSTHUB_KWT_AVAILABLE"
            )
            let diagnostics: [RemoteHostDiagnostic]
            if !sshReached {
                diagnostics = [SSHConnectionFailure.diagnostic(
                    status: result.status,
                    output: result.stderr
                )]
            } else if !tmuxAvailable {
                diagnostics = [RemoteHostDiagnostic(
                    code: .missingTmux,
                    severity: .error,
                    summary: host.platform == .windows
                        ? "psmux is not available."
                        : "tmux is not available.",
                    recoverySuggestion: host.platform == .windows
                        ? "Install psmux and ensure its tmux.exe alias is on "
                        + "PATH for this SSH account, then test again."
                        : "Install tmux on this host, then test again."
                )]
            } else if result.status != 0 {
                diagnostics = [RemoteHostDiagnostic(
                    code: .probeFailure,
                    severity: .error,
                    summary: host.platform == .windows
                        ? "psmux did not respond successfully."
                        : "tmux did not respond successfully.",
                    recoverySuggestion:
                    "Run the tmux version command on the host and resolve "
                        + "the reported error, then test again."
                )]
            } else if !kwtAvailable, host.platform == .windows {
                diagnostics = [.missingKwtCapability]
            } else {
                diagnostics = []
            }
            let summary: Result<HostProbeSummary, HostProbeError> =
                .success(HostProbeSummary(
                    host: HostSummary(
                        id: UUID(),
                        configKey: host.configKey,
                        name: host.name,
                        kind: .remote,
                        platform: host.platform,
                        sshDestination: host.sshDestination,
                        preferredTransport: .ssh,
                        lastKnownReachable: sshReached,
                        lastSeenAt: sshReached ? Date() : nil,
                        remoteDiagnostics: diagnostics,
                        decodedConnectionState: !sshReached
                            ? .offline
                            : result.status == 0 ? .online : .degraded
                    )
                ))
            return (summary, result)
        }
        if SSHConnectionFailure.indicatesUnusableConnection(
            status: probe.1.status,
            output: probe.1.stderr
        ) {
            await connection.invalidate()
        }
        do {
            try await connection.release()
        } catch {
            return .failure(.message(
                "Ghosthub could not release the SSH connection: "
                    + error.localizedDescription
            ))
        }
        return probe.0
    }

    private nonisolated static func pendingSSHProbeSummary(
        host: SSHHost,
        diagnostic: RemoteHostDiagnostic
    ) -> Result<HostProbeSummary, HostProbeError> {
        .success(HostProbeSummary(host: HostSummary(
            id: UUID(),
            configKey: host.configKey,
            name: host.name,
            kind: .remote,
            platform: host.platform,
            sshDestination: host.sshDestination,
            preferredTransport: .ssh,
            lastKnownReachable: false,
            lastSeenAt: nil,
            remoteDiagnostics: [diagnostic],
            decodedConnectionState: .offline
        )))
    }

    nonisolated static func sshProbeProtocolLines(
        _ output: String,
        start: String,
        end: String
    ) -> Set<String>? {
        let lines = output.split(
            separator: "\n",
            omittingEmptySubsequences: false
        ).map { String($0).trimmingCharacters(in: .newlines) }
        guard let startIndex = lines.firstIndex(of: start),
              let endIndex = lines[lines.index(after: startIndex)...]
              .firstIndex(of: end)
        else { return nil }
        return Set(lines[lines.index(after: startIndex) ..< endIndex])
    }

    func installRemoteKwt(
        on host: SSHHost
    ) async -> Result<Void, HostProbeError> {
        do {
            let hostID = snapshot.hosts.first {
                $0.configKey == host.configKey
            }?.id
            try await kwtRemoteInstaller(host)
            if let hostID {
                kwtAvailabilityByHost[hostID] = true
                kwtInventoryFailuresByHost.removeValue(forKey: hostID)
                applyInventoryOverlayIfNeeded()
                updateWorkspaceInventoryState()
            }
            refreshHosts()
            refreshKwtInventory()
            return .success(())
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    func installWindowsKwt(
        on host: SSHHost
    ) async -> Result<Void, HostProbeError> {
        switch await KwtWindowsInstaller().install(on: host) {
        case .success:
            refreshHosts()
            refreshKwtInventory()
            return .success(())
        case let .failure(error):
            return .failure(.message(error.localizedDescription))
        }
    }

    /// Reads or installs kwt agent hooks on this Mac (nil) or a POSIX SSH
    /// host, provisioning the managed kwt there first.
    func agentHooks(
        _ action: KwtAgentHookClient.Action,
        on host: SSHHost?
    ) async -> Result<[AgentHookSetupStatus], HostProbeError> {
        // Settings may hold unsaved connection edits, so the result says
        // nothing about the saved host's kwt; inventory tracks that.
        let readToken = action == .status
            ? AgentHookMaintainer.shared.beginRead(for: host)
            : nil
        let result = await KwtAgentHookClient().run(action, on: host) { [weak self] host in
            try await self?.ensureRemoteKwtForOperation(on: host)
        }
        AgentHookMaintainer.shared.record(result, for: host, afterRead: readToken)
        return result
    }

    func registerRemoteProject(
        _ projectPath: String,
        on host: SSHHost
    ) async -> Result<String, HostProbeError> {
        let destination = host.sshDestination.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
        guard let sshHost = CommandHostResolver.parseSSHDestination(
            destination
        ) else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        let target = CommandHost.ssh(SSHHostInfo(
            user: sshHost.user,
            hostname: sshHost.hostname,
            port: sshHost.port,
            platform: host.platform == .windows ? .windows : .posix,
            compression: host.compression,
            forwardAgent: host.forwardAgent
        ))
        // Settings may hold unsaved edits to a saved host. Registration
        // must use the saved connection, and checking first keeps a failed
        // attempt at another address from marking the saved host's kwt.
        let savedHost = snapshot.hosts.first { $0.configKey == host.configKey }
        if let savedHost, CommandHostResolver.resolve(savedHost) != target {
            return .failure(.message("Save the connection before adding a project."))
        }
        var provisioningHost = host
        provisioningHost.sshDestination = destination
        let hostID = savedHost?.id
        return await performProjectRegistration(
            projectPath,
            on: target,
            provisioningHost: provisioningHost,
            hostID: hostID,
            revalidatingHostID: hostID
        )
    }

    func registerProject(
        _ projectPath: String,
        on host: HostSummary,
        expectedRouteIdentity: String? = nil
    ) async -> Result<String, HostProbeError> {
        guard let capturedTarget = CommandHostResolver.resolve(host) else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        guard let currentHost = snapshot.host(id: host.id),
              let currentTarget = CommandHostResolver.resolve(currentHost),
              currentTarget == capturedTarget
        else {
            return .failure(.message(
                "The host connection changed. Close Add Project and try again."
            ))
        }
        return await performProjectRegistration(
            projectPath,
            on: currentTarget,
            provisioningHost: configuredSSHHost(for: host.id),
            hostID: host.kind == .remote ? host.id : nil,
            revalidatingHostID: host.id,
            expectedRouteIdentity: expectedRouteIdentity
        )
    }

    func browseDirectory(
        _ path: String, on host: HostSummary
    ) async -> Result<DirectoryListing, HostProbeError> {
        do {
            let target = try await directoryCommandTarget(host)
            let listing = try await KwtDirectoryClient().browse(path, on: target)
            guard let current = snapshot.host(id: host.id),
                  CommandHostResolver.resolve(current) == target else {
                return .failure(.message("The host connection changed. Reopen the folder."))
            }
            return .success(listing)
        } catch let error as HostProbeError {
            return .failure(error)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    func registerDirectory(
        _ path: String, on host: HostSummary,
        expectedRouteIdentity: String? = nil
    ) async -> Result<String, HostProbeError> {
        do {
            let target = try await directoryCommandTarget(host)
            let registryHost = projectRegistryHost(for: target)
            guard worktreeMutationCoordinator.acquireProjectRegistry(host: registryHost) else {
                return .failure(
                    .message("Another project or worktree change is already in progress.")
                )
            }
            defer { worktreeMutationCoordinator.releaseProjectRegistry(host: registryHost) }
            try await KwtDirectoryClient().register(
                path, on: target, expectedRouteIdentity: expectedRouteIdentity
            )
            refreshKwtInventory()
            return .success(path)
        } catch let error as HostProbeError {
            return .failure(error)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    func prepareDirectoryRemoval(
        _ directory: DirectoryWorkspaceSummary, on host: HostSummary
    ) async -> Result<DirectoryRemovalRequest, HostProbeError> {
        do {
            let target = try await directoryCommandTarget(host)
            let route = try await KwtDirectoryClient().prepareRemoval(directory, on: target)
            guard let current = snapshot.host(id: host.id),
                  CommandHostResolver.resolve(current) == target else {
                return .failure(
                    .message("The host connection changed. Choose Remove Directory again.")
                )
            }
            return .success(DirectoryRemovalRequest(
                directory: directory, confirmedHost: host, routeIdentity: route
            ))
        } catch let error as HostProbeError {
            return .failure(error)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    func unregisterDirectory(
        _ request: DirectoryRemovalRequest
    ) async -> Result<String, HostProbeError> {
        let directory = request.directory
        let host = request.confirmedHost
        do {
            let target = try await directoryCommandTarget(host)
            let registryHost = projectRegistryHost(for: target)
            guard worktreeMutationCoordinator.acquireProjectRegistry(host: registryHost) else {
                return .failure(
                    .message("Another project or worktree change is already in progress.")
                )
            }
            defer { worktreeMutationCoordinator.releaseProjectRegistry(host: registryHost) }
            guard directory.hostID == host.id,
                  let current = snapshot.directoryWorkspaces
                  .first(where: { $0.id == directory.id }),
                  current.hostID == directory.hostID,
                  current.name.utf8.elementsEqual(directory.name.utf8),
                  DirectoryPaths.key(current.path) == DirectoryPaths.key(directory.path) else {
                return .failure(.message("The directory registration changed. Reopen its menu."))
            }
            try await KwtDirectoryClient().unregister(
                directory, on: target, expectedRouteIdentity: request.routeIdentity
            )
            refreshKwtInventory()
            return .success(directory.path)
        } catch let error as HostProbeError {
            return .failure(error)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    private func directoryCommandTarget(_ host: HostSummary) async throws -> CommandHost {
        guard let target = CommandHostResolver.resolve(host),
              let current = snapshot.host(id: host.id),
              current.canRegisterProjects,
              CommandHostResolver.resolve(current) == target else {
            throw HostProbeError.message("The host connection changed. Reopen the folder.")
        }
        if let configured = configuredSSHHost(for: host.id) {
            try await ensureRemoteKwtForOperation(on: configured, hostID: host.id)
        }
        try Task.checkCancellation()
        guard let current = snapshot.host(id: host.id),
              CommandHostResolver.resolve(current) == target else {
            throw HostProbeError.message("The host connection changed. Reopen the folder.")
        }
        return target
    }

    func recoverProject(
        _ project: ProjectSummary,
        to destination: String,
        on host: HostSummary
    ) async -> Result<String, HostProbeError> {
        guard let target = CommandHostResolver.resolve(host),
              validatedProjectRemovalTarget(
                  project, confirmedHostID: host.id, capturedTarget: target
              ) != nil
        else {
            return .failure(
                .message("The project or host changed. Reopen Locate Folder and try again.")
            )
        }
        let registryHost = projectRegistryHost(for: target)
        guard worktreeMutationCoordinator.acquireProjectRegistry(host: registryHost) else {
            return .failure(.message("Another project or worktree change is already in progress."))
        }
        defer { worktreeMutationCoordinator.releaseProjectRegistry(host: registryHost) }
        do {
            let route: String?
            if case let .ssh(info) = target {
                if let configured = configuredSSHHost(for: host.id) {
                    try await ensureRemoteKwtForOperation(on: configured, hostID: host.id)
                }
                route = try await sshRouteIdentityResolver(info)
            } else {
                route = nil
            }
            guard validatedProjectRemovalTarget(
                project, confirmedHostID: host.id, capturedTarget: target
            ) != nil else {
                return .failure(
                    .message("The project or host changed. Reopen Locate Folder and try again.")
                )
            }
            let recovered = try await kwtProjectRecovery(project, destination, route, target)
            noteProjectRegistration(recovered, on: target)
            return .success(recovered.name)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    /// Announces a registration once per command host; the store applies it
    /// to every host identity that resolves there.
    private func noteProjectRegistration(
        _ project: KwtProjectRecord,
        on target: CommandHost
    ) {
        guard let hostID = inventoryHosts
            .filter({ $0.value == target })
            .keys.min(by: { $0.uuidString < $1.uuidString })
        else {
            workspaceInventoryStore.noteProjectRegistration(
                on: target,
                projectIdentity: project.repository,
                projectPath: project.path
            )
            return
        }
        worktreeMutationCoordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: project.repository,
            projectPath: project.path
        )
    }

    private func performProjectRegistration(
        _ projectPath: String,
        on target: CommandHost,
        provisioningHost: SSHHost?,
        hostID: UUID?,
        revalidatingHostID: UUID?,
        expectedRouteIdentity: String? = nil
    ) async -> Result<String, HostProbeError> {
        let registryHost = projectRegistryHost(for: target)
        guard worktreeMutationCoordinator.acquireProjectRegistry(
            host: registryHost
        ) else {
            return .failure(.message(
                "Another project or worktree change is already in progress."
            ))
        }
        defer {
            worktreeMutationCoordinator.releaseProjectRegistry(
                host: registryHost
            )
        }
        do {
            if let provisioningHost {
                try await ensureRemoteKwtForOperation(
                    on: provisioningHost,
                    hostID: hostID
                )
            }
            if let revalidatingHostID {
                guard let currentHost = snapshot.host(
                    id: revalidatingHostID
                ),
                    CommandHostResolver.resolve(currentHost) == target
                else {
                    return .failure(.message(
                        "The host connection changed. "
                            + "Close Add Project and try again."
                    ))
                }
            }
            let project: KwtProjectRecord
            if let expectedRouteIdentity {
                project = try await KwtProjectRegistryClient().register(
                    projectPath: projectPath, on: target,
                    expectedRouteIdentity: expectedRouteIdentity
                )
            } else {
                project = try await kwtProjectRegistration(projectPath, target)
            }
            noteProjectRegistration(project, on: target)
            return .success(project.name)
        } catch {
            if expectedRouteIdentity != nil,
               let commandError = error as? KwtProjectCommandError,
               case .routeChanged = commandError {
                return .failure(.message(
                    "The host connection changed. Refresh the parent folder."
                ))
            }
            if let hostID {
                recordKwtUnavailability(error, hostID: hostID)
            }
            return .failure(.message(error.localizedDescription))
        }
    }

    func prepareProjectRemoval(
        _ project: ProjectSummary,
        confirmedHost: HostSummary
    ) async throws -> ProjectRemovalRequest {
        guard let capturedTarget = CommandHostResolver.resolve(confirmedHost),
              let current = validatedProjectRemovalTarget(
                  project,
                  confirmedHostID: confirmedHost.id,
                  capturedTarget: capturedTarget
              ),
              current.project.registrationFingerprint
              == project.registrationFingerprint
        else {
            throw projectRemovalTargetChangedError
        }
        let routeIdentity: String?
        switch current.host {
        case .local:
            routeIdentity = nil
        case let .ssh(info):
            routeIdentity = try await sshRouteIdentityResolver(info)
        }
        guard validatedProjectRemovalTarget(
            current.project,
            confirmedHostID: confirmedHost.id,
            capturedTarget: capturedTarget
        ) != nil else {
            throw projectRemovalTargetChangedError
        }
        return ProjectRemovalRequest(
            project: project,
            confirmedHost: confirmedHost,
            routeIdentity: routeIdentity
        )
    }

    func unregisterProject(
        _ project: ProjectSummary,
        confirmedHost: HostSummary
    ) async -> Result<String, HostProbeError> {
        do {
            guard let host = CommandHostResolver.resolve(confirmedHost)
            else { throw projectRemovalTargetChangedError }
            let routeIdentity: String?
            switch host {
            case .local:
                routeIdentity = nil
            case let .ssh(info):
                routeIdentity = try await sshRouteIdentityResolver(info)
            }
            let request = ProjectRemovalRequest(
                project: project,
                confirmedHost: confirmedHost,
                routeIdentity: routeIdentity
            )
            return await unregisterProject(request)
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    func unregisterProject(
        _ request: ProjectRemovalRequest
    ) async -> Result<String, HostProbeError> {
        let project = request.project
        let confirmedHost = request.confirmedHost
        guard let capturedTarget = CommandHostResolver.resolve(confirmedHost)
        else {
            return .failure(.message("Enter a valid SSH destination."))
        }
        guard let initial = validatedProjectRemovalTarget(
            project,
            confirmedHostID: confirmedHost.id,
            capturedTarget: capturedTarget
        )
        else {
            return .failure(projectRemovalTargetChangedError)
        }
        guard !project.registrationFingerprint.isEmpty else {
            refreshKwtInventory()
            return .failure(.message(
                "Refresh projects and confirm removal again."
            ))
        }
        let authorizedPath = project.rootPath
        let authorizedRepository = project.scopedKey
        let authorizedRegistration = project.registrationFingerprint
        guard !ownsWorktreeMutation else {
            return .failure(.message(
                "Another project or worktree change is already in progress."
            ))
        }
        ownsWorktreeMutation = true
        guard worktreeMutationCoordinator.acquireProjectRemoval(
            hostID: initial.project.hostID,
            projectIdentity: initial.project.scopedKey,
            registryHost: projectRegistryHost(for: capturedTarget)
        ) else {
            ownsWorktreeMutation = false
            return .failure(.message(
                "Another project or worktree change is already in progress."
            ))
        }
        invalidateKwtInventoryRefresh()
        let mutation = kwtMutationPublication(hostID: initial.project.hostID)
        var removalTombstones:
            Set<WorktreeMutationCoordinator.RemovalTombstone> = []
        var removesProject = false
        var allowsRemovalRestoration = true
        var reconciledRestorationTargets:
            Set<WorkspaceTmuxSessionSelection>?
        var quarantinesProjectRemoval = false
        let retainedProjectWorktrees = snapshot.worktrees.filter {
            $0.hostID == initial.project.hostID
                && $0.projectID == initial.project.id
        }
        defer {
            ownsWorktreeMutation = false
            if !quarantinesProjectRemoval {
                worktreeMutationCoordinator.release(
                    hostID: initial.project.hostID,
                    projectIdentity: initial.project.scopedKey,
                    removalTombstones: removalTombstones,
                    reconciledRestorationTargets:
                    reconciledRestorationTargets,
                    removesProject: removesProject,
                    allowsRemovalRestoration: allowsRemovalRestoration,
                    projectPath: initial.project.rootPath
                )
            }
        }

        do {
            try await ensureRemoteKwtForOperation(
                hostID: initial.project.hostID
            )
            guard validatedProjectRemovalTarget(
                project,
                confirmedHostID: confirmedHost.id,
                capturedTarget: capturedTarget
            ) != nil else {
                return .failure(projectRemovalTargetChangedError)
            }
            let refreshed = try await kwtInventoryLoader(initial.host)
            if let warning = refreshed.projectsWarning {
                return .failure(projectRemovalInventoryError(warning))
            }
            guard try await removalRouteIdentityMatches(
                request.routeIdentity,
                on: initial.host
            ) else {
                return .failure(projectRemovalTargetChangedError)
            }
            let refreshedProjectWorktrees = KwtSnapshotMerger.merge(
                refreshed,
                hostID: initial.project.hostID,
                into: snapshot
            ).worktrees.filter {
                $0.hostID == initial.project.hostID
                    && $0.projectID == initial.project.id
            }
            guard let probed = validatedProjectRemovalTarget(
                project,
                confirmedHostID: confirmedHost.id,
                capturedTarget: capturedTarget
            ) else {
                return .failure(projectRemovalTargetChangedError)
            }
            worktreeMutationCoordinator.reconcileRetiredProtectedEndpoints(
                after: refreshed,
                hostID: initial.project.hostID
            )
            if let protectedSessionError = await protectedSessionRemovalError(
                for: probed.project,
                on: probed.host,
                retaining: retainedProjectWorktrees
                    + refreshedProjectWorktrees
            ) {
                return .failure(protectedSessionError)
            }
            guard validatedProjectRemovalTarget(
                project,
                confirmedHostID: confirmedHost.id,
                capturedTarget: capturedTarget
            ) != nil else {
                return .failure(projectRemovalTargetChangedError)
            }
            applyAuthoritativeKwtInventory(
                refreshed,
                hostID: initial.project.hostID,
                publishToStore: false
            )
            guard let removal = validatedProjectRemovalTarget(
                project,
                confirmedHostID: confirmedHost.id,
                capturedTarget: capturedTarget
            ) else {
                return .failure(projectRemovalTargetChangedError)
            }
            let projectWorktrees = snapshot.worktrees.filter {
                $0.hostID == removal.project.hostID
                    && $0.projectID == removal.project.id
            }
            let preparedTombstones = Set(projectWorktrees.map { worktree in
                WorktreeMutationCoordinator.RemovalTombstone(
                    path: worktree.path,
                    generation: worktree.generation ?? ""
                )
            })
            worktreeMutationCoordinator.prepareRemoval(
                hostID: removal.project.hostID,
                projectIdentity: removal.project.scopedKey,
                worktrees: preparedTombstones,
                presentationTargets: Set(projectWorktrees.compactMap {
                    WorkspaceSidebarModel.tmuxSessionSelection(for: $0)
                })
            )
            do {
                let removed = try await kwtProjectRemoval(
                    authorizedPath,
                    authorizedRepository,
                    authorizedRegistration,
                    request.routeIdentity,
                    removal.host
                )
                guard validatedProjectRemovalTarget(
                    project,
                    confirmedHostID: confirmedHost.id,
                    capturedTarget: capturedTarget
                ) != nil else {
                    allowsRemovalRestoration = false
                    quarantinesProjectRemoval =
                        quarantineProjectRemovalIfHostIsResolvable(
                            removal.project,
                            on: removal.host
                        )
                    return .failure(projectRemovalTargetChangedError)
                }
                removalTombstones = preparedTombstones
                removesProject = true
                return .success(removed.name)
            } catch {
                let removalError = error
                recordKwtUnavailability(
                    removalError,
                    hostID: removal.project.hostID
                )
                if case let .commandFailed(
                    _, _, code, _, _, _
                ) = removalError as? KwtProjectCommandError,
                    [
                        "registration_changed",
                        "protected_session_live",
                        "protected_endpoint_inventory_incomplete",
                    ].contains(code) {
                    guard validatedProjectRemovalTarget(
                        project,
                        confirmedHostID: confirmedHost.id,
                        capturedTarget: capturedTarget
                    ) != nil else {
                        allowsRemovalRestoration = false
                        return .failure(projectRemovalTargetChangedError)
                    }
                    reconciledRestorationTargets = projectRestorationTargets(
                        hostID: removal.project.hostID,
                        projectIdentity: removal.project.scopedKey
                    )
                    return .failure(.message(
                        removalError.localizedDescription
                    ))
                }
                let reconciliation = await reconcileFailedProjectRemoval(
                    removal.project,
                    on: removal.host,
                    expectedRouteIdentity: request.routeIdentity,
                    mutation: mutation
                )
                guard snapshot.host(id: confirmedHost.id)
                    .flatMap(CommandHostResolver.resolve) == capturedTarget
                else {
                    allowsRemovalRestoration = false
                    quarantinesProjectRemoval =
                        quarantineProjectRemovalIfHostIsResolvable(
                            removal.project,
                            on: removal.host
                        )
                    return .failure(projectRemovalTargetChangedError)
                }
                switch reconciliation {
                case .removed:
                    removalTombstones = preparedTombstones
                    removesProject = true
                    return .success(removal.project.name)
                case let .present(restorationTargets):
                    reconciledRestorationTargets = restorationTargets
                    return .failure(.message(
                        removalError.localizedDescription
                    ))
                case .unverified:
                    allowsRemovalRestoration = false
                    quarantinesProjectRemoval = true
                    worktreeMutationCoordinator.quarantineProjectRemoval(
                        hostID: removal.project.hostID,
                        projectIdentity: removal.project.scopedKey,
                        projectPath: removal.project.rootPath,
                        host: removal.host
                    )
                    return .failure(.message(
                        removalError.localizedDescription
                    ))
                }
            }
        } catch {
            recordKwtUnavailability(
                error,
                hostID: initial.project.hostID
            )
            return .failure(.message(error.localizedDescription))
        }
    }

    private func quarantineProjectRemovalIfHostIsResolvable(
        _ project: ProjectSummary,
        on host: CommandHost
    ) -> Bool {
        guard snapshot.host(id: project.hostID)
            .flatMap(CommandHostResolver.resolve)?.hasSameEndpoint(as: host) == true
        else { return false }
        worktreeMutationCoordinator.quarantineProjectRemoval(
            hostID: project.hostID,
            projectIdentity: project.scopedKey,
            projectPath: project.rootPath,
            host: host
        )
        return true
    }

    private func projectRegistryHost(
        for host: CommandHost
    ) -> WorktreeMutationCoordinator.ProjectRegistryHost {
        let target = switch host {
        case .local:
            CommandHost.local
        case let .ssh(info):
            // Registry mutations concern the endpoint, regardless of the
            // compression used to reach it.
            CommandHost.ssh(SSHHostInfo(
                user: info.user,
                hostname: info.hostname.lowercased(),
                port: info.port ?? 22,
                platform: info.platform
            ))
        }
        return WorktreeMutationCoordinator.ProjectRegistryHost(
            target: target
        )
    }

    private enum FailedProjectRemovalReconciliation {
        case removed
        case present(Set<WorkspaceTmuxSessionSelection>)
        case unverified
    }

    private func reconcileFailedProjectRemoval(
        _ project: ProjectSummary,
        on host: CommandHost,
        expectedRouteIdentity: String?,
        mutation: WorkspaceInventoryStore.MutationPublication?
    ) async -> FailedProjectRemovalReconciliation {
        do {
            let inventory = try await removalReconciliationInventory(
                on: host,
                expectedRouteIdentity: expectedRouteIdentity
            )
            guard validatedProjectRemovalTarget(
                project,
                confirmedHostID: project.hostID,
                capturedTarget: host
            ) != nil else {
                return .unverified
            }
            guard inventory.projectsWarning == nil else {
                return .unverified
            }
            if let repositoryItem = inventory.projects.first(where: {
                $0.project.repository == project.scopedKey
            }) {
                guard repositoryItem.isComplete else {
                    return .unverified
                }
                applyAuthoritativeKwtInventory(
                    inventory,
                    hostID: project.hostID,
                    mutation: mutation
                )
                guard normalizedWorkspacePath(repositoryItem.project.path)
                    == normalizedWorkspacePath(project.rootPath)
                else { return .unverified }
                return .present(projectRestorationTargets(
                    hostID: project.hostID,
                    projectIdentity: project.scopedKey
                ))
            }
            if inventory.projects.contains(where: {
                normalizedWorkspacePath($0.project.path)
                    == normalizedWorkspacePath(project.rootPath)
            }) {
                applyAuthoritativeKwtInventory(
                    inventory,
                    hostID: project.hostID,
                    mutation: mutation
                )
                return .unverified
            }
            applyAuthoritativeKwtInventory(
                inventory,
                hostID: project.hostID,
                mutation: mutation
            )
            return .removed
        } catch {
            recordKwtUnavailability(error, hostID: project.hostID)
            return .unverified
        }
    }

    private func removalReconciliationInventory(
        on host: CommandHost,
        expectedRouteIdentity: String?
    ) async throws -> KwtHostInventory {
        try await kwtConditionalInventoryLoader(
            host,
            expectedRouteIdentity
        )
    }

    private var projectRemovalTargetChangedError: HostProbeError {
        .message(
            "The project or host connection changed. Try removing it again."
        )
    }

    private func validatedProjectOperationTarget(
        _ capturedProject: ProjectSummary,
        capturedHost: CommandHost
    ) -> (project: ProjectSummary, host: CommandHost)? {
        guard let currentProject = snapshot.project(id: capturedProject.id),
              currentProject.hostID == capturedProject.hostID,
              currentProject.scopedKey == capturedProject.scopedKey,
              currentProject.registryID == capturedProject.registryID,
              currentProject.rootPath == capturedProject.rootPath,
              currentProject.registrationFingerprint
              == capturedProject.registrationFingerprint,
              let currentHost = snapshot.host(id: capturedProject.hostID),
              let currentTarget = CommandHostResolver.resolve(currentHost),
              currentTarget == capturedHost
        else { return nil }
        return (currentProject, currentTarget)
    }

    private func projectRemovalInventoryError(
        _ message: String
    ) -> HostProbeError {
        .message(
            "Ghosthub could not verify the project's worktrees. " + message
        )
    }

    private func validatedProjectRemovalTarget(
        _ confirmedProject: ProjectSummary,
        confirmedHostID: UUID,
        capturedTarget: CommandHost
    ) -> (project: ProjectSummary, host: CommandHost)? {
        guard let currentProject = snapshot.project(id: confirmedProject.id),
              let currentHost = snapshot.host(id: confirmedProject.hostID)
        else { return nil }
        return Self.validatedProjectRemovalTarget(
            confirmedProject,
            confirmedHostID: confirmedHostID,
            capturedTarget: capturedTarget,
            currentProject: currentProject,
            currentHost: currentHost
        )
    }

    static func validatedProjectRemovalTarget(
        _ confirmedProject: ProjectSummary,
        confirmedHostID: UUID,
        capturedTarget: CommandHost,
        currentProject: ProjectSummary,
        currentHost: HostSummary
    ) -> (project: ProjectSummary, host: CommandHost)? {
        guard confirmedHostID == confirmedProject.hostID,
              currentProject.id == confirmedProject.id,
              currentProject.hostID == confirmedProject.hostID,
              currentProject.scopedKey == confirmedProject.scopedKey,
              currentProject.rootPath == confirmedProject.rootPath,
              currentHost.id == confirmedHostID,
              let currentTarget = CommandHostResolver.resolve(currentHost),
              currentTarget == capturedTarget
        else { return nil }
        return (currentProject, currentTarget)
    }

    private func protectedSessionRemovalError(
        for project: ProjectSummary,
        on host: CommandHost,
        retaining cachedWorktrees: [WorktreeSummary] = []
    ) async -> HostProbeError? {
        let protectedWorktrees = (snapshot.worktrees + cachedWorktrees).filter {
            $0.projectID == project.id
                && $0.hostID == project.hostID
                && $0.tmuxAttachMode == .protected
        }
        let localEndpoints = preferredProtectedEndpoints(
            protectedWorktrees.map { worktree in
                WorktreeMutationCoordinator.ProtectedEndpoint(
                    worktreeName: worktree.name,
                    worktreeIdentity: KwtWorktreeIdentity(
                        path: worktree.path,
                        generation: worktree.generation ?? ""
                    ),
                    selection: WorkspaceSidebarModel.tmuxSessionSelection(
                        for: worktree
                    )
                )
            }
        )
        let scope = WorktreeMutationCoordinator.Scope(
            hostID: project.hostID,
            projectIdentity: project.scopedKey
        )
        var probedEndpoints: Set<TmuxPresentationKey> = []
        while true {
            let protectedEndpoints = preferredProtectedEndpoints(
                Array(worktreeMutationCoordinator.protectedEndpoints(
                    in: scope
                )) + Array(localEndpoints)
            )
            if let unresolved = protectedEndpoints.first(where: {
                $0.selection == nil
            }) {
                return .message(
                    "Ghosthub could not verify a protected tmux session for "
                        + "worktree “\(unresolved.worktreeName)”. "
                        + "Refresh the host and "
                        + "try again."
                )
            }
            guard let selection = protectedEndpoints.lazy
                .compactMap(\.selection)
                .first(where: {
                    !probedEndpoints.contains(TmuxPresentationKey($0))
                })
            else { return nil }
            probedEndpoints.insert(TmuxPresentationKey(selection))
            do {
                _ = try await tmuxSessionIdentityReader(selection, host)
                return .message(
                    "Session “\(selection.name)” is still running on its "
                        + "protected tmux server. Kill it before removing "
                        + "project “\(project.name)”."
                )
            } catch TmuxSessionKillError.sessionNotRunning {
                worktreeMutationCoordinator.confirmProtectedEndpointAbsent(
                    selection,
                    in: scope
                )
                continue
            } catch {
                return .message(
                    "Ghosthub could not verify protected session "
                        + "“\(selection.name)”. \(error.localizedDescription)"
                )
            }
        }
    }

    private func preferredProtectedEndpoints(
        _ endpoints: [WorktreeMutationCoordinator.ProtectedEndpoint]
    ) -> Set<WorktreeMutationCoordinator.ProtectedEndpoint> {
        var resolved: [
            TmuxPresentationKey:
                WorktreeMutationCoordinator.ProtectedEndpoint
        ] = [:]
        var unresolved: [
            KwtWorktreeIdentity:
                WorktreeMutationCoordinator.ProtectedEndpoint
        ] = [:]
        for endpoint in endpoints {
            if let selection = endpoint.selection {
                resolved[TmuxPresentationKey(selection)] = endpoint
            } else if unresolved[endpoint.worktreeIdentity] == nil {
                unresolved[endpoint.worktreeIdentity] = endpoint
            }
        }
        let resolvedIdentities = Set(resolved.values.map(\.worktreeIdentity))
        return Set(resolved.values).union(unresolved.values.filter {
            !resolvedIdentities.contains($0.worktreeIdentity)
        })
    }

    private func fetchEnrichedSnapshot(
    ) throws -> WorkspaceSnapshot {
        guard !hasOverrideSnapshot else { return snapshot }
        var enriched = snapshot
        enriched.sessions = try database.fetchSessionSnapshot().sessions
        enriched = applyingConfiguredSSHHosts(
            configuredSSHHostsProvider(),
            exeHosts: configuredExeHostsProvider(),
            to: enriched
        )

        struct PresentationKey: Hashable {
            let hostConfigKey: String
            let worktreeScopedKey: String
        }

        let presentationRecords = try database.presentationState.fetchAll()
        let presentationByKey = Dictionary(
            uniqueKeysWithValues: presentationRecords.map { record in
                (
                    PresentationKey(
                        hostConfigKey: record.hostID,
                        worktreeScopedKey: record.scopedKey
                    ),
                    record
                )
            }
        )
        for index in enriched.worktrees.indices {
            let worktree = enriched.worktrees[index]
            guard let host = enriched.host(id: worktree.hostID),
                  let presentation = presentationByKey[
                      PresentationKey(
                          hostConfigKey: host.configKey,
                          worktreeScopedKey: worktree.scopedKey
                      )
                  ]
            else { continue }
            enriched.worktrees[index].lastViewedAt = presentation.lastViewedAt
            enriched.worktrees[index].lastAgentActivity =
                presentation.lastAgentActivity
        }
        return enriched
    }

    var worktreeVisibility: WorktreeVisibility {
        sceneSettings.worktreeVisibility()
    }

    private func syncTerminalConfig() {
        guard isFocusedWindow else { return }
        terminalRuntime.reloadConfig(
            projectRoot: selection.terminalConfigRoot(
                in: snapshot
            )
        )
    }

    func reloadTerminalConfig() {
        SettingsStore.shared.reloadShortcutConfiguration()
        if let issue = SettingsStore.shared.shortcutConfigurationIssue {
            AppLogger.shared.error(
                "shortcut configuration: \(issue.message)"
            )
        }
        terminalRuntime.reloadConfig(
            projectRoot: selection.terminalConfigRoot(
                in: snapshot
            ),
            force: true,
            notifyOnSuccess: true
        )
    }

    func setSidePanelVisible(_ isVisible: Bool) {
        panelRoutingService.setSidePanelVisible(isVisible)
    }

    func borrowedTmuxSessionView(
        host: HostSummary,
        sessionName: String,
        defersTerminalResize: Bool,
        onReconnectNow: @escaping () -> Void = {},
        onReviewConnection: @escaping () -> Void = {}
    ) -> AnyView? {
        guard CommandHostResolver.resolve(host) != nil else {
            return AnyView(
                ContentUnavailableView(
                    "SSH unavailable",
                    systemImage: "network.slash",
                    description: Text(
                        "Add an SSH address for \(host.name) in Hosts settings."
                    )
                )
            )
        }
        guard let selection = activeBorrowedTmuxSelection,
              selection.hostID == host.id,
              selection.name == sessionName,
              let handle = activeBorrowedTmuxHandle
        else {
            return nil
        }
        return AnyView(
            BorrowedTmuxSessionView(
                handle: handle,
                hostName: host.name,
                isRemoteHost: host.kind == .remote,
                displayTitle: snapshot.worktrees.first {
                    $0.hostID == host.id
                        && $0.tmuxSessionName == sessionName
                        && $0.tmuxSocketName == selection.socketName
                }?.name ?? snapshot.directoryWorkspaces.first {
                    $0.hostID == host.id
                        && $0.tmuxSessionName == sessionName
                        && $0.tmuxSocketName == selection.socketName
                }?.name,
                connectionState: borrowedTmuxConnectionStates[handle.id],
                recoveryState: activeBorrowedTmuxRecoveryState,
                attachmentClosure:
                nativeTmuxSessionCoordinator.attachmentClosure(handle),
                sessionClosed:
                confirmedEndedTmuxSessionHandles.contains(handle.id),
                savedRestore: activeBorrowedTmuxSavedRestore,
                defersTerminalResize: defersTerminalResize,
                retryRequiresConfirmation:
                activeBorrowedTmuxRetryRequiresConfirmation,
                retryCommand: activeBorrowedTmuxRetryCommand,
                surface: { [weak self] in
                    self?.publishedTmuxSurface(handle: handle)
                },
                onCloseRequest: { [weak self] in
                    guard let self else { return }
                    NotificationCenter.default.post(
                        name: .ghosthubCloseTab,
                        object: self
                    )
                },
                onRetryRequest: { [weak self] in
                    self?.retryBorrowedTmuxSession(selection)
                },
                onRetrySavedRestore: { [weak self] in
                    self?.retryActiveBorrowedTmuxSavedRestore()
                },
                onConfirmedRetryRequest: { [weak self] in
                    self?
                        .retryBorrowedTmuxSessionAfterProfileCommandConfirmation(
                            selection
                        )
                },
                onReconnectNow: onReconnectNow,
                onReviewConnection: onReviewConnection,
                onHostSettingsRequest: { [weak self] in
                    SettingsStore.shared.selectedDomain = .hosts
                    self?.isSettingsPresented = true
                }
            )
        )
    }

    /// Ensures the active ordinary tmux client has been handed to the terminal
    /// runtime. Kept separate from binary resolution so creation reconciliation
    /// cannot race ahead of the command launch.
    func prepareActiveBorrowedTmuxSurface() {
        guard let handle = activeBorrowedTmuxHandle,
              let presentation = retainedTmuxPresentation(for: handle),
              acquireProtectedTmuxAttachmentScopeIfNeeded(
                  for: presentation
              )
        else { return }
        _ = protectedTmuxSurface(handle: handle)
    }

    func openBorrowedTmuxSession(_ selection: WorkspaceTmuxSessionSelection) {
        tmuxSessionPreviewCoordinator.cancelPendingActivation()
        cancelPendingRestoration()
        invalidateZellijPresentationIntent()
        userNavigationRevision &+= 1
        cancelPendingTmuxPreviewActivations()
        if let worktreeID = selection.worktreeID {
            explicitlyDismissedWorktreePresentationIDs.remove(worktreeID)
        }
        if let directoryID = selection.directoryWorkspaceID {
            explicitlyDismissedDirectoryPresentationIDs.remove(directoryID)
        }
        let pendingCreation = pendingCreatedTmuxSessions.values.first {
            Self.sameTmuxSession($0.selection, selection)
        }
        if pendingCreation?.initialCommand != nil,
           pendingCreation?.commandReplayAuthorized != true {
            presentTmuxSession(selection, launchMode: .attachOnly)
            return
        }
        let requiresNamedKwtFallbackIdentity =
            selection.tmuxAttachMode == .direct
                && selection.socketName != nil
                && selection.workspacePath != nil
                && (selection.worktreeID != nil
                    || selection.directoryWorkspaceID != nil)
                && kwtAvailabilityByHost[selection.hostID] == false
                && retainedTmuxPresentations[
                    TmuxPresentationKey(selection)
                ] == nil
        if requiresNamedKwtFallbackIdentity {
            guard let hostSummary = snapshot.host(id: selection.hostID),
                  let host = CommandHostResolver.resolve(hostSummary)
            else { return }
            let navigationRevision = userNavigationRevision
            Task { [weak self] in
                guard let self else { return }
                let review: ReviewedTmuxSessionIdentity
                do {
                    review = try await tmuxSessionIdentityReviewer(
                        selection,
                        nil,
                        host
                    )
                } catch {
                    return
                }
                guard !Task.isCancelled,
                      userNavigationRevision == navigationRevision,
                      kwtAvailabilityByHost[selection.hostID] == false,
                      currentKwtSelectionMatches(selection),
                      let currentHostSummary = snapshot.host(
                          id: selection.hostID
                      ),
                      CommandHostResolver.resolve(currentHostSummary) == host
                else { return }
                presentTmuxSession(
                    selection,
                    launchMode: .attach,
                    expectedAttachIdentity: review.identity,
                    expectedRouteIdentity: review.routeIdentity
                )
            }
            return
        }
        presentTmuxSession(
            selection,
            launchMode: selection.socketName == nil && pendingCreation != nil
                ? .create
                : .attach,
            initialCommand: pendingCreation?.initialCommand,
            commandReplayAuthorized:
            pendingCreation?.commandReplayAuthorized == true
        )
    }

    private func sessionPreviewModeDidChange(_ mode: SessionPreviewMode) {
        let wasAlwaysLive = tmuxSessionPreviewCoordinator.mode == .alwaysLive
        tmuxSessionPreviewCoordinator.setMode(mode)
        if mode == .alwaysLive {
            reconcileAlwaysLiveTmuxPresentations()
        } else if wasAlwaysLive {
            closeAlwaysLiveManagedTmuxPresentations()
        }
    }

    private func reconcileAlwaysLiveTmuxPresentations(hostID: UUID? = nil) {
        guard tmuxSessionPreviewCoordinator.mode == .alwaysLive else { return }

        let targetHostIDs = hostID.map { Set([$0]) } ?? tmuxFreshHostIDs
        for targetHostID in targetHostIDs
            where tmuxFreshHostIDs.contains(targetHostID) {
            reconcileAlwaysLiveTmuxPresentations(for: targetHostID)
        }

        guard hostID == nil else { return }
        let removedHostSelections = alwaysLiveManagedTmuxPresentationKeys
            .filter { !inventoryHosts.keys.contains($0.hostID) }
            .compactMap { retainedTmuxPresentations[$0]?.selection }
        for selection in removedHostSelections {
            invalidateBorrowedTmuxSession(selection)
        }
    }

    private func invalidateAlwaysLiveTmuxPresentations(
        for hostIDs: Set<UUID>
    ) {
        guard !hostIDs.isEmpty else { return }
        for key in alwaysLiveIneligibleTmuxPresentationIdentities.keys
            where hostIDs.contains(key.hostID) {
            tmuxSessionPreviewCoordinator.remove(
                key.previewKey,
                reason: .replacement
            )
        }
        alwaysLiveIneligibleTmuxPresentationIdentities =
            alwaysLiveIneligibleTmuxPresentationIdentities.filter {
                !hostIDs.contains($0.key.hostID)
            }
        let selections = alwaysLiveManagedTmuxPresentationKeys
            .filter { hostIDs.contains($0.hostID) }
            .compactMap { retainedTmuxPresentations[$0]?.selection }
        for selection in selections {
            invalidateBorrowedTmuxSession(selection)
        }
    }

    private func reconcileAlwaysLiveTmuxPresentations(for hostID: UUID) {
        let supportsNonSizingClients = snapshot.host(id: hostID).map {
            $0.platform != .windows
        } ?? false
        let sessions = (supportsNonSizingClients
            ? tmuxSessionsByHost[hostID]?.filter {
                $0.previewClientSize != nil && $0.hasStableIdentity
            } ?? []
            : []).sorted {
            $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
        let selections = sessions.map {
            alwaysLiveTmuxSelection(hostID: hostID, name: $0.name, socketName: $0.socketName)
        }
        let desiredKeys = Set(selections.map(TmuxPresentationKey.init))
        let desiredIdentities = Dictionary(uniqueKeysWithValues:
            zip(sessions, selections).compactMap { session, selection in
                Self.tmuxSessionIdentity(session).map {
                    (TmuxPresentationKey(selection), $0)
                }
            })
        for key in alwaysLiveIneligibleTmuxPresentationIdentities.keys
            where key.hostID == hostID && !desiredKeys.contains(key) {
            tmuxSessionPreviewCoordinator.remove(
                key.previewKey,
                reason: .replacement
            )
        }
        // An exclusion belongs to the session, not its name, so a session
        // the user closed stays closed after a rename.
        let desiredKeysByIdentity = Dictionary(
            desiredIdentities.map { ($0.value, $0.key) },
            uniquingKeysWith: { first, _ in first }
        )
        // Clear every old name first, because renamed sessions can swap.
        let renamedExclusions: [(
            TmuxPresentationKey, TmuxPresentationKey, TmuxSessionIdentity
        )] = alwaysLiveIneligibleTmuxPresentationIdentities
            .filter {
                $0.key.hostID == hostID && desiredIdentities[$0.key] != $0.value
            }
            .compactMap { key, identity in
                desiredKeysByIdentity[identity].map { (key, $0, identity) }
            }
        for (oldKey, _, _) in renamedExclusions {
            alwaysLiveIneligibleTmuxPresentationIdentities[oldKey] = nil
        }
        for (_, newKey, identity) in renamedExclusions {
            alwaysLiveIneligibleTmuxPresentationIdentities[newKey] = identity
        }
        alwaysLiveIneligibleTmuxPresentationIdentities =
            alwaysLiveIneligibleTmuxPresentationIdentities.filter {
                $0.key.hostID != hostID
                    || desiredIdentities[$0.key] == $0.value
            }
        let movingKeys = followTmuxRenames(hostID: hostID)
        let obsoleteSelections = alwaysLiveManagedTmuxPresentationKeys
            .filter {
                $0.hostID == hostID && !desiredKeys.contains($0)
                    && !movingKeys.contains($0)
            }
            .compactMap { retainedTmuxPresentations[$0]?.selection }
        for selection in obsoleteSelections {
            invalidateBorrowedTmuxSession(selection)
        }

        for (session, selection) in zip(sessions, selections) {
            let key = TmuxPresentationKey(selection)
            guard !movingKeys.contains(key),
                  let discoveredIdentity = desiredIdentities[key],
                  alwaysLiveIneligibleTmuxPresentationIdentities[key]
                  != discoveredIdentity
            else { continue }
            if let retained = retainedTmuxPresentations[key],
               !nativeTmuxSessionCoordinator.hasClosedAttachment(
                   retained.handle
               ),
               let attachedIdentity = retained.expectedPreviewIdentity,
               attachedIdentity != discoveredIdentity {
                invalidateBorrowedTmuxSession(retained.selection)
            }
            let wasRetained = retainedTmuxPresentations[key] != nil
            guard let handle = presentTmuxSession(
                selection,
                launchMode: .attachOnly,
                intent: .restoreOnly,
                activatesPresentation: false,
                ignoresClientSize: true,
                previewGridSize: session.previewClientSize
            ) else { continue }
            if !wasRetained {
                alwaysLiveManagedTmuxPresentationKeys.insert(key)
            }
            if alwaysLiveManagedTmuxPresentationKeys.contains(key) {
                nativeTmuxSessionCoordinator.updatePreviewGridSize(
                    session.previewClientSize,
                    for: handle
                )
            }
            guard canAttachToDisplay,
                  let presentation = retainedTmuxPresentation(for: handle)
            else { continue }
            if nativeTmuxSessionCoordinator.hasClosedAttachment(handle) {
                guard activeBorrowedTmuxHandle != handle,
                      let host = snapshot.host(id: selection.hostID),
                      let discoveredIdentity = Self
                      .discoveredTmuxSessionIdentity(
                          selection,
                          hostSummary: host
                      ),
                      discoveredIdentity
                      != presentation.reconnectExpectedIdentity
                      || nativeTmuxSessionCoordinator
                      .attachmentClosure(handle) == .surfaceUnavailable
                else { continue }
                // A closed hidden client stays closed for the same server-side
                // session. This respects an explicit detach and prevents a
                // persistent attach failure from becoming a spawn loop. A
                // same-name session with a new stable identity gets one fresh
                // attachment attempt, and a retryable surface failure (no
                // display during creation) relaunches display-gated, one
                // attempt per inventory pass.
                presentation.reconnectExpectedIdentity = discoveredIdentity
                relaunchTmuxSession(
                    presentation,
                    launchMode: .attachOnly,
                    intent: .restoreOnly
                )
            } else if !nativeTmuxSessionCoordinator.hasLaunched(handle) {
                // A pending promotion owns this handle's sizing transition.
                // Launching now could attach a hidden client between the
                // interactive-sizing commit and the preview restore, letting
                // it resize the shared tmux session. The promotion re-drives
                // readiness when it settles.
                guard !presentation.previewPromotionIsPending else { continue }
                enqueueAlwaysLiveTmuxSurface(handle)
            } else {
                _ = protectedTmuxSurface(handle: handle)
            }
        }
    }

    private func alwaysLiveTmuxSelection(
        hostID: UUID,
        name: String,
        socketName: String?
    ) -> WorkspaceTmuxSessionSelection {
        if let worktree = snapshot.worktrees.first(where: {
            $0.hostID == hostID
                && !$0.isStale
                && $0.tmuxSocketName == socketName
                && $0.tmuxAttachMode == .direct
                && $0.tmuxSessionName == name
        }),
            let selection = WorkspaceSidebarModel.tmuxSessionSelection(
                for: worktree
            ) {
            return selection
        }
        if let workspace = snapshot.directoryWorkspaces.first(where: {
            $0.hostID == hostID
                && $0.tmuxSocketName == socketName
                && $0.tmuxAttachMode == .direct
                && $0.tmuxSessionName == name
        }) {
            return WorkspaceSidebarModel.tmuxSessionSelection(for: workspace)
        }
        return WorkspaceTmuxSessionSelection(hostID: hostID, name: name, socketName: socketName)
    }

    private func closeAlwaysLiveManagedTmuxPresentations() {
        alwaysLiveTmuxSurfaceLaunchTask?.cancel()
        alwaysLiveTmuxSurfaceLaunchTask = nil
        alwaysLiveTmuxSurfaceLaunchID = nil
        pendingAlwaysLiveTmuxSurfaceHandles.removeAll()
        pendingAlwaysLiveTmuxSurfaceHandleIDs.removeAll()
        var pendingPromotionKeys: Set<TmuxPresentationKey> = []
        let selections: [WorkspaceTmuxSessionSelection] =
            alwaysLiveManagedTmuxPresentationKeys.compactMap {
                guard let presentation = retainedTmuxPresentations[$0] else {
                    return nil
                }
                if presentation.handle == activeBorrowedTmuxHandle
                    || presentation.previewPromotionIsPending {
                    if presentation.previewPromotionIsPending {
                        pendingPromotionKeys.insert($0)
                    }
                    return nil
                }
                return presentation.selection
            }
        for selection in selections {
            tmuxSessionPreviewCoordinator.setExpanded(
                false,
                for: TmuxPresentationKey(selection).previewKey
            )
            invalidateBorrowedTmuxSession(selection)
        }
        alwaysLiveManagedTmuxPresentationKeys = pendingPromotionKeys
        alwaysLiveIneligibleTmuxPresentationIdentities.removeAll()
    }

    func borrowedHerdrSessionView(
        host: HostSummary,
        sessionName: String,
        defersTerminalResize: Bool,
        onReconnectNow: @escaping () -> Void = {},
        onReviewConnection: @escaping () -> Void = {}
    ) -> AnyView? {
        guard CommandHostResolver.resolve(host) != nil else {
            return AnyView(
                ContentUnavailableView(
                    "SSH unavailable",
                    systemImage: "network.slash",
                    description: Text(
                        "Add an SSH address for \(host.name) in Hosts settings."
                    )
                )
            )
        }
        guard let selection = activeBorrowedHerdrSelection,
              selection.hostID == host.id,
              selection.name == sessionName,
              let handle = activeBorrowedHerdrHandle
        else { return nil }
        return AnyView(
            BorrowedHerdrSessionView(
                handle: handle,
                hostName: host.name,
                isRemoteHost: host.kind == .remote,
                connectionState: borrowedHerdrConnectionStates[handle.id],
                recoveryState: activeBorrowedHerdrRecoveryState,
                attachmentClosure:
                nativeHerdrSessionCoordinator.attachmentClosure(handle),
                defersTerminalResize: defersTerminalResize,
                surface: { [weak self] in
                    self?.nativeHerdrSessionCoordinator.surface(handle: handle)
                },
                onCloseRequest: { [weak self] in
                    guard let self else { return }
                    NotificationCenter.default.post(
                        name: .ghosthubCloseTab,
                        object: self
                    )
                },
                onRetryRequest: { [weak self] in
                    Task { @MainActor [weak self] in
                        await self?.retryBorrowedHerdrSession(selection)
                    }
                },
                onReconnectNow: onReconnectNow,
                onReviewConnection: onReviewConnection,
                onHostSettingsRequest: { [weak self] in
                    SettingsStore.shared.selectedDomain = .hosts
                    self?.isSettingsPresented = true
                }
            )
        )
    }

    func prepareActiveBorrowedHerdrSurface() {
        guard !isShutDown else { return }
        guard let handle = activeBorrowedHerdrHandle else { return }
        _ = nativeHerdrSessionCoordinator.surface(handle: handle)
    }

    func borrowedZellijSessionView(
        host: HostSummary,
        sessionName: String,
        defersTerminalResize: Bool,
        onReconnectNow: @escaping () -> Void = {},
        onReviewConnection: @escaping () -> Void = {}
    ) -> AnyView? {
        guard CommandHostResolver.resolve(host) != nil else {
            return AnyView(
                ContentUnavailableView(
                    "SSH unavailable",
                    systemImage: "network.slash",
                    description: Text(
                        "Add an SSH address for \(host.name) in Hosts settings."
                    )
                )
            )
        }
        guard let selection = activeBorrowedZellijSelection,
              selection.hostID == host.id,
              selection.name == sessionName,
              let handle = activeBorrowedZellijHandle
        else { return nil }
        return AnyView(
            BorrowedSessionView(
                sessionName: handle.name,
                disconnectedMessage: "The Zellij session disconnected.",
                hostName: host.name,
                isRemoteHost: host.kind == .remote,
                connectionState: borrowedZellijConnectionStates[handle.id],
                recoveryState: activeBorrowedZellijRecoveryState,
                attachmentClosure:
                nativeZellijSessionCoordinator.attachmentClosure(handle),
                defersTerminalResize: defersTerminalResize,
                surface: { [weak self] in
                    self?.nativeZellijSessionCoordinator.surface(handle: handle)
                },
                onCloseRequest: { [weak self] in
                    guard let self else { return }
                    NotificationCenter.default.post(
                        name: .ghosthubCloseTab,
                        object: self
                    )
                },
                onRetryRequest: { [weak self] in
                    self?.retryBorrowedZellijSession(selection)
                },
                onReconnectNow: onReconnectNow,
                onReviewConnection: onReviewConnection,
                onHostSettingsRequest: { [weak self] in
                    SettingsStore.shared.selectedDomain = .hosts
                    self?.isSettingsPresented = true
                }
            )
        )
    }

    func prepareActiveBorrowedZellijSurface() {
        guard !isShutDown else { return }
        guard let handle = activeBorrowedZellijHandle else { return }
        _ = nativeZellijSessionCoordinator.surface(handle: handle)
    }

    func openBorrowedZellijSession(
        _ selection: WorkspaceZellijSessionSelection
    ) {
        guard snapshot.host(id: selection.hostID)?.zellijSessions.contains(
            where: { $0.name == selection.name }
        ) == true else { return }
        if activeBorrowedZellijSelection == selection,
           let handle = activeBorrowedZellijHandle,
           nativeZellijSessionCoordinator.attachmentClosure(handle) == nil {
            // The surface stays on screen, so its appear-time focus does not
            // rerun. A session open superseded by this return may have held
            // its input and cleared the window's first responder.
            nativeZellijSessionCoordinator.setKeyboardInteractionSuspended(
                false, handle: handle
            )
            nativeZellijSessionCoordinator.requestKeyboardFocus(handle: handle)
            return
        }
        cancelPendingRestoration()
        cancelPendingTmuxPreviewActivations()
        validateAndPresentZellijSession(selection)
    }

    func createZellijSession(
        _ selection: WorkspaceZellijSessionSelection
    ) async throws {
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        guard let host = snapshot.host(id: selection.hostID),
              host.zellijAvailable,
              let resolvedHost = CommandHostResolver.resolve(host),
              Self.supportsZellij(resolvedHost),
              !host.zellijSessions.contains(where: {
                  $0.name == selection.name
              })
        else {
            if snapshot.host(id: selection.hostID)?.zellijSessions.contains(
                where: { $0.name == selection.name }
            ) == true {
                throw ZellijSessionPresentationError.sessionExists(
                    selection.name
                )
            }
            throw ZellijSessionPresentationError.unavailable
        }
        let killKey = ZellijSessionKillCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard !zellijSessionKillCoordinator.isPending(killKey) else {
            throw ZellijSessionPresentationError.operationPending(
                selection.name
            )
        }
        let killRevision = zellijSessionKillCoordinator.revision(for: killKey)
        let validation = await validatedZellijSession(on: resolvedHost)
        try Task.checkCancellation()
        try requireActiveScene(activityGeneration)
        guard navigationRevision == userNavigationRevision else {
            throw CancellationError()
        }
        guard let validation,
              let currentHost = snapshot.host(id: selection.hostID),
              currentHost.zellijAvailable,
              CommandHostResolver.resolve(currentHost) == resolvedHost
        else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        guard !currentHost.zellijSessions.contains(where: {
            $0.name == selection.name
        }) else {
            throw ZellijSessionPresentationError.sessionExists(selection.name)
        }
        switch validation.result {
        case let .available(names):
            guard !names.contains(selection.name) else {
                throw ZellijSessionPresentationError.sessionExists(
                    selection.name
                )
            }
        case .unavailable:
            throw ZellijSessionPresentationError.unavailable
        case let .failure(error):
            if error == .unavailable {
                throw ZellijSessionPresentationError.unavailable
            }
            throw error
        }
        guard !zellijSessionKillCoordinator.isPending(killKey),
              killRevision == zellijSessionKillCoordinator.revision(
                  for: killKey
              )
        else {
            throw ZellijSessionPresentationError.operationPending(
                selection.name
            )
        }
        cancelPendingRestoration()
        invalidateZellijPresentationIntent()
        guard let handle = presentZellijSession(
            selection,
            launchMode: .create,
            validation: validation,
            expectedKillRevision: killRevision
        ) else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        publishPendingZellijCreation(handle: handle, selection: selection)
    }

    private func publishPendingZellijCreation(
        handle: BorrowedZellijSessionHandle,
        selection: WorkspaceZellijSessionSelection
    ) {
        if failedZellijCreationIntent == selection {
            failedZellijCreationIntent = nil
        }
        pendingCreatedZellijSessions[handle.id] = selection
        var sessions = snapshot.host(id: selection.hostID)?.zellijSessions ?? []
        if !sessions.contains(where: { $0.name == selection.name }) {
            sessions.append(ZellijSessionSummary(name: selection.name))
        }
        zellijSessionsByHost[selection.hostID] = sessions
        zellijAvailabilityByHost[selection.hostID] = true
        applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
    }

    @discardableResult
    private func presentZellijSession(
        _ selection: WorkspaceZellijSessionSelection,
        launchMode: ZellijAttachmentLaunchMode = .attachExisting,
        validation: ZellijSessionValidation? = nil,
        expectedKillRevision: UInt64? = nil
    ) -> BorrowedZellijSessionHandle? {
        let killKey = ZellijSessionKillCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard !isShutDown,
              !zellijSessionKillCoordinator.isPending(killKey),
              expectedKillRevision.map({
                  zellijSessionKillCoordinator.revision(for: killKey) == $0
              }) ?? true
        else { return nil }
        cancelPendingTmuxPreviewActivations()
        if activeBorrowedZellijSelection == selection,
           let handle = activeBorrowedZellijHandle,
           nativeZellijSessionCoordinator.attachmentClosure(handle) == nil {
            return handle
        }
        guard let hostSummary = snapshot.host(id: selection.hostID),
              let currentHost = CommandHostResolver.resolve(hostSummary)
        else { return nil }
        guard let validation,
              currentHost == validation.host,
              let executablePath = validation.executablePath
        else { return nil }
        closeActivePresentations(replacingWith: selection)
        let handle = nativeZellijSessionCoordinator.attach(
            hostID: selection.hostID,
            name: selection.name,
            host: validation.host,
            launchMode: launchMode,
            sshConnectionSnapshot: validation.connection,
            resolvedZellijPath: executablePath
        )
        activeBorrowedZellijSelection = selection
        activeBorrowedZellijHandle = handle
        borrowedZellijConnectionStates[handle.id] = .connecting
        activeZellijReconnectContext = validation.host.isRemote
            ? ActiveZellijReconnectContext(
                selection: selection,
                handleID: handle.id,
                host: validation.host,
                routeIdentity: validation.connection.routeIdentity,
                surfaceExitCode: nil
            )
            : nil
        return handle
    }

    private func closeActivePresentations(
        replacingWith selection: WorkspaceZellijSessionSelection
    ) {
        if let activeTmux = activeBorrowedTmuxSelection {
            hideBorrowedTmuxSession(activeTmux)
        }
        if let activeHerdr = activeBorrowedHerdrSelection {
            closeBorrowedHerdrSession(activeHerdr)
        }
        if let active = activeBorrowedZellijSelection,
           active != selection {
            closeBorrowedZellijSession(active)
        }
        closeActiveBackendTerminal()
    }

    func closeBorrowedZellijSession(
        _ selection: WorkspaceZellijSessionSelection
    ) {
        cancelPendingRestoration()
        invalidateZellijPresentationIntent()
        guard activeBorrowedZellijSelection == selection else { return }
        cancelZellijReconnect()
        if failedZellijCreationIntent == selection {
            failedZellijCreationIntent = nil
        }
        var wasPendingCreation = false
        if let handle = activeBorrowedZellijHandle {
            wasPendingCreation = pendingCreatedZellijSessions
                .removeValue(forKey: handle.id) != nil
            borrowedZellijConnectionStates.removeValue(forKey: handle.id)
        }
        activeBorrowedZellijSelection = nil
        activeBorrowedZellijHandle = nil
        nativeZellijSessionCoordinator.detach(
            hostID: selection.hostID,
            name: selection.name
        )
        if wasPendingCreation {
            reconcileZellijCreationDiscoveryRetry()
            scheduleZellijSessionDiscovery()
        }
    }

    func retryBorrowedZellijSession(
        _ selection: WorkspaceZellijSessionSelection
    ) {
        guard activeBorrowedZellijSelection == selection else { return }
        validateAndPresentZellijSession(
            selection,
            createsSessionIfMissing: failedZellijCreationIntent == selection
        )
    }

    private func validateAndPresentZellijSession(
        _ selection: WorkspaceZellijSessionSelection,
        createsSessionIfMissing: Bool = false
    ) {
        invalidateZellijPresentationIntent()
        let killKey = ZellijSessionKillCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        let navigationRevision = userNavigationRevision
        guard let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary),
              Self.supportsZellij(host),
              hostSummary.zellijAvailable
              || activeBorrowedZellijSelection == selection
        else { return }
        let intent = ZellijPresentationIntent(
            id: UUID(),
            selection: selection,
            navigationRevision: navigationRevision,
            revision: zellijPresentationRevision,
            host: host
        )
        zellijPresentationIntent = intent
        guard !zellijSessionKillCoordinator.isPending(killKey) else { return }
        let killRevision = zellijSessionKillCoordinator.revision(for: killKey)
        // The current view stays while the session is checked, but it must
        // not take the keystrokes meant for the Zellij session.
        if activeBorrowedZellijSelection != selection {
            holdSessionsForSessionCheck()
        }
        zellijPresentationTask = Task { [weak self] in
            guard let self else { return }
            defer {
                if zellijPresentationIntent?.id == intent.id {
                    zellijPresentationTask = nil
                    zellijPresentationIntent = nil
                    releaseSessionsAfterSessionCheck()
                }
            }
            let validation = await validatedZellijSession(on: host)
            guard !Task.isCancelled, !isShutDown,
                  zellijPresentationIntent?.id == intent.id,
                  zellijPresentationRevision == intent.revision,
                  navigationRevision == userNavigationRevision,
                  !zellijSessionKillCoordinator.isPending(killKey),
                  killRevision
                  == zellijSessionKillCoordinator.revision(for: killKey),
                  snapshot.host(id: selection.hostID)
                  .flatMap(CommandHostResolver.resolve) == host
            else { return }
            guard let validation else {
                retainFailedZellijSession(
                    selection,
                    host: host,
                    reason: "The SSH connection changed while Ghosthub was checking the Zellij session. Reopen it to use the current connection."
                )
                scheduleZellijSessionDiscovery()
                return
            }
            let failureReason: String
            var retryableTransportFailure = false
            switch validation.result {
            case let .available(names):
                let sessionIsActive = names.contains(selection.name)
                guard sessionIsActive || createsSessionIfMissing else {
                    failureReason =
                        "The Zellij session is no longer running."
                    break
                }
                let launchMode: ZellijAttachmentLaunchMode = sessionIsActive
                    ? .attachExisting : .create
                guard launchMode != .create
                    || failedZellijCreationIntent == selection
                else { return }
                guard let handle = presentZellijSession(
                    selection,
                    launchMode: launchMode,
                    validation: validation,
                    expectedKillRevision: killRevision
                ) else { return }
                if launchMode == .create {
                    publishPendingZellijCreation(
                        handle: handle,
                        selection: selection
                    )
                }
                return
            case .unavailable:
                failureReason = ZellijCommandError.unavailable
                    .localizedDescription
            case let .failure(error):
                failureReason = error.localizedDescription
                if case let .commandFailed(status, stderr) = error,
                   host.isRemote,
                   validation.connection.routeIdentity != nil,
                   status == 255,
                   SSHConnectionFailure.classify(
                       status: status,
                       output: stderr
                   ).kind == .transport {
                    retryableTransportFailure = true
                }
            }
            retainFailedZellijSession(
                selection,
                host: host,
                reason: failureReason,
                routeIdentity: retryableTransportFailure
                    ? validation.connection.routeIdentity : nil,
                reconnectsAutomatically: retryableTransportFailure
            )
            scheduleZellijSessionDiscovery()
        }
    }

    private func validatedZellijSession(
        on host: CommandHost,
        connection frozenConnection: SSHConnectionArgumentsSnapshot? = nil
    ) async -> ZellijSessionValidation? {
        let connection = if let frozenConnection {
            frozenConnection
        } else {
            await zellijConnectionSnapshot(on: host)
        }
        let result = await zellijSessionValidationDiscovery(
            host,
            connection.arguments
        )
        if case let .failure(error) = result,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        let resolvedPath: Result<String, ZellijCommandError>
        if case .available = result {
            guard !Task.isCancelled else { return nil }
            let resolver = zellijExecutableResolver
            resolvedPath = await BlockingTask.run(priority: .userInitiated) {
                resolver(host, connection.arguments)
            }
            if case let .failure(error) = resolvedPath,
               SSHConnectionFailure.indicatesUnusableConnection(error) {
                await connection.invalidate()
            }
        } else {
            resolvedPath = .failure(.unavailable)
        }
        let currentConnection = await zellijConnectionSnapshot(on: host)
        guard !Task.isCancelled,
              currentConnection.cacheKey == connection.cacheKey
        else { return nil }
        let validatedResult: ZellijDiscoveryResult
        let executablePath: String?
        switch resolvedPath {
        case let .success(path):
            validatedResult = result
            executablePath = path
        case let .failure(error):
            validatedResult = if case .available = result {
                .failure(error)
            } else {
                result
            }
            executablePath = nil
        }
        return ZellijSessionValidation(
            result: validatedResult,
            host: host,
            connection: connection,
            executablePath: executablePath
        )
    }

    private func retainFailedZellijSession(
        _ selection: WorkspaceZellijSessionSelection,
        host: CommandHost,
        reason: String,
        routeIdentity: String? = nil,
        reconnectsAutomatically: Bool = false
    ) {
        guard activeBorrowedTmuxSelection == nil,
              activeBorrowedHerdrSelection == nil,
              activeBackendTerminalSelection == nil,
              activeT3ThreadSelection == nil,
              activeBorrowedZellijSelection == nil
              || activeBorrowedZellijSelection == selection
        else { return }
        closeActivePresentations(replacingWith: selection)
        let handle = nativeZellijSessionCoordinator.retainFailedAttachment(
            hostID: selection.hostID,
            name: selection.name,
            host: host,
            reason: reason
        )
        activeBorrowedZellijSelection = selection
        activeBorrowedZellijHandle = handle
        borrowedZellijConnectionStates[handle.id] = .disconnected(
            reason: reason
        )
        activeZellijReconnectContext = host.isRemote
            ? ActiveZellijReconnectContext(
                selection: selection,
                handleID: handle.id,
                host: host,
                routeIdentity: routeIdentity,
                surfaceExitCode: nil
            )
            : nil
        if reconnectsAutomatically,
           var context = activeZellijReconnectContext {
            context.surfaceLaunchFailed = true
            activeZellijReconnectContext = context
            startZellijReconnect(context)
        }
    }

    func prepareZellijSessionKill(
        _ selection: WorkspaceZellijSessionSelection
    ) async throws -> ZellijSessionKillRequest {
        let activityGeneration = try captureSceneActivity()
        guard let hostSummary = snapshot.host(id: selection.hostID),
              hostSummary.zellijAvailable,
              let host = CommandHostResolver.resolve(hostSummary)
        else { throw ZellijSessionPresentationError.unavailable }
        let connection = await zellijConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        let result = await zellijSessionValidationDiscovery(
            host,
            connection.arguments
        )
        if case let .failure(error) = result,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        let currentConnection = await zellijConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        guard snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve) == host,
            currentConnection.cacheKey == connection.cacheKey
        else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        try requireActiveZellijSession(selection.name, in: result)
        let authorityID = UUID()
        zellijKillAuthorities[authorityID] = ZellijKillAuthority(
            hostID: selection.hostID,
            host: host,
            routeIdentity: connection.routeIdentity
        )
        return ZellijSessionKillRequest(
            authorityID: authorityID,
            session: selection,
            confirmedHost: hostSummary
        )
    }

    func killZellijSession(
        _ request: ZellijSessionKillRequest
    ) async throws {
        let activityGeneration = try captureSceneActivity()
        let selection = request.session
        guard let authority = zellijKillAuthorities.removeValue(
            forKey: request.authorityID
        ),
            authority.hostID == selection.hostID,
            request.confirmedHost.id == selection.hostID,
            let confirmedHost = CommandHostResolver.resolve(
                request.confirmedHost
            ),
            let currentHostSummary = snapshot.host(id: selection.hostID),
            currentHostSummary.zellijAvailable,
            let currentHost = CommandHostResolver.resolve(currentHostSummary),
            currentHost == confirmedHost,
            authority.host == currentHost
        else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        let currentConnection = await zellijConnectionSnapshot(on: currentHost)
        try requireActiveScene(activityGeneration)
        guard currentConnection.routeIdentity == authority.routeIdentity else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        let key = ZellijSessionKillCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard let operation = zellijSessionKillCoordinator.begin(
            key: key,
            host: authority.host,
            connectionCacheKey: currentConnection.cacheKey
        )
        else {
            throw ZellijSessionPresentationError.operationPending(
                selection.name
            )
        }
        var outcome = ZellijSessionKillCoordinator.Outcome.failed
        defer {
            zellijSessionKillCoordinator.finish(operation, outcome: outcome)
        }
        let result = await zellijSessionValidationDiscovery(
            currentHost,
            currentConnection.arguments
        )
        if case let .failure(error) = result,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await currentConnection.invalidate()
        }
        let postDiscoveryConnection = await zellijConnectionSnapshot(
            on: authority.host
        )
        try requireActiveScene(activityGeneration)
        guard let postDiscoveryHostSummary = snapshot.host(
            id: selection.hostID
        ),
            postDiscoveryHostSummary.zellijAvailable,
            let postDiscoveryHost = CommandHostResolver.resolve(
                postDiscoveryHostSummary
            ),
            postDiscoveryHost == authority.host,
            postDiscoveryConnection.cacheKey
            == currentConnection.cacheKey
        else {
            throw ZellijSessionPresentationError.hostChanged(selection.name)
        }
        try requireActiveZellijSession(selection.name, in: result)
        let killResult = await zellijSessionKiller(
            selection.name,
            postDiscoveryHost,
            currentConnection.arguments
        )
        if case let .failure(error) = killResult,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await currentConnection.invalidate()
        }
        try killResult.get()
        outcome = .succeeded
        try requireActiveScene(activityGeneration)
    }

    func cancelPreparedZellijSessionKill(
        _ request: ZellijSessionKillRequest
    ) {
        zellijKillAuthorities.removeValue(forKey: request.authorityID)
    }

    private func requireActiveZellijSession(
        _ name: String,
        in result: ZellijDiscoveryResult
    ) throws {
        switch result {
        case let .available(names):
            guard names.contains(name) else {
                throw ZellijSessionPresentationError.sessionMissing(name)
            }
        case .unavailable:
            throw ZellijSessionPresentationError.unavailable
        case let .failure(error):
            throw error
        }
    }

    private func zellijConnectionSnapshot(
        on host: CommandHost
    ) async -> SSHConnectionArgumentsSnapshot {
        guard case let .ssh(info) = host else {
            return SSHConnectionArgumentsSnapshot(arguments: [])
        }
        return await zellijSSHConnectionSnapshotProvider(info)
    }

    private func captureSceneActivity() throws -> UInt64 {
        guard !isShutDown else { throw CancellationError() }
        return sceneActivityGeneration
    }

    private func requireActiveScene(_ generation: UInt64) throws {
        guard !Task.isCancelled,
              !isShutDown,
              sceneActivityGeneration == generation
        else { throw CancellationError() }
    }

    func openBorrowedHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) async throws {
        // A sibling shortcut can be superseded before its task first runs.
        // Stop before touching the newer navigation's pending open or focus.
        try Task.checkCancellation()
        invalidateZellijPresentationIntent()
        cancelPendingTmuxPreviewActivations()
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        guard snapshot.host(id: selection.hostID)?.herdrSessions.contains(
            where: {
                $0.name == selection.name && $0.state == .running
            }
        ) == true else {
            throw HerdrSessionPresentationError.sessionNotRunning(
                selection.name
            )
        }
        let validationID = UUID()
        herdrPresentationValidationID = validationID
        let previousHandle = activeBorrowedHerdrHandle
        if activeBorrowedHerdrSelection != selection {
            holdSessionsForSessionCheck()
        }
        defer {
            if herdrPresentationValidationID == validationID {
                herdrPresentationValidationID = nil
                releaseSessionsAfterSessionCheck()
            }
        }
        let validation = try await revalidatedHerdrSession(selection)
        try requireActiveScene(activityGeneration)
        guard navigationRevision == userNavigationRevision,
              herdrPresentationValidationID == validationID else {
            throw CancellationError()
        }
        guard validation.session?.state == .running else {
            throw validation.session == nil
                ? HerdrSessionPresentationError.sessionMissing(selection.name)
                : HerdrSessionPresentationError.sessionNotRunning(
                    selection.name
                )
        }
        cancelPendingRestoration()
        if failedHerdrLaunchIntent?.selection == selection {
            failedHerdrLaunchIntent = nil
        }
        let handle = presentHerdrSession(
            selection,
            launchMode: .attachExisting,
            validation: validation
        )
        if let handle, handle == previousHandle {
            nativeHerdrSessionCoordinator.setKeyboardInteractionSuspended(false, handle: handle)
            nativeHerdrSessionCoordinator.requestKeyboardFocus(handle: handle)
        }
    }

    func createHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) async throws {
        invalidateZellijPresentationIntent()
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        guard let host = snapshot.host(id: selection.hostID),
              host.herdrAvailable
        else { throw HerdrSessionPresentationError.unavailable }
        guard !host.herdrSessions.contains(where: {
            $0.name == selection.name
        }) else {
            throw HerdrSessionPresentationError.sessionExists(selection.name)
        }
        let validation = try await revalidatedHerdrSession(selection)
        try requireActiveScene(activityGeneration)
        guard navigationRevision == userNavigationRevision
        else { throw CancellationError() }
        guard validation.session == nil else {
            throw HerdrSessionPresentationError.sessionExists(selection.name)
        }
        try launchHerdrSession(
            selection,
            kind: .create,
            validation: validation
        )
    }

    func prepareHerdrSessionLifecycle(
        _ selection: WorkspaceHerdrSessionSelection,
        action: HerdrSessionDestructiveAction
    ) async throws -> HerdrSessionLifecycleRequest {
        let activityGeneration = try captureSceneActivity()
        guard let hostSummary = snapshot.host(id: selection.hostID),
              hostSummary.herdrAvailable,
              let host = CommandHostResolver.resolve(hostSummary)
        else { throw HerdrSessionPresentationError.unavailable }
        guard let summary = hostSummary.herdrSessions.first(where: {
            $0.name == selection.name
        }) else {
            throw HerdrSessionLifecycleError.sessionMissing(selection.name)
        }
        try Self.validateHerdrLifecycleState(
            summary.state,
            isDefault: summary.isDefault,
            name: summary.name,
            action: action
        )
        let connection = await herdrConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        let recordResult = await herdrSessionRecordReader(
            selection.name,
            host,
            connection.arguments
        )
        if case let .failure(error) = recordResult,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        let record = try recordResult.get()
        try requireActiveScene(activityGeneration)
        try Self.validateHerdrLifecycleState(
            record.state,
            isDefault: record.isDefault,
            name: record.name,
            action: action
        )
        let authorityID = UUID()
        herdrLifecycleAuthorities[authorityID] = HerdrLifecycleAuthority(
            host: host,
            routeIdentity: connection.routeIdentity
        )
        return HerdrSessionLifecycleRequest(
            authorityID: authorityID,
            session: selection,
            confirmedHost: hostSummary,
            isDefault: record.isDefault,
            confirmedSessionDirectory: record.sessionDirectory,
            confirmedSocketPath: record.socketPath,
            action: action
        )
    }

    func performHerdrSessionLifecycle(
        _ request: HerdrSessionLifecycleRequest
    ) async throws {
        let activityGeneration = try captureSceneActivity()
        let selection = request.session
        guard let authority = herdrLifecycleAuthorities.removeValue(
            forKey: request.authorityID
        ),
            request.confirmedHost.id == selection.hostID,
            let confirmedHost = CommandHostResolver.resolve(
                request.confirmedHost
            ),
            let currentHostSummary = snapshot.host(id: selection.hostID),
            currentHostSummary.herdrAvailable,
            let currentHost = CommandHostResolver.resolve(
                currentHostSummary
            ),
            currentHost == confirmedHost,
            authority.host == currentHost
        else {
            throw HerdrSessionLifecycleRequestError.hostChanged(
                selection.name
            )
        }
        let currentConnection = await herdrConnectionSnapshot(on: currentHost)
        try requireActiveScene(activityGeneration)
        guard currentConnection.routeIdentity == authority.routeIdentity else {
            throw HerdrSessionLifecycleRequestError.hostChanged(
                selection.name
            )
        }
        let key = HerdrSessionLifecycleCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        let kind: HerdrSessionLifecycleCoordinator.OperationKind =
            request.action == .stop ? .stop : .delete
        guard let operation = herdrLifecycleCoordinator.begin(kind, key: key)
        else {
            throw HerdrSessionPresentationError.operationPending(
                selection.name
            )
        }
        var outcome = HerdrSessionLifecycleCoordinator.Outcome.failed
        defer {
            herdrLifecycleCoordinator.finish(operation, outcome: outcome)
        }

        let recordResult = await herdrSessionRecordReader(
            selection.name,
            currentHost,
            currentConnection.arguments
        )
        if case let .failure(error) = recordResult,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await currentConnection.invalidate()
        }
        let record = try recordResult.get()
        try requireActiveScene(activityGeneration)
        guard record.isDefault == request.isDefault,
              record.sessionDirectory == request.confirmedSessionDirectory,
              record.socketPath == request.confirmedSocketPath
        else {
            throw HerdrSessionLifecycleError.locationChanged(selection.name)
        }
        try Self.validateHerdrLifecycleState(
            record.state,
            isDefault: record.isDefault,
            name: record.name,
            action: request.action
        )
        if request.action == .stop {
            herdrLifecycleCoordinator.willStop(operation)
        }
        let lifecycleAction: HerdrSessionLifecycleAction =
            request.action == .stop ? .stop : .delete
        let mutationResult = await herdrSessionMutator(
            lifecycleAction,
            record,
            currentHost,
            currentConnection.arguments
        )
        if case let .failure(error) = mutationResult,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await currentConnection.invalidate()
        }
        _ = try mutationResult.get()
        try requireActiveScene(activityGeneration)
        outcome = .succeeded
    }

    func cancelPreparedHerdrSessionLifecycle(
        _ request: HerdrSessionLifecycleRequest
    ) {
        herdrLifecycleAuthorities.removeValue(forKey: request.authorityID)
    }

    private func herdrConnectionSnapshot(
        on host: CommandHost
    ) async -> SSHConnectionArgumentsSnapshot {
        guard case let .ssh(info) = host else {
            return SSHConnectionArgumentsSnapshot(arguments: [])
        }
        return await herdrSSHConnectionSnapshotProvider(info)
    }

    /// Borrows a noninteractive kwt lease and freezes its arguments. The
    /// snapshot owns that borrow until its last copy is gone.
    nonisolated static func borrowedConnectionSnapshot(
        _ host: SSHHostInfo
    ) async -> SSHConnectionArgumentsSnapshot {
        do {
            return try await SSHConnectionArgumentsSnapshot(
                KwtSSHCommandLease().acquire(on: host)
            )
        } catch {
            return .failClosed(error)
        }
    }

    private func validatedHerdrSessionProbe(
        named name: String,
        on host: CommandHost,
        connection frozenConnection: SSHConnectionArgumentsSnapshot? = nil
    ) async -> HerdrSessionProbeValidation? {
        let connection = if let frozenConnection {
            frozenConnection
        } else {
            await herdrConnectionSnapshot(on: host)
        }
        let outcome = await herdrSessionExactProbe(
            name,
            host,
            connection.arguments
        )
        let currentConnection = await herdrConnectionSnapshot(on: host)
        guard !Task.isCancelled,
              currentConnection.cacheKey == connection.cacheKey
        else { return nil }
        return HerdrSessionProbeValidation(
            outcome: outcome,
            validation: HerdrSessionValidation(
                session: nil,
                host: host,
                connection: connection
            )
        )
    }

    private static func validateHerdrLifecycleState(
        _ state: HerdrSessionState,
        isDefault: Bool,
        name: String,
        action: HerdrSessionDestructiveAction
    ) throws {
        switch action {
        case .stop:
            guard state == .running else {
                throw HerdrSessionLifecycleError.stateChanged(
                    name: name,
                    expected: .running
                )
            }
        case .delete:
            guard !isDefault else {
                throw HerdrSessionLifecycleError
                    .defaultSessionCannotBeDeleted
            }
            guard state == .stopped else {
                throw HerdrSessionLifecycleError.stateChanged(
                    name: name,
                    expected: .stopped
                )
            }
        }
    }

    func isHerdrSessionLifecyclePending(
        _ selection: WorkspaceHerdrSessionSelection
    ) -> Bool {
        herdrLifecycleCoordinator.isPending(.init(
            hostID: selection.hostID,
            sessionName: selection.name
        ))
    }

    var pendingHerdrSessionSelections:
        Set<WorkspaceHerdrSessionSelection> {
        Set(herdrLifecycleCoordinator.pendingKeys.map {
            WorkspaceHerdrSessionSelection(
                hostID: $0.hostID,
                name: $0.sessionName
            )
        })
    }

    func restartHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) async throws {
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        guard let host = snapshot.host(id: selection.hostID),
              host.herdrAvailable
        else { throw HerdrSessionPresentationError.unavailable }
        guard let session = host.herdrSessions.first(where: {
            $0.name == selection.name
        }) else {
            throw HerdrSessionPresentationError.sessionMissing(selection.name)
        }
        guard session.state == .stopped else {
            throw HerdrSessionPresentationError.sessionNotStopped(
                selection.name
            )
        }
        let validation = try await revalidatedHerdrSession(selection)
        guard let currentSession = validation.session else {
            throw HerdrSessionPresentationError.sessionMissing(selection.name)
        }
        try requireActiveScene(activityGeneration)
        guard navigationRevision == userNavigationRevision else {
            throw CancellationError()
        }
        guard currentSession.state == .stopped else {
            throw HerdrSessionPresentationError.sessionNotStopped(
                selection.name
            )
        }
        try launchHerdrSession(
            selection,
            kind: .restart,
            validation: validation
        )
    }

    private func revalidatedHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) async throws -> HerdrSessionValidation {
        guard let originalHost = snapshot.host(id: selection.hostID),
              let route = CommandHostResolver.resolve(originalHost)
        else { throw HerdrSessionPresentationError.unavailable }
        let key = HerdrSessionLifecycleCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard !herdrLifecycleCoordinator.isPending(key) else {
            throw HerdrSessionPresentationError.operationPending(
                selection.name
            )
        }
        let lifecycleRevision = herdrLifecycleCoordinator.revision(
            for: selection.hostID
        )
        let connection = await herdrConnectionSnapshot(on: route)
        let result = await herdrSessionValidationDiscovery(
            route,
            connection.arguments
        )
        if case let .failure(error) = result,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        let currentConnection = await herdrConnectionSnapshot(on: route)
        guard !Task.isCancelled else { throw CancellationError() }
        guard snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve) == route,
            currentConnection.cacheKey == connection.cacheKey
        else {
            throw HerdrSessionPresentationError.routeChangedDuringValidation(
                selection.name
            )
        }
        guard herdrLifecycleCoordinator.revision(for: selection.hostID)
            == lifecycleRevision,
            !herdrLifecycleCoordinator.isPending(key)
        else {
            throw HerdrSessionPresentationError.stateChangedDuringValidation(
                selection.name
            )
        }
        switch result {
        case let .available(sessions):
            return HerdrSessionValidation(
                session: sessions.first { $0.name == selection.name },
                host: route,
                connection: connection
            )
        case .unavailable:
            throw HerdrSessionPresentationError.unavailable
        case let .failure(error):
            throw HerdrSessionPresentationError.stateValidationFailed(
                name: selection.name,
                detail: error.localizedDescription
            )
        }
    }

    private func launchHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection,
        kind: HerdrSessionLifecycleCoordinator.OperationKind,
        validation: HerdrSessionValidation
    ) throws {
        _ = try captureSceneActivity()
        let key = HerdrSessionLifecycleCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard let operation = herdrLifecycleCoordinator.begin(kind, key: key)
        else {
            throw HerdrSessionPresentationError.operationPending(
                selection.name
            )
        }
        if failedHerdrLaunchIntent?.selection == selection {
            failedHerdrLaunchIntent = nil
        }
        guard let handle = presentHerdrSession(
            selection,
            launchMode: .launchOrAttach,
            validation: validation
        ) else {
            herdrLifecycleCoordinator.finish(operation, outcome: .failed)
            scheduleHerdrSessionDiscovery()
            throw HerdrSessionPresentationError.unavailable
        }
        pendingHerdrLaunchOperations[handle.id] = PendingHerdrLaunch(
            operation: operation,
            authority: nil
        )
    }

    @discardableResult
    private func presentHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection,
        launchMode: HerdrAttachmentLaunchMode = .attachExisting,
        validation: HerdrSessionValidation? = nil
    ) -> BorrowedHerdrSessionHandle? {
        guard !isShutDown else { return nil }
        cancelPendingTmuxPreviewActivations()
        if let activeTmux = activeBorrowedTmuxSelection {
            hideBorrowedTmuxSession(activeTmux)
        }
        if let activeZellij = activeBorrowedZellijSelection {
            closeBorrowedZellijSession(activeZellij)
        }
        closeActiveBackendTerminal()
        if let active = activeBorrowedHerdrSelection,
           active != selection {
            closeBorrowedHerdrSession(active)
        }
        if activeBorrowedHerdrSelection == selection,
           let handle = activeBorrowedHerdrHandle,
           nativeHerdrSessionCoordinator.attachmentClosure(handle) == nil {
            let existingMode = nativeHerdrSessionCoordinator
                .attachmentLaunchMode(handle)
            let routeMatches = if let validation,
                                  let authority = nativeHerdrSessionCoordinator
                                  .attachmentAuthority(handle) {
                authority.host == validation.host
            } else {
                validation == nil
            }
            if launchMode == .attachExisting
                || existingMode == .launchOrAttach,
                routeMatches {
                return handle
            }
            closeBorrowedHerdrSession(selection)
        }
        guard let host = snapshot.host(id: selection.hostID),
              let currentHost = CommandHostResolver.resolve(host)
        else {
            activeBorrowedHerdrSelection = selection
            activeBorrowedHerdrHandle = nil
            return nil
        }
        let attachmentHost = validation?.host ?? currentHost
        guard currentHost == attachmentHost else { return nil }
        let handle = nativeHerdrSessionCoordinator.attach(
            hostID: selection.hostID,
            name: selection.name,
            host: attachmentHost,
            isDefault: validation?.session?.isDefault ?? false,
            launchMode: launchMode,
            sshConnectionSnapshot: validation?.connection
        )
        activeBorrowedHerdrSelection = selection
        activeBorrowedHerdrHandle = handle
        borrowedHerdrConnectionStates[handle.id] = .connecting
        activeHerdrReconnectContext = attachmentHost.isRemote
            ? ActiveHerdrReconnectContext(
                selection: selection,
                handleID: handle.id,
                host: attachmentHost,
                routeIdentity: validation?.connection.routeIdentity,
                surfaceExitCode: nil
            )
            : nil
        return handle
    }

    func closeBorrowedHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) {
        cancelPendingRestoration()
        guard activeBorrowedHerdrSelection == selection else { return }
        cancelHerdrReconnect()
        if failedHerdrLaunchIntent?.selection == selection {
            failedHerdrLaunchIntent = nil
        }
        if let handle = activeBorrowedHerdrHandle {
            borrowedHerdrConnectionStates.removeValue(forKey: handle.id)
            herdrLaunchConfirmationTasks.removeValue(
                forKey: handle.id
            )?.cancel()
            if let pending = pendingHerdrLaunchOperations.removeValue(
                forKey: handle.id
            ) {
                herdrLifecycleCoordinator.finish(
                    pending.operation,
                    outcome: .failed
                )
                scheduleHerdrSessionDiscovery()
            }
        }
        activeBorrowedHerdrSelection = nil
        activeBorrowedHerdrHandle = nil
        nativeHerdrSessionCoordinator.detach(
            hostID: selection.hostID,
            name: selection.name
        )
    }

    func retryBorrowedHerdrSession(
        _ selection: WorkspaceHerdrSessionSelection
    ) async {
        guard let activityGeneration = try? captureSceneActivity() else {
            return
        }
        guard activeBorrowedHerdrSelection == selection else { return }
        let key = HerdrSessionLifecycleCoordinator.Key(
            hostID: selection.hostID,
            sessionName: selection.name
        )
        guard !herdrLifecycleCoordinator.isPending(key),
              !suppressedHerdrStops.values.contains(where: {
                  $0.selection == selection
              })
        else { return }
        if let intent = failedHerdrLaunchIntent,
           intent.selection == selection {
            do {
                let validation = try await revalidatedHerdrSession(
                    selection
                )
                try requireActiveScene(activityGeneration)
                guard activeBorrowedHerdrSelection == selection else {
                    return
                }
                if validation.session?.state == .running {
                    failedHerdrLaunchIntent = nil
                    closeBorrowedHerdrSession(selection)
                    guard presentHerdrSession(
                        selection,
                        launchMode: .attachExisting,
                        validation: validation
                    ) != nil else {
                        stopHerdrReconnectWithUnableToAttach(
                            HerdrSessionPresentationError.unavailable
                                .localizedDescription
                        )
                        return
                    }
                    prepareActiveBorrowedHerdrSurface()
                    return
                }
                switch intent.kind {
                case .create:
                    guard validation.session == nil else {
                        throw HerdrSessionPresentationError.sessionExists(
                            selection.name
                        )
                    }
                case .restart:
                    guard let currentSession = validation.session else {
                        throw HerdrSessionPresentationError.sessionMissing(
                            selection.name
                        )
                    }
                    guard currentSession.state == .stopped else {
                        throw HerdrSessionPresentationError.sessionNotStopped(
                            selection.name
                        )
                    }
                case .stop, .delete:
                    return
                }
                try launchHerdrSession(
                    selection,
                    kind: intent.kind,
                    validation: validation
                )
                prepareActiveBorrowedHerdrSurface()
            } catch is CancellationError {
                return
            } catch {
                let invalidatesIntent = if let error = error as?
                    HerdrSessionPresentationError {
                    switch error {
                    case .sessionExists, .sessionMissing,
                         .sessionNotRunning, .sessionNotStopped:
                        true
                    case .unavailable, .operationPending,
                         .routeChangedDuringValidation,
                         .stateChangedDuringValidation,
                         .stateValidationFailed:
                        false
                    }
                } else {
                    false
                }
                failedHerdrLaunchIntent = invalidatesIntent ? nil : intent
                stopHerdrReconnectWithUnableToAttach(
                    error.localizedDescription
                )
            }
            return
        }
        guard let handle = activeBorrowedHerdrHandle,
              let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else { return }
        let probe = await validatedHerdrSessionProbe(
            named: selection.name,
            on: host
        )
        guard let probe else {
            if !Task.isCancelled {
                stopHerdrReconnectWithUnableToAttach(
                    "The SSH connection changed while Ghosthub was checking the Herdr session. Try again to use the current connection."
                )
            }
            return
        }
        guard (try? requireActiveScene(activityGeneration)) != nil,
              activeBorrowedHerdrSelection == selection,
              activeBorrowedHerdrHandle == handle,
              snapshot.host(id: selection.hostID)
              .flatMap(CommandHostResolver.resolve) == host,
              !herdrLifecycleCoordinator.isPending(key),
              !suppressedHerdrStops.values.contains(where: {
                  $0.selection == selection
              })
        else { return }
        guard probe.outcome == .present else {
            switch probe.outcome {
            case .absent, .unavailable:
                refreshHerdrInventory(hostID: selection.hostID)
            case .failure(.cancelled):
                break
            case let .failure(error):
                stopHerdrReconnectWithUnableToAttach(
                    error.localizedDescription
                )
            case .present:
                break
            }
            return
        }
        closeBorrowedHerdrSession(selection)
        guard presentHerdrSession(
            selection,
            validation: probe.validation
        ) != nil else { return }
        prepareActiveBorrowedHerdrSurface()
    }

    func createTmuxSession(_ selection: WorkspaceTmuxSessionSelection) {
        createTmuxSession(WorkspaceTmuxSessionCreationRequest(
            selection: selection
        ))
    }

    func createTmuxSession(_ request: WorkspaceTmuxSessionCreationRequest) {
        let isPendingCommandReplay = request.initialCommand != nil
            && pendingCreatedTmuxSessions.values.contains {
                Self.sameTmuxSession($0.selection, request.selection)
            }
        createTmuxSession(
            request,
            commandReplayAuthorized: !isPendingCommandReplay
        )
    }

    private func createTmuxSession(
        _ request: WorkspaceTmuxSessionCreationRequest,
        commandReplayAuthorized: Bool
    ) {
        cancelPendingRestoration()
        let selection = request.selection
        userNavigationRevision &+= 1
        if let worktreeID = selection.worktreeID {
            explicitlyDismissedWorktreePresentationIDs.remove(worktreeID)
        }
        if let directoryID = selection.directoryWorkspaceID {
            explicitlyDismissedDirectoryPresentationIDs.remove(directoryID)
        }
        let hasPendingCreation = pendingCreatedTmuxSessions.values.contains {
            Self.sameTmuxSession($0.selection, selection)
        }
        let knownSessions = tmuxSessionsByHost[selection.hostID]
            ?? snapshot.host(id: selection.hostID)?.tmuxSessions
            ?? []
        let sessionAlreadyKnown = knownSessions.contains {
            $0.name == selection.name && $0.socketName == selection.socketName
        }
        let launchMode: TmuxAttachmentLaunchMode
        if selection.tmuxAttachMode == .protected
            || selection.socketName != nil {
            launchMode = .attach
        } else {
            launchMode =
                !hasPendingCreation && sessionAlreadyKnown ? .attach : .create
        }
        guard let handle = presentTmuxSession(
            selection,
            launchMode: launchMode,
            initialCommand: launchMode == .create
                ? request.initialCommand
                : nil,
            commandReplayAuthorized: commandReplayAuthorized
        ) else { return }
        if launchMode == .create {
            pendingCreatedTmuxSessions[handle.id] =
                PendingTmuxSessionCreation(
                    request: request,
                    commandReplayAuthorized: false
                )
            _ = publishCreatedTmuxSession(selection)
        }
    }

    private enum TmuxPresentationIntent: Equatable {
        case userInitiated
        case restoreOnly
    }

    private func kwtWorktreeOpenIdentity(
        for selection: WorkspaceTmuxSessionSelection
    ) -> KwtWorktreeOpenIdentity? {
        guard selection.tmuxAttachMode == .direct,
              let worktreeID = selection.worktreeID,
              let path = selection.workspacePath,
              let generation = WorktreeGeneration.canonical(
                  selection.worktreeGeneration
              ),
              let worktree = snapshot.worktree(id: worktreeID),
              !worktree.isStale,
              worktree.hostID == selection.hostID,
              worktree.path == path,
              WorktreeGeneration.canonical(worktree.generation) == generation,
              worktree.tmuxSessionName == selection.name,
              worktree.tmuxSocketName == selection.socketName,
              worktree.tmuxAttachMode == selection.tmuxAttachMode,
              let project = snapshot.project(id: worktree.projectID),
              !project.isStale,
              project.hostID == selection.hostID
        else { return nil }
        return KwtWorktreeOpenIdentity(
            repository: project.scopedKey,
            registrationFingerprint: project.registrationFingerprint,
            generation: generation,
            sessionName: selection.name,
            tmuxAttachMode: selection.tmuxAttachMode?.rawValue ?? ""
        )
    }

    private func kwtProtectedWorktreeOpenIdentity(
        for selection: WorkspaceTmuxSessionSelection
    ) -> KwtProtectedWorktreeOpenIdentity? {
        guard selection.tmuxAttachMode == .protected,
              let worktreeID = selection.worktreeID,
              let path = selection.workspacePath,
              let generation = WorktreeGeneration.canonical(
                  selection.worktreeGeneration
              ),
              let socketName = selection.socketName,
              let worktree = snapshot.worktree(id: worktreeID),
              !worktree.isStale,
              worktree.hostID == selection.hostID,
              worktree.path == path,
              WorktreeGeneration.canonical(worktree.generation) == generation,
              worktree.tmuxSessionName == selection.name,
              worktree.tmuxSocketName == socketName,
              worktree.tmuxAttachMode == .protected,
              let project = snapshot.project(id: worktree.projectID),
              !project.isStale,
              project.hostID == selection.hostID
        else { return nil }
        return KwtProtectedWorktreeOpenIdentity(
            path: path,
            projectPath: project.rootPath,
            repository: project.scopedKey,
            registrationFingerprint: project.registrationFingerprint,
            generation: generation,
            sessionName: selection.name,
            socketName: socketName,
            tmuxAttachMode: selection.tmuxAttachMode?.rawValue ?? ""
        )
    }

    private func currentKwtSelectionMatches(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        if let worktreeID = selection.worktreeID,
           let worktree = snapshot.worktree(id: worktreeID) {
            return WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
                == selection
        }
        if let directoryID = selection.directoryWorkspaceID,
           let directory = snapshot.directoryWorkspace(id: directoryID) {
            return WorkspaceSidebarModel.tmuxSessionSelection(for: directory)
                == selection
        }
        return false
    }

    private func kwtDirectoryExpectedSessionName(
        for selection: WorkspaceTmuxSessionSelection
    ) -> String? {
        guard selection.tmuxAttachMode == .direct,
              let directoryID = selection.directoryWorkspaceID,
              let directory = snapshot.directoryWorkspace(id: directoryID),
              directory.hostID == selection.hostID,
              directory.path == selection.workspacePath,
              directory.tmuxSessionName == selection.name,
              directory.tmuxSocketName == selection.socketName,
              directory.tmuxAttachMode == .direct
        else { return nil }
        return selection.name
    }

    @discardableResult
    private func presentTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection,
        launchMode: TmuxAttachmentLaunchMode,
        initialCommand: String? = nil,
        commandReplayAuthorized: Bool = false,
        intent: TmuxPresentationIntent = .userInitiated,
        activatesPresentation: Bool = true,
        startsHidden: Bool = false,
        ignoresClientSize: Bool = false,
        previewGridSize: TmuxGridSize? = nil,
        expectedAttachIdentity: TmuxSessionIdentity? = nil,
        expectedRouteIdentity: String? = nil
    ) -> BorrowedTmuxSessionHandle? {
        if activatesPresentation {
            cancelPendingTmuxPreviewActivations()
        }
        if activatesPresentation, let activeHerdr = activeBorrowedHerdrSelection {
            closeBorrowedHerdrSession(activeHerdr)
        }
        if activatesPresentation,
           let activeZellij = activeBorrowedZellijSelection {
            closeBorrowedZellijSession(activeZellij)
        }
        if activatesPresentation {
            closeActiveBackendTerminal()
        }
        var selection = selection
        if let worktreeID = selection.worktreeID,
           selection.worktreeGeneration == nil,
           let generation = snapshot.worktree(id: worktreeID)?.generation,
           WorktreeGeneration.isCanonical(generation) {
            selection.worktreeGeneration = generation
        }
        guard selection.tmuxAttachMode != .protected
            || selection.socketName != nil
        else { return nil }
        guard !worktreeRemovalIsPending(for: selection) else { return nil }
        let effectiveLaunchMode: TmuxAttachmentLaunchMode =
            (selection.tmuxAttachMode == .protected
                || selection.socketName != nil) && launchMode == .create
            ? .attach
            : launchMode
        guard effectiveLaunchMode != .create
            || initialCommand == nil
            || commandReplayAuthorized
        else { return nil }
        if let worktreeID = selection.worktreeID {
            let replacedSelections: [WorkspaceTmuxSessionSelection] =
                retainedTmuxPresentations.values.compactMap { presentation in
                    let retained = presentation.selection
                    guard retained.worktreeID == worktreeID else { return nil }
                    let endpointChanged = !Self.sameTmuxEndpoint(
                        retained,
                        selection
                    )
                    let generationChanged = Self
                        .hasDifferentKnownWorktreeGeneration(
                            retained,
                            selection
                        )
                    return endpointChanged || generationChanged
                        ? retained
                        : nil
                }
            for replaced in replacedSelections {
                invalidateBorrowedTmuxSession(replaced)
            }
        }
        let key = TmuxPresentationKey(selection)
        if let retained = retainedTmuxPresentations[key] {
            let recreatesClosedAttachment = effectiveLaunchMode == .create
                && nativeTmuxSessionCoordinator.hasClosedAttachment(
                    retained.handle
                )
            if recreatesClosedAttachment {
                invalidateBorrowedTmuxSession(retained.selection)
            } else {
                var reboundSelection = selection
                if retained.selection.worktreeID == selection.worktreeID,
                   retained.selection.directoryWorkspaceID
                   == selection.directoryWorkspaceID,
                   retained.selection.workspacePath == selection.workspacePath,
                   reboundSelection.worktreeGeneration == nil {
                    reboundSelection.worktreeGeneration =
                        retained.selection.worktreeGeneration
                }
                if retained.selection != reboundSelection {
                    let reconnectWasRunning =
                        retained.reconnectSupervisor.isRunning
                    retained.selection = reboundSelection
                    retained.reconnectContext?.selection = reboundSelection
                    if reboundSelection.workspacePath == nil,
                       retained.reconnectContext?.phase
                       == .establishingWorkspace {
                        retained.reconnectContext?.phase = .attachOnly
                        retained.establishmentConfirmationTask?.cancel()
                        retained.establishmentConfirmationTask = nil
                        releaseProtectedTmuxAttachmentScope(
                            handleID: retained.handle.id
                        )
                    }
                    if reconnectWasRunning,
                       let reboundContext = retained.reconnectContext {
                        startTmuxReconnect(
                            retained,
                            context: reboundContext
                        )
                    }
                }
                if activatesPresentation {
                    if alwaysLiveManagedTmuxPresentationKeys.contains(key) {
                        stageTmuxPresentationActivation(retained)
                        promoteAlwaysLiveManagedPresentation(
                            retained,
                            key: key,
                            navigationRevision: userNavigationRevision
                        )
                        return retained.handle
                    }
                    let returnsToShownTerminal = intent == .userInitiated
                        && activeBorrowedTmuxHandle == retained.handle
                    activateTmuxPresentation(retained)
                    // A shown terminal stays mounted, so its appear-time
                    // focus does not rerun. A session open superseded by
                    // this return may have cleared the window's first
                    // responder.
                    if returnsToShownTerminal,
                       activeBorrowedTmuxHandle == retained.handle {
                        nativeTmuxSessionCoordinator.requestKeyboardFocus(
                            handle: retained.handle
                        )
                    }
                }
                return retained.handle
            }
        }
        guard let host = snapshot.host(id: selection.hostID),
              let attachmentHost = CommandHostResolver.resolve(host)
        else {
            if activatesPresentation {
                prepareActiveTmuxPresentationForDeactivation(excluding: nil)
                activeBorrowedTmuxSelection = selection
                activeBorrowedTmuxHandle = nil
                activeBorrowedTmuxLaunchMode = effectiveLaunchMode
                activeBorrowedTmuxRecoveryState = nil
                sessionConnectionRecoveryRequest = nil
            }
            return nil
        }
        // Psmux has no equivalent to tmux's exact-client ignore-size flag.
        // An inactive Windows attachment must wait for an explicit open.
        guard !startsHidden || host.platform != .windows else { return nil }
        // A protected worktree lives on its own tmux socket. Without that
        // socket a direct attach would target the default server, which never
        // owns a protected session, so leave restoration to an explicit open.
        if startsHidden,
           selection.tmuxAttachMode == .protected,
           selection.socketName == nil {
            return nil
        }
        // Kwt owns workspace establishment, but its tmux attach cannot apply
        // client flags before joining the session. Hidden restoration never
        // establishes a workspace, so attach directly with ignore-size.
        let attachmentLaunchMode: TmuxAttachmentLaunchMode =
            startsHidden ? .attachOnly : effectiveLaunchMode
        let managedKwtUnavailable =
            kwtAvailabilityByHost[selection.hostID] == false
        let mayOpenWorkspace = intent == .userInitiated
            && attachmentLaunchMode == .attach
            && selection.tmuxAttachMode == .direct
            && selection.workspacePath != nil
            && !managedKwtUnavailable
        let requiresKwtWorktreeIdentity = mayOpenWorkspace
            && selection.worktreeID != nil
            && selection.worktreeGeneration != nil
        let kwtWorktreeIdentity = requiresKwtWorktreeIdentity
            ? kwtWorktreeOpenIdentity(for: selection) : nil
        guard !requiresKwtWorktreeIdentity || kwtWorktreeIdentity != nil
        else { return nil }
        let requiresKwtDirectoryIdentity = mayOpenWorkspace
            && selection.directoryWorkspaceID != nil
        let kwtExpectedSessionName = requiresKwtDirectoryIdentity
            ? kwtDirectoryExpectedSessionName(for: selection) : nil
        guard !requiresKwtDirectoryIdentity
            || kwtExpectedSessionName != nil
        else { return nil }
        let openWorkspace = mayOpenWorkspace
            && (selection.worktreeID == nil || kwtWorktreeIdentity != nil)
            && (selection.directoryWorkspaceID == nil
                || kwtExpectedSessionName != nil)
        let requiresProtectedWorktreeIdentity =
            attachmentLaunchMode == .attach
                && selection.tmuxAttachMode == .protected
                && selection.workspacePath != nil
        let kwtProtectedWorktreeIdentity = requiresProtectedWorktreeIdentity
            ? kwtProtectedWorktreeOpenIdentity(for: selection) : nil
        guard !requiresProtectedWorktreeIdentity
            || kwtProtectedWorktreeIdentity != nil
        else { return nil }
        let protectedSessionNeedsEstablishment = intent == .userInitiated
            && attachmentLaunchMode == .attach
            && selection.tmuxAttachMode == .protected
            && selection.workspacePath != nil
        let discoveredIdentity = Self.discoveredTmuxSessionIdentity(
            selection,
            hostSummary: host
        )
        // A row attaching by name would accept any same-name session, and a
        // launch still provisioning when its session is renamed would miss
        // it. Without kwt's identity flags, fence the attach on the
        // discovered identity so it follows a rename by session ID and
        // rejects a replacement session.
        let isWorkspaceBound = selection.worktreeID != nil
            || selection.directoryWorkspaceID != nil
        let fencedAttachIdentity = expectedAttachIdentity
            ?? ((isWorkspaceBound || Self.isPlainTmuxSession(selection))
                && !openWorkspace ? discoveredIdentity : nil)
        let handle = nativeTmuxSessionCoordinator.attach(
            hostID: selection.hostID,
            name: selection.name,
            host: attachmentHost,
            socketName: selection.socketName,
            tmuxAttachMode: selection.tmuxAttachMode,
            launchMode: attachmentLaunchMode,
            initialCommand: attachmentLaunchMode == .create
                ? initialCommand
                : nil,
            workingDirectory: selection.workspacePath,
            openWorkspace: openWorkspace,
            kwtWorktreeIdentity: kwtWorktreeIdentity,
            kwtProtectedWorktreeIdentity: kwtProtectedWorktreeIdentity,
            kwtExpectedSessionName: kwtExpectedSessionName,
            sessionIdentity: expectedAttachIdentity ?? discoveredIdentity,
            expectedAttachIdentity: fencedAttachIdentity,
            expectedRouteIdentity: expectedRouteIdentity,
            ignoresClientSize: startsHidden || ignoresClientSize,
            previewGridSize: startsHidden
                ? self.previewGridSize(for: selection) : previewGridSize
        )
        let phase: RemoteTmuxEstablishmentPhase
        if openWorkspace || protectedSessionNeedsEstablishment {
            phase = .establishingWorkspace
        } else if attachmentLaunchMode == .create,
                  let initialCommand,
                  !initialCommand.isEmpty {
            phase = .establishingProfile(initialCommand: initialCommand)
        } else {
            phase = .attachOnly
        }
        let reconnectContext = attachmentHost.isRemote
            || openWorkspace
            || protectedSessionNeedsEstablishment
            ? TmuxReconnectContext(
                selection: selection,
                handleID: handle.id,
                host: attachmentHost,
                routeIdentity: nativeTmuxSessionCoordinator
                    .attachmentRouteIdentity(handle),
                phase: phase,
                surfaceExitCode: nil,
                usesKwtWorkspaceCommand: openWorkspace
            )
            : nil
        let presentation = RetainedTmuxPresentation(
            selection: selection,
            handle: handle,
            launchMode: attachmentLaunchMode,
            reconnectContext: reconnectContext,
            reconnectSupervisor: SessionReconnectSupervisor(
                intervals: tmuxReconnectIntervals,
                probeDeadline: tmuxReconnectProbeDeadline,
                probeSleep: tmuxReconnectProbeSleep
            ),
            verifiedPreviewIdentity: nil
        )
        presentation.sizingIntent = startsHidden ? .hidden : .interactive
        presentation.launchesThroughKwtWorkspace =
            openWorkspace || protectedSessionNeedsEstablishment
        presentation.reconnectExpectedIdentity =
            expectedAttachIdentity ?? discoveredIdentity
        objectWillChange.send()
        retainedTmuxPresentations[key] = presentation
        retainedTmuxPresentationKeysByHandle[handle.id] = key
        borrowedTmuxConnectionStates[handle.id] = .connecting
        registerTmuxPreview(
            presentation,
            identityIsResolved: false
        )
        _ = acquireProtectedTmuxAttachmentScopeIfNeeded(
            for: presentation
        )
        if activatesPresentation {
            activateTmuxPresentation(presentation)
        }
        if attachmentLaunchMode == .create {
            transferPendingCreation(
                for: PendingTmuxSessionCreation(
                    request: WorkspaceTmuxSessionCreationRequest(
                        selection: selection,
                        initialCommand: initialCommand
                    ),
                    commandReplayAuthorized: false
                ),
                to: handle
            )
        }
        return handle
    }

    private func promoteAlwaysLiveManagedPresentation(
        _ presentation: RetainedTmuxPresentation,
        key: TmuxPresentationKey,
        navigationRevision: UInt64,
        resumesProvisioning: Bool = false
    ) {
        presentation.previewPromotionNavigationRevision = navigationRevision
        if !resumesProvisioning {
            presentation.pendingPreviewPromotionNavigationRevision =
                navigationRevision
        }
        pendingAlwaysLiveTmuxSurfaceHandleIDs.remove(presentation.handle.id)
        pendingAlwaysLiveTmuxSurfaceHandles.removeAll {
            $0.id == presentation.handle.id
        }
        guard presentation.previewPromotionTask == nil else { return }
        let promotionID = UUID()
        presentation.previewPromotionID = promotionID
        presentation.previewPromotionTask = Task { @MainActor [weak self, weak presentation] in
            guard let self, let presentation else { return }
            defer {
                if presentation.previewPromotionID == promotionID {
                    presentation.previewPromotionID = nil
                    presentation.previewPromotionTask = nil
                    let provisioningFinished = presentation
                        .pendingPreviewPromotionNavigationRevision != nil
                        && !nativeTmuxSessionCoordinator.isProvisioning(
                            presentation.handle
                        )
                    let restoredManagedPreview =
                        alwaysLiveManagedTmuxPresentationKeys.contains(key)
                            && !nativeTmuxSessionCoordinator.isProvisioning(
                                presentation.handle
                            )
                            && !nativeTmuxSessionCoordinator.hasLaunched(
                                presentation.handle
                            )
                    if resumesProvisioning || provisioningFinished
                        || restoredManagedPreview,
                        retainedTmuxPresentations[key] === presentation {
                        tmuxSurfaceBecameReady(presentation.handle)
                    }
                }
            }

            while !Task.isCancelled {
                var promotionResult: TmuxClientSizingTransitionResult
                repeat {
                    promotionResult = await nativeTmuxSessionCoordinator
                        .enableInteractiveSizing(for: presentation.handle)
                    guard !Task.isCancelled,
                          presentation.previewPromotionID == promotionID,
                          retainedTmuxPresentations[key] === presentation,
                          alwaysLiveManagedTmuxPresentationKeys.contains(key)
                    else { return }
                } while promotionResult == .stale
                switch promotionResult {
                case .applied:
                    presentation.pendingPreviewPromotionNavigationRevision = nil
                case .pending:
                    return
                case .stale:
                    return
                case let .failure(failure):
                    presentation.pendingPreviewPromotionNavigationRevision = nil
                    let retriesInteractiveAttachment =
                        presentation.previewPromotionNavigationRevision
                            == userNavigationRevision
                    let selection = presentation.selection
                    presentation.previewPromotionNavigationRevision = nil
                    excludeAlwaysLiveTmuxPresentation(
                        presentation,
                        key: key
                    )
                    AppLogger.shared.error(
                        "tmux preview promotion: "
                            + failure.localizedDescription,
                        context: "tmux"
                    )
                    if retriesInteractiveAttachment {
                        openBorrowedTmuxSession(selection)
                    }
                    return
                }

                if tmuxPresentationActivationIsPending(presentation) {
                    presentation.previewPromotionNavigationRevision = nil
                    activateTmuxPresentation(presentation)
                    alwaysLiveManagedTmuxPresentationKeys.remove(key)
                    pendingAlwaysLiveTmuxSurfaceHandleIDs.remove(
                        presentation.handle.id
                    )
                    pendingAlwaysLiveTmuxSurfaceHandles.removeAll {
                        $0.id == presentation.handle.id
                    }
                    return
                }

                presentation.previewPromotionNavigationRevision = nil
                if activeBorrowedTmuxHandle == presentation.handle {
                    alwaysLiveManagedTmuxPresentationKeys.remove(key)
                    pendingAlwaysLiveTmuxSurfaceHandleIDs.remove(
                        presentation.handle.id
                    )
                    pendingAlwaysLiveTmuxSurfaceHandles.removeAll {
                        $0.id == presentation.handle.id
                    }
                    return
                }
                var restoreResult: TmuxClientSizingTransitionResult
                repeat {
                    restoreResult = await nativeTmuxSessionCoordinator
                        .restorePreviewSizing(
                            previewGridSize(for: presentation.selection),
                            for: presentation.handle
                        )
                    guard !Task.isCancelled,
                          presentation.previewPromotionID == promotionID,
                          retainedTmuxPresentations[key] === presentation,
                          alwaysLiveManagedTmuxPresentationKeys.contains(key)
                    else { return }
                } while restoreResult == .stale
                if case let .failure(failure) = restoreResult {
                    excludeAlwaysLiveTmuxPresentation(
                        presentation,
                        key: key
                    )
                    AppLogger.shared.error(
                        "tmux preview sizing restore: "
                            + failure.localizedDescription,
                        context: "tmux"
                    )
                    return
                }
                if tmuxSessionPreviewCoordinator.mode != .alwaysLive,
                   activeBorrowedTmuxHandle != presentation.handle,
                   !tmuxPresentationActivationIsPending(presentation) {
                    invalidateBorrowedTmuxSession(presentation.selection)
                    return
                }
                guard presentation.previewPromotionNavigationRevision
                    == userNavigationRevision
                    || activeBorrowedTmuxHandle == presentation.handle
                    || tmuxPresentationActivationIsPending(presentation)
                else { return }
            }
        }
    }

    private func cancelPendingTmuxPreviewActivations() {
        for presentation in retainedTmuxPresentations.values {
            presentation.previewPromotionNavigationRevision = nil
        }
    }

    private func previewGridSize(
        for selection: WorkspaceTmuxSessionSelection
    ) -> TmuxGridSize? {
        let sessions = tmuxSessionsByHost[selection.hostID]
            ?? snapshot.host(id: selection.hostID)?.tmuxSessions
        return sessions?.first {
            $0.name == selection.name && $0.socketName == selection.socketName
        }?.previewClientSize
    }

    private func retainedTmuxPresentation(
        for handle: BorrowedTmuxSessionHandle
    ) -> RetainedTmuxPresentation? {
        retainedTmuxPresentationKeysByHandle[handle.id].flatMap {
            retainedTmuxPresentations[$0]
        }
    }

    private func retainedTmuxPresentation(
        for selection: WorkspaceTmuxSessionSelection
    ) -> RetainedTmuxPresentation? {
        retainedTmuxPresentations[TmuxPresentationKey(selection)]
    }

    private func registerTmuxPreview(
        _ presentation: RetainedTmuxPresentation,
        identityIsResolved: Bool = true
    ) {
        let key = TmuxPresentationKey(presentation.selection)
        tmuxSessionPreviewCoordinator.register(
            .init(
                key: key.previewKey,
                surface: { [weak self, weak presentation] in
                    guard let self, let presentation,
                          retainedTmuxPresentations[key] === presentation
                    else { return nil }
                    return publishedTmuxSurface(handle: presentation.handle)
                },
                handleID: { [weak presentation] in
                    presentation?.handle.id
                },
                generation: { [weak presentation] in
                    presentation?.selection.worktreeGeneration
                },
                identity: { [weak presentation] in
                    presentation?.verifiedPreviewIdentity
                },
                connectionState: { [weak self, weak presentation] in
                    guard let self, let presentation else { return nil }
                    return borrowedTmuxConnectionStates[presentation.handle.id]
                },
                hasLaunched: { [weak self, weak presentation] in
                    guard let self, let presentation else { return false }
                    return nativeTmuxSessionCoordinator.hasLaunched(
                        presentation.handle
                    )
                },
                isActive: { [weak self, weak presentation] in
                    guard let self, let presentation else { return false }
                    return activeBorrowedTmuxHandle == presentation.handle
                },
                activate: { [weak self, weak presentation] in
                    guard let self, let presentation,
                          retainedTmuxPresentations[key] === presentation
                    else { return }
                    commitTmuxPresentationActivation(presentation)
                },
                ensureIdentity: { [weak self, weak presentation] in
                    guard let self, let presentation else { return }
                    readTmuxPreviewIdentityIfNeeded(presentation)
                },
                refreshIdentity: { [weak self, weak presentation] in
                    guard let self, let presentation else { return nil }
                    return await revalidateTmuxPreviewIdentity(presentation)
                }
            ),
            identityIsResolved: identityIsResolved,
            identityIsUnavailable: presentation.previewIdentityUnavailable
        )
    }

    private func readTmuxPreviewIdentityIfNeeded(
        _ presentation: RetainedTmuxPresentation
    ) {
        let handleID = presentation.handle.id
        let key = TmuxPresentationKey(presentation.selection)
        guard retainedTmuxPresentations[key] === presentation,
              borrowedTmuxConnectionStates[handleID] == .connected
        else { return }
        if presentation.verifiedPreviewIdentity != nil,
           !presentation.previewIdentityUnavailable {
            registerTmuxPreview(presentation)
            return
        }
        switch nativeTmuxSessionCoordinator
            .attachedSessionIdentityResolution(presentation.handle) {
        case .pending:
            nativeTmuxSessionCoordinator.requestAttachedSessionIdentity(
                presentation.handle
            )
        case let .resolved(identity):
            presentation.previewIdentityUnavailable = false
            presentation.verifiedPreviewIdentity = identity
            presentation.reconnectExpectedIdentity = nil
            registerTmuxPreview(presentation, identityIsResolved: true)
        case .unavailable:
            presentation.previewIdentityUnavailable = true
            presentation.verifiedPreviewIdentity = nil
            registerTmuxPreview(
                presentation,
                identityIsResolved: false
            )
        }
    }

    func tmuxAttachedSessionIdentityBecameUnavailable(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        guard let presentation = retainedTmuxPresentation(for: handle) else {
            return
        }
        if presentation.reconnectContext?.handleID == handle.id,
           let routeIdentity = nativeTmuxSessionCoordinator
           .attachmentRouteIdentity(handle) {
            presentation.reconnectContext?.routeIdentity = routeIdentity
        }
        let key = TmuxPresentationKey(presentation.selection)
        if presentation.sizingIntent == .hidden,
           presentation.hiddenSizingProvisioningPending {
            presentation.hiddenSizingProvisioningPending = false
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        if alwaysLiveManagedTmuxPresentationKeys.contains(key) {
            excludeAlwaysLiveTmuxPresentation(presentation, key: key)
            return
        }
        readTmuxPreviewIdentityIfNeeded(presentation)
    }

    private func revalidateTmuxPreviewIdentity(
        _ presentation: RetainedTmuxPresentation
    ) async -> TmuxSessionIdentity? {
        let handle = presentation.handle
        let key = TmuxPresentationKey(presentation.selection)
        guard retainedTmuxPresentations[key] === presentation,
              borrowedTmuxConnectionStates[handle.id] == .connected,
              let expectedIdentity = presentation.verifiedPreviewIdentity
        else { return nil }
        guard let currentIdentity = await nativeTmuxSessionCoordinator
            .revalidateAttachedSessionIdentity(handle)
        else { return nil }
        guard retainedTmuxPresentations[key] === presentation,
              presentation.handle == handle,
              borrowedTmuxConnectionStates[handle.id] == .connected,
              presentation.verifiedPreviewIdentity == expectedIdentity
        else { return nil }
        guard currentIdentity == expectedIdentity else {
            // A managed hidden client that switched sessions must be
            // released, not just marked unavailable: clearing the verified
            // identity below would blind reconciliation to the mismatch and
            // leave the client attached under a permanently dead tile.
            // Exclusion records the expected identity, so a recreated
            // session gets one fresh attachment attempt.
            if alwaysLiveManagedTmuxPresentationKeys.contains(key) {
                excludeAlwaysLiveTmuxPresentation(
                    presentation,
                    key: key,
                    previewRemovalReason: .identityMismatch
                )
                return nil
            }
            presentation.previewIdentityUnavailable = true
            presentation.verifiedPreviewIdentity = nil
            registerTmuxPreview(
                presentation,
                identityIsResolved: false
            )
            return nil
        }
        return currentIdentity
    }

    private func beginTmuxPreviewReconnect(
        _ presentation: RetainedTmuxPresentation
    ) {
        if presentation.reconnectExpectedIdentity == nil {
            presentation.reconnectExpectedIdentity =
                presentation.verifiedPreviewIdentity
        }
        presentation.previewIdentityUnavailable = false
        presentation.verifiedPreviewIdentity = nil
        tmuxSessionPreviewCoordinator.remove(
            TmuxPresentationKey(presentation.selection).previewKey,
            reason: .reconnect
        )
    }

    private func prepareActiveTmuxPreviewForDeactivation() {
        guard let handle = activeBorrowedTmuxHandle,
              let presentation = retainedTmuxPresentation(for: handle)
        else { return }
        nativeTmuxSessionCoordinator.findController(handle)?.close()
        let key = TmuxPresentationKey(presentation.selection)
        tmuxSessionPreviewCoordinator.captureBeforeDeactivation(
            key.previewKey,
            completion: { [weak self, weak presentation] in
                Task { @MainActor in
                    await Task.yield()
                    guard let self, let presentation,
                          self.retainedTmuxPresentations[key] === presentation
                    else { return }
                    self.tmuxSessionPreviewCoordinator.finishDeactivation(
                        key.previewKey
                    )
                }
            }
        )
    }

    private func tmuxSurfaceBecameReady(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        refreshShownTmuxSession()
        guard let presentation = retainedTmuxPresentation(for: handle) else {
            return
        }
        if presentation.reconnectContext?.handleID == handle.id,
           let routeIdentity = nativeTmuxSessionCoordinator
           .attachmentRouteIdentity(handle) {
            presentation.reconnectContext?.routeIdentity = routeIdentity
        }
        if awaitingKwtClientIdentityHandles.remove(handle.id) != nil,
           let context = presentation.reconnectContext,
           context.handleID == handle.id,
           Self.requiresKwtEndpointConfirmation(context),
           borrowedTmuxConnectionStates[handle.id] == .connecting,
           case .resolved = nativeTmuxSessionCoordinator
           .attachedSessionIdentityResolution(handle) {
            startEstablishmentConfirmationIfNeeded(
                presentation: presentation,
                confirmationDeadline: presentation.kwtEndpointConfirmationDeadline,
                initialRetryIndex: presentation.kwtEndpointConfirmationRetryIndex,
                runImmediately: true
            )
        }
        let key = TmuxPresentationKey(presentation.selection)
        if presentation.pendingSizingActivationNavigationRevision != nil {
            guard presentation.sizingTransitionTask == nil else { return }
            activateTmuxPresentation(presentation)
            return
        }
        if presentation.hiddenSizingReconnectPending {
            guard presentation.sizingTransitionTask == nil else { return }
            presentation.hiddenSizingReconnectPending = false
        }
        if presentation.sizingIntent == .hidden,
           !nativeTmuxSessionCoordinator.supportsClientSizing(handle) {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        if presentation.hiddenSizingProvisioningPending {
            guard presentation.sizingTransitionTask == nil else { return }
            guard nativeTmuxSessionCoordinator.hasLaunched(handle) else {
                finishTmuxSurfaceReadiness(handle)
                return
            }
            presentation.hiddenSizingProvisioningPending = false
            hideTmuxPresentationSizing(presentation)
            return
        }
        // Resume a pending user promotion before the preview-support
        // filter: a session the user explicitly opened during provisioning
        // must become an ordinary interactive attachment even when the
        // resolved tmux version cannot host automatic previews. A stale
        // promotion restores preview sizing and re-drives readiness, so a
        // still-managed unsupported preview reaches the exclusion below.
        if let navigationRevision = presentation
            .pendingPreviewPromotionNavigationRevision {
            guard presentation.previewPromotionTask == nil else { return }
            presentation.pendingPreviewPromotionNavigationRevision = nil
            promoteAlwaysLiveManagedPresentation(
                presentation,
                key: key,
                navigationRevision: navigationRevision,
                resumesProvisioning: true
            )
            return
        }
        if alwaysLiveManagedTmuxPresentationKeys.contains(key),
           !nativeTmuxSessionCoordinator.supportsPaneSplitting(handle) {
            excludeAlwaysLiveTmuxPresentation(presentation, key: key)
            return
        }
        if alwaysLiveManagedTmuxPresentationKeys.contains(key),
           activeBorrowedTmuxHandle != handle,
           !nativeTmuxSessionCoordinator.hasLaunched(handle) {
            enqueueAlwaysLiveTmuxSurface(handle)
            return
        }
        finishTmuxSurfaceReadiness(handle)
    }

    private func excludeAlwaysLiveTmuxPresentation(
        _ presentation: RetainedTmuxPresentation,
        key: TmuxPresentationKey,
        previewRemovalReason: TmuxSessionPreviewCoordinator.RemovalReason =
            .replacement
    ) {
        if let identity = presentation.expectedPreviewIdentity {
            alwaysLiveIneligibleTmuxPresentationIdentities[key] = identity
        }
        invalidateBorrowedTmuxSession(
            presentation.selection,
            previewRemovalReason: previewRemovalReason
        )
    }

    private func enqueueAlwaysLiveTmuxSurface(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        guard pendingAlwaysLiveTmuxSurfaceHandleIDs.insert(handle.id).inserted
        else { return }
        pendingAlwaysLiveTmuxSurfaceHandles.append(handle)
        startAlwaysLiveTmuxSurfaceLaunchIfNeeded()
    }

    private func startAlwaysLiveTmuxSurfaceLaunchIfNeeded() {
        guard canAttachToDisplay,
              !pendingAlwaysLiveTmuxSurfaceHandles.isEmpty,
              alwaysLiveTmuxSurfaceLaunchTask == nil
        else { return }
        let launchID = UUID()
        alwaysLiveTmuxSurfaceLaunchID = launchID
        alwaysLiveTmuxSurfaceLaunchTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                if alwaysLiveTmuxSurfaceLaunchID == launchID {
                    alwaysLiveTmuxSurfaceLaunchTask = nil
                    alwaysLiveTmuxSurfaceLaunchID = nil
                }
            }
            while !Task.isCancelled,
                  canAttachToDisplay,
                  !pendingAlwaysLiveTmuxSurfaceHandles.isEmpty {
                let next = pendingAlwaysLiveTmuxSurfaceHandles.removeFirst()
                pendingAlwaysLiveTmuxSurfaceHandleIDs.remove(next.id)
                finishTmuxSurfaceReadiness(next)
                if !pendingAlwaysLiveTmuxSurfaceHandles.isEmpty {
                    do {
                        // Give AppKit a render opportunity between expensive
                        // libghostty surface creations for large fleets.
                        try await Task.sleep(for: .milliseconds(10))
                    } catch {
                        break
                    }
                }
            }
        }
    }

    private func finishTmuxSurfaceReadiness(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        guard let presentation = retainedTmuxPresentation(for: handle),
              acquireProtectedTmuxAttachmentScopeIfNeeded(
                  for: presentation
              )
        else { return }
        _ = protectedTmuxSurface(handle: handle)
        tmuxSessionPreviewCoordinator.presentationDidChange(
            TmuxPresentationKey(presentation.selection).previewKey
        )
        readTmuxPreviewIdentityIfNeeded(presentation)
        if activeBorrowedTmuxHandle == handle {
            objectWillChange.send()
        }
    }

    private func protectedTmuxSurface(
        handle: BorrowedTmuxSessionHandle
    ) -> TerminalSurfaceView? {
        guard let presentation = retainedTmuxPresentation(for: handle) else {
            return nil
        }
        if let scope = protectedTmuxAttachmentScope(for: presentation),
           protectedTmuxAttachmentScopesByHandle[handle.id] != scope {
            return nil
        }
        return nativeTmuxSessionCoordinator.surface(handle: handle)
    }

    private func publishedTmuxSurface(
        handle: BorrowedTmuxSessionHandle
    ) -> TerminalSurfaceView? {
        guard let presentation = retainedTmuxPresentation(for: handle),
              presentation.reconnectContext.map(
                  Self.requiresKwtEndpointConfirmation
              ) != true
        else { return nil }
        return protectedTmuxSurface(handle: handle)
    }

    private func acquireProtectedTmuxAttachmentScopeIfNeeded(
        for presentation: RetainedTmuxPresentation
    ) -> Bool {
        let handleID = presentation.handle.id
        guard let scope = protectedTmuxAttachmentScope(for: presentation)
        else {
            pendingProtectedTmuxAttachmentScopesByHandle.removeValue(
                forKey: handleID
            )
            return true
        }
        if let acquired = protectedTmuxAttachmentScopesByHandle[handleID] {
            return acquired == scope
        }
        guard worktreeMutationCoordinator.acquire(
            hostID: scope.hostID,
            projectIdentity: scope.projectIdentity
        ) else {
            pendingProtectedTmuxAttachmentScopesByHandle[handleID] = scope
            return false
        }
        pendingProtectedTmuxAttachmentScopesByHandle.removeValue(
            forKey: handleID
        )
        protectedTmuxAttachmentScopesByHandle[handleID] = scope
        return true
    }

    private func protectedTmuxAttachmentScope(
        for presentation: RetainedTmuxPresentation
    ) -> WorktreeMutationCoordinator.Scope? {
        guard presentation.selection.tmuxAttachMode == .protected,
              presentation.reconnectContext?.phase == .establishingWorkspace,
              let worktreeID = presentation.selection.worktreeID,
              let worktree = snapshot.worktree(id: worktreeID),
              let project = snapshot.project(id: worktree.projectID),
              project.hostID == presentation.selection.hostID
        else { return nil }
        return WorktreeMutationCoordinator.Scope(
            hostID: project.hostID,
            projectIdentity: project.scopedKey
        )
    }

    private func releaseProtectedTmuxAttachmentScope(handleID: UUID) {
        pendingProtectedTmuxAttachmentScopesByHandle.removeValue(
            forKey: handleID
        )
        guard let scope = protectedTmuxAttachmentScopesByHandle.removeValue(
            forKey: handleID
        ) else { return }
        worktreeMutationCoordinator.release(
            hostID: scope.hostID,
            projectIdentity: scope.projectIdentity
        )
    }

    private func releaseAllProtectedTmuxAttachmentScopes() {
        let scopes = Array(protectedTmuxAttachmentScopesByHandle.values)
        protectedTmuxAttachmentScopesByHandle.removeAll()
        pendingProtectedTmuxAttachmentScopesByHandle.removeAll()
        for scope in scopes {
            worktreeMutationCoordinator.release(
                hostID: scope.hostID,
                projectIdentity: scope.projectIdentity
            )
        }
    }

    private var selectedWorktreeRemovalIsPending: Bool {
        guard let worktreeID = selection.selectedWorktreeID,
              let worktree = snapshot.worktree(id: worktreeID),
              let tmuxSelection = WorkspaceSidebarModel
              .tmuxSessionSelection(for: worktree)
        else { return false }
        return worktreeRemovalIsPending(for: tmuxSelection)
    }

    private func worktreeRemovalIsPending(
        for selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        guard let path = selection.workspacePath else { return false }
        return pendingWorktreeRemovals.contains { scope, tombstones in
            scope.hostID == selection.hostID
                && Self.removalTombstones(
                    tombstones,
                    matchPath: path,
                    generation: selection.worktreeGeneration
                )
        }
    }

    private func reconcileRetainedTmuxPresentations(
        afterAuthoritativeInventoryFor hostID: UUID
    ) {
        let invalidSelections: [WorkspaceTmuxSessionSelection] =
            retainedTmuxPresentations.values.compactMap { presentation in
                var retained = presentation.selection
                guard retained.hostID == hostID else { return nil }
                if let worktreeID = retained.worktreeID {
                    guard let worktree = snapshot.worktree(id: worktreeID),
                          worktree.hostID == hostID,
                          let current = WorkspaceSidebarModel
                          .tmuxSessionSelection(for: worktree),
                          Self.sameTmuxEndpoint(retained, current)
                    else { return retained }
                    if Self.hasDifferentKnownWorktreeGeneration(
                        retained,
                        current
                    ) {
                        return retained
                    }
                    if retained.worktreeGeneration == nil,
                       let canonicalGeneration = WorktreeGeneration.canonical(
                           current.worktreeGeneration
                       ) {
                        retained.worktreeGeneration = canonicalGeneration
                        presentation.selection = retained
                        if activeBorrowedTmuxHandle == presentation.handle {
                            activeBorrowedTmuxSelection = retained
                        }
                    }
                    return nil
                }
                if let directoryID = retained.directoryWorkspaceID {
                    guard let directory = snapshot.directoryWorkspace(
                        id: directoryID
                    ),
                        directory.hostID == hostID,
                        directory.path == retained.workspacePath,
                        Self.sameTmuxEndpoint(
                            retained,
                            WorkspaceSidebarModel.tmuxSessionSelection(
                                for: directory
                            )
                        )
                    else { return retained }
                }
                return nil
            }
        for invalidSelection in invalidSelections {
            if let worktreeID = invalidSelection.worktreeID,
               selection.selectedWorktreeID == worktreeID {
                explicitlyDismissedWorktreePresentationIDs.insert(worktreeID)
            }
            if let directoryID = invalidSelection.directoryWorkspaceID,
               selection.selectedDirectoryWorkspaceID == directoryID {
                explicitlyDismissedDirectoryPresentationIDs.insert(directoryID)
            }
            invalidateBorrowedTmuxSession(invalidSelection)
        }
        explicitlyDismissedWorktreePresentationIDs.formIntersection(
            Set(snapshot.worktrees.map(\.id))
        )
        explicitlyDismissedDirectoryPresentationIDs.formIntersection(
            Set(snapshot.directoryWorkspaces.map(\.id))
        )
    }

    private func closeRetainedTmuxPresentations(
        forWorktreeIDs worktreeIDs: Set<UUID>
    ) {
        guard !worktreeIDs.isEmpty else { return }
        let selections: [WorkspaceTmuxSessionSelection] =
            retainedTmuxPresentations.values.compactMap { presentation in
                guard let worktreeID = presentation.selection.worktreeID,
                      worktreeIDs.contains(worktreeID)
                else { return nil }
                return presentation.selection
            }
        for selection in selections {
            invalidateBorrowedTmuxSession(selection)
        }
    }

    private func activateTmuxPresentation(
        _ presentation: RetainedTmuxPresentation
    ) {
        let key = TmuxPresentationKey(presentation.selection)
        let resumesPendingSizing = presentation
            .pendingSizingActivationNavigationRevision != nil
        guard presentation.sizingIntent == .hidden || resumesPendingSizing
        else {
            activateTmuxPresentationAfterSizing(presentation, key: key)
            return
        }
        guard let host = snapshot.host(id: presentation.selection.hostID)
        else {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        guard host.platform != .windows else {
            presentation.sizingIntent = .interactive
            presentation.pendingSizingActivationNavigationRevision = nil
            activateTmuxPresentationAfterSizing(presentation, key: key)
            return
        }
        if nativeTmuxSessionCoordinator.hasClosedAttachment(
            presentation.handle
        ) {
            presentation.sizingIntent = .interactive
            presentation.pendingSizingActivationNavigationRevision = nil
            activateTmuxPresentationAfterSizing(presentation, key: key)
            return
        }

        stageTmuxPresentationActivation(presentation)
        presentation.sizingIntent = .interactive
        presentation.hiddenSizingReconnectPending = false
        presentation.hiddenSizingProvisioningPending = false
        let navigationRevision = userNavigationRevision
        presentation.pendingSizingActivationNavigationRevision =
            navigationRevision
        let predecessor = presentation.sizingTransitionTask
        let transitionID = UUID()
        presentation.sizingTransitionID = transitionID
        presentation.sizingTransitionTask = Task { @MainActor [weak self, weak presentation] in
            guard let self, let presentation else { return }
            defer {
                if presentation.sizingTransitionID == transitionID {
                    presentation.sizingTransitionID = nil
                    presentation.sizingTransitionTask = nil
                    let resumesCurrentActivation = presentation
                        .pendingSizingActivationNavigationRevision
                        == userNavigationRevision
                        && tmuxPresentationActivationIsPending(presentation)
                    if resumesCurrentActivation {
                        if !nativeTmuxSessionCoordinator.isProvisioning(
                            presentation.handle
                        ), !nativeTmuxSessionCoordinator.hasClosedAttachment(
                            presentation.handle
                        ) {
                            tmuxSurfaceBecameReady(presentation.handle)
                        }
                    } else if presentation
                        .pendingSizingActivationNavigationRevision != nil {
                        presentation
                            .pendingSizingActivationNavigationRevision = nil
                    }
                }
            }
            if let predecessor {
                await predecessor.value
            }
            guard !Task.isCancelled,
                  retainedTmuxPresentations[key] === presentation,
                  presentation.sizingIntent == .interactive,
                  presentation.pendingSizingActivationNavigationRevision
                  == navigationRevision,
                  userNavigationRevision == navigationRevision,
                  tmuxPresentationActivationIsPending(presentation)
            else { return }

            var result: TmuxClientSizingTransitionResult
            repeat {
                result = await nativeTmuxSessionCoordinator
                    .enableInteractiveSizing(for: presentation.handle)
                guard !Task.isCancelled,
                      retainedTmuxPresentations[key] === presentation,
                      presentation.sizingIntent == .interactive,
                      presentation.pendingSizingActivationNavigationRevision
                      == navigationRevision,
                      userNavigationRevision == navigationRevision,
                      tmuxPresentationActivationIsPending(presentation)
                else { return }
            } while result == .stale

            switch result {
            case .applied:
                presentation.pendingSizingActivationNavigationRevision = nil
                activateTmuxPresentationAfterSizing(presentation, key: key)
            case .pending, .stale:
                return
            case let .failure(failure):
                presentation.pendingSizingActivationNavigationRevision = nil
                let selection = presentation.selection
                invalidateBorrowedTmuxSession(selection)
                AppLogger.shared.error(
                    "tmux interactive sizing: "
                        + failure.localizedDescription,
                    context: "tmux"
                )
                if userNavigationRevision == navigationRevision,
                   activeBorrowedTmuxSelection == selection,
                   activeBorrowedTmuxHandle == nil {
                    openBorrowedTmuxSession(selection)
                }
            }
        }
    }

    private func activateTmuxPresentationAfterSizing(
        _ presentation: RetainedTmuxPresentation,
        key: TmuxPresentationKey
    ) {
        tmuxSessionPreviewCoordinator.prepareToActivate(
            key.previewKey,
            activate: { [weak self, weak presentation] in
                guard let self, let presentation,
                      retainedTmuxPresentations[key] === presentation
                else { return }
                commitTmuxPresentationActivation(presentation)
            }
        )
    }

    private func stageTmuxPresentationActivation(
        _ presentation: RetainedTmuxPresentation
    ) {
        prepareActiveTmuxPresentationForDeactivation(
            excluding: presentation.handle
        )
        activeBorrowedTmuxSelection = presentation.selection
        activeBorrowedTmuxHandle = nil
        activeBorrowedTmuxLaunchMode = presentation.launchMode
        activeBorrowedTmuxRecoveryState = presentation.recoveryState
        sessionConnectionRecoveryRequest = presentation.recoveryRequest
    }

    private func tmuxPresentationActivationIsPending(
        _ presentation: RetainedTmuxPresentation
    ) -> Bool {
        activeBorrowedTmuxSelection == presentation.selection
            && activeBorrowedTmuxHandle == nil
    }

    private func commitTmuxPresentationActivation(
        _ presentation: RetainedTmuxPresentation
    ) {
        prepareActiveTmuxPresentationForDeactivation(
            excluding: presentation.handle
        )
        activeBorrowedTmuxSelection = presentation.selection
        activeBorrowedTmuxHandle = presentation.handle
        activeBorrowedTmuxLaunchMode = presentation.launchMode
        activeBorrowedTmuxRecoveryState = presentation.recoveryState
        sessionConnectionRecoveryRequest = presentation.recoveryRequest
        applyDeferredTmuxPresentationIfReady(presentation)
    }

    private func publishActiveState(
        for presentation: RetainedTmuxPresentation
    ) {
        guard activeBorrowedTmuxHandle == presentation.handle else { return }
        activeBorrowedTmuxLaunchMode = presentation.launchMode
        activeBorrowedTmuxRecoveryState = presentation.recoveryState
        sessionConnectionRecoveryRequest = presentation.recoveryRequest
    }

    func hideBorrowedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) {
        guard activeBorrowedTmuxSelection == selection else { return }
        prepareActiveTmuxPresentationForDeactivation(excluding: nil)
        activeBorrowedTmuxSelection = nil
        activeBorrowedTmuxHandle = nil
        activeBorrowedTmuxLaunchMode = nil
        activeBorrowedTmuxRecoveryState = nil
        sessionConnectionRecoveryRequest = nil
    }

    private func prepareActiveTmuxPresentationForDeactivation(
        excluding retainedHandle: BorrowedTmuxSessionHandle?
    ) {
        guard let activeSelection = activeBorrowedTmuxSelection,
              let presentation = retainedTmuxPresentation(
                  for: activeSelection
              ),
              presentation.handle != retainedHandle
        else { return }
        prepareActiveTmuxPreviewForDeactivation()
        hideTmuxPresentationSizing(presentation)
    }

    private func hideTmuxPresentationSizing(
        _ presentation: RetainedTmuxPresentation
    ) {
        let key = TmuxPresentationKey(presentation.selection)
        guard !alwaysLiveManagedTmuxPresentationKeys.contains(key) else {
            return
        }
        guard let host = snapshot.host(id: presentation.selection.hostID)
        else {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        guard host.platform != .windows else { return }
        // Protected sessions can live on a nondefault server selected by
        // kwt. Without its socket, an exact-client command would target the
        // default server and could mutate an unrelated client.
        if presentation.selection.tmuxAttachMode == .protected,
           presentation.selection.socketName == nil {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }

        presentation.sizingIntent = .hidden
        presentation.pendingSizingActivationNavigationRevision = nil
        guard !nativeTmuxSessionCoordinator.hasClosedAttachment(
            presentation.handle
        ) else { return }
        if !nativeTmuxSessionCoordinator.isProvisioning(
            presentation.handle
        ), !nativeTmuxSessionCoordinator.supportsClientSizing(
            presentation.handle
        ) {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        let predecessor = presentation.sizingTransitionTask
        let transitionID = UUID()
        let gridSize = previewGridSize(for: presentation.selection)
        presentation.sizingTransitionID = transitionID
        presentation.sizingTransitionTask = Task { @MainActor [weak self, weak presentation] in
            guard let self, let presentation else { return }
            defer {
                if presentation.sizingTransitionID == transitionID {
                    presentation.sizingTransitionID = nil
                    presentation.sizingTransitionTask = nil
                    if presentation.hiddenSizingReconnectPending
                        || presentation.hiddenSizingProvisioningPending,
                        !nativeTmuxSessionCoordinator.isProvisioning(
                            presentation.handle
                        ),
                        !nativeTmuxSessionCoordinator.hasClosedAttachment(
                            presentation.handle
                        ) {
                        tmuxSurfaceBecameReady(presentation.handle)
                    }
                }
            }
            if let predecessor {
                await predecessor.value
            }
            guard !Task.isCancelled,
                  retainedTmuxPresentations[key] === presentation,
                  presentation.sizingIntent == .hidden
            else { return }

            var result: TmuxClientSizingTransitionResult
            repeat {
                result = await nativeTmuxSessionCoordinator
                    .restorePreviewSizing(
                        gridSize,
                        for: presentation.handle
                    )
                guard !Task.isCancelled,
                      retainedTmuxPresentations[key] === presentation,
                      presentation.sizingIntent == .hidden
                else { return }
                if result == .stale,
                   presentation.hiddenSizingReconnectPending {
                    return
                }
            } while result == .stale

            if result == .pending,
               presentation.launchesThroughKwtWorkspace {
                presentation.hiddenSizingProvisioningPending = true
                nativeTmuxSessionCoordinator.requestAttachedSessionIdentity(
                    presentation.handle
                )
            } else if case let .failure(failure) = result {
                guard !presentation.hiddenSizingReconnectPending else {
                    return
                }
                invalidateBorrowedTmuxSession(presentation.selection)
                AppLogger.shared.error(
                    "tmux hidden sizing: " + failure.localizedDescription,
                    context: "tmux"
                )
            }
        }
    }

    var retainedBorrowedTmuxPresentationCount: Int {
        retainedTmuxPresentations.count
    }

    var previewableTmuxSessionIDs: Set<String> {
        Set(retainedTmuxPresentations.keys.map(\.sessionID))
    }

    private func refreshConnectedBorrowedTmuxSessionIDs() {
        let connected = Set(
            retainedTmuxPresentations.compactMap { key, presentation in
                borrowedTmuxConnectionStates[presentation.handle.id] == .connected
                    ? key.sessionID : nil
            }
        )
        guard connected != connectedBorrowedTmuxSessionIDs else { return }
        connectedBorrowedTmuxSessionIDs = connected
    }

    func retainedBorrowedTmuxHandle(
        for selection: WorkspaceTmuxSessionSelection
    ) -> BorrowedTmuxSessionHandle? {
        retainedTmuxPresentation(for: selection)?.handle
    }

    func retainedBorrowedTmuxSessionIsConnected(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        guard let handle = retainedTmuxPresentation(for: selection)?.handle
        else { return false }
        return borrowedTmuxConnectionStates[handle.id] == .connected
    }

    func retainedBorrowedTmuxSessionHasPendingHiddenSizing(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        retainedTmuxPresentation(for: selection)?
            .hiddenSizingProvisioningPending == true
    }

    private static func sameTmuxSession(
        _ lhs: WorkspaceTmuxSessionSelection,
        _ rhs: WorkspaceTmuxSessionSelection
    ) -> Bool {
        sameTmuxEndpoint(lhs, rhs)
            && lhs.worktreeGeneration == rhs.worktreeGeneration
    }

    private static func hasDifferentKnownWorktreeGeneration(
        _ lhs: WorkspaceTmuxSessionSelection,
        _ rhs: WorkspaceTmuxSessionSelection
    ) -> Bool {
        guard lhs.worktreeID != nil,
              lhs.worktreeID == rhs.worktreeID,
              let lhsGeneration = lhs.worktreeGeneration,
              let rhsGeneration = rhs.worktreeGeneration
        else { return false }
        return lhsGeneration != rhsGeneration
    }

    /// Kill targets a live tmux endpoint; inventory can change the owning
    /// worktree generation while that endpoint keeps running, so kill
    /// probing and cleanup must not compare generations.
    private static func sameTmuxEndpoint(
        _ lhs: WorkspaceTmuxSessionSelection,
        _ rhs: WorkspaceTmuxSessionSelection
    ) -> Bool {
        TmuxPresentationKey(lhs) == TmuxPresentationKey(rhs)
    }

    private func transferPendingCreation(
        for pendingCreation: PendingTmuxSessionCreation,
        to handle: BorrowedTmuxSessionHandle
    ) {
        let request = pendingCreation.request
        let previousHandleIDs = pendingCreatedTmuxSessions.compactMap {
            handleID, pending in
            Self.sameTmuxSession(pending.selection, request.selection)
                ? handleID
                : nil
        }
        guard !previousHandleIDs.isEmpty,
              !previousHandleIDs.contains(handle.id) else { return }
        let retainedCommand = request.initialCommand
            ?? previousHandleIDs.lazy.compactMap {
                self.pendingCreatedTmuxSessions[$0]?.initialCommand
            }.first
        for handleID in previousHandleIDs {
            createdSessionDiscoveryTasks.removeValue(
                forKey: handleID
            )?.cancel()
            exhaustedCreatedTmuxSessionHandles.remove(handleID)
            endedCreatedTmuxSessionHandles.remove(handleID)
            pendingCreatedTmuxSessions.removeValue(forKey: handleID)
            borrowedTmuxConnectionStates.removeValue(forKey: handleID)
        }
        pendingCreatedTmuxSessions[handle.id] =
            PendingTmuxSessionCreation(
                request: WorkspaceTmuxSessionCreationRequest(
                    selection: request.selection,
                    initialCommand: retainedCommand
                ),
                commandReplayAuthorized:
                pendingCreation.commandReplayAuthorized
            )
    }

    func closeBorrowedTmuxSession(_ selection: WorkspaceTmuxSessionSelection) {
        cancelPendingRestoration()
        closeBorrowedTmuxSession(
            selection,
            recordsExplicitDismissal: true,
            previewRemovalReason: .close
        )
    }

    private func invalidateBorrowedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection,
        previewRemovalReason: TmuxSessionPreviewCoordinator.RemovalReason =
            .replacement
    ) {
        closeBorrowedTmuxSession(
            selection,
            recordsExplicitDismissal: false,
            previewRemovalReason: previewRemovalReason
        )
    }

    private func closeBorrowedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection,
        recordsExplicitDismissal: Bool,
        previewRemovalReason: TmuxSessionPreviewCoordinator.RemovalReason
    ) {
        if recordsExplicitDismissal, let worktreeID = selection.worktreeID {
            explicitlyDismissedWorktreePresentationIDs.insert(worktreeID)
        }
        if recordsExplicitDismissal,
           let directoryID = selection.directoryWorkspaceID {
            explicitlyDismissedDirectoryPresentationIDs.insert(directoryID)
        }
        let key = TmuxPresentationKey(selection)
        if recordsExplicitDismissal,
           tmuxSessionPreviewCoordinator.mode == .alwaysLive,
           let identity = retainedTmuxPresentations[key]?
           .expectedPreviewIdentity {
            alwaysLiveIneligibleTmuxPresentationIdentities[key] = identity
        }
        alwaysLiveManagedTmuxPresentationKeys.remove(key)
        retainedTmuxPresentations[key]?.previewPromotionID = nil
        retainedTmuxPresentations[key]?
            .previewPromotionNavigationRevision = nil
        retainedTmuxPresentations[key]?.previewPromotionTask?.cancel()
        retainedTmuxPresentations[key]?.previewPromotionTask = nil
        retainedTmuxPresentations[key]?.sizingTransitionID = nil
        retainedTmuxPresentations[key]?
            .pendingSizingActivationNavigationRevision = nil
        retainedTmuxPresentations[key]?.sizingTransitionTask?.cancel()
        retainedTmuxPresentations[key]?.sizingTransitionTask = nil
        if activeBorrowedTmuxSelection == selection {
            prepareActiveTmuxPreviewForDeactivation()
        }
        if retainedTmuxPresentations[key] != nil {
            objectWillChange.send()
        }
        guard let presentation = retainedTmuxPresentations.removeValue(
            forKey: key
        ) else {
            guard activeBorrowedTmuxSelection == selection else { return }
            if let handle = activeBorrowedTmuxHandle {
                releaseProtectedTmuxAttachmentScope(handleID: handle.id)
            }
            activeBorrowedTmuxSelection = nil
            activeBorrowedTmuxHandle = nil
            activeBorrowedTmuxLaunchMode = nil
            activeBorrowedTmuxRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
            return
        }
        let handle = presentation.handle
        tmuxSessionPreviewCoordinator.remove(
            key.previewKey,
            reason: previewRemovalReason
        )
        releaseProtectedTmuxAttachmentScope(handleID: handle.id)
        retainedTmuxPresentationKeysByHandle.removeValue(forKey: handle.id)
        cancelTmuxReconnect(presentation)
        cancelTmuxPresentationTasks(handleID: handle.id)
        tmuxActivityEnrollmentTasks.removeValue(
            forKey: handle.id
        )?.cancel()
        confirmedEndedTmuxSessionHandles.remove(handle.id)
        awaitingKwtClientIdentityHandles.remove(handle.id)
        borrowedTmuxConnectionStates.removeValue(forKey: handle.id)
        if var pending = pendingCreatedTmuxSessions[handle.id] {
            if nativeTmuxSessionCoordinator.hasLaunched(handle)
                || nativeTmuxSessionCoordinator
                .closedAttachmentHadLaunched(handle) {
                pending.commandReplayAuthorized = false
                pendingCreatedTmuxSessions[handle.id] = pending
                endedCreatedTmuxSessionHandles.insert(handle.id)
                reconcileCreatedTmuxSession(
                    handleID: handle.id,
                    immediately: true
                )
            } else if recordsExplicitDismissal
                || pending.initialCommand == nil {
                discardPendingTmuxSession(handleID: handle.id)
            }
        }
        if activeBorrowedTmuxHandle == handle {
            activeBorrowedTmuxSelection = nil
            activeBorrowedTmuxHandle = nil
            activeBorrowedTmuxLaunchMode = nil
            activeBorrowedTmuxRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
        }
        nativeTmuxSessionCoordinator.detach(handle)
    }

    func prepareTmuxSessionKill(
        _ selection: WorkspaceTmuxSessionSelection
    ) async throws -> TmuxSessionKillRequest {
        guard let currentHostSummary = snapshot.host(id: selection.hostID),
              let currentHost = CommandHostResolver.resolve(currentHostSummary)
        else {
            throw TmuxSessionKillError.hostChanged(
                session: selection.name
            )
        }

        let discoveredIdentity = Self.discoveredTmuxSessionIdentity(
            selection,
            hostSummary: currentHostSummary
        )
        guard discoveredIdentity != nil
            || isConnectedActiveTmuxSession(selection)
            || hasAuthoritativeNamedTmuxEndpoint(selection)
        else {
            throw TmuxSessionKillError.sessionNotRunning(
                host: currentHost.displayName,
                session: selection.name
            )
        }
        let review = try await tmuxSessionIdentityReviewer(
            selection,
            discoveredIdentity,
            currentHost
        )

        return TmuxSessionKillRequest(
            session: selection,
            confirmedHost: currentHostSummary,
            serverPID: review.identity.serverPID,
            sessionID: review.identity.sessionID,
            sessionCreatedAt: review.identity.createdAt,
            routeIdentity: review.routeIdentity
        )
    }

    private func hasAuthoritativeNamedTmuxEndpoint(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        guard selection.tmuxAttachMode == .direct,
              selection.socketName != nil
        else { return false }
        if let worktreeID = selection.worktreeID,
           let worktree = snapshot.worktree(id: worktreeID) {
            return !worktree.isStale
                && worktree.hostID == selection.hostID
                && worktree.tmuxSessionName == selection.name
                && worktree.tmuxSocketName == selection.socketName
                && worktree.tmuxAttachMode == selection.tmuxAttachMode
                && worktree.path == selection.workspacePath
                && worktree.generation == selection.worktreeGeneration
        }
        if let directoryWorkspaceID = selection.directoryWorkspaceID,
           let workspace = snapshot.directoryWorkspace(
               id: directoryWorkspaceID
           ) {
            return workspace.hostID == selection.hostID
                && workspace.path == selection.workspacePath
                && workspace.tmuxSessionName == selection.name
                && workspace.tmuxSocketName == selection.socketName
                && workspace.tmuxAttachMode == selection.tmuxAttachMode
                && workspace.sessionLive
        }
        return false
    }

    func killTmuxSession(
        _ request: TmuxSessionKillRequest
    ) async throws {
        let tmuxSelection = request.session
        guard request.confirmedHost.id == tmuxSelection.hostID,
              let confirmedHost = CommandHostResolver.resolve(
                  request.confirmedHost
              ),
              let currentHostSummary = snapshot.host(
                  id: tmuxSelection.hostID
              ),
              let currentHost = CommandHostResolver.resolve(
                  currentHostSummary
              ),
              currentHost == confirmedHost
        else {
            throw TmuxSessionKillError.hostChanged(
                session: tmuxSelection.name
            )
        }
        // Killing a server's last session stops the server, and a window
        // that sees the session end could restore kwt's saved copy before
        // kwt forgets it.
        let restores = savedTmuxSessionRestores
        restores.fence(
            session: tmuxSelection.name,
            socketName: tmuxSelection.socketName,
            hostID: tmuxSelection.hostID
        )
        do {
            try await tmuxSessionKiller(
                tmuxSelection,
                TmuxSessionIdentity(
                    serverPID: request.serverPID,
                    sessionID: request.sessionID,
                    createdAt: request.sessionCreatedAt
                ),
                request.routeIdentity,
                confirmedHost
            )
        } catch {
            if Self.killOutcomeIsUnknown(error) {
                settleUnknownKill(request, on: confirmedHost)
            } else {
                restores.lift(
                    session: tmuxSelection.name,
                    socketName: tmuxSelection.socketName,
                    hostID: tmuxSelection.hostID
                )
            }
            throw error
        }
        forgetSavedTmuxSession(request, on: confirmedHost)

        let activeTargetAfterKill = activeBorrowedTmuxSelection.flatMap {
            Self.sameTmuxEndpoint($0, tmuxSelection) ? $0 : nil
        }
        if let retainedTarget = retainedTmuxPresentations.values.first(
            where: {
                Self.sameTmuxEndpoint($0.selection, tmuxSelection)
            }
        )?.selection {
            invalidateBorrowedTmuxSession(retainedTarget)
        }
        tmuxSessionsByHost[tmuxSelection.hostID]?.removeAll {
            $0.name == tmuxSelection.name && $0.socketName == tmuxSelection.socketName
        }
        applyInventoryOverlayIfNeeded()
        updateWorkspaceInventoryState()
        if activeTargetAfterKill != nil {
            selection.select(
                .host(tmuxSelection.hostID),
                in: snapshot,
                visibility: worktreeVisibility
            )
        }
        refreshKwtInventory()
    }

    func renameTmuxSession(
        _ request: TmuxSessionRenameRequest,
        to requestedName: String
    ) async throws {
        let tmuxSelection = request.session
        let newName = TmuxSessionName.normalized(requestedName)
        guard newName != tmuxSelection.name else { return }
        guard request.confirmedHost.id == tmuxSelection.hostID,
              let confirmedHost = CommandHostResolver.resolve(
                  request.confirmedHost
              ),
              let hostSummary = snapshot.host(id: tmuxSelection.hostID),
              let host = CommandHostResolver.resolve(hostSummary),
              host == confirmedHost
        else {
            throw TmuxSessionRenameError.hostChanged(
                session: tmuxSelection.name
            )
        }
        // The sheet's identity, not the current listing's, names the
        // session to rename. tmux checks it again when the rename runs.
        let identity = TmuxSessionIdentity(
            serverPID: request.serverPID,
            sessionID: request.sessionID,
            createdAt: request.sessionCreatedAt
        )
        guard WorkspaceSidebarModel.canRequestRename(
            tmuxSelection,
            in: snapshot
        ) else {
            throw TmuxSessionRenameError.sessionNotRunning(
                host: host.displayName,
                session: tmuxSelection.name
            )
        }
        guard Self.discoveredTmuxSessionIdentity(
            tmuxSelection,
            hostSummary: hostSummary
        ) == identity else {
            throw TmuxSessionRenameError.sessionChanged(
                host: host.displayName,
                session: tmuxSelection.name
            )
        }
        guard TmuxSessionName.isValid(newName) else {
            throw TmuxSessionRenameError.invalidName(name: newName)
        }
        guard !hostSummary.tmuxSessions.contains(where: {
            $0.name == newName && $0.socketName == nil
        }) else {
            throw TmuxSessionRenameError.nameInUse(
                host: host.displayName,
                name: newName
            )
        }
        guard !WorkspaceSidebarModel.kwtOwnsTmuxSessionName(
            newName,
            hostID: hostSummary.id,
            in: snapshot
        ) else {
            throw TmuxSessionRenameError.nameOwnedByKwt(
                host: host.displayName,
                name: newName
            )
        }
        // A terminal that is still attaching cannot move to the new name, and
        // renaming under it would leave it attached to a name that is gone.
        if let presentation = retainedTmuxPresentation(for: tmuxSelection),
           !tmuxPresentationCanMove(presentation) {
            throw TmuxSessionRenameError.sessionConnecting(
                session: tmuxSelection.name
            )
        }

        try await tmuxSessionRenamer(tmuxSelection, newName, identity, host)

        WorkspaceSidebarOrderStorage.renameTmuxSession(
            hostID: tmuxSelection.hostID,
            from: tmuxSelection.name,
            to: newName,
            in: sidebarOrderDefaults
        )
        tmuxSessionRenameCoordinator.didRename(.init(
            hostID: tmuxSelection.hostID,
            host: host,
            oldName: tmuxSelection.name,
            newName: newName,
            identity: identity
        ))
        fenceTmuxDiscoveryForCreationReconciliation(host: host)
    }

    /// Every scene, including the one that ran `rename-session`, moves its
    /// view of the session to the new name. Matching the identity keeps a
    /// scene from renaming a different session that reused the old name.
    private func applyTmuxSessionRename(
        _ rename: TmuxSessionRenameCoordinator.Rename
    ) {
        guard let hostSummary = snapshot.host(id: rename.hostID),
              CommandHostResolver.resolve(hostSummary) == rename.host
        else { return }
        let oldSelection = WorkspaceTmuxSessionSelection(
            hostID: rename.hostID,
            name: rename.oldName
        )
        let discoveredIdentity = Self.discoveredTmuxSessionIdentity(
            oldSelection,
            hostSummary: hostSummary
        )
        if discoveredIdentity == rename.identity,
           let index = tmuxSessionsByHost[rename.hostID]?.firstIndex(where: {
               $0.name == rename.oldName && $0.socketName == nil
           }) {
            tmuxSessionsByHost[rename.hostID]?[index].name = rename.newName
        }
        // A client that has not reported its session yet attached to the
        // session listed under the old name.
        if discoveredIdentity == rename.identity,
           let presentation = retainedTmuxPresentation(for: oldSelection),
           retainedTmuxSessionIdentity(presentation) == nil,
           let renamedSelection = renamedTmuxSelection(
               hostID: rename.hostID,
               name: rename.newName
           ) {
            followTmuxRename(
                presentation,
                to: renamedSelection,
                identity: rename.identity
            )
        }
        followTmuxRenames(hostID: rename.hostID)
        applyInventoryOverlayIfNeeded()
        updateWorkspaceInventoryState()
    }

    /// tmux keeps a session's ID across renames, so a client whose session
    /// now has another name moves to it instead of closing. This covers
    /// renames from any window and from tmux itself. Returns the keys of
    /// clients that still have to move and of the names they move to, so
    /// Always Live leaves both alone until the move happens.
    @discardableResult
    private func followTmuxRenames(
        hostID: UUID
    ) -> Set<TmuxPresentationKey> {
        var waiting: Set<TmuxPresentationKey> = []
        // A move can free the name another client is waiting for.
        var moved = true
        while moved {
            moved = false
            waiting = []
            var blocked: [TmuxPresentationKey: TmuxPresentationKey] = [:]
            for presentation in Array(retainedTmuxPresentations.values) {
                let selection = presentation.selection
                let key = TmuxPresentationKey(selection)
                guard selection.hostID == hostID,
                      Self.isPlainTmuxSession(selection),
                      retainedTmuxPresentations[key] === presentation,
                      let identity = retainedTmuxSessionIdentity(presentation),
                      let name = currentTmuxSessionName(
                          of: identity,
                          hostID: hostID
                      ),
                      name != selection.name,
                      let renamed = renamedTmuxSelection(
                          hostID: hostID,
                          name: name
                      )
                else { continue }
                // A reconnecting client reattaches by session ID under its
                // current name and moves once it connects. Both names stay
                // reserved until then. A detached client moves now and
                // stays detached.
                if presentation.reconnectSupervisor.isRunning,
                   nativeTmuxSessionCoordinator.hasClosedAttachment(
                       presentation.handle
                   ) {
                    waiting.insert(key)
                    waiting.insert(TmuxPresentationKey(renamed))
                    continue
                }
                if followTmuxRename(
                    presentation,
                    to: renamed,
                    identity: identity
                ) {
                    moved = true
                } else if retainedTmuxPresentations[key] === presentation {
                    waiting.insert(key)
                    waiting.insert(TmuxPresentationKey(renamed))
                    blocked[key] = TmuxPresentationKey(renamed)
                }
            }
            if !moved {
                moved = parkTmuxRenameCycle(blocked)
            }
        }
        if waiting.isEmpty {
            pendingTmuxRenameHostIDs.remove(hostID)
        } else {
            pendingTmuxRenameHostIDs.insert(hostID)
        }
        return waiting
    }

    /// Sessions that swap names in tmux each wait for the other's name.
    /// When every client in such a cycle can move, one steps aside to a
    /// name tmux never gives a session, so the others can move into the
    /// names it frees and it can then take the last one.
    private func parkTmuxRenameCycle(
        _ blocked: [TmuxPresentationKey: TmuxPresentationKey]
    ) -> Bool {
        for start in blocked.keys {
            var cycle = [start]
            var current = start
            while let next = blocked[current], next != start {
                guard !cycle.contains(next) else { break }
                cycle.append(next)
                current = next
            }
            guard blocked[current] == start else { continue }
            let presentations = cycle.compactMap { retainedTmuxPresentations[$0] }
            guard presentations.count == cycle.count,
                  presentations.allSatisfy(tmuxPresentationCanMove),
                  let parked = presentations.first
            else { continue }
            var aside = parked.selection
            // tmux replaces a colon in a session name, so no session has one.
            aside.name = "ghosthub:rename:\(parked.handle.id.uuidString)"
            return rekeyTmuxPresentation(parked, to: aside)
        }
        return false
    }

    /// Moves a client to its session's new name and returns false when it
    /// has to wait. A client already under that name keeps it while its own
    /// session is live, because that session moves on its own. A second
    /// client for the same session closes only once tmux has reported the
    /// one that stays as attached, so the session always keeps a client.
    /// A live client whose session ended is on another session now, and
    /// closes only while that session keeps another client.
    @discardableResult
    private func followTmuxRename(
        _ presentation: RetainedTmuxPresentation,
        to renamedSelection: WorkspaceTmuxSessionSelection,
        identity: TmuxSessionIdentity
    ) -> Bool {
        guard let existing = retainedTmuxPresentation(for: renamedSelection),
              existing !== presentation
        else {
            return rekeyTmuxPresentation(presentation, to: renamedSelection)
        }
        if nativeTmuxSessionCoordinator.hasClosedAttachment(existing.handle) {
            // A reconnecting client may still reach a running session, and
            // it moves on its own once it reattaches. A detached client, or
            // one whose recovery waits for sign-in or host-key review, stays
            // while its session is listed under another name, because it
            // moves there itself. The selected terminal also stays, so the
            // window keeps showing what the user chose. Otherwise only a
            // closed duplicate of this session, or one whose session ended,
            // is discarded.
            let existingSessionMoved = retainedTmuxSessionIdentity(existing)
                .flatMap {
                    currentTmuxSessionName(
                        of: $0,
                        hostID: renamedSelection.hostID
                    )
                }
                .map { $0 != renamedSelection.name } ?? false
            let existingIsSelected =
                activeBorrowedTmuxHandle?.id == existing.handle.id
                    || activeBorrowedTmuxSelection.map {
                        TmuxPresentationKey($0)
                            == TmuxPresentationKey(existing.selection)
                    } == true
            guard !existing.reconnectSupervisor.isRunning,
                  !existingSessionMoved,
                  !existingIsSelected
            else { return false }
            invalidateBorrowedTmuxSession(existing.selection)
            return rekeyTmuxPresentation(presentation, to: renamedSelection)
        }
        // A detached client has no tmux client to keep or detach, so it
        // never displaces a live one.
        guard !nativeTmuxSessionCoordinator.hasClosedAttachment(
            presentation.handle
        ) else { return false }
        let existingIdentity = retainedTmuxSessionIdentity(existing)
        if existingIdentity.map({
            $0 != identity && tmuxSessionHasEnded(
                $0,
                hostID: renamedSelection.hostID
            )
        }) == true {
            detachTmuxClient(
                existing,
                showing: presentation,
                keepsReplacementSession: false
            )
            return false
        }
        guard existingIdentity == identity else { return false }
        let keepsMovingClient = activeBorrowedTmuxHandle == presentation.handle
        let kept = keepsMovingClient ? presentation : existing
        guard isConfirmedAttached(kept, to: identity) else { return false }
        detachTmuxClient(
            keepsMovingClient ? existing : presentation,
            showing: kept,
            keepsReplacementSession: true
        )
        return false
    }

    /// A rename newer than this scene's last listing of the host wins,
    /// because that listing predates it. Otherwise the listing is current.
    private func currentTmuxSessionName(
        of identity: TmuxSessionIdentity,
        hostID: UUID
    ) -> String? {
        if let host = inventoryHosts[hostID],
           let entry = tmuxSessionRenameCoordinator.latestRename(
               of: identity,
               on: host
           ),
           entry.sequence > tmuxRenameSequenceByHost[hostID, default: 0] {
            return entry.rename.newName
        }
        return tmuxSessionsByHost[hostID]?.first {
            $0.socketName == nil && Self.tmuxSessionIdentity($0) == identity
        }?.name
    }

    private func tmuxSessionHasEnded(
        _ identity: TmuxSessionIdentity,
        hostID: UUID
    ) -> Bool {
        tmuxFreshHostIDs.contains(hostID)
            && currentTmuxSessionName(of: identity, hostID: hostID) == nil
    }

    /// A session renamed onto a kwt-owned name has no plain selection.
    private func renamedTmuxSelection(
        hostID: UUID,
        name: String
    ) -> WorkspaceTmuxSessionSelection? {
        let selection = alwaysLiveTmuxSelection(
            hostID: hostID,
            name: name,
            socketName: nil
        )
        return Self.isPlainTmuxSession(selection) ? selection : nil
    }

    private func retainedTmuxSessionIdentity(
        _ presentation: RetainedTmuxPresentation
    ) -> TmuxSessionIdentity? {
        presentation.expectedPreviewIdentity
            ?? nativeTmuxSessionCoordinator.attachedSessionIdentity(
                presentation.handle
            )
    }

    /// A connected surface can still be waiting on SSH or tmux. tmux reports
    /// a client's identity only once that client is attached.
    private func isConfirmedAttached(
        _ presentation: RetainedTmuxPresentation,
        to identity: TmuxSessionIdentity
    ) -> Bool {
        borrowedTmuxConnectionStates[presentation.handle.id] == .connected
            && tmuxPresentationCanMove(presentation)
            && nativeTmuxSessionCoordinator.attachedSessionIdentity(
                presentation.handle
            ) == identity
    }

    /// Closes a client only after tmux detaches it. With
    /// `keepsReplacementSession`, tmux detaches it only while the
    /// replacement's client is still on the same session, because the
    /// replacement may have switched sessions since tmux last reported it.
    /// Otherwise tmux detaches it only while the session it is on now
    /// keeps another client.
    private func detachTmuxClient(
        _ presentation: RetainedTmuxPresentation,
        showing replacement: RetainedTmuxPresentation,
        keepsReplacementSession: Bool
    ) {
        let handle = presentation.handle
        let replacementHandle = replacement.handle
        guard tmuxClientDetaches[handle.id] == nil else { return }
        tmuxClientDetaches[handle.id] = Task { [weak self] in
            guard let coordinator = self?.nativeTmuxSessionCoordinator else {
                return
            }
            let detached = if keepsReplacementSession {
                await coordinator.detachDuplicateClient(
                    handle,
                    keeping: replacementHandle
                )
            } else {
                await coordinator.detachClientSharingSession(handle)
            }
            guard let self else { return }
            tmuxClientDetaches.removeValue(forKey: handle.id)
            guard detached, !Task.isCancelled, !isShutDown else { return }
            var wasActive = false
            if let key = retainedTmuxPresentationKeysByHandle[handle.id],
               retainedTmuxPresentations[key] === presentation {
                // The detached client may have been selected meanwhile,
                // possibly still activating. Show the replacement in its
                // place.
                wasActive = activeBorrowedTmuxHandle?.id == handle.id
                    || activeBorrowedTmuxSelection.map {
                        TmuxPresentationKey($0) == key
                    } == true
                invalidateBorrowedTmuxSession(presentation.selection)
            }
            followTmuxRenames(hostID: handle.hostID)
            if wasActive,
               let key = retainedTmuxPresentationKeysByHandle[
                   replacementHandle.id
               ],
               let replacement = retainedTmuxPresentations[key] {
                openBorrowedTmuxSession(replacement.selection)
            }
        }
    }

    private static func isPlainTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        selection.worktreeID == nil
            && selection.directoryWorkspaceID == nil
            && selection.socketName == nil
            && TmuxPresentationKey(selection).tmuxAttachMode == nil
    }

    /// Work still in flight for a presentation targets its current name.
    private func tmuxPresentationCanMove(
        _ presentation: RetainedTmuxPresentation
    ) -> Bool {
        let handle = presentation.handle
        return !presentation.reconnectSupervisor.isRunning
            && presentation.establishmentConfirmationTask == nil
            && !presentation.previewPromotionIsPending
            && presentation.sizingTransitionTask == nil
            && presentation.pendingSizingActivationNavigationRevision == nil
            && !presentation.hiddenSizingReconnectPending
            && !presentation.hiddenSizingProvisioningPending
            && pendingCreatedTmuxSessions[handle.id] == nil
            && !pendingAlwaysLiveTmuxSurfaceHandleIDs.contains(handle.id)
            && nativeTmuxSessionCoordinator.isSettled(handle)
    }

    @discardableResult
    private func rekeyTmuxPresentation(
        _ presentation: RetainedTmuxPresentation,
        to renamedSelection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        let oldKey = TmuxPresentationKey(presentation.selection)
        let newKey = TmuxPresentationKey(renamedSelection)
        let handle = presentation.handle
        guard retainedTmuxPresentations[oldKey] === presentation,
              retainedTmuxPresentations[newKey] == nil,
              tmuxPresentationCanMove(presentation),
              let renamedHandle = nativeTmuxSessionCoordinator.rename(
                  handle,
                  to: renamedSelection.name
              )
        else { return false }
        let wasActive = activeBorrowedTmuxHandle == handle
        objectWillChange.send()
        tmuxSessionPreviewCoordinator.remove(
            oldKey.previewKey,
            reason: .replacement
        )
        retainedTmuxPresentations.removeValue(forKey: oldKey)
        presentation.selection = renamedSelection
        presentation.handle = renamedHandle
        presentation.reconnectContext?.selection = renamedSelection
        retainedTmuxPresentations[newKey] = presentation
        retainedTmuxPresentationKeysByHandle[handle.id] = newKey
        if alwaysLiveManagedTmuxPresentationKeys.remove(oldKey) != nil {
            alwaysLiveManagedTmuxPresentationKeys.insert(newKey)
        }
        if let identity = alwaysLiveIneligibleTmuxPresentationIdentities
            .removeValue(forKey: oldKey) {
            alwaysLiveIneligibleTmuxPresentationIdentities[newKey] = identity
        }
        if wasActive {
            activeBorrowedTmuxSelection = renamedSelection
            activeBorrowedTmuxHandle = renamedHandle
        }
        registerTmuxPreview(
            presentation,
            identityIsResolved: presentation.verifiedPreviewIdentity != nil
        )
        readTmuxPreviewIdentityIfNeeded(presentation)
        refreshConnectedBorrowedTmuxSessionIDs()
        if borrowedTmuxConnectionStates[handle.id] == .connected {
            warmConnectedTmuxSession(handle: renamedHandle)
        }
        return true
    }

    func applyTheme(
        to selection: WorkspaceTmuxSessionSelection
    ) async throws {
        guard let activeSelection = activeBorrowedTmuxSelection,
              Self.sameTmuxSession(activeSelection, selection),
              isConnectedActiveTmuxSession(activeSelection),
              let hostSummary = snapshot.host(id: activeSelection.hostID),
              let host = CommandHostResolver.resolve(hostSummary),
              Self.supportsTmuxSessionStyling(host),
              let activeHandle = activeBorrowedTmuxHandle,
              let style = tmuxPresentationStyleProvider(
                  nativeTmuxSessionCoordinator.surfaceIdentity(
                      handle: activeHandle
                  )
              )
        else {
            throw TmuxSessionThemeError.unavailable(
                session: selection.name
            )
        }
        // A deferred ladder in flight would race this manual choice and could
        // land last with older colors. Supersede it and wait it out first.
        // Claim the deferred marker before suspending so no trigger during
        // this apply can start a concurrent ladder; the user has taken manual
        // control, and on failure the manual action is its own recovery path.
        nativeTmuxSessionCoordinator.markDeferredPresentationStyleApplied(
            activeHandle
        )
        cancelTmuxPresentationTasks(handleID: activeHandle.id)
        // Manual applies join the same drain chain as deferred ladders: any
        // concurrent manual or deferred successor awaits this operation, so a
        // slower older command can never land after newer colors.
        let handleID = activeHandle.id
        let predecessor = drainingDeferredTmuxPresentationTasks[handleID]
        let discoveredIdentity = Self.discoveredTmuxSessionIdentity(
            activeSelection,
            hostSummary: hostSummary
        )
        let identityReader = tmuxSessionIdentityReader
        let styler = tmuxSessionStyler
        let styling = Task { [weak self] () -> Error? in
            await self?.settleSupersededTmuxPresentationTask(
                predecessor,
                handleID: handleID
            )
            do {
                let expectedIdentity = if let discoveredIdentity {
                    discoveredIdentity
                } else {
                    try await identityReader(activeSelection, host)
                }
                try await styler(style, activeSelection, expectedIdentity, host)
                return nil
            } catch {
                return error
            }
        }
        let chained = Task { _ = await styling.value }
        drainingDeferredTmuxPresentationTasks[handleID] = chained
        let stylingError = await styling.value
        if drainingDeferredTmuxPresentationTasks[handleID] == chained {
            drainingDeferredTmuxPresentationTasks.removeValue(
                forKey: handleID
            )
        }
        if let stylingError {
            throw stylingError
        }
    }

    private static func discoveredTmuxSessionIdentity(
        _ selection: WorkspaceTmuxSessionSelection,
        hostSummary: HostSummary
    ) -> TmuxSessionIdentity? {
        guard selection.tmuxAttachMode != .protected,
              let summary = hostSummary.tmuxSessions.first(where: {
                  $0.name == selection.name && $0.socketName == selection.socketName
              })
        else { return nil }
        return tmuxSessionIdentity(summary)
    }

    private static func tmuxSessionIdentity(
        _ summary: TmuxSessionSummary
    ) -> TmuxSessionIdentity? {
        guard summary.hasStableIdentity,
              let serverPID = summary.serverPID,
              let sessionID = summary.sessionID,
              let createdAt = summary.createdAt
        else { return nil }
        return TmuxSessionIdentity(
            serverPID: serverPID,
            sessionID: sessionID,
            createdAt: createdAt
        )
    }

    private static func supportsTmuxSessionStyling(
        _ host: CommandHost
    ) -> Bool {
        if case let .ssh(info) = host, info.platform == .windows {
            return false
        }
        return true
    }

    private func isConnectedActiveTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        guard let activeSelection = activeBorrowedTmuxSelection,
              Self.sameTmuxEndpoint(activeSelection, selection),
              let activeHandle = activeBorrowedTmuxHandle
        else {
            return false
        }
        return borrowedTmuxConnectionStates[activeHandle.id] == .connected
    }

    private func nativeTmuxStateChanged(
        handle: BorrowedTmuxSessionHandle,
        state: ConnectionState
    ) {
        let previousState = borrowedTmuxConnectionStates[handle.id]
        if state == .connected,
           pendingTmuxRenameHostIDs.contains(handle.hostID) {
            Task { [weak self] in
                self?.followTmuxRenames(hostID: handle.hostID)
            }
        }
        if state == .connected,
           let presentation = retainedTmuxPresentation(for: handle),
           let context = presentation.reconnectContext,
           context.handleID == handle.id,
           Self.requiresKwtEndpointConfirmation(context) {
            // `kwt open` resolves its endpoint at execution time. Keep the
            // surface provisional until the endpoint captured by the row is
            // present, so an inventory race cannot publish a client attached
            // to a different session or socket.
            borrowedTmuxConnectionStates[handle.id] = .connecting
            presentation.reconnectContext?.routeIdentity =
                nativeTmuxSessionCoordinator.attachmentRouteIdentity(handle)
            presentation.reconnectContext?.surfaceExitCode = nil
            presentation.reconnectContext?.surfaceLaunchFailed = false
            startEstablishmentConfirmationIfNeeded(
                presentation: presentation
            )
            return
        }
        switch state {
        case .disconnected:
            releaseProtectedTmuxAttachmentScope(handleID: handle.id)
        case .connecting, .connected, .reconnecting:
            break
        }
        borrowedTmuxConnectionStates[handle.id] = state
        guard let presentation = retainedTmuxPresentation(for: handle) else {
            return
        }
        let key = TmuxPresentationKey(presentation.selection)
        if case .disconnected = state,
           presentation.sizingIntent == .interactive,
           presentation.pendingSizingActivationNavigationRevision != nil {
            presentation.sizingTransitionTask?.cancel()
        }
        if case .disconnected = state,
           alwaysLiveManagedTmuxPresentationKeys.contains(key),
           !nativeTmuxSessionCoordinator.closedAttachmentHadLaunched(handle),
           nativeTmuxSessionCoordinator.attachmentClosure(handle)
           != .surfaceUnavailable,
           nativeTmuxSessionCoordinator.attachmentClosure(handle)
           != .retryableTransportFailure {
            // Identity exclusion is for permanent launch and setup failures.
            // A retryable surface failure (for example the display vanished
            // during creation) keeps the policy-owned presentation so
            // reconciliation can relaunch it once a display returns.
            excludeAlwaysLiveTmuxPresentation(presentation, key: key)
            return
        }
        if case .disconnected = state {
            if presentation.sizingIntent == .hidden,
               presentation.sizingTransitionTask != nil,
               presentation.reconnectContext?.handleID == handle.id,
               case .some(.processExited) = nativeTmuxSessionCoordinator
               .attachmentClosure(handle) {
                presentation.hiddenSizingReconnectPending = true
            }
            beginTmuxPreviewReconnect(presentation)
        } else if case .reconnecting = state {
            if previousState == .connected {
                beginTmuxPreviewReconnect(presentation)
            }
        }
        if state == .connected {
            confirmedEndedTmuxSessionHandles.remove(handle.id)
            presentation.recoveryState = nil
            presentation.recoveryRequest = nil
            if presentation.reconnectContext?.handleID == handle.id {
                presentation.reconnectContext?.routeIdentity =
                    nativeTmuxSessionCoordinator
                        .attachmentRouteIdentity(handle)
                presentation.reconnectContext?.surfaceExitCode = nil
                // Belt and braces: relaunch already rebuilds the context, but
                // clearing here keeps "only the attempt that failed may skip
                // the exit-code check" true regardless of that path.
                presentation.reconnectContext?.surfaceLaunchFailed = false
                startEstablishmentConfirmationIfNeeded(
                    presentation: presentation
                )
            }
            warmConnectedTmuxSession(handle: handle)
            publishActiveState(for: presentation)
            applyDeferredTmuxPresentationIfReady(presentation)
            registerTmuxPreview(
                presentation,
                identityIsResolved:
                presentation.verifiedPreviewIdentity != nil
            )
        } else {
            tmuxActivityEnrollmentTasks.removeValue(
                forKey: handle.id
            )?.cancel()
        }
        if case .disconnected = state,
           nativeTmuxSessionCoordinator.attachmentClosure(handle)
           == .retryableTransportFailure,
           var context = presentation.reconnectContext,
           context.handleID == handle.id {
            // SSH failed before the tmux client could start, so retrying the
            // original attachment cannot replay remote client side effects.
            context.surfaceLaunchFailed = true
            presentation.reconnectContext = context
            startTmuxReconnect(presentation, context: context)
            return
        }
        if case .disconnected = state,
           presentation.recoveryState != nil,
           nativeTmuxSessionCoordinator.attachmentClosure(handle)
           == .surfaceUnavailable,
           var context = presentation.reconnectContext,
           context.handleID == handle.id {
            // The surface could not be created, which is transient. Re-arm
            // recovery behind its configured delay instead of immediately
            // relaunching another surface.
            context.surfaceLaunchFailed = true
            presentation.reconnectContext = context
            startTmuxReconnect(
                presentation,
                context: context,
                waitBeforeFirstAttempt: true
            )
            return
        }
        if case .disconnected = state,
           presentation.recoveryState != nil,
           nativeTmuxSessionCoordinator.attachmentClosure(handle)
           == .launchFailed {
            cancelTmuxReconnect(presentation)
            return
        }
        if case .disconnected = state,
           nativeTmuxSessionCoordinator.closedAttachmentHadLaunched(handle) {
            cancelTmuxPresentationTasks(handleID: handle.id)
            if var context = presentation.reconnectContext,
               context.handleID == handle.id,
               case let .processExited(code) =
               nativeTmuxSessionCoordinator.attachmentClosure(handle) {
                presentation.establishmentConfirmationTask?.cancel()
                presentation.establishmentConfirmationTask = nil
                if context.host.isRemote,
                   code == 127,
                   context.usesKwtWorkspaceCommand {
                    markRemoteKwtUnavailable(
                        hostID: context.selection.hostID
                    )
                }
                context.surfaceExitCode = code
                presentation.reconnectContext = context
                startTmuxReconnect(presentation, context: context)
                return
            }
            scheduleTmuxSessionDiscovery()
        }
        guard var pending = pendingCreatedTmuxSessions[handle.id] else {
            return
        }
        switch state {
        case .connected:
            reconcileCreatedTmuxSession(handleID: handle.id)
        case .disconnected:
            guard nativeTmuxSessionCoordinator
                .closedAttachmentHadLaunched(handle) else {
                if pending.initialCommand != nil {
                    pending.commandReplayAuthorized = true
                    pendingCreatedTmuxSessions[handle.id] = pending
                } else {
                    discardPendingTmuxSession(handleID: handle.id)
                }
                return
            }
            pending.commandReplayAuthorized = false
            pendingCreatedTmuxSessions[handle.id] = pending
            endedCreatedTmuxSessionHandles.insert(handle.id)
            reconcileCreatedTmuxSession(
                handleID: handle.id,
                immediately: true
            )
        case .connecting, .reconnecting:
            break
        }
    }

    private func nativeHerdrStateChanged(
        handle: BorrowedHerdrSessionHandle,
        state: ConnectionState
    ) {
        guard !isShutDown else { return }
        borrowedHerdrConnectionStates[handle.id] = state
        if var pending = pendingHerdrLaunchOperations[handle.id] {
            switch state {
            case .connected:
                guard let authority = nativeHerdrSessionCoordinator
                    .attachmentAuthority(handle),
                    authority.launchMode == .launchOrAttach
                else {
                    finishPendingHerdrLaunch(
                        handleID: handle.id,
                        operation: pending.operation,
                        outcome: .failed
                    )
                    scheduleHerdrSessionDiscovery()
                    return
                }
                pending.authority = authority
                pendingHerdrLaunchOperations[handle.id] = pending
                confirmHerdrLaunch(
                    handle: handle,
                    operation: pending.operation,
                    authority: authority
                )
            case .disconnected:
                herdrLaunchConfirmationTasks.removeValue(
                    forKey: handle.id
                )?.cancel()
                pendingHerdrLaunchOperations.removeValue(forKey: handle.id)
                herdrLifecycleCoordinator.finish(
                    pending.operation,
                    outcome: .failed
                )
                if activeBorrowedHerdrHandle == handle {
                    failedHerdrLaunchIntent = FailedHerdrLaunchIntent(
                        selection: WorkspaceHerdrSessionSelection(
                            hostID: pending.operation.key.hostID,
                            name: pending.operation.key.sessionName
                        ),
                        kind: pending.operation.kind
                    )
                }
            case .connecting, .reconnecting:
                break
            }
        }
        guard activeBorrowedHerdrHandle == handle else { return }
        if state == .connected {
            activeBorrowedHerdrRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
            activeHerdrReconnectContext?.surfaceExitCode = nil
            activeHerdrReconnectContext?.surfaceLaunchFailed = false
            return
        }
        guard case .disconnected = state else { return }
        if suppressedHerdrStops.values.contains(where: {
            $0.selection.hostID == handle.hostID
                && $0.selection.name == handle.name
        }) {
            return
        }
        if nativeHerdrSessionCoordinator.attachmentClosure(handle)
            == .retryableTransportFailure,
            var context = activeHerdrReconnectContext,
            context.handleID == handle.id {
            context.surfaceLaunchFailed = true
            activeHerdrReconnectContext = context
            startHerdrReconnect(context)
            return
        }
        // Checked before `hasLaunched`: a surface that failed to be created
        // never launched, so the guard below would drop this transient failure
        // and the session would latch. See the tmux path.
        if nativeHerdrSessionCoordinator.attachmentClosure(handle)
            == .surfaceUnavailable,
            var context = activeHerdrReconnectContext,
            context.handleID == handle.id {
            context.surfaceLaunchFailed = true
            activeHerdrReconnectContext = context
            startHerdrReconnect(context)
            return
        }
        if activeBorrowedHerdrRecoveryState != nil,
           nativeHerdrSessionCoordinator.attachmentClosure(handle)
           == .launchFailed {
            cancelHerdrReconnect()
            return
        }
        guard nativeHerdrSessionCoordinator.hasLaunched(handle) else { return }
        switch nativeHerdrSessionCoordinator.attachmentClosure(handle) {
        case .detached:
            cancelHerdrReconnect()
            refreshHerdrInventory(hostID: handle.hostID)
        case let .processExited(code):
            guard var context = activeHerdrReconnectContext,
                  context.handleID == handle.id,
                  context.host.isRemote,
                  code == 255
            else {
                cancelHerdrReconnect()
                refreshHerdrInventory(hostID: handle.hostID)
                return
            }
            context.surfaceExitCode = code
            activeHerdrReconnectContext = context
            startHerdrReconnect(context)
        case .retryableTransportFailure, .surfaceUnavailable:
            // Recoverable failures are re-armed above, before `hasLaunched`.
            // Reaching here means no matching reconnect context survives.
            cancelHerdrReconnect()
        case .launchFailed, nil:
            cancelHerdrReconnect()
        }
    }

    private func nativeZellijStateChanged(
        handle: BorrowedZellijSessionHandle,
        state: ConnectionState
    ) {
        guard !isShutDown else { return }
        borrowedZellijConnectionStates[handle.id] = state
        guard activeBorrowedZellijHandle == handle else { return }
        switch state {
        case .connected:
            zellijReconnectSupervisor.cancel()
            activeBorrowedZellijRecoveryState = nil
            if failedZellijCreationIntent
                == activeBorrowedZellijSelection {
                failedZellijCreationIntent = nil
            }
            if var context = activeZellijReconnectContext,
               context.handleID == handle.id {
                context.surfaceExitCode = nil
                context.surfaceLaunchFailed = false
                activeZellijReconnectContext = context
            }
            sessionConnectionRecoveryRequest = nil
            scheduleZellijSessionDiscovery()
        case .disconnected:
            if nativeZellijSessionCoordinator.attachmentClosure(handle)
                == .retryableTransportFailure,
                var context = activeZellijReconnectContext,
                context.handleID == handle.id {
                context.surfaceLaunchFailed = true
                activeZellijReconnectContext = context
                startZellijReconnect(context)
                return
            }
            // Checked before `hasLaunched`: a surface that failed to be created
            // never launched, so the guard below would drop this transient
            // failure and the session would latch. See the tmux path.
            if nativeZellijSessionCoordinator.attachmentClosure(handle)
                == .surfaceUnavailable,
                var context = activeZellijReconnectContext,
                context.handleID == handle.id {
                context.surfaceLaunchFailed = true
                activeZellijReconnectContext = context
                startZellijReconnect(context)
                return
            }
            guard nativeZellijSessionCoordinator.hasLaunched(handle) else {
                if let selection = pendingCreatedZellijSessions
                    .removeValue(forKey: handle.id) {
                    failedZellijCreationIntent = selection
                    zellijSessionsByHost[selection.hostID] = snapshot
                        .host(id: selection.hostID)?
                        .zellijSessions.filter {
                            $0.name != selection.name
                        } ?? []
                    applyRuntimeInventoryOverlayIfNeeded(
                        hostID: selection.hostID
                    )
                }
                zellijReconnectSupervisor.cancel()
                activeBorrowedZellijRecoveryState = nil
                return
            }
            switch nativeZellijSessionCoordinator.attachmentClosure(handle) {
            case .detached:
                pendingCreatedZellijSessions.removeValue(forKey: handle.id)
                zellijReconnectSupervisor.cancel()
                activeBorrowedZellijRecoveryState = nil
                scheduleZellijSessionDiscovery()
            case let .processExited(code):
                guard var context = activeZellijReconnectContext,
                      context.handleID == handle.id,
                      context.host.isRemote,
                      code == 255
                else {
                    if let selection = pendingCreatedZellijSessions
                        .removeValue(forKey: handle.id) {
                        failedZellijCreationIntent = selection
                    }
                    zellijReconnectSupervisor.cancel()
                    activeBorrowedZellijRecoveryState = nil
                    scheduleZellijSessionDiscovery()
                    return
                }
                context.surfaceExitCode = code
                activeZellijReconnectContext = context
                startZellijReconnect(context)
            case .retryableTransportFailure, .surfaceUnavailable:
                // Recoverable failures are re-armed above, before
                // `hasLaunched`. Reaching here means no matching reconnect
                // context survives.
                fallthrough
            case .launchFailed, nil:
                if let selection = pendingCreatedZellijSessions
                    .removeValue(forKey: handle.id) {
                    failedZellijCreationIntent = selection
                }
                zellijReconnectSupervisor.cancel()
                activeBorrowedZellijRecoveryState = nil
                scheduleZellijSessionDiscovery()
            }
        case .connecting, .reconnecting:
            break
        }
    }

    private func startZellijReconnect(
        _ context: ActiveZellijReconnectContext
    ) {
        guard !isShutDown,
              activeZellijReconnectContext == context,
              activeBorrowedZellijHandle?.id == context.handleID,
              !zellijSessionKillCoordinator.isPending(.init(
                  hostID: context.selection.hostID,
                  sessionName: context.selection.name
              ))
        else { return }
        let message = "Waiting for \(hostName(for: context.selection.hostID)). "
            + "Ghosthub will reconnect automatically."
        activeBorrowedZellijRecoveryState = .reconnecting(message: message)
        borrowedZellijConnectionStates[context.handleID] = .reconnecting(
            reason: message
        )
        sessionConnectionRecoveryRequest = nil
        zellijReconnectSupervisor.isWaitingForAuthentication = { [weak self] in
            self?.isWaitingForSSHBrowserAuthentication(on: context.host) == true
        }
        zellijReconnectSupervisor.start { [weak self] in
            guard let self else { return .stop }
            return await attemptZellijReconnect(context)
        }
    }

    private func attemptZellijReconnect(
        _ context: ActiveZellijReconnectContext
    ) async -> SessionReconnectDecision {
        guard activeZellijReconnectContext == context,
              activeBorrowedZellijHandle?.id == context.handleID
        else { return .stop }
        guard canAttachToDisplay else { return .retry }
        let connection = await zellijConnectionSnapshot(on: context.host)
        if let routeIdentity = connection.routeIdentity,
           routeIdentity != context.routeIdentity {
            stopZellijReconnect(
                "The SSH connection changed while Ghosthub was checking the Zellij session. Reopen it to use the current connection."
            )
            return .stop
        }
        let result = await zellijSessionValidationDiscovery(
            context.host,
            connection.arguments
        )
        let after = await zellijConnectionSnapshot(on: context.host)
        guard !Task.isCancelled else { return .retry }
        guard activeZellijReconnectContext == context,
              activeBorrowedZellijHandle?.id == context.handleID,
              snapshot.host(id: context.selection.hostID)
              .flatMap(CommandHostResolver.resolve) == context.host
        else { return .stop }
        if connection.routeIdentity != nil {
            guard let routeIdentity = after.routeIdentity else {
                return .retry
            }
            guard routeIdentity == context.routeIdentity else {
                stopZellijReconnect(
                    "The SSH connection changed while Ghosthub was checking the Zellij session. Reopen it to use the current connection."
                )
                return .stop
            }
        }
        let executablePath: String?
        if case .available = result {
            guard !Task.isCancelled else { return .retry }
            let resolver = zellijExecutableResolver
            let resolution = await BlockingTask.run(priority: .userInitiated) {
                resolver(context.host, connection.arguments)
            }
            guard !Task.isCancelled else { return .retry }
            guard activeZellijReconnectContext == context,
                  activeBorrowedZellijHandle?.id == context.handleID,
                  snapshot.host(id: context.selection.hostID)
                  .flatMap(CommandHostResolver.resolve) == context.host
            else { return .stop }
            let finalConnection = await zellijConnectionSnapshot(
                on: context.host
            )
            guard !Task.isCancelled else { return .retry }
            guard activeZellijReconnectContext == context,
                  activeBorrowedZellijHandle?.id == context.handleID,
                  snapshot.host(id: context.selection.hostID)
                  .flatMap(CommandHostResolver.resolve) == context.host
            else { return .stop }
            if connection.routeIdentity != nil {
                guard let routeIdentity = finalConnection.routeIdentity else {
                    return .retry
                }
                guard routeIdentity == context.routeIdentity else {
                    stopZellijReconnect(
                        "The SSH connection changed while Ghosthub was checking the Zellij session. Reopen it to use the current connection."
                    )
                    return .stop
                }
            }
            switch resolution {
            case let .success(path):
                executablePath = path
            case let .failure(error):
                if SSHConnectionFailure.indicatesUnusableConnection(error) {
                    await connection.invalidate()
                }
                return zellijReconnectDecision(
                    for: context,
                    result: .failure(error),
                    connection: connection,
                    executablePath: nil
                )
            }
        } else {
            executablePath = nil
        }
        if case let .failure(error) = result,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        return zellijReconnectDecision(
            for: context,
            result: result,
            connection: connection,
            executablePath: executablePath
        )
    }

    private func zellijReconnectDecision(
        for context: ActiveZellijReconnectContext,
        result: ZellijDiscoveryResult,
        connection: SSHConnectionArgumentsSnapshot,
        executablePath: String?
    ) -> SessionReconnectDecision {
        guard !Task.isCancelled else { return .retry }
        guard activeZellijReconnectContext == context,
              activeBorrowedZellijHandle?.id == context.handleID,
              !zellijSessionKillCoordinator.isPending(.init(
                  hostID: context.selection.hostID,
                  sessionName: context.selection.name
              ))
        else { return .stop }
        switch result {
        case let .available(names):
            guard names.contains(context.selection.name) else {
                if let selection = pendingCreatedZellijSessions.removeValue(
                    forKey: context.handleID
                ) {
                    failedZellijCreationIntent = selection
                }
                stopZellijReconnect(
                    "The Zellij session is no longer running."
                )
                scheduleZellijSessionDiscovery()
                return .stop
            }
            guard context.surfaceExitCode == 255
                || context.surfaceLaunchFailed
            else {
                stopZellijReconnect(
                    "The remote Zellij client exited before it could attach."
                )
                return .stop
            }
            guard presentZellijSession(
                context.selection,
                validation: ZellijSessionValidation(
                    result: result,
                    host: context.host,
                    connection: connection,
                    executablePath: executablePath
                )
            ) != nil else {
                stopZellijReconnect(
                    "The remote host is no longer available."
                )
                return .stop
            }
            return .stop
        case .unavailable:
            stopZellijReconnect(
                "Zellij is no longer available on this host."
            )
            scheduleZellijSessionDiscovery()
            return .stop
        case let .failure(.commandFailed(status, stderr))
            where status == 255
            || status == AccountCommandRunner.timedOutStatus:
            let classification = SSHConnectionFailure.classify(
                status: status,
                output: stderr
            )
            switch classification.kind {
            case .transport:
                let message = classification.diagnostic.summary + " "
                    + "Ghosthub will reconnect automatically."
                activeBorrowedZellijRecoveryState = .reconnecting(
                    message: message
                )
                borrowedZellijConnectionStates[context.handleID] =
                    .reconnecting(reason: message)
                return .retry
            case .authenticationRequired, .hostKeyReviewRequired:
                let message = classification.diagnostic.summary + " "
                    + classification.diagnostic.recoverySuggestion
                stopZellijReconnect(
                    message,
                    recoveryState: .needsAttention(
                        message: message,
                        canReviewConnection: true
                    )
                )
                if sessionConnectionRecoveryRequest == nil {
                    sessionConnectionRecoveryRequest =
                        SessionConnectionRecoveryRequest(
                            hostID: context.selection.hostID,
                            message: message
                        )
                }
                return .stop
            case .hostKeyChanged, .configurationChanged:
                let message = classification.diagnostic.summary + " "
                    + classification.diagnostic.recoverySuggestion
                stopZellijReconnect(
                    message,
                    recoveryState: .needsAttention(
                        message: message,
                        canReviewConnection: false
                    )
                )
                return .stop
            }
        case let .failure(error):
            stopZellijReconnect(error.localizedDescription)
            return .stop
        }
    }

    private func stopZellijReconnect(
        _ reason: String,
        recoveryState: NativeSessionRecoveryState? = nil
    ) {
        sessionConnectionRecoveryRequest = nil
        activeBorrowedZellijRecoveryState = recoveryState
        guard let handle = activeBorrowedZellijHandle else { return }
        if let selection = pendingCreatedZellijSessions.removeValue(
            forKey: handle.id
        ) {
            failedZellijCreationIntent = selection
            zellijSessionsByHost[selection.hostID] = snapshot
                .host(id: selection.hostID)?
                .zellijSessions.filter { $0.name != selection.name } ?? []
            applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
            reconcileZellijCreationDiscoveryRetry()
        }
        borrowedZellijConnectionStates[handle.id] = .disconnected(
            reason: reason
        )
    }

    private func cancelZellijReconnect() {
        zellijReconnectSupervisor.cancel()
        activeZellijReconnectContext = nil
        activeBorrowedZellijRecoveryState = nil
        sessionConnectionRecoveryRequest = nil
    }

    func reconnectActiveZellijSessionNow() {
        guard let recoveryState = activeBorrowedZellijRecoveryState,
              recoveryState.allowsReconnectNow
        else { return }
        if recoveryState.isReconnecting {
            zellijReconnectSupervisor.reconnectNow()
            return
        }
        guard let context = activeZellijReconnectContext,
              activeBorrowedZellijHandle?.id == context.handleID
        else { return }
        startZellijReconnect(context)
    }

    private func confirmHerdrLaunch(
        handle: BorrowedHerdrSessionHandle,
        operation: HerdrSessionLifecycleCoordinator.Operation,
        authority: HerdrAttachmentAuthority
    ) {
        guard !isShutDown else { return }
        guard herdrLaunchConfirmationTasks[handle.id] == nil else { return }
        guard let activityGeneration = try? captureSceneActivity() else {
            finishPendingHerdrLaunch(
                handleID: handle.id,
                operation: operation,
                outcome: .failed
            )
            return
        }
        let delays = [.zero] + createdSessionDiscoveryDelays
        herdrLaunchConfirmationTasks[handle.id] = Task { [weak self] in
            for (index, delay) in delays.enumerated() {
                do {
                    try await Task.sleep(for: delay)
                } catch {
                    return
                }
                guard let self,
                      let pending = pendingHerdrLaunchOperations[handle.id],
                      pending.operation == operation,
                      pending.authority?.sshConnectionSnapshot.cacheKey
                      == authority.sshConnectionSnapshot.cacheKey,
                      (try? requireActiveScene(activityGeneration)) != nil,
                      snapshot.host(id: operation.key.hostID)
                      .flatMap(CommandHostResolver.resolve) == authority.host
                else { return }
                let outcome = await herdrSessionExactProbe(
                    operation.key.sessionName,
                    authority.host,
                    authority.sshConnectionSnapshot.arguments
                )
                guard let pending = pendingHerdrLaunchOperations[handle.id],
                      pending.operation == operation,
                      pending.authority?.sshConnectionSnapshot.cacheKey
                      == authority.sshConnectionSnapshot.cacheKey,
                      (try? requireActiveScene(activityGeneration)) != nil,
                      snapshot.host(id: operation.key.hostID)
                      .flatMap(CommandHostResolver.resolve) == authority.host
                else { return }
                if outcome == .present {
                    finishPendingHerdrLaunch(
                        handleID: handle.id,
                        operation: operation,
                        outcome: .succeeded
                    )
                    return
                }
                if index == delays.indices.last {
                    finishPendingHerdrLaunch(
                        handleID: handle.id,
                        operation: operation,
                        outcome: .failed
                    )
                    return
                }
            }
        }
    }

    private func finishPendingHerdrLaunch(
        handleID: UUID,
        operation: HerdrSessionLifecycleCoordinator.Operation,
        outcome: HerdrSessionLifecycleCoordinator.Outcome
    ) {
        guard pendingHerdrLaunchOperations[handleID]?.operation == operation
        else {
            return
        }
        pendingHerdrLaunchOperations.removeValue(forKey: handleID)
        herdrLaunchConfirmationTasks.removeValue(forKey: handleID)
        herdrLifecycleCoordinator.finish(operation, outcome: outcome)
        if outcome == .succeeded,
           let handle = activeBorrowedHerdrHandle,
           handle.id == handleID {
            nativeHerdrSessionCoordinator.refreshPaneSplitCapability(handle)
        }
    }

    private func startHerdrReconnect(
        _ context: ActiveHerdrReconnectContext
    ) {
        guard !isShutDown,
              activeHerdrReconnectContext == context,
              activeBorrowedHerdrHandle?.id == context.handleID
        else { return }
        activeBorrowedHerdrRecoveryState = .reconnecting(
            message: "Waiting for \(hostName(for: context.selection.hostID)). "
                + "Ghosthub will reconnect automatically."
        )
        sessionConnectionRecoveryRequest = nil
        herdrReconnectSupervisor.isWaitingForAuthentication = { [weak self] in
            self?.isWaitingForSSHBrowserAuthentication(on: context.host) == true
        }
        herdrReconnectSupervisor.start { [weak self] in
            guard let self else { return .stop }
            return await attemptHerdrReconnect(context)
        }
    }

    private func attemptHerdrReconnect(
        _ context: ActiveHerdrReconnectContext
    ) async -> SessionReconnectDecision {
        guard activeHerdrReconnectContext == context,
              activeBorrowedHerdrHandle?.id == context.handleID
        else { return .stop }
        guard canAttachToDisplay else { return .retry }
        let connection = await herdrConnectionSnapshot(on: context.host)
        guard !Task.isCancelled else { return .retry }
        guard activeHerdrReconnectContext == context,
              activeBorrowedHerdrHandle?.id == context.handleID
        else { return .stop }
        if let routeIdentity = connection.routeIdentity,
           routeIdentity != context.routeIdentity {
            stopHerdrReconnectWithUnableToAttach(
                "The SSH connection changed while Ghosthub was checking the Herdr session. Reopen it to use the current connection."
            )
            return .stop
        }
        let outcome = await herdrSessionExactProbe(
            context.selection.name,
            context.host,
            connection.arguments
        )
        let currentConnection = await herdrConnectionSnapshot(on: context.host)
        guard !Task.isCancelled else { return .retry }
        guard activeHerdrReconnectContext == context,
              activeBorrowedHerdrHandle?.id == context.handleID,
              snapshot.host(id: context.selection.hostID)
              .flatMap(CommandHostResolver.resolve) == context.host
        else { return .stop }
        if connection.routeIdentity != nil {
            guard let routeIdentity = currentConnection.routeIdentity else {
                return .retry
            }
            guard routeIdentity == context.routeIdentity else {
                stopHerdrReconnectWithUnableToAttach(
                    "The SSH connection changed while Ghosthub was checking the Herdr session. Reopen it to use the current connection."
                )
                return .stop
            }
        }
        if case let .failure(error) = outcome,
           SSHConnectionFailure.indicatesUnusableConnection(error) {
            await connection.invalidate()
        }
        return herdrReconnectDecision(
            for: context,
            outcome: outcome,
            validation: HerdrSessionValidation(
                session: nil,
                host: context.host,
                connection: connection
            )
        )
    }

    private func herdrReconnectDecision(
        for context: ActiveHerdrReconnectContext,
        outcome: HerdrSessionProbeOutcome,
        validation: HerdrSessionValidation? = nil
    ) -> SessionReconnectDecision {
        guard !Task.isCancelled else { return .retry }
        guard activeHerdrReconnectContext == context,
              activeBorrowedHerdrHandle?.id == context.handleID
        else { return .stop }
        switch outcome {
        case .present:
            // SSH reserves 255 for transport failure, but a client could also choose it.
            // The accepted ambiguity self-corrects because every retry first probes the
            // exact running Herdr session and stops when that session is absent.
            guard context.surfaceExitCode == 255
                || context.surfaceLaunchFailed
            else {
                stopHerdrReconnectWithUnableToAttach(
                    "The remote Herdr client exited before it could attach."
                )
                return .stop
            }
            guard let validation else {
                stopHerdrReconnectWithUnableToAttach(
                    "The remote Herdr route could not be verified."
                )
                return .stop
            }
            // A new view would take input meant for the session being
            // checked, so the reconnect tries again after the check.
            guard !isCheckingSessionPresentation else { return .retry }
            guard presentHerdrSession(
                context.selection,
                validation: validation
            ) != nil else {
                stopHerdrReconnectWithUnableToAttach(
                    "The remote host is no longer available."
                )
                return .stop
            }
            prepareActiveBorrowedHerdrSurface()
            return .stop
        case .absent:
            activeBorrowedHerdrRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
            borrowedHerdrConnectionStates[context.handleID] = .disconnected(
                reason: "The Herdr session is no longer running."
            )
            refreshHerdrInventory(hostID: context.selection.hostID)
            return .stop
        case .unavailable:
            activeBorrowedHerdrRecoveryState = nil
            sessionConnectionRecoveryRequest = nil
            borrowedHerdrConnectionStates[context.handleID] = .disconnected(
                reason: "Herdr is no longer available on this host."
            )
            refreshHerdrInventory(hostID: context.selection.hostID)
            return .stop
        case .failure(.cancelled):
            return .retry
        case let .failure(.commandFailed(status, stderr))
            where status == 255:
            let classification = SSHConnectionFailure.classify(
                status: status,
                output: stderr
            )
            switch classification.kind {
            case .transport:
                activeBorrowedHerdrRecoveryState = .reconnecting(
                    message: classification.diagnostic.summary + " "
                        + "Ghosthub will reconnect automatically."
                )
                return .retry
            case .authenticationRequired, .hostKeyReviewRequired:
                let message = classification.diagnostic.summary + " "
                    + classification.diagnostic.recoverySuggestion
                activeBorrowedHerdrRecoveryState = .needsAttention(
                    message: message,
                    canReviewConnection: true
                )
                if sessionConnectionRecoveryRequest == nil {
                    sessionConnectionRecoveryRequest =
                        SessionConnectionRecoveryRequest(
                            hostID: context.selection.hostID,
                            message: message
                        )
                }
                return .stop
            case .hostKeyChanged, .configurationChanged:
                activeBorrowedHerdrRecoveryState = .needsAttention(
                    message: classification.diagnostic.summary + " "
                        + classification.diagnostic.recoverySuggestion,
                    canReviewConnection: false
                )
                sessionConnectionRecoveryRequest = nil
                return .stop
            }
        case let .failure(error):
            stopHerdrReconnectWithUnableToAttach(error.localizedDescription)
            return .stop
        }
    }

    private func stopHerdrReconnectWithUnableToAttach(_ reason: String) {
        activeBorrowedHerdrRecoveryState = nil
        sessionConnectionRecoveryRequest = nil
        guard let handle = activeBorrowedHerdrHandle else { return }
        borrowedHerdrConnectionStates[handle.id] = .disconnected(
            reason: reason
        )
    }

    func reconnectActiveHerdrSessionNow() {
        guard let recoveryState = activeBorrowedHerdrRecoveryState,
              recoveryState.allowsReconnectNow
        else { return }
        if recoveryState.isReconnecting {
            herdrReconnectSupervisor.reconnectNow()
            return
        }
        guard let context = activeHerdrReconnectContext,
              activeBorrowedHerdrHandle?.id == context.handleID
        else { return }
        startHerdrReconnect(context)
    }

    private func cancelHerdrReconnect() {
        herdrReconnectSupervisor.cancel()
        activeHerdrReconnectContext = nil
        activeBorrowedHerdrRecoveryState = nil
        sessionConnectionRecoveryRequest = nil
    }

    private func startTmuxReconnect(
        _ presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext,
        waitBeforeFirstAttempt: Bool = false
    ) {
        guard presentation.reconnectContext == context,
              presentation.handle.id == context.handleID,
              retainedTmuxPresentation(for: presentation.handle)
              === presentation
        else { return }
        presentation.recoveryState = .reconnecting(
            message: "Waiting for \(hostName(for: context.selection.hostID)). "
                + "Ghosthub will reconnect automatically."
        )
        presentation.recoveryRequest = nil
        publishActiveState(for: presentation)
        presentation.reconnectSupervisor.isWaitingForAuthentication = { [weak self] in
            self?.isWaitingForSSHBrowserAuthentication(on: context.host) == true
        }
        let attempt: SessionReconnectSupervisor.Attempt = {
            [weak self, weak presentation] in
            guard let presentation else { return .stop }
            guard let self else { return .stop }
            return await attemptTmuxReconnect(
                presentation,
                context: context
            )
        }
        if waitBeforeFirstAttempt {
            presentation.reconnectSupervisor.startAfterDelay(attempt: attempt)
        } else {
            presentation.reconnectSupervisor.start(attempt: attempt)
        }
    }

    /// Whether an attach can succeed right now.
    ///
    /// libghostty's renderer needs an active display to build the vsync display
    /// link it creates with every surface, so attaching with none — lid shut, no
    /// external monitor — always fails. Holding instead of attempting keeps the
    /// supervisor's backoff intact and stops Ghosthub waking SSH on every dark
    /// wake while the lid is closed. `subscribeDisplayAvailability()` retries
    /// the moment a display comes back.
    private var canAttachToDisplay: Bool {
        activeDisplayCount() > 0
    }

    /// Resumes recovery as soon as a display comes back, so a session held by
    /// `canAttachToDisplay` attaches on lid open instead of waiting out the
    /// supervisor's remaining delay.
    func handleDisplayParametersChanged() {
        guard canAttachToDisplay else { return }
        for presentation in retainedTmuxPresentations.values
            where presentation.reconnectSupervisor.isRunning {
            presentation.reconnectSupervisor.reconnectNow()
        }
        if herdrReconnectSupervisor.isRunning {
            herdrReconnectSupervisor.reconnectNow()
        }
        if zellijReconnectSupervisor.isRunning {
            zellijReconnectSupervisor.reconnectNow()
        }
        reconcileAlwaysLiveTmuxPresentations()
        startAlwaysLiveTmuxSurfaceLaunchIfNeeded()
    }

    private func attemptTmuxReconnect(
        _ presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext
    ) async -> SessionReconnectDecision {
        guard presentation.reconnectContext == context,
              presentation.handle.id == context.handleID,
              retainedTmuxPresentation(for: presentation.handle)
              === presentation
        else { return .stop }
        guard canAttachToDisplay else { return .retry }
        if case let .ssh(info) = context.host,
           context.routeIdentity == nil {
            let routeIdentity: String
            do {
                routeIdentity = try await sshRouteIdentityResolver(info)
            } catch {
                guard !Task.isCancelled else { return .retry }
                guard presentation.reconnectContext == context,
                      presentation.handle.id == context.handleID,
                      retainedTmuxPresentation(for: presentation.handle)
                      === presentation
                else { return .stop }
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "Ghosthub could not verify the SSH route before reconnecting. Reopen the session to use the current connection. \(error.localizedDescription)"
                )
                return .stop
            }
            guard !Task.isCancelled else { return .retry }
            guard presentation.reconnectContext == context,
                  presentation.handle.id == context.handleID,
                  retainedTmuxPresentation(for: presentation.handle)
                  === presentation,
                  snapshot.host(id: context.selection.hostID)
                  .flatMap(CommandHostResolver.resolve) == context.host
            else { return .stop }
            var anchoredContext = context
            anchoredContext.routeIdentity = routeIdentity
            presentation.reconnectContext = anchoredContext
            startTmuxReconnect(
                presentation,
                context: anchoredContext,
                waitBeforeFirstAttempt: false
            )
            return .stop
        }
        var frozenConnection: SSHConnectionArgumentsSnapshot?
        if case let .ssh(info) = context.host {
            let connection: KwtSSHConnection
            do {
                connection = try await acquirePresentationSSHConnection(
                    hostID: context.selection.hostID,
                    info: info,
                    purpose: .commands
                )
            } catch {
                guard !Task.isCancelled else { return .retry }
                guard presentation.reconnectContext == context,
                      presentation.handle.id == context.handleID,
                      retainedTmuxPresentation(for: presentation.handle)
                      === presentation
                else { return .stop }
                return tmuxSSHAcquisitionFailureDecision(
                    presentation,
                    error: error
                )
            }
            let snapshot = SSHConnectionArgumentsSnapshot(connection)
            guard !Task.isCancelled else { return .retry }
            guard presentation.reconnectContext == context,
                  presentation.handle.id == context.handleID,
                  retainedTmuxPresentation(for: presentation.handle)
                  === presentation
            else { return .stop }
            if let expectedRouteIdentity = context.routeIdentity,
               snapshot.routeIdentity != expectedRouteIdentity {
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "The SSH connection changed while Ghosthub was checking the tmux session. Reopen it to use the current connection."
                )
                return .stop
            }
            frozenConnection = snapshot
        }
        let probe = await tmuxReconnectProbe(
            for: presentation,
            context: context,
            connection: frozenConnection
        )
        guard !Task.isCancelled else { return .retry }
        guard let currentContext = presentation.reconnectContext else {
            return .stop
        }
        let advancedToAttachOnly =
            context.phase != .attachOnly
                && currentContext.phase == .attachOnly
                && currentContext.selection == context.selection
                && currentContext.handleID == context.handleID
                && currentContext.host == context.host
                && currentContext.routeIdentity == context.routeIdentity
                && currentContext.surfaceExitCode == context.surfaceExitCode
        guard currentContext == context || advancedToAttachOnly,
              presentation.handle.id == context.handleID,
              retainedTmuxPresentation(for: presentation.handle)
              === presentation
        else { return .stop }
        if let frozenConnection,
           case let .failure(.sshConnectionFailed(_, classification)) =
           probe.outcome,
           classification.connectionUnusable {
            await frozenConnection.invalidate()
        }
        if let frozenConnection,
           case let .ssh(info) = context.host {
            let after: KwtSSHConnection
            do {
                after = try await acquirePresentationSSHConnection(
                    hostID: context.selection.hostID,
                    info: info,
                    purpose: .commands
                )
            } catch {
                guard !Task.isCancelled else { return .retry }
                guard presentation.reconnectContext == currentContext,
                      presentation.handle.id == context.handleID,
                      retainedTmuxPresentation(for: presentation.handle)
                      === presentation
                else { return .stop }
                return tmuxSSHAcquisitionFailureDecision(
                    presentation,
                    error: error
                )
            }
            let afterRouteIdentity = after.routeIdentity
            try? await after.release()
            guard !Task.isCancelled else { return .retry }
            guard presentation.reconnectContext == currentContext,
                  presentation.handle.id == context.handleID,
                  retainedTmuxPresentation(for: presentation.handle)
                  === presentation
            else { return .stop }
            guard afterRouteIdentity == frozenConnection.routeIdentity else {
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "The SSH connection changed while Ghosthub was checking the tmux session. Reopen it to use the current connection."
                )
                return .stop
            }
        }
        if let discovery = probe.discovery {
            let refreshStarted = discovery.epoch
                != tmuxRefreshEpoch(hostID: context.selection.hostID)
            if !refreshStarted,
               isCurrentTmuxDiscoveryObservation(
                   discovery.sequence,
                   hostID: context.selection.hostID
               ) {
                applyTmuxDiscoveryResult(
                    discovery.result,
                    hostID: context.selection.hostID,
                    publishingEpoch: discovery.epoch
                )
            } else {
                if !refreshStarted {
                    scheduleTmuxSessionDiscovery()
                }
                // A concurrent inventory pass superseded this observation.
                // A route-fenced positive probe can still attach safely, but
                // absence or failure must yield to the newer observation.
                guard probe.outcome == .present else { return .retry }
            }
        }
        guard var decisionContext = presentation.reconnectContext else {
            return .stop
        }
        let discoveryAdvancedToAttachOnly =
            currentContext.phase != .attachOnly
                && decisionContext.phase == .attachOnly
                && decisionContext.selection == currentContext.selection
                && decisionContext.handleID == currentContext.handleID
                && decisionContext.host == currentContext.host
                && decisionContext.routeIdentity
                == currentContext.routeIdentity
                && decisionContext.surfaceExitCode
                == currentContext.surfaceExitCode
        guard decisionContext == currentContext
            || discoveryAdvancedToAttachOnly
        else { return .stop }
        if decisionContext.routeIdentity == nil,
           let frozenConnection {
            switch probe.outcome {
            case .present, .absent:
                // Initial attachment recovery has no route to fence until its
                // first successful probe. Bind that stable route before any
                // relaunch so the new client cannot switch SSH destinations.
                decisionContext.routeIdentity = frozenConnection.routeIdentity
                presentation.reconnectContext = decisionContext
            case .failure:
                break
            }
        }
        // The probe looks for the session by name. A session renamed while
        // its client was away is still running, and the relaunch attaches by
        // session ID, so it reattaches under the old name and then moves
        // with every other connected client.
        let outcome = probe.outcome == .absent
            && renamedTmuxSessionIsListed(presentation, context: decisionContext)
            ? TmuxSessionProbeOutcome.present
            : probe.outcome
        return reconnectDecision(
            for: presentation,
            context: decisionContext,
            outcome: outcome
        )
    }

    /// The relaunch is fenced on `reconnectExpectedIdentity`, so only that
    /// identity may stand in for a missing name.
    private func renamedTmuxSessionIsListed(
        _ presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext
    ) -> Bool {
        let hostID = context.selection.hostID
        guard Self.isPlainTmuxSession(context.selection),
              let identity = presentation.reconnectExpectedIdentity,
              let name = currentTmuxSessionName(of: identity, hostID: hostID)
        else { return false }
        return name != context.selection.name
    }

    private func tmuxSSHAcquisitionFailureDecision(
        _ presentation: RetainedTmuxPresentation,
        error: Error
    ) -> SessionReconnectDecision {
        if let classification = SSHConnectionFailure
            .retryableTransportFailure(error) {
            presentation.recoveryState = .reconnecting(
                message: classification.diagnostic.summary + " "
                    + "Ghosthub will reconnect automatically."
            )
            publishActiveState(for: presentation)
            return .retry
        }
        stopTmuxReconnectWithUnableToAttach(
            presentation,
            error.localizedDescription
        )
        return .stop
    }

    private func tmuxReconnectProbe(
        for presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext,
        connection: SSHConnectionArgumentsSnapshot?
    ) async -> TmuxReconnectProbeResult {
        guard let connection,
              case let .ssh(host) = context.host
        else {
            return await TmuxReconnectProbeResult(
                outcome: tmuxProbeOutcome(
                    for: presentation,
                    context: context
                ),
                discovery: nil
            )
        }
        let target = TmuxSessionProbeTarget(
            host: host,
            name: context.selection.name,
            socketName: context.selection.socketName
        )
        if context.selection.socketName != nil {
            guard let tmuxSessionValidationExactProbe else {
                return await TmuxReconnectProbeResult(
                    outcome: tmuxProbeOutcome(
                        for: presentation,
                        context: context
                    ),
                    discovery: nil
                )
            }
            let outcome = switch await tmuxSessionValidationExactProbe(
                target,
                connection.arguments
            ) {
            case let .success(isPresent):
                isPresent ? TmuxSessionProbeOutcome.present : .absent
            case let .failure(error):
                TmuxSessionProbeOutcome.failure(error)
            }
            return TmuxReconnectProbeResult(
                outcome: outcome,
                discovery: nil
            )
        }
        guard let tmuxSessionValidationDiscovery else {
            return await TmuxReconnectProbeResult(
                outcome: tmuxProbeOutcome(
                    for: presentation,
                    context: context
                ),
                discovery: nil
            )
        }
        let sequence = beginTmuxDiscoveryObservation(
            hostID: context.selection.hostID
        )
        let epoch = tmuxRefreshEpoch(hostID: context.selection.hostID)
        let result = await tmuxSessionValidationDiscovery(
            context.host,
            connection.arguments
        )
        let outcome = switch result {
        case let .success(sessions),
             let .failure(.kwtDiscoveryFailed(sessions, _)):
            sessions.contains(where: {
                $0.name == context.selection.name && $0.socketName == context.selection.socketName
            }) ? TmuxSessionProbeOutcome.present : .absent
        case let .failure(error):
            TmuxSessionProbeOutcome.failure(error)
        }
        return TmuxReconnectProbeResult(
            outcome: outcome,
            discovery: (sequence, epoch, result)
        )
    }

    private func tmuxProbeOutcome(
        for presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext
    ) async -> TmuxSessionProbeOutcome {
        guard context.selection.tmuxAttachMode != .protected
            || context.selection.socketName != nil
        else { return .failure(.sessionContextUnavailable) }
        if context.selection.socketName == nil {
            let observationSequence = beginTmuxDiscoveryObservation(
                hostID: context.selection.hostID
            )
            let epoch = tmuxRefreshEpoch(hostID: context.selection.hostID)
            var didReconcileObservation = false
            defer {
                if !didReconcileObservation,
                   !isShutDown,
                   isCurrentTmuxDiscoveryObservation(
                       observationSequence,
                       hostID: context.selection.hostID
                   ),
                   tmuxRefreshEpoch(hostID: context.selection.hostID) == epoch {
                    scheduleTmuxSessionDiscovery()
                }
            }
            let result = await tmuxSessionProbeBroker.sessions(
                on: context.host
            )
            guard !Task.isCancelled else {
                return .failure(.probeCancelled(
                    shell: context.host.displayName
                ))
            }
            guard presentation.reconnectContext == context,
                  presentation.handle.id == context.handleID,
                  retainedTmuxPresentation(for: presentation.handle)
                  === presentation,
                  snapshot.host(id: context.selection.hostID)
                  .flatMap(CommandHostResolver.resolve) == context.host
            else {
                return .failure(.sessionContextUnavailable)
            }
            if case let .failure(error) = result,
               case .probeCancelled = error {
                return .failure(error)
            }
            guard isCurrentTmuxDiscoveryObservation(
                observationSequence,
                hostID: context.selection.hostID
            ),
                tmuxRefreshEpoch(hostID: context.selection.hostID) == epoch
            else {
                return .failure(.probeCancelled(
                    shell: context.host.displayName
                ))
            }
            didReconcileObservation = true
            applyTmuxDiscoveryResult(
                result,
                hostID: context.selection.hostID,
                publishingEpoch: epoch
            )
            switch result {
            case let .success(sessions),
                 let .failure(.kwtDiscoveryFailed(sessions, _)):
                guard sessions.contains(where: {
                    $0.name == context.selection.name && $0.socketName == context.selection
                        .socketName
                }) else { return .absent }
                return .present
            case let .failure(error):
                return .failure(error)
            }
        }
        if context.selection.socketName != nil,
           context.host == .local {
            do {
                _ = try await tmuxSessionIdentityReader(
                    context.selection,
                    context.host
                )
                return .present
            } catch TmuxSessionKillError.sessionNotRunning {
                return .absent
            } catch {
                return .failure(.sessionContextUnavailable)
            }
        }
        guard case let .ssh(host) = context.host else {
            return .failure(.sessionContextUnavailable)
        }
        return await tmuxSessionProbeBroker.session(
            TmuxSessionProbeTarget(
                host: host,
                name: context.selection.name,
                socketName: context.selection.socketName
            )
        )
    }

    private func confirmPendingTmuxCreation(
        handleID: UUID,
        selection: WorkspaceTmuxSessionSelection
    ) {
        guard let pending = pendingCreatedTmuxSessions[handleID],
              Self.sameTmuxSession(pending.selection, selection)
        else { return }
        if let key = retainedTmuxPresentationKeysByHandle[handleID],
           let presentation = retainedTmuxPresentations[key],
           Self.sameTmuxSession(presentation.selection, selection) {
            presentation.launchMode = .attach
            if let context = presentation.reconnectContext,
               context.handleID == handleID,
               case .establishingProfile = context.phase {
                presentation.reconnectContext?.phase = .attachOnly
                presentation.establishmentConfirmationTask?.cancel()
                presentation.establishmentConfirmationTask = nil
            }
            publishActiveState(for: presentation)
        }
        pendingCreatedTmuxSessions.removeValue(forKey: handleID)
        createdSessionDiscoveryTasks.removeValue(forKey: handleID)?.cancel()
        exhaustedCreatedTmuxSessionHandles.remove(handleID)
        endedCreatedTmuxSessionHandles.remove(handleID)
    }

    private func reconnectDecision(
        for presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext,
        outcome: TmuxSessionProbeOutcome
    ) -> SessionReconnectDecision {
        guard !Task.isCancelled else { return .retry }
        guard presentation.reconnectContext == context,
              presentation.handle.id == context.handleID,
              retainedTmuxPresentation(for: presentation.handle)
              === presentation
        else { return .stop }
        switch outcome {
        case .present:
            guard context.surfaceExitCode == 255
                || context.surfaceLaunchFailed
                || (context.surfaceExitCode == 127
                    && context.usesKwtWorkspaceCommand)
            else {
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "The tmux client exited before it could attach."
                )
                return .stop
            }
            confirmedEndedTmuxSessionHandles.remove(context.handleID)
            relaunchTmuxSession(
                presentation,
                launchMode: .attachOnly,
                intent: .restoreOnly
            )
            return .stop
        case .absent:
            guard context.phase != .attachOnly else {
                confirmedEndedTmuxSessionHandles.insert(context.handleID)
                presentation.recoveryState = nil
                presentation.recoveryRequest = nil
                publishActiveState(for: presentation)
                restoreEndedTmuxSessionsFromSavedCopies(
                    hostID: presentation.selection.hostID,
                    refreshing: true
                )
                return .stop
            }
            guard context.surfaceExitCode == 255
                || (context.phase == .establishingWorkspace
                    && context.surfaceLaunchFailed)
            else {
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "The workspace could not be established."
                )
                return .stop
            }
            switch context.phase {
            case .establishingWorkspace:
                relaunchTmuxSession(
                    presentation,
                    launchMode: .attach,
                    intent: .userInitiated
                )
            case .establishingProfile:
                stopTmuxReconnectWithUnableToAttach(
                    presentation,
                    "The session was not found after the connection dropped. "
                        + "The launch command may have already run. Review the"
                        + " command before trying it again."
                )
            case .attachOnly:
                break
            }
            return .stop
        case .failure(.probeCancelled), .failure(.probeTimedOut):
            return .retry
        case let .failure(.sshConnectionFailed(_, classification)):
            switch classification.kind {
            case .transport:
                presentation.recoveryState = .reconnecting(
                    message: classification.diagnostic.summary + " "
                        + "Ghosthub will reconnect automatically."
                )
                publishActiveState(for: presentation)
                return .retry
            case .authenticationRequired, .hostKeyReviewRequired:
                let message = classification.diagnostic.summary + " "
                    + classification.diagnostic.recoverySuggestion
                presentation.recoveryState = .needsAttention(
                    message: message,
                    canReviewConnection: true
                )
                if presentation.recoveryRequest == nil {
                    presentation.recoveryRequest =
                        SessionConnectionRecoveryRequest(
                            hostID: context.selection.hostID,
                            message: message
                        )
                }
                publishActiveState(for: presentation)
                return .stop
            case .hostKeyChanged, .configurationChanged:
                presentation.recoveryState = .needsAttention(
                    message: classification.diagnostic.summary + " "
                        + classification.diagnostic.recoverySuggestion,
                    canReviewConnection: false
                )
                presentation.recoveryRequest = nil
                publishActiveState(for: presentation)
                return .stop
            }
        case let .failure(error):
            stopTmuxReconnectWithUnableToAttach(
                presentation,
                error.localizedDescription
            )
            return .stop
        }
    }

    private func relaunchTmuxSession(
        _ presentation: RetainedTmuxPresentation,
        launchMode: TmuxAttachmentLaunchMode,
        initialCommand: String? = nil,
        intent: TmuxPresentationIntent
    ) {
        let selection = presentation.selection
        beginTmuxPreviewReconnect(presentation)
        guard let host = snapshot.host(id: selection.hostID),
              let attachmentHost = CommandHostResolver.resolve(host)
        else {
            stopTmuxReconnectWithUnableToAttach(
                presentation,
                "The remote host is no longer available."
            )
            return
        }
        let managedKwtUnavailable =
            kwtAvailabilityByHost[selection.hostID] == false
        let mayOpenWorkspace = intent == .userInitiated
            && launchMode == .attach
            && selection.tmuxAttachMode == .direct
            && selection.workspacePath != nil
            && !managedKwtUnavailable
        let requiresKwtWorktreeIdentity = mayOpenWorkspace
            && selection.worktreeID != nil
            && selection.worktreeGeneration != nil
        let kwtWorktreeIdentity = requiresKwtWorktreeIdentity
            ? kwtWorktreeOpenIdentity(for: selection) : nil
        guard !requiresKwtWorktreeIdentity || kwtWorktreeIdentity != nil
        else {
            stopTmuxReconnectWithUnableToAttach(
                presentation,
                "The worktree changed before it was opened."
            )
            return
        }
        let requiresKwtDirectoryIdentity = mayOpenWorkspace
            && selection.directoryWorkspaceID != nil
        let kwtExpectedSessionName = requiresKwtDirectoryIdentity
            ? kwtDirectoryExpectedSessionName(for: selection) : nil
        guard !requiresKwtDirectoryIdentity
            || kwtExpectedSessionName != nil
        else {
            stopTmuxReconnectWithUnableToAttach(
                presentation,
                "The directory workspace changed before it was opened."
            )
            return
        }
        let openWorkspace = mayOpenWorkspace
            && (selection.worktreeID == nil || kwtWorktreeIdentity != nil)
            && (selection.directoryWorkspaceID == nil
                || kwtExpectedSessionName != nil)
        let requiresProtectedWorktreeIdentity = launchMode == .attach
            && selection.tmuxAttachMode == .protected
            && selection.workspacePath != nil
        let kwtProtectedWorktreeIdentity = requiresProtectedWorktreeIdentity
            ? kwtProtectedWorktreeOpenIdentity(for: selection) : nil
        guard !requiresProtectedWorktreeIdentity
            || kwtProtectedWorktreeIdentity != nil
        else {
            stopTmuxReconnectWithUnableToAttach(
                presentation,
                "The protected worktree changed before it was opened."
            )
            return
        }
        let protectedSessionNeedsEstablishment = intent == .userInitiated
            && launchMode == .attach
            && selection.tmuxAttachMode == .protected
            && selection.workspacePath != nil
        let previousHandle = presentation.handle
        let routeIdentity = presentation.reconnectContext?.routeIdentity
        let presentationKey = TmuxPresentationKey(selection)
        let isAlwaysLiveManaged = alwaysLiveManagedTmuxPresentationKeys
            .contains(presentationKey)
        let reconnectsNonSizing = host.platform != .windows
            && (isAlwaysLiveManaged || presentation.sizingIntent == .hidden)
        // Kwt creates the tmux client as part of workspace establishment and
        // cannot apply client flags first. Keep that attach interactive long
        // enough for kwt to establish the workspace, then restore preview
        // sizing after the exact client is available.
        let usesKwtWorkspaceEstablishment = launchMode == .attach
            && (openWorkspace || protectedSessionNeedsEstablishment)
        let defersHiddenSizingForWorkspaceEstablishment =
            presentation.sizingIntent == .hidden
                && usesKwtWorkspaceEstablishment
        presentation.hiddenSizingProvisioningPending =
            defersHiddenSizingForWorkspaceEstablishment
        presentation.launchesThroughKwtWorkspace = usesKwtWorkspaceEstablishment
        let startsNonSizing = reconnectsNonSizing
            && !defersHiddenSizingForWorkspaceEstablishment
        let previewGridSize = previewGridSize(for: selection)
        // The new client can connect before the probe's deadline task exits.
        // Let that connection apply any rename deferred during recovery.
        presentation.reconnectSupervisor.cancel()
        let handle = nativeTmuxSessionCoordinator.attach(
            hostID: selection.hostID,
            name: selection.name,
            host: attachmentHost,
            socketName: selection.socketName,
            tmuxAttachMode: selection.tmuxAttachMode,
            launchMode: launchMode,
            initialCommand: launchMode == .create ? initialCommand : nil,
            workingDirectory: selection.workspacePath,
            openWorkspace: openWorkspace,
            kwtWorktreeIdentity: kwtWorktreeIdentity,
            kwtProtectedWorktreeIdentity: kwtProtectedWorktreeIdentity,
            kwtExpectedSessionName: kwtExpectedSessionName,
            sessionIdentity: presentation.reconnectExpectedIdentity,
            expectedAttachIdentity: presentation.reconnectExpectedIdentity,
            expectedRouteIdentity: routeIdentity,
            ignoresClientSize: startsNonSizing,
            previewGridSize: startsNonSizing ? previewGridSize : nil
        )
        if defersHiddenSizingForWorkspaceEstablishment {
            nativeTmuxSessionCoordinator.requestAttachedSessionIdentity(handle)
        }
        if handle.id != previousHandle.id {
            retainedTmuxPresentationKeysByHandle.removeValue(
                forKey: previousHandle.id
            )
            retainedTmuxPresentationKeysByHandle[handle.id] =
                TmuxPresentationKey(selection)
        }
        presentation.handle = handle
        presentation.launchMode = launchMode
        let phase: RemoteTmuxEstablishmentPhase
        if openWorkspace || protectedSessionNeedsEstablishment {
            phase = .establishingWorkspace
        } else if launchMode == .create,
                  let initialCommand,
                  !initialCommand.isEmpty {
            phase = .establishingProfile(initialCommand: initialCommand)
        } else {
            phase = .attachOnly
        }
        presentation.reconnectContext = TmuxReconnectContext(
            selection: selection,
            handleID: handle.id,
            host: attachmentHost,
            routeIdentity: routeIdentity,
            phase: phase,
            surfaceExitCode: nil,
            usesKwtWorkspaceCommand: openWorkspace
        )
        borrowedTmuxConnectionStates[handle.id] = .connecting
        if activeBorrowedTmuxHandle == previousHandle {
            activeBorrowedTmuxHandle = handle
            publishActiveState(for: presentation)
        }
        guard acquireProtectedTmuxAttachmentScopeIfNeeded(
            for: presentation
        ) else { return }
        _ = protectedTmuxSurface(handle: handle)
    }

    private func stopTmuxReconnectWithUnableToAttach(
        _ presentation: RetainedTmuxPresentation,
        _ reason: String
    ) {
        presentation.recoveryState = nil
        presentation.recoveryRequest = nil
        borrowedTmuxConnectionStates[presentation.handle.id] = .disconnected(
            reason: reason
        )
        publishActiveState(for: presentation)
    }

    private func hostName(for hostID: UUID) -> String {
        snapshot.host(id: hostID)?.name ?? "the remote host"
    }

    func reconnectActiveTmuxSessionNow() {
        guard let handle = activeBorrowedTmuxHandle,
              let presentation = retainedTmuxPresentation(for: handle),
              let recoveryState = presentation.recoveryState,
              recoveryState.allowsReconnectNow
        else { return }
        if recoveryState.isReconnecting {
            presentation.reconnectSupervisor.reconnectNow()
            return
        }
        guard let context = presentation.reconnectContext,
              handle.id == context.handleID
        else { return }
        startTmuxReconnect(presentation, context: context)
    }

    func resumeSessionReconnectAfterSSHRecovery(
        _ recoveryRequest: SessionConnectionRecoveryRequest
    ) {
        if resumeBackendTerminalReconnectAfterSSHRecovery(recoveryRequest) {
            return
        }
        if case .needsAttention(_, true) = activeBorrowedHerdrRecoveryState,
           sessionConnectionRecoveryRequest == recoveryRequest,
           var context = activeHerdrReconnectContext,
           context.selection.hostID == recoveryRequest.hostID,
           activeBorrowedHerdrHandle?.id == context.handleID {
            context.surfaceExitCode = 255
            activeHerdrReconnectContext = context
            sessionConnectionRecoveryRequest = nil
            startHerdrReconnect(context)
            return
        }
        if case .needsAttention(_, true) = activeBorrowedZellijRecoveryState,
           sessionConnectionRecoveryRequest == recoveryRequest,
           var context = activeZellijReconnectContext,
           context.selection.hostID == recoveryRequest.hostID,
           activeBorrowedZellijHandle?.id == context.handleID {
            context.surfaceExitCode = 255
            activeZellijReconnectContext = context
            sessionConnectionRecoveryRequest = nil
            startZellijReconnect(context)
            return
        }
        guard let presentation = retainedTmuxPresentations.values.first(
            where: { $0.recoveryRequest?.id == recoveryRequest.id }
        ),
            case .needsAttention(_, true) = presentation.recoveryState,
            let request = presentation.recoveryRequest,
            request == recoveryRequest,
            var context = presentation.reconnectContext,
            context.selection.hostID == request.hostID,
            presentation.handle.id == context.handleID
        else { return }
        context.surfaceExitCode = 255
        presentation.reconnectContext = context
        presentation.recoveryRequest = nil
        publishActiveState(for: presentation)
        startTmuxReconnect(presentation, context: context)
    }

    private func cancelTmuxReconnect(
        _ presentation: RetainedTmuxPresentation
    ) {
        presentation.reconnectSupervisor.cancel()
        presentation.establishmentConfirmationTask?.cancel()
        presentation.establishmentConfirmationTask = nil
        presentation.kwtEndpointConfirmationDeadline = nil
        presentation.kwtEndpointConfirmationRetryIndex = 0
        awaitingKwtClientIdentityHandles.remove(presentation.handle.id)
        presentation.reconnectContext = nil
        presentation.recoveryState = nil
        presentation.recoveryRequest = nil
        publishActiveState(for: presentation)
    }

    private func startEstablishmentConfirmationIfNeeded(
        presentation: RetainedTmuxPresentation,
        confirmationDeadline existingDeadline: ContinuousClock.Instant? = nil,
        initialRetryIndex: Int = 0,
        runImmediately: Bool = false
    ) {
        let handle = presentation.handle
        guard let context = presentation.reconnectContext,
              context.handleID == handle.id,
              context.phase != .attachOnly
        else { return }
        presentation.establishmentConfirmationTask?.cancel()
        let initialDelays = [.zero] + createdSessionDiscoveryDelays
        let keepsProbingUntilConfirmed =
            context.selection.tmuxAttachMode == .protected
        let requiresEndpointConfirmation = Self
            .requiresKwtEndpointConfirmation(context)
        let expectedConnectionState: ConnectionState =
            requiresEndpointConfirmation ? .connecting : .connected
        let settledDelay = createdSessionDiscoveryDelays.last(where: {
            $0 > .zero
        }) ?? .seconds(4)
        let confirmationDeadline = existingDeadline
            ?? (ContinuousClock.now + kwtEndpointConfirmationTimeout)
        presentation.kwtEndpointConfirmationDeadline =
            requiresEndpointConfirmation ? confirmationDeadline : nil
        presentation.kwtEndpointConfirmationRetryIndex = initialRetryIndex
        presentation.establishmentConfirmationTask = Task {
            [weak self, weak presentation] in
            var retryIndex = initialRetryIndex
            var skipNextDelay = runImmediately
            var resolvedClientMismatch = false
            while true {
                let shouldContinue: Bool
                if skipNextDelay
                    || retryIndex < initialDelays.count
                    || keepsProbingUntilConfirmed {
                    shouldContinue = true
                } else if requiresEndpointConfirmation,
                          !resolvedClientMismatch,
                          ContinuousClock.now < confirmationDeadline {
                    shouldContinue = true
                } else {
                    shouldContinue = false
                }
                guard shouldContinue else { break }
                let delay: Duration
                if skipNextDelay {
                    skipNextDelay = false
                    delay = .zero
                } else if retryIndex < initialDelays.count {
                    delay = initialDelays[retryIndex]
                    retryIndex += 1
                } else if requiresEndpointConfirmation,
                          !keepsProbingUntilConfirmed {
                    let remaining = confirmationDeadline - ContinuousClock.now
                    guard remaining > .zero else { break }
                    delay = min(settledDelay, remaining)
                    retryIndex += 1
                } else {
                    delay = settledDelay
                    retryIndex += 1
                }
                presentation?.kwtEndpointConfirmationRetryIndex = retryIndex
                do {
                    try await Task.sleep(for: delay)
                } catch {
                    return
                }
                guard let self, let presentation,
                      !Task.isCancelled,
                      presentation.reconnectContext == context,
                      borrowedTmuxConnectionStates[handle.id]
                      == expectedConnectionState
                else { return }
                let confirmed: Bool
                let nextMismatch: Bool
                if requiresEndpointConfirmation {
                    let outcome = await kwtEndpointConfirmationOutcome(
                        for: presentation,
                        context: context
                    )
                    confirmed = outcome == .confirmed
                    nextMismatch = outcome == .mismatch
                } else {
                    let outcome = await tmuxProbeOutcome(
                        for: presentation,
                        context: context
                    )
                    confirmed = outcome == .present
                    nextMismatch = false
                }
                guard !Task.isCancelled,
                      presentation.reconnectContext == context,
                      borrowedTmuxConnectionStates[handle.id]
                      == expectedConnectionState
                else { return }
                if confirmed {
                    awaitingKwtClientIdentityHandles.remove(handle.id)
                    presentation.kwtEndpointConfirmationDeadline = nil
                    presentation.kwtEndpointConfirmationRetryIndex = 0
                    presentation.reconnectContext?.phase = .attachOnly
                    presentation.establishmentConfirmationTask = nil
                    releaseProtectedTmuxAttachmentScope(handleID: handle.id)
                    // Keep the identity kwt's endpoint check verified so a
                    // later attach-only reconnect stays fenced to it.
                    if requiresEndpointConfirmation,
                       case let .resolved(identity) =
                       nativeTmuxSessionCoordinator
                           .attachedSessionIdentityResolution(handle) {
                        presentation.reconnectExpectedIdentity = identity
                    }
                    if requiresEndpointConfirmation {
                        nativeTmuxStateChanged(
                            handle: handle,
                            state: .connected
                        )
                        scheduleTmuxSessionDiscovery()
                    }
                    return
                }
                resolvedClientMismatch = nextMismatch
            }
            guard let self, let presentation,
                  presentation.reconnectContext == context
            else { return }
            awaitingKwtClientIdentityHandles.remove(handle.id)
            presentation.kwtEndpointConfirmationDeadline = nil
            presentation.kwtEndpointConfirmationRetryIndex = 0
            presentation.establishmentConfirmationTask = nil
            if requiresEndpointConfirmation {
                failUnconfirmedKwtEndpoint(
                    presentation,
                    resolvedClientMismatch: resolvedClientMismatch
                )
            }
        }
    }

    private func failUnconfirmedKwtEndpoint(
        _ presentation: RetainedTmuxPresentation,
        resolvedClientMismatch: Bool
    ) {
        guard activeBorrowedTmuxHandle == presentation.handle else {
            invalidateBorrowedTmuxSession(presentation.selection)
            return
        }
        // Detach the unverified surface so Ghosthub never retains or exposes
        // a client attached to an unconfirmed session, while keeping the
        // active presentation in an Unable to attach state with Retry instead
        // of dropping back to an endless "Opening…" spinner.
        presentation.reconnectSupervisor.cancel()
        presentation.reconnectContext = nil
        releaseProtectedTmuxAttachmentScope(handleID: presentation.handle.id)
        nativeTmuxSessionCoordinator.detach(presentation.handle)
        let reason = resolvedClientMismatch
            ? "Ghosthub could not confirm the tmux session that kwt opened. "
            + "Try opening the workspace again."
            : "Timed out waiting for kwt to open this workspace. Check "
            + "whether kwt is waiting for input or stuck, then try again."
        stopTmuxReconnectWithUnableToAttach(presentation, reason)
    }

    private static func requiresKwtEndpointConfirmation(
        _ context: TmuxReconnectContext
    ) -> Bool {
        context.phase == .establishingWorkspace
            && context.usesKwtWorkspaceCommand
            && context.selection.tmuxAttachMode == .direct
    }

    private enum KwtEndpointConfirmationOutcome: Equatable {
        case confirmed
        case pending
        case mismatch
    }

    private func kwtEndpointConfirmationOutcome(
        for presentation: RetainedTmuxPresentation,
        context: TmuxReconnectContext
    ) async -> KwtEndpointConfirmationOutcome {
        guard let connection = nativeTmuxSessionCoordinator
            .attachmentConnectionSnapshot(presentation.handle),
            connection.routeIdentity == context.routeIdentity
        else { return .mismatch }
        if case let .ssh(info) = context.host,
           info.platform == .windows {
            do {
                // The Windows launch validates `kwt open --start-session`
                // output before attaching psmux to this exact endpoint. Probe
                // that endpoint on the same route because psmux cannot report
                // the launched client's identity. Absence while kwt is still
                // creating the session stays pending until the deadline.
                _ = try await tmuxRoutedSessionIdentityReader(
                    context.selection,
                    context.host,
                    connection.arguments
                )
                return .confirmed
            } catch {
                return .pending
            }
        }
        let attachedIdentity: TmuxSessionIdentity
        switch nativeTmuxSessionCoordinator
            .attachedSessionIdentityResolution(presentation.handle) {
        case .pending, .unavailable:
            awaitingKwtClientIdentityHandles.insert(presentation.handle.id)
            nativeTmuxSessionCoordinator.requestAttachedSessionIdentity(
                presentation.handle
            )
            return .pending
        case let .resolved(identity):
            awaitingKwtClientIdentityHandles.remove(presentation.handle.id)
            attachedIdentity = identity
        }
        do {
            let capturedIdentity = try await tmuxRoutedSessionIdentityReader(
                context.selection,
                context.host,
                connection.arguments
            )
            return capturedIdentity == attachedIdentity
                ? .confirmed
                : .mismatch
        } catch TmuxSessionKillError.sessionNotRunning {
            return .mismatch
        } catch {
            return .pending
        }
    }

    private func warmConnectedTmuxSession(
        handle: BorrowedTmuxSessionHandle
    ) {
        guard let activityController = tmuxSessionActivityController,
              let selection = retainedTmuxPresentation(for: handle)?
              .selection,
              !nativeTmuxSessionCoordinator.hasClosedAttachment(handle),
              let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else { return }
        tmuxActivityEnrollmentTasks.removeValue(
            forKey: handle.id
        )?.cancel()
        let retryDelays: [Duration] = [.zero]
            + createdSessionDiscoveryDelays
        let settledRetryDelay = createdSessionDiscoveryDelays.last(where: {
            $0 > .zero
        }) ?? .seconds(4)
        tmuxActivityEnrollmentTasks[handle.id] = Task { [weak self] in
            var retryIndex = 0
            while true {
                let delay = retryIndex < retryDelays.count
                    ? retryDelays[retryIndex]
                    : settledRetryDelay
                retryIndex += 1
                do {
                    try await Task.sleep(for: delay)
                } catch {
                    return
                }
                guard let self,
                      !Task.isCancelled,
                      borrowedTmuxConnectionStates[handle.id] == .connected,
                      let currentSelection = retainedTmuxPresentation(
                          for: handle
                      )?.selection,
                      Self.sameTmuxEndpoint(currentSelection, selection),
                      let currentHostSummary = snapshot.host(
                          id: currentSelection.hostID
                      ),
                      CommandHostResolver.resolve(currentHostSummary) == host
                else { return }
                let identity: TmuxSessionIdentity
                do {
                    identity = try await tmuxSessionIdentityReader(
                        currentSelection,
                        host
                    )
                } catch {
                    continue
                }
                guard !Task.isCancelled,
                      !nativeTmuxSessionCoordinator.hasClosedAttachment(
                          handle
                      ),
                      borrowedTmuxConnectionStates[handle.id] == .connected,
                      retainedTmuxPresentation(for: handle).map({
                          Self.sameTmuxEndpoint(
                              $0.selection,
                              currentSelection
                          )
                      }) == true
                else { return }
                activityController.warm(
                    currentSelection,
                    identity: identity,
                    on: host
                )
                tmuxActivityEnrollmentTasks.removeValue(
                    forKey: handle.id
                )
                return
            }
        }
    }

    private func discardPendingTmuxSession(handleID: UUID) {
        guard let request = pendingCreatedTmuxSessions[handleID] else {
            return
        }
        createdSessionDiscoveryTasks.removeValue(forKey: handleID)?.cancel()
        pendingCreatedTmuxSessions.removeValue(forKey: handleID)
        exhaustedCreatedTmuxSessionHandles.remove(handleID)
        endedCreatedTmuxSessionHandles.remove(handleID)
        removeOptimisticTmuxSession(request.selection)
    }

    /// True once no deferred or draining styling work remains. Tests wait on
    /// this before re-triggering so they never race pending task cleanup.
    var tmuxStylingQuiesced: Bool {
        deferredTmuxPresentationTasks.isEmpty
            && drainingDeferredTmuxPresentationTasks.isEmpty
    }

    func terminalPresentationStyleDidChange() {
        objectWillChange.send()
        let presentations = Array(retainedTmuxPresentations.values)
        for presentation in presentations {
            cancelTmuxPresentationTasks(handleID: presentation.handle.id)
        }
        for presentation in presentations {
            applyDeferredTmuxPresentationIfReady(presentation)
        }
    }

    /// A cancelled ladder keeps draining until its in-flight tmux command
    /// returns. Successors await that drain so an older styling command can
    /// never land after a newer one and reapply stale colors.
    private func cancelTmuxPresentationTasks(handleID: UUID) {
        guard let task = deferredTmuxPresentationTasks.removeValue(
            forKey: handleID
        ) else { return }
        task.cancel()
        drainingDeferredTmuxPresentationTasks[handleID] = task
    }

    /// The predecessor must be captured synchronously at successor creation:
    /// reading the draining map from inside the successor's closure can find
    /// the successor itself (cancelled before it first ran) and self-deadlock.
    private func settleSupersededTmuxPresentationTask(
        _ superseded: Task<Void, Never>?,
        handleID: UUID
    ) async {
        guard let superseded else { return }
        await superseded.value
        if drainingDeferredTmuxPresentationTasks[handleID] == superseded {
            drainingDeferredTmuxPresentationTasks.removeValue(
                forKey: handleID
            )
        }
    }

    /// Deferred styling is one-shot and best-effort. It retries briefly while
    /// kwt finishes creating or repairing the session, revalidates the style
    /// policy before every attempt, and otherwise leaves the explicit
    /// Apply Theme action as the recovery path.
    private func applyDeferredTmuxPresentationsIfReady() {
        for presentation in retainedTmuxPresentations.values {
            applyDeferredTmuxPresentationIfReady(presentation)
        }
    }

    private func applyDeferredTmuxPresentationIfReady(
        _ presentation: RetainedTmuxPresentation
    ) {
        let handle = presentation.handle
        let selection = presentation.selection
        guard nativeTmuxSessionCoordinator.hasDeferredPresentationStyle(
            handle
        ),
            nativeTmuxSessionCoordinator.shouldApplyPresentationStyle(
                handle
            ),
            deferredTmuxPresentationTasks[handle.id] == nil,
            pendingCreatedTmuxSessions[handle.id] == nil,
            borrowedTmuxConnectionStates[handle.id] == .connected,
            let hostSummary = snapshot.host(id: selection.hostID),
            let host = CommandHostResolver.resolve(hostSummary),
            Self.supportsTmuxSessionStyling(host),
            let surfaceIdentity = nativeTmuxSessionCoordinator
            .surfaceIdentity(handle: handle),
            let style = tmuxPresentationStyleProvider(surfaceIdentity)
        else { return }
        let capturedIdentity = Self.discoveredTmuxSessionIdentity(
            selection,
            hostSummary: hostSummary
        )
        let identityReader = tmuxSessionIdentityReader
        let styler = tmuxSessionStyler
        let retryDelays = deferredTmuxPresentationRetryDelays
        let superseded = drainingDeferredTmuxPresentationTasks[handle.id]
        deferredTmuxPresentationTasks[handle.id] = Task { [weak self] in
            await self?.settleSupersededTmuxPresentationTask(
                superseded,
                handleID: handle.id
            )
            // Success and exhaustion both consume the deferred marker so a
            // persistently failing session cannot re-run the ladder on every
            // later trigger. An interrupted ladder (cancellation or
            // disconnect) leaves the marker for the next eligible trigger.
            var consumesMarker = false
            var expectedIdentity = capturedIdentity
            for attempt in 0 ... retryDelays.count {
                guard let self,
                      !Task.isCancelled,
                      retainedTmuxPresentation(for: handle) === presentation,
                      borrowedTmuxConnectionStates[handle.id] == .connected,
                      nativeTmuxSessionCoordinator
                      .hasDeferredPresentationStyle(handle),
                      nativeTmuxSessionCoordinator
                      .shouldApplyPresentationStyle(handle),
                      let currentHostSummary = snapshot.host(
                          id: selection.hostID
                      ),
                      CommandHostResolver.resolve(currentHostSummary) == host
                else { break }
                do {
                    let identity: TmuxSessionIdentity
                    if let expectedIdentity {
                        identity = expectedIdentity
                    } else {
                        // Pin the first read for the whole ladder: re-reading
                        // after a failure could adopt a same-name replacement
                        // session's identity and defeat the identity check.
                        identity = try await identityReader(selection, host)
                        expectedIdentity = identity
                    }
                    try Task.checkCancellation()
                    try await styler(style, selection, identity, host)
                    consumesMarker = true
                    break
                } catch TmuxSessionStyleError.sessionChanged {
                    // The armed session is gone; retrying could only style a
                    // replacement. Give up and leave recovery to the manual
                    // action.
                    consumesMarker = !Task.isCancelled
                    break
                } catch {
                    guard attempt < retryDelays.count else {
                        consumesMarker = !Task.isCancelled
                        break
                    }
                    do {
                        try await Task.sleep(for: retryDelays[attempt])
                    } catch {
                        break
                    }
                }
            }
            // A cancelled task was already unregistered by its canceller and
            // must not remove a successor task from the map.
            guard let self, !Task.isCancelled else { return }
            deferredTmuxPresentationTasks.removeValue(forKey: handle.id)
            if consumesMarker {
                nativeTmuxSessionCoordinator
                    .markDeferredPresentationStyleApplied(handle)
            }
        }
    }

    private func reconcileCreatedTmuxSession(
        handleID: UUID,
        immediately: Bool = false
    ) {
        guard let pending = pendingCreatedTmuxSessions[handleID],
              let host = inventoryHosts[pending.selection.hostID]
              ?? snapshot.host(id: pending.selection.hostID).flatMap(
                  CommandHostResolver.resolve
              )
        else { return }
        createdSessionDiscoveryTasks.removeValue(
            forKey: handleID
        )?.cancel()
        exhaustedCreatedTmuxSessionHandles.remove(handleID)
        let discovery = tmuxSessionDiscovery
        let delays: [Duration] = immediately
            ? [.zero] + createdSessionDiscoveryDelays
            : createdSessionDiscoveryDelays
        createdSessionDiscoveryTasks[handleID] = Task { [weak self] in
            for (index, delay) in delays.enumerated() {
                do {
                    try await Task.sleep(for: delay)
                } catch {
                    return
                }
                guard let self,
                      pendingCreatedTmuxSessions[handleID] == pending
                else { return }
                let observationSequence = beginTmuxDiscoveryObservation(
                    hostID: pending.selection.hostID
                )
                let epoch = workspaceInventoryStore.tmuxRefreshEpoch(on: host)
                let probe = Task.detached(priority: .utility) {
                    await discovery(host)
                }
                let result = await withTaskCancellationHandler {
                    await probe.value
                } onCancel: {
                    probe.cancel()
                }
                guard !Task.isCancelled,
                      pendingCreatedTmuxSessions[handleID] == pending
                else { return }
                guard isCurrentTmuxDiscoveryObservation(
                    observationSequence,
                    hostID: pending.selection.hostID
                ),
                    workspaceInventoryStore.tmuxRefreshEpoch(on: host) == epoch
                else {
                    if index == delays.indices.last {
                        createdSessionDiscoveryTasks.removeValue(
                            forKey: handleID
                        )
                        exhaustedCreatedTmuxSessionHandles.insert(handleID)
                        fenceTmuxDiscoveryForCreationReconciliation(host: host)
                        return
                    }
                    continue
                }
                switch result {
                case let .success(discovered),
                     let .failure(.kwtDiscoveryFailed(discovered, _)):
                    recordTmuxDiscoveryState(
                        result,
                        hostID: pending.selection.hostID
                    )
                    let found = discovered.contains {
                        $0.name == pending.selection.name && $0.socketName == pending.selection
                            .socketName
                    }
                    let isLastAttempt = index == delays.indices.last
                    if !found, isLastAttempt {
                        exhaustedCreatedTmuxSessionHandles.insert(
                            handleID
                        )
                    }
                    let kwtUnavailable = if case .failure = result {
                        true
                    } else {
                        false
                    }
                    tmuxSessionsByHost[pending.selection.hostID] =
                        reconciledTmuxSessions(
                            discovered,
                            hostID: pending.selection.hostID,
                            preservingKwtSessions: kwtUnavailable
                        )
                    applyInventoryOverlayIfNeeded()
                    updateWorkspaceInventoryState()
                    workspaceInventoryStore.publishTmuxDiscovery(
                        result,
                        on: host,
                        epoch: epoch
                    )
                    if found {
                        applyDeferredTmuxPresentationsIfReady()
                    }
                    fenceTmuxDiscoveryForCreationReconciliation(host: host)
                    if found || isLastAttempt {
                        createdSessionDiscoveryTasks.removeValue(
                            forKey: handleID
                        )
                        return
                    }
                case let .failure(error):
                    recordTmuxDiscoveryState(
                        .failure(error),
                        hostID: pending.selection.hostID
                    )
                    applyRuntimeInventoryOverlayIfNeeded(
                        hostID: pending.selection.hostID
                    )
                    updateWorkspaceInventoryState()
                    fenceTmuxDiscoveryForCreationReconciliation(host: host)
                }
            }
            guard let self,
                  pendingCreatedTmuxSessions[handleID] == pending
            else { return }
            createdSessionDiscoveryTasks.removeValue(forKey: handleID)
            exhaustedCreatedTmuxSessionHandles.insert(handleID)
            fenceTmuxDiscoveryForCreationReconciliation(host: host)
        }
    }

    private func reconciledTmuxSessions(
        _ discovered: [DiscoveredTmuxSession],
        hostID: UUID,
        preservingKwtSessions: Bool = false
    ) -> [TmuxSessionSummary] {
        var summaries = discovered.map(\.summary)
        let pendingForHost = pendingCreatedTmuxSessions.filter {
            $0.value.selection.hostID == hostID
        }
        for (handleID, pending) in pendingForHost {
            if summaries.contains(where: {
                $0.name == pending.selection.name && $0.socketName == pending.selection.socketName
            }) {
                confirmPendingTmuxCreation(
                    handleID: handleID,
                    selection: pending.selection
                )
            } else if pending.initialCommand == nil,
                      exhaustedCreatedTmuxSessionHandles.contains(handleID),
                      endedCreatedTmuxSessionHandles.contains(handleID) {
                pendingCreatedTmuxSessions.removeValue(forKey: handleID)
                createdSessionDiscoveryTasks.removeValue(
                    forKey: handleID
                )?.cancel()
                exhaustedCreatedTmuxSessionHandles.remove(handleID)
                endedCreatedTmuxSessionHandles.remove(handleID)
            } else {
                summaries.append(TmuxSessionSummary(
                    name: pending.selection.name,
                    socketName: pending.selection.socketName,
                    managed: false,
                    windows: []
                ))
            }
        }
        if preservingKwtSessions {
            let cached = tmuxSessionsByHost[hostID]
                ?? snapshot.host(id: hostID)?.tmuxSessions ?? []
            summaries += cached.filter { session in
                session.socketName == "kwt" && !summaries.contains {
                    $0.name == session.name && $0.socketName == session.socketName
                }
            }
        }
        return summaries
    }

    private func publishCreatedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) -> Bool {
        var sessions = tmuxSessionsByHost[selection.hostID]
            ?? snapshot.host(id: selection.hostID)?.tmuxSessions
            ?? []
        guard !sessions
            .contains(where: { $0.name == selection.name && $0.socketName == selection.socketName
            }) else {
            return false
        }
        sessions.append(TmuxSessionSummary(
            name: selection.name,
            socketName: selection.socketName,
            managed: false,
            windows: []
        ))
        tmuxSessionsByHost[selection.hostID] = sessions
        applyInventoryOverlayIfNeeded()
        return true
    }

    private func removeOptimisticTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) {
        tmuxSessionsByHost[selection.hostID]?.removeAll {
            $0.name == selection.name && $0.socketName == selection.socketName
        }
        if let hostIndex = snapshot.hosts.firstIndex(where: {
            $0.id == selection.hostID
        }) {
            snapshot.hosts[hostIndex].tmuxSessions.removeAll {
                $0.name == selection.name && $0.socketName == selection.socketName
            }
        }
        applyInventoryOverlayIfNeeded()
    }

    func retryBorrowedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection
    ) {
        guard !activeBorrowedTmuxRetryRequiresConfirmation else { return }
        retryBorrowedTmuxSession(
            selection,
            confirmedPendingCreation: nil
        )
    }

    func retryBorrowedTmuxSessionAfterProfileCommandConfirmation(
        _ selection: WorkspaceTmuxSessionSelection
    ) {
        guard activeBorrowedTmuxRetryRequiresConfirmation,
              let activePending = activePendingTmuxCreation,
              Self.sameTmuxSession(
                  activePending.pending.selection,
                  selection
              )
        else { return }
        var pendingCreation = activePending.pending
        pendingCreation.commandReplayAuthorized = true
        pendingCreatedTmuxSessions[activePending.handleID] = pendingCreation
        retryBorrowedTmuxSession(
            selection,
            confirmedPendingCreation: pendingCreation
        )
    }

    private func retryBorrowedTmuxSession(
        _ selection: WorkspaceTmuxSessionSelection,
        confirmedPendingCreation: PendingTmuxSessionCreation?
    ) {
        guard activeBorrowedTmuxSelection == selection else { return }
        if let confirmedPendingCreation,
           let activePending = activePendingTmuxCreation,
           activePending.pending == confirmedPendingCreation {
            var consumedPendingCreation = confirmedPendingCreation
            consumedPendingCreation.commandReplayAuthorized = false
            pendingCreatedTmuxSessions[activePending.handleID] =
                consumedPendingCreation
        }
        let sessionConfirmedEnded = activeBorrowedTmuxHandle.map {
            confirmedEndedTmuxSessionHandles.contains($0.id)
        } == true
        let pendingCreation = confirmedPendingCreation
            ?? activeBorrowedTmuxHandle.flatMap {
                pendingCreatedTmuxSessions[$0.id]
            } ?? pendingCreatedTmuxSessions.values.first {
                Self.sameTmuxSession($0.selection, selection)
            }
        let recreateEndedNamedSession =
            sessionConfirmedEnded
                && selection.socketName == nil
                && selection.worktreeID == nil
                && selection.workspacePath == nil
        let launchMode: TmuxAttachmentLaunchMode =
            confirmedPendingCreation == nil
                ? Self.retryLaunchMode(
                    for: selection,
                    current: activeBorrowedTmuxLaunchMode,
                    sessionConfirmedEnded: sessionConfirmedEnded
                )
                : .create
        invalidateBorrowedTmuxSession(selection)
        if recreateEndedNamedSession {
            guard let handle = presentTmuxSession(
                selection,
                launchMode: .create,
                initialCommand: pendingCreation?.initialCommand,
                commandReplayAuthorized:
                pendingCreation?.commandReplayAuthorized == true
            ) else { return }
            pendingCreatedTmuxSessions[handle.id] =
                PendingTmuxSessionCreation(
                    request: pendingCreation?.request
                        ?? WorkspaceTmuxSessionCreationRequest(
                            selection: selection
                        ),
                    commandReplayAuthorized: false
                )
            _ = publishCreatedTmuxSession(selection)
            return
        }
        switch launchMode {
        case .create:
            createTmuxSession(
                pendingCreation?.request
                    ?? WorkspaceTmuxSessionCreationRequest(
                        selection: selection
                    ),
                commandReplayAuthorized:
                pendingCreation?.commandReplayAuthorized == true
            )
        case .attach, .attachOnly:
            presentTmuxSession(selection, launchMode: launchMode)
        }
    }

    static func retryLaunchMode(
        for selection: WorkspaceTmuxSessionSelection,
        current: TmuxAttachmentLaunchMode?,
        sessionConfirmedEnded: Bool
    ) -> TmuxAttachmentLaunchMode {
        if sessionConfirmedEnded, selection.workspacePath != nil {
            return .attach
        }
        return current ?? .attach
    }

    private var isApplicationActive: Bool {
        #if canImport(AppKit)
        NSApplication.shared.isActive
        #else
        true
        #endif
    }

}

// MARK: - Backend terminals

enum BackendTerminalPresentationError: LocalizedError, Equatable {
    case ended(String)
    case hostUnavailable(String)
    case hostChanged
    case routeChanged
    case operationPending(String)
    case killUnconfirmed(String)

    var errorDescription: String? {
        switch self {
        case .routeChanged:
            NativeBackendTerminalCoordinator.routeChangedReason
        case let .ended(name):
            "“\(name)” is no longer running."
        case let .hostUnavailable(host):
            "Add an SSH address for \(host) in Hosts settings."
        case .hostChanged:
            "The host's connection settings changed while Ghosthub was checking the terminal. Try again."
        case let .operationPending(name):
            "“\(name)” is currently being stopped."
        case let .killUnconfirmed(name):
            "The connection dropped before Rex confirmed killing “\(name)”."
        }
    }
}

/// Herdr Core and Rex terminals: listed per host, attached one at a time in
/// a borrowed surface. The backend owns each terminal; Ghosthub only attaches
/// and detaches.
extension WorkspaceSceneModel {
    var activeBorrowedBackendTerminalConnectionState: ConnectionState? {
        activeBackendTerminalHandle.flatMap { backendTerminalConnectionStates[$0.id] }
    }

    /// Backend terminal discovery has reported for every host that can run
    /// one, so the sidebar can trust that its rows are complete.
    private var isBackendTerminalDiscoveryComplete: Bool {
        backendTerminalDiscoveryFailuresByHost.isEmpty
            && inventoryHosts.allSatisfy { hostID, host in
                !BackendTerminalInventoryClient.supports(host)
                    || backendTerminalFreshHostIDs.contains(hostID)
            }
    }

    /// A scheduled sweep lets a slow one finish. Only an explicit refresh or
    /// a change of hosts replaces a sweep that is still running. With
    /// `rerunAfterCurrent`, a sweep that is still running is followed by
    /// another one instead of being treated as up to date.
    private func scheduleBackendTerminalDiscovery(
        restarting: Bool = false,
        rerunAfterCurrent: Bool = false
    ) {
        guard !isShutDown, herdrDiscoveryEnabled else { return }
        let targets = inventoryHosts.filter {
            BackendTerminalInventoryClient.supports($0.value)
        }
        if !restarting, backendTerminalDiscoveryTask != nil,
           targets == backendTerminalDiscoveryTargets {
            if rerunAfterCurrent {
                backendTerminalDiscoveryRerunPending = true
            }
            return
        }
        backendTerminalDiscoveryRerunPending = false
        backendTerminalDiscoveryGeneration += 1
        let generation = backendTerminalDiscoveryGeneration
        backendTerminalDiscoveryTask?.cancel()
        backendTerminalDiscoveryTargets = targets
        let discovery = backendTerminalDiscovery
        backendTerminalDiscoveryTask = Task { [weak self] in
            await withTaskGroup(
                of: (UUID, [BackendTerminalKind: BackendTerminalDiscoveryResult]).self
            ) { group in
                for (hostID, host) in targets {
                    group.addTask {
                        let probe = Task.detached(priority: .utility) {
                            await discovery(host)
                        }
                        let results = await withTaskCancellationHandler {
                            await probe.value
                        } onCancel: {
                            probe.cancel()
                        }
                        return (hostID, results)
                    }
                }
                for await (hostID, results) in group {
                    guard let self, !Task.isCancelled,
                          generation == self.backendTerminalDiscoveryGeneration
                    else {
                        group.cancelAll()
                        return
                    }
                    self.applyBackendTerminalDiscovery(results, hostID: hostID)
                }
            }
            guard let self, generation == backendTerminalDiscoveryGeneration
            else { return }
            backendTerminalDiscoveryTask = nil
            if backendTerminalDiscoveryRerunPending {
                scheduleBackendTerminalDiscovery()
            }
            updateWorkspaceInventoryState()
        }
    }

    private func applyBackendTerminalDiscovery(
        _ results: [BackendTerminalKind: BackendTerminalDiscoveryResult],
        hostID: UUID
    ) {
        var terminals: [BackendTerminalSummary] = []
        var failures: [String] = []
        noteRexAvailability(results[.rex], hostID: hostID)
        for kind in BackendTerminalKind.allCases {
            switch results[kind] {
            case let .available(found):
                terminals += found
            case let .failure(error):
                if case .cancelled = error {
                    continue
                }
                failures.append(error.localizedDescription)
                // Keep the last listing so a transient failure does not
                // empty the sidebar group.
                terminals += backendTerminalsByHost[hostID, default: []]
                    .filter { $0.kind == kind }
            case .unavailable, nil:
                break
            }
        }
        backendTerminalsByHost[hostID] = withLiveRexRow(
            withoutKilledRexSessions(terminals, hostID: hostID),
            hostID: hostID
        )
        backendTerminalFreshHostIDs.insert(hostID)
        if failures.isEmpty {
            backendTerminalDiscoveryFailuresByHost.removeValue(forKey: hostID)
        } else {
            let hostName = snapshot.host(id: hostID)?.name ?? "Unknown host"
            backendTerminalDiscoveryFailuresByHost[hostID] = failures
                .map { "\(hostName): \($0)" }
                .joined(separator: "\n")
        }
        applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
        updateWorkspaceInventoryState()
    }

    /// Drops Rex sessions that Rex confirmed killing. Rex never reuses a
    /// session ID, so a listing that still has one was read before the kill.
    private func withoutKilledRexSessions(
        _ terminals: [BackendTerminalSummary],
        hostID: UUID
    ) -> [BackendTerminalSummary] {
        terminals.filter { terminal in
            terminal.kind != .rex || !rexSessionKillCoordinator.isKilled(
                RexSessionKillCoordinator.Key(hostID: hostID, sessionID: terminal.address)
            )
        }
    }

    /// A listing tells whether the host's Rex server answers; a failed one
    /// keeps the last answer.
    private func noteRexAvailability(_ result: BackendTerminalDiscoveryResult?, hostID: UUID) {
        switch result {
        case .available: rexAvailabilityByHost[hostID] = true
        case .unavailable, nil: rexAvailabilityByHost[hostID] = false
        case .failure: break
        }
    }

    /// Replaces one backend's rows on a host and keeps the other backends'.
    private func replaceBackendTerminals(
        _ found: [BackendTerminalSummary],
        kind: BackendTerminalKind,
        hostID: UUID
    ) {
        let current = backendTerminalsByHost[hostID]
            ?? snapshot.host(id: hostID)?.backendTerminals ?? []
        backendTerminalsByHost[hostID] = withLiveRexRow(
            withoutKilledRexSessions(
                BackendTerminalKind.allCases.flatMap { each in
                    each == kind ? found : current.filter { $0.kind == each }
                },
                hostID: hostID
            ),
            hostID: hostID
        )
        applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
        updateWorkspaceInventoryState()
    }

    /// Shows the open Rex window's row as its live view has it, so the
    /// sidebar follows the focused pane without waiting for the next
    /// listing, and a listing read before a change cannot undo it.
    private func withLiveRexRow(
        _ terminals: [BackendTerminalSummary],
        hostID: UUID
    ) -> [BackendTerminalSummary] {
        guard let window = activeRexWindow, !window.isStopped,
              window.selection.hostID == hostID, let row = window.row
        else { return terminals }
        return terminals.map { $0.kind == row.kind && $0.address == row.address ? row : $0 }
    }

    private func showLiveRexRow(hostID: UUID) {
        let current = backendTerminalsByHost[hostID]
            ?? snapshot.host(id: hostID)?.backendTerminals ?? []
        let updated = withLiveRexRow(current, hostID: hostID)
        guard updated != current else { return }
        backendTerminalsByHost[hostID] = updated
        applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
        updateWorkspaceInventoryState()
    }

    func prepareActiveBackendTerminalSurface() {
        guard !isShutDown, let handle = activeBackendTerminalHandle else { return }
        _ = nativeBackendTerminalCoordinator.surface(handle: handle)
    }

    /// Opens a shell in a new Rex window on the host, then lists the host's
    /// Rex windows again so the new one can be opened like any listed one.
    /// Navigating elsewhere first cancels it: before the request, nothing is
    /// created; after it, the window is listed but not returned to open. A
    /// host removed or changed while its connection opens gets nothing.
    func createRexWindow(
        _ request: RexWindowRequest,
        hostID: UUID
    ) async throws -> WorkspaceBackendTerminalSelection {
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        func requireNoNavigation() throws {
            try Task.checkCancellation()
            try requireActiveScene(activityGeneration)
            guard navigationRevision == userNavigationRevision else {
                throw CancellationError()
            }
        }
        guard let hostSummary = snapshot.host(id: hostID) else {
            throw BackendTerminalCommandError.unavailable(.rex)
        }
        guard let host = CommandHostResolver.resolve(hostSummary) else {
            throw BackendTerminalPresentationError.hostUnavailable(hostSummary.name)
        }
        let connection = await herdrConnectionSnapshot(on: host)
        try requireNoNavigation()
        guard snapshot.host(id: hostID).flatMap(CommandHostResolver.resolve) == host else {
            throw BackendTerminalPresentationError.hostChanged
        }
        let result = await rexWindowCreation(host, request, connection.arguments)
        if case let .failure(.commandFailed(_, status, stderr)) = result,
           SSHConnectionFailure.indicatesUnusableConnection(status: status, output: stderr) {
            await connection.invalidate()
        }
        let created = try result.get()
        let selection = WorkspaceBackendTerminalSelection(
            hostID: hostID, kind: .rex, address: created.sessionID
        )
        // A sweep still running may have listed the host before the window
        // existed, and would replace the listing below with one without it.
        if backendTerminalDiscoveryTask != nil {
            scheduleBackendTerminalDiscovery(restarting: true)
        }
        // List the new window even if the user moved on, so its row shows.
        _ = try await validatedBackendTerminal(
            selection, title: request.label ?? selection.address, on: host
        )
        try requireNoNavigation()
        return selection
    }

    /// A new window beside the shown Rex window: in its session, with a
    /// shell in its focused pane's directory.
    var newRexWindowRequest: (hostID: UUID, request: RexWindowRequest)? {
        guard let window = shownRexWindow, let request = window.newWindowRequest
        else { return nil }
        return (window.selection.hostID, request)
    }

    /// Opens a listed terminal once the backend confirms, over the SSH
    /// connection the attach will use, that the terminal still exists. The
    /// current view stays until then, so a failed open leaves it in place.
    func openBackendTerminal(
        _ selection: WorkspaceBackendTerminalSelection
    ) async throws {
        try Task.checkCancellation()
        let activityGeneration = try captureSceneActivity()
        let navigationRevision = userNavigationRevision
        guard let hostSummary = snapshot.host(id: selection.hostID),
              let terminal = hostSummary.backendTerminals.first(where: {
                  $0.matches(selection)
              })
        else {
            throw BackendTerminalPresentationError.ended(selection.address)
        }
        guard let host = CommandHostResolver.resolve(hostSummary) else {
            throw BackendTerminalPresentationError.hostUnavailable(hostSummary.name)
        }
        if activeBackendTerminalSelection == selection,
           let handle = activeBackendTerminalHandle,
           !isBackendTerminalClosed(handle) {
            // Reselected while another open was checking: take input again.
            backendTerminalPresentationValidationID = nil
            setBackendTerminalKeyboardSuspended(false, handle: handle)
            requestBackendTerminalKeyboardFocus(handle)
            releaseSessionsAfterSessionCheck()
            return
        }
        cancelPendingTmuxPreviewActivations()
        // The current terminal stays visible while the new one is checked,
        // but it must not take the keystrokes meant for the new one.
        let validationID = UUID()
        backendTerminalPresentationValidationID = validationID
        holdSessionsForSessionCheck()
        defer {
            if backendTerminalPresentationValidationID == validationID {
                backendTerminalPresentationValidationID = nil
                releaseSessionsAfterSessionCheck()
            }
        }
        let validated = try await validatedBackendTerminal(
            selection, title: terminal.title, on: host
        )
        try requireActiveScene(activityGeneration)
        guard navigationRevision == userNavigationRevision else {
            throw CancellationError()
        }
        cancelPendingRestoration()
        backendTerminalReconnectSupervisor.cancel()
        pausedBackendTerminalReconnect = nil
        presentBackendTerminal(selection, host: host, validated: validated)
    }

    private func resumePausedBackendTerminalReconnect() {
        guard !isCheckingSessionPresentation,
              let paused = pausedBackendTerminalReconnect
        else { return }
        pausedBackendTerminalReconnect = nil
        guard activeBackendTerminalSelection == paused,
              !backendTerminalReconnectSupervisor.isRunning,
              let host = snapshot.host(id: paused.hostID)
              .flatMap(CommandHostResolver.resolve)
        else { return }
        startBackendTerminalReconnect(paused, host: host, afterDelay: false)
    }

    /// Lists `selection`'s backend over a frozen SSH connection and returns
    /// that connection when the terminal is still there.
    private func validatedBackendTerminal(
        _ selection: WorkspaceBackendTerminalSelection,
        title: String,
        on host: CommandHost,
        requiredRoute: String? = nil
    ) async throws -> SSHConnectionArgumentsSnapshot {
        let connection = await herdrConnectionSnapshot(on: host)
        // Another machine's listing says nothing about this terminal.
        if let requiredRoute, let route = connection.routeIdentity,
           route != requiredRoute {
            throw BackendTerminalPresentationError.routeChanged
        }
        let result = await backendTerminalValidationDiscovery(
            host, selection.kind, connection.arguments
        )
        if case let .failure(.commandFailed(_, status, stderr)) = result,
           SSHConnectionFailure.indicatesUnusableConnection(
               status: status,
               output: stderr
           ) {
            await connection.invalidate()
        }
        try Task.checkCancellation()
        guard !isShutDown,
              snapshot.host(id: selection.hostID)
              .flatMap(CommandHostResolver.resolve) == host
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        if selection.kind == .rex {
            noteRexAvailability(result, hostID: selection.hostID)
        }
        switch result {
        case let .available(terminals):
            // A session killed while this listing was read is gone.
            let listed = withoutKilledRexSessions(terminals, hostID: selection.hostID)
            replaceBackendTerminals(
                listed, kind: selection.kind, hostID: selection.hostID
            )
            guard listed.contains(where: { $0.matches(selection) }) else {
                throw BackendTerminalPresentationError.ended(title)
            }
            return connection
        case .unavailable:
            if selection.kind == .rex {
                // A Rex server that is not running has no sessions to offer.
                replaceBackendTerminals([], kind: .rex, hostID: selection.hostID)
            }
            throw BackendTerminalCommandError.unavailable(selection.kind)
        case .failure(.cancelled):
            throw CancellationError()
        case let .failure(error):
            throw error
        }
    }

    /// Keeps the window's restoration pending until the terminal is
    /// confirmed and presented. A transient failure lists the host again and
    /// retries; a terminal that ended gives up on the saved terminal.
    private func beginBackendTerminalRestoration(
        selection resolvedSelection: WorkspaceSelection,
        terminal: WorkspaceBackendTerminalSelection,
        expectedState: WorkspaceWindowState
    ) {
        guard backendTerminalRestorationTask == nil,
              let host = snapshot.host(id: terminal.hostID)
              .flatMap(CommandHostResolver.resolve)
        else { return }
        backendTerminalRestorationTask = Task { [weak self] in
            guard let self else { return }
            let validated: SSHConnectionArgumentsSnapshot
            do {
                validated = try await validatedBackendTerminal(
                    terminal, title: terminal.address, on: host
                )
            } catch is CancellationError {
                return
            } catch BackendTerminalPresentationError.ended,
                BackendTerminalCommandError.unavailable {
                finishBackendTerminalRestoration(expectedState) {
                    cancelPendingRestoration()
                }
                return
            } catch {
                finishBackendTerminalRestoration(expectedState) {
                    backendTerminalFreshHostIDs.remove(terminal.hostID)
                    scheduleBackendTerminalDiscovery(rerunAfterCurrent: true)
                }
                return
            }
            guard !Task.isCancelled else { return }
            finishBackendTerminalRestoration(expectedState) {
                applyRestoredSelection(resolvedSelection)
                presentBackendTerminal(terminal, host: host, validated: validated)
                pendingRestoration = nil
                pendingRestorationLaunchIntent = nil
                isWorkspaceRestorationPending = false
                suppressesAutomaticWorktreeSessionOpen = false
            }
        }
    }

    private func finishBackendTerminalRestoration(
        _ expectedState: WorkspaceWindowState,
        _ finish: () -> Void
    ) {
        backendTerminalRestorationTask = nil
        guard !isShutDown, pendingRestoration == expectedState else { return }
        finish()
    }

    private func presentBackendTerminal(
        _ selection: WorkspaceBackendTerminalSelection,
        host: CommandHost,
        validated: SSHConnectionArgumentsSnapshot
    ) {
        guard !isShutDown else { return }
        if activeBackendTerminalSelection == selection,
           let handle = activeBackendTerminalHandle,
           !isBackendTerminalClosed(handle) {
            return
        }
        if let activeTmux = activeBorrowedTmuxSelection {
            hideBorrowedTmuxSession(activeTmux)
        }
        if let activeHerdr = activeBorrowedHerdrSelection {
            closeBorrowedHerdrSession(activeHerdr)
        }
        if let activeZellij = activeBorrowedZellijSelection {
            closeBorrowedZellijSession(activeZellij)
        }
        closeActiveT3Thread()
        if let active = activeBackendTerminalSelection, active != selection {
            closeBackendTerminal(active)
        }
        if let handle = activeBackendTerminalHandle, isBackendTerminalClosed(handle) {
            // Reattaching replaces the closed client with a fresh one.
            detachBackendTerminal(selection)
            backendTerminalConnectionStates.removeValue(forKey: handle.id)
        }
        let handle = selection.showsWindow
            ? openRexWindow(selection, host: host, validated: validated)
            : nativeBackendTerminalCoordinator.attach(
                selection, host: host, validated: validated
            )
        activeBackendTerminalSelection = selection
        activeBackendTerminalHandle = handle
        activeBackendTerminalRouteIdentity = validated.routeIdentity
        clearBackendTerminalRecovery()
        backendTerminalConnectionStates[handle.id] = .connecting
    }

    func closeBackendTerminal(_ selection: WorkspaceBackendTerminalSelection) {
        guard activeBackendTerminalSelection == selection else { return }
        backendTerminalReconnectSupervisor.cancel()
        pausedBackendTerminalReconnect = nil
        if let handle = activeBackendTerminalHandle {
            backendTerminalConnectionStates.removeValue(forKey: handle.id)
        }
        activeBackendTerminalSelection = nil
        activeBackendTerminalHandle = nil
        activeBackendTerminalRouteIdentity = nil
        clearBackendTerminalRecovery()
        detachBackendTerminal(selection)
    }

    /// Cmd-W cancels every open still checking its target, whatever its
    /// session type, so none replaces the view after the close. Closing a
    /// view to switch sessions does not call this.
    func cancelPendingSessionOpens() {
        userNavigationRevision &+= 1
        cancelPendingHerdrShortcutNavigation()
        cancelPendingBackendTerminalShortcutNavigation()
        invalidateZellijPresentationIntent()
    }

    /// A Herdr session, Zellij session, or backend terminal open is
    /// checking its target before it replaces the view on screen.
    var isCheckingSessionPresentation: Bool {
        herdrPresentationValidationID != nil
            || backendTerminalPresentationValidationID != nil
            || zellijPresentationTask != nil
    }

    private func endSessionChecksSupersededByNavigation() {
        guard !isShutDown else { return }
        herdrPresentationValidationID = nil
        backendTerminalPresentationValidationID = nil
        invalidateZellijPresentationIntent()
    }

    struct SessionCheckHold {
        var tmux: [BorrowedTmuxSessionHandle] = []
        var herdr: [BorrowedHerdrSessionHandle] = []
        var zellij: [BorrowedZellijSessionHandle] = []
        var backendTerminals: [BorrowedBackendTerminalHandle] = []
        /// The navigation the latest check began from. Focus returns to a
        /// held view only if the user has not navigated since.
        var navigationRevision: UInt64 = 0
    }

    /// Keeps the current view on screen during another session's check, but
    /// stops it taking keystrokes and holds the backend terminal reconnect,
    /// which would otherwise replace it with a view that takes input.
    func holdSessionsForSessionCheck() {
        if backendTerminalReconnectSupervisor.isRunning,
           let active = activeBackendTerminalSelection {
            backendTerminalReconnectSupervisor.cancel()
            pausedBackendTerminalReconnect = active
        }
        sessionCheckHold.navigationRevision = userNavigationRevision
        if let handle = activeBorrowedTmuxHandle {
            sessionCheckHold.tmux.append(handle)
            nativeTmuxSessionCoordinator.setKeyboardInteractionSuspended(true, handle: handle)
        }
        if let handle = activeBorrowedHerdrHandle {
            sessionCheckHold.herdr.append(handle)
            nativeHerdrSessionCoordinator.setKeyboardInteractionSuspended(true, handle: handle)
        }
        if let handle = activeBorrowedZellijHandle {
            sessionCheckHold.zellij.append(handle)
            nativeZellijSessionCoordinator.setKeyboardInteractionSuspended(true, handle: handle)
        }
        if let handle = activeBackendTerminalHandle {
            sessionCheckHold.backendTerminals.append(handle)
            setBackendTerminalKeyboardSuspended(true, handle: handle)
        }
        workspaceWindow?.makeFirstResponder(nil)
    }

    /// Gives input and the reconnect back once no session check remains. A
    /// held view still on screen takes keyboard focus again, unless the user
    /// navigated or put focus somewhere else while the check ran.
    func releaseSessionsAfterSessionCheck() {
        guard !isCheckingSessionPresentation else { return }
        let hold = sessionCheckHold
        sessionCheckHold = SessionCheckHold()
        for handle in hold.tmux {
            nativeTmuxSessionCoordinator.setKeyboardInteractionSuspended(false, handle: handle)
        }
        for handle in hold.herdr {
            nativeHerdrSessionCoordinator.setKeyboardInteractionSuspended(false, handle: handle)
        }
        for handle in hold.zellij {
            nativeZellijSessionCoordinator.setKeyboardInteractionSuspended(false, handle: handle)
        }
        for handle in hold.backendTerminals {
            setBackendTerminalKeyboardSuspended(false, handle: handle)
        }
        if hold.navigationRevision == userNavigationRevision,
           let window = workspaceWindow, window.firstResponder === window {
            if let handle = activeBorrowedTmuxHandle, hold.tmux.contains(handle) {
                nativeTmuxSessionCoordinator.requestKeyboardFocus(handle: handle)
            } else if let handle = activeBorrowedHerdrHandle, hold.herdr.contains(handle) {
                nativeHerdrSessionCoordinator.requestKeyboardFocus(handle: handle)
            } else if let handle = activeBorrowedZellijHandle, hold.zellij.contains(handle) {
                nativeZellijSessionCoordinator.requestKeyboardFocus(handle: handle)
            } else if let handle = activeBackendTerminalHandle,
                      hold.backendTerminals.contains(handle) {
                requestBackendTerminalKeyboardFocus(handle)
            }
        }
        resumePausedBackendTerminalReconnect()
    }

    /// Withdraws this terminal's approval request so it cannot block a
    /// request from another session.
    private func clearBackendTerminalRecovery() {
        activeBackendTerminalRecoveryState = nil
        if let request = backendTerminalRecoveryRequest,
           sessionConnectionRecoveryRequest == request {
            sessionConnectionRecoveryRequest = nil
        }
        backendTerminalRecoveryRequest = nil
    }

    private func closeActiveBackendTerminal() {
        if let active = activeBackendTerminalSelection {
            closeBackendTerminal(active)
        }
        closeActiveT3Thread()
    }

    /// Reattaches when the terminal still exists on the route it was opened
    /// over. A terminal that the backend no longer lists has ended, so its
    /// presentation closes.
    func reconnectBackendTerminal(_ selection: WorkspaceBackendTerminalSelection) {
        guard activeBackendTerminalSelection == selection,
              let host = snapshot.host(id: selection.hostID)
              .flatMap(CommandHostResolver.resolve)
        else { return }
        if backendTerminalReconnectSupervisor.isRunning {
            backendTerminalReconnectSupervisor.reconnectNow()
            return
        }
        startBackendTerminalReconnect(selection, host: host, afterDelay: false)
    }

    func reconnectActiveBackendTerminalNow() {
        if let active = activeBackendTerminalSelection {
            reconnectBackendTerminal(active)
        }
    }

    private func startBackendTerminalReconnect(
        _ selection: WorkspaceBackendTerminalSelection,
        host: CommandHost,
        afterDelay: Bool
    ) {
        if isCheckingSessionPresentation {
            pausedBackendTerminalReconnect = selection
            return
        }
        if host.isRemote {
            activeBackendTerminalRecoveryState = .reconnecting(
                message: "Waiting for \(hostName(for: selection.hostID)). "
                    + "Ghosthub will reconnect automatically."
            )
        }
        backendTerminalReconnectSupervisor.isWaitingForAuthentication = { [weak self] in
            self?.isWaitingForSSHBrowserAuthentication(on: host) == true
        }
        let attempt: SessionReconnectSupervisor.Attempt = { [weak self] in
            await self?.attemptBackendTerminalReconnect(selection, host: host) ?? .stop
        }
        if afterDelay {
            backendTerminalReconnectSupervisor.startAfterDelay(attempt: attempt)
        } else {
            backendTerminalReconnectSupervisor.start(attempt: attempt)
        }
    }

    private func attemptBackendTerminalReconnect(
        _ selection: WorkspaceBackendTerminalSelection,
        host: CommandHost
    ) async -> SessionReconnectDecision {
        guard activeBackendTerminalSelection == selection else { return .stop }
        guard canAttachToDisplay else { return .retry }
        let openedRoute = activeBackendTerminalRouteIdentity
        let validated: SSHConnectionArgumentsSnapshot
        do {
            validated = try await validatedBackendTerminal(
                selection, title: selection.address, on: host,
                requiredRoute: openedRoute
            )
        } catch BackendTerminalPresentationError.ended,
            BackendTerminalCommandError.unavailable {
            closeBackendTerminal(selection)
            return .stop
        } catch BackendTerminalPresentationError.hostChanged,
            BackendTerminalPresentationError.routeChanged {
            failActiveBackendTerminal(NativeBackendTerminalCoordinator.routeChangedReason)
            return .stop
        } catch is CancellationError {
            return .stop
        } catch BackendTerminalCommandError.cancelled {
            return .retry
        } catch let BackendTerminalCommandError.commandFailed(_, status, stderr)
            where status == 255 && host.isRemote {
            return backendTerminalRecoveryDecision(
                SSHConnectionFailure.classify(status: status, output: stderr),
                hostID: selection.hostID
            )
        } catch {
            failActiveBackendTerminal(error.localizedDescription)
            return .stop
        }
        guard activeBackendTerminalSelection == selection else { return .stop }
        if let openedRoute, validated.routeIdentity != openedRoute {
            failActiveBackendTerminal(NativeBackendTerminalCoordinator.routeChangedReason)
            return .stop
        }
        presentBackendTerminal(selection, host: host, validated: validated)
        return .stop
    }

    /// Only a transport failure retries by itself. A prompt waits for the
    /// user to review the connection; a changed host key or configuration
    /// waits for the user to fix it.
    private func backendTerminalRecoveryDecision(
        _ classification: SSHConnectionFailure.Classification,
        hostID: UUID
    ) -> SessionReconnectDecision {
        let diagnostic = classification.diagnostic
        switch classification.kind {
        case .transport:
            activeBackendTerminalRecoveryState = .reconnecting(
                message: diagnostic.summary + " Ghosthub will reconnect automatically."
            )
            return .retry
        case .authenticationRequired, .hostKeyReviewRequired:
            let message = diagnostic.summary + " " + diagnostic.recoverySuggestion
            activeBackendTerminalRecoveryState = .needsAttention(
                message: message, canReviewConnection: true
            )
            if sessionConnectionRecoveryRequest == nil
                || sessionConnectionRecoveryRequest == backendTerminalRecoveryRequest {
                let request = SessionConnectionRecoveryRequest(
                    hostID: hostID, message: message
                )
                backendTerminalRecoveryRequest = request
                sessionConnectionRecoveryRequest = request
            }
            return .stop
        case .hostKeyChanged, .configurationChanged:
            clearBackendTerminalRecovery()
            activeBackendTerminalRecoveryState = .needsAttention(
                message: diagnostic.summary + " " + diagnostic.recoverySuggestion,
                canReviewConnection: false
            )
            return .stop
        }
    }

    /// Resumes after the user approved the connection that a reconnect
    /// stopped for.
    func resumeBackendTerminalReconnectAfterSSHRecovery(
        _ request: SessionConnectionRecoveryRequest
    ) -> Bool {
        guard case .needsAttention(_, true) = activeBackendTerminalRecoveryState,
              sessionConnectionRecoveryRequest == request,
              let selection = activeBackendTerminalSelection,
              selection.hostID == request.hostID,
              let host = snapshot.host(id: selection.hostID)
              .flatMap(CommandHostResolver.resolve)
        else { return false }
        clearBackendTerminalRecovery()
        startBackendTerminalReconnect(selection, host: host, afterDelay: false)
        return true
    }

    private func failActiveBackendTerminal(_ reason: String) {
        clearBackendTerminalRecovery()
        guard let handle = activeBackendTerminalHandle else { return }
        backendTerminalConnectionStates[handle.id] = .disconnected(reason: reason)
    }

    /// A lost connection or a terminal view that could not be created yet
    /// reconnects by itself. When the attach client exits otherwise, the
    /// host is listed once: a terminal it no longer lists has ended, so its
    /// view closes. A terminal still listed, a failed launch, and a failed
    /// listing stay as they are until the user retries.
    private func nativeBackendTerminalStateChanged(
        handle: BorrowedBackendTerminalHandle,
        state: ConnectionState
    ) {
        guard activeBackendTerminalHandle == handle else { return }
        backendTerminalConnectionStates[handle.id] = state
        if state == .connected {
            clearBackendTerminalRecovery()
        }
        guard case .disconnected = state,
              let selection = activeBackendTerminalSelection,
              let host = snapshot.host(id: handle.hostID)
              .flatMap(CommandHostResolver.resolve)
        else { return }
        if nativeBackendTerminalCoordinator.reconnectsAutomatically(handle) {
            startBackendTerminalReconnect(selection, host: host, afterDelay: true)
        } else {
            switch nativeBackendTerminalCoordinator.attachmentClosure(handle) {
            case .detached, .processExited:
                closeBackendTerminalIfEnded(handle, host: host)
            default:
                break
            }
        }
    }

    /// The attach client exits 0 both when its program ends and when it
    /// detaches, so only the backend's listing tells them apart.
    private func closeBackendTerminalIfEnded(
        _ handle: BorrowedBackendTerminalHandle,
        host: CommandHost
    ) {
        let selection = handle.selection
        let openedRoute = activeBackendTerminalRouteIdentity
        Task { [weak self] in
            do {
                _ = try await self?.validatedBackendTerminal(
                    selection, title: selection.address, on: host, requiredRoute: openedRoute
                )
            } catch BackendTerminalPresentationError.ended {
                guard let self, activeBackendTerminalHandle == handle,
                      isBackendTerminalClosed(handle)
                else { return }
                closeBackendTerminal(selection)
            } catch {
                // Reconnect stays for the user.
            }
        }
    }

    // MARK: Rex windows

    /// The Rex session (or Herdr desktop tab) on screen once its first view
    /// has arrived. For Rex, stays non-nil even when the session has 0 windows.
    var shownRexWindow: RexWindowPresentation? {
        guard let window = activeRexWindow, !window.isStopped, window.hasReceivedView,
              activeBackendTerminalHandle?.selection == window.selection
        else { return nil }
        return window
    }

    /// Moves focus between the shown Rex window's panes. False when no Rex
    /// window is shown or no pane lies that way, so the key reaches the
    /// terminal.
    func moveRexPaneFocus(_ move: TerminalSplitFocusMove) -> Bool {
        shownRexWindow?.moveFocus(move) == true
    }

    /// Runs a pane command on the shown Rex window, if there is one with a
    /// pane layout. A command that changes the layout needs an editable layout
    /// (excludes Herdr Core and windowless Rex sessions).
    func withShownRexWindow(
        changingLayout: Bool = true,
        _ command: (RexWindowPresentation) -> Void
    ) -> Bool {
        guard let window = shownRexWindow,
              window.hasPaneLayout,
              !changingLayout || window.isLayoutEditable
        else {
            return false
        }
        command(window)
        return true
    }

    /// Asks to close the shown Rex window's focused pane.
    func requestRexPaneClose() -> Bool {
        guard let window = shownRexWindow, window.isLayoutEditable,
              let blockID = window.focusedPaneID
        else {
            return false
        }
        window.onCloseRequested?(blockID)
        return true
    }

    func confirmRexPaneClose(_ request: RexPaneCloseRequest) {
        if rexPaneCloseRequest == request {
            rexPaneCloseRequest = nil
        }
        guard activeBackendTerminalHandle?.id == request.windowHandleID else { return }
        activeRexWindow?.closePane(request.blockID)
    }

    /// Whether the terminal's attach client, or a Rex window's control
    /// channel, has closed, so presenting it again starts a new one.
    private func isBackendTerminalClosed(_ handle: BorrowedBackendTerminalHandle) -> Bool {
        guard handle.selection.showsWindow else {
            return nativeBackendTerminalCoordinator.attachmentClosure(handle) != nil
        }
        guard activeBackendTerminalHandle == handle else { return true }
        if rexWindowLaunchTask != nil {
            return false
        }
        return activeRexWindow?.isStopped ?? true
    }

    private func detachBackendTerminal(_ selection: WorkspaceBackendTerminalSelection) {
        if selection.showsWindow {
            stopRexWindow()
        } else {
            nativeBackendTerminalCoordinator.detach(selection)
        }
    }

    private func setBackendTerminalKeyboardSuspended(
        _ suspended: Bool,
        handle: BorrowedBackendTerminalHandle
    ) {
        if handle.selection.showsWindow {
            if activeBackendTerminalHandle == handle {
                activeRexWindow?.setKeyboardInteractionSuspended(suspended)
            }
        } else {
            nativeBackendTerminalCoordinator.setKeyboardInteractionSuspended(
                suspended, handle: handle
            )
        }
    }

    private func requestBackendTerminalKeyboardFocus(_ handle: BorrowedBackendTerminalHandle) {
        if handle.selection.showsWindow {
            if activeBackendTerminalHandle == handle {
                activeRexWindow?.requestKeyboardFocus()
            }
        } else {
            nativeBackendTerminalCoordinator.requestKeyboardFocus(handle: handle)
        }
    }

    private func stopRexWindow() {
        let wasLiveRexSession = activeRexWindow.map {
            !$0.isStopped && $0.isRexSession && $0.hasReceivedView
        } ?? false
        rexWindowLaunchTask?.cancel()
        rexWindowLaunchTask = nil
        activeRexWindow?.stop()
        activeRexWindow = nil
        rexPaneCloseRequest = nil
        if wasLiveRexSession {
            // The sidebar row followed the live view until now. List again,
            // dropping any sweep read while the view was open, so the row
            // does not go back to an older status.
            scheduleBackendTerminalDiscovery(restarting: true)
        }
    }

    /// Starts showing a Rex window. The returned handle stands for the
    /// window; its state follows the window's control channel.
    private func openRexWindow(
        _ selection: WorkspaceBackendTerminalSelection,
        host: CommandHost,
        validated: SSHConnectionArgumentsSnapshot
    ) -> BorrowedBackendTerminalHandle {
        stopRexWindow()
        let handle = BorrowedBackendTerminalHandle(
            id: UUID(), selection: selection, surfaceID: UUID()
        )
        rexWindowLaunchTask = Task { [weak self] in
            await self?.launchRexWindow(handle, host: host, validated: validated)
        }
        return handle
    }

    private func launchRexWindow(
        _ handle: BorrowedBackendTerminalHandle,
        host: CommandHost,
        validated: SSHConnectionArgumentsSnapshot
    ) async {
        var sshConnection: KwtSSHConnection?
        do {
            var arguments: [String] = []
            if case let .ssh(info) = host {
                let connection = try await acquirePresentationSSHConnection(
                    hostID: handle.hostID, info: info
                )
                sshConnection = connection
                arguments = try await connection.snapshot(validating: validated).arguments
            }
            let provider = backendTerminalExecutableProvider
            let kind = handle.selection.kind
            let path = try await BlockingTask.run(priority: .userInitiated) { [arguments] in
                provider(kind, host, arguments)
            }.get()
            try await sshConnection?.activateSessionReservation()
            try Task.checkCancellation()
            guard !isShutDown, activeBackendTerminalHandle == handle else {
                throw CancellationError()
            }
            let address = handle.selection.address
            let command = try BackendTerminalAttachmentInfo(
                terminal: BackendTerminalSummary(kind: kind, address: address),
                host: host
            ).controlCommand(executablePath: path, sshConnectionArguments: arguments)
            let channel = switch kind {
            case .rex:
                try rexControlChannelFactory(command)
            case .herdrCore:
                try herdrTabChannelFactory(address, command) { [arguments] in
                    await BlockingTask.run(priority: .userInitiated) {
                        BackendTerminalInventoryClient().herdrCoreListing(
                            on: host, sshConnectionArguments: arguments
                        )
                    }
                }
            }
            let presentation = RexWindowPresentation(
                selection: handle.selection,
                host: host,
                validated: validated,
                channel: channel,
                coordinator: makeRexPaneCoordinator(),
                sshConnection: sshConnection
            )
            sshConnection = nil
            observeRexWindow(presentation, handle: handle, host: host)
            activeRexWindow = presentation
            rexWindowLaunchTask = nil
            if sessionCheckHold.backendTerminals.contains(handle) {
                presentation.setKeyboardInteractionSuspended(true)
            }
        } catch {
            let commandError = error as? BackendTerminalCommandError
            if commandError?.leftConnectionUnusable == true {
                await sshConnection?.invalidate()
            }
            try? await sshConnection?.release()
            guard !(error is CancellationError), activeBackendTerminalHandle == handle else {
                return
            }
            rexWindowLaunchTask = nil
            rexWindowFailed(
                handle,
                host: host,
                reason: error.localizedDescription,
                retryable: SSHConnectionFailure.retryableTransportFailure(error) != nil
                    || host.isRemote && commandError?.isDroppedConnection == true
            )
        }
    }

    private func observeRexWindow(
        _ presentation: RexWindowPresentation,
        handle: BorrowedBackendTerminalHandle,
        host: CommandHost
    ) {
        presentation.onChange = { [weak self] in
            guard let self, activeBackendTerminalHandle == handle else { return }
            showLiveRexRow(hostID: handle.hostID)
            if backendTerminalConnectionStates[handle.id] != .connected {
                backendTerminalConnectionStates[handle.id] = .connected
                clearBackendTerminalRecovery()
            }
            acknowledgeShownRexAgentTurn()
        }
        presentation.onWindowClosed = { [weak self] in
            guard let self, activeBackendTerminalHandle == handle else { return }
            closeBackendTerminal(handle.selection)
            listBackendTerminalsAgain(hostID: handle.hostID)
        }
        presentation.onChannelFailed = { [weak self, weak presentation] message in
            guard let self, activeBackendTerminalHandle == handle else { return }
            if presentation?.hasReceivedView == true {
                // The sidebar row followed the live view until the channel
                // dropped. Drop any sweep read before then, as closing the
                // view does. A reconnect that never showed a view does not
                // restart the sweep, so a host that is down cannot keep
                // restarting it.
                scheduleBackendTerminalDiscovery(restarting: true)
            }
            rexWindowFailed(handle, host: host, reason: message, retryable: host.isRemote)
        }
        presentation.onCloseRequested = { [weak self, weak presentation] blockID in
            guard let self, let presentation, activeBackendTerminalHandle == handle else {
                return
            }
            rexPaneCloseRequest = RexPaneCloseRequest(
                windowHandleID: handle.id,
                blockID: blockID,
                title: presentation.title(ofPane: blockID)
            )
        }
    }

    /// A lost SSH connection reconnects by itself; any other failure waits
    /// for Retry.
    private func rexWindowFailed(
        _ handle: BorrowedBackendTerminalHandle,
        host: CommandHost,
        reason: String,
        retryable: Bool
    ) {
        backendTerminalConnectionStates[handle.id] = .disconnected(reason: reason)
        if retryable {
            startBackendTerminalReconnect(handle.selection, host: host, afterDelay: true)
        }
    }

    private func makeRexPaneCoordinator() -> NativeBackendTerminalCoordinator {
        NativeBackendTerminalCoordinator(
            terminalCoordinator: backendTerminalSurfaceStore ?? terminalCoordinator,
            executableProvider: backendTerminalExecutableProvider,
            previewConnectionProvider: previewSSHConnectionProvider,
            remoteConnectionProvider: { [weak self] hostID, info in
                guard let self else { throw CancellationError() }
                return try await acquirePresentationSSHConnection(
                    hostID: hostID,
                    info: info
                )
            }
        )
    }

    func borrowedBackendTerminalView(
        host: HostSummary,
        terminal: WorkspaceBackendTerminalSelection,
        defersTerminalResize: Bool,
        onReconnectNow: @escaping () -> Void = {},
        onReviewConnection: @escaping () -> Void = {}
    ) -> AnyView? {
        guard CommandHostResolver.resolve(host) != nil else {
            return AnyView(
                ContentUnavailableView(
                    "SSH unavailable",
                    systemImage: "network.slash",
                    description: Text(
                        "Add an SSH address for \(host.name) in Hosts settings."
                    )
                )
            )
        }
        guard activeBackendTerminalSelection == terminal,
              let handle = activeBackendTerminalHandle
        else { return nil }
        let title = host.backendTerminals.first { $0.matches(terminal) }?.title
            ?? terminal.address
        let session = BorrowedSessionView(
            sessionName: title,
            disconnectedMessage: "The terminal disconnected.",
            hostName: host.name,
            isRemoteHost: host.kind == .remote,
            connectionState: backendTerminalConnectionStates[handle.id],
            recoveryState: activeBackendTerminalRecoveryState,
            attachmentClosure:
            nativeBackendTerminalCoordinator.attachmentClosure(handle),
            defersTerminalResize: defersTerminalResize,
            surface: { [weak self] in
                self?.nativeBackendTerminalCoordinator.surface(handle: handle)
            },
            onCloseRequest: { [weak self] in
                guard let self else { return }
                NotificationCenter.default.post(
                    name: .ghosthubCloseTab,
                    object: self
                )
            },
            onRetryRequest: { [weak self] in
                self?.reconnectBackendTerminal(terminal)
            },
            onReconnectNow: onReconnectNow,
            onReviewConnection: onReviewConnection,
            onHostSettingsRequest: { [weak self] in
                SettingsStore.shared.selectedDomain = .hosts
                self?.isSettingsPresented = true
            }
        )
        guard terminal.showsWindow else { return AnyView(session) }
        let window = backendTerminalConnectionStates[handle.id] == .connected
            ? shownRexWindow : nil
        return AnyView(RexWindowContentView(
            presentation: window,
            fallback: session,
            defersTerminalResize: defersTerminalResize,
            closeRequest: Binding(
                get: { [weak self] in self?.rexPaneCloseRequest },
                set: { [weak self] in self?.rexPaneCloseRequest = $0 }
            ),
            onConfirmClose: { [weak self] request in self?.confirmRexPaneClose(request) }
        ))
    }

    // MARK: Rex session rename and kill

    /// Renames a Rex session using the open control channel when shown, or
    /// `kwt rex rename SESSION_ID -- LABEL` otherwise.
    func renameRexSession(
        _ request: RexSessionRenameRequest,
        to label: String
    ) async throws {
        let selection = request.session
        guard selection.kind == .rex, RexInventory.isSessionID(selection.address) else {
            throw BackendTerminalCommandError.invalidAddress(.rex, address: selection.address)
        }
        if let window = shownRexWindow, window.selection == selection {
            try await window.renameSession(to: label)
            return
        }
        let activityGeneration = try captureSceneActivity()
        guard let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw BackendTerminalPresentationError.hostUnavailable(
                snapshot.host(id: selection.hostID)?.name ?? "Unknown host"
            )
        }
        let connection = await herdrConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        guard snapshot.host(id: selection.hostID).flatMap(CommandHostResolver.resolve) == host
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        let result = await rexSessionRenamer(
            host, selection.address, label, connection.arguments
        )
        if case let .failure(.commandFailed(_, status, stderr)) = result,
           SSHConnectionFailure.indicatesUnusableConnection(status: status, output: stderr) {
            await connection.invalidate()
        }
        let effectiveLabel = try result.get()
        // Optimistically update the row label while fresh inventory catches up.
        var list = backendTerminalsByHost[selection.hostID]
            ?? snapshot.host(id: selection.hostID)?.backendTerminals ?? []
        if let index = list.firstIndex(where: { $0.matches(selection) }) {
            list[index].title = effectiveLabel.isEmpty ? list[index].title : effectiveLabel
            backendTerminalsByHost[selection.hostID] = list
            applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
            updateWorkspaceInventoryState()
        }
        scheduleBackendTerminalDiscovery(rerunAfterCurrent: true)
    }

    /// Confirms the Rex session still exists on the host's current route and
    /// issues an authority bound to that route before showing the confirmation alert.
    func prepareRexSessionKill(
        _ selection: WorkspaceBackendTerminalSelection
    ) async throws -> RexSessionKillRequest {
        let activityGeneration = try captureSceneActivity()
        guard selection.kind == .rex, RexInventory.isSessionID(selection.address),
              let hostSummary = snapshot.host(id: selection.hostID),
              let host = CommandHostResolver.resolve(hostSummary)
        else {
            throw BackendTerminalCommandError.unavailable(.rex)
        }
        let displayTitle = hostSummary.backendTerminals
            .first(where: { $0.matches(selection) })?.title ?? selection.address
        let connection = await herdrConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        guard snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve) == host
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        let result = await backendTerminalValidationDiscovery(
            host, .rex, connection.arguments
        )
        if case let .failure(.commandFailed(_, status, stderr)) = result,
           SSHConnectionFailure.indicatesUnusableConnection(status: status, output: stderr) {
            await connection.invalidate()
        }
        let currentConnection = await herdrConnectionSnapshot(on: host)
        try requireActiveScene(activityGeneration)
        guard snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve) == host,
            currentConnection.cacheKey == connection.cacheKey
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        switch result {
        case let .available(rows):
            guard let matched = rows.first(where: { $0.matches(selection) }) else {
                throw BackendTerminalPresentationError.ended(displayTitle)
            }
            let authorityID = UUID()
            rexKillAuthorities[authorityID] = RexKillAuthority(
                hostID: selection.hostID,
                host: host,
                routeIdentity: connection.routeIdentity
            )
            return RexSessionKillRequest(
                authorityID: authorityID,
                session: selection,
                displayTitle: matched.title,
                confirmedHost: hostSummary
            )
        case .unavailable:
            throw BackendTerminalCommandError.unavailable(.rex)
        case .failure(.cancelled):
            throw CancellationError()
        case let .failure(error):
            throw error
        }
    }

    func cancelPreparedRexSessionKill(_ request: RexSessionKillRequest) {
        rexKillAuthorities.removeValue(forKey: request.authorityID)
    }

    /// Kills a Rex session on the route the user confirmed. When Rex reports
    /// the session destroyed or already gone, every window closes it. A failed
    /// kill, or one whose outcome is unknown, leaves open views as they are
    /// and lists the host again.
    func killRexSession(_ request: RexSessionKillRequest) async throws {
        let activityGeneration = try captureSceneActivity()
        let selection = request.session
        guard let authority = rexKillAuthorities.removeValue(forKey: request.authorityID),
              authority.hostID == selection.hostID,
              request.confirmedHost.id == selection.hostID,
              let confirmedHost = CommandHostResolver.resolve(request.confirmedHost),
              let currentHostSummary = snapshot.host(id: selection.hostID),
              let currentHost = CommandHostResolver.resolve(currentHostSummary),
              currentHost == confirmedHost,
              authority.host == currentHost
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        let currentConnection = await herdrConnectionSnapshot(on: currentHost)
        try requireActiveScene(activityGeneration)
        guard snapshot.host(id: selection.hostID)
            .flatMap(CommandHostResolver.resolve) == authority.host
        else {
            throw BackendTerminalPresentationError.hostChanged
        }
        if currentConnection.isFailClosed {
            throw BackendTerminalCommandError.commandFailed(
                .rex,
                status: 255,
                stderr: currentConnection.failClosedStderr ?? "SSH connection unavailable"
            )
        }
        guard currentConnection.routeIdentity == authority.routeIdentity else {
            throw BackendTerminalPresentationError.routeChanged
        }
        let key = RexSessionKillCoordinator.Key(
            hostID: selection.hostID,
            sessionID: selection.address
        )
        guard rexSessionKillCoordinator.begin(key) else {
            throw BackendTerminalPresentationError.operationPending(request.displayTitle)
        }
        let killResult = await rexSessionKiller(
            currentHost,
            selection.address,
            currentConnection.arguments
        )
        switch killResult {
        case .killed:
            rexSessionKillCoordinator.finish(key, outcome: .killed)
        case .alreadyGone:
            rexSessionKillCoordinator.finish(key, outcome: .alreadyGone)
        case .uncertain:
            rexSessionKillCoordinator.finish(key, outcome: .failed)
            listBackendTerminalsAgain(hostID: selection.hostID)
            throw BackendTerminalPresentationError.killUnconfirmed(request.displayTitle)
        case let .failed(error):
            if case let .commandFailed(_, status, stderr) = error,
               SSHConnectionFailure.indicatesUnusableConnection(status: status, output: stderr) {
                await currentConnection.invalidate()
            }
            rexSessionKillCoordinator.finish(key, outcome: .failed)
            listBackendTerminalsAgain(hostID: selection.hostID)
            throw error
        }
    }

    /// Closes a Rex session that this window or another one killed, and
    /// removes its sidebar row.
    private func rexSessionEnded(_ key: RexSessionKillCoordinator.Key) {
        let selection = WorkspaceBackendTerminalSelection(
            hostID: key.hostID,
            kind: .rex,
            address: key.sessionID
        )
        if activeBackendTerminalSelection == selection {
            stopRexWindow()
            closeBackendTerminal(selection)
        }
        var list = backendTerminalsByHost[key.hostID]
            ?? snapshot.host(id: key.hostID)?.backendTerminals ?? []
        let before = list.count
        list.removeAll { $0.matches(selection) }
        if list.count != before {
            backendTerminalsByHost[key.hostID] = list
            applyRuntimeInventoryOverlayIfNeeded(hostID: key.hostID)
            updateWorkspaceInventoryState()
        }
        listBackendTerminalsAgain(hostID: key.hostID)
    }

    /// Lists the host again, dropping any sweep already reading it.
    private func listBackendTerminalsAgain(hostID: UUID) {
        backendTerminalFreshHostIDs.remove(hostID)
        scheduleBackendTerminalDiscovery(restarting: true)
    }
}

/// A Rex pane the user asked to close. Closing ends the pane's program, so
/// it waits for confirmation.
struct RexPaneCloseRequest: Identifiable, Equatable {
    let id = UUID()
    let windowHandleID: UUID
    let blockID: String
    let title: String
}

// MARK: - Saved tmux sessions

extension WorkspaceSceneModel {
    /// kwt saves tmux sessions on the local Mac and on POSIX SSH hosts.
    private static func keepsSavedTmuxSessions(_ host: CommandHost) -> Bool {
        if case let .ssh(info) = host {
            return info.platform == .posix
        }
        return true
    }

    /// Lists the sessions kwt can restore on each POSIX host, in the
    /// background. A host where kwt cannot list them keeps its last listing
    /// and records why.
    /// A scheduled refresh passes `restarting: false` so a listing already
    /// running finishes; other refreshes replace it with a fresh one.
    private func refreshSavedTmuxSessions(
        hostID: UUID? = nil,
        restarting: Bool = true
    ) {
        guard !isShutDown, kwtInventoryEnabled else { return }
        for (id, host) in inventoryHosts
            where (hostID == nil || hostID == id) && Self.keepsSavedTmuxSessions(host) {
            if !restarting, savedTmuxSessionDiscoveryTasks[id] != nil {
                continue
            }
            savedTmuxSessionDiscoveryTasks[id]?.cancel()
            savedTmuxSessionDiscoveryTasks[id] = Task { [weak self, kwtSessionClient] in
                let listing: Result<[SavedTmuxSession], Error>
                do {
                    listing = try await .success(kwtSessionClient.savedSessions(on: host))
                } catch {
                    listing = .failure(error)
                }
                guard let self, !Task.isCancelled, !isShutDown else { return }
                savedTmuxSessionDiscoveryTasks[id] = nil
                guard inventoryHosts[id] == host else { return }
                switch listing {
                case let .success(sessions):
                    savedTmuxSessionListingFailures[id] = nil
                    setSavedTmuxSessions(sessions.filter(\.isOnGhosthubServer), hostID: id)
                case let .failure(error):
                    savedTmuxSessionListingFailures[id] = error.localizedDescription
                }
            }
        }
    }

    private func setSavedTmuxSessions(_ sessions: [SavedTmuxSession], hostID: UUID) {
        savedTmuxSessionsByHost[hostID] = sessions.map {
            var session = $0
            session.isRestoring = savedTmuxSessionRestores.contains(session.id, hostID: hostID)
            return session
        }
        applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
        restoreEndedTmuxSessionsFromSavedCopies(hostID: hostID)
    }

    // MARK: Restoring a window's ended session

    /// The saved copy of a window's plain tmux session on the default
    /// server, newest first. A live session with its name blocks it. A copy
    /// saved before the ended session was created belongs to an earlier
    /// session of the same name, which the person did not restore.
    private static func savedCopy(
        of selection: WorkspaceTmuxSessionSelection,
        ended identity: TmuxSessionIdentity?,
        in saved: [SavedTmuxSession]
    ) -> SavedTmuxSession? {
        guard isPlainTmuxSession(selection) else { return nil }
        // tmux reports seconds, kwt milliseconds.
        let created = identity.flatMap { Int64($0.createdAt) }.map { $0 * 1000 } ?? 0
        return saved
            .filter {
                !$0.worktree && !$0.nameTaken && $0.savedAt >= created
                    && $0.session == selection.name && $0.tmuxSocketName == nil
            }
            .max { $0.savedAt < $1.savedAt }
    }

    /// A window whose tmux session ended because its server stopped, as
    /// after a reboot, restores kwt's saved copy and attaches to it, so the
    /// person never has to restore a session they were looking at.
    /// `refreshing` starts a fresh listing first: kwt turns a stopped
    /// server's sessions into saved copies only when it next lists, so a
    /// listing that began before the server stopped lacks them.
    private func restoreEndedTmuxSessionsFromSavedCopies(
        hostID: UUID,
        refreshing: Bool = false
    ) {
        guard !isShutDown else { return }
        if refreshing {
            refreshSavedTmuxSessions(hostID: hostID)
        }
        // A listing in flight can hold a newer copy than the cached one, as
        // after a reboot; its result runs this again. After a failed listing
        // the cache may be stale, so only Retry Restore goes on.
        guard savedTmuxSessionDiscoveryTasks[hostID] == nil,
              savedTmuxSessionListingFailures[hostID] == nil
        else { return }
        let saved = savedTmuxSessionsByHost[hostID] ?? []
        for presentation in retainedTmuxPresentations.values {
            let handleID = presentation.handle.id
            guard presentation.selection.hostID == hostID,
                  confirmedEndedTmuxSessionHandles.contains(handleID),
                  savedTmuxWindowRestoreTasks[handleID] == nil,
                  savedTmuxWindowRestores[handleID] != .restoring
            else { continue }
            if case .failed = savedTmuxWindowRestores[handleID] {
                continue
            }
            guard let copy = Self.savedCopy(
                of: presentation.selection,
                ended: retainedTmuxSessionIdentity(presentation),
                in: saved
            ),
                !savedTmuxSessionRestores.isFenced(
                    session: copy.session, socketName: nil, hostID: hostID
                )
            else {
                savedTmuxWindowRestores[handleID] = nil
                continue
            }
            savedTmuxWindowRestores[handleID] = .restoring
            savedTmuxWindowRestoreTasks[handleID] = Task { [weak self] in
                await self?.restoreSavedCopy(copy.id, for: presentation)
            }
        }
    }

    /// Restores the window's saved copy. The window attaches once discovery
    /// lists the restored session, under the new identity it has on the new
    /// server, whichever of the two finishes first.
    private func restoreSavedCopy(
        _ entryID: String,
        for presentation: RetainedTmuxPresentation
    ) async {
        let handleID = presentation.handle.id
        defer { savedTmuxWindowRestoreTasks[handleID] = nil }
        let failure: String
        do {
            let report = try await restoreSavedTmuxSessions(
                [entryID], hostID: presentation.selection.hostID
            )
            guard savedTmuxWindowRestores[handleID] == .restoring else { return }
            guard let entry = report.entries.first(where: { $0.id == entryID }) else {
                // kwt no longer lists the copy; the next listing decides.
                savedTmuxWindowRestores[handleID] = nil
                return
            }
            if entry.outcome == "restored" || entry.outcome == "partially restored" {
                refreshTmuxSessionDiscovery()
                return
            }
            failure = report.problems.joined(separator: "\n")
        } catch is CancellationError {
            return
        } catch {
            failure = error.localizedDescription
        }
        guard savedTmuxWindowRestores[handleID] == .restoring else { return }
        savedTmuxWindowRestores[handleID] = .failed(failure)
    }

    /// Discovery lists an ended window's session again, as after its saved
    /// copy was restored by this window or another. The session is new to
    /// tmux, so the window attaches under the identity discovery reports.
    private func attachToReturnedTmuxSession(
        _ presentation: RetainedTmuxPresentation,
        identity: TmuxSessionIdentity?
    ) {
        savedTmuxWindowRestores[presentation.handle.id] = nil
        presentation.reconnectExpectedIdentity = identity
        relaunchTmuxSession(presentation, launchMode: .attachOnly, intent: .restoreOnly)
    }

    /// What the active window shows while it restores its ended session.
    var activeBorrowedTmuxSavedRestore: SavedTmuxWindowRestore? {
        guard let handle = activeBorrowedTmuxHandle,
              let selection = activeBorrowedTmuxSelection,
              confirmedEndedTmuxSessionHandles.contains(handle.id)
        else { return nil }
        if let state = savedTmuxWindowRestores[handle.id] {
            return state
        }
        // Until kwt lists the host's saved sessions, Reopen could create an
        // empty session in place of the saved one.
        guard Self.isPlainTmuxSession(selection) else { return nil }
        if savedTmuxSessionDiscoveryTasks[selection.hostID] != nil {
            return .checking
        }
        return savedTmuxSessionListingFailures[selection.hostID].map(SavedTmuxWindowRestore.failed)
    }

    /// Tries a failed restore of the active window's session again.
    func retryActiveBorrowedTmuxSavedRestore() {
        guard let handle = activeBorrowedTmuxHandle,
              let selection = activeBorrowedTmuxSelection,
              case .failed = activeBorrowedTmuxSavedRestore
        else { return }
        savedTmuxWindowRestores[handle.id] = nil
        savedTmuxSessionListingFailures[selection.hostID] = nil
        restoreEndedTmuxSessionsFromSavedCopies(hostID: selection.hostID, refreshing: true)
    }

    /// Restores the requested saved sessions that Ghosthub lists on the host.
    /// A session another window is restoring is not restored twice; its
    /// outcome is shared. Agents stopped mid-turn continue when `continuing`
    /// asks for it or the person turned that on for every restore.
    func restoreSavedTmuxSessions(
        _ requested: [String],
        hostID: UUID,
        continuing: Bool = false
    ) async throws -> TmuxRestoreReport {
        guard let host = inventoryHosts[hostID] else {
            throw KwtSessionError(host: snapshot.host(id: hostID)?.name ?? "this host")
        }
        let listed = savedTmuxSessionsByHost[hostID] ?? []
        let ids = requested.filter { id in listed.contains { $0.id == id } }
        guard !ids.isEmpty else { return TmuxRestoreReport(entries: []) }
        defer {
            if let current = savedTmuxSessionsByHost[hostID] {
                setSavedTmuxSessions(current, hostID: hostID)
            }
            refreshKwtInventory()
        }
        let continuing = continuing || continuesInterruptedAgents()
        return try await savedTmuxSessionRestores
            .restore(ids, hostID: hostID, continuing: continuing) { [weak self] claimed in
                guard let self else { throw CancellationError() }
                setSavedTmuxSessions(savedTmuxSessionsByHost[hostID] ?? listed, hostID: hostID)
                try await ensureRemoteKwtForOperation(hostID: hostID)
                return try await kwtSessionClient.restore(
                    claimed, continuing: continuing, on: host
                )
            }
    }

    /// Deletes a saved session the person chose not to restore.
    func dismissSavedTmuxSession(_ id: String, hostID: UUID) async throws {
        guard let host = inventoryHosts[hostID] else {
            throw KwtSessionError(host: snapshot.host(id: hostID)?.name ?? "this host")
        }
        guard !savedTmuxSessionRestores.contains(id, hostID: hostID) else { return }
        try await ensureRemoteKwtForOperation(hostID: hostID)
        defer { refreshSavedTmuxSessions(hostID: hostID) }
        try await kwtSessionClient.dismiss([id], on: host)
    }

    /// Whether a failed kill may still have ended the session, as when the
    /// SSH connection drops before tmux's answer arrives.
    private static func killOutcomeIsUnknown(_ error: any Error) -> Bool {
        switch error {
        case TmuxSessionKillError.commandFailed:
            true
        case is TmuxSessionKillError, is TmuxBinaryError:
            false
        default:
            true
        }
    }

    /// Checks whether a kill that failed ended the session anyway. Until
    /// that is known, the kill's fence stays, so no window restarts programs
    /// the person chose to end.
    private func settleUnknownKill(
        _ request: TmuxSessionKillRequest,
        on host: CommandHost
    ) {
        let session = request.session
        let restores = savedTmuxSessionRestores
        Task { [weak self, tmuxSessionIdentityReader] in
            do {
                let running = try await tmuxSessionIdentityReader(session, host)
                if running == TmuxSessionIdentity(
                    serverPID: request.serverPID,
                    sessionID: request.sessionID,
                    createdAt: request.sessionCreatedAt
                ) {
                    restores.lift(
                        session: session.name,
                        socketName: session.socketName,
                        hostID: session.hostID
                    )
                    return
                }
            } catch TmuxSessionKillError.sessionNotRunning {
                // The kill took effect.
            } catch {
                return
            }
            self?.forgetSavedTmuxSession(request, on: host)
        }
    }

    /// A session killed on purpose must not come back as restorable when
    /// kwt next saves and finds its server gone.
    private func forgetSavedTmuxSession(
        _ request: TmuxSessionKillRequest,
        on host: CommandHost
    ) {
        let hostID = request.session.hostID
        let session = request.session.name
        let socket = request.session.socketName
        let restores = savedTmuxSessionRestores
        guard Self.keepsSavedTmuxSessions(host) else {
            restores.lift(session: session, socketName: socket, hostID: hostID)
            return
        }
        let socketName = socket ?? "default"
        let identity = TmuxSessionIdentity(
            serverPID: request.serverPID,
            sessionID: request.sessionID,
            createdAt: request.sessionCreatedAt
        )
        Task { [weak self, kwtSessionClient] in
            // If kwt keeps the saved copy, the fence stays, so no window
            // restarts the killed programs. The copy stays listed for the
            // person to dismiss.
            if await (try? kwtSessionClient.forget(
                socketName: socketName,
                identity: identity,
                on: host
            )) != nil {
                restores.lift(session: session, socketName: socket, hostID: hostID)
            }
            self?.refreshSavedTmuxSessions(hostID: hostID)
        }
    }
}

extension WorkspaceSceneModel {
    private func observeT3WatchlistChanges() {
        let store = t3WatchlistStore
        t3WatchlistObserver = NotificationCenter.default.addObserver(
            forName: .ghosthubT3WatchlistDidChange,
            object: store,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, !self.isShutDown else { return }
                self.watchedT3Threads = self.t3WatchlistStore.allWatched()
                if let active = self.activeT3ThreadSelection {
                    let activeHostKey = self.resolvedT3HostKey(for: active.hostID)
                    let stillWatched = self.watchedT3Threads.contains {
                        $0.matches(
                            hostKey: activeHostKey,
                            environmentID: active.environmentID,
                            threadID: active.threadID
                        )
                    }
                    if !stillWatched {
                        self.closeT3Thread(active)
                    }
                }
                for hostKey in Array(self.retainedT3WebViewModelsByHostKey.keys) {
                    self.disposeWarmT3WebViewIfNoWatchesRemain(forHostKey: hostKey)
                }
                self.rebuildWatchedT3ThreadsByHost()
                self.applyRuntimeInventoryOverlayIfNeeded()
                self.updateWorkspaceInventoryState()
                self.objectWillChange.send()
            }
        }
        t3SettlementObserver = NotificationCenter.default.addObserver(
            forName: .ghosthubT3ThreadDidSettle,
            object: store,
            queue: .main
        ) { [weak self] notification in
            guard let userInfo = notification.userInfo,
                  let hostKey = userInfo[T3ThreadSettlementNotificationKey.hostKey] as? String,
                  let environmentID = userInfo[T3ThreadSettlementNotificationKey.environmentID]
                  as? String,
                  let threadID = userInfo[T3ThreadSettlementNotificationKey.threadID] as? String
            else {
                return
            }
            let sourceID =
                userInfo[T3ThreadSettlementNotificationKey.sourceSceneID] as? ObjectIdentifier
            MainActor.assumeIsolated {
                guard let self, !self.isShutDown else { return }
                if sourceID == ObjectIdentifier(self) {
                    return
                }
                self.applySettledT3Thread(
                    hostKey: hostKey,
                    environmentID: environmentID,
                    threadID: threadID,
                    triggerDiscovery: false
                )
            }
        }
    }

    private func applySettledT3Thread(
        hostKey: String,
        environmentID: String,
        threadID: String,
        triggerDiscovery: Bool
    ) {
        var matchingHostIDs = Set<UUID>()
        for host in snapshot.hosts where resolvedT3HostKey(for: host.id) == hostKey {
            matchingHostIDs.insert(host.id)
        }
        for hostID in t3CatalogByHost.keys where resolvedT3HostKey(for: hostID) == hostKey {
            matchingHostIDs.insert(hostID)
        }
        watchedT3Threads = t3WatchlistStore.allWatched()
        for hostID in matchingHostIDs {
            t3MutationEpochByHost[hostID, default: 0] &+= 1
            if var catalog = t3CatalogByHost[hostID],
               let index = catalog.firstIndex(where: {
                   $0.environmentID == environmentID && $0.threadID == threadID
               }) {
                catalog[index].isSettled = true
                catalog[index].isSnoozed = false
                catalog[index].isRunning = false
                catalog[index].needsApproval = false
                t3CatalogByHost[hostID] = catalog
            }
            let matchingSelection = WorkspaceT3ThreadSelection(
                hostID: hostID,
                environmentID: environmentID,
                threadID: threadID
            )
            if activeT3ThreadSelection == matchingSelection {
                closeT3Thread(matchingSelection)
            }
        }
        disposeWarmT3WebViewIfNoWatchesRemain(forHostKey: hostKey)
        rebuildWatchedT3ThreadsByHost()
        for hostID in matchingHostIDs {
            applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
        }
        updateWorkspaceInventoryState()
        objectWillChange.send()
        if triggerDiscovery {
            scheduleT3CodeDiscovery(restarting: true)
        }
    }

    private func resolvedT3HostKey(for hostID: UUID) -> String {
        if let host = snapshot.host(id: hostID) {
            return T3CodeHostKey.key(for: host)
        }
        if inventoryHosts[hostID] == .local || hostID == localHostID {
            return "local"
        }
        return "ssh:\(hostID.uuidString)"
    }

    private func windowStateHostKey(for hostID: UUID) -> String {
        if let host = snapshot.host(id: hostID) {
            let trimmed = host.configKey.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
            if host.kind == .selfHost {
                return "local"
            }
        }
        if inventoryHosts[hostID] == .local || hostID == localHostID {
            return "local"
        }
        return hostID.uuidString
    }

    private func reconcileT3HostsAfterSnapshotChange(
        previousHosts: [HostSummary],
        currentHosts: [HostSummary]
    ) {
        let currentByID = Dictionary(
            currentHosts.map { ($0.id, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        for previous in previousHosts {
            let hostKey = T3CodeHostKey.key(for: previous)
            guard let current = currentByID[previous.id] else {
                retireT3Host(
                    hostID: previous.id,
                    hostKey: hostKey,
                    removePersistedCookie: true
                )
                continue
            }
            let currentHostKey = T3CodeHostKey.key(for: current)
            if current.sshDestination != previous.sshDestination
                || currentHostKey != hostKey {
                retireT3Host(
                    hostID: previous.id,
                    hostKey: hostKey,
                    removePersistedCookie: false
                )
                if currentHostKey != hostKey {
                    retireT3Host(
                        hostID: current.id,
                        hostKey: currentHostKey,
                        removePersistedCookie: false
                    )
                }
            }
        }
    }

    private func retireT3HostState(
        forHostIDs hostIDs: Set<UUID>,
        removePersistedCookie: Bool
    ) {
        for hostID in hostIDs {
            let hostKey = resolvedT3HostKey(for: hostID)
            retireT3Host(
                hostID: hostID,
                hostKey: hostKey,
                removePersistedCookie: removePersistedCookie
            )
        }
    }

    private func retireT3Host(
        hostID: UUID,
        hostKey: String,
        removePersistedCookie: Bool
    ) {
        if let active = activeT3ThreadSelection, active.hostID == hostID {
            closeT3Thread(active)
        }
        if let existing = retainedT3WebViewModelsByHostKey.removeValue(forKey: hostKey) {
            existing.shutdown()
            if t3ThreadWebViewModel === existing {
                t3ThreadWebViewModel = nil
            }
        }
        t3CatalogByHost.removeValue(forKey: hostID)
        t3ProjectsByHost[hostID] = []
        t3ThreadsByHost[hostID] = []
        t3AvailableHostIDs.remove(hostID)
        t3AvailabilityByHost[hostID] = false
        Task {
            await T3CodeHostEndpointManager.shared.retireHost(
                hostKey: hostKey,
                removePersistedCookie: removePersistedCookie
            )
        }
    }

    private func t3SidebarVisibilityDidChange(_ visibility: SidebarT3ThreadVisibility) {
        guard !isShutDown, t3SidebarVisibility != visibility else { return }
        t3SidebarVisibility = visibility
        rebuildWatchedT3ThreadsByHost()
        applyRuntimeInventoryOverlayIfNeeded()
        updateWorkspaceInventoryState()
        objectWillChange.send()
    }

    private func rebuildWatchedT3ThreadsByHost() {
        var projected: [UUID: [T3ThreadSummary]] = [:]
        let includeActive = t3SidebarVisibility == .activeAndWatched
        for host in snapshot.hosts {
            let hostKey = resolvedT3HostKey(for: host.id)
            let watchedForHost = watchedT3Threads.filter { $0.hostKey == hostKey }
            let catalog = t3CatalogByHost[host.id] ?? []
            let liveByIdentity = Dictionary(
                catalog.map { ("\($0.environmentID)|\($0.threadID)", $0) },
                uniquingKeysWith: { first, _ in first }
            )
            let hostOnline = t3AvailableHostIDs.contains(host.id)
            var rows: [T3ThreadSummary] = watchedForHost.map { entry in
                let live = liveByIdentity["\(entry.environmentID)|\(entry.threadID)"]
                return entry.sidebarSummary(liveMatch: live, hostIsOnline: hostOnline)
            }
            if includeActive, hostOnline {
                let watchedIdentities = Set(
                    watchedForHost.map { "\($0.environmentID)|\($0.threadID)" }
                )
                let extraActive = catalog.filter { thread in
                    let identity = "\(thread.environmentID)|\(thread.threadID)"
                    return !watchedIdentities.contains(identity) && thread.isSidebarActive
                }
                rows.append(contentsOf: extraActive)
            }
            // Explicitly store the array (including empty) so the runtime
            // inventory overlay clears stale rows when a host's threads change.
            projected[host.id] = rows
        }
        t3ThreadsByHost = projected
    }

    var isT3FinderAvailable: Bool {
        !t3AvailableHostIDs.isEmpty || !watchedT3Threads.isEmpty
    }

    var canCloseActiveT3Thread: Bool {
        activeT3ThreadSelection != nil
    }

    var t3FinderCatalogs: [T3ThreadFinderModel.HostCatalog] {
        snapshot.hosts.compactMap { host in
            guard let commandHost = CommandHostResolver.resolve(host),
                  T3CodeHostEndpoint.supports(commandHost)
            else {
                return nil
            }
            let hostKey = resolvedT3HostKey(for: host.id)
            let isOnline = t3AvailableHostIDs.contains(host.id)
            let threads = t3CatalogByHost[host.id] ?? []
            let hasWatches = watchedT3Threads.contains { $0.hostKey == hostKey }
            guard isOnline || hasWatches else { return nil }
            return T3ThreadFinderModel.HostCatalog(
                hostID: host.id,
                hostKey: hostKey,
                hostName: host.name,
                threads: threads,
                isOnline: isOnline
            )
        }
    }

    var unwatchedT3AttentionCount: Int {
        guard t3SidebarVisibility == .watchedOnly else { return 0 }
        return T3ThreadFinderModel.unwatchedAttentionCount(
            catalogs: t3FinderCatalogs,
            watched: watchedT3Threads
        )
    }

    func refreshT3CodeDiscoveryNow() {
        scheduleT3CodeDiscovery(restarting: true)
    }

    func searchT3ThreadsOnServers(query: String) async -> T3ServerSearchResult {
        let targets = t3FinderCatalogs
            .filter(\.isOnline)
            .map { (hostID: $0.hostID, hostKey: $0.hostKey, hostName: $0.hostName) }
        guard !targets.isEmpty else { return T3ServerSearchResult() }
        return await t3CodeServerSearch(query, targets)
    }

    private func scheduleT3CodeDiscovery(restarting: Bool = false) {
        guard !isShutDown, herdrDiscoveryEnabled else { return }
        let targets = inventoryHosts.filter {
            T3CodeHostEndpoint.supports($0.value)
        }
        guard !targets.isEmpty else { return }
        if !restarting, t3CodeDiscoveryTask != nil,
           targets == t3CodeDiscoveryTargets {
            return
        }
        t3CodeDiscoveryGeneration += 1
        let generation = t3CodeDiscoveryGeneration
        t3CodeDiscoveryTask?.cancel()
        t3CodeDiscoveryTargets = targets

        var hostKeysByID: [UUID: String] = [:]
        var startEpochsByID: [UUID: UInt64] = [:]
        for (hostID, _) in targets {
            hostKeysByID[hostID] = resolvedT3HostKey(for: hostID)
            startEpochsByID[hostID] = t3MutationEpochByHost[hostID] ?? 0
        }
        let discovery = t3CodeDiscovery
        t3CodeDiscoveryTask = Task { [weak self] in
            if restarting {
                await T3CodeHostEndpointManager.shared.clearUnavailableCooldowns()
            }
            var needsPostMutationRefresh = false
            await withTaskGroup(of: (UUID, UInt64, T3CodeDiscoveryResult).self) { group in
                for (hostID, host) in targets {
                    let hostKey = hostKeysByID[hostID] ?? hostID.uuidString
                    let startEpoch = startEpochsByID[hostID] ?? 0
                    group.addTask {
                        let result = await discovery(hostKey, host)
                        return (hostID, startEpoch, result)
                    }
                }
                for await (hostID, startEpoch, result) in group {
                    guard let self, !Task.isCancelled,
                          generation == self.t3CodeDiscoveryGeneration
                    else {
                        group.cancelAll()
                        return
                    }
                    if (self.t3MutationEpochByHost[hostID] ?? 0) != startEpoch {
                        needsPostMutationRefresh = true
                        continue
                    }
                    self.applyT3CodeDiscovery(result, hostID: hostID)
                }
            }
            guard let self, generation == t3CodeDiscoveryGeneration else { return }
            t3CodeDiscoveryTask = nil
            if needsPostMutationRefresh {
                scheduleT3CodeDiscovery(restarting: true)
            }
        }
    }

    private func applyT3CodeDiscovery(
        _ result: T3CodeDiscoveryResult,
        hostID: UUID
    ) {
        let previousCatalog = t3CatalogByHost[hostID]
        let previousProjects = t3ProjectsByHost[hostID]
        let wasAvailable = t3AvailableHostIDs.contains(hostID)
        switch result {
        case let .available(threads, serverOrigin, environmentID, projects):
            t3CatalogByHost[hostID] = threads
            t3ProjectsByHost[hostID] = projects
            t3AvailableHostIDs.insert(hostID)
            t3AvailabilityByHost[hostID] = true
            t3ThreadFreshHostIDs.insert(hostID)
            t3WatchlistStore.refreshMetadata(
                forHostKey: resolvedT3HostKey(for: hostID),
                from: threads
            )
            // If this host has a warm T3 thread webview and its SSH tunnel
            // reconnected on a new loopback port (or its initial load failed),
            // reload it seamlessly even if the host currently has zero threads.
            if let originString = serverOrigin ?? threads.first?.serverOrigin,
               let newOrigin = URL(string: originString) {
                let hostKey = resolvedT3HostKey(for: hostID)
                retainedT3WebViewModelsByHostKey[hostKey]?.reconcileServerOrigin(
                    newOrigin,
                    hostJustRecovered: !wasAvailable,
                    discoveredEnvironmentID: environmentID ?? threads.first?.environmentID
                )
            }
        case .unavailable:
            t3CatalogByHost[hostID] = []
            t3ProjectsByHost[hostID] = []
            t3AvailableHostIDs.remove(hostID)
            t3AvailabilityByHost[hostID] = false
            t3ThreadFreshHostIDs.insert(hostID)
            let hostKey = resolvedT3HostKey(for: hostID)
            retainedT3WebViewModelsByHostKey[hostKey]?.markServerUnavailable()
        case let .failure(message):
            guard message != "Cancelled." else { return }
            // Keep the last thread catalog so watched metadata stays readable,
            // but mark the host offline until a discovery poll succeeds again.
            AppLogger.shared.warn(
                "T3 Code discovery failed for host \(hostID): \(message)",
                context: "t3code"
            )
            t3AvailableHostIDs.remove(hostID)
            t3AvailabilityByHost[hostID] = false
            t3ThreadFreshHostIDs.insert(hostID)
        }
        let previousThreads = t3ThreadsByHost[hostID]
        rebuildWatchedT3ThreadsByHost()
        let catalogChanged = previousCatalog != t3CatalogByHost[hostID]
        let projectsChanged = previousProjects != t3ProjectsByHost[hostID]
        let availabilityChanged = wasAvailable != t3AvailableHostIDs.contains(hostID)
        let watchedProjectionChanged = previousThreads != t3ThreadsByHost[hostID]
        if catalogChanged || projectsChanged || availabilityChanged || watchedProjectionChanged {
            applyRuntimeInventoryOverlayIfNeeded(hostID: hostID)
            updateWorkspaceInventoryState()
            objectWillChange.send()
        }
        attemptPendingRestoration()
    }

    private func resolveT3Summary(
        for selection: WorkspaceT3ThreadSelection
    ) -> T3ThreadSummary? {
        if let catalogMatch = t3CatalogByHost[selection.hostID]?
            .first(where: { $0.matches(selection) }) {
            return catalogMatch
        }
        if let sidebarMatch = snapshot.host(id: selection.hostID)?
            .t3Threads.first(where: { $0.matches(selection) }) {
            return sidebarMatch
        }
        let hostKey = resolvedT3HostKey(for: selection.hostID)
        if let watched = watchedT3Threads.first(where: {
            $0.matches(
                hostKey: hostKey,
                environmentID: selection.environmentID,
                threadID: selection.threadID
            )
        }) {
            return watched.sidebarSummary(
                liveMatch: nil,
                hostIsOnline: t3AvailableHostIDs.contains(selection.hostID)
            )
        }
        return nil
    }

    @discardableResult
    private func recordWatchedT3Thread(
        _ selection: WorkspaceT3ThreadSelection,
        fallbackSummary: T3ThreadSummary? = nil
    ) -> T3ThreadSummary? {
        let hostKey = resolvedT3HostKey(for: selection.hostID)
        let resolved = fallbackSummary ?? resolveT3Summary(for: selection)
        let alreadyWatched = watchedT3Threads.contains {
            $0.matches(
                hostKey: hostKey,
                environmentID: selection.environmentID,
                threadID: selection.threadID
            )
        }
        let entry = WatchedT3Thread(
            hostKey: hostKey,
            environmentID: selection.environmentID,
            threadID: selection.threadID,
            title: resolved?.title ?? selection.threadID,
            projectName: resolved?.projectName,
            branch: resolved?.branch,
            lastOpenedAt: Date()
        )
        watchedT3Threads = t3WatchlistStore.watch(entry)
        if !alreadyWatched {
            rebuildWatchedT3ThreadsByHost()
            applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
        }
        return resolved ?? entry.sidebarSummary(
            liveMatch: nil,
            hostIsOnline: t3AvailableHostIDs.contains(selection.hostID)
        )
    }

    private func warmT3WebViewModel(
        for selection: WorkspaceT3ThreadSelection,
        host: HostSummary,
        title: String
    ) -> T3ThreadWebViewModel? {
        let hostKey = resolvedT3HostKey(for: selection.hostID)
        if let existing = retainedT3WebViewModelsByHostKey[hostKey] {
            existing.navigate(to: selection, title: title)
            return existing
        }
        guard let commandHost = CommandHostResolver.resolve(host) else {
            return nil
        }
        let model = t3WebViewModelFactory(selection, hostKey, commandHost, title)
        model.onInPageThreadNavigation = { [weak self, weak model] navigated in
            guard let self, let model else { return }
            followT3InPageNavigation(to: navigated, from: model)
        }
        retainedT3WebViewModelsByHostKey[hostKey] = model
        model.ensureLoaded()
        return model
    }

    /// Selects and watches the thread T3 Code's own interface just opened in
    /// the visible pane, so the sidebar, saved window state, and **Close T3
    /// Thread** all refer to the thread on screen.
    private func followT3InPageNavigation(
        to navigated: WorkspaceT3ThreadSelection,
        from model: T3ThreadWebViewModel
    ) {
        guard !isShutDown,
              t3ThreadWebViewModel === model,
              activeT3ThreadSelection?.hostID == navigated.hostID
        else {
            return
        }
        openT3Thread(navigated)
    }

    private func disposeWarmT3WebViewIfNoWatchesRemain(forHostKey hostKey: String) {
        let stillHasWatches = watchedT3Threads.contains { $0.hostKey == hostKey }
        guard !stillHasWatches else { return }
        if let existing = retainedT3WebViewModelsByHostKey.removeValue(forKey: hostKey) {
            existing.shutdown()
            if t3ThreadWebViewModel === existing {
                t3ThreadWebViewModel = nil
            }
        }
    }

    func openT3Thread(
        _ selection: WorkspaceT3ThreadSelection,
        fallbackSummary: T3ThreadSummary? = nil,
        isRestoration: Bool = false
    ) {
        guard !isShutDown else { return }
        if !isRestoration {
            cancelPendingRestoration()
            cancelPendingSessionOpens()
        }
        let resolvedSummary = recordWatchedT3Thread(
            selection,
            fallbackSummary: fallbackSummary
        )
        if self.selection.selectedHostID != selection.hostID {
            self.selection = WorkspaceSelection(selectedHostID: selection.hostID)
        }
        if activeT3ThreadSelection == selection, t3ThreadWebViewModel?.selection == selection {
            t3ThreadWebViewModel?.navigate(
                to: selection,
                title: resolvedSummary?.title ?? selection.threadID
            )
            return
        }
        if let activeTmux = activeBorrowedTmuxSelection {
            hideBorrowedTmuxSession(activeTmux)
        }
        if let activeHerdr = activeBorrowedHerdrSelection {
            closeBorrowedHerdrSession(activeHerdr)
        }
        if let activeZellij = activeBorrowedZellijSelection {
            closeBorrowedZellijSession(activeZellij)
        }
        if let activeBackend = activeBackendTerminalSelection {
            closeBackendTerminal(activeBackend)
        }

        activeT3ThreadSelection = selection
        if let host = snapshot.host(id: selection.hostID) {
            t3ThreadWebViewModel = warmT3WebViewModel(
                for: selection,
                host: host,
                title: resolvedSummary?.title ?? selection.threadID
            )
        } else {
            t3ThreadWebViewModel = nil
        }
    }

    func openT3ThreadInNewWindow(
        _ selection: WorkspaceT3ThreadSelection,
        fallbackSummary: T3ThreadSummary? = nil
    ) {
        guard !isShutDown else { return }
        _ = recordWatchedT3Thread(selection, fallbackSummary: fallbackSummary)
        let hostKey = windowStateHostKey(for: selection.hostID)
        let hostKind: HostKind?
        if let host = snapshot.host(id: selection.hostID) {
            hostKind = host.kind
        } else if inventoryHosts[selection.hostID] == .local || selection.hostID == localHostID {
            hostKind = .selfHost
        } else if case .ssh = inventoryHosts[selection.hostID] {
            hostKind = .remote
        } else {
            hostKind = nil
        }
        let state = WorkspaceWindowState(
            windowID: UUID(),
            navigation: WorkspaceNavigationDescriptor(hostKey: hostKey),
            t3Thread: WorkspaceT3ThreadDescriptor(
                hostKey: hostKey,
                hostKind: hostKind,
                environmentID: selection.environmentID,
                threadID: selection.threadID
            )
        )
        if let openWorkspaceWindowHandler {
            openWorkspaceWindowHandler(state)
        } else {
            openT3Thread(selection, fallbackSummary: fallbackSummary)
        }
    }

    func removeWatchedT3Thread(
        _ selection: WorkspaceT3ThreadSelection,
        closeActiveView: Bool = true
    ) {
        let hostKey = resolvedT3HostKey(for: selection.hostID)
        watchedT3Threads = t3WatchlistStore.remove(
            hostKey: hostKey,
            environmentID: selection.environmentID,
            threadID: selection.threadID
        )
        rebuildWatchedT3ThreadsByHost()
        applyRuntimeInventoryOverlayIfNeeded(hostID: selection.hostID)
        updateWorkspaceInventoryState()

        if closeActiveView, activeT3ThreadSelection == selection {
            closeT3Thread(selection)
        }
        disposeWarmT3WebViewIfNoWatchesRemain(forHostKey: hostKey)
    }

    func closeAndRemoveActiveT3Thread() -> Bool {
        guard let active = activeT3ThreadSelection else { return false }
        removeWatchedT3Thread(active, closeActiveView: true)
        return true
    }

    /// Settles a T3 Code thread on its host via `thread.settle`, then updates
    /// the cached catalog, clears any watch/active view for that thread, and
    /// triggers a fresh discovery sync.
    func settleT3Thread(_ selection: WorkspaceT3ThreadSelection) async throws {
        guard !isShutDown else { return }
        let hostKey = resolvedT3HostKey(for: selection.hostID)
        let result = await t3CodeThreadSettler(
            hostKey,
            selection.threadID,
            selection.environmentID
        )
        switch result {
        case .success:
            _ = t3WatchlistStore.remove(
                hostKey: hostKey,
                environmentID: selection.environmentID,
                threadID: selection.threadID
            )
            applySettledT3Thread(
                hostKey: hostKey,
                environmentID: selection.environmentID,
                threadID: selection.threadID,
                triggerDiscovery: true
            )
            NotificationCenter.default.post(
                name: .ghosthubT3ThreadDidSettle,
                object: t3WatchlistStore,
                userInfo: [
                    T3ThreadSettlementNotificationKey.hostKey: hostKey,
                    T3ThreadSettlementNotificationKey.environmentID: selection.environmentID,
                    T3ThreadSettlementNotificationKey.threadID: selection.threadID,
                    T3ThreadSettlementNotificationKey.sourceSceneID: ObjectIdentifier(self),
                ]
            )
        case let .failure(error):
            throw NSError(
                domain: "Ghosthub.T3CodeSettle",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: error.message]
            )
        }
    }

    /// Creates a new T3 Code thread on `hostID`, watches it in the sidebar,
    /// opens it in this window, and triggers a fresh discovery sync.
    func createT3Thread(
        hostID: UUID,
        projectID: String?,
        workspaceRoot: String?,
        title: String?
    ) async throws -> WorkspaceT3ThreadSelection {
        guard !Task.isCancelled,
              !isShutDown,
              let host = snapshot.host(id: hostID)
        else {
            throw CancellationError()
        }
        guard let commandHost = CommandHostResolver.resolve(host) else {
            throw NSError(
                domain: "Ghosthub.T3CodeCreateThread",
                code: 1,
                userInfo: [
                    NSLocalizedDescriptionKey: T3CodeCreateThreadError.disconnected.message,
                ]
            )
        }
        let hostKey = resolvedT3HostKey(for: hostID)
        let result = await t3CodeThreadCreator(
            hostKey,
            commandHost,
            projectID,
            workspaceRoot,
            title
        )
        switch result {
        case let .success(created):
            let currentHost = snapshot.host(id: hostID)
            let currentHostKey = resolvedT3HostKey(for: hostID)
            let currentCommandHost = currentHost.flatMap(CommandHostResolver.resolve)
            let hostStillMatches = currentHost != nil
                && currentHostKey == hostKey
                && currentCommandHost == commandHost
            guard !Task.isCancelled, !isShutDown, hostStillMatches else {
                if !isShutDown, currentHost != nil {
                    t3MutationEpochByHost[hostID, default: 0] &+= 1
                    scheduleT3CodeDiscovery(restarting: true)
                }
                throw CancellationError()
            }
            t3MutationEpochByHost[hostID, default: 0] &+= 1
            var catalog = t3CatalogByHost[hostID] ?? []
            catalog.removeAll {
                $0.environmentID == created.environmentID && $0.threadID == created.threadID
            }
            catalog.insert(created, at: 0)
            t3CatalogByHost[hostID] = catalog
            t3AvailableHostIDs.insert(hostID)
            t3AvailabilityByHost[hostID] = true

            let selection = WorkspaceT3ThreadSelection(
                hostID: hostID,
                environmentID: created.environmentID,
                threadID: created.threadID
            )
            openT3Thread(selection, fallbackSummary: created)
            scheduleT3CodeDiscovery(restarting: true)
            return selection
        case let .failure(error):
            if Task.isCancelled || isShutDown || error == .cancelled {
                throw CancellationError()
            }
            if error == .hostRouteChanged {
                t3MutationEpochByHost[hostID, default: 0] &+= 1
                scheduleT3CodeDiscovery(restarting: true)
            }
            throw NSError(
                domain: "Ghosthub.T3CodeCreateThread",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: error.message]
            )
        }
    }

    /// Hides the active T3 thread view while keeping its host WKWebView warm
    /// so returning to this host's T3 threads never reloads the T3 SPA.
    func closeT3Thread(_ selection: WorkspaceT3ThreadSelection) {
        guard activeT3ThreadSelection == selection else { return }
        activeT3ThreadSelection = nil
        t3ThreadWebViewModel = nil
    }

    private func closeActiveT3Thread() {
        activeT3ThreadSelection = nil
        t3ThreadWebViewModel = nil
    }

    func t3ThreadView(
        host: HostSummary,
        thread: WorkspaceT3ThreadSelection
    ) -> AnyView? {
        guard activeT3ThreadSelection == thread else { return nil }
        if let model = t3ThreadWebViewModel, model.selection == thread {
            return AnyView(T3ThreadWebView(model: model))
        }
        let summary = resolveT3Summary(for: thread)
        guard let model = warmT3WebViewModel(
            for: thread,
            host: host,
            title: summary?.title ?? thread.threadID
        ) else {
            return AnyView(
                ContentUnavailableView(
                    "T3 Code thread unavailable",
                    systemImage: "bubble.left.and.text.bubble.right"
                )
            )
        }
        t3ThreadWebViewModel = model
        return AnyView(T3ThreadWebView(model: model))
    }
}

private enum T3ThreadSettlementNotificationKey {
    static let hostKey = "hostKey"
    static let environmentID = "environmentID"
    static let threadID = "threadID"
    static let sourceSceneID = "sourceSceneID"
}

private extension Notification.Name {
    static let ghosthubT3ThreadDidSettle = Notification.Name(
        "Ghosthub.T3ThreadDidSettle"
    )
}
