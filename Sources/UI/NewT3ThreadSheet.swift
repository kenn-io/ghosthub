import Foundation
import GhosthubWorkspace
import SwiftUI

/// Creates a new T3 Code thread on a host running T3 Code.
struct NewT3ThreadSheet: View {
    static let maximumTitleLength = 160

    struct HostSelectionState: Equatable {
        let selectedHostID: UUID
        let liveHost: HostSummary?
        let availableHosts: [HostSummary]

        var isSelectedHostAvailable: Bool {
            liveHost?.t3Available == true
        }

        var activeProjects: [T3ProjectSummary] {
            guard let liveHost, liveHost.t3Available else { return [] }
            return liveHost.t3Projects
        }
    }

    let allHosts: [HostSummary]
    let isCreating: Bool
    let onCreate: (
        _ host: HostSummary,
        _ projectID: String?,
        _ workspaceRoot: String?,
        _ title: String?
    ) -> Void
    let onCancel: () -> Void

    @State private var selectedHostID: UUID
    @State private var lastKnownHostTitle: String
    @State private var lastKnownHostKind: HostKind
    @State private var selectedProjectID: String?
    @State private var usesCustomFolder: Bool
    @State private var customFolderPath = ""
    @State private var threadTitle = ""
    @FocusState private var focusedField: Field?

    private enum Field: Hashable {
        case folderPath
        case title
    }

    init(
        host: HostSummary,
        hosts: [HostSummary],
        isCreating: Bool = false,
        onCreate: @escaping (
            _ host: HostSummary,
            _ projectID: String?,
            _ workspaceRoot: String?,
            _ title: String?
        ) -> Void,
        onCancel: @escaping () -> Void
    ) {
        allHosts = hosts
        let liveInitialHost = hosts.first(where: { $0.id == host.id })
        self.isCreating = isCreating
        _selectedHostID = State(initialValue: host.id)
        _lastKnownHostTitle = State(
            initialValue: liveInitialHost?.sidebarTitle ?? host.sidebarTitle
        )
        _lastKnownHostKind = State(initialValue: liveInitialHost?.kind ?? host.kind)
        let initialProjects = (liveInitialHost?.t3Available == true ? liveInitialHost?
            .t3Projects : nil) ?? []
        let initialProject = initialProjects.first
        _selectedProjectID = State(initialValue: initialProject?.id)
        _usesCustomFolder = State(initialValue: initialProject == nil)
        self.onCreate = onCreate
        self.onCancel = onCancel
    }

    static func resolveHostSelection(
        selectedHostID: UUID,
        allHosts: [HostSummary]
    ) -> HostSelectionState {
        HostSelectionState(
            selectedHostID: selectedHostID,
            liveHost: allHosts.first(where: { $0.id == selectedHostID }),
            availableHosts: allHosts.filter(\.t3Available)
        )
    }

    static func canCreate(
        hostSelection: HostSelectionState,
        usesCustomFolder: Bool,
        selectedProjectID: String?,
        customFolderPath: String,
        threadTitle: String
    ) -> Bool {
        guard hostSelection.isSelectedHostAvailable else { return false }
        let trimmedTitle = threadTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmedTitle.count <= Self.maximumTitleLength else { return false }
        if usesCustomFolder {
            return !customFolderPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        guard let selectedProjectID else { return false }
        return hostSelection.activeProjects.contains(where: { $0.id == selectedProjectID })
    }

    private var hostSelection: HostSelectionState {
        Self.resolveHostSelection(selectedHostID: selectedHostID, allHosts: allHosts)
    }

    private var selectedHostTitle: String {
        hostSelection.liveHost?.sidebarTitle ?? lastKnownHostTitle
    }

    private var selectedHostKind: HostKind {
        hostSelection.liveHost?.kind ?? lastKnownHostKind
    }

    private var activeProjects: [T3ProjectSummary] {
        hostSelection.activeProjects
    }

    private var selectedProject: T3ProjectSummary? {
        guard !usesCustomFolder, let selectedProjectID else { return nil }
        return activeProjects.first(where: { $0.id == selectedProjectID })
    }

    private var trimmedFolderPath: String {
        customFolderPath.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var trimmedTitle: String {
        threadTitle.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canCreate: Bool {
        Self.canCreate(
            hostSelection: hostSelection,
            usesCustomFolder: usesCustomFolder,
            selectedProjectID: selectedProjectID,
            customFolderPath: customFolderPath,
            threadTitle: threadTitle
        )
    }

    private var inputsDisabled: Bool {
        isCreating || !hostSelection.isSelectedHostAvailable
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("New T3 Code thread")
                    .font(.headline)
                Spacer()
                NativePopupMenuButton(
                    groups: [hostSelection.availableHosts.map { host in
                        NativePopupMenuAction(host.sidebarTitle) {
                            selectHost(host)
                        }
                    }]
                ) {
                    Label(
                        selectedHostTitle,
                        systemImage: selectedHostKind == .selfHost
                            ? "laptopcomputer" : "server.rack"
                    )
                }
                .buttonStyle(.borderless)
                .fixedSize()
                .disabled(isCreating || hostSelection.availableHosts.isEmpty)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)

            Divider()

            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Image(systemName: "folder")
                        .foregroundStyle(.secondary)
                        .frame(width: 16)
                    if activeProjects.isEmpty, usesCustomFolder {
                        TextField(
                            "Folder path on \(selectedHostTitle)",
                            text: $customFolderPath
                        )
                        .textFieldStyle(.plain)
                        .font(.system(size: 14))
                        .focused($focusedField, equals: .folderPath)
                        .onSubmit(create)
                        .disabled(inputsDisabled)
                    } else {
                        NativePopupMenuButton(groups: projectMenuGroups) {
                            HStack(spacing: 6) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(projectButtonTitle)
                                        .lineLimit(1)
                                        .truncationMode(.tail)
                                    if let subtitle = projectButtonSubtitle {
                                        Text(subtitle)
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .fixedSize(horizontal: false, vertical: true)
                                    }
                                }
                                Spacer(minLength: 4)
                                Image(systemName: "chevron.up.chevron.down")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .help(projectButtonSubtitle ?? projectButtonTitle)
                        .buttonStyle(.plain)
                        .disabled(inputsDisabled)
                    }
                }

                if usesCustomFolder, !activeProjects.isEmpty {
                    HStack(spacing: 10) {
                        Color.clear.frame(width: 16, height: 1)
                        TextField(
                            "Folder path on \(selectedHostTitle)",
                            text: $customFolderPath
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 13))
                        .focused($focusedField, equals: .folderPath)
                        .onSubmit(create)
                        .disabled(inputsDisabled)
                    }
                }

                Divider()

                HStack(spacing: 10) {
                    Image(systemName: "bubble.left")
                        .foregroundStyle(.secondary)
                        .frame(width: 16)
                    TextField("Thread title (optional)", text: $threadTitle)
                        .textFieldStyle(.plain)
                        .font(.system(size: 15))
                        .focused($focusedField, equals: .title)
                        .onSubmit(create)
                        .disabled(inputsDisabled)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)

            if let message = validationMessage {
                Text(message)
                    .font(.caption)
                    .foregroundStyle(canCreate ? Color.secondary : Color.red)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 10)
            }

            Divider()

            HStack {
                if isCreating {
                    ProgressView()
                        .controlSize(.small)
                }
                Spacer()
                Button("Cancel", action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button("Create", action: create)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canCreate || isCreating)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
        }
        .frame(width: 500)
        .fixedSize(horizontal: false, vertical: true)
        .background(.regularMaterial)
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        .onAppear {
            reconcileSelectionForRefreshedHosts()
            focusedField = usesCustomFolder ? .folderPath : .title
        }
        .onChange(of: allHosts) { _, _ in
            reconcileSelectionForRefreshedHosts()
        }
    }

    private var projectButtonTitle: String {
        if usesCustomFolder {
            return "Other folder…"
        }
        return selectedProject?.title ?? "Select project"
    }

    private var projectButtonSubtitle: String? {
        guard !usesCustomFolder, let root = selectedProject?.workspaceRoot else {
            return nil
        }
        return Self.projectSubtitle(for: root)
    }

    private var projectMenuGroups: [[NativePopupMenuAction]] {
        let projectActions = activeProjects.map { project in
            NativePopupMenuAction(Self.projectMenuLabel(for: project)) {
                usesCustomFolder = false
                selectedProjectID = project.id
                focusedField = .title
            }
        }
        let otherAction = NativePopupMenuAction("Other folder…") {
            usesCustomFolder = true
            focusedField = .folderPath
        }
        return projectActions.isEmpty ? [[otherAction]] : [projectActions, [otherAction]]
    }

    static func projectMenuLabel(for project: T3ProjectSummary) -> String {
        "\(project.title) — \(project.workspaceRoot)"
    }

    static func projectSubtitle(for workspaceRoot: String) -> String {
        workspaceRoot
    }

    private var validationMessage: String? {
        if !hostSelection.isSelectedHostAvailable {
            if hostSelection.liveHost == nil {
                return "\(selectedHostTitle) is no longer available."
            }
            return "T3 Code is unavailable on \(selectedHostTitle)."
        }
        if trimmedTitle.count > Self.maximumTitleLength {
            return "Use at most \(Self.maximumTitleLength) characters."
        }
        if usesCustomFolder, trimmedFolderPath.isEmpty {
            return activeProjects.isEmpty
                ? "Enter an existing folder path on \(selectedHostTitle) to register in T3 Code."
                : "Enter a folder path on \(selectedHostTitle)."
        }
        if !usesCustomFolder, selectedProject == nil {
            return "The project is no longer in T3 Code on \(selectedHostTitle). Choose another project or folder."
        }
        return nil
    }

    private func selectHost(_ host: HostSummary) {
        selectedHostID = host.id
        lastKnownHostTitle = host.sidebarTitle
        lastKnownHostKind = host.kind
        if let first = host.t3Projects.first {
            selectedProjectID = first.id
            usesCustomFolder = false
            focusedField = .title
        } else {
            selectedProjectID = nil
            usesCustomFolder = true
            focusedField = .folderPath
        }
    }

    private func reconcileSelectionForRefreshedHosts() {
        let selection = hostSelection
        if let liveHost = selection.liveHost {
            lastKnownHostTitle = liveHost.sidebarTitle
            lastKnownHostKind = liveHost.kind
        }
        guard selection.isSelectedHostAvailable else {
            return
        }
        let reconciled = Self.reconciledProjectSelection(
            currentProjectID: selectedProjectID,
            usesCustomFolder: usesCustomFolder,
            customFolderPath: customFolderPath,
            availableProjects: selection.activeProjects
        )
        selectedProjectID = reconciled.projectID
        usesCustomFolder = reconciled.usesCustomFolder
    }

    static func reconciledProjectSelection(
        currentProjectID: String?,
        usesCustomFolder: Bool,
        customFolderPath: String,
        availableProjects: [T3ProjectSummary]
    ) -> (projectID: String?, usesCustomFolder: Bool) {
        if usesCustomFolder {
            return (nil, true)
        }
        // A chosen project that is gone stays chosen, which blocks Create.
        // Another project or folder must not take its place unnoticed.
        let projectID = currentProjectID ?? availableProjects.first?.id
        return (projectID, projectID == nil)
    }

    private func create() {
        guard canCreate,
              !isCreating,
              let host = hostSelection.liveHost,
              host.t3Available
        else {
            return
        }
        onCreate(
            host,
            usesCustomFolder ? nil : selectedProject?.id,
            usesCustomFolder ? trimmedFolderPath : nil,
            trimmedTitle.isEmpty ? nil : trimmedTitle
        )
    }
}
