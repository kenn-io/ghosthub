import Foundation

/// A multiplexer that leaves pane layout to its client app and offers one
/// terminal at a time to attach to. Ghosthub lists those terminals per host
/// and attaches each one to its own surface. The backend owns creation,
/// lifetime, and layout.
public enum BackendTerminalKind: String, Codable, CaseIterable, Hashable, Sendable {
    /// A live terminal of the Herdr desktop app's core, from `herdr-core ls`.
    case herdrCore = "core"
    /// A session on a Rex server, from `kwt rex ls`.
    case rex
}

/// One OSC 7501 Program Status record reported for a Rex terminal block.
public struct RexProgramStatus: Codable, Equatable, Hashable, Sendable {
    public var state: String
    public var kind: String?
    public var app: String?
    public var effectiveApp: String?
    public var title: String?
    public var message: String?
    public var updatedAt: String

    public init(
        state: String,
        kind: String? = nil,
        app: String? = nil,
        effectiveApp: String? = nil,
        title: String? = nil,
        message: String? = nil,
        updatedAt: String = ""
    ) {
        self.state = state
        self.kind = kind
        self.app = app
        self.effectiveApp = effectiveApp
        self.title = title
        self.message = message
        self.updatedAt = updatedAt
    }

    enum CodingKeys: String, CodingKey {
        case state
        case kind
        case app
        case effectiveApp = "effective_app"
        case title
        case message = "msg"
        case updatedAt = "updated_at"
    }
}

public struct BackendTerminalSummary: Codable, Equatable, Hashable, Sendable {
    public var kind: BackendTerminalKind
    /// The backend's identity for the row on its host: a Herdr Core address
    /// such as `t7` or `tab:...`, or a Rex session ID (`session:...`).
    public var address: String
    /// Display text; never identity.
    public var title: String
    /// Secondary display text, such as window count or where the terminal sits
    /// in the backend's own layout.
    public var detail: String?
    /// For Rex session rows, the window IDs belonging to this session, used to
    /// migrate saved 0.14 `window:` selections and manual sidebar ordering.
    public var rexWindowIDs: [String]
    /// For Rex session rows, a complete status read mapping each pane block ID
    /// to its OSC 7501 Program Status records (`""` for the root record).
    /// Non-nil empty dictionary means the server supports Program Status and
    /// reported zero records (or the session is windowless); nil means status
    /// is unavailable or not applicable.
    public var rexStatusesByBlock: [String: [String: RexProgramStatus]]?

    public init(
        kind: BackendTerminalKind,
        address: String,
        title: String? = nil,
        detail: String? = nil,
        rexWindowIDs: [String] = [],
        rexStatusesByBlock: [String: [String: RexProgramStatus]]? = nil
    ) {
        self.kind = kind
        self.address = address
        let trimmed = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.title = trimmed.flatMap { $0.isEmpty ? nil : $0 } ?? address
        self.detail = detail
        self.rexWindowIDs = rexWindowIDs
        self.rexStatusesByBlock = rexStatusesByBlock
    }

    enum CodingKeys: String, CodingKey {
        case kind
        case address
        case title
        case detail
        case rexWindowIDs
        case rexStatusesByBlock
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        kind = try container.decode(BackendTerminalKind.self, forKey: .kind)
        address = try container.decode(String.self, forKey: .address)
        title = try container.decode(String.self, forKey: .title)
        detail = try container.decodeIfPresent(String.self, forKey: .detail)
        rexWindowIDs = try container.decodeIfPresent([String].self, forKey: .rexWindowIDs) ?? []
        rexStatusesByBlock = try container.decodeIfPresent(
            [String: [String: RexProgramStatus]].self,
            forKey: .rexStatusesByBlock
        )
    }

    public func matches(_ selection: WorkspaceBackendTerminalSelection) -> Bool {
        kind == selection.kind && address == selection.address
    }
}

public struct WorkspaceBackendTerminalSelection:
    Equatable, Hashable, Identifiable, Sendable {
    public var hostID: UUID
    public var kind: BackendTerminalKind
    public var address: String

    public init(hostID: UUID, kind: BackendTerminalKind, address: String) {
        self.hostID = hostID
        self.kind = kind
        self.address = address
    }

    public var id: String {
        "\(kind.rawValue):\(hostID.uuidString):\(address)"
    }

    /// True for a window/session view of panes: a Rex session or a Herdr
    /// desktop tab. Anything else is one terminal.
    public var showsWindow: Bool {
        kind == .rex || kind == .herdrCore && Self.isHerdrCoreTabAddress(address)
    }

    /// `tab:` and a Herdr desktop tab ID of letters, digits, `_`, and `-`,
    /// not starting with `-`.
    public static func isHerdrCoreTabAddress(_ value: String) -> Bool {
        value.range(of: "^tab:[0-9A-Za-z_][0-9A-Za-z_-]*$", options: .regularExpression) != nil
    }
}
