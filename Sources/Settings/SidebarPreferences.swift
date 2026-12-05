/// Orders the session list under each sidebar host.
public enum SidebarSessionSort: String, CaseIterable, Identifiable, Sendable {
    /// One drag order across every backend.
    case manual
    case name
    /// tmux, Zellij, Herdr terminals, then Herdr TUI sessions.
    case backend
    /// Agents waiting on the user first, then working, then done.
    case attention

    public var id: Self { self }

    public var title: String {
        switch self {
        case .manual: "Manual"
        case .name: "Name"
        case .backend: "Backend"
        case .attention: "Needs Attention"
        }
    }
}

/// How a session row names its multiplexer.
public enum SidebarBackendLabelStyle: String, CaseIterable, Identifiable, Sendable {
    case chip
    case text
    case dot

    public var id: Self { self }

    public var title: String {
        switch self {
        case .chip: "Chip"
        case .text: "Text"
        case .dot: "Dot"
        }
    }
}

public enum SidebarRowHeight: String, CaseIterable, Identifiable, Sendable {
    case regular
    case compact

    public var id: Self { self }

    public var title: String {
        switch self {
        case .regular: "Regular"
        case .compact: "Compact"
        }
    }
}

/// Which T3 Code threads appear under each host in the sidebar.
public enum SidebarT3ThreadVisibility: String, CaseIterable, Identifiable, Sendable {
    /// Only threads explicitly watched in Ghosthub.
    case watchedOnly
    /// All active (unsettled, snoozed, working, or needs-input) threads plus watched threads.
    case activeAndWatched

    public var id: Self { self }

    public var title: String {
        switch self {
        case .watchedOnly: "Watched only"
        case .activeAndWatched: "Active & watched"
        }
    }
}

public struct SidebarPreferences: Equatable, Sendable {
    public var sessionSort: SidebarSessionSort
    public var backendLabelStyle: SidebarBackendLabelStyle
    public var rowHeight: SidebarRowHeight
    /// Nest registered projects and directories under a registered folder
    /// that contains them. Off lists every registration at the top level.
    public var groupsProjectsByFolder: Bool
    public var t3ThreadVisibility: SidebarT3ThreadVisibility

    public init(
        sessionSort: SidebarSessionSort = .manual,
        backendLabelStyle: SidebarBackendLabelStyle = .chip,
        rowHeight: SidebarRowHeight = .regular,
        groupsProjectsByFolder: Bool = false,
        t3ThreadVisibility: SidebarT3ThreadVisibility = .watchedOnly
    ) {
        self.sessionSort = sessionSort
        self.backendLabelStyle = backendLabelStyle
        self.rowHeight = rowHeight
        self.groupsProjectsByFolder = groupsProjectsByFolder
        self.t3ThreadVisibility = t3ThreadVisibility
    }
}
