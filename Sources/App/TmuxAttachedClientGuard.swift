import GhosthubTmux
import GhosthubTransport

struct TmuxAttachedClientIdentity: Hashable, Sendable {
    var serverPID: String
    var clientPID: String
    var clientCreatedAt: String
    var clientTTY: String
    var sessionID: String
    var sessionCreatedAt: String
    var paneID: String

    var sessionIdentity: TmuxSessionIdentity {
        TmuxSessionIdentity(
            serverPID: serverPID,
            sessionID: sessionID,
            createdAt: sessionCreatedAt
        )
    }

    func matchesClient(_ other: Self) -> Bool {
        serverPID == other.serverPID
            && clientPID == other.clientPID
            && clientCreatedAt == other.clientCreatedAt
            && clientTTY == other.clientTTY
            && sessionID == other.sessionID
            && sessionCreatedAt == other.sessionCreatedAt
    }
}

enum TmuxAttachedClientGuard {
    enum Scope {
        case client
        case pane
        /// The client on whatever session it is on now, which can differ
        /// from the one tmux last reported.
        case anySession
    }

    static func command(
        tmuxPath: String,
        socketName: String?,
        expectedClient: TmuxAttachedClientIdentity,
        marker: String,
        hookIndex: Int,
        action: String,
        scope: Scope = .pane
    ) -> String {
        let tmux = tmuxCommand(tmuxPath: tmuxPath, socketName: socketName)
        let hookName = "after-refresh-client[\(hookIndex)]"
        let exactClient = exactClientCondition(expectedClient)
        let sessionCondition = "#{&&:"
            + expectedClient.sessionIdentity.formatCondition
        let condition = switch scope {
        case .client:
            sessionCondition + ",\(exactClient)}"
        case .pane:
            sessionCondition + ",#{&&:\(exactClient),"
                + "#{==:#{pane_id},\(expectedClient.paneID)}}}"
        case .anySession:
            exactClient
        }
        let guardedAction = [
            "if-shell", "-F", condition,
            action,
            "display-message -p " + shellQuotedCommandArgument(marker),
        ].map(shellQuotedCommandArgument).joined(separator: " ")
        let hookBody = guardedHookBody(
            hookName: hookName,
            marker: marker,
            action: guardedAction
        )
        let queue = tmux + " " + [
            "set-hook", "-g", hookName, hookBody, ";",
            "refresh-client", "-t", expectedClient.clientTTY,
            marker, ";",
            "set-hook", "-gu", hookName,
        ].map(shellQuotedCommandArgument).joined(separator: " ")
        let cleanup = cleanupCommand(
            tmuxPath: tmuxPath,
            socketName: socketName,
            hookIndex: hookIndex
        )
        return queue + "; ghosthub_status=$?; "
            + cleanup + " >/dev/null 2>&1; exit \"$ghosthub_status\""
    }

    /// A condition that is true when exactly one client on the server
    /// matches `client`, and `extraCondition` (when given) also holds for it.
    ///
    /// The client loop also visits connections that have not identified
    /// yet, and `client_tty` crashes tmux 3.4 and 3.5 for those: they expand
    /// both sides of `&&`, and the format reads a missing terminal name. So
    /// this compares `client_tty` only after the pid and creation time match.
    /// An unidentified connection reports pid 0, which never matches.
    static func exactClientCondition(
        _ client: TmuxAttachedClientIdentity,
        extraCondition: String? = nil
    ) -> String {
        let tty = "#{==:#{client_tty},\(client.clientTTY)}"
        let identified = extraCondition.map { "#{&&:\(tty),\($0)}" } ?? tty
        let clientIdentity = "#{?#{==:#{client_pid},\(client.clientPID)},"
            + "#{?#{==:#{client_created},\(client.clientCreatedAt)},"
            + "\(identified),},}"
        return "#{==:#{L:#{?\(clientIdentity),1,}},1}"
    }

    static func cleanupCommand(
        tmuxPath: String,
        socketName: String?,
        hookIndex: Int
    ) -> String {
        var arguments = TmuxSocketEnvironment.commandPrefix(socketName: socketName) + [tmuxPath]
        if let socketName, !socketName.isEmpty {
            arguments += ["-L", socketName]
        }
        arguments += [
            "set-hook", "-gu", "after-refresh-client[\(hookIndex)]",
        ]
        return arguments.map(shellQuotedCommandArgument).joined(separator: " ")
    }

    private static func tmuxCommand(
        tmuxPath: String,
        socketName: String?
    ) -> String {
        var arguments = TmuxSocketEnvironment.commandPrefix(socketName: socketName) + [tmuxPath]
        if let socketName, !socketName.isEmpty {
            arguments += ["-L", socketName]
        }
        return arguments.map(shellQuotedCommandArgument).joined(separator: " ")
    }

    private static func guardedHookBody(
        hookName: String,
        marker: String,
        action: String
    ) -> String {
        let markerCondition = "#{==:#{hook_argument_0},\(marker)}"
        let removeHook = [
            "set-hook", "-gu", hookName,
        ].map(shellQuotedCommandArgument).joined(separator: " ")
        return [
            "if-shell", "-F", markerCondition,
            removeHook + " ; " + action,
            "",
        ].map(shellQuotedCommandArgument).joined(separator: " ")
    }
}
