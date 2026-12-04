import AppKit
import Foundation
import GhosthubBackendTerminal
import GhosthubHerdr
import GhosthubPersistence
import GhosthubTestSupport
import GhosthubTransport
import GhosthubUI
import GhosthubWorkspace
import Synchronization
import Testing
@testable import GhosthubApp

@Suite("Workspace backend terminals", .serialized)
@MainActor
struct WorkspaceBackendTerminalTests {
    /// A terminal Ghosthub attaches on its own. Rex windows have their own
    /// tests, so these use a Herdr Core terminal.
    private nonisolated static let attachedTerminal = BackendTerminalSummary(
        kind: .herdrCore, address: "t9", title: "vim"
    )
    private nonisolated static let rexWindow = BackendTerminalSummary(
        kind: .rex, address: "session:s", title: "work", detail: "1 window",
        rexWindowIDs: ["window:01aa"]
    )
    private nonisolated static let coreTerminal = BackendTerminalSummary(
        kind: .herdrCore, address: "t7", title: "review"
    )

    private struct Environment {
        var database: WorkspaceDatabase
        var localHostID: UUID
        var host: HostSummary
        var snapshot: WorkspaceSnapshot

        func selection(_ terminal: BackendTerminalSummary) -> WorkspaceBackendTerminalSelection {
            .init(hostID: host.id, kind: terminal.kind, address: terminal.address)
        }
    }

    private func environment(
        terminals: [BackendTerminalSummary] = [attachedTerminal, coreTerminal],
        herdrSessions: [HerdrSessionSummary] = [],
        zellijSessions: [ZellijSessionSummary] = [],
        remote: Bool = false
    ) throws -> Environment {
        let local = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "This Mac",
            kind: .selfHost,
            platform: .macOS,
            herdrSessions: herdrSessions,
            herdrAvailable: !herdrSessions.isEmpty,
            backendTerminals: remote ? [] : terminals,
            zellijSessions: zellijSessions,
            zellijAvailable: !zellijSessions.isEmpty
        )
        let host = remote
            ? HostSummary(
                id: UUID(),
                configKey: "builder",
                name: "Builder",
                kind: .remote,
                platform: .linux,
                sshDestination: "dev@builder",
                backendTerminals: terminals
            )
            : local
        return try Environment(
            database: WorkspaceDatabase.inMemory(),
            localHostID: local.id,
            host: host,
            snapshot: WorkspaceSnapshot(
                hosts: remote ? [local, host] : [local], projects: [], worktrees: []
            )
        )
    }

    /// Backend listings and SSH routes the fake host reports. Tests change
    /// them to model a terminal ending or an SSH alias moving.
    private final class FakeHost: Sendable {
        let terminals: Mutex<[BackendTerminalSummary]>
        let failure = Mutex<BackendTerminalCommandError?>(nil)
        /// The route a validation sees, then the route an attach is given.
        let validationRoute = Mutex("sha256:route-a")
        let attachRoute = Mutex("sha256:route-a")
        let attaches = Mutex(0)
        /// Failures returned once each, in order, before listings succeed.
        let validationFailures = Mutex<[BackendTerminalCommandError]>([])
        let executableFailures = Mutex<[BackendTerminalCommandError]>([])
        /// Holds each validation until opened, when set.
        let validationGate = Mutex<AsyncGate?>(nil)
        /// Holds only the next validation until opened.
        let nextValidationGate = Mutex<AsyncGate?>(nil)
        /// This Mac's Herdr sessions, when a test changes them.
        let herdrSessions = Mutex<[HerdrSessionSummary]?>(nil)
        /// Holds only the next Herdr session check until opened.
        let nextHerdrValidationGate = Mutex<AsyncGate?>(nil)
        /// Holds only the next SSH connection a command borrows until opened.
        let nextConnectionGate = Mutex<AsyncGate?>(nil)

        init(_ terminals: [BackendTerminalSummary]) {
            self.terminals = Mutex(terminals)
        }

        func validate(_ kind: BackendTerminalKind) async -> BackendTerminalDiscoveryResult {
            if let gate = validationGate.withLock({ $0 }) {
                await gate.wait()
            }
            if let gate = nextValidationGate.withLock({ gate in
                defer { gate = nil }
                return gate
            }) {
                await gate.wait()
            }
            if let error = validationFailures.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
                return .failure(error)
            }
            return listing(kind)
        }

        func executable(_ kind: BackendTerminalKind)
            -> Result<String, BackendTerminalCommandError> {
            if let error = executableFailures.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
                return .failure(error)
            }
            return .success(kind == .rex ? "/opt/test/kwt" : "/opt/test/herdr-core")
        }

        func listing(_ kind: BackendTerminalKind) -> BackendTerminalDiscoveryResult {
            if let error = failure.withLock({ $0 }) {
                return .failure(error)
            }
            return .available(terminals.withLock { $0 }.filter { $0.kind == kind })
        }
    }

    private func makeTerminalModel(
        _ environment: Environment,
        store: RecordingNativeSessionSurfaceStore,
        fake: FakeHost? = nil,
        discovery: WorkspaceSceneModel.BackendTerminalDiscovery? = nil,
        herdrStore: RecordingNativeSessionSurfaceStore? = nil,
        workspaceInventoryStore: WorkspaceInventoryStore? = nil,
        zellijSessionDiscovery: @escaping WorkspaceSceneModel.ZellijSessionDiscovery = {
            _ in .unavailable
        },
        rexChannels: RexChannels = RexChannels(),
        herdrTabChannelFactory: @escaping HerdrTabChannelFactory = { _, _, _ in
            FakeRexControlChannel()
        },
        rexWindowCreation: @escaping WorkspaceSceneModel.RexWindowCreation = { _, _, _ in
            .failure(.unavailable(.rex))
        },
        rexSessionRenamer: @escaping WorkspaceSceneModel.RexSessionRenamer = { _, _, _, _ in
            .failure(.unavailable(.rex))
        },
        rexSessionKiller: @escaping WorkspaceSceneModel.RexSessionKiller = { _, _, _ in
            .failed(.unavailable(.rex))
        },
        rexSessionKillCoordinator: RexSessionKillCoordinator = RexSessionKillCoordinator(),
        startServices: Bool = false
    ) throws -> WorkspaceSceneModel {
        let fake = fake ?? FakeHost(environment.host.backendTerminals)
        let localHerdrSessions = environment.snapshot
            .host(id: environment.localHostID)?.herdrSessions ?? []
        let herdrDiscovery: WorkspaceSceneModel.HerdrSessionDiscovery = { host in
            guard host == .local else { return .available([]) }
            return .available(fake.herdrSessions.withLock { $0 } ?? localHerdrSessions)
        }
        return try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            workspaceInventoryStore: workspaceInventoryStore,
            nativeTmuxSurfaceStore: store,
            nativeHerdrSurfaceStore: herdrStore,
            nativeZellijSurfaceStore: store,
            nativeBackendTerminalSurfaceStore: store,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexControlChannelFactory: { command in
                let channel = FakeRexControlChannel()
                rexChannels.started.append((command, channel))
                return channel
            },
            herdrTabChannelFactory: herdrTabChannelFactory,
            nativeTmuxPathProvider: { successfulTmuxResolution("/usr/bin/tmux") },
            nativeHerdrPathProvider: { _ in .success("/opt/test/herdr") },
            nativeZellijPathProvider: { _ in .success("/usr/bin/zellij") },
            herdrPaneSplitCapabilityProvider: { _, _, _, _ in .success(nil) },
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            rexSessionKillCoordinator: rexSessionKillCoordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                if let gate = fake.nextConnectionGate.withLock({ gate in
                    defer { gate = nil }
                    return gate
                }) {
                    await gate.wait()
                }
                return SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                    routeIdentity: fake.validationRoute.withLock { $0 }
                ))
            },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: herdrDiscovery,
            backendTerminalDiscovery: discovery ?? { _ in
                [.rex: fake.listing(.rex), .herdrCore: fake.listing(.herdrCore)]
            },
            backendTerminalValidationDiscovery: { _, kind, _ in await fake.validate(kind) },
            rexWindowCreation: rexWindowCreation,
            rexSessionRenamer: rexSessionRenamer,
            rexSessionKiller: rexSessionKiller,
            zellijSessionDiscovery: zellijSessionDiscovery,
            presentationSSHConnectionProvider: { _, _ in
                fake.attaches.withLock { $0 += 1 }
                return testKwtSSHAttachment(routeIdentity: fake.attachRoute.withLock { $0 })
            },
            herdrSessionValidationDiscovery: { host, _ in
                if let gate = fake.nextHerdrValidationGate.withLock({ gate in
                    defer { gate = nil }
                    return gate
                }) {
                    await gate.wait()
                }
                return await herdrDiscovery(host)
            },
            tmuxReconnectIntervals: [.milliseconds(10)],
            startServices: startServices
        )
    }

    private func launchSurface(
        _ model: WorkspaceSceneModel,
        store: RecordingNativeSessionSurfaceStore,
        after previous: Int = 0
    ) async {
        await waitUntilMainActor {
            model.prepareActiveBackendTerminalSurface()
            return store.requestedKeys.count > previous
                && model.activeBorrowedBackendTerminalConnectionState == .connected
        }
    }

    /// Ends the attach client of the surface opened last.
    private func closeNewestSurface(
        _ store: RecordingNativeSessionSurfaceStore,
        closed: inout Set<UUID>,
        exitCode: UInt32
    ) throws {
        let (id, close) = try #require(store.surface.closeObservers.first {
            !closed.contains($0.key)
        })
        closed.insert(id)
        close(false, exitCode)
    }

    @Test("a terminal the host does not list is not opened")
    func unlistedTerminal() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(environment, store: store)

        await #expect(throws: BackendTerminalPresentationError.self) {
            try await model.openBackendTerminal(environment.selection(Self.attachedTerminal))
        }

        #expect(model.activeBackendTerminalSelection == nil)
        await model.shutdown()
    }

    @Test("a Herdr TUI session and a core terminal with the same name keep distinct clients")
    func herdrSessionAndCoreTerminal() async throws {
        let environment = try environment(
            herdrSessions: [.init(name: "t7", isDefault: false, state: .running)]
        )
        let store = RecordingNativeSessionSurfaceStore()
        let herdrStore = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(environment, store: store, herdrStore: herdrStore)
        let tui = WorkspaceHerdrSessionSelection(hostID: environment.host.id, name: "t7")

        try await model.openBorrowedHerdrSession(tui)
        await waitUntilMainActor {
            model.prepareActiveBorrowedHerdrSurface()
            return !herdrStore.requestedKeys.isEmpty
        }
        let tuiKey = try #require(herdrStore.requestedKeys.last)
        let core = environment.selection(Self.coreTerminal)
        try await model.openBackendTerminal(core)
        await launchSurface(model, store: store)

        #expect(model.activeBorrowedHerdrSelection == nil)
        #expect(herdrStore.removedKeys.contains(tuiKey))
        #expect(model.activeBackendTerminalSelection == core)
        let command = try #require(store.lastCommand)
        #expect(command.contains("/opt/test/herdr-core"))
        #expect(!command.contains("/opt/test/herdr'"))
        #expect(!command.contains("'session'"))
        await model.shutdown()
    }

    @Test("closing detaches the client and leaves the terminal listed")
    func closeDetaches() async throws {
        let environment = try environment()
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(environment, store: store)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)
        let key = try #require(store.requestedKeys.last)

        model.closeBackendTerminal(opened)

        #expect(model.activeBackendTerminalSelection == nil)
        #expect(store.removedKeys.contains(key))
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(Self.attachedTerminal) == true)
        await model.shutdown()
    }

    @Test("reconnecting reattaches a live terminal and retires an ended one")
    func reconnect() async throws {
        let environment = try environment()
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        // The attach client exits after a detach; the terminal still runs.
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 0)
        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.activeBorrowedBackendTerminalConnectionState != .connected)
        let attachments = store.requestedKeys.count
        model.reconnectActiveBackendTerminalNow()
        await launchSurface(model, store: store, after: attachments)
        #expect(model.activeBackendTerminalSelection == opened)

        // The program ended, so Herdr Core no longer lists it.
        try closeNewestSurface(store, closed: &closed, exitCode: 1)
        fake.terminals.withLock { $0 = [] }
        model.reconnectActiveBackendTerminalNow()
        await waitUntilMainActor { model.activeBackendTerminalSelection == nil }
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(Self.attachedTerminal) == false)
        await model.shutdown()
    }

    @Test("discovery publishes each backend and a failure keeps that backend's last listing")
    func discovery() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore()
        let calls = Mutex(0)
        let model = try makeTerminalModel(environment, store: store, discovery: { _ in
            let call = calls.withLock { $0 += 1
                return $0
            }
            if call == 1 {
                return [
                    .rex: .available([Self.rexWindow]),
                    .herdrCore: .available([Self.coreTerminal]),
                ]
            }
            return [
                .rex: .failure(.commandFailed(.rex, status: 1, stderr: "server busy")),
                .herdrCore: .unavailable,
            ]
        })
        model.startHerdrSessionDiscovery()
        await waitUntilMainActor {
            model.snapshot.host(id: environment.host.id)?.backendTerminals.count == 2
        }

        model.refreshKwtInventory()
        await waitUntilMainActor { calls.withLock { $0 } == 2
            && model.workspaceInventoryWarningsByHost[environment.host.id] != nil
        }

        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            == [Self.rexWindow])
        let warning = try #require(model.workspaceInventoryWarningsByHost[environment.host.id])
        #expect(warning.contains("server busy"))
        await model.shutdown()
    }

    @Test("a restored window reopens the terminal once fresh inventory lists it")
    func restoration() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(
            environment, store: store, fake: FakeHost([Self.attachedTerminal])
        )
        let opened = environment.selection(Self.attachedTerminal)
        model.beginRestoration(WorkspaceWindowState(
            windowID: UUID(),
            navigation: .init(hostKey: "local", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "local", kind: .herdrCore, address: opened.address)
        ))
        #expect(model.activeBackendTerminalSelection == nil)

        model.startHerdrSessionDiscovery()
        await launchSurface(model, store: store)

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.restorationState(windowID: UUID()).backendTerminal?.address == opened.address)
        await model.shutdown()
    }

    @Test("a failed open leaves the terminal that is already open")
    func failedOpenKeepsCurrentView() async throws {
        let environment = try environment()
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal, Self.coreTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)
        let key = try #require(store.requestedKeys.last)

        fake.failure.withLock {
            $0 = .commandFailed(.herdrCore, status: 255, stderr: "Connection refused")
        }
        await #expect(throws: BackendTerminalCommandError.self) {
            try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        }

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(!store.removedKeys.contains(key))
        #expect(model.activeBorrowedBackendTerminalConnectionState == .connected)
        await model.shutdown()
    }

    @Test("a terminal whose program ends closes; one still listed keeps Reconnect")
    func programEnds() async throws {
        let environment = try environment()
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        // The attach client exits, but Herdr Core still lists the terminal.
        var closed: Set<UUID> = []
        let attachments = store.requestedKeys.count
        try closeNewestSurface(store, closed: &closed, exitCode: 0)
        try await Task.sleep(for: .milliseconds(200))
        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.activeBorrowedBackendTerminalConnectionState != .connected)
        #expect(store.requestedKeys.count == attachments, "No attach starts by itself")

        model.reconnectActiveBackendTerminalNow()
        await launchSurface(model, store: store, after: attachments)

        // The program ended, so Herdr Core no longer lists the terminal.
        fake.terminals.withLock { $0 = [] }
        try closeNewestSurface(store, closed: &closed, exitCode: 0)
        await waitUntilMainActor { model.activeBackendTerminalSelection == nil }
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(Self.attachedTerminal) == false)
        await model.shutdown()
    }

    @Test("a dropped SSH connection reattaches by itself and a clean detach stays detached")
    func automaticReconnect() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(environment, store: store)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        // OpenSSH exits with status 255 when the connection drops.
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        await launchSurface(model, store: store, after: 1)
        #expect(model.activeBackendTerminalSelection == opened)

        try closeNewestSurface(store, closed: &closed, exitCode: 0)
        try await Task.sleep(for: .milliseconds(200))
        #expect(!model.backendTerminalReconnectSupervisorIsRunning)
        #expect(Set(store.requestedKeys).count == 2)
        #expect(model.activeBorrowedBackendTerminalConnectionState != .connected)
        await model.shutdown()
    }

    @Test("an attach refuses an SSH route other than the one that listed the terminal")
    func changedRouteOnOpen() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.coreTerminal])
        fake.attachRoute.withLock { $0 = "sha256:route-b" }
        let model = try makeTerminalModel(environment, store: store, fake: fake)

        try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        await waitUntilMainActor {
            if case .disconnected = model.activeBorrowedBackendTerminalConnectionState {
                return true
            }
            return false
        }

        #expect(model.activeBorrowedBackendTerminalConnectionState == .disconnected(
            reason: NativeBackendTerminalCoordinator.routeChangedReason
        ))
        #expect(store.requestedKeys.isEmpty)
        await model.shutdown()
    }

    @Test("a reconnect never moves a terminal to a different SSH route")
    func changedRouteOnReconnect() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.coreTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        await launchSurface(model, store: store)

        // The SSH alias now names another machine, which also has a "t7".
        fake.validationRoute.withLock { $0 = "sha256:route-b" }
        fake.attachRoute.withLock { $0 = "sha256:route-b" }
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        await waitUntilMainActor { !model.backendTerminalReconnectSupervisorIsRunning
            && model.activeBorrowedBackendTerminalConnectionState == .disconnected(
                reason: NativeBackendTerminalCoordinator.routeChangedReason
            )
        }

        #expect(Set(store.requestedKeys).count == 1)
        #expect(fake.attaches.withLock { $0 } == 1)
        await model.shutdown()
    }

    @Test("a scheduled sweep lets a slow discovery finish")
    func slowDiscoveryFinishes() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore()
        let cadence = AsyncGate()
        let discovery = BlockingBackendDiscovery(listing: [.rex: .available([Self.rexWindow])])
        let model = try makeTerminalModel(
            environment,
            store: store,
            discovery: { _ in discovery.discover() },
            workspaceInventoryStore: makeCadenceInventoryStore(cadence: cadence)
        )

        model.startHerdrSessionDiscovery()
        await waitUntilMainActor { discovery.starts == 1 }
        await cadence.waitUntilWaiting()
        cadence.open()
        try await Task.sleep(for: .milliseconds(100))
        discovery.release()

        await waitUntilMainActor {
            model.snapshot.host(id: environment.host.id)?.backendTerminals
                == [Self.rexWindow]
        }
        #expect(discovery.starts == 1)
        await model.shutdown()
    }

    @Test("refresh completion waits for backend terminal discovery")
    func completionWaitsForBackendTerminals() async throws {
        let environment = try environment(terminals: [])
        let discovery = BlockingBackendDiscovery(listing: [:])
        let model = try makeTerminalModel(
            environment,
            store: RecordingNativeSessionSurfaceStore(),
            discovery: { _ in discovery.discover() },
            startServices: true
        )

        await waitUntilMainActor { discovery.starts == 1 }
        #expect(!model.isWorkspaceInventoryRefreshComplete)

        discovery.release()
        await waitUntilMainActor { model.isWorkspaceInventoryRefreshComplete }
        await model.shutdown()
    }

    @Test("a clean detach reports no reason that repeats its heading")
    func cleanDetachHasNoReason() async throws {
        let environment = try environment()
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(environment, store: store)
        try await model.openBackendTerminal(environment.selection(Self.attachedTerminal))
        await launchSurface(model, store: store)

        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 0)

        #expect(model.activeBorrowedBackendTerminalConnectionState == .disconnected(reason: nil))
        await model.shutdown()
    }

    @Test("a connection that drops while Ghosthub finds the attach program reconnects")
    func droppedExecutableLookupReconnects() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        fake.executableFailures.withLock {
            $0 = [.commandFailed(
                .herdrCore, status: 255,
                stderr: "ssh: connect to host builder port 22: Connection refused"
            )]
        }
        let model = try makeTerminalModel(environment, store: store, fake: fake)

        try await model.openBackendTerminal(environment.selection(Self.attachedTerminal))
        await launchSurface(model, store: store)

        #expect(fake.attaches.withLock { $0 } == 2)
        await model.shutdown()
    }

    @Test("a saved terminal is restored after a transient validation failure")
    func restorationRetriesTransientFailure() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        fake.validationFailures.withLock {
            $0 = [.commandFailed(.herdrCore, status: 1, stderr: "server busy")]
        }
        // No scheduled refresh lists the host again, so the retry must.
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            workspaceInventoryStore: makeCadenceInventoryStore(cadence: AsyncGate())
        )
        let opened = environment.selection(Self.attachedTerminal)
        let windowID = UUID()
        model.beginRestoration(WorkspaceWindowState(
            windowID: windowID,
            navigation: .init(hostKey: "local", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "local", kind: .herdrCore, address: opened.address)
        ))

        model.startHerdrSessionDiscovery()
        await launchSurface(model, store: store)

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.restorationState(windowID: windowID).backendTerminal?.address
            == opened.address)
        await model.shutdown()
    }

    @Test("a restoration retry waits out a sweep still listing another host")
    func restorationRetryDuringSweep() async throws {
        let environment = try environment(terminals: [Self.attachedTerminal], remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        fake.validationFailures.withLock {
            $0 = [.commandFailed(.herdrCore, status: 1, stderr: "server busy")]
        }
        // This Mac's listing stays slow while the remote one is restored.
        let slowLocal = BlockingBackendDiscovery(listing: [:])
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            discovery: { host in
                host == .local ? slowLocal.discover() : [.herdrCore: fake.listing(.herdrCore)]
            }
        )
        let opened = environment.selection(Self.attachedTerminal)
        model.beginRestoration(WorkspaceWindowState(
            windowID: UUID(),
            navigation: .init(hostKey: "builder", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "builder", kind: .herdrCore, address: opened.address)
        ))

        model.startHerdrSessionDiscovery()
        await waitUntilMainActor {
            slowLocal.starts == 1 && fake.validationFailures.withLock { $0.isEmpty }
        }
        try await Task.sleep(for: .milliseconds(50))
        slowLocal.release()
        await launchSurface(model, store: store)

        #expect(model.activeBackendTerminalSelection == opened)
        await model.shutdown()
    }

    @Test("a restoration retry lists its host again after a sweep that already listed it")
    func restorationRetryAfterListedHost() async throws {
        // Only fresh inventory can confirm the saved terminal on the remote.
        let environment = try environment(terminals: [], remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        fake.validationFailures.withLock {
            $0 = [.commandFailed(.herdrCore, status: 1, stderr: "server busy")]
        }
        // This Mac's listing keeps the sweep running after the remote one,
        // and no scheduled refresh lists the remote again.
        let slowLocal = BlockingBackendDiscovery(listing: [:])
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            discovery: { host in
                host == .local ? slowLocal.discover() : [.herdrCore: fake.listing(.herdrCore)]
            },
            workspaceInventoryStore: makeCadenceInventoryStore(cadence: AsyncGate())
        )
        let opened = environment.selection(Self.attachedTerminal)
        model.beginRestoration(WorkspaceWindowState(
            windowID: UUID(),
            navigation: .init(hostKey: "builder", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "builder", kind: .herdrCore, address: opened.address)
        ))

        model.startHerdrSessionDiscovery()
        await waitUntilMainActor {
            slowLocal.starts == 1 && fake.validationFailures.withLock { $0.isEmpty }
        }
        try await Task.sleep(for: .milliseconds(50))
        slowLocal.release()
        await launchSurface(model, store: store)

        #expect(model.activeBackendTerminalSelection == opened)
        await model.shutdown()
    }

    @Test("a reconnect that needs SSH approval asks for review and resumes after it")
    func reconnectNeedsApproval() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        fake.validationFailures.withLock {
            $0 = [.commandFailed(
                .herdrCore, status: 255, stderr: "ghosthub-kwt-ssh-error:ssh_interaction_required"
            )]
        }
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        await waitUntilMainActor { model.sessionConnectionRecoveryRequest != nil }

        guard case .needsAttention(_, true) = model.activeBackendTerminalRecoveryState else {
            let state = String(describing: model.activeBackendTerminalRecoveryState)
            Issue.record("expected a connection review, got \(state)")
            await model.shutdown()
            return
        }
        #expect(!model.backendTerminalReconnectSupervisorIsRunning)
        let request = try #require(model.sessionConnectionRecoveryRequest)
        #expect(request.hostID == environment.host.id)

        model.resumeSessionReconnectAfterSSHRecovery(request)
        await launchSurface(model, store: store, after: 1)
        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.activeBackendTerminalRecoveryState == nil)
        await model.shutdown()
    }

    @Test("a Zellij session that fails to open leaves the open terminal")
    func failedZellijOpenKeepsTerminal() async throws {
        let environment = try environment(zellijSessions: [.init(name: "work")])
        let store = RecordingNativeSessionSurfaceStore()
        let model = try makeTerminalModel(
            environment,
            store: store,
            // The session ended after the sidebar listed it.
            zellijSessionDiscovery: { _ in .available([]) }
        )
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)
        let key = try #require(store.requestedKeys.last)

        model.openBorrowedZellijSession(.init(hostID: environment.host.id, name: "work"))
        await waitUntilMainActor { model.pendingZellijPresentationSelection == nil }

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(model.activeBorrowedZellijSelection == nil)
        #expect(!store.removedKeys.contains(key))
        await model.shutdown()
    }

    @Test("repeated sibling shortcuts walk past a terminal that is still opening")
    func repeatedSiblingShortcuts() async throws {
        let terminals = ["01", "02", "03"].map {
            BackendTerminalSummary(kind: .herdrCore, address: "t\($0)", title: "shell \($0)")
        }
        let environment = try environment(terminals: terminals)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost(terminals)
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let first = environment.selection(terminals[0])
        try await model.openBackendTerminal(first)
        model.selection.select(
            .backendTerminal(hostID: first.hostID, kind: first.kind, address: first.address),
            in: environment.snapshot
        )
        model.isFocusedWindow = true
        let gate = AsyncGate()
        fake.validationGate.withLock { $0 = gate }

        #expect(model.performApplicationShortcut(.nextSibling))
        #expect(model.performApplicationShortcut(.nextSibling))
        gate.open()
        await waitUntilMainActor { model.activeBackendTerminalSelection != first }

        #expect(model.activeBackendTerminalSelection == environment.selection(terminals[2]))
        await model.shutdown()
    }

    @Test("navigating elsewhere cancels a terminal shortcut that has not opened yet")
    func navigationCancelsShortcut() async throws {
        let terminals = ["01", "02"].map {
            BackendTerminalSummary(kind: .herdrCore, address: "t\($0)", title: "shell \($0)")
        }
        let environment = try environment(terminals: terminals)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost(terminals)
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let first = environment.selection(terminals[0])
        try await model.openBackendTerminal(first)
        model.selection.select(
            .backendTerminal(hostID: first.hostID, kind: first.kind, address: first.address),
            in: environment.snapshot
        )
        model.isFocusedWindow = true
        let gate = AsyncGate()
        fake.validationGate.withLock { $0 = gate }

        #expect(model.performApplicationShortcut(.nextSibling))
        model.selectFromUser(WorkspaceSelection(selectedHostID: environment.host.id))
        gate.open()
        try await Task.sleep(for: .milliseconds(100))

        #expect(model.pendingBackendTerminalShortcutSelection == nil)
        #expect(model.activeBackendTerminalSelection == first)
        await model.shutdown()
    }
    @Test("closing a terminal that waits for SSH approval withdraws its request")
    func closeWithdrawsApprovalRequest() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        fake.validationFailures.withLock {
            $0 = [.commandFailed(
                .herdrCore, status: 255, stderr: "ghosthub-kwt-ssh-error:ssh_interaction_required"
            )]
        }
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        await waitUntilMainActor { model.sessionConnectionRecoveryRequest != nil }

        model.closeBackendTerminal(opened)

        #expect(model.sessionConnectionRecoveryRequest == nil)
        await model.shutdown()
    }

    @Test("Cmd-W cancels a shortcut still checking the next terminal")
    func closeCancelsShortcut() async throws {
        let terminals = ["01", "02"].map {
            BackendTerminalSummary(kind: .herdrCore, address: "t\($0)", title: "shell \($0)")
        }
        let environment = try environment(terminals: terminals)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost(terminals)
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let first = environment.selection(terminals[0])
        try await model.openBackendTerminal(first)
        model.selection.select(
            .backendTerminal(hostID: first.hostID, kind: first.kind, address: first.address),
            in: environment.snapshot
        )
        model.isFocusedWindow = true
        let gate = AsyncGate()
        fake.validationGate.withLock { $0 = gate }

        #expect(model.performApplicationShortcut(.nextSibling))
        model.cancelPendingSessionOpens()
        model.closeBackendTerminal(first)
        gate.open()
        try await Task.sleep(for: .milliseconds(100))

        #expect(model.activeBackendTerminalSelection == nil)
        await model.shutdown()
    }

    @Test("a reconnect to a machine without the terminal keeps it for the user to reopen")
    func changedRouteWithoutTerminal() async throws {
        let environment = try environment(remote: true)
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.coreTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let core = environment.selection(Self.coreTerminal)
        try await model.openBackendTerminal(core)
        await launchSurface(model, store: store)

        // The SSH alias now names another machine, which has no "t7".
        fake.validationRoute.withLock { $0 = "sha256:route-b" }
        fake.terminals.withLock { $0 = [] }
        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        await waitUntilMainActor { !model.backendTerminalReconnectSupervisorIsRunning }

        #expect(model.activeBackendTerminalSelection == core)
        #expect(model.activeBorrowedBackendTerminalConnectionState == .disconnected(
            reason: NativeBackendTerminalCoordinator.routeChangedReason
        ))
        await model.shutdown()
    }

    @Test("a reconnect waits while another terminal is checked and resumes if it fails")
    func reconnectWaitsForOtherCheck() async throws {
        let environment = try environment(
            terminals: [Self.attachedTerminal, Self.coreTerminal], remote: true
        )
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal, Self.coreTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        let gate = AsyncGate()
        fake.nextValidationGate.withLock { $0 = gate }
        let opening = Task { @MainActor in
            try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        }
        await waitUntilMainActor { fake.nextValidationGate.withLock { $0 == nil } }

        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        try await Task.sleep(for: .milliseconds(100))
        #expect(fake.attaches.withLock { $0 } == 1)

        // The terminal being checked ended, so the open fails.
        fake.terminals.withLock { $0 = [Self.attachedTerminal] }
        gate.open()
        await #expect(throws: BackendTerminalPresentationError.self) {
            try await opening.value
        }
        await launchSurface(model, store: store, after: 1)

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(fake.attaches.withLock { $0 } == 2)
        await model.shutdown()
    }
    @Test("Cmd-W from a terminal cancels a shortcut still checking a Herdr session")
    func closeCancelsHerdrShortcut() async throws {
        let environment = try environment(
            terminals: [Self.attachedTerminal],
            herdrSessions: [.init(name: "work", isDefault: false, state: .running)]
        )
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        model.selection.select(
            .backendTerminal(hostID: opened.hostID, kind: opened.kind, address: opened.address),
            in: environment.snapshot
        )
        model.isFocusedWindow = true
        let gate = AsyncGate()
        fake.nextHerdrValidationGate.withLock { $0 = gate }

        #expect(model.performApplicationShortcut(.nextSibling))
        #expect(model.pendingHerdrShortcutSelection?.name == "work")
        model.cancelPendingSessionOpens()
        model.closeBackendTerminal(opened)
        gate.open()
        try await Task.sleep(for: .milliseconds(100))

        #expect(model.activeBorrowedHerdrSelection == nil)
        #expect(model.activeBackendTerminalSelection == nil)
        await model.shutdown()
    }

    @Test("a terminal's reconnect waits while a Herdr session is checked")
    func reconnectWaitsForHerdrCheck() async throws {
        let environment = try environment(
            terminals: [Self.attachedTerminal],
            herdrSessions: [.init(name: "work", isDefault: false, state: .running)],
            remote: true
        )
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        let gate = AsyncGate()
        fake.nextHerdrValidationGate.withLock { $0 = gate }
        let opening = Task { @MainActor in
            try await model.openBorrowedHerdrSession(
                .init(hostID: environment.localHostID, name: "work")
            )
        }
        await waitUntilMainActor { fake.nextHerdrValidationGate.withLock { $0 == nil } }

        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        try await Task.sleep(for: .milliseconds(100))
        #expect(fake.attaches.withLock { $0 } == 1)

        // The Herdr session ended, so its open fails and the terminal
        // reconnects.
        fake.herdrSessions.withLock { $0 = [] }
        gate.open()
        await #expect(throws: (any Error).self) { try await opening.value }
        await launchSurface(model, store: store, after: 1)

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(fake.attaches.withLock { $0 } == 2)
        await model.shutdown()
    }

    @Test("a terminal takes no input and holds its reconnect while a Zellij session is checked")
    func zellijCheckHoldsTerminal() async throws {
        let environment = try environment(
            terminals: [Self.attachedTerminal],
            zellijSessions: [.init(name: "work")],
            remote: true
        )
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let gate = AsyncGate()
        let gated = Mutex(false)
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            zellijSessionDiscovery: { _ in
                if gated.withLock({ $0 }) {
                    await gate.wait()
                }
                // The session ended after the sidebar listed it.
                return .available([])
            }
        )
        let opened = environment.selection(Self.attachedTerminal)
        try await model.openBackendTerminal(opened)
        await launchSurface(model, store: store)

        gated.withLock { $0 = true }
        model.openBorrowedZellijSession(.init(hostID: environment.localHostID, name: "work"))
        #expect(model.isCheckingSessionPresentation)
        #expect(store.surface.isKeyboardInteractionSuspended)

        var closed: Set<UUID> = []
        try closeNewestSurface(store, closed: &closed, exitCode: 255)
        try await Task.sleep(for: .milliseconds(100))
        #expect(fake.attaches.withLock { $0 } == 1)

        gate.open()
        await waitUntilMainActor { model.pendingZellijPresentationSelection == nil }
        await launchSurface(model, store: store, after: 1)

        #expect(model.activeBackendTerminalSelection == opened)
        #expect(fake.attaches.withLock { $0 } == 2)
        #expect(!store.surface.isKeyboardInteractionSuspended)
        await model.shutdown()
    }

    @Test("a tmux session takes no input until the terminal replacing it is checked")
    func terminalCheckHoldsTmux() async throws {
        let environment = try environment(terminals: [Self.attachedTerminal])
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(environment, store: store, fake: fake)
        let tmux = WorkspaceTmuxSessionSelection(hostID: environment.host.id, name: "tmux-work")
        model.openBorrowedTmuxSession(tmux)
        await waitUntilMainActor {
            model.prepareActiveBorrowedTmuxSurface()
            return store.requestedKeys.contains { $0.target == .tmuxSession }
        }

        let gate = AsyncGate()
        fake.nextValidationGate.withLock { $0 = gate }
        let opening = Task { @MainActor in
            try await model.openBackendTerminal(environment.selection(Self.attachedTerminal))
        }
        await waitUntilMainActor { fake.nextValidationGate.withLock { $0 == nil } }
        #expect(store.surface.isKeyboardInteractionSuspended)

        // The terminal ended, so the open fails and tmux stays.
        fake.terminals.withLock { $0 = [] }
        gate.open()
        await #expect(throws: (any Error).self) { try await opening.value }

        #expect(model.activeBorrowedTmuxSelection == tmux)
        #expect(!store.surface.isKeyboardInteractionSuspended)
        await model.shutdown()
    }

    @Test(
        "a tmux session takes focus back when a Zellij open fails, unless focus moved",
        arguments: [false, true]
    )
    func failedZellijOpenRestoresTmuxFocus(focusMoved: Bool) async throws {
        let environment = try environment(terminals: [], zellijSessions: [.init(name: "work")])
        let store = RecordingNativeSessionSurfaceStore()
        let gate = AsyncGate()
        let model = try makeTerminalModel(
            environment,
            store: store,
            zellijSessionDiscovery: { _ in
                await gate.wait()
                // The session ended after the sidebar listed it.
                return .available([])
            }
        )
        let tmux = WorkspaceTmuxSessionSelection(hostID: environment.host.id, name: "tmux-work")
        model.openBorrowedTmuxSession(tmux)
        await waitUntilMainActor {
            model.prepareActiveBorrowedTmuxSurface()
            return store.requestedKeys.contains { $0.target == .tmuxSession }
        }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 800, height: 600),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        let elsewhere = NSTextView(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        window.contentView = elsewhere
        model.workspaceWindow = window

        model.openBorrowedZellijSession(.init(hostID: environment.host.id, name: "work"))
        #expect(window.firstResponder === window)
        if focusMoved {
            #expect(window.makeFirstResponder(elsewhere))
        }
        let requestsBeforeFailure = store.surface.keyboardFocusRequestCount
        gate.open()
        await waitUntilMainActor { model.pendingZellijPresentationSelection == nil }

        #expect(model.activeBorrowedTmuxSelection == tmux)
        #expect(!store.surface.isKeyboardInteractionSuspended)
        #expect(
            store.surface.keyboardFocusRequestCount
                == requestsBeforeFailure + (focusMoved ? 0 : 1)
        )
        await model.shutdown()
    }

    @Test("a Zellij session takes no input until the terminal replacing it is checked")
    func terminalCheckHoldsZellij() async throws {
        let environment = try environment(
            terminals: [Self.attachedTerminal],
            zellijSessions: [.init(name: "work")]
        )
        let store = RecordingNativeSessionSurfaceStore()
        let fake = FakeHost([Self.attachedTerminal])
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            zellijSessionDiscovery: { _ in .available(["work"]) }
        )
        let zellij = WorkspaceZellijSessionSelection(hostID: environment.host.id, name: "work")
        model.openBorrowedZellijSession(zellij)
        await waitUntilMainActor {
            model.prepareActiveBorrowedZellijSurface()
            return store.requestedKeys.contains { $0.target == .zellijSession }
        }

        let gate = AsyncGate()
        fake.nextValidationGate.withLock { $0 = gate }
        let opening = Task { @MainActor in
            try await model.openBackendTerminal(environment.selection(Self.attachedTerminal))
        }
        await waitUntilMainActor { fake.nextValidationGate.withLock { $0 == nil } }
        #expect(store.surface.isKeyboardInteractionSuspended)

        fake.terminals.withLock { $0 = [] }
        gate.open()
        await #expect(throws: (any Error).self) { try await opening.value }

        #expect(model.activeBorrowedZellijSelection == zellij)
        #expect(!store.surface.isKeyboardInteractionSuspended)
        await model.shutdown()
    }

    // MARK: Rex windows

    /// The `kwt rex control` channels the scene started, newest last.
    @MainActor
    final class RexChannels {
        var started: [(command: String, channel: FakeRexControlChannel)] = []
        var latest: FakeRexControlChannel? { started.last?.channel }
    }

    private static let twoPanes = #"""
    {"split":{"split_id":"split:1","direction":"horizontal","ratio":0.5,
     "before":{"block_id":"block:a"},"after":{"block_id":"block:b"}}}
    """#

    /// Opens the Rex window row and delivers a two-pane view.
    private func openRexWindow(
        _ model: WorkspaceSceneModel,
        _ environment: Environment,
        channels: RexChannels,
        store: RecordingNativeSessionSurfaceStore
    ) async throws -> FakeRexControlChannel {
        try await model.openBackendTerminal(environment.selection(Self.rexWindow))
        await waitUntilMainActor { channels.latest != nil }
        let channel = try #require(channels.latest)
        try channel.deliver(layout: Self.twoPanes, focused: "block:a", window: "window:01aa")
        await waitUntilMainActor {
            model.shownRexWindow != nil && store.requestedKeys.count == 2
        }
        model.shownRexWindow?.container.frame = CGRect(x: 0, y: 0, width: 1000, height: 600)
        return channel
    }

    private func waitForRequest(
        _ channel: FakeRexControlChannel,
        count: Int
    ) async -> (method: String, params: NSDictionary)? {
        await waitUntilMainActor { channel.requests.count >= count }
        return channel.requests.last
    }

    @Test("a Rex window row follows the window with kwt rex control and attaches each pane")
    func rexWindowOpens() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)

        _ = try await openRexWindow(model, environment, channels: channels, store: store)

        let command = try #require(channels.started.first?.command)
        #expect(command.contains("/opt/test/kwt"))
        #expect(command.contains("control"))
        #expect(command.contains("--session"))
        #expect(command.contains("session:s"))
        #expect(model.activeBorrowedBackendTerminalConnectionState == .connected)
        #expect(store.requestedConfigurations.allSatisfy {
            $0.command?.contains("attach") == true
                && $0.command?.contains("--session") == true
                && $0.command?.contains("session:s") == true
        })
        #expect(store.requestedConfigurations.contains { $0.command?.contains("block:a") == true })
        #expect(store.requestedConfigurations.contains { $0.command?.contains("block:b") == true })
        await model.shutdown()
    }

    @Test("a new Rex session is listed for the sidebar to open")
    func rexSessionCreation() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let fake = FakeHost([Self.rexWindow])
        let created = BackendTerminalSummary(
            kind: .rex, address: "session:s2", title: "work", detail: "1 window",
            rexWindowIDs: ["window:02bb"]
        )
        let requests = Mutex<[RexWindowRequest]>([])
        let model = try makeTerminalModel(
            environment, store: store, fake: fake,
            rexWindowCreation: { _, request, _ in
                requests.withLock { $0.append(request) }
                fake.terminals.withLock { $0.append(created) }
                return .success(.init(sessionID: created.address, windowID: "window:02bb"))
            }
        )

        let selection = try await model.createRexWindow(
            RexWindowRequest(label: "work"), hostID: environment.host.id
        )

        #expect(selection == environment.selection(created))
        #expect(requests.withLock { $0 } == [RexWindowRequest(label: "work")])
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(created) == true)
        #expect(model.snapshot.host(id: environment.host.id)?.rexAvailable == true)

        fake.failure.withLock { $0 = .commandFailed(.rex, status: 1, stderr: "no server") }
        await #expect(throws: BackendTerminalCommandError.self) {
            _ = try await model.createRexWindow(RexWindowRequest(), hostID: environment.host.id)
        }
        await model.shutdown()
    }

    @Test("navigating away while a Rex session is created keeps it listed but does not open it")
    func rexCreationThenNavigation() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let fake = FakeHost([Self.rexWindow])
        let created = BackendTerminalSummary(
            kind: .rex, address: "session:s2", title: "work", detail: "1 window",
            rexWindowIDs: ["window:02bb"]
        )
        let gate = AsyncGate()
        let model = try makeTerminalModel(
            environment, store: RecordingNativeSessionSurfaceStore(), fake: fake,
            rexWindowCreation: { _, _, _ in
                await gate.wait()
                fake.terminals.withLock { $0.append(created) }
                return .success(.init(sessionID: created.address, windowID: "window:02bb"))
            }
        )
        let creating = Task {
            try await model.createRexWindow(RexWindowRequest(), hostID: environment.host.id)
        }
        await gate.waitUntilWaiting()
        // Cmd-W while Rex creates the session.
        model.cancelPendingSessionOpens()
        gate.open()

        await #expect(throws: CancellationError.self) { try await creating.value }
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(created) == true)
        await model.shutdown()
    }

    @Test("a sweep that started before a Rex session was created cannot hide it")
    func rexCreationDuringSweep() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let fake = FakeHost([Self.rexWindow])
        let created = BackendTerminalSummary(
            kind: .rex, address: "session:s2", title: "work", detail: "1 window",
            rexWindowIDs: ["window:02bb"]
        )
        // The first sweep lists the host before the session exists and
        // answers only after the session is created.
        let staleSweep = BlockingBackendDiscovery(listing: [.rex: .available([Self.rexWindow])])
        let sweeps = Mutex(0)
        let model = try makeTerminalModel(
            environment, store: RecordingNativeSessionSurfaceStore(), fake: fake,
            discovery: { _ in
                let first = sweeps.withLock { count in
                    count += 1
                    return count == 1
                }
                return first
                    ? staleSweep.discover()
                    : [.rex: fake.listing(.rex), .herdrCore: fake.listing(.herdrCore)]
            },
            rexWindowCreation: { _, _, _ in
                fake.terminals.withLock { $0.append(created) }
                return .success(.init(sessionID: created.address, windowID: "window:02bb"))
            },
            startServices: true
        )
        await waitUntilMainActor { staleSweep.starts == 1 }

        let selection = try await model.createRexWindow(
            RexWindowRequest(), hostID: environment.host.id
        )
        staleSweep.release()
        await waitUntilMainActor { model.isWorkspaceInventoryRefreshComplete }

        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals
            .contains(created) == true)
        try await model.openBackendTerminal(selection)
        #expect(model.activeBackendTerminalSelection == selection)
        await model.shutdown()
    }

    @Test("navigating away before a remote connection is ready sends nothing")
    func rexCreationCancelledBeforeSending() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let gate = AsyncGate()
        fake.nextConnectionGate.withLock { $0 = gate }
        let sent = Mutex(0)
        let model = try makeTerminalModel(
            environment, store: RecordingNativeSessionSurfaceStore(), fake: fake,
            rexWindowCreation: { _, _, _ in
                sent.withLock { $0 += 1 }
                return .success(.init(sessionID: "session:s2", windowID: "window:02bb"))
            }
        )
        let creating = Task {
            try await model.createRexWindow(RexWindowRequest(), hostID: environment.host.id)
        }
        await gate.waitUntilWaiting()
        model.selectFromUser(WorkspaceSelection(selectedHostID: environment.localHostID))
        gate.open()

        await #expect(throws: CancellationError.self) { try await creating.value }
        #expect(sent.withLock { $0 } == 0)
        await model.shutdown()
    }

    @Test("a host changed while its connection opens gets no new Rex session")
    func rexCreationHostChanged() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let gate = AsyncGate()
        fake.nextConnectionGate.withLock { $0 = gate }
        let sent = Mutex(0)
        let model = try makeTerminalModel(
            environment, store: RecordingNativeSessionSurfaceStore(), fake: fake,
            rexWindowCreation: { _, _, _ in
                sent.withLock { $0 += 1 }
                return .success(.init(sessionID: "session:s2", windowID: "window:02bb"))
            }
        )
        let creating = Task {
            try await model.createRexWindow(RexWindowRequest(), hostID: environment.host.id)
        }
        await gate.waitUntilWaiting()
        // Another window points the host somewhere else.
        let index = try #require(model.snapshot.hosts.firstIndex { $0.id == environment.host.id })
        model.snapshot.hosts[index].sshDestination = "dev@other.example.test"
        gate.open()

        await #expect(throws: BackendTerminalPresentationError.hostChanged) {
            try await creating.value
        }
        #expect(sent.withLock { $0 } == 0)
        await model.shutdown()
    }

    @Test("Rex refusing a new session reports its message")
    func rexCreationFailure() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let model = try makeTerminalModel(
            environment, store: RecordingNativeSessionSurfaceStore(),
            rexWindowCreation: { _, _, _ in
                .failure(.commandFailed(.rex, status: 1, stderr: "the Rex server is not running"))
            }
        )
        await #expect {
            _ = try await model.createRexWindow(RexWindowRequest(), hostID: environment.host.id)
        } throws: { error in
            error.localizedDescription.contains("the Rex server is not running")
        }
        await model.shutdown()
    }

    @Test("New Rex Window and window-cycling shortcuts send RPCs on the open Rex session channel")
    func rexNewWindowBesideShown() async throws {
        let environment = try environment(terminals: [Self.rexWindow, Self.coreTerminal])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        #expect(model.newRexWindowRequest == nil)
        #expect(!model.performApplicationShortcut(.newRexWindow, invocation: .menu))
        #expect(!model.performApplicationShortcut(.nextRexWindow, invocation: .menu))

        let channel = try await openRexWindow(model, environment, channels: channels, store: store)
        try channel.deliver(
            layout: Self.twoPanes, focused: "block:b", window: "window:01aa",
            terminals: #"{"block:b":{"name":"zsh ~/src","cwd":"/home/user-a/src"}}"#
        )

        let pending = try #require(model.newRexWindowRequest)
        #expect(pending.hostID == environment.host.id)
        #expect(pending.request == RexWindowRequest(
            sessionID: "session:s", cwd: "/home/user-a/src"
        ))
        #expect(model.availablePaletteApplicationShortcuts.contains(.newRexWindow))
        #expect(!model.availablePaletteApplicationShortcuts.contains(.nextRexWindow))
        #expect(model.performApplicationShortcut(.newRexWindow, invocation: .menu))
        let newWindowReq = try #require(await waitForRequest(channel, count: 1))
        #expect(newWindowReq.method == "session.new_window")
        #expect(newWindowReq.params["layout"] as? NSDictionary == [
            "block": [
                "flavor": "com.superlogical.terminal.shell",
                "options": ["cwd": "/home/user-a/src"],
            ],
        ] as NSDictionary)

        // With two windows, Next/Previous Rex Window shortcuts are active.
        let twoWindowLine = #"""
        {"type":"view","terminals":{},"view":{"revision":2,"session_id":"session:s","label":"work","active_window_id":"window:01aa","windows":[
          {"window_id":"window:01aa","label":"one","focused_block_id":"block:a","layers":[{"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[]}]},
          {"window_id":"window:02bb","label":"two","focused_block_id":"block:c","layers":[{"kind":"tiled","layout":{"block_id":"block:c"},"blocks":[]}]}
        ]}}
        """#
        try channel.deliverRaw(twoWindowLine)
        #expect(model.availablePaletteApplicationShortcuts.contains(.nextRexWindow))
        #expect(model.availablePaletteApplicationShortcuts.contains(.previousRexWindow))
        #expect(model.performApplicationShortcut(.nextRexWindow, invocation: .menu))
        #expect(await waitForRequest(channel, count: 2)?.method == "session.focus_next_window")
        #expect(model.performApplicationShortcut(.previousRexWindow, invocation: .menu))
        #expect(await waitForRequest(channel, count: 3)?.method == "session.focus_previous_window")
        await model.shutdown()
    }

    @Test("pane shortcuts reach Rex only while a Rex window is shown")
    func rexWindowShortcuts() async throws {
        let environment = try environment(terminals: [Self.rexWindow, Self.coreTerminal])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        #expect(!model.performApplicationShortcut(.focusPaneRight, invocation: .menu))
        #expect(!model.performApplicationShortcut(.zoomPane, invocation: .menu))

        let channel = try await openRexWindow(model, environment, channels: channels, store: store)

        #expect(model.performApplicationShortcut(.splitRight, invocation: .menu))
        #expect(await waitForRequest(channel, count: 1)?.method == "session.new_split")
        #expect(model.performApplicationShortcut(.focusPaneRight, invocation: .menu))
        let focus = await waitForRequest(channel, count: 2)
        #expect(focus?.method == "session.focus_block")
        #expect(focus?.params == ["block_id": "block:b"] as NSDictionary)
        #expect(!model.performApplicationShortcut(.focusPaneRight, invocation: .menu))
        #expect(model.performApplicationShortcut(.zoomPane, invocation: .menu))
        #expect(await waitForRequest(channel, count: 3)?.method == "session.zoom_block")

        // A tiled pane can float; only a floating one can be minimized.
        #expect(model.availablePaletteApplicationShortcuts.isSuperset(
            of: [.newFloatingPane, .toggleFloatingPane]
        ))
        #expect(!model.availablePaletteApplicationShortcuts.contains(.minimizeFloatingWindow))
        #expect(model.performApplicationShortcut(.toggleFloatingPane, invocation: .menu))
        #expect(await waitForRequest(channel, count: 4)?.method == "session.float_block")
        #expect(model.performApplicationShortcut(.newFloatingPane, invocation: .menu))
        #expect(await waitForRequest(channel, count: 5)?.method == "session.new_layer")

        try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        #expect(channel.isStopped)
        #expect(!model.performApplicationShortcut(.focusPaneRight, invocation: .menu))
        await model.shutdown()
    }

    private static let twoBlocks = #"[{"block_id":"block:a","label":"shell"},{"block_id":"block:b","label":"shell"}]"#

    @Test("the open Rex session's sidebar row follows its live view")
    func rexWindowLiveRow() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        let channel = try await openRexWindow(model, environment, channels: channels, store: store)
        func row() -> BackendTerminalSummary? {
            model.snapshot.hosts.flatMap(\.backendTerminals).first { $0.address == "session:s" }
        }

        let twoWindowLine = #"""
        {"type":"view","terminals":{"block:a":{"name":"vim"},"block:c":{"name":"htop"}},
         "view":{"revision":2,"session_id":"session:s","label":"backend","active_window_id":"window:01aa","windows":[
           {"window_id":"window:01aa","label":"editor","focused_block_id":"block:a",
            "layers":[{"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[]}]},
           {"window_id":"window:02bb","label":"logs","focused_block_id":"block:c",
            "layers":[{"kind":"tiled","layout":{"block_id":"block:c"},"blocks":[]}]}
         ]}}
        """#
        try channel.deliverRaw(twoWindowLine)
        await waitUntilMainActor { row()?.title == "backend" }
        #expect(row()?.detail == "2 windows")
        #expect(row()?.rexWindowIDs == ["window:01aa", "window:02bb"])

        let emptyLine = #"""
        {"type":"view","terminals":{},"view":{"revision":3,"session_id":"session:s","label":"backend","windows":[]}}
        """#
        try channel.deliverRaw(emptyLine)
        await waitUntilMainActor { row()?.detail == "0 windows" }
        await model.shutdown()
    }

    @Test("a split key reaches Rex only from a Rex pane with keyboard focus")
    func rexWindowSplitKeyNeedsFocus() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        let channel = try await openRexWindow(model, environment, channels: channels, store: store)

        // Typing elsewhere, such as in the Console Panel.
        model.splitActivePane(.right, requiresKeyboardFocus: true)
        try await Task.sleep(for: .milliseconds(50))
        #expect(channel.requests.isEmpty)

        let index = try #require(store.requestedConfigurations.firstIndex {
            $0.command?.contains("block:b") == true
        })
        let pane = try #require(
            store.paneSurfaceIfPresent(for: store.requestedKeys[index])
                as? RecordingNativeSessionPaneSurface
        )
        pane.hasEffectiveKeyboardFocus = true
        model.splitActivePane(.right, requiresKeyboardFocus: true)
        #expect(await waitForRequest(channel, count: 1)?.method == "session.new_split")
        await model.shutdown()
    }

    @Test("Close Pane asks first; closing the view leaves every pane running")
    func rexWindowClose() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        let channel = try await openRexWindow(model, environment, channels: channels, store: store)

        #expect(model.performApplicationShortcut(.closePane, invocation: .menu))
        let request = try #require(model.rexPaneCloseRequest)
        #expect(request.blockID == "block:a")
        try await Task.sleep(for: .milliseconds(50))
        #expect(channel.requests.isEmpty)
        model.confirmRexPaneClose(request)
        let close = await waitForRequest(channel, count: 1)
        #expect(close?.method == "block.close")
        #expect(close?.params == ["block_id": "block:a"] as NSDictionary)

        model.closeBackendTerminal(environment.selection(Self.rexWindow))
        #expect(channel.isStopped)
        model.confirmRexPaneClose(request)
        try await Task.sleep(for: .milliseconds(50))
        #expect(channel.requests.count == 1)
        #expect(store.removedKeys.count == 2)
        await model.shutdown()
    }

    @Test("a Rex window's panes take no input while another session is checked")
    func rexWindowHeldDuringCheck() async throws {
        let environment = try environment(terminals: [Self.rexWindow, Self.coreTerminal])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let fake = FakeHost([Self.rexWindow, Self.coreTerminal])
        let model = try makeTerminalModel(
            environment, store: store, fake: fake, rexChannels: channels
        )
        _ = try await openRexWindow(model, environment, channels: channels, store: store)
        let panes = store.requestedKeys.compactMap {
            store.paneSurfaceIfPresent(for: $0) as? RecordingNativeSessionPaneSurface
        }
        #expect(panes.count == 2)

        let gate = AsyncGate()
        fake.nextValidationGate.withLock { $0 = gate }
        let opening = Task { @MainActor in
            try await model.openBackendTerminal(environment.selection(Self.coreTerminal))
        }
        await waitUntilMainActor { fake.nextValidationGate.withLock { $0 == nil } }
        #expect(panes.allSatisfy { $0.isKeyboardInteractionSuspended })

        // The terminal ended, so the open fails and the Rex window stays.
        fake.terminals.withLock { $0 = [Self.rexWindow] }
        gate.open()
        await #expect(throws: (any Error).self) { try await opening.value }
        #expect(model.shownRexWindow != nil)
        #expect(panes.allSatisfy { !$0.isKeyboardInteractionSuspended })
        await model.shutdown()
    }

    @Test("a Rex window reconnects when SSH drops while Ghosthub finds kwt")
    func rexWindowDroppedLookupReconnects() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let fake = FakeHost([Self.rexWindow])
        fake.executableFailures.withLock {
            $0 = [.commandFailed(
                .rex, status: 255,
                stderr: "ssh: connect to host builder port 22: Connection refused"
            )]
        }
        let model = try makeTerminalModel(
            environment, store: store, fake: fake, rexChannels: channels
        )

        try await model.openBackendTerminal(environment.selection(Self.rexWindow))

        await waitUntilMainActor { channels.latest != nil }
        #expect(channels.started.count == 1)
        await model.shutdown()
    }

    // MARK: Herdr desktop tabs

    private nonisolated static let herdrTab = BackendTerminalSummary(
        kind: .herdrCore, address: "tab:tb1", title: "ready", detail: "Review · 2 panes"
    )

    @Test("a Herdr desktop tab shows its panes together, and only Herdr changes its layout")
    func herdrTabOpens() async throws {
        let environment = try environment(terminals: [Self.herdrTab, Self.coreTerminal])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        var commands: [String] = []
        let events = FakeHerdrCoreEvents()
        let model = try makeTerminalModel(
            environment, store: store,
            herdrTabChannelFactory: { address, command, _ in
                commands.append(command)
                return HerdrTabChannel(tabAddress: address, events: events) {
                    .success(HerdrCoreListing(
                        rows: [Self.herdrTab],
                        tabs: [HerdrCoreTab(
                            address: "tab:tb1", name: "ready", spaceName: "Review",
                            root: .split(
                                id: "r#0", axis: .horizontal, ratio: 0.5,
                                first: .pane("t1"), second: .pane("t2")
                            )
                        )],
                        paneNames: ["t1": "sh", "t2": "build-watch"],
                        paneDirectories: [:]
                    ))
                }
            }
        )

        try await model.openBackendTerminal(environment.selection(Self.herdrTab))
        await waitUntilMainActor {
            model.shownRexWindow != nil && store.requestedKeys.count == 2
        }
        let window = try #require(model.shownRexWindow)
        window.container.frame = CGRect(x: 0, y: 0, width: 1000, height: 600)

        let command = try #require(commands.first)
        #expect(command.contains("/opt/test/herdr-core"))
        #expect(command.contains("connect"))
        #expect(command.contains("GHOSTHUB_HC_EVENTS"))
        let attaches = store.requestedConfigurations.compactMap(\.command)
        #expect(attaches
            .contains {
                $0.contains("/opt/test/herdr-core") && $0.contains("attach") && $0.contains("t1")
            })
        #expect(attaches.contains { $0.contains("t2") })
        #expect(model.activeBorrowedBackendTerminalConnectionState == .connected)

        #expect(!model.canSplitActivePane)
        #expect(!window.container.isLayoutEditable)
        #expect(model.availablePaletteApplicationShortcuts.contains(.zoomPane))
        #expect(model.availablePaletteApplicationShortcuts.isDisjoint(
            with: [.splitRight, .splitDown, .closePane, .newFloatingPane, .toggleFloatingPane]
        ))
        #expect(!model.performApplicationShortcut(.closePane, invocation: .menu))
        #expect(!model.performApplicationShortcut(.toggleFloatingPane, invocation: .menu))
        #expect(model.newRexWindowRequest == nil)
        #expect(!model.performApplicationShortcut(.newRexWindow, invocation: .menu))

        #expect(model.performApplicationShortcut(.focusPaneRight, invocation: .menu))
        await waitUntilMainActor { model.shownRexWindow?.tree?.focusedPaneID == "t2" }
        #expect(model.performApplicationShortcut(.zoomPane, invocation: .menu))
        await waitUntilMainActor { model.shownRexWindow?.tree?.zoomedPaneID == "t2" }
        await model.shutdown()
        #expect(events.stopped)
    }

    @Test("a Rex session whose session ends closes")
    func rexWindowEnds() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let model = try makeTerminalModel(environment, store: store, rexChannels: channels)
        let channel = try await openRexWindow(model, environment, channels: channels, store: store)

        channel.onExit?(.ended)

        #expect(model.activeBackendTerminalSelection == nil)
        #expect(store.removedKeys.count == 2)
        await model.shutdown()
    }

    @Test(
        "a saved 0.14 Rex window address restores to its owning session and survives transient failures"
    )
    func rexLegacyWindowRestoration() async throws {
        let environment = try environment(terminals: [])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let fake = FakeHost([Self.rexWindow])
        let calls = Mutex(0)
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            discovery: { _ in
                let call = calls.withLock { c in
                    c += 1
                    return c
                }
                if call == 1 {
                    return [.rex: .failure(.commandFailed(.rex, status: 1, stderr: "busy"))]
                }
                return [.rex: .available([Self.rexWindow])]
            },
            rexChannels: channels
        )

        model.beginRestoration(WorkspaceWindowState(
            windowID: UUID(),
            navigation: .init(hostKey: "local", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "local", kind: .rex, address: "window:01aa")
        ))
        model.startHerdrSessionDiscovery()
        await waitUntilMainActor { calls.withLock { $0 } == 1 }
        #expect(model.activeBackendTerminalSelection == nil)

        // Second discovery succeeds with session:s owning window:01aa -> restores session:s.
        model.refreshKwtInventory()
        await waitUntilMainActor { channels.latest != nil }
        #expect(model.activeBackendTerminalSelection == environment.selection(Self.rexWindow))
        await model.shutdown()
    }

    @Test(
        "renaming a Rex session uses the open control channel or falls back to one-shot kwt rename"
    )
    func rexSessionRenameChannelAndFallback() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let oneShotRenames = Mutex<[(String, String)]>([])
        let model = try makeTerminalModel(
            environment,
            store: store,
            rexChannels: channels,
            rexSessionRenamer: { _, sessionID, label, _ in
                oneShotRenames.withLock { $0.append((sessionID, label)) }
                return .success(label)
            }
        )

        // Unopened session uses one-shot kwt rename and updates the sidebar row.
        let request = RexSessionRenameRequest(
            session: environment.selection(Self.rexWindow),
            currentLabel: "work"
        )
        try await model.renameRexSession(request, to: "--dash-name")
        #expect(oneShotRenames.withLock { $0 }.count == 1)
        #expect(oneShotRenames.withLock { $0 }.first?.0 == "session:s")
        #expect(oneShotRenames.withLock { $0 }.first?.1 == "--dash-name")
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals.first?.title
            == "--dash-name")

        // Open session routes rename over the live control channel instead of spawning kwt.
        let channel = try await openRexWindow(model, environment, channels: channels, store: store)
        try await model.renameRexSession(request, to: "live-label")
        #expect(oneShotRenames.withLock { $0 }.count == 1)
        #expect(channel.requests.last?.method == "session.set_label")
        #expect(channel.requests.last?.params == ["label": "live-label"] as NSDictionary)
        await model.shutdown()
    }

    @Test(
        "killing a Rex session fences all scenes, closes on success, keeps open on failure, and reconciles uncertain kills only on confirmed running inventory"
    )
    func rexSessionKillFenceAndReconciliation() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let sharedCoordinator = RexSessionKillCoordinator()
        let killGate = AsyncGate()
        let nextKillResult = Mutex<RexInventory.KillResult>(.killed)

        let storeA = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsA = RexChannels()
        let modelA = try makeTerminalModel(
            environment, store: storeA, fake: fake, rexChannels: channelsA,
            rexSessionKiller: { _, _, _ in
                await killGate.wait()
                return nextKillResult.withLock { $0 }
            },
            rexSessionKillCoordinator: sharedCoordinator
        )
        let storeB = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsB = RexChannels()
        let modelB = try makeTerminalModel(
            environment, store: storeB, fake: fake, rexChannels: channelsB,
            rexSessionKillCoordinator: sharedCoordinator
        )

        let selection = environment.selection(Self.rexWindow)
        _ = try await openRexWindow(modelA, environment, channels: channelsA, store: storeA)
        _ = try await openRexWindow(modelB, environment, channels: channelsB, store: storeB)

        // Part 1: Definite failure keeps views open and lifts the fence.
        let failRequest = try await modelA.prepareRexSessionKill(selection)
        nextKillResult.withLock {
            $0 = .failed(.commandFailed(.rex, status: 1, stderr: "permission denied"))
        }
        let failingKill = Task { @MainActor in
            try await modelA.killRexSession(failRequest)
        }
        await killGate.waitUntilWaiting()
        // While fenced, both views stay visible and new opens are refused.
        #expect(modelA.activeBackendTerminalSelection == selection)
        #expect(modelB.activeBackendTerminalSelection == selection)
        await #expect(throws: BackendTerminalPresentationError.self) {
            try await modelB.openBackendTerminal(selection)
        }
        killGate.open()
        await #expect(throws: BackendTerminalCommandError.self) {
            try await failingKill.value
        }
        #expect(modelA.activeBackendTerminalSelection == selection)
        #expect(modelB.activeBackendTerminalSelection == selection)

        // Part 2: Uncertain outcome (exit 4) enters reconciliation.
        // Neither .unavailable nor a transport failure settles absence; only a
        // fresh confirmed-route .available listing settles it.
        let uncertainRequest = try await modelA.prepareRexSessionKill(selection)
        let uncertainGate = AsyncGate()
        let modelCStore = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let modelCChannels = RexChannels()
        let reconciliationProbeResult = Mutex<BackendTerminalDiscoveryResult>(.unavailable)
        let modelC = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: modelCStore,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexControlChannelFactory: { command in
                let ch = FakeRexControlChannel()
                modelCChannels.started.append((command, ch))
                return ch
            },
            rexSessionKillCoordinator: sharedCoordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                    routeIdentity: fake.validationRoute.withLock { $0 }
                ))
            },
            backendTerminalDiscovery: { _ in [.rex: reconciliationProbeResult.withLock { $0 }] },
            backendTerminalValidationDiscovery: { _, _, _ in
                reconciliationProbeResult.withLock { $0 }
            },
            rexSessionKiller: { _, _, _ in
                await uncertainGate.wait()
                return .uncertain("control dropped after dispatch")
            },
            presentationSSHConnectionProvider: { _, _ in
                testKwtSSHAttachment(routeIdentity: fake.attachRoute.withLock { $0 })
            }
        )
        // Re-prepare on modelC so authority belongs to modelC.
        reconciliationProbeResult.withLock { $0 = .available([Self.rexWindow]) }
        modelC.startHerdrSessionDiscovery()
        let cKillRequest = try await modelC.prepareRexSessionKill(selection)
        modelA.cancelPreparedRexSessionKill(uncertainRequest)
        // Simulate server briefly reporting not_running during reconciliation.
        reconciliationProbeResult.withLock { $0 = .unavailable }
        let uncertainTask = Task { @MainActor in
            try await modelC.killRexSession(cKillRequest)
        }
        await uncertainGate.waitUntilWaiting()
        uncertainGate.open()
        try await uncertainTask.value

        try await Task.sleep(for: .milliseconds(50))
        // Fence MUST remain reconciling (not settled by .unavailable), views still open.
        #expect(sharedCoordinator.isReconciling(.init(
            hostID: environment.host.id, sessionID: selection.address
        )))
        #expect(modelA.activeBackendTerminalSelection == selection)
        #expect(modelB.activeBackendTerminalSelection == selection)

        // Now confirmed-route running inventory reports session:s is gone -> settles succeeded!
        reconciliationProbeResult.withLock { $0 = .available([]) }
        modelC.refreshKwtInventory()
        await waitUntilMainActor {
            modelA.activeBackendTerminalSelection == nil
                && modelB.activeBackendTerminalSelection == nil
                && !sharedCoordinator.isPending(.init(
                    hostID: environment.host.id, sessionID: selection.address
                ))
        }
        #expect(modelA.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)
        #expect(modelB.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)

        await modelA.shutdown()
        await modelB.shutdown()
        await modelC.shutdown()
    }

    @Test(
        "Rex agent attention uses live overlay, key-window view-verified acknowledgement, and a post-handoff poll barrier"
    )
    func rexAgentAttentionLifecycle() async throws {
        let doneTime = "2026-06-15T12:00:05.123456789Z"
        let doneStamp = try #require(RexTimestampParser.nanoseconds(from: doneTime))
        let staleApprovalRow = BackendTerminalSummary(
            kind: .rex, address: "session:s", title: "work", detail: "1 window",
            rexWindowIDs: ["window:01aa"],
            rexStatusesByBlock: [
                "block:a": [
                    "kwt": RexProgramStatus(
                        state: "blocked", kind: "permission", app: "codex",
                        updatedAt: "2026-06-15T12:00:04Z"
                    ),
                ],
            ]
        )
        let workingRow = BackendTerminalSummary(
            kind: .rex, address: "session:s", title: "work", detail: "1 window",
            rexWindowIDs: ["window:01aa"],
            rexStatusesByBlock: [
                "block:a": [
                    "kwt": RexProgramStatus(
                        state: "working", app: "claude-code",
                        updatedAt: "2026-06-15T12:00:01Z"
                    ),
                ],
            ]
        )

        let environment = try environment(terminals: [workingRow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let fake = FakeHost([workingRow])
        let stalePoll = BlockingBackendDiscovery(listing: [.rex: .available([staleApprovalRow])])
        let postHandoffPoll = BlockingBackendDiscovery(listing: [
            .rex: .available([
                BackendTerminalSummary(
                    kind: .rex, address: "session:s", title: "work", detail: "1 window",
                    rexWindowIDs: ["window:01aa"],
                    rexStatusesByBlock: [
                        "block:a": [
                            "kwt": RexProgramStatus(
                                state: "blocked", kind: "question", app: "claude-code",
                                updatedAt: "2026-06-15T12:02:00Z"
                            ),
                        ],
                    ]
                ),
            ]),
        ])
        let pollCount = Mutex(0)
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            discovery: { _ in
                let count = pollCount.withLock { c in
                    c += 1
                    return c
                }
                if count == 1 {
                    return stalePoll.discover()
                }
                return postHandoffPoll.discover()
            },
            rexChannels: channels
        )
        let suite = "com.ghosthub.tests.rex-attention.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let attention = AgentAttentionStore(userDefaults: defaults)
        model.agentAttentionStore = attention

        let endpointKey = AgentAttentionStore.rexEndpointKey(
            hostID: environment.host.id, sessionID: "session:s"
        )
        func currentAttention() -> AgentAttention? {
            attention.attentionByEndpoint(in: model.snapshot)[endpointKey]
        }

        // Open session:s while window is NOT focused -> connecting before first view does not ack.
        model.isFocusedWindow = false
        try await model.openBackendTerminal(environment.selection(workingRow))
        await waitUntilMainActor { channels.latest != nil }
        let channel = try #require(channels.latest)
        #expect(attention.acknowledgedRexDoneStamps.isEmpty)

        // Live control view delivers done + approval while unfocused: overlay updates immediately,
        // no acknowledgement happens while unfocused.
        let doneAndApprovalLine = #"""
        {"type":"view","terminals":{
          "block:a":{"name":"claude","statuses":{
            "kwt":{"app":"claude-code","state":"done","updated_at":"2026-06-15T12:00:05.123456789Z"},
            "native":{"app":"codex","state":"blocked","kind":"permission","updated_at":"2026-06-15T12:00:04Z"}
          }}
        },"view":{"revision":2,"session_id":"session:s","label":"work","active_window_id":"window:01aa",
         "windows":[{"window_id":"window:01aa","label":"main","focused_block_id":"block:a",
         "layers":[{"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[]}]}]}}
        """#
        try channel.deliverRaw(doneAndApprovalLine)
        await waitUntilMainActor { currentAttention() == .approval(agent: "codex") }
        #expect(attention.acknowledgedRexDoneStamps.isEmpty)

        // Focusing the key window acknowledges the exact nanosecond done stamp while approval
        // stays.
        model.isFocusedWindow = true
        await waitUntilMainActor {
            attention.acknowledgedRexDoneStamps.values.contains(doneStamp)
        }
        #expect(currentAttention() == .approval(agent: "codex"))

        // Live view clears all statuses while poll 1 is already in flight carrying stale approval.
        let clearLine = #"""
        {"type":"view","terminals":{"block:a":{"name":"zsh","statuses":{}}},
         "view":{"revision":3,"session_id":"session:s","label":"work","active_window_id":"window:01aa",
         "windows":[{"window_id":"window:01aa","label":"main","focused_block_id":"block:a",
         "layers":[{"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[]}]}]}}
        """#
        try channel.deliverRaw(clearLine)
        await waitUntilMainActor { currentAttention() == nil }

        model.startHerdrSessionDiscovery()
        await waitUntilMainActor { stalePoll.starts == 1 }

        // Close session:s while poll 1 is still in flight -> records handoff barrier
        // and queues a fresh post-handoff poll (poll 2).
        model.closeBackendTerminal(environment.selection(workingRow))
        #expect(currentAttention() == nil)

        // Release pre-handoff poll 1 (which carries an unacknowledgeable approval badge!).
        // Wait until poll 2 starts so we know poll 1 has finished applying; the handoff barrier
        // must have preserved the cleared live row instead of resurrecting staleApprovalRow.
        stalePoll.release()
        await waitUntilMainActor { postHandoffPoll.starts == 1 }
        #expect(currentAttention() == nil)

        // Releasing post-handoff poll 2 takes authority and surfaces the new input badge.
        postHandoffPoll.release()
        await waitUntilMainActor { currentAttention() == .input(agent: "claude-code") }
        await model.shutdown()
    }

    @Test(
        "editing a remote host while killRexSession awaits SSH acquisition aborts without dispatching kill"
    )
    func rexSessionKillHostEditDuringSSHAcquisitionAbortsWithoutDispatch() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let coordinator = RexSessionKillCoordinator()
        let killCalls = Mutex(0)
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            rexSessionKiller: { _, _, _ in
                killCalls.withLock { $0 += 1 }
                return .killed
            },
            rexSessionKillCoordinator: coordinator
        )

        let selection = environment.selection(Self.rexWindow)
        let request = try await model.prepareRexSessionKill(selection)

        let leaseGate = AsyncGate()
        fake.nextConnectionGate.withLock { $0 = leaseGate }
        let killTask = Task { @MainActor in
            try await model.killRexSession(request)
        }
        await leaseGate.waitUntilWaiting()

        // Edit the configured SSH destination while lease acquisition is suspended.
        let hostIndex = try #require(model.snapshot.hosts
            .firstIndex { $0.id == environment.host.id })
        model.snapshot.hosts[hostIndex].sshDestination = "dev@other.example.test"

        // Lease resumes carrying the original route identity — host re-check must still reject it.
        leaseGate.open()
        await #expect(throws: BackendTerminalPresentationError.hostChanged) {
            try await killTask.value
        }
        #expect(killCalls.withLock { $0 } == 0)
        #expect(!coordinator.isPending(.init(
            hostID: environment.host.id, sessionID: selection.address
        )))
        await model.shutdown()
    }

    @Test(
        "kill timeout (-124) and unavailable reconciliation lease keep the kill fence active until a confirmed-route listing settles it"
    )
    func rexSessionKillTimeoutAndUnavailableLeaseStayReconciling() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let leaseMode = Mutex<Bool>(true) // true = normal route, false = failClosed
        let probeResult = Mutex<BackendTerminalDiscoveryResult>(.available([Self.rexWindow]))

        let model = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: store,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexControlChannelFactory: { command in
                let ch = FakeRexControlChannel()
                channels.started.append((command, ch))
                return ch
            },
            rexSessionKillCoordinator: coordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                if leaseMode.withLock({ $0 }) {
                    return SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                        routeIdentity: "sha256:route-a"
                    ))
                }
                return .failClosed(KwtSSHLeaseError.helperUnavailable)
            },
            backendTerminalDiscovery: { _ in [.rex: probeResult.withLock { $0 }] },
            backendTerminalValidationDiscovery: { _, _, _ in probeResult.withLock { $0 } },
            rexSessionKiller: { _, _, _ in
                // Lease drops as the kill times out so reconciliation sees a fail-closed lease.
                leaseMode.withLock { $0 = false }
                return .failed(.commandFailed(
                    .rex, status: AccountCommandRunner.timedOutStatus, stderr: ""
                ))
            },
            presentationSSHConnectionProvider: { _, _ in
                testKwtSSHAttachment(routeIdentity: "sha256:route-a")
            }
        )
        let selection = environment.selection(Self.rexWindow)
        let key = RexSessionKillCoordinator.Key(
            hostID: environment.host.id, sessionID: selection.address
        )
        model.startHerdrSessionDiscovery()
        let request = try await model.prepareRexSessionKill(selection)

        try await model.killRexSession(request)
        try await Task.sleep(for: .milliseconds(50))

        // Neither -124 nor the failClosed (nil routeIdentity) lease may drop the fence.
        #expect(coordinator.isReconciling(key))

        // Once the SSH lease recovers on the same confirmed route and lists absence, kill settles.
        leaseMode.withLock { $0 = true }
        probeResult.withLock { $0 = .available([]) }
        model.refreshKwtInventory()
        await waitUntilMainActor {
            !coordinator.isPending(key) && coordinator.lastOutcome(for: key) == .succeeded
        }
        await model.shutdown()
    }

    @Test(
        "an open or restoration already validating in another window cannot cross a kill fence raised mid-flight"
    )
    func rexSessionKillFenceBlocksInFlightOpenAndRestoration() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let fakeA = FakeHost([Self.rexWindow])
        let fakeB = FakeHost([Self.rexWindow])
        let fakeC = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let killGate = AsyncGate()

        let storeA = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let modelA = try makeTerminalModel(
            environment,
            store: storeA,
            fake: fakeA,
            rexSessionKiller: { _, _, _ in
                await killGate.wait()
                return .killed
            },
            rexSessionKillCoordinator: coordinator
        )
        let storeB = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsB = RexChannels()
        let modelB = try makeTerminalModel(
            environment,
            store: storeB,
            fake: fakeB,
            rexChannels: channelsB,
            rexSessionKillCoordinator: coordinator
        )
        let storeC = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsC = RexChannels()
        let modelC = try makeTerminalModel(
            environment,
            store: storeC,
            fake: fakeC,
            rexChannels: channelsC,
            rexSessionKillCoordinator: coordinator
        )

        let selection = environment.selection(Self.rexWindow)
        let killRequest = try await modelA.prepareRexSessionKill(selection)

        // Start open in window B and restoration in window C BEFORE the kill begins,
        // holding both inside validatedBackendTerminal.
        let openGate = AsyncGate()
        fakeB.nextValidationGate.withLock { $0 = openGate }
        let openTask = Task { @MainActor in
            try await modelB.openBackendTerminal(selection)
        }
        await openGate.waitUntilWaiting()

        let restoreGate = AsyncGate()
        fakeC.nextValidationGate.withLock { $0 = restoreGate }
        modelC.beginRestoration(WorkspaceWindowState(
            windowID: UUID(),
            navigation: .init(hostKey: "local", projectKey: nil, worktreeGeneration: nil),
            tmux: nil,
            backendTerminal: .init(hostKey: "local", kind: .rex, address: Self.rexWindow.address)
        ))
        modelC.startHerdrSessionDiscovery()
        await restoreGate.waitUntilWaiting()

        // Raise the kill fence in window A while both validations are suspended.
        let killTask = Task { @MainActor in
            try await modelA.killRexSession(killRequest)
        }
        await killGate.waitUntilWaiting()

        // Both validations resume with `.available([rexWindow])`, but must NOT present!
        openGate.open()
        restoreGate.open()
        await #expect(throws: BackendTerminalPresentationError.self) {
            try await openTask.value
        }
        try await Task.sleep(for: .milliseconds(40))
        #expect(modelB.activeBackendTerminalSelection == nil)
        #expect(channelsB.started.isEmpty)
        #expect(modelC.activeBackendTerminalSelection == nil)
        #expect(channelsC.started.isEmpty)

        // Complete the kill -> both windows stay closed and clean.
        killGate.open()
        try await killTask.value
        #expect(modelB.activeBackendTerminalSelection == nil)
        #expect(modelC.activeBackendTerminalSelection == nil)

        await modelA.shutdown()
        await modelB.shutdown()
        await modelC.shutdown()
    }

    @Test(
        "cross-window kill reconciliation ignores a pre-kill poll from another scene even if that scene has a higher poll count"
    )
    func rexSessionKillCrossSceneReconciliationUsesSharedClock() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let key = RexSessionKillCoordinator.Key(
            hostID: environment.host.id, sessionID: Self.rexWindow.address
        )

        // Advance scene B through several polls first so a per-scene counter would be far ahead.
        let bPollCount = Mutex(0)
        let preKillPollStarted = AsyncGate()
        let preKillPollRelease = AsyncGate()
        let bPostKillRows = Mutex<[BackendTerminalSummary]>([])
        let storeB = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsB = RexChannels()
        let modelB = try makeTerminalModel(
            environment,
            store: storeB,
            discovery: { _ in
                let n = bPollCount.withLock { c -> Int in
                    c += 1
                    return c
                }
                if n <= 5 {
                    return [.rex: .available([Self.rexWindow])]
                }
                if n == 6 {
                    // Pre-kill poll that blocks across scene A's kill and returns stale presence.
                    preKillPollStarted.open()
                    await preKillPollRelease.wait()
                    return [.rex: .available([Self.rexWindow])]
                }
                return [.rex: .available(bPostKillRows.withLock { $0 })]
            },
            rexChannels: channelsB,
            rexSessionKillCoordinator: coordinator
        )
        let storeA = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsA = RexChannels()
        let aProbe = Mutex<BackendTerminalDiscoveryResult>(.available([Self.rexWindow]))
        let modelA = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: storeA,
            nativeBackendTerminalExecutableProvider: { _, _, _ in .success("/opt/test/kwt") },
            rexControlChannelFactory: { command in
                let ch = FakeRexControlChannel()
                channelsA.started.append((command, ch))
                return ch
            },
            rexSessionKillCoordinator: coordinator,
            backendTerminalDiscovery: { _ in [.rex: aProbe.withLock { $0 }] },
            backendTerminalValidationDiscovery: { _, _, _ in aProbe.withLock { $0 } },
            rexSessionKiller: { _, _, _ in .uncertain("control closed after dispatch") }
        )

        let selection = environment.selection(Self.rexWindow)
        _ = try await openRexWindow(modelB, environment, channels: channelsB, store: storeB)
        modelB.startHerdrSessionDiscovery()
        for expected in 1 ... 5 {
            await waitUntilMainActor { bPollCount.withLock { $0 } >= expected }
            if expected < 5 {
                modelB.refreshKwtInventory()
            }
        }
        // Start scene B's 6th poll and hold it in flight BEFORE scene A kills.
        modelB.refreshKwtInventory()
        await preKillPollStarted.wait()

        // Scene A prepares and triggers an uncertain kill (initial probe returns .unavailable).
        let killRequest = try await modelA.prepareRexSessionKill(selection)
        aProbe.withLock { $0 = .unavailable }
        try await modelA.killRexSession(killRequest)
        #expect(coordinator.isReconciling(key))

        // Release scene B's pre-kill poll returning stale presence; it must NOT settle the kill.
        preKillPollRelease.open()
        try await Task.sleep(for: .milliseconds(50))
        #expect(coordinator.isReconciling(key))

        // Now a fresh post-kill poll from scene B reporting absence settles the kill cleanly.
        bPostKillRows.withLock { $0 = [] }
        modelB.refreshKwtInventory()
        await waitUntilMainActor {
            !coordinator.isPending(key)
                && coordinator.lastOutcome(for: key) == .succeeded
                && modelB.activeBackendTerminalSelection == nil
        }

        await modelA.shutdown()
        await modelB.shutdown()
    }

    @Test(
        "removing a host retires its reconciling kill operation as failed instead of stranding the fence"
    )
    func rexSessionKillReconciliationRetiresWhenHostRemoved() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let probeResult = Mutex<BackendTerminalDiscoveryResult>(.available([Self.rexWindow]))
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)

        let model = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: store,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexSessionKillCoordinator: coordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                    routeIdentity: "sha256:route-a"
                ))
            },
            backendTerminalDiscovery: { _ in [.rex: probeResult.withLock { $0 }] },
            backendTerminalValidationDiscovery: { _, _, _ in probeResult.withLock { $0 } },
            rexSessionKiller: { _, _, _ in .uncertain("control dropped") }
        )

        let selection = environment.selection(Self.rexWindow)
        let key = RexSessionKillCoordinator.Key(
            hostID: environment.host.id, sessionID: selection.address
        )
        let request = try await model.prepareRexSessionKill(selection)
        probeResult.withLock { $0 = .unavailable }
        try await model.killRexSession(request)
        try await Task.sleep(for: .milliseconds(40))
        #expect(coordinator.isReconciling(key))

        // Removing the host retires the reconciling operation without claiming kill success.
        model.snapshot.hosts.removeAll { $0.id == environment.host.id }
        await waitUntilMainActor { !coordinator.isPending(key) }
        #expect(coordinator.lastOutcome(for: key) == .failed)
        await model.shutdown()
    }

    @Test(
        "post-handoff barrier rejects a late older validation read after a newer cleared poll and preserves handed-off rows across pre-handoff absence"
    )
    func rexLiveHandoffBarrierBlocksLateOlderValidationReadAndPreHandoffAbsence() async throws {
        let staleApprovalRow = BackendTerminalSummary(
            kind: .rex, address: "session:s", title: "work", detail: "1 window",
            rexWindowIDs: ["window:01aa"],
            rexStatusesByBlock: [
                "block:a": [
                    "kwt": RexProgramStatus(
                        state: "blocked", kind: "permission", app: "codex",
                        updatedAt: "2026-06-15T12:00:04Z"
                    ),
                ],
            ]
        )
        let clearedRow = BackendTerminalSummary(
            kind: .rex, address: "session:s", title: "work", detail: "1 window",
            rexWindowIDs: ["window:01aa"],
            rexStatusesByBlock: ["block:a": [:]]
        )
        let otherSession = BackendTerminalSummary(
            kind: .rex, address: "session:other", title: "other", detail: "1 window",
            rexWindowIDs: ["window:02bb"],
            rexStatusesByBlock: [:]
        )

        let environment = try environment(terminals: [staleApprovalRow, otherSession])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channels = RexChannels()
        let fake = FakeHost([staleApprovalRow, otherSession])

        let poll1Started = AsyncGate()
        let poll1Release = AsyncGate()
        let poll2Done = AsyncGate()
        let pollCount = Mutex(0)
        let model = try makeTerminalModel(
            environment,
            store: store,
            fake: fake,
            discovery: { _ in
                let count = pollCount.withLock { c -> Int in
                    c += 1
                    return c
                }
                if count == 1 {
                    // Pre-handoff poll returning absence of session:s!
                    poll1Started.open()
                    await poll1Release.wait()
                    return [.rex: .available([otherSession])]
                }
                // Post-handoff poll returning clearedRow.
                defer { poll2Done.open() }
                return [.rex: .available([clearedRow, otherSession])]
            },
            rexChannels: channels
        )

        let suite = "com.ghosthub.tests.rex-barrier.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let attention = AgentAttentionStore(userDefaults: defaults)
        model.agentAttentionStore = attention

        let endpointKey = AgentAttentionStore.rexEndpointKey(
            hostID: environment.host.id, sessionID: "session:s"
        )
        func currentAttention() -> AgentAttention? {
            attention.attentionByEndpoint(in: model.snapshot)[endpointKey]
        }

        // Open session:s and clear its status live.
        let channel = try await openRexWindow(
            model, environment, channels: channels, store: store
        )
        let clearLine = #"""
        {"type":"view","terminals":{"block:a":{"name":"zsh","statuses":{}}},
         "view":{"revision":2,"session_id":"session:s","label":"work","active_window_id":"window:01aa",
         "windows":[{"window_id":"window:01aa","label":"main","focused_block_id":"block:a",
         "layers":[{"kind":"tiled","layout":{"block_id":"block:a"},"blocks":[]}]}]}}
        """#
        try channel.deliverRaw(clearLine)
        await waitUntilMainActor { currentAttention() == nil }

        // Start pre-handoff periodic poll 1 (will omit session:s) AND start an older validation
        // read for session:other (will carry staleApprovalRow for session:s) BEFORE handoff.
        model.startHerdrSessionDiscovery()
        await poll1Started.wait()

        let olderValidationGate = AsyncGate()
        fake.nextValidationGate.withLock { $0 = olderValidationGate }
        let olderOpenTask = Task { @MainActor in
            try await model.openBackendTerminal(environment.selection(otherSession))
        }
        await olderValidationGate.waitUntilWaiting()

        // Close session:s -> records handoff barrier and queues post-handoff poll 2.
        model.closeBackendTerminal(environment.selection(staleApprovalRow))

        // Release pre-handoff poll 1 (omits session:s): handed-off row MUST remain preserved.
        poll1Release.open()
        await poll2Done.wait()
        await waitUntilMainActor {
            model.snapshot.host(id: environment.host.id)?.backendTerminals
                .contains(where: { $0.address == "session:s" }) == true
                && currentAttention() == nil
        }

        // Now post-handoff poll 2 has already cleared the handoff threshold. Release the older
        // pre-handoff validation read carrying staleApprovalRow: the host watermark MUST reject
        // it so the cleared approval badge is NOT resurrected.
        olderValidationGate.open()
        _ = try? await olderOpenTask.value
        try await Task.sleep(for: .milliseconds(30))
        #expect(currentAttention() == nil)
        await model.shutdown()
    }

    @Test(
        "a failed kill resumes a Rex control launch cancelled while fenced instead of stranding the window on Opening"
    )
    func failedKillResumesInterruptedRexLaunchInsteadOfStrandingOnOpening() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let launchGate = AsyncGate()
        let blockFirstLaunch = Mutex(true)
        let killGate = AsyncGate()

        let storeA = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let modelA = try makeTerminalModel(
            environment,
            store: storeA,
            fake: fake,
            rexSessionKiller: { _, _, _ in
                await killGate.wait()
                return .failed(.commandFailed(.rex, status: 1, stderr: "permission denied"))
            },
            rexSessionKillCoordinator: coordinator
        )

        let storeB = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsB = RexChannels()
        let modelB = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: storeB,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexControlChannelFactory: { command in
                let ch = FakeRexControlChannel()
                channelsB.started.append((command, ch))
                return ch
            },
            rexSessionKillCoordinator: coordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                    routeIdentity: "sha256:route-a"
                ))
            },
            backendTerminalDiscovery: { _ in [.rex: .available([Self.rexWindow])] },
            backendTerminalValidationDiscovery: { _, _, _ in .available([Self.rexWindow]) },
            presentationSSHConnectionProvider: { _, _ in
                if blockFirstLaunch.withLock({ val -> Bool in
                    defer { val = false }
                    return val
                }) {
                    await launchGate.wait()
                }
                return testKwtSSHAttachment(routeIdentity: "sha256:route-a")
            }
        )

        let selection = environment.selection(Self.rexWindow)
        let killRequest = try await modelA.prepareRexSessionKill(selection)

        // Window B validates and starts launchRexWindow, suspending inside presentation SSH
        // acquire.
        try await modelB.openBackendTerminal(selection)
        await launchGate.waitUntilWaiting()
        #expect(modelB.activeBackendTerminalSelection == selection)
        #expect(channelsB.started.isEmpty)

        // Window A begins killing -> cancels Window B's launch while fenced.
        let killTask = Task { @MainActor in
            try await modelA.killRexSession(killRequest)
        }
        await killGate.waitUntilWaiting()
        launchGate.open()
        try await Task.sleep(for: .milliseconds(30))
        #expect(channelsB.started.isEmpty)

        // Kill fails -> fence lifts and Window B resumes opening instead of hanging on Opening.
        killGate.open()
        await #expect(throws: BackendTerminalCommandError.self) {
            try await killTask.value
        }
        await waitUntilMainActor { channelsB.latest != nil }
        #expect(modelB.activeBackendTerminalSelection == selection)

        await modelA.shutdown()
        await modelB.shutdown()
    }

    @Test(
        "a recovered SSH lease pointing to a different route with unavailable Rex lifts the reconciling kill fence"
    )
    func recoveredSSHLeaseOnDifferentRouteWithUnavailableRexLiftsKillFence() async throws {
        let environment = try environment(terminals: [Self.rexWindow], remote: true)
        let fake = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let leaseState = Mutex<String?>("sha256:route-a") // nil = failClosed
        let probeResult = Mutex<BackendTerminalDiscoveryResult>(.available([Self.rexWindow]))

        let model = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: store,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            rexSessionKillCoordinator: coordinator,
            herdrSSHConnectionSnapshotProvider: { _ in
                if let route = leaseState.withLock({ $0 }) {
                    return SSHConnectionArgumentsSnapshot(testKwtSSHAttachment(
                        routeIdentity: route
                    ))
                }
                return .failClosed(KwtSSHLeaseError.helperUnavailable)
            },
            backendTerminalDiscovery: { _ in [.rex: probeResult.withLock { $0 }] },
            backendTerminalValidationDiscovery: { _, _, _ in probeResult.withLock { $0 } },
            rexSessionKiller: { _, _, _ in
                leaseState.withLock { $0 = nil }
                return .uncertain("ssh dropped after destroy dispatch")
            }
        )

        let selection = environment.selection(Self.rexWindow)
        let key = RexSessionKillCoordinator.Key(
            hostID: environment.host.id, sessionID: selection.address
        )
        model.startHerdrSessionDiscovery()
        let request = try await model.prepareRexSessionKill(selection)
        try await model.killRexSession(request)
        try await Task.sleep(for: .milliseconds(40))
        #expect(coordinator.isReconciling(key))

        // SSH recovers onto a different machine where Rex is not running (.unavailable).
        leaseState.withLock { $0 = "sha256:route-b" }
        probeResult.withLock { $0 = .unavailable }
        model.refreshKwtInventory()
        await waitUntilMainActor { !coordinator.isPending(key) }
        #expect(coordinator.lastOutcome(for: key) == .failed)
        await model.shutdown()
    }

    @Test(
        "a pre-kill validation completing after kill success does not put the killed session back in the sidebar"
    )
    func latePreKillValidationDoesNotRestoreKilledSessionToSidebar() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let fakeA = FakeHost([Self.rexWindow])
        let fakeB = FakeHost([Self.rexWindow])
        let coordinator = RexSessionKillCoordinator()

        let storeA = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let modelA = try makeTerminalModel(
            environment,
            store: storeA,
            fake: fakeA,
            rexSessionKiller: { _, _, _ in .killed },
            rexSessionKillCoordinator: coordinator
        )
        let storeB = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let channelsB = RexChannels()
        let modelB = try makeTerminalModel(
            environment,
            store: storeB,
            fake: fakeB,
            rexChannels: channelsB,
            rexSessionKillCoordinator: coordinator
        )

        let selection = environment.selection(Self.rexWindow)
        let killRequest = try await modelA.prepareRexSessionKill(selection)

        // Scene B starts validation BEFORE Scene A kills, holding on gate.
        let validationGate = AsyncGate()
        fakeB.nextValidationGate.withLock { $0 = validationGate }
        let openTask = Task { @MainActor in
            try await modelB.openBackendTerminal(selection)
        }
        await validationGate.waitUntilWaiting()

        // Scene A kills the session -> Scene B removes the row and advances its watermark.
        try await modelA.killRexSession(killRequest)
        #expect(modelB.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)

        // Release Scene B's pre-kill validation AFTER kill succeeded returning stale presence.
        validationGate.open()
        await #expect(throws: BackendTerminalPresentationError.self) {
            try await openTask.value
        }
        #expect(modelB.activeBackendTerminalSelection == nil)
        #expect(channelsB.started.isEmpty)
        #expect(modelB.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)

        await modelA.shutdown()
        await modelB.shutdown()
    }

    @Test(
        "an older periodic listing cannot overwrite a newer unavailable validation or restore stale Rex rows"
    )
    func olderPeriodicListingCannotOverrideNewerUnavailableValidation() async throws {
        let environment = try environment(terminals: [Self.rexWindow])
        let store = RecordingNativeSessionSurfaceStore(viewPerSurface: true)
        let fake = FakeHost([Self.rexWindow])
        let stalePollStarted = AsyncGate()
        let stalePollRelease = AsyncGate()
        let pollCount = Mutex(0)

        let model = try makeModel(
            database: environment.database,
            localHostID: environment.localHostID,
            snapshot: environment.snapshot,
            nativeBackendTerminalSurfaceStore: store,
            nativeBackendTerminalExecutableProvider: { kind, _, _ in fake.executable(kind) },
            backendTerminalDiscovery: { _ in
                let count = pollCount.withLock { c -> Int in
                    c += 1
                    return c
                }
                if count == 1 {
                    stalePollStarted.open()
                    await stalePollRelease.wait()
                }
                return [.rex: .available([Self.rexWindow])]
            },
            backendTerminalValidationDiscovery: { _, _, _ in .unavailable }
        )

        // Start older periodic poll 1 and hold it in flight.
        model.startHerdrSessionDiscovery()
        await stalePollStarted.wait()

        // Newer validation sees Rex is unavailable -> clears rows and advances watermark.
        await #expect(throws: BackendTerminalCommandError.unavailable(.rex)) {
            try await model.openBackendTerminal(environment.selection(Self.rexWindow))
        }
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)
        #expect(model.snapshot.host(id: environment.host.id)?.rexAvailable == false)

        // Release older periodic poll 1 carrying stale Self.rexWindow -> must be rejected.
        stalePollRelease.open()
        try await Task.sleep(for: .milliseconds(40))
        #expect(model.snapshot.host(id: environment.host.id)?.backendTerminals.isEmpty == true)
        #expect(model.snapshot.host(id: environment.host.id)?.rexAvailable == false)
        await model.shutdown()
    }
}

/// Holds the first backend terminal discovery until released.
private final class BlockingBackendDiscovery: @unchecked Sendable {
    private let lock = NSLock()
    private let semaphore = DispatchSemaphore(value: 0)
    private var count = 0
    private let listing: [BackendTerminalKind: BackendTerminalDiscoveryResult]

    init(listing: [BackendTerminalKind: BackendTerminalDiscoveryResult]) {
        self.listing = listing
    }

    func discover() -> [BackendTerminalKind: BackendTerminalDiscoveryResult] {
        let first = lock.withLock {
            count += 1
            return count == 1
        }
        if first {
            semaphore.wait()
        }
        return listing
    }

    var starts: Int { lock.withLock { count } }

    func release() {
        semaphore.signal()
    }
}
