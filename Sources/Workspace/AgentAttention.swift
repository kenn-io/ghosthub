import Foundation

/// Lifecycle state an agent hook recorded on its tmux pane. `kwt agent-hook`
/// writes the pane option `@kwt_agent` as "<state> <unix-seconds>
/// <agent>"; see `kwt agent-hook --help`.
public enum AgentHookState: String, Codable, Sendable {
    case working
    case approval
    case input
    case done
}

/// One pane's recorded agent state. The stamp uses the host's clock, so it
/// is only compared with other stamps from the same host.
public struct TmuxPaneAgentState: Codable, Equatable, Sendable {
    public var paneID: String
    public var state: AgentHookState
    public var stamp: Int
    public var agent: String

    public init(paneID: String, state: AgentHookState, stamp: Int, agent: String) {
        self.paneID = paneID
        self.state = state
        self.stamp = stamp
        self.agent = agent
    }

    /// Parses a `@kwt_agent` option value; returns nil for anything
    /// the hook would not have written.
    public init?(paneID: String, optionValue: String) {
        let fields = optionValue.split(separator: " ", omittingEmptySubsequences: true)
        guard fields.count == 3,
              let state = AgentHookState(rawValue: String(fields[0])),
              let stamp = Int(fields[1]), stamp > 0
        else { return nil }
        self.init(paneID: paneID, state: state, stamp: stamp, agent: String(fields[2]))
    }
}

/// The agent state a session's row shows. Approval, input, and an unseen
/// finished turn need the user; working only reports progress.
public enum AgentAttention: Equatable, Sendable {
    case approval(agent: String)
    case input(agent: String)
    case finished(agent: String)
    case working(agent: String)

    public var agent: String {
        switch self {
        case let .approval(agent), let .input(agent), let .finished(agent),
             let .working(agent):
            agent
        }
    }

    /// Whether the user has something to do in the session.
    public var needsUser: Bool {
        if case .working = self {
            return false
        }
        return true
    }

    /// One-word badge title.
    public var title: String {
        switch self {
        case .approval: "Approval"
        case .input: "Input"
        case .finished: "Done"
        case .working: "Working"
        }
    }

    /// Short description for tooltips and accessibility.
    public var label: String {
        let name = Self.displayName(agent)
        return switch self {
        case .approval: "\(name) needs approval"
        case .input: "\(name) is waiting for input"
        case .finished: "\(name) finished"
        case .working: "\(name) is working"
        }
    }

    static func displayName(_ agent: String) -> String {
        switch agent.lowercased() {
        case "agy": "Antigravity"
        case "claude", "claude-code": "Claude"
        case "codex": "Codex"
        case "copilot": "Copilot"
        case "cursor": "Cursor"
        case "droid": "Droid"
        case "gemini": "Gemini"
        case "hermes": "Hermes"
        case "qwen": "Qwen"
        case "opencode": "OpenCode"
        default: agent.isEmpty ? "Agent" : agent.prefix(1).uppercased() + String(agent.dropFirst())
        }
    }
}

/// Exact integer RFC 3339 parser preserving nanosecond precision for Rex
/// `updated_at` timestamps (which use variable fractional digits and timezone
/// offsets such as `.428-06:00` or `.437729-06:00`). Avoids IEEE 754 `Double`
/// rounding at ~1.8e18 ns.
public enum RexTimestampParser {
    public static func nanoseconds(from raw: String) -> Int64? {
        let bytes = Array(raw.utf8)
        // Minimum: YYYY-MM-DDTHH:MM:SSZ (20 bytes)
        guard bytes.count >= 20,
              bytes[4] == UInt8(ascii: "-"),
              bytes[7] == UInt8(ascii: "-"),
              bytes[10] == UInt8(ascii: "T") || bytes[10] == UInt8(ascii: "t") || bytes[10] ==
              UInt8(ascii: " "),
              bytes[13] == UInt8(ascii: ":"),
              bytes[16] == UInt8(ascii: ":")
        else { return nil }

        guard let year = parseDigits(bytes, 0 ..< 4),
              let month = parseDigits(bytes, 5 ..< 7),
              let day = parseDigits(bytes, 8 ..< 10),
              let hour = parseDigits(bytes, 11 ..< 13),
              let minute = parseDigits(bytes, 14 ..< 16),
              let second = parseDigits(bytes, 17 ..< 19),
              (1 ... 12).contains(month),
              (1 ... daysInMonth(year: year, month: month)).contains(day),
              (0 ... 23).contains(hour),
              (0 ... 59).contains(minute),
              (0 ... 60).contains(second)
        else { return nil }

        var idx = 19
        var nanos: Int64 = 0
        if idx < bytes.count, bytes[idx] == UInt8(ascii: ".") {
            idx += 1
            let fracStart = idx
            var scale: Int64 = 100_000_000
            while idx < bytes.count, bytes[idx] >= UInt8(ascii: "0"),
                  bytes[idx] <= UInt8(ascii: "9") {
                if scale > 0 {
                    nanos += Int64(bytes[idx] - UInt8(ascii: "0")) * scale
                    scale /= 10
                }
                idx += 1
            }
            guard idx > fracStart else { return nil }
        }

        let offsetSeconds: Int64
        guard idx < bytes.count else { return nil }
        let tz = bytes[idx]
        if tz == UInt8(ascii: "Z") || tz == UInt8(ascii: "z") {
            guard idx + 1 == bytes.count else { return nil }
            offsetSeconds = 0
        } else if tz == UInt8(ascii: "+") || tz == UInt8(ascii: "-") {
            guard idx + 6 == bytes.count,
                  bytes[idx + 3] == UInt8(ascii: ":"),
                  let tzHour = parseDigits(bytes, (idx + 1) ..< (idx + 3)),
                  let tzMin = parseDigits(bytes, (idx + 4) ..< (idx + 6)),
                  (0 ... 23).contains(tzHour),
                  (0 ... 59).contains(tzMin)
            else { return nil }
            let sign: Int64 = tz == UInt8(ascii: "+") ? 1 : -1
            offsetSeconds = sign * (Int64(tzHour) * 3600 + Int64(tzMin) * 60)
        } else {
            return nil
        }

        let days = daysSinceUnixEpoch(year: year, month: month, day: day)
        let utcSeconds = days * 86_400
            + Int64(hour) * 3600
            + Int64(minute) * 60
            + Int64(min(second, 59))
            - offsetSeconds
        let (nsSeconds, overflow1) = utcSeconds.multipliedReportingOverflow(by: 1_000_000_000)
        guard !overflow1 else { return nil }
        let (total, overflow2) = nsSeconds.addingReportingOverflow(nanos)
        guard !overflow2 else { return nil }
        return total
    }

    private static func parseDigits(_ bytes: [UInt8], _ range: Range<Int>) -> Int? {
        var value = 0
        for idx in range {
            let b = bytes[idx]
            guard b >= UInt8(ascii: "0"), b <= UInt8(ascii: "9") else { return nil }
            value = value * 10 + Int(b - UInt8(ascii: "0"))
        }
        return value
    }

    private static func isLeapYear(_ year: Int) -> Bool {
        (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
    }

    private static func daysInMonth(year: Int, month: Int) -> Int {
        switch month {
        case 1, 3, 5, 7, 8, 10, 12: 31
        case 4, 6, 9, 11: 30
        case 2: isLeapYear(year) ? 29 : 28
        default: 0
        }
    }

    /// Howard Hinnant's civil-from-days inverse (`days_from_civil`), exact for all Gregorian dates.
    private static func daysSinceUnixEpoch(year: Int, month: Int, day: Int) -> Int64 {
        let y = Int64(month <= 2 ? year - 1 : year)
        let era = (y >= 0 ? y : y - 399) / 400
        let yoe = y - era * 400
        let m = Int64(month)
        let doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + Int64(day) - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        return era * 146_097 + doe - 719_468
    }
}

public extension TmuxSessionSummary {
    /// Newest finished-turn stamp across the session's panes.
    var latestAgentDoneStamp: Int? {
        agentPanes.filter { $0.state == .done }.map(\.stamp).max()
    }

    /// The state a session's row shows. A pending approval or question
    /// always shows; a finished turn shows until a stamp at least as new has
    /// been acknowledged by viewing the session; otherwise a working agent.
    func agentAttention(acknowledgedDoneStamp: Int?) -> AgentAttention? {
        if let pane = newest(.approval) {
            return .approval(agent: pane.agent)
        }
        if let pane = newest(.input) {
            return .input(agent: pane.agent)
        }
        if let pane = newest(.done), pane.stamp > (acknowledgedDoneStamp ?? 0) {
            return .finished(agent: pane.agent)
        }
        if let pane = newest(.working) {
            return .working(agent: pane.agent)
        }
        return nil
    }

    /// Identity used to remember acknowledgements. A same-named replacement
    /// session gets a new key, so its finished turns are not hidden.
    func agentAttentionKey(hostID: UUID) -> String {
        [
            hostID.uuidString,
            socketName ?? "default",
            name,
            serverPID ?? "",
            sessionID ?? "",
            createdAt ?? "",
        ].joined(separator: "|")
    }

    private func newest(_ state: AgentHookState) -> TmuxPaneAgentState? {
        agentPanes.filter { $0.state == state }.max { $0.stamp < $1.stamp }
    }
}

public extension BackendTerminalSummary {
    private struct MappedRexStatus {
        var state: AgentHookState
        var stamp: Int64
        var agent: String
    }

    /// Newest finished-turn nanosecond stamp across all panes of a Rex session.
    var latestRexAgentDoneStamp: Int64? {
        mappedRexStatuses.filter { $0.state == .done && $0.stamp > 0 }.map(\.stamp).max()
    }

    /// Summarizes a Rex session's Program Status records using the same
    /// priority as tmux sessions: approval > input > unviewed done > working.
    func rexAgentAttention(acknowledgedDoneStamp: Int64?) -> AgentAttention? {
        guard kind == .rex, rexStatusesByBlock != nil else { return nil }
        let statuses = mappedRexStatuses
        if let record = newest(in: statuses, state: .approval) {
            return .approval(agent: record.agent)
        }
        if let record = newest(in: statuses, state: .input) {
            return .input(agent: record.agent)
        }
        if let record = newest(in: statuses, state: .done),
           record.stamp > 0,
           record.stamp > (acknowledgedDoneStamp ?? 0) {
            return .finished(agent: record.agent)
        }
        if let record = newest(in: statuses, state: .working) {
            return .working(agent: record.agent)
        }
        return nil
    }

    /// Identity used to remember Rex finished-turn acknowledgements.
    func rexAgentAttentionKey(hostID: UUID) -> String {
        "\(hostID.uuidString)|rex|\(address)"
    }

    private var mappedRexStatuses: [MappedRexStatus] {
        guard let byBlock = rexStatusesByBlock else { return [] }
        var mapped: [MappedRexStatus] = []
        for records in byBlock.values {
            for record in records.values {
                guard let state = Self.mapRexState(record) else { continue }
                let stamp = RexTimestampParser.nanoseconds(from: record.updatedAt) ?? 0
                let agent = Self.preferredRexAgent(record)
                mapped.append(MappedRexStatus(state: state, stamp: stamp, agent: agent))
            }
        }
        return mapped
    }

    private static func mapRexState(_ record: RexProgramStatus) -> AgentHookState? {
        switch record.state {
        case "blocked":
            switch record.kind {
            case "permission", "auth": .approval
            default: .input
            }
        case "working":
            .working
        case "done", "error":
            .done
        default:
            nil
        }
    }

    private static func preferredRexAgent(_ record: RexProgramStatus) -> String {
        for candidate in [record.effectiveApp, record.app] {
            if let trimmed = candidate?.trimmingCharacters(in: .whitespacesAndNewlines),
               !trimmed.isEmpty {
                return trimmed
            }
        }
        return ""
    }

    private func newest(in statuses: [MappedRexStatus], state: AgentHookState) -> MappedRexStatus? {
        statuses.filter { $0.state == state }.max { $0.stamp < $1.stamp }
    }
}
