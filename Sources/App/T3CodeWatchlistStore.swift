import Foundation
import GhosthubWorkspace

extension Notification.Name {
    static let ghosthubT3WatchlistDidChange =
        Notification.Name("ghosthubT3WatchlistDidChange")
}

/// Durable, owner-private (`0600`) store for T3 Code threads explicitly watched
/// in Ghosthub's sidebar. Stored under `StateHome.resolved()/t3-watchlist.json`
/// so isolated debug runs and tests never mutate live `~/.ghosthub/`.
final class T3CodeWatchlistStore: @unchecked Sendable {
    static let shared = T3CodeWatchlistStore()

    private struct StorageEnvelope: Codable {
        var version: Int = 1
        var threads: [WatchedT3Thread]
    }

    private let fileURL: URL
    private let lock = NSLock()
    private let persistenceQueue = DispatchQueue(
        label: "com.ghosthub.t3-watchlist-store",
        qos: .utility
    )
    private var cachedThreads: [WatchedT3Thread]?

    init(fileURL: URL = T3CodeWatchlistStore.defaultFileURL()) {
        self.fileURL = fileURL
    }

    /// Blocks until pending async disk writes finish (used by tests).
    func flush() {
        persistenceQueue.sync {}
    }

    static func defaultFileURL() -> URL {
        StateHome.resolved()
            .appendingPathComponent("t3-watchlist.json", isDirectory: false)
    }

    func allWatched() -> [WatchedT3Thread] {
        lock.withLock {
            loadUnlocked()
        }
    }

    @discardableResult
    func watch(_ entry: WatchedT3Thread) -> [WatchedT3Thread] {
        let outcome: (shouldNotify: Bool, updated: [WatchedT3Thread]) = lock.withLock {
            var current = loadUnlocked()
            if let index = current.firstIndex(where: {
                $0.matches(
                    hostKey: entry.hostKey,
                    environmentID: entry.environmentID,
                    threadID: entry.threadID
                )
            }) {
                var existing = current[index]
                let metadataChanged = existing.title != entry.title
                    || (entry.projectName != nil && existing.projectName != entry.projectName)
                    || (entry.branch != nil && existing.branch != entry.branch)
                let timestampDelta = entry.lastOpenedAt.timeIntervalSince(existing.lastOpenedAt)
                guard metadataChanged || timestampDelta >= 60 else {
                    return (false, current)
                }
                existing.title = entry.title
                if let project = entry.projectName {
                    existing.projectName = project
                }
                if let branch = entry.branch {
                    existing.branch = branch
                }
                existing.lastOpenedAt = max(existing.lastOpenedAt, entry.lastOpenedAt)
                current[index] = existing
                saveUnlocked(current)
                return (metadataChanged, current)
            }
            current.append(entry)
            saveUnlocked(current)
            return (true, current)
        }
        if outcome.shouldNotify {
            postChangeNotification(outcome.updated)
        }
        return outcome.updated
    }

    @discardableResult
    func remove(
        hostKey: String,
        environmentID: String,
        threadID: String
    ) -> [WatchedT3Thread] {
        let result: (changed: Bool, updated: [WatchedT3Thread]) = lock.withLock {
            var current = loadUnlocked()
            let before = current.count
            current.removeAll {
                $0.matches(
                    hostKey: hostKey,
                    environmentID: environmentID,
                    threadID: threadID
                )
            }
            guard current.count != before else {
                return (false, current)
            }
            saveUnlocked(current)
            return (true, current)
        }
        if result.changed {
            postChangeNotification(result.updated)
        }
        return result.updated
    }

    /// Refreshes cached display metadata (title, project, branch) for watched
    /// threads on `hostKey` without reordering or adding new watches.
    func refreshMetadata(
        forHostKey hostKey: String,
        from catalog: [T3ThreadSummary]
    ) {
        let liveByIdentity = Dictionary(
            catalog.map { ("\($0.environmentID)|\($0.threadID)", $0) },
            uniquingKeysWith: { first, _ in first }
        )
        let normalizedKey = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedHostKey = normalizedKey.isEmpty ? "local" : normalizedKey

        let changed: [WatchedT3Thread]? = lock.withLock {
            var current = loadUnlocked()
            var modified = false
            for index in current.indices where current[index].hostKey == resolvedHostKey {
                let id = "\(current[index].environmentID)|\(current[index].threadID)"
                guard let live = liveByIdentity[id] else { continue }
                if current[index].title != live.title {
                    current[index].title = live.title
                    modified = true
                }
                if let project = live.projectName, current[index].projectName != project {
                    current[index].projectName = project
                    modified = true
                }
                if let branch = live.branch, current[index].branch != branch {
                    current[index].branch = branch
                    modified = true
                }
            }
            guard modified else { return nil }
            saveUnlocked(current)
            return current
        }
        if let changed {
            postChangeNotification(changed)
        }
    }

    private func loadUnlocked() -> [WatchedT3Thread] {
        if let cachedThreads {
            return cachedThreads
        }
        guard let data = try? Data(contentsOf: fileURL),
              let envelope = try? Self.decoder.decode(StorageEnvelope.self, from: data)
        else {
            cachedThreads = []
            return []
        }
        cachedThreads = envelope.threads
        return envelope.threads
    }

    private func saveUnlocked(_ threads: [WatchedT3Thread]) {
        cachedThreads = threads
        let snapshot = threads
        let targetURL = fileURL
        persistenceQueue.async {
            Self.writeToDisk(snapshot, fileURL: targetURL)
        }
    }

    private static func writeToDisk(_ threads: [WatchedT3Thread], fileURL: URL) {
        let envelope = StorageEnvelope(threads: threads)
        guard let data = try? encoder.encode(envelope) else {
            return
        }
        T3CodeSecureFileWriter.writeAtomically(data, to: fileURL)
    }

    private func postChangeNotification(_ threads: [WatchedT3Thread]) {
        NotificationCenter.default.post(
            name: .ghosthubT3WatchlistDidChange,
            object: self,
            userInfo: ["threads": threads]
        )
    }

    private static let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        encoder.dateEncodingStrategy = .iso8601
        return encoder
    }()

    private static let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return decoder
    }()
}
