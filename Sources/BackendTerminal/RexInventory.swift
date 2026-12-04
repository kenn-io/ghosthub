import Foundation
import GhosthubTransport
import GhosthubWorkspace

/// Rex has no client that runs inside a terminal, so Ghosthub uses its
/// pinned kwt: `kwt rex ls --json` lists the sessions and terminal blocks on
/// the host account's Rex server, which Ghosthub shows as one row per Rex
/// session. `kwt rex control --session SESSION_ID` follows a session's windows
/// and layout, and `kwt rex attach --session SESSION_ID BLOCK_ID` shows one of
/// its panes. None of them starts a Rex server.
public enum RexInventory {
    public static let marker = "GHOSTHUB_REX_JSON"
    public static let pathMarker = "GHOSTHUB_KWT_PATH"
    /// `kwt rex control` output starts after this line.
    public static let controlMarker = "GHOSTHUB_REX_CONTROL"

    /// A newly created Rex window and its owning session from `kwt rex new`.
    public struct CreatedWindow: Equatable, Sendable {
        public var sessionID: String
        public var windowID: String

        public init(sessionID: String, windowID: String) {
            self.sessionID = sessionID
            self.windowID = windowID
        }
    }

    /// Outcome of a one-shot `kwt rex kill SESSION_ID` invocation.
    public enum KillResult: Equatable, Sendable {
        case killed
        case alreadyGone
        /// `session.destroy` was dispatched to Rex, but the control connection
        /// dropped or timed out before a protocol reply arrived (exit 4).
        case uncertain(String)
        case failed(BackendTerminalCommandError)
    }

    /// `kwtPrelude` sets `ghosthub_kwt_path` to the host's pinned kwt, or
    /// exits 127 when there is none.
    public static func executableCommand(kwtPrelude: String) -> String {
        kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n%s\\n' '\(pathMarker)' \"$ghosthub_kwt_path\""
    }

    public static func command(kwtPrelude: String) -> String {
        kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex ls --json"
    }

    /// Opens a shell in a new Rex window, in a new session unless
    /// `sessionID` names one. `label` names the new session, or the window
    /// in `sessionID`.
    public static func newWindowCommand(
        kwtPrelude: String,
        label: String?,
        sessionID: String?,
        cwd: String?
    ) -> String {
        let options = [("--label", label), ("--session", sessionID), ("--cwd", cwd)]
            .compactMap { flag, value in
                value.map { " \(flag) \(shellQuotedCommandArgument($0))" }
            }
            .joined()
        return kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex new\(options)"
    }

    /// Renames a Rex session using `--` so labels starting with `-` are never
    /// parsed as flags.
    public static func renameSessionCommand(
        kwtPrelude: String,
        sessionID: String,
        label: String
    ) -> String {
        kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex rename --json "
            + "\(shellQuotedCommandArgument(sessionID)) -- "
            + shellQuotedCommandArgument(label)
    }

    /// Renames a Rex window using `--` before the label.
    public static func renameWindowCommand(
        kwtPrelude: String,
        windowID: String,
        sessionID: String?,
        label: String
    ) -> String {
        let sessionFlag = sessionID.map { " --session \(shellQuotedCommandArgument($0))" } ?? ""
        return kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex rename --json --window "
            + "\(shellQuotedCommandArgument(windowID))\(sessionFlag) -- "
            + shellQuotedCommandArgument(label)
    }

    /// Closes one Rex window and ends the programs running in it.
    public static func closeWindowCommand(
        kwtPrelude: String,
        windowID: String,
        sessionID: String?
    ) -> String {
        let sessionFlag = sessionID.map { " --session \(shellQuotedCommandArgument($0))" } ?? ""
        return kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex close --json\(sessionFlag) "
            + shellQuotedCommandArgument(windowID)
    }

    /// Destroys one Rex session and all of its windows.
    public static func killSessionCommand(
        kwtPrelude: String,
        sessionID: String
    ) -> String {
        kwtPrelude
            + "[ -x \"$ghosthub_kwt_path\" ] || exit 127; "
            + "printf '%s\\n' '\(marker)'; "
            + "exec \"$ghosthub_kwt_path\" rex kill --json "
            + shellQuotedCommandArgument(sessionID)
    }

    /// The new session and window IDs from `kwt rex new`.
    public static func parseNewWindow(
        status: Int32,
        stdout: String,
        stderr: String
    ) -> Result<CreatedWindow, BackendTerminalCommandError> {
        if status == 127 {
            return .failure(.unavailable(.rex))
        }
        guard status == 0 else {
            return .failure(.commandFailed(.rex, status: status, stderr: stderr))
        }
        guard let payload = MarkedJSON.payload(stdout, after: marker) else {
            return .failure(.missingMarker(.rex))
        }
        guard let created = try? JSONDecoder().decode(Created.self, from: payload),
              isSessionID(created.sessionID),
              isWindowID(created.windowID)
        else {
            return .failure(.malformedJSON(.rex))
        }
        return .success(CreatedWindow(
            sessionID: created.sessionID,
            windowID: created.windowID
        ))
    }

    /// Effective label stored by Rex from `kwt rex rename --json`.
    public static func parseRename(
        status: Int32,
        stdout: String,
        stderr: String
    ) -> Result<String, BackendTerminalCommandError> {
        if status == 127 {
            return .failure(.unavailable(.rex))
        }
        if status == 3 {
            return .failure(.notFound(.rex))
        }
        guard status == 0 else {
            return .failure(.commandFailed(.rex, status: status, stderr: stderr))
        }
        guard let payload = MarkedJSON.payload(stdout, after: marker) else {
            return .failure(.missingMarker(.rex))
        }
        guard let renamed = try? JSONDecoder().decode(Renamed.self, from: payload) else {
            return .failure(.malformedJSON(.rex))
        }
        return .success(renamed.label)
    }

    /// Result of `kwt rex close --json`. Exit status 3 means the window or its
    /// session was already gone.
    public static func parseCloseWindow(
        status: Int32,
        stderr: String
    ) -> Result<Void, BackendTerminalCommandError> {
        if status == 127 {
            return .failure(.unavailable(.rex))
        }
        if status == 3 {
            return .failure(.notFound(.rex))
        }
        guard status == 0 else {
            return .failure(.commandFailed(.rex, status: status, stderr: stderr))
        }
        return .success(())
    }

    /// Result of `kwt rex kill --json SESSION_ID`.
    public static func parseKillSession(
        status: Int32,
        stderr: String
    ) -> KillResult {
        switch status {
        case 0:
            .killed
        case 3:
            .alreadyGone
        case 4:
            .uncertain(stderr.trimmingCharacters(in: .whitespacesAndNewlines))
        case 127:
            .failed(.unavailable(.rex))
        default:
            .failed(.commandFailed(.rex, status: status, stderr: stderr))
        }
    }

    public static func parse(
        status: Int32,
        stdout: String,
        stderr: String
    ) -> BackendTerminalDiscoveryResult {
        if status == 127 {
            return .unavailable
        }
        guard status == 0 else {
            return .failure(.commandFailed(.rex, status: status, stderr: stderr))
        }
        guard let payload = MarkedJSON.payload(stdout, after: marker) else {
            return .failure(.missingMarker(.rex))
        }
        guard let listing = try? JSONDecoder().decode(Listing.self, from: payload) else {
            return .failure(.malformedJSON(.rex))
        }
        switch listing.status {
        case "not_installed", "not_running":
            return .unavailable
        case "running":
            break
        default:
            return .failure(.malformedJSON(.rex))
        }
        var blocks = Set<String>()
        var windowSession: [String: String] = [:]
        var terminalsBySession: [String: [Terminal]] = [:]
        for terminal in listing.terminals {
            guard isBlockID(terminal.blockID), blocks.insert(terminal.blockID).inserted,
                  let windowID = terminal.windowID, isWindowID(windowID),
                  let sessionID = terminal.sessionID, isSessionID(sessionID)
            else {
                return .failure(.malformedJSON(.rex))
            }
            if let existingSession = windowSession[windowID], existingSession != sessionID {
                return .failure(.malformedJSON(.rex))
            }
            windowSession[windowID] = sessionID
            terminalsBySession[sessionID, default: []].append(terminal)
        }
        var seenSessions = Set<String>()
        var seenWindows = Set<String>()
        var rows: [BackendTerminalSummary] = []
        for session in listing.sessions {
            guard isSessionID(session.sessionID),
                  seenSessions.insert(session.sessionID).inserted
            else {
                return .failure(.malformedJSON(.rex))
            }
            var windowIDs: [String] = []
            for window in session.windows {
                guard isWindowID(window.windowID),
                      seenWindows.insert(window.windowID).inserted
                else {
                    return .failure(.malformedJSON(.rex))
                }
                if let terminalSession = windowSession[window.windowID],
                   terminalSession != session.sessionID {
                    return .failure(.malformedJSON(.rex))
                }
                windowIDs.append(window.windowID)
            }
            let sessionTerminals = terminalsBySession[session.sessionID] ?? []
            let statusesByBlock = collectStatuses(
                from: sessionTerminals,
                isWindowless: windowIDs.isEmpty
            )
            rows.append(sessionRow(
                sessionID: session.sessionID,
                sessionLabel: session.label,
                windowIDs: windowIDs,
                statusesByBlock: statusesByBlock
            ))
        }
        return .available(rows)
    }

    private static func collectStatuses(
        from terminals: [Terminal],
        isWindowless: Bool
    ) -> [String: [String: RexProgramStatus]]? {
        if isWindowless {
            return [:]
        }
        var result: [String: [String: RexProgramStatus]] = [:]
        var sawAnyStatusField = false
        for terminal in terminals {
            if let statuses = terminal.statuses {
                sawAnyStatusField = true
                result[terminal.blockID] = statuses
            }
        }
        if terminals.isEmpty {
            return [:]
        }
        return sawAnyStatusField ? result : nil
    }

    /// One sidebar row per Rex session: title is the session label, detail is
    /// the window count (`0 windows`, `1 window`, `N windows`).
    public static func sessionRow(
        sessionID: String,
        sessionLabel: String?,
        windowIDs: [String],
        statusesByBlock: [String: [String: RexProgramStatus]]?
    ) -> BackendTerminalSummary {
        let count = windowIDs.count == 1 ? "1 window" : "\(windowIDs.count) windows"
        return BackendTerminalSummary(
            kind: .rex,
            address: sessionID,
            title: nonBlank(sessionLabel),
            detail: count,
            rexWindowIDs: windowIDs,
            rexStatusesByBlock: statusesByBlock
        )
    }

    /// Tab label for one Rex window inside an open session's window strip.
    /// Rex names an unnamed window `Window <8 hex>`, so such a window takes
    /// the first non-blank name from its focused pane, falling back to Rex's
    /// window label.
    public static func tabDisplayName(
        windowLabel: String?,
        focusedPaneNames: [String?]
    ) -> String {
        let explicit = nonBlank(windowLabel).flatMap {
            $0.range(of: "^Window [0-9a-f]{8}$", options: .regularExpression) == nil
                ? $0 : nil
        }
        if let explicit {
            return explicit
        }
        if let paneName = focusedPaneNames.compactMap(nonBlank).first {
            return paneName
        }
        return nonBlank(windowLabel) ?? "Window"
    }

    private static func nonBlank(_ value: String?) -> String? {
        guard let value = value?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty
        else { return nil }
        return value
    }

    /// Rex block IDs look like `block:01a1c874-d309-72f9-b5e6-8ef31add4481`.
    /// Anything else could be read as a kwt option.
    public static func isBlockID(_ value: String) -> Bool {
        value.range(of: "^block:[0-9A-Za-z-]+$", options: .regularExpression) != nil
    }

    /// Rex window IDs look like `window:01a1c874-d309-72f9-b5e6-8ef31add4481`.
    public static func isWindowID(_ value: String) -> Bool {
        value.range(of: "^window:[0-9A-Za-z-]+$", options: .regularExpression) != nil
    }

    /// Rex session IDs look like `session:01a1c874-d309-72f9-b5e6-8ef31add4481`.
    public static func isSessionID(_ value: String) -> Bool {
        value.range(of: "^session:[0-9A-Za-z-]+$", options: .regularExpression) != nil
    }

    private struct Created: Decodable {
        var sessionID: String
        var windowID: String

        enum CodingKeys: String, CodingKey {
            case sessionID = "session_id"
            case windowID = "window_id"
        }
    }

    private struct Renamed: Decodable {
        var label: String
    }

    private struct Listing: Decodable {
        var status: String
        var sessions: [Session]
        var terminals: [Terminal]
    }

    private struct Session: Decodable {
        var sessionID: String
        var label: String?
        var activeWindowID: String?
        var windows: [SessionWindow]

        enum CodingKeys: String, CodingKey {
            case sessionID = "session_id"
            case label
            case activeWindowID = "active_window_id"
            case windows
        }
    }

    private struct SessionWindow: Decodable {
        var windowID: String
        var label: String?
        var index: Int?
        var focusedBlockID: String?

        enum CodingKeys: String, CodingKey {
            case windowID = "window_id"
            case label
            case index
            case focusedBlockID = "focused_block_id"
        }
    }

    private struct Terminal: Decodable {
        var blockID: String
        var label: String?
        var name: String?
        var sessionID: String?
        var sessionLabel: String?
        var windowID: String?
        var windowLabel: String?
        var focused: Bool?
        var statuses: [String: RexProgramStatus]?

        enum CodingKeys: String, CodingKey {
            case blockID = "block_id"
            case label
            case name
            case sessionID = "session_id"
            case sessionLabel = "session_label"
            case windowID = "window_id"
            case windowLabel = "window_label"
            case focused
            case statuses
        }
    }
}
