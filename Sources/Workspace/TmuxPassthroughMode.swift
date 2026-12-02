/// The pane-local tmux setting used when Ghosthub creates a pane.
public enum TmuxPassthroughMode: String, CaseIterable, Sendable {
    case inherit, off, on, all
}
