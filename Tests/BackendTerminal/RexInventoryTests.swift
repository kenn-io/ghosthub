import Foundation
import GhosthubTransport
import GhosthubWorkspace
import Testing
@testable import GhosthubBackendTerminal

@Suite("Rex inventory")
struct RexInventoryTests {
    private func listing(
        sessions: String = "",
        terminals: String = "",
        status: String = "running"
    ) -> String {
        """
        Last login: Tue Nov 10
        GHOSTHUB_REX_JSON
        {"status":"\(status)","sessions":[\(sessions)],"terminals":[\(terminals)]}
        """
    }

    private func session(
        _ id: String,
        label: String = "work",
        activeWindow: String? = nil,
        windows: [String] = ["window:1"]
    ) -> String {
        let active = activeWindow.map { #","active_window_id":"\#($0)""# } ?? ""
        let windowObjects = windows.enumerated().map { index, windowID in
            #"{"window_id":"\#(windowID)","label":"w\#(index + 1)","index":\#(index + 1)}"#
        }.joined(separator: ",")
        return #"{"session_id":"\#(id)","label":"\#(label)"\#(active),"windows":[\#(windowObjects)]}"#
    }

    private func pane(
        _ block: String,
        window: String = "window:1",
        windowLabel: String = "Window 7fca5d29",
        session: String = "session:a",
        sessionLabel: String = "work",
        name: String = "zsh ~",
        focused: Bool = false,
        statuses: String? = nil
    ) -> String {
        let statusesField = statuses.map { #","statuses":\#($0)"# } ?? ""
        return """
        {"session_id":"\(session)","session_label":"\(sessionLabel)","window_id":"\(window)",
         "window_label":"\(windowLabel)","window_index":1,"block_id":"\(block)",
         "label":"shell","name":"\(name)","focused":\(focused)\(statusesField)}
        """
    }

    @Test("each Rex session is one row addressed by its session ID, including windowless sessions")
    func sessions() {
        let doneStatus = #"{"kwt":{"app":"claude-code","state":"done","updated_at":"2026-06-15T12:00:00Z"}}"#
        let result = RexInventory.parse(status: 0, stdout: listing(
            sessions: [
                session(
                    "session:a",
                    label: "work",
                    activeWindow: "window:1",
                    windows: ["window:1", "window:2"]
                ),
                session(
                    "session:b",
                    label: "logs",
                    activeWindow: "window:3",
                    windows: ["window:3"]
                ),
                session("session:c", label: "scratch", windows: []),
            ].joined(separator: ","),
            terminals: [
                pane("block:aa", window: "window:1", session: "session:a", statuses: doneStatus),
                pane("block:bb", window: "window:2", session: "session:a", statuses: "{}"),
                pane("block:cc", window: "window:3", session: "session:b"),
            ].joined(separator: ",")
        ), stderr: "")

        #expect(result == .available([
            BackendTerminalSummary(
                kind: .rex,
                address: "session:a",
                title: "work",
                detail: "2 windows",
                rexWindowIDs: ["window:1", "window:2"],
                rexStatusesByBlock: [
                    "block:aa": [
                        "kwt": RexProgramStatus(
                            state: "done", app: "claude-code",
                            updatedAt: "2026-06-15T12:00:00Z"
                        ),
                    ],
                    "block:bb": [:],
                ]
            ),
            BackendTerminalSummary(
                kind: .rex,
                address: "session:b",
                title: "logs",
                detail: "1 window",
                rexWindowIDs: ["window:3"],
                rexStatusesByBlock: nil
            ),
            BackendTerminalSummary(
                kind: .rex,
                address: "session:c",
                title: "scratch",
                detail: "0 windows",
                rexWindowIDs: [],
                rexStatusesByBlock: [:]
            ),
        ]))
    }

    @Test("tab display names prefer explicit window labels and fall back to focused pane names")
    func tabDisplayNames() {
        #expect(RexInventory.tabDisplayName(
            windowLabel: "editor", focusedPaneNames: ["vim main.go"]
        ) == "editor")
        #expect(RexInventory.tabDisplayName(
            windowLabel: "Window 7fca5d29", focusedPaneNames: ["", "vim main.go"]
        ) == "vim main.go")
        #expect(RexInventory.tabDisplayName(
            windowLabel: "Window 7fca5d29", focusedPaneNames: [nil, "   "]
        ) == "Window 7fca5d29")
        #expect(RexInventory.tabDisplayName(
            windowLabel: nil, focusedPaneNames: []
        ) == "Window")
    }

    @Test("a window ID listed under two sessions is rejected")
    func windowInTwoSessions() {
        let result = RexInventory.parse(status: 0, stdout: listing(
            sessions: [
                session("session:a", windows: ["window:1"]),
                session("session:b", windows: ["window:2"]),
            ].joined(separator: ","),
            terminals: [
                pane("block:aa", window: "window:1", session: "session:a"),
                pane("block:bb", window: "window:1", session: "session:b"),
            ].joined(separator: ",")
        ), stderr: "")
        #expect(result == .failure(.malformedJSON(.rex)))

        let duplicateInSessions = RexInventory.parse(status: 0, stdout: listing(
            sessions: [
                session("session:a", windows: ["window:1"]),
                session("session:b", windows: ["window:1"]),
            ].joined(separator: ",")
        ), stderr: "")
        #expect(duplicateInSessions == .failure(.malformedJSON(.rex)))
    }

    @Test("a host without Rex, or with its server stopped, is silent", arguments: [
        "not_installed", "not_running",
    ])
    func absentRex(_ status: String) {
        #expect(RexInventory.parse(status: 0, stdout: listing(status: status), stderr: "")
            == .unavailable)
    }

    @Test("a host without Ghosthub's kwt is silent")
    func missingKwt() {
        #expect(RexInventory.parse(status: 127, stdout: "", stderr: "") == .unavailable)
    }

    @Test(
        "block, window, and session IDs that could act as options or repeat are rejected",
        arguments: [
            ("", #"{"session_id":"session:a","window_id":"window:1","block_id":"--help"}"#),
            ("", #"{"session_id":"session:a","window_id":"window:1","block_id":"block:a b"}"#),
            (
                "",
                #"{"session_id":"session:a","window_id":"window:1","block_id":"block:aa"},{"session_id":"session:a","window_id":"window:1","block_id":"block:aa"}"#
            ),
            ("", #"{"session_id":"session:a","window_id":"--help","block_id":"block:aa"}"#),
            ("", #"{"session_id":"session:a","block_id":"block:aa"}"#),
            (#"{"session_id":"--help","windows":[]}"#, ""),
            (
                #"{"session_id":"session:a","windows":[]},{"session_id":"session:a","windows":[]}"#,
                ""
            ),
        ]
    )
    func invalidIDs(_ sessions: String, _ terminals: String) {
        #expect(RexInventory.parse(
            status: 0, stdout: listing(sessions: sessions, terminals: terminals), stderr: ""
        ) == .failure(.malformedJSON(.rex)))
    }

    @Test("failures name kwt and keep its message")
    func failures() {
        let result = RexInventory.parse(
            status: 1, stdout: "", stderr: "Error: unknown command \"rex\" for \"kwt\""
        )
        #expect(result == .failure(.commandFailed(
            .rex, status: 1, stderr: "Error: unknown command \"rex\" for \"kwt\""
        )))
        #expect(RexInventory.parse(status: 0, stdout: "{}", stderr: "")
            == .failure(.missingMarker(.rex)))
    }

    @Test("inventory refuses a pinned kwt that is missing instead of searching PATH")
    func inventoryCommand() throws {
        let command = RexInventory.command(
            kwtPrelude: "ghosthub_kwt_path='/nonexistent/\(UUID().uuidString)/kwt'; "
        )
        let result = try runShell(command.replacingOccurrences(
            of: "exec \"$ghosthub_kwt_path\" rex ls --json", with: "echo ran"
        ))
        // The pinned path does not exist, so the command reports a
        // missing helper instead of falling back to PATH.
        #expect(result.status == 127)
    }

    @Test("lifecycle commands quote arguments and guard leading-dash labels with --")
    func lifecycleCommands() throws {
        // A stand-in kwt prints each argument it gets on its own line.
        let recorder = FileManager.default.temporaryDirectory
            .appendingPathComponent("kwt-args-\(UUID().uuidString)")
        try "#!/bin/sh\nprintf '[%s]\\n' \"$@\"\n".write(
            to: recorder, atomically: true, encoding: .utf8
        )
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700], ofItemAtPath: recorder.path
        )
        defer { try? FileManager.default.removeItem(at: recorder) }
        let prelude = "ghosthub_kwt_path=\(shellQuotedCommandArgument(recorder.path)); "

        let result = try runShell(RexInventory.newWindowCommand(
            kwtPrelude: prelude,
            label: "it's work",
            sessionID: "session:01a1-aa",
            cwd: "/home/user-a/my src"
        ))
        #expect(result.status == 0)
        #expect(result.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[new]", "[--label]", "[it's work]",
            "[--session]", "[session:01a1-aa]", "[--cwd]", "[/home/user-a/my src]", "",
        ])
        let bare = try runShell(RexInventory.newWindowCommand(
            kwtPrelude: prelude, label: nil, sessionID: nil, cwd: nil
        ))
        #expect(bare.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[new]", "",
        ])

        let renameSession = try runShell(RexInventory.renameSessionCommand(
            kwtPrelude: prelude, sessionID: "session:01a1-aa", label: "--dash-name"
        ))
        #expect(renameSession.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[rename]", "[--json]", "[session:01a1-aa]",
            "[--]", "[--dash-name]", "",
        ])

        let renameWindow = try runShell(RexInventory.renameWindowCommand(
            kwtPrelude: prelude, windowID: "window:01a1-bb", sessionID: "session:01a1-aa",
            label: "-v"
        ))
        #expect(renameWindow.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[rename]", "[--json]", "[--window]",
            "[window:01a1-bb]", "[--session]", "[session:01a1-aa]", "[--]", "[-v]", "",
        ])

        let closeWindow = try runShell(RexInventory.closeWindowCommand(
            kwtPrelude: prelude, windowID: "window:01a1-bb", sessionID: "session:01a1-aa"
        ))
        #expect(closeWindow.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[close]", "[--json]",
            "[--session]", "[session:01a1-aa]", "[window:01a1-bb]", "",
        ])

        let killSession = try runShell(RexInventory.killSessionCommand(
            kwtPrelude: prelude, sessionID: "session:01a1-aa"
        ))
        #expect(killSession.stdout.components(separatedBy: "\n") == [
            "GHOSTHUB_REX_JSON", "[rex]", "[kill]", "[--json]", "[session:01a1-aa]", "",
        ])
    }

    @Test("kwt rex new, rename, close, and kill results map exit codes and payloads")
    func lifecycleResults() {
        let created = #"{"session_id":"session:01a1-aa","window_id":"window:01a1-bb"}"#
        #expect(RexInventory.parseNewWindow(
            status: 0, stdout: "motd\nGHOSTHUB_REX_JSON\n\(created)\n", stderr: ""
        ) == .success(.init(sessionID: "session:01a1-aa", windowID: "window:01a1-bb")))
        #expect(RexInventory.parseNewWindow(status: 127, stdout: "", stderr: "")
            == .failure(.unavailable(.rex)))
        #expect(RexInventory.parseNewWindow(
            status: 1, stdout: "GHOSTHUB_REX_JSON\n",
            stderr: "Error: the Rex server is not running"
        ) == .failure(.commandFailed(
            .rex, status: 1, stderr: "Error: the Rex server is not running"
        )))
        #expect(RexInventory.parseNewWindow(
            status: 0,
            stdout: #"GHOSTHUB_REX_JSON\#n{"session_id":"session:a","window_id":"--help"}"#,
            stderr: ""
        ) == .failure(.malformedJSON(.rex)))

        #expect(RexInventory.parseRename(
            status: 0,
            stdout: "GHOSTHUB_REX_JSON\n{\"session_id\":\"session:a\",\"label\":\"backend\"}\n",
            stderr: ""
        ) == .success("backend"))
        #expect(RexInventory.parseRename(status: 3, stdout: "", stderr: "not found")
            == .failure(.notFound(.rex)))
        #expect(RexInventory.parseRename(status: 127, stdout: "", stderr: "")
            == .failure(.unavailable(.rex)))

        if case .success = RexInventory.parseCloseWindow(status: 0, stderr: "") {
            // Expected
        } else {
            Issue.record("expected close window success")
        }
        if case .failure(.notFound(.rex)) = RexInventory.parseCloseWindow(status: 3, stderr: "") {
            // Expected
        } else {
            Issue.record("expected close window notFound")
        }

        #expect(RexInventory.parseKillSession(status: 0, stderr: "") == .killed)
        #expect(RexInventory.parseKillSession(status: 3, stderr: "gone") == .alreadyGone)
        #expect(RexInventory.parseKillSession(status: 4, stderr: "  dropped after dispatch \n")
            == .uncertain("dropped after dispatch"))
        #expect(RexInventory.parseKillSession(status: 127, stderr: "")
            == .failed(.unavailable(.rex)))
        #expect(RexInventory.parseKillSession(status: 255, stderr: "Connection closed")
            == .failed(.commandFailed(.rex, status: 255, stderr: "Connection closed")))
    }

    private func runShell(_ command: String) throws -> (status: Int32, stdout: String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", command]
        let pipe = Pipe()
        process.standardOutput = pipe
        try process.run()
        process.waitUntilExit()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        return (process.terminationStatus, String(decoding: data, as: UTF8.self))
    }
}

@Suite("Backend terminal attachment")
struct BackendTerminalAttachmentInfoTests {
    private let rexTerminal = BackendTerminalSummary(kind: .rex, address: "block:01a1-aa")

    @Test("a local Rex terminal attaches through kwt from the account login shell")
    func localRex() throws {
        let command = try BackendTerminalAttachmentInfo(terminal: rexTerminal, host: .local)
            .attachCommand(executablePath: "/bin/echo", rexSessionID: "session:01a1-aa")
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: home) }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", command]
        process.environment = ["SHELL": "/bin/sh", "HOME": home.path, "PATH": "/usr/bin:/bin"]
        let pipe = Pipe()
        process.standardOutput = pipe
        try process.run()
        process.waitUntilExit()
        let output = String(
            decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self
        )
        #expect(output == "rex attach --session session:01a1-aa block:01a1-aa\n")
    }

    @Test("a remote terminal attaches over ssh with a terminal and records the remote exit")
    func remote() throws {
        let host = CommandHost.ssh(SSHHostInfo(user: "me", hostname: "devbox", port: nil))
        let command = try BackendTerminalAttachmentInfo(terminal: rexTerminal, host: host)
            .attachCommand(
                executablePath: "/home/me/.ghosthub/helpers/kwt/abc/kwt",
                sshConnectionArguments: ["-o", "ControlPath=/tmp/c"],
                remoteExitStatusPath: "/tmp/status"
            )
        #expect(command.contains("/usr/bin/ssh"))
        #expect(command.contains("-tt"))
        #expect(command.contains("me@devbox"))
        #expect(command.contains("ControlPath=/tmp/c"))
        #expect(command.contains("/tmp/status"))
        #expect(command.contains("rex"))
    }

    @Test("a Herdr core terminal attaches by address without TUI session commands")
    func herdrCore() throws {
        let command = try BackendTerminalAttachmentInfo(
            terminal: BackendTerminalSummary(kind: .herdrCore, address: "t7"),
            host: .local
        ).attachCommand(executablePath: "/bin/echo")
        let pipe = Pipe()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/bash")
        process.arguments = ["-c", "exec \(command)"]
        process.environment = ["HERDR_ENV": "1", "PATH": "/usr/bin:/bin"]
        process.standardOutput = pipe
        try process.run()
        process.waitUntilExit()
        let output = String(
            decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self
        )
        #expect(output == "attach t7\n")
    }

    @Test(
        "a local Rex session or window is followed through kwt rex control from the login shell",
        arguments: [
            ("session:01a1-aa", "GHOSTHUB_REX_CONTROL\nrex control --session session:01a1-aa\n"),
            ("window:01a1-aa", "GHOSTHUB_REX_CONTROL\nrex control window:01a1-aa\n"),
        ]
    )
    func localControl(_ address: String, _ expectedOutput: String) throws {
        let command = try BackendTerminalAttachmentInfo(
            terminal: BackendTerminalSummary(kind: .rex, address: address),
            host: .local
        ).controlCommand(executablePath: "/bin/echo")
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: home) }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", command]
        process.environment = ["SHELL": "/bin/sh", "HOME": home.path, "PATH": "/usr/bin:/bin"]
        let pipe = Pipe()
        process.standardOutput = pipe
        try process.run()
        process.waitUntilExit()
        let output = String(
            decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self
        )
        #expect(output == expectedOutput)
    }

    @Test("a remote Rex session is followed over ssh without a terminal")
    func remoteControl() throws {
        let host = CommandHost.ssh(SSHHostInfo(user: "me", hostname: "devbox", port: 2222))
        let command = try BackendTerminalAttachmentInfo(
            terminal: BackendTerminalSummary(kind: .rex, address: "session:01a1-aa"),
            host: host
        ).controlCommand(
            executablePath: "/home/me/.ghosthub/helpers/kwt/abc/kwt",
            sshConnectionArguments: ["-o", "ControlPath=/tmp/c"]
        )
        #expect(command.contains("/usr/bin/ssh"))
        #expect(!command.contains("-tt"))
        #expect(command.contains("me@devbox"))
        #expect(command.contains("2222"))
        #expect(command.contains("ControlPath=/tmp/c"))
        #expect(command.contains("control"))
        #expect(command.contains("--session"))
        #expect(command.contains("session:01a1-aa"))
    }

    @Test(
        "an address that is not a Rex session or window never reaches kwt rex control",
        arguments: [
            "--help", "block:01a1-aa", "window:a b", "session:a b",
        ]
    )
    func invalidRexControlTarget(_ address: String) {
        #expect(throws: BackendTerminalCommandError.invalidAddress(.rex, address: address)) {
            try BackendTerminalAttachmentInfo(
                terminal: BackendTerminalSummary(kind: .rex, address: address),
                host: .local
            ).controlCommand(executablePath: "/kwt")
        }
    }

    @Test("an address that is not a Rex block never reaches kwt")
    func invalidRexAddress() {
        #expect(throws: BackendTerminalCommandError.invalidAddress(.rex, address: "--version")) {
            try BackendTerminalAttachmentInfo(
                terminal: BackendTerminalSummary(kind: .rex, address: "--version"),
                host: .local
            ).attachCommand(executablePath: "/kwt")
        }
    }
}
