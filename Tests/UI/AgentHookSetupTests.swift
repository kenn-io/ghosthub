import GhosthubSettings
import Synchronization
import Testing
@testable import GhosthubUI

@MainActor
@Suite("Agent hook setup across host switches")
struct AgentHookSetupTests {
    private static let hostA = SSHHost(
        configKey: "host-a", name: "Host A", platform: .linux,
        sshDestination: "user@host-a.example.test"
    )
    private static let hostB = SSHHost(
        configKey: "host-b", name: "Host B", platform: .linux,
        sshDestination: "user@host-b.example.test"
    )
    private static let notInstalled = [AgentHookSetupStatus(
        agent: "claude", displayName: "Claude Code",
        available: true, installed: false, current: false
    )]
    private static let installed = [AgentHookSetupStatus(
        agent: "claude", displayName: "Claude Code",
        available: true, installed: true, current: true
    )]

    /// Yields until `condition` holds, so a started task reaches its
    /// first suspension.
    private func settle(_ condition: () -> Bool) async {
        for _ in 0 ..< 1000 where !condition() {
            await Task.yield()
        }
    }

    @Test("an install that finishes after a host switch leaves the new host's status")
    func installAfterSwitchIsNotShown() async {
        let setup = AgentHookSetup()
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        let (finish, release) = AsyncStream<Void>.makeStream()
        let installing = Task {
            await setup.install(Self.hostA) { _ in
                for await _ in finish {
                    break
                }
                return .success(Self.installed)
            }
        }
        await settle { setup.isInstalling }
        #expect(setup.isInstalling)

        await setup.load(Self.hostB) { _ in .success(Self.notInstalled) }
        // Host B is not the one installing, so it can install too.
        #expect(!setup.isInstalling)

        release.yield()
        await installing.value
        #expect(setup.statuses == Self.notInstalled)
        #expect(setup.errorMessage == nil)
    }

    @Test("a load that finishes after a host switch leaves the new host's status")
    func loadAfterSwitchIsNotShown() async {
        let setup = AgentHookSetup()
        let (finish, release) = AsyncStream<Void>.makeStream()
        let startedA = Mutex(false)
        let loadingA = Task {
            await setup.load(Self.hostA) { _ in
                startedA.withLock { $0 = true }
                for await _ in finish {
                    break
                }
                return .failure(.message("Host A is unreachable."))
            }
        }
        await settle { startedA.withLock { $0 } }
        #expect(startedA.withLock { $0 })

        await setup.load(Self.hostB) { _ in .success(Self.installed) }
        release.yield()
        await loadingA.value

        #expect(setup.statuses == Self.installed)
        #expect(setup.errorMessage == nil)
    }

    @Test("a status read before an install finished does not replace its result")
    func loadFromBeforeInstallIsNotShown() async {
        let setup = AgentHookSetup()
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        let (installDone, finishInstall) = AsyncStream<Void>.makeStream()
        let (loadDone, finishLoad) = AsyncStream<Void>.makeStream()
        let installing = Task {
            await setup.install(Self.hostA) { _ in
                for await _ in installDone {
                    break
                }
                return .success(Self.installed)
            }
        }
        await settle { setup.isInstalling }
        // Test Connection reloads the status while the install runs, and
        // that load reads the host before the install finishes.
        let startedLoad = Mutex(false)
        let reloading = Task {
            await setup.load(Self.hostA) { _ in
                startedLoad.withLock { $0 = true }
                for await _ in loadDone {
                    break
                }
                return .success(Self.notInstalled)
            }
        }
        await settle { startedLoad.withLock { $0 } }

        finishInstall.yield()
        await installing.value
        finishLoad.yield()
        await reloading.value

        #expect(setup.statuses == Self.installed)
    }

    @Test("an install on the shown host shows its result")
    func installOnShownHostIsShown() async {
        let setup = AgentHookSetup()
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        await setup.install(Self.hostA) { _ in .success(Self.installed) }

        #expect(setup.statuses == Self.installed)
        #expect(!setup.isInstalling)
    }

    @Test("replacing tracks isReplacing separately from isInstalling")
    func replaceTracksReplacingState() async {
        let setup = AgentHookSetup()
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        let (finish, release) = AsyncStream<Void>.makeStream()
        let replacing = Task {
            await setup.install(Self.hostA, replacing: true) { _ in
                for await _ in finish {
                    break
                }
                return .success(Self.installed)
            }
        }
        await settle { setup.isReplacing }
        #expect(setup.isBusy)
        #expect(setup.isReplacing)
        #expect(!setup.isInstalling)

        release.yield()
        await replacing.value
        #expect(setup.statuses == Self.installed)
        #expect(!setup.isBusy)
        #expect(!setup.isReplacing)
    }

    @Test("switching hosts preserves per-connection busy state and blocks overlapping mutations")
    func switchingHostsPreservesBusyStatePerConnection() async {
        let setup = AgentHookSetup()
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        let (finishA, releaseA) = AsyncStream<Void>.makeStream()
        let (finishB, releaseB) = AsyncStream<Void>.makeStream()
        let duplicateStarted = Mutex(false)

        let replacingA = Task {
            await setup.install(Self.hostA, replacing: true) { _ in
                for await _ in finishA {
                    break
                }
                return .success(Self.installed)
            }
        }
        await settle { setup.isReplacing }

        await setup.load(Self.hostB) { _ in .success(Self.notInstalled) }
        let installingB = Task {
            await setup.install(Self.hostB) { _ in
                for await _ in finishB {
                    break
                }
                return .success(Self.installed)
            }
        }
        await settle { setup.isInstalling }

        // Return to host A while both operations are still suspended.
        await setup.load(Self.hostA) { _ in .success(Self.notInstalled) }
        #expect(setup.isBusy)
        #expect(setup.isReplacing)
        #expect(!setup.isInstalling)

        // A second mutation on host A is ignored while the first is in flight.
        await setup.install(Self.hostA, replacing: true) { _ in
            duplicateStarted.withLock { $0 = true }
            return .success(Self.installed)
        }
        #expect(!duplicateStarted.withLock { $0 })

        releaseB.yield()
        await installingB.value
        #expect(setup.isBusy)
        #expect(setup.isReplacing)

        releaseA.yield()
        await replacingA.value
        #expect(!setup.isBusy)
        #expect(setup.statuses == Self.installed)
    }
}
