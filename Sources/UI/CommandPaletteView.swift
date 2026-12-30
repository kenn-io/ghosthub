import GhosthubWorkspace
import SwiftUI

public struct CommandPaletteView: View {
    private let commands: [WorkspaceCommandItem]
    private let onSelect: (WorkspaceCommandAction) -> Void

    @Environment(\.dismiss) private var dismiss
    @FocusState private var isQueryFocused: Bool
    @State private var query = ""
    /// The chosen command's ID. Its row can move when the list refreshes.
    @State private var selectedID: String?

    public init(
        commands: [WorkspaceCommandItem],
        onSelect: @escaping (WorkspaceCommandAction) -> Void
    ) {
        self.commands = commands
        self.onSelect = onSelect
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Command Palette")
                .font(.title2.weight(.semibold))

            TextField(
                "Search commands, hosts, projects, or worktrees",
                text: $query
            )
            .textFieldStyle(.roundedBorder)
            .focused($isQueryFocused)
            .workspaceAccessibility(
                WorkspaceAccessibilityModel
                    .commandPaletteSearchDescriptor()
            )
            .onSubmit {
                let commands = filteredCommands
                guard let id = CommandPaletteSelection.resolved(
                    selectedID: selectedID, in: commands.map(\.id)
                ), let command = commands.first(where: { $0.id == id })
                else { return }
                select(command.action)
            }
            .onKeyPress(.downArrow) {
                selectedID = CommandPaletteSelection.moved(
                    from: selectedID,
                    direction: .down,
                    in: filteredCommands.map(\.id)
                )
                return .handled
            }
            .onKeyPress(.upArrow) {
                selectedID = CommandPaletteSelection.moved(
                    from: selectedID,
                    direction: .up,
                    in: filteredCommands.map(\.id)
                )
                return .handled
            }

            if filteredCommands.isEmpty {
                ContentUnavailableView(
                    "No Matching Commands",
                    systemImage: "magnifyingglass",
                    description: Text(
                        "Try a host name, worktree branch,"
                            + " or shortcut intent like"
                            + " 'find' or 'sidebar'."
                    )
                )
                .frame(
                    maxWidth: .infinity,
                    maxHeight: .infinity
                )
            } else {
                ScrollViewReader { proxy in
                    List(filteredCommands) { command in
                        Button {
                            select(command.action)
                        } label: {
                            WorkspaceCommandRow(command: command)
                        }
                        .buttonStyle(.plain)
                        .listRowBackground(
                            selectedID == command.id
                                ? Color.accentColor.opacity(0.2)
                                : Color.clear
                        )
                        .accessibilityElement(children: .ignore)
                        .workspaceAccessibility(
                            WorkspaceAccessibilityModel
                                .descriptor(for: command)
                        )
                        .id(command.id)
                    }
                    .listStyle(.plain)
                    .onChange(of: selectedID) { _, newID in
                        if let newID {
                            withAnimation {
                                proxy.scrollTo(newID, anchor: .center)
                            }
                        }
                    }
                }
            }
        }
        .padding(20)
        .frame(minWidth: 560, minHeight: 420)
        .onAppear {
            isQueryFocused = true
        }
        .onChange(of: query) {
            selectedID = nil
        }
    }

    private var filteredCommands: [WorkspaceCommandItem] {
        CommandPaletteModel.filteredCommands(commands, query: query)
    }

    private func select(_ action: WorkspaceCommandAction) {
        dismiss()
        onSelect(action)
    }
}

private struct WorkspaceCommandRow: View {
    let command: WorkspaceCommandItem

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(command.title)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.primary)

                Text(command.subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }

            Spacer()

            if let shortcut = command.shortcut {
                Text(shortcut.displayText)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.quaternary, in: Capsule())
            }
        }
        .padding(.vertical, 4)
        .contentShape(Rectangle())
    }
}
