import AppKit
import Combine
import Foundation
import GhosthubSettings
import GhosthubTransport
import Testing
@testable import GhosthubApp

@Suite("Workspace inventory store", .serialized)
@MainActor
struct WorkspaceInventoryStoreTests {
    @Test("starting a KWT refresh revokes cached freshness")
    func startingKwtRefreshRevokesFreshness() async {
        let loadGate = AsyncGate()
        let cadenceGate = AsyncGate()
        let sleepCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                await loadGate.wait()
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            sleep: { _ in
                let attempt = sleepCount.load()
                sleepCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await cadenceGate.wait()
                } else {
                    try await Task.sleep(for: .seconds(3_600))
                }
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        defer {
            loadGate.open()
            store.removeSubscriber(id: subscriberID)
        }
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: nil
        )
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )

        await cadenceGate.waitUntilWaiting()
        cadenceGate.open()
        await waitUntilMainActor {
            guard let entry = store.snapshot.kwtByHost[.local] else {
                return false
            }
            if case .loading = entry.state {
                return true
            }
            return false
        }

        guard let entry = store.snapshot.kwtByHost[.local] else {
            Issue.record("Expected cached KWT inventory")
            return
        }
        guard case .loading = entry.state else {
            Issue.record("Expected a loading KWT entry")
            return
        }
        #expect(entry.isFresh == false)
    }

    @Test("application activity monitoring refreshes once on reactivation")
    func applicationActivityMonitoringIsProcessWide() async throws {
        let center = NotificationCenter()
        let kwtCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        store.startApplicationActivityMonitoring(
            center: center,
            initialIsActive: false
        )
        store.startApplicationActivityMonitoring(
            center: center,
            initialIsActive: false
        )
        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        try await Task.sleep(for: .milliseconds(20))
        #expect(kwtCount.load() == 0)

        center.post(name: NSApplication.didBecomeActiveNotification, object: nil)
        await waitUntil { kwtCount.load() == 1 }
        try await Task.sleep(for: .milliseconds(20))
        #expect(kwtCount.load() == 1)
    }

    @Test("cadence pauses inactive and refreshes once on reactivation")
    func cadenceFollowsApplicationActivity() async throws {
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let sleepDurations = LockedValue<[Duration]>([])
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                tmuxCount.withLock { $0 += 1 }
                return .success([])
            },
            sleep: { duration in
                sleepDurations.withLock { $0.append(duration) }
                try await Task.sleep(for: .seconds(3_600))
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        store.setApplicationActive(false)
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: true
        )
        try await Task.sleep(for: .milliseconds(20))
        #expect(kwtCount.load() == 0)
        #expect(tmuxCount.load() == 0)

        store.setApplicationActive(true)
        await waitUntil {
            kwtCount.load() == 1 && tmuxCount.load() == 1
                && sleepDurations.load() == [.seconds(30)]
        }

        store.setApplicationActive(false)
        store.setApplicationActive(true)
        await waitUntil {
            kwtCount.load() == 2 && tmuxCount.load() == 2
                && sleepDurations.load().count == 2
        }
    }

    @Test("cadence ticks and reactivation announce a scene refresh")
    func cadenceAnnouncesScheduledRefresh() async {
        let cadence = AsyncGate()
        let store = makeCadenceInventoryStore(cadence: cadence)
        let subscriberID = UUID()
        var refreshes = 0
        let subscription = store.scheduledRefreshPublisher.sink {
            refreshes += 1
        }
        defer {
            subscription.cancel()
            store.removeSubscriber(id: subscriberID)
        }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: true
        )
        #expect(refreshes == 0)

        await cadence.waitUntilWaiting()
        cadence.open()
        await waitUntilMainActor { refreshes == 1 }

        store.setApplicationActive(false)
        #expect(refreshes == 1)
        store.setApplicationActive(true)
        #expect(refreshes == 2)
    }

    @Test("reactivation replaces loads started before inactivity")
    func reactivationReplacesInFlightLoads() async {
        let staleKwt = KwtHostInventory(
            projects: [],
            projectsWarning: "stale"
        )
        let freshKwt = KwtHostInventory(projects: [])
        let staleTmux = DiscoveredTmuxSession(
            name: "stale",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let firstKwtLoad = AsyncGate()
        let firstTmuxLoad = AsyncGate()
        defer {
            firstKwtLoad.open()
            firstTmuxLoad.open()
        }
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                let attempt = kwtCount.load()
                kwtCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await firstKwtLoad.wait()
                    return staleKwt
                }
                return freshKwt
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                let attempt = tmuxCount.load()
                tmuxCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await firstTmuxLoad.wait()
                    return .success([staleTmux])
                }
                return .success([])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: true
        )
        await waitUntil {
            kwtCount.load() == 1 && tmuxCount.load() == 1
        }

        store.setApplicationActive(false)
        store.setApplicationActive(true)

        await waitUntil {
            kwtCount.load() == 2 && tmuxCount.load() == 2
        }
        #expect(store.snapshot.kwtByHost[.local]?.inventory == freshKwt)
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == [])
    }

    @Test("remote KWT loads provision the configured host once")
    func remoteLoadsProvisionOnce() async {
        let events = LockedValue<[String]>([])
        let commandHost = CommandHost.ssh(.init(
            user: "test",
            hostname: "example.invalid",
            port: nil,
            platform: .posix
        ))
        let configuredHost = SSHHost(
            configKey: "test-linux",
            name: "Test Linux",
            platform: .linux,
            sshDestination: "test@example.invalid"
        )
        let store = WorkspaceInventoryStore(
            kwtLoader: { host in
                #expect(host == commandHost)
                events.withLock { $0.append("load") }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { host in
                #expect(host == configuredHost)
                events.withLock { $0.append("provision") }
            },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let registrations = [
            WorkspaceInventoryStore.HostRegistration(
                hostID: UUID(),
                commandHost: commandHost,
                provisioningHost: configuredHost
            ),
            WorkspaceInventoryStore.HostRegistration(
                hostID: UUID(),
                commandHost: commandHost,
                provisioningHost: configuredHost
            ),
        ]

        store.updateSubscriber(
            id: UUID(),
            registrations: registrations,
            wantsKwt: true,
            wantsTmux: false
        )

        await waitUntil { events.load().count == 2 }
        #expect(events.load() == ["provision", "load"])
    }

    @Test("provisioning failure leaves KWT unread and tmux independent")
    func provisioningFailureDoesNotBlockTmux() async {
        enum ProvisioningFailure: Error {
            case failed
        }
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let commandHost = CommandHost.ssh(.init(
            user: "test",
            hostname: "example.invalid",
            port: nil,
            platform: .posix
        ))
        let configuredHost = SSHHost(
            configKey: "test-linux",
            name: "Test Linux",
            platform: .linux,
            sshDestination: "test@example.invalid"
        )
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in throw ProvisioningFailure.failed },
            tmuxLoader: { _ in
                tmuxCount.withLock { $0 += 1 }
                return .success([])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )

        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: UUID(),
                commandHost: commandHost,
                provisioningHost: configuredHost
            )],
            wantsKwt: true,
            wantsTmux: true
        )

        await waitUntilMainActor {
            guard let kwt = store.snapshot.kwtByHost[commandHost],
                  let tmux = store.snapshot.tmuxByHost[commandHost],
                  case .provisioningFailed = kwt.state
            else { return false }
            return tmux.isFresh
        }
        #expect(kwtCount.load() == 0)
        #expect(tmuxCount.load() == 1)
        #expect(store.snapshot.kwtByHost[commandHost]?.isFresh == false)
    }

    @Test("late results from a replaced endpoint are rejected")
    func replacementRejectsLateResult() async throws {
        let oldHost = CommandHost.ssh(.init(
            user: "test",
            hostname: "old.invalid",
            port: nil,
            platform: .posix
        ))
        let newHost = CommandHost.ssh(.init(
            user: "test",
            hostname: "new.invalid",
            port: nil,
            platform: .posix
        ))
        let oldGate = AsyncGate()
        let oldCount = LockedValue(0)
        let newCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { host in
                if host == oldHost {
                    oldCount.withLock { $0 += 1 }
                    await oldGate.wait()
                } else {
                    #expect(host == newHost)
                    newCount.withLock { $0 += 1 }
                }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        let hostID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: oldHost,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntil { oldCount.load() == 1 }

        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: newHost,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[newHost]?.isFresh == true
        }
        oldGate.open()
        try await Task.sleep(for: .milliseconds(20))

        #expect(oldCount.load() == 1)
        #expect(newCount.load() == 1)
        #expect(store.snapshot.kwtByHost[oldHost]?.inventory == nil)
    }

    @Test("mutation scopes fence commands until one reconciliation load")
    func mutationScopesFenceCommands() async throws {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let projectIdentity = "example/repository"
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: projectIdentity
        ))
        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        try await Task.sleep(for: .milliseconds(20))
        #expect(loadCount.load() == 0)

        coordinator.release(
            hostID: hostID,
            projectIdentity: projectIdentity
        )

        await waitUntil { loadCount.load() == 1 }
    }

    @Test(
        "compression changes preserve mutation fences and completion",
        arguments: [false, true]
    )
    func compressionChangePreservesMutationFence(returnsToOriginal: Bool) async {
        let coordinator = WorktreeMutationCoordinator()
        let loadGate = AsyncGate()
        let loadedHosts = LockedValue<[CommandHost]>([])
        let hostID = UUID()
        let subscriberID = UUID()
        let repository = "example/repository"
        let compressed = CommandHost.ssh(SSHHostInfo(
            user: "test", hostname: "example.invalid", port: nil
        ))
        let uncompressed = CommandHost.ssh(SSHHostInfo(
            user: "test", hostname: "example.invalid", port: nil,
            compression: false
        ))
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { host in
                loadedHosts.withLock { $0.append(host) }
                await loadGate.wait()
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        defer {
            loadGate.open()
            store.removeSubscriber(id: subscriberID)
        }
        store.publishKwtInventory(
            KwtHostInventory(projects: []), on: compressed, mutation: nil
        )
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID, commandHost: compressed, provisioningHost: nil
            )],
            wantsKwt: true, wantsTmux: false
        )
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: repository))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID, commandHost: uncompressed, provisioningHost: nil
            )],
            wantsKwt: true, wantsTmux: false
        )
        // Starting a load publishes its entry synchronously.
        #expect(store.snapshot.kwtByHost[uncompressed] == nil)
        if returnsToOriginal {
            store.updateSubscriber(
                id: subscriberID,
                registrations: [.init(
                    hostID: hostID, commandHost: compressed, provisioningHost: nil
                )],
                wantsKwt: true, wantsTmux: false
            )
        }

        let removed = KwtWorktreeIdentity(
            path: "/test/repository/removed", generation: "removed-generation"
        )
        coordinator.release(
            hostID: hostID, projectIdentity: repository,
            removalTombstones: [removed]
        )
        #expect(store.removalTombstones(on: compressed)[repository] == [removed])
        #expect(store.removalTombstones(on: uncompressed)[repository] == [removed])
        await loadGate.waitUntilWaiting()
        let finalHost = returnsToOriginal ? compressed : uncompressed
        #expect(loadedHosts.load() == [finalHost])
        loadGate.open()
        await waitUntilMainActor {
            store.snapshot.kwtByHost[finalHost]?.isFresh == true
        }
    }

    @Test("project removal cancels an old load and reconciles once")
    func projectRemovalCancelsOldLoad() async throws {
        let coordinator = WorktreeMutationCoordinator()
        let firstLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let projectIdentity = "example/repository"
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                let count = loadCount.load()
                if count == 1 {
                    await firstLoad.wait()
                }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntil { loadCount.load() == 1 }

        #expect(coordinator.acquireProjectRemoval(
            hostID: hostID,
            projectIdentity: projectIdentity,
            registryHost: .init(target: .local)
        ))
        store.refreshKwt(for: subscriberID)
        firstLoad.open()
        try await Task.sleep(for: .milliseconds(20))
        #expect(loadCount.load() == 1)

        coordinator.release(
            hostID: hostID,
            projectIdentity: projectIdentity,
            removesProject: true
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(loadCount.load() == 2)
    }

    @Test("authoritative mutation publication satisfies fence-end refresh")
    func publicationSatisfiesFenceEndRefresh() async throws {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let projectIdentity = "example/repository"
        let project = KwtProjectRecord(
            repository: projectIdentity,
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let registered = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [],
            warning: nil
        )])
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: projectIdentity
        ))
        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: .init(
                hostID: hostID,
                host: .local,
                epoch: store.kwtMutationEpoch(on: .local)
            )
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: projectIdentity,
            removesProject: true
        )

        try await Task.sleep(for: .milliseconds(20))
        #expect(loadCount.load() == 0)
        #expect(store.snapshot.kwtByHost[.local]?.isFresh == true)

        store.publishKwtInventory(
            registered,
            on: .local,
            mutation: nil
        )
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == registered.projects
        )
    }

    @Test("removal exclusions survive stale refreshes until confirmed absent")
    func removalExclusionsSurviveStaleRefreshes() async {
        let repository = "example/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/removed",
            branch: "feature/removed",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: "removed-generation",
            repository: repository,
            sessionName: "kwt-feature-removed"
        )
        let project = KwtProjectRecord(
            repository: repository,
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let containing = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [worktree],
            warning: nil
        )])
        let absent = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [],
            warning: nil
        )])
        let loadCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                let count = loadCount.load()
                return count == 2 ? absent : containing
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let identity = KwtWorktreeIdentity(
            path: worktree.path,
            generation: worktree.generation ?? ""
        )
        store.publishKwtInventory(
            containing,
            on: .local,
            excludingWorktrees: [repository: [identity]],
            mutation: nil
        )
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        }

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        }

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 3
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.count == 1
        }
    }

    @Test("mutation-end tombstones survive stale refreshes")
    func mutationEndTombstonesSurviveStaleRefreshes() async {
        enum RefreshFailure: Error {
            case failed
        }
        let repository = "example/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/removed",
            branch: "feature/removed",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: "removed-generation",
            repository: repository,
            sessionName: "kwt-feature-removed"
        )
        let project = KwtProjectRecord(
            repository: repository,
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let containing = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [worktree],
            warning: nil
        )])
        let absent = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [],
            warning: nil
        )])
        let coordinator = WorktreeMutationCoordinator()
        let firstLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                switch loadCount.load() {
                case 1:
                    await firstLoad.wait()
                    throw RefreshFailure.failed
                case 2:
                    return absent
                default:
                    return containing
                }
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let identity = KwtWorktreeIdentity(
            path: worktree.path,
            generation: worktree.generation ?? ""
        )
        store.publishKwtInventory(
            containing,
            on: .local,
            mutation: nil
        )
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )

        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removalTombstones: [identity]
        )
        await waitUntil { loadCount.load() == 1 }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        )

        firstLoad.open()
        await waitUntilMainActor {
            guard let entry = store.snapshot.kwtByHost[.local] else {
                return false
            }
            guard case .failed = entry.state else { return false }
            return true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        )

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        }

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 3
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees == [worktree]
        }
    }

    @Test("project mutation-end tombstones survive stale refreshes")
    func projectMutationEndTombstonesSurviveStaleRefreshes() async {
        let repository = "example/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/main",
            branch: "main",
            commitHash: "abc123",
            isMain: true,
            createdAt: nil,
            generation: "main-generation",
            repository: repository,
            sessionName: "kwt-main"
        )
        let project = KwtProjectRecord(
            repository: repository,
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let containing = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [worktree],
            warning: nil
        )])
        let absent = KwtHostInventory(projects: [])
        let coordinator = WorktreeMutationCoordinator()
        let firstLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                if loadCount.load() == 1 {
                    await firstLoad.wait()
                }
                return loadCount.load() == 2 ? absent : containing
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        store.publishKwtInventory(
            containing,
            on: .local,
            mutation: nil
        )
        #expect(coordinator.acquireProjectRemoval(
            hostID: hostID,
            projectIdentity: repository,
            registryHost: .init(target: .local)
        ))
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )

        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removesProject: true
        )
        await waitUntil { loadCount.load() == 1 }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?
                .projects.isEmpty == true
        )
        firstLoad.open()
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.isEmpty == true
        }

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.isEmpty == true
        }

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 3
                && store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first == containing.projects.first
        }
    }

    @Test("concurrent mutations preserve one fence-end reconciliation load")
    func concurrentMutationsPreserveFenceEndRefresh() async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: "example/first"
        ))
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: "example/second"
        ))
        store.updateSubscriber(
            id: UUID(),
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: .init(
                hostID: hostID,
                host: .local,
                epoch: store.kwtMutationEpoch(on: .local)
            )
        )

        coordinator.release(
            hostID: hostID,
            projectIdentity: "example/first"
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "example/second"
        )

        await waitUntilMainActor {
            loadCount.load() == 1
        }
        #expect(loadCount.load() == 1)
    }

    @Test("explicit refresh replaces in-flight loads")
    func explicitRefreshReplacesInFlightLoads() async throws {
        let staleKwt = KwtHostInventory(
            projects: [],
            projectsWarning: "stale"
        )
        let freshKwt = KwtHostInventory(projects: [])
        let staleTmux = DiscoveredTmuxSession(
            name: "stale",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let firstKwtLoad = AsyncGate()
        let firstTmuxLoad = AsyncGate()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                let attempt = kwtCount.load()
                kwtCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await firstKwtLoad.wait()
                    return staleKwt
                }
                return freshKwt
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                let attempt = tmuxCount.load()
                tmuxCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await firstTmuxLoad.wait()
                    return .success([staleTmux])
                }
                return .success([])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: true
        )
        await waitUntil {
            kwtCount.load() == 1 && tmuxCount.load() == 1
        }

        store.refreshAll(for: subscriberID)
        await waitUntilMainActor {
            kwtCount.load() == 2 && tmuxCount.load() == 2
        }
        firstKwtLoad.open()
        firstTmuxLoad.open()

        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.inventory == freshKwt
                && store.snapshot.tmuxByHost[.local]?.sessions == []
        }
        try await Task.sleep(for: .milliseconds(20))
        #expect(store.snapshot.kwtByHost[.local]?.inventory == freshKwt)
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == [])
    }

    @Test("subscribers for one endpoint share one load per lane")
    func subscribersShareLoads() async throws {
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let kwtGate = AsyncGate()
        let tmuxGate = AsyncGate()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                await kwtGate.wait()
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                tmuxCount.withLock { $0 += 1 }
                await tmuxGate.wait()
                return .success([])
            },
            sleep: { duration in
                try await Task.sleep(for: duration)
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let registration = WorkspaceInventoryStore.HostRegistration(
            hostID: UUID(),
            commandHost: .local,
            provisioningHost: nil
        )

        store.updateSubscriber(
            id: UUID(),
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )
        store.updateSubscriber(
            id: UUID(),
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )

        await waitUntil {
            kwtCount.load() == 1 && tmuxCount.load() == 1
        }
        kwtGate.open()
        tmuxGate.open()
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
                && store.snapshot.tmuxByHost[.local]?.isFresh == true
        }

        store.updateSubscriber(
            id: UUID(),
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )
        try await Task.sleep(for: .milliseconds(20))

        #expect(kwtCount.load() == 1)
        #expect(tmuxCount.load() == 1)
    }

    @Test("a new subscriber restarts loads cancelled with the last subscriber")
    func cancelledLastSubscriberLoadsRestart() async {
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let kwtGate = AsyncGate()
        let tmuxGate = AsyncGate()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                await kwtGate.wait()
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                tmuxCount.withLock { $0 += 1 }
                await tmuxGate.wait()
                return .success([])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let registration = WorkspaceInventoryStore.HostRegistration(
            hostID: UUID(),
            commandHost: .local,
            provisioningHost: nil
        )
        let firstSubscriberID = UUID()
        store.updateSubscriber(
            id: firstSubscriberID,
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )
        await waitUntil {
            kwtCount.load() == 1 && tmuxCount.load() == 1
        }

        store.removeSubscriber(id: firstSubscriberID)
        store.updateSubscriber(
            id: UUID(),
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )

        await waitUntil(timeout: .seconds(1)) {
            kwtCount.load() == 2 && tmuxCount.load() == 2
        }
        kwtGate.open()
        tmuxGate.open()
    }

    @Test("a new subscriber refreshes completed and failed cache entries")
    func newSubscriberRefreshesInactiveCache() async {
        let kwtCount = LockedValue(0)
        let tmuxCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                kwtCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                let attempt = tmuxCount.load()
                tmuxCount.withLock { $0 += 1 }
                return attempt == 0
                    ? .failure(.notFound(shell: "test"))
                    : .success([])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let registration = WorkspaceInventoryStore.HostRegistration(
            hostID: UUID(),
            commandHost: .local,
            provisioningHost: nil
        )
        let firstSubscriberID = UUID()
        store.updateSubscriber(
            id: firstSubscriberID,
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )
        await waitUntilMainActor {
            guard store.snapshot.kwtByHost[.local]?.isFresh == true,
                  let tmux = store.snapshot.tmuxByHost[.local]
            else { return false }
            guard case .failed = tmux.state else { return false }
            return true
        }

        store.removeSubscriber(id: firstSubscriberID)
        store.updateSubscriber(
            id: UUID(),
            registrations: [registration],
            wantsKwt: true,
            wantsTmux: true
        )
        await waitUntilMainActor {
            kwtCount.load() == 2 && tmuxCount.load() == 2
        }

        #expect(kwtCount.load() == 2)
        #expect(tmuxCount.load() == 2)
    }

    @Test("partial project failure stays merged in the shared cache")
    func partialProjectFailureRetainsSharedWorktrees() async {
        let project = KwtProjectRecord(
            repository: "example/repository",
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let retained = KwtWorktreeRecord(
            path: "/test/repository-retained",
            branch: "feature/retained",
            commitHash: "retained",
            isMain: false,
            createdAt: nil,
            generation: "11111111111111111111111111111111",
            repository: project.repository,
            sessionName: "retained",
            tmuxSocketName: nil
        )
        let refreshed = KwtWorktreeRecord(
            path: "/test/repository-refreshed",
            branch: "feature/refreshed",
            commitHash: "refreshed",
            isMain: false,
            createdAt: nil,
            generation: "22222222222222222222222222222222",
            repository: project.repository,
            sessionName: "refreshed",
            tmuxSocketName: nil
        )
        let complete = KwtHostInventory(projects: [
            KwtProjectInventory(
                project: project,
                worktrees: [retained, refreshed],
                warning: nil
            ),
        ])
        let partial = KwtHostInventory(projects: [
            KwtProjectInventory(
                project: project,
                worktrees: [refreshed],
                warning: "inventory unavailable"
            ),
        ])
        let loadCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                let attempt = loadCount.load()
                loadCount.withLock { $0 += 1 }
                return attempt == 0 ? complete : partial
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.inventory == complete
        }

        store.refreshKwt(for: subscriberID)

        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventoryRevision != 1
        }
        #expect(Set(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                .first?.worktrees.map(\.path) ?? []
        ) == [retained.path, refreshed.path])
    }

    @Test("a failed refresh retains cached rows and revokes freshness")
    func failureRetainsCache() async {
        enum RefreshFailure: Error {
            case failed
        }
        let kwtCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                let attempt = kwtCount.load()
                kwtCount.withLock { $0 += 1 }
                if attempt == 0 {
                    return KwtHostInventory(projects: [])
                }
                throw RefreshFailure.failed
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        let cachedRevision = store.snapshot.kwtByHost[.local]?
            .inventoryRevision

        store.refreshKwt(for: subscriberID)

        await waitUntilMainActor {
            guard let entry = store.snapshot.kwtByHost[.local] else {
                return false
            }
            guard case .failed = entry.state else { return false }
            return true
        }
        guard let entry = store.snapshot.kwtByHost[.local] else {
            Issue.record("KWT refresh did not publish a terminal entry")
            return
        }
        #expect(entry.inventory != nil)
        #expect(entry.inventoryRevision == cachedRevision)
        #expect(entry.isFresh == false)
    }

    @Test("a remote host keeps its rows while a dropped connection retries")
    func droppedConnectionRetriesQuietly() async {
        let loads = LockedValue(0)
        let failures = LockedValue(0)
        let store = Self.remoteRetryStore(kwtLoader: { _ in
            let attempt = loads.load()
            loads.withLock { $0 += 1 }
            if attempt == 1 {
                throw KwtInventoryError.commandFailed(
                    host: "remote",
                    status: 255
                )
            }
            return KwtHostInventory(projects: [])
        })
        let observer = store.snapshotPublisher.sink { snapshot in
            if case .failed = snapshot.kwtByHost[Self.remoteHost]?.state {
                failures.withLock { $0 += 1 }
            }
        }
        let subscriberID = Self.subscribeRemote(store, kwt: true)
        defer {
            observer.cancel()
            store.removeSubscriber(id: subscriberID)
        }
        await waitUntilMainActor {
            store.snapshot.kwtByHost[Self.remoteHost]?.isFresh == true
        }

        store.refreshKwt(for: subscriberID)

        await waitUntilMainActor {
            loads.load() == 3
                && store.snapshot.kwtByHost[Self.remoteHost]?.isFresh == true
        }
        #expect(failures.load() == 0)
    }

    @Test("a configured host retries a helper check that lost its connection")
    func helperCheckRetriesDroppedConnection() async {
        let checks = LockedValue(0)
        let loads = LockedValue(0)
        let failures = LockedValue(0)
        let store = Self.remoteRetryStore(
            kwtLoader: { _ in
                loads.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in
                let attempt = checks.load()
                checks.withLock { $0 += 1 }
                if attempt == 1 {
                    throw KwtRemoteInstallError.targetProbeFailed(status: 255)
                }
            }
        )
        let observer = store.snapshotPublisher.sink { snapshot in
            switch snapshot.kwtByHost[Self.remoteHost]?.state {
            case .failed, .provisioningFailed:
                failures.withLock { $0 += 1 }
            default:
                break
            }
        }
        let subscriberID = Self.subscribeRemote(
            store,
            kwt: true,
            provisioningHost: SSHHost(
                configKey: "test-linux",
                name: "Test Linux",
                platform: .linux,
                sshDestination: "test@example.invalid"
            )
        )
        defer {
            observer.cancel()
            store.removeSubscriber(id: subscriberID)
        }
        await waitUntilMainActor {
            store.snapshot.kwtByHost[Self.remoteHost]?.isFresh == true
        }

        store.refreshKwt(for: subscriberID)

        await waitUntilMainActor {
            checks.load() == 3 && loads.load() == 2
                && store.snapshot.kwtByHost[Self.remoteHost]?.isFresh == true
        }
        #expect(failures.load() == 0)
    }

    @Test("a remote host that never loaded reports a dropped connection at once")
    func neverLoadedHostReportsWithoutRetry() async {
        let loads = LockedValue(0)
        let store = Self.remoteRetryStore(kwtLoader: { _ in
            loads.withLock { $0 += 1 }
            throw KwtInventoryError.commandFailed(host: "remote", status: 255)
        })
        let subscriberID = Self.subscribeRemote(store, kwt: true)
        defer { store.removeSubscriber(id: subscriberID) }

        await waitUntilMainActor {
            Self.isFailed(store.snapshot.kwtByHost[Self.remoteHost]?.state)
        }
        #expect(loads.load() == 1)
    }

    @Test("a remote host that is already failing reports again without retrying")
    func failingHostReportsWithoutRetry() async {
        let loads = LockedValue(0)
        let store = Self.remoteRetryStore(kwtLoader: { _ in
            let attempt = loads.load()
            loads.withLock { $0 += 1 }
            if attempt == 0 {
                return KwtHostInventory(projects: [])
            }
            throw KwtInventoryError.commandFailed(host: "remote", status: 255)
        })
        let subscriberID = Self.subscribeRemote(store, kwt: true)
        defer { store.removeSubscriber(id: subscriberID) }
        await waitUntilMainActor {
            store.snapshot.kwtByHost[Self.remoteHost]?.isFresh == true
        }
        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            Self.isFailed(store.snapshot.kwtByHost[Self.remoteHost]?.state)
        }
        #expect(loads.load() == 4)

        store.refreshKwt(for: subscriberID)

        await waitUntilMainActor {
            loads.load() == 5
                && Self.isFailed(
                    store.snapshot.kwtByHost[Self.remoteHost]?.state
                )
        }
        #expect(store.snapshot.kwtByHost[Self.remoteHost]?.inventory != nil)
    }

    @Test(
        "tmux discovery retries dropped connections but reports login failures",
        arguments: [
            ("Connection closed by UNKNOWN port 65535", 3, false),
            ("Permission denied (publickey).", 2, true),
        ]
    )
    func tmuxRetriesOnlyTransportFailures(
        output: String,
        expectedLoads: Int,
        expectsFailure: Bool
    ) async {
        let loads = LockedValue(0)
        let store = Self.remoteRetryStore(tmuxLoader: { _ in
            let attempt = loads.load()
            loads.withLock { $0 += 1 }
            if attempt == 1 {
                return .failure(.sshConnectionFailed(
                    host: "remote",
                    classification: SSHConnectionFailure.classify(
                        status: 255,
                        output: output
                    )
                ))
            }
            return .success([])
        })
        let subscriberID = Self.subscribeRemote(store, kwt: false)
        defer { store.removeSubscriber(id: subscriberID) }
        await waitUntilMainActor {
            store.snapshot.tmuxByHost[Self.remoteHost]?.isFresh == true
        }

        store.refreshTmux(for: subscriberID)

        await waitUntilMainActor {
            guard loads.load() == expectedLoads,
                  let entry = store.snapshot.tmuxByHost[Self.remoteHost]
            else { return false }
            if case .failed = entry.state {
                return true
            }
            return entry.isFresh
        }
        guard case .failed = store.snapshot.tmuxByHost[Self.remoteHost]?.state
        else {
            #expect(!expectsFailure)
            return
        }
        #expect(expectsFailure)
    }

    private static let remoteHost = CommandHost.ssh(.init(
        user: "test",
        hostname: "example.invalid",
        port: nil,
        platform: .posix
    ))

    /// A store whose transport retries run at once while its 30-second
    /// cadence never fires, so only explicit refreshes load.
    private static func remoteRetryStore(
        kwtLoader: @escaping WorkspaceInventoryStore.KwtLoader = { _ in
            KwtHostInventory(projects: [])
        },
        kwtProvisioner: @escaping WorkspaceInventoryStore.KwtProvisioner = {
            _ in
        },
        tmuxLoader: @escaping WorkspaceInventoryStore.TmuxLoader = { _ in
            .success([])
        }
    ) -> WorkspaceInventoryStore {
        WorkspaceInventoryStore(
            kwtLoader: kwtLoader,
            kwtProvisioner: kwtProvisioner,
            tmuxLoader: tmuxLoader,
            sleep: { duration in
                if duration >= .seconds(30) {
                    try await Task.sleep(for: .seconds(3_600))
                }
            },
            transportRetryDelays: [.zero, .zero],
            mutationCoordinator: WorktreeMutationCoordinator()
        )
    }

    private static func subscribeRemote(
        _ store: WorkspaceInventoryStore,
        kwt: Bool,
        provisioningHost: SSHHost? = nil
    ) -> UUID {
        let subscriberID = UUID()
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: remoteHost,
                provisioningHost: provisioningHost
            )],
            wantsKwt: kwt,
            wantsTmux: !kwt
        )
        return subscriberID
    }

    private static func isFailed(
        _ state: WorkspaceInventoryStore.KwtLoadState?
    ) -> Bool {
        if case .failed = state {
            return true
        }
        return false
    }

    @Test("stale scene probe publication yields to a newer shared refresh")
    func staleProbePublicationYieldsToNewerRefresh() async throws {
        let firstLoad = AsyncGate()
        let secondLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let fresh = DiscoveredTmuxSession(
            name: "fresh",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let probed = DiscoveredTmuxSession(
            name: "probed",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in KwtHostInventory(projects: []) },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                let attempt = loadCount.load()
                loadCount.withLock { $0 += 1 }
                if attempt == 0 {
                    await firstLoad.wait()
                } else {
                    await secondLoad.wait()
                }
                return .success([fresh])
            },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        defer {
            firstLoad.open()
            secondLoad.open()
            store.removeSubscriber(id: subscriberID)
        }

        let staleEpoch = store.tmuxRefreshEpoch(on: .local)
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: false,
            wantsTmux: true
        )
        store.publishTmuxDiscovery(.success([probed]), on: .local, epoch: staleEpoch)
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == nil)

        firstLoad.open()
        await waitUntilMainActor {
            store.snapshot.tmuxByHost[.local]?.sessions == [fresh]
        }
        #expect(store.snapshot.tmuxByHost[.local]?.isFresh == true)

        store.refreshTmux(for: subscriberID)
        let currentEpoch = store.tmuxRefreshEpoch(on: .local)
        await secondLoad.waitUntilWaiting()
        store.publishTmuxDiscovery(.success([probed]), on: .local, epoch: currentEpoch)
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == [probed])
        #expect(store.snapshot.tmuxByHost[.local]?.isFresh == true)

        secondLoad.open()
        try await Task.sleep(for: .milliseconds(20))
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == [probed])
    }

    @Test("mutation end replaces in-flight shared tmux inventory")
    func mutationEndReplacesInFlightTmux() async throws {
        let coordinator = WorktreeMutationCoordinator()
        let firstLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let stale = DiscoveredTmuxSession(
            name: "stale",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let fresh = DiscoveredTmuxSession(
            name: "fresh",
            windowCount: 1,
            createdAt: nil,
            managed: false
        )
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in KwtHostInventory(projects: []) },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                let attempt = loadCount.load()
                loadCount.withLock { $0 += 1 }
                guard attempt == 0 else { return .success([fresh]) }
                await firstLoad.wait()
                return .success([stale])
            },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer {
            firstLoad.open()
            store.removeSubscriber(id: subscriberID)
        }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: true
        )
        await firstLoad.waitUntilWaiting()

        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: "example/repository"
        ))
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: .init(
                hostID: hostID,
                host: .local,
                epoch: store.kwtMutationEpoch(on: .local)
            )
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "example/repository"
        )
        firstLoad.open()

        await waitUntilMainActor {
            store.snapshot.tmuxByHost[.local]?.sessions == [fresh]
        }
        #expect(loadCount.load() == 2)
        #expect(store.snapshot.tmuxByHost[.local]?.isFresh == true)
        try await Task.sleep(for: .milliseconds(20))
        #expect(store.snapshot.tmuxByHost[.local]?.sessions == [fresh])
    }

    @Test("stale mutation publication yields to a newer mutation")
    func staleMutationPublicationYieldsToNewerMutation() async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let project = KwtProjectRecord(
            repository: "example/repository",
            name: "Repository",
            path: "/test/repository",
            lastTouched: nil,
            registrationFingerprint: "test-registration"
        )
        let registered = KwtHostInventory(projects: [KwtProjectInventory(
            project: project,
            worktrees: [],
            warning: nil
        )])
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(loadCount.load() == 1)

        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "x"))
        let staleEpoch = store.kwtMutationEpoch(on: .local)
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "y"))
        let currentEpoch = store.kwtMutationEpoch(on: .local)
        #expect(staleEpoch != currentEpoch)

        store.publishKwtInventory(
            registered,
            on: .local,
            mutation: .init(hostID: hostID, host: .local, epoch: currentEpoch)
        )
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == registered.projects
        )
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: .init(hostID: hostID, host: .local, epoch: staleEpoch)
        )
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == registered.projects
        )

        coordinator.release(hostID: hostID, projectIdentity: "y")
        coordinator.release(hostID: hostID, projectIdentity: "x")
        await waitUntilMainActor { loadCount.load() == 2 }
        #expect(loadCount.load() == 2)
    }

    @Test("warning-bearing publication leaves the fence-end refresh pending")
    func warningPublicationLeavesFenceEndRefreshPending() async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: "example/repository"
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        store.publishKwtInventory(
            KwtHostInventory(
                projects: [],
                projectsWarning: "kwt list failed"
            ),
            on: .local,
            mutation: .init(
                hostID: hostID,
                host: .local,
                epoch: store.kwtMutationEpoch(on: .local)
            )
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "example/repository"
        )

        await waitUntilMainActor { loadCount.load() == 1 }
        #expect(loadCount.load() == 1)
    }

    @Test("legacy-empty repository identity keeps removed worktrees hidden")
    func legacyEmptyIdentityKeepsRemovedWorktreesHidden() async {
        let repository = "example/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/removed",
            branch: "feature/removed",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: "removed-generation",
            repository: "",
            sessionName: "kwt-feature-removed"
        )
        let legacy = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: "",
                name: "Repository",
                path: "/test/repository",
                lastTouched: nil,
                registrationFingerprint: "test-registration"
            ),
            worktrees: [worktree],
            warning: nil
        )])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return legacy
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: worktree.generation ?? ""
            )]
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        )

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?
                .projects.first?.worktrees.isEmpty == true
        )
    }

    @Test(
        "registration during a mutation forces the fence-end reload",
        arguments: [true, false]
    )
    func registrationDuringMutationForcesReload(
        publishesBeforeRegistration: Bool
    ) async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "x"))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        let mutation = WorkspaceInventoryStore.MutationPublication(
            hostID: hostID,
            host: .local,
            epoch: store.kwtMutationEpoch(on: .local)
        )
        let publish = {
            store.publishKwtInventory(
                KwtHostInventory(projects: []),
                on: .local,
                mutation: mutation
            )
        }
        if publishesBeforeRegistration {
            publish()
        }
        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "y",
            projectPath: "/test/y"
        )
        if !publishesBeforeRegistration {
            publish()
        }
        coordinator.release(hostID: hostID, projectIdentity: "x")

        await waitUntilMainActor { loadCount.load() == 1 }
        #expect(loadCount.load() == 1)
    }

    @Test("mutation publication for another endpoint is rejected")
    func mutationPublicationForAnotherEndpointIsRejected() {
        let coordinator = WorktreeMutationCoordinator()
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in KwtHostInventory(projects: []) },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "x"))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        let registered = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: "example/repository",
                name: "Repository",
                path: "/test/repository",
                lastTouched: nil,
                registrationFingerprint: "test-registration"
            ),
            worktrees: [],
            warning: nil
        )])
        store.publishKwtInventory(
            registered,
            on: .local,
            mutation: .init(
                hostID: hostID,
                host: .ssh(SSHHostInfo(
                    user: "test",
                    hostname: "example.invalid",
                    port: nil,
                    platform: .posix
                )),
                epoch: store.kwtMutationEpoch(on: .local)
            )
        )
        #expect(store.snapshot.kwtByHost[.local]?.inventory == nil)
        coordinator.release(hostID: hostID, projectIdentity: "x")
    }

    @Test("legacy-empty repository identity keeps a removed project hidden")
    func legacyEmptyIdentityKeepsRemovedProjectHidden() async {
        let repository = "example/repository"
        let path = "/test/repository"
        let registered = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: repository,
                name: "Repository",
                path: path,
                lastTouched: nil,
                registrationFingerprint: "test-registration"
            ),
            worktrees: [],
            warning: nil
        )])
        let legacy = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: "",
                name: "Repository",
                path: path,
                lastTouched: nil,
                registrationFingerprint: "test-registration"
            ),
            worktrees: [],
            warning: nil
        )])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return legacy
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.publishKwtInventory(registered, on: .local, mutation: nil)
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removesProject: true
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: repository,
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 3
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                == legacy.projects
        }
    }

    private func legacyProject(
        name: String,
        path: String,
        repository: String = ""
    ) -> KwtProjectInventory {
        KwtProjectInventory(
            project: KwtProjectRecord(
                repository: repository,
                name: name,
                path: path,
                lastTouched: nil,
                registrationFingerprint: "test-registration"
            ),
            worktrees: [],
            warning: nil
        )
    }

    @Test("an empty-identity project tombstone hides only its own path")
    func emptyIdentityTombstoneHidesOnlyItsOwnPath() async {
        var removed = legacyProject(name: "Removed", path: "/test/removed")
        removed.project.registrationFingerprint = ""
        let kept = legacyProject(name: "Kept", path: "/test/kept")
        let inventory = KwtHostInventory(projects: [removed, kept])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: ""))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "",
            removesProject: true,
            projectPath: removed.project.path
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects == [kept]
        )
    }

    @Test("re-registration clears a project tombstone by path")
    func reregistrationClearsProjectTombstoneByPath() async {
        let path = "/test/repository"
        let legacy = KwtHostInventory(projects: [
            legacyProject(name: "Repository", path: path),
        ])
        var canonical = KwtHostInventory(projects: [
            legacyProject(
                name: "Repository",
                path: path,
                repository: "example/repository"
            ),
        ])
        canonical.projects[0].project.registrationFingerprint = ""
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { [canonical] _ in
                loadCount.withLock { $0 += 1 }
                return canonical
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.publishKwtInventory(legacy, on: .local, mutation: nil)
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: ""))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "",
            removesProject: true,
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "example/repository",
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                == canonical.projects
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == canonical.projects
        )
    }

    @Test("a mutation ended while publishing still reloads at fence end")
    func mutationEndedDuringPublicationStillReloads() async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let secondLoad = AsyncGate()
        let hostID = UUID()
        let removed = KwtHostInventory(projects: [
            legacyProject(name: "X", path: "/test/x", repository: "x"),
        ])
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                if loadCount.load() > 1 {
                    await secondLoad.wait()
                }
                return removed
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer {
            secondLoad.open()
            store.removeSubscriber(id: subscriberID)
        }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "x"))
        coordinator.prepareRemoval(
            hostID: hostID,
            projectIdentity: "x",
            worktrees: [],
            presentationTargets: []
        )
        coordinator.quarantineProjectRemoval(
            hostID: hostID,
            projectIdentity: "x",
            projectPath: "/test/x",
            host: .local
        )
        let released = LockedValue(false)
        let cancellable = store.snapshotPublisher.sink { snapshot in
            guard !released.load(),
                  snapshot.kwtByHost[.local]?.isFresh == true else { return }
            released.store(true)
            coordinator.release(
                hostID: hostID,
                projectIdentity: "x",
                removesProject: true,
                allowsRemovalRestoration: false,
                projectPath: "/test/x"
            )
        }
        defer { cancellable.cancel() }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )

        await waitUntilMainActor { loadCount.load() == 2 }
        #expect(coordinator.scopes.isEmpty)
        // The tombstone applied inside the publication must survive it.
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )
        secondLoad.open()
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                .isEmpty == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )
    }

    @Test("a provisional publication revokes cached freshness")
    func provisionalPublicationRevokesFreshness() {
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in KwtHostInventory(projects: []) },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: nil
        )
        #expect(store.snapshot.kwtByHost[.local]?.isFresh == true)

        let provisional = KwtHostInventory(projects: [
            legacyProject(name: "X", path: "/test/x", repository: "x"),
        ])
        store.publishKwtInventory(
            provisional,
            on: .local,
            mutation: nil,
            recordsSuccessfulLoad: false
        )
        #expect(store.snapshot.kwtByHost[.local]?.isFresh == false)
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == provisional.projects
        )
    }

    @Test("registration discards a load that started before it")
    func registrationDiscardsEarlierLoad() async {
        let firstLoad = AsyncGate()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let registered = KwtHostInventory(projects: [
            legacyProject(name: "Y", path: "/test/y", repository: "y"),
        ])
        let coordinator = WorktreeMutationCoordinator()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                if loadCount.load() == 1 {
                    await firstLoad.wait()
                    return KwtHostInventory(projects: [])
                }
                return registered
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer {
            firstLoad.open()
            store.removeSubscriber(id: subscriberID)
        }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await firstLoad.waitUntilWaiting()

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "y",
            projectPath: "/test/y"
        )
        firstLoad.open()

        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                == registered.projects
        }
        #expect(loadCount.load() == 2)
    }

    @Test("registration releases legacy-identity worktree tombstones")
    func registrationReleasesLegacyWorktreeTombstones() async {
        let path = "/test/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/feature",
            branch: "feature",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: "feature-generation",
            repository: "",
            sessionName: "kwt-feature"
        )
        var legacy = legacyProject(name: "Repository", path: path)
        legacy.worktrees = [worktree]
        let inventory = KwtHostInventory(projects: [legacy])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: ""))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "",
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: worktree.generation ?? ""
            )],
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees.isEmpty == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "example/repository",
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                .first?.worktrees == [worktree]
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees == [worktree]
        )
    }

    @Test("project tombstones compare normalized paths")
    func projectTombstonesCompareNormalizedPaths() async {
        let canonical = KwtHostInventory(projects: [
            legacyProject(
                name: "Repository",
                path: "/test/repository",
                repository: "example/repository"
            ),
        ])
        let legacy = KwtHostInventory(projects: [
            legacyProject(name: "Repository", path: "/test/repository/"),
        ])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return legacy
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.publishKwtInventory(canonical, on: .local, mutation: nil)
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: "example/repository"
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "example/repository",
            removesProject: true,
            projectPath: "/test/repository/./"
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.isEmpty
                == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "",
            projectPath: "/test/./repository"
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                == legacy.projects
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == legacy.projects
        )
    }

    @Test("registration releases only the registered legacy project's tombstones")
    func registrationReleasesOnlyItsLegacyTombstones() async {
        func worktree(_ path: String) -> KwtWorktreeRecord {
            KwtWorktreeRecord(
                path: path,
                branch: "feature",
                commitHash: "abc123",
                isMain: false,
                createdAt: nil,
                generation: nil,
                repository: "",
                sessionName: "kwt-feature"
            )
        }
        var first = legacyProject(name: "First", path: "/test/first")
        first.worktrees = [worktree("/test/first/feature")]
        var second = legacyProject(name: "Second", path: "/test/second")
        second.worktrees = [worktree("/test/second/feature")]
        let inventory = KwtHostInventory(projects: [first, second])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        for project in [first, second] {
            #expect(coordinator.acquire(hostID: hostID, projectIdentity: ""))
            let loads = loadCount.load()
            coordinator.release(
                hostID: hostID,
                projectIdentity: "",
                removalTombstones: [KwtWorktreeIdentity(
                    path: project.worktrees[0].path,
                    generation: ""
                )],
                projectPath: project.project.path
            )
            await waitUntilMainActor {
                loadCount.load() == loads + 1
                    && store.snapshot.kwtByHost[.local]?.isFresh == true
            }
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                .allSatisfy { $0.worktrees.isEmpty } == true
        )

        let loads = loadCount.load()
        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "",
            projectPath: first.project.path
        )
        await waitUntilMainActor {
            loadCount.load() == loads + 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        let projects = store.snapshot.kwtByHost[.local]?.inventory?.projects
        #expect(projects?.first?.worktrees == first.worktrees)
        #expect(projects?.last?.worktrees.isEmpty == true)
    }

    @Test("invalidation during provisioning skips the stale load")
    func invalidationDuringProvisioningSkipsStaleLoad() async throws {
        let provisioning = AsyncGate()
        let provisionCount = LockedValue(0)
        let loadCount = LockedValue(0)
        let commandHost = CommandHost.ssh(.init(
            user: "test",
            hostname: "example.invalid",
            port: nil,
            platform: .posix
        ))
        let configuredHost = SSHHost(
            configKey: "test-linux",
            name: "Test Linux",
            platform: .linux,
            sshDestination: "test@example.invalid"
        )
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in
                provisionCount.withLock { $0 += 1 }
                if provisionCount.load() == 1 {
                    await provisioning.wait()
                }
            },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        defer {
            provisioning.open()
            store.removeSubscriber(id: subscriberID)
        }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: commandHost,
                provisioningHost: configuredHost
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await provisioning.waitUntilWaiting()

        store.refreshKwt(for: subscriberID)
        await waitUntilMainActor {
            store.snapshot.kwtByHost[commandHost]?.isFresh == true
        }
        #expect(loadCount.load() == 1)

        provisioning.open()
        try await Task.sleep(for: .milliseconds(50))
        #expect(loadCount.load() == 1)
    }

    @Test("registration clears worktree tombstones of an earlier identity")
    func registrationClearsEarlierIdentityWorktreeTombstones() async {
        let path = "/test/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/feature",
            branch: "feature",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: nil,
            repository: "",
            sessionName: "kwt-feature"
        )
        var legacy = legacyProject(name: "Repository", path: path)
        legacy.worktrees = [worktree]
        let inventory = KwtHostInventory(projects: [legacy])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "old"))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: "old",
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: ""
            )],
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees.isEmpty == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: "new",
            projectPath: path
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.inventory?.projects
                .first?.worktrees == [worktree]
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees == [worktree]
        )
    }

    @Test("a later subscriber loads after a provisional publication")
    func laterSubscriberLoadsAfterProvisionalPublication() async {
        let loadCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: nil
        )
        store.publishKwtInventory(
            KwtHostInventory(projects: []),
            on: .local,
            mutation: nil,
            recordsSuccessfulLoad: false
        )
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: UUID(),
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(loadCount.load() == 1)
    }

    @Test(
        "authoritative registration clears project and worktree removals",
        arguments: ["", "old-registration"]
    )
    func authoritativeRegistrationClearsRemovalTombstones(cachedFingerprint: String) async {
        let repository = "example/repository"
        let path = "/test/repository"
        let worktree = KwtWorktreeRecord(
            path: path + "/feature", branch: "feature", commitHash: "abc123",
            isMain: false, createdAt: nil, generation: "existing-worktree",
            repository: repository, sessionName: "kwt-feature"
        )
        let inventory = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: repository,
                name: "Repository",
                path: path,
                lastTouched: nil,
                registrationFingerprint: "new-registration"
            ),
            worktrees: [worktree],
            warning: nil
        )])
        let coordinator = WorktreeMutationCoordinator()
        let loadGate = AsyncGate()
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            kwtLoader: { _ in
                await loadGate.wait()
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        if !cachedFingerprint.isEmpty {
            var cached = inventory
            cached.projects[0].project.registrationFingerprint = cachedFingerprint
            store.publishKwtInventory(cached, on: .local, mutation: nil)
        }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: repository))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID, commandHost: .local, provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID, projectIdentity: repository,
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: "existing-worktree"
            )],
            removesProject: true, projectPath: path
        )
        #expect(store.projectRemovalTombstones(on: .local).first?
            .registrationFingerprint == cachedFingerprint)

        store.publishKwtInventory(
            inventory, on: .local, mutation: nil, recordsSuccessfulLoad: false
        )
        #expect(!store.projectRemovalTombstones(on: .local).isEmpty)
        #expect(store.snapshot.kwtByHost[.local]?.inventory?.projects.flatMap(\.worktrees)
            .isEmpty == true)

        store.refreshKwt(for: subscriberID)
        loadGate.open()
        await waitUntilMainActor { store.snapshot.kwtByHost[.local]?.isFresh == true }
        #expect(store.snapshot.kwtByHost[.local]?.inventory?.projects == inventory.projects)
        #expect(store.projectRemovalTombstones(on: .local).isEmpty)
    }

    @Test(
        "mutation completion follows its endpoint after the originating host disappears",
        arguments: [false, true]
    )
    func mutationCompletionRetainsEndpoint(retargetsHost: Bool) async {
        let coordinator = WorktreeMutationCoordinator()
        var project = legacyProject(
            name: "Repository",
            path: "/test/repository",
            repository: "example/repository"
        )
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/feature", branch: "feature", commitHash: "abc123",
            isMain: false, createdAt: nil, generation: "existing-worktree",
            repository: "example/repository", sessionName: "kwt-feature"
        )
        project.worktrees = [worktree]
        let inventory = KwtHostInventory(projects: [project])
        let kwtLoads = LockedValue(0)
        let tmuxLoads = LockedValue(0)
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                kwtLoads.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in
                tmuxLoads.withLock { $0 += 1 }
                return .success([])
            },
            mutationCoordinator: coordinator
        )
        let originID = UUID()
        let aliasID = UUID()
        let hostID = UUID()
        let otherHost = CommandHost.ssh(SSHHostInfo(
            user: "test",
            hostname: "example.invalid",
            port: nil,
            platform: .posix
        ))
        defer {
            store.removeSubscriber(id: originID)
            store.removeSubscriber(id: aliasID)
        }
        store.publishKwtInventory(inventory, on: .local, mutation: nil)
        for (subscriberID, registeredHostID) in [(originID, hostID), (aliasID, UUID())] {
            store.updateSubscriber(
                id: subscriberID,
                registrations: [.init(
                    hostID: registeredHostID,
                    commandHost: .local,
                    provisioningHost: nil
                )],
                wantsKwt: true, wantsTmux: true
            )
        }
        await waitUntilMainActor { store.snapshot.tmuxByHost[.local]?.isFresh == true }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "example/repository"))
        store.removeSubscriber(id: originID)
        if retargetsHost {
            store.updateSubscriber(
                id: originID,
                registrations: [.init(
                    hostID: hostID,
                    commandHost: otherHost,
                    provisioningHost: nil
                )],
                wantsKwt: false, wantsTmux: false
            )
        }

        coordinator.release(
            hostID: hostID, projectIdentity: "example/repository",
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: "existing-worktree"
            )],
            projectPath: "/test/repository"
        )

        #expect(store.snapshot.kwtByHost[.local]?.inventory?.projects.first?.worktrees
            .isEmpty == true)
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true && tmuxLoads.load() == 2
        }
        #expect(kwtLoads.load() == 1)
        #expect(store.removalTombstones(on: otherHost).isEmpty)
    }

    @Test("a repository registered again elsewhere escapes its tombstone")
    func reregisteredRepositoryEscapesTombstone() async {
        let repository = "example/repository"
        let removed = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: repository,
                name: "Repository",
                path: "/test/old",
                lastTouched: nil,
                registrationFingerprint: "old-registration"
            ),
            worktrees: [],
            warning: nil
        )])
        let reregistered = KwtHostInventory(projects: [KwtProjectInventory(
            project: KwtProjectRecord(
                repository: repository,
                name: "Repository",
                path: "/test/new",
                lastTouched: nil,
                registrationFingerprint: "new-registration"
            ),
            worktrees: [],
            warning: nil
        )])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return reregistered
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.publishKwtInventory(removed, on: .local, mutation: nil)
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removesProject: true,
            projectPath: "/test/old"
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                == reregistered.projects
        )
    }

    @Test("registering a repository elsewhere keeps its tombstones")
    func registeringRepositoryElsewhereKeepsTombstones() async {
        let repository = "example/repository"
        let worktree = KwtWorktreeRecord(
            path: "/test/repository/feature",
            branch: "feature",
            commitHash: "abc123",
            isMain: false,
            createdAt: nil,
            generation: nil,
            repository: repository,
            sessionName: "kwt-feature"
        )
        var project = legacyProject(
            name: "Repository",
            path: "/test/repository",
            repository: repository
        )
        project.worktrees = [worktree]
        let inventory = KwtHostInventory(projects: [project])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removalTombstones: [KwtWorktreeIdentity(
                path: worktree.path,
                generation: ""
            )],
            projectPath: project.project.path
        )
        await waitUntilMainActor {
            loadCount.load() == 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees.isEmpty == true
        )

        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: repository,
            projectPath: "/test/elsewhere"
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects.first?
                .worktrees.isEmpty == true
        )
    }

    @Test("re-registering the same subscriber does not retry a failed load")
    func reregisteringSubscriberDoesNotRetryFailedLoad() async throws {
        enum LoadFailure: Error {
            case failed
        }
        let loadCount = LockedValue(0)
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                throw LoadFailure.failed
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: WorktreeMutationCoordinator()
        )
        let subscriberID = UUID()
        let hostID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        let registrations: [WorkspaceInventoryStore.HostRegistration] = [
            .init(hostID: hostID, commandHost: .local, provisioningHost: nil),
        ]
        store.updateSubscriber(
            id: subscriberID,
            registrations: registrations,
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            guard let entry = store.snapshot.kwtByHost[.local] else {
                return false
            }
            if case .failed = entry.state {
                return true
            }
            return false
        }
        #expect(loadCount.load() == 1)

        for _ in 0 ..< 3 {
            store.updateSubscriber(
                id: subscriberID,
                registrations: registrations,
                wantsKwt: true,
                wantsTmux: false
            )
        }
        try await Task.sleep(for: .milliseconds(20))
        #expect(loadCount.load() == 1)

        store.updateSubscriber(
            id: subscriberID,
            registrations: registrations,
            wantsKwt: true,
            wantsTmux: true
        )
        try await Task.sleep(for: .milliseconds(20))
        #expect(loadCount.load() == 1)
    }

    @Test("re-registering one of two same-repository projects restores only it")
    func reregisteringOneOfTwoSameRepositoryProjectsRestoresOnlyIt() async {
        let repository = "example/repository"
        func project(_ path: String) -> KwtProjectInventory {
            var item = legacyProject(
                name: "Repository",
                path: path,
                repository: repository
            )
            item.worktrees = [KwtWorktreeRecord(
                path: "\(path)/feature",
                branch: "feature",
                commitHash: "abc123",
                isMain: false,
                createdAt: nil,
                generation: nil,
                repository: repository,
                sessionName: "kwt-feature"
            )]
            return item
        }
        let first = project("/test/first")
        let second = project("/test/second")
        let inventory = KwtHostInventory(projects: [first, second])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        for item in [first, second] {
            #expect(coordinator.acquire(
                hostID: hostID,
                projectIdentity: repository
            ))
            let loads = loadCount.load()
            coordinator.release(
                hostID: hostID,
                projectIdentity: repository,
                removalTombstones: [KwtWorktreeIdentity(
                    path: item.worktrees[0].path,
                    generation: ""
                )],
                projectPath: item.project.path
            )
            await waitUntilMainActor {
                loadCount.load() == loads + 1
                    && store.snapshot.kwtByHost[.local]?.isFresh == true
            }
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects
                .allSatisfy { $0.worktrees.isEmpty } == true
        )

        let loads = loadCount.load()
        coordinator.noteProjectRegistration(
            hostID: hostID,
            projectIdentity: repository,
            projectPath: first.project.path
        )
        await waitUntilMainActor {
            loadCount.load() == loads + 1
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        let projects = store.snapshot.kwtByHost[.local]?.inventory?.projects
        #expect(projects?.first?.worktrees == first.worktrees)
        #expect(projects?.last?.worktrees.isEmpty == true)
    }

    @Test("removing one of two same-repository projects tombstones its path")
    func removingOneOfTwoSameRepositoryProjectsTombstonesItsPath() async {
        let repository = "example/repository"
        let first = legacyProject(
            name: "First",
            path: "/test/first",
            repository: repository
        )
        var second = legacyProject(
            name: "Second",
            path: "/test/second",
            repository: repository
        )
        second.project.registrationFingerprint = "second-registration"
        let inventory = KwtHostInventory(projects: [first, second])
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return inventory
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(coordinator.acquire(
            hostID: hostID,
            projectIdentity: repository
        ))
        coordinator.release(
            hostID: hostID,
            projectIdentity: repository,
            removesProject: true,
            projectPath: second.project.path
        )
        await waitUntilMainActor {
            loadCount.load() == 2
                && store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        #expect(
            store.snapshot.kwtByHost[.local]?.inventory?.projects == [first]
        )
    }

    @Test("a parked quarantine does not block another mutation's reload")
    func parkedQuarantineDoesNotBlockAnotherMutationsReload() async {
        let coordinator = WorktreeMutationCoordinator()
        let loadCount = LockedValue(0)
        let hostID = UUID()
        let store = WorkspaceInventoryStore(
            refreshInterval: .seconds(3_600),
            kwtLoader: { _ in
                loadCount.withLock { $0 += 1 }
                return KwtHostInventory(projects: [])
            },
            kwtProvisioner: { _ in },
            tmuxLoader: { _ in .success([]) },
            mutationCoordinator: coordinator
        )
        let subscriberID = UUID()
        defer { store.removeSubscriber(id: subscriberID) }
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "q"))
        coordinator.prepareRemoval(
            hostID: hostID,
            projectIdentity: "q",
            worktrees: [],
            presentationTargets: []
        )
        coordinator.quarantineProjectRemoval(
            hostID: hostID,
            projectIdentity: "q",
            projectPath: "/test/q",
            host: .local
        )
        store.updateSubscriber(
            id: subscriberID,
            registrations: [.init(
                hostID: hostID,
                commandHost: .local,
                provisioningHost: nil
            )],
            wantsKwt: true,
            wantsTmux: false
        )
        await waitUntilMainActor {
            store.snapshot.kwtByHost[.local]?.isFresh == true
        }
        let initialLoads = loadCount.load()

        // A mutation that ends without an authoritative publication relies
        // on the fence-end reload; the parked quarantine must not block it.
        #expect(coordinator.acquire(hostID: hostID, projectIdentity: "x"))
        coordinator.release(hostID: hostID, projectIdentity: "x")

        await waitUntilMainActor { loadCount.load() == initialLoads + 1 }
        #expect(loadCount.load() == initialLoads + 1)
    }
}
