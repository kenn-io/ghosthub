import GhosthubHerdr
import GhosthubTransport
import GhosthubWorkspace

/// Builds the ordinary client command that shows one backend terminal in a
/// libghostty surface: `herdr-core attach ADDRESS` or
/// `kwt rex attach [--session SESSION_ID] BLOCK_ID`. Closing the surface
/// detaches; the backend keeps the terminal running.
public struct BackendTerminalAttachmentInfo: Equatable, Sendable {
    public let terminal: BackendTerminalSummary
    public let host: CommandHost

    public init(terminal: BackendTerminalSummary, host: CommandHost) {
        self.terminal = terminal
        self.host = host
    }

    /// `executablePath` is the resolved `herdr-core` for Herdr Core, or the
    /// host's pinned kwt for Rex. Pass `rexSessionID` when attaching a Rex
    /// block whose owning session is already known so kwt skips scanning.
    public func attachCommand(
        executablePath: String,
        sshConnectionArguments: [String] = [],
        remoteExitStatusPath: String? = nil,
        rexSessionID: String? = nil
    ) throws -> String {
        let attach = try localAttachCommand(
            executablePath: executablePath,
            rexSessionID: rexSessionID
        )
        switch host {
        case .local:
            switch terminal.kind {
            case .herdrCore:
                return attach
            case .rex:
                // Rex for Mac may put its CLI only on the login shell's PATH.
                return surfaceAccountLoginShellCommand(attach)
            }
        case let .ssh(info):
            guard info.platform == .posix else {
                throw BackendTerminalCommandError.unsupportedPlatform(terminal.kind)
            }
            let sshAttach = shellCommand(
                [
                    "/bin/sh", "-c", Self.sshAttachScript,
                    "ghosthub-ssh-\(terminal.kind.rawValue)",
                ] + sshArguments(
                    info: info,
                    remoteCommand: accountLoginShellCommand(attach),
                    sshConnectionArguments: sshConnectionArguments
                )
            )
            guard let remoteExitStatusPath, !remoteExitStatusPath.isEmpty else {
                return surfaceAccountLoginShellCommand(sshAttach)
            }
            return surfaceAccountLoginShellCommand(shellCommand([
                "/bin/sh", "-c", Self.remoteExitStatusScript,
                "ghosthub-ssh-status", remoteExitStatusPath, sshAttach,
            ]))
        }
    }

    /// Runs the session or window's layout channel on the host, for `/bin/sh -c`:
    /// `kwt rex control --session SESSION_ID` for a Rex session,
    /// `kwt rex control WINDOW_ID` for a single Rex window, or `herdr-core
    /// connect` for a Herdr desktop tab. Its standard input and output carry
    /// JSON lines, so SSH gets no terminal. Its output starts with
    /// `RexInventory.controlMarker` or `HerdrCoreInventory.eventsMarker`,
    /// after anything login files print.
    public func controlCommand(
        executablePath: String,
        sshConnectionArguments: [String] = []
    ) throws -> String {
        let script: String
        switch terminal.kind {
        case .rex where RexInventory.isSessionID(terminal.address):
            script = "printf '%s\\n' '\(RexInventory.controlMarker)'; exec "
                + [executablePath, "rex", "control", "--session", terminal.address]
                .map(shellQuotedCommandArgument).joined(separator: " ")
        case .rex where RexInventory.isWindowID(terminal.address):
            script = "printf '%s\\n' '\(RexInventory.controlMarker)'; exec "
                + [executablePath, "rex", "control", terminal.address]
                .map(shellQuotedCommandArgument).joined(separator: " ")
        case .herdrCore where HerdrCoreInventory.isTabAddress(terminal.address):
            script = HerdrEnvironment.unsetCommand
                + "; printf '%s\\n' '\(HerdrCoreInventory.eventsMarker)'; exec "
                + [executablePath, "connect"].map(shellQuotedCommandArgument)
                .joined(separator: " ")
        default:
            throw BackendTerminalCommandError.invalidAddress(
                terminal.kind, address: terminal.address
            )
        }
        let control = shellCommand(["/bin/sh", "-c", script])
        switch host {
        case .local:
            return surfaceAccountLoginShellCommand(control)
        case let .ssh(info):
            guard info.platform == .posix else {
                throw BackendTerminalCommandError.unsupportedPlatform(terminal.kind)
            }
            return surfaceAccountLoginShellCommand(shellCommand(sshArguments(
                info: info,
                terminal: false,
                remoteCommand: accountLoginShellCommand(control),
                sshConnectionArguments: sshConnectionArguments
            )))
        }
    }

    private func localAttachCommand(
        executablePath: String,
        rexSessionID: String?
    ) throws -> String {
        let arguments: [String]
        let prefix: String
        switch terminal.kind {
        case .herdrCore:
            arguments = [executablePath, "attach", terminal.address]
            prefix = HerdrEnvironment.unsetCommand + "; "
        case .rex:
            guard RexInventory.isBlockID(terminal.address) else {
                throw BackendTerminalCommandError.invalidAddress(
                    .rex, address: terminal.address
                )
            }
            if let rexSessionID {
                guard RexInventory.isSessionID(rexSessionID) else {
                    throw BackendTerminalCommandError.invalidAddress(
                        .rex, address: rexSessionID
                    )
                }
                arguments = [
                    executablePath, "rex", "attach",
                    "--session", rexSessionID,
                    terminal.address,
                ]
            } else {
                arguments = [executablePath, "rex", "attach", terminal.address]
            }
            prefix = ""
        }
        let invocation = arguments.map(shellQuotedCommandArgument)
            .joined(separator: " ")
        return shellCommand(["/bin/sh", "-c", "\(prefix)exec \(invocation)"])
    }

    private func sshArguments(
        info: SSHHostInfo,
        terminal: Bool = true,
        remoteCommand: String,
        sshConnectionArguments: [String]
    ) -> [String] {
        var arguments = [
            "/usr/bin/ssh", terminal ? "-tt" : "-T",
            "-o", "BatchMode=yes",
            "-o", "ServerAliveInterval=15",
            "-o", "ServerAliveCountMax=3",
            "-o", "TCPKeepAlive=yes",
            "-o", "ConnectTimeout=15",
        ]
        arguments.append(contentsOf: sshConnectionArguments)
        if let port = info.port {
            arguments.append(contentsOf: ["-p", "\(port)"])
        }
        let destination = info.user.map { "\($0)@\(info.hostname)" }
            ?? info.hostname
        arguments.append(contentsOf: ["--", destination, remoteCommand])
        return arguments
    }

    private func shellCommand(_ arguments: [String]) -> String {
        arguments.map(shellQuotedCommandArgument).joined(separator: " ")
    }

    static let remoteExitStatusScript = """
    /bin/sh -c "$2"
    ghosthub_status=$?
    printf '%s\\n' "$ghosthub_status" > "$1"
    exit "$ghosthub_status"
    """

    static let sshAttachScript = "exec \"$@\""
}
