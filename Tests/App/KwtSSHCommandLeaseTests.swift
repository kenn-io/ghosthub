import Foundation
import GhosthubTransport
import Testing
@testable import GhosthubApp

@Suite("kwt SSH command leases")
struct KwtSSHCommandLeaseTests {
    @Test("an abandoned attachment releases its lease")
    func abandonedAttachmentReleasesLease() async {
        let releases = LockedValue(0)
        var connection: KwtSSHConnection? =
            KwtSSHConnection(
                arguments: ["-F", "/dev/null"],
                routeIdentity: "sha256:route",
                generation: 4,
                release: { releases.withLock { $0 += 1 } }
            )

        connection = nil
        _ = connection

        await waitUntil { releases.load() == 1 }
    }

    @Test("remote command groups use one lease and release it")
    func releasesSuccessfulCommandGroup() async throws {
        let releases = LockedValue(0)
        let arguments = ["-F", "/dev/null", "-S", "/tmp/kwt.sock"]
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: arguments,
                routeIdentity: "sha256:route",
                generation: 4,
                release: { releases.withLock { $0 += 1 } }
            )
        }

        let observed = try await lease.withArguments(
            on: .ssh(Self.host)
        ) { $0 }

        #expect(observed == arguments)
        #expect(releases.load() == 1)
    }

    @Test("remote demo inventory uses the isolated fixture transport")
    func demoInventoryUsesIsolationArguments() async throws {
        let scratch = "/tmp/ghosthub-demo"
        let environment = [
            "GHOSTHUB_DEMO_SCRATCH": scratch,
            "GHOSTHUB_DEMO_SSH_DIR": "\(scratch)/ssh",
        ]
        let expectedArguments = demoSSHIsolationArguments(
            environment: environment
        )
        let lease = KwtSSHCommandLease(environment: environment)
        let client = KwtInventoryClient(
            remoteRunner: { host, arguments, command in
                #expect(host == Self.host)
                #expect(arguments == expectedArguments)
                if command.contains("workspace list --json") {
                    return AccountCommandOutput(
                        status: 0,
                        stdout: "GHOSTHUB_KWT_JSON\n"
                            +
                            #"[{"name":"demo","path":"/srv/demo","session_name":"demo-session","session_live":true,"tmux_socket_name":"kwt","tmux_attach_mode":"direct"}]"#,
                        stderr: ""
                    )
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: "GHOSTHUB_KWT_JSON\n[]",
                    stderr: ""
                )
            }
        )

        let inventory = try await lease.withArguments(
            on: .ssh(Self.host)
        ) { arguments in
            try await client.load(
                from: .ssh(Self.host),
                sshConnectionArguments: try #require(arguments)
            )
        }

        #expect(inventory.directoryWorkspaces.map(\.name) == ["demo"])
    }

    @Test("failed command groups still release their lease")
    func releasesFailedCommandGroup() async {
        let releases = LockedValue(0)
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-F", "/dev/null"],
                routeIdentity: "sha256:route",
                generation: 4,
                release: { releases.withLock { $0 += 1 } }
            )
        }

        await #expect(throws: TestFailure.self) {
            try await lease.withArguments(on: .ssh(Self.host)) { _ in
                throw TestFailure()
            }
        }
        #expect(releases.load() == 1)
    }

    @Test("release failures are not reported as successful inventory")
    func reportsReleaseFailure() async {
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-F", "/dev/null"],
                routeIdentity: "sha256:route",
                generation: 4,
                release: { throw KwtSSHLeaseError.cleanupFailed }
            )
        }

        await #expect(throws: KwtSSHLeaseError.cleanupFailed) {
            try await lease.withArguments(on: .ssh(Self.host)) { _ in
                "inventory"
            }
        }
    }

    @Test("SCP uses the leased control path and port")
    func translatesLeaseArgumentsForSCP() {
        #expect(KwtSSHCommandLease.scpArguments(from: [
            "-F", "/dev/null",
            "-S", "/tmp/kwt control.sock",
            "-p", "2200",
            "-o", "BatchMode=yes",
        ]) == [
            "-F", "/dev/null",
            "-o", "ControlPath=/tmp/kwt control.sock",
            "-P", "2200",
            "-o", "BatchMode=yes",
        ])
    }

    @Test("local command groups do not acquire SSH")
    func localBypassesLease() async throws {
        let acquisitions = LockedValue(0)
        let lease = KwtSSHCommandLease { _ in
            acquisitions.withLock { $0 += 1 }
            throw TestFailure()
        }

        let arguments = try await lease.withArguments(on: .local) { $0 }

        #expect(arguments == nil)
        #expect(acquisitions.load() == 0)
    }

    @Test("a lost daemon master invalidates the pooled lease")
    func runCommandInvalidatesUnusableConnection() async throws {
        let acquireCount = LockedValue(0)
        let route = KwtSSHRouteSnapshot.fixture()
        let pool = KwtSSHConnectionPool { route, _ in
            acquireCount.withLock { $0 += 1 }
            return KwtSSHTestLease(
                routeIdentity: route.routeIdentity,
                generation: UInt64(acquireCount.load())
            )
        }
        let lease = KwtSSHCommandLease { _ in
            try await pool.acquire(route: route, prompt: { _ in "" })
        }

        let holder = try await lease.acquire(on: Self.host)
        let healthy = try await lease.runCommand(on: Self.host) { _ in
            AccountCommandOutput(status: 1, stdout: "", stderr: "not found")
        }
        #expect(healthy.status == 1)
        #expect(await pool.isConnected(routeIdentity: route.routeIdentity))

        let lost = try await lease.runCommand(on: Self.host) { _ in
            AccountCommandOutput(
                status: 255,
                stdout: "",
                stderr: "Connection closed by UNKNOWN port 65535"
            )
        }
        #expect(lost.status == 255)
        await waitUntil {
            await pool.isConnected(
                routeIdentity: route.routeIdentity
            ) == false
        }

        let replacement = try await lease.acquire(on: Self.host)
        #expect(replacement.generation == 2)
        try await holder.release()
        try await replacement.release()
    }

    @Test("inventory reruns on a fresh lease when the borrowed master is dead")
    func inventoryRetriesDeadMasterOnFreshLease() async throws {
        let leases = DeadMasterLeases(deadGenerations: [1])
        let service = KwtInventoryService(
            client: Self.inventoryClient(leases),
            lease: leases.lease
        )

        let inventory = try await service.load(from: .ssh(Self.host))

        #expect(inventory.directoryWorkspaces.map(\.name) == ["demo"])
        #expect(leases.acquisitions.load() == 2)
        #expect(leases.releases.load() == 2)
    }

    @Test("inventory reports a dead master on the fresh lease too")
    func inventoryRetriesDeadMasterOnlyOnce() async {
        let leases = DeadMasterLeases(deadGenerations: [1, 2, 3])
        let service = KwtInventoryService(
            client: Self.inventoryClient(leases),
            lease: leases.lease
        )

        await #expect(throws: KwtInventoryError.commandFailed(
            host: Self.host.displayName,
            status: 255
        )) {
            try await service.load(from: .ssh(Self.host))
        }
        #expect(leases.acquisitions.load() == 2)
        #expect(leases.releases.load() == 2)
    }

    @Test(
        "an ended helper does not stop the rerun, but a failed cleanup does",
        arguments: [
            (KwtSSHLeaseError.commandFailed(status: 255), true),
            (KwtSSHLeaseError.releaseTimedOut, false),
        ]
    )
    func releaseFailureBeforeRerun(
        releaseError: KwtSSHLeaseError,
        reruns: Bool
    ) async throws {
        let leases = DeadMasterLeases(
            deadGenerations: [1],
            releaseError: releaseError
        )

        let refresh = {
            try await leases.lease.withReconnectingConnection(
                on: .ssh(Self.host)
            ) { connection in
                if let connection, leases.isDead(connection.arguments) {
                    await connection.invalidate()
                }
                return connection?.generation
            }
        }

        if reruns {
            #expect(try await refresh() == 2)
        } else {
            await #expect(throws: KwtSSHLeaseError.releaseTimedOut) {
                try await refresh()
            }
        }
        #expect(leases.acquisitions.load() == (reruns ? 2 : 1))
    }

    @Test("command groups that may change the host never rerun")
    func commandGroupsDoNotRetryDeadMaster() async throws {
        let leases = DeadMasterLeases(deadGenerations: [1])
        let runs = LockedValue(0)

        try await leases.lease.withConnection(on: .ssh(Self.host)) {
            connection in
            runs.withLock { $0 += 1 }
            await connection?.invalidate()
        }

        #expect(runs.load() == 1)
        #expect(leases.acquisitions.load() == 1)
    }

    /// Hands out leases numbered from 1, where each listed generation's
    /// master is dead: commands on it fail at kwt's fail-closed proxy.
    private final class DeadMasterLeases: Sendable {
        let acquisitions = LockedValue(0)
        let releases = LockedValue(0)
        let deadGenerations: Set<Int>
        /// Thrown by releasing a dead generation, as an ended helper does.
        let releaseError: KwtSSHLeaseError?

        init(
            deadGenerations: Set<Int>,
            releaseError: KwtSSHLeaseError? = nil
        ) {
            self.deadGenerations = deadGenerations
            self.releaseError = releaseError
        }

        var lease: KwtSSHCommandLease {
            KwtSSHCommandLease { _ in
                let generation = self.nextGeneration()
                return KwtSSHConnection(
                    arguments: ["-S", "/tmp/master-\(generation)"],
                    routeIdentity: "sha256:route",
                    generation: UInt64(generation),
                    release: {
                        self.releases.withLock { $0 += 1 }
                        if let error = self.releaseError,
                           self.deadGenerations.contains(generation) {
                            throw error
                        }
                    }
                )
            }
        }

        private let lock = NSLock()

        private func nextGeneration() -> Int {
            lock.withLock {
                acquisitions.withLock { $0 += 1 }
                return acquisitions.load()
            }
        }

        func isDead(_ arguments: [String]) -> Bool {
            deadGenerations.contains {
                arguments.contains("/tmp/master-\($0)")
            }
        }
    }

    private static func inventoryClient(
        _ leases: DeadMasterLeases
    ) -> KwtInventoryClient {
        KwtInventoryClient(remoteRunner: { _, arguments, command in
            if leases.isDead(arguments) {
                return AccountCommandOutput(
                    status: 255,
                    stdout: "",
                    stderr: "Connection closed by UNKNOWN port 65535\r\n"
                )
            }
            if command.contains("workspace list --json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: "GHOSTHUB_KWT_JSON\n"
                        +
                        #"[{"name":"demo","path":"/srv/demo","session_name":"demo-session","session_live":true,"tmux_socket_name":"kwt","tmux_attach_mode":"direct"}]"#,
                    stderr: ""
                )
            }
            return AccountCommandOutput(
                status: 0,
                stdout: "GHOSTHUB_KWT_JSON\n[]",
                stderr: ""
            )
        })
    }

    private struct TestFailure: Error {}

    private static let host = SSHHostInfo(
        user: "tester",
        hostname: "builder.example.test",
        port: 22
    )
}
