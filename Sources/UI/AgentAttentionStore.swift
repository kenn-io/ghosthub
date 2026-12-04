import Combine
import Foundation
import GhosthubWorkspace

/// Remembers which finished agent turns the user has already seen, so the
/// attention dot clears once a session has been viewed and stays cleared
/// across launches. Pending approvals and questions are never acknowledged;
/// they show until the agent moves on.
///
/// tmux stamps are Unix seconds (`agentAttentionAcknowledgementsV1`) and Rex
/// Program Status stamps are Unix nanoseconds (`rexAgentAttentionAcknowledgementsV1`),
/// kept in separate bounded maps so mixed-unit eviction cannot drop tmux
/// entries ahead of Rex entries.
@MainActor
public final class AgentAttentionStore: ObservableObject {
    public static let shared = AgentAttentionStore()
    static let preferenceKey = "agentAttentionAcknowledgementsV1"
    static let rexPreferenceKey = "rexAgentAttentionAcknowledgementsV1"
    /// Bounds stored acknowledgements per backend; the oldest stamps are dropped first.
    static let capacity = 512

    @Published public private(set) var acknowledgedDoneStamps: [String: Int]
    @Published public private(set) var acknowledgedRexDoneStamps: [String: Int64]
    private let defaults: UserDefaults

    public init(userDefaults: UserDefaults = .standard) {
        defaults = userDefaults
        acknowledgedDoneStamps = (userDefaults.dictionary(forKey: Self.preferenceKey)
            as? [String: Int]) ?? [:]
        if let raw = userDefaults.dictionary(forKey: Self.rexPreferenceKey) {
            acknowledgedRexDoneStamps = raw.reduce(into: [:]) { result, entry in
                if let value = entry.value as? Int64 {
                    result[entry.key] = value
                } else if let number = entry.value as? NSNumber {
                    result[entry.key] = number.int64Value
                }
            }
        } else {
            acknowledgedRexDoneStamps = [:]
        }
    }

    /// Attention for every discovered tmux or Rex session that needs it, keyed
    /// by `endpointKey(hostID:name:socketName:)` for tmux and
    /// `rexEndpointKey(hostID:sessionID:)` for Rex.
    public func attentionByEndpoint(
        in snapshot: WorkspaceSnapshot
    ) -> [String: AgentAttention] {
        snapshot.hosts.reduce(into: [:]) { result, host in
            for session in host.tmuxSessions where !session.agentPanes.isEmpty {
                guard let attention = session.agentAttention(
                    acknowledgedDoneStamp: acknowledgedDoneStamps[
                        session.agentAttentionKey(hostID: host.id)
                    ]
                ) else { continue }
                result[Self.endpointKey(
                    hostID: host.id,
                    name: session.name,
                    socketName: session.socketName
                )] = attention
            }
            for terminal in host.backendTerminals where terminal.kind == .rex {
                guard let attention = terminal.rexAgentAttention(
                    acknowledgedDoneStamp: acknowledgedRexDoneStamps[
                        terminal.rexAgentAttentionKey(hostID: host.id)
                    ]
                ) else { continue }
                result[Self.rexEndpointKey(
                    hostID: host.id,
                    sessionID: terminal.address
                )] = attention
            }
        }
    }

    /// Whether the tmux session reports a finished turn the user has not seen.
    public func hasUnacknowledgedDone(_ session: TmuxSessionSummary, hostID: UUID) -> Bool {
        guard let stamp = session.latestAgentDoneStamp else { return false }
        return (acknowledgedDoneStamps[session.agentAttentionKey(hostID: hostID)] ?? 0) < stamp
    }

    /// Records that the user has seen every finished turn currently
    /// reported for the tmux session.
    public func acknowledge(_ session: TmuxSessionSummary, hostID: UUID) {
        guard hasUnacknowledgedDone(session, hostID: hostID),
              let stamp = session.latestAgentDoneStamp
        else { return }
        let key = session.agentAttentionKey(hostID: hostID)
        var updated = acknowledgedDoneStamps
        updated[key] = stamp
        if updated.count > Self.capacity {
            for (oldKey, _) in updated.sorted(by: { $0.value < $1.value })
                .prefix(updated.count - Self.capacity) {
                updated[oldKey] = nil
            }
        }
        acknowledgedDoneStamps = updated
        defaults.set(updated, forKey: Self.preferenceKey)
    }

    /// Whether the Rex session reports a finished turn the user has not seen.
    public func hasUnacknowledgedDone(_ terminal: BackendTerminalSummary, hostID: UUID) -> Bool {
        guard terminal.kind == .rex,
              let stamp = terminal.latestRexAgentDoneStamp
        else { return false }
        return (acknowledgedRexDoneStamps[terminal.rexAgentAttentionKey(hostID: hostID)] ?? 0) <
            stamp
    }

    /// Records that the user has seen every finished turn currently
    /// reported for the Rex session.
    public func acknowledge(_ terminal: BackendTerminalSummary, hostID: UUID) {
        guard hasUnacknowledgedDone(terminal, hostID: hostID),
              let stamp = terminal.latestRexAgentDoneStamp
        else { return }
        let key = terminal.rexAgentAttentionKey(hostID: hostID)
        var updated = acknowledgedRexDoneStamps
        updated[key] = stamp
        if updated.count > Self.capacity {
            for (oldKey, _) in updated.sorted(by: { $0.value < $1.value })
                .prefix(updated.count - Self.capacity) {
                updated[oldKey] = nil
            }
        }
        acknowledgedRexDoneStamps = updated
        defaults.set(
            updated.mapValues { NSNumber(value: $0) },
            forKey: Self.rexPreferenceKey
        )
    }

    public nonisolated static func endpointKey(
        hostID: UUID,
        name: String,
        socketName: String?
    ) -> String {
        [hostID.uuidString, socketName ?? "default", name].joined(separator: "|")
    }

    public nonisolated static func rexEndpointKey(
        hostID: UUID,
        sessionID: String
    ) -> String {
        [hostID.uuidString, "rex", sessionID].joined(separator: "|")
    }
}
