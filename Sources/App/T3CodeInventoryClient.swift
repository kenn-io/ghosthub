import CryptoKit
import Darwin
import Foundation
import GhosthubTransport
import GhosthubWorkspace
import WebKit

/// Result of polling a host's T3 Code server for threads.
enum T3CodeDiscoveryResult: Equatable, Sendable {
    case available(
        threads: [T3ThreadSummary],
        serverOrigin: String? = nil,
        environmentID: String? = nil,
        projects: [T3ProjectSummary] = []
    )
    case unavailable
    case failure(String)
}

/// Canonical per-host key for T3 Code endpoints, cookies, WebKit stores, and
/// watchlists. Keeps the local Mac disjoint from any SSH host alias named `local`.
enum T3CodeHostKey {
    static func key(for host: HostSummary) -> String {
        if host.kind == .selfHost {
            return "local"
        }
        let trimmed = host.configKey.trimmingCharacters(in: .whitespacesAndNewlines)
        return "ssh:\(trimmed.isEmpty ? host.id.uuidString : trimmed)"
    }
}

/// Atomically writes sensitive local state files (`t3-sessions.json`,
/// `t3-watchlist.json`) by creating a `0600` exclusive temp file before any
/// bytes are written, then atomically renaming it into place.
enum T3CodeSecureFileWriter {
    static func writeAtomically(_ data: Data, to fileURL: URL) {
        let directory = fileURL.deletingLastPathComponent()
        try? FileManager.default.createDirectory(
            at: directory,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        let tempURL = directory.appendingPathComponent(
            ".\(fileURL.lastPathComponent).\(UUID().uuidString).tmp"
        )
        let fd = Darwin.open(
            tempURL.path,
            O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW,
            0o600
        )
        guard fd >= 0 else { return }

        var writeSucceeded = false
        defer {
            Darwin.close(fd)
            if !writeSucceeded {
                _ = Darwin.unlink(tempURL.path)
            }
        }

        guard Darwin.fchmod(fd, 0o600) == 0 else { return }

        let allWritten = data.withUnsafeBytes { rawBuffer -> Bool in
            guard let baseAddress = rawBuffer.baseAddress else { return true }
            var remaining = rawBuffer.count
            var offset = 0
            while remaining > 0 {
                let written = Darwin.write(fd, baseAddress.advanced(by: offset), remaining)
                if written < 0 {
                    if errno == EINTR {
                        continue
                    }
                    return false
                }
                remaining -= written
                offset += written
            }
            return true
        }
        guard allWritten else { return }
        _ = Darwin.fsync(fd)
        guard Darwin.rename(tempURL.path, fileURL.path) == 0 else { return }
        writeSucceeded = true
    }
}

/// Persisted loopback server coordinates written by a running T3 Code server.
struct T3CodeRuntimeState: Codable, Equatable, Sendable {
    let version: Int
    let pid: Int32
    let host: String?
    let port: Int
    let origin: String
    let serverVersion: String?
}

struct T3CodeEnvironmentDescriptor: Codable, Equatable, Sendable {
    let environmentId: String
    let label: String?
    let serverVersion: String?
    let orchestrationProtocolVersion: Int?
}

/// Derives a deterministic persistent WKWebsiteDataStore identifier.
/// Production T3 Code views scope the identifier by durable host key, verified
/// SSH route identity, and T3 environment ID so repointing an SSH alias or
/// replacing a T3 environment never shares cookies with a previous peer while
/// preserving cookie reuse when only the local forwarding port changes.
enum T3CodeHostDataStoreIdentifier {
    static func uuid(
        forHostKey hostKey: String,
        routeIdentity: String,
        environmentID: String
    ) -> UUID {
        let host = normalizedHostKey(hostKey)
        let route = routeIdentity.trimmingCharacters(in: .whitespacesAndNewlines)
        let env = environmentID.trimmingCharacters(in: .whitespacesAndNewlines)
        let input =
            "ghosthub.t3code.datastore.v2:\(host.utf8.count):\(host)|\(route.utf8.count):\(route)|\(env.utf8.count):\(env)"
        return uuid(forInput: input)
    }

    private static func normalizedHostKey(_ hostKey: String) -> String {
        let normalized = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        return normalized.isEmpty ? "local" : normalized
    }

    private static func uuid(forInput input: String) -> UUID {
        let digest = Array(SHA256.hash(data: Data(input.utf8)))
        var bytes = Array(digest.prefix(16))
        // Stamp RFC 4122 version 5 / variant bits for a canonical UUID.
        bytes[6] = (bytes[6] & 0x0F) | 0x50
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        let tuple: uuid_t = (
            bytes[0], bytes[1], bytes[2], bytes[3],
            bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15]
        )
        return UUID(uuid: tuple)
    }
}

enum T3CodePairOutputParser {
    static func parseToken(from output: String) -> String? {
        for rawLine in output.split(whereSeparator: \.isNewline) {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let range = line.range(of: "Token:") else { continue }
            let token = line[range.upperBound...].trimmingCharacters(in: .whitespacesAndNewlines)
            if !token.isEmpty {
                return token
            }
        }
        return nil
    }
}

/// Loopback host on the T3 Code server's machine that an SSH forward targets.
/// The raw value is the host part of an OpenSSH `-L` forward specification.
enum T3CodeLoopbackHost: String, Equatable, Sendable {
    case ipv4 = "127.0.0.1"
    case ipv6 = "[::1]"
    /// The server advertised `localhost`; the remote sshd resolves it.
    case localhost
}

/// Pure shell command builders and output parsers for per-host T3 Code probing
/// and pairing. Ghosthub attaches only and never installs, starts, or stops T3.
enum T3CodeRuntimeProbe {
    static let beginMarker = "GHOSTHUB_T3_RUNTIME_BEGIN"
    static let endMarker = "GHOSTHUB_T3_RUNTIME_END"

    /// Read-only POSIX shell command that reads `server-runtime.json` and
    /// verifies the recorded PID is still alive.
    static let runtimeStateCommand = """
    t3_home="${T3CODE_HOME:-$HOME/.t3}"
    runtime_file="$t3_home/userdata/server-runtime.json"
    [ -r "$runtime_file" ] || exit 10
    json="$(cat "$runtime_file")"
    pid="$(printf '%s' "$json" | sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' | head -n 1)"
    [ -n "$pid" ] || exit 11
    kill -0 "$pid" 2>/dev/null || exit 12
    printf '\(beginMarker)\\n%s\\n\(endMarker)\\n' "$json"
    """

    /// Resolves the installed `t3` binary on a host without requiring it on
    /// `PATH`: first checks T3's versioned runtime directory, then the running
    /// server's `/proc/<pid>/exe` (Linux), then `command -v t3`.
    static func pairCommand(runtime: T3CodeRuntimeState) -> String {
        let safeVersion = sanitizedVersion(runtime.serverVersion) ?? ""
        let pidString = runtime.pid > 0 ? String(runtime.pid) : ""
        return """
        t3_home="${T3CODE_HOME:-$HOME/.t3}"
        t3_bin=""
        if [ -n '\(safeVersion)' ] && [ -x "$t3_home/runtime/versions/\(safeVersion)/t3" ]; then
          t3_bin="$t3_home/runtime/versions/\(safeVersion)/t3"
        fi
        if [ -z "$t3_bin" ] && [ -n '\(pidString)' ] && [ -L "/proc/\(pidString)/exe" ]; then
          proc_exe="$(readlink -f "/proc/\(pidString)/exe" 2>/dev/null || true)"
          case "$proc_exe" in
            */t3) [ -x "$proc_exe" ] && t3_bin="$proc_exe" ;;
          esac
        fi
        if [ -z "$t3_bin" ]; then
          t3_bin="$(command -v t3 2>/dev/null || true)"
        fi
        [ -n "$t3_bin" ] || exit 127
        "$t3_bin" pair --ttl 5m --label ghosthub
        """
    }

    enum RuntimeParseOutcome: Equatable, Sendable {
        case running(T3CodeRuntimeState)
        case unavailable
        case failure(String)
    }

    static func parseRuntimeState(
        status: Int32,
        stdout: String,
        stderr: String
    ) -> RuntimeParseOutcome {
        if status == 10 || status == 11 || status == 12 {
            return .unavailable
        }
        guard status == 0 else {
            let trimmed = stderr.trimmingCharacters(in: .whitespacesAndNewlines)
            return .failure(trimmed.isEmpty ? "exit \(status)" : trimmed)
        }
        guard let payload = extractMarkedPayload(from: stdout),
              let data = payload.data(using: .utf8),
              let state = try? JSONDecoder().decode(T3CodeRuntimeState.self, from: data),
              state.pid > 0,
              (1 ... 65535).contains(state.port),
              let originURL = URL(string: state.origin),
              isLoopbackOrigin(originURL)
        else {
            return .unavailable
        }
        return .running(state)
    }

    /// Reads the local Mac's T3 Code `server-runtime.json` directly in-process
    /// and checks PID liveness with `kill(pid, 0)`, avoiding a login-shell
    /// subprocess on every periodic inventory tick when T3 Code is not in use.
    static func probeLocalRuntimeDirectly(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        homeDirectory: URL = FileManager.default.homeDirectoryForCurrentUser,
        isProcessAlive: (Int32) -> Bool = { pid in
            Darwin.kill(pid, 0) == 0 || errno == EPERM
        }
    ) -> RuntimeParseOutcome {
        let t3Home: URL = if let rawHome = environment["T3CODE_HOME"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
            !rawHome.isEmpty {
            URL(fileURLWithPath: rawHome, isDirectory: true)
        } else {
            homeDirectory.appendingPathComponent(".t3", isDirectory: true)
        }
        let runtimeFile = t3Home
            .appendingPathComponent("userdata", isDirectory: true)
            .appendingPathComponent("server-runtime.json", isDirectory: false)
        guard let data = try? Data(contentsOf: runtimeFile),
              let state = try? JSONDecoder().decode(T3CodeRuntimeState.self, from: data),
              state.pid > 0,
              (1 ... 65535).contains(state.port),
              let originURL = URL(string: state.origin),
              isLoopbackOrigin(originURL),
              isProcessAlive(state.pid)
        else {
            return .unavailable
        }
        return .running(state)
    }

    static func isLoopbackOrigin(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = url.host?.lowercased()
        else {
            return false
        }
        return host == "127.0.0.1" || host == "localhost" || host == "::1" || host == "[::1]"
    }

    /// Loopback address the remote T3 Code server advertises in its runtime
    /// state, used as the OpenSSH forward target so a server bound only to
    /// `::1` is not dialed on `127.0.0.1`.
    static func forwardTarget(for runtime: T3CodeRuntimeState) -> T3CodeLoopbackHost {
        switch URL(string: runtime.origin)?.host?.lowercased() {
        case "::1", "[::1]":
            .ipv6
        case "localhost":
            .localhost
        default:
            .ipv4
        }
    }

    static func sanitizedVersion(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty,
              trimmed.range(of: "^[0-9A-Za-z._-]+$", options: .regularExpression) != nil,
              !trimmed.contains("..")
        else {
            return nil
        }
        return trimmed
    }

    private static func extractMarkedPayload(from output: String) -> String? {
        guard let beginRange = output.range(of: beginMarker),
              let endRange = output.range(
                  of: endMarker,
                  range: beginRange.upperBound ..< output.endIndex
              )
        else {
            return nil
        }
        let body = output[beginRange.upperBound ..< endRange.lowerBound]
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return body.isEmpty ? nil : body
    }
}

enum T3CodeShellParser {
    static let supportedProtocolVersion = 2

    /// Non-terminal `OrchestrationV2RunStatus` values from T3 Code contracts.
    /// Terminal statuses (`completed`, `interrupted`, `failed`, `cancelled`,
    /// `rolled_back`) and `idle` are never treated as running.
    static let activeRunStatuses: Set<String> = [
        "preparing",
        "queued",
        "starting",
        "running",
        "waiting",
    ]

    struct ParsedShellSnapshot: Equatable, Sendable {
        let threads: [T3ThreadSummary]
        let projects: [T3ProjectSummary]
        let archivedProjectIDs: Set<String>
        let projectNamesByID: [String: String]
        let defaultModelSelectionByProjectID: [String: T3ModelSelection]
        let fallbackModelSelection: T3ModelSelection?
        let fallbackRuntimeMode: String?
    }

    private struct ShellSnapshot: Decodable {
        let projects: [Project]?
        let threads: [ThreadRecord]
    }

    private struct ModelSelectionRecord: Decodable {
        let instanceId: String?
        let provider: String?
        let model: String?

        var resolved: T3ModelSelection? {
            let rawInstance = (instanceId ?? provider)?
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let rawModel = model?.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let rawInstance, !rawInstance.isEmpty,
                  let rawModel, !rawModel.isEmpty
            else {
                return nil
            }
            return T3ModelSelection(instanceId: rawInstance, model: rawModel)
        }
    }

    private struct Project: Decodable {
        let id: String
        let title: String?
        let workspaceRoot: String?
        let defaultModelSelection: ModelSelectionRecord?
        let archivedAt: String?
        let updatedAt: String?
    }

    private struct Lineage: Decodable {
        let parentThreadId: String?
        let relationshipToParent: String?
        let sideChat: Bool?
        let workflowStep: Bool?

        /// Matches T3 Code's `isListedThreadLineage` rule: ordinary forks
        /// (`relationshipToParent == "fork"`) stay listed, while subagents,
        /// side chats, and workflow steps are excluded from thread lists.
        var isListed: Bool {
            relationshipToParent != "subagent"
                && sideChat != true
                && workflowStep != true
        }
    }

    private struct PullRequestRef: Decodable {
        let number: Int?
    }

    private struct AnyJSONValue: Decodable {
        init(from decoder: Decoder) throws {
            let container = try decoder.singleValueContainer()
            if container.decodeNil() {
                return
            }
            if (try? container.decode(Bool.self)) != nil {
                return
            }
            if (try? container.decode(Double.self)) != nil {
                return
            }
            if (try? container.decode(String.self)) != nil {
                return
            }
            if (try? container.decode([AnyJSONValue].self)) != nil {
                return
            }
            if (try? container.decode([String: AnyJSONValue].self)) != nil {
                return
            }
        }
    }

    private struct ThreadRecord: Decodable {
        let id: String
        let projectId: String?
        let title: String?
        let status: String?
        let activeRunId: String?
        let activityRunStatus: String?
        let pinnedAt: String?
        let pinOrderKey: String?
        let activeOrderKey: String?
        let settledAt: String?
        let snoozedAt: String?
        let snoozedUntil: String?
        let archivedAt: String?
        let deletedAt: String?
        let updatedAt: String?
        let branch: String?
        let modelSelection: ModelSelectionRecord?
        let runtimeMode: String?
        let lineage: Lineage?
        let pendingRuntimeRequest: AnyJSONValue?
        let linkedPullRequest: PullRequestRef?
        let branchPullRequest: PullRequestRef?
        let pullRequests: [PullRequestRef]?
    }

    static func parse(
        data: Data,
        environmentID: String,
        serverOrigin: String
    ) throws -> [T3ThreadSummary] {
        try parseSnapshot(
            data: data,
            environmentID: environmentID,
            serverOrigin: serverOrigin
        ).threads
    }

    static func parseSnapshot(
        data: Data,
        environmentID: String,
        serverOrigin: String
    ) throws -> ParsedShellSnapshot {
        let snapshot = try JSONDecoder().decode(ShellSnapshot.self, from: data)
        var projectNamesByID: [String: String] = [:]
        for project in snapshot.projects ?? [] {
            let title = project.title?.trimmingCharacters(in: .whitespacesAndNewlines)
            if let title, !title.isEmpty {
                projectNamesByID[project.id] = title
            } else if let root = project.workspaceRoot, !root.isEmpty {
                projectNamesByID[project.id] = URL(fileURLWithPath: root).lastPathComponent
            }
        }

        let eligible = snapshot.threads.filter { thread in
            thread.deletedAt == nil
                && thread.archivedAt == nil
                && (thread.lineage?.isListed ?? true)
        }

        var latestThreadUpdatedAtByProjectID: [String: String] = [:]
        var latestModelByProjectID: [String: (updatedAt: String, selection: T3ModelSelection)] = [:]
        var fallbackModelSelection: (updatedAt: String, selection: T3ModelSelection)?
        var fallbackRuntimeMode: (updatedAt: String, mode: String)?

        for thread in eligible {
            let stamp = thread.updatedAt ?? ""
            if let projectId = thread.projectId {
                if let existing = latestThreadUpdatedAtByProjectID[projectId] {
                    if stamp > existing {
                        latestThreadUpdatedAtByProjectID[projectId] = stamp
                    }
                } else {
                    latestThreadUpdatedAtByProjectID[projectId] = stamp
                }
                if let selection = thread.modelSelection?.resolved {
                    if let existing = latestModelByProjectID[projectId] {
                        if stamp >= existing.updatedAt {
                            latestModelByProjectID[projectId] = (stamp, selection)
                        }
                    } else {
                        latestModelByProjectID[projectId] = (stamp, selection)
                    }
                }
            }
            if let selection = thread.modelSelection?.resolved {
                if let existing = fallbackModelSelection {
                    if stamp >= existing.updatedAt {
                        fallbackModelSelection = (stamp, selection)
                    }
                } else {
                    fallbackModelSelection = (stamp, selection)
                }
            }
            if let mode = thread.runtimeMode?.trimmingCharacters(in: .whitespacesAndNewlines),
               !mode.isEmpty {
                if let existing = fallbackRuntimeMode {
                    if stamp >= existing.updatedAt {
                        fallbackRuntimeMode = (stamp, mode)
                    }
                } else {
                    fallbackRuntimeMode = (stamp, mode)
                }
            }
        }

        let archivedProjectIDs = Set(
            (snapshot.projects ?? [])
                .filter { $0.archivedAt != nil }
                .map(\.id)
        )
        let projects: [T3ProjectSummary] = (snapshot.projects ?? [])
            .filter { $0.archivedAt == nil }
            .compactMap { project -> T3ProjectSummary? in
                guard let root = project.workspaceRoot?
                    .trimmingCharacters(in: .whitespacesAndNewlines),
                    !root.isEmpty
                else {
                    return nil
                }
                return T3ProjectSummary(
                    id: project.id,
                    title: project.title,
                    workspaceRoot: root,
                    defaultModelSelection: project.defaultModelSelection?.resolved,
                    updatedAt: project.updatedAt
                )
            }
            .sorted { lhs, rhs in
                let lhsStamp = latestThreadUpdatedAtByProjectID[lhs.id] ?? lhs.updatedAt ?? ""
                let rhsStamp = latestThreadUpdatedAtByProjectID[rhs.id] ?? rhs.updatedAt ?? ""
                if lhsStamp != rhsStamp {
                    return lhsStamp > rhsStamp
                }
                return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
            }

        var defaultModelSelectionByProjectID: [String: T3ModelSelection] = [:]
        for project in projects {
            if let configured = project.defaultModelSelection {
                defaultModelSelectionByProjectID[project.id] = configured
            } else if let fromThread = latestModelByProjectID[project.id]?.selection {
                defaultModelSelectionByProjectID[project.id] = fromThread
            }
        }

        let pinned = eligible
            .filter { $0.settledAt == nil && $0.pinnedAt != nil }
            .sorted { lhs, rhs in
                compareOptionalStringsAscending(lhs.pinOrderKey, rhs.pinOrderKey)
                    ?? ((lhs.updatedAt ?? "") > (rhs.updatedAt ?? ""))
            }

        let active = eligible
            .filter { $0.settledAt == nil && $0.pinnedAt == nil }
            .sorted { lhs, rhs in
                compareOptionalStringsAscending(lhs.activeOrderKey, rhs.activeOrderKey)
                    ?? ((lhs.updatedAt ?? "") > (rhs.updatedAt ?? ""))
            }

        let settled = eligible
            .filter { $0.settledAt != nil }
            .sorted { lhs, rhs in
                let lhsImported = lhs.id.hasPrefix("import:")
                let rhsImported = rhs.id.hasPrefix("import:")
                if lhsImported != rhsImported {
                    return !lhsImported
                }
                return (lhs.updatedAt ?? "") > (rhs.updatedAt ?? "")
            }

        let ordered = pinned + active + settled
        let threads = ordered.map { thread in
            let prCount = max(
                thread.pullRequests?.count ?? 0,
                (thread.linkedPullRequest != nil || thread.branchPullRequest != nil) ? 1 : 0
            )
            let isRunning = thread.activeRunId != nil
                || thread.activityRunStatus.map(Self.activeRunStatuses.contains) == true
                || thread.status.map(Self.activeRunStatuses.contains) == true
            return T3ThreadSummary(
                environmentID: environmentID,
                threadID: thread.id,
                title: thread.title,
                projectName: thread.projectId.flatMap { projectNamesByID[$0] },
                serverOrigin: serverOrigin,
                isPinned: thread.pinnedAt != nil,
                isSettled: thread.settledAt != nil,
                isSnoozed: thread.snoozedUntil != nil || thread.snoozedAt != nil,
                isRunning: isRunning,
                needsApproval: thread.pendingRuntimeRequest != nil,
                pullRequestCount: prCount,
                branch: thread.branch,
                updatedAt: thread.updatedAt,
                isImported: thread.id.hasPrefix("import:")
            )
        }
        return ParsedShellSnapshot(
            threads: threads,
            projects: projects,
            archivedProjectIDs: archivedProjectIDs,
            projectNamesByID: projectNamesByID,
            defaultModelSelectionByProjectID: defaultModelSelectionByProjectID,
            fallbackModelSelection: fallbackModelSelection?.selection,
            fallbackRuntimeMode: fallbackRuntimeMode?.mode
        )
    }

    private static func compareOptionalStringsAscending(
        _ lhs: String?,
        _ rhs: String?
    ) -> Bool? {
        switch (lhs, rhs) {
        case let (l?, r?) where l != r:
            return l < r
        case (_?, nil):
            return true
        case (nil, _?):
            return false
        default:
            return nil
        }
    }
}

/// Prepared loopback origin and host-isolated WebKit store ready for a webview.
struct T3PreparedWebViewEndpoint: Sendable {
    let origin: URL
    let dataStoreIdentifier: UUID
    let environmentID: String
    let usedFastPath: Bool
    let listenerLease: T3CodeLocalForwardListener.ViewLease?

    init(
        origin: URL,
        dataStoreIdentifier: UUID,
        environmentID: String,
        usedFastPath: Bool = false,
        listenerLease: T3CodeLocalForwardListener.ViewLease? = nil
    ) {
        self.origin = origin
        self.dataStoreIdentifier = dataStoreIdentifier
        self.environmentID = environmentID
        self.usedFastPath = usedFastPath
        self.listenerLease = listenerLease
    }
}

/// Manages a user-private (`0700`) directory for OpenSSH Unix-domain tunnel
/// sockets so no other local account can traverse, connect to, or hijack the
/// upstream SSH forward path.
enum T3CodePrivateSocketDirectory {
    static func makeSocketPath() -> String? {
        let uid = getuid()
        let candidates = [
            URL(fileURLWithPath: NSTemporaryDirectory(), isDirectory: true)
                .appendingPathComponent("gh-t3-\(uid)", isDirectory: true),
            URL(fileURLWithPath: "/tmp/gh-t3-\(uid)", isDirectory: true),
        ]
        let fileName = "\(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()).sock"
        for directory in candidates {
            let dirPath = directory.path
            guard !dirPath.contains(":") else { continue }
            let socketPath = directory.appendingPathComponent(fileName).path
            // macOS `sockaddr_un.sun_path` holds at most 104 bytes including NUL.
            guard socketPath.utf8.count < 100 else { continue }
            if ensurePrivateDirectory(at: dirPath, uid: uid) {
                return socketPath
            }
        }
        return nil
    }

    private static func ensurePrivateDirectory(at path: String, uid: uid_t) -> Bool {
        if Darwin.mkdir(path, 0o700) != 0, errno != EEXIST {
            return false
        }
        var st = stat()
        guard Darwin.lstat(path, &st) == 0 else { return false }
        guard (st.st_mode & S_IFMT) == S_IFDIR, st.st_uid == uid else {
            return false
        }
        if (st.st_mode & 0o777) != 0o700 {
            guard Darwin.chmod(path, 0o700) == 0 else { return false }
        }
        return true
    }
}

/// Kernel-verified identity of a local T3 Code server process (PID, UID, and
/// exact process start timestamp so OS PID wrap-around reuse cannot spoof an
/// exited process).
struct T3CodeLocalProcessIdentity: Equatable, Hashable, Sendable {
    let pid: Int32
    let uid: uid_t
    let startSeconds: UInt64
    let startMicroseconds: UInt64
}

/// Exact loopback IP address family owned by a local T3 Code server socket.
enum T3CodeLoopbackAddressFamily: String, Equatable, Hashable, Sendable {
    case ipv4
    case ipv6

    static func allowedFamilies(for originURL: URL) -> [T3CodeLoopbackAddressFamily] {
        guard let host = originURL.host?.lowercased() else {
            return []
        }
        switch host {
        case "127.0.0.1":
            return [.ipv4]
        case "::1", "[::1]":
            return [.ipv6]
        case "localhost":
            return [.ipv4, .ipv6]
        default:
            return []
        }
    }
}

/// Verified local T3 Code server process and the exact loopback address family
/// (`127.0.0.1` or `::1`) on which that process owns a listening TCP socket.
struct T3CodeVerifiedLocalEndpoint: Equatable, Hashable, Sendable {
    let identity: T3CodeLocalProcessIdentity
    let family: T3CodeLoopbackAddressFamily
}

protocol T3CodeLocalProcessVerifying: Sendable {
    /// Verifies that `pid` is alive, owned by the current user, and holds a
    /// TCP listening socket bound to an exact loopback address (`127.0.0.1` or
    /// `::1`) on `port` matching one of `allowedFamilies`.
    func verifyListeningProcess(
        pid: Int32,
        port: UInt16,
        allowedFamilies: [T3CodeLoopbackAddressFamily]
    ) -> T3CodeVerifiedLocalEndpoint?
    /// Re-verifies that the exact previously verified process identity still
    /// owns a TCP listening socket bound to the exact loopback address for
    /// `family` on `port`.
    func isProcessListening(
        identity: T3CodeLocalProcessIdentity,
        port: UInt16,
        family: T3CodeLoopbackAddressFamily
    ) -> Bool
}

/// Uses macOS `libproc` (`PROC_PIDTBSDINFO`, `PROC_PIDLISTFDS`,
/// `PROC_PIDFDSOCKETINFO`) to confirm that an exact loopback endpoint
/// (`127.0.0.1:<port>` or `[::1]:<port>`) is owned by the current-user T3 Code
/// server process recorded in `server-runtime.json`, rejecting wildcard binds,
/// mismatched address families, replacement processes, or other local users.
struct T3CodeLocalProcessVerifier: T3CodeLocalProcessVerifying {
    private static let ipv4LoopbackAddress = inet_addr("127.0.0.1")

    func verifyListeningProcess(
        pid: Int32,
        port: UInt16,
        allowedFamilies: [T3CodeLoopbackAddressFamily]
    ) -> T3CodeVerifiedLocalEndpoint? {
        guard pid > 0, port > 0, !allowedFamilies.isEmpty else { return nil }
        var bsd = proc_bsdinfo()
        let bsdSize = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &bsd, bsdSize) == bsdSize else {
            return nil
        }
        guard bsd.pbi_uid == getuid() else {
            return nil
        }
        let ownedFamilies = processOwnedLoopbackFamilies(pid: pid, port: port)
        guard let matchedFamily = allowedFamilies.first(where: { ownedFamilies.contains($0) })
        else {
            return nil
        }
        let identity = T3CodeLocalProcessIdentity(
            pid: pid,
            uid: bsd.pbi_uid,
            startSeconds: bsd.pbi_start_tvsec,
            startMicroseconds: bsd.pbi_start_tvusec
        )
        return T3CodeVerifiedLocalEndpoint(identity: identity, family: matchedFamily)
    }

    func isProcessListening(
        identity: T3CodeLocalProcessIdentity,
        port: UInt16,
        family: T3CodeLoopbackAddressFamily
    ) -> Bool {
        guard let current = verifyListeningProcess(
            pid: identity.pid,
            port: port,
            allowedFamilies: [family]
        ) else {
            return false
        }
        return current.identity == identity && current.family == family
    }

    private func processOwnedLoopbackFamilies(
        pid: Int32,
        port: UInt16
    ) -> Set<T3CodeLoopbackAddressFamily> {
        let initialBytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, nil, 0)
        guard initialBytes > 0 else { return [] }
        let stride = MemoryLayout<proc_fdinfo>.stride
        // Allocate slightly extra room in case the process opened new FDs.
        let capacity = max(1, Int(initialBytes) / stride + 16)
        var fdInfos = [proc_fdinfo](repeating: proc_fdinfo(), count: capacity)
        let actualBytes = fdInfos.withUnsafeMutableBytes { raw -> Int32 in
            guard let base = raw.baseAddress else { return 0 }
            return proc_pidinfo(pid, PROC_PIDLISTFDS, 0, base, Int32(raw.count))
        }
        guard actualBytes > 0 else { return [] }
        let count = Int(actualBytes) / stride
        let sockInfoSize = Int32(MemoryLayout<socket_fdinfo>.size)

        var families: Set<T3CodeLoopbackAddressFamily> = []
        for idx in 0 ..< min(count, fdInfos.count) {
            let entry = fdInfos[idx]
            guard entry.proc_fdtype == UInt32(PROX_FDTYPE_SOCKET) else { continue }
            var sinfo = socket_fdinfo()
            guard proc_pidfdinfo(
                pid,
                entry.proc_fd,
                PROC_PIDFDSOCKETINFO,
                &sinfo,
                sockInfoSize
            ) == sockInfoSize else {
                continue
            }
            guard sinfo.psi.soi_kind == SOCKINFO_TCP else { continue }
            let tcp = sinfo.psi.soi_proto.pri_tcp
            guard tcp.tcpsi_state == TSI_S_LISTEN else { continue }
            let ini = tcp.tcpsi_ini
            let lport = UInt16(bigEndian: UInt16(truncatingIfNeeded: ini.insi_lport))
            guard lport == port else { continue }
            let vflag = ini.insi_vflag
            if (vflag & UInt8(INI_IPV4)) != 0,
               (vflag & UInt8(INI_IPV6)) == 0,
               ini.insi_laddr.ina_46.i46a_addr4.s_addr == Self.ipv4LoopbackAddress {
                families.insert(.ipv4)
            } else if (vflag & UInt8(INI_IPV6)) != 0,
                      Self.isIPv6Loopback(ini.insi_laddr.ina_6) {
                families.insert(.ipv6)
            }
        }
        return families
    }

    private static func isIPv6Loopback(_ address: in6_addr) -> Bool {
        var actual = address
        var expected = in6addr_loopback
        return withUnsafeBytes(of: &actual) { actualBytes in
            withUnsafeBytes(of: &expected) { expectedBytes in
                actualBytes.elementsEqual(expectedBytes)
            }
        }
    }
}

/// App-owned loopback TCP listener (`127.0.0.1:<localPort>`) that proxies
/// connections exclusively to a verified upstream socket (in production, an
/// OpenSSH `-O forward` Unix domain socket inside a `0700` user-private
/// directory, or a kernel-verified local T3 Code server process).
///
/// The listening socket stays bound on `127.0.0.1:<localPort>` even after
/// `detachUpstream()` stops forwarding, until every `WKWebView` and in-flight
/// authenticated operation holding a `ViewLease` for this origin has finished.
/// That prevents another local account from claiming the freed loopback port
/// and stealing session cookies.
final class T3CodeLocalForwardListener: @unchecked Sendable {
    enum Upstream: Equatable, Sendable {
        case unixSocket(String)
        case loopbackIPv4(port: UInt16)
        case loopbackIPv6(port: UInt16)
    }

    final class ViewLease: @unchecked Sendable {
        let origin: URL
        private var listener: T3CodeLocalForwardListener?
        private let lock = NSLock()

        fileprivate init(origin: URL, listener: T3CodeLocalForwardListener) {
            self.origin = origin
            self.listener = listener
        }

        func release() {
            let retainedListener = lock.withLock { () -> T3CodeLocalForwardListener? in
                let current = listener
                listener = nil
                return current
            }
            retainedListener?.releaseViewLease()
        }

        deinit {
            release()
        }
    }

    /// One proxied connection. Each direction holds at most one read that its
    /// destination has not taken yet, so a peer that stops reading holds back
    /// only its own direction.
    private struct Relay {
        struct Direction {
            var pending: [UInt8] = []
            var sourceEnded = false
        }

        private static let readable = Int16(POLLIN | POLLHUP | POLLERR | POLLNVAL)
        private static let writable = Int16(POLLOUT | POLLHUP | POLLERR | POLLNVAL)

        let clientFD: Int32
        let upstreamFD: Int32
        var toUpstream = Direction()
        var toClient = Direction()

        var isFinished: Bool {
            toUpstream.sourceEnded && toClient.sourceEnded
        }

        var clientEvents: Int16 {
            Self.events(reading: toUpstream, writing: toClient)
        }

        var upstreamEvents: Int16 {
            Self.events(reading: toClient, writing: toUpstream)
        }

        private static func events(reading: Direction, writing: Direction) -> Int16 {
            var events: Int32 = 0
            if !reading.sourceEnded, reading.pending.isEmpty {
                events |= POLLIN
            }
            if !writing.pending.isEmpty {
                events |= POLLOUT
            }
            return Int16(events)
        }

        /// Moves the bytes that are ready in each direction without blocking.
        /// Returns `false` when the connection failed and must close.
        mutating func service(
            clientRevents: Int16,
            upstreamRevents: Int16,
            buffer: inout [UInt8]
        ) -> Bool {
            Self.move(
                &toUpstream,
                from: clientFD,
                sourceRevents: clientRevents,
                to: upstreamFD,
                destinationRevents: upstreamRevents,
                buffer: &buffer
            )
                && Self.move(
                    &toClient,
                    from: upstreamFD,
                    sourceRevents: upstreamRevents,
                    to: clientFD,
                    destinationRevents: clientRevents,
                    buffer: &buffer
                )
        }

        private static func move(
            _ direction: inout Direction,
            from source: Int32,
            sourceRevents: Int16,
            to destination: Int32,
            destinationRevents: Int16,
            buffer: inout [UInt8]
        ) -> Bool {
            if !direction.pending.isEmpty {
                guard (destinationRevents & writable) != 0 else { return true }
                let written = Darwin.write(destination, direction.pending, direction.pending.count)
                if written > 0 {
                    direction.pending.removeFirst(written)
                    return true
                }
                return written < 0 && (errno == EAGAIN || errno == EINTR)
            }

            guard !direction.sourceEnded, (sourceRevents & readable) != 0 else { return true }
            let count = Darwin.read(source, &buffer, buffer.count)
            if count > 0 {
                let written = Darwin.write(destination, buffer, count)
                if written < 0 {
                    guard errno == EAGAIN || errno == EINTR else { return false }
                    direction.pending = Array(buffer[..<count])
                } else if written < count {
                    direction.pending = Array(buffer[written ..< count])
                }
                return true
            }
            if count == 0 {
                // Nothing is pending here, so the end of stream can pass on now.
                direction.sourceEnded = true
                Darwin.shutdown(destination, SHUT_WR)
                return true
            }
            return errno == EAGAIN || errno == EINTR
        }
    }

    /// Owns every descriptor the listener loop closes: the listening socket,
    /// the wake pipe, and both sockets of each relayed connection. Waking,
    /// shutting down, and closing all happen under one lock, so teardown never
    /// touches a closed or recycled FD.
    private final class DescriptorState: @unchecked Sendable {
        private let lock = NSLock()
        private var listenFD: Int32
        private var wakeReadFD: Int32
        private var wakeWriteFD: Int32
        private var shutdownSignaled = false
        private var relaysDetached = false
        private var relaySockets: Set<Int32> = []
        private var pendingRelays: [Relay] = []

        init(listenFD: Int32, wakeReadFD: Int32, wakeWriteFD: Int32) {
            self.listenFD = listenFD
            self.wakeReadFD = wakeReadFD
            self.wakeWriteFD = wakeWriteFD
        }

        var isShutdownSignaled: Bool {
            lock.withLock { shutdownSignaled }
        }

        var areRelaysDetached: Bool {
            lock.withLock { relaysDetached }
        }

        var trackedRelayDescriptors: Set<Int32> {
            lock.withLock { relaySockets }
        }

        /// Tells the loop to stop and close everything it owns.
        func signalShutdown() {
            lock.withLock {
                shutdownSignaled = true
                wakeLoop()
            }
        }

        /// Hands a connected pair to the loop. Returns `false` once relays are
        /// detached; the caller then still owns both descriptors.
        func enqueueRelay(clientFD: Int32, upstreamFD: Int32) -> Bool {
            lock.withLock {
                guard !relaysDetached else { return false }
                relaySockets.insert(clientFD)
                relaySockets.insert(upstreamFD)
                pendingRelays.append(Relay(clientFD: clientFD, upstreamFD: upstreamFD))
                wakeLoop()
                return true
            }
        }

        func takePendingRelays() -> [Relay] {
            lock.withLock {
                defer { pendingRelays = [] }
                return pendingRelays
            }
        }

        /// Ends every relayed connection for good and wakes the loop to close
        /// them.
        func detachRelays() {
            lock.withLock {
                relaysDetached = true
                for fd in relaySockets {
                    Darwin.shutdown(fd, SHUT_RDWR)
                }
                wakeLoop()
            }
        }

        func closeRelay(_ relay: Relay) {
            lock.withLock {
                for fd in [relay.clientFD, relay.upstreamFD] where relaySockets.remove(fd) != nil {
                    Darwin.close(fd)
                }
            }
        }

        func closeLoopDescriptors() {
            lock.withLock {
                shutdownSignaled = true
                relaysDetached = true
                for fd in relaySockets {
                    Darwin.close(fd)
                }
                relaySockets = []
                pendingRelays = []
                if listenFD >= 0 {
                    Darwin.close(listenFD)
                    listenFD = -1
                }
                if wakeReadFD >= 0 {
                    Darwin.close(wakeReadFD)
                    wakeReadFD = -1
                }
                if wakeWriteFD >= 0 {
                    Darwin.close(wakeWriteFD)
                    wakeWriteFD = -1
                }
            }
        }

        /// The pipe is non-blocking: when it is already full the loop is about
        /// to wake anyway, so a failed write needs no handling.
        private func wakeLoop() {
            guard wakeWriteFD >= 0 else { return }
            var byte: UInt8 = 1
            _ = Darwin.write(wakeWriteFD, &byte, 1)
        }

        deinit {
            closeLoopDescriptors()
        }
    }

    private static let acceptQueueKey = DispatchSpecificKey<Bool>()

    let localPort: Int
    let localOrigin: URL

    private let listenFD: Int32
    private let wakeReadFD: Int32
    private let descriptors: DescriptorState
    private let upstreamGuard: (@Sendable () -> Bool)?
    private let acceptQueue = DispatchQueue(label: "t3.local.forward.listener", qos: .userInitiated)
    private let acceptLoopFinished = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var upstream: Upstream?
    private var activeViewCount = 0
    private var listenerClosed = false

    var isListenerBound: Bool {
        lock.withLock { !listenerClosed }
    }

    var isUpstreamActive: Bool {
        lock.withLock { !listenerClosed && upstream != nil }
    }

    var trackedRelayDescriptors: Set<Int32> {
        descriptors.trackedRelayDescriptors
    }

    init(
        upstream: Upstream,
        upstreamGuard: (@Sendable () -> Bool)? = nil
    ) throws {
        var pipeFDs: [Int32] = [-1, -1]
        guard Darwin.pipe(&pipeFDs) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else {
            let code = Int(errno)
            Darwin.close(pipeFDs[0])
            Darwin.close(pipeFDs[1])
            throw NSError(domain: NSPOSIXErrorDomain, code: code)
        }

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

        let bound = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, Darwin.listen(fd, 64) == 0 else {
            let code = Int(errno)
            Darwin.close(fd)
            Darwin.close(pipeFDs[0])
            Darwin.close(pipeFDs[1])
            throw NSError(domain: NSPOSIXErrorDomain, code: code)
        }

        var actual = sockaddr_in()
        var length = socklen_t(MemoryLayout<sockaddr_in>.size)
        let named = withUnsafeMutablePointer(to: &actual) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(fd, sockPtr, &length)
            }
        }
        let port = Int(UInt16(bigEndian: actual.sin_port))
        guard named == 0, port > 0 else {
            Darwin.close(fd)
            Darwin.close(pipeFDs[0])
            Darwin.close(pipeFDs[1])
            throw T3CodeEndpointError.tunnelFailed("Unable to inspect bound loopback port.")
        }

        // One loop serves the listening socket, the wake pipe, and every
        // relayed connection, so none of them may block it.
        for descriptor in [fd, pipeFDs[0], pipeFDs[1]] {
            Self.makeNonBlocking(descriptor)
        }

        listenFD = fd
        wakeReadFD = pipeFDs[0]
        descriptors = DescriptorState(
            listenFD: fd,
            wakeReadFD: pipeFDs[0],
            wakeWriteFD: pipeFDs[1]
        )
        self.upstreamGuard = upstreamGuard
        localPort = port
        localOrigin = URL(string: "http://127.0.0.1:\(port)")!
        self.upstream = upstream
        acceptQueue.setSpecific(key: Self.acceptQueueKey, value: true)
        startAccepting()
    }

    deinit {
        let shouldClose = lock.withLock { () -> Bool in
            upstream = nil
            descriptors.detachRelays()
            guard !listenerClosed else { return false }
            listenerClosed = true
            return true
        }
        if shouldClose {
            finishClosingListener()
        }
    }

    func retainViewLease() -> ViewLease? {
        let acquired = lock.withLock { () -> Bool in
            guard !listenerClosed, upstream != nil else { return false }
            activeViewCount += 1
            return true
        }
        guard acquired else { return nil }
        return ViewLease(origin: localOrigin, listener: self)
    }

    /// Stops forwarding immediately: shuts down every proxied socket and wakes
    /// the loop to close them. Holding `lock` keeps a connection that is still
    /// being set up from joining afterwards. Keeps `listenFD` bound until all
    /// leases release.
    func detachUpstream() {
        let shouldClose = lock.withLock { () -> Bool in
            upstream = nil
            descriptors.detachRelays()
            let closeNow = !listenerClosed && activeViewCount == 0
            if closeNow {
                listenerClosed = true
            }
            return closeNow
        }
        if shouldClose {
            finishClosingListener()
        }
    }

    private func releaseViewLease() {
        let shouldClose = lock.withLock { () -> Bool in
            activeViewCount = max(0, activeViewCount - 1)
            guard !listenerClosed, upstream == nil, activeViewCount == 0 else {
                return false
            }
            listenerClosed = true
            return true
        }
        if shouldClose {
            finishClosingListener()
        }
    }

    /// Wakes the loop via the self-pipe so its `defer` closes `listenFD`, the
    /// pipe, and any remaining relayed sockets after it leaves `poll()`. Never
    /// waits on `acceptLoopFinished` if called from `acceptQueue`.
    private func finishClosingListener() {
        descriptors.signalShutdown()
        if DispatchQueue.getSpecific(key: Self.acceptQueueKey) != true {
            acceptLoopFinished.wait()
        }
    }

    /// Runs the listener's single loop: it accepts page connections and relays
    /// every proxied connection. It sleeps in `poll()` until a socket is ready
    /// or the wake pipe is written, so idle connections cost no thread and no
    /// timer.
    private func startAccepting() {
        let listenFD = listenFD
        let wakeReadFD = wakeReadFD
        let descriptors = descriptors
        let finished = acceptLoopFinished
        acceptQueue.async { [weak self] in
            defer {
                descriptors.closeLoopDescriptors()
                finished.signal()
            }
            var relays: [Relay] = []
            var buffer = [UInt8](repeating: 0, count: 65536)
            while true {
                let isClosed = { () -> Bool in
                    guard let self else { return true }
                    return self.lock.withLock { self.listenerClosed }
                }()
                if isClosed || descriptors.isShutdownSignaled {
                    break
                }

                relays.append(contentsOf: descriptors.takePendingRelays())
                if descriptors.areRelaysDetached {
                    relays.forEach(descriptors.closeRelay)
                    relays.removeAll()
                }

                var fds = [
                    pollfd(fd: listenFD, events: Int16(POLLIN), revents: 0),
                    pollfd(fd: wakeReadFD, events: Int16(POLLIN), revents: 0),
                ]
                for relay in relays {
                    // `poll()` skips a negative descriptor. A socket with
                    // nothing to wait for must be skipped, or `poll()` would
                    // report its hangup on every pass.
                    let clientEvents = relay.clientEvents
                    let upstreamEvents = relay.upstreamEvents
                    fds.append(pollfd(
                        fd: clientEvents == 0 ? -1 : relay.clientFD,
                        events: clientEvents,
                        revents: 0
                    ))
                    fds.append(pollfd(
                        fd: upstreamEvents == 0 ? -1 : relay.upstreamFD,
                        events: upstreamEvents,
                        revents: 0
                    ))
                }
                let ready = fds.withUnsafeMutableBufferPointer { buf in
                    Darwin.poll(buf.baseAddress, nfds_t(buf.count), -1)
                }
                if ready < 0 {
                    if errno == EINTR {
                        continue
                    }
                    break
                }
                if (fds[1].revents & Int16(POLLERR | POLLNVAL)) != 0 {
                    break
                }
                if (fds[1].revents & Int16(POLLIN)) != 0 {
                    while Darwin.read(wakeReadFD, &buffer, buffer.count) > 0 {}
                }

                var open: [Relay] = []
                open.reserveCapacity(relays.count)
                for (index, var relay) in relays.enumerated() {
                    let alive = relay.service(
                        clientRevents: fds[2 + 2 * index].revents,
                        upstreamRevents: fds[3 + 2 * index].revents,
                        buffer: &buffer
                    )
                    if alive, !relay.isFinished {
                        open.append(relay)
                    } else {
                        descriptors.closeRelay(relay)
                    }
                }
                relays = open

                if (fds[0].revents & Int16(POLLERR | POLLNVAL)) != 0 {
                    break
                }
                guard (fds[0].revents & Int16(POLLIN)) != 0 else {
                    continue
                }
                let shouldAccept = { () -> Bool in
                    guard let self else { return false }
                    return self.lock.withLock { !self.listenerClosed }
                }()
                guard shouldAccept, !descriptors.isShutdownSignaled else {
                    break
                }
                let clientFD = Darwin.accept(listenFD, nil, nil)
                if clientFD < 0 {
                    if errno == EINTR || errno == EWOULDBLOCK || errno == ECONNABORTED {
                        continue
                    }
                    break
                }
                DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                    guard let self else {
                        Self.resetAndClose(clientFD)
                        return
                    }
                    connectRelay(clientFD: clientFD)
                }
            }
        }
    }

    /// Connects one accepted page connection to the upstream and hands the pair
    /// to the loop. Runs off the loop because the ownership checks and
    /// `connect()` can block.
    private func connectRelay(clientFD: Int32) {
        Self.disableSigPipe(clientFD)
        guard let target = lock.withLock({ upstream }) else {
            Self.resetAndClose(clientFD)
            return
        }
        if let upstreamGuard, !upstreamGuard() {
            detachUpstream()
            Self.resetAndClose(clientFD)
            return
        }
        guard let upstreamFD = Self.connectUpstream(target) else {
            Self.resetAndClose(clientFD)
            return
        }
        // Re-verify process ownership AFTER `connect()` completes (and before
        // forwarding any request bytes) to close any sub-millisecond exit race.
        if let upstreamGuard, !upstreamGuard() {
            Darwin.close(upstreamFD)
            detachUpstream()
            Self.resetAndClose(clientFD)
            return
        }

        Self.makeNonBlocking(clientFD)
        Self.makeNonBlocking(upstreamFD)
        let registered = lock.withLock {
            upstream == target
                && descriptors.enqueueRelay(clientFD: clientFD, upstreamFD: upstreamFD)
        }
        if !registered {
            Darwin.close(upstreamFD)
            Self.resetAndClose(clientFD)
        }
    }

    private static func connectUpstream(_ target: Upstream) -> Int32? {
        switch target {
        case let .unixSocket(path):
            let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
            guard fd >= 0 else { return nil }
            disableSigPipe(fd)

            var addr = sockaddr_un()
            addr.sun_family = sa_family_t(AF_UNIX)
            let pathBytes = Array(path.utf8)
            let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
            guard pathBytes.count < maxLen else {
                Darwin.close(fd)
                return nil
            }
            withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
                ptr.withMemoryRebound(to: UInt8.self, capacity: maxLen) { dest in
                    for idx in 0 ..< pathBytes.count {
                        dest[idx] = pathBytes[idx]
                    }
                    dest[pathBytes.count] = 0
                }
            }
            let addrLen = socklen_t(MemoryLayout<sockaddr_un>.size)
            let connected = withUnsafePointer(to: &addr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.connect(fd, sockPtr, addrLen)
                }
            }
            guard connected == 0 else {
                Darwin.close(fd)
                return nil
            }
            return fd

        case let .loopbackIPv4(port):
            return connectIPv4Loopback(port: port)

        case let .loopbackIPv6(port):
            return connectIPv6Loopback(port: port)
        }
    }

    private static func connectIPv4Loopback(port: UInt16) -> Int32? {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        disableSigPipe(fd)

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

        let connected = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0 else {
            Darwin.close(fd)
            return nil
        }
        return fd
    }

    private static func connectIPv6Loopback(port: UInt16) -> Int32? {
        let fd = Darwin.socket(AF_INET6, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        disableSigPipe(fd)

        var addr = sockaddr_in6()
        addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        addr.sin6_family = sa_family_t(AF_INET6)
        addr.sin6_port = port.bigEndian
        addr.sin6_addr = in6addr_loopback

        let connected = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in6>.size))
            }
        }
        guard connected == 0 else {
            Darwin.close(fd)
            return nil
        }
        return fd
    }

    private static func makeNonBlocking(_ fd: Int32) {
        let flags = fcntl(fd, F_GETFL)
        if flags >= 0 {
            _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
        }
    }

    private static func disableSigPipe(_ fd: Int32) {
        var noSigPipe: Int32 = 1
        _ = setsockopt(
            fd,
            SOL_SOCKET,
            SO_NOSIGPIPE,
            &noSigPipe,
            socklen_t(MemoryLayout<Int32>.size)
        )
    }

    private static func resetAndClose(_ fd: Int32) {
        var lingerOpt = linger(l_onoff: 1, l_linger: 0)
        _ = setsockopt(
            fd,
            SOL_SOCKET,
            SO_LINGER,
            &lingerOpt,
            socklen_t(MemoryLayout<linger>.size)
        )
        Darwin.close(fd)
    }
}

/// App-owned loopback proxy for a local macOS T3 Code server. Verifies via
/// `libproc` before and after every upstream `connect()` that the exact
/// current-user server PID/start-time still owns its exact loopback endpoint
/// (`127.0.0.1:<port>` or `[::1]:<port>`), watches for immediate process exit
/// via `EVFILT_PROC`, and keeps the browser-facing port bound until every view
/// and operation lease releases.
final class T3CodeLocalServerProxy: T3CodeSSHTunneling, @unchecked Sendable {
    let localPort: Int
    let remoteHost: T3CodeLoopbackHost
    let remotePort: Int
    let routeIdentity = "local"
    let destinationKey = "local"
    let localOrigin: URL
    let processIdentity: T3CodeLocalProcessIdentity
    let addressFamily: T3CodeLoopbackAddressFamily

    private let listener: T3CodeLocalForwardListener
    private let verifier: any T3CodeLocalProcessVerifying
    private let lock = NSLock()
    private var exitSource: (any DispatchSourceProcess)?

    init(
        processIdentity: T3CodeLocalProcessIdentity,
        remotePort: Int,
        addressFamily: T3CodeLoopbackAddressFamily,
        verifier: any T3CodeLocalProcessVerifying
    ) throws {
        self.processIdentity = processIdentity
        remoteHost = addressFamily == .ipv6 ? .ipv6 : .ipv4
        self.remotePort = remotePort
        self.addressFamily = addressFamily
        self.verifier = verifier
        let portU16 = UInt16(remotePort)
        let upstream: T3CodeLocalForwardListener.Upstream = switch addressFamily {
        case .ipv4:
            .loopbackIPv4(port: portU16)
        case .ipv6:
            .loopbackIPv6(port: portU16)
        }
        let listener = try T3CodeLocalForwardListener(
            upstream: upstream,
            upstreamGuard: {
                verifier.isProcessListening(
                    identity: processIdentity,
                    port: portU16,
                    family: addressFamily
                )
            }
        )
        self.listener = listener
        localPort = listener.localPort
        localOrigin = listener.localOrigin

        // Watch live local server PIDs for immediate exit so active WebSocket /
        // keep-alive streams terminate as soon as the server exits.
        if processIdentity.pid > 0,
           processIdentity.pid != getpid(),
           Darwin.kill(processIdentity.pid, 0) == 0 {
            let source = DispatchSource.makeProcessSource(
                identifier: processIdentity.pid,
                eventMask: .exit,
                queue: DispatchQueue.global(qos: .userInitiated)
            )
            source.setEventHandler { [weak listener] in
                listener?.detachUpstream()
            }
            exitSource = source
            source.resume()
        }
    }

    deinit {
        let source = lock.withLock { () -> (any DispatchSourceProcess)? in
            let current = exitSource
            exitSource = nil
            return current
        }
        source?.cancel()
        listener.detachUpstream()
    }

    func matches(
        identity: T3CodeLocalProcessIdentity,
        port: Int,
        family: T3CodeLoopbackAddressFamily
    ) -> Bool {
        processIdentity == identity
            && remotePort == port
            && addressFamily == family
            && isControlSocketAlive
    }

    var isControlSocketAlive: Bool {
        listener.isUpstreamActive
            && verifier.isProcessListening(
                identity: processIdentity,
                port: UInt16(remotePort),
                family: addressFamily
            )
    }

    func retainViewLease() -> T3CodeTunnelViewLeaseResult {
        guard isControlSocketAlive, let lease = listener.retainViewLease() else {
            return .unavailable
        }
        return .acquired(lease)
    }

    func isReachable() async throws -> Bool {
        guard isControlSocketAlive else { return false }
        return try await T3CodeSSHTunnel.probeEndpoint(origin: localOrigin, timeout: 1.5)
    }

    func stop() async {
        let source = lock.withLock { () -> (any DispatchSourceProcess)? in
            let current = exitSource
            exitSource = nil
            return current
        }
        source?.cancel()
        listener.detachUpstream()
    }
}

/// Builds OpenSSH multiplexing control commands (`-O forward` / `-O cancel`)
/// against a kwt-leased ControlMaster socket, binding the SSH forward to a
/// user-private (`0700`) Unix domain socket rather than an exposed TCP port.
enum T3CodeSSHTunnelCommand {
    static func controlSocket(in leaseArguments: [String]) -> String? {
        var index = 0
        while index + 1 < leaseArguments.count {
            if leaseArguments[index] == "-S" {
                let value = leaseArguments[index + 1]
                return value.isEmpty ? nil : value
            }
            index += 2
        }
        return nil
    }

    static func forwardArguments(
        controlSocket: String,
        host: SSHHostInfo,
        localSocketPath: String,
        remoteHost: T3CodeLoopbackHost,
        remotePort: Int
    ) -> [String] {
        controlArguments(
            command: "forward",
            controlSocket: controlSocket,
            host: host,
            localSocketPath: localSocketPath,
            remoteHost: remoteHost,
            remotePort: remotePort
        )
    }

    static func cancelArguments(
        controlSocket: String,
        host: SSHHostInfo,
        localSocketPath: String,
        remoteHost: T3CodeLoopbackHost,
        remotePort: Int
    ) -> [String] {
        controlArguments(
            command: "cancel",
            controlSocket: controlSocket,
            host: host,
            localSocketPath: localSocketPath,
            remoteHost: remoteHost,
            remotePort: remotePort
        )
    }

    private static func controlArguments(
        command: String,
        controlSocket: String,
        host: SSHHostInfo,
        localSocketPath: String,
        remoteHost: T3CodeLoopbackHost,
        remotePort: Int
    ) -> [String] {
        // `-F /dev/null` prevents OpenSSH from loading unrelated `LocalForward`
        // or `RemoteForward` rules from `~/.ssh/config` during `-O forward`/`-O cancel`.
        var arguments = ["-F", "/dev/null", "-S", controlSocket, "-O", command]
        if let sshPort = host.port {
            arguments.append(contentsOf: ["-p", String(sshPort)])
        }
        let target = host.user.map { "\($0)@\(host.hostname)" } ?? host.hostname
        arguments.append(contentsOf: [
            "-L", "\(localSocketPath):\(remoteHost.rawValue):\(remotePort)",
            "--", target,
        ])
        return arguments
    }
}

enum T3CodeTunnelViewLeaseResult: Sendable {
    case acquired(T3CodeLocalForwardListener.ViewLease)
    case unavailable
    case notApplicable
}

/// Interface for an active loopback SSH forward so `T3CodeHostEndpoint` can
/// manage verified route-bound tunnels and tests can exercise replacement races
/// deterministically.
protocol T3CodeSSHTunneling: AnyObject, Sendable {
    var localPort: Int { get }
    var remoteHost: T3CodeLoopbackHost { get }
    var remotePort: Int { get }
    var routeIdentity: String { get }
    var destinationKey: String { get }
    var localOrigin: URL { get }
    var isControlSocketAlive: Bool { get }
    func retainViewLease() -> T3CodeTunnelViewLeaseResult
    func isReachable() async throws -> Bool
    func stop() async
}

/// Maintains one app-owned local loopback listener proxying exclusively to an
/// OpenSSH `-O forward` Unix-domain socket (`<private.sock> -> <remoteHost>:<remotePort>`)
/// on a borrowed kwt ControlMaster socket.
final class T3CodeSSHTunnel: T3CodeSSHTunneling, @unchecked Sendable {
    let localPort: Int
    let remoteHost: T3CodeLoopbackHost
    let remotePort: Int
    let routeIdentity: String
    let destinationKey: String
    let localOrigin: URL

    private let host: SSHHostInfo
    private let controlSocket: String
    private let localSocketPath: String
    private let listener: T3CodeLocalForwardListener
    private let connection: KwtSSHConnection

    init(
        host: SSHHostInfo,
        controlSocket: String,
        localSocketPath: String,
        listener: T3CodeLocalForwardListener,
        remoteHost: T3CodeLoopbackHost,
        remotePort: Int,
        connection: KwtSSHConnection
    ) {
        self.host = host
        self.controlSocket = controlSocket
        self.localSocketPath = localSocketPath
        self.listener = listener
        localPort = listener.localPort
        self.remoteHost = remoteHost
        self.remotePort = remotePort
        routeIdentity = connection.routeIdentity
        destinationKey = Self.destinationKey(for: host)
        localOrigin = listener.localOrigin
        self.connection = connection
    }

    static func destinationKey(for host: SSHHostInfo) -> String {
        let user = host.user ?? ""
        let port = host.port.map(String.init) ?? ""
        return "ssh:\(user)@\(host.hostname):\(port)"
    }

    var isControlSocketAlive: Bool {
        Darwin.access(controlSocket, F_OK) == 0 && Darwin.access(localSocketPath, F_OK) == 0
    }

    func retainViewLease() -> T3CodeTunnelViewLeaseResult {
        guard isControlSocketAlive, let lease = listener.retainViewLease() else {
            return .unavailable
        }
        return .acquired(lease)
    }

    func isReachable() async throws -> Bool {
        guard isControlSocketAlive else { return false }
        return try await Self.probeEndpoint(origin: localOrigin, timeout: 1.5)
    }

    func stop() async {
        // Detach upstream first so active streams terminate immediately while
        // keeping `127.0.0.1:<localPort>` bound until every retained view shuts down.
        listener.detachUpstream()
        let cancelArgs = T3CodeSSHTunnelCommand.cancelArguments(
            controlSocket: controlSocket,
            host: host,
            localSocketPath: localSocketPath,
            remoteHost: remoteHost,
            remotePort: remotePort
        )
        _ = await Self.runControlCommand(arguments: cancelArgs, timeout: 5.0)
        _ = Darwin.unlink(localSocketPath)
        try? await connection.release()
    }

    static func open(
        host: SSHHostInfo,
        remoteHost: T3CodeLoopbackHost,
        remotePort: Int,
        expectedRouteIdentity: String,
        commandLease: KwtSSHCommandLease
    ) async throws -> any T3CodeSSHTunneling {
        try Task.checkCancellation()
        let connection = try await commandLease.acquire(on: host)
        guard connection.routeIdentity == expectedRouteIdentity else {
            try? await connection.release()
            throw T3CodeEndpointError.tunnelFailed(
                "SSH route for \(host.hostname) changed while opening T3 Code tunnel."
            )
        }
        guard let controlSocket = T3CodeSSHTunnelCommand.controlSocket(
            in: connection.arguments
        ) else {
            try? await connection.release()
            throw T3CodeEndpointError.tunnelFailed(
                "SSH lease for \(host.hostname) has no control socket for port forwarding."
            )
        }

        var lastError: Error = T3CodeEndpointError.tunnelFailed("Unable to bind local port.")

        for _ in 0 ..< 3 {
            if Task.isCancelled {
                try? await connection.release()
                throw CancellationError()
            }
            guard let localSocketPath = T3CodePrivateSocketDirectory.makeSocketPath() else {
                lastError = T3CodeEndpointError.tunnelFailed(
                    "Unable to prepare private SSH tunnel socket directory."
                )
                continue
            }
            let forwardArgs = T3CodeSSHTunnelCommand.forwardArguments(
                controlSocket: controlSocket,
                host: host,
                localSocketPath: localSocketPath,
                remoteHost: remoteHost,
                remotePort: remotePort
            )
            let forwardResult = await runControlCommand(arguments: forwardArgs, timeout: 8.0)
            guard forwardResult.status == 0 else {
                // If `-O forward` timed out right as the master installed the
                // listener, issue a best-effort cancel so no forward is leaked.
                if forwardResult.status == AccountCommandRunner.timedOutStatus {
                    let cancelArgs = T3CodeSSHTunnelCommand.cancelArguments(
                        controlSocket: controlSocket,
                        host: host,
                        localSocketPath: localSocketPath,
                        remoteHost: remoteHost,
                        remotePort: remotePort
                    )
                    _ = await runControlCommand(arguments: cancelArgs, timeout: 3.0)
                }
                _ = Darwin.unlink(localSocketPath)
                let detail = forwardResult.stderr.trimmingCharacters(in: .whitespacesAndNewlines)
                lastError = T3CodeEndpointError.tunnelFailed(
                    detail.isEmpty
                        ? "SSH forward failed (exit \(forwardResult.status))."
                        : detail
                )
                continue
            }

            let listener: T3CodeLocalForwardListener
            do {
                listener = try T3CodeLocalForwardListener(upstream: .unixSocket(localSocketPath))
            } catch {
                let cancelArgs = T3CodeSSHTunnelCommand.cancelArguments(
                    controlSocket: controlSocket,
                    host: host,
                    localSocketPath: localSocketPath,
                    remoteHost: remoteHost,
                    remotePort: remotePort
                )
                _ = await runControlCommand(arguments: cancelArgs, timeout: 5.0)
                _ = Darwin.unlink(localSocketPath)
                lastError = error
                continue
            }

            let tunnel = T3CodeSSHTunnel(
                host: host,
                controlSocket: controlSocket,
                localSocketPath: localSocketPath,
                listener: listener,
                remoteHost: remoteHost,
                remotePort: remotePort,
                connection: connection
            )
            do {
                if try await waitUntilReachable(origin: tunnel.localOrigin, timeout: 4.0) {
                    if Task.isCancelled {
                        await tunnel.stop()
                        throw CancellationError()
                    }
                    return tunnel
                }
            } catch is CancellationError {
                await tunnel.stop()
                throw CancellationError()
            }

            // Cancel the unready forward before retrying so listeners are never leaked.
            listener.detachUpstream()
            let cancelArgs = T3CodeSSHTunnelCommand.cancelArguments(
                controlSocket: controlSocket,
                host: host,
                localSocketPath: localSocketPath,
                remoteHost: remoteHost,
                remotePort: remotePort
            )
            _ = await runControlCommand(arguments: cancelArgs, timeout: 5.0)
            _ = Darwin.unlink(localSocketPath)
            lastError = T3CodeEndpointError.tunnelFailed(
                "T3 Code tunnel to \(host.hostname):\(remotePort) did not become ready."
            )
        }

        try? await connection.release()
        throw lastError
    }

    private static func runControlCommand(
        arguments: [String],
        timeout: TimeInterval
    ) async -> AccountCommandOutput {
        await BlockingTask.run {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/ssh")
            process.arguments = arguments
            process.standardInput = FileHandle.nullDevice
            let stdoutPipe = Pipe()
            let stderrPipe = Pipe()
            process.standardOutput = stdoutPipe
            process.standardError = stderrPipe
            do {
                try process.run()
            } catch {
                return AccountCommandOutput(
                    status: 255,
                    stdout: "",
                    stderr: error.localizedDescription
                )
            }
            let deadline = Date().addingTimeInterval(timeout)
            while process.isRunning, Date() < deadline {
                usleep(10_000)
            }
            if process.isRunning {
                process.terminate()
                let killDeadline = Date().addingTimeInterval(0.5)
                while process.isRunning, Date() < killDeadline {
                    usleep(10_000)
                }
                if process.isRunning {
                    kill(process.processIdentifier, SIGKILL)
                }
                process.waitUntilExit()
                return AccountCommandOutput(
                    status: AccountCommandRunner.timedOutStatus,
                    stdout: "",
                    stderr: "SSH control command timed out."
                )
            }
            process.waitUntilExit()
            let stdout = String(
                data: stdoutPipe.fileHandleForReading.readDataToEndOfFile(),
                encoding: .utf8
            ) ?? ""
            let stderr = String(
                data: stderrPipe.fileHandleForReading.readDataToEndOfFile(),
                encoding: .utf8
            ) ?? ""
            return AccountCommandOutput(
                status: process.terminationStatus,
                stdout: stdout,
                stderr: stderr
            )
        }
    }

    private static func waitUntilReachable(
        origin: URL,
        timeout: TimeInterval
    ) async throws -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            try Task.checkCancellation()
            if try await probeEndpoint(origin: origin, timeout: 1.0) {
                return true
            }
            try await Task.sleep(for: .milliseconds(120))
        }
        return false
    }

    fileprivate static func probeEndpoint(origin: URL, timeout: TimeInterval) async throws -> Bool {
        try Task.checkCancellation()
        let probeURL = origin.appendingPathComponent(".well-known/t3/environment")
        var request = URLRequest(url: probeURL)
        request.timeoutInterval = timeout
        do {
            let (_, response) = try await T3CodeHostEndpoint.ephemeralURLSession.data(
                for: request
            )
            if let http = response as? HTTPURLResponse, http.statusCode == 200 {
                return true
            }
            return false
        } catch let error as URLError where error.code == .cancelled {
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            return false
        }
    }
}

enum T3CodeEndpointError: LocalizedError, Sendable {
    case unsupportedHost
    case unsupportedProtocolVersion(Int)
    case serverUnavailable
    case cliUnavailable
    case pairingFailed(String)
    case tokenMissing
    case sessionExchangeFailed(Int)
    case missingSessionCookie
    case tunnelFailed(String)

    var errorDescription: String? {
        switch self {
        case .unsupportedHost:
            "T3 Code hosting is supported on local and remote POSIX hosts."
        case let .unsupportedProtocolVersion(version):
            "Unsupported T3 Code protocol version \(version)."
        case .serverUnavailable:
            "No running T3 Code server was found on this host."
        case .cliUnavailable:
            "The `t3` CLI is unavailable on this host."
        case let .pairingFailed(detail):
            "T3 Code pairing failed: \(detail)"
        case .tokenMissing:
            "T3 Code pairing did not return a token."
        case let .sessionExchangeFailed(status):
            "T3 Code rejected the pairing token (HTTP \(status))."
        case .missingSessionCookie:
            "T3 Code did not issue a session cookie."
        case let .tunnelFailed(detail):
            detail
        }
    }
}

/// Persists T3 Code session cookies per durable host key under `~/.ghosthub/`
/// (`0600`) so Ghosthub reuses an existing session across launches and tunnel
/// port changes instead of minting a new 30-day session on every launch.
/// Serialized as an actor so concurrent hosts never overwrite each other's rows.
actor T3CodeSessionCookieStore {
    static let shared = T3CodeSessionCookieStore()

    struct StoredCookie: Codable, Equatable, Sendable {
        let name: String
        let value: String
        let domain: String
        let path: String
        let expiresAt: Date?
        let isSecure: Bool
        let isHTTPOnly: Bool
        let routeIdentity: String?
        let environmentID: String?

        init(cookie: HTTPCookie, routeIdentity: String, environmentID: String) {
            name = cookie.name
            value = cookie.value
            domain = cookie.domain
            path = cookie.path
            expiresAt = cookie.expiresDate
            isSecure = cookie.isSecure
            isHTTPOnly = cookie.isHTTPOnly
            self.routeIdentity = routeIdentity
            self.environmentID = environmentID
        }

        func makeHTTPCookie(for originURL: URL) -> HTTPCookie? {
            let host = originURL.host ?? domain
            var properties: [HTTPCookiePropertyKey: Any] = [
                .name: name,
                .value: value,
                .domain: host,
                .path: path.isEmpty ? "/" : path,
                .originURL: originURL,
            ]
            if let expiresAt {
                properties[.expires] = expiresAt
            }
            if isSecure {
                properties[.secure] = "TRUE"
            }
            if isHTTPOnly {
                properties[HTTPCookiePropertyKey("HttpOnly")] = "TRUE"
            }
            return HTTPCookie(properties: properties)
        }
    }

    private let fileURL: URL

    init(fileURL: URL = T3CodeSessionCookieStore.defaultFileURL()) {
        self.fileURL = fileURL
    }

    static func defaultFileURL() -> URL {
        StateHome.resolved()
            .appendingPathComponent("t3-sessions.json")
    }

    /// Returns the persisted `(routeIdentity, environmentID)` ownership for
    /// `hostKey` when an entry exists (with `nil` fields when a legacy entry
    /// lacks ownership metadata), or `nil` when no entry exists.
    func storedOwnership(
        forHostKey hostKey: String
    ) -> (routeIdentity: String?, environmentID: String?)? {
        guard let map = readMap(), let stored = map[hostKey] else {
            return nil
        }
        return (stored.routeIdentity, stored.environmentID)
    }

    func loadCookie(
        forHostKey hostKey: String,
        originURL: URL,
        expectedRouteIdentity: String,
        expectedEnvironmentID: String
    ) -> HTTPCookie? {
        guard let map = readMap(),
              let stored = map[hostKey]
        else {
            return nil
        }
        guard let storedRoute = stored.routeIdentity,
              !storedRoute.isEmpty,
              storedRoute == expectedRouteIdentity,
              let storedEnv = stored.environmentID,
              !storedEnv.isEmpty,
              storedEnv == expectedEnvironmentID
        else {
            return nil
        }
        if let expiresAt = stored.expiresAt, expiresAt <= Date() {
            return nil
        }
        return stored.makeHTTPCookie(for: originURL)
    }

    func saveCookie(
        _ cookie: HTTPCookie,
        forHostKey hostKey: String,
        routeIdentity: String,
        environmentID: String
    ) {
        var map = readMap() ?? [:]
        map[hostKey] = StoredCookie(
            cookie: cookie,
            routeIdentity: routeIdentity,
            environmentID: environmentID
        )
        writeMap(map)
    }

    func removeCookie(forHostKey hostKey: String) {
        guard var map = readMap(), map.removeValue(forKey: hostKey) != nil else {
            return
        }
        writeMap(map)
    }

    func removeCookieIfMatching(
        forHostKey hostKey: String,
        routeIdentity: String,
        environmentID: String
    ) {
        guard var map = readMap(),
              let stored = map[hostKey],
              stored.routeIdentity == routeIdentity,
              stored.environmentID == environmentID
        else {
            return
        }
        map.removeValue(forKey: hostKey)
        writeMap(map)
    }

    private func readMap() -> [String: StoredCookie]? {
        guard let data = try? Data(contentsOf: fileURL) else { return nil }
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return try? decoder.decode([String: StoredCookie].self, from: data)
    }

    private func writeMap(_ map: [String: StoredCookie]) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        encoder.dateEncodingStrategy = .iso8601
        guard let data = try? encoder.encode(map) else { return }
        T3CodeSecureFileWriter.writeAtomically(data, to: fileURL)
    }
}

/// Per-host T3 Code coordinator. Owns server probing, an optional SSH loopback
/// tunnel, ownership-verified persistent cookie reuse against
/// `~/.ghosthub/t3-sessions.json`, isolated WebKit cookie sync, and
/// single-flight pairing.
actor T3CodeHostEndpoint {
    private struct SessionStatusResponse: Decodable {
        let authenticated: Bool
    }

    private enum ShellFetchError: Error {
        case unauthorized
        case httpStatus(Int)
    }

    private enum SessionValidationResult {
        case valid
        case rejected
        case transientFailure(String)
    }

    typealias TunnelOpener = @Sendable (
        _ host: SSHHostInfo,
        _ remoteHost: T3CodeLoopbackHost,
        _ remotePort: Int,
        _ expectedRouteIdentity: String,
        _ commandLease: KwtSSHCommandLease
    ) async throws -> any T3CodeSSHTunneling

    typealias WebsiteDataStoreProvider = @MainActor @Sendable (UUID) -> WKWebsiteDataStore

    private struct ResolvedOrigin: Sendable {
        let origin: URL
        let tunnelGeneration: UInt64
        let operationLease: T3CodeLocalForwardListener.ViewLease?
    }

    /// Atomic snapshot tying cached credentials, local origin, environment ID,
    /// and route identity to one host identity so overlapping operations can
    /// never mix cookies and addresses across repointed peers.
    private struct CachedEndpointSession {
        let destinationKey: String
        let routeIdentity: String
        let environmentID: String
        let localOrigin: URL
        let cookie: HTTPCookie
        let localServerPID: Int32?
        var projectNamesByID: [String: String]
        var projects: [T3ProjectSummary]
        let defaultModelSelectionByProjectID: [String: T3ModelSelection]
        let fallbackModelSelection: T3ModelSelection?
        let fallbackRuntimeMode: String?
    }

    private struct RegisteredProjectKey: Hashable {
        let routeIdentity: String
        let environmentID: String
        let normalizedPath: String
    }

    private struct CachedRegisteredProject {
        let summary: T3ProjectSummary
        let sequence: UInt64
    }

    private final class ProjectRegistrationFlight {
        let id: UUID
        let key: RegisteredProjectKey
        var task: Task<Void, Never>?
        var waiters: [
            UUID: CheckedContinuation<Result<T3ProjectSummary, T3CodeCreateThreadError>, Never>
        ] = [:]
        var result: Result<T3ProjectSummary, T3CodeCreateThreadError>?

        init(id: UUID, key: RegisteredProjectKey) {
            self.id = id
            self.key = key
        }
    }

    private final class SharedAuthFlight {
        let id: UUID
        let key: String
        let task: Task<HTTPCookie, Error>
        var waiters: [UUID: CheckedContinuation<HTTPCookie, Error>] = [:]
        var result: Result<HTTPCookie, Error>?

        init(id: UUID, key: String, task: Task<HTTPCookie, Error>) {
            self.id = id
            self.key = key
            self.task = task
        }
    }

    let hostKey: String

    private let commandRunner: AccountCommandRunner
    private let commandLease: KwtSSHCommandLease
    private let cookieStore: T3CodeSessionCookieStore
    private let tunnelOpener: TunnelOpener
    private let localProcessVerifier: any T3CodeLocalProcessVerifying
    private let usesWebKitCookieStore: Bool
    private let websiteDataStoreProvider: WebsiteDataStoreProvider
    private let localRuntimeProbe: (@Sendable () -> T3CodeRuntimeProbe.RuntimeParseOutcome)?
    private let now: @Sendable () -> Date
    private let unavailableProbeCooldown: TimeInterval

    private var activeTunnel: (any T3CodeSSHTunneling)?
    private var activeTunnelGeneration: UInt64 = 0
    private var activeDestinationKey: String?
    private var activeRouteIdentity: String?
    private var routeEpoch: UInt64 = 0
    private var isShutDown = false
    private var hasObservedRunningServer = false
    private var unavailableProbeCooldownUntil: Date?
    private var pendingTunnelTask: Task<
        (tunnel: any T3CodeSSHTunneling, generation: UInt64),
        Error
    >?
    private var pendingTunnelKey: String?
    private var pendingTunnelToken: UUID?
    private var cachedSession: CachedEndpointSession?
    private var lastCommittedWebKitDataStoreIdentifier: UUID?
    private var lastCommittedWebKitCookieKey: String?
    private var activeAuthFlight: SharedAuthFlight?
    private var registrationSequence: UInt64 = 0
    private var registeredProjectsByKey: [RegisteredProjectKey: CachedRegisteredProject] = [:]
    private var activeProjectRegistrationFlights: [
        RegisteredProjectKey: ProjectRegistrationFlight
    ] = [:]

    init(
        hostKey: String,
        commandRunner: AccountCommandRunner? = nil,
        commandLease: KwtSSHCommandLease = KwtSSHCommandLease(),
        cookieStore: T3CodeSessionCookieStore = .shared,
        tunnelOpener: @escaping TunnelOpener = T3CodeSSHTunnel.open,
        localProcessVerifier: any T3CodeLocalProcessVerifying = T3CodeLocalProcessVerifier(),
        usesWebKitCookieStore: Bool = true,
        websiteDataStoreProvider: WebsiteDataStoreProvider? = nil,
        localRuntimeProbe: (@Sendable () -> T3CodeRuntimeProbe.RuntimeParseOutcome)? = nil,
        now: @escaping @Sendable () -> Date = Date.init,
        unavailableProbeCooldown: TimeInterval = 300
    ) {
        self.hostKey = hostKey
        self.commandRunner = commandRunner ?? AccountCommandRunner()
        self.commandLease = commandLease
        self.cookieStore = cookieStore
        self.tunnelOpener = tunnelOpener
        self.localProcessVerifier = localProcessVerifier
        self.usesWebKitCookieStore = usesWebKitCookieStore
        self.websiteDataStoreProvider = websiteDataStoreProvider ?? { identifier in
            T3CodeHostEndpointManager.websiteDataStore(forIdentifier: identifier)
        }
        // Default production local discovery reads `server-runtime.json`
        // directly in Swift without spawning a login shell. Tests injecting a
        // custom `commandRunner` keep exercising their fake shell runner unless
        // they also inject `localRuntimeProbe`.
        if let localRuntimeProbe {
            self.localRuntimeProbe = localRuntimeProbe
        } else if commandRunner == nil {
            self.localRuntimeProbe = { T3CodeRuntimeProbe.probeLocalRuntimeDirectly() }
        } else {
            self.localRuntimeProbe = nil
        }
        self.now = now
        self.unavailableProbeCooldown = unavailableProbeCooldown
    }

    private func dataStoreIdentifier(
        routeIdentity: String,
        environmentID: String
    ) -> UUID {
        T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: hostKey,
            routeIdentity: routeIdentity,
            environmentID: environmentID
        )
    }

    static func supports(_ host: CommandHost) -> Bool {
        switch host {
        case .local: true
        case let .ssh(info): info.platform == .posix
        }
    }

    private static func destinationKey(for host: CommandHost) -> String {
        switch host {
        case .local:
            return "local"
        case let .ssh(info):
            return T3CodeSSHTunnel.destinationKey(for: info)
        }
    }

    private func retireIfDestinationChanged(for commandHost: CommandHost) async {
        let nextKey = Self.destinationKey(for: commandHost)
        if let current = activeDestinationKey, current != nextKey {
            await retire(removePersistedCookie: false)
        }
        activeDestinationKey = nextKey
    }

    private func isCurrentOperation(
        epoch: UInt64,
        destinationKey: String,
        routeIdentity: String
    ) -> Bool {
        !isShutDown
            && routeEpoch == epoch
            && activeDestinationKey == destinationKey
            && activeRouteIdentity == routeIdentity
    }

    private func isCurrentTunnelOperation(
        epoch: UInt64,
        tunnelGeneration: UInt64,
        destinationKey: String,
        routeIdentity: String
    ) -> Bool {
        isCurrentOperation(
            epoch: epoch,
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        ) && activeTunnelGeneration == tunnelGeneration
    }

    /// Discards any cached tunnel, cookie, and environment state when an SSH
    /// alias resolves to a different verified SSH route (for example, repointing
    /// `~/.ssh/config` from machine A to machine B), while preserving reuse when
    /// only the local forwarding port changes on the same route.
    private func retireIfRouteChanged(
        destinationKey: String,
        routeIdentity: String
    ) async -> UInt64 {
        if let current = activeRouteIdentity {
            if current != routeIdentity {
                await retire(removePersistedCookie: true)
                activeDestinationKey = destinationKey
                activeRouteIdentity = routeIdentity
                routeEpoch &+= 1
            } else if activeDestinationKey != destinationKey {
                await retire(removePersistedCookie: false)
                activeDestinationKey = destinationKey
                activeRouteIdentity = routeIdentity
                routeEpoch &+= 1
            }
            return routeEpoch
        }
        activeDestinationKey = destinationKey
        activeRouteIdentity = routeIdentity
        routeEpoch &+= 1
        let assignedEpoch = routeEpoch
        if let persisted = await cookieStore.storedOwnership(forHostKey: hostKey),
           persisted.routeIdentity != routeIdentity,
           isCurrentOperation(
               epoch: assignedEpoch,
               destinationKey: destinationKey,
               routeIdentity: routeIdentity
           ) {
            // Cold launch after an SSH alias was repointed (or an older stored
            // record without verified route ownership): discard both persisted
            // and previous scoped WebKit cookies before validation or navigation.
            await cookieStore.removeCookie(forHostKey: hostKey)
            if let oldRoute = persisted.routeIdentity,
               let oldEnv = persisted.environmentID,
               !oldRoute.isEmpty,
               !oldEnv.isEmpty {
                await clearWebKitCookiesIfEnabled(
                    forIdentifier: dataStoreIdentifier(
                        routeIdentity: oldRoute,
                        environmentID: oldEnv
                    )
                )
            }
        }
        return assignedEpoch
    }

    func clearUnavailableCooldown() {
        unavailableProbeCooldownUntil = nil
    }

    func discoverThreads(
        on commandHost: CommandHost,
        forceProbe: Bool = false
    ) async -> T3CodeDiscoveryResult {
        guard Self.supports(commandHost) else { return .unavailable }
        guard !isShutDown, !Task.isCancelled else { return .failure("Cancelled.") }
        await retireIfDestinationChanged(for: commandHost)

        if case .ssh = commandHost,
           !forceProbe,
           !hasObservedRunningServer,
           activeTunnel == nil,
           cachedSession == nil,
           let cooldownUntil = unavailableProbeCooldownUntil,
           now() < cooldownUntil {
            return .unavailable
        }

        let destinationKey = Self.destinationKey(for: commandHost)
        guard let probe = await probeFreshRuntimeState(
            on: commandHost,
            destinationKey: destinationKey,
            allowRetry: false
        ) else {
            return .failure("Cancelled.")
        }
        guard !isShutDown, !Task.isCancelled else { return .failure("Cancelled.") }
        let runtime: T3CodeRuntimeState
        switch probe.outcome {
        case let .running(state):
            hasObservedRunningServer = true
            unavailableProbeCooldownUntil = nil
            runtime = state
        case .unavailable:
            if case .ssh = commandHost,
               !hasObservedRunningServer,
               unavailableProbeCooldown > 0 {
                unavailableProbeCooldownUntil = now().addingTimeInterval(unavailableProbeCooldown)
            }
            return .unavailable
        case let .failure(message):
            return .failure(message)
        }

        let routeIdentity = probe.routeIdentity ?? destinationKey
        let operationEpoch = await retireIfRouteChanged(
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        )

        do {
            try Task.checkCancellation()
            guard isCurrentOperation(
                epoch: operationEpoch,
                destinationKey: destinationKey,
                routeIdentity: routeIdentity
            ) else {
                throw CancellationError()
            }
            let resolved = try await resolveLocalOrigin(
                for: runtime,
                on: commandHost,
                expectedEpoch: operationEpoch,
                expectedDestinationKey: destinationKey,
                expectedRouteIdentity: routeIdentity
            )
            defer { resolved.operationLease?.release() }
            let localOrigin = resolved.origin
            guard let descriptor = try await fetchEnvironmentDescriptor(originURL: localOrigin)
            else {
                guard !Task.isCancelled else { return .failure("Cancelled.") }
                if isCurrentTunnelOperation(
                    epoch: operationEpoch,
                    tunnelGeneration: resolved.tunnelGeneration,
                    destinationKey: destinationKey,
                    routeIdentity: routeIdentity
                ) {
                    await releaseTunnelIfMatching(
                        origin: localOrigin,
                        generation: resolved.tunnelGeneration
                    )
                }
                return .failure("T3 Code server did not respond.")
            }
            guard isCurrentTunnelOperation(
                epoch: operationEpoch,
                tunnelGeneration: resolved.tunnelGeneration,
                destinationKey: destinationKey,
                routeIdentity: routeIdentity
            ) else {
                throw CancellationError()
            }
            try Self.validateProtocolVersion(of: descriptor)
            let storeIdentifier = dataStoreIdentifier(
                routeIdentity: routeIdentity,
                environmentID: descriptor.environmentId
            )
            let protocolVersion = String(T3CodeShellParser.supportedProtocolVersion)
            var activeCookie = try await ensureAuthenticated(
                localOrigin: localOrigin,
                runtime: runtime,
                commandHost: commandHost,
                expectedEpoch: operationEpoch,
                expectedTunnelGeneration: resolved.tunnelGeneration,
                expectedDestinationKey: destinationKey,
                expectedRouteIdentity: routeIdentity,
                expectedEnvironmentID: descriptor.environmentId,
                dataStoreIdentifier: storeIdentifier,
                forceRePair: false
            )
            guard isCurrentTunnelOperation(
                epoch: operationEpoch,
                tunnelGeneration: resolved.tunnelGeneration,
                destinationKey: destinationKey,
                routeIdentity: routeIdentity
            ) else {
                throw CancellationError()
            }
            let data: Data
            var snapshotSequence = registrationSequence
            do {
                data = try await fetchShellSnapshot(
                    originURL: localOrigin,
                    protocolVersion: protocolVersion,
                    cookie: activeCookie
                )
            } catch ShellFetchError.unauthorized {
                let refreshed = try await ensureAuthenticated(
                    localOrigin: localOrigin,
                    runtime: runtime,
                    commandHost: commandHost,
                    expectedEpoch: operationEpoch,
                    expectedTunnelGeneration: resolved.tunnelGeneration,
                    expectedDestinationKey: destinationKey,
                    expectedRouteIdentity: routeIdentity,
                    expectedEnvironmentID: descriptor.environmentId,
                    dataStoreIdentifier: storeIdentifier,
                    forceRePair: true
                )
                guard isCurrentTunnelOperation(
                    epoch: operationEpoch,
                    tunnelGeneration: resolved.tunnelGeneration,
                    destinationKey: destinationKey,
                    routeIdentity: routeIdentity
                ) else {
                    throw CancellationError()
                }
                activeCookie = refreshed
                snapshotSequence = registrationSequence
                data = try await fetchShellSnapshot(
                    originURL: localOrigin,
                    protocolVersion: protocolVersion,
                    cookie: refreshed
                )
            }
            guard isCurrentTunnelOperation(
                epoch: operationEpoch,
                tunnelGeneration: resolved.tunnelGeneration,
                destinationKey: destinationKey,
                routeIdentity: routeIdentity
            ) else {
                throw CancellationError()
            }
            let parsedSnapshot = try T3CodeShellParser.parseSnapshot(
                data: data,
                environmentID: descriptor.environmentId,
                serverOrigin: localOrigin.absoluteString
            )
            reconcileRegisteredProjects(
                with: parsedSnapshot,
                routeIdentity: routeIdentity,
                environmentID: descriptor.environmentId,
                snapshotSequence: snapshotSequence
            )
            cachedSession = CachedEndpointSession(
                destinationKey: destinationKey,
                routeIdentity: routeIdentity,
                environmentID: descriptor.environmentId,
                localOrigin: localOrigin,
                cookie: activeCookie,
                localServerPID: commandHost == .local ? runtime.pid : nil,
                projectNamesByID: parsedSnapshot.projectNamesByID,
                projects: parsedSnapshot.projects,
                defaultModelSelectionByProjectID: parsedSnapshot.defaultModelSelectionByProjectID,
                fallbackModelSelection: parsedSnapshot.fallbackModelSelection,
                fallbackRuntimeMode: parsedSnapshot.fallbackRuntimeMode
            )
            return .available(
                threads: parsedSnapshot.threads,
                serverOrigin: localOrigin.absoluteString,
                environmentID: descriptor.environmentId,
                projects: parsedSnapshot.projects
            )
        } catch is CancellationError {
            return .failure("Cancelled.")
        } catch T3CodeEndpointError.cliUnavailable, T3CodeEndpointError.serverUnavailable {
            return .unavailable
        } catch {
            return .failure(error.localizedDescription)
        }
    }

    func prepareWebViewLoad(
        on commandHost: CommandHost,
        forceRepair: Bool,
        forceRePair: Bool = false
    ) async throws -> T3PreparedWebViewEndpoint {
        guard Self.supports(commandHost) else {
            throw T3CodeEndpointError.unsupportedHost
        }
        guard !isShutDown else { throw CancellationError() }
        try Task.checkCancellation()
        await retireIfDestinationChanged(for: commandHost)

        let destinationKey = Self.destinationKey(for: commandHost)
        // Fast path: reuse an atomic already-discovered session snapshot after
        // verifying the local server PID or live SSH route & tunnel still match.
        if !forceRepair,
           !forceRePair,
           let candidate = cachedSession,
           candidate.destinationKey == destinationKey {
            let verifiedRoute: String?
            let endpointReady: Bool
            switch commandHost {
            case .local:
                verifiedRoute = "local"
                endpointReady = candidate.routeIdentity == "local"
                    && activeTunnel?.destinationKey == "local"
                    && activeTunnel?.routeIdentity == "local"
                    && activeTunnel?.localOrigin == candidate.localOrigin
                    && activeTunnel?.isControlSocketAlive == true
            case .ssh:
                if let currentRoute = try? await commandLease.withConnection(
                    on: commandHost,
                    operation: { $0?.routeIdentity }
                ) {
                    _ = await retireIfRouteChanged(
                        destinationKey: destinationKey,
                        routeIdentity: currentRoute
                    )
                    verifiedRoute = currentRoute
                    endpointReady = activeRouteIdentity == currentRoute
                        && cachedSession?.routeIdentity == currentRoute
                        && cachedSession?.localOrigin == candidate.localOrigin
                        && cachedSession?.environmentID == candidate.environmentID
                        && activeTunnel?.destinationKey == destinationKey
                        && activeTunnel?.routeIdentity == currentRoute
                        && activeTunnel?.localOrigin == candidate.localOrigin
                        && activeTunnel?.isControlSocketAlive == true
                } else {
                    verifiedRoute = nil
                    endpointReady = false
                }
            }
            if endpointReady,
               let verifiedRoute,
               let currentSession = cachedSession,
               currentSession.destinationKey == destinationKey,
               currentSession.routeIdentity == verifiedRoute {
                let canUseFastPath: Bool
                let listenerLease: T3CodeLocalForwardListener.ViewLease?
                if let tunnel = activeTunnel,
                   tunnel.localOrigin == currentSession.localOrigin,
                   tunnel.routeIdentity == verifiedRoute {
                    switch tunnel.retainViewLease() {
                    case let .acquired(lease):
                        canUseFastPath = true
                        listenerLease = lease
                    case .notApplicable:
                        canUseFastPath = true
                        listenerLease = nil
                    case .unavailable:
                        canUseFastPath = false
                        listenerLease = nil
                    }
                } else {
                    canUseFastPath = false
                    listenerLease = nil
                }
                if canUseFastPath {
                    let storeIdentifier = dataStoreIdentifier(
                        routeIdentity: verifiedRoute,
                        environmentID: currentSession.environmentID
                    )
                    await commitCookieToWebKitIfNeeded(
                        currentSession.cookie,
                        forIdentifier: storeIdentifier,
                        force: false
                    )
                    return T3PreparedWebViewEndpoint(
                        origin: currentSession.localOrigin,
                        dataStoreIdentifier: storeIdentifier,
                        environmentID: currentSession.environmentID,
                        usedFastPath: true,
                        listenerLease: listenerLease
                    )
                }
            }
        }

        guard let probe = await probeFreshRuntimeState(
            on: commandHost,
            destinationKey: destinationKey,
            allowRetry: true
        ) else {
            throw CancellationError()
        }
        guard !isShutDown else { throw CancellationError() }
        let runtime: T3CodeRuntimeState
        switch probe.outcome {
        case let .running(state):
            hasObservedRunningServer = true
            unavailableProbeCooldownUntil = nil
            runtime = state
        case .unavailable:
            try Task.checkCancellation()
            throw T3CodeEndpointError.serverUnavailable
        case let .failure(message):
            try Task.checkCancellation()
            throw T3CodeEndpointError.tunnelFailed(message)
        }

        let routeIdentity = probe.routeIdentity ?? destinationKey
        let operationEpoch = await retireIfRouteChanged(
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        )
        guard isCurrentOperation(
            epoch: operationEpoch,
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        ) else {
            throw CancellationError()
        }

        let resolved = try await resolveLocalOrigin(
            for: runtime,
            on: commandHost,
            expectedEpoch: operationEpoch,
            expectedDestinationKey: destinationKey,
            expectedRouteIdentity: routeIdentity
        )
        defer { resolved.operationLease?.release() }
        let localOrigin = resolved.origin
        guard let descriptor = try await fetchEnvironmentDescriptor(originURL: localOrigin) else {
            try Task.checkCancellation()
            if isCurrentTunnelOperation(
                epoch: operationEpoch,
                tunnelGeneration: resolved.tunnelGeneration,
                destinationKey: destinationKey,
                routeIdentity: routeIdentity
            ) {
                await releaseTunnelIfMatching(
                    origin: localOrigin,
                    generation: resolved.tunnelGeneration
                )
            }
            throw T3CodeEndpointError.tunnelFailed("T3 Code server did not respond.")
        }
        guard isCurrentTunnelOperation(
            epoch: operationEpoch,
            tunnelGeneration: resolved.tunnelGeneration,
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        ) else {
            throw CancellationError()
        }
        try Self.validateProtocolVersion(of: descriptor)
        let storeIdentifier = dataStoreIdentifier(
            routeIdentity: routeIdentity,
            environmentID: descriptor.environmentId
        )
        _ = try await ensureAuthenticated(
            localOrigin: localOrigin,
            runtime: runtime,
            commandHost: commandHost,
            expectedEpoch: operationEpoch,
            expectedTunnelGeneration: resolved.tunnelGeneration,
            expectedDestinationKey: destinationKey,
            expectedRouteIdentity: routeIdentity,
            expectedEnvironmentID: descriptor.environmentId,
            dataStoreIdentifier: storeIdentifier,
            forceRePair: forceRePair,
            syncToWebKit: true
        )
        guard isCurrentTunnelOperation(
            epoch: operationEpoch,
            tunnelGeneration: resolved.tunnelGeneration,
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        ) else {
            throw CancellationError()
        }
        guard let tunnel = activeTunnel,
              tunnel.localOrigin == localOrigin,
              tunnel.routeIdentity == routeIdentity
        else {
            throw CancellationError()
        }
        let listenerLease: T3CodeLocalForwardListener.ViewLease?
        switch tunnel.retainViewLease() {
        case let .acquired(lease):
            listenerLease = lease
        case .notApplicable:
            listenerLease = nil
        case .unavailable:
            throw T3CodeEndpointError.serverUnavailable
        }
        return T3PreparedWebViewEndpoint(
            origin: localOrigin,
            dataStoreIdentifier: storeIdentifier,
            environmentID: descriptor.environmentId,
            listenerLease: listenerLease
        )
    }

    private func releaseTunnelIfGenerationMatches(_ generation: UInt64) async {
        guard pendingTunnelTask == nil,
              activeTunnelGeneration == generation
        else {
            return
        }
        await releaseTunnel()
    }

    private func releaseTunnelIfMatching(origin: URL, generation: UInt64) async {
        guard pendingTunnelTask == nil,
              activeTunnelGeneration == generation
        else {
            return
        }
        if let activeTunnel {
            guard activeTunnel.localOrigin == origin else { return }
        } else if let cachedOrigin = cachedSession?.localOrigin, cachedOrigin != origin {
            return
        }
        await releaseTunnel()
    }

    func releaseTunnel() async {
        cachedSession = nil
        registeredProjectsByKey.removeAll()
        cancelAllProjectRegistrationFlights()
        activeTunnelGeneration &+= 1
        cancelActiveAuthFlight()
        pendingTunnelToken = nil
        pendingTunnelKey = nil
        if let pending = pendingTunnelTask {
            pending.cancel()
            pendingTunnelTask = nil
        }
        if let tunnel = activeTunnel {
            activeTunnel = nil
            await tunnel.stop()
        }
    }

    func shutdown() async {
        isShutDown = true
        routeEpoch &+= 1
        await releaseTunnel()
    }

    func retire(removePersistedCookie: Bool) async {
        routeEpoch &+= 1
        cancelActiveAuthFlight()
        let previousStoreIdentifier = lastCommittedWebKitDataStoreIdentifier
            ?? cachedSession.map { session in
                dataStoreIdentifier(
                    routeIdentity: session.routeIdentity,
                    environmentID: session.environmentID
                )
            }
        cachedSession = nil
        registeredProjectsByKey.removeAll()
        cancelAllProjectRegistrationFlights()
        lastCommittedWebKitDataStoreIdentifier = nil
        lastCommittedWebKitCookieKey = nil
        activeDestinationKey = nil
        activeRouteIdentity = nil
        hasObservedRunningServer = false
        unavailableProbeCooldownUntil = nil
        await releaseTunnel()
        if removePersistedCookie {
            await cookieStore.removeCookie(forHostKey: hostKey)
            if let previousStoreIdentifier {
                await clearWebKitCookiesIfEnabled(forIdentifier: previousStoreIdentifier)
            }
        }
    }

    /// Probes runtime state and rejects results that became stale while the
    /// probe was in flight (for example, an old-port probe finishing after a
    /// concurrent recovery already switched to a restarted server).
    private func probeFreshRuntimeState(
        on commandHost: CommandHost,
        destinationKey: String,
        allowRetry: Bool
    ) async -> (outcome: T3CodeRuntimeProbe.RuntimeParseOutcome, routeIdentity: String?)? {
        for attempt in 0 ... (allowRetry ? 1 : 0) {
            let observedEpoch = routeEpoch
            let observedGeneration = activeTunnelGeneration
            let observedPendingToken = pendingTunnelToken
            let probe = await probeRuntimeState(on: commandHost)
            guard !isShutDown, !Task.isCancelled else {
                return (.failure("Cancelled."), nil)
            }
            let stateChanged = routeEpoch != observedEpoch
                || activeTunnelGeneration != observedGeneration
                || pendingTunnelToken != observedPendingToken
                || activeDestinationKey != destinationKey
            switch probe.outcome {
            case let .running(state):
                if !stateChanged {
                    return probe
                }
                let routeIdentity = probe.routeIdentity ?? destinationKey
                if routeEpoch == observedEpoch,
                   matchesCurrentTunnelTarget(
                       runtime: state,
                       routeIdentity: routeIdentity,
                       on: commandHost,
                       destinationKey: destinationKey
                   ) {
                    return probe
                }
                if attempt == 0, allowRetry, activeDestinationKey == destinationKey {
                    continue
                }
                return nil
            case .unavailable:
                if !stateChanged {
                    await releaseTunnelIfGenerationMatches(observedGeneration)
                    return probe
                }
                if attempt == 0, allowRetry, activeDestinationKey == destinationKey {
                    continue
                }
                return nil
            case .failure:
                return probe
            }
        }
        return nil
    }

    private func matchesCurrentTunnelTarget(
        runtime: T3CodeRuntimeState,
        routeIdentity: String,
        on commandHost: CommandHost,
        destinationKey: String
    ) -> Bool {
        guard activeDestinationKey == destinationKey,
              activeRouteIdentity == routeIdentity
        else {
            return false
        }
        switch commandHost {
        case .local:
            guard let existingProxy = activeTunnel as? T3CodeLocalServerProxy else {
                return false
            }
            return existingProxy.remotePort == runtime.port
                && existingProxy.processIdentity.pid == runtime.pid
        case let .ssh(info):
            let destKey = T3CodeSSHTunnel.destinationKey(for: info)
            let remoteHost = T3CodeRuntimeProbe.forwardTarget(for: runtime)
            if let tunnel = activeTunnel,
               tunnel.destinationKey == destKey,
               tunnel.routeIdentity == routeIdentity,
               tunnel.remoteHost == remoteHost,
               tunnel.remotePort == runtime.port {
                return true
            }
            let expectedPendingKey =
                "\(routeEpoch)|\(destKey)|\(routeIdentity)|\(remoteHost.rawValue)|\(runtime.port)"
            return pendingTunnelTask != nil && pendingTunnelKey == expectedPendingKey
        }
    }

    private func probeRuntimeState(
        on commandHost: CommandHost
    ) async -> (outcome: T3CodeRuntimeProbe.RuntimeParseOutcome, routeIdentity: String?) {
        guard !Task.isCancelled else { return (.failure("Cancelled."), nil) }
        if case .local = commandHost, let localRuntimeProbe {
            let outcome = localRuntimeProbe()
            return (outcome, "local")
        }
        do {
            return try await commandLease
                .withReconnectingConnection(on: commandHost) { connection in
                    try Task.checkCancellation()
                    let output = await self.runProbeShellCommand(
                        T3CodeRuntimeProbe.runtimeStateCommand,
                        on: commandHost,
                        connection: connection,
                        timeout: 8
                    )
                    if case .ssh = commandHost,
                       SSHConnectionFailure.indicatesUnusableConnection(
                           status: output.status,
                           output: output.stderr
                       ) {
                        await connection?.invalidate()
                    }
                    try Task.checkCancellation()
                    let outcome = T3CodeRuntimeProbe.parseRuntimeState(
                        status: output.status,
                        stdout: output.stdout,
                        stderr: output.stderr
                    )
                    let route = commandHost == .local ? "local" : connection?.routeIdentity
                    return (outcome, route)
                }
        } catch {
            return (.failure(error.localizedDescription), nil)
        }
    }

    private func commitTunnelReplacement(
        _ tunnel: any T3CodeSSHTunneling,
        token: UUID,
        expectedEpoch: UInt64,
        expectedDestinationKey: String,
        expectedRouteIdentity: String
    ) async throws -> (tunnel: any T3CodeSSHTunneling, generation: UInt64) {
        guard pendingTunnelToken == token,
              isCurrentOperation(
                  epoch: expectedEpoch,
                  destinationKey: expectedDestinationKey,
                  routeIdentity: expectedRouteIdentity
              ),
              tunnel.routeIdentity == expectedRouteIdentity
        else {
            await tunnel.stop()
            throw CancellationError()
        }
        pendingTunnelTask = nil
        pendingTunnelKey = nil
        pendingTunnelToken = nil
        if let previous = activeTunnel, previous !== tunnel {
            await previous.stop()
        }
        activeTunnel = tunnel
        activeTunnelGeneration &+= 1
        return (tunnel, activeTunnelGeneration)
    }

    private func clearPendingTunnel(token: UUID) {
        if pendingTunnelToken == token {
            pendingTunnelTask = nil
            pendingTunnelKey = nil
            pendingTunnelToken = nil
        }
    }

    private func acquireOperationLease(
        from tunnel: any T3CodeSSHTunneling
    ) throws -> T3CodeLocalForwardListener.ViewLease? {
        switch tunnel.retainViewLease() {
        case let .acquired(lease):
            return lease
        case .notApplicable:
            return nil
        case .unavailable:
            throw CancellationError()
        }
    }

    private func resolveLocalOrigin(
        for runtime: T3CodeRuntimeState,
        on commandHost: CommandHost,
        expectedEpoch: UInt64,
        expectedDestinationKey: String,
        expectedRouteIdentity: String
    ) async throws -> ResolvedOrigin {
        try Task.checkCancellation()
        guard isCurrentOperation(
            epoch: expectedEpoch,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        switch commandHost {
        case .local:
            guard let url = URL(string: runtime.origin),
                  T3CodeRuntimeProbe.isLoopbackOrigin(url),
                  let portU16 = UInt16(exactly: runtime.port),
                  let verified = localProcessVerifier.verifyListeningProcess(
                      pid: runtime.pid,
                      port: portU16,
                      allowedFamilies: T3CodeLoopbackAddressFamily.allowedFamilies(for: url)
                  )
            else {
                throw T3CodeEndpointError.serverUnavailable
            }
            let identity = verified.identity
            let addressFamily = verified.family
            let targetKey =
                "\(expectedEpoch)|local|\(identity.pid)|\(identity.startSeconds)|\(identity.startMicroseconds)|\(addressFamily.rawValue)|\(runtime.port)"

            if let existingPending = pendingTunnelTask, pendingTunnelKey == targetKey {
                let committed = try await existingPending.value
                try Task.checkCancellation()
                guard isCurrentTunnelOperation(
                    epoch: expectedEpoch,
                    tunnelGeneration: committed.generation,
                    destinationKey: expectedDestinationKey,
                    routeIdentity: expectedRouteIdentity
                ) else {
                    throw CancellationError()
                }
                let opLease = try acquireOperationLease(from: committed.tunnel)
                return ResolvedOrigin(
                    origin: committed.tunnel.localOrigin,
                    tunnelGeneration: committed.generation,
                    operationLease: opLease
                )
            }

            let checkedTunnel = activeTunnel
            let checkedGeneration = activeTunnelGeneration
            if let existingProxy = checkedTunnel as? T3CodeLocalServerProxy,
               existingProxy
               .matches(identity: identity, port: runtime.port, family: addressFamily) {
                let leaseResult = existingProxy.retainViewLease()
                if case .unavailable = leaseResult {
                    // Proxy detached concurrently; fall through to open a fresh one.
                } else {
                    let opLease: T3CodeLocalForwardListener
                        .ViewLease? = if case let .acquired(lease) = leaseResult {
                        lease
                    } else {
                        nil
                    }
                    let reachable: Bool
                    do {
                        reachable = try await existingProxy.isReachable()
                    } catch {
                        opLease?.release()
                        throw error
                    }
                    if reachable {
                        guard isCurrentTunnelOperation(
                            epoch: expectedEpoch,
                            tunnelGeneration: checkedGeneration,
                            destinationKey: expectedDestinationKey,
                            routeIdentity: expectedRouteIdentity
                        ) else {
                            opLease?.release()
                            throw CancellationError()
                        }
                        return ResolvedOrigin(
                            origin: existingProxy.localOrigin,
                            tunnelGeneration: checkedGeneration,
                            operationLease: opLease
                        )
                    }
                    opLease?.release()
                }
            }
            try Task.checkCancellation()
            guard isCurrentOperation(
                epoch: expectedEpoch,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }

            if let existingPending = pendingTunnelTask, pendingTunnelKey == targetKey {
                let committed = try await existingPending.value
                try Task.checkCancellation()
                guard isCurrentTunnelOperation(
                    epoch: expectedEpoch,
                    tunnelGeneration: committed.generation,
                    destinationKey: expectedDestinationKey,
                    routeIdentity: expectedRouteIdentity
                ) else {
                    throw CancellationError()
                }
                let opLease = try acquireOperationLease(from: committed.tunnel)
                return ResolvedOrigin(
                    origin: committed.tunnel.localOrigin,
                    tunnelGeneration: committed.generation,
                    operationLease: opLease
                )
            }
            if let currentProxy = activeTunnel as? T3CodeLocalServerProxy,
               currentProxy !== checkedTunnel,
               currentProxy.matches(identity: identity, port: runtime.port, family: addressFamily) {
                let currentGeneration = activeTunnelGeneration
                let opLease = try acquireOperationLease(from: currentProxy)
                return ResolvedOrigin(
                    origin: currentProxy.localOrigin,
                    tunnelGeneration: currentGeneration,
                    operationLease: opLease
                )
            }

            let token = UUID()
            let tunnelToStop = activeTunnel
            activeTunnel = nil
            cachedSession = nil
            let supersededPending = pendingTunnelTask
            supersededPending?.cancel()
            pendingTunnelKey = targetKey
            pendingTunnelToken = token

            let verifier = localProcessVerifier
            let openTask = Task<(tunnel: any T3CodeSSHTunneling, generation: UInt64), Error> {
                if let tunnelToStop {
                    await tunnelToStop.stop()
                }
                do {
                    guard verifier.isProcessListening(
                        identity: identity,
                        port: portU16,
                        family: addressFamily
                    ) else {
                        throw T3CodeEndpointError.serverUnavailable
                    }
                    let proxy = try T3CodeLocalServerProxy(
                        processIdentity: identity,
                        remotePort: runtime.port,
                        addressFamily: addressFamily,
                        verifier: verifier
                    )
                    return try await self.commitTunnelReplacement(
                        proxy,
                        token: token,
                        expectedEpoch: expectedEpoch,
                        expectedDestinationKey: expectedDestinationKey,
                        expectedRouteIdentity: expectedRouteIdentity
                    )
                } catch {
                    self.clearPendingTunnel(token: token)
                    throw error
                }
            }
            pendingTunnelTask = openTask

            let committed = try await openTask.value
            try Task.checkCancellation()
            guard isCurrentTunnelOperation(
                epoch: expectedEpoch,
                tunnelGeneration: committed.generation,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }
            let opLease = try acquireOperationLease(from: committed.tunnel)
            return ResolvedOrigin(
                origin: committed.tunnel.localOrigin,
                tunnelGeneration: committed.generation,
                operationLease: opLease
            )

        case let .ssh(info):
            let destKey = T3CodeSSHTunnel.destinationKey(for: info)
            let remoteHost = T3CodeRuntimeProbe.forwardTarget(for: runtime)
            let targetKey =
                "\(expectedEpoch)|\(destKey)|\(expectedRouteIdentity)|\(remoteHost.rawValue)|\(runtime.port)"

            if let existingPending = pendingTunnelTask, pendingTunnelKey == targetKey {
                let committed = try await existingPending.value
                try Task.checkCancellation()
                guard isCurrentTunnelOperation(
                    epoch: expectedEpoch,
                    tunnelGeneration: committed.generation,
                    destinationKey: expectedDestinationKey,
                    routeIdentity: expectedRouteIdentity
                ) else {
                    throw CancellationError()
                }
                let opLease = try acquireOperationLease(from: committed.tunnel)
                return ResolvedOrigin(
                    origin: committed.tunnel.localOrigin,
                    tunnelGeneration: committed.generation,
                    operationLease: opLease
                )
            }

            let checkedTunnel = activeTunnel
            let checkedGeneration = activeTunnelGeneration
            if let tunnel = checkedTunnel,
               tunnel.destinationKey == destKey,
               tunnel.routeIdentity == expectedRouteIdentity,
               tunnel.remoteHost == remoteHost,
               tunnel.remotePort == runtime.port {
                let leaseResult = tunnel.retainViewLease()
                if case .unavailable = leaseResult {
                    // Tunnel detached concurrently; fall through to replace it.
                } else {
                    let opLease: T3CodeLocalForwardListener
                        .ViewLease? = if case let .acquired(lease) = leaseResult {
                        lease
                    } else {
                        nil
                    }
                    let reachable: Bool
                    do {
                        reachable = try await tunnel.isReachable()
                    } catch {
                        opLease?.release()
                        throw error
                    }
                    if reachable {
                        guard isCurrentTunnelOperation(
                            epoch: expectedEpoch,
                            tunnelGeneration: checkedGeneration,
                            destinationKey: expectedDestinationKey,
                            routeIdentity: expectedRouteIdentity
                        ) else {
                            opLease?.release()
                            throw CancellationError()
                        }
                        return ResolvedOrigin(
                            origin: tunnel.localOrigin,
                            tunnelGeneration: checkedGeneration,
                            operationLease: opLease
                        )
                    }
                    opLease?.release()
                }
            }
            try Task.checkCancellation()
            guard isCurrentOperation(
                epoch: expectedEpoch,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }

            // Re-check after awaiting `isReachable()`: another caller may have
            // already registered a replacement or installed a fresh live tunnel.
            if let existingPending = pendingTunnelTask, pendingTunnelKey == targetKey {
                let committed = try await existingPending.value
                try Task.checkCancellation()
                guard isCurrentTunnelOperation(
                    epoch: expectedEpoch,
                    tunnelGeneration: committed.generation,
                    destinationKey: expectedDestinationKey,
                    routeIdentity: expectedRouteIdentity
                ) else {
                    throw CancellationError()
                }
                let opLease = try acquireOperationLease(from: committed.tunnel)
                return ResolvedOrigin(
                    origin: committed.tunnel.localOrigin,
                    tunnelGeneration: committed.generation,
                    operationLease: opLease
                )
            }
            if let current = activeTunnel,
               current !== checkedTunnel,
               current.destinationKey == destKey,
               current.routeIdentity == expectedRouteIdentity,
               current.remoteHost == remoteHost,
               current.remotePort == runtime.port {
                let currentGeneration = activeTunnelGeneration
                let opLease = try acquireOperationLease(from: current)
                return ResolvedOrigin(
                    origin: current.localOrigin,
                    tunnelGeneration: currentGeneration,
                    operationLease: opLease
                )
            }

            // Register one replacement operation synchronously BEFORE awaiting
            // teardown so concurrent callers share it rather than opening
            // duplicate tunnels or cancelling each other's replacement.
            let token = UUID()
            let tunnelToStop = activeTunnel
            activeTunnel = nil
            cachedSession = nil
            let supersededPending = pendingTunnelTask
            supersededPending?.cancel()
            pendingTunnelKey = targetKey
            pendingTunnelToken = token

            let opener = tunnelOpener
            let lease = commandLease
            let openTask = Task<(tunnel: any T3CodeSSHTunneling, generation: UInt64), Error> {
                if let tunnelToStop {
                    await tunnelToStop.stop()
                }
                do {
                    let tunnel = try await opener(
                        info,
                        remoteHost,
                        runtime.port,
                        expectedRouteIdentity,
                        lease
                    )
                    return try await self.commitTunnelReplacement(
                        tunnel,
                        token: token,
                        expectedEpoch: expectedEpoch,
                        expectedDestinationKey: destKey,
                        expectedRouteIdentity: expectedRouteIdentity
                    )
                } catch {
                    self.clearPendingTunnel(token: token)
                    throw error
                }
            }
            pendingTunnelTask = openTask

            let committed = try await openTask.value
            try Task.checkCancellation()
            guard isCurrentTunnelOperation(
                epoch: expectedEpoch,
                tunnelGeneration: committed.generation,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }
            let opLease = try acquireOperationLease(from: committed.tunnel)
            return ResolvedOrigin(
                origin: committed.tunnel.localOrigin,
                tunnelGeneration: committed.generation,
                operationLease: opLease
            )
        }
    }

    private func updateCachedSessionIfCurrent(
        epoch: UInt64,
        tunnelGeneration: UInt64,
        destinationKey: String,
        routeIdentity: String,
        environmentID: String,
        localOrigin: URL,
        cookie: HTTPCookie,
        localServerPID: Int32?
    ) throws {
        guard isCurrentTunnelOperation(
            epoch: epoch,
            tunnelGeneration: tunnelGeneration,
            destinationKey: destinationKey,
            routeIdentity: routeIdentity
        ) else {
            throw CancellationError()
        }
        let preservedProjectNames: [String: String]
        let preservedProjects: [T3ProjectSummary]
        let preservedProjectModels: [String: T3ModelSelection]
        let preservedFallbackModel: T3ModelSelection?
        let preservedFallbackRuntime: String?
        if let existing = cachedSession,
           existing.destinationKey == destinationKey,
           existing.routeIdentity == routeIdentity,
           existing.environmentID == environmentID {
            preservedProjectNames = existing.projectNamesByID
            preservedProjects = existing.projects
            preservedProjectModels = existing.defaultModelSelectionByProjectID
            preservedFallbackModel = existing.fallbackModelSelection
            preservedFallbackRuntime = existing.fallbackRuntimeMode
        } else {
            preservedProjectNames = [:]
            preservedProjects = []
            preservedProjectModels = [:]
            preservedFallbackModel = nil
            preservedFallbackRuntime = nil
        }
        cachedSession = CachedEndpointSession(
            destinationKey: destinationKey,
            routeIdentity: routeIdentity,
            environmentID: environmentID,
            localOrigin: localOrigin,
            cookie: cookie,
            localServerPID: localServerPID,
            projectNamesByID: preservedProjectNames,
            projects: preservedProjects,
            defaultModelSelectionByProjectID: preservedProjectModels,
            fallbackModelSelection: preservedFallbackModel,
            fallbackRuntimeMode: preservedFallbackRuntime
        )
    }

    private func ensureAuthenticated(
        localOrigin: URL,
        runtime: T3CodeRuntimeState,
        commandHost: CommandHost,
        expectedEpoch: UInt64,
        expectedTunnelGeneration: UInt64,
        expectedDestinationKey: String,
        expectedRouteIdentity: String,
        expectedEnvironmentID: String,
        dataStoreIdentifier: UUID,
        forceRePair: Bool,
        syncToWebKit: Bool = false
    ) async throws -> HTTPCookie {
        try Task.checkCancellation()
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        let localServerPID = commandHost == .local ? runtime.pid : nil
        if !forceRePair {
            if let existing = cachedSession,
               existing.destinationKey == expectedDestinationKey,
               existing.routeIdentity == expectedRouteIdentity,
               existing.environmentID == expectedEnvironmentID {
                switch try await validateSession(originURL: localOrigin, cookie: existing.cookie) {
                case .valid:
                    try updateCachedSessionIfCurrent(
                        epoch: expectedEpoch,
                        tunnelGeneration: expectedTunnelGeneration,
                        destinationKey: expectedDestinationKey,
                        routeIdentity: expectedRouteIdentity,
                        environmentID: expectedEnvironmentID,
                        localOrigin: localOrigin,
                        cookie: existing.cookie,
                        localServerPID: localServerPID
                    )
                    if syncToWebKit {
                        await commitCookieToWebKit(
                            existing.cookie,
                            forIdentifier: dataStoreIdentifier
                        )
                    }
                    return existing.cookie
                case .rejected:
                    if cachedSession?.cookie.name == existing.cookie.name,
                       cachedSession?.cookie.value == existing.cookie.value {
                        cachedSession = nil
                    }
                case let .transientFailure(message):
                    throw T3CodeEndpointError.tunnelFailed(message)
                }
            }
            if let persisted = try await loadValidPersistedCookie(
                originURL: localOrigin,
                expectedEpoch: expectedEpoch,
                expectedTunnelGeneration: expectedTunnelGeneration,
                expectedDestinationKey: expectedDestinationKey,
                expectedRouteIdentity: expectedRouteIdentity,
                expectedEnvironmentID: expectedEnvironmentID,
                dataStoreIdentifier: dataStoreIdentifier
            ) {
                try updateCachedSessionIfCurrent(
                    epoch: expectedEpoch,
                    tunnelGeneration: expectedTunnelGeneration,
                    destinationKey: expectedDestinationKey,
                    routeIdentity: expectedRouteIdentity,
                    environmentID: expectedEnvironmentID,
                    localOrigin: localOrigin,
                    cookie: persisted,
                    localServerPID: localServerPID
                )
                if syncToWebKit {
                    await commitCookieToWebKit(persisted, forIdentifier: dataStoreIdentifier)
                }
                return persisted
            }
        } else {
            await clearWebKitCookiesIfEnabled(forIdentifier: dataStoreIdentifier)
        }

        try Task.checkCancellation()
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        let authKey =
            "\(expectedEpoch)|\(expectedTunnelGeneration)|\(expectedRouteIdentity)|\(expectedEnvironmentID)"
        let flightID: UUID
        if let existing = activeAuthFlight, existing.key == authKey {
            flightID = existing.id
        } else {
            // Cancel and resume any waiting callers on a superseded auth flight
            // (for example, overlapping requests that observed different server
            // environment IDs on the same SSH connection) before replacing it.
            cancelActiveAuthFlight()
            let newID = UUID()
            let task = Task<HTTPCookie, Error> {
                do {
                    let cookie = try await self.pairAndExchangeCookie(
                        localOrigin: localOrigin,
                        runtime: runtime,
                        commandHost: commandHost,
                        expectedEpoch: expectedEpoch,
                        expectedTunnelGeneration: expectedTunnelGeneration,
                        expectedDestinationKey: expectedDestinationKey,
                        expectedRouteIdentity: expectedRouteIdentity
                    )
                    guard !Task.isCancelled,
                          self.isActiveAuthFlight(id: newID),
                          self.isCurrentTunnelOperation(
                              epoch: expectedEpoch,
                              tunnelGeneration: expectedTunnelGeneration,
                              destinationKey: expectedDestinationKey,
                              routeIdentity: expectedRouteIdentity
                          )
                    else {
                        throw CancellationError()
                    }
                    await self.cookieStore.saveCookie(
                        cookie,
                        forHostKey: self.hostKey,
                        routeIdentity: expectedRouteIdentity,
                        environmentID: expectedEnvironmentID
                    )
                    if !self.isActiveAuthFlight(id: newID)
                        || !self.isCurrentTunnelOperation(
                            epoch: expectedEpoch,
                            tunnelGeneration: expectedTunnelGeneration,
                            destinationKey: expectedDestinationKey,
                            routeIdentity: expectedRouteIdentity
                        ) {
                        await self.cookieStore.removeCookieIfMatching(
                            forHostKey: self.hostKey,
                            routeIdentity: expectedRouteIdentity,
                            environmentID: expectedEnvironmentID
                        )
                        throw CancellationError()
                    }
                    self.finishAuthFlight(id: newID, result: .success(cookie))
                    return cookie
                } catch {
                    self.finishAuthFlight(id: newID, result: .failure(error))
                    throw error
                }
            }
            activeAuthFlight = SharedAuthFlight(id: newID, key: authKey, task: task)
            flightID = newID
        }

        let cookie = try await waitForAuthFlight(id: flightID)
        try updateCachedSessionIfCurrent(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity,
            environmentID: expectedEnvironmentID,
            localOrigin: localOrigin,
            cookie: cookie,
            localServerPID: localServerPID
        )
        if syncToWebKit {
            await commitCookieToWebKit(cookie, forIdentifier: dataStoreIdentifier)
        }
        return cookie
    }

    private func isActiveAuthFlight(id: UUID) -> Bool {
        activeAuthFlight?.id == id
    }

    private func waitForAuthFlight(id: UUID) async throws -> HTTPCookie {
        let waiterID = UUID()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard let flight = activeAuthFlight, flight.id == id else {
                    continuation.resume(throwing: CancellationError())
                    return
                }
                if let completed = flight.result {
                    continuation.resume(with: completed)
                    return
                }
                if Task.isCancelled {
                    continuation.resume(throwing: CancellationError())
                    if flight.waiters.isEmpty {
                        flight.task.cancel()
                        activeAuthFlight = nil
                    }
                    return
                }
                flight.waiters[waiterID] = continuation
            }
        } onCancel: {
            Task { await self.cancelAuthWaiter(flightID: id, waiterID: waiterID) }
        }
    }

    private func cancelAuthWaiter(flightID: UUID, waiterID: UUID) {
        guard let flight = activeAuthFlight, flight.id == flightID else {
            return
        }
        if let continuation = flight.waiters.removeValue(forKey: waiterID) {
            continuation.resume(throwing: CancellationError())
        }
        if flight.waiters.isEmpty {
            flight.task.cancel()
            activeAuthFlight = nil
        }
    }

    private func finishAuthFlight(id: UUID, result: Result<HTTPCookie, Error>) {
        guard let flight = activeAuthFlight, flight.id == id else {
            return
        }
        flight.result = result
        let waiters = flight.waiters
        flight.waiters.removeAll()
        activeAuthFlight = nil
        for continuation in waiters.values {
            continuation.resume(with: result)
        }
    }

    private func cancelActiveAuthFlight() {
        guard let flight = activeAuthFlight else { return }
        activeAuthFlight = nil
        flight.task.cancel()
        let waiters = flight.waiters
        flight.waiters.removeAll()
        for continuation in waiters.values {
            continuation.resume(throwing: CancellationError())
        }
    }

    private func loadValidPersistedCookie(
        originURL: URL,
        expectedEpoch: UInt64,
        expectedTunnelGeneration: UInt64,
        expectedDestinationKey: String,
        expectedRouteIdentity: String,
        expectedEnvironmentID: String,
        dataStoreIdentifier: UUID
    ) async throws -> HTTPCookie? {
        try Task.checkCancellation()
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        if let stored = await cookieStore.loadCookie(
            forHostKey: hostKey,
            originURL: originURL,
            expectedRouteIdentity: expectedRouteIdentity,
            expectedEnvironmentID: expectedEnvironmentID
        ) {
            // Re-verify after awaiting cookieStore that this tunnel/operation is
            // still current BEFORE transmitting the saved login cookie.
            guard isCurrentTunnelOperation(
                epoch: expectedEpoch,
                tunnelGeneration: expectedTunnelGeneration,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }
            let validation = try await validateSession(originURL: originURL, cookie: stored)
            guard isCurrentTunnelOperation(
                epoch: expectedEpoch,
                tunnelGeneration: expectedTunnelGeneration,
                destinationKey: expectedDestinationKey,
                routeIdentity: expectedRouteIdentity
            ) else {
                throw CancellationError()
            }
            switch validation {
            case .valid:
                return stored
            case .rejected:
                break
            case let .transientFailure(message):
                // Preserve persisted and WebKit credentials across temporary
                // transport/server failures; only confirmed rejection, expiry,
                // or ownership change may purge them.
                throw T3CodeEndpointError.tunnelFailed(message)
            }
        }
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        // Reject missing, expired, server-revoked, or ownership-mismatched
        // cookies without falling back to unowned WebKit cookies. Purge both
        // stores so a stale browser cookie can never be sent to a repointed
        // peer during validation or WebView navigation.
        if let previous = await cookieStore.storedOwnership(forHostKey: hostKey),
           let oldRoute = previous.routeIdentity,
           let oldEnv = previous.environmentID,
           !oldRoute.isEmpty,
           !oldEnv.isEmpty {
            let oldIdentifier = self.dataStoreIdentifier(
                routeIdentity: oldRoute,
                environmentID: oldEnv
            )
            if oldIdentifier != dataStoreIdentifier {
                await clearWebKitCookiesIfEnabled(forIdentifier: oldIdentifier)
            }
        }
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ) else {
            throw CancellationError()
        }
        await cookieStore.removeCookie(forHostKey: hostKey)
        await clearWebKitCookiesIfEnabled(forIdentifier: dataStoreIdentifier)
        return nil
    }

    private static func validateProtocolVersion(
        of descriptor: T3CodeEnvironmentDescriptor
    ) throws {
        // Matches T3 Code's contract: an omitted protocol version means v1.
        let serverProtocol = descriptor.orchestrationProtocolVersion ?? 1
        guard serverProtocol == T3CodeShellParser.supportedProtocolVersion else {
            throw T3CodeEndpointError.unsupportedProtocolVersion(serverProtocol)
        }
    }

    private func validateSession(
        originURL: URL,
        cookie: HTTPCookie
    ) async throws -> SessionValidationResult {
        try Task.checkCancellation()
        if let expires = cookie.expiresDate, expires <= Date() {
            return .rejected
        }
        let sessionURL = originURL.appendingPathComponent("api/auth/session")
        var request = URLRequest(url: sessionURL)
        request.timeoutInterval = 4
        request.setValue("\(cookie.name)=\(cookie.value)", forHTTPHeaderField: "Cookie")
        do {
            let (data, response) = try await Self.ephemeralURLSession.data(for: request)
            guard let http = response as? HTTPURLResponse else {
                return .transientFailure("T3 Code session check returned an invalid response.")
            }
            if http.statusCode == 401 || http.statusCode == 403 {
                return .rejected
            }
            guard http.statusCode == 200 else {
                return .transientFailure(
                    "T3 Code session check failed (HTTP \(http.statusCode))."
                )
            }
            guard let decoded = try? JSONDecoder().decode(SessionStatusResponse.self, from: data)
            else {
                return .transientFailure("T3 Code session check returned an unreadable response.")
            }
            return decoded.authenticated ? .valid : .rejected
        } catch let error as URLError where error.code == .cancelled {
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            return .transientFailure(error.localizedDescription)
        }
    }

    private func pairAndExchangeCookie(
        localOrigin: URL,
        runtime: T3CodeRuntimeState,
        commandHost: CommandHost,
        expectedEpoch: UInt64,
        expectedTunnelGeneration: UInt64,
        expectedDestinationKey: String,
        expectedRouteIdentity: String
    ) async throws -> HTTPCookie {
        let token = try await mintPairingToken(
            runtime: runtime,
            on: commandHost,
            expectedRouteIdentity: expectedRouteIdentity
        )
        // Re-verify that this exact tunnel/proxy generation and route are still
        // current before transmitting the pairing credential.
        guard isCurrentTunnelOperation(
            epoch: expectedEpoch,
            tunnelGeneration: expectedTunnelGeneration,
            destinationKey: expectedDestinationKey,
            routeIdentity: expectedRouteIdentity
        ),
            activeTunnel?.routeIdentity == expectedRouteIdentity,
            activeTunnel?.localOrigin == localOrigin
        else {
            throw T3CodeEndpointError.tunnelFailed(
                "T3 Code connection changed before exchanging pairing token."
            )
        }
        let exchangeURL = localOrigin.appendingPathComponent("api/auth/browser-session")
        var request = URLRequest(url: exchangeURL)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(["credential": token])

        let (_, response) = try await Self.ephemeralURLSession.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw T3CodeEndpointError.sessionExchangeFailed(0)
        }
        guard (200 ..< 300).contains(http.statusCode) else {
            throw T3CodeEndpointError.sessionExchangeFailed(http.statusCode)
        }
        let headerFields = http.allHeaderFields.reduce(into: [String: String]()) { partial, item in
            if let key = item.key as? String, let value = item.value as? String {
                partial[key] = value
            }
        }
        let cookies = HTTPCookie.cookies(withResponseHeaderFields: headerFields, for: localOrigin)
        guard let sessionCookie = cookies
            .first(where: { $0.name.hasPrefix("t3_session") }) ?? cookies.first else {
            throw T3CodeEndpointError.missingSessionCookie
        }
        return sessionCookie
    }

    private func mintPairingToken(
        runtime: T3CodeRuntimeState,
        on commandHost: CommandHost,
        expectedRouteIdentity: String
    ) async throws -> String {
        let command = T3CodeRuntimeProbe.pairCommand(runtime: runtime)
        let result = try await commandLease.withConnection(on: commandHost) { connection in
            if case .ssh = commandHost,
               let connection,
               connection.routeIdentity != expectedRouteIdentity {
                throw T3CodeEndpointError.tunnelFailed(
                    "SSH route changed before minting T3 Code pairing token."
                )
            }
            return await self.runShellCommand(
                command,
                on: commandHost,
                connection: connection,
                timeout: 15
            )
        }
        if result.status == 127 {
            throw T3CodeEndpointError.cliUnavailable
        }
        guard result.status == 0 else {
            let detail = result.stderr.trimmingCharacters(in: .whitespacesAndNewlines)
            throw T3CodeEndpointError
                .pairingFailed(detail.isEmpty ? "exit \(result.status)" : detail)
        }
        guard let token = T3CodePairOutputParser.parseToken(from: result.stdout) else {
            throw T3CodeEndpointError.tokenMissing
        }
        return token
    }

    private func runProbeShellCommand(
        _ command: String,
        on commandHost: CommandHost,
        connection: KwtSSHConnection?,
        timeout: TimeInterval
    ) async -> AccountCommandOutput {
        let runner = commandRunner
        switch commandHost {
        case .local:
            return await BlockingTask.run {
                runner.runLocalLoginShell(command: command, timeout: timeout)
            }
        case let .ssh(info):
            return await commandLease.runCommand(using: connection) { arguments in
                runner.runRemoteNonLoginShell(
                    host: info,
                    connectionArguments: arguments,
                    command: command,
                    timeout: timeout,
                    retryPolicy: .never
                )
            }
        }
    }

    private func runShellCommand(
        _ command: String,
        on commandHost: CommandHost,
        connection: KwtSSHConnection?,
        timeout: TimeInterval
    ) async -> AccountCommandOutput {
        let runner = commandRunner
        switch commandHost {
        case .local:
            return await BlockingTask.run {
                runner.runLocalLoginShell(command: command, timeout: timeout)
            }
        case let .ssh(info):
            return await commandLease.runCommand(using: connection) { arguments in
                runner.runRemoteLoginShell(
                    host: info,
                    connectionArguments: arguments,
                    command: command,
                    timeout: timeout,
                    retryPolicy: .never
                )
            }
        }
    }

    private func clearWebKitCookiesIfEnabled(forIdentifier identifier: UUID) async {
        if lastCommittedWebKitDataStoreIdentifier == identifier {
            lastCommittedWebKitDataStoreIdentifier = nil
            lastCommittedWebKitCookieKey = nil
        }
        guard usesWebKitCookieStore else { return }
        let provider = websiteDataStoreProvider
        await Self.clearWebKitCookies(identifier: identifier, storeProvider: provider)
    }

    /// Awaits WebKit's completion handler so the cookie is committed before
    /// any WKWebView starts navigating.
    private func commitCookieToWebKit(
        _ cookie: HTTPCookie,
        forIdentifier identifier: UUID
    ) async {
        await commitCookieToWebKitIfNeeded(cookie, forIdentifier: identifier, force: true)
    }

    private func commitCookieToWebKitIfNeeded(
        _ cookie: HTTPCookie,
        forIdentifier identifier: UUID,
        force: Bool
    ) async {
        guard usesWebKitCookieStore else { return }
        let key = "\(identifier.uuidString)|\(cookie.name)=\(cookie.value)"
        if !force,
           lastCommittedWebKitDataStoreIdentifier == identifier,
           lastCommittedWebKitCookieKey == key {
            return
        }
        let provider = websiteDataStoreProvider
        await Self.commitCookieToWebKit(
            cookie,
            identifier: identifier,
            storeProvider: provider
        )
        lastCommittedWebKitDataStoreIdentifier = identifier
        lastCommittedWebKitCookieKey = key
    }

    @MainActor
    private static func clearWebKitCookies(
        identifier: UUID,
        storeProvider: WebsiteDataStoreProvider
    ) async {
        let store = storeProvider(identifier)
        let cookies = await store.httpCookieStore.allCookies()
        for cookie in cookies {
            await store.httpCookieStore.deleteCookie(cookie)
        }
    }

    @MainActor
    private static func commitCookieToWebKit(
        _ cookie: HTTPCookie,
        identifier: UUID,
        storeProvider: WebsiteDataStoreProvider
    ) async {
        let store = storeProvider(identifier)
        await store.httpCookieStore.setCookie(cookie)
    }

    private func fetchEnvironmentDescriptor(
        originURL: URL
    ) async throws -> T3CodeEnvironmentDescriptor? {
        try Task.checkCancellation()
        let url = originURL.appendingPathComponent(".well-known/t3/environment")
        var request = URLRequest(url: url)
        request.timeoutInterval = 3
        do {
            let (data, response) = try await Self.ephemeralURLSession.data(for: request)
            guard let http = response as? HTTPURLResponse, http.statusCode == 200 else {
                return nil
            }
            return try JSONDecoder().decode(T3CodeEnvironmentDescriptor.self, from: data)
        } catch let error as URLError where error.code == .cancelled {
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            return nil
        }
    }

    private func fetchShellSnapshot(
        originURL: URL,
        protocolVersion: String,
        cookie: HTTPCookie
    ) async throws -> Data {
        let url = originURL.appendingPathComponent("api/orchestration/shell")
        var request = URLRequest(url: url)
        request.timeoutInterval = 8
        request.setValue(protocolVersion, forHTTPHeaderField: "x-t3-orchestration-protocol")
        request.setValue("\(cookie.name)=\(cookie.value)", forHTTPHeaderField: "Cookie")

        let (data, response) = try await Self.ephemeralURLSession.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw ShellFetchError.httpStatus(0)
        }
        if http.statusCode == 401 || http.statusCode == 403 {
            throw ShellFetchError.unauthorized
        }
        guard http.statusCode == 200 else {
            throw ShellFetchError.httpStatus(http.statusCode)
        }
        return data
    }

    /// Queries T3 Code's `orchestration.searchThreads` WebSocket RPC against
    /// this host's active tunnel/loopback origin. Preserves failure status on
    /// timeout, disconnect, or unavailable session without failing local search.
    func searchThreads(
        query: String,
        hostID: UUID,
        hostName: String,
        limit: Int = 20
    ) async -> T3ServerSearchResult {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 2 else {
            return T3ServerSearchResult()
        }
        guard let session = cachedSession,
              session.destinationKey == activeDestinationKey,
              session.routeIdentity == activeRouteIdentity,
              let tunnel = activeTunnel,
              tunnel.localOrigin == session.localOrigin,
              tunnel.routeIdentity == session.routeIdentity,
              let wsURL = T3CodeSearchRPC.webSocketURL(forOrigin: session.localOrigin)
        else {
            return T3ServerSearchResult(failedHostNames: [hostName])
        }
        let opLease: T3CodeLocalForwardListener.ViewLease?
        switch tunnel.retainViewLease() {
        case let .acquired(lease):
            opLease = lease
        case .notApplicable:
            opLease = nil
        case .unavailable:
            return T3ServerSearchResult(failedHostNames: [hostName])
        }
        defer { opLease?.release() }
        let capturedEpoch = routeEpoch
        let capturedGeneration = activeTunnelGeneration
        let environmentID = session.environmentID
        let cookie = session.cookie
        let projectNamesByID = session.projectNamesByID

        let requestID = UUID().uuidString
        guard let frameText = T3CodeSearchRPC.encodeSearchRequest(
            requestID: requestID,
            query: trimmed,
            limit: limit
        ) else {
            return T3ServerSearchResult(failedHostNames: [hostName])
        }

        var request = URLRequest(url: wsURL)
        request.timeoutInterval = 4
        request.setValue("\(cookie.name)=\(cookie.value)", forHTTPHeaderField: "Cookie")

        let task = Self.ephemeralURLSession.webSocketTask(with: request)
        task.resume()
        let timeoutTask = Task {
            try? await Task.sleep(for: .milliseconds(3500))
            task.cancel(with: .goingAway, reason: nil)
        }
        defer {
            timeoutTask.cancel()
            task.cancel(with: .normalClosure, reason: nil)
        }

        do {
            try await withTaskCancellationHandler {
                try await task.send(.string(frameText))
            } onCancel: {
                task.cancel(with: .goingAway, reason: nil)
            }

            let deadline = Date().addingTimeInterval(3.5)
            while Date() < deadline, !Task.isCancelled {
                let message = try await withTaskCancellationHandler {
                    try await task.receive()
                } onCancel: {
                    task.cancel(with: .goingAway, reason: nil)
                }
                let data: Data
                switch message {
                case let .string(text):
                    data = Data(text.utf8)
                case let .data(raw):
                    data = raw
                @unknown default:
                    continue
                }
                if let decoded = T3CodeSearchRPC.decodeSearchResponse(
                    data: data,
                    expectedRequestID: requestID,
                    hostID: hostID,
                    hostKey: hostKey,
                    hostName: hostName,
                    environmentID: environmentID,
                    projectNamesByID: projectNamesByID
                ) {
                    switch decoded {
                    case let .success(hits):
                        guard routeEpoch == capturedEpoch,
                              activeTunnelGeneration == capturedGeneration
                        else {
                            return T3ServerSearchResult(failedHostNames: [hostName])
                        }
                        return T3ServerSearchResult(hits: hits)
                    case .failure:
                        return T3ServerSearchResult(failedHostNames: [hostName])
                    }
                }
            }
        } catch {
            if Task.isCancelled {
                return T3ServerSearchResult()
            }
            return T3ServerSearchResult(failedHostNames: [hostName])
        }
        if Task.isCancelled {
            return T3ServerSearchResult()
        }
        return T3ServerSearchResult(failedHostNames: [hostName])
    }

    /// Dispatches T3 Code's `thread.settle` orchestration v2 command over this
    /// host's verified tunnel/loopback WebSocket connection.
    func settleThread(
        threadID: String,
        expectedEnvironmentID: String
    ) async -> Result<Void, T3CodeSettleError> {
        let trimmedThreadID = threadID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedThreadID.isEmpty else {
            return .failure(.invalidThread)
        }
        guard !isShutDown,
              let session = cachedSession,
              session.destinationKey == activeDestinationKey,
              session.routeIdentity == activeRouteIdentity,
              let tunnel = activeTunnel,
              tunnel.localOrigin == session.localOrigin,
              tunnel.routeIdentity == session.routeIdentity,
              let wsURL = T3CodeSearchRPC.webSocketURL(forOrigin: session.localOrigin)
        else {
            return .failure(.disconnected)
        }
        guard session.environmentID == expectedEnvironmentID else {
            return .failure(.environmentMismatch)
        }
        let opLease: T3CodeLocalForwardListener.ViewLease?
        switch tunnel.retainViewLease() {
        case let .acquired(lease):
            opLease = lease
        case .notApplicable:
            opLease = nil
        case .unavailable:
            return .failure(.disconnected)
        }
        defer { opLease?.release() }

        let requestID = UUID().uuidString
        let commandID = UUID().uuidString
        guard let frameText = T3CodeCommandRPC.encodeSettleRequest(
            requestID: requestID,
            commandID: commandID,
            threadID: trimmedThreadID
        ) else {
            return .failure(.invalidThread)
        }

        var request = URLRequest(url: wsURL)
        request.timeoutInterval = 6
        request.setValue(
            "\(session.cookie.name)=\(session.cookie.value)",
            forHTTPHeaderField: "Cookie"
        )

        let task = Self.ephemeralURLSession.webSocketTask(with: request)
        task.resume()
        let timeoutTask = Task {
            try? await Task.sleep(for: .seconds(6))
            task.cancel(with: .goingAway, reason: nil)
        }
        defer {
            timeoutTask.cancel()
            task.cancel(with: .normalClosure, reason: nil)
        }

        do {
            try await withTaskCancellationHandler {
                try await task.send(.string(frameText))
            } onCancel: {
                task.cancel(with: .goingAway, reason: nil)
            }

            let deadline = Date().addingTimeInterval(6)
            while Date() < deadline, !Task.isCancelled {
                let message = try await withTaskCancellationHandler {
                    try await task.receive()
                } onCancel: {
                    task.cancel(with: .goingAway, reason: nil)
                }
                let data: Data
                switch message {
                case let .string(text):
                    data = Data(text.utf8)
                case let .data(raw):
                    data = raw
                @unknown default:
                    continue
                }
                if let decoded = T3CodeCommandRPC.decodeCommandResponse(
                    data: data,
                    expectedRequestID: requestID
                ) {
                    switch decoded {
                    case .success:
                        return .success(())
                    case let .failure(reason):
                        return .failure(.serverRejected(reason))
                    }
                }
            }
        } catch {
            if Task.isCancelled {
                return .failure(.cancelled)
            }
            return .failure(.requestFailed(error.localizedDescription))
        }
        if Task.isCancelled {
            return .failure(.cancelled)
        }
        return .failure(.timedOut)
    }

    /// Creates a new T3 Code thread on this host via `thread.create` (registering
    /// a workspace folder first via `projects.mutate` when `workspaceRoot` is
    /// given instead of an existing `projectID`). Validates the host's live SSH
    /// route before mutating so a repointed alias never creates on the old peer.
    func createThread(
        on commandHost: CommandHost,
        projectID: String?,
        workspaceRoot: String?,
        title: String?
    ) async -> Result<T3ThreadSummary, T3CodeCreateThreadError> {
        guard Self.supports(commandHost) else {
            return .failure(.disconnected)
        }
        guard !isShutDown else {
            return .failure(.cancelled)
        }
        let destinationKey = Self.destinationKey(for: commandHost)
        let previousDestination = activeDestinationKey
        await retireIfDestinationChanged(for: commandHost)
        if let previousDestination, previousDestination != destinationKey {
            return .failure(.hostRouteChanged)
        }

        let verifiedRoute: String
        switch commandHost {
        case .local:
            verifiedRoute = "local"
        case .ssh:
            guard let currentRoute = try? await commandLease.withConnection(
                on: commandHost,
                operation: { $0?.routeIdentity }
            ) else {
                return .failure(.disconnected)
            }
            let previousRoute = activeRouteIdentity
            _ = await retireIfRouteChanged(
                destinationKey: destinationKey,
                routeIdentity: currentRoute
            )
            if let previousRoute, previousRoute != currentRoute {
                return .failure(.hostRouteChanged)
            }
            verifiedRoute = currentRoute
        }

        let expectedRouteEpoch = routeEpoch
        let expectedTunnelGeneration = activeTunnelGeneration
        guard !isShutDown,
              let session = cachedSession,
              session.destinationKey == destinationKey,
              session.routeIdentity == verifiedRoute,
              activeDestinationKey == destinationKey,
              activeRouteIdentity == verifiedRoute,
              let tunnel = activeTunnel,
              tunnel.destinationKey == destinationKey,
              tunnel.localOrigin == session.localOrigin,
              tunnel.routeIdentity == verifiedRoute,
              tunnel.isControlSocketAlive,
              let wsURL = T3CodeSearchRPC.webSocketURL(forOrigin: session.localOrigin)
        else {
            return .failure(.disconnected)
        }
        let opLease: T3CodeLocalForwardListener.ViewLease?
        switch tunnel.retainViewLease() {
        case let .acquired(lease):
            opLease = lease
        case .notApplicable:
            opLease = nil
        case .unavailable:
            return .failure(.disconnected)
        }
        defer { opLease?.release() }

        let resolvedProjectID: String
        let resolvedProjectName: String?
        let projectDefaultModel: T3ModelSelection?

        let trimmedProjectID = projectID?.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedRoot = workspaceRoot?.trimmingCharacters(in: .whitespacesAndNewlines)

        if let trimmedProjectID, !trimmedProjectID.isEmpty {
            resolvedProjectID = trimmedProjectID
            let matched = session.projects.first(where: { $0.id == trimmedProjectID })
            resolvedProjectName = matched?.title ?? session.projectNamesByID[trimmedProjectID]
            projectDefaultModel = matched?.defaultModelSelection
                ?? session.defaultModelSelectionByProjectID[trimmedProjectID]
        } else if let trimmedRoot, !trimmedRoot.isEmpty {
            let projectResult = await resolveOrRegisterProject(
                workspaceRoot: trimmedRoot,
                session: session,
                wsURL: wsURL
            )
            switch projectResult {
            case let .success(resolved):
                guard isSessionAndRouteUnchanged(
                    destinationKey: destinationKey,
                    routeIdentity: verifiedRoute,
                    routeEpoch: expectedRouteEpoch,
                    tunnel: tunnel,
                    tunnelGeneration: expectedTunnelGeneration,
                    session: session
                ) else {
                    return .failure(isShutDown ? .cancelled : .hostRouteChanged)
                }
                resolvedProjectID = resolved.project.id
                resolvedProjectName = resolved.project.title
                projectDefaultModel = resolved.defaultModel
            case let .failure(error):
                return .failure(error)
            }
        } else {
            return .failure(.invalidProject)
        }

        var modelSelection = projectDefaultModel ?? session.fallbackModelSelection
        var runtimeMode = session.fallbackRuntimeMode

        if modelSelection == nil || runtimeMode == nil {
            switch await fetchServerConfigDefaults(
                wsURL: wsURL,
                cookie: session.cookie
            ) {
            case let .success(configDefaults):
                guard isSessionAndRouteUnchanged(
                    destinationKey: destinationKey,
                    routeIdentity: verifiedRoute,
                    routeEpoch: expectedRouteEpoch,
                    tunnel: tunnel,
                    tunnelGeneration: expectedTunnelGeneration,
                    session: session
                ) else {
                    return .failure(isShutDown ? .cancelled : .hostRouteChanged)
                }
                if modelSelection == nil {
                    modelSelection = configDefaults.modelSelection
                }
                if runtimeMode == nil {
                    runtimeMode = configDefaults.runtimeMode
                }
            case let .failure(error):
                return .failure(error)
            }
        }

        guard let resolvedModelSelection = modelSelection else {
            return .failure(.noModelAvailable)
        }
        let resolvedRuntimeMode = runtimeMode ?? "full-access"

        let trimmedTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let hasCustomTitle = trimmedTitle.map { !$0.isEmpty } ?? false
        let resolvedTitle = hasCustomTitle ? trimmedTitle! : "New thread"

        let threadID = UUID().uuidString.lowercased()
        let requestID = UUID().uuidString
        let commandID = UUID().uuidString
        guard let createFrame = T3CodeCommandRPC.encodeCreateThreadRequest(
            requestID: requestID,
            commandID: commandID,
            threadID: threadID,
            projectID: resolvedProjectID,
            title: resolvedTitle,
            titleRenamed: hasCustomTitle ? true : nil,
            modelSelection: resolvedModelSelection,
            runtimeMode: resolvedRuntimeMode
        ) else {
            return .failure(.invalidProject)
        }

        let createResult = await sendWebSocketCommand(
            frameText: createFrame,
            expectedRequestID: requestID,
            wsURL: wsURL,
            cookie: session.cookie
        )
        switch createResult {
        case .success:
            guard isSessionAndRouteUnchanged(
                destinationKey: destinationKey,
                routeIdentity: verifiedRoute,
                routeEpoch: expectedRouteEpoch,
                tunnel: tunnel,
                tunnelGeneration: expectedTunnelGeneration,
                session: session
            ) else {
                return .failure(isShutDown ? .cancelled : .hostRouteChanged)
            }
            let nowISO = ISO8601DateFormatter().string(from: Date())
            return .success(
                T3ThreadSummary(
                    environmentID: session.environmentID,
                    threadID: threadID,
                    title: resolvedTitle,
                    projectName: resolvedProjectName,
                    serverOrigin: session.localOrigin.absoluteString,
                    updatedAt: nowISO
                )
            )
        case let .failure(error):
            return .failure(error)
        }
    }

    private func isSessionAndRouteUnchanged(
        destinationKey: String,
        routeIdentity: String,
        routeEpoch expectedRouteEpoch: UInt64,
        tunnel: any T3CodeSSHTunneling,
        tunnelGeneration expectedTunnelGeneration: UInt64,
        session: CachedEndpointSession
    ) -> Bool {
        guard !isShutDown,
              routeEpoch == expectedRouteEpoch,
              activeDestinationKey == destinationKey,
              activeRouteIdentity == routeIdentity,
              activeTunnelGeneration == expectedTunnelGeneration,
              let currentTunnel = activeTunnel,
              currentTunnel === tunnel,
              currentTunnel.destinationKey == destinationKey,
              currentTunnel.routeIdentity == routeIdentity,
              currentTunnel.localOrigin == session.localOrigin,
              currentTunnel.isControlSocketAlive,
              let currentSession = cachedSession,
              currentSession.destinationKey == session.destinationKey,
              currentSession.routeIdentity == session.routeIdentity,
              currentSession.environmentID == session.environmentID,
              currentSession.localOrigin == session.localOrigin
        else {
            return false
        }
        return true
    }

    private func sendWebSocketCommand(
        frameText: String,
        expectedRequestID: String,
        wsURL: URL,
        cookie: HTTPCookie
    ) async -> Result<Void, T3CodeCreateThreadError> {
        var request = URLRequest(url: wsURL)
        request.timeoutInterval = 8
        request.setValue(
            "\(cookie.name)=\(cookie.value)",
            forHTTPHeaderField: "Cookie"
        )
        let task = Self.ephemeralURLSession.webSocketTask(with: request)
        task.resume()
        let timeoutTask = Task {
            try? await Task.sleep(for: .seconds(8))
            task.cancel(with: .goingAway, reason: nil)
        }
        defer {
            timeoutTask.cancel()
            task.cancel(with: .normalClosure, reason: nil)
        }
        do {
            try await withTaskCancellationHandler {
                try await task.send(.string(frameText))
            } onCancel: {
                task.cancel(with: .goingAway, reason: nil)
            }
            let deadline = Date().addingTimeInterval(8)
            while Date() < deadline, !Task.isCancelled {
                let message = try await withTaskCancellationHandler {
                    try await task.receive()
                } onCancel: {
                    task.cancel(with: .goingAway, reason: nil)
                }
                let data: Data
                switch message {
                case let .string(text):
                    data = Data(text.utf8)
                case let .data(raw):
                    data = raw
                @unknown default:
                    continue
                }
                if let decoded = T3CodeCommandRPC.decodeCommandResponse(
                    data: data,
                    expectedRequestID: expectedRequestID
                ) {
                    switch decoded {
                    case .success:
                        return .success(())
                    case let .failure(reason):
                        return .failure(.serverRejected(reason))
                    }
                }
            }
        } catch {
            if Task.isCancelled {
                return .failure(.cancelled)
            }
            return .failure(.requestFailed(error.localizedDescription))
        }
        if Task.isCancelled {
            return .failure(.cancelled)
        }
        return .failure(.timedOut)
    }

    private func resolveOrRegisterProject(
        workspaceRoot: String,
        session: CachedEndpointSession,
        wsURL: URL
    ) async
        -> Result<
            (project: T3ProjectSummary, defaultModel: T3ModelSelection?),
            T3CodeCreateThreadError
        > {
        let normalizedRoot = URL(fileURLWithPath: workspaceRoot).standardizedFileURL.path
        if let existing = session.projects.first(where: {
            URL(fileURLWithPath: $0.workspaceRoot).standardizedFileURL.path == normalizedRoot
        }) {
            return .success((
                existing,
                existing.defaultModelSelection ?? session
                    .defaultModelSelectionByProjectID[existing.id]
            ))
        }
        let key = RegisteredProjectKey(
            routeIdentity: session.routeIdentity,
            environmentID: session.environmentID,
            normalizedPath: normalizedRoot
        )
        if let cached = registeredProjectsByKey[key]?.summary {
            return .success((
                cached,
                cached.defaultModelSelection ?? session.defaultModelSelectionByProjectID[cached.id]
            ))
        }

        let flightID: UUID
        if let existingFlight = activeProjectRegistrationFlights[key] {
            flightID = existingFlight.id
        } else {
            let newProjectID = UUID().uuidString.lowercased()
            let projectTitle = URL(fileURLWithPath: workspaceRoot).lastPathComponent
            let resolvedTitle = projectTitle.isEmpty ? workspaceRoot : projectTitle
            let projectRequestID = UUID().uuidString
            guard let createProjectFrame = T3CodeCommandRPC.encodeCreateProjectRequest(
                requestID: projectRequestID,
                commandID: UUID().uuidString,
                projectID: newProjectID,
                title: resolvedTitle,
                workspaceRoot: workspaceRoot
            ) else {
                return .failure(.invalidProject)
            }
            let newFlightID = UUID()
            let createdFlight = ProjectRegistrationFlight(id: newFlightID, key: key)
            activeProjectRegistrationFlights[key] = createdFlight
            let cookie = session.cookie
            createdFlight.task = Task { [weak self] in
                guard let self else { return }
                let outcome = await sendWebSocketCommand(
                    frameText: createProjectFrame,
                    expectedRequestID: projectRequestID,
                    wsURL: wsURL,
                    cookie: cookie
                )
                let summaryResult: Result<T3ProjectSummary, T3CodeCreateThreadError>
                switch outcome {
                case .success:
                    summaryResult = .success(
                        T3ProjectSummary(
                            id: newProjectID,
                            title: resolvedTitle,
                            workspaceRoot: workspaceRoot,
                            defaultModelSelection: nil
                        )
                    )
                case let .failure(error):
                    summaryResult = .failure(error)
                }
                await finishProjectRegistrationFlight(
                    id: newFlightID,
                    key: key,
                    result: summaryResult
                )
            }
            flightID = newFlightID
        }

        let registrationResult = await waitForProjectRegistrationFlight(
            id: flightID,
            key: key
        )

        switch registrationResult {
        case let .success(project):
            return .success((
                project,
                project.defaultModelSelection ?? session
                    .defaultModelSelectionByProjectID[project.id]
            ))
        case let .failure(error):
            return .failure(error)
        }
    }

    private func waitForProjectRegistrationFlight(
        id: UUID,
        key: RegisteredProjectKey
    ) async -> Result<T3ProjectSummary, T3CodeCreateThreadError> {
        let waiterID = UUID()
        return await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                if let cached = registeredProjectsByKey[key]?.summary {
                    continuation.resume(returning: .success(cached))
                    return
                }
                guard let flight = activeProjectRegistrationFlights[key],
                      flight.id == id
                else {
                    continuation.resume(returning: .failure(.disconnected))
                    return
                }
                if let resolved = flight.result {
                    continuation.resume(returning: resolved)
                    return
                }
                if Task.isCancelled {
                    continuation.resume(returning: .failure(.cancelled))
                    return
                }
                flight.waiters[waiterID] = continuation
            }
        } onCancel: {
            Task {
                await self.cancelProjectRegistrationWaiter(
                    flightID: id,
                    key: key,
                    waiterID: waiterID
                )
            }
        }
    }

    private func finishProjectRegistrationFlight(
        id: UUID,
        key: RegisteredProjectKey,
        result: Result<T3ProjectSummary, T3CodeCreateThreadError>
    ) {
        guard let flight = activeProjectRegistrationFlights[key],
              flight.id == id
        else {
            return
        }
        activeProjectRegistrationFlights.removeValue(forKey: key)
        if case let .success(project) = result,
           !isShutDown,
           var currentSession = cachedSession,
           currentSession.routeIdentity == key.routeIdentity,
           currentSession.environmentID == key.environmentID {
            registrationSequence &+= 1
            registeredProjectsByKey[key] = CachedRegisteredProject(
                summary: project,
                sequence: registrationSequence
            )
            if !currentSession.projects.contains(where: { $0.id == project.id }) {
                currentSession.projects.append(project)
                currentSession.projectNamesByID[project.id] = project.title
                cachedSession = currentSession
            }
        }
        flight.result = result
        let waiters = flight.waiters
        flight.waiters.removeAll()
        for continuation in waiters.values {
            continuation.resume(returning: result)
        }
    }

    private func cancelProjectRegistrationWaiter(
        flightID: UUID,
        key: RegisteredProjectKey,
        waiterID: UUID
    ) {
        guard let flight = activeProjectRegistrationFlights[key],
              flight.id == flightID,
              let continuation = flight.waiters.removeValue(forKey: waiterID)
        else {
            return
        }
        continuation.resume(returning: .failure(.cancelled))
    }

    private func reconcileRegisteredProjects(
        with snapshot: T3CodeShellParser.ParsedShellSnapshot,
        routeIdentity: String,
        environmentID: String,
        snapshotSequence: UInt64
    ) {
        let activeIDs = Set(snapshot.projects.map(\.id))
        let archivedIDs = snapshot.archivedProjectIDs
        for (key, entry) in registeredProjectsByKey
            where key.routeIdentity == routeIdentity && key.environmentID == environmentID {
            if archivedIDs.contains(entry.summary.id)
                || activeIDs.contains(entry.summary.id)
                || entry.sequence <= snapshotSequence {
                registeredProjectsByKey.removeValue(forKey: key)
            }
        }
    }

    private func cancelAllProjectRegistrationFlights() {
        let flights = activeProjectRegistrationFlights.values
        activeProjectRegistrationFlights.removeAll()
        for flight in flights {
            flight.task?.cancel()
            flight.result = .failure(.disconnected)
            let waiters = flight.waiters
            flight.waiters.removeAll()
            for continuation in waiters.values {
                continuation.resume(returning: .failure(.disconnected))
            }
        }
    }

    private func fetchServerConfigDefaults(
        wsURL: URL,
        cookie: HTTPCookie
    ) async -> Result<T3CodeCommandRPC.ServerConfigDefaults, T3CodeCreateThreadError> {
        let requestID = UUID().uuidString
        guard let frameText = T3CodeCommandRPC.encodeGetServerConfigRequest(
            requestID: requestID
        ) else {
            return .failure(.invalidProject)
        }
        var request = URLRequest(url: wsURL)
        request.timeoutInterval = 6
        request.setValue(
            "\(cookie.name)=\(cookie.value)",
            forHTTPHeaderField: "Cookie"
        )
        let task = Self.ephemeralURLSession.webSocketTask(with: request)
        task.resume()
        let timeoutTask = Task {
            try? await Task.sleep(for: .seconds(6))
            task.cancel(with: .goingAway, reason: nil)
        }
        defer {
            timeoutTask.cancel()
            task.cancel(with: .normalClosure, reason: nil)
        }
        do {
            try await withTaskCancellationHandler {
                try await task.send(.string(frameText))
            } onCancel: {
                task.cancel(with: .goingAway, reason: nil)
            }
            let deadline = Date().addingTimeInterval(6)
            while Date() < deadline, !Task.isCancelled {
                let message = try await withTaskCancellationHandler {
                    try await task.receive()
                } onCancel: {
                    task.cancel(with: .goingAway, reason: nil)
                }
                let data: Data
                switch message {
                case let .string(text):
                    data = Data(text.utf8)
                case let .data(raw):
                    data = raw
                @unknown default:
                    continue
                }
                if let decoded = T3CodeCommandRPC.decodeServerConfigDefaults(
                    data: data,
                    expectedRequestID: requestID
                ) {
                    switch decoded {
                    case let .success(defaults):
                        return .success(defaults)
                    case let .failure(error):
                        return .failure(error)
                    }
                }
            }
        } catch {
            if Task.isCancelled {
                return .failure(.cancelled)
            }
            return .failure(.requestFailed(error.localizedDescription))
        }
        if Task.isCancelled {
            return .failure(.cancelled)
        }
        return .failure(.timedOut)
    }

    fileprivate static let ephemeralURLSession: URLSession = {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpCookieAcceptPolicy = .never
        configuration.httpShouldSetCookies = false
        configuration.urlCache = nil
        return URLSession(configuration: configuration)
    }()
}

/// App-wide registry of per-host T3 Code endpoints.
actor T3CodeHostEndpointManager {
    static let shared = T3CodeHostEndpointManager()

    @MainActor
    private static var retainedDataStoresByIdentifier: [UUID: WKWebsiteDataStore] = [:]

    private struct DiscoveryFlight {
        let id: UUID
        let commandHost: CommandHost
        let task: Task<T3CodeDiscoveryResult, Never>
    }

    private let makeEndpoint: @Sendable (_ hostKey: String) -> T3CodeHostEndpoint
    private var endpointsByHostKey: [String: T3CodeHostEndpoint] = [:]
    private var discoveryFlightsByHostKey: [String: DiscoveryFlight] = [:]
    private var activeDiscoveryTasks: [UUID: Task<T3CodeDiscoveryResult, Never>] = [:]
    private var mutationVersionByHostKey: [String: UInt64] = [:]
    private var isShutDown = false

    init(
        makeEndpoint: @escaping @Sendable (_ hostKey: String) -> T3CodeHostEndpoint = {
            T3CodeHostEndpoint(hostKey: $0)
        }
    ) {
        self.makeEndpoint = makeEndpoint
    }

    private static func normalizedKey(_ hostKey: String) -> String {
        let key = hostKey.trimmingCharacters(in: .whitespacesAndNewlines)
        return key.isEmpty ? "local" : key
    }

    @MainActor
    static func websiteDataStore(forIdentifier identifier: UUID) -> WKWebsiteDataStore {
        if let existing = retainedDataStoresByIdentifier[identifier] {
            return existing
        }
        let store = WKWebsiteDataStore(forIdentifier: identifier)
        retainedDataStoresByIdentifier[identifier] = store
        return store
    }

    func endpoint(forHostKey hostKey: String) -> T3CodeHostEndpoint {
        let normalized = Self.normalizedKey(hostKey)
        if let existing = endpointsByHostKey[normalized] {
            return existing
        }
        let created = makeEndpoint(normalized)
        endpointsByHostKey[normalized] = created
        return created
    }

    /// Discovers a host's threads once for every caller that asks while a
    /// discovery is running. Each window polls on the same inventory tick, so
    /// without sharing, every window would run its own login-shell probe and
    /// download its own copy of the thread list.
    ///
    /// The shared discovery belongs to the manager, not to the first caller:
    /// one window cancelling its poll must not fail the others.
    func discoverThreads(
        hostKey: String,
        on commandHost: CommandHost,
        forceProbe: Bool = false
    ) async -> T3CodeDiscoveryResult {
        guard !isShutDown else { return .failure("Cancelled.") }
        let key = Self.normalizedKey(hostKey)
        var shouldForceProbe = forceProbe
        while !isShutDown, !Task.isCancelled {
            let startVersion = mutationVersionByHostKey[key] ?? 0
            let result: T3CodeDiscoveryResult
            if !shouldForceProbe,
               let flight = discoveryFlightsByHostKey[key],
               flight.commandHost == commandHost {
                result = await flight.task.value
            } else {
                let endpoint = endpoint(forHostKey: key)
                if shouldForceProbe {
                    await endpoint.clearUnavailableCooldown()
                }
                let flightID = UUID()
                let probeFlag = shouldForceProbe
                let task = Task {
                    await endpoint.discoverThreads(on: commandHost, forceProbe: probeFlag)
                }
                discoveryFlightsByHostKey[key] = DiscoveryFlight(
                    id: flightID,
                    commandHost: commandHost,
                    task: task
                )
                activeDiscoveryTasks[flightID] = task
                result = await task.value
                activeDiscoveryTasks.removeValue(forKey: flightID)
                if discoveryFlightsByHostKey[key]?.id == flightID {
                    discoveryFlightsByHostKey[key] = nil
                }
            }
            guard !isShutDown, !Task.isCancelled else { return .failure("Cancelled.") }
            if (mutationVersionByHostKey[key] ?? 0) == startVersion {
                return result
            }
            shouldForceProbe = false
        }
        return .failure("Cancelled.")
    }

    func clearUnavailableCooldowns() async {
        for endpoint in endpointsByHostKey.values {
            await endpoint.clearUnavailableCooldown()
        }
    }

    func prepareWebViewLoad(
        hostKey: String,
        on commandHost: CommandHost,
        forceRepair: Bool,
        forceRePair: Bool = false
    ) async throws -> T3PreparedWebViewEndpoint {
        guard !isShutDown else { throw CancellationError() }
        return try await endpoint(forHostKey: hostKey).prepareWebViewLoad(
            on: commandHost,
            forceRepair: forceRepair,
            forceRePair: forceRePair
        )
    }

    func settleThread(
        hostKey: String,
        threadID: String,
        expectedEnvironmentID: String
    ) async -> Result<Void, T3CodeSettleError> {
        guard !isShutDown else { return .failure(.cancelled) }
        let key = Self.normalizedKey(hostKey)
        guard let endpoint = endpointsByHostKey[key] else {
            return .failure(.disconnected)
        }
        let result = await endpoint.settleThread(
            threadID: threadID,
            expectedEnvironmentID: expectedEnvironmentID
        )
        if case .success = result {
            mutationVersionByHostKey[key, default: 0] &+= 1
            discoveryFlightsByHostKey[key] = nil
        }
        return result
    }

    func createThread(
        hostKey: String,
        on commandHost: CommandHost,
        projectID: String?,
        workspaceRoot: String?,
        title: String?
    ) async -> Result<T3ThreadSummary, T3CodeCreateThreadError> {
        guard !isShutDown else { return .failure(.cancelled) }
        let key = Self.normalizedKey(hostKey)
        guard let endpoint = endpointsByHostKey[key] else {
            return .failure(.disconnected)
        }
        let result = await endpoint.createThread(
            on: commandHost,
            projectID: projectID,
            workspaceRoot: workspaceRoot,
            title: title
        )
        switch result {
        case .success, .failure(.hostRouteChanged):
            mutationVersionByHostKey[key, default: 0] &+= 1
            discoveryFlightsByHostKey[key] = nil
        case .failure:
            break
        }
        return result
    }

    func searchThreads(
        query: String,
        targets: [(hostID: UUID, hostKey: String, hostName: String)],
        limitPerHost: Int = 15
    ) async -> T3ServerSearchResult {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 2, !targets.isEmpty else { return T3ServerSearchResult() }
        var endpoints: [(Int, UUID, String, T3CodeHostEndpoint)] = []
        var missingByIndex: [(Int, String)] = []
        for (index, target) in targets.enumerated() {
            let normalized = Self.normalizedKey(target.hostKey)
            if let endpoint = endpointsByHostKey[normalized] {
                endpoints.append((index, target.hostID, target.hostName, endpoint))
            } else {
                missingByIndex.append((index, target.hostName))
            }
        }

        let perHostResults = await withTaskGroup(
            of: (Int, T3ServerSearchResult).self
        ) { group in
            for (index, hostID, hostName, endpoint) in endpoints {
                group.addTask {
                    let result = await endpoint.searchThreads(
                        query: trimmed,
                        hostID: hostID,
                        hostName: hostName,
                        limit: limitPerHost
                    )
                    return (index, result)
                }
            }
            var collected: [(Int, T3ServerSearchResult)] = []
            for await entry in group {
                collected.append(entry)
            }
            return collected
        }

        var orderedResults: [(Int, T3ServerSearchResult)] = perHostResults
        for (index, hostName) in missingByIndex {
            orderedResults.append((index, T3ServerSearchResult(failedHostNames: [hostName])))
        }
        orderedResults.sort { $0.0 < $1.0 }

        var combinedHits: [T3ServerSearchHit] = []
        var failedHostNames: [String] = []
        var seenFailed: Set<String> = []
        for (_, result) in orderedResults {
            combinedHits.append(contentsOf: result.hits)
            for name in result.failedHostNames where seenFailed.insert(name).inserted {
                failedHostNames.append(name)
            }
        }
        return T3ServerSearchResult(hits: combinedHits, failedHostNames: failedHostNames)
    }

    func releaseTunnel(forHostKey hostKey: String) async {
        guard let endpoint = endpointsByHostKey[Self.normalizedKey(hostKey)] else {
            return
        }
        await endpoint.releaseTunnel()
    }

    func retireHost(hostKey: String, removePersistedCookie: Bool) async {
        let key = Self.normalizedKey(hostKey)
        // A discovery still running against the retired endpoint must not be
        // handed to the next caller for this host.
        discoveryFlightsByHostKey.removeValue(forKey: key)?.task.cancel()
        if let endpoint = endpointsByHostKey.removeValue(forKey: key) {
            await endpoint.retire(removePersistedCookie: removePersistedCookie)
        } else if removePersistedCookie {
            await T3CodeSessionCookieStore.shared.removeCookie(forHostKey: key)
        }
    }

    func shutdownAll() async {
        isShutDown = true
        let tasks = Array(activeDiscoveryTasks.values)
        discoveryFlightsByHostKey.removeAll()
        activeDiscoveryTasks.removeAll()
        for task in tasks {
            task.cancel()
        }
        let endpoints = Array(endpointsByHostKey.values)
        // Mark every endpoint shut down and cancel pending opens/auth while
        // waiting for active discoveries to finish so a late probe cannot open
        // a new SSH forward or kwt connection while another host is stopping.
        await withTaskGroup(of: Void.self) { group in
            for endpoint in endpoints {
                group.addTask {
                    await endpoint.shutdown()
                }
            }
            for task in tasks {
                group.addTask {
                    _ = await task.value
                }
            }
        }
        // Final sweep after every discovery task has exited.
        await withTaskGroup(of: Void.self) { group in
            for endpoint in endpoints {
                group.addTask {
                    await endpoint.releaseTunnel()
                }
            }
        }
    }
}

/// Wire helpers for T3 Code's `orchestration.searchThreads` WebSocket RPC.
enum T3CodeSearchRPC {
    private struct RequestEnvelope: Encodable {
        let _tag = "Request"
        let id: String
        let tag = "orchestration.searchThreads"
        let payload: Payload
        let headers: [String] = []

        struct Payload: Encodable {
            let query: String
            let limit: Int
            let titlesOnly: Bool
        }
    }

    private struct ExitEnvelope: Decodable {
        let _tag: String
        let requestId: String?
        let exit: ExitOutcome?
    }

    private struct ExitOutcome: Decodable {
        let _tag: String
        let value: SearchResultValue?
    }

    private struct SearchResultValue: Decodable {
        let matches: [MatchRecord]?
        let threads: [ThreadStub]?
    }

    private struct MatchRecord: Decodable {
        let threadId: String
        let projectId: String?
        let snippet: String?
        let messageCreatedAt: String?
        let quality: Double?
        let hits: Int?
    }

    private struct ThreadStub: Decodable {
        let id: String
        let projectId: String?
        let title: String?
    }

    private struct ShellProjectsOnly: Decodable {
        let projects: [Project]?

        struct Project: Decodable {
            let id: String
            let title: String?
            let workspaceRoot: String?
        }
    }

    static func webSocketURL(forOrigin origin: URL) -> URL? {
        guard var components = URLComponents(url: origin, resolvingAgainstBaseURL: false) else {
            return nil
        }
        switch components.scheme?.lowercased() {
        case "http":
            components.scheme = "ws"
        case "https":
            components.scheme = "wss"
        default:
            return nil
        }
        components.path = "/ws"
        components.queryItems = [
            URLQueryItem(
                name: "orchestrationProtocol",
                value: String(T3CodeShellParser.supportedProtocolVersion)
            ),
        ]
        return components.url
    }

    static func encodeSearchRequest(
        requestID: String,
        query: String,
        limit: Int = 20,
        titlesOnly: Bool = false
    ) -> String? {
        let clampedLimit = min(max(limit, 1), 50)
        let envelope = RequestEnvelope(
            id: requestID,
            payload: .init(query: query, limit: clampedLimit, titlesOnly: titlesOnly)
        )
        guard let data = try? JSONEncoder().encode(envelope) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    enum DecodedSearchResponse: Equatable, Sendable {
        case success([T3ServerSearchHit])
        case failure
    }

    static func decodeSearchResponse(
        data: Data,
        expectedRequestID: String,
        hostID: UUID,
        hostKey: String,
        hostName: String,
        environmentID: String,
        projectNamesByID: [String: String] = [:]
    ) -> DecodedSearchResponse? {
        guard let envelope = try? JSONDecoder().decode(ExitEnvelope.self, from: data),
              envelope._tag == "Exit",
              envelope.requestId == expectedRequestID
        else {
            return nil
        }
        guard envelope.exit?._tag == "Success",
              let value = envelope.exit?.value
        else {
            return .failure
        }

        let stubsByThreadID = Dictionary(
            (value.threads ?? []).map { ($0.id, $0) },
            uniquingKeysWith: { first, _ in first }
        )

        var seen = Set<String>()
        var hits: [T3ServerSearchHit] = []
        for match in value.matches ?? [] {
            guard seen.insert(match.threadId).inserted else { continue }
            let stub = stubsByThreadID[match.threadId]
            let projectID = match.projectId ?? stub?.projectId
            let cleanedSnippet = match.snippet?
                .trimmingCharacters(in: .whitespacesAndNewlines)
            hits.append(
                T3ServerSearchHit(
                    hostID: hostID,
                    hostKey: hostKey,
                    hostName: hostName,
                    environmentID: environmentID,
                    threadID: match.threadId,
                    title: stub?.title,
                    projectName: projectID.flatMap { projectNamesByID[$0] },
                    snippet: cleanedSnippet.flatMap { $0.isEmpty ? nil : $0 },
                    messageCreatedAt: match.messageCreatedAt,
                    quality: match.quality ?? 0,
                    hits: match.hits ?? 0
                )
            )
        }
        return .success(hits)
    }

    static func parseProjectNames(fromShellSnapshot data: Data) -> [String: String] {
        guard let decoded = try? JSONDecoder().decode(ShellProjectsOnly.self, from: data) else {
            return [:]
        }
        var names: [String: String] = [:]
        for project in decoded.projects ?? [] {
            let title = project.title?.trimmingCharacters(in: .whitespacesAndNewlines)
            if let title, !title.isEmpty {
                names[project.id] = title
            } else if let root = project.workspaceRoot, !root.isEmpty {
                names[project.id] = URL(fileURLWithPath: root).lastPathComponent
            }
        }
        return names
    }
}

enum T3CodeSettleError: Error, Equatable, Sendable {
    case invalidThread
    case disconnected
    case environmentMismatch
    case cancelled
    case timedOut
    case serverRejected(String?)
    case requestFailed(String)

    var message: String {
        switch self {
        case .invalidThread:
            "That T3 Code thread could not be identified."
        case .disconnected:
            "T3 Code is not connected on this host."
        case .environmentMismatch:
            "That T3 Code thread belongs to a different server environment."
        case .cancelled:
            "Settling the T3 Code thread was cancelled."
        case .timedOut:
            "Timed out waiting for T3 Code to settle that thread."
        case let .serverRejected(reason):
            if let reason, !reason.isEmpty {
                "T3 Code could not settle that thread: \(reason)"
            } else {
                "T3 Code could not settle that thread."
            }
        case let .requestFailed(reason):
            "Could not reach T3 Code to settle that thread: \(reason)"
        }
    }
}

/// Failure modes for creating a T3 Code thread over its WebSocket RPC.
enum T3CodeCreateThreadError: Error, Equatable, Sendable {
    case invalidProject
    case disconnected
    case hostRouteChanged
    case noModelAvailable
    case cancelled
    case timedOut
    case serverRejected(String?)
    case requestFailed(String)

    var message: String {
        switch self {
        case .invalidProject:
            "Choose a project or enter a valid folder path."
        case .disconnected:
            "This host's T3 Code server is not currently connected."
        case .hostRouteChanged:
            "This host's SSH connection changed. Refreshing projects—please try again."
        case .noModelAvailable:
            "No enabled T3 Code provider or model is available on this host yet. Configure a provider in T3 Code first."
        case .cancelled:
            "Cancelled."
        case .timedOut:
            "Timed out waiting for T3 Code to create that thread."
        case let .serverRejected(reason):
            if let reason, !reason.isEmpty {
                "T3 Code could not create that thread: \(reason)"
            } else {
                "T3 Code could not create that thread."
            }
        case let .requestFailed(reason):
            "Could not reach T3 Code to create that thread: \(reason)"
        }
    }
}

/// Wire helpers for T3 Code's `orchestration.dispatchCommand`, `projects.mutate`,
/// and `server.getConfig` WebSocket RPCs.
enum T3CodeCommandRPC {
    private struct SettleRequestEnvelope: Encodable {
        let _tag = "Request"
        let id: String
        let tag = "orchestration.dispatchCommand"
        let payload: Payload
        let headers: [String] = []

        struct Payload: Encodable {
            let type = "thread.settle"
            let commandId: String
            let threadId: String
        }
    }

    private struct CreateThreadRequestEnvelope: Encodable {
        let _tag = "Request"
        let id: String
        let tag = "orchestration.dispatchCommand"
        let payload: Payload
        let headers: [String] = []

        struct Payload: Encodable {
            let commandId: String
            let threadId: String
            let projectId: String
            let title: String
            let titleRenamed: Bool?
            let modelSelection: T3ModelSelection
            let runtimeMode: String

            enum CodingKeys: String, CodingKey {
                case type
                case createdBy
                case creationSource
                case commandId
                case threadId
                case projectId
                case title
                case titleRenamed
                case modelSelection
                case runtimeMode
                case interactionMode
                case branch
                case worktreePath
            }

            func encode(to encoder: Encoder) throws {
                var container = encoder.container(keyedBy: CodingKeys.self)
                try container.encode("thread.create", forKey: .type)
                try container.encode("user", forKey: .createdBy)
                try container.encode("web", forKey: .creationSource)
                try container.encode(commandId, forKey: .commandId)
                try container.encode(threadId, forKey: .threadId)
                try container.encode(projectId, forKey: .projectId)
                try container.encode(title, forKey: .title)
                try container.encodeIfPresent(titleRenamed, forKey: .titleRenamed)
                try container.encode(modelSelection, forKey: .modelSelection)
                try container.encode(runtimeMode, forKey: .runtimeMode)
                try container.encode("default", forKey: .interactionMode)
                try container.encodeNil(forKey: .branch)
                try container.encodeNil(forKey: .worktreePath)
            }
        }
    }

    private struct CreateProjectRequestEnvelope: Encodable {
        let _tag = "Request"
        let id: String
        let tag = "projects.mutate"
        let payload: Payload
        let headers: [String] = []

        struct Payload: Encodable {
            let type = "project.create"
            let commandId: String
            let projectId: String
            let title: String
            let workspaceRoot: String
        }
    }

    private struct GetServerConfigRequestEnvelope: Encodable {
        let _tag = "Request"
        let id: String
        let tag = "server.getConfig"
        let payload = EmptyPayload()
        let headers: [String] = []

        struct EmptyPayload: Encodable {}
    }

    struct ServerConfigDefaults: Equatable, Sendable {
        let modelSelection: T3ModelSelection?
        let runtimeMode: String?
    }

    private struct ServerConfigExitEnvelope: Decodable {
        let _tag: String
        let requestId: String?
        let exit: ExitOutcome?

        struct ExitOutcome: Decodable {
            let _tag: String
            let value: ConfigValue?
            let cause: CausePayload?
        }

        struct ConfigValue: Decodable {
            let settings: Settings?
            let providers: [Provider]?
        }

        struct Settings: Decodable {
            let defaultModelSelection: ModelSelectionWire?
            let defaultRuntimeMode: String?
        }

        struct ModelSelectionWire: Decodable {
            let instanceId: String?
            let provider: String?
            let model: String?

            var resolved: T3ModelSelection? {
                let rawInstance = (instanceId ?? provider)?
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                let rawModel = model?.trimmingCharacters(in: .whitespacesAndNewlines)
                guard let rawInstance, !rawInstance.isEmpty,
                      let rawModel, !rawModel.isEmpty
                else {
                    return nil
                }
                return T3ModelSelection(instanceId: rawInstance, model: rawModel)
            }
        }

        struct Provider: Decodable {
            let instanceId: String?
            let enabled: Bool?
            let status: String?
            let models: [ProviderModel]?
        }

        struct ProviderModel: Decodable {
            let slug: String?
            let isDefault: Bool?
        }
    }

    private struct ExitEnvelope: Decodable {
        let _tag: String
        let requestId: String?
        let exit: ExitOutcome?
    }

    private struct ExitOutcome: Decodable {
        let _tag: String
        let cause: CausePayload?
    }

    private struct CausePayload: Decodable {
        let message: String?
        let error: MessagePayload?
        let defect: MessagePayload?
        let failure: MessagePayload?
        let reasons: [ReasonPayload]?
    }

    private struct ReasonPayload: Decodable {
        let message: String?
        let error: MessagePayload?
        let defect: MessagePayload?
    }

    private struct MessagePayload: Decodable {
        let message: String?
    }

    enum DecodedCommandResponse: Equatable, Sendable {
        case success
        case failure(String?)
    }

    static func encodeSettleRequest(
        requestID: String,
        commandID: String,
        threadID: String
    ) -> String? {
        let envelope = SettleRequestEnvelope(
            id: requestID,
            payload: .init(commandId: commandID, threadId: threadID)
        )
        guard let data = try? JSONEncoder().encode(envelope) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    static func encodeCreateThreadRequest(
        requestID: String,
        commandID: String,
        threadID: String,
        projectID: String,
        title: String,
        titleRenamed: Bool? = nil,
        modelSelection: T3ModelSelection,
        runtimeMode: String = "full-access"
    ) -> String? {
        let envelope = CreateThreadRequestEnvelope(
            id: requestID,
            payload: .init(
                commandId: commandID,
                threadId: threadID,
                projectId: projectID,
                title: title,
                titleRenamed: titleRenamed,
                modelSelection: modelSelection,
                runtimeMode: runtimeMode
            )
        )
        guard let data = try? JSONEncoder().encode(envelope) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    static func encodeCreateProjectRequest(
        requestID: String,
        commandID: String,
        projectID: String,
        title: String,
        workspaceRoot: String
    ) -> String? {
        let envelope = CreateProjectRequestEnvelope(
            id: requestID,
            payload: .init(
                commandId: commandID,
                projectId: projectID,
                title: title,
                workspaceRoot: workspaceRoot
            )
        )
        guard let data = try? JSONEncoder().encode(envelope) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    static func encodeGetServerConfigRequest(requestID: String) -> String? {
        let envelope = GetServerConfigRequestEnvelope(id: requestID)
        guard let data = try? JSONEncoder().encode(envelope) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    static func decodeServerConfigDefaults(
        data: Data,
        expectedRequestID: String
    ) -> Result<ServerConfigDefaults, T3CodeCreateThreadError>? {
        guard let envelope = try? JSONDecoder().decode(ServerConfigExitEnvelope.self, from: data),
              envelope._tag == "Exit",
              envelope.requestId == expectedRequestID
        else {
            return nil
        }
        guard envelope.exit?._tag == "Success", let value = envelope.exit?.value else {
            let reason = extractFailureReason(from: envelope.exit?.cause)
            return .failure(.serverRejected(reason))
        }
        var modelSelection = value.settings?.defaultModelSelection?.resolved
        if modelSelection == nil, let providers = value.providers {
            let prioritized = providers.sorted { lhs, rhs in
                let lhsScore = (lhs.enabled == true ? 2 : 0) + (lhs.status == "ready" ? 1 : 0)
                let rhsScore = (rhs.enabled == true ? 2 : 0) + (rhs.status == "ready" ? 1 : 0)
                return lhsScore > rhsScore
            }
            for provider in prioritized where provider.enabled != false {
                guard let instanceId = provider.instanceId?
                    .trimmingCharacters(in: .whitespacesAndNewlines),
                    !instanceId.isEmpty,
                    let models = provider.models,
                    !models.isEmpty
                else {
                    continue
                }
                let chosen = models.first(where: { $0.isDefault == true }) ?? models.first
                if let slug = chosen?.slug?.trimmingCharacters(in: .whitespacesAndNewlines),
                   !slug.isEmpty {
                    modelSelection = T3ModelSelection(instanceId: instanceId, model: slug)
                    break
                }
            }
        }
        let runtimeMode = value.settings?.defaultRuntimeMode?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return .success(
            ServerConfigDefaults(
                modelSelection: modelSelection,
                runtimeMode: runtimeMode.flatMap { $0.isEmpty ? nil : $0 }
            )
        )
    }

    static func decodeCommandResponse(
        data: Data,
        expectedRequestID: String
    ) -> DecodedCommandResponse? {
        guard let envelope = try? JSONDecoder().decode(ExitEnvelope.self, from: data),
              envelope._tag == "Exit",
              envelope.requestId == expectedRequestID
        else {
            return nil
        }
        if envelope.exit?._tag == "Success" {
            return .success
        }
        return .failure(extractFailureReason(from: envelope.exit?.cause))
    }

    private static func extractFailureReason(from cause: CausePayload?) -> String? {
        let firstReason = cause?.reasons?.first
        let candidates: [String?] = [
            cause?.error?.message,
            cause?.failure?.message,
            cause?.defect?.message,
            firstReason?.error?.message,
            firstReason?.defect?.message,
            firstReason?.message,
            cause?.message,
        ]
        return candidates.compactMap { $0 }.first
    }
}
