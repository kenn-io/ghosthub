import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTmux
import GhosthubTransport
import GhosthubWorkspace

struct BorrowedTmuxSessionHandle: Equatable, Sendable {
    var id: UUID
    var hostID: UUID
    var name: String
    var surfaceID: UUID
    var socketName: String?
    var tmuxAttachMode: TmuxAttachMode?

    init(
        id: UUID,
        hostID: UUID,
        name: String,
        surfaceID: UUID,
        socketName: String? = nil,
        tmuxAttachMode: TmuxAttachMode? = nil
    ) {
        self.id = id
        self.hostID = hostID
        self.name = name
        self.surfaceID = surfaceID
        self.socketName = socketName
        self.tmuxAttachMode = tmuxAttachMode
    }
}

enum BorrowedTmuxAttachmentClosure: Equatable {
    case detached
    case processExited(code: UInt32?)
    case launchFailed
    /// SSH transport failed before the terminal client could start.
    case retryableTransportFailure
    /// The terminal surface could not be created. Transient — no display was
    /// available to render it — so recovery keeps trying instead of latching.
    case surfaceUnavailable
}

private struct NativeTmuxSessionKey: Hashable {
    var hostID: UUID
    var name: String
    var socketName: String?
    var tmuxAttachMode: TmuxAttachMode?
}

private struct NativeTmuxPathCacheKey: Hashable {
    var host: CommandHost
    var routeIdentity: String
}

private final class NativeTmuxResolutionCache: @unchecked Sendable {
    private let lock = NSLock()
    private var caches: [NativeTmuxPathCacheKey: TmuxPathCache] = [:]

    func resolve(
        key: NativeTmuxPathCacheKey,
        using resolver: @escaping @Sendable ()
            -> Result<ResolvedTmuxBinary, TmuxBinaryError>
    ) -> Result<ResolvedTmuxBinary, TmuxBinaryError> {
        let cache = lock.withLock {
            if let existing = caches[key] {
                return existing
            }
            let created = TmuxPathCache(
                cancellationShell: key.host.displayName,
                resolve: resolver
            )
            caches[key] = created
            return created
        }
        return cache.resolveTmuxBinary()
    }
}

private struct NativeTmuxAttachment {
    var id: UUID
    var host: CommandHost
    var tmuxPath: String
    var tmuxVersion: TmuxVersion
    var kwtPath: String?
    var remoteKwtCommandPrelude: String?
    var windowsKwtRelativePath: String?
    var socketName: String?
    var protectedWorkspacePath: String?
    var kwtWorktreeIdentity: KwtWorktreeOpenIdentity?
    var kwtProtectedWorktreeIdentity: KwtProtectedWorktreeOpenIdentity?
    var kwtExpectedSessionName: String?
    var launchMode: TmuxAttachmentLaunchMode
    var initialCommand: String?
    var workingDirectory: String?
    var openWorkspace: Bool
    var sshConnectionSnapshot: SSHConnectionArgumentsSnapshot
    var sshConnection: KwtSSHConnection?
    var sessionIdentity: TmuxSessionIdentity?
    var expectedAttachIdentity: TmuxSessionIdentity?
    var paneSplitClientToken: String
    var clientTTYDirectory: String?
    var ignoresClientSize: Bool
    var previewGridSize: TmuxGridSize?
    var supportsClientSizing: Bool
    var supportsClientIdentity: Bool
    var supportsPaneSplitting: Bool
    var remoteExitStatusURL: URL?

    /// Kwt starts the tmux client itself while establishing or repairing a
    /// workspace, so Ghosthub cannot pass client flags to that attach.
    var usesKwtWorkspaceAttach: Bool {
        Self.usesKwtWorkspaceAttach(
            launchMode: launchMode,
            openWorkspace: openWorkspace,
            protectedWorkspacePath: protectedWorkspacePath
        )
    }

    static func usesKwtWorkspaceAttach(
        launchMode: TmuxAttachmentLaunchMode,
        openWorkspace: Bool,
        protectedWorkspacePath: String?
    ) -> Bool {
        launchMode == .attach
            && (openWorkspace || protectedWorkspacePath != nil)
    }
}

enum TmuxAttachedSessionIdentityResolution: Equatable {
    case pending
    case resolved(TmuxSessionIdentity)
    case unavailable
}

enum TmuxClientSizingTransitionResult: Equatable {
    case applied
    case pending
    case stale
    case failure(TmuxPaneSplitFailure)
}

/// Hosts ordinary tmux clients for kwt workspaces and unbound sessions.
/// Tmux owns every window, pane, and byte of history; this coordinator owns
/// only binary resolution and the disposable local libghostty presentation.
@MainActor
final class NativeTmuxSessionCoordinator {
    private enum PendingTmuxClientSizing {
        case interactive
        case preview(TmuxGridSize?)
    }

    private struct PaneSplitRequest {
        var shortcut: TerminalPaneSplitShortcut
        var target: TmuxPaneSplitTarget
        var surface: any NativeSessionPaneSurfacing
        var attachmentID: UUID
    }

    private struct PaneSplitWorker {
        var id: UUID
        var task: Task<Void, Never>
    }

    private struct PaneSplitClientBinding {
        var id: UUID
        var task: Task<Void, Never>
    }

    private struct TerminalOperationErrorDismissal {
        var id: UUID
        var task: Task<Void, Never>
    }

    private struct ImagePasteTask {
        var id: UUID
        var task: Task<Void, Never>
    }

    private struct AttachmentCleanupTail {
        var id: UUID
        var task: Task<Void, Never>
    }

    private typealias SizingTransitionTask =
        Task<TmuxClientSizingTransitionResult, Never>

    private let terminalCoordinator: any NativeSessionSurfaceStoring
    private let tmuxPathProvider:
        @Sendable () -> Result<ResolvedTmuxBinary, TmuxBinaryError>
    private let remoteTmuxPathProvider:
        @Sendable (SSHHostInfo, [String])
        -> Result<ResolvedTmuxBinary, TmuxBinaryError>
    /// Leases for file-preview downloads. They only run commands, so they
    /// must not take a terminal's place on the SSH connection.
    private let previewConnectionProvider: TerminalPreviewSource.Provider?
    private let remoteConnectionProvider:
        @Sendable (UUID, SSHHostInfo) async throws
        -> KwtSSHConnection
    private let localKwtPathProvider: @Sendable () -> String?
    private let remoteKwtCommandPreludeProvider: @Sendable () -> String?
    private let windowsKwtRelativePathProvider: @Sendable () -> String?
    private let presentationStyleProvider: () -> TmuxPresentationStyle?
    private let appliesPresentationStyleToExistingSessionsProvider:
        () -> Bool
    private let paneSplitter: TmuxPaneSplitter
    private let paneFinder: TmuxPaneFinder
    private let imagePaster: TmuxImagePaster
    private let linkRouter: TerminalLinkRouter
    private let terminalOperationErrorDuration: Duration
    private let clientIdentityRetryDelays: [Duration]
    private let sleep: @Sendable (Duration) async throws -> Void
    private let remoteExitStatusStore: RemoteExitStatusStore
    private var handlesByKey: [NativeTmuxSessionKey: BorrowedTmuxSessionHandle] = [:]
    private var targetHostsByHandle: [UUID: CommandHost] = [:]
    private var attachments: [UUID: NativeTmuxAttachment] = [:]
    private var attachmentClosures: [UUID: BorrowedTmuxAttachmentClosure] = [:]
    /// Identifies the launch failure whose deferred report is still owed, so
    /// a replacement attach on the same handle is not told it disconnected.
    private var surfaceLaunchFailureIDs: [UUID: UUID] = [:]
    private var launchedAttachmentIDs: [UUID: UUID] = [:]
    private var closedLaunchedHandles: Set<UUID> = []
    private var keyboardSuspendedHandles: Set<UUID> = []
    private var reportedConnectedAttachmentIDs: [UUID: UUID] = [:]
    private let tmuxResolutionCache = NativeTmuxResolutionCache()
    private var provisioningHandles: Set<UUID> = []
    private var provisioningTasks: [UUID: Task<Void, Never>] = [:]
    private var paneSplitRequests: [UUID: [PaneSplitRequest]] = [:]
    private var paneSplitWorkers: [UUID: PaneSplitWorker] = [:]
    private var paneSplitClientBindings: [UUID: PaneSplitClientBinding] = [:]
    private var paneSplitClients: [UUID: TmuxAttachedClientIdentity] = [:]
    private var terminalOperationErrorDismissals: [UUID: TerminalOperationErrorDismissal] = [:]
    private var imagePasteTasks: [UUID: ImagePasteTask] = [:]
    private var previewIdentityRetryHandles: Set<UUID> = []
    private var unavailablePreviewIdentityHandles: Set<UUID> = []
    private var deferredPresentationStyleHandles: Set<UUID> = []
    private var pendingSizingByHandle: [UUID: PendingTmuxClientSizing] = [:]
    private var sizingTransitionTails: [UUID: SizingTransitionTask] = [:]
    private var sizingTransitionTasks:
        [UUID: [UUID: SizingTransitionTask]] = [:]
    private var attachmentCleanupTails:
        [NativeTmuxSessionKey: AttachmentCleanupTail] = [:]
    private var sizingTransitionCleanupTasks: [UUID: Task<Void, Never>] = [:]
    private var interactiveSizingTransitionHandles: Set<UUID> = []
    private var isShuttingDown = false

    var onStateChanged: ((BorrowedTmuxSessionHandle, ConnectionState) -> Void)?
    var onSurfaceReady: ((BorrowedTmuxSessionHandle) -> Void)?
    var onAttachedSessionIdentityUnavailable:
        ((BorrowedTmuxSessionHandle) -> Void)?

    init(
        terminalCoordinator: any NativeSessionSurfaceStoring,
        tmuxPathProvider: @escaping @Sendable ()
            -> Result<ResolvedTmuxBinary, TmuxBinaryError>,
        localKwtPathProvider: @escaping @Sendable () -> String? = {
            KwtBinaryLocator.bundledPath()
        },
        remoteKwtCommandPreludeProvider:
        @escaping @Sendable () -> String? = {
            KwtBinaryLocator.remoteCommandPrelude(
                revision: KwtBinaryLocator.bundledRemoteRevision()
            )
        },
        windowsKwtRelativePathProvider:
        @escaping @Sendable () -> String? = {
            KwtBinaryLocator.windowsRemoteManagedRelativePath(
                revision: KwtBinaryLocator.bundledRemoteRevision()
            )
        },
        presentationStyleProvider:
        @escaping () -> TmuxPresentationStyle? = { nil },
        appliesPresentationStyleToExistingSessionsProvider:
        @escaping () -> Bool = { false },
        remoteTmuxPathProvider: @escaping @Sendable (SSHHostInfo, [String])
            -> Result<ResolvedTmuxBinary, TmuxBinaryError> = {
                TmuxBinaryResolver().resolveTmuxBinary(
                    on: $0,
                    sshConnectionArguments: $1
                )
            },
        previewConnectionProvider: TerminalPreviewSource.Provider? = nil,
        remoteConnectionProvider:
        @escaping @Sendable (UUID, SSHHostInfo) async throws
            -> KwtSSHConnection = { _, _ in
                throw KwtSSHLeaseError.helperUnavailable
            },
        paneSplitter: TmuxPaneSplitter = TmuxPaneSplitter(),
        paneFinder: TmuxPaneFinder = TmuxPaneFinder(),
        imagePaster: TmuxImagePaster = TmuxImagePaster(),
        linkRouter: TerminalLinkRouter? = nil,
        terminalOperationErrorDuration: Duration = .seconds(4),
        clientIdentityRetryDelays: [Duration] = [
            .milliseconds(250), .seconds(1), .seconds(2),
        ],
        sleep: @escaping @Sendable (Duration) async throws -> Void = {
            try await Task.sleep(for: $0)
        },
        remoteExitStatusDirectory: URL = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-tmux-exit-\(UUID().uuidString)",
                isDirectory: true
            )
    ) {
        self.terminalCoordinator = terminalCoordinator
        self.tmuxPathProvider = tmuxPathProvider
        self.localKwtPathProvider = localKwtPathProvider
        self.remoteKwtCommandPreludeProvider =
            remoteKwtCommandPreludeProvider
        self.windowsKwtRelativePathProvider =
            windowsKwtRelativePathProvider
        self.presentationStyleProvider = presentationStyleProvider
        self.appliesPresentationStyleToExistingSessionsProvider =
            appliesPresentationStyleToExistingSessionsProvider
        self.remoteTmuxPathProvider = remoteTmuxPathProvider
        self.remoteConnectionProvider = remoteConnectionProvider
        self.previewConnectionProvider = previewConnectionProvider
        self.paneSplitter = paneSplitter
        self.paneFinder = paneFinder
        self.imagePaster = imagePaster
        self.linkRouter = linkRouter ?? .shared
        self.terminalOperationErrorDuration = terminalOperationErrorDuration
        self.clientIdentityRetryDelays = clientIdentityRetryDelays
        self.sleep = sleep
        remoteExitStatusStore = RemoteExitStatusStore(
            directory: remoteExitStatusDirectory
        )
    }

    func attach(
        hostID: UUID,
        name: String,
        host: CommandHost,
        socketName: String? = nil,
        tmuxAttachMode: TmuxAttachMode? = nil,
        launchMode: TmuxAttachmentLaunchMode = .attach,
        initialCommand: String? = nil,
        workingDirectory: String? = nil,
        openWorkspace: Bool = false,
        kwtWorktreeIdentity: KwtWorktreeOpenIdentity? = nil,
        kwtProtectedWorktreeIdentity:
        KwtProtectedWorktreeOpenIdentity? = nil,
        kwtExpectedSessionName: String? = nil,
        sessionIdentity: TmuxSessionIdentity? = nil,
        expectedAttachIdentity: TmuxSessionIdentity? = nil,
        expectedRouteIdentity: String? = nil,
        ignoresClientSize: Bool = false,
        previewGridSize: TmuxGridSize? = nil
    ) -> BorrowedTmuxSessionHandle {
        let key = NativeTmuxSessionKey(
            hostID: hostID,
            name: name,
            socketName: socketName,
            tmuxAttachMode: tmuxAttachMode
        )
        if let existing = handlesByKey[key],
           targetHostsByHandle[existing.id] != host {
            removeHandle(existing, for: key)
        }
        let handle = handlesByKey[key]
            ?? BorrowedTmuxSessionHandle(
                id: UUID(),
                hostID: hostID,
                name: name,
                surfaceID: UUID(),
                socketName: socketName,
                tmuxAttachMode: tmuxAttachMode
            )
        handlesByKey[key] = handle
        targetHostsByHandle[handle.id] = host
        attachmentClosures.removeValue(forKey: handle.id)
        surfaceLaunchFailureIDs.removeValue(forKey: handle.id)
        closedLaunchedHandles.remove(handle.id)

        guard !isShuttingDown,
              attachments[handle.id] == nil,
              !provisioningHandles.contains(handle.id)
        else { return handle }

        provisioningHandles.insert(handle.id)
        onStateChanged?(handle, .connecting)
        let tmuxResolutionCache = tmuxResolutionCache
        let tmuxPathProvider = tmuxPathProvider
        let remoteTmuxPathProvider = remoteTmuxPathProvider
        let remoteConnectionProvider = remoteConnectionProvider
        let attachmentCleanup = attachmentCleanupTails[key]?.task
        provisioningTasks[handle.id] = Task { [weak self] in
            do {
                await attachmentCleanup?.value
                try Task.checkCancellation()
                let sshConnection: KwtSSHConnection?
                let sshConnectionSnapshot: SSHConnectionArgumentsSnapshot
                if case let .ssh(info) = host {
                    let connection = try await remoteConnectionProvider(
                        hostID,
                        info
                    )
                    if let expectedRouteIdentity,
                       connection.routeIdentity != expectedRouteIdentity {
                        try? await connection.release()
                        throw KwtSSHLeaseError.routeChanged
                    }
                    sshConnection = connection
                    sshConnectionSnapshot = SSHConnectionArgumentsSnapshot(
                        connection
                    )
                } else {
                    sshConnection = nil
                    sshConnectionSnapshot = SSHConnectionArgumentsSnapshot(
                        arguments: []
                    )
                }
                let cacheKey = NativeTmuxPathCacheKey(
                    host: host,
                    routeIdentity: sshConnection?.routeIdentity ?? "local"
                )
                let resolution = await BlockingTask.run(priority: .userInitiated) {
                    tmuxResolutionCache.resolve(key: cacheKey) {
                        switch host {
                        case .local:
                            return tmuxPathProvider()
                        case let .ssh(info):
                            return remoteTmuxPathProvider(
                                info,
                                sshConnectionSnapshot.arguments
                            )
                        }
                    }
                }
                // Setup probes ran beside the terminal's place; its own
                // session counts from here, just before it launches.
                do {
                    try await sshConnection?.activateSessionReservation()
                } catch {
                    try? await sshConnection?.release()
                    throw error
                }
                await self?.finishAttach(
                    handle: handle,
                    host: host,
                    socketName: socketName,
                    tmuxAttachMode: tmuxAttachMode,
                    launchMode: launchMode,
                    initialCommand: launchMode == .create ? initialCommand : nil,
                    workingDirectory: workingDirectory,
                    openWorkspace: openWorkspace,
                    kwtWorktreeIdentity: kwtWorktreeIdentity,
                    kwtProtectedWorktreeIdentity:
                    kwtProtectedWorktreeIdentity,
                    kwtExpectedSessionName: kwtExpectedSessionName,
                    sessionIdentity: sessionIdentity,
                    expectedAttachIdentity: expectedAttachIdentity,
                    ignoresClientSize: ignoresClientSize,
                    previewGridSize: previewGridSize,
                    sshConnectionSnapshot: sshConnectionSnapshot,
                    sshConnection: sshConnection,
                    tmuxPathCacheKey: cacheKey,
                    resolution: resolution
                )
            } catch {
                self?.finishAttachFailure(handle: handle, error: error)
            }
        }
        return handle
    }

    private func finishAttach(
        handle: BorrowedTmuxSessionHandle,
        host: CommandHost,
        socketName: String?,
        tmuxAttachMode: TmuxAttachMode?,
        launchMode: TmuxAttachmentLaunchMode,
        initialCommand: String?,
        workingDirectory: String?,
        openWorkspace: Bool,
        kwtWorktreeIdentity: KwtWorktreeOpenIdentity?,
        kwtProtectedWorktreeIdentity: KwtProtectedWorktreeOpenIdentity?,
        kwtExpectedSessionName: String?,
        sessionIdentity: TmuxSessionIdentity?,
        expectedAttachIdentity: TmuxSessionIdentity?,
        ignoresClientSize: Bool,
        previewGridSize: TmuxGridSize?,
        sshConnectionSnapshot: SSHConnectionArgumentsSnapshot,
        sshConnection: KwtSSHConnection?,
        tmuxPathCacheKey: NativeTmuxPathCacheKey,
        resolution: Result<ResolvedTmuxBinary, TmuxBinaryError>
    ) async {
        defer {
            provisioningTasks.removeValue(forKey: handle.id)
            provisioningHandles.remove(handle.id)
        }
        let key = sessionKey(handle)
        guard handlesByKey[key] == handle,
              targetHostsByHandle[handle.id] == host,
              attachments[handle.id] == nil else {
            let release = Task { try? await sshConnection?.release() }
            await release.value
            return
        }
        switch resolution {
        case let .success(resolved):
            let attachmentID = UUID()
            let supportsClientSizing = TmuxPaneSplitter
                .supportsClientSizing(
                    version: resolved.version,
                    host: host
                )
            let pendingSizing = pendingSizingByHandle.removeValue(
                forKey: handle.id
            )
            let protectedWorkspacePath = tmuxAttachMode == .protected
                ? workingDirectory
                : nil
            let usesKwtWorkspaceAttach = NativeTmuxAttachment
                .usesKwtWorkspaceAttach(
                    launchMode: launchMode,
                    openWorkspace: openWorkspace,
                    protectedWorkspacePath: protectedWorkspacePath
                )
            let effectiveIgnoresClientSize: Bool
            let effectivePreviewGridSize: TmuxGridSize?
            switch pendingSizing {
            case .interactive:
                effectiveIgnoresClientSize = false
                effectivePreviewGridSize = nil
            case let .preview(gridSize)
                where supportsClientSizing && !usesKwtWorkspaceAttach:
                effectiveIgnoresClientSize = true
                effectivePreviewGridSize = gridSize
            case .preview:
                effectiveIgnoresClientSize = false
                effectivePreviewGridSize = nil
            case nil:
                effectiveIgnoresClientSize = supportsClientSizing
                    && ignoresClientSize
                effectivePreviewGridSize = effectiveIgnoresClientSize
                    ? previewGridSize : nil
            }
            attachments[handle.id] = NativeTmuxAttachment(
                id: attachmentID,
                host: host,
                tmuxPath: resolved.path,
                tmuxVersion: TmuxVersion(output: resolved.version)!,
                kwtPath: host.isRemote ? nil : localKwtPathProvider(),
                remoteKwtCommandPrelude: host.isRemote
                    ? remoteKwtCommandPreludeProvider()
                    : nil,
                windowsKwtRelativePath: host.isRemote
                    ? windowsKwtRelativePathProvider()
                    : nil,
                socketName: socketName,
                protectedWorkspacePath: protectedWorkspacePath,
                kwtWorktreeIdentity: kwtWorktreeIdentity,
                kwtProtectedWorktreeIdentity:
                kwtProtectedWorktreeIdentity,
                kwtExpectedSessionName: kwtExpectedSessionName,
                launchMode: launchMode,
                initialCommand: launchMode == .create ? initialCommand : nil,
                workingDirectory: workingDirectory,
                openWorkspace: openWorkspace,
                sshConnectionSnapshot: sshConnectionSnapshot,
                sshConnection: sshConnection,
                sessionIdentity: sessionIdentity,
                expectedAttachIdentity: expectedAttachIdentity,
                paneSplitClientToken: attachmentID.uuidString.lowercased(),
                clientTTYDirectory: host.isRemote ? nil : StateHome.resolved()
                    .appendingPathComponent(
                        "tmux-clients", isDirectory: true
                    ).path,
                ignoresClientSize: effectiveIgnoresClientSize,
                previewGridSize: effectivePreviewGridSize,
                supportsClientSizing: supportsClientSizing,
                supportsClientIdentity: TmuxPaneSplitter
                    .supportsClientIdentity(host: host),
                supportsPaneSplitting: TmuxPaneSplitter
                    .supportsPaneSplitting(
                        version: resolved.version,
                        host: host
                    ),
                remoteExitStatusURL: host.isRemote
                    ? remoteExitStatusStore.prepare()
                    : nil
            )
            onSurfaceReady?(handle)
        case let .failure(error):
            let release = Task {
                if case let .sshConnectionFailed(_, classification) = error,
                   classification.connectionUnusable {
                    await sshConnection?.invalidate()
                }
                try? await sshConnection?.release()
            }
            await release.value
            guard handlesByKey[key] == handle else { return }
            attachmentClosures[handle.id] = switch error {
            case let .sshConnectionFailed(_, classification)
                where classification.kind == .transport:
                .retryableTransportFailure
            default:
                .launchFailed
            }
            pendingSizingByHandle.removeValue(forKey: handle.id)
            onStateChanged?(
                handle,
                .disconnected(reason: error.localizedDescription)
            )
        }
    }

    private func finishAttachFailure(
        handle: BorrowedTmuxSessionHandle,
        error: Error
    ) {
        provisioningTasks.removeValue(forKey: handle.id)
        provisioningHandles.remove(handle.id)
        guard handlesByKey[sessionKey(handle)] == handle else { return }
        attachmentClosures[handle.id] =
            SSHConnectionFailure.retryableTransportFailure(error) == nil
                ? .launchFailed
                : .retryableTransportFailure
        pendingSizingByHandle.removeValue(forKey: handle.id)
        onStateChanged?(
            handle,
            .disconnected(reason: error.localizedDescription)
        )
    }

    func detach(
        hostID: UUID,
        name: String,
        socketName: String? = nil,
        tmuxAttachMode: TmuxAttachMode? = nil
    ) {
        let key = NativeTmuxSessionKey(
            hostID: hostID,
            name: name,
            socketName: socketName,
            tmuxAttachMode: tmuxAttachMode
        )
        guard let handle = handlesByKey.removeValue(forKey: key) else {
            return
        }
        removeHandle(handle, for: key, keyAlreadyRemoved: true)
    }

    func detach(_ handle: BorrowedTmuxSessionHandle) {
        guard let handle = currentHandle(handle) else { return }
        let key = sessionKey(handle)
        handlesByKey.removeValue(forKey: key)
        removeHandle(handle, for: key, keyAlreadyRemoved: true)
    }

    /// Moves a launched attachment to its session's new name. The tmux
    /// client stays attached across `rename-session`, so the surface keeps
    /// running. Returns nil while the attachment is still provisioning or
    /// resizing; the caller replaces the attachment instead.
    func rename(
        _ handle: BorrowedTmuxSessionHandle,
        to name: String
    ) -> BorrowedTmuxSessionHandle? {
        let oldKey = sessionKey(handle)
        var renamed = handle
        renamed.name = name
        let newKey = sessionKey(renamed)
        guard !isShuttingDown,
              handlesByKey[oldKey] == handle,
              handlesByKey[newKey] == nil,
              isSettled(handle)
        else { return nil }
        handlesByKey.removeValue(forKey: oldKey)
        handlesByKey[newKey] = renamed
        // Splits and Find target the exact client, not the session name, so
        // they keep running. A client lookup reports its handle when it
        // finishes, so it restarts with the renamed one, and the surface
        // callbacks that captured the old name are reinstalled.
        paneSplitClientBindings.removeValue(forKey: handle.id)?.task.cancel()
        if hasLaunched(renamed),
           terminalCoordinator.paneSurfaceIfPresent(
               for: surfaceKey(renamed)
           ) != nil {
            _ = surface(handle: renamed)
        }
        return renamed
    }

    /// A handle that is attaching or resizing has work in flight that
    /// targets its current name.
    func isSettled(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        !provisioningHandles.contains(handle.id)
            && pendingSizingByHandle[handle.id] == nil
            && sizingTransitionTasks[handle.id]?.isEmpty ?? true
    }

    /// Callbacks can outlive a rename, so they resolve the handle by id.
    private func currentHandle(
        _ handle: BorrowedTmuxSessionHandle
    ) -> BorrowedTmuxSessionHandle? {
        handlesByKey.values.first { $0.id == handle.id }
    }

    @discardableResult
    func detachAll(hostID: UUID) -> [BorrowedTmuxSessionHandle] {
        let entries = handlesByKey.filter { $0.key.hostID == hostID }
        for (key, handle) in entries {
            removeHandle(handle, for: key)
        }
        return entries.map(\.value)
    }

    private func removeHandle(
        _ handle: BorrowedTmuxSessionHandle,
        for key: NativeTmuxSessionKey,
        keyAlreadyRemoved: Bool = false
    ) {
        if !keyAlreadyRemoved {
            handlesByKey.removeValue(forKey: key)
        }
        let provisioningTask = provisioningTasks.removeValue(
            forKey: handle.id
        )
        provisioningTask?.cancel()
        cancelPaneSplits(handleID: handle.id)
        provisioningHandles.remove(handle.id)
        targetHostsByHandle.removeValue(forKey: handle.id)
        let attachment = attachments.removeValue(forKey: handle.id)
        cancelSizingTransitionsAndRelease(
            handleID: handle.id,
            key: key,
            attachment: attachment,
            provisioningTask: provisioningTask,
            removesRemoteExitStatus: true
        )
        attachmentClosures.removeValue(forKey: handle.id)
        surfaceLaunchFailureIDs.removeValue(forKey: handle.id)
        launchedAttachmentIDs.removeValue(forKey: handle.id)
        closedLaunchedHandles.remove(handle.id)
        keyboardSuspendedHandles.remove(handle.id)
        reportedConnectedAttachmentIDs.removeValue(forKey: handle.id)
        deferredPresentationStyleHandles.remove(handle.id)
        pendingSizingByHandle.removeValue(forKey: handle.id)
        terminalCoordinator.removeSurface(for: surfaceKey(handle))
    }

    func hasLaunched(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        guard let attachment = attachments[handle.id] else { return false }
        return launchedAttachmentIDs[handle.id] == attachment.id
    }

    func closedAttachmentHadLaunched(
        _ handle: BorrowedTmuxSessionHandle
    ) -> Bool {
        closedLaunchedHandles.contains(handle.id)
    }

    func isProvisioning(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        provisioningHandles.contains(handle.id)
    }

    func hasClosedAttachment(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        attachmentClosures[handle.id] != nil
    }

    func attachmentClosure(
        _ handle: BorrowedTmuxSessionHandle
    ) -> BorrowedTmuxAttachmentClosure? {
        attachmentClosures[handle.id]
    }

    func attachmentRouteIdentity(
        _ handle: BorrowedTmuxSessionHandle
    ) -> String? {
        attachments[handle.id]?.sshConnectionSnapshot.routeIdentity
    }

    func attachmentConnectionSnapshot(
        _ handle: BorrowedTmuxSessionHandle
    ) -> SSHConnectionArgumentsSnapshot? {
        attachments[handle.id]?.sshConnectionSnapshot
    }

    func hasDeferredPresentationStyle(
        _ handle: BorrowedTmuxSessionHandle
    ) -> Bool {
        deferredPresentationStyleHandles.contains(handle.id)
    }

    func shouldApplyPresentationStyle(
        _ handle: BorrowedTmuxSessionHandle
    ) -> Bool {
        guard let attachment = attachments[handle.id] else { return false }
        return attachment.launchMode == .create
            || appliesPresentationStyleToExistingSessionsProvider()
    }

    func markDeferredPresentationStyleApplied(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        deferredPresentationStyleHandles.remove(handle.id)
    }

    func updatePreviewGridSize(
        _ gridSize: TmuxGridSize?,
        for handle: BorrowedTmuxSessionHandle
    ) {
        // Inventory refreshes repeat the current grid. Reapplying it resizes
        // and rerenders every hidden surface even when tmux did not change.
        guard !interactiveSizingTransitionHandles.contains(handle.id),
              var attachment = attachments[handle.id],
              attachment.ignoresClientSize,
              attachment.previewGridSize != gridSize
        else { return }
        attachment.previewGridSize = gridSize
        attachments[handle.id] = attachment
        guard let gridSize,
              let surface = terminalCoordinator.paneSurfaceIfPresent(
                  for: surfaceKey(handle)
              )
        else { return }
        _ = surface.sizeForPreviewGrid(
            columns: gridSize.columns,
            rows: gridSize.rows
        )
    }

    func enableInteractiveSizing(
        for handle: BorrowedTmuxSessionHandle
    ) async -> TmuxClientSizingTransitionResult {
        await serializeSizingTransition(for: handle) { [self] in
            await performEnableInteractiveSizing(for: handle)
        }
    }

    private func performEnableInteractiveSizing(
        for handle: BorrowedTmuxSessionHandle
    ) async -> TmuxClientSizingTransitionResult {
        guard var attachment = attachments[handle.id] else {
            if provisioningHandles.contains(handle.id) {
                pendingSizingByHandle[handle.id] = .interactive
                return .pending
            }
            return .failure(TmuxPaneSplitFailure(
                host: targetHostsByHandle[handle.id]?.displayName
                    ?? "the selected host",
                sessionName: handle.name,
                status: 75,
                diagnostic: "The tmux attachment is unavailable."
            ))
        }
        guard attachment.ignoresClientSize else { return .applied }
        guard launchedAttachmentIDs[handle.id] == attachment.id else {
            attachment.ignoresClientSize = false
            attachment.previewGridSize = nil
            attachments[handle.id] = attachment
            return .applied
        }
        let attachmentID = attachment.id
        var target = paneSplitTarget(
            handle: handle,
            attachment: attachment,
            expectedIdentity: attachment.sessionIdentity
        )
        let identityResult = await paneSplitter.clientIdentity(target: target)
        guard !Task.isCancelled,
              attachments[handle.id]?.id == attachmentID
        else { return .stale }
        switch identityResult {
        case let .success(client):
            if let expectedClient = target.expectedClient,
               !client.matchesClient(expectedClient) {
                return .failure(TmuxPaneSplitFailure(
                    host: target.host.displayName,
                    sessionName: target.sessionName,
                    status: 75,
                    diagnostic: "The attached tmux session changed."
                ))
            }
            paneSplitClients[handle.id] = client
            target.expectedIdentity = client.sessionIdentity
            target.expectedClient = client
        case let .failure(failure):
            return .failure(failure)
        }
        interactiveSizingTransitionHandles.insert(handle.id)
        defer { interactiveSizingTransitionHandles.remove(handle.id) }
        terminalCoordinator.paneSurfaceIfPresent(
            for: surfaceKey(handle)
        )?.clearPreviewGridSize()
        let failure = await paneSplitter.enableSizing(target: target)
        guard !Task.isCancelled,
              attachments[handle.id]?.id == attachmentID
        else { return .stale }
        guard let failure else {
            terminalCoordinator.paneSurfaceIfPresent(
                for: surfaceKey(handle)
            )?.clearPreviewGridSize()
            var promoted = attachment
            promoted.ignoresClientSize = false
            promoted.previewGridSize = nil
            attachments[handle.id] = promoted
            return .applied
        }
        return .failure(failure)
    }

    func restorePreviewSizing(
        _ gridSize: TmuxGridSize?,
        for handle: BorrowedTmuxSessionHandle
    ) async -> TmuxClientSizingTransitionResult {
        await serializeSizingTransition(for: handle) { [self] in
            await performRestorePreviewSizing(gridSize, for: handle)
        }
    }

    private func performRestorePreviewSizing(
        _ gridSize: TmuxGridSize?,
        for handle: BorrowedTmuxSessionHandle
    ) async -> TmuxClientSizingTransitionResult {
        guard var attachment = attachments[handle.id] else {
            if provisioningHandles.contains(handle.id) {
                pendingSizingByHandle[handle.id] = .preview(gridSize)
                return .pending
            }
            return .failure(TmuxPaneSplitFailure(
                host: targetHostsByHandle[handle.id]?.displayName
                    ?? "the selected host",
                sessionName: handle.name,
                status: 75,
                diagnostic: "The tmux attachment is unavailable."
            ))
        }
        guard attachment.supportsClientSizing else {
            return .failure(TmuxPaneSplitFailure(
                host: attachment.host.displayName,
                sessionName: handle.name,
                status: 75,
                diagnostic: "The tmux version cannot safely update one client."
            ))
        }
        if attachment.ignoresClientSize {
            attachment.previewGridSize = gridSize
            attachments[handle.id] = attachment
            applyPreviewGridSize(gridSize, for: handle)
            return .applied
        }
        guard launchedAttachmentIDs[handle.id] == attachment.id else {
            // A local flag is only honored by a direct attach. Kwt's client
            // must be hidden on the exact client after it launches.
            guard !attachment.usesKwtWorkspaceAttach else { return .pending }
            attachment.ignoresClientSize = true
            attachment.previewGridSize = gridSize
            attachments[handle.id] = attachment
            return .applied
        }
        let attachmentID = attachment.id
        var target = paneSplitTarget(
            handle: handle,
            attachment: attachment,
            expectedIdentity: attachment.sessionIdentity
        )
        if target.expectedClient == nil {
            let identityResult = await paneSplitter.clientIdentity(
                target: target
            )
            guard !Task.isCancelled,
                  attachments[handle.id]?.id == attachmentID
            else { return .stale }
            switch identityResult {
            case let .success(client):
                paneSplitClients[handle.id] = client
                target.expectedIdentity = client.sessionIdentity
                target.expectedClient = client
            case let .failure(failure):
                return .failure(failure)
            }
        }
        let failure = await paneSplitter.disableSizing(target: target)
        guard !Task.isCancelled,
              attachments[handle.id]?.id == attachmentID
        else { return .stale }
        guard let failure else {
            attachment.ignoresClientSize = true
            attachment.previewGridSize = gridSize
            attachments[handle.id] = attachment
            applyPreviewGridSize(gridSize, for: handle)
            return .applied
        }
        return .failure(failure)
    }

    private func serializeSizingTransition(
        for handle: BorrowedTmuxSessionHandle,
        operation: @escaping @MainActor () async
            -> TmuxClientSizingTransitionResult
    ) async -> TmuxClientSizingTransitionResult {
        let predecessor = sizingTransitionTails[handle.id]
        let transitionID = UUID()
        let transition = Task { @MainActor in
            if let predecessor {
                _ = await predecessor.value
            }
            guard !Task.isCancelled else {
                return TmuxClientSizingTransitionResult.stale
            }
            return await operation()
        }
        sizingTransitionTails[handle.id] = transition
        sizingTransitionTasks[handle.id, default: [:]][transitionID] =
            transition
        let result = await withTaskCancellationHandler {
            await transition.value
        } onCancel: {
            transition.cancel()
        }
        sizingTransitionTasks[handle.id]?.removeValue(forKey: transitionID)
        if sizingTransitionTasks[handle.id]?.isEmpty == true {
            sizingTransitionTasks.removeValue(forKey: handle.id)
        }
        if sizingTransitionTails[handle.id] == transition {
            sizingTransitionTails.removeValue(forKey: handle.id)
        }
        return result
    }

    private func cancelSizingTransitions(
        handleID: UUID
    ) -> [SizingTransitionTask] {
        sizingTransitionTails.removeValue(forKey: handleID)
        let transitions = sizingTransitionTasks
            .removeValue(forKey: handleID)
            .map { Array($0.values) } ?? []
        transitions.forEach { $0.cancel() }
        return transitions
    }

    private func cancelSizingTransitionsAndRelease(
        handleID: UUID,
        key: NativeTmuxSessionKey,
        attachment: NativeTmuxAttachment?,
        provisioningTask: Task<Void, Never>? = nil,
        invalidatesConnection: Bool = false,
        removesRemoteExitStatus: Bool = false
    ) {
        let sizingTransitions = cancelSizingTransitions(handleID: handleID)
        let predecessor = attachmentCleanupTails[key]?.task
        let remoteExitStatusStore = remoteExitStatusStore
        let cleanupID = UUID()
        let cleanup = Task { [weak self] in
            await predecessor?.value
            await provisioningTask?.value
            for transition in sizingTransitions {
                _ = await transition.value
            }
            if invalidatesConnection {
                await attachment?.sshConnection?.invalidate()
            }
            if removesRemoteExitStatus {
                remoteExitStatusStore.remove(attachment?.remoteExitStatusURL)
            }
            try? await attachment?.sshConnection?.release()
            if self?.attachmentCleanupTails[key]?.id == cleanupID {
                self?.attachmentCleanupTails.removeValue(forKey: key)
            }
            self?.sizingTransitionCleanupTasks.removeValue(forKey: cleanupID)
        }
        attachmentCleanupTails[key] = AttachmentCleanupTail(
            id: cleanupID,
            task: cleanup
        )
        sizingTransitionCleanupTasks[cleanupID] = cleanup
    }

    private func applyPreviewGridSize(
        _ gridSize: TmuxGridSize?,
        for handle: BorrowedTmuxSessionHandle
    ) {
        guard let gridSize,
              let surface = terminalCoordinator.paneSurfaceIfPresent(
                  for: surfaceKey(handle)
              )
        else { return }
        _ = surface.sizeForPreviewGrid(
            columns: gridSize.columns,
            rows: gridSize.rows
        )
    }

    func requestKeyboardFocus(handle: BorrowedTmuxSessionHandle) {
        terminalCoordinator.paneSurfaceIfPresent(for: surfaceKey(handle))?.requestKeyboardFocus()
    }

    /// Keeps a session on screen but stops it taking keystrokes, such as
    /// while Ghosthub checks the session that will replace it.
    func setKeyboardInteractionSuspended(
        _ suspended: Bool,
        handle: BorrowedTmuxSessionHandle
    ) {
        if suspended {
            keyboardSuspendedHandles.insert(handle.id)
        } else {
            keyboardSuspendedHandles.remove(handle.id)
        }
        terminalCoordinator.paneSurfaceIfPresent(for: surfaceKey(handle))?
            .isKeyboardInteractionSuspended = suspended
    }

    func surface(handle: BorrowedTmuxSessionHandle) -> TerminalSurfaceView? {
        guard attachmentClosures[handle.id] == nil,
              let attachment = attachments[handle.id]
        else { return nil }
        let appliesPresentationStyle =
            attachment.launchMode == .create
                || appliesPresentationStyleToExistingSessionsProvider()
        let presentationStyle = appliesPresentationStyle
            ? presentationStyleProvider()
            : nil
        let isFirstLaunch = launchedAttachmentIDs[handle.id] != attachment.id
        let surfaceKey = surfaceKey(handle)
        let existingSurface = terminalCoordinator.paneSurfaceIfPresent(for: surfaceKey)
        let previousSurfaceIdentity = existingSurface.map { ObjectIdentifier($0) }
        let surface: (any NativeSessionPaneSurfacing)?
        if let existingSurface, existingSurface.launchError == nil {
            // SwiftUI asks again during redraws; only a new client needs a launch command.
            surface = existingSurface
        } else {
            let info = TmuxAttachmentInfo(
                sessionName: handle.name,
                host: attachment.host,
                socketName: attachment.socketName,
                workspacePath: attachment.openWorkspace
                    ? attachment.workingDirectory
                    : nil,
                kwtWorktreeIdentity: attachment.kwtWorktreeIdentity,
                kwtProtectedWorktreeIdentity:
                attachment.kwtProtectedWorktreeIdentity,
                kwtExpectedSessionName: attachment.kwtExpectedSessionName,
                protectedWorkspacePath: attachment.protectedWorkspacePath,
                expectedAttachIdentity: attachment.expectedAttachIdentity,
                presentationStyle: presentationStyle,
                launchMode: attachment.launchMode,
                initialCommand: attachment.initialCommand,
                ignoresClientSize: attachment.ignoresClientSize,
                initialClientSize: attachment.previewGridSize.map {
                    TmuxClientSize(columns: $0.columns, rows: $0.rows)
                }
            )
            surface = terminalCoordinator.paneSurface(
                for: surfaceKey,
                configuration: TerminalSurfaceConfiguration(
                    workingDirectory: NSHomeDirectory(),
                    command: info.attachCommand(
                        tmuxPath: attachment.tmuxPath,
                        kwtPath: attachment.kwtPath,
                        remoteKwtCommandPrelude:
                        attachment.remoteKwtCommandPrelude,
                        windowsKwtRelativePath:
                        attachment.windowsKwtRelativePath,
                        workingDirectory: attachment.workingDirectory,
                        sshConnectionArguments:
                        attachment.sshConnectionSnapshot.arguments,
                        remoteExitStatusPath:
                        attachment.remoteExitStatusURL?.path,
                        clientTTYToken: attachment.paneSplitClientToken,
                        localClientTTYDirectory: attachment.clientTTYDirectory
                    )
                )
            )
        }
        guard let surface else {
            failSurfaceLaunch(
                handle,
                reason: "Ghosthub could not create the terminal surface."
            )
            return nil
        }
        (surface as? TerminalSurfaceView)?.useExternalFindBackend()
        if let error = surface.launchError {
            failSurfaceLaunch(
                handle,
                reason: error.localizedDescription,
                closure: surface.launchFailureIsRetryable
                    ? .surfaceUnavailable : .launchFailed
            )
            return nil
        }
        let didCreateSurface = previousSurfaceIdentity
            != ObjectIdentifier(surface)
        if didCreateSurface {
            surface.terminalFindController = .unavailable
        }
        surface.isKeyboardInteractionSuspended =
            keyboardSuspendedHandles.contains(handle.id)
        if isFirstLaunch, appliesPresentationStyle,
           presentationStyle == nil {
            deferredPresentationStyleHandles.insert(handle.id)
        }
        surface.blocksClipboardReads = attachment.host.isRemote
        let attachmentID = attachment.id
        surface.linkOpenHandler = linkRouter.handler { [weak self] in
            self?.linkPreviewSource(handle: handle, attachmentID: attachmentID)
        }
        installImagePasteHandler(
            on: surface,
            handle: handle,
            attachment: attachment
        )
        if didCreateSurface,
           attachment.ignoresClientSize,
           let previewGridSize = attachment.previewGridSize {
            _ = surface.sizeForPreviewGrid(
                columns: previewGridSize.columns,
                rows: previewGridSize.rows
            )
        }
        let splitTarget = TmuxPaneSplitTarget(
            host: attachment.host,
            tmuxPath: attachment.tmuxPath,
            sessionName: handle.name,
            socketName: attachment.socketName,
            sshConnectionArguments: attachment.sshConnectionSnapshot.arguments,
            expectedIdentity: attachment.sessionIdentity,
            clientToken: attachment.paneSplitClientToken,
            clientTTYDirectory: attachment.clientTTYDirectory,
            expectedClient: paneSplitClients[handle.id]
        )
        if let client = paneSplitClients[handle.id],
           !surface.terminalFindController.isAvailable {
            installFindController(
                on: surface,
                handle: handle,
                attachment: attachment,
                client: client
            )
        }
        if attachment.supportsPaneSplitting {
            surface.paneSplitShortcutHandler = {
                [weak self, weak surface] shortcut in
                guard let self, let surface else { return }
                enqueuePaneSplit(
                    shortcut,
                    target: splitTarget,
                    surface: surface,
                    handle: handle,
                    attachmentID: attachment.id
                )
            }
        }
        surface.registerSurfaceCloseObserver(
            id: handle.id,
            onSurfaceClosed: { [weak self] processAlive, childExitCode in
                self?.surfaceDidClose(
                    handle,
                    processAlive: processAlive,
                    childExitCode: childExitCode
                )
            }
        )
        launchedAttachmentIDs[handle.id] = attachment.id
        startPaneSplitClientBinding(
            target: splitTarget,
            handle: handle,
            attachmentID: attachment.id
        )
        if reportedConnectedAttachmentIDs[handle.id] != attachment.id {
            reportedConnectedAttachmentIDs[handle.id] = attachment.id
            reportSurfaceStateLater(
                handle,
                state: .connected,
                requiredAttachmentID: attachment.id
            )
        }
        return surface as? TerminalSurfaceView
    }

    private func enqueuePaneSplit(
        _ shortcut: TerminalPaneSplitShortcut,
        target: TmuxPaneSplitTarget,
        surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) {
        guard let client = paneSplitClients[handle.id] else {
            presentTerminalOperationError(TmuxPaneSplitFailure(
                host: target.host.displayName,
                sessionName: target.sessionName,
                status: 75,
                diagnostic: "The attached tmux client identity is unavailable."
            ), on: surface, handle: handle, attachmentID: attachmentID)
            startPaneSplitClientBinding(
                target: target,
                handle: handle,
                attachmentID: attachmentID
            )
            return
        }
        var target = target
        target.expectedClient = client
        paneSplitRequests[handle.id, default: []].append(PaneSplitRequest(
            shortcut: shortcut,
            target: target,
            surface: surface,
            attachmentID: attachmentID
        ))
        guard paneSplitWorkers[handle.id] == nil else { return }

        let workerID = UUID()
        let task = Task { [weak self] in
            guard let self else { return }
            await runPaneSplitQueue(
                handle: handle,
                workerID: workerID
            )
        }
        paneSplitWorkers[handle.id] = PaneSplitWorker(
            id: workerID,
            task: task
        )
    }

    /// Relative paths in a link use the folder of the attached client's pane,
    /// which the fetch checks on the host against this client's server and
    /// session.
    private func linkPreviewSource(
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) -> TerminalPreviewSource? {
        guard let attachment = attachments[handle.id],
              attachment.id == attachmentID,
              launchedAttachmentIDs[handle.id] == attachmentID
        else { return nil }
        let workingDirectory: TerminalPreviewWorkingDirectory =
            paneSplitClients[handle.id].map { client in
                .tmuxClient(TmuxPreviewClient(
                    tmuxPath: attachment.tmuxPath,
                    socketName: attachment.socketName,
                    clientTTY: client.clientTTY,
                    serverPID: client.serverPID,
                    sessionID: client.sessionID
                ))
            } ?? .unavailable
        return TerminalPreviewSource(
            host: attachment.host,
            connectionArguments: attachment.sshConnectionSnapshot.arguments,
            workingDirectory: workingDirectory,
            connect: TerminalPreviewSource.lease(
                hostID: handle.hostID,
                host: attachment.host,
                routeIdentity: attachment.sshConnectionSnapshot.routeIdentity,
                provider: previewConnectionProvider
            )
        )
    }

    private func installImagePasteHandler(
        on surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachment: NativeTmuxAttachment
    ) {
        surface.remoteImagePasteHandler = nil
        if case let .ssh(host) = attachment.host, host.platform != .posix {
            return
        }
        let host = attachment.host
        let connectionArguments = attachment.sshConnectionSnapshot.arguments
        let attachmentID = attachment.id
        surface.remoteImagePasteHandler = { [weak self, weak surface] image in
            guard let self, let surface else { return }
            startImagePaste(
                image,
                host: host,
                connectionArguments: connectionArguments,
                surface: surface,
                handle: handle,
                attachmentID: attachmentID
            )
        }
    }

    private func startImagePaste(
        _ image: TerminalClipboardImage,
        host: CommandHost,
        connectionArguments: [String],
        surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) {
        imagePasteTasks.removeValue(forKey: handle.id)?.task.cancel()
        guard let attachment = attachments[handle.id], attachment.id == attachmentID
        else { return }
        let paneTarget = paneSplitTarget(
            handle: handle, attachment: attachment, expectedIdentity: nil
        )
        let paneSplitter = paneSplitter
        let taskID = UUID()
        let task = Task { [weak self, weak surface] in
            guard let self, let surface else { return }
            // An upload can take seconds, and tmux types the path into
            // whichever pane is active when it ends.
            async let pastedInto = paneSplitter.clientIdentity(target: paneTarget)
            let result = await imagePaster.paste(
                image,
                on: host,
                connectionArguments: connectionArguments
            )
            var paneChanged = false
            if case .success = result, case let .success(pane) = await pastedInto {
                paneChanged = await paneSplitter.clientIdentity(target: paneTarget)
                    != .success(pane)
            }
            guard !Task.isCancelled,
                  imagePasteTasks[handle.id]?.id == taskID,
                  attachments[handle.id]?.id == attachmentID,
                  launchedAttachmentIDs[handle.id] == attachmentID
            else { return }
            imagePasteTasks.removeValue(forKey: handle.id)
            switch result {
            case .success where paneChanged:
                presentTerminalOperationError(
                    "The active pane changed during the upload. Paste the image again.",
                    on: surface,
                    handle: handle,
                    attachmentID: attachmentID
                )
            case let .success(path):
                guard surface.pasteProgrammaticInput(path) else {
                    presentTerminalOperationError(
                        "Ghosthub could not deliver the image path to the terminal.",
                        on: surface,
                        handle: handle,
                        attachmentID: attachmentID
                    )
                    return
                }
                clearTerminalOperationError(on: surface, handleID: handle.id)
            case let .failure(failure):
                if SSHConnectionFailure.indicatesUnusableConnection(
                    status: failure.status,
                    output: failure.diagnostic
                ), let connection = attachments[handle.id]?.sshConnection {
                    Task { await connection.invalidate() }
                }
                presentTerminalOperationError(
                    failure.localizedDescription,
                    on: surface,
                    handle: handle,
                    attachmentID: attachmentID
                )
            }
        }
        imagePasteTasks[handle.id] = ImagePasteTask(id: taskID, task: task)
    }

    private func paneSplitTarget(
        handle: BorrowedTmuxSessionHandle,
        attachment: NativeTmuxAttachment,
        expectedIdentity: TmuxSessionIdentity?
    ) -> TmuxPaneSplitTarget {
        TmuxPaneSplitTarget(
            host: attachment.host,
            tmuxPath: attachment.tmuxPath,
            sessionName: handle.name,
            socketName: attachment.socketName,
            sshConnectionArguments: attachment.sshConnectionSnapshot.arguments,
            expectedIdentity: expectedIdentity,
            clientToken: attachment.paneSplitClientToken,
            clientTTYDirectory: attachment.clientTTYDirectory,
            expectedClient: paneSplitClients[handle.id]
        )
    }

    private func runPaneSplitQueue(
        handle: BorrowedTmuxSessionHandle,
        workerID: UUID
    ) async {
        defer {
            if paneSplitWorkers[handle.id]?.id == workerID {
                paneSplitWorkers.removeValue(forKey: handle.id)
                paneSplitRequests.removeValue(forKey: handle.id)
            }
        }

        while !Task.isCancelled {
            guard paneSplitWorkers[handle.id]?.id == workerID,
                  var requests = paneSplitRequests[handle.id],
                  !requests.isEmpty
            else { return }
            let request = requests.removeFirst()
            paneSplitRequests[handle.id] = requests
            guard attachments[handle.id]?.id == request.attachmentID,
                  launchedAttachmentIDs[handle.id] == request.attachmentID
            else { continue }

            clearTerminalOperationError(
                on: request.surface,
                handleID: handle.id
            )
            var target = request.target
            let expectedClient = target.expectedClient
                ?? paneSplitClients[handle.id]
            target.expectedClient = expectedClient
            switch await paneSplitter.clientIdentity(target: target) {
            case let .success(client):
                guard attachments[handle.id]?.id == request.attachmentID
                else { return }
                if let expectedClient,
                   !client.matchesClient(expectedClient) {
                    let failure = TmuxPaneSplitFailure(
                        host: target.host.displayName,
                        sessionName: target.sessionName,
                        status: 75,
                        diagnostic: "The attached tmux session changed."
                    )
                    presentTerminalOperationError(
                        failure,
                        on: request.surface,
                        handle: handle,
                        attachmentID: request.attachmentID
                    )
                    continue
                }
                paneSplitClients[handle.id] = client
                target.expectedIdentity = client.sessionIdentity
                target.expectedClient = client
            case let .failure(failure):
                guard !Task.isCancelled,
                      paneSplitWorkers[handle.id]?.id == workerID,
                      attachments[handle.id]?.id == request.attachmentID
                else { return }
                presentTerminalOperationError(
                    failure,
                    on: request.surface,
                    handle: handle,
                    attachmentID: request.attachmentID
                )
                continue
            }
            var failure = await paneSplitter.split(
                request.shortcut,
                target: target
            )
            guard !Task.isCancelled,
                  paneSplitWorkers[handle.id]?.id == workerID,
                  attachments[handle.id]?.id == request.attachmentID
            else { return }
            if failure?.kind == .atomicGuardChanged,
               let expectedClient = target.expectedClient {
                switch await paneSplitter.clientIdentity(target: target) {
                case let .success(client):
                    guard !Task.isCancelled,
                          paneSplitWorkers[handle.id]?.id == workerID,
                          attachments[handle.id]?.id == request.attachmentID
                    else { return }
                    guard client.matchesClient(expectedClient) else {
                        failure = TmuxPaneSplitFailure(
                            host: target.host.displayName,
                            sessionName: target.sessionName,
                            status: 75,
                            diagnostic: "The attached tmux session changed."
                        )
                        break
                    }
                    paneSplitClients[handle.id] = client
                    target.expectedClient = client
                    failure = await paneSplitter.split(
                        request.shortcut,
                        target: target
                    )
                    guard !Task.isCancelled,
                          paneSplitWorkers[handle.id]?.id == workerID,
                          attachments[handle.id]?.id == request.attachmentID
                    else { return }
                case let .failure(identityFailure):
                    failure = identityFailure
                }
            }
            if let failure {
                presentTerminalOperationError(
                    failure,
                    on: request.surface,
                    handle: handle,
                    attachmentID: request.attachmentID
                )
                AppLogger.shared.error(
                    "tmux pane split: \(failure.localizedDescription)"
                )
            } else {
                clearTerminalOperationError(
                    on: request.surface,
                    handleID: handle.id
                )
            }
        }
    }

    private func startPaneSplitClientBinding(
        target: TmuxPaneSplitTarget,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) {
        guard attachments[handle.id]?.id == attachmentID,
              launchedAttachmentIDs[handle.id] == attachmentID,
              paneSplitClients[handle.id] == nil,
              paneSplitClientBindings[handle.id] == nil
        else { return }
        guard attachments[handle.id]?.supportsClientIdentity == true else {
            if previewIdentityRetryHandles.remove(handle.id) != nil {
                unavailablePreviewIdentityHandles.insert(handle.id)
                onAttachedSessionIdentityUnavailable?(handle)
            }
            return
        }

        let bindingID = UUID()
        let task = Task { [weak self] in
            guard let self else { return }
            defer {
                if paneSplitClientBindings[handle.id]?.id == bindingID {
                    paneSplitClientBindings.removeValue(forKey: handle.id)
                }
            }
            var retryIndex = 0
            while !Task.isCancelled {
                let result = await paneSplitter.clientIdentity(target: target)
                guard !Task.isCancelled,
                      paneSplitClientBindings[handle.id]?.id == bindingID,
                      attachments[handle.id]?.id == attachmentID
                else { return }
                if case let .success(client) = result {
                    paneSplitClientBindings.removeValue(forKey: handle.id)
                    paneSplitClients[handle.id] = client
                    previewIdentityRetryHandles.remove(handle.id)
                    unavailablePreviewIdentityHandles.remove(handle.id)
                    if let surface = terminalCoordinator.paneSurfaceIfPresent(
                        for: surfaceKey(handle)
                    ) {
                        clearTerminalOperationError(on: surface, handleID: handle.id)
                        if let attachment = attachments[handle.id] {
                            installFindController(
                                on: surface,
                                handle: handle,
                                attachment: attachment,
                                client: client
                            )
                        }
                    }
                    onSurfaceReady?(handle)
                    return
                }
                if case let .failure(failure) = result {
                    invalidateUnusableConnection(
                        failure,
                        handleID: handle.id
                    )
                }
                guard retryIndex < clientIdentityRetryDelays.count else {
                    paneSplitClientBindings.removeValue(forKey: handle.id)
                    if previewIdentityRetryHandles.remove(handle.id) != nil {
                        unavailablePreviewIdentityHandles.insert(handle.id)
                        onAttachedSessionIdentityUnavailable?(handle)
                    }
                    return
                }
                let delay = clientIdentityRetryDelays[retryIndex]
                retryIndex += 1
                do {
                    try await sleep(delay)
                } catch {
                    return
                }
            }
        }
        paneSplitClientBindings[handle.id] = PaneSplitClientBinding(
            id: bindingID,
            task: task
        )
    }

    private func installFindController(
        on surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachment: NativeTmuxAttachment,
        client: TmuxAttachedClientIdentity
    ) {
        surface.terminalFindController.close()
        let isPOSIX = switch attachment.host {
        case .local: true
        case let .ssh(info): info.platform == .posix
        }
        guard attachment.tmuxVersion >= .minimumFind, isPOSIX else {
            surface.terminalFindController = .unavailable
            return
        }
        paneSplitClients[handle.id] = client
        let concreteSurface = surface as? TerminalSurfaceView
        surface.terminalFindController = TerminalFindController(
            isAvailable: true,
            failureHandler: { [weak self, weak concreteSurface] message in
                guard let self, let concreteSurface else { return }
                presentTerminalOperationError(
                    message,
                    on: concreteSurface,
                    handle: handle,
                    attachmentID: attachment.id
                )
            },
            sessionProvider: { [weak self] in
                guard let self else { return nil }
                return TerminalFindSession(
                    search: { [weak self] query, _ in
                        guard let self else {
                            return .failure(Self.findTargetChangedFailure())
                        }
                        return await performFind(
                            .search(query),
                            handle: handle,
                            attachmentID: attachment.id
                        )
                    },
                    navigate: { [weak self] direction, _ in
                        guard let self else {
                            return .failure(Self.findTargetChangedFailure())
                        }
                        let mutation: TmuxFindMutation = direction == .next
                            ? .next : .previous
                        return await performFind(
                            mutation,
                            handle: handle,
                            attachmentID: attachment.id
                        )
                    },
                    close: { [weak self] in
                        guard let self else {
                            return Self.findTargetChangedFailure()
                        }
                        switch await performFind(
                            .cancel,
                            handle: handle,
                            attachmentID: attachment.id
                        ) {
                        case .success: return nil
                        case let .failure(failure): return failure
                        }
                    }
                )
            }
        )
    }

    private func performFind(
        _ mutation: TmuxFindMutation,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) async -> Result<TerminalFindBackendResponse, TerminalFindFailure> {
        switch await currentFindTarget(
            handle: handle,
            attachmentID: attachmentID
        ) {
        case let .success(target):
            let result = await paneFinder.perform(mutation, target: target)
            if case let .failure(failure) = result,
               failure.kind == .transport,
               mutation != .cancel {
                await invalidateFindConnection(
                    handleID: handle.id,
                    attachmentID: attachmentID
                )
            }
            return Self.findResponse(result)
        case let .failure(failure):
            return .failure(failure)
        }
    }

    private func currentFindTarget(
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) async -> Result<TmuxFindTarget, TerminalFindFailure> {
        guard let attachment = attachments[handle.id],
              attachment.id == attachmentID,
              launchedAttachmentIDs[handle.id] == attachmentID,
              let expectedClient = paneSplitClients[handle.id]
        else { return .failure(Self.findTargetChangedFailure()) }

        var identityTarget = paneSplitTarget(
            handle: handle,
            attachment: attachment,
            expectedIdentity: attachment.sessionIdentity
        )
        identityTarget.expectedClient = expectedClient
        let identity = await paneSplitter.clientIdentity(target: identityTarget)
        guard let currentAttachment = attachments[handle.id],
              currentAttachment.id == attachmentID,
              launchedAttachmentIDs[handle.id] == attachmentID
        else { return .failure(Self.findTargetChangedFailure()) }

        switch identity {
        case let .success(client):
            guard client.matchesClient(expectedClient) else {
                return .failure(Self.findTargetChangedFailure())
            }
            paneSplitClients[handle.id] = client
            return .success(TmuxFindTarget(
                host: currentAttachment.host,
                tmuxPath: currentAttachment.tmuxPath,
                tmuxVersion: currentAttachment.tmuxVersion,
                sessionName: handle.name,
                socketName: currentAttachment.socketName,
                sshConnectionArguments: currentAttachment
                    .sshConnectionSnapshot.arguments,
                expectedClient: client
            ))
        case let .failure(failure):
            await invalidateUnusableFindConnection(
                status: failure.status,
                output: failure.diagnostic,
                handleID: handle.id
            )
            return .failure(Self.findFailure(
                status: failure.status,
                host: currentAttachment.host
            ))
        }
    }

    private nonisolated static func findTargetChangedFailure()
        -> TerminalFindFailure {
        TerminalFindFailure(message: "The attached tmux session changed.")
    }

    private nonisolated static func findFailure(
        status: Int32,
        host: CommandHost
    ) -> TerminalFindFailure {
        if status == 75 {
            return findTargetChangedFailure()
        }
        if status == AccountCommandRunner.timedOutStatus
            || (status == 255 && host.isRemote) {
            return TerminalFindFailure(
                message: "Find lost its connection to tmux."
            )
        }
        return TerminalFindFailure(message: "tmux could not search this pane.")
    }

    private nonisolated static func findResponse(
        _ result: Result<TmuxFindState?, TmuxFindFailure>
    ) -> Result<TerminalFindBackendResponse, TerminalFindFailure> {
        switch result {
        case let .success(.match(total)):
            .success(.result(.match(total: total, selected: nil)))
        case .success(.noMatch):
            .success(.result(.noMatch))
        case .success(nil):
            .success(.result(.idle))
        case let .failure(failure):
            .failure(.init(message: failure.message))
        }
    }

    private func cancelPaneSplits(handleID: UUID) {
        imagePasteTasks.removeValue(forKey: handleID)?.task.cancel()
        paneSplitClientBindings.removeValue(forKey: handleID)?.task.cancel()
        paneSplitWorkers.removeValue(forKey: handleID)?.task.cancel()
        terminalOperationErrorDismissals.removeValue(forKey: handleID)?.task.cancel()
        paneSplitRequests.removeValue(forKey: handleID)
        paneSplitClients.removeValue(forKey: handleID)
        previewIdentityRetryHandles.remove(handleID)
        unavailablePreviewIdentityHandles.remove(handleID)
    }

    private func invalidateUnusableConnection(
        _ failure: TmuxPaneSplitFailure,
        handleID: UUID
    ) {
        guard SSHConnectionFailure.indicatesUnusableConnection(
            status: failure.status,
            output: failure.diagnostic
        ), let connection = attachments[handleID]?.sshConnection
        else { return }
        Task { await connection.invalidate() }
    }

    private func invalidateUnusableFindConnection(
        status: Int32,
        output: String,
        handleID: UUID
    ) async {
        guard SSHConnectionFailure.indicatesUnusableConnection(
            status: status,
            output: output
        ), let connection = attachments[handleID]?.sshConnection
        else { return }
        await connection.invalidate()
    }

    private func invalidateFindConnection(
        handleID: UUID,
        attachmentID: UUID
    ) async {
        guard let attachment = attachments[handleID],
              attachment.id == attachmentID,
              let connection = attachment.sshConnection
        else {
            return
        }
        await connection.invalidate()
    }

    private func presentTerminalOperationError(
        _ failure: TmuxPaneSplitFailure,
        on surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) {
        invalidateUnusableConnection(failure, handleID: handle.id)
        presentTerminalOperationError(
            failure.localizedDescription,
            on: surface,
            handle: handle,
            attachmentID: attachmentID
        )
    }

    private func presentTerminalOperationError(
        _ message: String,
        on surface: any NativeSessionPaneSurfacing,
        handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) {
        terminalOperationErrorDismissals.removeValue(forKey: handle.id)?.task.cancel()
        surface.terminalOperationErrorMessage = message
        let dismissalID = UUID()
        let duration = terminalOperationErrorDuration
        let task = Task { [weak self] in
            do {
                try await Task.sleep(for: duration)
            } catch {
                return
            }
            guard let self,
                  terminalOperationErrorDismissals[handle.id]?.id == dismissalID,
                  attachments[handle.id]?.id == attachmentID
            else { return }
            terminalOperationErrorDismissals.removeValue(forKey: handle.id)
            surface.terminalOperationErrorMessage = nil
        }
        terminalOperationErrorDismissals[handle.id] = TerminalOperationErrorDismissal(
            id: dismissalID,
            task: task
        )
    }

    private func clearTerminalOperationError(
        on surface: any NativeSessionPaneSurfacing,
        handleID: UUID
    ) {
        terminalOperationErrorDismissals.removeValue(forKey: handleID)?.task.cancel()
        surface.terminalOperationErrorMessage = nil
    }

    private func failSurfaceLaunch(
        _ handle: BorrowedTmuxSessionHandle,
        reason: String,
        closure: BorrowedTmuxAttachmentClosure = .launchFailed
    ) {
        AppLogger.shared.error(
            "tmux surface launch failed: \(reason) "
                + "retryable=\(closure == .surfaceUnavailable) "
                + "activeDisplays=\(DisplayAvailability.activeCount())",
            context: "tmux"
        )
        cancelPaneSplits(handleID: handle.id)
        attachmentClosures[handle.id] = closure
        let failureID = UUID()
        surfaceLaunchFailureIDs[handle.id] = failureID
        let attachment = attachments.removeValue(forKey: handle.id)
        launchedAttachmentIDs.removeValue(forKey: handle.id)
        closedLaunchedHandles.remove(handle.id)
        cancelSizingTransitionsAndRelease(
            handleID: handle.id,
            key: sessionKey(handle),
            attachment: attachment,
            removesRemoteExitStatus: true
        )
        reportedConnectedAttachmentIDs.removeValue(forKey: handle.id)
        deferredPresentationStyleHandles.remove(handle.id)
        terminalCoordinator.removeSurface(for: surfaceKey(handle))
        reportSurfaceStateLater(
            handle,
            state: .disconnected(reason: reason),
            requiredLaunchFailureID: failureID
        )
    }

    func surfaceIdentity(handle: BorrowedTmuxSessionHandle) -> UInt? {
        terminalCoordinator.surfaceIdentity(for: surfaceKey(handle))
    }

    func findController(
        _ handle: BorrowedTmuxSessionHandle
    ) -> TerminalFindController? {
        findSurface(handle)?.terminalFindController
    }

    func findSurface(
        _ handle: BorrowedTmuxSessionHandle
    ) -> (any NativeSessionPaneSurfacing)? {
        guard let attachment = attachments[handle.id],
              launchedAttachmentIDs[handle.id] == attachment.id
        else { return nil }
        return terminalCoordinator.paneSurfaceIfPresent(
            for: surfaceKey(handle)
        )
    }

    func supportsPaneSplitting(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        attachments[handle.id]?.supportsPaneSplitting == true
    }

    func supportsClientSizing(_ handle: BorrowedTmuxSessionHandle) -> Bool {
        attachments[handle.id]?.supportsClientSizing == true
    }

    func attachedSessionIdentity(
        _ handle: BorrowedTmuxSessionHandle
    ) -> TmuxSessionIdentity? {
        guard attachments[handle.id] != nil,
              hasLaunched(handle)
        else { return nil }
        return paneSplitClients[handle.id]?.sessionIdentity
    }

    func attachedSessionIdentityResolution(
        _ handle: BorrowedTmuxSessionHandle
    ) -> TmuxAttachedSessionIdentityResolution {
        guard attachments[handle.id] != nil,
              hasLaunched(handle)
        else { return .pending }
        if let identity = paneSplitClients[handle.id]?.sessionIdentity {
            return .resolved(identity)
        }
        return unavailablePreviewIdentityHandles.contains(handle.id)
            ? .unavailable
            : .pending
    }

    func requestAttachedSessionIdentity(
        _ handle: BorrowedTmuxSessionHandle
    ) {
        guard let handle = currentHandle(handle) else { return }
        previewIdentityRetryHandles.insert(handle.id)
        unavailablePreviewIdentityHandles.remove(handle.id)
        guard let attachment = attachments[handle.id],
              launchedAttachmentIDs[handle.id] == attachment.id
        else { return }
        startPaneSplitClientBinding(
            target: paneSplitTarget(
                handle: handle,
                attachment: attachment,
                expectedIdentity: attachment.sessionIdentity
            ),
            handle: handle,
            attachmentID: attachment.id
        )
    }

    func revalidateAttachedSessionIdentity(
        _ handle: BorrowedTmuxSessionHandle
    ) async -> TmuxSessionIdentity? {
        guard let attachment = attachments[handle.id],
              attachment.supportsClientIdentity,
              launchedAttachmentIDs[handle.id] == attachment.id,
              paneSplitClients[handle.id] != nil
        else { return nil }
        let attachmentID = attachment.id
        let result = await paneSplitter.clientIdentity(
            target: paneSplitTarget(
                handle: handle,
                attachment: attachment,
                expectedIdentity: nil
            ),
            priority: .utility
        )
        guard !Task.isCancelled,
              attachments[handle.id]?.id == attachmentID,
              launchedAttachmentIDs[handle.id] == attachmentID,
              case let .success(client) = result
        else { return nil }
        return client.sessionIdentity
    }

    /// Detaches the duplicate's tmux client only while the kept client is
    /// still attached to the same session. Returns false, and leaves both
    /// attached, when tmux has not identified either client or refuses. It
    /// also returns false when the duplicate was relaunched meanwhile, so
    /// the caller never closes the new attachment.
    func detachDuplicateClient(
        _ duplicate: BorrowedTmuxSessionHandle,
        keeping kept: BorrowedTmuxSessionHandle
    ) async -> Bool {
        guard let keptAttachment = attachments[kept.id],
              let duplicateAttachment = attachments[duplicate.id],
              launchedAttachmentIDs[kept.id] == keptAttachment.id,
              launchedAttachmentIDs[duplicate.id] == duplicateAttachment.id,
              paneSplitClients[kept.id] != nil,
              let duplicateClient = paneSplitClients[duplicate.id]
        else { return false }
        let detached = await paneSplitter.detachClient(
            duplicateClient,
            keeping: paneSplitTarget(
                handle: kept,
                attachment: keptAttachment,
                expectedIdentity: nil
            )
        )
        return detached && wasDetached(duplicate, attachmentID: duplicateAttachment.id)
    }

    /// Detaches a client tmux may have moved off the session it last
    /// reported, only while the session it is on now keeps another client.
    /// Returns false, and leaves it attached, when tmux has not identified
    /// the client, refuses, or the handle was relaunched meanwhile.
    func detachClientSharingSession(
        _ handle: BorrowedTmuxSessionHandle
    ) async -> Bool {
        guard let attachment = attachments[handle.id],
              launchedAttachmentIDs[handle.id] == attachment.id,
              paneSplitClients[handle.id] != nil
        else { return false }
        let detached = await paneSplitter.detachClientSharingSession(
            target: paneSplitTarget(
                handle: handle,
                attachment: attachment,
                expectedIdentity: nil
            )
        )
        return detached && wasDetached(handle, attachmentID: attachment.id)
    }

    /// The detached client's exit can remove its attachment before tmux
    /// replies; that alone is not a relaunch.
    private func wasDetached(
        _ handle: BorrowedTmuxSessionHandle,
        attachmentID: UUID
    ) -> Bool {
        if let attachment = attachments[handle.id] {
            return attachment.id == attachmentID
        }
        return !provisioningHandles.contains(handle.id)
    }

    func requestPaneSplit(
        _ shortcut: TerminalPaneSplitShortcut,
        handle: BorrowedTmuxSessionHandle,
        requiresKeyboardFocus: Bool
    ) {
        guard let surface = terminalCoordinator.paneSurfaceIfPresent(
            for: surfaceKey(handle)
        ),
            !requiresKeyboardFocus || surface.hasEffectiveKeyboardFocus
        else { return }
        surface.paneSplitShortcutHandler?(shortcut)
    }

    private func reportSurfaceStateLater(
        _ handle: BorrowedTmuxSessionHandle,
        state: ConnectionState,
        requiredAttachmentID: UUID? = nil,
        requiredLaunchFailureID: UUID? = nil
    ) {
        Task { [weak self] in
            guard let self, !isShuttingDown,
                  let handle = currentHandle(handle)
            else { return }
            if let requiredAttachmentID {
                guard attachments[handle.id]?.id == requiredAttachmentID,
                      launchedAttachmentIDs[handle.id]
                      == requiredAttachmentID,
                      attachmentClosures[handle.id] == nil
                else { return }
            }
            if let requiredLaunchFailureID {
                guard surfaceLaunchFailureIDs[handle.id]
                    == requiredLaunchFailureID
                else { return }
                surfaceLaunchFailureIDs.removeValue(forKey: handle.id)
            }
            onStateChanged?(handle, state)
        }
    }

    private func surfaceDidClose(
        _ handle: BorrowedTmuxSessionHandle,
        processAlive: Bool,
        childExitCode: UInt32?
    ) {
        guard let handle = currentHandle(handle) else { return }
        let key = sessionKey(handle)
        let attachment = attachments.removeValue(forKey: handle.id)
        let launchedAttachmentID = launchedAttachmentIDs.removeValue(
            forKey: handle.id
        )
        if attachment?.id == launchedAttachmentID {
            closedLaunchedHandles.insert(handle.id)
        } else {
            closedLaunchedHandles.remove(handle.id)
        }
        cancelPaneSplits(handleID: handle.id)
        let recordedExitCode = remoteExitStatusStore.consume(
            attachment?.remoteExitStatusURL
        )
        if let recordedExitCode {
            attachmentClosures[handle.id] = recordedExitCode == 0
                ? .detached
                : .processExited(code: recordedExitCode)
        } else {
            attachmentClosures[handle.id] = processAlive || childExitCode == 0
                ? .detached
                : .processExited(code: childExitCode)
        }
        let connectionUnusable = SSHConnectionFailure
            .presentationConnectionUnusable(
                recordedExitCode: recordedExitCode,
                childExitCode: childExitCode
            )
        cancelSizingTransitionsAndRelease(
            handleID: handle.id,
            key: key,
            attachment: attachment,
            invalidatesConnection: connectionUnusable
        )
        reportedConnectedAttachmentIDs.removeValue(forKey: handle.id)
        deferredPresentationStyleHandles.remove(handle.id)
        terminalCoordinator.removeSurface(for: surfaceKey(handle))
        onStateChanged?(
            handle,
            .disconnected(
                reason: "The tmux attachment to “\(handle.name)” closed."
            )
        )
    }

    func shutdown() async {
        isShuttingDown = true
        let handles = Array(handlesByKey.values)
        let connections = attachments.values.compactMap(\.sshConnection)
        let sizingTransitions = sizingTransitionTasks.values.flatMap(\.values)
        let sizingCleanups = Array(sizingTransitionCleanupTasks.values)
        sizingTransitions.forEach { $0.cancel() }
        sizingCleanups.forEach { $0.cancel() }
        sizingTransitionTasks.removeAll()
        sizingTransitionTails.removeAll()
        provisioningTasks.values.forEach { $0.cancel() }
        paneSplitClientBindings.values.forEach { $0.task.cancel() }
        paneSplitWorkers.values.forEach { $0.task.cancel() }
        imagePasteTasks.values.forEach { $0.task.cancel() }
        terminalOperationErrorDismissals.values.forEach { $0.task.cancel() }
        provisioningTasks.removeAll()
        paneSplitClientBindings.removeAll()
        paneSplitWorkers.removeAll()
        imagePasteTasks.removeAll()
        terminalOperationErrorDismissals.removeAll()
        paneSplitRequests.removeAll()
        paneSplitClients.removeAll()
        previewIdentityRetryHandles.removeAll()
        unavailablePreviewIdentityHandles.removeAll()
        provisioningHandles.removeAll()
        handlesByKey.removeAll()
        targetHostsByHandle.removeAll()
        for value in attachments.values {
            remoteExitStatusStore.remove(value.remoteExitStatusURL)
        }
        attachments.removeAll()
        attachmentClosures.removeAll()
        surfaceLaunchFailureIDs.removeAll()
        launchedAttachmentIDs.removeAll()
        closedLaunchedHandles.removeAll()
        reportedConnectedAttachmentIDs.removeAll()
        deferredPresentationStyleHandles.removeAll()
        pendingSizingByHandle.removeAll()
        for transition in sizingTransitions {
            _ = await transition.value
        }
        for cleanup in sizingCleanups {
            await cleanup.value
        }
        attachmentCleanupTails.removeAll()
        sizingTransitionCleanupTasks.removeAll()
        for handle in handles {
            terminalCoordinator.removeSurface(for: surfaceKey(handle))
        }
        await withTaskGroup(of: Void.self) { group in
            for connection in connections {
                group.addTask { try? await connection.release() }
            }
        }
    }

    private func surfaceKey(_ handle: BorrowedTmuxSessionHandle) -> SurfaceKey {
        SurfaceKey(
            worktreeID: handle.id,
            hostID: handle.hostID,
            target: .tmuxSession,
            leafID: handle.surfaceID
        )
    }

    private func sessionKey(
        _ handle: BorrowedTmuxSessionHandle
    ) -> NativeTmuxSessionKey {
        NativeTmuxSessionKey(
            hostID: handle.hostID,
            name: handle.name,
            socketName: handle.socketName,
            tmuxAttachMode: handle.tmuxAttachMode
        )
    }

}
