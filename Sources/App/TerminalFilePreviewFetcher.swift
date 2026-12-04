import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTmux
import GhosthubTransport

/// Where a session's relative paths start.
enum TerminalPreviewWorkingDirectory: Equatable, Sendable {
    /// The session cannot say which directory a relative path meant.
    case unavailable
    case path(String)
    /// The current directory of the clicked pane in an attached tmux
    /// client's window, checked against the client's server and session
    /// when the read runs.
    case tmuxClient(TmuxPreviewClient)
}

struct TmuxPreviewClient: Equatable, Sendable {
    var tmuxPath: String
    var socketName: String?
    var clientTTY: String
    var serverPID: String
    var sessionID: String
}

/// The session a link came from, as far as reading one of its files goes.
struct TerminalPreviewSource: Sendable {
    typealias Connect = @Sendable () async throws -> KwtSSHConnection
    typealias Provider = @Sendable (UUID, SSHHostInfo) async throws -> KwtSSHConnection

    var host: CommandHost
    var hostName: String
    var connectionArguments: [String]
    var workingDirectory: TerminalPreviewWorkingDirectory
    /// Where the clicked link starts on screen. In a tmux window with
    /// several panes it picks the pane whose folder a relative path uses.
    var clickedCell: TerminalGridPoint?
    /// Acquires the download's own lease on the session's route, so closing
    /// the session view cannot end a transfer that is still running.
    var connect: Connect?

    init(
        host: CommandHost,
        hostName: String? = nil,
        connectionArguments: [String],
        workingDirectory: TerminalPreviewWorkingDirectory,
        connect: Connect? = nil
    ) {
        self.host = host
        self.hostName = hostName ?? host.displayName
        self.connectionArguments = connectionArguments
        self.workingDirectory = workingDirectory
        self.connect = connect
    }

    /// A lease on the same route the attachment uses. A different route is
    /// refused rather than read through.
    static func lease(
        hostID: UUID,
        host: CommandHost,
        routeIdentity: String?,
        provider: Provider?
    ) -> Connect? {
        guard case let .ssh(info) = host, let provider else { return nil }
        return {
            let connection = try await provider(hostID, info)
            if let routeIdentity, connection.routeIdentity != routeIdentity {
                try? await connection.release()
                throw KwtSSHLeaseError.routeChanged
            }
            return connection
        }
    }
}

struct TerminalFilePreviewFailure: Error, Equatable, LocalizedError, Sendable {
    enum Reason: Equatable, Sendable {
        case notFound
        case directory
        case unreadable
        case tooLarge(byteCount: Int, limit: Int)
        case authorityMismatch
        case needsAbsolutePath
        case severalPanes
        case sessionChanged
        case unsupportedHost
        case incomplete
        case connection(String)
        case transfer(status: Int32, diagnostic: String)
        case cache(String)
    }

    var reason: Reason
    var path: String
    var hostName: String

    private static func size(_ bytes: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)
    }

    var errorDescription: String? {
        switch reason {
        case .notFound:
            "\(path) does not exist on \(hostName)."
        case .directory:
            "\(path) is a folder on \(hostName)."
        case .unreadable:
            "\(hostName) does not allow reading \(path)."
        case let .tooLarge(byteCount, limit):
            "\(path) is \(Self.size(byteCount)). Ghosthub previews files up to \(Self.size(limit))."
        case .authorityMismatch:
            "The link names a different computer than \(hostName)."
        case .needsAbsolutePath:
            "Ghosthub cannot tell which folder \(path) is in. Use its full path."
        case .severalPanes:
            "Ghosthub cannot tell which tmux pane \(path) came from. Use its full path."
        case .sessionChanged:
            "The tmux session changed before Ghosthub could read \(path)."
        case .unsupportedHost:
            "File preview is not available on \(hostName)."
        case .incomplete:
            "The connection to \(hostName) ended before \(path) arrived."
        case let .connection(message):
            "Ghosthub could not connect to \(hostName): \(message)"
        case let .transfer(status, diagnostic):
            diagnostic.isEmpty
                ? "Ghosthub could not read \(path) from \(hostName) (status \(status))."
                : "Ghosthub could not read \(path) from \(hostName): \(diagnostic)"
        case let .cache(message):
            "Ghosthub could not store a preview copy of \(path): \(message)"
        }
    }
}

/// Copies one file from a session's host into a preview file this app owns.
/// It never writes on the session's host.
struct TerminalFilePreviewFetcher: Sendable {
    static let defaultMaximumFileBytes = 100 * 1_024 * 1_024
    /// Login shells may print banners before the command's own output.
    static let maximumPreambleBytes = 64 * 1_024
    static let timeout: TimeInterval = 600

    typealias Runner = @Sendable (
        _ host: CommandHost,
        _ connectionArguments: [String],
        _ command: String,
        _ timeout: TimeInterval,
        _ sink: @escaping @Sendable (Data) -> Bool
    ) async -> AccountCommandOutput

    private let runner: Runner
    private let markerProvider: @Sendable () -> String
    let maximumFileBytes: Int

    init(
        runner: @escaping Runner = Self.run,
        maximumFileBytes: Int = Self.defaultMaximumFileBytes,
        markerProvider: @escaping @Sendable () -> String = {
            "GHOSTHUB_PREVIEW_" + UUID().uuidString.replacingOccurrences(of: "-", with: "")
        }
    ) {
        self.runner = runner
        self.maximumFileBytes = maximumFileBytes
        self.markerProvider = markerProvider
    }

    struct Fetched: Equatable, Sendable {
        /// The candidate that matched, as written in the target.
        var candidate: String
        var byteCount: Int
    }

    func fetch(
        _ target: TerminalFileTarget,
        from source: TerminalPreviewSource,
        into destination: FileHandle
    ) async -> Result<Fetched, TerminalFilePreviewFailure> {
        let failure = { (reason: TerminalFilePreviewFailure.Reason) in
            TerminalFilePreviewFailure(
                reason: reason,
                path: target.displayPath,
                hostName: source.hostName
            )
        }
        if case let .ssh(info) = source.host, info.platform != .posix {
            return .failure(failure(.unsupportedHost))
        }
        let marker = markerProvider()
        guard let script = Self.script(
            for: target,
            workingDirectory: source.workingDirectory,
            cell: source.clickedCell,
            marker: marker,
            limit: maximumFileBytes
        ) else {
            if target.base == .workingDirectory,
               case .unavailable = source.workingDirectory {
                return .failure(failure(.needsAbsolutePath))
            }
            return .failure(failure(.notFound))
        }
        let receiver = PreviewPayloadReceiver(
            marker: marker,
            destination: destination,
            maximumPayloadBytes: maximumFileBytes,
            maximumPreambleBytes: Self.maximumPreambleBytes
        )
        var connection: KwtSSHConnection?
        if let connect = source.connect {
            do {
                connection = try await connect()
            } catch {
                return .failure(failure(.connection(error.localizedDescription)))
            }
        }
        let output = await runner(
            source.host,
            connection?.arguments ?? source.connectionArguments,
            script,
            Self.timeout,
            { receiver.receive($0) }
        )
        try? await connection?.release()
        if let reason = Self.reason(
            forStatus: output.status,
            stderr: output.stderr,
            limit: maximumFileBytes
        ) {
            return .failure(failure(reason))
        }
        guard let header = receiver.header,
              header.index < target.candidates.count,
              receiver.payloadBytesWritten == header.size
        else { return .failure(failure(.incomplete)) }
        return .success(Fetched(
            candidate: target.candidates[header.index],
            byteCount: header.size
        ))
    }

    static func reason(
        forStatus status: Int32,
        stderr: String,
        limit: Int
    ) -> TerminalFilePreviewFailure.Reason? {
        switch status {
        case 0: return nil
        case 66: return .notFound
        case 77: return .unreadable
        case 78:
            let size = stderr.split(whereSeparator: \.isWhitespace).compactMap { Int($0) }.last
            return .tooLarge(byteCount: size ?? limit + 1, limit: limit)
        case 79: return .directory
        case 80: return .authorityMismatch
        case 81: return .sessionChanged
        case 82: return .severalPanes
        case AccountCommandRunner.outputExceededStatus: return .incomplete
        default:
            let diagnostic = stderr
                .split(whereSeparator: \.isWhitespace)
                .joined(separator: " ")
            return .transfer(status: status, diagnostic: String(diagnostic.prefix(400)))
        }
    }

    /// Script lines that set `ghosthub_base` to the folder of the tmux pane
    /// under the clicked cell, or exit 82 when the pane is uncertain. They
    /// run after the client probe has read the client's window and size.
    static func paneAtCell(_ cell: TerminalGridPoint?, tmux: [String]) -> String {
        guard let cell else { return "exit 82" }
        let panes = (tmux + [
            "list-panes", "-t", "$GHOSTHUB_WINDOW", "-F",
            "#{pane_left}\t#{pane_top}\t#{pane_right}\t#{pane_bottom}\t#{pane_current_path}",
        ]).map(shellQuotedCommandArgument).joined(separator: " ")
            .replacingOccurrences(of: "'$GHOSTHUB_WINDOW'", with: "\"$ghosthub_window\"")
        // The terminal grid must be this client's whole screen. A window
        // larger than the client scrolls inside it, so cells do not map.
        return """
          [ "$ghosthub_client_width" = \(cell.columns) ] || exit 82
          [ "$ghosthub_client_height" = \(cell.rows) ] || exit 82
          case "$ghosthub_status" in
            off) ghosthub_status_lines=0 ;;
            on) ghosthub_status_lines=1 ;;
            [2-5]) ghosthub_status_lines=$ghosthub_status ;;
            *) exit 82 ;;
          esac
          [ "$ghosthub_window_width" -le "$ghosthub_client_width" ] || exit 82
          [ "$ghosthub_window_height" -le $((ghosthub_client_height - ghosthub_status_lines)) ] \\
            || exit 82
          ghosthub_row=\(cell.row)
          if [ "$ghosthub_status_position" = top ]; then
            ghosthub_row=$((ghosthub_row - ghosthub_status_lines))
          fi
          ghosthub_layout=$(\(panes) 2>/dev/null) || exit 81
          ghosthub_base=
          while IFS="$ghosthub_tab" read -r ghosthub_left ghosthub_top ghosthub_right \\
          ghosthub_bottom ghosthub_pane_path; do
            if [ \(cell.column) -ge "$ghosthub_left" ] && [ \(cell.column) -le "$ghosthub_right" ] \\
              && [ "$ghosthub_row" -ge "$ghosthub_top" ] && [ "$ghosthub_row" -le "$ghosthub_bottom" ]; then
              ghosthub_base=$ghosthub_pane_path
              break
            fi
          done <<GHOSTHUB_LAYOUT
        $ghosthub_layout
        GHOSTHUB_LAYOUT
          [ -n "$ghosthub_base" ] || exit 82
        """
    }

    /// A POSIX `sh` script that reads, but never writes, on the target. Every
    /// path is passed as one quoted word.
    static func script(
        for target: TerminalFileTarget,
        workingDirectory: TerminalPreviewWorkingDirectory,
        cell: TerminalGridPoint? = nil,
        marker: String,
        limit: Int
    ) -> String? {
        guard !target.candidates.isEmpty else { return nil }
        var lines = ["umask 077"]
        if let authority = target.authority {
            lines.append("""
            ghosthub_names=$( { hostname; hostname -s; hostname -f; uname -n; } 2>/dev/null \
            | tr '[:upper:]' '[:lower:]' | tr '\\n' ' ')
            case " $ghosthub_names " in
              *" "\(shellQuotedCommandArgument(authority.lowercased()))" "*) ;;
              *) exit 80 ;;
            esac
            """)
        }
        let prefix: String
        switch target.base {
        case .root:
            prefix = ""
        case .home:
            prefix = "\"$HOME\"/"
        case .workingDirectory:
            switch workingDirectory {
            case .unavailable:
                return nil
            case let .path(path):
                guard path.hasPrefix("/") else { return nil }
                lines.append("ghosthub_base=\(shellQuotedCommandArgument(path))")
            case let .tmuxClient(client):
                var tmux = TmuxSocketEnvironment.commandPrefix(
                    socketName: client.socketName
                ) + [client.tmuxPath]
                if let socket = client.socketName, !socket.isEmpty {
                    tmux += ["-L", socket]
                }
                // list-clients reads each client's own session and pane.
                // display-message -c only picks where to show a message and
                // reads the most recently used session.
                let probe = (tmux + [
                    "list-clients", "-F",
                    [
                        "#{client_tty}", "#{pid}", "#{session_id}", "#{window_id}",
                        "#{window_panes}", "#{window_zoomed_flag}",
                        "#{client_width}", "#{client_height}",
                        "#{window_width}", "#{window_height}",
                        "#{status}", "#{status-position}", "#{pane_current_path}",
                    ].joined(separator: "\t"),
                ]).map(shellQuotedCommandArgument).joined(separator: " ")
                lines.append("""
                ghosthub_probe=$(\(probe) 2>/dev/null) || exit 81
                ghosthub_tab=$(printf '\\t')
                ghosthub_found=0
                while IFS="$ghosthub_tab" read -r ghosthub_tty ghosthub_pid ghosthub_session \
                ghosthub_window ghosthub_panes ghosthub_zoomed ghosthub_client_width \
                ghosthub_client_height ghosthub_window_width ghosthub_window_height \
                ghosthub_status ghosthub_status_position ghosthub_base; do
                  if [ "$ghosthub_tty" = \(shellQuotedCommandArgument(client.clientTTY)) ]; then
                    ghosthub_found=1
                    break
                  fi
                done <<GHOSTHUB_PROBE
                $ghosthub_probe
                GHOSTHUB_PROBE
                [ "$ghosthub_found" = 1 ] || exit 81
                [ "$ghosthub_pid" = \(shellQuotedCommandArgument(client.serverPID)) ] || exit 81
                [ "$ghosthub_session" = \(shellQuotedCommandArgument(client.sessionID)) ] || exit 81
                """)
                // A zoomed window shows only its active pane, whose folder
                // the probe already read.
                lines.append("""
                if [ "$ghosthub_panes" != 1 ] && [ "$ghosthub_zoomed" != 1 ]; then
                \(Self.paneAtCell(cell, tmux: tmux))
                fi
                case "$ghosthub_base" in /*) ;; *) exit 81 ;; esac
                """)
            }
            prefix = "\"$ghosthub_base\"/"
        }
        let candidates = target.candidates
            .map(shellQuotedCommandArgument)
            .joined(separator: " ")
        lines.append("""
        ghosthub_index=0
        ghosthub_saw_directory=0
        for ghosthub_candidate in \(candidates); do
          ghosthub_path=\(prefix)"$ghosthub_candidate"
          if [ -d "$ghosthub_path" ]; then
            ghosthub_saw_directory=1
          elif [ -f "$ghosthub_path" ]; then
            [ -r "$ghosthub_path" ] || exit 77
            ghosthub_size=$(wc -c < "$ghosthub_path") || exit 74
            ghosthub_size=$(printf '%s' "$ghosthub_size" | tr -d ' ')
            if [ "$ghosthub_size" -gt \(limit) ]; then
              printf 'size %s\\n' "$ghosthub_size" >&2
              exit 78
            fi
            printf '\\n%s\\t%s\\t%s\\n' \(shellQuotedCommandArgument(marker)) "$ghosthub_size" "$ghosthub_index"
            exec head -c "$ghosthub_size" -- "$ghosthub_path"
          fi
          ghosthub_index=$((ghosthub_index + 1))
        done
        [ "$ghosthub_saw_directory" = 1 ] && exit 79
        exit 66
        """)
        return lines.joined(separator: "\n")
    }

    /// The login shell sets what local tmux commands rely on, such as
    /// TMUX_TMPDIR, the same way local pane splits run.
    static func runLocal(
        command: String,
        timeout: TimeInterval,
        sink: @escaping @Sendable (Data) -> Bool,
        shell: String = AccountCommandRunner.loginShell(),
        environmentOverrides: [String: String] = [:]
    ) -> AccountCommandOutput {
        AccountCommandRunner.runProcess(
            executable: shell,
            arguments: ["-lc", postLoginShellCommand(command)],
            timeout: timeout,
            environmentOverrides: environmentOverrides,
            standardOutputSink: sink
        )
    }

    static func run(
        host: CommandHost,
        connectionArguments: [String],
        command: String,
        timeout: TimeInterval,
        sink: @escaping @Sendable (Data) -> Bool
    ) async -> AccountCommandOutput {
        await BlockingTask.run(priority: .userInitiated) {
            switch host {
            case .local:
                return runLocal(command: command, timeout: timeout, sink: sink)
            case let .ssh(info):
                return SSHSessionBudget.shared.run(
                    arguments: connectionArguments,
                    timeout: timeout,
                    retryRefusal: false
                ) { connectionArguments in
                    var arguments = [
                        "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
                    ]
                    arguments += connectionArguments
                    if let port = info.port {
                        arguments += ["-p", String(port)]
                    }
                    let destination = info.user.map { "\($0)@\(info.hostname)" }
                        ?? info.hostname
                    arguments += [
                        "--",
                        destination,
                        AccountCommandRunner.remoteLoginCommand(
                            host: info,
                            command: command
                        ),
                    ]
                    let invocation = (["/usr/bin/ssh"] + arguments)
                        .map(shellQuotedCommandArgument)
                        .joined(separator: " ")
                    return AccountCommandRunner.runProcess(
                        executable: AccountCommandRunner.loginShell(),
                        arguments: ["-lc", postLoginShellCommand(invocation)],
                        timeout: timeout,
                        standardOutputSink: sink
                    )
                }
            }
        }
    }
}

/// Finds the per-request header in a byte stream and writes exactly the
/// announced number of payload bytes after it.
final class PreviewPayloadReceiver: @unchecked Sendable {
    struct Header: Equatable {
        var size: Int
        var index: Int
    }

    private let lock = NSLock()
    private let markerLine: Data
    private let destination: FileHandle
    private let maximumPayloadBytes: Int
    private let maximumPreambleBytes: Int
    private var preamble = Data()
    private var trailingBytes = 0
    private var writeFailed = false
    private(set) var header: Header?
    private(set) var payloadBytesWritten = 0

    init(
        marker: String,
        destination: FileHandle,
        maximumPayloadBytes: Int,
        maximumPreambleBytes: Int
    ) {
        markerLine = Data(("\n" + marker + "\t").utf8)
        self.destination = destination
        self.maximumPayloadBytes = maximumPayloadBytes
        self.maximumPreambleBytes = maximumPreambleBytes
    }

    /// Returns false to stop the transfer.
    func receive(_ chunk: Data) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !writeFailed else { return false }
        guard let header else {
            preamble.append(chunk)
            return parseHeader()
        }
        return writePayload(chunk, header: header)
    }

    private func parseHeader() -> Bool {
        guard let markerRange = preamble.range(of: markerLine) else {
            return preamble.count <= maximumPreambleBytes + markerLine.count
        }
        let fieldsStart = markerRange.upperBound
        guard let newline = preamble[fieldsStart...].firstIndex(of: UInt8(ascii: "\n")) else {
            return preamble.count - fieldsStart <= 64
        }
        let fields = String(decoding: preamble[fieldsStart ..< newline], as: UTF8.self)
            .split(separator: "\t", omittingEmptySubsequences: false)
        guard fields.count == 2,
              let size = Int(fields[0]), size >= 0, size <= maximumPayloadBytes,
              let index = Int(fields[1]), index >= 0
        else { return false }
        let parsed = Header(size: size, index: index)
        header = parsed
        let rest = preamble[preamble.index(after: newline)...]
        preamble = Data()
        return writePayload(Data(rest), header: parsed)
    }

    private func writePayload(_ chunk: Data, header: Header) -> Bool {
        let remaining = header.size - payloadBytesWritten
        let payload = chunk.prefix(remaining)
        if !payload.isEmpty {
            do {
                try destination.write(contentsOf: payload)
            } catch {
                writeFailed = true
                return false
            }
            payloadBytesWritten += payload.count
        }
        // A login shell may print after the read finishes; bound it.
        trailingBytes += chunk.count - payload.count
        return trailingBytes <= maximumPreambleBytes
    }
}
