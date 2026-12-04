import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTestSupport
import GhosthubTmux
import GhosthubTransport
import Testing
@testable import GhosthubApp

/// Runs the fetch script with this Mac's `/bin/sh`, the way a remote login
/// shell would, against files in a private fixture folder.
private final class FetchFixture {
    let root: URL
    let home: URL
    let output: URL

    init() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-fetch-\(UUID().uuidString)")
        home = root.appendingPathComponent("home")
        output = root.appendingPathComponent("out.bin")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    }

    deinit {
        _ = try? FileManager.default.setAttributes(
            [.posixPermissions: 0o700],
            ofItemAtPath: root.appendingPathComponent("locked.txt").path
        )
        try? FileManager.default.removeItem(at: root)
    }

    @discardableResult
    func write(_ relativePath: String, _ data: Data) throws -> URL {
        let url = root.appendingPathComponent(relativePath)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try data.write(to: url)
        return url
    }

    func fetcher(
        banner: String = "",
        limit: Int = 1_024
    ) -> TerminalFilePreviewFetcher {
        let home = home.path
        return TerminalFilePreviewFetcher(
            runner: { _, _, command, timeout, sink in
                AccountCommandRunner.runProcess(
                    executable: "/bin/sh",
                    arguments: ["-c", banner + command],
                    timeout: timeout,
                    environmentOverrides: ["HOME": home],
                    standardOutputSink: sink
                )
            },
            maximumFileBytes: limit,
            markerProvider: { "TESTMARKER" }
        )
    }

    func fetch(
        _ target: TerminalFileTarget,
        workingDirectory: TerminalPreviewWorkingDirectory = .unavailable,
        host: CommandHost = .local,
        clickedCell: TerminalGridPoint? = nil,
        fetcher: TerminalFilePreviewFetcher? = nil
    ) async throws
        -> (Result<TerminalFilePreviewFetcher.Fetched, TerminalFilePreviewFailure>, Data) {
        FileManager.default.createFile(atPath: output.path, contents: nil)
        let handle = try FileHandle(forWritingTo: output)
        var source = TerminalPreviewSource(
            host: host,
            hostName: "host-a",
            connectionArguments: [],
            workingDirectory: workingDirectory
        )
        source.clickedCell = clickedCell
        let result = await (fetcher ?? self.fetcher()).fetch(
            target,
            from: source,
            into: handle
        )
        try handle.close()
        return (result, try Data(contentsOf: output))
    }

    func fetchResult(
        _ target: TerminalFileTarget,
        source: TerminalPreviewSource,
        fetcher: TerminalFilePreviewFetcher
    ) async -> Result<TerminalFilePreviewFetcher.Fetched, TerminalFilePreviewFailure> {
        FileManager.default.createFile(atPath: output.path, contents: nil)
        guard let handle = try? FileHandle(forWritingTo: output) else {
            return .failure(.init(reason: .incomplete, path: "", hostName: ""))
        }
        defer { try? handle.close() }
        return await fetcher.fetch(target, from: source, into: handle)
    }

    /// A tmux stand-in that reports one client. With `socketDirectory`, it
    /// finds no server unless TMUX_TMPDIR names that folder, as real tmux does.
    func fakeTmux(
        session: String,
        panes: Int,
        path: String,
        socketDirectory: String? = nil
    ) throws -> String {
        let guardLine = socketDirectory.map {
            "[ \"$TMUX_TMPDIR\" = '\($0)' ] || { echo 'no server running' >&2; exit 1; }\n"
        } ?? ""
        let script = try write(
            "bin/tmux",
            Data(("#!/bin/sh\n" + guardLine
                    + "printf '/dev/ttys009\\t4242\\t%s\\t@1\\t%s\\t0\\t80\\t24\\t80\\t23\\ton\\tbottom\\t%s\\n' "
                    + "'\(session)' '\(panes)' '\(path)'\n")
                .utf8)
        )
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o755],
            ofItemAtPath: script.path
        )
        return script.path
    }
}

/// A real tmux window split top and bottom, each pane in its own folder
/// holding a `plot.txt` that names the pane, with one attached client.
private final class TmuxSplitFixture {
    let fixture: FetchFixture
    let client: TmuxPreviewClient
    /// Each pane's first row in window coordinates, top pane first.
    let paneTops: [Int]
    private let tmuxPath: String
    private let server: TestTmuxServer
    private let attached: TestTmuxClient
    private let columns: Int
    private let rows: Int
    private let statusAtTop: Bool

    init?(statusPosition: String) async throws {
        guard case let .success(tmuxPath) = TmuxBinaryResolver().resolveTmuxPath() else {
            return nil
        }
        let fixture = try FetchFixture()
        let folders = try (0 ..< 2).map { index in
            try fixture.write("pane\(index)/plot.txt", Data("pane \(index)".utf8))
                .deletingLastPathComponent().path
        }
        let server = try TestTmuxServer(tmuxPath: tmuxPath, socket: .runOwned(purpose: "split"))
        try server.createSession(
            "work",
            command: "cd \(shellQuotedCommandArgument(folders[0])) && exec sleep 600"
        )
        let socket = server.socketName
        func run(_ arguments: [String]) -> AccountCommandOutput {
            AccountCommandRunner.runProcess(
                executable: tmuxPath,
                arguments: ["-L", socket] + arguments,
                timeout: 5
            )
        }
        #expect(run(["split-window", "-v", "-t", "=work:", "-c", folders[1], "exec sleep 600"])
            .status == 0)
        #expect(run(["set-option", "-t", "=work:", "status-position", statusPosition]).status == 0)
        let attached = try TestTmuxClient(
            tmuxPath: tmuxPath,
            socketName: socket,
            sessionName: "work",
            clientToken: UUID().uuidString.lowercased()
        )
        let tty = try await attached.publishedTTY()
        // The TTY is published before the client attaches and resizes the window.
        var fields: [Substring] = []
        for _ in 0 ..< 200 where fields.isEmpty {
            fields = run([
                "list-clients", "-F",
                "#{client_tty}\t#{client_width}\t#{client_height}\t#{pid}\t#{session_id}",
            ]).stdout.split(whereSeparator: \.isNewline)
                .map { $0.split(separator: "\t") }
                .first { $0.first.map(String.init) == tty } ?? []
            if fields.isEmpty {
                try await Task.sleep(for: .milliseconds(20))
            }
        }
        let attachedFields = try #require(fields.count == 5 ? fields : nil)
        let columns = try #require(Int(attachedFields[1]))
        let rows = try #require(Int(attachedFields[2]))
        let client = TmuxPreviewClient(
            tmuxPath: tmuxPath,
            socketName: socket,
            clientTTY: tty,
            serverPID: String(attachedFields[3]),
            sessionID: String(attachedFields[4])
        )
        let paneTops = run(["list-panes", "-t", "=work:", "-F", "#{pane_top}"]).stdout
            .split(whereSeparator: \.isNewline).compactMap { Int($0) }.sorted()
        #expect(paneTops.count == 2)
        self.fixture = fixture
        self.client = client
        self.paneTops = paneTops
        self.tmuxPath = tmuxPath
        self.server = server
        self.attached = attached
        self.columns = columns
        self.rows = rows
        statusAtTop = statusPosition == "top"
    }

    /// The screen cell showing a window cell, as the terminal showing this
    /// client would report it.
    func cell(column: Int, windowRow: Int) -> TerminalGridPoint {
        TerminalGridPoint(
            column: column,
            row: windowRow + (statusAtTop ? 1 : 0),
            columns: columns,
            rows: rows
        )
    }

    func tmux(_ arguments: [String]) -> AccountCommandOutput {
        AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: ["-L", server.socketName] + arguments,
            timeout: 5
        )
    }

    func stop() {
        attached.stop()
        server.stop()
    }
}

private let remoteHost = CommandHost.ssh(SSHHostInfo(
    user: "user-a",
    hostname: "host-a.example",
    port: nil
))

private func target(
    _ base: TerminalFileTarget.Base,
    _ candidates: [String],
    authority: String? = nil
) -> TerminalFileTarget {
    TerminalFileTarget(base: base, candidates: candidates, authority: authority)
}

@Suite("Terminal file preview fetcher")
struct TerminalFilePreviewFetcherTests {
    @Test("copies exact binary bytes after login-shell noise")
    func copiesBinaryAfterNoise() async throws {
        let fixture = try FetchFixture()
        // Contents that look like a header must not confuse the reader.
        let payload = Data([0, 1, 2, 0x0A]) + Data("\nTESTMARKER\t9\t0\n".utf8) + Data([0xFF])
        let file = try fixture.write("data/plot.png", payload)

        let (result, data) = try await fixture.fetch(
            target(.root, [file.path]),
            fetcher: fixture.fetcher(banner: "printf 'Welcome\\n\\n'; ")
        )

        #expect(try result.get() == .init(candidate: file.path, byteCount: payload.count))
        #expect(data == payload)
    }

    @Test("reads paths under the session account's home folder")
    func readsHomePaths() async throws {
        let fixture = try FetchFixture()
        try fixture.write("home/notes/a b.txt", Data("hi".utf8))

        let (result, data) = try await fixture.fetch(target(.home, ["notes/a b.txt"]))

        #expect(try result.get().candidate == "notes/a b.txt")
        #expect(data == Data("hi".utf8))
    }

    @Test("falls back to the path without a line number")
    func stripsLocationSuffix() async throws {
        let fixture = try FetchFixture()
        let file = try fixture.write("src/main.swift", Data("code".utf8))

        let (result, _) = try await fixture.fetch(
            target(.root, [file.path + ":12:3", file.path + ":12", file.path])
        )

        #expect(try result.get().candidate == file.path)
    }

    @Test("resolves relative paths against a known folder")
    func relativeToKnownFolder() async throws {
        let fixture = try FetchFixture()
        try fixture.write("work/out/report.pdf", Data("%PDF".utf8))

        let (result, data) = try await fixture.fetch(
            target(.workingDirectory, ["out/report.pdf"]),
            workingDirectory: .path(fixture.root.appendingPathComponent("work").path)
        )

        #expect(try result.get().candidate == "out/report.pdf")
        #expect(data == Data("%PDF".utf8))
    }

    @Test("asks for a full path when the folder is unknown")
    func relativeWithoutFolder() async throws {
        let fixture = try FetchFixture()
        let (result, _) = try await fixture.fetch(target(.workingDirectory, ["a.png"]))
        #expect(result.failureReason == .needsAbsolutePath)
    }

    @Test("reports missing files, folders, and unreadable files")
    func reportsFileProblems() async throws {
        let fixture = try FetchFixture()
        let locked = try fixture.write("locked.txt", Data("x".utf8))
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o000],
            ofItemAtPath: locked.path
        )

        let missing = try await fixture.fetch(target(.root, [fixture.root.path + "/nope"]))
        let folder = try await fixture.fetch(target(.root, [fixture.home.path]))
        let unreadable = try await fixture.fetch(target(.root, [locked.path]))

        #expect(missing.0.failureReason == .notFound)
        #expect(folder.0.failureReason == .directory)
        #expect(unreadable.0.failureReason == .unreadable)
    }

    @Test("refuses files over the limit without sending them")
    func refusesLargeFiles() async throws {
        let fixture = try FetchFixture()
        let file = try fixture.write("big.bin", Data(count: 2_000))

        let (result, data) = try await fixture.fetch(target(.root, [file.path]))

        #expect(result.failureReason == .tooLarge(byteCount: 2_000, limit: 1_024))
        #expect(data.isEmpty)
    }

    @Test("checks a file link's computer name on the target")
    func checksAuthority() async throws {
        let fixture = try FetchFixture()
        let file = try fixture.write("a.txt", Data("a".utf8))
        // `ls --hyperlink` writes the name `hostname` prints.
        let localName = AccountCommandRunner.runProcess(
            executable: "/bin/hostname",
            arguments: [],
            timeout: 5
        ).stdout.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()

        let other = try await fixture.fetch(
            target(.root, [file.path], authority: "other-host.invalid")
        )
        let same = try await fixture.fetch(
            target(.root, [file.path], authority: localName)
        )

        #expect(other.0.failureReason == .authorityMismatch)
        #expect(other.1.isEmpty)
        #expect(try same.0.get().byteCount == 1)
    }

    @Test("reads relative paths from a single-pane tmux window")
    func tmuxSinglePane() async throws {
        let fixture = try FetchFixture()
        try fixture.write("proj/out.txt", Data("ok".utf8))
        let tmux = try fixture.fakeTmux(
            session: "$7",
            panes: 1,
            path: fixture.root.appendingPathComponent("proj").path
        )

        let (result, data) = try await fixture.fetch(
            target(.workingDirectory, ["out.txt"]),
            workingDirectory: .tmuxClient(client(tmux, session: "$7"))
        )

        #expect(try result.get().candidate == "out.txt")
        #expect(data == Data("ok".utf8))
    }

    @Test("refuses relative paths when the tmux window has several panes")
    func tmuxSeveralPanes() async throws {
        let fixture = try FetchFixture()
        let tmux = try fixture.fakeTmux(session: "$7", panes: 2, path: fixture.root.path)

        let (result, _) = try await fixture.fetch(
            target(.workingDirectory, ["out.txt"]),
            workingDirectory: .tmuxClient(client(tmux, session: "$7"))
        )

        #expect(result.failureReason == .severalPanes)
    }

    @Test("refuses relative paths after the tmux client changed sessions")
    func tmuxSessionChanged() async throws {
        let fixture = try FetchFixture()
        let tmux = try fixture.fakeTmux(session: "$8", panes: 1, path: fixture.root.path)

        let (result, _) = try await fixture.fetch(
            target(.workingDirectory, ["out.txt"]),
            workingDirectory: .tmuxClient(client(tmux, session: "$7"))
        )

        #expect(result.failureReason == .sessionChanged)
    }

    @Test(
        "reads the folder of the clicked pane in a split tmux window",
        arguments: ["bottom", "top"]
    )
    func tmuxSplitPanes(statusPosition: String) async throws {
        guard let split = try await TmuxSplitFixture(statusPosition: statusPosition) else { return }
        defer { split.stop() }

        // The top pane's last row sits just above the border, so a status
        // line the mapping missed would land on the border instead.
        let windowRows = [split.paneTops[1] - 2, split.paneTops[1]]
        for (index, windowRow) in windowRows.enumerated() {
            let cell = split.cell(column: 3, windowRow: windowRow)
            let (result, data) = try await split.fixture.fetch(
                target(.workingDirectory, ["plot.txt"]),
                workingDirectory: .tmuxClient(split.client),
                clickedCell: cell
            )
            #expect(throws: Never.self) { try result.get() }
            #expect(data == Data("pane \(index)".utf8))
        }
    }

    @Test("a zoomed tmux window reads its visible pane")
    func tmuxZoomedPane() async throws {
        guard let split = try await TmuxSplitFixture(statusPosition: "bottom") else { return }
        defer { split.stop() }
        #expect(split.tmux(["resize-pane", "-Z", "-t", "=work:.0"]).status == 0)

        let (result, data) = try await split.fixture.fetch(
            target(.workingDirectory, ["plot.txt"]),
            workingDirectory: .tmuxClient(split.client)
        )

        #expect(throws: Never.self) { try result.get() }
        #expect(data == Data("pane 0".utf8))
    }

    @Test("refuses a split pane when the click came from a different screen size")
    func tmuxSplitSizeMismatch() async throws {
        guard let split = try await TmuxSplitFixture(statusPosition: "bottom") else { return }
        defer { split.stop() }
        var cell = split.cell(column: 3, windowRow: split.paneTops[1])
        cell.columns += 1

        let (result, _) = try await split.fixture.fetch(
            target(.workingDirectory, ["plot.txt"]),
            workingDirectory: .tmuxClient(split.client),
            clickedCell: cell
        )

        #expect(result.failureReason == .severalPanes)
    }

    @Test("reads the clicked client's folder after another session was used")
    func tmuxClientAmongSeveral() async throws {
        guard case let .success(tmuxPath) = TmuxBinaryResolver().resolveTmuxPath() else {
            return
        }
        let fixture = try FetchFixture()
        let first = fixture.root.appendingPathComponent("first")
        let second = fixture.root.appendingPathComponent("second")
        try fixture.write("first/plot.txt", Data("first".utf8))
        try fixture.write("second/plot.txt", Data("second".utf8))
        let server = try TestTmuxServer(tmuxPath: tmuxPath, socket: .runOwned(purpose: "preview"))
        defer { server.stop() }
        for (name, folder) in [("first", first), ("second", second)] {
            try server.createSession(
                name,
                command: "cd \(shellQuotedCommandArgument(folder.path)) && exec sleep 600"
            )
        }
        // Attaching the second client last makes it tmux's most recent one.
        var clients: [TestTmuxClient] = []
        defer { clients.forEach { $0.stop() } }
        var ttys: [String] = []
        for name in ["first", "second"] {
            let client = try TestTmuxClient(
                tmuxPath: tmuxPath,
                socketName: server.socketName,
                sessionName: name,
                clientToken: UUID().uuidString.lowercased()
            )
            clients.append(client)
            await ttys.append(try client.publishedTTY())
        }
        let identity = AccountCommandRunner.runProcess(
            executable: tmuxPath,
            arguments: [
                "-L", server.socketName, "display-message", "-p", "-t", "=first:",
                "#{pid}\t#{session_id}",
            ],
            timeout: 5
        ).stdout.trimmingCharacters(in: .whitespacesAndNewlines).split(separator: "\t")
        let previewClient = try TmuxPreviewClient(
            tmuxPath: tmuxPath,
            socketName: server.socketName,
            clientTTY: ttys[0],
            serverPID: String(#require(identity.first)),
            sessionID: String(#require(identity.last))
        )

        let (result, data) = try await fixture.fetch(
            target(.workingDirectory, ["plot.txt"]),
            workingDirectory: .tmuxClient(previewClient)
        )

        #expect(throws: Never.self) { try result.get() }
        #expect(data == Data("first".utf8))
    }

    @Test("local reads see tmux settings from login startup")
    func localLoginShell() async throws {
        let fixture = try FetchFixture()
        let payload = Data([0, 0xFF, 0x0A]) + Data("\tpart two".utf8)
        try fixture.write("shell/data.bin", payload)
        let sockets = fixture.root.appendingPathComponent("sockets").path
        let startup = try fixture.write(
            "zdot/.zprofile",
            Data("export TMUX_TMPDIR='\(sockets)'\n".utf8)
        ).deletingLastPathComponent().path
        let tmux = try fixture.fakeTmux(
            session: "$7",
            panes: 1,
            path: fixture.root.appendingPathComponent("shell").path,
            socketDirectory: sockets
        )
        let fetcher = TerminalFilePreviewFetcher(runner: { _, _, command, timeout, sink in
            TerminalFilePreviewFetcher.runLocal(
                command: command,
                timeout: timeout,
                sink: sink,
                shell: "/bin/zsh",
                environmentOverrides: ["ZDOTDIR": startup]
            )
        })

        let (result, data) = try await fixture.fetch(
            target(.workingDirectory, ["data.bin"]),
            workingDirectory: .tmuxClient(client(tmux, session: "$7")),
            fetcher: fetcher
        )

        #expect(try result.get().byteCount == payload.count)
        #expect(data == payload)
    }

    @Test("each download holds its own lease and releases it afterward")
    func downloadOwnsLease() async throws {
        let fixture = try FetchFixture()
        let file = try fixture.write("lease/a.txt", Data("abc".utf8))
        let events = LockedValue<[String]>([])
        let fetcher = TerminalFilePreviewFetcher(runner: { _, arguments, command, timeout, sink in
            events.withLock { $0.append("run \(arguments.joined(separator: " "))") }
            return AccountCommandRunner.runProcess(
                executable: "/bin/sh",
                arguments: ["-c", command],
                timeout: timeout,
                standardOutputSink: sink
            )
        })
        var source = TerminalPreviewSource(
            host: remoteHost,
            connectionArguments: ["-F", "attachment-config"],
            workingDirectory: .unavailable,
            connect: {
                events.withLock { $0.append("acquire") }
                return testKwtSSHAttachment(
                    arguments: ["-F", "lease-config"],
                    release: { events.withLock { $0.append("release") } }
                )
            }
        )

        let found = await fixture.fetchResult(
            target(.root, [file.path]),
            source: source,
            fetcher: fetcher
        )
        source.connect = nil
        let missing = await fixture.fetchResult(
            target(.root, [fixture.root.path + "/nope"]),
            source: TerminalPreviewSource(
                host: remoteHost,
                connectionArguments: [],
                workingDirectory: .unavailable,
                connect: {
                    testKwtSSHAttachment(release: {
                        events.withLock { $0.append("release missing") }
                    })
                }
            ),
            fetcher: fetcher
        )

        #expect(try found.get().byteCount == 3)
        #expect(missing.failureReason == .notFound)
        #expect(events.load() == [
            "acquire", "run -F lease-config", "release", "run ", "release missing",
        ])
    }

    @Test("a download that cannot get a lease never runs")
    func leaseFailure() async throws {
        let fixture = try FetchFixture()
        let ran = RanFlag()
        let fetcher = TerminalFilePreviewFetcher(runner: { _, _, _, _, _ in
            ran.set()
            return AccountCommandOutput(status: 0, stdout: "", stderr: "")
        })

        let result = await fixture.fetchResult(
            target(.root, ["/srv/a.png"]),
            source: TerminalPreviewSource(
                host: remoteHost,
                connectionArguments: [],
                workingDirectory: .unavailable,
                connect: { throw KwtSSHLeaseError.routeChanged }
            ),
            fetcher: fetcher
        )

        guard case .connection = result.failureReason else {
            Issue
                .record(
                    "Expected a connection failure, got \(String(describing: result.failureReason))"
                )
            return
        }
        #expect(!ran.value)
    }

    @Test("a lease on a different route is released and refused")
    func leaseRouteMismatch() async throws {
        let released = LockedValue(false)
        let remoteLease = TerminalPreviewSource.lease(
            hostID: UUID(),
            host: remoteHost,
            routeIdentity: "sha256:attached-route",
            provider: { _, _ in
                testKwtSSHAttachment(
                    routeIdentity: "sha256:other-route",
                    release: { released.withLock { $0 = true } }
                )
            }
        )
        let localLease = TerminalPreviewSource.lease(
            hostID: UUID(),
            host: .local,
            routeIdentity: nil,
            provider: { _, _ in testKwtSSHAttachment() }
        )
        let connect = try #require(remoteLease)
        var refused = false
        do {
            _ = try await connect()
        } catch {
            refused = true
        }

        #expect(refused)
        #expect(released.load())
        #expect(localLease == nil)
        // Without a preview provider, a download uses the session's connection.
        let unwired = TerminalPreviewSource.lease(
            hostID: UUID(),
            host: remoteHost,
            routeIdentity: nil,
            provider: nil
        )
        #expect(unwired == nil)
    }

    @Test("does not run on Windows hosts")
    func refusesWindowsHosts() async throws {
        let fixture = try FetchFixture()
        let ran = RanFlag()
        let fetcher = TerminalFilePreviewFetcher(runner: { _, _, _, _, _ in
            ran.set()
            return AccountCommandOutput(status: 0, stdout: "", stderr: "")
        })
        let windows = CommandHost.ssh(SSHHostInfo(
            user: nil,
            hostname: "host-a.example",
            port: nil,
            platform: .windows
        ))

        let (result, _) = try await fixture.fetch(
            target(.root, ["/a.png"]),
            host: windows,
            fetcher: fetcher
        )

        #expect(result.failureReason == .unsupportedHost)
        #expect(!ran.value)
    }

    private func client(_ tmuxPath: String, session: String) -> TmuxPreviewClient {
        TmuxPreviewClient(
            tmuxPath: tmuxPath,
            socketName: "work",
            clientTTY: "/dev/ttys009",
            serverPID: "4242",
            sessionID: session
        )
    }
}

@Suite("Preview payload receiver")
struct PreviewPayloadReceiverTests {
    @Test("finds a header split across chunks and ignores trailing output")
    func splitHeader() throws {
        let (receiver, read) = try makeReceiver()

        #expect(receiver.receive(Data("motd\n\nMAR".utf8)))
        #expect(receiver.receive(Data("K\t3\t1\nab".utf8)))
        #expect(receiver.receive(Data("cTRAILING".utf8)))

        #expect(receiver.header == .init(size: 3, index: 1))
        #expect(try read() == Data("abc".utf8))
    }

    @Test("stops when no header arrives within the preamble limit")
    func preambleLimit() throws {
        let (receiver, _) = try makeReceiver(preamble: 16)

        #expect(!receiver.receive(Data(repeating: 0x41, count: 64)))
    }

    @Test("rejects a header that announces more than the limit")
    func oversizedHeader() throws {
        let (receiver, _) = try makeReceiver()

        #expect(!receiver.receive(Data("\nMARK\t999\t0\n".utf8)))
    }

    private func makeReceiver(
        preamble: Int = 1_024
    ) throws -> (PreviewPayloadReceiver, () throws -> Data) {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("receiver-\(UUID().uuidString)")
        FileManager.default.createFile(atPath: url.path, contents: nil)
        let handle = try FileHandle(forWritingTo: url)
        let receiver = PreviewPayloadReceiver(
            marker: "MARK",
            destination: handle,
            maximumPayloadBytes: 100,
            maximumPreambleBytes: preamble
        )
        return (receiver, {
            try handle.close()
            defer { try? FileManager.default.removeItem(at: url) }
            return try Data(contentsOf: url)
        })
    }
}

private final class RanFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var ran = false
    var value: Bool { lock.withLock { ran } }
    func set() {
        lock.withLock { ran = true }
    }
}

extension Result where Failure == TerminalFilePreviewFailure {
    fileprivate var failureReason: TerminalFilePreviewFailure.Reason? {
        if case let .failure(failure) = self {
            return failure.reason
        }
        return nil
    }
}
