import Foundation
import GhosthubWorkspace
import SwiftUI

/// Creates a new T3 Code thread on a host running T3 Code.
struct NewT3ThreadSheet: View {
    static let maximumTitleLength = 160

    let hosts: [HostSummary]
    let isCreating: Bool
    let onCreate: (
        _ host: HostSummary,
        _ projectID: String?,
        _ workspaceRoot: String?,
        _ title: String?
    ) -> Void
    let onCancel: () -> Void

    @State private var selectedHost: HostSummary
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
        let availableHosts = hosts.filter(\.t3Available)
        let initialHost = availableHosts.first(where: { $0.id == host.id })
            ?? availableHosts.first
            ?? host
        self.hosts = availableHosts.isEmpty ? [initialHost] : availableHosts
        self.isCreating = isCreating
        _selectedHost = State(initialValue: initialHost)
        let initialProject = initialHost.t3Projects.first
        _selectedProjectID = State(initialValue: initialProject?.id)
        _usesCustomFolder = State(initialValue: initialProject == nil)
        self.onCreate = onCreate
        self.onCancel = onCancel
    }

    private var selectedProject: T3ProjectSummary? {
        guard !usesCustomFolder, let selectedProjectID else { return nil }
        return selectedHost.t3Projects.first(where: { $0.id == selectedProjectID })
    }

    private var trimmedFolderPath: String {
        customFolderPath.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var trimmedTitle: String {
        threadTitle.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canCreate: Bool {
        guard selectedHost.t3Available, trimmedTitle.count <= Self.maximumTitleLength else {
            return false
        }
        if usesCustomFolder {
            return !trimmedFolderPath.isEmpty
        }
        return selectedProject != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("New T3 Code thread")
                    .font(.headline)
                Spacer()
                NativePopupMenuButton(
                    groups: [hosts.map { host in
                        NativePopupMenuAction(host.sidebarTitle) {
                            selectHost(host)
                        }
                    }]
                ) {
                    Label(
                        selectedHost.sidebarTitle,
                        systemImage: selectedHost.kind == .selfHost
                            ? "laptopcomputer" : "server.rack"
                    )
                }
                .buttonStyle(.borderless)
                .fixedSize()
                .disabled(isCreating)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 12)

            Divider()

            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Image(systemName: "folder")
                        .foregroundStyle(.secondary)
                        .frame(width: 16)
                    if selectedHost.t3Projects.isEmpty {
                        TextField(
                            "Folder path on \(selectedHost.sidebarTitle)",
                            text: $customFolderPath
                        )
                        .textFieldStyle(.plain)
                        .font(.system(size: 14))
                        .focused($focusedField, equals: .folderPath)
                        .onSubmit(create)
                        .disabled(isCreating)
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
                        .disabled(isCreating)
                    }
                }

                if usesCustomFolder, !selectedHost.t3Projects.isEmpty {
                    HStack(spacing: 10) {
                        Color.clear.frame(width: 16, height: 1)
                        TextField(
                            "Folder path on \(selectedHost.sidebarTitle)",
                            text: $customFolderPath
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 13))
                        .focused($focusedField, equals: .folderPath)
                        .onSubmit(create)
                        .disabled(isCreating)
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
                        .disabled(isCreating)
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
            focusedField = usesCustomFolder ? .folderPath : .title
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
        let projectActions = selectedHost.t3Projects.map { project in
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
        return [projectActions, [otherAction]]
    }

    static func projectMenuLabel(for project: T3ProjectSummary) -> String {
        "\(project.title) — \(project.workspaceRoot)"
    }

    static func projectSubtitle(for workspaceRoot: String) -> String {
        workspaceRoot
    }

    private var validationMessage: String? {
        if trimmedTitle.count > Self.maximumTitleLength {
            return "Use at most \(Self.maximumTitleLength) characters."
        }
        if usesCustomFolder, trimmedFolderPath.isEmpty {
            return selectedHost.t3Projects.isEmpty
                ? "Enter an existing folder path on \(selectedHost.sidebarTitle) to register in T3 Code."
                : "Enter a folder path on \(selectedHost.sidebarTitle)."
        }
        return nil
    }

    private func selectHost(_ host: HostSummary) {
        selectedHost = host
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

    private func create() {
        guard canCreate, !isCreating else { return }
        onCreate(
            selectedHost,
            usesCustomFolder ? nil : selectedProject?.id,
            usesCustomFolder ? trimmedFolderPath : nil,
            trimmedTitle.isEmpty ? nil : trimmedTitle
        )
    }
}
