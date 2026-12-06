import AppKit
import GhosthubSettings
import GhosthubWorkspace
import SwiftUI

enum HostSettingsRow: Identifiable {
    case local
    case ssh(SSHHostDraft)

    var sshHost: SSHHostDraft? {
        guard case let .ssh(host) = self else { return nil }
        return host
    }

    var id: String {
        guard let sshHost else { return WorkspaceSidebarOrderStorage.defaultHostOrder }
        return WorkspaceSidebarModel.hostOrderID(configKey: sshHost.configKey)
    }
}

enum HostConnectionField: Hashable {
    case displayName
    case sshAddress

    static func adjacent(
        to field: Self,
        backwards: Bool
    ) -> Self? {
        switch (field, backwards) {
        case (.displayName, false):
            .sshAddress
        case (.sshAddress, true):
            .displayName
        case (.displayName, true), (.sshAddress, false):
            nil
        }
    }
}

struct HostOperationTarget: Equatable, Identifiable, Sendable {
    let operationID: UUID
    let draftID: UUID
    let sshDestination: String
    let platform: HostPlatform
    let compression: Bool
    let forwardAgent: Bool?

    var id: UUID { operationID }

    init(_ draft: SSHHostDraft, operationID: UUID = UUID()) {
        self.operationID = operationID
        draftID = draft.id
        sshDestination = draft.sshDestination
        platform = draft.platform
        compression = draft.compression
        forwardAgent = draft.forwardAgent
    }

    func isCurrent(
        selectedDraftID: UUID?,
        drafts: [SSHHostDraft]
    ) -> Bool {
        guard selectedDraftID == draftID,
              let draft = drafts.first(where: { $0.id == draftID })
        else {
            return false
        }
        return draft.sshDestination == sshDestination
            && draft.platform == platform
            && draft.compression == compression
            && draft.forwardAgent == forwardAgent
    }
}

struct PendingSSHHostTrust: Identifiable {
    let target: HostOperationTarget
    let confirmation: SSHHostKeyConfirmation

    var id: String {
        [
            target.operationID.uuidString,
            confirmation.destination,
            confirmation.algorithm,
            confirmation.fingerprint,
        ].joined(separator: ":")
    }
}

private struct ShellCommandEditor: NSViewRepresentable {
    @Binding var text: String

    func makeCoordinator() -> Coordinator {
        Coordinator(text: $text)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSTextView.scrollableTextView()
        guard let textView = scrollView.documentView as? NSTextView else {
            return scrollView
        }
        textView.delegate = context.coordinator
        textView.string = text
        textView.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        textView.drawsBackground = false
        textView.isRichText = false
        textView.allowsUndo = true
        configureTextChecking(for: textView)
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        guard let textView = scrollView.documentView as? NSTextView else {
            return
        }
        context.coordinator.text = $text
        if textView.string != text {
            textView.string = text
        }
        configureTextChecking(for: textView)
    }

    private func configureTextChecking(for textView: NSTextView) {
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.isContinuousSpellCheckingEnabled = false
        textView.isGrammarCheckingEnabled = false
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var text: Binding<String>

        init(text: Binding<String>) {
            self.text = text
        }

        func textDidChange(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView,
                  text.wrappedValue != textView.string
            else {
                return
            }
            text.wrappedValue = textView.string
        }
    }
}

private struct TmuxLaunchProfileEditorRow: View {
    @Binding var profile: TmuxLaunchProfile
    let profiles: [TmuxLaunchProfile]
    let onRemove: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                TextField("Profile name", text: $profile.name)
                    .textFieldStyle(.roundedBorder)
                    .accessibilityIdentifier(
                        "launch-profile-name-\(profile.id.uuidString)"
                    )
                Button(role: .destructive, action: onRemove) {
                    Image(systemName: "trash")
                }
                .buttonStyle(.borderless)
                .help("Remove Launch Profile")
                .accessibilityLabel("Remove \(profile.name) launch profile")
            }

            ShellCommandEditor(text: $profile.command)
                .frame(minHeight: 58)
                .padding(4)
                .background(.background)
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .overlay {
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(.separator, lineWidth: 1)
                }
                .accessibilityLabel("Command for \(profile.name)")
                .accessibilityIdentifier(
                    "launch-profile-command-\(profile.id.uuidString)"
                )

            if let message = TmuxLaunchProfileValidation.message(
                for: profile,
                in: profiles
            ) {
                Text(message)
                    .font(.system(size: 12))
                    .foregroundStyle(.red)
            }
        }
        .padding(10)
        .background(.quaternary.opacity(0.35))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }
}

public struct HostsSettingsView: View {
    @AppStorage(WorkspaceSidebarOrderStorage.hostKey)
    private var hostOrderRawValue = WorkspaceSidebarOrderStorage.defaultHostOrder
    @FocusState private var focusedConnectionField: HostConnectionField?
    @State private var remoteProjectPath = ""
    @State private var isRegisteringRemoteProject = false
    @State private var remoteProjectMessage: String?
    @State private var pendingSSHHostTrust: PendingSSHHostTrust?
    @State private var pendingSSHHostTrustSurfaceID: UUID?
    @State private var pendingSSHAuthentication: HostOperationTarget?
    @State private var activeSSHReviewID: UUID?
    @State private var sshAuthenticationSucceeded = false
    @State private var isTrustingSSHHost = false
    @State private var hostTrustErrorMessage: String?
    @State private var hostConnectionChecks = 0
    @State private var agentHookSetup = AgentHookSetup()
    @Environment(\.agentHookSetup) private var sharedAgentHookSetup
    @Binding var sshHosts: [SSHHostDraft]
    @Binding var selectedSSHHostDraftID: UUID?
    @Binding var hostProbeResult: HostProbeSummary?
    @Binding var hostProbeErrorMessage: String?
    @Binding var isProbingSSHHost: Bool
    @Binding var isInstallingRemoteKwt: Bool
    @Binding var remoteKwtInstallMessage: String?
    @Binding var tailscalePeers: [TailscalePeer]?
    @Binding var tailscaleError: String?
    @Binding var isLoadingTailscale: Bool
    @Binding var isTailscaleSheetPresented: Bool
    @Binding var isInstallingWindowsKwt: Bool
    let probeSSHHost:
        (UUID, SSHHost) async -> Result<
            HostProbeSummary,
            HostProbeError
        >
    let pendingSSHHostKeyConfirmation:
        (UUID, SSHHost) async -> Result<
            SSHHostKeyReviewRequirement,
            HostProbeError
        >
    let trustSSHHostKey:
        (SSHHostKeyConfirmation, SSHHost) async -> Result<
            SSHHostKeyConfirmation?,
            HostProbeError
        >
    let sshAuthenticationView: (UUID, SSHHost) -> AnyView?
    let isSSHAuthenticationReady:
        (SSHHost) async -> SSHAuthenticationReadiness
    let cancelSSHAuthentication: (UUID) -> Void
    let retainSSHAuthenticationForHandoff: (UUID) -> Void
    let installRemoteKwt:
        (SSHHost) async -> Result<Void, HostProbeError>
    let registerRemoteProject:
        (SSHHost, String) async -> Result<String, HostProbeError>
    let loadTailscalePeers: () async -> TailscalePeerLoadResult
    let installWindowsKwt:
        (SSHHost) async -> Result<Void, HostProbeError>
    let loadAgentHooks: (SSHHost?) async -> Result<[AgentHookSetupStatus], HostProbeError>
    let installAgentHooks: (SSHHost?) async -> Result<[AgentHookSetupStatus], HostProbeError>
    let replaceAgentHooks: (SSHHost?) async -> Result<[AgentHookSetupStatus], HostProbeError>
    /// The hosts as saved, before this window's unsaved edits.
    let savedSSHHosts: [SSHHost]
    /// Starts a new host when the view appears, once.
    @Binding var startsNewHost: Bool

    public init(
        sshHosts: Binding<[SSHHostDraft]>,
        selectedSSHHostDraftID: Binding<UUID?>,
        hostProbeResult: Binding<HostProbeSummary?>,
        hostProbeErrorMessage: Binding<String?>,
        isProbingSSHHost: Binding<Bool>,
        isInstallingRemoteKwt: Binding<Bool>,
        remoteKwtInstallMessage: Binding<String?>,
        tailscalePeers: Binding<[TailscalePeer]?>,
        tailscaleError: Binding<String?>,
        isLoadingTailscale: Binding<Bool>,
        isTailscaleSheetPresented: Binding<Bool>,
        isInstallingWindowsKwt: Binding<Bool>,
        probeSSHHost: @escaping (UUID, SSHHost) async -> Result<
            HostProbeSummary,
            HostProbeError
        >,
        pendingSSHHostKeyConfirmation: @escaping (
            UUID,
            SSHHost
        ) async -> Result<SSHHostKeyReviewRequirement, HostProbeError>,
        trustSSHHostKey: @escaping (
            SSHHostKeyConfirmation,
            SSHHost
        ) async -> Result<SSHHostKeyConfirmation?, HostProbeError>,
        sshAuthenticationView: @escaping (UUID, SSHHost) -> AnyView?,
        isSSHAuthenticationReady: @escaping (
            SSHHost
        ) async -> SSHAuthenticationReadiness,
        cancelSSHAuthentication: @escaping (UUID) -> Void,
        retainSSHAuthenticationForHandoff: @escaping (UUID) -> Void,
        installRemoteKwt: @escaping (
            SSHHost
        ) async -> Result<Void, HostProbeError>,
        registerRemoteProject: @escaping (
            SSHHost,
            String
        ) async -> Result<String, HostProbeError>,
        loadTailscalePeers: @escaping () async -> TailscalePeerLoadResult,
        installWindowsKwt: @escaping (SSHHost) async -> Result<
            Void,
            HostProbeError
        >,
        loadAgentHooks: @escaping (SSHHost?) async -> Result<
            [AgentHookSetupStatus],
            HostProbeError
        > = { _ in .success([]) },
        installAgentHooks: @escaping (SSHHost?) async -> Result<
            [AgentHookSetupStatus],
            HostProbeError
        > = { _ in .success([]) },
        replaceAgentHooks: @escaping (SSHHost?) async -> Result<
            [AgentHookSetupStatus],
            HostProbeError
        > = { _ in .success([]) },
        savedSSHHosts: [SSHHost],
        startsNewHost: Binding<Bool> = .constant(false)
    ) {
        _startsNewHost = startsNewHost
        _sshHosts = sshHosts
        _selectedSSHHostDraftID = selectedSSHHostDraftID
        _hostProbeResult = hostProbeResult
        _hostProbeErrorMessage = hostProbeErrorMessage
        _isProbingSSHHost = isProbingSSHHost
        _isInstallingRemoteKwt = isInstallingRemoteKwt
        _remoteKwtInstallMessage = remoteKwtInstallMessage
        _tailscalePeers = tailscalePeers
        _tailscaleError = tailscaleError
        _isLoadingTailscale = isLoadingTailscale
        _isTailscaleSheetPresented = isTailscaleSheetPresented
        _isInstallingWindowsKwt = isInstallingWindowsKwt
        self.probeSSHHost = probeSSHHost
        self.pendingSSHHostKeyConfirmation =
            pendingSSHHostKeyConfirmation
        self.trustSSHHostKey = trustSSHHostKey
        self.sshAuthenticationView = sshAuthenticationView
        self.isSSHAuthenticationReady = isSSHAuthenticationReady
        self.cancelSSHAuthentication = cancelSSHAuthentication
        self.retainSSHAuthenticationForHandoff =
            retainSSHAuthenticationForHandoff
        self.installRemoteKwt = installRemoteKwt
        self.registerRemoteProject = registerRemoteProject
        self.loadTailscalePeers = loadTailscalePeers
        self.installWindowsKwt = installWindowsKwt
        self.loadAgentHooks = loadAgentHooks
        self.installAgentHooks = installAgentHooks
        self.replaceAgentHooks = replaceAgentHooks
        self.savedSSHHosts = savedSSHHosts
    }

    public var body: some View {
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text("Hosts")
                        .font(.system(size: 13, weight: .semibold))
                    Spacer()
                    Button {
                        requestTailscalePeers()
                    } label: {
                        Label("Tailscale", systemImage: "network")
                            .frame(height: 16)
                    }
                    .help("Import from Tailscale")
                    .disabled(
                        isLoadingTailscale || isTailscaleSheetPresented
                    )
                    Button {
                        addSSHHost()
                    } label: {
                        Image(systemName: "plus")
                            .frame(width: 16, height: 16)
                    }
                    .help("Add Host")
                    Button {
                        removeSelectedSSHHost()
                    } label: {
                        Image(systemName: "minus")
                            .frame(width: 16, height: 16)
                    }
                    .help("Remove Host")
                    .disabled(selectedSSHHostDraft == nil)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)

                List(selection: selectedHostID) {
                    ForEach(orderedHosts) { host in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(host.sshHost?.listDisplayName ?? "Local Mac")
                                .font(.system(
                                    size: 13, weight: .semibold
                                ))
                            Text(host.sshHost?.listSubtitle ?? "This Mac")
                                .font(.system(size: 12))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        .tag(host.id)
                    }
                    .onMove { source, destination in
                        var order = WorkspaceSidebarOrder(rawValue: hostOrderRawValue)
                        order.move(
                            fromOffsets: source, toOffset: destination,
                            within: orderedHosts.map(\.id)
                        )
                        hostOrderRawValue = order.rawValue
                    }
                }
                .frame(minHeight: 300, maxHeight: .infinity)
            }
            .frame(width: 300)
            .frame(maxHeight: .infinity, alignment: .top)

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    settingsSection("Hosts") {
                        Text(
                            "Ghosthub uses kwt, a Git worktree manager, to discover"
                                + " projects and worktrees alongside ordinary tmux"
                                + " sessions. Closing Ghosthub detaches the client"
                                + " and never kills host sessions."
                        )
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)

                        Link(
                            "Learn about kwt at kwt.sh",
                            destination: URL(string: "https://kwt.sh")!
                        )
                        .font(.system(size: 12))
                    }

                    if let draft = selectedSSHHostDraft,
                       let binding = selectedSSHHostDraftBinding() {
                        settingsSection("Connection") {
                            hostSettingField("Display name") {
                                TextField("Office Studio", text: binding.name)
                                    .textFieldStyle(.roundedBorder)
                                    .focused(
                                        $focusedConnectionField,
                                        equals: .displayName
                                    )
                                    .onKeyPress(
                                        .tab,
                                        phases: .down
                                    ) { keyPress in
                                        moveConnectionFocus(
                                            from: .displayName,
                                            backwards:
                                            keyPress.modifiers.contains(.shift)
                                        )
                                    }
                            }

                            hostSettingField("SSH address") {
                                TextField("user@hostname", text: binding.sshDestination)
                                    .textFieldStyle(.roundedBorder)
                                    .focused(
                                        $focusedConnectionField,
                                        equals: .sshAddress
                                    )
                                    .onKeyPress(
                                        .tab,
                                        phases: .down
                                    ) { keyPress in
                                        moveConnectionFocus(
                                            from: .sshAddress,
                                            backwards:
                                            keyPress.modifiers.contains(.shift)
                                        )
                                    }
                            }

                            if draft.platform == .macOS {
                                Text(
                                    "Requires Remote Login enabled on the target Mac: "
                                        + "System Settings > General > Sharing > Remote Login"
                                )
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            }

                            hostSettingField("Platform") {
                                Picker("Platform", selection: binding.platform) {
                                    Text("Linux").tag(HostPlatform.linux)
                                    Text("macOS").tag(HostPlatform.macOS)
                                    Text("Windows (psmux)")
                                        .tag(HostPlatform.windows)
                                }
                                .labelsHidden()
                            }

                            hostSettingField("Agent forwarding") {
                                Picker("Agent forwarding", selection: binding.forwardAgent) {
                                    Text("SSH configuration").tag(Bool?.none)
                                    Text("On").tag(Bool?.some(true))
                                    Text("Off").tag(Bool?.some(false))
                                }
                                .labelsHidden()
                                .help(
                                    "Allow remote sessions to use your local SSH agent. Reopen sessions after saving."
                                )
                                .accessibilityIdentifier("ssh-agent-forwarding")
                            }

                            Toggle("SSH compression", isOn: binding.compression)
                                .help(
                                    "Reduce network traffic. Select Done, then reopen sessions to use the new setting."
                                )
                                .accessibilityIdentifier("ssh-compression")

                            Text(
                                "Ghosthub uses this connection to discover tmux"
                                    + " sessions and keep open attachments alive."
                            )
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                        }

                        settingsSection("Verification") {
                            Text(
                                "Test Connection follows your OpenSSH host-key"
                                    + " policy. For an unseen key, Ghosthub shows"
                                    + " the exact destination and fingerprint for"
                                    + " approval before OpenSSH saves it. A short"
                                    + " hostname or alias is a separate identity."
                            )
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)

                            ViewThatFits(in: .horizontal) {
                                HStack(spacing: 12) {
                                    Button(isProbingSSHHost ? "Testing\u{2026}" :
                                        "Test Connection") {
                                            Task {
                                                await probeHost(draft)
                                            }
                                        }
                                        .disabled(
                                            isHostActionInProgress
                                        )

                                    if hostProbeResult?.host.lastKnownReachable
                                        == true {
                                        Button(remoteKwtButtonTitle) {
                                            Task {
                                                await installKwt(on: draft)
                                            }
                                        }
                                        .disabled(
                                            isHostActionInProgress
                                        )
                                    }

                                    Button("Remove Host", role: .destructive) {
                                        removeSelectedSSHHost()
                                    }
                                    .disabled(sshHosts.isEmpty)
                                }

                                VStack(alignment: .leading, spacing: 12) {
                                    Button(isProbingSSHHost ? "Testing\u{2026}" :
                                        "Test Connection") {
                                            Task {
                                                await probeHost(draft)
                                            }
                                        }
                                        .disabled(
                                            isHostActionInProgress
                                        )

                                    if hostProbeResult?.host.lastKnownReachable
                                        == true {
                                        Button(remoteKwtButtonTitle) {
                                            Task {
                                                await installKwt(on: draft)
                                            }
                                        }
                                        .disabled(
                                            isHostActionInProgress
                                        )
                                    }

                                    Button("Remove Host", role: .destructive) {
                                        removeSelectedSSHHost()
                                    }
                                    .disabled(sshHosts.isEmpty)
                                }
                            }

                            if draft.platform == .windows {
                                Text(
                                    "Installs Ghosthub’s unsigned experimental"
                                        + " AMD64 or ARM64 kwt.exe for this user."
                                )
                                .font(.system(size: 12))
                                .foregroundStyle(.secondary)
                                .fixedSize(
                                    horizontal: false,
                                    vertical: true
                                )
                            }

                            if let hostProbeResult {
                                Text(hostProbeResult.subtitle)
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(hostStatusColor(for: hostProbeResult))

                                if hostProbeResult.dependencySummary != "unknown" {
                                    Text(
                                        "Dependencies: "
                                            + hostProbeResult.dependencySummary
                                    )
                                    .font(.system(size: 12))
                                    .foregroundStyle(.secondary)
                                }

                                if hostProbeResult.featureSummary != "unknown" {
                                    Text(
                                        "Features: "
                                            + hostProbeResult.featureSummary
                                    )
                                    .font(.system(size: 12))
                                    .foregroundStyle(.secondary)
                                }

                                if !hostProbeResult.diagnostics.isEmpty {
                                    VStack(alignment: .leading, spacing: 10) {
                                        ForEach(hostProbeResult.diagnostics) { diagnostic in
                                            VStack(alignment: .leading, spacing: 3) {
                                                Text(diagnostic.summary)
                                                    .font(.system(size: 12, weight: .semibold))
                                                    .foregroundStyle(
                                                        diagnostic.severity == .error
                                                            ? .red
                                                            : .orange
                                                    )
                                                Text(diagnostic.recoverySuggestion)
                                                    .font(.system(size: 12))
                                                    .foregroundStyle(.secondary)
                                                    .fixedSize(horizontal: false, vertical: true)
                                            }
                                        }
                                    }
                                }
                                if let remoteKwtInstallMessage {
                                    Text(remoteKwtInstallMessage)
                                        .font(.system(
                                            size: 12,
                                            weight: .semibold
                                        ))
                                        .foregroundStyle(.green)
                                }
                            } else if hostProbeErrorMessage == nil {
                                Text(
                                    "Test the SSH connection before saving so tmux"
                                        + " discovery and reconnects are ready."
                                )
                                .font(.system(size: 12))
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            }

                            if let hostProbeErrorMessage {
                                Text(hostProbeErrorMessage)
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(.red)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }

                        if draft.platform != .windows,
                           let profilesBinding = selectedLaunchProfilesBinding() {
                            settingsSection("Launch Profiles") {
                                Text(
                                    "Saved commands run as trusted user code only"
                                        + " when you explicitly create a new tmux"
                                        + " session with that profile. Commands are"
                                        + " stored in local Ghosthub settings; do"
                                        + " not put passwords or other secrets here."
                                )
                                .font(.system(size: 12))
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)

                                ForEach(profilesBinding) { $profile in
                                    TmuxLaunchProfileEditorRow(
                                        profile: $profile,
                                        profiles: profilesBinding.wrappedValue,
                                        onRemove: {
                                            removeLaunchProfile(profile.id)
                                        }
                                    )
                                }

                                Button {
                                    addLaunchProfile()
                                } label: {
                                    Label("Add Launch Profile", systemImage: "plus")
                                }
                                .accessibilityIdentifier("add-launch-profile")
                            }
                            .accessibilityIdentifier("launch-profiles-section")
                        }

                        if draft.platform != .windows {
                            if isConnectionConfirmed(draft) {
                                settingsSection("Projects") {
                                    Text(
                                        "Register an existing Git checkout explicitly."
                                            + " Ghosthub does not scan the remote"
                                            + " filesystem or edit kwt configuration."
                                    )
                                    .font(.system(size: 12))
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)

                                    HStack(spacing: 8) {
                                        TextField(
                                            "/path/to/repository or ~/repository",
                                            text: $remoteProjectPath
                                        )
                                        .textFieldStyle(.roundedBorder)

                                        Button(
                                            isRegisteringRemoteProject
                                                ? "Adding\u{2026}"
                                                : "Add Project"
                                        ) {
                                            Task {
                                                await addRemoteProject(on: draft)
                                            }
                                        }
                                        .disabled(
                                            isHostActionInProgress
                                                || !isRemoteProjectPathValid
                                        )
                                    }

                                    if !normalizedRemoteProjectPath.isEmpty,
                                       !isRemoteProjectPathValid {
                                        Text("Enter a path beginning with / or ~.")
                                            .font(.system(size: 12))
                                            .foregroundStyle(.red)
                                    }

                                    if let remoteProjectMessage {
                                        Text(remoteProjectMessage)
                                            .font(.system(
                                                size: 12,
                                                weight: .semibold
                                            ))
                                            .foregroundStyle(.green)
                                    }
                                }
                            } else {
                                settingsSection("Projects") {
                                    Text("Save or test the connection to add a project.")
                                        .font(.system(size: 12))
                                        .foregroundStyle(.secondary)
                                }
                            }

                            if isConnectionConfirmed(draft) {
                                AgentHooksSettingsSection(
                                    host: draft.sshHost,
                                    refreshID: hostConnectionChecks,
                                    load: loadAgentHooks,
                                    install: installAgentHooks,
                                    replace: replaceAgentHooks,
                                    setup: sharedAgentHookSetup ?? agentHookSetup
                                )
                                // A connection check may have approved the host
                                // key or sign-in that an earlier load needed.
                                .onChange(of: hostProbeResult) { _, result in
                                    if result != nil {
                                        hostConnectionChecks += 1
                                    }
                                }
                            } else {
                                settingsSection("Agent Hooks") {
                                    Text("Save or test the connection to see hook status.")
                                        .font(.system(size: 12))
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    } else {
                        settingsSection("Local Mac") {
                            Text(
                                "Ghosthub discovers sessions and projects on this Mac automatically."
                                    + " Drag Local Mac in the host list or sidebar to change its position."
                                    + " This built-in host does not need an SSH connection and cannot be removed."
                            )
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                            .fixedSize(
                                horizontal: false,
                                vertical: true
                            )

                            HStack(spacing: 8) {
                                Button(
                                    "Import from Tailscale"
                                ) {
                                    requestTailscalePeers()
                                }
                                .disabled(
                                    isLoadingTailscale
                                        || isTailscaleSheetPresented
                                )
                                Button(
                                    "Add Host Manually",
                                    action: addSSHHost
                                )
                            }
                        }

                        AgentHooksSettingsSection(
                            host: nil,
                            load: loadAgentHooks,
                            install: installAgentHooks,
                            replace: replaceAgentHooks,
                            setup: sharedAgentHookSetup ?? agentHookSetup
                        )
                    }
                }
                .frame(
                    maxWidth: .infinity,
                    alignment: .topLeading
                )
            }
            .frame(
                maxWidth: .infinity,
                maxHeight: .infinity,
                alignment: .topLeading
            )
        }
        .frame(
            maxWidth: .infinity,
            maxHeight: .infinity,
            alignment: .topLeading
        )
        .onChange(of: selectedSSHHostDraftID) { _, _ in
            remoteProjectPath = ""
            clearSSHHostProbeFeedback()
        }
        .onDisappear {
            cancelSSHHostReviewOperations()
        }
        .sheet(isPresented: $isTailscaleSheetPresented) {
            TailscalePeerPickerSheet(
                peers: tailscalePeers ?? [],
                existingAddresses: Set(
                    sshHosts
                        .map(\.sshDestination)
                ),
                onImport: { selected in
                    importTailscalePeers(selected)
                    isTailscaleSheetPresented = false
                },
                onCancel: {
                    isTailscaleSheetPresented = false
                }
            )
        }
        .sheet(item: $pendingSSHHostTrust, onDismiss: {
            cancelPendingSSHHostTrust()
        }) { pending in
            sshHostTrustSheet(pending)
        }
        .sheet(item: $pendingSSHAuthentication, onDismiss: {
            cancelPendingSSHAuthentication()
        }) { target in
            sshAuthenticationSheet(target)
        }
        .alert(
            "Tailscale Import",
            isPresented: Binding(
                get: { tailscaleError != nil },
                set: {
                    if !$0 {
                        tailscaleError = nil
                    }
                }
            )
        ) {
            Button("OK") { tailscaleError = nil }
        } message: {
            if let error = tailscaleError {
                Text(error)
            }
        }
        .onAppear {
            if startsNewHost {
                startsNewHost = false
                addSSHHost()
            }
        }
    }

    // MARK: - Computed Properties

    private var selectedSSHHostDraftIndex: Int? {
        sshHosts.firstIndex { draft in
            draft.id == selectedSSHHostDraftID
        }
    }

    private var selectedSSHHostDraft: SSHHostDraft? {
        get {
            guard let index = selectedSSHHostDraftIndex else {
                return nil
            }
            return sshHosts[index]
        }
        nonmutating set {
            guard let index = selectedSSHHostDraftIndex,
                  let newValue
            else {
                return
            }
            sshHosts[index] = newValue
        }
    }

    // MARK: - Binding Helpers

    private var selectedHostID: Binding<String?> {
        Binding(
            get: {
                selectedSSHHostDraft.map {
                    WorkspaceSidebarModel.hostOrderID(configKey: $0.configKey)
                } ?? WorkspaceSidebarOrderStorage.defaultHostOrder
            },
            set: { id in
                selectedSSHHostDraftID = sshHosts.first {
                    WorkspaceSidebarModel.hostOrderID(configKey: $0.configKey) == id
                }?.id
            }
        )
    }

    private func selectedSSHHostDraftBinding() -> (
        name: Binding<String>,
        sshDestination: Binding<String>,
        platform: Binding<HostPlatform>,
        compression: Binding<Bool>,
        forwardAgent: Binding<Bool?>
    )? {
        guard let index = selectedSSHHostDraftIndex else {
            return nil
        }

        return (
            name: Binding(
                get: { sshHosts[index].name },
                set: {
                    sshHosts[index].name = $0
                    clearSSHHostProbeFeedback()
                }
            ),
            sshDestination: Binding(
                get: { sshHosts[index].sshDestination },
                set: {
                    sshHosts[index].sshDestination = $0
                    clearSSHHostProbeFeedback()
                }
            ),
            platform: Binding(
                get: { sshHosts[index].platform },
                set: {
                    sshHosts[index].platform = $0
                    clearSSHHostProbeFeedback()
                }
            ),
            compression: Binding(
                get: { sshHosts[index].compression },
                set: {
                    sshHosts[index].compression = $0
                    clearSSHHostProbeFeedback()
                }
            ),
            forwardAgent: Binding(
                get: { sshHosts[index].forwardAgent },
                set: {
                    sshHosts[index].forwardAgent = $0
                    clearSSHHostProbeFeedback()
                }
            )
        )
    }

    private func selectedLaunchProfilesBinding()
        -> Binding<[TmuxLaunchProfile]>? {
        guard let index = selectedSSHHostDraftIndex else { return nil }
        return Binding(
            get: { sshHosts[index].launchProfiles },
            set: { sshHosts[index].launchProfiles = $0 }
        )
    }

    // MARK: - Actions

    private var orderedHosts: [HostSettingsRow] {
        WorkspaceSidebarModel.orderedSettingsHosts(
            sshHosts, hostOrderRawValue: hostOrderRawValue
        )
    }

    private func addSSHHost() {
        applyDraftListState(
            SSHHostDraftListEditor.addingDefaultHost(
                to: sshHosts
            )
        )
        clearSSHHostProbeFeedback()
        Task { @MainActor in
            focusedConnectionField = .displayName
        }
    }

    private func addLaunchProfile() {
        guard let index = selectedSSHHostDraftIndex else { return }
        sshHosts[index].launchProfiles.append(
            TmuxLaunchProfile(name: "New Profile", command: "")
        )
    }

    private func removeLaunchProfile(_ id: UUID) {
        guard let index = selectedSSHHostDraftIndex else { return }
        sshHosts[index].launchProfiles.removeAll { $0.id == id }
    }

    private func removeSelectedSSHHost() {
        applyDraftListState(
            SSHHostDraftListEditor.removingSelectedHost(
                from: orderedHosts.compactMap(\.sshHost),
                selectedDraftID: selectedSSHHostDraftID
            )
        )
        clearSSHHostProbeFeedback()
    }

    private func requestTailscalePeers() {
        isLoadingTailscale = true
        tailscaleError = nil
        Task {
            let result = await loadTailscalePeers()
            switch result {
            case let .success(peers):
                tailscalePeers = peers
                if peers.isEmpty {
                    tailscaleError = "No SSH-capable hosts"
                        + " found on your Tailscale network."
                } else {
                    isTailscaleSheetPresented = true
                }
            case let .failure(message):
                tailscaleError = message
            }
            isLoadingTailscale = false
        }
    }

    private func importTailscalePeers(
        _ peers: [TailscalePeer]
    ) {
        applyDraftListState(
            SSHHostDraftListEditor.importingSSHHosts(
                peers.map {
                    SSHHostDraftImport(tailscalePeer: $0)
                },
                into: sshHosts
            )
        )
        clearSSHHostProbeFeedback()
    }

    private func applyDraftListState(
        _ state: SSHHostDraftListState
    ) {
        hostOrderRawValue = WorkspaceSidebarModel.updatingHostOrder(
            hostOrderRawValue, from: sshHosts, to: state.drafts
        )
        sshHosts = state.drafts
        selectedSSHHostDraftID = state.selectedDraftID
    }

    private func probeHost(
        _ draft: SSHHostDraft
    ) async {
        let target = HostOperationTarget(draft)
        clearSSHHostProbeFeedback()
        activeSSHReviewID = target.id
        isProbingSSHHost = true
        defer {
            if activeSSHReviewID == target.id {
                activeSSHReviewID = nil
                isProbingSSHHost = false
            }
            if pendingSSHHostTrust?.target.id != target.id,
               pendingSSHAuthentication?.id != target.id {
                cancelSSHAuthentication(target.id)
            }
        }

        let result = await withTaskCancellationHandler {
            await probeSSHHost(target.id, draft.sshHost)
        } onCancel: {
            Task { @MainActor in
                cancelSSHAuthentication(target.id)
            }
        }
        guard !Task.isCancelled,
              activeSSHReviewID == target.id,
              target.isCurrent(
                  selectedDraftID: selectedSSHHostDraftID,
                  drafts: sshHosts
              ) else { return }
        switch result {
        case let .success(summary):
            hostProbeResult = summary
            guard let connectionDiagnostic = summary.diagnostics.first(
                where: {
                    $0.code == .sshConnectionFailed
                        || $0.code == .sshAuthenticationFailed
                }
            ) else {
                return
            }
            let trustResult = await withTaskCancellationHandler {
                await pendingSSHHostKeyConfirmation(
                    target.id,
                    draft.sshHost
                )
            } onCancel: {
                Task { @MainActor in
                    cancelSSHAuthentication(target.id)
                }
            }
            guard !Task.isCancelled,
                  activeSSHReviewID == target.id,
                  target.isCurrent(
                      selectedDraftID: selectedSSHHostDraftID,
                      drafts: sshHosts
                  ) else { return }
            switch trustResult {
            case let .success(.confirmation(confirmation)):
                pendingSSHHostTrustSurfaceID = target.id
                pendingSSHHostTrust = PendingSSHHostTrust(
                    target: target,
                    confirmation: confirmation
                )
            case .success(.authenticationRequired):
                beginSSHAuthentication(target)
            case .success(.none):
                if connectionDiagnostic.code == .sshAuthenticationFailed {
                    beginSSHAuthentication(target)
                }
            case let .failure(error):
                hostProbeErrorMessage = error.displayMessage
            }
        case let .failure(error):
            hostProbeErrorMessage = error.displayMessage
        }
    }

    private func trustHostKey(
        _ pending: PendingSSHHostTrust
    ) async {
        guard pending.target.isCurrent(
            selectedDraftID: selectedSSHHostDraftID,
            drafts: sshHosts
        ), let draft = selectedSSHHostDraft else {
            cancelPendingSSHHostTrust()
            return
        }
        isTrustingSSHHost = true
        hostTrustErrorMessage = nil
        defer { isTrustingSSHHost = false }

        let result = await trustSSHHostKey(
            pending.confirmation,
            draft.sshHost
        )
        guard !Task.isCancelled,
              pending.target.isCurrent(
                  selectedDraftID: selectedSSHHostDraftID,
                  drafts: sshHosts
              ), pendingSSHHostTrust?.target.id == pending.target.id
        else {
            cancelSSHAuthentication(pending.target.id)
            return
        }
        switch result {
        case let .success(nextConfirmation):
            if let nextConfirmation {
                pendingSSHHostTrustSurfaceID = pending.target.id
                pendingSSHHostTrust = PendingSSHHostTrust(
                    target: pending.target,
                    confirmation: nextConfirmation
                )
            } else {
                pendingSSHHostTrustSurfaceID = nil
                pendingSSHHostTrust = nil
                beginSSHAuthentication(pending.target)
            }
        case let .failure(error):
            hostTrustErrorMessage = error.displayMessage
        }
    }

    private var remoteKwtButtonTitle: String {
        if isInstallingRemoteKwt || isInstallingWindowsKwt {
            return "Installing\u{2026}"
        }
        if selectedSSHHostDraft?.platform == .windows {
            return "Install Bundled kwt"
        }
        let isMissing = hostProbeResult?.diagnostics.contains {
            $0.code == .missingKwt
        } == true
        return isMissing
            ? "Retry kwt Worktree Helper"
            : "Reinstall kwt Worktree Helper"
    }

    private var isHostActionInProgress: Bool {
        isProbingSSHHost
            || isTrustingSSHHost
            || isInstallingRemoteKwt
            || isInstallingWindowsKwt
            || isRegisteringRemoteProject
    }

    /// Reading hook status and adding a project reach the host over SSH and
    /// record the result for the saved host, so Settings offers them only
    /// for a connection that is saved or that Test Connection just checked,
    /// never for an address that is still being typed.
    private func isConnectionConfirmed(_ draft: SSHHostDraft) -> Bool {
        let connection = AgentHookConnection(draft.sshHost)
        return hostProbeResult != nil
            || savedSSHHosts.contains { AgentHookConnection($0) == connection }
    }

    private var normalizedRemoteProjectPath: String {
        remoteProjectPath.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
    }

    private var isRemoteProjectPathValid: Bool {
        ProjectPath.isValidUserInput(normalizedRemoteProjectPath)
    }

    private func installKwt(on draft: SSHHostDraft) async {
        if draft.platform == .windows {
            clearSSHHostProbeFeedback()
            isInstallingWindowsKwt = true
            defer { isInstallingWindowsKwt = false }

            switch await installWindowsKwt(draft.sshHost) {
            case .success:
                await probeHost(draft)
            case let .failure(error):
                hostProbeErrorMessage = error.displayMessage
            }
            return
        }

        let target = HostOperationTarget(draft)
        hostProbeErrorMessage = nil
        remoteKwtInstallMessage = nil
        isInstallingRemoteKwt = true
        defer { isInstallingRemoteKwt = false }

        let installResult = await installRemoteKwt(draft.sshHost)
        guard target.isCurrent(
            selectedDraftID: selectedSSHHostDraftID,
            drafts: sshHosts
        ) else {
            return
        }
        switch installResult {
        case .success:
            remoteKwtInstallMessage =
                "Ghosthub’s pinned kwt worktree helper is ready on this host."
            let probeResult = await probeSSHHost(target.id, draft.sshHost)
            guard target.isCurrent(
                selectedDraftID: selectedSSHHostDraftID,
                drafts: sshHosts
            ) else {
                cancelSSHAuthentication(target.id)
                return
            }
            switch probeResult {
            case let .success(summary):
                hostProbeResult = summary
            case let .failure(error):
                hostProbeErrorMessage = error.displayMessage
            }
        case let .failure(error):
            hostProbeErrorMessage = error.displayMessage
        }
    }

    private func addRemoteProject(on draft: SSHHostDraft) async {
        let target = HostOperationTarget(draft)
        guard isRemoteProjectPathValid else { return }
        let path = normalizedRemoteProjectPath

        hostProbeErrorMessage = nil
        remoteProjectMessage = nil
        isRegisteringRemoteProject = true
        defer { isRegisteringRemoteProject = false }

        let result = await registerRemoteProject(draft.sshHost, path)
        guard target.isCurrent(
            selectedDraftID: selectedSSHHostDraftID,
            drafts: sshHosts
        ) else {
            return
        }
        switch result {
        case let .success(name):
            remoteProjectPath = ""
            remoteProjectMessage = "\(name) is now available in Ghosthub."
        case let .failure(error):
            hostProbeErrorMessage = error.displayMessage
        }
    }

    private func clearSSHHostProbeFeedback() {
        cancelSSHHostReviewOperations()
        hostProbeResult = nil
        hostProbeErrorMessage = nil
        sshAuthenticationSucceeded = false
        hostTrustErrorMessage = nil
        remoteKwtInstallMessage = nil
        remoteProjectMessage = nil
    }

    private func cancelSSHHostReviewOperations() {
        cancelPendingSSHHostTrust()
        cancelPendingSSHAuthentication()
        if let activeSSHReviewID {
            cancelSSHAuthentication(activeSSHReviewID)
        }
        activeSSHReviewID = nil
        isProbingSSHHost = false
        pendingSSHAuthentication = nil
    }

    // MARK: - View Helpers

    private func sshHostTrustSheet(
        _ pending: PendingSSHHostTrust
    ) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            Label("Trust SSH Host?", systemImage: "lock.shield")
                .font(.system(size: 20, weight: .semibold))

            SSHHostKeyConfirmationDetails(
                confirmation: pending.confirmation
            )

            if let hostTrustErrorMessage {
                Text(hostTrustErrorMessage)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) {
                    cancelPendingSSHHostTrust()
                }
                .disabled(isTrustingSSHHost)
                Button(isTrustingSSHHost ? "Trusting\u{2026}" : "Trust and Continue") {
                    Task { await trustHostKey(pending) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(isTrustingSSHHost)
            }
        }
        .padding(24)
        .frame(width: 520)
        .interactiveDismissDisabled(isTrustingSSHHost)
    }

    private func cancelPendingSSHHostTrust() {
        if let pendingSSHHostTrustSurfaceID {
            cancelSSHAuthentication(pendingSSHHostTrustSurfaceID)
        }
        pendingSSHHostTrustSurfaceID = nil
        pendingSSHHostTrust = nil
    }

    private func sshAuthenticationSheet(
        _ target: HostOperationTarget
    ) -> some View {
        let draft = sshHosts.first { $0.id == target.draftID }
        return VStack(alignment: .leading, spacing: 16) {
            Label(
                "SSH Authentication",
                systemImage: "key"
            )
            .font(.system(size: 20, weight: .semibold))

            Text(
                "Enter the response requested by OpenSSH. Ghosthub keeps it"
                    + " only long enough to complete this connection."
            )
            .font(.system(size: 12))
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)

            if sshAuthenticationSucceeded {
                Label(
                    "Connected successfully",
                    systemImage: "checkmark.circle.fill"
                )
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(.green)
                Text(
                    "Continue to test the remote tools available to Ghosthub."
                )
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            } else if let draft,
                      let authentication = sshAuthenticationView(
                          target.id,
                          draft.sshHost
                      ) {
                authentication
            } else {
                ContentUnavailableView(
                    "SSH Authentication Unavailable",
                    systemImage: "key.slash",
                    description: Text(
                        "Ghosthub could not start OpenSSH authentication."
                    )
                )
            }

            HStack {
                Spacer()
                if sshAuthenticationSucceeded, let draft {
                    Button("Continue") {
                        pendingSSHAuthentication = nil
                        sshAuthenticationSucceeded = false
                        Task { await probeHost(draft) }
                    }
                    .keyboardShortcut(.defaultAction)
                } else {
                    Button("Cancel", role: .cancel) {
                        cancelPendingSSHAuthentication()
                    }
                }
            }
        }
        .padding(24)
        .frame(width: 520)
        .task(id: target.id) {
            await monitorSSHAuthentication(target)
        }
        .interactiveDismissDisabled()
    }

    private func monitorSSHAuthentication(
        _ target: HostOperationTarget
    ) async {
        guard let draft = sshHosts.first(where: {
            $0.id == target.draftID
        }) else { return }
        while !Task.isCancelled,
              pendingSSHAuthentication == target,
              target.isCurrent(
                  selectedDraftID: selectedSSHHostDraftID,
                  drafts: sshHosts
              ) {
            let readiness = await isSSHAuthenticationReady(
                draft.sshHost
            )
            guard !Task.isCancelled,
                  pendingSSHAuthentication == target,
                  target.isCurrent(
                      selectedDraftID: selectedSSHHostDraftID,
                      drafts: sshHosts
                  )
            else { return }
            switch readiness {
            case .pending:
                break
            case .reviewRequired:
                cancelSSHAuthentication(target.id)
                pendingSSHAuthentication = nil
                await probeHost(draft)
                return
            case .connected:
                retainSSHAuthenticationForHandoff(target.id)
                sshAuthenticationSucceeded = true
                return
            }
            try? await Task.sleep(for: .seconds(1))
        }
    }

    private func beginSSHAuthentication(
        _ target: HostOperationTarget
    ) {
        sshAuthenticationSucceeded = false
        pendingSSHAuthentication = target
    }

    private func cancelPendingSSHAuthentication() {
        guard let pendingSSHAuthentication else { return }
        cancelSSHAuthentication(pendingSSHAuthentication.id)
        self.pendingSSHAuthentication = nil
        sshAuthenticationSucceeded = false
    }

    private func hostSettingField<Control: View>(
        _ title: String,
        @ViewBuilder control: () -> Control
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(.secondary)

            control()
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func moveConnectionFocus(
        from field: HostConnectionField,
        backwards: Bool
    ) -> KeyPress.Result {
        guard let adjacent = HostConnectionField.adjacent(
            to: field,
            backwards: backwards
        ) else {
            return .ignored
        }
        focusedConnectionField = adjacent
        return .handled
    }

    private func hostStatusColor(
        for summary: HostProbeSummary
    ) -> Color {
        switch summary.connectionState {
        case .local, .online:
            return .primary
        case .connecting, .reconnecting, .degraded:
            return .orange
        case .offline:
            return .red
        }
    }
}
