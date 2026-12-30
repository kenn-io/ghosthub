import CryptoKit
import Foundation
import GhosthubSettings
import GhosthubTestSupport
import GhosthubTmux
import GhosthubTransport
import GhosthubUI
import GhosthubWorkspace
import Testing
@testable import GhosthubApp

@Suite("Pinned kwt contract", .serialized)
struct PinnedKwtContractTests {
    @Test("directory browsing does not register children until explicitly requested")
    func directoryBrowsingRegistration() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo
            .environment["GHOSTHUB_KWT_CONTRACT_BINARY"])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let home = try fixture.createSubdirectory("kwt-home")
        let root = try fixture.createSubdirectory("hub's folder")
        let checkout = root.appendingPathComponent("widget")
        try FileManager.default.createDirectory(at: checkout, withIntermediateDirectories: true)
        try initializeRepository(checkout)
        let environment = ["KWT_HOME": home.path]
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }
        let client = KwtDirectoryClient(
            runner: { command in
                AccountCommandRunner.runProcess(
                    executable: "/bin/zsh", arguments: ["-l", "-c", command], timeout: 30,
                    environmentOverrides: environment
                )
            },
            binaryPath: binary
        )
        let inventory = KwtInventoryClient(
            localRunner: { shell, command in
                AccountCommandRunner.runLoginShell(
                    shell: shell, command: command, timeout: 45,
                    environmentOverrides: environment
                )
            }, localBinaryPath: binary
        )
        try await client.register(root.path, on: .local)
        let listing = try await client.browse(root.path, on: .local)
        #expect(listing.entries.count == 1)
        let candidate = try #require(listing.entries.first?.projectPath)
        #expect(URL(fileURLWithPath: candidate).resolvingSymlinksInPath().path
            == checkout.resolvingSymlinksInPath().path)
        let before = try await inventory.load(from: .local)
        #expect(before.projects.isEmpty)
        #expect(before.directoryWorkspaces.count == 1)
        let registry = KwtProjectRegistryClient(
            localRunner: { command in
                AccountCommandRunner.runLoginShell(
                    shell: "/bin/zsh", command: command, timeout: 45,
                    environmentOverrides: environment
                )
            }, localBinaryPath: binary
        )
        _ = try await registry.register(projectPath: candidate, on: .local)
        let after = try await inventory.load(from: .local)
        #expect(after.projects.count == 1)
        #expect(after.projects.first?.worktrees.count == 1)
        #expect(after.directoryWorkspaces.count == 1)
        try await client.register(checkout.path, on: .local)
        let registered = try #require(after.directoryWorkspaces.first)
        let removal = DirectoryWorkspaceSummary(
            id: UUID(), hostID: UUID(), name: registered.name, path: registered.path,
            tmuxSessionName: registered.sessionName, sessionLive: registered.sessionLive
        )
        let route = try await client.prepareRemoval(removal, on: .local)
        await #expect(throws: HostProbeError.self) {
            var stale = removal
            stale.path = candidate
            try await client.unregister(stale, on: .local, expectedRouteIdentity: route)
        }
        try await client.unregister(removal, on: .local, expectedRouteIdentity: route)
        let removed = try await inventory.load(from: .local)
        #expect(removed.projects.count == 1)
        #expect(removed.directoryWorkspaces.count == 1)
        #expect(removed.directoryWorkspaces.first?.name == "widget")
        #expect(FileManager.default
            .fileExists(atPath: checkout.appendingPathComponent(".git").path))
        try await client.register(root.path, on: .local)
        let restored = try await inventory.load(from: .local)
        #expect(restored.directoryWorkspaces.count == 2)
    }

    @Test("directory workspace opens through the pinned helper", arguments: [false, true])
    func directoryWorkspaceAttachment(existingSession: Bool) async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_KWT_CONTRACT_BINARY"
        ])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let workspace = try fixture.createSubdirectory("directory workspace")
        let environment = ["KWT_HOME": kwtHome.path, "TERM": "xterm-256color"]
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }
        let tmuxPath = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_TEST_TMUX_BINARY"
        ])
        let server = try TestTmuxServer(
            tmuxPath: tmuxPath, socket: .productContract(name: "kwt")
        )
        defer { server.stop() }
        // Start the fixture server without loading the account's tmux config.
        try server.createSession("fixture", command: "/bin/sleep 60")
        let shell = try fixture.createExecutable(name: "shell", content: """
        #!/bin/sh
        exec /bin/sleep 60
        """)
        let shellSetup = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: server.connectionArguments + [
                "set-option", "-g", "default-shell", shell.path,
            ], timeout: 2
        )
        try #require(shellSetup.status == 0, Comment(rawValue: shellSetup.stderr))
        let registration = AccountCommandRunner.runProcess(
            executable: binary,
            arguments: ["workspace", "add", workspace.path, "--name", "desk"],
            timeout: 10, environmentOverrides: environment
        )
        try #require(registration.status == 0, Comment(rawValue: registration.stderr))
        let listing = AccountCommandRunner.runProcess(
            executable: binary, arguments: ["workspace", "list", "--json"],
            timeout: 10, environmentOverrides: environment
        )
        let record = try #require(JSONDecoder().decode(
            [KwtDirectoryWorkspaceRecord].self, from: Data(listing.stdout.utf8)
        ).first)
        if existingSession {
            let creation = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["open", workspace.path, "--start-session", "--json"],
                timeout: 15, environmentOverrides: environment
            )
            try #require(creation.status == 0, Comment(rawValue: creation.stderr))
        }
        // Exercise the generated open arguments with the exact helper, using
        // its headless mode so this contract check does not need a terminal UI.
        let headlessKwt = try fixture.createExecutable(name: "kwt-open", content: """
        #!/bin/sh
        exec \(shellQuotedCommandArgument(binary)) "$@" --start-session --json
        """)
        let command = TmuxAttachmentInfo(
            sessionName: record.sessionName, host: .local,
            socketName: record.tmuxSocketName, workspacePath: record.path,
            kwtExpectedSessionName: record.sessionName
        ).attachCommand(tmuxPath: tmuxPath, kwtPath: headlessKwt.path)
        let result = AccountCommandRunner.runProcess(
            executable: "/bin/sh", arguments: ["-c", command + " < /dev/null"],
            timeout: 15, environmentOverrides: environment
        )
        try #require(result.status == 0, Comment(rawValue: result.stdout + result.stderr))
        let endpoint = try JSONDecoder().decode(
            [String: String].self, from: Data(result.stdout.utf8)
        )
        #expect(endpoint["session_name"] == record.sessionName)
        #expect(endpoint["tmux_socket_name"] == record.tmuxSocketName)
        let liveSession = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: server.connectionArguments + [
                "has-session", "-t", "=\(record.sessionName)",
            ], timeout: 2
        )
        #expect(liveSession.status == 0, Comment(rawValue: liveSession.stderr))
        let client = KwtDirectoryClient(
            runner: { command in
                AccountCommandRunner.runProcess(
                    executable: "/bin/zsh", arguments: ["-l", "-c", command], timeout: 30,
                    environmentOverrides: environment
                )
            }, binaryPath: binary
        )
        let removal = DirectoryWorkspaceSummary(
            id: UUID(), hostID: UUID(), name: record.name, path: record.path,
            tmuxSessionName: record.sessionName, sessionLive: record.sessionLive
        )
        let route = try await client.prepareRemoval(removal, on: .local)
        try await client.unregister(removal, on: .local, expectedRouteIdentity: route)
        let remaining = AccountCommandRunner.runProcess(
            executable: binary, arguments: ["workspace", "list", "--json"],
            timeout: 10, environmentOverrides: environment
        )
        #expect(try JSONDecoder().decode(
            [KwtDirectoryWorkspaceRecord].self, from: Data(remaining.stdout.utf8)
        ).isEmpty)
        #expect(FileManager.default.fileExists(atPath: workspace.path))
        let preservedSession = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: server.connectionArguments + [
                "has-session", "-t", "=\(record.sessionName)",
            ], timeout: 2
        )
        #expect(preservedSession.status == 0)
    }

    /// The sidebar marks an ignored `.kwt.toml` from kwt's listings. The
    /// project listing comes from kwt's daemon, so both listings must read the
    /// trust that `kwt config trust` records.
    @Test("listings report .kwt.toml trust that kwt config trust records")
    func configTrustListings() throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_KWT_CONTRACT_BINARY"
        ])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("widget")
        try initializeRepository(repository)
        let workspace = try fixture.createSubdirectory("notes")
        for directory in [repository, workspace] {
            try Data("setup_commands = [\"true\"]\n".utf8).write(
                to: directory.appendingPathComponent(".kwt.toml")
            )
        }
        let environment = ["KWT_HOME": kwtHome.path]
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }
        func run(_ arguments: [String]) throws -> String {
            let result = AccountCommandRunner.runProcess(
                executable: binary, arguments: arguments, timeout: 20,
                environmentOverrides: environment
            )
            try #require(result.status == 0, Comment(rawValue: result.stderr))
            return result.stdout
        }
        func trust() throws -> (project: KwtConfigTrust?, workspace: KwtConfigTrust?) {
            let projects = try JSONDecoder().decode(
                [KwtProjectRecord].self, from: Data(run(["projects", "--json"]).utf8)
            )
            let workspaces = try JSONDecoder().decode(
                [KwtDirectoryWorkspaceRecord].self,
                from: Data(run(["workspace", "list", "--json"]).utf8)
            )
            return (
                try #require(projects.first { $0.name == "widget" }).configTrust,
                try #require(workspaces.first { $0.name == "notes" }).configTrust
            )
        }
        _ = try run(["projects", "add", repository.path, "--json"])
        _ = try run(["workspace", "add", workspace.path, "--name", "notes"])

        let before = try trust()
        #expect(before.project == .untrusted)
        #expect(before.workspace == .untrusted)

        for directory in [repository, workspace] {
            _ = try run(["config", "trust", "--yes", directory.path])
        }
        let after = try trust()
        #expect(after.project == .trusted)
        #expect(after.workspace == .trusted)
    }

    /// Ghosthub hides the terminal until kwt's tmux client attaches, so a
    /// trust prompt on the PTY would hang the open. Run the generated command
    /// with a terminal on stdin, as the app does, and require the session.
    @Test("directory workspace with an untrusted .kwt.toml opens without a trust prompt")
    func directoryWorkspaceUntrustedConfig() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_KWT_CONTRACT_BINARY"
        ])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let workspace = try fixture.createSubdirectory("untrusted workspace")
        try Data("setup_commands = [\"true\"]\n".utf8).write(
            to: workspace.appendingPathComponent(".kwt.toml")
        )
        let environment = ["KWT_HOME": kwtHome.path, "TERM": "xterm-256color"]
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }
        let tmuxPath = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_TEST_TMUX_BINARY"
        ])
        let server = try TestTmuxServer(
            tmuxPath: tmuxPath, socket: .productContract(name: "kwt")
        )
        defer { server.stop() }
        // Start the fixture server without loading the account's tmux config.
        try server.createSession("fixture", command: "/bin/sleep 60")
        let shell = try fixture.createExecutable(name: "shell", content: """
        #!/bin/sh
        exec /bin/sleep 60
        """)
        let shellSetup = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: server.connectionArguments + [
                "set-option", "-g", "default-shell", shell.path,
            ], timeout: 2
        )
        try #require(shellSetup.status == 0, Comment(rawValue: shellSetup.stderr))
        let registration = AccountCommandRunner.runProcess(
            executable: binary,
            arguments: ["workspace", "add", workspace.path, "--name", "desk"],
            timeout: 10, environmentOverrides: environment
        )
        try #require(registration.status == 0, Comment(rawValue: registration.stderr))
        let listing = AccountCommandRunner.runProcess(
            executable: binary, arguments: ["workspace", "list", "--json"],
            timeout: 10, environmentOverrides: environment
        )
        let record = try #require(JSONDecoder().decode(
            [KwtDirectoryWorkspaceRecord].self, from: Data(listing.stdout.utf8)
        ).first)
        let command = TmuxAttachmentInfo(
            sessionName: record.sessionName, host: .local,
            socketName: record.tmuxSocketName, workspacePath: record.path,
            kwtExpectedSessionName: record.sessionName
        ).attachCommand(tmuxPath: tmuxPath, kwtPath: binary)

        // script(1) gives the command a terminal; the open pipe keeps that
        // terminal's input pending, so a prompt would wait indefinitely.
        let open = Process()
        open.executableURL = URL(fileURLWithPath: "/usr/bin/script")
        open.arguments = ["-q", "/dev/null", "/bin/sh", "-c", command]
        open.environment = ProcessInfo.processInfo.environment
            .merging(environment) { _, override in override }
        let input = Pipe()
        open.standardInput = input
        open.standardOutput = FileHandle.nullDevice
        open.standardError = FileHandle.nullDevice
        try open.run()
        defer {
            if open.isRunning {
                open.terminate()
            }
            try? input.fileHandleForWriting.close()
        }

        var established = false
        for _ in 0 ..< 60 where !established {
            let probe = AccountCommandRunner.runProcess(
                executable: tmuxPath,
                arguments: server.connectionArguments + [
                    "has-session", "-t", "=\(record.sessionName)",
                ], timeout: 2
            )
            established = probe.status == 0
            if !established {
                try await Task.sleep(for: .milliseconds(250))
            }
        }
        #expect(established, "kwt did not create the session within 15 seconds")
    }

    enum RemovalGuard: CaseIterable, Sendable {
        case repositoryMismatch
        case liveProtectedSession
        case incompleteLegacyProvenance
    }

    @Test("exact helper removes a worktree only for its own absent session")
    func guardedWorktreeRemoval() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo
            .environment["GHOSTHUB_KWT_CONTRACT_BINARY"])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("removal-widget")
        // Removal must also accept an account that sets its own directory.
        let socketDirectory = try fixture.createSubdirectory("tmux")
        let environment = ["KWT_HOME": kwtHome.path, "TMUX_TMPDIR": socketDirectory.path]
        let runLoginShell: @Sendable (String, String) -> (
            status: Int32,
            stdout: String
        ) = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell, command: command, timeout: 45,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        let registry = KwtProjectRegistryClient(
            localRunner: { runLoginShell("/bin/zsh", $0) }, localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: runLoginShell, localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        let client = KwtWorktreeClient(
            localRunner: runLoginShell, localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        _ = try await registry.register(projectPath: repository.path, on: .local)
        try await client.create(
            request: WorktreeCreateRequest(
                projectID: UUID(), branchName: "feature", createsBranch: true
            ),
            projectPath: repository.path,
            on: .local
        )
        let project = try #require(
            try await inventoryClient.load(from: .local).projects.first
        )
        let worktree = try #require(project.worktrees.first { !$0.isMain })
        let generation = try #require(worktree.generation)

        func remove(session: String) async throws {
            try await client.remove(
                worktreePath: worktree.path,
                generation: generation,
                absentSession: WorkspaceTmuxSessionSelection(
                    hostID: UUID(), name: session, socketName: worktree.tmuxSocketName
                ),
                projectPath: repository.path,
                on: .local
            )
        }

        await #expect {
            try await remove(session: "another-session")
        } throws: { error in
            guard case let KwtWorktreeError.removalFailed(_, _, message) = error
            else { return false }
            return message == "worktree tmux session identity changed"
        }
        #expect(FileManager.default.fileExists(atPath: worktree.path))

        try await remove(session: worktree.sessionName)
        #expect(!FileManager.default.fileExists(atPath: worktree.path))
    }

    private func initializeRepository(_ repository: URL) throws {
        for arguments in [
            ["-C", repository.path, "init", "--quiet"],
            [
                "-C", repository.path, "config", "user.email",
                "contract@example.com",
            ],
            [
                "-C", repository.path, "config", "user.name",
                "Contract Test",
            ],
            [
                "-C", repository.path, "commit", "--allow-empty", "--quiet",
                "-m", "initial",
            ],
        ] {
            let result = AccountCommandRunner.runProcess(
                executable: "/usr/bin/git",
                arguments: arguments,
                timeout: 10
            )
            try #require(
                result.status == 0,
                Comment(rawValue: result.stderr)
            )
        }
    }

    @Test(
        "exact helper resolves the SSH route snapshot consumed by Ghosthub",
        arguments: [true, false], [nil, true, false] as [Bool?]
    )
    func sshRouteSnapshot(compression: Bool, forwardAgent: Bool?) throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let home = try fixture.createSubdirectory("account-home")
        let sshDirectory = try fixture.createSubdirectory("account-home/.ssh")
        let identity = fixture.childURL("identity key")
        FileManager.default.createFile(
            atPath: identity.path,
            contents: Data()
        )
        let config = sshDirectory.appendingPathComponent("config")
        try """
        Host relay-v6
            HostName 2001:db8::42
            User jump
            Port 2201
            StrictHostKeyChecking yes

        Host tailscale-build
            Compression \(compression ? "no" : "yes")
            ForwardAgent \(forwardAgent == true ? "no" : "yes")
            HostName 100.64.0.8
            User operator
            Port 2222
            ProxyJump relay-v6
            HostKeyAlias build-key.example.test
            StrictHostKeyChecking accept-new
            IdentityFile "\(identity.path)"
        """.write(to: config, atomically: true, encoding: .utf8)
        let binaryDirectory = try fixture.createSubdirectory("bin")
        let sshWrapper = binaryDirectory.appendingPathComponent("ssh")
        try """
        #!/bin/sh
        exec /usr/bin/ssh -F \(shellQuotedCommandArgument(config.path)) "$@"
        """.write(to: sshWrapper, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700],
            ofItemAtPath: sshWrapper.path
        )
        let environment = [
            "HOME": home.path,
            "KWT_HOME": kwtHome.path,
            "PATH": binaryDirectory.path + ":"
                + (ProcessInfo.processInfo.environment["PATH"] ?? ""),
        ]
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }
        let client = KwtSSHRouteClient(
            runner: { executable, arguments, timeout in
                let output = AccountCommandRunner.runProcess(
                    executable: executable,
                    arguments: arguments,
                    timeout: timeout,
                    environmentOverrides: environment
                )
                #expect(
                    output.status == 0,
                    Comment(rawValue: output.stderr)
                )
                return output
            },
            binaryPath: binary
        )

        let snapshot = try client.resolve(SSHHostInfo(
            user: nil,
            hostname: "tailscale-build",
            port: nil,
            compression: compression, forwardAgent: forwardAgent
        ))

        #expect(snapshot.logicalTarget.hostname == "tailscale-build")
        #expect(snapshot.compression == compression)
        #expect(snapshot.forwardAgent == forwardAgent)
        #expect(snapshot.targets.last?.projection.arguments
            .contains("ForwardAgent=\(forwardAgent == false ? "no" : "yes")") == true)
        #expect(snapshot.targets.last?.projection.arguments.contains(
            "Compression=\(compression ? "yes" : "no")"
        ) == true)
        #expect(snapshot.targets.map(\.logicalTarget.hostname) == [
            "relay-v6", "tailscale-build",
        ])
        let targets = try #require(
            snapshot.targets.count == 2 ? snapshot.targets : nil
        )
        #expect(targets[0].effectiveTarget == KwtSSHTarget(
            hostname: "2001:db8::42",
            user: "jump",
            port: 2201
        ))
        #expect(targets[1].effectiveTarget == KwtSSHTarget(
            hostname: "100.64.0.8",
            user: "operator",
            port: 2222
        ))
        #expect(targets[1].hostKeyAlias == "build-key.example.test")
        #expect(targets[1].strictHostKeyChecking == "accept-new")
        #expect(targets[1].projection.privateConfig.contains(
            "IdentityFile \"\(identity.path)\""
        ))
        #expect(!snapshot.routeIdentity.isEmpty)
        #expect(snapshot.projectionPolicy ==
            KwtSSHRouteClient.supportedProjectionPolicy)
    }

    @Test("exact helper rejects a stale SSH lease through its operation stream")
    func staleSSHLease() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let home = try fixture.createSubdirectory("account-home")
        let sshDirectory = try fixture.createSubdirectory("account-home/.ssh")
        let config = sshDirectory.appendingPathComponent("config")
        try """
        Host changing-build
            HostName 100.64.0.8
            User operator
            StrictHostKeyChecking yes
        """.write(to: config, atomically: true, encoding: .utf8)
        let binaryDirectory = try fixture.createSubdirectory("bin")
        let sshWrapper = binaryDirectory.appendingPathComponent("ssh")
        try """
        #!/bin/sh
        exec /usr/bin/ssh -F \(shellQuotedCommandArgument(config.path)) "$@"
        """.write(to: sshWrapper, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700],
            ofItemAtPath: sshWrapper.path
        )
        let environment = ProcessInfo.processInfo.environment.merging([
            "HOME": home.path,
            "KWT_HOME": kwtHome.path,
            "PATH": binaryDirectory.path + ":"
                + (ProcessInfo.processInfo.environment["PATH"] ?? ""),
        ]) { _, fixture in fixture }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }
        let routeClient = KwtSSHRouteClient(
            runner: { executable, arguments, timeout in
                AccountCommandRunner.runProcess(
                    executable: executable,
                    arguments: arguments,
                    timeout: timeout,
                    environmentOverrides: environment
                )
            },
            binaryPath: binary
        )
        let host = SSHHostInfo(
            user: nil,
            hostname: "changing-build",
            port: nil
        )
        let snapshot = try routeClient.resolve(host)
        try """
        Host changing-build
            HostName 100.64.0.9
            User operator
            StrictHostKeyChecking yes
        """.write(to: config, atomically: true, encoding: .utf8)

        await #expect {
            _ = try await KwtSSHLeaseClient(
                binaryPath: binary,
                environment: environment
            ).acquire(
                route: snapshot,
                prompt: { _ in
                    Issue.record("A stale route must fail before prompting")
                    return ""
                }
            )
        } throws: { error in
            error as? KwtSSHLeaseError == .routeChanged
        }
    }

    @Test(
        "exact helper round-trips project lifecycle through daemon inventory",
        arguments: [false, true]
    )
    func projectLifecycle(recover: Bool) async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        #expect(FileManager.default.isExecutableFile(atPath: binary))

        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("widget")
        let movedRepository = fixture.childURL("widget-moved")
        let environment = ["KWT_HOME": kwtHome.path]
        let timeout: TimeInterval = 45
        let runKwtCommand: KwtProjectRegistryClient.LocalRunner = { command in
            AccountCommandRunner.runLoginShell(
                shell: "/bin/zsh",
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        let runKwtInventory: KwtInventoryClient.LocalRunner = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell,
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        let remote = AccountCommandRunner.runProcess(
            executable: "/usr/bin/git",
            arguments: [
                "-C",
                repository.path,
                "remote",
                "add",
                "origin",
                "https://github.com/acme/widget.git",
            ],
            timeout: 10
        )
        try #require(remote.status == 0, Comment(rawValue: remote.stderr))

        let registry = KwtProjectRegistryClient(
            localRunner: runKwtCommand,
            localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: runKwtInventory,
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        let registered = try await registry.register(
            projectPath: repository.path,
            on: .local
        )

        let initialInventory = try await inventoryClient.load(from: .local)
        let project = try #require(initialInventory.projects.first)
        let primaryRecord = project.worktrees.first { $0.isMain }
        let primary = try #require(primaryRecord)
        #expect(!project.project.registrationFingerprint.isEmpty)
        #expect(project.project.path == registered.path)
        #expect(primary.path == registered.path)
        #expect(!primary.repository.isEmpty)
        #expect(!primary.sessionName.isEmpty)
        #expect(primary.sessionName.hasPrefix("kwt-wt-widget-"))

        try FileManager.default.moveItem(
            at: repository,
            to: movedRepository
        )
        if recover {
            let recoveredPath = URL(fileURLWithPath: registered.path)
                .deletingLastPathComponent()
                .appendingPathComponent(movedRepository.lastPathComponent).path
            let missing = try await inventoryClient.load(from: .local)
            let unavailable = try #require(missing.projects.first)
            #expect(unavailable.project.pathIssue != nil)
            #expect(unavailable.warning == nil)
            #expect(!unavailable.isComplete)
            let summary = ProjectSummary(
                id: UUID(), hostID: UUID(), scopedKey: project.project.repository,
                name: project.project.name, rootPath: project.project.path,
                registrationFingerprint: project.project.registrationFingerprint,
                pathIssue: unavailable.project.pathIssue
            )
            let recovered = try await registry.recover(
                project: summary, to: movedRepository.path,
                expectedRouteIdentity: nil, on: .local
            )
            #expect(recovered.path == recoveredPath)
            #expect(recovered.repository == project.project.repository)
            #expect(recovered.registrationFingerprint != project.project.registrationFingerprint)
            let refreshed = try await inventoryClient.load(from: .local)
            let available = try #require(refreshed.projects.first)
            #expect(available.isComplete)
            #expect(available.project.path == recoveredPath)
            #expect(available.worktrees.contains { $0.isMain && $0.path == recoveredPath })
            return
        }
        let removed = try await registry.unregister(
            projectPath: project.project.path,
            expectedRepository: project.project.repository,
            expectedRegistration:
            project.project.registrationFingerprint,
            expectedRouteIdentity: nil,
            on: .local
        )
        #expect(removed.path == project.project.path)
        #expect(FileManager.default.fileExists(atPath: movedRepository.path))

        let finalInventory = try await inventoryClient.load(from: .local)
        #expect(finalInventory.projects.isEmpty)
    }

    @Test("bare registered projects retain their linked worktree inventory")
    func bareProjectInventory() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(ProcessInfo.processInfo.environment[
            "GHOSTHUB_KWT_CONTRACT_BINARY"
        ])
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("widget")
        let linked = fixture.childURL("topic")
        let environment = ["KWT_HOME": kwtHome.path]
        let runLoginShell: KwtInventoryClient.LocalRunner = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell, command: command, timeout: 45,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary, arguments: ["daemon", "stop"], timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        let registry = KwtProjectRegistryClient(
            localRunner: { runLoginShell("/bin/zsh", $0) },
            localBinaryPath: binary
        )
        let registered = try await registry.register(
            projectPath: repository.path, on: .local
        )
        for arguments in [
            ["worktree", "add", "--quiet", "-b", "topic", linked.path],
            ["config", "core.bare", "true"],
        ] {
            let result = AccountCommandRunner.runProcess(
                executable: "/usr/bin/git",
                arguments: ["-C", repository.path] + arguments, timeout: 10
            )
            try #require(result.status == 0, Comment(rawValue: result.stderr))
        }

        let inventoryClient = KwtInventoryClient(
            localRunner: runLoginShell, localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        let inventory = try await inventoryClient.load(from: .local)
        let project = try #require(inventory.projects.first)
        #expect(project.warning == nil)
        #expect(project.isComplete)
        #expect(project.project.repository == registered.repository)
        try #require(project.worktrees.count == 1)
        let worktree = try #require(project.worktrees.first)
        let resolvedPath = URL(fileURLWithPath: worktree.path).resolvingSymlinksInPath().path
        #expect(resolvedPath == linked.resolvingSymlinksInPath().path)
        #expect(worktree.branch == "topic")
        #expect(!worktree.isMain)
        #expect(worktree.repository == registered.repository)
        #expect(!worktree.sessionName.isEmpty)
        #expect(worktree.generation != nil)

        let standalone = runLoginShell(
            "/bin/zsh",
            "cd \(shellQuotedCommandArgument(repository.path)) && "
                + "\(shellQuotedCommandArgument(binary)) list --json"
        )
        try #require(standalone.status == 0, Comment(rawValue: standalone.stdout))
        let records = try JSONDecoder().decode(
            [KwtWorktreeRecord].self, from: Data(standalone.stdout.utf8)
        )
        #expect(records == project.worktrees)
    }

    @Test("exact helper inspects one generation-fenced worktree")
    func worktreeChanges() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("changes-widget")
        let environment = ["KWT_HOME": kwtHome.path]
        let timeout: TimeInterval = 45
        let runLoginShell: @Sendable (String, String) -> (
            status: Int32,
            stdout: String
        ) = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell,
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        let registry = KwtProjectRegistryClient(
            localRunner: { command in
                runLoginShell("/bin/zsh", command)
            },
            localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: runLoginShell,
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        let changesClient = KwtWorktreeClient(
            localRunner: runLoginShell,
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )

        _ = try await registry.register(
            projectPath: repository.path,
            on: .local
        )
        let inventory = try await inventoryClient.load(from: .local)
        let project = try #require(inventory.projects.first)
        let worktree = try #require(project.worktrees.first { $0.isMain })
        let generation = try #require(worktree.generation)
        try Data("untracked".utf8).write(
            to: repository.appendingPathComponent("notes.txt")
        )

        let changes = try await changesClient.changes(
            worktreePath: worktree.path,
            expectedRepository: project.project.repository,
            expectedGeneration: generation,
            on: .local
        )

        #expect(changes.repository == project.project.repository)
        #expect(changes.path == worktree.path)
        #expect(changes.generation == generation)
        #expect(changes.state == .modified)
        #expect(changes.summary == WorktreeChangeSummary(untracked: 1))
        #expect(changes.files == [
            WorktreeFileChange(
                path: "notes.txt",
                originalPath: nil,
                index: nil,
                worktree: .untracked
            ),
        ])

        let staleGeneration = generation.first == "f"
            ? String(repeating: "0", count: 32)
            : String(repeating: "f", count: 32)
        await #expect {
            try await changesClient.changes(
                worktreePath: worktree.path,
                expectedRepository: project.project.repository,
                expectedGeneration: staleGeneration,
                on: .local
            )
        } throws: { error in
            guard let inspectionError = error as? KwtWorktreeError,
                  case let .changeInspectionFailed(
                      _, status, code, _, retryable, _
                  ) = inspectionError else { return false }
            return status == 1
                && code == "registration_changed"
                && retryable
                && !inspectionError.isRetryable
        }
    }

    @Test(
        "project removal preserves checkout, linked worktree, and live session"
    )
    func projectRemovalPreservesResources() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        #expect(FileManager.default.isExecutableFile(atPath: binary))

        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory(
            "widget-\(UUID().uuidString.prefix(8).lowercased())"
        )
        let linkedWorktree = fixture.childURL("widget-linked")
        let repositorySentinel = repository.appendingPathComponent(
            "repository-sentinel.txt"
        )
        let linkedSentinel = linkedWorktree.appendingPathComponent(
            "linked-sentinel.txt"
        )
        let environment = ["KWT_HOME": kwtHome.path]
        let timeout: TimeInterval = 45
        let runKwtCommand: KwtProjectRegistryClient.LocalRunner = { command in
            AccountCommandRunner.runLoginShell(
                shell: "/bin/zsh",
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        let runKwtInventory: KwtInventoryClient.LocalRunner = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell,
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        try Data("repository sentinel".utf8).write(
            to: repositorySentinel
        )
        let addSentinel = AccountCommandRunner.runProcess(
            executable: "/usr/bin/git",
            arguments: [
                "-C", repository.path, "add", repositorySentinel.lastPathComponent,
            ],
            timeout: 10
        )
        try #require(
            addSentinel.status == 0,
            Comment(rawValue: addSentinel.stderr)
        )
        let commitSentinel = AccountCommandRunner.runProcess(
            executable: "/usr/bin/git",
            arguments: [
                "-C", repository.path, "commit", "--quiet", "-m", "sentinel",
            ],
            timeout: 10
        )
        try #require(
            commitSentinel.status == 0,
            Comment(rawValue: commitSentinel.stderr)
        )
        let addWorktree = AccountCommandRunner.runProcess(
            executable: "/usr/bin/git",
            arguments: [
                "-C", repository.path, "worktree", "add", "--quiet", "-b",
                "feature/preserved", linkedWorktree.path,
            ],
            timeout: 10
        )
        try #require(
            addWorktree.status == 0,
            Comment(rawValue: addWorktree.stderr)
        )
        try Data("linked sentinel".utf8).write(to: linkedSentinel)

        let registry = KwtProjectRegistryClient(
            localRunner: runKwtCommand,
            localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: runKwtInventory,
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        _ = try await registry.register(
            projectPath: repository.path,
            on: .local
        )
        let registeredInventory = try await inventoryClient.load(from: .local)
        let registeredProject = try #require(
            registeredInventory.projects.first
        )
        let primary = try #require(
            registeredProject.worktrees.first { $0.isMain }
        )
        #expect(primary.tmuxSocketName == "kwt")
        #expect(primary.tmuxAttachMode == .direct)
        let tmuxPath = try TmuxBinaryResolver().resolveTmuxPath().get()
        let tmuxServer = try TestTmuxServer(
            tmuxPath: tmuxPath,
            socket: .productContract(name: "kwt")
        )
        defer { tmuxServer.stop() }
        try tmuxServer.createSession(primary.sessionName)
        _ = try await registry.unregister(
            projectPath: registeredProject.project.path,
            expectedRepository: registeredProject.project.repository,
            expectedRegistration:
            registeredProject.project.registrationFingerprint,
            expectedRouteIdentity: nil,
            on: .local
        )

        #expect(FileManager.default.fileExists(atPath: repository.path))
        #expect(FileManager.default.fileExists(
            atPath: repository.appendingPathComponent(".git").path
        ))
        #expect(try Data(contentsOf: repositorySentinel)
            == Data("repository sentinel".utf8))
        #expect(FileManager.default.fileExists(atPath: linkedWorktree.path))
        #expect(FileManager.default.fileExists(
            atPath: linkedWorktree.appendingPathComponent(".git").path
        ))
        #expect(try Data(contentsOf: linkedSentinel)
            == Data("linked sentinel".utf8))
        let liveSession = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: [
                "-L", "kwt", "has-session",
                "-t", "=\(primary.sessionName):",
            ],
            timeout: 10
        )
        #expect(
            liveSession.status == 0,
            Comment(rawValue: liveSession.stderr)
        )

        let finalInventory = try await inventoryClient.load(from: .local)
        #expect(finalInventory.projects.isEmpty)
    }

    @Test(
        "guarded removal preserves rejected projects and resources",
        arguments: RemovalGuard.allCases
    )
    func guardedRemovalPreservesProject(
        guardCase: RemovalGuard
    ) async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        #expect(FileManager.default.isExecutableFile(atPath: binary))

        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory(
            "guarded-\(UUID().uuidString.prefix(8).lowercased())"
        )
        let sentinel = repository.appendingPathComponent("sentinel.txt")
        let environment = ["KWT_HOME": kwtHome.path]
        let timeout: TimeInterval = 45
        let runKwtCommand: KwtProjectRegistryClient.LocalRunner = { command in
            AccountCommandRunner.runLoginShell(
                shell: "/bin/zsh",
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        let runKwtInventory: KwtInventoryClient.LocalRunner = { shell, command in
            AccountCommandRunner.runLoginShell(
                shell: shell,
                command: command,
                timeout: timeout,
                environmentOverrides: environment
            )
        }
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        let addRemote = AccountCommandRunner.runProcess(
            executable: "/usr/bin/git",
            arguments: [
                "-C", repository.path, "remote", "add", "origin",
                "git@github.com:acme/\(repository.lastPathComponent).git",
            ],
            timeout: 10
        )
        try #require(
            addRemote.status == 0,
            Comment(rawValue: addRemote.stderr)
        )
        try Data("sentinel".utf8).write(to: sentinel)
        let registry = KwtProjectRegistryClient(
            localRunner: runKwtCommand,
            localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: runKwtInventory,
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        let registered = try await registry.register(
            projectPath: repository.path,
            on: .local
        )
        let initialInventory = try await inventoryClient.load(from: .local)
        let initialProject = try #require(initialInventory.projects.first)
        let primary = try #require(
            initialProject.worktrees.first { $0.isMain }
        )

        var expectedRepository = registered.repository
        var preservedProvenance: (url: URL, data: Data)?
        var protectedSession: (
            server: TestTmuxServer,
            tmux: String,
            session: String
        )?
        defer { protectedSession?.server.stop() }
        if guardCase == .repositoryMismatch {
            expectedRepository = "github.com/acme/replacement"
        } else {
            let generation = try #require(primary.generation)
            let session = "guarded-pr-\(UUID().uuidString.prefix(8))"
            let pullRequestID = "github:\(registered.repository)#1"
            var workspace: [String: Any] = [
                "id": "guarded-pr-1",
                "repository": registered.repository,
                "branch": primary.branch,
                "path": primary.path,
                "state": "active",
                "session_name": session,
            ]
            if guardCase == .liveProtectedSession {
                workspace["generation"] = generation
            }
            let provenance: [String: Any] = [
                "version": 1,
                "imports": [
                    pullRequestID: [
                        "pull_request_id": pullRequestID,
                        "provider": "github",
                        "repository": registered.repository,
                        "number": 1,
                        "url": "https://example.invalid/pull/1",
                        "head_sha": String(repeating: "a", count: 40),
                        "source_repository": registered.repository,
                        "source_branch": "feature/guarded-removal",
                        "project": [
                            "identity": registered.repository,
                            "name": registered.name,
                            "path": registered.path,
                        ],
                        "workspace": workspace,
                    ],
                ],
            ]
            let provenanceData = try JSONSerialization.data(
                withJSONObject: provenance,
                options: [.prettyPrinted, .sortedKeys]
            )
            let provenanceURL = kwtHome.appendingPathComponent(
                "pull-requests.json"
            )
            try provenanceData.write(to: provenanceURL)
            preservedProvenance = (provenanceURL, provenanceData)
            if guardCase == .liveProtectedSession {
                let socketDigest = SHA256.hash(
                    data: Data("\(session)\0\(primary.path)".utf8)
                )
                let socket = "kwt-pr-" + socketDigest.prefix(8).map {
                    String(format: "%02x", $0)
                }.joined()
                let tmux = try TmuxBinaryResolver().resolveTmuxPath().get()
                let server = try TestTmuxServer(
                    tmuxPath: tmux,
                    socket: .productContract(name: socket)
                )
                try server.createSession(session)
                protectedSession = (server, tmux, session)
            }
        }

        await #expect {
            try await registry.unregister(
                projectPath: registered.path,
                expectedRepository: expectedRepository,
                expectedRegistration:
                initialProject.project.registrationFingerprint,
                expectedRouteIdentity: nil,
                on: .local
            )
        } throws: { error in
            guard case let .commandFailed(
                _, status, code, _, retryable, _
            ) = error as? KwtProjectCommandError else { return false }
            switch guardCase {
            case .repositoryMismatch:
                return status == 1
                    && code == "registration_changed"
                    && retryable
            case .liveProtectedSession:
                return status == 1
                    && code == "protected_session_live"
                    && !retryable
            case .incompleteLegacyProvenance:
                return status == 1
                    && code == "protected_endpoint_inventory_incomplete"
                    && !retryable
            }
        }

        let retainedInventory = try await inventoryClient.load(from: .local)
        #expect(retainedInventory.projects.count == 1)
        #expect(
            retainedInventory.projects.first?.project.repository
                == registered.repository
        )
        #expect(
            retainedInventory.projects.first?.project.path == registered.path
        )
        #expect(try Data(contentsOf: sentinel) == Data("sentinel".utf8))
        if let preservedProvenance {
            #expect(
                try Data(contentsOf: preservedProvenance.url)
                    == preservedProvenance.data
            )
        }
        if let protectedSession {
            let liveSession = AccountCommandRunner.runProcess(
                executable: protectedSession.tmux,
                arguments: [
                    "-L", protectedSession.server.socketName,
                    "has-session", "-t", "=\(protectedSession.session):",
                ],
                timeout: 10
            )
            #expect(
                liveSession.status == 0,
                Comment(rawValue: liveSession.stderr)
            )
        }
    }

    @Test("registration mutation invalidates an observed removal tuple")
    func registrationMutationInvalidatesRemoval() async throws {
        guard ProcessInfo.processInfo.environment[
            "GHOSTHUB_RUN_PINNED_KWT_CONTRACT_TESTS"
        ] == "1" else { return }
        let binary = try #require(
            ProcessInfo.processInfo.environment[
                "GHOSTHUB_KWT_CONTRACT_BINARY"
            ]
        )
        let fixture = try TempDirectoryFixture(shortPath: true)
        let kwtHome = try fixture.createSubdirectory("kwt-home")
        let repository = try fixture.createSubdirectory("changed-widget")
        let environment = ["KWT_HOME": kwtHome.path]
        let timeout: TimeInterval = 45
        let registry = KwtProjectRegistryClient(
            localRunner: { command in
                AccountCommandRunner.runLoginShell(
                    shell: "/bin/zsh",
                    command: command,
                    timeout: timeout,
                    environmentOverrides: environment
                )
            },
            localBinaryPath: binary
        )
        let inventoryClient = KwtInventoryClient(
            localRunner: { shell, command in
                AccountCommandRunner.runLoginShell(
                    shell: shell,
                    command: command,
                    timeout: timeout,
                    environmentOverrides: environment
                )
            },
            localBinaryPath: binary,
            loginShellProvider: { "/bin/zsh" }
        )
        defer {
            _ = AccountCommandRunner.runProcess(
                executable: binary,
                arguments: ["daemon", "stop"],
                timeout: 10,
                environmentOverrides: environment
            )
        }

        try initializeRepository(repository)
        _ = try await registry.register(
            projectPath: repository.path,
            on: .local
        )
        let observed = try #require(
            try await inventoryClient.load(from: .local).projects.first
        ).project
        try await Task.sleep(for: .seconds(1))
        _ = try await registry.register(
            projectPath: repository.path,
            on: .local
        )
        let changed = try #require(
            try await inventoryClient.load(from: .local).projects.first
        ).project
        #expect(changed.registrationFingerprint
            != observed.registrationFingerprint)

        await #expect {
            try await registry.unregister(
                projectPath: observed.path,
                expectedRepository: observed.repository,
                expectedRegistration: observed.registrationFingerprint,
                expectedRouteIdentity: nil,
                on: .local
            )
        } throws: { error in
            guard case let .commandFailed(
                _, status, code, _, retryable, _
            ) = error as? KwtProjectCommandError else { return false }
            return status == 1
                && code == "registration_changed"
                && retryable
        }

        let retained = try await inventoryClient.load(from: .local)
        #expect(retained.projects.count == 1)
        #expect(
            retained.projects.first?.project.registrationFingerprint
                == changed.registrationFingerprint
        )
    }
}
