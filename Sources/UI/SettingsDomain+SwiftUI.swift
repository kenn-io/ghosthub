import GhosthubSettings

extension SettingsDomain {
    var systemImageName: String {
        switch self {
        case .appearance:
            return "paintbrush"
        case .sidebar:
            return "sidebar.left"
        case .terminal:
            return "cursorarrow.motionlines"
        case .t3Code:
            return "bubble.left.and.text.bubble.right"
        case .keyboard:
            return "keyboard"
        case .worktrees:
            return "arrow.triangle.branch"
        case .agents:
            return "bell.badge"
        case .privacy:
            return "hand.raised"
        case .hosts:
            return "desktopcomputer"
        case .integrations:
            return "puzzlepiece.extension"
        }
    }
}
