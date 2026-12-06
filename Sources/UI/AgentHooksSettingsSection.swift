import GhosthubSettings
import SwiftUI

/// One hook entry carrying kwt's marker that kwt did not write.
public struct AgentHookForeignEntry: Decodable, Equatable, Sendable {
    public var event: String
    public var matcher: String?
    public var command: String
    public var managedBy: String?

    public init(
        event: String,
        matcher: String? = nil,
        command: String,
        managedBy: String? = nil
    ) {
        self.event = event
        self.matcher = matcher
        self.command = command
        self.managedBy = managedBy
    }

    private enum CodingKeys: String, CodingKey {
        case event, matcher, command
        case managedBy = "managed_by"
    }
}

/// One agent's hook installation on a host, as reported by
/// `kwt agent-hook status --json`.
public struct AgentHookSetupStatus: Decodable, Equatable, Sendable {
    public var agent: String
    public var displayName: String
    public var available: Bool
    public var installed: Bool
    public var current: Bool
    public var foreign: [AgentHookForeignEntry]

    public var hasForeignHooks: Bool {
        !foreign.isEmpty
    }

    public var foreignOwnerLabel: String {
        var managers: [String] = []
        var hasUnlabeled = false
        var allLegacyGhosthubHelpers = !foreign.isEmpty
        for entry in foreign {
            let manager = entry.managedBy?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if manager.isEmpty {
                hasUnlabeled = true
                if !entry.command.contains("/.ghosthub/helpers/kwt/") {
                    allLegacyGhosthubHelpers = false
                }
            } else {
                allLegacyGhosthubHelpers = false
                if !managers.contains(manager) {
                    managers.append(manager)
                }
            }
        }
        if allLegacyGhosthubHelpers {
            return "Previous Ghosthub version"
        }
        if managers.isEmpty {
            return "Not managed by Ghosthub"
        }
        let joined = managers.joined(separator: ", ")
        return hasUnlabeled
            ? "Managed by \(joined) and another tool"
            : "Managed by \(joined)"
    }

    public init(
        agent: String,
        displayName: String,
        available: Bool,
        installed: Bool,
        current: Bool,
        foreign: [AgentHookForeignEntry] = []
    ) {
        self.agent = agent
        self.displayName = displayName
        self.available = available
        self.installed = installed
        self.current = current
        self.foreign = foreign
    }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        agent = try container.decode(String.self, forKey: .agent)
        displayName = try container.decode(String.self, forKey: .displayName)
        available = try container.decode(Bool.self, forKey: .available)
        installed = try container.decode(Bool.self, forKey: .installed)
        current = try container.decode(Bool.self, forKey: .current)
        foreign = try container
            .decodeIfPresent([AgentHookForeignEntry].self, forKey: .foreign) ?? []
    }

    private enum CodingKeys: String, CodingKey {
        case agent, available, installed, current, foreign
        case displayName = "display_name"
    }
}

/// Installs the kwt hooks that report agent attention for one host.
/// A nil host means this Mac.
struct AgentHooksSettingsSection: View {
    let host: SSHHost?
    /// Changes when the status should load again for the same host, such as
    /// after a connection check approved its host key or sign-in.
    var refreshID = 0
    let load: AgentHookSetup.Operation
    let install: AgentHookSetup.Operation
    let replace: AgentHookSetup.Operation

    @State private var setup = AgentHookSetup()
    @State private var retries = 0

    private var statuses: [AgentHookSetupStatus]? {
        setup.statuses
    }

    private var agents: [AgentHookSetupStatus] {
        (statuses ?? []).filter(\.available)
    }

    private var needsInstall: Bool {
        agents.contains { !$0.current && !$0.hasForeignHooks }
    }

    private var hasForeignHooks: Bool {
        agents.contains(where: \.hasForeignHooks)
    }

    var body: some View {
        settingsSection("Agent Hooks") {
            Text("Edits each agent's user settings on this host.")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)

            if statuses != nil {
                if agents.isEmpty {
                    Text("No supported agents found")
                        .font(.system(size: 12))
                } else {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(agents, id: \.agent) { status in
                            HStack {
                                Text(status.displayName)
                                Spacer()
                                Text(Self.stateLabel(status))
                                    .foregroundStyle(.secondary)
                            }
                            .font(.system(size: 12))
                        }
                    }
                    .accessibilityIdentifier("agent-hook-statuses")
                }
            } else if setup.errorMessage == nil {
                ProgressView()
                    .controlSize(.small)
            }

            if agents.contains(where: { $0.agent == "codex" && $0.installed }) {
                Text("Codex: open /hooks once to trust new hooks.")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            }

            if let errorMessage = setup.errorMessage {
                Text(errorMessage)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)

                if statuses == nil, !setup.isBusy {
                    Button("Retry") { retries += 1 }
                        .accessibilityIdentifier("retry-agent-hooks")
                }
            }

            if hasForeignHooks {
                Text("Replacing overwrites existing kwt hooks managed outside Ghosthub.")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if needsInstall || hasForeignHooks {
                HStack(spacing: 8) {
                    if needsInstall {
                        Button(setup.isInstalling ? "Installing\u{2026}" : "Install Hooks") {
                            Task { await setup.install(host, using: install) }
                        }
                        .disabled(setup.isBusy)
                        .accessibilityIdentifier("install-agent-hooks")
                    }
                    if hasForeignHooks {
                        Button(setup.isReplacing ? "Replacing\u{2026}" : "Replace Hooks") {
                            Task { await setup.install(host, replacing: true, using: replace) }
                        }
                        .disabled(setup.isBusy)
                        .accessibilityIdentifier("replace-agent-hooks")
                    }
                }
            }
        }
        .task(id: LoadRequest(
            connection: AgentHookConnection(host),
            refreshID: refreshID,
            retries: retries
        )) {
            await setup.load(host, using: load)
        }
    }

    private struct LoadRequest: Equatable {
        var connection: AgentHookConnection
        var refreshID: Int
        var retries: Int
    }

    static func stateLabel(_ status: AgentHookSetupStatus) -> String {
        if status.hasForeignHooks {
            return status.installed
                ? "Installed · \(status.foreignOwnerLabel)"
                : status.foreignOwnerLabel
        }
        if status.current {
            return "Installed"
        }
        return status.installed ? "Update available" : "Not installed"
    }
}
