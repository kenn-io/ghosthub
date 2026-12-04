import AppKit
import GhosthubTerminalSupport
import GhosthubUI
import SwiftUI

/// A Rex session's window strip and active window panes once its first view
/// has arrived (or a strip-free Herdr desktop tab); until then, or after the
/// connection is lost, the usual opening and recovery states.
struct RexWindowContentView: View {
    var presentation: RexWindowPresentation?
    var fallback: BorrowedSessionView
    var defersTerminalResize: Bool
    @Binding var closeRequest: RexPaneCloseRequest?
    var onConfirmClose: (RexPaneCloseRequest) -> Void
    @State private var closingWindowTab: RexWindowPresentation.WindowTab?
    @State private var renamingWindowTab: RexWindowPresentation.WindowTab?
    @Environment(\.terminalBackgroundAppearance) private var backgroundAppearance

    var body: some View {
        Group {
            if let presentation {
                ObservedPresentationBody(
                    presentation: presentation,
                    fallback: fallback,
                    defersTerminalResize: defersTerminalResize,
                    backgroundAppearance: backgroundAppearance,
                    onRequestRenameWindow: { renamingWindowTab = $0 },
                    onRequestCloseWindow: { closingWindowTab = $0 }
                )
            } else {
                fallback
            }
        }
        .confirmationDialog(
            closeRequest.map { "Close \($0.title)?" } ?? "",
            isPresented: Binding(
                get: { closeRequest != nil },
                set: {
                    if !$0 {
                        closeRequest = nil
                    }
                }
            ),
            titleVisibility: .visible,
            presenting: closeRequest
        ) { request in
            Button("Close Pane", role: .destructive) {
                onConfirmClose(request)
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Rex ends the program running in this pane.")
        }
        .confirmationDialog(
            closingWindowTab.map { "Close \($0.title)?" } ?? "",
            isPresented: Binding(
                get: { closingWindowTab != nil },
                set: {
                    if !$0 {
                        closingWindowTab = nil
                    }
                }
            ),
            titleVisibility: .visible,
            presenting: closingWindowTab
        ) { tab in
            Button("Close Window", role: .destructive) {
                closingWindowTab = nil
                presentation?.closeWindow(tab.id)
            }
            Button("Cancel", role: .cancel) {
                closingWindowTab = nil
            }
        } message: { _ in
            Text("Rex ends the programs running in this window.")
        }
        .sheet(item: $renamingWindowTab) { tab in
            RenameRexLabelSheet(
                heading: "Rename Rex window",
                placeholder: "Window label",
                currentLabel: tab.rawLabel,
                accessibilityIdentifier: "rename-rex-window-label",
                onRename: { label in
                    guard let presentation else { throw CancellationError() }
                    try await presentation.renameWindow(tab.id, to: label)
                },
                onDismiss: { renamingWindowTab = nil }
            )
        }
    }

    private struct ObservedPresentationBody: View {
        @ObservedObject var presentation: RexWindowPresentation
        var fallback: BorrowedSessionView
        var defersTerminalResize: Bool
        var backgroundAppearance: TerminalBackgroundAppearance
        var onRequestRenameWindow: (RexWindowPresentation.WindowTab) -> Void
        var onRequestCloseWindow: (RexWindowPresentation.WindowTab) -> Void

        var body: some View {
            Group {
                if presentation.hasReceivedView {
                    VStack(spacing: 0) {
                        if presentation.isRexSession {
                            windowTabStrip
                        }
                        if presentation.hasPaneLayout {
                            // A new presentation brings a new container; its own
                            // identity makes SwiftUI show it instead of the old one.
                            SplitContainer(
                                container: presentation.container,
                                defersResize: defersTerminalResize
                            )
                            .id(ObjectIdentifier(presentation.container))
                            .padding(6)
                            .background(WorkspaceSurfaceColor.chrome(backgroundAppearance))
                        } else if presentation.isRexSession {
                            emptySessionView
                        }
                    }
                } else {
                    fallback
                }
            }
            .alert(
                "Couldn't create Rex window",
                isPresented: Binding(
                    get: { presentation.actionFailureMessage != nil },
                    set: {
                        if !$0 {
                            presentation.clearActionFailure()
                        }
                    }
                )
            ) {
                Button("OK", role: .cancel) {
                    presentation.clearActionFailure()
                }
            } message: {
                Text(presentation.actionFailureMessage ?? "")
            }
        }

        private var windowTabStrip: some View {
            HStack(spacing: 4) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(presentation.windows) { tab in
                            Button {
                                presentation.focusWindow(tab.id)
                            } label: {
                                Text(tab.title)
                                    .font(.system(
                                        size: 12,
                                        weight: tab.isActive ? .semibold : .regular
                                    ))
                                    .lineLimit(1)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 4)
                                    .background(
                                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                                            .fill(
                                                tab.isActive
                                                    ? Color.primary.opacity(0.12)
                                                    : Color.clear
                                            )
                                    )
                                    .foregroundStyle(tab.isActive ? .primary : .secondary)
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(tab.isActive ? .isSelected : [])
                            .accessibilityIdentifier("rex-window-tab-\(tab.id)")
                            .contextMenu {
                                Button("Rename Window…") {
                                    onRequestRenameWindow(tab)
                                }
                                Button("Close Window…", role: .destructive) {
                                    onRequestCloseWindow(tab)
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 6)
                }
                Spacer(minLength: 0)
                Button {
                    presentation.newWindow()
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 11, weight: .medium))
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("New Rex Window")
                .accessibilityLabel("New Rex Window")
                .accessibilityIdentifier("rex-new-window-tab-button")
                .padding(.trailing, 6)
            }
            .frame(height: 30)
            .background(WorkspaceSurfaceColor.chrome(backgroundAppearance))
            .overlay(alignment: .bottom) {
                Divider()
            }
        }

        private var emptySessionView: some View {
            VStack(spacing: 12) {
                Text("No windows")
                    .font(.headline)
                    .foregroundStyle(.secondary)
                Button("New Rex Window") {
                    presentation.newWindow()
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("rex-empty-new-window-button")
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(WorkspaceSurfaceColor.chrome(backgroundAppearance))
        }
    }

    private struct SplitContainer: NSViewRepresentable {
        let container: TerminalSplitContainerView
        let defersResize: Bool

        func makeNSView(context _: Context) -> TerminalSplitContainerView {
            container.defersContentResize = defersResize
            return container
        }

        func updateNSView(_ view: TerminalSplitContainerView, context _: Context) {
            view.defersContentResize = defersResize
        }
    }
}
