import AppKit
import Foundation
import GhosthubTestSupport
import SwiftUI
import Testing
@testable import GhosthubUI
@testable import GhosthubWorkspace

// MARK: - AppKit View Testing Helpers

@MainActor
func hostView<Content: View>(
    _ rootView: Content,
    size: CGSize = CGSize(width: 360, height: 520)
) -> NSHostingView<Content> {
    let hostingView = NSHostingView(rootView: rootView)
    hostingView.frame = NSRect(origin: .zero, size: size)
    hostingView.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    return hostingView
}

@MainActor
func descendants(of view: NSView) -> [NSView] {
    [view] + view.subviews.flatMap(descendants(of:))
}

// MARK: - Workspace Environment Builder

struct WorkspaceEnvironment {
    var snapshot: WorkspaceSnapshot
    var selection: WorkspaceSelection
    var host: HostSummary
    var project: ProjectSummary
    var worktrees: [WorktreeSummary]
}

func makeWorkspaceEnvironment(
    hostConfig: (inout HostSummary) -> Void = { _ in },
    projectConfig: (inout ProjectSummary) -> Void = { _ in },
    worktrees worktreeConfigs: [(inout WorktreeSummary) -> Void] = [
        { $0.name = "main"
            $0.branch = "main" },
    ]
) -> WorkspaceEnvironment {
    var host = HostSummary.fixture()
    hostConfig(&host)

    var project = ProjectSummary.fixture(hostID: host.id)
    projectConfig(&project)

    var worktrees: [WorktreeSummary] = []
    for config in worktreeConfigs {
        var wt = WorktreeSummary.fixture(
            hostID: host.id, projectID: project.id
        )
        config(&wt)
        worktrees.append(wt)
    }

    let snapshot = WorkspaceSnapshot(
        hosts: [host],
        projects: [project],
        worktrees: worktrees
    )
    let selection = WorkspaceSelection(
        selectedHostID: host.id,
        selectedProjectID: project.id,
        selectedWorktreeID: worktrees.first?.id
    )
    return WorkspaceEnvironment(
        snapshot: snapshot,
        selection: selection,
        host: host,
        project: project,
        worktrees: worktrees
    )
}

// MARK: - View Inspection Helpers

@MainActor
func viewDescendants(of view: NSView) -> [NSView] {
    [view] + view.subviews.flatMap(viewDescendants(of:))
}

@MainActor
func viewByAccessibilityID(
    _ identifier: String,
    in view: NSView
) -> NSView? {
    viewDescendants(of: view).first {
        $0.accessibilityIdentifier() == identifier
    }
}

// MARK: - Command Palette Helpers

func makeCommands(
    snapshot: WorkspaceSnapshot? = nil,
    selection: WorkspaceSelection? = nil,
    isWorkspacesRoute: Bool = true,
    isSidebarVisible: Bool = true,
    isSidePanelVisible: Bool = false,
    interfaceAppearance: AppearancePreference = .system,
    supportsSettings: Bool = true
) -> [WorkspaceCommandItem] {
    let bootstrap = WorkspaceBootstrap.preview()
    let snap = snapshot ?? bootstrap.snapshot
    let sel = selection ?? bootstrap.selection
    return CommandPaletteModel.commands(
        in: snap,
        selection: sel,
        isWorkspacesRoute: isWorkspacesRoute,
        isSidebarVisible: isSidebarVisible,
        isSidePanelVisible: isSidePanelVisible,
        interfaceAppearance: interfaceAppearance,
        supportsSettings: supportsSettings
    )
}

func makeHostCommand(
    for host: HostSummary
) throws -> WorkspaceCommandItem {
    let snapshot = WorkspaceSnapshot(
        hosts: [host], projects: [], worktrees: []
    )
    let commands = makeCommands(
        snapshot: snapshot,
        selection: WorkspaceSelection(selectedHostID: host.id)
    )
    return try #require(
        commands.first(where: {
            $0.title == "Select Host: \(host.name)"
        })
    )
}
