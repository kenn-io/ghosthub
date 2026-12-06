import GhosthubSettings
import GhosthubWorkspace
import Observation
import SwiftUI

extension EnvironmentValues {
    @Entry var agentHookSetup: AgentHookSetup?
}

/// The connection fields that decide which machine an agent hook status
/// describes. Renaming a host does not change it. A nil host means this Mac.
struct AgentHookConnection: Hashable {
    var configKey: String?
    var destination: String?
    var platform: HostPlatform?
    var compression: Bool?
    var forwardAgent: Bool?

    init(_ host: SSHHost?) {
        configKey = host?.configKey
        destination = host?.sshDestination
        platform = host?.platform
        compression = host?.compression
        forwardAgent = host?.forwardAgent
    }
}

/// Agent hook status for the host Settings shows. Settings keeps one
/// section while the person switches hosts, so a load or install that
/// finishes after a switch must not change what the new host shows.
@MainActor
@Observable
final class AgentHookSetup {
    typealias Operation = (SSHHost?) async -> Result<[AgentHookSetupStatus], HostProbeError>

    private enum Activity: Equatable {
        case installing
        case replacing
    }

    private(set) var statuses: [AgentHookSetupStatus]?
    private(set) var errorMessage: String?
    private var shown: AgentHookConnection?
    private var activeOperations: [AgentHookConnection: Activity] = [:]
    /// Counts installs whose result was shown. A load that was running
    /// when one finished may have read the host before the install.
    private var shownInstalls = 0

    /// Whether the host Settings shows is running an install or replace now.
    var isBusy: Bool {
        guard let shown else { return false }
        return activeOperations[shown] != nil
    }

    /// Whether the host Settings shows is installing hooks now.
    var isInstalling: Bool {
        guard let shown else { return false }
        return activeOperations[shown] == .installing
    }

    /// Whether the host Settings shows is replacing foreign hooks now.
    var isReplacing: Bool {
        guard let shown else { return false }
        return activeOperations[shown] == .replacing
    }

    /// Shows `host` and loads its status. Run it from a task that is
    /// cancelled when the host or its connection changes.
    func load(_ host: SSHHost?, using load: Operation) async {
        let connection = AgentHookConnection(host)
        let installsBefore = shownInstalls
        shown = connection
        statuses = nil
        errorMessage = nil
        let result = await load(host)
        guard !Task.isCancelled,
              shown == connection,
              shownInstalls == installsBefore
        else { return }
        apply(result)
    }

    /// Installs or replaces hooks on `host`. The operation finishes even if
    /// the person moves to another host, but then its result is not shown.
    /// Overlapping mutations on the same host are ignored.
    func install(
        _ host: SSHHost?,
        replacing: Bool = false,
        using install: Operation
    ) async {
        let connection = AgentHookConnection(host)
        guard activeOperations[connection] == nil else { return }
        activeOperations[connection] = replacing ? .replacing : .installing
        if shown == connection {
            errorMessage = nil
        }
        let result = await install(host)
        activeOperations.removeValue(forKey: connection)
        guard shown == connection else { return }
        apply(result)
        shownInstalls += 1
    }

    private func apply(_ result: Result<[AgentHookSetupStatus], HostProbeError>) {
        switch result {
        case let .success(loaded):
            statuses = loaded
        case let .failure(error):
            errorMessage = error.displayMessage
        }
    }
}
