@preconcurrency import Combine
import Foundation
import GhosthubTransport

/// Cross-window kill fence for Rex sessions, keyed by host and session ID.
/// Unlike Zellij, raising the fence keeps open views visible while suppressing
/// reconnects, opens, and restorations in every window. On ambiguous outcome
/// (SSH drop/255, timeout, or `kwt` exit 4 after `session.destroy` dispatch),
/// the fence stays active in `.reconciling` until a fresh confirmed-route
/// `running` Rex inventory settles whether the session is gone or still alive.
@MainActor
final class RexSessionKillCoordinator {
    struct Key: Hashable, Sendable {
        let hostID: UUID
        let sessionID: String
    }

    enum Phase: Equatable, Sendable {
        case began
        case reconciling
        case succeeded
        case failed
    }

    enum Outcome: Equatable, Sendable {
        case succeeded
        case failed
    }

    struct Operation: Identifiable, Equatable, Sendable {
        let id: UUID
        let key: Key
        let host: CommandHost
        let connectionCacheKey: SSHConnectionArgumentsCacheKey
        var reconciliationMinPollSequence: UInt64 = 0
    }

    struct Event: Equatable, Sendable {
        let operation: Operation
        let phase: Phase
    }

    static let shared = RexSessionKillCoordinator()

    private var activeOperations: [Key: Operation] = [:]
    private var reconcilingKeys: Set<Key> = []
    private var revisions: [Key: UInt64] = [:]
    private let eventSubject = PassthroughSubject<Event, Never>()

    var events: AnyPublisher<Event, Never> {
        eventSubject.eraseToAnyPublisher()
    }

    func begin(
        key: Key,
        host: CommandHost,
        connectionCacheKey: SSHConnectionArgumentsCacheKey
    ) -> Operation? {
        guard activeOperations[key] == nil else { return nil }
        let operation = Operation(
            id: UUID(),
            key: key,
            host: host,
            connectionCacheKey: connectionCacheKey
        )
        activeOperations[key] = operation
        revisions[key, default: 0] &+= 1
        eventSubject.send(Event(operation: operation, phase: .began))
        return operation
    }

    func enterReconciliation(
        _ operation: Operation,
        minPollSequence: UInt64
    ) {
        guard var active = activeOperations[operation.key], active.id == operation.id else {
            return
        }
        active.reconciliationMinPollSequence = minPollSequence
        activeOperations[operation.key] = active
        reconcilingKeys.insert(operation.key)
        eventSubject.send(Event(operation: active, phase: .reconciling))
    }

    func finish(_ operation: Operation, outcome: Outcome) {
        guard let active = activeOperations[operation.key], active.id == operation.id else {
            return
        }
        activeOperations.removeValue(forKey: operation.key)
        reconcilingKeys.remove(operation.key)
        eventSubject.send(Event(
            operation: active,
            phase: outcome == .succeeded ? .succeeded : .failed
        ))
    }

    func isPending(_ key: Key) -> Bool {
        activeOperations[key] != nil
    }

    func isReconciling(_ key: Key) -> Bool {
        reconcilingKeys.contains(key)
    }

    func reconcilingOperations(forHostID hostID: UUID) -> [Operation] {
        reconcilingKeys.compactMap { key in
            guard key.hostID == hostID else { return nil }
            return activeOperations[key]
        }
    }

    func revision(for key: Key) -> UInt64 {
        revisions[key, default: 0]
    }
}
