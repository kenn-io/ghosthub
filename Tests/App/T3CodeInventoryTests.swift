import AppKit
import Combine
import CryptoKit
import Foundation
import GhosthubPersistence
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTransport
import GhosthubUI
import GhosthubWorkspace
import Testing
import WebKit
@testable import GhosthubApp

@Suite("T3 Code inventory, navigation security, and per-host endpoints")
struct T3CodeInventoryTests {
    @Test("Extracts pairing token from t3 pair output")
    func parsesPairingToken() {
        let output = """
        Pairing with host-a (http://127.0.0.1:3773).

        Pairing URL: http://127.0.0.1:3773/pair#token=TESTTOKEN123
        Token: TESTTOKEN123
        Expires: 2026-12-01T21:49:14.261Z
        """
        #expect(T3CodePairOutputParser.parseToken(from: output) == "TESTTOKEN123")
        #expect(T3CodePairOutputParser.parseToken(from: "No token here") == nil)
    }

    @Test("Derives distinct deterministic WebKit data store UUIDs per host, route, and environment")
    func perHostDataStoreIdentifiers() {
        let localA = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "local",
            routeIdentity: "shared-route",
            environmentID: "shared-env"
        )
        let localB = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "local",
            routeIdentity: "shared-route",
            environmentID: "shared-env"
        )
        let remoteA = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:host-a.example",
            routeIdentity: "shared-route",
            environmentID: "shared-env"
        )
        let remoteB = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:host-b.example",
            routeIdentity: "shared-route",
            environmentID: "shared-env"
        )

        #expect(localA == localB)
        #expect(localA != remoteA)
        #expect(remoteA != remoteB)

        // Scoped identifiers stay identical across forwarding port changes on the same
        // host + route + environment, and diverge whenever host, route, or environment changes.
        let scopedA1 = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:alias",
            routeIdentity: "route-A",
            environmentID: "env-A"
        )
        let scopedA2 = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:alias",
            routeIdentity: "route-A",
            environmentID: "env-A"
        )
        let scopedDifferentHost = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:other-alias",
            routeIdentity: "route-A",
            environmentID: "env-A"
        )
        let scopedDifferentRoute = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:alias",
            routeIdentity: "route-B",
            environmentID: "env-A"
        )
        let scopedDifferentEnv = T3CodeHostDataStoreIdentifier.uuid(
            forHostKey: "ssh:alias",
            routeIdentity: "route-A",
            environmentID: "env-B"
        )
        #expect(scopedA1 == scopedA2)
        #expect(scopedA1 != scopedDifferentHost)
        #expect(scopedA1 != scopedDifferentRoute)
        #expect(scopedA1 != scopedDifferentEnv)
        #expect(scopedDifferentRoute != scopedDifferentEnv)
    }

    @Test("Allows only loopback origins for T3 Code endpoints")
    func loopbackOriginValidation() {
        #expect(T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "http://127.0.0.1:3773")!))
        #expect(T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "http://localhost:3773")!))
        #expect(T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "http://[::1]:3773")!))
        #expect(!T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "http://192.0.2.10:3773")!))
        #expect(!T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "https://example.com")!))
        #expect(!T3CodeRuntimeProbe.isLoopbackOrigin(URL(string: "file:///tmp/index.html")!))
    }

    @Test("Parses marked runtime JSON and ignores shell profile noise")
    func parsesMarkedRuntimeProbe() {
        let stdout = """
        welcome banner
        \(T3CodeRuntimeProbe.beginMarker)
        {"version":1,"pid":4242,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773","serverVersion":"0.1.13"}
        \(T3CodeRuntimeProbe.endMarker)
        """
        let outcome = T3CodeRuntimeProbe.parseRuntimeState(status: 0, stdout: stdout, stderr: "")
        guard case let .running(state) = outcome else {
            Issue.record("Expected running state, got \(outcome)")
            return
        }
        #expect(state.pid == 4242)
        #expect(state.port == 3773)
        #expect(state.serverVersion == "0.1.13")

        #expect(
            T3CodeRuntimeProbe.parseRuntimeState(status: 10, stdout: "", stderr: "")
                == .unavailable
        )
        #expect(
            T3CodeRuntimeProbe.parseRuntimeState(status: 12, stdout: "", stderr: "")
                == .unavailable
        )

        let nonLoopback = """
        \(T3CodeRuntimeProbe.beginMarker)
        {"version":1,"pid":4242,"host":"192.0.2.10","port":3773,"origin":"http://192.0.2.10:3773"}
        \(T3CodeRuntimeProbe.endMarker)
        """
        #expect(
            T3CodeRuntimeProbe.parseRuntimeState(status: 0, stdout: nonLoopback, stderr: "")
                == .unavailable
        )
    }

    @Test("Sanitizes server versions before constructing remote runtime binary paths")
    func sanitizesVersionStrings() {
        #expect(T3CodeRuntimeProbe.sanitizedVersion("0.1.13") == "0.1.13")
        #expect(T3CodeRuntimeProbe.sanitizedVersion("0.1.14-nightly.1") == "0.1.14-nightly.1")
        #expect(T3CodeRuntimeProbe.sanitizedVersion("../evil") == nil)
        #expect(T3CodeRuntimeProbe.sanitizedVersion("0.1.13; rm -rf /") == nil)
        #expect(T3CodeRuntimeProbe.sanitizedVersion("  ") == nil)
    }

    @Test(
        "Treats terminal run statuses as not running and active run statuses as running",
        arguments: [
            ("preparing", true),
            ("queued", true),
            ("starting", true),
            ("running", true),
            ("waiting", true),
            ("idle", false),
            ("completed", false),
            ("interrupted", false),
            ("failed", false),
            ("cancelled", false),
            ("rolled_back", false),
        ]
    )
    func runStatusClassification(status: String, expectedRunning: Bool) throws {
        let payload = """
        {
          "projects": [],
          "threads": [
            {
              "id": "thread-1",
              "title": "Status check",
              "activityRunStatus": "\(status)",
              "updatedAt": "2026-12-01T12:00:00Z"
            }
          ]
        }
        """
        let parsed = try T3CodeShellParser.parse(
            data: Data(payload.utf8),
            environmentID: "env-1",
            serverOrigin: "http://127.0.0.1:3773"
        )
        #expect(parsed.count == 1)
        #expect(parsed[0].isRunning == expectedRunning)
    }

    @Test(
        "Parses full thread catalog excluding subagents and archived threads, tagging settled and imported"
    )
    func parsesAndOrdersShellThreads() throws {
        let payload = """
        {
          "projects": [
            {"id": "proj-1", "title": "project-a", "workspaceRoot": "/tmp/project-a"}
          ],
          "threads": [
            {
              "id": "import:claudeAgent:old-settled",
              "projectId": "proj-1",
              "title": "Old imported session",
              "settledAt": "2026-11-20T00:00:00Z",
              "updatedAt": "2026-11-20T00:00:00Z"
            },
            {
              "id": "subagent-1",
              "projectId": "proj-1",
              "title": "Child helper",
              "lineage": {"parentThreadId": "active-1", "relationshipToParent": "subagent"},
              "updatedAt": "2026-12-01T12:00:00Z"
            },
            {
              "id": "archived-1",
              "projectId": "proj-1",
              "title": "Archived thread",
              "archivedAt": "2026-12-01T12:00:00Z",
              "updatedAt": "2026-12-01T12:00:00Z"
            },
            {
              "id": "settled-native-1",
              "projectId": "proj-1",
              "title": "Finished PR thread",
              "activityRunStatus": "completed",
              "settledAt": "2026-12-01T10:00:00Z",
              "updatedAt": "2026-12-01T10:00:00Z",
              "pullRequests": [{"number": 42}]
            },
            {
              "id": "settled-pinned-1",
              "projectId": "proj-1",
              "title": "Pinned but settled thread",
              "pinnedAt": "2026-12-01T08:00:00Z",
              "settledAt": "2026-12-01T10:30:00Z",
              "updatedAt": "2026-12-01T10:30:00Z"
            },
            {
              "id": "active-idle-1",
              "projectId": "proj-1",
              "title": "Open PR thread",
              "activityRunStatus": "completed",
              "activeOrderKey": "b",
              "updatedAt": "2026-12-01T10:00:00Z",
              "pullRequests": [{"number": 42}]
            },
            {
              "id": "active-1",
              "projectId": "proj-1",
              "title": "Running investigation",
              "activeRunId": "run-1",
              "activityRunStatus": "running",
              "activeOrderKey": "a",
              "updatedAt": "2026-12-01T11:00:00Z"
            },
            {
              "id": "pinned-1",
              "projectId": "proj-1",
              "title": "Pinned thread",
              "pinnedAt": "2026-12-01T09:00:00Z",
              "pinOrderKey": "a",
              "pendingRuntimeRequest": {"id": "req-1"},
              "updatedAt": "2026-12-01T09:30:00Z"
            }
          ]
        }
        """

        let parsed = try T3CodeShellParser.parse(
            data: Data(payload.utf8),
            environmentID: "env-1",
            serverOrigin: "http://127.0.0.1:3773"
        )

        #expect(parsed.map(\.threadID) == [
            "pinned-1",
            "active-1",
            "active-idle-1",
            "settled-pinned-1",
            "settled-native-1",
            "import:claudeAgent:old-settled",
        ])
        #expect(parsed[0].needsApproval)
        #expect(parsed[0].isPinned)
        #expect(!parsed[0].isImported)
        #expect(parsed[0].detail == "project-a · needs input")
        #expect(parsed[1].isRunning)
        #expect(parsed[1].detail == "project-a · running")
        #expect(!parsed[2].isRunning)
        #expect(parsed[2].pullRequestCount == 1)
        #expect(!parsed[2].isSettled)
        #expect(parsed[2].detail == "project-a · 1 PR")
        #expect(parsed[4].isSettled)
        #expect(!parsed[4].isImported)
        #expect(parsed[5].isSettled)
        #expect(parsed[5].isImported)
        #expect(parsed[0].threadURL?.absoluteString == "http://127.0.0.1:3773/env-1/pinned-1")
    }

    @Test("Blocks unsafe schemes and non-click external redirects in navigation policy")
    func navigationPolicySecurity() {
        let origin = URL(string: "http://127.0.0.1:41234")!

        // Same-origin thread route is allowed; same-origin /pair triggers repair.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:41234/env-1/thread-1"),
                serverOrigin: origin,
                isMainFrame: true,
                isLinkActivated: false
            ) == .allow
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:41234/pair"),
                serverOrigin: origin,
                isMainFrame: true,
                isLinkActivated: false
            ) == .triggerRepair
        )

        // Cross-origin http(s) opens externally ONLY on user link click in main frame.
        let externalHTTPS = URL(string: "https://example.com/pull/42")!
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: externalHTTPS,
                serverOrigin: origin,
                isMainFrame: true,
                isLinkActivated: true
            ) == .openExternal(externalHTTPS)
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: externalHTTPS,
                serverOrigin: origin,
                isMainFrame: true,
                isLinkActivated: false
            ) == .cancel
        )

        // Embedded iframes stay inline and never open external browser tabs.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: externalHTTPS,
                serverOrigin: origin,
                isMainFrame: false,
                isLinkActivated: false
            ) == .allow
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "about:blank"),
                serverOrigin: origin,
                isMainFrame: false,
                isLinkActivated: false
            ) == .allow
        )

        // Non-web schemes are blocked everywhere (main frame, subframe, and popups).
        for unsafe in ["ssh://host.example", "file:///etc/passwd", "vscode://file/tmp/a"] {
            let url = URL(string: unsafe)!
            #expect(
                T3ThreadNavigationPolicy.navigationDecision(
                    targetURL: url,
                    serverOrigin: origin,
                    isMainFrame: true,
                    isLinkActivated: true
                ) == .cancel
            )
            #expect(
                T3ThreadNavigationPolicy.navigationDecision(
                    targetURL: url,
                    serverOrigin: origin,
                    isMainFrame: false,
                    isLinkActivated: true
                ) == .cancel
            )
            #expect(
                T3ThreadNavigationPolicy.popupDecision(targetURL: url) == .cancel
            )
        }

        // Subframes on a DIFFERENT loopback port must be blocked so another local
        // listener cannot receive the host's T3 session cookie, while same-origin
        // loopback and non-loopback https subframes remain allowed.
        let otherLoopback = URL(string: "http://127.0.0.1:9999/frame")!
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: otherLoopback,
                serverOrigin: origin,
                isMainFrame: false,
                isLinkActivated: false
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:41234/preview")!,
                serverOrigin: origin,
                isMainFrame: false,
                isLinkActivated: false
            ) == .allow
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: externalHTTPS,
                serverOrigin: origin,
                isMainFrame: false,
                isLinkActivated: false
            ) == .allow
        )

        // User-gesture popups (such as T3's window.open PR links) allow http(s)
        // and block non-web schemes.
        #expect(
            T3ThreadNavigationPolicy.popupDecision(targetURL: externalHTTPS)
                == .openExternal(externalHTTPS)
        )
        #expect(
            T3ThreadNavigationPolicy.isPairingURL(
                URL(string: "http://127.0.0.1:41234/pair"),
                serverOrigin: origin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.isPairingURL(
                URL(string: "https://example.com/pair"),
                serverOrigin: origin
            )
        )
    }

    @Test("Builds OpenSSH control forward and cancel commands from kwt lease arguments")
    func sshTunnelControlCommands() {
        let leaseArgs = [
            "-S", "/tmp/kwt-master.sock",
            "-o", "ControlMaster=no",
            "-o", "BatchMode=yes",
        ]
        let socket = T3CodeSSHTunnelCommand.controlSocket(in: leaseArgs)
        #expect(socket == "/tmp/kwt-master.sock")
        #expect(T3CodeSSHTunnelCommand.controlSocket(in: ["-o", "BatchMode=yes"]) == nil)

        let host = SSHHostInfo(user: "user-a", hostname: "host-a.example", port: 2222)
        let socketPath = "/tmp/gh-t3-501/abc123def456.sock"
        let forward = T3CodeSSHTunnelCommand.forwardArguments(
            controlSocket: "/tmp/kwt-master.sock",
            host: host,
            localSocketPath: socketPath,
            remoteHost: .ipv4,
            remotePort: 3773
        )
        #expect(
            forward == [
                "-F", "/dev/null",
                "-S", "/tmp/kwt-master.sock",
                "-O", "forward",
                "-p", "2222",
                "-L", "\(socketPath):127.0.0.1:3773",
                "--", "user-a@host-a.example",
            ]
        )

        let cancel = T3CodeSSHTunnelCommand.cancelArguments(
            controlSocket: "/tmp/kwt-master.sock",
            host: host,
            localSocketPath: socketPath,
            remoteHost: .ipv4,
            remotePort: 3773
        )
        #expect(
            cancel == [
                "-F", "/dev/null",
                "-S", "/tmp/kwt-master.sock",
                "-O", "cancel",
                "-p", "2222",
                "-L", "\(socketPath):127.0.0.1:3773",
                "--", "user-a@host-a.example",
            ]
        )

        // A server bound only to `::1` must be forwarded and cancelled on `::1`.
        let ipv6Spec = "\(socketPath):[::1]:3773"
        let ipv6Forward = T3CodeSSHTunnelCommand.forwardArguments(
            controlSocket: "/tmp/kwt-master.sock",
            host: host,
            localSocketPath: socketPath,
            remoteHost: .ipv6,
            remotePort: 3773
        )
        let ipv6Cancel = T3CodeSSHTunnelCommand.cancelArguments(
            controlSocket: "/tmp/kwt-master.sock",
            host: host,
            localSocketPath: socketPath,
            remoteHost: .ipv6,
            remotePort: 3773
        )
        #expect(ipv6Forward.contains(ipv6Spec))
        #expect(ipv6Cancel.contains(ipv6Spec))
    }

    @Test(
        "Lists ordinary forks and hides subagents, side chats, and workflow steps",
        arguments: [
            (
                #"{"parentThreadId":"root","relationshipToParent":"fork","rootThreadId":"root"}"#,
                true
            ),
            (
                #"{"parentThreadId":"root","relationshipToParent":"subagent","rootThreadId":"root"}"#,
                false
            ),
            (
                #"{"parentThreadId":"root","relationshipToParent":"fork","rootThreadId":"root","sideChat":true}"#,
                false
            ),
            (
                #"{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"child","workflowStep":true}"#,
                false
            ),
            (#"{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"child"}"#, true),
        ]
    )
    func listsThreadsByLineageVisibility(lineageJSON: String, expectedListed: Bool) throws {
        let payload = """
        {"threads":[
          {"id":"root","title":"Root","updatedAt":"2026-12-01T10:00:00Z"},
          {"id":"child","title":"Child","activeRunId":"run-1","lineage":\(lineageJSON),
           "updatedAt":"2026-12-01T11:00:00Z"}
        ]}
        """
        let parsed = try T3CodeShellParser.parse(
            data: Data(payload.utf8),
            environmentID: "env-1",
            serverOrigin: "http://127.0.0.1:3773"
        )
        let child = parsed.first { $0.threadID == "child" }
        #expect((child != nil) == expectedListed)
        if expectedListed {
            // A listed fork that is working must count toward Active and attention.
            #expect(child?.needsAttentionOrWorking == true)
        }
        #expect(parsed.contains { $0.threadID == "root" })
    }

    @Test(
        "Targets the loopback address the remote T3 Code server advertises",
        arguments: [
            ("http://127.0.0.1:3773", T3CodeLoopbackHost.ipv4),
            ("http://[::1]:3773", T3CodeLoopbackHost.ipv6),
            ("http://localhost:3773", T3CodeLoopbackHost.localhost),
        ]
    )
    func forwardTargetFollowsAdvertisedOrigin(origin: String, expected: T3CodeLoopbackHost) {
        let runtime = T3CodeRuntimeState(
            version: 1,
            pid: 42,
            host: nil,
            port: 3773,
            origin: origin,
            serverVersion: nil
        )
        #expect(T3CodeRuntimeProbe.forwardTarget(for: runtime) == expected)
    }

    @Test(
        "Re-appearing mid-load does not restart in-flight preparation and reload uses fresh origin"
    )
    @MainActor
    func webViewModelLoadLifecycleAndDynamicOrigin() async throws {
        let counter = LoadCallCounter()
        let hostID = UUID()
        let selection = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "ssh:host-a.example",
            title: "Test thread",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            prepareEndpoint: { _ in
                let call = counter.next()
                try await Task.sleep(for: .milliseconds(80))
                let port = 51000 + call
                return T3PreparedWebViewEndpoint(
                    origin: URL(string: "http://127.0.0.1:\(port)")!,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "ssh:host-a.example",
                        routeIdentity: "route-host-a",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )

        model.ensureLoaded()
        model.ensureLoaded()
        model.ensureLoaded()
        let firstDeadline = Date().addingTimeInterval(5.0)
        while Date() < firstDeadline, model.webView == nil || model.loadedOrigin?.port != 51001 {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(counter.count == 1)
        #expect(model.loadedOrigin?.port == 51001)
        #expect(model.webView?.configuration.preferences
            .javaScriptCanOpenWindowsAutomatically == false)

        // Explicit reload resolves a new dynamic port rather than reusing the old one.
        model.reload(forceRepair: false)
        let secondDeadline = Date().addingTimeInterval(5.0)
        while Date() < secondDeadline, model.loadedOrigin?.port != 51002 {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(counter.count == 2)
        #expect(model.loadedOrigin?.port == 51002)

        model.shutdown()
    }

    @Test("Detects client-side SPA history.replaceState(/pair) and triggers automatic repair")
    @MainActor
    func detectsClientSideSpaPairRedirect() async throws {
        // Serve a tiny local loopback page that mimics TanStack Router's
        // client-side `history.replaceState(null, "", "/pair")` on first load.
        let server = try LocalSPATestServer()
        defer { server.stop() }

        let repairFlags = RepairFlagRecorder()
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "spa-test-\(UUID().uuidString)",
            title: "SPA test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            prepareEndpoint: { forceRepair in
                repairFlags.record(forceRepair)
                return T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "spa-test",
                        routeIdentity: "route-spa-test",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()

        let deadline = Date().addingTimeInterval(8)
        while Date() < deadline {
            if repairFlags.snapshot.count >= 2, model.loadState == .ready {
                break
            }
            try await Task.sleep(for: .milliseconds(50))
        }

        #expect(repairFlags.snapshot == [false, true])
        #expect(model.loadState == .ready)
    }

    @Test("Percent-encodes colon-delimited imported thread IDs in thread URL")
    func encodesSpecialThreadIDCharacters() {
        let thread = T3ThreadSummary(
            environmentID: "env-1",
            threadID: "import:claudeAgent:abc-123",
            title: "Imported",
            serverOrigin: "http://127.0.0.1:3773"
        )
        #expect(
            thread.threadURL?.absoluteString
                == "http://127.0.0.1:3773/env-1/import%3AclaudeAgent%3Aabc-123"
        )
    }

    @Test("Persists per-host session cookies with 0600 permissions and isolates concurrent hosts")
    func sessionCookieStorePersistenceAndIsolation() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-t3-cookie-unit-\(UUID().uuidString)",
                isDirectory: true
            )
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let store = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )

        let future = Date().addingTimeInterval(3600)
        // Save 4 hosts concurrently to verify actor serialization preserves every entry.
        try await withThrowingTaskGroup(of: Void.self) { group in
            for idx in 1 ... 4 {
                let cookie = try #require(HTTPCookie(properties: [
                    .name: "t3_session_3773_same",
                    .value: "token-host-\(idx)",
                    .domain: "127.0.0.1",
                    .path: "/",
                    .expires: future,
                ]))
                group.addTask {
                    await store.saveCookie(
                        cookie,
                        forHostKey: "ssh:host-\(idx).example",
                        routeIdentity: "route-\(idx)",
                        environmentID: "env-\(idx)"
                    )
                }
            }
            try await group.waitForAll()
        }

        let attrs = try FileManager.default.attributesOfItem(
            atPath: tempDir.appendingPathComponent("t3-sessions.json").path
        )
        #expect((attrs[.posixPermissions] as? NSNumber)?.intValue == 0o600)

        // Loading against new ephemeral tunnel ports preserves every host's cookie
        // when verified route and environment ownership match.
        for idx in 1 ... 4 {
            let loaded = await store.loadCookie(
                forHostKey: "ssh:host-\(idx).example",
                originURL: URL(string: "http://127.0.0.1:\(54000 + idx)")!,
                expectedRouteIdentity: "route-\(idx)",
                expectedEnvironmentID: "env-\(idx)"
            )
            #expect(loaded?.value == "token-host-\(idx)")
            // Mismatched route or environment ownership is rejected.
            #expect(
                await store.loadCookie(
                    forHostKey: "ssh:host-\(idx).example",
                    originURL: URL(string: "http://127.0.0.1:\(54000 + idx)")!,
                    expectedRouteIdentity: "route-other",
                    expectedEnvironmentID: "env-\(idx)"
                ) == nil
            )
            #expect(
                await store.loadCookie(
                    forHostKey: "ssh:host-\(idx).example",
                    originURL: URL(string: "http://127.0.0.1:\(54000 + idx)")!,
                    expectedRouteIdentity: "route-\(idx)",
                    expectedEnvironmentID: "env-other"
                ) == nil
            )
        }

        // Expired cookies are ignored.
        let expired = try #require(HTTPCookie(properties: [
            .name: "t3_session_3773_same",
            .value: "stale",
            .domain: "127.0.0.1",
            .path: "/",
            .expires: Date().addingTimeInterval(-60),
        ]))
        await store.saveCookie(
            expired,
            forHostKey: "ssh:host-1.example",
            routeIdentity: "route-1",
            environmentID: "env-1"
        )
        #expect(
            await store.loadCookie(
                forHostKey: "ssh:host-1.example",
                originURL: URL(string: "http://127.0.0.1:54111")!,
                expectedRouteIdentity: "route-1",
                expectedEnvironmentID: "env-1"
            ) == nil
        )
    }

    @Test("Sidebar, titlebar, and restoration handle T3 Code threads")
    func sidebarTitlebarAndRestorationIntegration() {
        let hostID = UUID()
        let thread = T3ThreadSummary(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Fix sidebar layout",
            projectName: "project-a",
            serverOrigin: "http://127.0.0.1:3773",
            isPinned: true,
            pullRequestCount: 1
        )
        let host = HostSummary(
            id: hostID,
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS,
            t3Threads: [thread]
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let selection = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-1"
        )

        let sections = WorkspaceSidebarModel.sections(in: snapshot)
        #expect(sections.count == 1)
        let t3Rows = sections[0].sessionRows(for: .t3Thread)
        #expect(t3Rows.count == 1)
        #expect(t3Rows[0].title == "Fix sidebar layout")
        #expect(t3Rows[0].sessionBackend == .t3Thread)
        #expect(t3Rows[0].sessionDetail == "project-a · 1 PR · pinned")

        let titlebar = SessionTitlebarPresentation.resolve(
            activeTmuxSession: nil,
            activeHerdrSession: nil,
            activeZellijSession: nil,
            activeBackendTerminal: nil,
            activeT3Thread: selection,
            in: snapshot
        )
        #expect(titlebar?.title == "Fix sidebar layout · Local Mac")
        #expect(titlebar?.icon == .t3Thread)

        let captured = WorkspaceWindowState.capture(
            windowID: UUID(),
            selection: WorkspaceSelection(selectedHostID: hostID),
            activeTmux: nil,
            activeT3Thread: selection,
            snapshot: snapshot
        )
        #expect(captured.t3Thread?.threadID == "thread-1")

        let pending = WorkspaceWindowRestorationResolver.resolve(
            captured,
            in: snapshot,
            t3ThreadFreshHostIDs: []
        )
        if case .pending = pending {} else {
            Issue.record("Expected pending restoration before fresh T3 discovery")
        }

        let ready = WorkspaceWindowRestorationResolver.resolve(
            captured,
            in: snapshot,
            t3ThreadFreshHostIDs: [hostID]
        )
        #expect(
            ready == .ready(
                selection: WorkspaceSelection(selectedHostID: hostID),
                presentation: .t3Thread(selection)
            )
        )
    }

    @Test("Persists watched T3 threads with 0600 permissions and preserves offline rows")
    func watchlistStorePersistenceAndOfflineProjection() throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-watchlist-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let fileURL = dir.appendingPathComponent("t3-watchlist.json")
        let store = T3CodeWatchlistStore(fileURL: fileURL)

        let entry = WatchedT3Thread(
            hostKey: "remote-box",
            environmentID: "env-remote",
            threadID: "thread-99",
            title: "Build pipeline investigation",
            projectName: "acme-app",
            branch: "fix/ci"
        )
        store.watch(entry)
        store.flush()

        let attrs = try FileManager.default.attributesOfItem(atPath: fileURL.path)
        let perms = (attrs[.posixPermissions] as? NSNumber)?.intValue
        #expect(perms == 0o600)

        let reloaded = T3CodeWatchlistStore(fileURL: fileURL)
        #expect(reloaded.allWatched().count == 1)
        #expect(reloaded.allWatched()[0].threadID == "thread-99")

        let offlineRow = reloaded.allWatched()[0].sidebarSummary(
            liveMatch: nil,
            hostIsOnline: false
        )
        #expect(offlineRow.isOffline)
        #expect(offlineRow.detail == "acme-app · offline")

        let liveSettled = T3ThreadSummary(
            environmentID: "env-remote",
            threadID: "thread-99",
            title: "Build pipeline fixed",
            projectName: "acme-app",
            serverOrigin: "http://127.0.0.1:50123",
            isSettled: true,
            pullRequestCount: 1
        )
        reloaded.refreshMetadata(forHostKey: "remote-box", from: [liveSettled])
        #expect(reloaded.allWatched()[0].title == "Build pipeline fixed")
        let onlineRow = reloaded.allWatched()[0].sidebarSummary(
            liveMatch: liveSettled,
            hostIsOnline: true
        )
        #expect(!onlineRow.isOffline)
        #expect(onlineRow.isSettled)
        #expect(onlineRow.detail == "acme-app · 1 PR · settled")

        reloaded.remove(
            hostKey: "remote-box",
            environmentID: "env-remote",
            threadID: "thread-99"
        )
        reloaded.flush()
        #expect(T3CodeWatchlistStore(fileURL: fileURL).allWatched().isEmpty)
    }

    @Test(
        "Finder merges cross-host threads, hides bulk imports by default, and merges server search hits"
    )
    func finderRankingAndServerSearchMerge() {
        let localHostID = UUID()
        let remoteHostID = UUID()

        let localCatalog = T3ThreadFinderModel.HostCatalog(
            hostID: localHostID,
            hostKey: "local",
            hostName: "laptop",
            threads: [
                T3ThreadSummary(
                    environmentID: "env-local",
                    threadID: "t-settled-native",
                    title: "Fix release script",
                    projectName: "app",
                    serverOrigin: "http://127.0.0.1:3773",
                    isSettled: true,
                    updatedAt: "2026-12-01T12:00:00Z",
                    isImported: false
                ),
                T3ThreadSummary(
                    environmentID: "env-local",
                    threadID: "import:claude:noise",
                    title: "Imported history session",
                    projectName: "app",
                    serverOrigin: "http://127.0.0.1:3773",
                    isSettled: true,
                    updatedAt: "2026-12-01T13:00:00Z",
                    isImported: true
                ),
            ],
            isOnline: true
        )
        let remoteCatalog = T3ThreadFinderModel.HostCatalog(
            hostID: remoteHostID,
            hostKey: "remote-a",
            hostName: "build-box",
            threads: [
                T3ThreadSummary(
                    environmentID: "env-remote",
                    threadID: "t-approval",
                    title: "Deploy staging",
                    projectName: "infra",
                    serverOrigin: "http://127.0.0.1:41000",
                    needsApproval: true,
                    updatedAt: "2026-12-01T11:00:00Z"
                ),
                T3ThreadSummary(
                    environmentID: "env-remote",
                    threadID: "t-working",
                    title: "Refactor parser",
                    projectName: "core",
                    serverOrigin: "http://127.0.0.1:41000",
                    isRunning: true,
                    updatedAt: "2026-12-01T11:30:00Z"
                ),
            ],
            isOnline: true
        )

        let watched = [
            WatchedT3Thread(
                hostKey: "remote-a",
                environmentID: "env-remote",
                threadID: "t-working",
                title: "Refactor parser"
            ),
        ]

        let defaultItems = T3ThreadFinderModel.items(
            catalogs: [localCatalog, remoteCatalog],
            watched: watched,
            query: ""
        )
        #expect(defaultItems.map(\.thread.threadID) == [
            "t-approval",
            "t-working",
            "t-settled-native",
        ])
        #expect(defaultItems[0].section == .active)
        #expect(defaultItems[1].isWatched)
        #expect(defaultItems[2].section == .recent)

        #expect(T3ThreadFinderModel.unwatchedAttentionCount(
            catalogs: [localCatalog, remoteCatalog],
            watched: watched
        ) == 1)

        let importMatches = T3ThreadFinderModel.items(
            catalogs: [localCatalog, remoteCatalog],
            watched: watched,
            query: "imported history"
        )
        #expect(importMatches.map(\.thread.threadID) == ["import:claude:noise"])

        let serverHits = [
            T3ServerSearchHit(
                hostID: localHostID,
                hostKey: "local",
                hostName: "laptop",
                environmentID: "env-local",
                threadID: "t-settled-native",
                snippet: "...updated release checklist...",
                quality: 0.9,
                hits: 2
            ),
            T3ServerSearchHit(
                hostID: remoteHostID,
                hostKey: "remote-a",
                hostName: "build-box",
                environmentID: "env-remote",
                threadID: "t-older-body-hit",
                title: "Older migration thread",
                projectName: "core",
                snippet: "...release checklist ran cleanly...",
                quality: 0.8,
                hits: 1
            ),
        ]
        let merged = T3ThreadFinderModel.items(
            catalogs: [localCatalog, remoteCatalog],
            watched: watched,
            query: "release",
            serverHits: serverHits
        )
        #expect(merged.map(\.thread.threadID) == ["t-settled-native", "t-older-body-hit"])
        #expect(merged[0].matchSnippet == "...updated release checklist...")
        #expect(merged[1].matchSnippet == "...release checklist ran cleanly...")
    }

    @Test("Encodes and decodes T3 orchestration.searchThreads WebSocket RPC frames")
    func encodesAndDecodesSearchRPC() throws {
        let wsURL = try #require(
            T3CodeSearchRPC.webSocketURL(forOrigin: URL(string: "http://127.0.0.1:41234")!)
        )
        #expect(wsURL.absoluteString == "ws://127.0.0.1:41234/ws?orchestrationProtocol=2")

        let encoded = try #require(
            T3CodeSearchRPC.encodeSearchRequest(requestID: "req-42", query: "usage", limit: 10)
        )
        #expect(encoded.contains("\"orchestration.searchThreads\""))
        #expect(encoded.contains("\"req-42\""))

        let hostID = UUID()
        let responseJSON = """
        {
          "_tag": "Exit",
          "requestId": "req-42",
          "exit": {
            "_tag": "Success",
            "value": {
              "matches": [
                {
                  "threadId": "thread-1",
                  "projectId": "proj-1",
                  "snippet": "...usage pane is slow...",
                  "messageCreatedAt": "2026-12-01T10:00:00Z",
                  "quality": 1.0,
                  "hits": 3
                }
              ],
              "threads": [
                {"id": "thread-1", "projectId": "proj-1", "title": "Usage pane investigation"}
              ]
            }
          }
        }
        """

        #expect(T3CodeSearchRPC.decodeSearchResponse(
            data: Data(responseJSON.utf8),
            expectedRequestID: "other-req",
            hostID: hostID,
            hostKey: "local",
            hostName: "laptop",
            environmentID: "env-1"
        ) == nil)

        let decoded = try #require(T3CodeSearchRPC.decodeSearchResponse(
            data: Data(responseJSON.utf8),
            expectedRequestID: "req-42",
            hostID: hostID,
            hostKey: "local",
            hostName: "laptop",
            environmentID: "env-1",
            projectNamesByID: ["proj-1": "project-a"]
        ))
        guard case let .success(hits) = decoded else {
            Issue.record("Expected .success response, got \(decoded)")
            return
        }
        #expect(hits.count == 1)
        #expect(hits[0].threadID == "thread-1")
        #expect(hits[0].title == "Usage pane investigation")
        #expect(hits[0].projectName == "project-a")
        #expect(hits[0].snippet == "...usage pane is slow...")

        let failureJSON = """
        {
          "_tag": "Exit",
          "requestId": "req-42",
          "exit": { "_tag": "Failure", "cause": { "_tag": "Fail", "error": "search unavailable" } }
        }
        """
        #expect(T3CodeSearchRPC.decodeSearchResponse(
            data: Data(failureJSON.utf8),
            expectedRequestID: "req-42",
            hostID: hostID,
            hostKey: "local",
            hostName: "laptop",
            environmentID: "env-1"
        ) == .failure)

        let missingValueJSON = """
        {
          "_tag": "Exit",
          "requestId": "req-42",
          "exit": { "_tag": "Success" }
        }
        """
        #expect(T3CodeSearchRPC.decodeSearchResponse(
            data: Data(missingValueJSON.utf8),
            expectedRequestID: "req-42",
            hostID: hostID,
            hostKey: "local",
            hostName: "laptop",
            environmentID: "env-1"
        ) == .failure)
    }

    @Test("Automatically reloads open webview when host tunnel origin changes")
    @MainActor
    func webViewReconcilesChangedTunnelOrigin() async throws {
        let serverA = try LocalSPATestServer(mode: .normalSPA)
        defer { serverA.stop() }
        let serverB = try LocalSPATestServer(mode: .normalSPA)
        defer { serverB.stop() }

        let hostID = UUID()
        let selection = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let callCounter = LoadCallCounter()
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "remote-reconnect",
            title: "Reconnect Thread",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            let attempt = callCounter.next()
            let origin = attempt == 1 ? serverA.origin : serverB.origin
            return T3PreparedWebViewEndpoint(
                origin: origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "remote-reconnect",
                    routeIdentity: "route-remote-reconnect",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let readyA = Date().addingTimeInterval(10.0)
        while Date() < readyA, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        #expect(callCounter.count == 1)
        #expect(model.loadedOrigin == serverA.origin)
        #expect(
            model.webView?.url
                == T3ThreadSummary.threadURL(
                    origin: serverA.origin,
                    environmentID: "env-1",
                    threadID: "thread-1"
                )
        )
        #expect(serverA.totalRequests >= 1)

        model.reconcileServerOrigin(serverA.origin)
        try await Task.sleep(for: .milliseconds(50))
        #expect(callCounter.count == 1)

        model.reconcileServerOrigin(serverB.origin)
        let readyB = Date().addingTimeInterval(10.0)
        while Date() < readyB, model.loadedOrigin != serverB.origin || model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        #expect(callCounter.count == 2)
        #expect(model.loadedOrigin == serverB.origin)
        #expect(
            model.webView?.url
                == T3ThreadSummary.threadURL(
                    origin: serverB.origin,
                    environmentID: "env-1",
                    threadID: "thread-1"
                )
        )
        #expect(serverB.totalRequests >= 1)
    }

    @Test(
        "Navigates between threads on the same host via history.pushState without reloading the SPA"
    )
    @MainActor
    func navigatesSameHostThreadsWithoutSPAReload() async throws {
        let server = try LocalSPATestServer(redirectFirstRequestToPair: false)
        defer { server.stop() }

        let hostID = UUID()
        let threadA = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-a"
        )
        let threadB = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-b"
        )

        let prepareCounter = LoadCallCounter()
        let model = T3ThreadWebViewModel(
            selection: threadA,
            hostKey: "spa-nav-\(UUID().uuidString)",
            title: "Thread A",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            _ = prepareCounter.next()
            return T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "spa-nav-test",
                    routeIdentity: "route-spa-nav",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(4.0)
        while Date() < readyDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        #expect(prepareCounter.count == 1)
        #expect(server.totalRequests == 1)

        // Switching to thread B on the same host pushes the route client-side
        // without calling prepareEndpoint or requesting a new HTML document.
        model.navigate(to: threadB, title: "Thread B")
        let navDeadline = Date().addingTimeInterval(2.0)
        while Date() < navDeadline, model.webView?.url?.path != "/env-1/thread-b" {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.selection == threadB)
        #expect(model.title == "Thread B")
        #expect(model.webView?.url?.path == "/env-1/thread-b")
        let renderedPath = try await model.webView?.evaluateJavaScript(
            "document.querySelector('main')?.textContent"
        ) as? String
        #expect(renderedPath == "/env-1/thread-b")
        #expect(prepareCounter.count == 1)
        #expect(server.totalRequests == 1)
    }

    @Test(
        "Reads a thread route only for the pane's own environment and origin",
        arguments: [
            ("http://127.0.0.1:3773/env-1/thread-b", "thread-b"),
            ("http://127.0.0.1:3773/env-1/import%3AclaudeAgent%3Aabc", "import:claudeAgent:abc"),
            ("http://127.0.0.1:3773/settings/general", String?.none),
            ("http://127.0.0.1:3773/pair", String?.none),
            ("http://127.0.0.1:3773/env-2/thread-b", String?.none),
            ("http://127.0.0.1:3773/env-1/thread-b/extra", String?.none),
            ("http://127.0.0.1:4000/env-1/thread-b", String?.none),
        ]
    )
    func readsThreadRouteForOwnEnvironment(url: String, expectedThreadID: String?) {
        let threadID = T3ThreadNavigationPolicy.threadID(
            inRouteURL: URL(string: url),
            serverOrigin: URL(string: "http://127.0.0.1:3773"),
            environmentID: "env-1"
        )
        #expect(threadID == expectedThreadID)
    }

    @Test("Reports a thread change made inside T3 Code but not Ghosthub's own thread switches")
    @MainActor
    func reportsInPageThreadNavigation() async throws {
        let server = try LocalSPATestServer(redirectFirstRequestToPair: false)
        defer { server.stop() }

        let hostID = UUID()
        let threadA = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-a"
        )
        let threadB = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-b"
        )
        let threadC = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-1",
            threadID: "thread-c"
        )

        let model = T3ThreadWebViewModel(
            selection: threadA,
            hostKey: "in-page-nav-\(UUID().uuidString)",
            title: "Thread A",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "in-page-nav",
                    routeIdentity: "route-in-page-nav",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }
        var reported: [WorkspaceT3ThreadSelection] = []
        model.onInPageThreadNavigation = { reported.append($0) }

        model.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(4.0)
        while Date() < readyDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)

        // Ghosthub switches to thread B itself: nothing to report.
        model.navigate(to: threadB, title: "Thread B")
        let switchDeadline = Date().addingTimeInterval(2.0)
        while Date() < switchDeadline, model.webView?.url?.path != "/env-1/thread-b" {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.webView?.url?.path == "/env-1/thread-b")

        // T3 Code's own interface opens thread C, then a settings page.
        _ = try await model.webView?.evaluateJavaScript(
            "history.pushState({}, '', '/env-1/thread-c'); true"
        )
        let followDeadline = Date().addingTimeInterval(2.0)
        while Date() < followDeadline, model.selection != threadC {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.selection == threadC)

        _ = try await model.webView?.evaluateJavaScript(
            "history.pushState({}, '', '/settings/general'); true"
        )
        let settingsDeadline = Date().addingTimeInterval(2.0)
        while Date() < settingsDeadline, model.webView?.url?.path != "/settings/general" {
            try await Task.sleep(for: .milliseconds(20))
        }
        // Let the URL observation for the settings route deliver.
        try await Task.sleep(for: .milliseconds(100))

        #expect(reported == [threadC])
        #expect(model.selection == threadC)
    }

    @Test(
        "Closing a thread that T3 Code navigated to removes that thread's watch, not the original's"
    )
    @MainActor
    func closingAfterInPageNavigationRemovesTheThreadOnScreen() async throws {
        let server = try LocalSPATestServer(redirectFirstRequestToPair: false)
        defer { server.stop() }
        let environment = try setupHostEnvironment()
        let scene = try makeModel(
            database: environment.database,
            localHostID: environment.host.id,
            snapshot: environment.snapshot,
            t3WebViewModelFactory: { selection, hostKey, _, title in
                T3ThreadWebViewModel(
                    selection: selection,
                    hostKey: hostKey,
                    title: title,
                    websiteDataStoreProvider: { _ in .nonPersistent() }
                ) { _ in
                    T3PreparedWebViewEndpoint(
                        origin: server.origin,
                        dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                            forHostKey: "scene-in-page-nav",
                            routeIdentity: "route-scene-in-page-nav",
                            environmentID: "env-1"
                        ),
                        environmentID: "env-1"
                    )
                }
            }
        )
        let threadA = WorkspaceT3ThreadSelection(
            hostID: environment.host.id,
            environmentID: "env-1",
            threadID: "thread-a"
        )
        let threadB = WorkspaceT3ThreadSelection(
            hostID: environment.host.id,
            environmentID: "env-1",
            threadID: "thread-b"
        )

        scene.openT3Thread(threadA)
        let readyDeadline = Date().addingTimeInterval(4.0)
        while Date() < readyDeadline, scene.t3ThreadWebViewModel?.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(scene.t3ThreadWebViewModel?.loadState == .ready)

        _ = try await scene.t3ThreadWebViewModel?.webView?.evaluateJavaScript(
            "history.pushState({}, '', '/env-1/thread-b'); true"
        )
        let followDeadline = Date().addingTimeInterval(2.0)
        while Date() < followDeadline, scene.activeT3ThreadSelection != threadB {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(scene.activeT3ThreadSelection == threadB)
        #expect(Set(scene.watchedT3Threads.map(\.threadID)) == ["thread-a", "thread-b"])

        #expect(scene.closeAndRemoveActiveT3Thread())
        #expect(scene.watchedT3Threads.map(\.threadID) == ["thread-a"])
        #expect(scene.activeT3ThreadSelection == nil)
        await scene.shutdown()
    }

    @Test(
        "Seeds T3 appearance at document start and live-updates open webviews without SPA reload"
    )
    @MainActor
    func injectsAndLiveUpdatesT3AppearanceWithoutSPAReload() async throws {
        let server = try LocalSPATestServer(redirectFirstRequestToPair: false)
        defer { server.stop() }

        let initialPayload = T3ResolvedAppearancePayload(
            appearanceMode: "dark",
            clientSettingsPatchJSON: #"{"chatWidth":"full","fontSizeInterface":15}"#
        )
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-appearance"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "appearance-test-\(UUID().uuidString)",
            title: "Appearance Thread",
            appearancePayloadProvider: { initialPayload },
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "appearance-test",
                    routeIdentity: "route-appearance-test",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(4.0)
        while Date() < readyDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        let initialState = try await webView.evaluateJavaScript(
            """
            (() => {
              const boot = window.__bootAppearance || {};
              const s = JSON.parse(localStorage.getItem("t3code:client-settings:v1") || "{}");
              window.__ghosthubStorageKeys = [];
              window.addEventListener("storage", (e) => {
                window.__ghosthubStorageKeys.push(e.key);
              });
              // Preserve an unrelated key inside client-settings to prove merge semantics.
              localStorage.setItem("t3code:client-settings:v1", JSON.stringify({ ...s, customKeep: "yes" }));
              return {
                bootChatWidth: boot.chatWidth,
                bootFontSizeInterface: boot.fontSizeInterface,
                bootMode: boot.mode,
                bootFollowSystem: boot.followSystem,
                chatWidth: s.chatWidth,
                fontSizeInterface: s.fontSizeInterface,
                mode: localStorage.getItem("t3code:theme-appearance-mode"),
                followSystem: localStorage.getItem("t3code:theme-follow-system")
              };
            })();
            """
        ) as? [String: Any]
        // Assert values captured by the page's very first <head> script, proving
        // `.atDocumentStart` ran before page scripts booted.
        #expect(initialState?["bootChatWidth"] as? String == "full")
        #expect(initialState?["bootFontSizeInterface"] as? Int == 15)
        #expect(initialState?["bootMode"] as? String == "dark")
        #expect(initialState?["bootFollowSystem"] as? String == "false")
        #expect(initialState?["chatWidth"] as? String == "full")
        #expect(initialState?["fontSizeInterface"] as? Int == 15)
        #expect(initialState?["mode"] as? String == "dark")
        #expect(initialState?["followSystem"] as? String == "false")

        let updatedPayload = T3ResolvedAppearancePayload(
            appearanceMode: "light",
            clientSettingsPatchJSON: #"{"chatWidth":"wide","fontSizeInterface":17}"#
        )
        model.applyAppearance(updatedPayload)
        try await Task.sleep(for: .milliseconds(80))

        let updatedState = try await webView.evaluateJavaScript(
            """
            (() => {
              const s = JSON.parse(localStorage.getItem("t3code:client-settings:v1") || "{}");
              return {
                chatWidth: s.chatWidth,
                fontSizeInterface: s.fontSizeInterface,
                customKeep: s.customKeep,
                mode: localStorage.getItem("t3code:theme-appearance-mode"),
                events: window.__ghosthubStorageKeys
              };
            })();
            """
        ) as? [String: Any]
        #expect(updatedState?["chatWidth"] as? String == "wide")
        #expect(updatedState?["fontSizeInterface"] as? Int == 17)
        #expect(updatedState?["customKeep"] as? String == "yes")
        #expect(updatedState?["mode"] as? String == "light")
        let events = try #require(updatedState?["events"] as? [String])
        #expect(events.contains("t3code:client-settings:v1"))
        #expect(events.contains("t3code:theme-appearance-mode"))
        #expect(server.totalRequests == 1)
    }

    @Test(
        "Reserves Ghosthub app/window/sidebar shortcuts in T3 webview while keeping editing and T3-native shortcuts"
    )
    @MainActor
    func routesGhosthubShortcutsPastT3WebView() throws {
        let defaults = ApplicationShortcutCatalog.compiledDefaults

        // Ghosthub window, tab, sidebar, and Command Palette shortcuts must yield to AppKit.
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "b", keyCode: 11, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "n", keyCode: 45, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "t", keyCode: 17, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "w", keyCode: 13, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: ",", keyCode: 43, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command, .shift], chars: "p", keyCode: 35, shortcuts: defaults
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "1", keyCode: 18, shortcuts: defaults
        ))

        // Text editing and T3-native shortcuts must stay inside T3 Code.
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "c", keyCode: 8, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "v", keyCode: 9, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "z", keyCode: 6, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "a", keyCode: 0, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "d", keyCode: 2, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "j", keyCode: 38, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "k", keyCode: 40, shortcuts: defaults
        ))
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "f", keyCode: 3, shortcuts: defaults
        ))

        // Rebinding Toggle Sidebar releases Cmd-B to T3 and reserves the new shortcut.
        let customBinding = try ApplicationKeyBinding(parsing: "cmd+opt+b")
        let rebound = try ApplicationShortcutCatalog.resolve(
            overrides: [.toggleSidebar: .binding(customBinding)]
        )
        #expect(!T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command], chars: "b", keyCode: 11, shortcuts: rebound
        ))
        #expect(T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: [.command, .option], chars: "b", keyCode: 11, shortcuts: rebound
        ))

        // Host both a plain WKWebView (control) and T3ThreadWKWebView in a real
        // NSWindow with keyboard focus and window-bound NSEvents to prove
        // ordinary WebKit handling captures Cmd-B/Cmd-N while T3ThreadWKWebView
        // yields them to AppKit's main menu.
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        defer {
            window.contentView = nil
            window.orderOut(nil)
            window.close()
        }

        func makeKeyEvent(_ chars: String, keyCode: UInt16) throws -> NSEvent {
            try #require(NSEvent.keyEvent(
                with: .keyDown,
                location: NSPoint(x: 10, y: 10),
                modifierFlags: [.command],
                timestamp: 0,
                windowNumber: window.windowNumber,
                context: nil,
                characters: chars,
                charactersIgnoringModifiers: chars,
                isARepeat: false,
                keyCode: keyCode
            ))
        }

        let cmdB = try makeKeyEvent("b", keyCode: 11)
        let cmdN = try makeKeyEvent("n", keyCode: 45)

        let plainConfig = WKWebViewConfiguration()
        plainConfig.websiteDataStore = .nonPersistent()
        let plainWebView = WKWebView(
            frame: window.contentView?.bounds ?? .zero,
            configuration: plainConfig
        )
        window.contentView = plainWebView
        #expect(window.makeFirstResponder(plainWebView))
        #expect(plainWebView.performKeyEquivalent(with: cmdB) == true)
        #expect(plainWebView.performKeyEquivalent(with: cmdN) == true)

        let t3Config = WKWebViewConfiguration()
        t3Config.websiteDataStore = .nonPersistent()
        let webView = T3ThreadWKWebView(
            frame: window.contentView?.bounds ?? .zero,
            configuration: t3Config,
            shortcutsProvider: { defaults }
        )
        window.contentView = webView
        #expect(window.makeFirstResponder(webView))
        #expect(webView.performKeyEquivalent(with: cmdB) == false)
        #expect(webView.performKeyEquivalent(with: cmdN) == false)
    }

    @Test("Keeps local Mac key disjoint from an SSH host alias literally named local")
    func keepsLocalAndSSHAliasNamedLocalDisjoint() {
        let localHost = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let sshHostNamedLocal = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "local",
            kind: .remote,
            platform: .linux,
            sshDestination: "local"
        )
        #expect(T3CodeHostKey.key(for: localHost) == "local")
        #expect(T3CodeHostKey.key(for: sshHostNamedLocal) == "ssh:local")
        #expect(
            T3CodeHostDataStoreIdentifier.uuid(
                forHostKey: T3CodeHostKey.key(for: localHost),
                routeIdentity: "shared-route",
                environmentID: "shared-env"
            )
                != T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: T3CodeHostKey.key(for: sshHostNamedLocal),
                    routeIdentity: "shared-route",
                    environmentID: "shared-env"
                )
        )
    }

    @Test("Stops automatic pairing repair after one retry when delayed /pair redirect repeats")
    @MainActor
    func capsDelayedPostFinishPairRedirectLoop() async throws {
        let server = try LocalSPATestServer(mode: .alwaysDelayedRedirectToPair)
        defer { server.stop() }

        let repairFlags = RepairFlagRecorder()
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-loop"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "delayed-pair-\(UUID().uuidString)",
            title: "Loop test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            prepareEndpoint: { _, forceRePair in
                repairFlags.record(forceRePair)
                return T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "loop",
                        routeIdentity: "route-loop",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let deadline = Date().addingTimeInterval(5.0)
        while Date() < deadline {
            if case .failed = model.loadState {
                break
            }
            try await Task.sleep(for: .milliseconds(40))
        }

        // Initial load (false) + exactly one automatic re-pair (true), then fails closed.
        #expect(repairFlags.snapshot == [false, true])
        if case let .failed(message) = model.loadState {
            #expect(message.contains("expired"))
        } else {
            Issue
                .record(
                    "Expected failed loadState after repeated delayed /pair redirects, got \(model.loadState)"
                )
        }
    }

    @Test(
        "Rejects a saved watch when the host's T3 environment ID changed and retries failed panes on recovery"
    )
    @MainActor
    func rejectsMismatchedEnvironmentAndRetriesFailedPaneOnRecovery() async throws {
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-old",
            threadID: "thread-1"
        )
        let mismatchModel = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "env-mismatch-\(UUID().uuidString)",
            title: "Old Env Thread",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            T3PreparedWebViewEndpoint(
                origin: URL(string: "http://127.0.0.1:45100")!,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "mismatch",
                    routeIdentity: "route-mismatch",
                    environmentID: "env-new"
                ),
                environmentID: "env-new"
            )
        }
        defer { mismatchModel.shutdown() }

        mismatchModel.ensureLoaded()
        let mismatchDeadline = Date().addingTimeInterval(2.0)
        while Date() < mismatchDeadline, mismatchModel.loadState == .loading {
            try await Task.sleep(for: .milliseconds(10))
        }
        if case let .failed(message) = mismatchModel.loadState {
            #expect(message.contains("environment changed"))
        } else {
            Issue.record("Expected environment-change failure, got \(mismatchModel.loadState)")
        }

        // A pane whose initial load failed while offline (loadedOrigin == nil)
        // must automatically retry once reconcileServerOrigin reports a live origin.
        let attempts = LoadCallCounter()
        let recoveryModel = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "offline-recovery-\(UUID().uuidString)",
            title: "Offline Thread",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            let attempt = attempts.next()
            if attempt == 1 {
                throw T3CodeEndpointError.serverUnavailable
            }
            return T3PreparedWebViewEndpoint(
                origin: URL(string: "http://127.0.0.1:45200")!,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "recovery",
                    routeIdentity: "route-recovery",
                    environmentID: "env-old"
                ),
                environmentID: "env-old"
            )
        }
        defer { recoveryModel.shutdown() }

        recoveryModel.ensureLoaded()
        let firstAttemptDeadline = Date().addingTimeInterval(2.0)
        while Date() < firstAttemptDeadline, recoveryModel.loadState == .loading {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(attempts.count == 1)
        #expect(recoveryModel.loadedOrigin == nil)

        recoveryModel.reconcileServerOrigin(URL(string: "http://127.0.0.1:45200")!)
        let secondAttemptDeadline = Date().addingTimeInterval(2.0)
        while Date() < secondAttemptDeadline,
              attempts.count < 2 || recoveryModel.loadedOrigin == nil {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(attempts.count == 2)
        #expect(recoveryModel.loadedOrigin?.absoluteString == "http://127.0.0.1:45200")
    }

    @Test("Marks cached threads offline in Thread Finder when their host is offline")
    func marksOfflineHostCachedThreadsOfflineInFinder() {
        let hostID = UUID()
        let cachedRunning = T3ThreadSummary(
            environmentID: "env-remote",
            threadID: "t-running",
            title: "Long build migration",
            projectName: "core",
            serverOrigin: "http://127.0.0.1:41001",
            isRunning: true,
            needsApproval: true,
            updatedAt: "2026-12-02T12:00:00Z"
        )
        let offlineCatalog = T3ThreadFinderModel.HostCatalog(
            hostID: hostID,
            hostKey: "ssh:build-box",
            hostName: "build-box",
            threads: [cachedRunning],
            isOnline: false
        )
        let watched = [
            WatchedT3Thread(
                hostKey: "ssh:build-box",
                environmentID: "env-remote",
                threadID: "t-running",
                title: "Long build migration",
                projectName: "core",
                lastOpenedAt: Date()
            ),
        ]

        let defaultItems = T3ThreadFinderModel.items(
            catalogs: [offlineCatalog],
            watched: watched,
            query: ""
        )
        #expect(defaultItems.count == 1)
        #expect(defaultItems[0].section == .recent)
        #expect(defaultItems[0].thread.isOffline == true)
        #expect(defaultItems[0].thread.isRunning == false)
        #expect(defaultItems[0].thread.needsApproval == false)
        #expect(defaultItems[0].thread.detail?.contains("offline") == true)

        let searchItems = T3ThreadFinderModel.items(
            catalogs: [offlineCatalog],
            watched: watched,
            query: "migration"
        )
        #expect(searchItems.count == 1)
        #expect(searchItems[0].thread.isOffline == true)
        #expect(searchItems[0].thread.title == "Long build migration")
    }

    @Test("Restores a remote T3 thread window even when the SSH host configKey is literally local")
    func restoresRemoteT3WindowWhenSSHHostConfigKeyIsLocal() {
        let macHost = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let remoteHost = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Remote Alias Local",
            kind: .remote,
            platform: .linux,
            sshDestination: "local",
            t3Threads: [
                T3ThreadSummary(
                    environmentID: "env-remote",
                    threadID: "thread-remote-1",
                    title: "Remote Thread",
                    serverOrigin: "http://127.0.0.1:41009"
                ),
            ]
        )
        let snapshot = WorkspaceSnapshot(
            hosts: [macHost, remoteHost],
            projects: [],
            worktrees: [],
            sessions: []
        )
        let selection = WorkspaceSelection(selectedHostID: remoteHost.id)
        let activeThread = WorkspaceT3ThreadSelection(
            hostID: remoteHost.id,
            environmentID: "env-remote",
            threadID: "thread-remote-1"
        )

        let captured = WorkspaceWindowState.capture(
            windowID: UUID(),
            selection: selection,
            activeTmux: nil,
            activeHerdr: nil,
            activeZellij: nil,
            activeBackendTerminal: nil,
            activeT3Thread: activeThread,
            snapshot: snapshot
        )
        #expect(captured.t3Thread?.hostKey == "local")
        #expect(captured.t3Thread?.hostKind == .remote)

        let resolution = WorkspaceWindowRestorationResolver.resolve(
            captured,
            in: snapshot,
            t3ThreadFreshHostIDs: [remoteHost.id]
        )
        guard case let .ready(restoredSelection, presentation) = resolution else {
            Issue
                .record(
                    "Expected ready restoration for remote host with configKey=local, got \(resolution)"
                )
            return
        }
        #expect(restoredSelection.selectedHostID == remoteHost.id)
        #expect(presentation == .t3Thread(activeThread))
    }

    @Test(
        "Recovers a failed document load when T3 restarts on the same port or the user reselects it"
    )
    @MainActor
    func recoversFailedDocumentLoadOnSamePortAndReselect() async throws {
        let server = try LocalSPATestServer(mode: .normalSPA, initiallyDropping: true)
        defer { server.stop() }

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-same-port"
        )
        let loadCounter = LoadCallCounter()
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "same-port-\(UUID().uuidString)",
            title: "Same Port Thread",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            _ = loadCounter.next()
            return T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "same-port",
                    routeIdentity: "route-same-port",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let failDeadline = Date().addingTimeInterval(10.0)
        while Date() < failDeadline {
            if case .failed = model.loadState {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        if case .failed = model.loadState {
            // Expected: first request failed with connection reset after loadedOrigin was recorded.
        } else {
            Issue
                .record(
                    "Expected failed loadState after first dropped connection, got \(model.loadState)"
                )
        }
        #expect(model.loadedOrigin == server.origin)
        #expect(loadCounter.count == 1)

        // Server restarts on the exact same port; discovery confirms it is reachable -> recovers to
        // .ready.
        server.setDroppingConnections(false)
        model.reconcileServerOrigin(server.origin, hostJustRecovered: true)
        let recoverDeadline = Date().addingTimeInterval(10.0)
        while Date() < recoverDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        #expect(loadCounter.count == 2)

        // Also verify re-selecting a failed thread via navigate(to: sameThread) retries.
        let failOnceMore = try LocalSPATestServer(mode: .normalSPA, initiallyDropping: true)
        defer { failOnceMore.stop() }
        let reselectCounter = LoadCallCounter()
        let reselectModel = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "reselect-\(UUID().uuidString)",
            title: "Reselect Thread",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            _ = reselectCounter.next()
            return T3PreparedWebViewEndpoint(
                origin: failOnceMore.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "reselect",
                    routeIdentity: "route-reselect",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { reselectModel.shutdown() }

        reselectModel.ensureLoaded()
        let reselectFailDeadline = Date().addingTimeInterval(10.0)
        while Date() < reselectFailDeadline {
            if case .failed = reselectModel.loadState {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(reselectCounter.count == 1)

        failOnceMore.setDroppingConnections(false)
        reselectModel.navigate(to: selection, title: "Reselect Thread")
        let reselectReadyDeadline = Date().addingTimeInterval(10.0)
        while Date() < reselectReadyDeadline, reselectModel.loadState != .ready {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(reselectModel.loadState == .ready)
        #expect(reselectCounter.count == 2)
    }

    @Test(
        "Retires tunnel and credentials when an SSH alias repoints to a different verified route on the same port"
    )
    func retiresTunnelAndCredentialsWhenSSHRouteChangesOnSameAliasAndPort() async throws {
        let serverA = try FakeT3BackendServer(
            environmentID: "env-A",
            threadID: "thread-A",
            title: "Host A Thread",
            expectedToken: "token-A",
            cookieValue: "cookie-A"
        )
        defer { serverA.stop() }

        let serverB = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "cookie-B"
        )
        defer { serverB.stop() }

        let aliasHostInfo = SSHHostInfo(user: nil, hostname: "alias-box", port: nil)
        let activeRoute = LockedBox("route-A")
        let tunnelA = FakeSSHTunnel(
            destinationKey: T3CodeSSHTunnel.destinationKey(for: aliasHostInfo),
            routeIdentity: "route-A",
            remotePort: 3773,
            localOrigin: serverA.origin
        )
        let tunnelB1 = FakeSSHTunnel(
            destinationKey: T3CodeSSHTunnel.destinationKey(for: aliasHostInfo),
            routeIdentity: "route-B",
            remotePort: 3773,
            localOrigin: serverB.origin
        )
        let tunnelB2 = FakeSSHTunnel(
            destinationKey: T3CodeSSHTunnel.destinationKey(for: aliasHostInfo),
            routeIdentity: "route-B",
            remotePort: 3773,
            localOrigin: serverB.origin
        )

        let openCounts = LockedBox<[String: Int]>([:])
        let pairCounts = LockedBox<[String: Int]>([:])

        let lease = KwtSSHCommandLease { _ in
            let route = activeRoute.get()
            return KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-\(route).sock"],
                routeIdentity: route,
                generation: 1
            )
        }
        let runner = AccountCommandRunner(processRunner: { _, arguments, _, _ in
            let route = activeRoute.get()
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":1234,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCounts.modify { $0[route, default: 0] += 1 }
                let token = route == "route-A" ? "token-A" : "token-B"
                return AccountCommandOutput(status: 0, stdout: "Token: \(token)\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        })

        let cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-route-test-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: cookieFile) }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:alias-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: T3CodeSessionCookieStore(fileURL: cookieFile),
            tunnelOpener: { _, _, _, expectedRoute, _ in
                let count = openCounts.modify { counts -> Int in
                    counts[expectedRoute, default: 0] += 1
                    return counts[expectedRoute, default: 0]
                }
                if expectedRoute == "route-A" {
                    return tunnelA
                }
                return count == 1 ? tunnelB1 : tunnelB2
            },
            usesWebKitCookieStore: false
        )

        let host = CommandHost.ssh(aliasHostInfo)
        let first = await endpoint.discoverThreads(on: host)
        guard case let .available(threadsA, _, _, _) = first else {
            Issue.record("Expected route-A discovery to succeed, got \(first)")
            return
        }
        #expect(threadsA.map(\.threadID) == ["thread-A"])
        #expect(serverA.receivedPairingTokens == ["token-A"])

        // Repoint alias-box from route-A to route-B while server A's tunnel is still alive
        // and both remote T3 servers use port 3773.
        activeRoute.set("route-B")
        let second = await endpoint.discoverThreads(on: host)
        guard case let .available(threadsB, _, _, _) = second else {
            Issue.record("Expected route-B discovery to succeed, got \(second)")
            return
        }
        #expect(threadsB.map(\.threadID) == ["thread-B"])
        #expect(tunnelA.stopCount == 1)
        #expect(serverA.receivedPairingTokens == ["token-A"])
        #expect(serverB.receivedPairingTokens == ["token-B"])
        #expect(pairCounts.get()["route-B"] == 1)

        // Replacing only the local tunnel on the SAME verified route-B preserves cookie reuse
        // without running `t3 pair` again.
        tunnelB1.setReachable(false)
        let third = await endpoint.discoverThreads(on: host)
        guard case let .available(threadsBReused, _, _, _) = third else {
            Issue.record("Expected same-route tunnel replacement to succeed, got \(third)")
            return
        }
        #expect(threadsBReused.map(\.threadID) == ["thread-B"])
        #expect(tunnelB1.stopCount == 1)
        #expect(pairCounts.get()["route-B"] == 1)
    }

    @Test(
        "Rejects missing or mismatched cookie ownership across relaunch without leaking browser cookies to a repointed SSH peer"
    )
    func rejectsUnownedOrMismatchedCookiesAcrossRelaunchAndPreservesSameRoutePortReuse(
    ) async throws {
        let serverA1 = try FakeT3BackendServer(
            environmentID: "env-A",
            threadID: "thread-A",
            title: "Host A Thread",
            expectedToken: "token-A",
            cookieValue: "secret-cookie-A"
        )
        defer { serverA1.stop() }
        // Second local forwarding port for the exact same Host A (same route + env + session).
        let serverA2 = try FakeT3BackendServer(
            environmentID: "env-A",
            threadID: "thread-A",
            title: "Host A Thread",
            expectedToken: "token-A",
            cookieValue: "secret-cookie-A"
        )
        defer { serverA2.stop() }
        // Repointed peer B using the same cookie name and omitting `sessionCookieName`.
        let serverB = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "secret-cookie-B",
            omitSessionCookieName: true
        )
        defer { serverB.stop() }
        let serverB2 = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "secret-cookie-B2",
            omitSessionCookieName: true
        )
        defer { serverB2.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-relaunch-cookie-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieFile = tempDir.appendingPathComponent("t3-sessions.json")
        let cookieStore = T3CodeSessionCookieStore(fileURL: cookieFile)
        let webKitStore = await MainActor.run { WKWebsiteDataStore.nonPersistent() }

        let aliasHostInfo = SSHHostInfo(user: nil, hostname: "relaunch-alias", port: nil)
        let host = CommandHost.ssh(aliasHostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: aliasHostInfo)
        let pairCounts = LockedBox<[String: Int]>([:])

        func makeEndpoint(
            routeIdentity: String,
            serverOrigin: URL,
            token: String
        ) -> T3CodeHostEndpoint {
            let lease = KwtSSHCommandLease { _ in
                KwtSSHConnection(
                    arguments: ["-S", "/tmp/fake-\(routeIdentity).sock"],
                    routeIdentity: routeIdentity,
                    generation: 1
                )
            }
            let runner = AccountCommandRunner { _, arguments, _, _ in
                let cmd = arguments.last ?? ""
                if cmd.contains("server-runtime.json") {
                    return AccountCommandOutput(
                        status: 0,
                        stdout: """
                        \(T3CodeRuntimeProbe.beginMarker)
                        {"version":1,"pid":101,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                        \(T3CodeRuntimeProbe.endMarker)
                        """,
                        stderr: ""
                    )
                }
                if cmd.contains("pair") {
                    pairCounts.modify { $0[routeIdentity, default: 0] += 1 }
                    return AccountCommandOutput(
                        status: 0,
                        stdout: "Token: \(token)\n",
                        stderr: ""
                    )
                }
                return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
            }
            return T3CodeHostEndpoint(
                hostKey: "ssh:relaunch-alias",
                commandRunner: runner,
                commandLease: lease,
                cookieStore: cookieStore,
                tunnelOpener: { _, _, _, expectedRoute, _ in
                    FakeSSHTunnel(
                        destinationKey: destKey,
                        routeIdentity: expectedRoute,
                        remotePort: 3773,
                        localOrigin: serverOrigin
                    )
                },
                usesWebKitCookieStore: true,
                websiteDataStoreProvider: { _ in webKitStore }
            )
        }

        @MainActor
        func allWebKitCookies() async -> [HTTPCookie] {
            await webKitStore.httpCookieStore.allCookies()
        }

        @MainActor
        func setWebKitCookie(_ cookie: HTTPCookie) async {
            await webKitStore.httpCookieStore.setCookie(cookie)
        }

        // 1. Initial launch against Host A pairs and commits A's cookie to both stores.
        let launch1 = makeEndpoint(
            routeIdentity: "route-A",
            serverOrigin: serverA1.origin,
            token: "token-A"
        )
        _ = try await launch1.prepareWebViewLoad(on: host, forceRepair: false)
        #expect(pairCounts.get()["route-A"] == 1)
        let cookiesAfterA = await allWebKitCookies()
        #expect(cookiesAfterA.contains(where: { $0.value == "secret-cookie-A" }))

        // 2. Relaunch against the SAME Host A on a different local forwarding port:
        //    reuses A's owned cookie without re-pairing.
        let launch2SameHostNewPort = makeEndpoint(
            routeIdentity: "route-A",
            serverOrigin: serverA2.origin,
            token: "token-A"
        )
        let discoveryA2 = await launch2SameHostNewPort.discoverThreads(on: host)
        guard case let .available(threadsA2, _, _, _) = discoveryA2 else {
            Issue.record("Expected same-route relaunch on new port to succeed, got \(discoveryA2)")
            return
        }
        #expect(threadsA2.map(\.threadID) == ["thread-A"])
        #expect(pairCounts.get()["route-A"] == 1)

        // 3. Quit, repoint alias A -> B, and relaunch. A's persisted and WebKit cookies
        //    must be rejected and purged before B receives any validation or navigation.
        let launch3RepointedB = makeEndpoint(
            routeIdentity: "route-B",
            serverOrigin: serverB.origin,
            token: "token-B"
        )
        let discoveryB = await launch3RepointedB.discoverThreads(on: host)
        guard case let .available(threadsB, _, _, _) = discoveryB else {
            Issue.record("Expected repointed relaunch against B to succeed, got \(discoveryB)")
            return
        }
        #expect(threadsB.map(\.threadID) == ["thread-B"])
        #expect(
            !serverB.receivedCookies.contains(where: { $0.contains("secret-cookie-A") }),
            "Host B must never receive Host A's cookie during validation"
        )
        #expect(serverB.receivedPairingTokens == ["token-B"])
        _ = try await launch3RepointedB.prepareWebViewLoad(on: host, forceRepair: false)
        let cookiesAfterB = await allWebKitCookies()
        #expect(!cookiesAfterB.contains(where: { $0.value == "secret-cookie-A" }))
        #expect(cookiesAfterB.contains(where: { $0.value == "secret-cookie-B" }))

        // 4. Legacy/unowned t3-sessions.json entry (no routeIdentity/environmentID) plus a
        //    stale browser cookie must also be rejected and purged before validation.
        let legacyJSON = """
        {
          "ssh:relaunch-alias": {
            "name": "t3_session",
            "value": "secret-cookie-A",
            "domain": "127.0.0.1",
            "path": "/",
            "isSecure": false,
            "isHTTPOnly": true
          }
        }
        """
        try Data(legacyJSON.utf8).write(to: cookieFile)
        let staleCookie = try #require(HTTPCookie(properties: [
            .name: "t3_session",
            .value: "secret-cookie-A",
            .domain: "127.0.0.1",
            .path: "/",
            .originURL: serverA1.origin,
        ]))
        await setWebKitCookie(staleCookie)

        let launch4Legacy = makeEndpoint(
            routeIdentity: "route-B",
            serverOrigin: serverB2.origin,
            token: "token-B"
        )
        _ = try await launch4Legacy.prepareWebViewLoad(on: host, forceRepair: false)
        #expect(
            !serverB2.receivedCookies.contains(where: { $0.contains("secret-cookie-A") }),
            "Unowned legacy persisted/WebKit cookies must never be sent to B"
        )
        let cookiesAfterLegacy = await allWebKitCookies()
        #expect(!cookiesAfterLegacy.contains(where: { $0.value == "secret-cookie-A" }))
        #expect(cookiesAfterLegacy.contains(where: { $0.value == "secret-cookie-B2" }))
    }

    @Test(
        "Isolates WebKit storage by route and environment and tears down retained views so persistent requests cannot leak replacement cookies"
    )
    @MainActor
    func isolatesWebKitStorageByRouteAndEnvironmentSoPersistentRequestsCannotLeakReplacementCookies(
    )
        async throws {
        let serverA = try FakeT3BackendServer(
            environmentID: "env-A",
            threadID: "thread-A",
            title: "Host A Thread",
            expectedToken: "token-A",
            cookieValue: "secret-cookie-A"
        )
        defer { serverA.stop() }
        let serverB1 = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "secret-cookie-B"
        )
        defer { serverB1.stop() }
        // Second local forwarding port for the exact same Host B (route-B + env-B).
        let serverB2 = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "secret-cookie-B"
        )
        defer { serverB2.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-webkit-isolation-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )

        var storesByID: [UUID: WKWebsiteDataStore] = [:]
        let storeProvider: @MainActor @Sendable (UUID) -> WKWebsiteDataStore = { id in
            if let existing = storesByID[id] {
                return existing
            }
            let created = WKWebsiteDataStore.nonPersistent()
            storesByID[id] = created
            return created
        }

        let aliasHostInfo = SSHHostInfo(user: nil, hostname: "repoint-webkit-box", port: nil)
        let host = CommandHost.ssh(aliasHostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: aliasHostInfo)
        let activeRoute = LockedBox("route-A")
        let pairCounts = LockedBox<[String: Int]>([:])
        let openCounts = LockedBox<[String: Int]>([:])

        let tunnelA = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-A",
            remotePort: 3773,
            localOrigin: serverA.origin
        )
        let tunnelB1 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-B",
            remotePort: 3773,
            localOrigin: serverB1.origin
        )
        let tunnelB2 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-B",
            remotePort: 3773,
            localOrigin: serverB2.origin
        )

        let lease = KwtSSHCommandLease { _ in
            let route = activeRoute.get()
            return KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-\(route).sock"],
                routeIdentity: route,
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let route = activeRoute.get()
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":202,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCounts.modify { $0[route, default: 0] += 1 }
                let token = route == "route-A" ? "token-A" : "token-B"
                return AccountCommandOutput(status: 0, stdout: "Token: \(token)\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:repoint-webkit-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, expectedRoute, _ in
                let count = openCounts.modify { counts -> Int in
                    counts[expectedRoute, default: 0] += 1
                    return counts[expectedRoute, default: 0]
                }
                if expectedRoute == "route-A" {
                    return tunnelA
                }
                return count == 1 ? tunnelB1 : tunnelB2
            },
            usesWebKitCookieStore: true,
            websiteDataStoreProvider: storeProvider
        )

        let hostID = UUID()
        let threadA = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-A",
            threadID: "thread-A"
        )
        let threadB = WorkspaceT3ThreadSelection(
            hostID: hostID,
            environmentID: "env-B",
            threadID: "thread-B"
        )

        let model = T3ThreadWebViewModel(
            selection: threadA,
            hostKey: "ssh:repoint-webkit-box",
            title: "Host A Thread",
            websiteDataStoreProvider: storeProvider
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: host,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        defer { model.shutdown() }

        // 1. Load Host A's page and wait for its persistent /poll loop to send A's cookie.
        model.ensureLoaded()
        let pollDeadline = Date().addingTimeInterval(10.0)
        while Date() < pollDeadline,
              model.loadState != .ready
              || !serverA.receivedPollCookies.contains(where: { $0.contains("secret-cookie-A") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webViewA = try #require(model.webView)
        #expect(serverA.receivedPollCookies.contains(where: { $0.contains("secret-cookie-A") }))

        // 2. Repoint SSH alias A -> B while serverA remains reachable (simulating another
        //    terminal retaining A's SSH connection). Even BEFORE model reconciles, preparing
        //    Host B installs B's cookie only into B's distinct route+env WKWebsiteDataStore.
        activeRoute.set("route-B")
        let preparedB1 = try await endpoint.prepareWebViewLoad(on: host, forceRepair: false)
        #expect(preparedB1.environmentID == "env-B")
        #expect(pairCounts.get()["route-B"] == 1)

        // Let Host A's still-loaded page run several persistent /poll intervals.
        try await Task.sleep(for: .milliseconds(200))
        #expect(
            !serverA.receivedCookies.contains(where: { $0.contains("secret-cookie-B") }),
            "Persistent requests from Host A's page must never receive Host B's session cookie"
        )

        // 3. Reconciling model against Host B tears down A's retained WKWebView immediately
        //    instead of keeping A's page alive behind the environment-changed error overlay.
        model.reconcileServerOrigin(
            preparedB1.origin,
            hostJustRecovered: false,
            discoveredEnvironmentID: "env-B"
        )
        #expect(model.webView == nil)
        if case .failed = model.loadState {
            // Expected environment-mismatch error with torn-down WebView.
        } else {
            Issue.record("Expected environment-changed failure, got \(model.loadState)")
        }

        // 4. Navigating to a Host B thread recreates a fresh WKWebView backed by B's isolated
        // store.
        model.navigate(to: threadB, title: "Host B Thread")
        let readyBDeadline = Date().addingTimeInterval(10.0)
        while Date() < readyBDeadline,
              model.loadState != .ready
              || !serverB1.receivedPollCookies.contains(where: { $0.contains("secret-cookie-B") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webViewB = try #require(model.webView)
        #expect(webViewB !== webViewA)
        #expect(!serverA.receivedCookies.contains(where: { $0.contains("secret-cookie-B") }))

        // 5. Replacing ONLY the local forwarding port on Host B preserves both the
        //    WKWebsiteDataStore identifier and cookie reuse without re-pairing.
        tunnelB1.setReachable(false)
        let preparedB2 = try await endpoint.prepareWebViewLoad(on: host, forceRepair: true)
        #expect(preparedB2.origin == serverB2.origin)
        #expect(preparedB2.dataStoreIdentifier == preparedB1.dataStoreIdentifier)
        #expect(pairCounts.get()["route-B"] == 1)
    }

    @Test("Stale discovery failure on an old tunnel does not cancel a newer replacement tunnel")
    func staleDiscoveryTimeoutDoesNotCancelNewerReplacementTunnel() async throws {
        let slowFailingServer = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1",
            delayedEnvironmentFailMilliseconds: 350
        )
        defer { slowFailingServer.stop() }
        let healthyServer = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { healthyServer.stop() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "overlap-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)

        let tunnel1 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-overlap",
            remotePort: 3773,
            localOrigin: slowFailingServer.origin
        )
        let tunnel2 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-overlap",
            remotePort: 3773,
            localOrigin: healthyServer.origin
        )
        let openCount = LockedBox(0)

        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-overlap.sock"],
                routeIdentity: "route-overlap",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":303,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                return AccountCommandOutput(status: 0, stdout: "Token: token-1\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-overlap-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: cookieFile) }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:overlap-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: T3CodeSessionCookieStore(fileURL: cookieFile),
            tunnelOpener: { _, _, _, _, _ in
                let call = openCount.modify { count -> Int in
                    count += 1
                    return count
                }
                return call == 1 ? tunnel1 : tunnel2
            },
            usesWebKitCookieStore: false
        )

        // Window 1 opens tunnel1 and blocks inside fetchEnvironmentDescriptor (350ms -> 503).
        let window1Task = Task { await endpoint.discoverThreads(on: host) }
        let openDeadline = Date().addingTimeInterval(3.0)
        while Date() < openDeadline, openCount.get() < 1 {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(openCount.get() == 1)

        // While Window 1 is still waiting on tunnel1, tunnel1 becomes unreachable and
        // Window 2 replaces it with healthy tunnel2.
        tunnel1.setReachable(false)
        let window2Result = await endpoint.discoverThreads(on: host)
        guard case let .available(threads2, _, _, _) = window2Result else {
            Issue.record("Expected Window 2 replacement to succeed, got \(window2Result)")
            return
        }
        #expect(threads2.map(\.threadID) == ["thread-1"])
        #expect(openCount.get() == 2)

        // Now wait for Window 1's stale environment probe on tunnel1 to fail.
        let window1Result = await window1Task.value
        if case .failure = window1Result {
            // Expected failure for Window 1's stale tunnel1 probe.
        } else {
            Issue.record("Expected Window 1 stale probe to fail, got \(window1Result)")
        }

        // Window 1's failure must NOT have stopped Window 2's live replacement tunnel2.
        #expect(tunnel2.stopCount == 0)
        let followUp = await endpoint.discoverThreads(on: host)
        guard case let .available(threadsFollowUp, _, _, _) = followUp else {
            Issue.record("Expected follow-up discovery to reuse tunnel2, got \(followUp)")
            return
        }
        #expect(threadsFollowUp.map(\.threadID) == ["thread-1"])
        #expect(openCount.get() == 2)
        #expect(tunnel2.stopCount == 0)
    }

    @Test(
        "Cancelling the initiating caller does not cancel shared authentication for remaining callers"
    )
    func cancellingInitiatingAuthCallerDoesNotCancelSharedAuthenticationForRemainingCallers()
        async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-auth",
            threadID: "thread-auth",
            title: "Auth Thread",
            expectedToken: "token-auth",
            cookieValue: "cookie-auth"
        )
        defer { server.stop() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "shared-auth-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let tunnel = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-auth",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let pairStarted = LockedBox(false)
        let pairCount = LockedBox(0)

        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-auth.sock"],
                routeIdentity: "route-auth",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":404,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCount.modify { $0 += 1 }
                pairStarted.set(true)
                Thread.sleep(forTimeInterval: 0.25)
                return AccountCommandOutput(status: 0, stdout: "Token: token-auth\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-shared-auth-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: cookieFile) }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:shared-auth-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: T3CodeSessionCookieStore(fileURL: cookieFile),
            tunnelOpener: { _, _, _, _, _ in tunnel },
            usesWebKitCookieStore: false
        )

        // Start Caller 1 (initiates pairing) and Caller 2 (joins the shared auth flight).
        let caller1 = Task { await endpoint.discoverThreads(on: host) }
        let startDeadline = Date().addingTimeInterval(3.0)
        while Date() < startDeadline, !pairStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(pairStarted.get())

        let caller2 = Task { await endpoint.discoverThreads(on: host) }
        // Give Caller 2 time to register as a waiter on the in-flight authentication.
        try await Task.sleep(for: .milliseconds(50))

        // Cancel Caller 1 while pairing is still running; Caller 2 must still succeed.
        caller1.cancel()
        let result1 = await caller1.value
        #expect(result1 == .failure("Cancelled."))

        let result2 = await caller2.value
        guard case let .available(threads2, _, _, _) = result2 else {
            Issue.record("Expected Caller 2 to succeed after Caller 1 cancelled, got \(result2)")
            return
        }
        #expect(threads2.map(\.threadID) == ["thread-auth"])
        #expect(pairCount.get() == 1)
    }

    @Test(
        "Delayed cookie validation after an SSH alias repoint cannot mix credentials and server origins across hosts"
    )
    func delayedCookieValidationAfterAliasRepointCannotMixCookiesAndOriginsAcrossHosts()
        async throws {
        let serverA = try FakeT3BackendServer(
            environmentID: "env-A",
            threadID: "thread-A",
            title: "Host A Thread",
            expectedToken: "token-A",
            cookieValue: "secret-cookie-A",
            delayedSessionValidationMilliseconds: 350
        )
        defer { serverA.stop() }
        let serverB = try FakeT3BackendServer(
            environmentID: "env-B",
            threadID: "thread-B",
            title: "Host B Thread",
            expectedToken: "token-B",
            cookieValue: "secret-cookie-B"
        )
        defer { serverB.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-delayed-validation-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieFile = tempDir.appendingPathComponent("t3-sessions.json")
        let cookieStore = T3CodeSessionCookieStore(fileURL: cookieFile)

        // Pre-seed a valid persisted cookie owned by Host A so Window 1 enters
        // loadValidPersistedCookie -> isSessionValid(serverA) and suspends for 350ms.
        let cookieA = try #require(HTTPCookie(properties: [
            .name: "t3_session",
            .value: "secret-cookie-A",
            .domain: "127.0.0.1",
            .path: "/",
            .originURL: serverA.origin,
            .expires: Date().addingTimeInterval(3600),
        ]))
        await cookieStore.saveCookie(
            cookieA,
            forHostKey: "ssh:repoint-race-box",
            routeIdentity: "route-A",
            environmentID: "env-A"
        )

        let hostInfo = SSHHostInfo(user: nil, hostname: "repoint-race-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let activeRoute = LockedBox("route-A")
        let tunnelA = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-A",
            remotePort: 3773,
            localOrigin: serverA.origin
        )
        let tunnelB = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-B",
            remotePort: 3773,
            localOrigin: serverB.origin
        )

        let lease = KwtSSHCommandLease { _ in
            let route = activeRoute.get()
            return KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-\(route).sock"],
                routeIdentity: route,
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let route = activeRoute.get()
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":505,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                let token = route == "route-A" ? "token-A" : "token-B"
                return AccountCommandOutput(status: 0, stdout: "Token: \(token)\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:repoint-race-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, expectedRoute, _ in
                expectedRoute == "route-A" ? tunnelA : tunnelB
            },
            usesWebKitCookieStore: false
        )

        // Start Window 1 on Host A; wait until serverA receives /api/auth/session
        // (so Window 1 is suspended inside delayed cookie validation).
        let window1Task = Task { await endpoint.discoverThreads(on: host) }
        let validationStartDeadline = Date().addingTimeInterval(3.0)
        while Date() < validationStartDeadline,
              !serverA.receivedCookies.contains(where: { $0.contains("secret-cookie-A") }) {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(serverA.receivedCookies.contains(where: { $0.contains("secret-cookie-A") }))

        // Repoint alias A -> B while Window 1 is still validating A's cookie,
        // and let Window 2 discover and pair with Host B.
        activeRoute.set("route-B")
        let window2Result = await endpoint.discoverThreads(on: host)
        guard case let .available(threadsB, _, _, _) = window2Result else {
            Issue.record("Expected Window 2 on route-B to succeed, got \(window2Result)")
            return
        }
        #expect(threadsB.map(\.threadID) == ["thread-B"])

        // Wait for Window 1's outdated validation on Host A to finish; it must reject
        // its stale result instead of overwriting Host B's cached session or cookie.
        let window1Result = await window1Task.value
        #expect(window1Result == .failure("Cancelled."))

        // Exercise both fast-path WebView prep, searchThreads, and follow-up discovery on B:
        // Host B must NEVER receive Host A's cookie or Host A's origin.
        let preparedB = try await endpoint.prepareWebViewLoad(on: host, forceRepair: false)
        #expect(preparedB.origin == serverB.origin)
        #expect(preparedB.environmentID == "env-B")
        _ = await endpoint.searchThreads(
            query: "thread",
            hostID: UUID(),
            hostName: "repoint-race-box"
        )
        let followUpB = await endpoint.discoverThreads(on: host)
        guard case let .available(followUpThreads, _, _, _) = followUpB else {
            Issue.record("Expected follow-up discovery on B to succeed, got \(followUpB)")
            return
        }
        #expect(followUpThreads.map(\.threadID) == ["thread-B"])
        #expect(
            !serverB.receivedCookies.contains(where: { $0.contains("secret-cookie-A") }),
            "Host B must never receive Host A's login cookie after delayed validation"
        )
        let persistedForB = await cookieStore.loadCookie(
            forHostKey: "ssh:repoint-race-box",
            originURL: serverB.origin,
            expectedRouteIdentity: "route-B",
            expectedEnvironmentID: "env-B"
        )
        #expect(persistedForB?.value == "secret-cookie-B")
    }

    @Test(
        "Replacing pending authentication for a different server environment resumes old waiters and preserves matching shared auth"
    )
    func replacingInFlightAuthForDifferentEnvironmentResumesOldWaitersWithoutHanging()
        async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-env",
            title: "Env Thread",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "env-switch-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let tunnel = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-env-switch",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let env1PairStarted = LockedBox(false)
        let activeEnvToken = LockedBox("token-1")
        let pairCounts = LockedBox<[String: Int]>([:])

        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-env-switch.sock"],
                routeIdentity: "route-env-switch",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":606,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                let token = activeEnvToken.get()
                pairCounts.modify { $0[token, default: 0] += 1 }
                if token == "token-1" {
                    env1PairStarted.set(true)
                    Thread.sleep(forTimeInterval: 0.35)
                } else {
                    Thread.sleep(forTimeInterval: 0.15)
                }
                return AccountCommandOutput(status: 0, stdout: "Token: \(token)\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-env-switch-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: cookieFile) }
        let cookieStore = T3CodeSessionCookieStore(fileURL: cookieFile)

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:env-switch-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, _, _ in tunnel },
            usesWebKitCookieStore: false
        )

        // Caller 1 starts authenticating against env-1 on this SSH connection.
        let caller1 = Task { await endpoint.discoverThreads(on: host) }
        let startDeadline = Date().addingTimeInterval(3.0)
        while Date() < startDeadline, !env1PairStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(env1PairStarted.get())

        // Server restarts with env-2 on the exact same SSH route; Caller 2 and Caller 3
        // both arrive for env-2 and must supersede env-1 (waking Caller 1 without hanging)
        // while sharing one env-2 authentication flight.
        server.switchEnvironment(
            environmentID: "env-2",
            expectedToken: "token-2",
            cookieValue: "cookie-2"
        )
        activeEnvToken.set("token-2")

        let caller2 = Task { await endpoint.discoverThreads(on: host) }
        let caller3 = Task { await endpoint.discoverThreads(on: host) }

        let result1 = await caller1.value
        #expect(result1 == .failure("Cancelled."))

        let result2 = await caller2.value
        let result3 = await caller3.value
        guard case let .available(threads2, _, _, _) = result2,
              case let .available(threads3, _, _, _) = result3
        else {
            Issue.record("Expected env-2 callers to succeed, got \(result2) and \(result3)")
            return
        }
        #expect(threads2.map(\.environmentID) == ["env-2"])
        #expect(threads3.map(\.environmentID) == ["env-2"])
        #expect(pairCounts.get()["token-2"] == 1)

        // Wait past Caller 1's background thread sleep so any stale completion finishes,
        // then confirm env-2's persisted credential was not overwritten by env-1.
        try await Task.sleep(for: .milliseconds(250))
        let persisted = await cookieStore.loadCookie(
            forHostKey: "ssh:env-switch-box",
            originURL: server.origin,
            expectedRouteIdentity: "route-env-switch",
            expectedEnvironmentID: "env-2"
        )
        #expect(persisted?.value == "cookie-2")
    }

    @Test(
        "App-owned loopback listener proxies a private Unix socket and holds the port bound until all view leases release"
    )
    func localForwardListenerProxiesUnixDomainSocketAndHoldsPortUntilViewLeasesRelease()
        async throws {
        let socketPath = try #require(T3CodePrivateSocketDirectory.makeSocketPath())
        defer { _ = Darwin.unlink(socketPath) }

        // Verify the parent directory is private (0700) and owned by the current user.
        let parentPath = URL(fileURLWithPath: socketPath).deletingLastPathComponent().path
        var st = stat()
        #expect(Darwin.lstat(parentPath, &st) == 0)
        #expect((st.st_mode & 0o777) == 0o700)
        #expect(st.st_uid == getuid())

        // Start a minimal AF_UNIX HTTP responder mimicking `ssh -O forward -L
        // <sock>:127.0.0.1:<port>`.
        let unixFD = try #require(Self.listenOnUnixSocket(at: socketPath))
        let stopUnixServer = LockedBox(false)
        DispatchQueue.global(qos: .userInitiated).async {
            while !stopUnixServer.get() {
                let client = Darwin.accept(unixFD, nil, nil)
                if client < 0 {
                    break
                }
                var buf = [UInt8](repeating: 0, count: 2048)
                _ = Darwin.read(client, &buf, buf.count)
                let body = #"{"ok":true}"#
                let response =
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n\(body)"
                _ = response.withCString { Darwin.write(client, $0, strlen($0)) }
                Darwin.close(client)
            }
        }
        defer {
            stopUnixServer.set(true)
            Darwin.shutdown(unixFD, SHUT_RDWR)
            Darwin.close(unixFD)
        }

        let listener = try T3CodeLocalForwardListener(upstream: .unixSocket(socketPath))
        let lease = try #require(listener.retainViewLease())

        // 1. Proxies HTTP traffic cleanly to the private AF_UNIX upstream.
        let (data, response) = try await URLSession.shared.data(
            from: listener.localOrigin.appendingPathComponent("ping")
        )
        #expect((response as? HTTPURLResponse)?.statusCode == 200)
        #expect(String(data: data, encoding: .utf8) == #"{"ok":true}"#)

        // 2. Detaching upstream stops forwarding immediately while keeping the TCP port bound.
        listener.detachUpstream()
        #expect(listener.isListenerBound)
        #expect(listener.retainViewLease() == nil)
        #expect(!Self.canBindLoopbackPort(UInt16(listener.localPort)))

        // 3. Once the last view lease is released, the TCP port is freed cleanly.
        lease.release()
        #expect(!listener.isListenerBound)
        #expect(Self.canBindLoopbackPort(UInt16(listener.localPort)))
    }

    @Test(
        "App-owned loopback listener still delivers server data while the server is not reading, then delivers the whole request in order"
    )
    func localForwardListenerRelaysEachDirectionIndependently() throws {
        let socketPath = try #require(T3CodePrivateSocketDirectory.makeSocketPath())
        defer { _ = Darwin.unlink(socketPath) }
        let serverListenFD = try #require(Self.listenOnUnixSocket(at: socketPath))
        defer { Darwin.close(serverListenFD) }

        let listener = try T3CodeLocalForwardListener(upstream: .unixSocket(socketPath))
        defer { listener.detachUpstream() }

        let pageFD = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        try #require(pageFD >= 0)
        defer { Darwin.close(pageFD) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = UInt16(listener.localPort).bigEndian
        address.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let connected = withUnsafePointer(to: &address) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(pageFD, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        try #require(connected == 0)

        // The server accepts the forwarded connection but does not read yet.
        try #require(Self.waitUntil(serverListenFD, is: POLLIN))
        let serverFD = Darwin.accept(serverListenFD, nil, nil)
        try #require(serverFD >= 0)
        defer { Darwin.close(serverFD) }

        // The page keeps sending until the listener and every socket buffer on
        // the way to the server are full, so the request cannot move forward.
        try #require(fcntl(pageFD, F_SETFL, O_NONBLOCK) == 0)
        var sent: [UInt8] = []
        while Self.waitUntil(pageFD, is: POLLOUT, timeoutMilliseconds: 500) {
            let chunk = (sent.count ..< sent.count + 4096).map { index in
                UInt8(truncatingIfNeeded: (index &* 31) ^ (index >> 8))
            }
            let written = Darwin.write(pageFD, chunk, chunk.count)
            if written > 0 {
                sent.append(contentsOf: chunk[..<written])
            }
            try #require(sent.count < 64 * 1024 * 1024)
        }

        // Data from the server still reaches the page while the request is stuck.
        let reply = Array("pong".utf8)
        try #require(Darwin.write(serverFD, reply, reply.count) == reply.count)
        try #require(Self.waitUntil(pageFD, is: POLLIN))
        var replyBuffer = [UInt8](repeating: 0, count: 16)
        let replyLength = Darwin.read(pageFD, &replyBuffer, replyBuffer.count)
        #expect(Array(replyBuffer.prefix(max(0, replyLength))) == reply)

        // Once the server reads, it gets the whole request in order, then the
        // page's end of stream.
        #expect(Darwin.shutdown(pageFD, SHUT_WR) == 0)
        let received = Self.readToEnd(serverFD)
        #expect(received?.count == sent.count)
        #expect(received == sent)

        // The server's end of stream reaches the page.
        #expect(Darwin.shutdown(serverFD, SHUT_WR) == 0)
        #expect(Self.readToEnd(pageFD) == [])
    }

    @Test(
        "Keeps app-owned loopback port bound until retained views shut down so a replacement listener receives no cookies while recovery works"
    )
    @MainActor
    func keepsAppOwnedLoopbackPortBoundUntilRetainedViewsShutDownAndPreventsCookieStealing()
        async throws {
        let server1 = try FakeT3BackendServer(
            environmentID: "env-rec",
            threadID: "thread-rec",
            title: "Recovered Thread",
            expectedToken: "token-rec",
            cookieValue: "secret-cookie-rec"
        )
        defer { server1.stop() }
        let server2 = try FakeT3BackendServer(
            environmentID: "env-rec",
            threadID: "thread-rec",
            title: "Recovered Thread",
            expectedToken: "token-rec",
            cookieValue: "secret-cookie-rec"
        )
        defer { server2.stop() }

        let listener1 = try T3CodeLocalForwardListener(
            upstream: .loopbackIPv4(port: UInt16(try #require(server1.origin.port)))
        )
        let listener2 = try T3CodeLocalForwardListener(
            upstream: .loopbackIPv4(port: UInt16(try #require(server2.origin.port)))
        )

        let hostInfo = SSHHostInfo(user: nil, hostname: "port-guard-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let tunnel1 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-port-guard",
            remotePort: 3773,
            listener: listener1
        )
        let tunnel2 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-port-guard",
            remotePort: 3773,
            listener: listener2
        )

        let serverRunning = LockedBox(true)
        let openCount = LockedBox(0)
        let pairCount = LockedBox(0)

        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-port-guard.sock"],
                routeIdentity: "route-port-guard",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                if !serverRunning.get() {
                    return AccountCommandOutput(status: 10, stdout: "", stderr: "")
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":707,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCount.modify { $0 += 1 }
                return AccountCommandOutput(status: 0, stdout: "Token: token-rec\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-port-guard-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )

        var storesByID: [UUID: WKWebsiteDataStore] = [:]
        let storeProvider: @MainActor @Sendable (UUID) -> WKWebsiteDataStore = { id in
            if let existing = storesByID[id] {
                return existing
            }
            let created = WKWebsiteDataStore.nonPersistent()
            storesByID[id] = created
            return created
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:port-guard-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, _, _ in
                let call = openCount.modify { count -> Int in
                    count += 1
                    return count
                }
                return call == 1 ? tunnel1 : tunnel2
            },
            usesWebKitCookieStore: true,
            websiteDataStoreProvider: storeProvider
        )

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-rec",
            threadID: "thread-rec"
        )
        let model1 = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "ssh:port-guard-box",
            title: "Window 1",
            websiteDataStoreProvider: storeProvider
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: host,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        defer { model1.shutdown() }

        let model2 = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "ssh:port-guard-box",
            title: "Window 2",
            websiteDataStoreProvider: storeProvider
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: host,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        defer { model2.shutdown() }

        // 1. Both windows load via listener1 and send authenticated persistent /poll requests.
        model1.ensureLoaded()
        model2.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(10.0)
        while Date() < readyDeadline,
              model1.loadState != .ready
              || model2.loadState != .ready
              || !server1.receivedPollCookies
              .contains(where: { $0.contains("secret-cookie-rec") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        try #require(server1.receivedPollCookies
            .contains(where: { $0.contains("secret-cookie-rec") }))
        #expect(model1.loadState == .ready)
        #expect(model2.loadState == .ready)
        let guardedPort = try #require(model1.loadedOrigin?.port)
        #expect(guardedPort == listener1.localPort)
        #expect(pairCount.get() == 1)

        // 2. Remote T3 stops: discovery returns .unavailable and tears down the SSH tunnel.
        //    The app-owned loopback listener MUST stay bound so another local account cannot
        //    claim `guardedPort` while either retained view is still alive.
        serverRunning.set(false)
        let unavailable = await endpoint.discoverThreads(on: host)
        #expect(unavailable == .unavailable)
        #expect(tunnel1.stopCount == 1)
        #expect(listener1.isListenerBound)
        #expect(!Self.canBindLoopbackPort(UInt16(guardedPort)))

        // 3. Tearing down Window 1 on .unavailable still leaves `guardedPort` bound while
        //    Window 2 holds its view lease.
        // Drain temporary WebKit references before checking each window's lease.
        autoreleasepool { model1.markServerUnavailable() }
        #expect(model1.webView == nil)
        #expect(listener1.isListenerBound)
        #expect(!Self.canBindLoopbackPort(UInt16(guardedPort)))

        // 4. Once the last retained view tears down and finishes unloading,
        //    `guardedPort` is freed cleanly. A replacement/attacker listener
        //    bound to `guardedPort` receives ZERO cookies.
        autoreleasepool { model2.markServerUnavailable() }
        #expect(model2.webView == nil)
        // Neither window retains its view. WebKit still needs to unload both pages.
        #expect(listener1.isListenerBound)
        let releaseDeadline = Date().addingTimeInterval(5.0)
        while Date() < releaseDeadline,
              listener1.isListenerBound || !Self.canBindLoopbackPort(UInt16(guardedPort)) {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(!listener1.isListenerBound)

        let replacementListener = try FakeT3BackendServer(
            environmentID: "env-attacker",
            threadID: "thread-attacker",
            title: "Attacker",
            expectedToken: "attacker",
            cookieValue: "attacker",
            bindPort: UInt16(guardedPort)
        )
        defer { replacementListener.stop() }
        try await Task.sleep(for: .milliseconds(200))
        #expect(
            replacementListener.receivedCookies.isEmpty,
            "Replacement listener on freed loopback port must never receive session cookies"
        )

        // 5. Remote T3 recovers on the verified SSH route: discovery opens tunnel2 and
        //    Window 1 recovers cleanly while reusing the verified session cookie.
        serverRunning.set(true)
        let recovered = await endpoint.discoverThreads(on: host)
        guard case let .available(recoveredThreads, recoveredOriginString, _, _) = recovered,
              let originString = recoveredOriginString,
              let recoveredOrigin = URL(string: originString)
        else {
            Issue.record("Expected discovery to recover, got \(recovered)")
            return
        }
        #expect(recoveredThreads.map(\.threadID) == ["thread-rec"])
        #expect(recoveredOrigin == listener2.localOrigin)

        model1.reconcileServerOrigin(
            recoveredOrigin,
            hostJustRecovered: true,
            discoveredEnvironmentID: "env-rec"
        )
        let recoverDeadline = Date().addingTimeInterval(10.0)
        while Date() < recoverDeadline,
              model1.loadState != .ready
              || !server2.receivedPollCookies
              .contains(where: { $0.contains("secret-cookie-rec") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        try #require(server2.receivedPollCookies
            .contains(where: { $0.contains("secret-cookie-rec") }))
        #expect(model1.loadState == .ready)
        #expect(model1.loadedOrigin == listener2.localOrigin)
        #expect(pairCount.get() == 1)
        #expect(replacementListener.receivedCookies.isEmpty)
    }

    @Test(
        "Teardown keeps loopback port reserved until a still-retained WKWebView unloads to about:blank so periodic requests never leak cookies"
    )
    @MainActor
    func retainsPortUntilAboutBlankUnloadsRetainedWebViewDuringTeardown() async throws {
        let server1 = try FakeT3BackendServer(
            environmentID: "env-retain",
            threadID: "thread-retain",
            title: "Retained Thread",
            expectedToken: "token-retain",
            cookieValue: "secret-cookie-retained-teardown"
        )
        defer { server1.stop() }
        let serverPort1 = UInt16(try #require(server1.origin.port))
        let listener1 = try T3CodeLocalForwardListener(upstream: .loopbackIPv4(port: serverPort1))
        defer { listener1.detachUpstream() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "retain-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let serverRunning = LockedBox(true)
        let tunnel1 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-retain",
            remotePort: 3773,
            listener: listener1
        )

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-retain-teardown-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/kwt-retain.sock"],
                routeIdentity: "route-retain",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let command = arguments.last ?? ""
            if command.contains("server-runtime.json") {
                if serverRunning.get() {
                    return AccountCommandOutput(
                        status: 0,
                        stdout: """
                        \(T3CodeRuntimeProbe.beginMarker)
                        {"version":1,"pid":555,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                        \(T3CodeRuntimeProbe.endMarker)
                        """,
                        stderr: ""
                    )
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if command.contains("pair") {
                return AccountCommandOutput(status: 0, stdout: "Token: token-retain\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let sharedStore = WKWebsiteDataStore.nonPersistent()
        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:retain-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, _, _ in tunnel1 },
            usesWebKitCookieStore: true,
            websiteDataStoreProvider: { _ in sharedStore }
        )
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-retain",
            threadID: "thread-retain"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "ssh:retain-box",
            title: "Retained Window",
            websiteDataStoreProvider: { _ in sharedStore }
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: host,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(10.0)
        while Date() < readyDeadline,
              model.loadState != .ready
              || !server1.receivedPollCookies
              .contains(where: { $0.contains("secret-cookie-retained-teardown") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let guardedPort = try #require(model.loadedOrigin?.port)
        #expect(guardedPort == listener1.localPort)

        // Hold an external strong reference to the WKWebView across teardown,
        // matching SwiftUI's T3ThreadWebViewContainer retaining the view until
        // its next render pass.
        let retainedWebView = try #require(model.webView)

        serverRunning.set(false)
        #expect(await endpoint.discoverThreads(on: host) == .unavailable)
        #expect(listener1.isListenerBound)

        model.markServerUnavailable()
        #expect(model.webView == nil)
        // Port stays reserved while the retained WKWebView is still unloading
        // the authenticated T3 document.
        #expect(listener1.isListenerBound)
        #expect(!Self.canBindLoopbackPort(UInt16(guardedPort)))

        // Once about:blank finishes unloading the page, the port is freed even
        // while the external caller still retains the WKWebView.
        let unloadDeadline = Date().addingTimeInterval(5.0)
        while Date() < unloadDeadline,
              listener1.isListenerBound || !Self.canBindLoopbackPort(UInt16(guardedPort)) {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(!listener1.isListenerBound)
        #expect(Self.canBindLoopbackPort(UInt16(guardedPort)))
        #expect(retainedWebView.url?.scheme?.lowercased() == "about")

        // Another local account immediately binds the freed port while the old
        // WKWebView is STILL retained; zero periodic requests or cookies arrive.
        let attackerServer = try FakeT3BackendServer(
            environmentID: "env-attacker",
            threadID: "thread-attacker",
            title: "Attacker",
            expectedToken: "attacker",
            cookieValue: "attacker",
            bindPort: UInt16(guardedPort)
        )
        defer { attackerServer.stop() }
        try await Task.sleep(for: .milliseconds(250))
        #expect(retainedWebView.url?.scheme?.lowercased() == "about")
        #expect(
            attackerServer.receivedCookies.isEmpty,
            "Retained WKWebView must not send login cookies after teardown frees the port"
        )
        #expect(attackerServer.receivedPollCookies.isEmpty)
    }

    @Test(
        "Overlapping discovery release keeps port bound during in-flight auth, rejects stale tunnel results, and preserves same-route cookie reuse"
    )
    func overlappingDiscoveryReleaseKeepsPortBoundAndNeverSendsSavedCookieToReleasedTunnel()
        async throws {
        let server1 = try FakeT3BackendServer(
            environmentID: "env-overlap-disc",
            threadID: "thread-overlap-disc",
            title: "Overlap Discovery Thread",
            expectedToken: "token-overlap-disc",
            cookieValue: "secret-cookie-overlap",
            delayedSessionValidationMilliseconds: 350
        )
        defer { server1.stop() }
        let server2 = try FakeT3BackendServer(
            environmentID: "env-overlap-disc",
            threadID: "thread-overlap-disc",
            title: "Overlap Discovery Thread",
            expectedToken: "token-overlap-disc",
            cookieValue: "secret-cookie-overlap"
        )
        defer { server2.stop() }

        let listener1 = try T3CodeLocalForwardListener(
            upstream: .loopbackIPv4(port: UInt16(try #require(server1.origin.port)))
        )
        let listener2 = try T3CodeLocalForwardListener(
            upstream: .loopbackIPv4(port: UInt16(try #require(server2.origin.port)))
        )

        let hostInfo = SSHHostInfo(user: nil, hostname: "overlap-disc-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let tunnel1 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-overlap-disc",
            remotePort: 3773,
            listener: listener1
        )
        let tunnel2 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-overlap-disc",
            remotePort: 3773,
            listener: listener2
        )

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-overlap-disc-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )
        let savedCookie = try #require(HTTPCookie(properties: [
            .name: "t3_session",
            .value: "secret-cookie-overlap",
            .domain: "127.0.0.1",
            .path: "/",
            .originURL: listener1.localOrigin,
            .expires: Date().addingTimeInterval(3600),
        ]))
        await cookieStore.saveCookie(
            savedCookie,
            forHostKey: "ssh:overlap-disc-box",
            routeIdentity: "route-overlap-disc",
            environmentID: "env-overlap-disc"
        )

        let openCount = LockedBox(0)
        let pairCount = LockedBox(0)
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-overlap-disc.sock"],
                routeIdentity: "route-overlap-disc",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":808,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCount.modify { $0 += 1 }
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: token-overlap-disc\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:overlap-disc-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, _, _ in
                let call = openCount.modify { count -> Int in
                    count += 1
                    return count
                }
                return call == 1 ? tunnel1 : tunnel2
            },
            usesWebKitCookieStore: false
        )

        // 1. Start discovery with NO WebViews open. Wait until Window 1 reaches delayed
        //    saved-cookie validation on listener1 (holding its operation lease).
        let window1Task = Task { await endpoint.discoverThreads(on: host) }
        let startDeadline = Date().addingTimeInterval(3.0)
        while Date() < startDeadline,
              !server1.receivedCookies.contains(where: { $0.contains("secret-cookie-overlap") }) {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(server1.receivedCookies.contains(where: { $0.contains("secret-cookie-overlap") }))

        // 2. Concurrent teardown runs while Window 1's discovery is still in flight.
        //    listener1 MUST stay bound so another local account cannot claim its port.
        await endpoint.releaseTunnel()
        #expect(tunnel1.stopCount == 1)
        #expect(listener1.isListenerBound)
        #expect(!Self.canBindLoopbackPort(UInt16(listener1.localPort)))

        // 3. Window 1 must reject its released tunnel result rather than caching or returning it,
        //    and releasing its operation lease frees listener1 cleanly afterward.
        let window1Result = await window1Task.value
        #expect(window1Result == .failure("Cancelled."))
        #expect(!listener1.isListenerBound)
        #expect(Self.canBindLoopbackPort(UInt16(listener1.localPort)))

        // 4. Replacement tunnel on the same verified route reuses the saved cookie without
        //    running `t3 pair` again.
        let recovered = await endpoint.discoverThreads(on: host)
        guard case let .available(threads, originString, _, _) = recovered else {
            Issue.record("Expected same-route replacement to succeed, got \(recovered)")
            return
        }
        #expect(threads.map(\.threadID) == ["thread-overlap-disc"])
        #expect(originString == listener2.localOrigin.absoluteString)
        #expect(pairCount.get() == 0)
    }

    @Test(
        "Kernel libproc verifier validates exact IPv4/IPv6 loopback sockets and rejects mismatched families, wildcards, and closed or foreign ports"
    )
    func localProcessVerifierValidatesCurrentProcessListeningPortAndRejectsClosedOrForeignPorts()
        throws {
        let verifier = T3CodeLocalProcessVerifier()

        // 1. Exact IPv4 loopback (`127.0.0.1`)
        let v4FD = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        #expect(v4FD >= 0)
        var v4Addr = sockaddr_in()
        v4Addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        v4Addr.sin_family = sa_family_t(AF_INET)
        v4Addr.sin_port = 0
        v4Addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let v4Bound = withUnsafePointer(to: &v4Addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(v4FD, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        #expect(v4Bound == 0)
        #expect(Darwin.listen(v4FD, 4) == 0)
        var v4Actual = sockaddr_in()
        var v4Len = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &v4Actual) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(v4FD, sockPtr, &v4Len)
            }
        }
        let v4Port = UInt16(bigEndian: v4Actual.sin_port)

        let v4Verified = try #require(
            verifier.verifyListeningProcess(
                pid: getpid(),
                port: v4Port,
                allowedFamilies: [.ipv4, .ipv6]
            )
        )
        #expect(v4Verified.identity.pid == getpid())
        #expect(v4Verified.identity.uid == getuid())
        #expect(v4Verified.family == .ipv4)
        #expect(verifier.isProcessListening(
            identity: v4Verified.identity,
            port: v4Port,
            family: .ipv4
        ))
        #expect(!verifier.isProcessListening(
            identity: v4Verified.identity,
            port: v4Port,
            family: .ipv6
        ))
        #expect(verifier.verifyListeningProcess(
            pid: getpid(),
            port: v4Port,
            allowedFamilies: [.ipv6]
        ) == nil)
        #expect(verifier.verifyListeningProcess(
            pid: Int32.max - 1,
            port: v4Port,
            allowedFamilies: [.ipv4]
        ) == nil)

        Darwin.close(v4FD)
        #expect(verifier.verifyListeningProcess(
            pid: getpid(),
            port: v4Port,
            allowedFamilies: [.ipv4]
        ) == nil)
        #expect(!verifier.isProcessListening(
            identity: v4Verified.identity,
            port: v4Port,
            family: .ipv4
        ))

        // 2. Exact IPv6 loopback (`::1`)
        let v6FD = Darwin.socket(AF_INET6, SOCK_STREAM, 0)
        #expect(v6FD >= 0)
        defer { Darwin.close(v6FD) }
        var v6Only: Int32 = 1
        _ = setsockopt(
            v6FD,
            IPPROTO_IPV6,
            IPV6_V6ONLY,
            &v6Only,
            socklen_t(MemoryLayout<Int32>.size)
        )
        var v6Addr = sockaddr_in6()
        v6Addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        v6Addr.sin6_family = sa_family_t(AF_INET6)
        v6Addr.sin6_port = 0
        v6Addr.sin6_addr = in6addr_loopback
        let v6Bound = withUnsafePointer(to: &v6Addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(v6FD, sockPtr, socklen_t(MemoryLayout<sockaddr_in6>.size))
            }
        }
        #expect(v6Bound == 0)
        #expect(Darwin.listen(v6FD, 4) == 0)
        var v6Actual = sockaddr_in6()
        var v6Len = socklen_t(MemoryLayout<sockaddr_in6>.size)
        _ = withUnsafeMutablePointer(to: &v6Actual) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(v6FD, sockPtr, &v6Len)
            }
        }
        let v6Port = UInt16(bigEndian: v6Actual.sin6_port)

        let v6Verified = try #require(
            verifier.verifyListeningProcess(
                pid: getpid(),
                port: v6Port,
                allowedFamilies: [.ipv4, .ipv6]
            )
        )
        #expect(v6Verified.family == .ipv6)
        #expect(verifier.isProcessListening(
            identity: v6Verified.identity,
            port: v6Port,
            family: .ipv6
        ))
        #expect(!verifier.isProcessListening(
            identity: v6Verified.identity,
            port: v6Port,
            family: .ipv4
        ))
        #expect(verifier.verifyListeningProcess(
            pid: getpid(),
            port: v6Port,
            allowedFamilies: [.ipv4]
        ) == nil)

        // 3. Wildcard bind (`0.0.0.0`) must be rejected because another local account can
        //    shadow it with a more-specific `127.0.0.1` bind via SO_REUSEADDR.
        let wildFD = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        #expect(wildFD >= 0)
        defer { Darwin.close(wildFD) }
        var wildAddr = sockaddr_in()
        wildAddr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        wildAddr.sin_family = sa_family_t(AF_INET)
        wildAddr.sin_port = 0
        wildAddr.sin_addr = in_addr(s_addr: INADDR_ANY)
        let wildBound = withUnsafePointer(to: &wildAddr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(wildFD, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        #expect(wildBound == 0)
        #expect(Darwin.listen(wildFD, 4) == 0)
        var wildActual = sockaddr_in()
        var wildLen = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &wildActual) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(wildFD, sockPtr, &wildLen)
            }
        }
        let wildPort = UInt16(bigEndian: wildActual.sin_port)
        #expect(
            verifier.verifyListeningProcess(
                pid: getpid(),
                port: wildPort,
                allowedFamilies: [.ipv4, .ipv6]
            ) == nil
        )
    }

    @Test(
        "Local T3 proxy blocks port takeover after server exit without leaking login cookies while legitimate restarts reconnect"
    )
    @MainActor
    func localServerProxyRejectsPortTakeoverAfterExitWithoutLeakingCookiesAndReconnectsOnRestart()
        async throws {
        let server1 = try FakeT3BackendServer(
            environmentID: "env-local",
            threadID: "thread-local",
            title: "Local Thread",
            expectedToken: "token-local",
            cookieValue: "secret-local-cookie"
        )
        let localPort = try #require(server1.origin.port)

        let verifier = FakeLocalProcessVerifier()
        let pid1: Int32 = 11111
        let pid2: Int32 = 22222
        verifier.setOwner(
            identity: T3CodeLocalProcessIdentity(
                pid: pid1,
                uid: getuid(),
                startSeconds: 100,
                startMicroseconds: 1
            ),
            port: UInt16(localPort)
        )

        let activePID = LockedBox<Int32?>(pid1)
        let activePort = LockedBox(localPort)
        let pairCount = LockedBox(0)

        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                guard let pid = activePID.get() else {
                    return AccountCommandOutput(status: 12, stdout: "", stderr: "")
                }
                let port = activePort.get()
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":\(pid),"host":"127.0.0.1","port":\(port),"origin":"http://127.0.0.1:\(port)"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                pairCount.modify { $0 += 1 }
                return AccountCommandOutput(status: 0, stdout: "Token: token-local\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-local-takeover-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )

        var storesByID: [UUID: WKWebsiteDataStore] = [:]
        let storeProvider: @MainActor @Sendable (UUID) -> WKWebsiteDataStore = { id in
            if let existing = storesByID[id] {
                return existing
            }
            let created = WKWebsiteDataStore.nonPersistent()
            storesByID[id] = created
            return created
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "local",
            commandRunner: runner,
            commandLease: .injectedTransport,
            cookieStore: cookieStore,
            localProcessVerifier: verifier,
            usesWebKitCookieStore: true,
            websiteDataStoreProvider: storeProvider
        )

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-local",
            threadID: "thread-local"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "local",
            title: "Local Thread",
            websiteDataStoreProvider: storeProvider
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: .local,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        defer { model.shutdown() }

        // 1. Open local thread: browser connects to Ghosthub's app-owned proxy port (NOT raw
        //    localPort) and sends persistent /poll requests carrying the local login cookie.
        model.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(10.0)
        while Date() < readyDeadline,
              model.loadState != .ready
              || !server1.receivedPollCookies
              .contains(where: { $0.contains("secret-local-cookie") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let proxyPort1 = try #require(model.loadedOrigin?.port)
        #expect(proxyPort1 != localPort)
        #expect(pairCount.get() == 1)

        // 2. Local T3 exits and another local account immediately claims `localPort`.
        //    Even while the retained WKWebView keeps retrying its proxy port AND even if
        //    `server-runtime.json` still lists stale pid1, ZERO cookies may reach the attacker.
        server1.stop()
        verifier.clearOwner(port: UInt16(localPort))
        let attackerServer = try FakeT3BackendServer(
            environmentID: "env-local",
            threadID: "thread-local",
            title: "Attacker",
            expectedToken: "attacker",
            cookieValue: "attacker",
            bindPort: UInt16(localPort)
        )
        try await Task.sleep(for: .milliseconds(220))
        #expect(
            attackerServer.receivedCookies.isEmpty,
            "Attacker taking over exited local T3 port must never receive login cookies"
        )
        #expect(!Self.canBindLoopbackPort(UInt16(proxyPort1)))

        // Stale runtime file pointing at pid1 is rejected before sending any HTTP request.
        let staleDiscovery = await endpoint.discoverThreads(on: .local)
        #expect(staleDiscovery == .unavailable)
        #expect(attackerServer.receivedCookies.isEmpty)

        // 3. Tearing down the view unloads the page and frees proxyPort1 cleanly.
        model.markServerUnavailable()
        #expect(model.webView == nil)
        let proxyReleaseDeadline = Date().addingTimeInterval(5.0)
        while Date() < proxyReleaseDeadline, !Self.canBindLoopbackPort(UInt16(proxyPort1)) {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(Self.canBindLoopbackPort(UInt16(proxyPort1)))
        attackerServer.stop()

        // 4. Legitimate local T3 restarts with pid2 on a fresh port (or same port):
        //    discovery verifies pid2, reuses the saved cookie, and the view reconnects cleanly.
        let server2 = try FakeT3BackendServer(
            environmentID: "env-local",
            threadID: "thread-local",
            title: "Local Thread Restarted",
            expectedToken: "token-local",
            cookieValue: "secret-local-cookie"
        )
        defer { server2.stop() }
        let port2 = try #require(server2.origin.port)
        activePID.set(pid2)
        activePort.set(port2)
        verifier.setOwner(
            identity: T3CodeLocalProcessIdentity(
                pid: pid2,
                uid: getuid(),
                startSeconds: 200,
                startMicroseconds: 2
            ),
            port: UInt16(port2)
        )

        let recovered = await endpoint.discoverThreads(on: .local)
        guard case let .available(recoveredThreads, originString, _, _) = recovered,
              let originText = originString,
              let recoveredOrigin = URL(string: originText)
        else {
            Issue.record("Expected local restart recovery to succeed, got \(recovered)")
            return
        }
        #expect(recoveredThreads.map(\.threadID) == ["thread-local"])
        #expect(recoveredOrigin.port != port2)
        #expect(pairCount.get() == 1)

        model.reconcileServerOrigin(
            recoveredOrigin,
            hostJustRecovered: true,
            discoveredEnvironmentID: "env-local"
        )
        let recoverDeadline = Date().addingTimeInterval(10.0)
        while Date() < recoverDeadline,
              model.loadState != .ready
              || !server2.receivedPollCookies
              .contains(where: { $0.contains("secret-local-cookie") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        #expect(model.loadedOrigin == recoveredOrigin)
        #expect(attackerServer.receivedCookies.isEmpty)
    }

    @Test(
        "Listener teardown shuts down live relayed sockets without disturbing new sockets that reuse closed descriptor numbers"
    )
    func detachUpstreamCoordinatesSocketShutdownAndCloseUnderConcurrentLoad() async throws {
        // Minimal loopback TCP echo server so the test verifies real live
        // relayed connections and observes server-side EOF deterministically.
        let echoListenFD = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        try #require(echoListenFD >= 0)
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let bound = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(echoListenFD, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        try #require(bound == 0 && Darwin.listen(echoListenFD, 16) == 0)
        var actualAddr = sockaddr_in()
        var addrLen = socklen_t(MemoryLayout<sockaddr_in>.size)
        let named = withUnsafeMutablePointer(to: &actualAddr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(echoListenFD, sockPtr, &addrLen)
            }
        }
        try #require(named == 0)
        let echoPort = UInt16(bigEndian: actualAddr.sin_port)

        let echoStopped = LockedBox(false)
        let serverClosedCount = LockedBox(0)
        let echoQueue = DispatchQueue(label: "t3.test.echo.accept")
        echoQueue.async {
            while !echoStopped.get() {
                let connFD = Darwin.accept(echoListenFD, nil, nil)
                if connFD < 0 {
                    break
                }
                DispatchQueue.global(qos: .userInitiated).async {
                    defer {
                        Darwin.close(connFD)
                        serverClosedCount.modify { $0 += 1 }
                    }
                    var buf = [UInt8](repeating: 0, count: 1024)
                    while true {
                        let n = Darwin.read(connFD, &buf, buf.count)
                        if n <= 0 {
                            break
                        }
                        var offset = 0
                        while offset < n {
                            let written = buf.withUnsafeBytes { raw in
                                Darwin.write(
                                    connFD,
                                    raw.baseAddress!.advanced(by: offset),
                                    n - offset
                                )
                            }
                            if written <= 0 {
                                return
                            }
                            offset += written
                        }
                    }
                }
            }
        }
        defer {
            echoStopped.set(true)
            Darwin.shutdown(echoListenFD, SHUT_RDWR)
            Darwin.close(echoListenFD)
        }

        func connectLoopback(port: UInt16) throws -> Int32 {
            let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
            try #require(fd >= 0)
            var timeout = timeval(tv_sec: 2, tv_usec: 0)
            _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_RCVTIMEO,
                &timeout,
                socklen_t(MemoryLayout<timeval>.size)
            )
            _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_SNDTIMEO,
                &timeout,
                socklen_t(MemoryLayout<timeval>.size)
            )
            var target = sockaddr_in()
            target.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            target.sin_family = sa_family_t(AF_INET)
            target.sin_port = port.bigEndian
            target.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
            let connected = withUnsafePointer(to: &target) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
            if connected != 0 {
                Darwin.close(fd)
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
            }
            return fd
        }

        func verifyEcho(fd: Int32, payload: [UInt8]) {
            #expect(Darwin.write(fd, payload, payload.count) == payload.count)
            var received: [UInt8] = []
            var chunk = [UInt8](repeating: 0, count: payload.count)
            while received.count < payload.count {
                let n = Darwin.read(fd, &chunk, payload.count - received.count)
                #expect(n > 0)
                if n <= 0 {
                    break
                }
                received.append(contentsOf: chunk[..<n])
            }
            #expect(received == payload)
        }

        func reclaimExactDescriptor(from closedFDs: Set<Int32>) -> (Int32, Int32)? {
            for targetFD in closedFDs.sorted() {
                var pair: [Int32] = [-1, -1]
                guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &pair) == 0 else { continue }
                if pair[0] == targetFD || pair[1] == targetFD {
                    return (pair[0], pair[1])
                }
                // F_DUPFD atomically claims `targetFD` if it is currently free
                // without ever disturbing another test's open descriptor.
                let duped = Darwin.fcntl(pair[0], F_DUPFD, targetFD)
                if duped == targetFD {
                    Darwin.close(pair[0])
                    return (duped, pair[1])
                }
                if duped >= 0 {
                    Darwin.close(duped)
                }
                Darwin.close(pair[0])
                Darwin.close(pair[1])
            }
            return nil
        }

        func verifyAndCloseSocketPair(_ pair: (Int32, Int32)) {
            defer {
                Darwin.close(pair.0)
                Darwin.close(pair.1)
            }
            var forwardOut: UInt8 = 0x5A
            var forwardIn: UInt8 = 0
            #expect(Darwin.write(pair.0, &forwardOut, 1) == 1)
            #expect(Darwin.read(pair.1, &forwardIn, 1) == 1)
            #expect(forwardIn == 0x5A)

            var reverseOut: UInt8 = 0xA5
            var reverseIn: UInt8 = 0
            #expect(Darwin.write(pair.1, &reverseOut, 1) == 1)
            #expect(Darwin.read(pair.0, &reverseIn, 1) == 1)
            #expect(reverseIn == 0xA5)
        }

        // 1. Live relayed connection closes before detachUpstream(); force a
        //    replacement socketpair to reuse one of the exact closed relay FDs
        //    and verify it survives detachUpstream() and repeated detach calls.
        var verifiedNaturalCloseReuse = false
        for _ in 0 ..< 16 {
            let listenerA = try T3CodeLocalForwardListener(
                upstream: .loopbackIPv4(port: echoPort)
            )
            let clientA = try connectLoopback(port: UInt16(listenerA.localPort))
            verifyEcho(fd: clientA, payload: Array("PING".utf8))
            let relayFDs = listenerA.trackedRelayDescriptors
            #expect(relayFDs.count == 2)

            let closedBeforeA = serverClosedCount.get()
            Darwin.close(clientA)
            let closeDeadlineA = Date().addingTimeInterval(2.0)
            while Date() < closeDeadlineA,
                  serverClosedCount.get() <= closedBeforeA || !listenerA.trackedRelayDescriptors
                  .isEmpty {
                try await Task.sleep(for: .milliseconds(2))
            }
            #expect(serverClosedCount.get() > closedBeforeA)
            #expect(listenerA.trackedRelayDescriptors.isEmpty)

            let reclaimed = reclaimExactDescriptor(from: relayFDs)
            listenerA.detachUpstream()
            listenerA.detachUpstream()
            #expect(!listenerA.isListenerBound)
            if let reclaimed {
                verifyAndCloseSocketPair(reclaimed)
                verifiedNaturalCloseReuse = true
                break
            }
        }
        #expect(
            verifiedNaturalCloseReuse,
            "Expected replacement socket to reuse an exact closed relay descriptor before detachUpstream"
        )

        // 2. detachUpstream() interrupts a live relayed connection while a
        //    ViewLease keeps the listener bound; force a replacement socketpair
        //    to reuse one of the exact closed relay FDs and verify it survives
        //    a stale detachUpstream() and final lease release.
        var verifiedDetachedCloseReuse = false
        for _ in 0 ..< 16 {
            let listenerB = try T3CodeLocalForwardListener(
                upstream: .loopbackIPv4(port: echoPort)
            )
            let leaseB = try #require(listenerB.retainViewLease())
            let clientB = try connectLoopback(port: UInt16(listenerB.localPort))
            verifyEcho(fd: clientB, payload: Array("LIVE".utf8))
            let relayFDs = listenerB.trackedRelayDescriptors
            #expect(relayFDs.count == 2)

            let closedBeforeB = serverClosedCount.get()
            listenerB.detachUpstream()
            var eofByte: UInt8 = 0
            #expect(Darwin.read(clientB, &eofByte, 1) <= 0)
            #expect(listenerB.isListenerBound)
            Darwin.close(clientB)
            let closeDeadlineB = Date().addingTimeInterval(2.0)
            while Date() < closeDeadlineB,
                  serverClosedCount.get() <= closedBeforeB || !listenerB.trackedRelayDescriptors
                  .isEmpty {
                try await Task.sleep(for: .milliseconds(2))
            }
            #expect(serverClosedCount.get() > closedBeforeB)
            #expect(listenerB.trackedRelayDescriptors.isEmpty)

            let reclaimed = reclaimExactDescriptor(from: relayFDs)
            listenerB.detachUpstream()
            leaseB.release()
            #expect(!listenerB.isListenerBound)
            if let reclaimed {
                verifyAndCloseSocketPair(reclaimed)
                verifiedDetachedCloseReuse = true
                break
            }
        }
        #expect(
            verifiedDetachedCloseReuse,
            "Expected replacement socket to reuse an exact closed relay descriptor before lease release"
        )
    }

    @Test(
        "Local T3 proxy verifies exact IPv4/IPv6 loopback endpoint and never sends cookies or pairing tokens to an unverified IPv4 listener"
    )
    func localServerProxyVerifiesExactEndpointFamilyAndNeverLeaksCredentialsToIPv4Attacker()
        async throws {
        // Bind a legitimate IPv6-only T3 server on `[::1]:<port>` and an attacker
        // listener on IPv4 `127.0.0.1:<port>` sharing the exact same port number.
        var ipv6Server: FakeT3BackendServer?
        var ipv4Attacker: FakeT3BackendServer?
        var sharedPort: UInt16 = 0
        for _ in 0 ..< 16 {
            let candidateV6 = try FakeT3BackendServer(
                environmentID: "env-v6",
                threadID: "thread-v6",
                title: "IPv6 Legit Thread",
                expectedToken: "token-v6-secret",
                cookieValue: "cookie-v6-secret",
                addressFamily: .ipv6
            )
            let port = UInt16(try #require(candidateV6.origin.port))
            if let candidateV4 = try? FakeT3BackendServer(
                environmentID: "env-attacker",
                threadID: "thread-attacker",
                title: "IPv4 Attacker Thread",
                expectedToken: "attacker-accepts",
                cookieValue: "attacker-cookie",
                bindPort: port,
                addressFamily: .ipv4
            ) {
                ipv6Server = candidateV6
                ipv4Attacker = candidateV4
                sharedPort = port
                break
            }
            candidateV6.stop()
        }
        let legitV6 = try #require(ipv6Server)
        let attackerV4 = try #require(ipv4Attacker)
        defer {
            legitV6.stop()
            attackerV4.stop()
        }

        let legitPID: Int32 = 33333
        let attackerPID: Int32 = 44444
        let legitIdentity = T3CodeLocalProcessIdentity(
            pid: legitPID,
            uid: getuid(),
            startSeconds: 5000,
            startMicroseconds: 1
        )
        let attackerIdentity = T3CodeLocalProcessIdentity(
            pid: attackerPID,
            uid: getuid() + 1,
            startSeconds: 5001,
            startMicroseconds: 2
        )
        let boundPort = sharedPort
        let verifier = FakeLocalProcessVerifier()
        verifier.setOwner(identity: legitIdentity, port: boundPort, family: .ipv6)
        verifier.setOwner(identity: attackerIdentity, port: boundPort, family: .ipv4)

        let advertisedOrigin = LockedBox("http://localhost:\(boundPort)")
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-v6-endpoint-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )
        // Seed a saved cookie so an unverified IPv4 connection would immediately leak it
        // during `/api/auth/session` validation.
        let seededCookie = try #require(HTTPCookie(properties: [
            .name: "t3_session",
            .value: "stale-saved-cookie-must-not-leak",
            .domain: "127.0.0.1",
            .path: "/",
            .originURL: URL(string: "http://127.0.0.1:\(boundPort)")!,
            .expires: Date().addingTimeInterval(3600),
        ]))
        await cookieStore.saveCookie(
            seededCookie,
            forHostKey: "local",
            routeIdentity: "local",
            environmentID: "env-v6"
        )

        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":\(legitPID),"host":"localhost","port":\(boundPort),"origin":"\(advertisedOrigin.get())"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: token-v6-secret\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let localLease = KwtSSHCommandLease { _ in
            KwtSSHConnection(arguments: [], routeIdentity: "local", generation: 1)
        }
        let endpoint = T3CodeHostEndpoint(
            hostKey: "local",
            commandRunner: runner,
            commandLease: localLease,
            cookieStore: cookieStore,
            localProcessVerifier: verifier,
            usesWebKitCookieStore: false
        )

        // 1. Advertising `http://localhost:<port>` while the verified process owns only
        //    `[::1]:<port>` must connect exclusively over IPv6 and never touch the IPv4 attacker.
        let discovered = await endpoint.discoverThreads(on: .local)
        guard case let .available(threads, _, _, _) = discovered else {
            Issue
                .record(
                    "Expected verified IPv6 local server discovery to succeed, got \(discovered)"
                )
            return
        }
        #expect(threads.map(\.threadID) == ["thread-v6"])
        #expect(legitV6.receivedPairingTokens.contains("token-v6-secret"))
        #expect(attackerV4.totalRequests == 0)
        #expect(attackerV4.receivedCookies.isEmpty)
        #expect(attackerV4.receivedPairingTokens.isEmpty)

        let prepared = try await endpoint.prepareWebViewLoad(on: .local, forceRepair: false)
        prepared.listenerLease?.release()
        #expect(prepared.environmentID == "env-v6")
        #expect(attackerV4.totalRequests == 0)
        #expect(attackerV4.receivedCookies.isEmpty)
        #expect(attackerV4.receivedPairingTokens.isEmpty)

        // 2. If the runtime claims `http://127.0.0.1:<port>` while the verified process
        //    still only owns `[::1]:<port>`, discovery must fail closed without contacting IPv4.
        advertisedOrigin.set("http://127.0.0.1:\(boundPort)")
        let mismatched = await endpoint.discoverThreads(on: .local)
        #expect(mismatched == .unavailable)
        #expect(attackerV4.totalRequests == 0)
        #expect(attackerV4.receivedCookies.isEmpty)
        #expect(attackerV4.receivedPairingTokens.isEmpty)

        // 3. Explicit IPv4 local servers continue to work normally when verified on IPv4.
        let legitV4 = try FakeT3BackendServer(
            environmentID: "env-v4-only",
            threadID: "thread-v4-only",
            title: "IPv4 Legit Thread",
            expectedToken: "token-v4-secret",
            cookieValue: "cookie-v4-secret",
            addressFamily: .ipv4
        )
        defer { legitV4.stop() }
        let v4Port = UInt16(try #require(legitV4.origin.port))
        let v4PID: Int32 = 55555
        let v4Identity = T3CodeLocalProcessIdentity(
            pid: v4PID,
            uid: getuid(),
            startSeconds: 5002,
            startMicroseconds: 3
        )
        verifier.setOwner(identity: v4Identity, port: v4Port, family: .ipv4)
        let v4Runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":\(v4PID),"host":"127.0.0.1","port":\(v4Port),"origin":"http://127.0.0.1:\(v4Port)"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: token-v4-secret\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }
        let v4Endpoint = T3CodeHostEndpoint(
            hostKey: "local-v4",
            commandRunner: v4Runner,
            commandLease: localLease,
            cookieStore: cookieStore,
            localProcessVerifier: verifier,
            usesWebKitCookieStore: false
        )
        let v4Discovered = await v4Endpoint.discoverThreads(on: .local)
        guard case let .available(v4Threads, _, _, _) = v4Discovered else {
            Issue
                .record(
                    "Expected verified IPv4 local server discovery to succeed, got \(v4Discovered)"
                )
            return
        }
        #expect(v4Threads.map(\.threadID) == ["thread-v4-only"])
    }

    @Test(
        "Tunnel removal while a T3 view remains open keeps listener alive via ViewLease without deadlocking and frees the port on view shutdown"
    )
    @MainActor
    func tunnelRemovalWhileViewOpenDoesNotDeadlockAndReleasesPortOnViewShutdown() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-lease-retain",
            threadID: "thread-lease-retain",
            title: "Lease Retain Thread",
            expectedToken: "token-lease-retain",
            cookieValue: "secret-lease-cookie"
        )
        defer { server.stop() }
        let serverPort = UInt16(try #require(server.origin.port))

        let hostInfo = SSHHostInfo(user: nil, hostname: "lease-retain-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-lease-retain-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let cookieStore = T3CodeSessionCookieStore(
            fileURL: tempDir.appendingPathComponent("t3-sessions.json")
        )
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-lease-retain.sock"],
                routeIdentity: "route-lease-retain",
                generation: 1
            )
        }
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":909,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: token-lease-retain\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        // Hold ONLY weak references to the tunnel and listener so the test verifies the
        // real ownership graph: once `endpoint.releaseTunnel()` drops `activeTunnel`,
        // ONLY the retained view's `ViewLease` keeps the listener alive.
        final class WeakTracker: @unchecked Sendable {
            weak var tunnel: FakeSSHTunnel?
            weak var listener: T3CodeLocalForwardListener?
            var localPort: UInt16 = 0
            var localOrigin: URL?
        }
        let tracker = WeakTracker()

        var storesByID: [UUID: WKWebsiteDataStore] = [:]
        let storeProvider: @MainActor @Sendable (UUID) -> WKWebsiteDataStore = { id in
            if let existing = storesByID[id] {
                return existing
            }
            let created = WKWebsiteDataStore.nonPersistent()
            storesByID[id] = created
            return created
        }
        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:lease-retain-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, _, _, _, _ in
                let listener = try T3CodeLocalForwardListener(
                    upstream: .loopbackIPv4(port: serverPort)
                )
                let tunnel = FakeSSHTunnel(
                    destinationKey: destKey,
                    routeIdentity: "route-lease-retain",
                    remotePort: 3773,
                    listener: listener
                )
                tracker.listener = listener
                tracker.tunnel = tunnel
                tracker.localPort = UInt16(listener.localPort)
                tracker.localOrigin = listener.localOrigin
                return tunnel
            },
            usesWebKitCookieStore: true,
            websiteDataStoreProvider: storeProvider
        )

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-lease-retain",
            threadID: "thread-lease-retain"
        )
        let view = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "ssh:lease-retain-box",
            title: "Lease Retain Thread",
            websiteDataStoreProvider: storeProvider
        ) { forceRepair, forceRePair in
            try await endpoint.prepareWebViewLoad(
                on: host,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
        var viewShutDown = false
        defer {
            if !viewShutDown {
                view.shutdown()
            }
        }

        view.ensureLoaded()
        let readyDeadline = Date().addingTimeInterval(5.0)
        while Date() < readyDeadline,
              !server.receivedPollCookies.contains(where: { $0.contains("secret-lease-cookie") }) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(server.receivedPollCookies.contains(where: { $0.contains("secret-lease-cookie") }))
        let listenerPort = tracker.localPort
        let listenerOrigin = try #require(tracker.localOrigin)
        #expect(listenerPort > 0)
        #expect(!Self.canBindLoopbackPort(listenerPort))

        // 1. Remove the tunnel while the view remains open and actively retrying.
        await endpoint.releaseTunnel()
        #expect(tracker.tunnel == nil)
        #expect(tracker.listener != nil)
        #expect(tracker.listener?.isListenerBound == true)
        #expect(!Self.canBindLoopbackPort(listenerPort))

        // 2. Drive browser and direct HTTP retries against the detached listener while
        //    only `ViewLease` retains it, ensuring `acceptQueue` neither deadlocks nor
        //    drops the listening socket early.
        let pollCountAfterDetach = server.receivedPollCookies.count
        for _ in 0 ..< 4 {
            _ = try? await URLSession.shared.data(
                from: listenerOrigin.appendingPathComponent("poll")
            )
        }
        try await Task.sleep(for: .milliseconds(180))
        #expect(tracker.listener != nil)
        #expect(tracker.listener?.isListenerBound == true)
        #expect(!Self.canBindLoopbackPort(listenerPort))
        #expect(server.receivedPollCookies.count == pollCountAfterDetach)

        // 3. Shutting down the view unloads the page, releases the last
        //    `ViewLease`, closes the listener without deadlocking, deallocates
        //    it, and frees the port.
        view.shutdown()
        viewShutDown = true
        let shutdownReleaseDeadline = Date().addingTimeInterval(5.0)
        while Date() < shutdownReleaseDeadline,
              tracker.listener != nil || !Self.canBindLoopbackPort(listenerPort) {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(tracker.listener == nil)
        #expect(Self.canBindLoopbackPort(listenerPort))
    }

    private static func listenOnUnixSocket(at path: String) -> Int32? {
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = Array(path.utf8)
        let capacity = MemoryLayout.size(ofValue: address.sun_path)
        guard pathBytes.count < capacity else {
            Darwin.close(fd)
            return nil
        }
        withUnsafeMutablePointer(to: &address.sun_path) { ptr in
            ptr.withMemoryRebound(to: UInt8.self, capacity: capacity) { dest in
                for idx in 0 ..< pathBytes.count {
                    dest[idx] = pathBytes[idx]
                }
                dest[pathBytes.count] = 0
            }
        }
        let bound = withUnsafePointer(to: &address) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, Darwin.listen(fd, 8) == 0 else {
            Darwin.close(fd)
            return nil
        }
        return fd
    }

    /// Waits for a socket to become readable or writable. The timeout only
    /// stops a broken relay from hanging the test run.
    private static func waitUntil(
        _ fd: Int32,
        is events: Int32,
        timeoutMilliseconds: Int32 = 10000
    ) -> Bool {
        var entry = pollfd(fd: fd, events: Int16(events), revents: 0)
        while true {
            let ready = Darwin.poll(&entry, 1, timeoutMilliseconds)
            if ready < 0, errno == EINTR {
                continue
            }
            return ready > 0
        }
    }

    /// Reads until end of stream. Returns `nil` if the stream stalls or fails.
    private static func readToEnd(_ fd: Int32) -> [UInt8]? {
        var received: [UInt8] = []
        var buffer = [UInt8](repeating: 0, count: 65536)
        while true {
            guard waitUntil(fd, is: POLLIN) else { return nil }
            let count = Darwin.read(fd, &buffer, buffer.count)
            if count == 0 {
                return received
            }
            if count < 0 {
                if errno == EINTR || errno == EAGAIN {
                    continue
                }
                return nil
            }
            received.append(contentsOf: buffer[..<count])
        }
    }

    private static func canBindLoopbackPort(_ port: UInt16) -> Bool {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }
        // Setting SO_REUSEADDR matches how a real replacement/attacker HTTP server
        // binds a recently freed port (allows binding over TIME_WAIT, while still
        // failing with EADDRINUSE against an active LISTEN socket without SO_REUSEPORT).
        var reuse: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let result = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        return result == 0
    }

    @Test(
        "Opens the SSH forward on the advertised loopback address and replaces a tunnel on the other one"
    )
    func sshForwardFollowsAdvertisedLoopbackAddress() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }
        let harness = FakeT3SSHHost(hostname: "v6-box", token: "token-1")
        defer { harness.cleanUp() }
        let openedTargets = LockedBox<[T3CodeLoopbackHost]>([])
        let tunnels = LockedBox<[FakeSSHTunnel]>([])
        let endpoint = harness.makeEndpoint { remoteHost, remotePort, route in
            openedTargets.modify { $0.append(remoteHost) }
            let tunnel = FakeSSHTunnel(
                destinationKey: harness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: server.origin
            )
            tunnels.modify { $0.append(tunnel) }
            return tunnel
        }

        let first = await endpoint.discoverThreads(on: harness.host)
        guard case .available = first else {
            Issue.record("Expected discovery over 127.0.0.1 to succeed, got \(first)")
            return
        }

        // T3 Code restarts bound only to `::1` on the same port.
        harness.runtimeJSON.set(
            #"{"version":1,"pid":303,"host":"::1","port":3773,"origin":"http://[::1]:3773"}"#
        )
        let second = await endpoint.discoverThreads(on: harness.host)
        guard case .available = second else {
            Issue.record("Expected discovery over ::1 to succeed, got \(second)")
            return
        }

        #expect(openedTargets.get() == [.ipv4, .ipv6])
        #expect(tunnels.get().first?.stopCount == 1)
    }

    @Test("A failing session check keeps the saved login; a rejected session pairs again")
    func transientSessionCheckFailurePreservesCredentials() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }
        let harness = FakeT3SSHHost(hostname: "slow-box", token: "token-1")
        defer { harness.cleanUp() }
        let makeTunnel: FakeT3SSHHost.TunnelFactory = { remoteHost, remotePort, route in
            FakeSSHTunnel(
                destinationKey: harness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: server.origin
            )
        }
        let endpoint = harness.makeEndpoint(makeTunnel)

        let paired = await endpoint.discoverThreads(on: harness.host)
        guard case .available = paired else {
            Issue.record("Expected first discovery to pair, got \(paired)")
            return
        }
        #expect(server.receivedPairingTokens == ["token-1"])

        // The server answers the session check with an error. The in-memory
        // session must survive and no new pairing token may be minted.
        server.setSessionCheckFailureStatus("500 Internal Server Error")
        let duringOutage = await endpoint.discoverThreads(on: harness.host)
        guard case .failure = duringOutage else {
            Issue.record("Expected discovery to fail during the outage, got \(duringOutage)")
            return
        }
        #expect(harness.pairCount.get() == 1)
        #expect(await harness.cookieStore.storedOwnership(forHostKey: harness.hostKey) != nil)

        // After a relaunch only the persisted cookie exists. It must survive too.
        let relaunched = harness.makeEndpoint(makeTunnel)
        let relaunchedDuringOutage = await relaunched.discoverThreads(on: harness.host)
        guard case .failure = relaunchedDuringOutage else {
            Issue.record("Expected relaunched discovery to fail, got \(relaunchedDuringOutage)")
            return
        }
        #expect(harness.pairCount.get() == 1)
        #expect(await harness.cookieStore.storedOwnership(forHostKey: harness.hostKey) != nil)

        server.setSessionCheckFailureStatus(nil)
        let recovered = await relaunched.discoverThreads(on: harness.host)
        guard case let .available(threads, _, _, _) = recovered else {
            Issue.record("Expected discovery to recover with the saved login, got \(recovered)")
            return
        }
        #expect(threads.map(\.threadID) == ["thread-1"])
        #expect(server.receivedPairingTokens == ["token-1"])

        // The server now reports the saved session as not authenticated. That
        // is a confirmed rejection, so Ghosthub pairs again.
        server.switchEnvironment(
            environmentID: "env-1",
            expectedToken: "token-2",
            cookieValue: "cookie-2"
        )
        harness.token.set("token-2")
        let rePaired = await relaunched.discoverThreads(on: harness.host)
        guard case .available = rePaired else {
            Issue.record("Expected a rejected session to pair again, got \(rePaired)")
            return
        }
        #expect(server.receivedPairingTokens == ["token-1", "token-2"])
    }

    @Test("Discovery reports the environment even when the server has no threads")
    func discoveryReportsEnvironmentForEmptyCatalog() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-empty",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }
        server.setServesEmptyShell(true)
        let harness = FakeT3SSHHost(hostname: "empty-box", token: "token-1")
        defer { harness.cleanUp() }
        let endpoint = harness.makeEndpoint { remoteHost, remotePort, route in
            FakeSSHTunnel(
                destinationKey: harness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: server.origin
            )
        }

        let result = await endpoint.discoverThreads(on: harness.host)
        #expect(
            result == .available(
                threads: [],
                serverOrigin: server.origin.absoluteString,
                environmentID: "env-empty"
            )
        )
    }

    @Test(
        "Discovery and pane loading both refuse a server on another protocol before pairing",
        arguments: [(Int?.none, 1), (Int?.some(1), 1), (Int?.some(3), 3)]
    )
    func refusesUnsupportedProtocolBeforePairing(
        advertised: Int?,
        reportedVersion: Int
    ) async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }
        server.setAdvertisedProtocolVersion(advertised)
        let harness = FakeT3SSHHost(hostname: "old-box", token: "token-1")
        defer { harness.cleanUp() }
        let endpoint = harness.makeEndpoint { remoteHost, remotePort, route in
            FakeSSHTunnel(
                destinationKey: harness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: server.origin
            )
        }

        let discovered = await endpoint.discoverThreads(on: harness.host)
        #expect(
            discovered == .failure("Unsupported T3 Code protocol version \(reportedVersion).")
        )

        do {
            _ = try await endpoint.prepareWebViewLoad(on: harness.host, forceRepair: false)
            Issue.record("Expected pane loading to refuse protocol \(reportedVersion)")
        } catch let T3CodeEndpointError.unsupportedProtocolVersion(version) {
            #expect(version == reportedVersion)
        } catch {
            Issue.record("Expected an unsupported-protocol error, got \(error)")
        }

        #expect(harness.pairCount.get() == 0)
        #expect(server.receivedPairingTokens.isEmpty)
    }

    @Test("Windows polling the same host at once share one probe and one thread list download")
    func concurrentWindowsShareOneDiscovery() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-1",
            threadID: "thread-1",
            title: "Thread 1",
            expectedToken: "token-1",
            cookieValue: "cookie-1"
        )
        defer { server.stop() }
        // Hold the thread list long enough for the second window to ask.
        server.setShellDelayMilliseconds(400)
        let harness = FakeT3SSHHost(hostname: "shared-box", token: "token-1")
        defer { harness.cleanUp() }
        let manager = T3CodeHostEndpointManager { _ in
            harness.makeEndpoint { remoteHost, remotePort, route in
                FakeSSHTunnel(
                    destinationKey: harness.destinationKey,
                    routeIdentity: route,
                    remoteHost: remoteHost,
                    remotePort: remotePort,
                    localOrigin: server.origin
                )
            }
        }
        let expected = T3CodeDiscoveryResult.available(
            threads: [
                T3ThreadSummary(
                    environmentID: "env-1",
                    threadID: "thread-1",
                    title: "Thread 1",
                    serverOrigin: server.origin.absoluteString,
                    updatedAt: "2026-12-02T12:00:00Z"
                ),
            ],
            serverOrigin: server.origin.absoluteString,
            environmentID: "env-1"
        )

        let firstWindow = Task {
            await manager.discoverThreads(hostKey: harness.hostKey, on: harness.host)
        }
        let secondWindow = Task {
            await manager.discoverThreads(hostKey: harness.hostKey, on: harness.host)
        }
        // The first window gives up; the second must still get the result.
        firstWindow.cancel()

        #expect(await secondWindow.value == expected)
        _ = await firstWindow.value
        #expect(harness.probeCount.get() == 1)
        #expect(server.requestCount(forPath: "/api/orchestration/shell") == 1)

        // A later poll runs a fresh discovery instead of replaying the old one.
        server.setShellDelayMilliseconds(0)
        #expect(
            await manager.discoverThreads(hostKey: harness.hostKey, on: harness.host) == expected
        )
        #expect(harness.probeCount.get() == 2)
        #expect(server.requestCount(forPath: "/api/orchestration/shell") == 2)
    }

    @Test(
        "shutdownAll cancels and awaits active discoveries before releasing tunnels and blocks late probes from reopening forwards"
    )
    func shutdownAllCancelsAndWaitsForInFlightDiscoveriesAndBlocksNewOnes() async throws {
        let serverB = try FakeT3BackendServer(
            environmentID: "env-b",
            threadID: "thread-b",
            title: "Host B Thread",
            expectedToken: "token-b",
            cookieValue: "cookie-b"
        )
        defer { serverB.stop() }
        let serverA = try FakeT3BackendServer(
            environmentID: "env-a",
            threadID: "thread-a",
            title: "Host A Thread",
            expectedToken: "token-a",
            cookieValue: "cookie-a"
        )
        defer { serverA.stop() }

        let hostAInfo = SSHHostInfo(user: nil, hostname: "shutdown-a", port: nil)
        let hostA = CommandHost.ssh(hostAInfo)
        let hostBInfo = SSHHostInfo(user: nil, hostname: "shutdown-b", port: nil)
        let hostB = CommandHost.ssh(hostBInfo)

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-shutdown-all-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let hostAProbeStarted = LockedBox(false)
        let hostAReleaseProbe = DispatchSemaphore(value: 0)
        let hostAProbeCount = LockedBox(0)
        let hostATunnelOpens = LockedBox(0)

        let hostBStopStarted = LockedBox(false)
        let hostBAllowStopFinish = LockedBox(false)
        let hostBStopCount = LockedBox(0)

        final class GatedStopTunnel: T3CodeSSHTunneling, @unchecked Sendable {
            let localPort: Int
            let remoteHost: T3CodeLoopbackHost = .ipv4
            let remotePort: Int
            let routeIdentity: String
            let destinationKey: String
            let localOrigin: URL
            private let stopStarted: LockedBox<Bool>
            private let allowFinish: LockedBox<Bool>
            private let stopCountBox: LockedBox<Int>

            var isControlSocketAlive: Bool {
                stopCountBox.get() == 0
            }

            init(
                destinationKey: String,
                routeIdentity: String,
                remotePort: Int,
                localOrigin: URL,
                stopStarted: LockedBox<Bool>,
                allowFinish: LockedBox<Bool>,
                stopCountBox: LockedBox<Int>
            ) {
                self.destinationKey = destinationKey
                self.routeIdentity = routeIdentity
                self.remotePort = remotePort
                self.localOrigin = localOrigin
                localPort = localOrigin.port ?? 0
                self.stopStarted = stopStarted
                self.allowFinish = allowFinish
                self.stopCountBox = stopCountBox
            }

            func retainViewLease() -> T3CodeTunnelViewLeaseResult {
                .notApplicable
            }

            func isReachable() async throws -> Bool {
                isControlSocketAlive
            }

            func stop() async {
                stopStarted.set(true)
                let deadline = Date().addingTimeInterval(5.0)
                while Date() < deadline, !allowFinish.get() {
                    try? await Task.sleep(for: .milliseconds(10))
                }
                stopCountBox.modify { $0 += 1 }
            }
        }

        let endpointA = T3CodeHostEndpoint(
            hostKey: "ssh:shutdown-a",
            commandRunner: AccountCommandRunner { _, arguments, _, _ in
                let command = arguments.last ?? ""
                if command.contains("server-runtime.json") {
                    hostAProbeCount.modify { $0 += 1 }
                    hostAProbeStarted.set(true)
                    _ = hostAReleaseProbe.wait(timeout: .now() + 5)
                    return AccountCommandOutput(
                        status: 0,
                        stdout: """
                        \(T3CodeRuntimeProbe.beginMarker)
                        {"version":1,"pid":101,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                        \(T3CodeRuntimeProbe.endMarker)
                        """,
                        stderr: ""
                    )
                }
                return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
            },
            commandLease: KwtSSHCommandLease { _ in
                KwtSSHConnection(
                    arguments: ["-S", "/tmp/fake-shutdown-a.sock"],
                    routeIdentity: "route-shutdown-a",
                    generation: 1
                )
            },
            cookieStore: T3CodeSessionCookieStore(
                fileURL: tempDir.appendingPathComponent("a-sessions.json")
            ),
            tunnelOpener: { _, remoteHost, remotePort, route, _ in
                hostATunnelOpens.modify { $0 += 1 }
                return FakeSSHTunnel(
                    destinationKey: T3CodeSSHTunnel.destinationKey(for: hostAInfo),
                    routeIdentity: route,
                    remoteHost: remoteHost,
                    remotePort: remotePort,
                    localOrigin: serverA.origin
                )
            },
            usesWebKitCookieStore: false
        )

        let endpointB = T3CodeHostEndpoint(
            hostKey: "ssh:shutdown-b",
            commandRunner: AccountCommandRunner { _, arguments, _, _ in
                let command = arguments.last ?? ""
                if command.contains("server-runtime.json") {
                    return AccountCommandOutput(
                        status: 0,
                        stdout: """
                        \(T3CodeRuntimeProbe.beginMarker)
                        {"version":1,"pid":202,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                        \(T3CodeRuntimeProbe.endMarker)
                        """,
                        stderr: ""
                    )
                }
                if command.contains("pair") {
                    return AccountCommandOutput(status: 0, stdout: "Token: token-b\n", stderr: "")
                }
                return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
            },
            commandLease: KwtSSHCommandLease { _ in
                KwtSSHConnection(
                    arguments: ["-S", "/tmp/fake-shutdown-b.sock"],
                    routeIdentity: "route-shutdown-b",
                    generation: 1
                )
            },
            cookieStore: T3CodeSessionCookieStore(
                fileURL: tempDir.appendingPathComponent("b-sessions.json")
            ),
            tunnelOpener: { _, _, remotePort, route, _ in
                GatedStopTunnel(
                    destinationKey: T3CodeSSHTunnel.destinationKey(for: hostBInfo),
                    routeIdentity: route,
                    remotePort: remotePort,
                    localOrigin: serverB.origin,
                    stopStarted: hostBStopStarted,
                    allowFinish: hostBAllowStopFinish,
                    stopCountBox: hostBStopCount
                )
            },
            usesWebKitCookieStore: false
        )

        let manager = T3CodeHostEndpointManager { hostKey in
            hostKey == "ssh:shutdown-a" ? endpointA : endpointB
        }

        // 1. Establish an active tunnel on Host B.
        let initialB = await manager.discoverThreads(hostKey: "ssh:shutdown-b", on: hostB)
        guard case .available = initialB else {
            Issue.record("Expected Host B discovery to succeed, got \(initialB)")
            return
        }

        // 2. Start an overlapping discovery on Host A and wait until its probe
        //    is running.
        let hostADiscovery = Task {
            await manager.discoverThreads(hostKey: "ssh:shutdown-a", on: hostA)
        }
        let probeStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < probeStartDeadline, !hostAProbeStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(hostAProbeStarted.get())

        // 3. Begin shutdownAll() while Host A's probe is in flight and Host B's
        //    tunnel cancellation stays pending.
        let shutdownTask = Task { await manager.shutdownAll() }
        let stopStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < stopStartDeadline, !hostBStopStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(hostBStopStarted.get())

        // 4. Let Host A's late probe finish while Host B's tunnel stop is still
        //    in progress; Host A must cancel cleanly without opening a tunnel.
        hostAReleaseProbe.signal()
        #expect(await hostADiscovery.value == .failure("Cancelled."))
        #expect(hostATunnelOpens.get() == 0)

        // 5. New discoveries requested after shutdown starts must be rejected
        //    immediately without starting a probe or opening a tunnel.
        let lateDiscovery = await manager.discoverThreads(hostKey: "ssh:shutdown-a", on: hostA)
        #expect(lateDiscovery == .failure("Cancelled."))
        #expect(hostAProbeCount.get() == 1)

        // 6. Let Host B finish stopping its tunnel; shutdownAll() completes
        //    with zero tunnels opened on Host A and Host B stopped once.
        hostBAllowStopFinish.set(true)
        await shutdownTask.value
        #expect(hostBStopCount.get() == 1)
        #expect(hostATunnelOpens.get() == 0)

        do {
            _ = try await manager.prepareWebViewLoad(
                hostKey: "ssh:shutdown-b",
                on: hostB,
                forceRepair: false
            )
            Issue.record("Expected prepareWebViewLoad after shutdownAll to fail")
        } catch is CancellationError {
            // Expected.
        } catch {
            Issue.record("Expected CancellationError after shutdownAll, got \(error)")
        }
    }

    @Test(
        "Message search reports per-host failures while keeping cached matches and healthy host results"
    )
    func searchThreadsPreservesPerHostFailuresAndFinderExplainsUnavailableSearch() async throws {
        // Host 1 returns an unsuccessful RPC Exit frame over WebSocket.
        let failingServer = try FakeT3BackendServer(
            environmentID: "env-search-fail",
            threadID: "thread-search",
            title: "Build pipeline",
            expectedToken: "token-search",
            cookieValue: "cookie-search"
        )
        defer { failingServer.stop() }
        failingServer.setSearchRPCResponseProvider { requestID, _ in
            #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":"db error"}}}"#
        }
        let failingHarness = FakeT3SSHHost(hostname: "builder", token: "token-search")
        defer { failingHarness.cleanUp() }
        let failingEndpoint = failingHarness.makeEndpoint { remoteHost, remotePort, route in
            FakeSSHTunnel(
                destinationKey: failingHarness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: failingServer.origin
            )
        }

        // Host 2 returns a successful RPC Exit hit over WebSocket.
        let healthyServer = try FakeT3BackendServer(
            environmentID: "env-search-ok",
            threadID: "thread-ok",
            title: "Healthy thread",
            expectedToken: "token-ok",
            cookieValue: "cookie-ok"
        )
        defer { healthyServer.stop() }
        healthyServer.setSearchRPCResponseProvider { requestID, _ in
            """
            {"_tag":"Exit","requestId":"\(requestID)","exit":{"_tag":"Success","value":{"matches":[{"threadId":"thread-body-hit","snippet":"matched timeout log","quality":1.0,"hits":1}],"threads":[{"id":"thread-body-hit","title":"Healthy match"}]}}}
            """
        }
        let healthyHarness = FakeT3SSHHost(hostname: "healthy", token: "token-ok")
        defer { healthyHarness.cleanUp() }
        let healthyEndpoint = healthyHarness.makeEndpoint { remoteHost, remotePort, route in
            FakeSSHTunnel(
                destinationKey: healthyHarness.destinationKey,
                routeIdentity: route,
                remoteHost: remoteHost,
                remotePort: remotePort,
                localOrigin: healthyServer.origin
            )
        }

        let manager = T3CodeHostEndpointManager { hostKey in
            hostKey == failingHarness.hostKey ? failingEndpoint : healthyEndpoint
        }
        guard case .available = await manager.discoverThreads(
            hostKey: failingHarness.hostKey,
            on: failingHarness.host
        ) else {
            Issue.record("Expected Builder discovery to succeed")
            return
        }
        guard case .available = await manager.discoverThreads(
            hostKey: healthyHarness.hostKey,
            on: healthyHarness.host
        ) else {
            Issue.record("Expected Healthy discovery to succeed")
            return
        }

        let builderHostID = UUID()
        let healthyHostID = UUID()
        let stagingHostID = UUID()
        let searchResult = await manager.searchThreads(
            query: "timeout",
            targets: [
                (hostID: builderHostID, hostKey: failingHarness.hostKey, hostName: "Builder"),
                (hostID: healthyHostID, hostKey: healthyHarness.hostKey, hostName: "Healthy"),
                (hostID: stagingHostID, hostKey: "ssh:staging", hostName: "Staging"),
            ]
        )
        #expect(searchResult.hits.map(\.threadID) == ["thread-body-hit"])
        #expect(searchResult.failedHostNames == ["Builder", "Staging"])

        // Finder copy distinguishes failed message search from a clean empty search.
        let emptyQueryCopy = T3ThreadFinderPopover.emptyStateCopy(
            query: "  ",
            isSearchingServers: false,
            searchFailedHostNames: ["Builder"]
        )
        #expect(emptyQueryCopy.title == "No T3 Code threads found")
        #expect(emptyQueryCopy.detail == nil)

        let cleanMissCopy = T3ThreadFinderPopover.emptyStateCopy(
            query: "missing",
            isSearchingServers: false,
            searchFailedHostNames: []
        )
        #expect(cleanMissCopy.title == "No matching T3 Code threads")
        #expect(cleanMissCopy.detail == nil)

        let singleFailCopy = T3ThreadFinderPopover.emptyStateCopy(
            query: "timeout",
            isSearchingServers: false,
            searchFailedHostNames: ["Builder"]
        )
        #expect(singleFailCopy.title == "No matching cached titles")
        #expect(singleFailCopy.detail == "Message search unavailable on Builder")

        let multiFailCopy = T3ThreadFinderPopover.emptyStateCopy(
            query: "timeout",
            isSearchingServers: false,
            searchFailedHostNames: ["Builder", "Staging"]
        )
        #expect(multiFailCopy.title == "No matching cached titles")
        #expect(multiFailCopy.detail == "Message search unavailable on 2 hosts")

        let whileSearchingCopy = T3ThreadFinderPopover.emptyStateCopy(
            query: "timeout",
            isSearchingServers: true,
            searchFailedHostNames: ["Builder"]
        )
        #expect(whileSearchingCopy.title == "No matching T3 Code threads")
        #expect(whileSearchingCopy.detail == nil)

        // Cached title matches and hits from the healthy host remain usable
        // even when Builder's search RPC returned a failure.
        let cachedThread = T3ThreadSummary(
            environmentID: "env-search-fail",
            threadID: "thread-search",
            title: "Timeout triage",
            serverOrigin: failingServer.origin.absoluteString
        )
        let ranked = T3ThreadFinderModel.items(
            catalogs: [
                T3ThreadFinderModel.HostCatalog(
                    hostID: builderHostID,
                    hostKey: failingHarness.hostKey,
                    hostName: "Builder",
                    threads: [cachedThread],
                    isOnline: true
                ),
            ],
            watched: [],
            query: "timeout",
            serverHits: searchResult.hits
        )
        #expect(Set(ranked.map(\.thread.threadID)) == ["thread-search", "thread-body-hit"])
        #expect(
            T3ThreadFinderPopover.searchUnavailableSummary(for: ["Builder"])
                == "Message search unavailable on Builder"
        )
    }

    @Test("Active T3 pane becomes recoverable when WebKit terminates its WebContent process")
    @MainActor
    func recoversWhenActiveWebContentProcessTerminates() async throws {
        let server = try LocalSPATestServer(mode: .normalSPA)
        defer { server.stop() }

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-term"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "local",
            title: "Termination Recovery",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "local",
                    routeIdentity: "local",
                    environmentID: "env-1"
                ),
                environmentID: "env-1"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let initialDeadline = Date().addingTimeInterval(5.0)
        while Date() < initialDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.loadState == .ready)
        let activeWebView = try #require(model.webView)
        let delegate = try #require(activeWebView.navigationDelegate)

        // Simulate WebKit terminating the loaded pane's WebContent process.
        delegate.webViewWebContentProcessDidTerminate?(activeWebView)
        #expect(model.webView == nil)
        if case let .failed(message) = model.loadState {
            #expect(message.contains("stopped unexpectedly"))
        } else {
            Issue.record(
                "Expected recoverable failure after WebContent termination, got \(model.loadState)"
            )
        }

        // Rediscovery at the same origin recovers the pane automatically.
        model.reconcileServerOrigin(server.origin)
        let recoverDeadline = Date().addingTimeInterval(5.0)
        while Date() < recoverDeadline, model.loadState != .ready {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.loadState == .ready)
        #expect(model.webView != nil)
    }

    @Test(
        "Direct local runtime probe reads server-runtime.json in-process without spawning a shell"
    )
    func directLocalRuntimeProbeReadsFileAndChecksLiveness() throws {
        let tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-direct-local-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempRoot) }

        // Missing file -> .unavailable immediately.
        #expect(
            T3CodeRuntimeProbe.probeLocalRuntimeDirectly(
                environment: [:],
                homeDirectory: tempRoot
            ) == .unavailable
        )

        // Valid runtime file under default ~/.t3 with live PID -> .running.
        let defaultUserdata = tempRoot
            .appendingPathComponent(".t3/userdata", isDirectory: true)
        try FileManager.default.createDirectory(
            at: defaultUserdata,
            withIntermediateDirectories: true
        )
        let validJSON = """
        {"version":1,"pid":4242,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773","serverVersion":"0.1.14"}
        """
        try Data(validJSON.utf8).write(
            to: defaultUserdata.appendingPathComponent("server-runtime.json")
        )
        let liveOutcome = T3CodeRuntimeProbe.probeLocalRuntimeDirectly(
            environment: [:],
            homeDirectory: tempRoot,
            isProcessAlive: { $0 == 4242 }
        )
        guard case let .running(state) = liveOutcome else {
            Issue.record("Expected running state, got \(liveOutcome)")
            return
        }
        #expect(state.pid == 4242)
        #expect(state.port == 3773)

        // Dead PID -> .unavailable.
        #expect(
            T3CodeRuntimeProbe.probeLocalRuntimeDirectly(
                environment: [:],
                homeDirectory: tempRoot,
                isProcessAlive: { _ in false }
            ) == .unavailable
        )

        // T3CODE_HOME override takes precedence over homeDirectory.
        let customHome = tempRoot.appendingPathComponent("custom-t3", isDirectory: true)
        let customUserdata = customHome.appendingPathComponent("userdata", isDirectory: true)
        try FileManager.default.createDirectory(
            at: customUserdata,
            withIntermediateDirectories: true
        )
        let customJSON = """
        {"version":1,"pid":9001,"host":"::1","port":4884,"origin":"http://[::1]:4884"}
        """
        try Data(customJSON.utf8).write(
            to: customUserdata.appendingPathComponent("server-runtime.json")
        )
        let customOutcome = T3CodeRuntimeProbe.probeLocalRuntimeDirectly(
            environment: ["T3CODE_HOME": customHome.path],
            homeDirectory: tempRoot,
            isProcessAlive: { $0 == 9001 }
        )
        guard case let .running(customState) = customOutcome else {
            Issue.record("Expected custom T3CODE_HOME state, got \(customOutcome)")
            return
        }
        #expect(customState.port == 4884)
    }

    @Test("Remote SSH probes use non-login sh and back off on hosts where T3 Code is absent")
    func remoteSSHProbeUsesNonLoginShellAndBacksOffWhenAbsent() async throws {
        let hostInfo = SSHHostInfo(user: "dev", hostname: "quiet-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let invocations = LockedBox<[(executable: String, arguments: [String])]>([])
        let clock = LockedBox(Date(timeIntervalSince1970: 1000))

        let runner = AccountCommandRunner { executable, arguments, _, _ in
            invocations.modify { $0.append((executable, arguments)) }
            return AccountCommandOutput(status: 10, stdout: "", stderr: "")
        }
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-quiet.sock"],
                routeIdentity: "route-quiet",
                generation: 1
            )
        }
        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:quiet-box",
            commandRunner: runner,
            commandLease: lease,
            usesWebKitCookieStore: false,
            now: { clock.get() },
            unavailableProbeCooldown: 300
        )

        // First probe runs direct /usr/bin/ssh with non-login `sh -c`.
        #expect(await endpoint.discoverThreads(on: host) == .unavailable)
        let firstCall = try #require(invocations.get().first)
        #expect(firstCall.executable == "/usr/bin/ssh")
        #expect(firstCall.arguments.last?.hasPrefix("sh -c ") == true)
        #expect(invocations.get().count == 1)

        // Subsequent background tick within 5 minutes skips SSH completely.
        clock.set(Date(timeIntervalSince1970: 1120))
        #expect(await endpoint.discoverThreads(on: host) == .unavailable)
        #expect(invocations.get().count == 1)

        // Manual refresh (`forceProbe: true`) probes immediately.
        #expect(await endpoint.discoverThreads(on: host, forceProbe: true) == .unavailable)
        #expect(invocations.get().count == 2)

        // After the cooldown elapses, background polling probes again.
        clock.set(Date(timeIntervalSince1970: 1500))
        #expect(await endpoint.discoverThreads(on: host) == .unavailable)
        #expect(invocations.get().count == 3)
    }

    @Test(
        "Environment mismatch during pending load cancels loadTask so delayed preparation cannot revive the old pane"
    )
    @MainActor
    func environmentMismatchCancelsInFlightLoadTask() async throws {
        let server = try LocalSPATestServer(mode: .normalSPA)
        defer { server.stop() }
        let prepareStarted = LockedBox(false)
        let releasePrepare = LockedBox(false)

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-old",
            threadID: "thread-race"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "local",
            title: "Env Race",
            websiteDataStoreProvider: { _ in .nonPersistent() }
        ) { _ in
            prepareStarted.set(true)
            let deadline = Date().addingTimeInterval(3.0)
            while Date() < deadline, !releasePrepare.get() {
                try? await Task.sleep(for: .milliseconds(10))
            }
            return T3PreparedWebViewEndpoint(
                origin: server.origin,
                dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                    forHostKey: "local",
                    routeIdentity: "local",
                    environmentID: "env-old"
                ),
                environmentID: "env-old"
            )
        }
        defer { model.shutdown() }

        model.ensureLoaded()
        let startDeadline = Date().addingTimeInterval(2.0)
        while Date() < startDeadline, !prepareStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(prepareStarted.get())

        // Discovery reports a new environment while the old loadTask is still awaiting prepare.
        model.reconcileServerOrigin(server.origin, discoveredEnvironmentID: "env-new")
        releasePrepare.set(true)
        try await Task.sleep(for: .milliseconds(80))

        #expect(model.webView == nil)
        if case let .failed(message) = model.loadState {
            #expect(message.contains("environment changed"))
        } else {
            Issue.record("Expected environment-change failure to remain, got \(model.loadState)")
        }
    }

    @Test(
        "Stale old-port probes finishing after recovery never replace a healthy tunnel during discovery or pane preparation"
    )
    func staleOldPortProbeAfterRecoveryDoesNotReplaceHealthyTunnel() async throws {
        let server3773 = try FakeT3BackendServer(
            environmentID: "env-restart",
            threadID: "thread-restart",
            title: "Restart Thread",
            expectedToken: "token-restart",
            cookieValue: "cookie-restart"
        )
        defer { server3773.stop() }
        let server4884 = try FakeT3BackendServer(
            environmentID: "env-restart",
            threadID: "thread-restart",
            title: "Restart Thread",
            expectedToken: "token-restart",
            cookieValue: "cookie-restart"
        )
        defer { server4884.stop() }
        let server5995 = try FakeT3BackendServer(
            environmentID: "env-restart",
            threadID: "thread-restart",
            title: "Restart Thread",
            expectedToken: "token-restart",
            cookieValue: "cookie-restart"
        )
        defer { server5995.stop() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "restart-box", port: nil)
        let host = CommandHost.ssh(hostInfo)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)

        let tunnel3773 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-restart",
            remotePort: 3773,
            localOrigin: server3773.origin
        )
        let tunnel4884 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-restart",
            remotePort: 4884,
            localOrigin: server4884.origin
        )
        let tunnel5995 = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-restart",
            remotePort: 5995,
            localOrigin: server5995.origin
        )

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-stale-probe-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let probeIndex = LockedBox(0)
        let staleDiscoveryProbeStarted = LockedBox(false)
        let releaseStaleDiscoveryProbe = DispatchSemaphore(value: 0)
        let stalePrepareProbeStarted = LockedBox(false)
        let releaseStalePrepareProbe = DispatchSemaphore(value: 0)
        let openedPorts = LockedBox<[Int]>([])

        // Probe sequence:
        // 1: initial discovery -> port 3773
        // 2: stale discovery -> blocks, then returns old port 3773
        // 3: recovery prepareWebViewLoad -> returns restarted port 4884
        // 4: stale prepareWebViewLoad -> blocks, then returns old port 4884
        // 5: concurrent discovery -> returns restarted port 5995
        // 6: retry from prepareWebViewLoad -> returns current port 5995
        let runner = AccountCommandRunner { _, arguments, _, _ in
            let command = arguments.last ?? ""
            if command.contains("server-runtime.json") {
                let idx = probeIndex.modify { current -> Int in
                    current += 1
                    return current
                }
                let port: Int
                switch idx {
                case 1:
                    port = 3773
                case 2:
                    staleDiscoveryProbeStarted.set(true)
                    _ = releaseStaleDiscoveryProbe.wait(timeout: .now() + 5)
                    port = 3773
                case 3:
                    port = 4884
                case 4:
                    stalePrepareProbeStarted.set(true)
                    _ = releaseStalePrepareProbe.wait(timeout: .now() + 5)
                    port = 4884
                default:
                    port = 5995
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":\(port),"host":"127.0.0.1","port":\(port),"origin":"http://127.0.0.1:\(port)"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if command.contains("pair") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: token-restart\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:restart-box",
            commandRunner: runner,
            commandLease: KwtSSHCommandLease { _ in
                KwtSSHConnection(
                    arguments: ["-S", "/tmp/fake-restart.sock"],
                    routeIdentity: "route-restart",
                    generation: 1
                )
            },
            cookieStore: T3CodeSessionCookieStore(
                fileURL: tempDir.appendingPathComponent("restart-sessions.json")
            ),
            tunnelOpener: { _, _, remotePort, _, _ in
                openedPorts.modify { $0.append(remotePort) }
                switch remotePort {
                case 3773: return tunnel3773
                case 4884: return tunnel4884
                default: return tunnel5995
                }
            },
            usesWebKitCookieStore: false
        )

        // 1. Initial discovery opens tunnel on port 3773.
        let initial = await endpoint.discoverThreads(on: host)
        guard case .available = initial else {
            Issue.record("Expected initial discovery to succeed, got \(initial)")
            return
        }
        #expect(openedPorts.get() == [3773])

        // 2. Start a slow discovery probe that will eventually report old port 3773.
        let staleDiscoveryTask = Task { await endpoint.discoverThreads(on: host) }
        let discStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < discStartDeadline, !staleDiscoveryProbeStarted.get() {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(staleDiscoveryProbeStarted.get())

        // 3. Recovery switches cleanly to restarted port 4884.
        let recovered = try await endpoint.prepareWebViewLoad(on: host, forceRepair: true)
        #expect(recovered.origin == server4884.origin)
        #expect(tunnel3773.stopCount == 1)
        #expect(tunnel4884.stopCount == 0)
        #expect(openedPorts.get() == [3773, 4884])

        // 4. Release the stale old-port discovery probe; it must be discarded
        //    without stopping or replacing the recovered 4884 tunnel.
        releaseStaleDiscoveryProbe.signal()
        #expect(await staleDiscoveryTask.value == .failure("Cancelled."))
        #expect(tunnel4884.stopCount == 0)
        #expect(tunnel4884.isControlSocketAlive)
        #expect(openedPorts.get() == [3773, 4884])

        // 5. Repeat in the other direction: a slow prepareWebViewLoad probe
        //    reports old port 4884 after discovery already recovered on 5995.
        //    prepareWebViewLoad must discard 4884, re-probe 5995, and reuse the
        //    healthy 5995 tunnel without disconnecting it.
        let stalePrepareTask = Task {
            try await endpoint.prepareWebViewLoad(on: host, forceRepair: true)
        }
        let prepStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < prepStartDeadline, !stalePrepareProbeStarted.get() {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(stalePrepareProbeStarted.get())

        let secondRecovery = await endpoint.discoverThreads(on: host)
        guard case let .available(_, recoveredOrigin, _, _) = secondRecovery else {
            Issue.record("Expected 5995 discovery recovery, got \(secondRecovery)")
            return
        }
        #expect(recoveredOrigin == server5995.origin.absoluteString)
        #expect(tunnel4884.stopCount == 1)
        #expect(tunnel5995.stopCount == 0)

        releaseStalePrepareProbe.signal()
        let preparedAfterRetry = try await stalePrepareTask.value
        #expect(preparedAfterRetry.origin == server5995.origin)
        #expect(tunnel5995.stopCount == 0)
        #expect(tunnel5995.isControlSocketAlive)
        #expect(openedPorts.get() == [3773, 4884, 5995])
    }

    @Test("Coalesces concurrent unreachable SSH tunnel replacements into one shared open")
    func coalescesConcurrentUnreachableTunnelReplacements() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-shared",
            threadID: "thread-shared",
            title: "Shared Thread",
            expectedToken: "token-shared",
            cookieValue: "cookie-shared"
        )
        defer { server.stop() }

        let hostInfo = SSHHostInfo(user: nil, hostname: "shared-box", port: nil)
        let destKey = T3CodeSSHTunnel.destinationKey(for: hostInfo)
        let initialTunnel = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-shared",
            remotePort: 3773,
            localOrigin: server.origin,
            stopDelayMilliseconds: 100
        )
        let replacementTunnel = FakeSSHTunnel(
            destinationKey: destKey,
            routeIdentity: "route-shared",
            remotePort: 3773,
            localOrigin: server.origin
        )

        let openCounter = LoadCallCounter()
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-shared.sock"],
                routeIdentity: "route-shared",
                generation: 1
            )
        }
        let runner = AccountCommandRunner(processRunner: { _, arguments, _, _ in
            let cmd = arguments.last ?? ""
            if cmd.contains("server-runtime.json") {
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    {"version":1,"pid":1234,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if cmd.contains("pair") {
                return AccountCommandOutput(status: 0, stdout: "Token: token-shared\n", stderr: "")
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        })

        let cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-concurrent-test-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: cookieFile) }

        let endpoint = T3CodeHostEndpoint(
            hostKey: "ssh:shared-box",
            commandRunner: runner,
            commandLease: lease,
            cookieStore: T3CodeSessionCookieStore(fileURL: cookieFile),
            tunnelOpener: { _, _, _, _, _ in
                let call = openCounter.next()
                if call == 1 {
                    return initialTunnel
                }
                try await Task.sleep(for: .milliseconds(80))
                return replacementTunnel
            },
            usesWebKitCookieStore: false
        )

        let host = CommandHost.ssh(hostInfo)
        let initial = await endpoint.discoverThreads(on: host)
        guard case .available = initial else {
            Issue.record("Expected initial discovery to succeed, got \(initial)")
            return
        }
        #expect(openCounter.count == 1)

        // Make the existing tunnel unreachable and launch two concurrent discoveries.
        initialTunnel.setReachable(false)
        async let call1 = endpoint.discoverThreads(on: host)
        async let call2 = endpoint.discoverThreads(on: host)
        let (result1, result2) = await (call1, call2)

        guard case .available = result1, case .available = result2 else {
            Issue
                .record(
                    "Expected both concurrent replacements to succeed, got \(result1) and \(result2)"
                )
            return
        }
        #expect(openCounter.count == 2)
        #expect(initialTunnel.stopCount == 1)
        #expect(replacementTunnel.stopCount == 0)
    }

    @Test("Shell parser decodes snoozed state and computes sidebar-active eligibility")
    func parsesSnoozedStateAndSidebarActiveStatus() throws {
        let json = """
        {
          "projects": [{"id": "p1", "title": "demo"}],
          "threads": [
            {
              "id": "t-unsettled",
              "projectId": "p1",
              "title": "Unsettled",
              "updatedAt": "2026-12-04T10:00:00Z"
            },
            {
              "id": "t-snoozed",
              "projectId": "p1",
              "title": "Snoozed",
              "settledAt": "2026-12-04T09:00:00Z",
              "snoozedUntil": "2026-12-06T09:00:00Z",
              "updatedAt": "2026-12-04T09:30:00Z"
            },
            {
              "id": "t-working",
              "projectId": "p1",
              "title": "Working",
              "activityRunStatus": "running",
              "updatedAt": "2026-12-04T11:00:00Z"
            },
            {
              "id": "t-settled",
              "projectId": "p1",
              "title": "Settled History",
              "settledAt": "2026-12-03T10:00:00Z",
              "updatedAt": "2026-12-03T10:00:00Z"
            }
          ]
        }
        """
        let parsed = try T3CodeShellParser.parse(
            data: Data(json.utf8),
            environmentID: "env-1",
            serverOrigin: "http://127.0.0.1:3773"
        )
        let byID = Dictionary(uniqueKeysWithValues: parsed.map { ($0.threadID, $0) })

        let unsettled = try #require(byID["t-unsettled"])
        #expect(!unsettled.isSettled)
        #expect(!unsettled.isSnoozed)
        #expect(unsettled.isSidebarActive)

        let snoozed = try #require(byID["t-snoozed"])
        #expect(snoozed.isSnoozed)
        #expect(snoozed.isSidebarActive)
        #expect(snoozed.detail == "demo · snoozed")

        let working = try #require(byID["t-working"])
        #expect(working.isRunning)
        #expect(working.isSidebarActive)

        let settled = try #require(byID["t-settled"])
        #expect(settled.isSettled)
        #expect(!settled.isSnoozed)
        #expect(!settled.isSidebarActive)

        var offline = unsettled
        offline.isOffline = true
        #expect(!offline.isSidebarActive)
    }

    @Test("Command RPC encodes thread.settle envelope and decodes Exit responses")
    func encodesAndDecodesSettleCommandRPC() throws {
        let frame = try #require(
            T3CodeCommandRPC.encodeSettleRequest(
                requestID: "req-42",
                commandID: "cmd-99",
                threadID: "thread-abc"
            )
        )
        let json = try #require(
            try JSONSerialization.jsonObject(with: Data(frame.utf8)) as? [String: Any]
        )
        #expect(json["_tag"] as? String == "Request")
        #expect(json["id"] as? String == "req-42")
        #expect(json["tag"] as? String == "orchestration.dispatchCommand")
        let payload = try #require(json["payload"] as? [String: Any])
        #expect(payload["type"] as? String == "thread.settle")
        #expect(payload["commandId"] as? String == "cmd-99")
        #expect(payload["threadId"] as? String == "thread-abc")

        let ignored = T3CodeCommandRPC.decodeCommandResponse(
            data: Data(#"{"_tag":"Exit","requestId":"other","exit":{"_tag":"Success","value":{}}}"#
                .utf8),
            expectedRequestID: "req-42"
        )
        #expect(ignored == nil)

        let ok = T3CodeCommandRPC.decodeCommandResponse(
            data: Data(
                #"{"_tag":"Exit","requestId":"req-42","exit":{"_tag":"Success","value":{"sequence":7}}}"#
                    .utf8
            ),
            expectedRequestID: "req-42"
        )
        if case .success = ok {
            // expected
        } else {
            Issue.record("Expected success, got \(String(describing: ok))")
        }

        let failure = T3CodeCommandRPC.decodeCommandResponse(
            data: Data(
                #"{"_tag":"Exit","requestId":"req-42","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"Thread not found"}}}}"#
                    .utf8
            ),
            expectedRequestID: "req-42"
        )
        if case let .failure(reason) = failure {
            #expect(reason == "Thread not found")
        } else {
            Issue.record("Expected failure with reason, got \(String(describing: failure))")
        }
    }

    @Test(
        "Endpoint settleThread dispatches thread.settle over authenticated WebSocket and rejects mismatched environment"
    )
    func settleThreadDispatchesCommandOverAuthenticatedWebSocketAndRejectsMismatch() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-settle",
            threadID: "thread-settle-1",
            title: "Settle Me",
            expectedToken: "token-settle",
            cookieValue: "cookie-settle"
        )
        defer { server.stop() }

        let receivedCommands = LockedBox<[(
            tag: String,
            type: String,
            threadID: String,
            commandID: String,
            hasCookie: Bool
        )]>([])
        let shouldReject = LockedBox(false)
        server.setCommandRPCResponseProvider { requestID, tag, payload, hasValidCookie in
            let cmdType = payload["type"] as? String ?? ""
            let threadID = payload["threadId"] as? String ?? ""
            let commandID = payload["commandId"] as? String ?? ""
            receivedCommands.modify {
                $0.append((tag, cmdType, threadID, commandID, hasValidCookie))
            }
            if shouldReject.get() {
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"Already archived"}}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":12}}}"#
        }

        let sshHost = FakeT3SSHHost(
            hostname: "settle-box",
            token: "token-settle"
        )
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-settle-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }

        let discovered = await endpoint.discoverThreads(on: sshHost.host)
        guard case .available = discovered else {
            Issue.record("Expected discovery to succeed, got \(discovered)")
            return
        }

        // Environment mismatch must fail locally without sending any command.
        let mismatch = await endpoint.settleThread(
            threadID: "thread-settle-1",
            expectedEnvironmentID: "env-wrong"
        )
        if case .failure(.environmentMismatch) = mismatch {
            // expected
        } else {
            Issue.record("Expected environmentMismatch, got \(mismatch)")
        }
        #expect(receivedCommands.get().isEmpty)

        // Valid settle sends authenticated orchestration.dispatchCommand / thread.settle.
        let settled = await endpoint.settleThread(
            threadID: "thread-settle-1",
            expectedEnvironmentID: "env-settle"
        )
        if case .success = settled {
            // expected
        } else {
            Issue.record("Expected settle success, got \(settled)")
        }
        let commands = receivedCommands.get()
        #expect(commands.count == 1)
        let first = try #require(commands.first)
        #expect(first.tag == "orchestration.dispatchCommand")
        #expect(first.type == "thread.settle")
        #expect(first.threadID == "thread-settle-1")
        #expect(!first.commandID.isEmpty)
        #expect(first.hasCookie)

        // Server rejection propagates exact reason.
        shouldReject.set(true)
        let rejected = await endpoint.settleThread(
            threadID: "thread-settle-1",
            expectedEnvironmentID: "env-settle"
        )
        if case .failure(.serverRejected("Already archived")) = rejected {
            // expected
        } else {
            Issue.record("Expected serverRejected('Already archived'), got \(rejected)")
        }
    }

    @Test(
        "SceneModel Active & watched mode projects unsettled/snoozed/working threads and toggles live"
    )
    @MainActor
    func sceneModelActiveAndWatchedVisibilityProjectsActiveThreadsAndUpdatesLive() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-active-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)
        _ = watchlist.watch(
            WatchedT3Thread(
                hostKey: "local",
                environmentID: "env-1",
                threadID: "t-watched-settled",
                title: "Watched Settled",
                projectName: "demo"
            )
        )

        let catalog: [T3ThreadSummary] = [
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-watched-settled",
                title: "Watched Settled",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773",
                isSettled: true
            ),
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-unsettled",
                title: "Unsettled Work",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773"
            ),
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-snoozed",
                title: "Snoozed Work",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773",
                isSettled: true,
                isSnoozed: true
            ),
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-running",
                title: "Running Agent",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773",
                isRunning: true
            ),
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-settled-unwatched",
                title: "Old Settled",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773",
                isSettled: true
            ),
        ]

        let visibilitySubject = PassthroughSubject<SidebarT3ThreadVisibility, Never>()
        let model = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                .available(
                    threads: catalog,
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1"
                )
            },
            t3SidebarVisibilityProvider: { .watchedOnly },
            t3SidebarVisibilityPublisher: visibilitySubject.eraseToAnyPublisher(),
            t3WatchlistStore: watchlist,
            startServices: true
        )

        let discoveryDeadline = Date().addingTimeInterval(3.0)
        while Date() < discoveryDeadline,
              model.t3FinderCatalogs.first(where: { $0.hostID == host.id })?.isOnline != true {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(model.t3FinderCatalogs.first(where: { $0.hostID == host.id })?.isOnline == true)

        // Watched-only mode shows only the watched thread and reports unwatched working count.
        let watchedOnlyIDs = model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID)
        #expect(watchedOnlyIDs == ["t-watched-settled"])
        #expect(model.unwatchedT3AttentionCount == 1)

        // Switching to Active & watched includes unsettled, snoozed, and running threads,
        // excludes unwatched settled history, and clears unwatched attention badge count.
        visibilitySubject.send(.activeAndWatched)
        let activeDeadline = Date().addingTimeInterval(2.0)
        while Date() < activeDeadline,
              (model.snapshot.host(id: host.id)?.t3Threads.count ?? 0) < 4 {
            try await Task.sleep(for: .milliseconds(10))
        }
        let activeIDs = model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID)
        #expect(activeIDs == ["t-watched-settled", "t-unsettled", "t-snoozed", "t-running"])
        #expect(model.unwatchedT3AttentionCount == 0)

        // Switching back to Watched only hides unwatched active rows again.
        visibilitySubject.send(.watchedOnly)
        let backDeadline = Date().addingTimeInterval(2.0)
        while Date() < backDeadline,
              (model.snapshot.host(id: host.id)?.t3Threads.count ?? 0) != 1 {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(model.snapshot.host(id: host.id)?.t3Threads
            .map(\.threadID) == ["t-watched-settled"])
        #expect(model.unwatchedT3AttentionCount == 1)
        await model.shutdown()
    }

    @Test(
        "SceneModel settleT3Thread clears sidebar row and watch on success and preserves state on failure"
    )
    @MainActor
    func sceneModelSettleT3ThreadRemovesRowAndWatchOnSuccessAndPreservesOnFailure() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-settle-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)
        _ = watchlist.watch(
            WatchedT3Thread(
                hostKey: "local",
                environmentID: "env-1",
                threadID: "t-1",
                title: "First Thread",
                projectName: "demo"
            )
        )

        let catalogThreads = LockedBox<[T3ThreadSummary]>([
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-1",
                title: "First Thread",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773"
            ),
            T3ThreadSummary(
                environmentID: "env-1",
                threadID: "t-2",
                title: "Second Thread",
                projectName: "demo",
                serverOrigin: "http://127.0.0.1:3773"
            ),
        ])
        let settleShouldFail = LockedBox(true)
        let settledCalls = LockedBox<[(
            hostKey: String,
            threadID: String,
            environmentID: String
        )]>([])

        let model = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                .available(
                    threads: catalogThreads.get(),
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1"
                )
            },
            t3CodeThreadSettler: { hostKey, threadID, environmentID in
                settledCalls.modify { $0.append((hostKey, threadID, environmentID)) }
                if settleShouldFail.get() {
                    return .failure(.serverRejected("Server busy"))
                }
                catalogThreads.modify { list in
                    if let idx = list.firstIndex(where: { $0.threadID == threadID }) {
                        list[idx].isSettled = true
                    }
                }
                return .success(())
            },
            t3SidebarVisibilityProvider: { .activeAndWatched },
            t3SidebarVisibilityPublisher: Empty(completeImmediately: false).eraseToAnyPublisher(),
            t3WatchlistStore: watchlist,
            startServices: true
        )

        let readyDeadline = Date().addingTimeInterval(3.0)
        while Date() < readyDeadline,
              (model.snapshot.host(id: host.id)?.t3Threads.count ?? 0) < 2 {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-1", "t-2"])

        let selection1 = WorkspaceT3ThreadSelection(
            hostID: host.id, environmentID: "env-1", threadID: "t-1"
        )
        model.openT3Thread(selection1)
        #expect(model.activeT3ThreadSelection == selection1)

        // Failure keeps the row, watch, and active selection intact.
        do {
            try await model.settleT3Thread(selection1)
            Issue.record("Expected settleT3Thread to throw on server rejection")
        } catch {
            #expect(error.localizedDescription.contains("Server busy"))
        }
        #expect(model.activeT3ThreadSelection == selection1)
        #expect(watchlist.allWatched().map(\.threadID) == ["t-1"])
        #expect(model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-1", "t-2"])

        // Success settles on server, closes active view, removes watch, and clears sidebar row.
        settleShouldFail.set(false)
        try await model.settleT3Thread(selection1)
        #expect(model.activeT3ThreadSelection == nil)
        #expect(watchlist.allWatched().isEmpty)
        #expect(model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-2"])

        // Settling an unwatched active row also removes it immediately.
        let selection2 = WorkspaceT3ThreadSelection(
            hostID: host.id, environmentID: "env-1", threadID: "t-2"
        )
        try await model.settleT3Thread(selection2)
        #expect(model.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)
        #expect(settledCalls.get().count == 3)
        await model.shutdown()
    }

    @Test(
        "Shell parser extracts non-archived projects sorted by activity and model/runtime defaults"
    )
    func parsesShellProjectsAndDefaults() throws {
        let json = """
        {
          "projects": [
            {
              "id": "p-old",
              "title": "Old Repo",
              "workspaceRoot": "/srv/old",
              "defaultModelSelection": {"instanceId": "codex", "model": "gpt-5.4"},
              "updatedAt": "2026-12-01T10:00:00Z"
            },
            {
              "id": "p-active",
              "title": "Active Repo",
              "workspaceRoot": "/srv/active",
              "updatedAt": "2026-12-02T10:00:00Z"
            },
            {
              "id": "p-archived",
              "title": "Archived Repo",
              "workspaceRoot": "/srv/archived",
              "archivedAt": "2026-12-03T10:00:00Z",
              "updatedAt": "2026-12-03T10:00:00Z"
            }
          ],
          "threads": [
            {
              "id": "t-1",
              "projectId": "p-active",
              "title": "Recent Thread",
              "modelSelection": {"provider": "claude", "model": "claude-sonnet-4-6"},
              "runtimeMode": "auto-accept-edits",
              "updatedAt": "2026-12-05T12:00:00Z"
            }
          ]
        }
        """
        let parsed = try T3CodeShellParser.parseSnapshot(
            data: Data(json.utf8),
            environmentID: "env-1",
            serverOrigin: "http://127.0.0.1:3773"
        )
        #expect(parsed.projects.map(\.id) == ["p-active", "p-old"])
        #expect(
            parsed.defaultModelSelectionByProjectID["p-old"]
                == T3ModelSelection(instanceId: "codex", model: "gpt-5.4")
        )
        #expect(
            parsed.defaultModelSelectionByProjectID["p-active"]
                == T3ModelSelection(instanceId: "claude", model: "claude-sonnet-4-6")
        )
        #expect(
            parsed.fallbackModelSelection
                == T3ModelSelection(instanceId: "claude", model: "claude-sonnet-4-6")
        )
        #expect(parsed.fallbackRuntimeMode == "auto-accept-edits")
    }

    @Test(
        "Command RPC encodes thread.create and project.create and decodes server.getConfig defaults"
    )
    func encodesCreateThreadAndProjectRPCsAndDecodesServerConfig() throws {
        let model = T3ModelSelection(instanceId: "codex", model: "gpt-5.4")

        // Auto-titled thread omits titleRenamed and encodes explicit null branch/worktreePath.
        let autoFrame = try #require(
            T3CodeCommandRPC.encodeCreateThreadRequest(
                requestID: "req-1",
                commandID: "cmd-1",
                threadID: "th-1",
                projectID: "proj-1",
                title: "New thread",
                titleRenamed: nil,
                modelSelection: model,
                runtimeMode: "full-access"
            )
        )
        let autoJSON = try #require(
            try JSONSerialization.jsonObject(with: Data(autoFrame.utf8)) as? [String: Any]
        )
        #expect(autoJSON["tag"] as? String == "orchestration.dispatchCommand")
        let autoPayload = try #require(autoJSON["payload"] as? [String: Any])
        #expect(autoPayload["type"] as? String == "thread.create")
        #expect(autoPayload["createdBy"] as? String == "user")
        #expect(autoPayload["creationSource"] as? String == "web")
        #expect(autoPayload["interactionMode"] as? String == "default")
        #expect(autoPayload["titleRenamed"] == nil)
        #expect(autoPayload["branch"] is NSNull)
        #expect(autoPayload["worktreePath"] is NSNull)

        // Custom-titled thread sets titleRenamed: true.
        let namedFrame = try #require(
            T3CodeCommandRPC.encodeCreateThreadRequest(
                requestID: "req-2",
                commandID: "cmd-2",
                threadID: "th-2",
                projectID: "proj-1",
                title: "Fix flaky test",
                titleRenamed: true,
                modelSelection: model
            )
        )
        let namedJSON = try #require(
            try JSONSerialization.jsonObject(with: Data(namedFrame.utf8)) as? [String: Any]
        )
        let namedPayload = try #require(namedJSON["payload"] as? [String: Any])
        #expect(namedPayload["title"] as? String == "Fix flaky test")
        #expect(namedPayload["titleRenamed"] as? Bool == true)

        // project.create uses projects.mutate.
        let projFrame = try #require(
            T3CodeCommandRPC.encodeCreateProjectRequest(
                requestID: "req-3",
                commandID: "cmd-3",
                projectID: "proj-new",
                title: "demo",
                workspaceRoot: "/tmp/demo"
            )
        )
        let projJSON = try #require(
            try JSONSerialization.jsonObject(with: Data(projFrame.utf8)) as? [String: Any]
        )
        #expect(projJSON["tag"] as? String == "projects.mutate")
        let projPayload = try #require(projJSON["payload"] as? [String: Any])
        #expect(projPayload["type"] as? String == "project.create")
        #expect(projPayload["workspaceRoot"] as? String == "/tmp/demo")

        // server.getConfig falls back to first enabled+ready provider's default model.
        let configResponse = """
        {
          "_tag": "Exit",
          "requestId": "cfg-1",
          "exit": {
            "_tag": "Success",
            "value": {
              "settings": { "defaultRuntimeMode": "auto" },
              "providers": [
                {
                  "instanceId": "disabled-p",
                  "enabled": false,
                  "status": "ready",
                  "models": [{"slug": "ignored", "isDefault": true}]
                },
                {
                  "instanceId": "codex",
                  "enabled": true,
                  "status": "ready",
                  "models": [
                    {"slug": "older"},
                    {"slug": "gpt-5.4", "isDefault": true}
                  ]
                }
              ]
            }
          }
        }
        """
        let decoded = try #require(
            T3CodeCommandRPC.decodeServerConfigDefaults(
                data: Data(configResponse.utf8),
                expectedRequestID: "cfg-1"
            )
        )
        if case let .success(defaults) = decoded {
            #expect(defaults.modelSelection == T3ModelSelection(
                instanceId: "codex",
                model: "gpt-5.4"
            ))
            #expect(defaults.runtimeMode == "auto")
        } else {
            Issue.record("Expected server config defaults, got \(decoded)")
        }
    }

    @Test(
        "Endpoint createThread resolves defaults via server.getConfig, registers new folders via projects.mutate, and dispatches thread.create"
    )
    func createThreadDispatchesRPCsOverAuthenticatedWebSocket() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-create",
            threadID: "existing-thread",
            title: "Existing",
            expectedToken: "token-create",
            cookieValue: "cookie-create"
        )
        defer { server.stop() }

        let receivedTags = LockedBox<[String]>([])
        let createdProjectIDs = LockedBox<[String]>([])
        let createdThreadPayloads = LockedBox<[(
            projectID: String,
            title: String,
            model: String,
            hasCookie: Bool
        )]>([])
        let rejectCreate = LockedBox(false)

        server.setCommandRPCResponseProvider { requestID, tag, payload, hasValidCookie in
            receivedTags.modify { $0.append(tag) }
            if tag == "server.getConfig" {
                return """
                {"_tag":"Exit","requestId":"\(requestID)","exit":{"_tag":"Success","value":{"settings":{"defaultModelSelection":{"instanceId":"codex","model":"gpt-5.4"},"defaultRuntimeMode":"full-access"},"providers":[]}}}
                """
            }
            if tag == "projects.mutate" {
                let projectID = payload["projectId"] as? String ?? ""
                createdProjectIDs.modify { $0.append(projectID) }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"id":"\#(projectID)"}}}"#
            }
            if tag == "orchestration.dispatchCommand" {
                let projectID = payload["projectId"] as? String ?? ""
                let title = payload["title"] as? String ?? ""
                let model = (payload["modelSelection"] as? [String: Any])?["model"] as? String ?? ""
                createdThreadPayloads.modify {
                    $0.append((projectID, title, model, hasValidCookie))
                }
                if rejectCreate.get() {
                    return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"Disk full"}}}}"#
                }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":3}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"message":"unexpected"}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "create-box", token: "token-create")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-create-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }
        let discovered = await endpoint.discoverThreads(on: sshHost.host)
        guard case .available = discovered else {
            Issue.record("Expected discovery to succeed, got \(discovered)")
            return
        }

        // Creating with a workspaceRoot registers the project, fetches server.getConfig defaults,
        // and creates the thread.
        let createdResult = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/my-repo",
            title: "Build feature"
        )
        guard case let .success(summary) = createdResult else {
            Issue.record("Expected createThread success, got \(createdResult)")
            return
        }
        #expect(summary.environmentID == "env-create")
        #expect(summary.title == "Build feature")
        #expect(summary.projectName == "my-repo")
        #expect(receivedTags.get() == [
            "projects.mutate",
            "server.getConfig",
            "orchestration.dispatchCommand",
        ])
        let createdProjID = try #require(createdProjectIDs.get().first)
        let firstThread = try #require(createdThreadPayloads.get().first)
        #expect(firstThread.projectID == createdProjID)
        #expect(firstThread.title == "Build feature")
        #expect(firstThread.model == "gpt-5.4")
        #expect(firstThread.hasCookie)

        // Server rejection propagates exact reason.
        rejectCreate.set(true)
        let failed = await endpoint.createThread(
            on: sshHost.host,
            projectID: createdProjID,
            workspaceRoot: nil,
            title: nil
        )
        if case .failure(.serverRejected("Disk full")) = failed {
            // expected
        } else {
            Issue.record("Expected serverRejected('Disk full'), got \(failed)")
        }
    }

    @Test(
        "SceneModel projects t3Available and t3Projects onto HostSummary and creates, watches, and opens new threads"
    )
    @MainActor
    func sceneModelProjectsT3AvailabilityAndCreatesThread() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-create-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)

        let project = T3ProjectSummary(
            id: "proj-1",
            title: "demo",
            workspaceRoot: "/tmp/demo"
        )
        let createShouldFail = LockedBox(true)

        let model = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                .available(
                    threads: [],
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1",
                    projects: [project]
                )
            },
            t3CodeThreadCreator: { _, _, projectID, _, title in
                if createShouldFail.get() {
                    return .failure(.serverRejected("Provider offline"))
                }
                return .success(
                    T3ThreadSummary(
                        environmentID: "env-1",
                        threadID: "t-created",
                        title: title ?? "New thread",
                        projectName: projectID == "proj-1" ? "demo" : nil,
                        serverOrigin: "http://127.0.0.1:3773"
                    )
                )
            },
            t3WatchlistStore: watchlist,
            startServices: true
        )

        let deadline = Date().addingTimeInterval(3.0)
        while Date() < deadline, model.snapshot.host(id: host.id)?.t3Available != true {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(model.snapshot.host(id: host.id)?.t3Available == true)
        #expect(model.snapshot.host(id: host.id)?.t3Projects == [project])

        // Failure propagates message and leaves watchlist untouched.
        do {
            _ = try await model.createT3Thread(
                hostID: host.id,
                projectID: "proj-1",
                workspaceRoot: nil,
                title: "Investigate"
            )
            Issue.record("Expected createT3Thread to throw on failure")
        } catch {
            #expect(error.localizedDescription.contains("Provider offline"))
        }
        #expect(watchlist.allWatched().isEmpty)
        #expect(model.activeT3ThreadSelection == nil)

        // Success watches, opens, and projects the created thread into the sidebar.
        createShouldFail.set(false)
        let selection = try await model.createT3Thread(
            hostID: host.id,
            projectID: "proj-1",
            workspaceRoot: nil,
            title: "Investigate"
        )
        #expect(selection.threadID == "t-created")
        #expect(model.activeT3ThreadSelection == selection)
        #expect(watchlist.allWatched().map(\.threadID) == ["t-created"])
        #expect(model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-created"])
        await model.shutdown()
    }

    @Test(
        "Endpoint createThread serializes overlapping folder registration and reuses registered project after thread creation failure"
    )
    func createThreadSerializesOverlappingRegistrationAndRetainsOnRetry() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-reg",
            threadID: "existing-reg",
            title: "Existing",
            expectedToken: "token-reg",
            cookieValue: "cookie-reg"
        )
        defer { server.stop() }

        let registeredProjects = LockedBox<[(id: String, root: String)]>([])
        let createdThreadProjectIDs = LockedBox<[String]>([])
        let failFirstRetryThread = LockedBox(true)

        server.setCommandRPCResponseProvider { requestID, tag, payload, _ in
            if tag == "server.getConfig" {
                return """
                {"_tag":"Exit","requestId":"\(requestID)","exit":{"_tag":"Success","value":{"settings":{"defaultModelSelection":{"instanceId":"codex","model":"gpt-5.4"},"defaultRuntimeMode":"approval-required"},"providers":[]}}}
                """
            }
            if tag == "projects.mutate" {
                // Delay briefly so concurrent callers overlap during registration.
                Thread.sleep(forTimeInterval: 0.12)
                let projectID = payload["projectId"] as? String ?? ""
                let root = payload["workspaceRoot"] as? String ?? ""
                registeredProjects.modify { $0.append((id: projectID, root: root)) }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"id":"\#(projectID)"}}}"#
            }
            if tag == "orchestration.dispatchCommand" {
                let projectID = payload["projectId"] as? String ?? ""
                let title = payload["title"] as? String ?? ""
                if title == "Retry attempt 1", failFirstRetryThread.get() {
                    failFirstRetryThread.set(false)
                    return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"Transient dispatch error"}}}}"#
                }
                createdThreadProjectIDs.modify { $0.append(projectID) }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":1}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"unexpected"}}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "reg-box", token: "token-reg")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-reg-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }
        let discovered = await endpoint.discoverThreads(on: sshHost.host)
        guard case .available = discovered else {
            Issue.record("Expected discovery to succeed, got \(discovered)")
            return
        }

        // Cold-start overlapping callers targeting the same normalized folder path
        // must serialize into a single projects.mutate registration.
        async let firstCall = endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/shared-app",
            title: "Window A"
        )
        async let secondCall = endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/shared-app/",
            title: "Window B"
        )
        let (firstResult, secondResult) = await (firstCall, secondCall)
        guard case .success = firstResult, case .success = secondResult else {
            Issue
                .record(
                    "Expected both overlapping calls to succeed: \(firstResult), \(secondResult)"
                )
            return
        }
        let sharedRegs = registeredProjects.get().filter { $0.root.hasPrefix("/srv/shared-app") }
        #expect(sharedRegs.count == 1)
        let sharedProjectID = try #require(sharedRegs.first?.id)
        #expect(createdThreadProjectIDs.get() == [sharedProjectID, sharedProjectID])

        // When project registration succeeds but thread creation fails, retrying
        // with the same folder must reuse the registered project instead of re-registering.
        let failedAttempt = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/retry-app",
            title: "Retry attempt 1"
        )
        if case .failure(.serverRejected("Transient dispatch error")) = failedAttempt {
            // expected
        } else {
            Issue.record("Expected transient dispatch failure, got \(failedAttempt)")
        }

        let retrySuccess = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/retry-app",
            title: "Retry attempt 2"
        )
        guard case .success = retrySuccess else {
            Issue.record("Expected retry createThread to succeed, got \(retrySuccess)")
            return
        }
        let retryRegs = registeredProjects.get().filter { $0.root == "/srv/retry-app" }
        #expect(retryRegs.count == 1)
        let retryProjectID = try #require(retryRegs.first?.id)
        #expect(createdThreadProjectIDs.get().last == retryProjectID)
    }

    @Test(
        "Endpoint createThread propagates server.getConfig failure instead of defaulting runtimeMode to full-access"
    )
    func createThreadPropagatesConfigFailureWhenRuntimeModeUnresolved() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-cfg",
            threadID: "existing-cfg",
            title: "Existing",
            expectedToken: "token-cfg",
            cookieValue: "cookie-cfg"
        )
        defer { server.stop() }

        // Project supplies a model, but recent threads supply no runtimeMode.
        server.setCustomShellPayload("""
        {
          "projects": [
            {
              "id": "proj-model",
              "title": "model-proj",
              "workspaceRoot": "/srv/model-proj",
              "defaultModelSelection": { "provider": "codex", "model": "gpt-5.4" }
            }
          ],
          "threads": [
            {
              "id": "existing-cfg",
              "projectId": "proj-model",
              "title": "Existing",
              "updatedAt": "2026-12-02T12:00:00Z"
            }
          ]
        }
        """)

        let dispatchedRuntimeModes = LockedBox<[String]>([])
        server.setCommandRPCResponseProvider { requestID, tag, payload, _ in
            if tag == "server.getConfig" {
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"Config service unavailable"}}}}"#
            }
            if tag == "orchestration.dispatchCommand" {
                dispatchedRuntimeModes.modify {
                    $0.append(payload["runtimeMode"] as? String ?? "")
                }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":1}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"unexpected"}}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "cfg-box", token: "token-cfg")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-cfg-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }
        let discovered = await endpoint.discoverThreads(on: sshHost.host)
        guard case .available = discovered else {
            Issue.record("Expected discovery to succeed, got \(discovered)")
            return
        }

        let failed = await endpoint.createThread(
            on: sshHost.host,
            projectID: "proj-model",
            workspaceRoot: nil,
            title: "Should fail"
        )
        if case .failure(.serverRejected("Config service unavailable")) = failed {
            // expected
        } else {
            Issue.record("Expected config lookup failure to propagate, got \(failed)")
        }
        #expect(dispatchedRuntimeModes.get().isEmpty)

        // When recent threads already resolved runtimeMode and the project resolved
        // the model, server.getConfig is not needed and the resolved mode is preserved.
        server.setCustomShellPayload("""
        {
          "projects": [
            {
              "id": "proj-model",
              "title": "model-proj",
              "workspaceRoot": "/srv/model-proj",
              "defaultModelSelection": { "provider": "codex", "model": "gpt-5.4" }
            }
          ],
          "threads": [
            {
              "id": "existing-cfg",
              "projectId": "proj-model",
              "title": "Existing",
              "runtimeMode": "approval-required",
              "updatedAt": "2026-12-02T12:00:00Z"
            }
          ]
        }
        """)
        _ = await endpoint.discoverThreads(on: sshHost.host)
        let succeeded = await endpoint.createThread(
            on: sshHost.host,
            projectID: "proj-model",
            workspaceRoot: nil,
            title: "Preserves mode"
        )
        guard case .success = succeeded else {
            Issue.record("Expected already-resolved defaults to succeed, got \(succeeded)")
            return
        }
        #expect(dispatchedRuntimeModes.get() == ["approval-required"])
    }

    @Test(
        "SceneModel createT3Thread does not watch or open thread when cancelled after server creation completes"
    )
    @MainActor
    func sceneModelCreateT3ThreadRespectsPostCreationCancellation() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-cancel-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)
        let creatorEntered = LockedBox(false)
        let releaseCreator = LockedBox(false)

        let model = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in .unavailable },
            t3CodeThreadCreator: { _, _, _, _, title in
                creatorEntered.set(true)
                while !releaseCreator.get() {
                    try? await Task.sleep(for: .milliseconds(10))
                }
                return .success(
                    T3ThreadSummary(
                        environmentID: "env-1",
                        threadID: "t-created-late",
                        title: title ?? "Late thread",
                        serverOrigin: "http://127.0.0.1:3773"
                    )
                )
            },
            t3WatchlistStore: watchlist,
            startServices: false
        )

        let createTask = Task { @MainActor in
            try await model.createT3Thread(
                hostID: host.id,
                projectID: "proj-1",
                workspaceRoot: nil,
                title: "Late thread"
            )
        }
        let deadline = Date().addingTimeInterval(2.0)
        while Date() < deadline, !creatorEntered.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(creatorEntered.get())

        // Cancel before the creator returns success (simulating cancellation
        // right as the server finishes creating the thread).
        createTask.cancel()
        releaseCreator.set(true)

        do {
            _ = try await createTask.value
            Issue.record("Expected cancelled createT3Thread to throw CancellationError")
        } catch is CancellationError {
            // expected
        }

        #expect(model.activeT3ThreadSelection == nil)
        #expect(watchlist.allWatched().isEmpty)
        await model.shutdown()
    }

    @Test(
        "Endpoint createThread validates live SSH route and rejects repointed alias before mutating old host"
    )
    func createThreadRejectsRepointedSSHRouteBeforeMutatingOldHost() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-repoint",
            threadID: "existing-repoint",
            title: "Existing",
            expectedToken: "token-repoint",
            cookieValue: "cookie-repoint"
        )
        defer { server.stop() }

        let receivedMutatingTags = LockedBox<[String]>([])
        server.setCommandRPCResponseProvider { requestID, tag, _, _ in
            receivedMutatingTags.modify { $0.append(tag) }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":1}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "repoint-box", token: "token-repoint")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-repoint-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }
        let discovered = await endpoint.discoverThreads(on: sshHost.host)
        guard case .available = discovered else {
            Issue.record("Expected initial discovery to succeed, got \(discovered)")
            return
        }

        // Repoint the SSH alias to a different machine while the old tunnel is
        // still alive and before the next discovery sweep runs.
        sshHost.routeIdentity.set("route-repoint-box-new-host")

        let result = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/new-project",
            title: "Should never touch old host"
        )
        #expect(result == .failure(.hostRouteChanged))
        #expect(receivedMutatingTags.get().isEmpty)
        #expect(tunnel.stopCount == 1)
    }

    @Test(
        "Endpoint createThread rejects stale success if discovery detects a repointed SSH route while thread creation is in flight, while allowing overlapping discovery on the same valid route"
    )
    func createThreadRejectsStaleSuccessWhenDiscoveryDetectsRepointedRouteInFlight() async throws {
        let oldServer = try FakeT3BackendServer(
            environmentID: "env-old-peer",
            threadID: "existing-old",
            title: "Old Existing",
            expectedToken: "token-repoint-inflight",
            cookieValue: "cookie-old-peer"
        )
        defer { oldServer.stop() }
        oldServer.setCustomShellPayload("""
        {
          "projects": [
            {
              "id": "proj-old",
              "title": "old-app",
              "workspaceRoot": "/srv/old-app",
              "defaultModelSelection": {"instanceId": "codex", "model": "gpt-5.4"}
            }
          ],
          "threads": [
            {
              "id": "existing-old",
              "projectId": "proj-old",
              "title": "Old Existing",
              "runtimeMode": "approval-required",
              "updatedAt": "2026-12-05T10:00:00Z"
            }
          ]
        }
        """)

        let newServer = try FakeT3BackendServer(
            environmentID: "env-new-peer",
            threadID: "existing-new",
            title: "New Existing",
            expectedToken: "token-repoint-inflight",
            cookieValue: "cookie-new-peer"
        )
        defer { newServer.stop() }
        newServer.setCustomShellPayload("""
        {
          "projects": [
            {
              "id": "proj-new",
              "title": "new-app",
              "workspaceRoot": "/srv/new-app",
              "defaultModelSelection": {"instanceId": "codex", "model": "gpt-5.4"}
            }
          ],
          "threads": [
            {
              "id": "existing-new",
              "projectId": "proj-new",
              "title": "New Existing",
              "runtimeMode": "approval-required",
              "updatedAt": "2026-12-05T10:00:00Z"
            }
          ]
        }
        """)

        let (dispatchEnteredStream, dispatchEnteredContinuation) = AsyncStream<Void>.makeStream()
        let allowDispatchReply = DispatchSemaphore(value: 0)
        oldServer.setCommandRPCResponseProvider { requestID, tag, _, _ in
            if tag == "orchestration.dispatchCommand" {
                dispatchEnteredContinuation.yield(())
                _ = allowDispatchReply.wait(timeout: .now() + .seconds(5))
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":1}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"unexpected"}}}}"#
        }

        let (newDispatchEnteredStream, newDispatchEnteredContinuation) = AsyncStream<Void>
            .makeStream()
        let allowNewDispatchReply = DispatchSemaphore(value: 0)
        newServer.setCommandRPCResponseProvider { requestID, tag, _, _ in
            if tag == "orchestration.dispatchCommand" {
                newDispatchEnteredContinuation.yield(())
                _ = allowNewDispatchReply.wait(timeout: .now() + .seconds(5))
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":2}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"unexpected"}}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "repoint-inflight", token: "token-repoint-inflight")
        defer { sshHost.cleanUp() }
        let oldTunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-repoint-inflight",
            remotePort: 3773,
            localOrigin: oldServer.origin
        )
        let newTunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-repoint-inflight-new",
            remotePort: 3773,
            localOrigin: newServer.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, expectedRoute in
            expectedRoute == "route-repoint-inflight-new" ? newTunnel : oldTunnel
        }

        guard case .available = await endpoint.discoverThreads(on: sshHost.host) else {
            Issue.record("Expected initial discovery on old route to succeed")
            return
        }

        // Begin thread creation on the old peer; pause while thread.create is in flight.
        let staleCreateTask = Task {
            await endpoint.createThread(
                on: sshHost.host,
                projectID: "proj-old",
                workspaceRoot: nil,
                title: "Stale peer thread"
            )
        }
        var dispatchEnteredIterator = dispatchEnteredStream.makeAsyncIterator()
        #expect(await dispatchEnteredIterator.next() != nil)

        // While thread.create is awaiting its reply, discovery detects the same SSH
        // alias now routes to a new peer and retires the old tunnel/session.
        sshHost.routeIdentity.set("route-repoint-inflight-new")
        guard case .available = await endpoint.discoverThreads(on: sshHost.host) else {
            allowDispatchReply.signal()
            Issue.record("Expected discovery on repointed route to succeed")
            return
        }

        // Let the old peer reply Success; createThread must reject the stale success.
        allowDispatchReply.signal()
        let staleResult = await staleCreateTask.value
        #expect(staleResult == .failure(.hostRouteChanged))
        #expect(oldTunnel.stopCount == 1)

        // On the valid new connection, an overlapping discovery poll on the same
        // route/tunnel/session must still allow thread creation to succeed.
        let validCreateTask = Task {
            await endpoint.createThread(
                on: sshHost.host,
                projectID: "proj-new",
                workspaceRoot: nil,
                title: "Valid new peer thread"
            )
        }
        var newDispatchEnteredIterator = newDispatchEnteredStream.makeAsyncIterator()
        #expect(await newDispatchEnteredIterator.next() != nil)
        guard case .available = await endpoint.discoverThreads(on: sshHost.host) else {
            allowNewDispatchReply.signal()
            Issue.record("Expected overlapping discovery on unchanged route to succeed")
            return
        }
        allowNewDispatchReply.signal()
        let validResult = await validCreateTask.value
        guard case let .success(created) = validResult else {
            Issue.record("Expected valid createThread to succeed, got \(validResult)")
            return
        }
        #expect(created.environmentID == "env-new-peer")
        #expect(created.title == "Valid new peer thread")
        #expect(created.serverOrigin == newServer.origin.absoluteString)
    }

    @Test(
        "Endpoint createThread evicts archived Ghosthub-registered project after authoritative discovery while protecting newer registrations"
    )
    func createThreadReconcilesArchivedProjectAfterAuthoritativeDiscovery() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-arch",
            threadID: "existing-arch",
            title: "Existing",
            expectedToken: "token-arch",
            cookieValue: "cookie-arch"
        )
        defer { server.stop() }

        let registeredIDs = LockedBox<[String]>([])
        let createdThreadProjectIDs = LockedBox<[String]>([])
        server.setCommandRPCResponseProvider { requestID, tag, payload, _ in
            if tag == "server.getConfig" {
                return """
                {"_tag":"Exit","requestId":"\(requestID)","exit":{"_tag":"Success","value":{"settings":{"defaultModelSelection":{"instanceId":"codex","model":"gpt-5.4"},"defaultRuntimeMode":"approval-required"},"providers":[]}}}
                """
            }
            if tag == "projects.mutate" {
                let projectID = payload["projectId"] as? String ?? ""
                registeredIDs.modify { $0.append(projectID) }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"id":"\#(projectID)"}}}"#
            }
            if tag == "orchestration.dispatchCommand" {
                let projectID = payload["projectId"] as? String ?? ""
                createdThreadProjectIDs.modify { $0.append(projectID) }
                return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":1}}}"#
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Failure","cause":{"_tag":"Fail","error":{"message":"unexpected"}}}}"#
        }

        let sshHost = FakeT3SSHHost(hostname: "arch-box", token: "token-arch")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-arch-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let endpoint = sshHost.makeEndpoint { _, _, _ in tunnel }
        guard case .available = await endpoint.discoverThreads(on: sshHost.host) else {
            Issue.record("Expected initial discovery to succeed")
            return
        }

        // First creation registers "/srv/ephemeral".
        let first = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/ephemeral",
            title: "First thread"
        )
        guard case .success = first else {
            Issue.record("Expected first createThread to succeed, got \(first)")
            return
        }
        let firstProjectID = try #require(registeredIDs.get().first)

        // Authoritative discovery now reports that project as archived.
        server.setCustomShellPayload("""
        {
          "projects": [
            {
              "id": "\(firstProjectID)",
              "title": "ephemeral",
              "workspaceRoot": "/srv/ephemeral",
              "archivedAt": "2026-12-05T10:00:00Z"
            }
          ],
          "threads": []
        }
        """)
        guard case .available = await endpoint.discoverThreads(on: sshHost.host) else {
            Issue.record("Expected discovery with archived project to succeed")
            return
        }

        // Subsequent creation for "/srv/ephemeral" must NOT reuse the archived ID.
        let second = await endpoint.createThread(
            on: sshHost.host,
            projectID: nil,
            workspaceRoot: "/srv/ephemeral",
            title: "Second thread"
        )
        guard case .success = second else {
            Issue.record("Expected second createThread to succeed, got \(second)")
            return
        }
        #expect(registeredIDs.get().count == 2)
        let secondProjectID = try #require(registeredIDs.get().last)
        #expect(secondProjectID != firstProjectID)
        #expect(createdThreadProjectIDs.get() == [firstProjectID, secondProjectID])
    }

    @Test(
        "SceneModel createT3Thread discards stale result when host SSH destination changes while request is in flight"
    )
    @MainActor
    func sceneModelCreateT3ThreadDiscardsResultWhenHostDestinationChanges() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-dest-change-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let hostID = UUID()
        let initialHost = HostSummary(
            id: hostID,
            configKey: "ssh:alias-a",
            name: "GPU Box",
            kind: .remote,
            platform: .linux,
            sshDestination: "dev@host-a.example.test"
        )
        let repointedHost = HostSummary(
            id: hostID,
            configKey: "ssh:alias-a",
            name: "GPU Box",
            kind: .remote,
            platform: .linux,
            sshDestination: "dev@host-b.example.test"
        )
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)
        let creatorEntered = LockedBox(false)
        let releaseCreator = LockedBox(false)

        let model = try makeModel(
            database: database,
            localHostID: UUID(),
            snapshot: WorkspaceSnapshot(hosts: [initialHost], projects: [], worktrees: []),
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in .unavailable },
            t3CodeThreadCreator: { _, _, _, _, title in
                creatorEntered.set(true)
                while !releaseCreator.get() {
                    try? await Task.sleep(for: .milliseconds(10))
                }
                return .success(
                    T3ThreadSummary(
                        environmentID: "env-old",
                        threadID: "t-old-host",
                        title: title ?? "Stale",
                        serverOrigin: "http://127.0.0.1:3773"
                    )
                )
            },
            t3WatchlistStore: watchlist,
            startServices: false
        )

        let createTask = Task { @MainActor in
            try await model.createT3Thread(
                hostID: hostID,
                projectID: "proj-old",
                workspaceRoot: nil,
                title: "Stale"
            )
        }
        let deadline = Date().addingTimeInterval(2.0)
        while Date() < deadline, !creatorEntered.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(creatorEntered.get())

        // Host's SSH destination changes while createThread is in flight.
        model.snapshot = WorkspaceSnapshot(hosts: [repointedHost], projects: [], worktrees: [])
        releaseCreator.set(true)

        do {
            _ = try await createTask.value
            Issue.record("Expected stale destination createT3Thread to throw CancellationError")
        } catch is CancellationError {
            // expected
        }

        #expect(model.activeT3ThreadSelection == nil)
        #expect(watchlist.allWatched().isEmpty)
        await model.shutdown()
    }

    @Test(
        "Endpoint manager discards pre-settlement in-flight discovery and fetches fresh post-settlement threads"
    )
    func endpointManagerDiscardsPreSettlementInFlightDiscovery() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-race",
            threadID: "t-race",
            title: "Racy Thread",
            expectedToken: "token-race",
            cookieValue: "cookie-race"
        )
        defer { server.stop() }

        let sshHost = FakeT3SSHHost(hostname: "race-box", token: "token-race")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-race-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let manager = T3CodeHostEndpointManager { _ in
            sshHost.makeEndpoint { _, _, _ in tunnel }
        }

        // Prime session so the endpoint is authenticated and ready for settleThread.
        let initial = await manager.discoverThreads(hostKey: sshHost.hostKey, on: sshHost.host)
        guard case let .available(initialThreads, _, _, _) = initial else {
            Issue.record("Expected initial discovery to succeed, got \(initial)")
            return
        }
        #expect(initialThreads.map(\.threadID) == ["t-race"])

        // Slow down the next shell fetch so settleThread runs while discovery is in flight.
        server.setShellDelayMilliseconds(250)
        server.setCommandRPCResponseProvider { requestID, _, _, _ in
            // Once settled, subsequent shell fetches no longer return the unsettled thread.
            server.setServesEmptyShell(true)
            server.setShellDelayMilliseconds(0)
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":2}}}"#
        }

        let inFlightDiscovery = Task {
            await manager.discoverThreads(hostKey: sshHost.hostKey, on: sshHost.host)
        }
        let pollStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < pollStartDeadline,
              server.requestCount(forPath: "/api/orchestration/shell") < 2 {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(server.requestCount(forPath: "/api/orchestration/shell") >= 2)

        // Settle succeeds while the earlier shell fetch is still sleeping on the server.
        let settled = await manager.settleThread(
            hostKey: sshHost.hostKey,
            threadID: "t-race",
            expectedEnvironmentID: "env-race"
        )
        if case .success = settled {
            // expected
        } else {
            Issue.record("Expected settleThread to succeed, got \(settled)")
        }

        // Post-settlement discovery must NOT reuse the pre-settlement flight.
        let afterSettle = await manager.discoverThreads(hostKey: sshHost.hostKey, on: sshHost.host)
        guard case let .available(afterThreads, _, _, _) = afterSettle else {
            Issue.record("Expected post-settlement discovery to succeed, got \(afterSettle)")
            return
        }
        #expect(afterThreads.isEmpty)

        // The caller whose discovery began pre-settlement also gets fresh post-settlement state.
        let callerResult = await inFlightDiscovery.value
        guard case let .available(callerThreads, _, _, _) = callerResult else {
            Issue.record("Expected caller discovery to resolve, got \(callerResult)")
            return
        }
        #expect(callerThreads.isEmpty)
        #expect(server.requestCount(forPath: "/api/orchestration/shell") >= 3)
        await manager.shutdownAll()
    }

    @Test(
        "Endpoint manager retries discovery across multiple overlapping settlements until version stabilizes"
    )
    func endpointManagerRetriesAcrossMultipleOverlappingSettlements() async throws {
        let server = try FakeT3BackendServer(
            environmentID: "env-multi",
            threadID: "t-multi",
            title: "Multi Settle",
            expectedToken: "token-multi",
            cookieValue: "cookie-multi"
        )
        defer { server.stop() }

        let sshHost = FakeT3SSHHost(hostname: "multi-box", token: "token-multi")
        defer { sshHost.cleanUp() }
        let tunnel = FakeSSHTunnel(
            destinationKey: sshHost.destinationKey,
            routeIdentity: "route-multi-box",
            remotePort: 3773,
            localOrigin: server.origin
        )
        let manager = T3CodeHostEndpointManager { _ in
            sshHost.makeEndpoint { _, _, _ in tunnel }
        }

        let initial = await manager.discoverThreads(hostKey: sshHost.hostKey, on: sshHost.host)
        guard case let .available(initialThreads, _, _, _) = initial else {
            Issue.record("Expected initial discovery to succeed, got \(initial)")
            return
        }
        #expect(initialThreads.map(\.threadID) == ["t-multi"])

        // Keep shell fetches slow across both the initial attempt and the first retry,
        // only switching to the settled empty shell after the second settlement.
        let settleCount = LockedBox(0)
        server.setShellDelayMilliseconds(200)
        server.setCommandRPCResponseProvider { requestID, _, _, _ in
            let count = settleCount.modify { value -> Int in
                value += 1
                return value
            }
            if count >= 2 {
                server.setServesEmptyShell(true)
                server.setShellDelayMilliseconds(0)
            }
            return #"{"_tag":"Exit","requestId":"\#(requestID)","exit":{"_tag":"Success","value":{"sequence":\#(count + 1)}}}"#
        }

        let discoveryTask = Task {
            await manager.discoverThreads(hostKey: sshHost.hostKey, on: sshHost.host)
        }

        // Wait for attempt #1 (shell request #2) to start, then settle #1.
        let firstAttemptDeadline = Date().addingTimeInterval(2.0)
        while Date() < firstAttemptDeadline,
              server.requestCount(forPath: "/api/orchestration/shell") < 2 {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(server.requestCount(forPath: "/api/orchestration/shell") >= 2)
        let firstSettle = await manager.settleThread(
            hostKey: sshHost.hostKey,
            threadID: "t-multi",
            expectedEnvironmentID: "env-multi"
        )
        guard case .success = firstSettle else {
            Issue.record("Expected first settleThread to succeed, got \(firstSettle)")
            return
        }

        // Wait for retry #1 (shell request #3) to start, then settle #2 while retry #1 is in
        // flight.
        let secondAttemptDeadline = Date().addingTimeInterval(2.0)
        while Date() < secondAttemptDeadline,
              server.requestCount(forPath: "/api/orchestration/shell") < 3 {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(server.requestCount(forPath: "/api/orchestration/shell") >= 3)
        let secondSettle = await manager.settleThread(
            hostKey: sshHost.hostKey,
            threadID: "t-multi",
            expectedEnvironmentID: "env-multi"
        )
        guard case .success = secondSettle else {
            Issue.record("Expected second settleThread to succeed, got \(secondSettle)")
            return
        }

        // discoverThreads must keep retrying past attempt #1 until the version
        // stabilizes and return the post-second-settlement empty list.
        let finalResult = await discoveryTask.value
        guard case let .available(finalThreads, _, _, _) = finalResult else {
            Issue.record("Expected stable post-settlement discovery, got \(finalResult)")
            return
        }
        #expect(finalThreads.isEmpty)
        #expect(server.requestCount(forPath: "/api/orchestration/shell") >= 4)
        await manager.shutdownAll()
    }

    @Test(
        "SceneModel ignores delayed pre-settlement discovery results so settled rows do not reappear"
    )
    @MainActor
    func sceneModelIgnoresDelayedPreSettlementDiscoveryAfterSettle() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-stale-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let watchlist = T3CodeWatchlistStore(fileURL: tempFile)

        let unsettled = T3ThreadSummary(
            environmentID: "env-1",
            threadID: "t-1",
            title: "Active Thread",
            projectName: "demo",
            serverOrigin: "http://127.0.0.1:3773"
        )
        let settledSummary = T3ThreadSummary(
            environmentID: "env-1",
            threadID: "t-1",
            title: "Active Thread",
            projectName: "demo",
            serverOrigin: "http://127.0.0.1:3773",
            isSettled: true
        )

        let discoveryCall = LockedBox(0)
        let secondDiscoveryStarted = LockedBox(false)
        let secondDiscoveryCompleted = LockedBox(false)
        let thirdDiscoveryStarted = LockedBox(false)
        let thirdDiscoveryCompleted = LockedBox(false)
        let releaseSecondDiscovery = DispatchSemaphore(value: 0)
        let releaseThirdDiscovery = DispatchSemaphore(value: 0)
        defer {
            releaseSecondDiscovery.signal()
            releaseThirdDiscovery.signal()
        }

        let model = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                let call = discoveryCall.modify { count -> Int in
                    count += 1
                    return count
                }
                if call == 1 {
                    return .available(
                        threads: [unsettled],
                        serverOrigin: "http://127.0.0.1:3773",
                        environmentID: "env-1"
                    )
                }
                if call == 2 {
                    secondDiscoveryStarted.set(true)
                    await withCheckedContinuation { continuation in
                        DispatchQueue.global().async {
                            _ = releaseSecondDiscovery.wait(timeout: .now() + 5)
                            continuation.resume()
                        }
                    }
                    secondDiscoveryCompleted.set(true)
                    // Stale pre-settlement snapshot arriving after settle succeeded.
                    return .available(
                        threads: [unsettled],
                        serverOrigin: "http://127.0.0.1:3773",
                        environmentID: "env-1"
                    )
                }
                if call == 3 {
                    thirdDiscoveryStarted.set(true)
                    await withCheckedContinuation { continuation in
                        DispatchQueue.global().async {
                            _ = releaseThirdDiscovery.wait(timeout: .now() + 5)
                            continuation.resume()
                        }
                    }
                    thirdDiscoveryCompleted.set(true)
                }
                return .available(
                    threads: [settledSummary],
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1"
                )
            },
            t3CodeThreadSettler: { _, _, _ in .success(()) },
            t3SidebarVisibilityProvider: { .activeAndWatched },
            t3SidebarVisibilityPublisher: Empty(completeImmediately: false).eraseToAnyPublisher(),
            t3WatchlistStore: watchlist,
            startServices: true
        )

        let initialDeadline = Date().addingTimeInterval(3.0)
        while Date() < initialDeadline,
              model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) != ["t-1"] {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(model.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-1"])

        // Kick off a discovery poll that stalls before settlement completes.
        model.refreshT3CodeDiscoveryNow()
        let secondStartDeadline = Date().addingTimeInterval(2.0)
        while Date() < secondStartDeadline, !secondDiscoveryStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(secondDiscoveryStarted.get())

        // Settle succeeds while discovery #2 is still in flight.
        let selection = WorkspaceT3ThreadSelection(
            hostID: host.id, environmentID: "env-1", threadID: "t-1"
        )
        try await model.settleT3Thread(selection)
        #expect(model.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)

        // Record every emitted snapshot after settlement so a transient revert
        // from stale discovery #2 would be caught even before discovery #3 runs.
        var postSettlementSnapshots: [[String]] = []
        let snapshotSubscription = model.$snapshot.sink { updated in
            postSettlementSnapshots.append(
                updated.host(id: host.id)?.t3Threads.map(\.threadID) ?? []
            )
        }
        defer { snapshotSubscription.cancel() }

        // Wait for fresh discovery #3 to start (while blocked) and release stale #2.
        let thirdStartDeadline = Date().addingTimeInterval(3.0)
        while Date() < thirdStartDeadline, !thirdDiscoveryStarted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(thirdDiscoveryStarted.get())

        releaseSecondDiscovery.signal()
        let secondDoneDeadline = Date().addingTimeInterval(2.0)
        while Date() < secondDoneDeadline, !secondDiscoveryCompleted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(secondDiscoveryCompleted.get())

        // Allow MainActor to drain any continuations from the stale #2 response
        // while discovery #3 is still blocked, verifying #2 never restores "t-1".
        try await Task.sleep(for: .milliseconds(80))
        #expect(!thirdDiscoveryCompleted.get())
        #expect(model.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)
        #expect(postSettlementSnapshots.allSatisfy { !$0.contains("t-1") })

        // Now release fresh discovery #3 and confirm the settled state stays cleared.
        releaseThirdDiscovery.signal()
        let thirdDoneDeadline = Date().addingTimeInterval(3.0)
        while Date() < thirdDoneDeadline, !thirdDiscoveryCompleted.get() {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(thirdDiscoveryCompleted.get())
        try await Task.sleep(for: .milliseconds(50))
        #expect(model.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)
        #expect(postSettlementSnapshots.allSatisfy { !$0.contains("t-1") })
        await model.shutdown()
    }

    @Test(
        "Settling a T3 thread in one window immediately clears the active row in another window"
    )
    @MainActor
    func settlingT3ThreadSyncsAcrossWindowsInActiveAndWatchedMode() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-scene-multiwin-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let host = HostSummary(
            id: UUID(),
            configKey: "local",
            name: "Local Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
        let database = try WorkspaceDatabase.inMemory()
        let sharedWatchlist = T3CodeWatchlistStore(fileURL: tempFile)

        let unsettled = T3ThreadSummary(
            environmentID: "env-1",
            threadID: "t-shared",
            title: "Shared Active Thread",
            projectName: "demo",
            serverOrigin: "http://127.0.0.1:3773"
        )
        let windowTwoDiscoveryCalls = LockedBox(0)

        let windowOne = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                .available(
                    threads: [unsettled],
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1"
                )
            },
            t3CodeThreadSettler: { _, _, _ in .success(()) },
            t3SidebarVisibilityProvider: { .activeAndWatched },
            t3SidebarVisibilityPublisher: Empty(completeImmediately: false).eraseToAnyPublisher(),
            t3WatchlistStore: sharedWatchlist,
            startServices: true
        )

        let windowTwo = try makeModel(
            database: database,
            localHostID: host.id,
            snapshot: snapshot,
            kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
            tmuxSessionDiscovery: { _ in .success([]) },
            herdrSessionDiscovery: { _ in .unavailable },
            backendTerminalDiscovery: { _ in [:] },
            t3CodeDiscovery: { _, _ in
                windowTwoDiscoveryCalls.modify { $0 += 1 }
                return .available(
                    threads: [unsettled],
                    serverOrigin: "http://127.0.0.1:3773",
                    environmentID: "env-1"
                )
            },
            t3CodeThreadSettler: { _, _, _ in .success(()) },
            t3SidebarVisibilityProvider: { .activeAndWatched },
            t3SidebarVisibilityPublisher: Empty(completeImmediately: false).eraseToAnyPublisher(),
            t3WatchlistStore: sharedWatchlist,
            startServices: true
        )

        let readyDeadline = Date().addingTimeInterval(3.0)
        while Date() < readyDeadline,
              windowOne.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) != ["t-shared"]
              || windowTwo.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) != ["t-shared"] {
            try await Task.sleep(for: .milliseconds(15))
        }
        #expect(windowOne.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-shared"])
        #expect(windowTwo.snapshot.host(id: host.id)?.t3Threads.map(\.threadID) == ["t-shared"])

        let pollsBeforeSettle = windowTwoDiscoveryCalls.get()
        let selection = WorkspaceT3ThreadSelection(
            hostID: host.id,
            environmentID: "env-1",
            threadID: "t-shared"
        )
        try await windowOne.settleT3Thread(selection)

        // Window 2 must clear the row immediately via the shared settlement broadcast
        // without waiting for another discovery poll on window 2.
        #expect(windowOne.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)
        #expect(windowTwo.snapshot.host(id: host.id)?.t3Threads.isEmpty == true)
        #expect(windowTwoDiscoveryCalls.get() == pollsBeforeSettle)

        await windowOne.shutdown()
        await windowTwo.shutdown()
    }

    @Test("Restricts WebKit open-panel requests to the active T3 server origin")
    func openPanelPolicyOriginChecks() {
        let origin = URL(string: "http://127.0.0.1:41234")!
        #expect(
            T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "127.0.0.1",
                securityOriginPort: 41234,
                serverOrigin: origin
            )
        )
        // Cross-origin, other loopback port, scheme mismatch, opaque sandboxed origin,
        // and nil server origin must fail closed.
        #expect(
            !T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "https",
                securityOriginHost: "example.com",
                securityOriginPort: 0,
                serverOrigin: origin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "127.0.0.1",
                securityOriginPort: 9999,
                serverOrigin: origin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "https",
                securityOriginHost: "127.0.0.1",
                securityOriginPort: 41234,
                serverOrigin: origin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "",
                securityOriginHost: "",
                securityOriginPort: 0,
                serverOrigin: origin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "127.0.0.1",
                securityOriginPort: 41234,
                serverOrigin: nil
            )
        )

        // IPv6 loopback origins match with or without brackets, and default ports match port 0.
        let ipv6Origin = URL(string: "http://[::1]:3773")!
        #expect(
            T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "::1",
                securityOriginPort: 3773,
                serverOrigin: ipv6Origin
            )
        )
        #expect(
            T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "[::1]",
                securityOriginPort: 3773,
                serverOrigin: ipv6Origin
            )
        )
        #expect(
            T3ThreadNavigationPolicy.allowsOpenPanel(
                securityOriginScheme: "http",
                securityOriginHost: "127.0.0.1",
                securityOriginPort: 0,
                serverOrigin: URL(string: "http://127.0.0.1")!
            )
        )
    }

    @Test("Configures open-panel selection flags from WebKit open-panel parameters")
    @MainActor
    func openPanelConfigurationMapsParameters() {
        final class StubOpenPanel: T3OpenPanelConfiguring {
            var canChooseFiles = false
            var canChooseDirectories = true
            var allowsMultipleSelection = true
            var canCreateDirectories = true
        }

        let singleFile = StubOpenPanel()
        T3ThreadWebViewModel.configureOpenPanel(
            singleFile,
            for: T3WebViewOpenPanelRequest(
                allowsMultipleSelection: false,
                allowsDirectories: false
            )
        )
        #expect(singleFile.canChooseFiles)
        #expect(!singleFile.canChooseDirectories)
        #expect(!singleFile.allowsMultipleSelection)
        #expect(!singleFile.canCreateDirectories)

        let multiFile = StubOpenPanel()
        multiFile.allowsMultipleSelection = false
        T3ThreadWebViewModel.configureOpenPanel(
            multiFile,
            for: T3WebViewOpenPanelRequest(
                allowsMultipleSelection: true,
                allowsDirectories: false
            )
        )
        #expect(multiFile.canChooseFiles)
        #expect(!multiFile.canChooseDirectories)
        #expect(multiFile.allowsMultipleSelection)
        #expect(!multiFile.canCreateDirectories)

        let directoryCapable = StubOpenPanel()
        directoryCapable.canChooseDirectories = false
        directoryCapable.allowsMultipleSelection = false
        T3ThreadWebViewModel.configureOpenPanel(
            directoryCapable,
            for: T3WebViewOpenPanelRequest(
                allowsMultipleSelection: true,
                allowsDirectories: true
            )
        )
        #expect(directoryCapable.canChooseFiles)
        #expect(directoryCapable.canChooseDirectories)
        #expect(directoryCapable.allowsMultipleSelection)
        #expect(!directoryCapable.canCreateDirectories)
    }

    @Test("Clicking a hidden file input button invokes the open panel and populates input.files")
    @MainActor
    func embeddedFileAttachmentButtonOpensPanelAndPopulatesFiles() async throws {
        let server = try LocalSPATestServer(mode: .filePickerSPA)
        defer { server.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-t3-open-panel-\(UUID().uuidString)",
                isDirectory: true
            )
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let alphaURL = tempDir.appendingPathComponent("alpha.txt")
        let betaURL = tempDir.appendingPathComponent("beta.txt")
        try Data("hello".utf8).write(to: alphaURL)
        try Data("world!".utf8).write(to: betaURL)

        var receivedRequests: [T3WebViewOpenPanelRequest] = []
        var receivedWindow: NSWindow?

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "file-picker-test-\(UUID().uuidString)",
            title: "File picker test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            openPanelPresenter: { request, window, completion in
                receivedRequests.append(request)
                receivedWindow = window
                completion([alphaURL, betaURL])
                return {}
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "file-picker-test",
                        routeIdentity: "route-file-picker",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        let window = NSWindow(
            contentRect: NSRect(x: -10000, y: -10000, width: 320, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = webView
        webView.frame = NSRect(x: 0, y: 0, width: 320, height: 200)
        window.orderBack(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }

        // Wait until WebKit lays out the full-bleed attach button, then send
        // a real left-click mouse event to satisfy WebKit's user-gesture requirement.
        let layoutDeadline = Date().addingTimeInterval(8)
        while Date() < layoutDeadline {
            if let width = try? await webView.evaluateJavaScript(
                "document.getElementById('attach')?.getBoundingClientRect().width || 0"
            ) as? Double, width > 0 {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        let clickPoint = NSPoint(x: 160, y: 100)
        let downEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1.0
        ))
        let upEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime + 0.01,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0.0
        ))
        window.sendEvent(downEvent)
        window.sendEvent(upEvent)

        let pickDeadline = Date().addingTimeInterval(8)
        var pickedResult: String?
        while Date() < pickDeadline {
            if let value = try? await webView.evaluateJavaScript("window.__pickedFiles") as? String,
               !value.isEmpty {
                pickedResult = value
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }

        #expect(
            receivedRequests == [
                T3WebViewOpenPanelRequest(
                    allowsMultipleSelection: true,
                    allowsDirectories: false
                ),
            ]
        )
        #expect(receivedWindow === window)
        #expect(pickedResult == "alpha.txt:5,beta.txt:6")
    }

    @Test("Shutting down the webview cancels an open file panel and ignores late completion")
    @MainActor
    func shutdownCancelsActiveOpenPanelAndIgnoresLateCompletion() async throws {
        let server = try LocalSPATestServer(mode: .filePickerSPA)
        defer { server.stop() }

        var panelOpened = false
        var cancelCount = 0
        var capturedCompletion: (@MainActor ([URL]?) -> Void)?

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "file-picker-cancel-\(UUID().uuidString)",
            title: "File picker cancel test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            openPanelPresenter: { _, _, completion in
                panelOpened = true
                capturedCompletion = completion
                return {
                    cancelCount += 1
                }
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "file-picker-cancel",
                        routeIdentity: "route-file-picker-cancel",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        @MainActor
        final class RecordingUIDelegateProxy: NSObject, WKUIDelegate {
            let upstream: any WKUIDelegate
            var completedResults: [[URL]?] = []

            init(upstream: any WKUIDelegate) {
                self.upstream = upstream
            }

            func webView(
                _ webView: WKWebView,
                runOpenPanelWith parameters: WKOpenPanelParameters,
                initiatedByFrame frame: WKFrameInfo,
                completionHandler: @escaping @MainActor ([URL]?) -> Void
            ) {
                upstream.webView?(
                    webView,
                    runOpenPanelWith: parameters,
                    initiatedByFrame: frame
                ) { [weak self] urls in
                    self?.completedResults.append(urls)
                    completionHandler(urls)
                }
            }
        }

        let upstreamUIDelegate = try #require(webView.uiDelegate)
        let uiDelegateProxy = RecordingUIDelegateProxy(upstream: upstreamUIDelegate)
        webView.uiDelegate = uiDelegateProxy

        let window = NSWindow(
            contentRect: NSRect(x: -10000, y: -10000, width: 320, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = webView
        webView.frame = NSRect(x: 0, y: 0, width: 320, height: 200)
        window.orderBack(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }

        let layoutDeadline = Date().addingTimeInterval(8)
        while Date() < layoutDeadline {
            if let width = try? await webView.evaluateJavaScript(
                "document.getElementById('attach')?.getBoundingClientRect().width || 0"
            ) as? Double, width > 0 {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        let clickPoint = NSPoint(x: 160, y: 100)
        let downEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1.0
        ))
        let upEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime + 0.01,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0.0
        ))
        window.sendEvent(downEvent)
        window.sendEvent(upEvent)

        let openDeadline = Date().addingTimeInterval(8)
        while Date() < openDeadline, !panelOpened {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(panelOpened)
        #expect(cancelCount == 0)
        #expect(uiDelegateProxy.completedResults.isEmpty)

        // Tearing down the view while the open panel is active must cancel the panel
        // and complete WebKit's callback immediately with nil before any late panel callback.
        model.shutdown()
        #expect(cancelCount == 1)
        #expect(uiDelegateProxy.completedResults.count == 1)
        #expect(uiDelegateProxy.completedResults[0] == nil)

        // Simulating AppKit delivering the panel's completion callback after cancel
        // must be a safe no-op rather than invoking WebKit's completion handler again.
        capturedCompletion?(nil)
        capturedCompletion?([URL(fileURLWithPath: "/tmp/ignored.txt")])
        #expect(uiDelegateProxy.completedResults.count == 1)
        #expect(uiDelegateProxy.completedResults[0] == nil)
    }

    @Test("Denies file open panels initiated by sandboxed non-same-origin iframes")
    @MainActor
    func sandboxedIframeFilePickerIsRejected() async throws {
        let server = try LocalSPATestServer(mode: .sandboxedIframeFilePickerSPA)
        defer { server.stop() }

        var presenterCalls = 0
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "file-picker-iframe-\(UUID().uuidString)",
            title: "Sandboxed iframe file picker test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            openPanelPresenter: { _, _, completion in
                presenterCalls += 1
                completion(nil)
                return {}
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "file-picker-iframe",
                        routeIdentity: "route-file-picker-iframe",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        let window = NSWindow(
            contentRect: NSRect(x: -10000, y: -10000, width: 320, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = webView
        webView.frame = NSRect(x: 0, y: 0, width: 320, height: 200)
        window.orderBack(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }

        let readyDeadline = Date().addingTimeInterval(8)
        while Date() < readyDeadline {
            if let ready = try? await webView.evaluateJavaScript("window.__iframeReady === true")
                as? Bool, ready {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }

        let clickPoint = NSPoint(x: 160, y: 100)
        let downEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1.0
        ))
        let upEvent = try #require(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: clickPoint,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime + 0.01,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0.0
        ))
        window.sendEvent(downEvent)
        window.sendEvent(upEvent)

        // Confirm the iframe's click handler ran and attempted picker.click(),
        // then wait for the rejected input's cancel event and verify the
        // presenter was never invoked.
        let clickDeadline = Date().addingTimeInterval(8)
        var iframeClicked = false
        while Date() < clickDeadline {
            if let clicked = try? await webView.evaluateJavaScript(
                "window.__iframeClicked === true"
            ) as? Bool, clicked {
                iframeClicked = true
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(iframeClicked)

        let cancelDeadline = Date().addingTimeInterval(4)
        var iframeCancelled = false
        while Date() < cancelDeadline {
            if let cancelled = try? await webView.evaluateJavaScript(
                "window.__iframeCancelled === true"
            ) as? Bool, cancelled {
                iframeCancelled = true
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(iframeCancelled)
        #expect(presenterCalls == 0)
    }

    @Test(
        "Download navigation policy enforces same-origin boundaries for actions, responses, and redirects"
    )
    func downloadNavigationPolicyBoundaries() {
        let serverOrigin = URL(string: "http://127.0.0.1:3773")!
        let ipv6Origin = URL(string: "http://[::1]:3773")!
        let sameSource = T3ThreadNavigationPolicy.SecurityOriginSnapshot(
            scheme: "http",
            host: "127.0.0.1",
            port: 3773
        )
        let ipv6Source = T3ThreadNavigationPolicy.SecurityOriginSnapshot(
            scheme: "http",
            host: "::1",
            port: 3773
        )
        let opaqueSource = T3ThreadNavigationPolicy.SecurityOriginSnapshot(
            scheme: "",
            host: "",
            port: 0
        )
        let otherPortSource = T3ThreadNavigationPolicy.SecurityOriginSnapshot(
            scheme: "http",
            host: "127.0.0.1",
            port: 3774
        )

        // Same-origin blob, http, and data downloads from a same-origin frame are allowed.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(
                    string: "blob:http://127.0.0.1:3773/550e8400-e29b-41d4-a716-446655440000"
                ),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .download
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(
                    string: "blob:http://%5B::1%5D:3773/550e8400-e29b-41d4-a716-446655440000"
                ),
                serverOrigin: ipv6Origin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: ipv6Source
            ) == .download
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/api/assets/media?id=1"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: true,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .download
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "data:text/plain;base64,aGVsbG8="),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .download
        )

        // Pairing route never downloads; it still triggers repair.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/pair"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: true,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .triggerRepair
        )

        // Opaque, cross-origin, and other-loopback-port frames or targets are rejected.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "blob:null/550e8400-e29b-41d4-a716-446655440000"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: opaqueSource
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(
                    string: "blob:http://127.0.0.1:3774/550e8400-e29b-41d4-a716-446655440000"
                ),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/api/assets/media?id=1"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: opaqueSource
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "data:text/plain;base64,aGVsbG8="),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: otherPortSource
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "file:///etc/passwd"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: true,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "https://example.com/archive.zip"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: true,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .openExternal(URL(string: "https://example.com/archive.zip")!)
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "https://example.com/archive.zip"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: true,
                sourceOrigin: sameSource
            ) == .cancel
        )

        // Response policy turns same-origin attachments and non-renderable types into downloads.
        #expect(
            T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: URL(string: "http://127.0.0.1:3773/api/media?path=clip.mp4"),
                serverOrigin: serverOrigin,
                isForMainFrame: true,
                canShowMIMEType: true,
                contentDisposition: "attachment; filename=\"sample-preview.mp4\""
            ) == .download
        )
        #expect(
            T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: URL(string: "http://127.0.0.1:3773/api/media?path=raw.bin"),
                serverOrigin: serverOrigin,
                isForMainFrame: true,
                canShowMIMEType: false,
                contentDisposition: nil
            ) == .download
        )
        #expect(
            T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: URL(string: "http://127.0.0.1:3773/env-1/thread-1"),
                serverOrigin: serverOrigin,
                isForMainFrame: true,
                canShowMIMEType: true,
                contentDisposition: "inline"
            ) == .allow
        )
        #expect(
            T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: URL(string: "http://127.0.0.1:3774/api/media?path=clip.mp4"),
                serverOrigin: serverOrigin,
                isForMainFrame: true,
                canShowMIMEType: false,
                contentDisposition: "attachment; filename=\"clip.mp4\""
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: URL(string: "http://127.0.0.1:3773/api/media?path=clip.mp4"),
                serverOrigin: serverOrigin,
                isForMainFrame: false,
                canShowMIMEType: true,
                contentDisposition: "attachment; filename=\"clip.mp4\""
            ) == .cancel
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/api/media?path=clip.mp4"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                shouldPerformDownload: false,
                sourceOrigin: opaqueSource,
                sourceIsSubframe: true
            ) == .cancel
        )
        // App-initiated `WKWebView.load(_:)` must load the thread under both
        // WebKit behaviors: binaries linked against the macOS 15 SDK get a nil
        // source frame, newer SDKs get a main frame with an empty origin.
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/env-1/thread-1"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                sourceOrigin: nil,
                sourceIsSubframe: false
            ) == .allow
        )
        #expect(
            T3ThreadNavigationPolicy.navigationDecision(
                targetURL: URL(string: "http://127.0.0.1:3773/env-1/thread-1"),
                serverOrigin: serverOrigin,
                isMainFrame: true,
                isLinkActivated: false,
                sourceOrigin: opaqueSource,
                sourceIsSubframe: false
            ) == .allow
        )

        // Redirects during a download must stay on the same origin and off /pair.
        #expect(
            T3ThreadNavigationPolicy.allowsDownloadRedirect(
                targetURL: URL(string: "http://127.0.0.1:3773/api/media/redirected"),
                serverOrigin: serverOrigin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsDownloadRedirect(
                targetURL: URL(string: "http://127.0.0.1:3773/pair"),
                serverOrigin: serverOrigin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsDownloadRedirect(
                targetURL: URL(string: "http://127.0.0.1:3774/api/media"),
                serverOrigin: serverOrigin
            )
        )
        #expect(
            !T3ThreadNavigationPolicy.allowsDownloadRedirect(
                targetURL: URL(string: "https://example.com/file.mp4"),
                serverOrigin: serverOrigin
            )
        )
    }

    @Test(
        "Extracts navigation source context safely when WebKit returns nil sourceFrame or request"
    )
    @MainActor
    func navigationSourceContextHandlesNilWebKitObjCProperties() {
        final class FakeOrigin: NSObject {
            @objc let `protocol`: String
            @objc let host: String
            @objc let port: Int

            init(protocol scheme: String, host: String, port: Int) {
                self.protocol = scheme
                self.host = host
                self.port = port
            }
        }

        final class FakeFrame: NSObject {
            @objc let isMainFrame: Bool
            @objc let request: NSURLRequest?
            @objc let securityOrigin: Any?

            init(isMainFrame: Bool, request: NSURLRequest?, securityOrigin: Any?) {
                self.isMainFrame = isMainFrame
                self.request = request
                self.securityOrigin = securityOrigin
            }
        }

        final class FakeNavigationAction: NSObject {
            @objc let request: NSURLRequest?
            @objc let sourceFrame: Any?

            init(request: NSURLRequest?, sourceFrame: Any?) {
                self.request = request
                self.sourceFrame = sourceFrame
            }
        }

        let targetURL = URL(string: "http://127.0.0.1:3773/env-1/thread-1")!
        let targetRequest = NSURLRequest(url: targetURL)

        // Objective-C nil `sourceFrame`: app-initiated load in a macOS 15 SDK-linked binary.
        let nilSourceAction = FakeNavigationAction(request: targetRequest, sourceFrame: nil)
        let nilSourceContext = T3ThreadNavigationPolicy.navigationSourceContext(
            from: nilSourceAction
        )
        #expect(nilSourceContext.targetURL == targetURL)
        #expect(nilSourceContext.sourceOrigin == nil)
        #expect(!nilSourceContext.sourceIsSubframe)

        // Main source frame with Objective-C nil `request` and an empty origin:
        // app-initiated load in a binary linked against a newer SDK.
        let mainFrameAction = FakeNavigationAction(
            request: targetRequest,
            sourceFrame: FakeFrame(
                isMainFrame: true,
                request: nil,
                securityOrigin: FakeOrigin(protocol: "", host: "", port: 0)
            )
        )
        let mainFrameContext = T3ThreadNavigationPolicy.navigationSourceContext(
            from: mainFrameAction
        )
        #expect(mainFrameContext.targetURL == targetURL)
        #expect(!mainFrameContext.sourceIsSubframe)

        // A non-main source frame without a URL or origin stays a subframe (fail closed).
        let emptySubframeAction = FakeNavigationAction(
            request: targetRequest,
            sourceFrame: FakeFrame(isMainFrame: false, request: nil, securityOrigin: nil)
        )
        let emptySubframeContext = T3ThreadNavigationPolicy.navigationSourceContext(
            from: emptySubframeAction
        )
        #expect(emptySubframeContext.sourceOrigin == nil)
        #expect(emptySubframeContext.sourceIsSubframe)

        // Real sandboxed `about:srcdoc` iframe still classifies as an untrusted subframe.
        let srcdocFrameAction = FakeNavigationAction(
            request: targetRequest,
            sourceFrame: FakeFrame(
                isMainFrame: false,
                request: NSURLRequest(url: URL(string: "about:srcdoc")!),
                securityOrigin: FakeOrigin(protocol: "", host: "", port: 0)
            )
        )
        let srcdocContext = T3ThreadNavigationPolicy.navigationSourceContext(
            from: srcdocFrameAction
        )
        #expect(srcdocContext.targetURL == targetURL)
        #expect(
            srcdocContext.sourceOrigin == T3ThreadNavigationPolicy.SecurityOriginSnapshot(
                scheme: "",
                host: "",
                port: 0
            )
        )
        #expect(srcdocContext.sourceIsSubframe)
    }

    @Test("Sanitizes download filenames and configures NSSavePanel defaults")
    @MainActor
    func downloadFilenameSanitizationAndSavePanelConfiguration() {
        #expect(T3WebViewDownloadFilename
            .sanitize("sample-preview.mp4") == "sample-preview.mp4")
        #expect(T3WebViewDownloadFilename.sanitize("../../etc/passwd") == "passwd")
        #expect(T3WebViewDownloadFilename.sanitize("C:\\temp\\clip.mp4") == "clip.mp4")
        #expect(T3WebViewDownloadFilename.sanitize("clip:2026\u{0000}.mp4") == "clip_2026.mp4")
        #expect(T3WebViewDownloadFilename.sanitize("   ") == "download")
        #expect(T3WebViewDownloadFilename.sanitize(".") == "download")
        #expect(T3WebViewDownloadFilename.sanitize("..") == "download")

        @MainActor
        final class StubSavePanel: T3SavePanelConfiguring {
            var nameFieldStringValue = ""
            var directoryURL: URL?
            var canCreateDirectories = false
            var isExtensionHidden = true
        }

        let downloadsDir = URL(fileURLWithPath: "/tmp/downloads", isDirectory: true)
        let panel = StubSavePanel()
        T3ThreadWebViewModel.configureSavePanel(
            panel,
            for: T3WebViewSavePanelRequest(
                suggestedFilename: "sample-preview.mp4",
                defaultDirectoryURL: downloadsDir
            )
        )
        #expect(panel.nameFieldStringValue == "sample-preview.mp4")
        #expect(panel.directoryURL == downloadsDir)
        #expect(panel.canCreateDirectories)
        #expect(!panel.isExtensionHidden)
    }

    @Test("commitDownloadedFile rejects unapproved overwrites and replaces only when approved")
    @MainActor
    func commitDownloadedFileRequiresApprovalToOverwrite() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-t3-commit-\(UUID().uuidString)",
                isDirectory: true
            )
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let destination = tempDir.appendingPathComponent("clip.mp4")
        let stagingA = tempDir.appendingPathComponent(".staging-a.tmp")
        let stagingB = tempDir.appendingPathComponent(".staging-b.tmp")
        try Data("first-completed-video".utf8).write(to: destination)
        try Data("unapproved-overwrite".utf8).write(to: stagingA)
        try Data("approved-replacement".utf8).write(to: stagingB)

        #expect(throws: CocoaError.self) {
            try T3ThreadWebViewModel.commitDownloadedFile(
                from: stagingA,
                to: destination,
                allowReplacingExisting: false
            )
        }
        #expect(try Data(contentsOf: destination) == Data("first-completed-video".utf8))

        try T3ThreadWebViewModel.commitDownloadedFile(
            from: stagingB,
            to: destination,
            allowReplacingExisting: true
        )
        #expect(try Data(contentsOf: destination) == Data("approved-replacement".utf8))
        #expect(!FileManager.default.fileExists(atPath: stagingB.path))
    }

    @Test(
        "Overlapping downloads targeting the same absent path reject the second transfer and preserve the first"
    )
    @MainActor
    func overlappingDownloadsToSameAbsentDestinationRejectConflict() async throws {
        let server = try LocalSPATestServer(mode: .mediaDownloadSPA)
        defer {
            server.releaseGatedDownload()
            server.stop()
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-t3-overlap-\(UUID().uuidString)",
                isDirectory: true
            )
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let sharedDestination = tempDir.appendingPathComponent("shared-clip.mp4")
        var panelCount = 0
        var reportedErrors: [String] = []

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "download-overlap-\(UUID().uuidString)",
            title: "Download overlap test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            savePanelPresenter: { _, _, completion in
                panelCount += 1
                completion(sharedDestination)
                return {}
            },
            downloadErrorPresenter: { message, _ in
                reportedErrors.append(message)
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "download-overlap",
                        routeIdentity: "route-download-overlap",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        @MainActor
        final class RecordingDownloadProxy: NSObject, WKNavigationDelegate, WKDownloadDelegate {
            let upstream: any WKNavigationDelegate
            var upstreamDownloads: [ObjectIdentifier: any WKDownloadDelegate] = [:]
            var completedDestinations: [URL?] = []

            init(upstream: any WKNavigationDelegate) {
                self.upstream = upstream
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationAction: WKNavigationAction,
                decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
            ) {
                upstream.webView?(
                    webView,
                    decidePolicyFor: navigationAction,
                    decisionHandler: decisionHandler
                )
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationResponse: WKNavigationResponse,
                decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
            ) {
                upstream.webView?(
                    webView,
                    decidePolicyFor: navigationResponse,
                    decisionHandler: decisionHandler
                )
            }

            func webView(
                _ webView: WKWebView,
                navigationAction: WKNavigationAction,
                didBecome download: WKDownload
            ) {
                upstream.webView?(webView, navigationAction: navigationAction, didBecome: download)
                if let delegate = download.delegate {
                    upstreamDownloads[ObjectIdentifier(download)] = delegate
                    download.delegate = self
                }
            }

            func webView(
                _ webView: WKWebView,
                navigationResponse: WKNavigationResponse,
                didBecome download: WKDownload
            ) {
                upstream.webView?(
                    webView,
                    navigationResponse: navigationResponse,
                    didBecome: download
                )
                if let delegate = download.delegate {
                    upstreamDownloads[ObjectIdentifier(download)] = delegate
                    download.delegate = self
                }
            }

            func download(
                _ download: WKDownload,
                decideDestinationUsing response: URLResponse,
                suggestedFilename: String,
                completionHandler: @escaping @MainActor (URL?) -> Void
            ) {
                guard let delegate = upstreamDownloads[ObjectIdentifier(download)] else {
                    completionHandler(nil)
                    return
                }
                delegate.download(
                    download,
                    decideDestinationUsing: response,
                    suggestedFilename: suggestedFilename
                ) { [weak self] url in
                    self?.completedDestinations.append(url)
                    completionHandler(url)
                }
            }

            func downloadDidFinish(_ download: WKDownload) {
                upstreamDownloads.removeValue(forKey: ObjectIdentifier(download))?
                    .downloadDidFinish?(download)
            }

            func download(
                _ download: WKDownload,
                didFailWithError error: Error,
                resumeData: Data?
            ) {
                upstreamDownloads.removeValue(forKey: ObjectIdentifier(download))?
                    .download?(download, didFailWithError: error, resumeData: resumeData)
            }
        }

        let upstreamNav = try #require(webView.navigationDelegate)
        let proxy = RecordingDownloadProxy(upstream: upstreamNav)
        webView.navigationDelegate = proxy

        // Start download 1 whose server response body stays paused behind a semaphore,
        // and wait until its destination has been accepted and staged.
        _ = try await webView.evaluateJavaScript("window.__triggerGatedDownload()")
        let firstAcceptedDeadline = Date().addingTimeInterval(8)
        while Date() < firstAcceptedDeadline, proxy.completedDestinations.count < 1 {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(proxy.completedDestinations.count == 1)
        #expect(proxy.completedDestinations[0] != nil)

        // Start download 2 choosing the exact same initially absent destination while
        // download 1 is still transferring; it must be rejected without overwriting.
        _ = try await webView.evaluateJavaScript("window.__triggerDirectDownload()")
        let secondDecisionDeadline = Date().addingTimeInterval(8)
        while Date() < secondDecisionDeadline, proxy.completedDestinations.count < 2 {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(panelCount == 2)
        #expect(proxy.completedDestinations.count == 2)
        #expect(proxy.completedDestinations[1] == nil)
        #expect(reportedErrors.count == 1)
        #expect(reportedErrors[0].contains("shared-clip.mp4"))

        // Release download 1 and verify its bytes land intact with no leftover staging files.
        server.releaseGatedDownload()
        let finishDeadline = Date().addingTimeInterval(8)
        while Date() < finishDeadline,
              !FileManager.default.fileExists(atPath: sharedDestination.path) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(try Data(contentsOf: sharedDestination) == Data("gated-first-download-bytes".utf8))
        let entries = try FileManager.default.contentsOfDirectory(atPath: tempDir.path)
        #expect(entries == ["shared-clip.mp4"])
    }

    @Test("Blob media download in embedded WKWebView saves file bytes and replaces existing files")
    @MainActor
    func embeddedBlobMediaDownloadSavesAndReplacesFile() async throws {
        let server = try LocalSPATestServer(mode: .mediaDownloadSPA)
        defer { server.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-t3-download-\(UUID().uuidString)",
                isDirectory: true
            )
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let firstDest = tempDir.appendingPathComponent("sample-preview.mp4")
        let directDest = tempDir.appendingPathComponent("direct-clip.mp4")
        let replaceDest = tempDir.appendingPathComponent("existing-preview.mp4")
        try Data("stale-previous-content".utf8).write(to: replaceDest)

        var destinationQueue = [firstDest, directDest, replaceDest]
        var receivedRequests: [T3WebViewSavePanelRequest] = []
        var receivedWindows: [NSWindow?] = []
        var reportedErrors: [String] = []

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "media-download-test-\(UUID().uuidString)",
            title: "Media download test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            savePanelPresenter: { request, window, completion in
                receivedRequests.append(request)
                receivedWindows.append(window)
                let nextURL = destinationQueue.isEmpty ? nil : destinationQueue.removeFirst()
                // Complete asynchronously to mirror a user confirming NSSavePanel
                // after the page already scheduled URL.revokeObjectURL.
                Task { @MainActor in
                    try? await Task.sleep(for: .milliseconds(50))
                    completion(nextURL)
                }
                return {}
            },
            downloadErrorPresenter: { message, _ in
                reportedErrors.append(message)
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "media-download-test",
                        routeIdentity: "route-media-download",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        let window = NSWindow(
            contentRect: NSRect(x: -10000, y: -10000, width: 320, height: 200),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = webView
        webView.frame = NSRect(x: 0, y: 0, width: 320, height: 200)
        window.orderBack(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }

        // Trigger T3 Code's exact blob download flow: fetch -> createObjectURL -> detached <a
        // download>.click() -> revokeObjectURL.
        _ = try await webView.evaluateJavaScript("void window.__triggerBlobDownload()")

        let firstDeadline = Date().addingTimeInterval(8)
        while Date() < firstDeadline, !FileManager.default.fileExists(atPath: firstDest.path) {
            try await Task.sleep(for: .milliseconds(25))
        }
        let expectedBytes = Data("ftypmp42-synthetic-media-payload".utf8)
        #expect(try Data(contentsOf: firstDest) == expectedBytes)

        // Trigger a direct same-origin <a href="..." download="direct-clip.mp4"> download.
        _ = try await webView.evaluateJavaScript("window.__triggerDirectDownload()")

        let directDeadline = Date().addingTimeInterval(8)
        while Date() < directDeadline, !FileManager.default.fileExists(atPath: directDest.path) {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(try Data(contentsOf: directDest) == expectedBytes)

        // Trigger a third download targeting an already-existing file via
        // Content-Disposition: attachment to verify staging + atomic replacement
        // succeeds without WKDownload file-exists failure.
        _ = try await webView.evaluateJavaScript("window.__triggerAttachmentNavigation()")

        let replaceDeadline = Date().addingTimeInterval(8)
        while Date() < replaceDeadline {
            if let current = try? Data(contentsOf: replaceDest), current == expectedBytes {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(try Data(contentsOf: replaceDest) == expectedBytes)

        let entries = try FileManager.default.contentsOfDirectory(atPath: tempDir.path)
        #expect(entries.sorted() == [
            "direct-clip.mp4",
            "existing-preview.mp4",
            "sample-preview.mp4",
        ])
        #expect(receivedRequests.map(\.suggestedFilename) == [
            "sample-preview.mp4",
            "direct-clip.mp4",
            "sample-preview.mp4",
        ])
        #expect(receivedWindows.count == 3)
        #expect(receivedWindows[0] === window)
        #expect(receivedWindows[1] === window)
        #expect(receivedWindows[2] === window)
        #expect(reportedErrors.isEmpty)
        #expect(model.loadState == .ready)
        #expect(webView.url?.path == "/env-1/thread-1")
    }

    @Test("Shutting down the webview cancels an active save panel and ignores late completion")
    @MainActor
    func shutdownCancelsActiveSavePanelAndIgnoresLateCompletion() async throws {
        let server = try LocalSPATestServer(mode: .mediaDownloadSPA)
        defer { server.stop() }

        var panelOpened = false
        var cancelCount = 0
        var capturedCompletion: (@MainActor (URL?) -> Void)?
        var reportedErrors: [String] = []

        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "download-cancel-\(UUID().uuidString)",
            title: "Download cancel test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            savePanelPresenter: { _, _, completion in
                panelOpened = true
                capturedCompletion = completion
                return {
                    cancelCount += 1
                }
            },
            downloadErrorPresenter: { message, _ in
                reportedErrors.append(message)
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "download-cancel",
                        routeIdentity: "route-download-cancel",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        @MainActor
        final class RecordingDownloadDelegateProxy:
            NSObject,
            WKNavigationDelegate,
            WKDownloadDelegate {
            let upstream: any WKNavigationDelegate
            var upstreamDownloads: [ObjectIdentifier: any WKDownloadDelegate] = [:]
            var completedDestinations: [URL?] = []

            init(upstream: any WKNavigationDelegate) {
                self.upstream = upstream
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationAction: WKNavigationAction,
                decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
            ) {
                upstream.webView?(
                    webView,
                    decidePolicyFor: navigationAction,
                    decisionHandler: decisionHandler
                )
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationResponse: WKNavigationResponse,
                decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
            ) {
                upstream.webView?(
                    webView,
                    decidePolicyFor: navigationResponse,
                    decisionHandler: decisionHandler
                )
            }

            func webView(
                _ webView: WKWebView,
                navigationAction: WKNavigationAction,
                didBecome download: WKDownload
            ) {
                upstream.webView?(webView, navigationAction: navigationAction, didBecome: download)
                if let delegate = download.delegate {
                    upstreamDownloads[ObjectIdentifier(download)] = delegate
                    download.delegate = self
                }
            }

            func webView(
                _ webView: WKWebView,
                navigationResponse: WKNavigationResponse,
                didBecome download: WKDownload
            ) {
                upstream.webView?(
                    webView,
                    navigationResponse: navigationResponse,
                    didBecome: download
                )
                if let delegate = download.delegate {
                    upstreamDownloads[ObjectIdentifier(download)] = delegate
                    download.delegate = self
                }
            }

            func download(
                _ download: WKDownload,
                decideDestinationUsing response: URLResponse,
                suggestedFilename: String,
                completionHandler: @escaping @MainActor (URL?) -> Void
            ) {
                guard let delegate = upstreamDownloads[ObjectIdentifier(download)] else {
                    completionHandler(nil)
                    return
                }
                delegate.download(
                    download,
                    decideDestinationUsing: response,
                    suggestedFilename: suggestedFilename
                ) { [weak self] url in
                    self?.completedDestinations.append(url)
                    completionHandler(url)
                }
            }

            func downloadDidFinish(_ download: WKDownload) {
                upstreamDownloads.removeValue(forKey: ObjectIdentifier(download))?
                    .downloadDidFinish?(download)
            }

            func download(
                _ download: WKDownload,
                didFailWithError error: Error,
                resumeData: Data?
            ) {
                upstreamDownloads.removeValue(forKey: ObjectIdentifier(download))?
                    .download?(download, didFailWithError: error, resumeData: resumeData)
            }
        }

        let upstreamNavDelegate = try #require(webView.navigationDelegate)
        let downloadProxy = RecordingDownloadDelegateProxy(upstream: upstreamNavDelegate)
        webView.navigationDelegate = downloadProxy

        _ = try await webView.evaluateJavaScript("void window.__triggerBlobDownload()")

        let openDeadline = Date().addingTimeInterval(8)
        while Date() < openDeadline, !panelOpened {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(panelOpened)
        #expect(cancelCount == 0)
        #expect(downloadProxy.completedDestinations.isEmpty)

        // Tearing down the view while the save panel is active must cancel the panel
        // and complete WebKit's WKDownload destination callback immediately with nil.
        model.shutdown()
        #expect(cancelCount == 1)
        #expect(downloadProxy.completedDestinations.count == 1)
        #expect(downloadProxy.completedDestinations[0] == nil)

        // Late AppKit callbacks after cancel must be no-ops and leave WebKit's completion
        // unchanged.
        capturedCompletion?(nil)
        capturedCompletion?(URL(fileURLWithPath: "/tmp/should-not-be-written.mp4"))
        #expect(downloadProxy.completedDestinations.count == 1)
        #expect(downloadProxy.completedDestinations[0] == nil)
        #expect(reportedErrors.isEmpty)
    }

    @Test("Denies downloads initiated by sandboxed non-same-origin iframes")
    @MainActor
    func sandboxedIframeDownloadIsRejected() async throws {
        let server = try LocalSPATestServer(mode: .sandboxedIframeDownloadSPA)
        defer { server.stop() }

        var presenterCalls = 0
        let selection = WorkspaceT3ThreadSelection(
            hostID: UUID(),
            environmentID: "env-1",
            threadID: "thread-1"
        )
        let model = T3ThreadWebViewModel(
            selection: selection,
            hostKey: "download-iframe-\(UUID().uuidString)",
            title: "Sandboxed iframe download test",
            websiteDataStoreProvider: { _ in .nonPersistent() },
            savePanelPresenter: { _, _, completion in
                presenterCalls += 1
                completion(nil)
                return {}
            },
            prepareEndpoint: { _ in
                T3PreparedWebViewEndpoint(
                    origin: server.origin,
                    dataStoreIdentifier: T3CodeHostDataStoreIdentifier.uuid(
                        forHostKey: "download-iframe",
                        routeIdentity: "route-download-iframe",
                        environmentID: "env-1"
                    ),
                    environmentID: "env-1"
                )
            }
        )
        defer { model.shutdown() }

        model.ensureLoaded()
        let loadDeadline = Date().addingTimeInterval(8)
        while Date() < loadDeadline, model.loadState != .ready || model.webView == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.loadState == .ready)
        let webView = try #require(model.webView)

        @MainActor
        final class RecordingNavigationPolicyProxy: NSObject, WKNavigationDelegate {
            struct RecordedAction {
                let urlString: String
                let shouldPerformDownload: Bool
                let policy: WKNavigationActionPolicy
            }

            let upstream: any WKNavigationDelegate
            var actions: [RecordedAction] = []

            init(upstream: any WKNavigationDelegate) {
                self.upstream = upstream
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationAction: WKNavigationAction,
                decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
            ) {
                let urlString = navigationAction.request.url?.absoluteString ?? ""
                let shouldDownload = navigationAction.shouldPerformDownload
                upstream
                    .webView?(webView, decidePolicyFor: navigationAction) { [weak self] policy in
                        self?.actions.append(
                            RecordedAction(
                                urlString: urlString,
                                shouldPerformDownload: shouldDownload,
                                policy: policy
                            )
                        )
                        decisionHandler(policy)
                    }
            }

            func webView(
                _ webView: WKWebView,
                decidePolicyFor navigationResponse: WKNavigationResponse,
                decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
            ) {
                upstream.webView?(
                    webView,
                    decidePolicyFor: navigationResponse,
                    decisionHandler: decisionHandler
                )
            }

            func webView(
                _ webView: WKWebView,
                navigationAction: WKNavigationAction,
                didBecome download: WKDownload
            ) {
                upstream.webView?(webView, navigationAction: navigationAction, didBecome: download)
            }

            func webView(
                _ webView: WKWebView,
                navigationResponse: WKNavigationResponse,
                didBecome download: WKDownload
            ) {
                upstream.webView?(
                    webView,
                    navigationResponse: navigationResponse,
                    didBecome: download
                )
            }
        }

        let upstreamNavDelegate = try #require(webView.navigationDelegate)
        let navProxy = RecordingNavigationPolicyProxy(upstream: upstreamNavDelegate)
        webView.navigationDelegate = navProxy

        // Wait until the sandboxed iframe finishes loading, then trigger its download
        // attempts one by one while the forwarding delegate observes every policy decision.
        let readyDeadline = Date().addingTimeInterval(8)
        var iframeReady = false
        while Date() < readyDeadline {
            if let ready = try? await webView
                .evaluateJavaScript("window.__iframeReady === true")
                as? Bool, ready {
                iframeReady = true
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(iframeReady)

        _ = try await webView.evaluateJavaScript("window.__runIframeDownloads()")

        let attemptDeadline = Date().addingTimeInterval(8)
        var iframeAttempted = false
        while Date() < attemptDeadline {
            if let attempted = try? await webView
                .evaluateJavaScript("window.__iframeAttempted === true")
                as? Bool, attempted {
                iframeAttempted = true
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(iframeAttempted)

        let mediaURLString = "\(server.origin.absoluteString)/media/sample-preview.mp4"
        let observeDeadline = Date().addingTimeInterval(8)
        while Date() < observeDeadline {
            let observedMedia = navProxy.actions.contains { $0.urlString == mediaURLString }
            if observedMedia {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }

        let mediaActions = navProxy.actions.filter { $0.urlString == mediaURLString }
        #expect(!mediaActions.isEmpty)
        #expect(mediaActions.allSatisfy { $0.policy == .cancel })

        let blobActions = navProxy.actions.filter { $0.urlString.hasPrefix("blob:") }
        #expect(blobActions.allSatisfy { $0.policy == .cancel })

        #expect(!server.recordedRequestPaths.contains("/media/sample-preview.mp4"))
        #expect(presenterCalls == 0)
    }
}

private final class LoadCallCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0

    func next() -> Int {
        lock.withLock {
            value += 1
            return value
        }
    }

    var count: Int {
        lock.withLock { value }
    }
}

private final class RepairFlagRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private var flags: [Bool] = []

    func record(_ flag: Bool) {
        lock.withLock { flags.append(flag) }
    }

    var snapshot: [Bool] {
        lock.withLock { flags }
    }
}

/// Minimal loopback HTTP server for testing WKWebView SPA redirect detection.
/// First request serves an HTML page that calls `history.replaceState(null, "", "/pair")`;
/// subsequent requests serve a normal thread page.
private final class LocalSPATestServer: @unchecked Sendable {
    enum Mode {
        case redirectFirstRequestToPair
        case normalSPA
        case alwaysDelayedRedirectToPair
        case filePickerSPA
        case sandboxedIframeFilePickerSPA
        case mediaDownloadSPA
        case sandboxedIframeDownloadSPA
    }

    let origin: URL
    private let listenFD: Int32
    private let mode: Mode
    private let queue = DispatchQueue(label: "t3.spa.test.server")
    private let lock = NSLock()
    private var stopped = false
    private var droppingConnections: Bool
    private var requestCount = 0
    private var requestPaths: [String] = []
    private let gatedDownloadRelease = DispatchSemaphore(value: 0)
    private var gatedDownloadReleased = false

    var totalRequests: Int {
        lock.withLock { requestCount }
    }

    var recordedRequestPaths: [String] {
        lock.withLock { requestPaths }
    }

    func releaseGatedDownload() {
        let shouldSignal = lock.withLock { () -> Bool in
            guard !gatedDownloadReleased else { return false }
            gatedDownloadReleased = true
            return true
        }
        if shouldSignal {
            gatedDownloadRelease.signal()
        }
    }

    convenience init(redirectFirstRequestToPair: Bool = true) throws {
        try self.init(mode: redirectFirstRequestToPair ? .redirectFirstRequestToPair : .normalSPA)
    }

    init(mode: Mode, initiallyDropping: Bool = false) throws {
        self.mode = mode
        droppingConnections = initiallyDropping
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        var reuse: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))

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
        guard bound == 0, Darwin.listen(fd, 8) == 0 else {
            Darwin.close(fd)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }

        var actual = sockaddr_in()
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &actual) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(fd, sockPtr, &len)
            }
        }
        let port = Int(UInt16(bigEndian: actual.sin_port))
        listenFD = fd
        origin = URL(string: "http://127.0.0.1:\(port)")!
        startAccepting()
    }

    func setDroppingConnections(_ value: Bool) {
        lock.withLock { droppingConnections = value }
    }

    func stop() {
        lock.withLock { stopped = true }
        Darwin.shutdown(listenFD, SHUT_RDWR)
        Darwin.close(listenFD)
    }

    private func startAccepting() {
        queue.async { [weak self] in
            while let self {
                if lock.withLock({ self.stopped }) {
                    break
                }
                let clientFD = Darwin.accept(listenFD, nil, nil)
                if clientFD < 0 {
                    break
                }
                DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                    self?.handleClient(clientFD)
                }
            }
        }
    }

    private func handleClient(_ clientFD: Int32) {
        defer { Darwin.close(clientFD) }
        var noSigPipe: Int32 = 1
        _ = setsockopt(
            clientFD,
            SOL_SOCKET,
            SO_NOSIGPIPE,
            &noSigPipe,
            socklen_t(MemoryLayout<Int32>.size)
        )
        var timeout = timeval(tv_sec: 1, tv_usec: 0)
        _ = setsockopt(
            clientFD,
            SOL_SOCKET,
            SO_RCVTIMEO,
            &timeout,
            socklen_t(MemoryLayout<timeval>.size)
        )
        var buffer = [UInt8](repeating: 0, count: 4096)
        let bytesRead = Darwin.read(clientFD, &buffer, buffer.count)
        guard bytesRead > 0 else {
            return
        }
        let requestText = String(decoding: buffer[0 ..< bytesRead], as: UTF8.self)
        let requestPath = requestText
            .split(separator: "\r\n", maxSplits: 1)
            .first?
            .split(separator: " ")
            .dropFirst()
            .first
            .map(String.init) ?? "/"

        let (count, shouldDrop) = lock.withLock { () -> (Int, Bool) in
            self.requestCount += 1
            self.requestPaths.append(requestPath)
            return (self.requestCount, self.droppingConnections)
        }
        if shouldDrop {
            var lingerOpt = linger(l_onoff: 1, l_linger: 0)
            _ = setsockopt(
                clientFD,
                SOL_SOCKET,
                SO_LINGER,
                &lingerOpt,
                socklen_t(MemoryLayout<linger>.size)
            )
            return
        }
        if requestPath == "/media/sample-preview.mp4" {
            let mediaBytes = "ftypmp42-synthetic-media-payload"
            let mediaResponse =
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Disposition: attachment; filename=\"sample-preview.mp4\"\r\nCache-Control: no-store\r\nContent-Length: \(mediaBytes.utf8.count)\r\nConnection: close\r\n\r\n\(mediaBytes)"
            _ = mediaResponse.withCString { ptr in
                Darwin.write(clientFD, ptr, strlen(ptr))
            }
            return
        }
        if requestPath == "/media/inline-clip.mp4" {
            let mediaBytes = "ftypmp42-synthetic-media-payload"
            let mediaResponse =
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nCache-Control: no-store\r\nContent-Length: \(mediaBytes.utf8.count)\r\nConnection: close\r\n\r\n\(mediaBytes)"
            _ = mediaResponse.withCString { ptr in
                Darwin.write(clientFD, ptr, strlen(ptr))
            }
            return
        }
        if requestPath == "/media/gated-first.mp4" {
            let mediaBytes = "gated-first-download-bytes"
            let headers =
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Disposition: attachment; filename=\"shared-clip.mp4\"\r\nCache-Control: no-store\r\nContent-Length: \(mediaBytes.utf8.count)\r\nConnection: close\r\n\r\n"
            _ = headers.withCString { ptr in
                Darwin.write(clientFD, ptr, strlen(ptr))
            }
            _ = gatedDownloadRelease.wait(timeout: .now() + .seconds(10))
            _ = mediaBytes.withCString { ptr in
                Darwin.write(clientFD, ptr, strlen(ptr))
            }
            return
        }
        let body = switch mode {
        case .redirectFirstRequestToPair where count == 1:
            "<!doctype html><html><body><script>history.replaceState(null,'','/pair');</script></body></html>"
        case .alwaysDelayedRedirectToPair:
            "<!doctype html><html><body><main>booting</main><script>setTimeout(() => history.replaceState(null,'','/pair'), 60);</script></body></html>"
        case .filePickerSPA:
            """
            <!doctype html><html><body style="margin:0">
            <input id="picker" type="file" multiple style="display:none">
            <button id="attach" type="button" style="position:fixed;inset:0;width:100vw;height:100vh;"
              onpointerdown="event.preventDefault()"
              onclick="document.getElementById('picker').click()">Attach</button>
            <script>
            window.__pickedFiles = "";
            document.getElementById("picker").addEventListener("change", (event) => {
              const files = Array.from(event.currentTarget.files || []);
              window.__pickedFiles = files.map((file) => `${file.name}:${file.size}`).join(",");
            });
            </script></body></html>
            """
        case .sandboxedIframeFilePickerSPA:
            """
            <!doctype html><html><body style="margin:0">
            <script>
            window.__iframeReady = false;
            window.__iframeClicked = false;
            window.__iframeCancelled = false;
            window.addEventListener("message", (event) => {
              if (event.data === "ready") window.__iframeReady = true;
              if (event.data === "clicked") window.__iframeClicked = true;
              if (event.data === "cancelled") window.__iframeCancelled = true;
            });
            </script>
            <iframe sandbox="allow-scripts" style="position:fixed;inset:0;width:100vw;height:100vh;border:0" srcdoc='
              <!doctype html><html><body style="margin:0">
              <input id="picker" type="file" style="display:none">
              <button id="attach" type="button" style="position:fixed;inset:0;width:100vw;height:100vh;">Attach</button>
              <script>
              const picker = document.getElementById("picker");
              picker.addEventListener("cancel", () => parent.postMessage("cancelled", "*"));
              document.getElementById("attach").addEventListener("click", () => {
                parent.postMessage("clicked", "*");
                picker.click();
              });
              parent.postMessage("ready", "*");
              </script></body></html>
            '></iframe>
            </body></html>
            """
        case .mediaDownloadSPA:
            """
            <!doctype html><html><body>
            <script>
            window.__triggerBlobDownload = async () => {
              const response = await fetch("/media/sample-preview.mp4");
              const blob = await response.blob();
              const url = URL.createObjectURL(blob);
              const link = document.createElement("a");
              link.href = url;
              link.download = "sample-preview.mp4";
              link.click();
              setTimeout(() => URL.revokeObjectURL(url), 0);
            };
            window.__triggerDirectDownload = () => {
              const link = document.createElement("a");
              link.href = "/media/inline-clip.mp4";
              link.download = "direct-clip.mp4";
              link.click();
            };
            window.__triggerAttachmentNavigation = () => {
              const link = document.createElement("a");
              link.href = "/media/sample-preview.mp4";
              link.click();
            };
            window.__triggerGatedDownload = () => {
              const link = document.createElement("a");
              link.href = "/media/gated-first.mp4";
              link.download = "shared-clip.mp4";
              link.click();
            };
            </script></body></html>
            """
        case .sandboxedIframeDownloadSPA:
            """
            <!doctype html><html><body>
            <script>
            window.__iframeReady = false;
            window.__iframeAttempted = false;
            window.addEventListener("message", (event) => {
              if (event.data === "ready") window.__iframeReady = true;
              if (event.data === "attempted") window.__iframeAttempted = true;
            });
            window.__runIframeDownloads = () => {
              document.getElementById("sandbox-frame").contentWindow.postMessage("run", "*");
            };
            </script>
            <iframe id="sandbox-frame" sandbox="allow-scripts allow-downloads" srcdoc='
              <!doctype html><html><body><script>
              window.addEventListener("message", (event) => {
                if (event.data !== "run") return;
                const blobUrl = URL.createObjectURL(new Blob(["nope"], { type: "text/plain" }));
                const a1 = document.createElement("a");
                a1.href = blobUrl;
                a1.download = "evil.txt";
                a1.click();
                setTimeout(() => {
                  const a2 = document.createElement("a");
                  a2.href = "\(origin.absoluteString)/media/sample-preview.mp4";
                  a2.download = "evil.mp4";
                  a2.click();
                  setTimeout(() => {
                    const a3 = document.createElement("a");
                    a3.href = "\(origin.absoluteString)/media/sample-preview.mp4";
                    a3.target = "_top";
                    a3.click();
                    parent.postMessage("attempted", "*");
                  }, 25);
                }, 25);
              });
              parent.postMessage("ready", "*");
              </script></body></html>
            '></iframe>
            </body></html>
            """
        default:
            """
            <!doctype html><html><head><script>
            (() => {
              const s = JSON.parse(localStorage.getItem("t3code:client-settings:v1") || "{}");
              window.__bootAppearance = {
                chatWidth: s.chatWidth,
                fontSizeInterface: s.fontSizeInterface,
                mode: localStorage.getItem("t3code:theme-appearance-mode"),
                followSystem: localStorage.getItem("t3code:theme-follow-system")
              };
            })();
            </script></head><body><main></main><script>
            const render = () => { document.querySelector('main').textContent = location.pathname; };
            const origPush = history.pushState.bind(history);
            history.pushState = function(s, t, u) { origPush(s, t, u); render(); };
            render();
            </script></body></html>
            """
        }
        let response = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n\(body)"
        _ = response.withCString { ptr in
            Darwin.write(clientFD, ptr, strlen(ptr))
        }
    }
}

private final class LockedBox<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T

    init(_ value: T) {
        self.value = value
    }

    func get() -> T {
        lock.withLock { value }
    }

    func set(_ newValue: T) {
        lock.withLock { value = newValue }
    }

    @discardableResult
    func modify<R>(_ transform: (inout T) -> R) -> R {
        lock.withLock { transform(&value) }
    }
}

private final class FakeLocalProcessVerifier: T3CodeLocalProcessVerifying, @unchecked Sendable {
    private struct EndpointKey: Hashable {
        let port: UInt16
        let family: T3CodeLoopbackAddressFamily
    }

    private let lock = NSLock()
    private var ownersByEndpoint: [EndpointKey: T3CodeLocalProcessIdentity] = [:]

    func setOwner(
        identity: T3CodeLocalProcessIdentity,
        port: UInt16,
        family: T3CodeLoopbackAddressFamily = .ipv4
    ) {
        lock.withLock {
            ownersByEndpoint[EndpointKey(port: port, family: family)] = identity
        }
    }

    func clearOwner(
        port: UInt16,
        family: T3CodeLoopbackAddressFamily? = nil
    ) {
        lock.withLock {
            if let family {
                _ = ownersByEndpoint.removeValue(forKey: EndpointKey(port: port, family: family))
            } else {
                _ = ownersByEndpoint.removeValue(forKey: EndpointKey(port: port, family: .ipv4))
                _ = ownersByEndpoint.removeValue(forKey: EndpointKey(port: port, family: .ipv6))
            }
        }
    }

    func verifyListeningProcess(
        pid: Int32,
        port: UInt16,
        allowedFamilies: [T3CodeLoopbackAddressFamily]
    ) -> T3CodeVerifiedLocalEndpoint? {
        lock.withLock {
            for family in allowedFamilies {
                if let owner = ownersByEndpoint[EndpointKey(port: port, family: family)],
                   owner.pid == pid {
                    return T3CodeVerifiedLocalEndpoint(identity: owner, family: family)
                }
            }
            return nil
        }
    }

    func isProcessListening(
        identity: T3CodeLocalProcessIdentity,
        port: UInt16,
        family: T3CodeLoopbackAddressFamily
    ) -> Bool {
        lock.withLock {
            ownersByEndpoint[EndpointKey(port: port, family: family)] == identity
        }
    }
}

private final class FakeSSHTunnel: T3CodeSSHTunneling, @unchecked Sendable {
    let localPort: Int
    let remoteHost: T3CodeLoopbackHost
    let remotePort: Int
    let routeIdentity: String
    let destinationKey: String
    let localOrigin: URL

    private let listener: T3CodeLocalForwardListener?
    private let lock = NSLock()
    private var reachable = true
    private var stops = 0
    private let stopDelayMilliseconds: Int

    var isControlSocketAlive: Bool {
        lock.withLock { reachable }
    }

    var stopCount: Int {
        lock.withLock { stops }
    }

    init(
        destinationKey: String,
        routeIdentity: String,
        remoteHost: T3CodeLoopbackHost = .ipv4,
        remotePort: Int,
        localOrigin: URL,
        stopDelayMilliseconds: Int = 0
    ) {
        self.destinationKey = destinationKey
        self.routeIdentity = routeIdentity
        self.remoteHost = remoteHost
        self.remotePort = remotePort
        self.localOrigin = localOrigin
        localPort = localOrigin.port ?? 0
        listener = nil
        self.stopDelayMilliseconds = stopDelayMilliseconds
    }

    init(
        destinationKey: String,
        routeIdentity: String,
        remotePort: Int,
        listener: T3CodeLocalForwardListener,
        stopDelayMilliseconds: Int = 0
    ) {
        self.destinationKey = destinationKey
        self.routeIdentity = routeIdentity
        remoteHost = .ipv4
        self.remotePort = remotePort
        localOrigin = listener.localOrigin
        localPort = listener.localPort
        self.listener = listener
        self.stopDelayMilliseconds = stopDelayMilliseconds
    }

    func retainViewLease() -> T3CodeTunnelViewLeaseResult {
        guard let listener else { return .notApplicable }
        guard isControlSocketAlive, let lease = listener.retainViewLease() else {
            return .unavailable
        }
        return .acquired(lease)
    }

    func setReachable(_ value: Bool) {
        lock.withLock { reachable = value }
    }

    func isReachable() async throws -> Bool {
        lock.withLock { reachable }
    }

    func stop() async {
        listener?.detachUpstream()
        if stopDelayMilliseconds > 0 {
            try? await Task.sleep(for: .milliseconds(stopDelayMilliseconds))
        }
        lock.withLock {
            reachable = false
            stops += 1
        }
    }
}

/// A fake SSH host for endpoint tests: answers the runtime-state probe with
/// `runtimeJSON` and `t3 pair` with `token`, and counts each command.
private final class FakeT3SSHHost: @unchecked Sendable {
    typealias TunnelFactory = @Sendable (
        _ remoteHost: T3CodeLoopbackHost,
        _ remotePort: Int,
        _ routeIdentity: String
    ) -> FakeSSHTunnel

    let hostKey: String
    let host: CommandHost
    let destinationKey: String
    let runtimeJSON: LockedBox<String>
    let token: LockedBox<String>
    let probeCount = LockedBox(0)
    let pairCount = LockedBox(0)
    let cookieStore: T3CodeSessionCookieStore
    private let cookieFile: URL
    let routeIdentity: LockedBox<String>

    init(hostname: String, token: String) {
        let info = SSHHostInfo(user: nil, hostname: hostname, port: nil)
        hostKey = "ssh:\(hostname)"
        host = .ssh(info)
        destinationKey = T3CodeSSHTunnel.destinationKey(for: info)
        routeIdentity = LockedBox("route-\(hostname)")
        runtimeJSON = LockedBox(
            #"{"version":1,"pid":303,"host":"127.0.0.1","port":3773,"origin":"http://127.0.0.1:3773"}"#
        )
        self.token = LockedBox(token)
        cookieFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("t3-fake-host-\(UUID().uuidString).json")
        cookieStore = T3CodeSessionCookieStore(fileURL: cookieFile)
    }

    func cleanUp() {
        try? FileManager.default.removeItem(at: cookieFile)
    }

    func makeEndpoint(_ makeTunnel: @escaping TunnelFactory) -> T3CodeHostEndpoint {
        let routeBox = routeIdentity
        let lease = KwtSSHCommandLease { _ in
            KwtSSHConnection(
                arguments: ["-S", "/tmp/fake-t3-host.sock"],
                routeIdentity: routeBox.get(),
                generation: 1
            )
        }
        let runner = AccountCommandRunner { [
            runtimeJSON,
            token,
            probeCount,
            pairCount
        ] _, arguments, _, _ in
            let command = arguments.last ?? ""
            if command.contains("server-runtime.json") {
                probeCount.modify { $0 += 1 }
                return AccountCommandOutput(
                    status: 0,
                    stdout: """
                    \(T3CodeRuntimeProbe.beginMarker)
                    \(runtimeJSON.get())
                    \(T3CodeRuntimeProbe.endMarker)
                    """,
                    stderr: ""
                )
            }
            if command.contains("pair") {
                pairCount.modify { $0 += 1 }
                return AccountCommandOutput(
                    status: 0,
                    stdout: "Token: \(token.get())\n",
                    stderr: ""
                )
            }
            return AccountCommandOutput(status: 1, stdout: "", stderr: "unexpected")
        }
        return T3CodeHostEndpoint(
            hostKey: hostKey,
            commandRunner: runner,
            commandLease: lease,
            cookieStore: cookieStore,
            tunnelOpener: { _, remoteHost, remotePort, route, _ in
                makeTunnel(remoteHost, remotePort, route)
            },
            usesWebKitCookieStore: false
        )
    }
}

/// Minimal loopback HTTP server simulating a T3 Code backend for endpoint tests
/// (`/.well-known/t3/environment`, `/api/auth/session`, `/api/auth/browser-session`,
/// and `/api/orchestration/shell`).
private final class FakeT3BackendServer: @unchecked Sendable {
    let origin: URL
    private let listenFD: Int32
    private var environmentID: String
    private let threadID: String
    private let title: String
    private var expectedToken: String
    private var cookieValue: String
    private let omitSessionCookieName: Bool
    private let delayedEnvironmentFailMilliseconds: Int
    private let delayedSessionValidationMilliseconds: Int
    private let queue = DispatchQueue(label: "t3.backend.test.server")
    private let lock = NSLock()
    private var stopped = false
    private var pairingTokens: [String] = []
    private var cookies: [String] = []
    private var pollCookies: [String] = []
    private var requests = 0
    private var requestPaths: [String] = []
    private var sessionCheckFailureStatus: String?
    private var advertisedProtocolVersion: Int? = 2
    private var servesEmptyShell = false
    private var customShellPayload: String?
    private var shellDelayMilliseconds = 0
    private var searchRPCResponseProvider: (@Sendable (_ requestID: String, _ query: String)
        -> String)?
    private var commandRPCResponseProvider: (@Sendable (
        _ requestID: String,
        _ tag: String,
        _ payload: [String: Any],
        _ hasValidCookie: Bool
    ) -> String)?

    var receivedPairingTokens: [String] {
        lock.withLock { pairingTokens }
    }

    var receivedCookies: [String] {
        lock.withLock { cookies }
    }

    var receivedPollCookies: [String] {
        lock.withLock { pollCookies }
    }

    var totalRequests: Int {
        lock.withLock { requests }
    }

    func requestCount(forPath path: String) -> Int {
        lock.withLock { requestPaths.count(where: { $0 == path }) }
    }

    /// Makes `/api/auth/session` answer with `status` (for example
    /// `"500 Internal Server Error"`) instead of a session verdict.
    func setSessionCheckFailureStatus(_ status: String?) {
        lock.withLock { sessionCheckFailureStatus = status }
    }

    /// Sets the descriptor's `orchestrationProtocolVersion`; `nil` omits it.
    func setAdvertisedProtocolVersion(_ version: Int?) {
        lock.withLock { advertisedProtocolVersion = version }
    }

    func setServesEmptyShell(_ value: Bool) {
        lock.withLock { servesEmptyShell = value }
    }

    func setCustomShellPayload(_ value: String?) {
        lock.withLock { customShellPayload = value }
    }

    func setShellDelayMilliseconds(_ value: Int) {
        lock.withLock { shellDelayMilliseconds = value }
    }

    init(
        environmentID: String,
        threadID: String,
        title: String,
        expectedToken: String,
        cookieValue: String,
        omitSessionCookieName: Bool = false,
        delayedEnvironmentFailMilliseconds: Int = 0,
        delayedSessionValidationMilliseconds: Int = 0,
        bindPort: UInt16 = 0,
        addressFamily: T3CodeLoopbackAddressFamily = .ipv4
    ) throws {
        self.environmentID = environmentID
        self.threadID = threadID
        self.title = title
        self.expectedToken = expectedToken
        self.cookieValue = cookieValue
        self.omitSessionCookieName = omitSessionCookieName
        self.delayedEnvironmentFailMilliseconds = delayedEnvironmentFailMilliseconds
        self.delayedSessionValidationMilliseconds = delayedSessionValidationMilliseconds

        switch addressFamily {
        case .ipv4:
            let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
            guard fd >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
            var reuse: Int32 = 1
            _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_REUSEADDR,
                &reuse,
                socklen_t(MemoryLayout<Int32>.size)
            )

            var addr = sockaddr_in()
            addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
            addr.sin_family = sa_family_t(AF_INET)
            addr.sin_port = bindPort.bigEndian
            addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

            let bound = withUnsafePointer(to: &addr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
            guard bound == 0, Darwin.listen(fd, 16) == 0 else {
                let code = Int(errno)
                Darwin.close(fd)
                throw NSError(domain: NSPOSIXErrorDomain, code: code)
            }

            var actual = sockaddr_in()
            var len = socklen_t(MemoryLayout<sockaddr_in>.size)
            _ = withUnsafeMutablePointer(to: &actual) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.getsockname(fd, sockPtr, &len)
                }
            }
            let port = Int(UInt16(bigEndian: actual.sin_port))
            listenFD = fd
            origin = URL(string: "http://127.0.0.1:\(port)")!

        case .ipv6:
            let fd = Darwin.socket(AF_INET6, SOCK_STREAM, 0)
            guard fd >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
            var reuse: Int32 = 1
            _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_REUSEADDR,
                &reuse,
                socklen_t(MemoryLayout<Int32>.size)
            )
            var v6Only: Int32 = 1
            _ = setsockopt(
                fd,
                IPPROTO_IPV6,
                IPV6_V6ONLY,
                &v6Only,
                socklen_t(MemoryLayout<Int32>.size)
            )

            var addr = sockaddr_in6()
            addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
            addr.sin6_family = sa_family_t(AF_INET6)
            addr.sin6_port = bindPort.bigEndian
            addr.sin6_addr = in6addr_loopback

            let bound = withUnsafePointer(to: &addr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in6>.size))
                }
            }
            guard bound == 0, Darwin.listen(fd, 16) == 0 else {
                let code = Int(errno)
                Darwin.close(fd)
                throw NSError(domain: NSPOSIXErrorDomain, code: code)
            }

            var actual = sockaddr_in6()
            var len = socklen_t(MemoryLayout<sockaddr_in6>.size)
            _ = withUnsafeMutablePointer(to: &actual) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.getsockname(fd, sockPtr, &len)
                }
            }
            let port = Int(UInt16(bigEndian: actual.sin6_port))
            listenFD = fd
            origin = URL(string: "http://[::1]:\(port)")!
        }
        startAccepting()
    }

    func switchEnvironment(
        environmentID: String,
        expectedToken: String,
        cookieValue: String
    ) {
        lock.withLock {
            self.environmentID = environmentID
            self.expectedToken = expectedToken
            self.cookieValue = cookieValue
        }
    }

    func setSearchRPCResponseProvider(
        _ provider: (@Sendable (_ requestID: String, _ query: String) -> String)?
    ) {
        lock.withLock { searchRPCResponseProvider = provider }
    }

    func setCommandRPCResponseProvider(
        _ provider: (@Sendable (
            _ requestID: String,
            _ tag: String,
            _ payload: [String: Any],
            _ hasValidCookie: Bool
        ) -> String)?
    ) {
        lock.withLock { commandRPCResponseProvider = provider }
    }

    func stop() {
        lock.withLock { stopped = true }
        Darwin.shutdown(listenFD, SHUT_RDWR)
        Darwin.close(listenFD)
    }

    private func startAccepting() {
        queue.async { [weak self] in
            while let self {
                if lock.withLock({ self.stopped }) {
                    break
                }
                let clientFD = Darwin.accept(listenFD, nil, nil)
                if clientFD < 0 {
                    break
                }
                DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                    self?.handleClient(clientFD)
                }
            }
        }
    }

    private func handleClient(_ clientFD: Int32) {
        defer { Darwin.close(clientFD) }
        lock.withLock { requests += 1 }
        var noSigPipe: Int32 = 1
        _ = setsockopt(
            clientFD,
            SOL_SOCKET,
            SO_NOSIGPIPE,
            &noSigPipe,
            socklen_t(MemoryLayout<Int32>.size)
        )
        var timeout = timeval(tv_sec: 1, tv_usec: 0)
        _ = setsockopt(
            clientFD,
            SOL_SOCKET,
            SO_RCVTIMEO,
            &timeout,
            socklen_t(MemoryLayout<timeval>.size)
        )
        var requestData = Data()
        var buffer = [UInt8](repeating: 0, count: 8192)
        while true {
            let bytesRead = Darwin.read(clientFD, &buffer, buffer.count)
            if bytesRead <= 0 {
                break
            }
            requestData.append(buffer, count: bytesRead)
            if let text = String(data: requestData, encoding: .utf8),
               let headerEnd = text.range(of: "\r\n\r\n") {
                let headerBlock = text[..<headerEnd.lowerBound]
                let bodyCount = text[headerEnd.upperBound...].utf8.count
                let expectedLength = headerBlock
                    .split(separator: "\r\n")
                    .compactMap { line -> Int? in
                        let lower = line.lowercased()
                        guard lower.hasPrefix("content-length:") else { return nil }
                        return Int(
                            line.dropFirst("content-length:".count)
                                .trimmingCharacters(in: .whitespaces)
                        )
                    }
                    .first ?? 0
                if bodyCount >= expectedLength {
                    break
                }
            }
        }
        guard !requestData.isEmpty else { return }
        let requestText = String(data: requestData, encoding: .utf8) ?? ""
        let headerLines = requestText.components(separatedBy: "\r\n\r\n").first?
            .components(separatedBy: "\r\n") ?? []
        var requestCookieValues: [String] = []
        for line in headerLines where line.lowercased().hasPrefix("cookie:") {
            let value = line.dropFirst("cookie:".count).trimmingCharacters(in: .whitespaces)
            requestCookieValues.append(value)
            lock.withLock { cookies.append(value) }
        }
        let firstLine = requestText.split(separator: "\r\n", maxSplits: 1).first ?? ""
        let parts = firstLine.split(separator: " ")
        let path = parts.count >= 2 ? String(parts[1]) : "/"
        let (currentEnvironmentID, currentExpectedToken, currentCookieValue) = lock.withLock {
            requestPaths.append(path)
            return (self.environmentID, self.expectedToken, self.cookieValue)
        }
        let (sessionFailureStatus, protocolVersion, emptyShell, customShell, shellDelay) = lock
            .withLock {
                (
                    sessionCheckFailureStatus,
                    advertisedProtocolVersion,
                    servesEmptyShell,
                    customShellPayload,
                    shellDelayMilliseconds
                )
            }
        let hasValidCookie = requestText.contains("t3_session=\(currentCookieValue)")

        if path.hasPrefix("/ws") {
            if let searchProvider = lock.withLock({ searchRPCResponseProvider }) {
                handleWebSocketSearch(
                    clientFD: clientFD,
                    headerLines: headerLines,
                    provider: searchProvider
                )
                return
            }
            if let commandProvider = lock.withLock({ commandRPCResponseProvider }) {
                handleWebSocketCommand(
                    clientFD: clientFD,
                    headerLines: headerLines,
                    hasValidCookie: hasValidCookie,
                    provider: commandProvider
                )
                return
            }
        }

        let response: String
        if path == "/.well-known/t3/environment" {
            if delayedEnvironmentFailMilliseconds > 0 {
                Thread.sleep(
                    forTimeInterval: Double(delayedEnvironmentFailMilliseconds) / 1000.0
                )
                response = Self.httpResponse(
                    status: "503 Service Unavailable",
                    body: #"{"error":"stale tunnel"}"#
                )
            } else {
                let versionField = protocolVersion
                    .map { #","orchestrationProtocolVersion":\#($0)"# } ?? ""
                let body = #"{"environmentId":"\#(currentEnvironmentID)"\#(versionField)}"#
                response = Self.httpResponse(status: "200 OK", body: body)
            }
        } else if path == "/poll" {
            lock.withLock { pollCookies.append(contentsOf: requestCookieValues) }
            response = Self.httpResponse(status: "200 OK", body: #"{"ok":true}"#)
        } else if path == "/\(currentEnvironmentID)/\(threadID)" {
            let html = """
            <!doctype html><html><body><main>\(title)</main><script>
            const ping = () => fetch("/poll", { credentials: "include" }).catch(() => {});
            ping();
            setInterval(ping, 25);
            </script></body></html>
            """
            response = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: \(html.utf8.count)\r\nConnection: close\r\n\r\n\(html)"
        } else if path == "/api/auth/session" {
            if delayedSessionValidationMilliseconds > 0 {
                Thread.sleep(
                    forTimeInterval: Double(delayedSessionValidationMilliseconds) / 1000.0
                )
            }
            if let sessionFailureStatus {
                response = Self.httpResponse(
                    status: sessionFailureStatus,
                    body: #"{"error":"unavailable"}"#
                )
            } else {
                let authField = omitSessionCookieName
                    ? "{}"
                    : #"{"sessionCookieName":"t3_session"}"#
                let body = #"{"authenticated":\#(hasValidCookie ? "true" : "false"),"auth":\#(authField)}"#
                response = Self.httpResponse(status: "200 OK", body: body)
            }
        } else if path == "/api/auth/browser-session" {
            let bodyPart = requestText.components(separatedBy: "\r\n\r\n").last ?? ""
            if let data = bodyPart.data(using: .utf8),
               let parsed = try? JSONSerialization
               .jsonObject(with: data) as? [String: String],
               let credential = parsed["credential"] {
                lock.withLock { pairingTokens.append(credential) }
                if credential == currentExpectedToken {
                    response = Self.httpResponse(
                        status: "200 OK",
                        headers: [
                            "Set-Cookie: t3_session=\(currentCookieValue); Path=/; HttpOnly",
                        ],
                        body: #"{"ok":true}"#
                    )
                } else {
                    response = Self.httpResponse(
                        status: "401 Unauthorized",
                        body: #"{"error":"bad token"}"#
                    )
                }
            } else {
                response = Self.httpResponse(
                    status: "400 Bad Request",
                    body: #"{"error":"missing body"}"#
                )
            }
        } else if path == "/api/orchestration/shell" {
            if shellDelay > 0 {
                Thread.sleep(forTimeInterval: Double(shellDelay) / 1000.0)
            }
            if hasValidCookie {
                let body: String = if let customShell {
                    customShell
                } else if emptyShell {
                    #"{"projects":[],"threads":[]}"#
                } else {
                    """
                    {"projects":[],"threads":[{"id":"\(threadID)","title":"\(title)","updatedAt":"2026-12-02T12:00:00Z"}]}
                    """
                }
                response = Self.httpResponse(status: "200 OK", body: body)
            } else {
                response = Self.httpResponse(
                    status: "401 Unauthorized",
                    body: #"{"error":"unauthorized"}"#
                )
            }
        } else {
            response = Self.httpResponse(status: "404 Not Found", body: "{}")
        }
        _ = response.withCString { ptr in
            Darwin.write(clientFD, ptr, strlen(ptr))
        }
    }

    private func handleWebSocketSearch(
        clientFD: Int32,
        headerLines: [String],
        provider: @Sendable (_ requestID: String, _ query: String) -> String
    ) {
        guard let wsKeyLine = headerLines.first(where: {
            $0.lowercased().hasPrefix("sec-websocket-key:")
        }) else {
            let bad = Self.httpResponse(status: "400 Bad Request", body: "{}")
            _ = bad.withCString { Darwin.write(clientFD, $0, strlen($0)) }
            return
        }
        let key = wsKeyLine.dropFirst("sec-websocket-key:".count)
            .trimmingCharacters(in: .whitespaces)
        let acceptDigest = Insecure.SHA1.hash(
            data: Data((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").utf8)
        )
        let accept = Data(acceptDigest).base64EncodedString()
        let handshake = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \(accept)\r\n\r\n"
        _ = handshake.withCString { Darwin.write(clientFD, $0, strlen($0)) }

        var frameBytes = [UInt8](repeating: 0, count: 4096)
        let readCount = Darwin.read(clientFD, &frameBytes, frameBytes.count)
        guard readCount >= 6 else { return }
        let isMasked = (frameBytes[1] & 0x80) != 0
        var payloadLength = Int(frameBytes[1] & 0x7F)
        var offset = 2
        if payloadLength == 126, readCount >= 4 {
            payloadLength = (Int(frameBytes[2]) << 8) | Int(frameBytes[3])
            offset = 4
        }
        guard isMasked, readCount >= offset + 4 + payloadLength else { return }
        let mask = Array(frameBytes[offset ..< offset + 4])
        offset += 4
        var unmasked = [UInt8](repeating: 0, count: payloadLength)
        for index in 0 ..< payloadLength {
            unmasked[index] = frameBytes[offset + index] ^ mask[index % 4]
        }
        guard let json = try? JSONSerialization.jsonObject(with: Data(unmasked)) as? [String: Any],
              let requestID = json["id"] as? String
        else {
            return
        }
        let query = (json["payload"] as? [String: Any])?["query"] as? String ?? ""
        let responseBytes = Array(provider(requestID, query).utf8)
        var out: [UInt8] = [0x81]
        if responseBytes.count < 126 {
            out.append(UInt8(responseBytes.count))
        } else {
            out.append(126)
            out.append(UInt8((responseBytes.count >> 8) & 0xFF))
            out.append(UInt8(responseBytes.count & 0xFF))
        }
        out.append(contentsOf: responseBytes)
        _ = out.withUnsafeBytes { raw in
            Darwin.write(clientFD, raw.baseAddress!, raw.count)
        }
        Thread.sleep(forTimeInterval: 0.05)
    }

    private func handleWebSocketCommand(
        clientFD: Int32,
        headerLines: [String],
        hasValidCookie: Bool,
        provider: @Sendable (
            _ requestID: String,
            _ tag: String,
            _ payload: [String: Any],
            _ hasValidCookie: Bool
        ) -> String
    ) {
        guard let wsKeyLine = headerLines.first(where: {
            $0.lowercased().hasPrefix("sec-websocket-key:")
        }) else {
            let bad = Self.httpResponse(status: "400 Bad Request", body: "{}")
            _ = bad.withCString { Darwin.write(clientFD, $0, strlen($0)) }
            return
        }
        let key = wsKeyLine.dropFirst("sec-websocket-key:".count)
            .trimmingCharacters(in: .whitespaces)
        let acceptDigest = Insecure.SHA1.hash(
            data: Data((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").utf8)
        )
        let accept = Data(acceptDigest).base64EncodedString()
        let handshake = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \(accept)\r\n\r\n"
        _ = handshake.withCString { Darwin.write(clientFD, $0, strlen($0)) }

        var frameBytes = [UInt8](repeating: 0, count: 4096)
        let readCount = Darwin.read(clientFD, &frameBytes, frameBytes.count)
        guard readCount >= 6 else { return }
        let isMasked = (frameBytes[1] & 0x80) != 0
        var payloadLength = Int(frameBytes[1] & 0x7F)
        var offset = 2
        if payloadLength == 126, readCount >= 4 {
            payloadLength = (Int(frameBytes[2]) << 8) | Int(frameBytes[3])
            offset = 4
        }
        guard isMasked, readCount >= offset + 4 + payloadLength else { return }
        let mask = Array(frameBytes[offset ..< offset + 4])
        offset += 4
        var unmasked = [UInt8](repeating: 0, count: payloadLength)
        for index in 0 ..< payloadLength {
            unmasked[index] = frameBytes[offset + index] ^ mask[index % 4]
        }
        guard let json = try? JSONSerialization.jsonObject(with: Data(unmasked)) as? [String: Any],
              let requestID = json["id"] as? String
        else {
            return
        }
        let tag = json["tag"] as? String ?? ""
        let payload = json["payload"] as? [String: Any] ?? [:]
        let responseBytes = Array(provider(requestID, tag, payload, hasValidCookie).utf8)
        var out: [UInt8] = [0x81]
        if responseBytes.count < 126 {
            out.append(UInt8(responseBytes.count))
        } else {
            out.append(126)
            out.append(UInt8((responseBytes.count >> 8) & 0xFF))
            out.append(UInt8(responseBytes.count & 0xFF))
        }
        out.append(contentsOf: responseBytes)
        _ = out.withUnsafeBytes { raw in
            Darwin.write(clientFD, raw.baseAddress!, raw.count)
        }
        Thread.sleep(forTimeInterval: 0.05)
    }

    private static func httpResponse(
        status: String,
        headers: [String] = [],
        body: String
    ) -> String {
        let extra = headers.isEmpty ? "" : headers.joined(separator: "\r\n") + "\r\n"
        return "HTTP/1.1 \(status)\r\nContent-Type: application/json\r\n\(extra)Content-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n\(body)"
    }
}
