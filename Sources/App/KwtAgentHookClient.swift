import Foundation
import GhosthubSettings
import GhosthubTransport
import GhosthubUI

/// The command failed or its output could not be read.
struct KwtAgentHookError: Error, Equatable, LocalizedError {
    var action: KwtAgentHookClient.Action
    var host: String

    var errorDescription: String? {
        switch action {
        case .status: "Could not read agent hook status on \(host)."
        case .install, .replace: "Agent hook setup failed on \(host)."
        }
    }
}

/// Runs `kwt agent-hook` with the exact kwt Ghosthub manages for a host.
/// Hooks record agent state on tmux panes; see `kwt agent-hook --help`.
struct KwtAgentHookClient: Sendable {
    enum Action: Equatable, Sendable {
        case status
        case install
        case replace

        var commandArguments: String {
            switch self {
            case .status: "status --json"
            case .install: "install --json"
            case .replace: "install --replace --json"
            }
        }
    }

    typealias LocalRunner = @Sendable (_ command: String) -> (status: Int32, stdout: String)
    typealias RemoteRunner = @Sendable (
        _ host: SSHHostInfo, _ connectionArguments: [String], _ command: String
    ) -> AccountCommandOutput

    private static let jsonMarker = "GHOSTHUB_KWT_AGENT_HOOK_JSON\n"
    private let localRunner: LocalRunner
    private let remoteRunner: RemoteRunner
    private let localBinaryPath: String?
    private let remoteBinaryRevision: String?
    private let commandLease: KwtSSHCommandLease

    init(
        localRunner: LocalRunner? = nil,
        remoteRunner: RemoteRunner? = nil,
        localBinaryPath: String? = KwtBinaryLocator.bundledPath(),
        remoteBinaryRevision: String? = KwtBinaryLocator.bundledRemoteRevision(),
        commandLease: KwtSSHCommandLease? = nil
    ) {
        self.localRunner = localRunner ?? { command in
            AccountCommandRunner.runLoginShell(
                shell: AccountCommandRunner.loginShell(),
                command: command,
                timeout: 30
            )
        }
        self.remoteRunner = remoteRunner ?? { host, arguments, command in
            AccountCommandRunner().runRemoteLoginShell(
                host: host,
                connectionArguments: arguments,
                command: command,
                timeout: 30
            )
        }
        self.commandLease = commandLease ?? .unlessInjected(remoteRunner != nil)
        self.localBinaryPath = localBinaryPath
        self.remoteBinaryRevision = remoteBinaryRevision
    }

    func run(_ action: Action, on host: CommandHost) async throws -> [AgentHookSetupStatus] {
        let result: (status: Int32, stdout: String)
        switch host {
        case .local:
            let command = Self.command(
                action,
                binaryPrelude: KwtBinaryLocator.commandPrelude(exactPath: localBinaryPath)
            )
            let localRunner = localRunner
            result = await BlockingTask.run(priority: .userInitiated) {
                localRunner(command)
            }
        case let .ssh(info):
            let command = Self.command(
                action,
                binaryPrelude: KwtBinaryLocator.remoteCommandPrelude(revision: remoteBinaryRevision)
            )
            let remoteRunner = remoteRunner
            let output = try await commandLease.withConnection(on: host) { connection in
                await commandLease.runCommand(using: connection) { arguments in
                    remoteRunner(info, arguments, command)
                }
            }
            result = (output.status, output.stdout)
        }
        return try Self.decode(result, action: action, hostLabel: host.displayName)
    }

    /// Runs `action` on a configured host, or on this Mac when `host` is
    /// nil, after `provision` makes sure the host has Ghosthub's kwt.
    func run(
        _ action: Action,
        on host: SSHHost?,
        provision: @Sendable (SSHHost) async throws -> Void
    ) async -> Result<[AgentHookSetupStatus], HostProbeError> {
        let target: CommandHost
        if var host {
            host.sshDestination = host.sshDestination.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            guard host.platform != .windows,
                  let sshHost = CommandHostResolver.parseSSHDestination(host.sshDestination)
            else {
                return .failure(.message("Enter a valid SSH destination."))
            }
            target = .ssh(SSHHostInfo(
                user: sshHost.user,
                hostname: sshHost.hostname,
                port: sshHost.port,
                platform: .posix,
                compression: host.compression,
                forwardAgent: host.forwardAgent
            ))
            do {
                try await provision(host)
            } catch {
                return .failure(.message(error.localizedDescription))
            }
        } else {
            target = .local
        }
        do {
            return try await .success(run(action, on: target))
        } catch {
            return .failure(.message(error.localizedDescription))
        }
    }

    static func command(_ action: Action, binaryPrelude: String) -> String {
        binaryPrelude
            + "printf 'GHOSTHUB_KWT_AGENT_HOOK_JSON\\n'; "
            + "exec \"$ghosthub_kwt_path\" agent-hook \(action.commandArguments)"
    }

    static func decode(
        _ result: (status: Int32, stdout: String),
        action: Action,
        hostLabel: String
    ) throws -> [AgentHookSetupStatus] {
        let output = result.stdout.replacingOccurrences(of: "\r\n", with: "\n")
        guard let marker = output.range(of: jsonMarker, options: .backwards),
              let response = try? JSONDecoder().decode(
                  Response.self, from: Data(output[marker.upperBound...].utf8)
              )
        else {
            throw KwtAgentHookError(action: action, host: hostLabel)
        }
        if result.status == 0 {
            return response.agents
        }
        // `kwt agent-hook install --json` exits 1 when it skips hooks written
        // by another manager, after printing the updated status JSON. Other
        // non-zero exits (such as SSH exit 255) stay failures.
        if action == .install, result.status == 1,
           response.agents.contains(where: \.hasForeignHooks) {
            return response.agents
        }
        throw KwtAgentHookError(action: action, host: hostLabel)
    }

    private struct Response: Decodable {
        var agents: [AgentHookSetupStatus]
    }
}
