@preconcurrency import Combine
import Foundation

/// Tells every window when a Rex session was killed, and remembers the
/// sessions Rex confirmed killing so a listing read before the kill cannot put
/// one back in the sidebar.
///
/// Rex never reuses a session ID and refuses to attach to a missing session,
/// so a view that opens or reconnects while a kill runs can only fail. Nothing
/// is held back during a kill, unlike Zellij, whose attach can bring a killed
/// session back.
@MainActor
final class RexSessionKillCoordinator {
    struct Key: Hashable, Sendable {
        let hostID: UUID
        let sessionID: String
    }

    enum Outcome: Equatable, Sendable {
        /// Rex destroyed the session.
        case killed
        /// Rex has no such session.
        case alreadyGone
        /// The kill failed, or its outcome is unknown.
        case failed
    }

    static let shared = RexSessionKillCoordinator()
    /// Bounds remembered kills; the oldest are forgotten first.
    static let capacity = 256

    private var running: Set<Key> = []
    private var killed: [Key] = []
    private let endedSubject = PassthroughSubject<Key, Never>()

    /// Sessions that ended through a kill, for every window to close.
    var ended: AnyPublisher<Key, Never> {
        endedSubject.eraseToAnyPublisher()
    }

    /// Starts a kill. Returns false when one is already running for the
    /// session.
    func begin(_ key: Key) -> Bool {
        running.insert(key).inserted
    }

    func finish(_ key: Key, outcome: Outcome) {
        guard running.remove(key) != nil else { return }
        switch outcome {
        case .killed:
            // Only a kill Rex confirmed is remembered: "no such session" can
            // also come from a different server, which must not hide a live
            // session.
            if !killed.contains(key) {
                killed.append(key)
                if killed.count > Self.capacity {
                    killed.removeFirst(killed.count - Self.capacity)
                }
            }
            endedSubject.send(key)
        case .alreadyGone:
            endedSubject.send(key)
        case .failed:
            break
        }
    }

    /// Whether Rex confirmed killing the session.
    func isKilled(_ key: Key) -> Bool {
        killed.contains(key)
    }
}
