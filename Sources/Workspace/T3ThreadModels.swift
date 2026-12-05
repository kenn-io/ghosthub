import Foundation

/// A T3 Code provider/model pair used when creating threads.
public struct T3ModelSelection: Codable, Equatable, Hashable, Sendable {
    public var instanceId: String
    public var model: String

    public init(instanceId: String, model: String) {
        self.instanceId = instanceId
        self.model = model
    }
}

/// A project registered on a T3 Code server.
public struct T3ProjectSummary: Codable, Equatable, Hashable, Identifiable, Sendable {
    public var id: String
    public var title: String
    public var workspaceRoot: String
    public var defaultModelSelection: T3ModelSelection?
    public var updatedAt: String?

    public init(
        id: String,
        title: String? = nil,
        workspaceRoot: String,
        defaultModelSelection: T3ModelSelection? = nil,
        updatedAt: String? = nil
    ) {
        self.id = id
        let trimmedRoot = workspaceRoot.trimmingCharacters(in: .whitespacesAndNewlines)
        self.workspaceRoot = trimmedRoot
        let trimmedTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let trimmedTitle, !trimmedTitle.isEmpty {
            self.title = trimmedTitle
        } else if !trimmedRoot.isEmpty {
            self.title = URL(fileURLWithPath: trimmedRoot).lastPathComponent
        } else {
            self.title = id
        }
        self.defaultModelSelection = defaultModelSelection
        self.updatedAt = updatedAt
    }
}

/// A T3 Code thread discovered from a T3 Code server. Ghosthub renders
/// the thread in an isolated webview pointed at T3 Code's own thread route.
public struct T3ThreadSummary: Codable, Equatable, Hashable, Sendable {
    public var environmentID: String
    public var threadID: String
    /// Display text; never identity.
    public var title: String
    public var projectName: String?
    public var serverOrigin: String
    public var isPinned: Bool
    public var isSettled: Bool
    public var isSnoozed: Bool
    public var isRunning: Bool
    public var needsApproval: Bool
    public var pullRequestCount: Int
    public var branch: String?
    public var updatedAt: String?
    public var isImported: Bool
    public var isOffline: Bool

    public init(
        environmentID: String,
        threadID: String,
        title: String? = nil,
        projectName: String? = nil,
        serverOrigin: String,
        isPinned: Bool = false,
        isSettled: Bool = false,
        isSnoozed: Bool = false,
        isRunning: Bool = false,
        needsApproval: Bool = false,
        pullRequestCount: Int = 0,
        branch: String? = nil,
        updatedAt: String? = nil,
        isImported: Bool = false,
        isOffline: Bool = false
    ) {
        self.environmentID = environmentID
        self.threadID = threadID
        let trimmed = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.title = trimmed.flatMap { $0.isEmpty ? nil : $0 } ?? threadID
        let trimmedProject = projectName?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.projectName = trimmedProject.flatMap { $0.isEmpty ? nil : $0 }
        self.serverOrigin = serverOrigin
        self.isPinned = isPinned
        self.isSettled = isSettled
        self.isSnoozed = isSnoozed
        self.isRunning = isRunning
        self.needsApproval = needsApproval
        self.pullRequestCount = pullRequestCount
        self.branch = branch
        self.updatedAt = updatedAt
        self.isImported = isImported
        self.isOffline = isOffline
    }

    public var detail: String? {
        var parts: [String] = []
        if let projectName {
            parts.append(projectName)
        }
        if pullRequestCount > 0 {
            parts.append(pullRequestCount == 1 ? "1 PR" : "\(pullRequestCount) PRs")
        }
        if isOffline {
            parts.append("offline")
        } else if needsApproval {
            parts.append("needs input")
        } else if isRunning {
            parts.append("running")
        } else if isSnoozed {
            parts.append("snoozed")
        } else if isPinned {
            parts.append("pinned")
        } else if isSettled {
            parts.append("settled")
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// Whether this thread is actively working or waiting for user input.
    public var needsAttentionOrWorking: Bool {
        !isOffline && !isSettled && (needsApproval || isRunning)
    }

    /// Whether this thread is active in T3 Code (unsettled, snoozed, working,
    /// or needing input) and should appear in the "Active & watched" sidebar mode.
    public var isSidebarActive: Bool {
        !isOffline && (!isSettled || isSnoozed || isRunning || needsApproval)
    }

    /// Direct URL for this thread on a given loopback server origin.
    public func threadURL(forOrigin origin: URL) -> URL? {
        Self.threadURL(
            origin: origin,
            environmentID: environmentID,
            threadID: threadID
        )
    }

    /// Direct URL for this thread on its last observed server origin.
    public var threadURL: URL? {
        guard let origin = URL(string: serverOrigin) else { return nil }
        return threadURL(forOrigin: origin)
    }

    public static func encodedThreadPath(
        environmentID: String,
        threadID: String
    ) -> String? {
        guard let encodedEnvironment = percentEncodePathSegment(environmentID),
              let encodedThread = percentEncodePathSegment(threadID)
        else {
            return nil
        }
        return "/\(encodedEnvironment)/\(encodedThread)"
    }

    public static func threadURL(
        origin: URL,
        environmentID: String,
        threadID: String
    ) -> URL? {
        guard var components = URLComponents(url: origin, resolvingAgainstBaseURL: false),
              let encodedPath = encodedThreadPath(
                  environmentID: environmentID,
                  threadID: threadID
              )
        else {
            return nil
        }
        components.percentEncodedPath = encodedPath
        return components.url
    }

    public func matches(_ selection: WorkspaceT3ThreadSelection) -> Bool {
        environmentID == selection.environmentID && threadID == selection.threadID
    }

    private static func percentEncodePathSegment(_ value: String) -> String? {
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/:?#")
        return value.addingPercentEncoding(withAllowedCharacters: allowed)
    }
}

/// Durable identity and cached display metadata for a T3 Code thread pinned to
/// Ghosthub's sidebar watchlist.
public struct WatchedT3Thread: Codable, Equatable, Hashable, Sendable {
    public var hostKey: String
    public var environmentID: String
    public var threadID: String
    public var title: String
    public var projectName: String?
    public var branch: String?
    public var lastOpenedAt: Date

    public init(
        hostKey: String,
        environmentID: String,
        threadID: String,
        title: String,
        projectName: String? = nil,
        branch: String? = nil,
        lastOpenedAt: Date = Date()
    ) {
        let normalizedKey = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        self.hostKey = normalizedKey.isEmpty ? "local" : normalizedKey
        self.environmentID = environmentID
        self.threadID = threadID
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        self.title = trimmed.isEmpty ? threadID : trimmed
        let trimmedProject = projectName?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.projectName = trimmedProject.flatMap { $0.isEmpty ? nil : $0 }
        let trimmedBranch = branch?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.branch = trimmedBranch.flatMap { $0.isEmpty ? nil : $0 }
        self.lastOpenedAt = lastOpenedAt
    }

    public func matches(
        hostKey: String,
        environmentID: String,
        threadID: String
    ) -> Bool {
        let normalizedKey = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        return self.hostKey == (normalizedKey.isEmpty ? "local" : normalizedKey)
            && self.environmentID == environmentID
            && self.threadID == threadID
    }

    /// Projects this watched entry into a sidebar `T3ThreadSummary`, enriching
    /// it with live catalog fields when the host is reachable or preserving a
    /// dimmed offline row when the host or server is unavailable.
    public func sidebarSummary(
        liveMatch: T3ThreadSummary?,
        hostIsOnline: Bool
    ) -> T3ThreadSummary {
        if let liveMatch {
            return T3ThreadSummary(
                environmentID: liveMatch.environmentID,
                threadID: liveMatch.threadID,
                title: liveMatch.title,
                projectName: liveMatch.projectName ?? projectName,
                serverOrigin: liveMatch.serverOrigin,
                isPinned: liveMatch.isPinned,
                isSettled: liveMatch.isSettled,
                isSnoozed: liveMatch.isSnoozed,
                isRunning: liveMatch.isRunning,
                needsApproval: liveMatch.needsApproval,
                pullRequestCount: liveMatch.pullRequestCount,
                branch: liveMatch.branch ?? branch,
                updatedAt: liveMatch.updatedAt,
                isImported: liveMatch.isImported,
                isOffline: !hostIsOnline
            )
        }
        return T3ThreadSummary(
            environmentID: environmentID,
            threadID: threadID,
            title: title,
            projectName: projectName,
            serverOrigin: "",
            branch: branch,
            isImported: threadID.hasPrefix("import:"),
            isOffline: !hostIsOnline
        )
    }
}

/// Server-side search hit returned by T3 Code's `orchestration.searchThreads`.
public struct T3ServerSearchHit: Equatable, Hashable, Sendable {
    public var hostID: UUID
    public var hostKey: String
    public var hostName: String
    public var environmentID: String
    public var threadID: String
    public var title: String?
    public var projectName: String?
    public var snippet: String?
    public var messageCreatedAt: String?
    public var quality: Double
    public var hits: Int

    public init(
        hostID: UUID,
        hostKey: String,
        hostName: String,
        environmentID: String,
        threadID: String,
        title: String? = nil,
        projectName: String? = nil,
        snippet: String? = nil,
        messageCreatedAt: String? = nil,
        quality: Double = 0,
        hits: Int = 0
    ) {
        self.hostID = hostID
        self.hostKey = hostKey
        self.hostName = hostName
        self.environmentID = environmentID
        self.threadID = threadID
        self.title = title
        self.projectName = projectName
        self.snippet = snippet
        self.messageCreatedAt = messageCreatedAt
        self.quality = quality
        self.hits = hits
    }
}

/// Result of querying online T3 Code hosts for full-text message matches.
public struct T3ServerSearchResult: Equatable, Sendable {
    public var hits: [T3ServerSearchHit]
    public var failedHostNames: [String]

    public init(hits: [T3ServerSearchHit] = [], failedHostNames: [String] = []) {
        self.hits = hits
        self.failedHostNames = failedHostNames
    }
}

/// One row displayed in the cross-host T3 Thread Finder popover.
public struct T3ThreadFinderItem: Identifiable, Equatable, Hashable, Sendable {
    public enum Section: String, Equatable, Hashable, Sendable {
        case active = "Active & Needs Input"
        case recent = "Recent"
        case matches = "Matches"
    }

    public var hostID: UUID
    public var hostKey: String
    public var hostName: String
    public var thread: T3ThreadSummary
    public var isWatched: Bool
    public var lastOpenedAt: Date?
    public var matchSnippet: String?
    public var section: Section

    public init(
        hostID: UUID,
        hostKey: String,
        hostName: String,
        thread: T3ThreadSummary,
        isWatched: Bool,
        lastOpenedAt: Date? = nil,
        matchSnippet: String? = nil,
        section: Section
    ) {
        self.hostID = hostID
        self.hostKey = hostKey
        self.hostName = hostName
        self.thread = thread
        self.isWatched = isWatched
        self.lastOpenedAt = lastOpenedAt
        self.matchSnippet = matchSnippet
        self.section = section
    }

    public var id: String {
        "\(hostID.uuidString):\(thread.environmentID):\(thread.threadID)"
    }

    public var selection: WorkspaceT3ThreadSelection {
        WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: thread.environmentID,
            threadID: thread.threadID
        )
    }
}

/// Pure cross-host ranking and search model for the T3 Thread Finder popover.
public enum T3ThreadFinderModel {
    public struct HostCatalog: Equatable, Sendable {
        public var hostID: UUID
        public var hostKey: String
        public var hostName: String
        public var threads: [T3ThreadSummary]
        public var isOnline: Bool

        public init(
            hostID: UUID,
            hostKey: String,
            hostName: String,
            threads: [T3ThreadSummary],
            isOnline: Bool
        ) {
            self.hostID = hostID
            self.hostKey = hostKey
            self.hostName = hostName
            self.threads = threads
            self.isOnline = isOnline
        }
    }

    public static func items(
        catalogs: [HostCatalog],
        watched: [WatchedT3Thread],
        query: String,
        serverHits: [T3ServerSearchHit] = [],
        recentLimit: Int = 20,
        searchLimit: Int = 50
    ) -> [T3ThreadFinderItem] {
        let watchedByKey = Dictionary(
            watched.map { (identityKey($0.hostKey, $0.environmentID, $0.threadID), $0) },
            uniquingKeysWith: { lhs, rhs in
                lhs.lastOpenedAt >= rhs.lastOpenedAt ? lhs : rhs
            }
        )

        var catalogEntries: [(HostCatalog, T3ThreadSummary)] = []
        var catalogByKey: [String: (HostCatalog, T3ThreadSummary)] = [:]
        for catalog in catalogs {
            for thread in catalog.threads {
                let key = identityKey(catalog.hostKey, thread.environmentID, thread.threadID)
                guard catalogByKey[key] == nil else { continue }
                var normalized = thread
                if !catalog.isOnline {
                    normalized.isOffline = true
                    normalized.isRunning = false
                    normalized.needsApproval = false
                }
                catalogByKey[key] = (catalog, normalized)
                catalogEntries.append((catalog, normalized))
            }
        }

        // Include watched threads on offline hosts so users can still see and
        // filter them when searching.
        let catalogByHostKey = Dictionary(
            catalogs.map { (normalizedHostKey($0.hostKey), $0) },
            uniquingKeysWith: { first, _ in first }
        )
        for entry in watched {
            let key = identityKey(entry.hostKey, entry.environmentID, entry.threadID)
            guard catalogByKey[key] == nil,
                  let hostCatalog = catalogByHostKey[normalizedHostKey(entry.hostKey)]
            else {
                continue
            }
            let summary = entry.sidebarSummary(liveMatch: nil, hostIsOnline: hostCatalog.isOnline)
            catalogByKey[key] = (hostCatalog, summary)
            catalogEntries.append((hostCatalog, summary))
        }

        let trimmedQuery = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmedQuery.isEmpty {
            return defaultItems(
                catalogEntries: catalogEntries,
                watchedByKey: watchedByKey,
                recentLimit: recentLimit
            )
        }

        return searchItems(
            query: trimmedQuery,
            catalogEntries: catalogEntries,
            catalogByKey: catalogByKey,
            catalogByHostKey: catalogByHostKey,
            watchedByKey: watchedByKey,
            serverHits: serverHits,
            limit: searchLimit
        )
    }

    /// Counts unwatched threads across all hosts that are actively running or
    /// waiting for user input.
    public static func unwatchedAttentionCount(
        catalogs: [HostCatalog],
        watched: [WatchedT3Thread]
    ) -> Int {
        let watchedKeys = Set(
            watched.map { identityKey($0.hostKey, $0.environmentID, $0.threadID) }
        )
        var count = 0
        for catalog in catalogs where catalog.isOnline {
            for thread in catalog.threads where thread.needsAttentionOrWorking {
                let key = identityKey(catalog.hostKey, thread.environmentID, thread.threadID)
                if !watchedKeys.contains(key) {
                    count += 1
                }
            }
        }
        return count
    }

    private static func defaultItems(
        catalogEntries: [(HostCatalog, T3ThreadSummary)],
        watchedByKey: [String: WatchedT3Thread],
        recentLimit: Int
    ) -> [T3ThreadFinderItem] {
        var activeItems: [T3ThreadFinderItem] = []
        var recentCandidates: [T3ThreadFinderItem] = []
        var seenActive = Set<String>()

        for (catalog, thread) in catalogEntries {
            let key = identityKey(catalog.hostKey, thread.environmentID, thread.threadID)
            let watchedEntry = watchedByKey[key]
            if thread.needsAttentionOrWorking {
                seenActive.insert(key)
                activeItems.append(
                    T3ThreadFinderItem(
                        hostID: catalog.hostID,
                        hostKey: catalog.hostKey,
                        hostName: catalog.hostName,
                        thread: thread,
                        isWatched: watchedEntry != nil,
                        lastOpenedAt: watchedEntry?.lastOpenedAt,
                        section: .active
                    )
                )
            } else if watchedEntry != nil || !thread.isImported || !thread.isSettled {
                // Exclude bulk-imported settled sessions from the default view
                // unless the user watched them; they remain searchable.
                recentCandidates.append(
                    T3ThreadFinderItem(
                        hostID: catalog.hostID,
                        hostKey: catalog.hostKey,
                        hostName: catalog.hostName,
                        thread: thread,
                        isWatched: watchedEntry != nil,
                        lastOpenedAt: watchedEntry?.lastOpenedAt,
                        section: .recent
                    )
                )
            }
        }

        activeItems.sort { lhs, rhs in
            if lhs.thread.needsApproval != rhs.thread.needsApproval {
                return lhs.thread.needsApproval
            }
            if lhs.thread.isRunning != rhs.thread.isRunning {
                return lhs.thread.isRunning
            }
            return recencyKey(lhs) > recencyKey(rhs)
        }

        recentCandidates.sort { lhs, rhs in
            // Unsettled pinned/active threads and recently opened watched
            // threads rise above older settled threads.
            if (lhs.lastOpenedAt != nil) != (rhs.lastOpenedAt != nil) {
                return lhs.lastOpenedAt != nil
            }
            if let lDate = lhs.lastOpenedAt, let rDate = rhs.lastOpenedAt, lDate != rDate {
                return lDate > rDate
            }
            if lhs.thread.isSettled != rhs.thread.isSettled {
                return !lhs.thread.isSettled
            }
            if lhs.thread.isPinned != rhs.thread.isPinned {
                return lhs.thread.isPinned
            }
            return recencyKey(lhs) > recencyKey(rhs)
        }

        return activeItems + Array(recentCandidates.prefix(max(0, recentLimit)))
    }

    private static func searchItems(
        query: String,
        catalogEntries: [(HostCatalog, T3ThreadSummary)],
        catalogByKey: [String: (HostCatalog, T3ThreadSummary)],
        catalogByHostKey: [String: HostCatalog],
        watchedByKey: [String: WatchedT3Thread],
        serverHits: [T3ServerSearchHit],
        limit: Int
    ) -> [T3ThreadFinderItem] {
        let loweredQuery = query.lowercased()
        let tokens = loweredQuery
            .split(whereSeparator: \.isWhitespace)
            .map(String.init)
        guard !tokens.isEmpty else { return [] }

        var scoredByKey: [String: (score: Int, item: T3ThreadFinderItem)] = [:]

        for (catalog, thread) in catalogEntries {
            let score = localMatchScore(
                tokens: tokens,
                fullQuery: loweredQuery,
                hostName: catalog.hostName,
                thread: thread
            )
            guard score > 0 else { continue }
            let key = identityKey(catalog.hostKey, thread.environmentID, thread.threadID)
            let watchedEntry = watchedByKey[key]
            let item = T3ThreadFinderItem(
                hostID: catalog.hostID,
                hostKey: catalog.hostKey,
                hostName: catalog.hostName,
                thread: thread,
                isWatched: watchedEntry != nil,
                lastOpenedAt: watchedEntry?.lastOpenedAt,
                section: .matches
            )
            scoredByKey[key] = (score, item)
        }

        for hit in serverHits {
            let key = identityKey(hit.hostKey, hit.environmentID, hit.threadID)
            let watchedEntry = watchedByKey[key]
            if var existing = scoredByKey[key] {
                if existing.item.matchSnippet == nil, let snippet = hit.snippet, !snippet.isEmpty {
                    existing.item.matchSnippet = snippet
                }
                existing.score = max(existing.score, 200 + Int(hit.quality * 100))
                scoredByKey[key] = existing
                continue
            }

            let catalogMatch = catalogByKey[key]
            let hostCatalog = catalogMatch?.0 ?? catalogByHostKey[normalizedHostKey(hit.hostKey)]
            let thread = catalogMatch?.1 ?? T3ThreadSummary(
                environmentID: hit.environmentID,
                threadID: hit.threadID,
                title: hit.title,
                projectName: hit.projectName,
                serverOrigin: "",
                isSettled: true,
                updatedAt: hit.messageCreatedAt,
                isImported: hit.threadID.hasPrefix("import:"),
                isOffline: !(hostCatalog?.isOnline ?? true)
            )
            let item = T3ThreadFinderItem(
                hostID: hostCatalog?.hostID ?? hit.hostID,
                hostKey: hostCatalog?.hostKey ?? hit.hostKey,
                hostName: hostCatalog?.hostName ?? hit.hostName,
                thread: thread,
                isWatched: watchedEntry != nil,
                lastOpenedAt: watchedEntry?.lastOpenedAt,
                matchSnippet: hit.snippet,
                section: .matches
            )
            let serverScore = 150 + Int(hit.quality * 100) + min(hit.hits, 20)
            scoredByKey[key] = (serverScore, item)
        }

        let sorted = scoredByKey.values.sorted { lhs, rhs in
            if lhs.score != rhs.score {
                return lhs.score > rhs.score
            }
            if lhs.item.thread.needsAttentionOrWorking != rhs.item.thread.needsAttentionOrWorking {
                return lhs.item.thread.needsAttentionOrWorking
            }
            if lhs.item.thread.isSettled != rhs.item.thread.isSettled {
                return !lhs.item.thread.isSettled
            }
            return recencyKey(lhs.item) > recencyKey(rhs.item)
        }

        return Array(sorted.prefix(max(0, limit)).map(\.item))
    }

    private static func localMatchScore(
        tokens: [String],
        fullQuery: String,
        hostName: String,
        thread: T3ThreadSummary
    ) -> Int {
        let title = thread.title.lowercased()
        let project = thread.projectName?.lowercased() ?? ""
        let branch = thread.branch?.lowercased() ?? ""
        let host = hostName.lowercased()
        let combined = "\(title) \(project) \(branch) \(host)"

        for token in tokens where !combined.contains(token) {
            return 0
        }

        var score = 0
        if title == fullQuery {
            score += 1000
        } else if title.hasPrefix(fullQuery) {
            score += 700
        } else if title.contains(fullQuery) {
            score += 500
        }

        for token in tokens {
            if title.contains(token) {
                score += 120
            } else if project.contains(token) {
                score += 70
            } else if branch.contains(token) {
                score += 50
            } else if host.contains(token) {
                score += 40
            }
        }

        if !thread.isImported {
            score += 30
        }
        if !thread.isSettled {
            score += 20
        }
        return score
    }

    private static func recencyKey(_ item: T3ThreadFinderItem) -> String {
        if let updated = item.thread.updatedAt, !updated.isEmpty {
            return updated
        }
        if let opened = item.lastOpenedAt {
            return ISO8601DateFormatter().string(from: opened)
        }
        return ""
    }

    private static func identityKey(
        _ hostKey: String,
        _ environmentID: String,
        _ threadID: String
    ) -> String {
        "\(normalizedHostKey(hostKey))|\(environmentID)|\(threadID)"
    }

    private static func normalizedHostKey(_ hostKey: String) -> String {
        let trimmed = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "local" : trimmed
    }
}

public struct WorkspaceT3ThreadSelection:
    Equatable, Hashable, Identifiable, Sendable {
    public var hostID: UUID
    public var environmentID: String
    public var threadID: String

    public init(hostID: UUID, environmentID: String, threadID: String) {
        self.hostID = hostID
        self.environmentID = environmentID
        self.threadID = threadID
    }

    public var id: String {
        "t3:\(hostID.uuidString):\(environmentID):\(threadID)"
    }
}
