import AppKit
import Combine
import Foundation
import GhosthubBackendTerminal
import GhosthubHerdr
import GhosthubPersistence
import GhosttyKit
@testable import GhosthubApp
import GhosthubTestSupport
import GhosthubSettings
import GhosthubTmux
import GhosthubTransport
@testable import GhosthubUI
import GhosthubWorkspace
import GhosthubZellij
import IOSurface
import SwiftUI
import XCTest
@testable import GhosthubTerminal
@testable import GhosthubTerminalSupport

@MainActor
final class TerminalSurfaceViewInputTests: XCTestCase {
    /// A private Herdr Core: `herdr-core` behind a wrapper that keeps its
    /// state, configuration, and sockets in a temporary fixture, stopped and
    /// removed at teardown.
    private func makeHerdrCoreFixture() throws -> (
        root: URL, wrapper: URL, run: ([String]) -> AccountCommandOutput
    ) {
        guard let binary = ProcessInfo.processInfo.environment["GHOSTHUB_TEST_HERDR_CORE_BINARY"]
        else {
            throw XCTSkip("Set GHOSTHUB_TEST_HERDR_CORE_BINARY to an upstream herdr-core binary")
        }
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: binary))
        // Keep Unix sockets short and every core-owned path inside this fixture.
        let root = URL(fileURLWithPath: "/tmp/gh-core-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(
            at: root,
            withIntermediateDirectories: false,
            attributes: [.posixPermissions: 0o700]
        )
        let wrapper = makeExecutableScript("""
        #!/bin/sh
        export XDG_STATE_HOME=\(shellQuotedCommandArgument(root.path + "/state"))
        export XDG_CONFIG_HOME=\(shellQuotedCommandArgument(root.path + "/config"))
        export XDG_RUNTIME_DIR=\(shellQuotedCommandArgument(root.path + "/run"))
        export HC_SOCKET=\(shellQuotedCommandArgument(root.path + "/core.sock"))
        export HC_SESSION=ghosthub-test
        unset HC_TERMINAL_ID HC_TERMINAL_SOCKET
        exec \(shellQuotedCommandArgument(binary)) "$@"
        """)
        let run = { (arguments: [String]) in
            AccountCommandRunner.runProcess(
                executable: wrapper.path,
                arguments: arguments,
                timeout: 10
            )
        }
        addTeardownBlock { @MainActor [self] in
            for surface in surfaces {
                await surface.shutdown()
            }
            _ = run(["server", "stop"])
            try? FileManager.default.removeItem(at: wrapper)
            try? FileManager.default.removeItem(at: root)
        }
        return (root, wrapper, run)
    }

    /// Shows a Herdr desktop tab from a private core: both panes side by
    /// side, typing into one, and the layout following the core's document.
    func testHerdrCoreTabSplitView() async throws {
        let (root, wrapper, run) = try makeHerdrCoreFixture()
        for (name, ready) in [("left", "CORE_LEFT"), ("right", "CORE_RIGHT")] {
            let started = run([
                "run", "--bg", "--name", name, "--cwd", root.path,
                "/bin/sh", "-c", "printf '\(ready)\\n'; exec /bin/cat",
            ])
            XCTAssertEqual(started.status, 0, started.stderr)
        }
        let inventoryCommand = HerdrCoreInventory.command(executable: wrapper.path)
        let listing: @Sendable () -> Result<HerdrCoreListing, BackendTerminalCommandError> = {
            let listed = AccountCommandRunner.runProcess(
                executable: "/bin/sh", arguments: ["-c", inventoryCommand], timeout: 10
            )
            return HerdrCoreInventory.parseListing(
                status: listed.status, stdout: listed.stdout, stderr: listed.stderr
            )
        }
        let loose = try listing().get().rows
        XCTAssertEqual(loose.map(\.title), ["left", "right"])
        let left = loose[0].address, right = loose[1].address
        // Write the layout the Herdr desktop app would keep in the core.
        var version = 0
        func setTabRoot(_ root: String?) throws {
            let tabs = root.map { #"[{"id":"tb01","name":"ready","root":\#($0)}]"# } ?? "[]"
            let request = """
            {"jsonrpc":"2.0","id":1,"method":"doc.set","params":{"name":"herdr-app","version":\(version),\
            "value":{"spaces":[{"id":"sp1","name":"Review","folder":"/tmp","tabs":\(tabs)}]}}}
            """
            let written = AccountCommandRunner.runProcess(
                executable: "/bin/sh",
                arguments: [
                    "-c",
                    "printf '%s\\n' \(shellQuotedCommandArgument(request)) | "
                        + "\(shellQuotedCommandArgument(wrapper.path)) connect",
                ],
                timeout: 10
            )
            XCTAssertTrue(written.stdout.contains(#""result""#), written.stdout + written.stderr)
            version += 1
        }
        func block(_ terminal: String) -> String {
            #"{"id":"p\#(terminal)","type":"block","content":{"terminal":"\#(terminal)"}}"#
        }
        try setTabRoot(#"{"id":"r","type":"row","children":[\#(block(left)),\#(block(right))]}"#)
        let row = try XCTUnwrap(listing().get().rows.first)
        XCTAssertEqual(row.address, "tab:tb01")
        XCTAssertEqual(row.detail, "Review · 2 panes")

        // Build the tab's view as the app does: the core's event stream and
        // listings for the layout, herdr-core attach for each pane.
        let presentation = try RexWindowPresentation(
            selection: WorkspaceBackendTerminalSelection(
                hostID: UUID(), kind: .herdrCore, address: row.address
            ),
            host: .local,
            validated: SSHConnectionArgumentsSnapshot(arguments: []),
            channel: HerdrTabChannel(
                tabAddress: row.address,
                events: HerdrCoreEventStream(
                    command: BackendTerminalAttachmentInfo(terminal: row, host: .local)
                        .controlCommand(executablePath: wrapper.path)
                ),
                list: { listing() }
            ),
            coordinator: NativeBackendTerminalCoordinator(
                terminalCoordinator: TerminalSurfaceCoordinator(runtime: retainedRuntime()),
                executableProvider: { _, _, _ in .success(wrapper.path) }
            )
        )
        var closed = false
        presentation.onWindowClosed = { closed = true }
        addTeardownBlock { @MainActor in await presentation.shutdown() }
        let window = makeTestWindow(
            contentView: presentation.container,
            size: CGSize(width: 1000, height: 640)
        )
        defer { window.orderOut(nil) }
        func waitFor(_ what: String, _ condition: () -> Bool) async {
            let deadline = ContinuousClock.now + .seconds(20)
            while !condition(), ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(50))
            }
            XCTAssertTrue(
                condition(),
                "Timed out waiting for \(what): \(String(describing: presentation.tree))"
            )
        }
        func surface(_ address: String) -> TerminalSurfaceView? {
            presentation.container.paneViews[address]?.content as? TerminalSurfaceView
        }

        await waitFor("both panes") { presentation.tree?.paneIDs == [left, right] }
        await waitFor("both terminals") { surface(left) != nil && surface(right) != nil }
        let leftSurface = try XCTUnwrap(surface(left))
        let rightSurface = try XCTUnwrap(surface(right))
        await waitForViewportTextYielding("CORE_LEFT", in: leftSurface)
        await waitForViewportTextYielding("CORE_RIGHT", in: rightSurface)
        let frames = presentation.container.paneViews.mapValues(\.frame)
        XCTAssertLessThan(try XCTUnwrap(frames[left]).maxX, try XCTUnwrap(frames[right]).minX)
        XCTAssertEqual(presentation.container.paneViews[right]?.actions, [.zoom])

        window.makeFirstResponder(rightSurface)
        typeText("tab-input\r", into: rightSurface, window: window)
        await waitForViewportTextYielding("tab-input", in: rightSurface)
        let read = run(["read", right])
        XCTAssertTrue(read.stdout.contains("tab-input"), read.stdout)

        presentation.paneFocused(right)
        await waitFor("focus on the right pane") { presentation.tree?.focusedPaneID == right }
        XCTAssertTrue(presentation.moveFocus(.left))
        await waitFor("focus on the left pane") { presentation.tree?.focusedPaneID == left }
        presentation.toggleZoom()
        await waitFor("the zoom") { presentation.tree?.zoomedPaneID == left }
        presentation.toggleZoom()
        await waitFor("the unzoom") { presentation.tree?.zoomedPaneID == nil }

        // The desktop app stacks the panes the other way round.
        try setTabRoot(#"{"id":"c","type":"column","children":[\#(block(right)),\#(block(left))]}"#)
        await waitFor("the new layout") {
            guard case let .split(_, axis, _, .pane(first), _) = presentation.tree?.root else {
                return false
            }
            return axis == .vertical && first == right
        }
        XCTAssertTrue(surface(left) === leftSurface, "A pane that stays keeps its terminal")

        // Closing the tab in the desktop app closes the view; programs run on.
        try setTabRoot(nil)
        await waitFor("the view to close") { closed }
        XCTAssertTrue(run(["ls", "--json"]).stdout.contains(right))
    }

    func testHerdrCoreTerminalAttachment() async throws {
        let (root, wrapper, run) = try makeHerdrCoreFixture()
        let started = run([
            "run",
            "--bg",
            "--name",
            "review",
            "--cwd",
            root.path,
            "/bin/sh",
            "-c",
            "printf 'CORE_READY\\n'; exec /bin/cat",
        ])
        XCTAssertEqual(started.status, 0, started.stderr)
        let inventoryCommand = HerdrCoreInventory.command(executable: wrapper.path)
        let listed = AccountCommandRunner.runProcess(
            executable: "/bin/sh", arguments: ["-c", inventoryCommand], timeout: 10
        )
        guard case let .available(terminals) = HerdrCoreInventory.parse(
            status: listed.status, stdout: listed.stdout, stderr: listed.stderr
        ), let terminal = terminals.first else {
            XCTFail("Core terminal was not discovered: \(listed.stderr) \(listed.stdout)")
            return
        }
        XCTAssertEqual(terminal.title, "review")
        let command = try BackendTerminalAttachmentInfo(terminal: terminal, host: .local)
            .attachCommand(executablePath: wrapper.path)
        let view = makeSurface(app: try requireAppHandle(), configuration: .init(command: command))
        let window = hostInWindow(view)
        waitForViewportText("CORE_READY", in: view)
        XCTAssertTrue(readViewportText(from: view).contains("CORE_READY"))
        typeText("core-input\r", into: view, window: window)
        waitForViewportText("core-input", in: view)
        let afterInput = run(["read", terminal.address])
        XCTAssertEqual(afterInput.status, 0, afterInput.stderr)
        XCTAssertTrue(
            afterInput.stdout.contains("core-input"),
            "Core read: \(afterInput.stdout); rendered: \(readViewportText(from: view))"
        )
        await view.shutdown()
        window.orderOut(nil)
        let stillRunning = run(["ls", "--json"])
        XCTAssertEqual(stillRunning.status, 0)
        XCTAssertTrue(
            stillRunning.stdout.contains(terminal.address),
            "Closing the view must leave the program running"
        )
        let reopened = makeSurface(
            app: try requireAppHandle(),
            configuration: .init(command: command)
        )
        let reopenedWindow = hostInWindow(reopened)
        waitForViewportText("core-input", in: reopened)
        XCTAssertTrue(
            readViewportText(from: reopened).contains("core-input"),
            readViewportText(from: reopened)
        )
        await reopened.shutdown()
        reopenedWindow.orderOut(nil)
    }

    private struct RexServerFixture {
        let rex: String
        let kwt: String
        let root: URL
        let endpoint: String
        let wrapper: URL

        func rexCommand(_ arguments: [String]) -> AccountCommandOutput {
            AccountCommandRunner.runProcess(
                executable: rex,
                arguments: ["-S", endpoint, "--autostart=false"] + arguments,
                timeout: 10
            )
        }

        func discoverTerminals() -> BackendTerminalDiscoveryResult {
            let listed = AccountCommandRunner.runProcess(
                executable: "/bin/sh",
                arguments: ["-c", RexInventory.command(
                    kwtPrelude: "ghosthub_kwt_path=\(shellQuotedCommandArgument(wrapper.path)); "
                )],
                timeout: 10
            )
            return RexInventory.parse(
                status: listed.status, stdout: listed.stdout, stderr: listed.stderr
            )
        }

        func listedTerminals(
            file: StaticString = #filePath,
            line: UInt = #line
        ) -> [BackendTerminalSummary] {
            let result = discoverTerminals()
            guard case let .available(terminals) = result else {
                XCTFail("Expected running Rex inventory, got \(result)", file: file, line: line)
                return []
            }
            return terminals
        }
    }

    private func makeRexServerFixture() throws -> RexServerFixture? {
        let environment = ProcessInfo.processInfo.environment
        guard let rex = environment["GHOSTHUB_TEST_REX_BINARY"],
              let kwt = environment["GHOSTHUB_TEST_KWT_BINARY"]
        else {
            if environment["GHOSTHUB_TEST_REX_REQUIRED"] == "1" {
                XCTFail(
                    "GA Rex acceptance tests require GHOSTHUB_TEST_REX_BINARY and "
                        + "GHOSTHUB_TEST_KWT_BINARY when GHOSTHUB_TEST_REX_REQUIRED=1."
                )
                return nil
            }
            throw XCTSkip("Run make test-rex with REX_BINARY and a kwt that has rex support")
        }
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: rex))
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: kwt))
        // Keep the Unix socket path short and all server state in this fixture.
        let root = URL(fileURLWithPath: "/tmp/gh-rex-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(
            at: root,
            withIntermediateDirectories: false,
            attributes: [.posixPermissions: 0o700]
        )
        for directory in ["state", "data", "config", "work"] {
            try FileManager.default.createDirectory(
                at: root.appendingPathComponent(directory),
                withIntermediateDirectories: false
            )
        }
        let endpoint = "unix://\(root.path)/rex.sock"
        let server = Process()
        server.executableURL = URL(fileURLWithPath: rex)
        server.currentDirectoryURL = root.appendingPathComponent("work")
        server.arguments = [
            "server", "run", "--listen", endpoint,
            "--state-dir", root.path + "/state", "--restore=false",
        ]
        server.environment = environment.merging([
            "SHELL": "/bin/sh",
            "ZDOTDIR": root.path,
            "XDG_DATA_DIRS": root.path + "/data",
            "XDG_DATA_HOME": root.path + "/data",
            "XDG_CONFIG_HOME": root.path + "/config",
        ]) { $1 }
        server.standardOutput = FileHandle.nullDevice
        server.standardError = FileHandle.nullDevice
        try server.run()
        let wrapper = makeExecutableScript("""
        #!/bin/sh
        export REX_SERVER=\(shellQuotedCommandArgument(endpoint))
        exec \(shellQuotedCommandArgument(kwt)) "$@"
        """)
        addTeardownBlock { @MainActor [self] in
            for surface in surfaces {
                await surface.shutdown()
            }
            server.terminate()
            server.waitUntilExit()
            try? FileManager.default.removeItem(at: wrapper)
            try? FileManager.default.removeItem(at: root)
        }
        waitUntil(timeout: 10) {
            FileManager.default.fileExists(atPath: root.path + "/rex.sock")
        }
        return RexServerFixture(
            rex: rex,
            kwt: kwt,
            root: root,
            endpoint: endpoint,
            wrapper: wrapper
        )
    }

    /// Attaches to a block on a private Rex server through `kwt rex attach`,
    /// types into it, detaches, and reattaches to the same running program.
    func testRexWindowSplitView() async throws {
        guard let fixture = try makeRexServerFixture() else { return }
        let root = fixture.root
        let wrapper = fixture.wrapper
        let rexCommand = fixture.rexCommand
        let listedTerminals: () -> [BackendTerminalSummary] = { fixture.listedTerminals() }
        let created = rexCommand([
            "new", "live", "--shell=none", "-c", root.path + "/work", "--",
            "/bin/sh", "-c", "printf 'REX_READY\\n'; exec /bin/cat",
        ])
        XCTAssertEqual(created.status, 0, created.stderr)
        let row = try XCTUnwrap(listedTerminals().first, "Rex session was not listed")
        XCTAssertTrue(RexInventory.isSessionID(row.address), row.address)
        XCTAssertEqual(row.title, "live")
        XCTAssertEqual(row.detail, "1 window")

        // Build the window's view as the app does: kwt rex control for the
        // layout, kwt rex attach for each pane, all against this server.
        let presentation = try RexWindowPresentation(
            selection: WorkspaceBackendTerminalSelection(
                hostID: UUID(), kind: .rex, address: row.address
            ),
            host: .local,
            validated: SSHConnectionArgumentsSnapshot(arguments: []),
            channel: RexControlChannel.started(
                command: BackendTerminalAttachmentInfo(terminal: row, host: .local)
                    .controlCommand(executablePath: wrapper.path)
            ),
            coordinator: NativeBackendTerminalCoordinator(
                terminalCoordinator: TerminalSurfaceCoordinator(runtime: retainedRuntime()),
                executableProvider: { _, _, _ in .success(wrapper.path) }
            )
        )
        addTeardownBlock { @MainActor in await presentation.shutdown() }
        let window = makeTestWindow(
            contentView: presentation.container,
            size: CGSize(width: 1000, height: 640)
        )
        defer { window.orderOut(nil) }
        func waitFor(_ what: String, _ condition: () -> Bool) async {
            let deadline = ContinuousClock.now + .seconds(20)
            while !condition(), ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(50))
            }
            XCTAssertTrue(
                condition(),
                "Timed out waiting for \(what): \(String(describing: presentation.tree))"
            )
        }
        func surface(_ blockID: String) -> TerminalSurfaceView? {
            presentation.container.paneViews[blockID]?.content as? TerminalSurfaceView
        }

        // A pane's shell, once it runs. Rex starts it through login, which
        // reports no directory.
        func shellProcess(_ blockID: String) async -> String {
            var process = ""
            await waitFor("the shell in \(blockID)") {
                process = rexCommand([
                    "api", "call", "-s", "live", "com.superlogical.terminal.process",
                    #"{"block_id":"\#(blockID)"}"#,
                ]).stdout
                return process.contains(#""cwd""#)
            }
            return process
        }

        await waitFor("the first pane") { presentation.tree?.paneIDs.count == 1 }
        let first = try XCTUnwrap(presentation.tree?.paneIDs.first)
        await waitFor("the first pane's terminal") { surface(first) != nil }
        let firstSurface = try XCTUnwrap(surface(first))
        await waitForViewportTextYielding("REX_READY", in: firstSurface)
        // A test window may not be key, which keyboard focus requests need.
        window.makeFirstResponder(firstSurface)
        typeText("rex-input\r", into: firstSurface, window: window)
        await waitForViewportTextYielding("rex-input", in: firstSurface)
        let captured = rexCommand(["capture", "-b", first])
        XCTAssertEqual(captured.status, 0, captured.stderr)
        XCTAssertTrue(captured.stdout.contains("rex-input"), captured.stdout)

        presentation.split(.right)
        await waitFor("the split") { presentation.tree?.paneIDs.count == 2 }
        let second = try XCTUnwrap(presentation.tree?.paneIDs.last)
        XCTAssertEqual(presentation.tree?.focusedPaneID, second)
        await waitFor("the second pane's terminal") { surface(second) != nil }
        // The new shell starts where the first pane's program runs.
        let process = await shellProcess(second)
        XCTAssertTrue(
            process.contains(#"/work""#),
            "The split must start in the anchor pane's directory: \(process)"
        )
        let frames = presentation.container.paneViews.mapValues(\.frame)
        XCTAssertLessThan(try XCTUnwrap(frames[first]).maxX, try XCTUnwrap(frames[second]).minX)

        let divider = try XCTUnwrap(presentation.container.dividers.first)
        presentation.container.onResizeCommitted?(divider, 0.3)
        await waitFor("Rex to report the new ratio") {
            guard case let .split(_, _, ratio, _, _) = presentation.tree?.root else { return false }
            return abs(ratio - 0.3) < 0.02
        }

        XCTAssertTrue(presentation.moveFocus(.left))
        await waitFor("focus on the first pane") { presentation.tree?.focusedPaneID == first }
        presentation.toggleZoom()
        await waitFor("the zoom") { presentation.tree?.zoomedPaneID == first }
        presentation.toggleZoom()
        await waitFor("the unzoom") { presentation.tree?.zoomedPaneID == nil }

        // Drag the second pane below the first, then onto it to swap them.
        presentation.dropPane(second, on: .init(paneID: first, zone: .bottom))
        await waitFor("the pane below") {
            guard case let .split(_, axis, _, .pane(top), .pane(bottom)) = presentation.tree?.root
            else { return false }
            return axis == .vertical && top == first && bottom == second
        }
        presentation.dropPane(second, on: .init(paneID: first, zone: .center))
        await waitFor("the swap") {
            guard case let .split(_, axis, _, .pane(top), _) = presentation.tree?.root else {
                return false
            }
            return axis == .vertical && top == second
        }
        XCTAssertTrue(surface(first) === firstSurface, "A moved pane keeps its terminal")

        presentation.closePane(second)
        await waitFor("the close") { presentation.tree?.paneIDs == [first] }

        // A pane whose program ends leaves the layout, with no Reconnect.
        presentation.split(.down)
        await waitFor("another split") { presentation.tree?.paneIDs.count == 2 }
        let third = try XCTUnwrap(presentation.tree?.paneIDs.last)
        await waitFor("the third pane's terminal") { surface(third) != nil }
        _ = await shellProcess(third)
        // Rex keeps a terminal open when its program ends within 250 ms of
        // starting, so the user can read why.
        try await Task.sleep(for: .seconds(1))
        let exited = rexCommand(["send", "-s", "live", "-b", third, "exit\n"])
        XCTAssertEqual(exited.status, 0, exited.stderr)
        await waitFor("the exited pane to leave") { presentation.tree?.paneIDs == [first] }
        XCTAssertNil(presentation.container.paneViews[third])

        // Floating windows: open one, tile and float it again, float the
        // last tiled pane, then move, raise, minimize, and restore.
        func layer(holding blockID: String) -> TerminalSplitTree.FloatingLayer? {
            presentation.tree?.floatingLayer(holding: blockID)
        }
        presentation.newFloatingPane()
        await waitFor("a floating pane") { presentation.tree?.floatingLayers.count == 1 }
        let floating = try XCTUnwrap(presentation.tree?.floatingLayers.first?.root.paneIDs.first)
        await waitFor("the floating pane's terminal") { surface(floating) != nil }
        let floatingProcess = await shellProcess(floating)
        XCTAssertTrue(floatingProcess.contains(#"/work""#), floatingProcess)
        let floatingFrame = try XCTUnwrap(presentation.container.paneViews[floating]?.frame)
        XCTAssertEqual(floatingFrame.width, 600, accuracy: 1)

        presentation.toggleFloating(floating)
        await waitFor("the floating pane to tile") {
            presentation.tree?.root?.paneIDs == [first, floating]
        }
        XCTAssertEqual(presentation.tree?.floatingLayers.count, 0)
        presentation.toggleFloating(floating)
        await waitFor("the pane to float again") { layer(holding: floating) != nil }

        presentation.toggleFloating(first)
        await waitFor("the last tiled pane to float") { layer(holding: first) != nil }
        XCTAssertNil(presentation.tree?.root, "Only floating windows remain")
        XCTAssertEqual(presentation.tree?.floatingLayers.last?.id, layer(holding: first)?.id)

        let moved = CGRect(x: 0.05, y: 0.1, width: 0.4, height: 0.5)
        presentation.container.onLayerBoundsCommitted?(
            try XCTUnwrap(layer(holding: first)?.id),
            moved
        )
        await waitFor("Rex to report the moved window") {
            guard let bounds = layer(holding: first)?.bounds else { return false }
            return abs(bounds.minX - 0.05) < 0.001 && abs(bounds.width - 0.4) < 0.001
        }

        presentation.paneFocused(floating)
        await waitFor("the clicked window to come to the front") {
            presentation.tree?.floatingLayers.last?.id == layer(holding: floating)?.id
        }

        presentation.minimizeFloatingWindow(first)
        await waitFor("the minimize") { layer(holding: first)?.isMinimized == true }
        presentation.container.layoutSubtreeIfNeeded()
        XCTAssertEqual(presentation.container.paneViews[first]?.isHidden, true)
        let capsule = try XCTUnwrap(presentation.container
            .capsules[layer(holding: first)?.id ?? ""])
        capsule.performClick(nil)
        await waitFor("the restore") { layer(holding: first)?.isMinimized == false }

        // With no tiled panes, Rex cannot tile a pane beside one; close the
        // floating shell so the first pane's window stays.
        presentation.closePane(floating)
        await waitFor("the floating shell to close") { presentation.tree?.paneIDs == [first] }

        // New Rex Window: a window in this session, where the pane runs.
        let request = try XCTUnwrap(presentation.newWindowRequest)
        func createWindow(
            label: String, sessionID: String?
        ) throws -> RexInventory.CreatedWindow {
            let output = AccountCommandRunner.runProcess(
                executable: "/bin/sh",
                arguments: ["-c", RexInventory.newWindowCommand(
                    kwtPrelude: "ghosthub_kwt_path=\(shellQuotedCommandArgument(wrapper.path)); ",
                    label: label, sessionID: sessionID, cwd: request.cwd
                )],
                timeout: 10
            )
            return try RexInventory.parseNewWindow(
                status: output.status, stdout: output.stdout, stderr: output.stderr
            ).get()
        }

        presentation.stop()
        XCTAssertEqual(
            listedTerminals().map(\.address), [row.address],
            "Closing the view must leave the session running"
        )

        let sibling = try createWindow(label: "second", sessionID: request.sessionID)
        let fresh = try createWindow(label: "fresh", sessionID: nil)
        XCTAssertEqual(sibling.sessionID, row.address)
        XCTAssertNotEqual(fresh.sessionID, row.address)
        let rows = listedTerminals()
        XCTAssertEqual(rows.first { $0.address == sibling.sessionID }?.title, "live")
        XCTAssertEqual(rows.first { $0.address == sibling.sessionID }?.detail, "2 windows")
        XCTAssertEqual(rows.first { $0.address == fresh.sessionID }?.title, "fresh")
        XCTAssertEqual(rows.first { $0.address == fresh.sessionID }?.detail, "1 window")
        // Its shell starts in the shown pane's directory once it runs.
        XCTAssertTrue(try XCTUnwrap(request.cwd).hasSuffix("/work"), "\(request)")
        var siblingDirectory: String?
        let deadline = ContinuousClock.now + .seconds(20)
        while siblingDirectory == nil, ContinuousClock.now < deadline {
            let listing = AccountCommandRunner.runProcess(
                executable: wrapper.path, arguments: ["rex", "ls", "--json"], timeout: 10
            )
            let decoded = try JSONSerialization.jsonObject(with: Data(listing.stdout.utf8))
            let terminals = (decoded as? [String: Any])?["terminals"] as? [[String: Any]] ?? []
            siblingDirectory = terminals.first {
                $0["window_id"] as? String == sibling.windowID
            }?["cwd"] as? String
            if siblingDirectory == nil {
                try await Task.sleep(for: .milliseconds(100))
            }
        }
        XCTAssertEqual(siblingDirectory, request.cwd)
    }

    /// Scene-level GA Rex acceptance test exercising multi-window tabs,
    /// external window switching with real typing, empty-session New Rex Window,
    /// cross-scene confirmed kill, and live OSC 7501 Program Status badges
    /// against a real GA Rex server and kwt.
    func testRexSessionLifecycleAndProgramStatus() async throws {
        guard let fixture = try makeRexServerFixture() else { return }
        let root = fixture.root
        let wrapper = fixture.wrapper
        let workDir = root.appendingPathComponent("work").path

        // Start a session whose first window emits a pre-existing OSC 7501
        // blocked/permission record before Ghosthub attaches.
        let created = fixture.rexCommand([
            "new", "live", "--shell=none", "-c", workDir, "--",
            "/bin/sh", "-c",
            "printf '\\033]7501;id=kwt:state=blocked:kind=permission:app=claude-code\\033\\\\REX_W1_READY\\n'; exec /bin/sh",
        ])
        XCTAssertEqual(created.status, 0, created.stderr)

        func waitFor(
            _ what: String,
            timeout: Duration = .seconds(20),
            _ condition: () -> Bool
        ) async {
            let deadline = ContinuousClock.now + timeout
            while !condition(), ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(50))
            }
            XCTAssertTrue(condition(), "Timed out waiting for \(what)")
        }

        // Wait until kwt rex ls --json reports the session AND its pre-existing
        // Program Status record.
        var initialRow: BackendTerminalSummary?
        await waitFor("Rex session with pre-existing OSC 7501 Program Status") {
            guard case let .available(rows) = fixture.discoverTerminals(),
                  let row = rows.first(where: { $0.title == "live" }),
                  row
                  .rexAgentAttention(acknowledgedDoneStamp: nil) == .approval(agent: "claude-code")
            else { return false }
            initialRow = row
            return true
        }
        let sessionRow = try XCTUnwrap(initialRow)
        let sessionID = sessionRow.address
        let window1ID = try XCTUnwrap(sessionRow.rexWindowIDs.first)

        // Add a second window to the same session via kwt rex new --session.
        let newWindowOutput = AccountCommandRunner.runProcess(
            executable: "/bin/sh",
            arguments: ["-c", RexInventory.newWindowCommand(
                kwtPrelude: "ghosthub_kwt_path=\(shellQuotedCommandArgument(wrapper.path)); ",
                label: "second",
                sessionID: sessionID,
                cwd: workDir
            )],
            timeout: 10
        )
        let createdWindow2 = try RexInventory.parseNewWindow(
            status: newWindowOutput.status,
            stdout: newWindowOutput.stdout,
            stderr: newWindowOutput.stderr
        ).get()
        XCTAssertEqual(createdWindow2.sessionID, sessionID)
        let window2ID = createdWindow2.windowID

        // Focus window 1 so the scene opens on window 1 before an external switch.
        let focusW1 = fixture.rexCommand([
            "api", "call", "-s", sessionID, "session.focus_window",
            #"{"window_id":"\#(window1ID)"}"#,
        ])
        XCTAssertEqual(focusW1.status, 0, focusW1.stderr)

        let hostID = UUID()
        let localHost = HostSummary(
            id: hostID,
            configKey: "local",
            name: "This Mac",
            kind: .selfHost,
            platform: .macOS
        )
        let baseSnapshot = WorkspaceSnapshot(hosts: [localHost], projects: [], worktrees: [])
        let sharedKillCoordinator = RexSessionKillCoordinator()
        let rexClient = BackendTerminalInventoryClient(localKwtPath: wrapper.path)

        final class SmokeNotificationService: NotificationService {
            func requestAuthorization() async {}
            func postAgentFinished(worktreeName _: String, projectName _: String) {}
            func postWorktreeBecameIdle(worktreeName _: String, projectName _: String) {}
            func postAgentsNeedAttention(worktreeName _: String, projectName _: String) {}
            func updateDockBadge(unseenCount _: Int) {}
            func playCompletionSound() {}
        }

        func makeRexScene(suiteSuffix: String) throws -> (
            model: WorkspaceSceneModel,
            attention: AgentAttentionStore,
            suiteName: String
        ) {
            let suiteName = "com.ghosthub.tests.rex-smoke.\(suiteSuffix).\(UUID().uuidString)"
            let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
            let surfaceCoordinator = TerminalSurfaceCoordinator(runtime: retainedRuntime())
            let model = try WorkspaceSceneModel(
                database: WorkspaceDatabase.inMemory(),
                terminalRuntime: retainedRuntime(),
                notificationService: SmokeNotificationService(),
                nativeBackendTerminalSurfaceStore: surfaceCoordinator,
                nativeBackendTerminalExecutableProvider: { _, _, _ in .success(wrapper.path) },
                kwtInventoryLoader: { _ in KwtHostInventory(projects: []) },
                kwtConditionalInventoryLoader: { _, _ in KwtHostInventory(projects: []) },
                worktreeMutationCoordinator: WorktreeMutationCoordinator(),
                workspaceInventoryStore: WorkspaceInventoryStore(
                    kwtLoader: { _ in KwtHostInventory(projects: []) },
                    tmuxLoader: { _ in .success([]) },
                    mutationCoordinator: WorktreeMutationCoordinator()
                ),
                herdrLifecycleCoordinator: HerdrSessionLifecycleCoordinator(),
                zellijSessionKillCoordinator: ZellijSessionKillCoordinator(),
                rexSessionKillCoordinator: sharedKillCoordinator,
                tmuxSessionDiscovery: { _ in .success([]) },
                herdrSessionDiscovery: { _ in .unavailable },
                backendTerminalDiscovery: { host in
                    [.rex: rexClient.discover(.rex, on: host, sshConnectionArguments: nil)]
                },
                backendTerminalValidationDiscovery: { host, kind, arguments in
                    guard kind == .rex else { return .unavailable }
                    return await BlockingTask.run(priority: .userInitiated) {
                        rexClient.discover(.rex, on: host, sshConnectionArguments: arguments)
                    }
                },
                rexWindowCreation: { host, request, arguments in
                    await BlockingTask.run(priority: .userInitiated) {
                        rexClient.createRexWindow(
                            on: host, label: request.label, sessionID: request.sessionID,
                            cwd: request.cwd, sshConnectionArguments: arguments
                        )
                    }
                },
                rexSessionRenamer: { host, sessionID, label, arguments in
                    await BlockingTask.run(priority: .userInitiated) {
                        rexClient.renameRexSession(
                            on: host, sessionID: sessionID, label: label,
                            sshConnectionArguments: arguments
                        )
                    }
                },
                rexSessionKiller: { host, sessionID, arguments in
                    await BlockingTask.runToCompletion(priority: .userInitiated) {
                        rexClient.killRexSession(
                            on: host, sessionID: sessionID, sshConnectionArguments: arguments
                        )
                    }
                },
                zellijSessionDiscovery: { _ in .unavailable },
                kwtSessionClient: KwtSessionClient(
                    localRunner: { _ in (127, "") },
                    remoteRunner: { _, _, _ in AccountCommandOutput(
                        status: 127,
                        stdout: "",
                        stderr: ""
                    ) }
                ),
                savedTmuxSessionRestores: SavedTmuxSessionRestores(),
                sidebarOrderDefaults: defaults,
                configuredSSHHostsProvider: { [] },
                configuredSSHHostsPublisher: Empty(completeImmediately: false)
                    .eraseToAnyPublisher(),
                configuredExeHostsProvider: { [] },
                configuredExeHostsPublisher: Empty(completeImmediately: false)
                    .eraseToAnyPublisher(),
                refreshExeHosts: {},
                startExeHostInventory: {},
                localHostID: hostID,
                overrideSnapshot: baseSnapshot,
                startServices: false
            )
            let attention = AgentAttentionStore(userDefaults: defaults)
            model.agentAttentionStore = attention
            return (model, attention, suiteName)
        }

        let scene1Bundle = try makeRexScene(suiteSuffix: "s1")
        let scene2Bundle = try makeRexScene(suiteSuffix: "s2")
        let scene1 = scene1Bundle.model
        let scene2 = scene2Bundle.model
        let attention1 = scene1Bundle.attention
        addTeardownBlock { @MainActor in
            await scene2.shutdown()
            await scene1.shutdown()
            UserDefaults.standard.removePersistentDomain(forName: scene1Bundle.suiteName)
            UserDefaults.standard.removePersistentDomain(forName: scene2Bundle.suiteName)
        }

        let selection = WorkspaceBackendTerminalSelection(
            hostID: hostID, kind: .rex, address: sessionID
        )
        let endpointKey = AgentAttentionStore.rexEndpointKey(hostID: hostID, sessionID: sessionID)

        // (a) Discovery surfaces the two-window session and its pre-existing approval badge.
        scene1.startHerdrSessionDiscovery()
        await waitFor("scene1 discovers two-window Rex session with approval badge") {
            guard let row = scene1.snapshot.host(id: hostID)?.backendTerminals
                .first(where: { $0.address == sessionID })
            else { return false }
            return row.detail == "2 windows"
                && attention1.attentionByEndpoint(in: scene1.snapshot)[endpointKey]
                == .approval(agent: "claude-code")
        }

        try await scene1.openBackendTerminal(selection)
        await waitFor("scene1 Rex presentation renders window 1") {
            guard let presentation = scene1.shownRexWindow else { return false }
            return presentation.windows.count == 2
                && presentation.activeWindowID == window1ID
                && presentation.tree?.paneIDs.count == 1
        }
        let presentation = try XCTUnwrap(scene1.shownRexWindow)
        let window1BlockID = try XCTUnwrap(presentation.tree?.paneIDs.first)
        var presentationChanges = 0
        let presentationObserver = presentation.objectWillChange.sink { _ in
            presentationChanges += 1
        }
        defer { presentationObserver.cancel() }
        let hostingView = NSHostingView(
            rootView: RexWindowContentView(
                presentation: presentation,
                fallback: BorrowedSessionView(
                    sessionName: "live",
                    disconnectedMessage: "Disconnected",
                    hostName: "This Mac",
                    isRemoteHost: false,
                    connectionState: .connected,
                    recoveryState: nil,
                    attachmentClosure: nil,
                    defersTerminalResize: false,
                    surface: { nil },
                    onCloseRequest: {},
                    onRetryRequest: {},
                    onReconnectNow: {},
                    onReviewConnection: {},
                    onHostSettingsRequest: {}
                ),
                defersTerminalResize: false,
                closeRequest: .constant(nil),
                onConfirmClose: { _ in }
            )
        )
        let testWindow = makeTestWindow(
            contentView: hostingView,
            size: CGSize(width: 1000, height: 640)
        )
        defer { testWindow.orderOut(nil) }

        await waitFor("window 1 terminal surface attaches") {
            presentation.container.paneViews[window1BlockID]?.content as? TerminalSurfaceView != nil
        }
        let window1Surface = try XCTUnwrap(
            presentation.container.paneViews[window1BlockID]?.content as? TerminalSurfaceView
        )
        await waitForViewportTextYielding("REX_W1_READY", in: window1Surface)

        // (b) External window switch publishes tab strip change, clears auto-focus suppression on
        // window 2, and typing reaches window 2.
        let changesBeforeSwitch = presentationChanges
        let focusW2 = fixture.rexCommand([
            "api", "call", "-s", sessionID, "session.focus_window",
            #"{"window_id":"\#(window2ID)"}"#,
        ])
        XCTAssertEqual(focusW2.status, 0, focusW2.stderr)

        await waitFor("external window switch activates window 2") {
            presentation.activeWindowID == window2ID
                && presentation.windows.first(where: { $0.id == window2ID })?.isActive == true
                && presentation.tree?.paneIDs.count == 1
        }
        XCTAssertGreaterThan(presentationChanges, changesBeforeSwitch)
        let window2BlockID = try XCTUnwrap(presentation.tree?.paneIDs.first)
        XCTAssertNotEqual(window2BlockID, window1BlockID)
        await waitFor("window 2 terminal surface attaches") {
            presentation.container.paneViews[window2BlockID]?.content as? TerminalSurfaceView != nil
        }
        let window2Surface = try XCTUnwrap(
            presentation.container.paneViews[window2BlockID]?.content as? TerminalSurfaceView
        )
        XCTAssertFalse(window2Surface.suppressAutoFocus)
        await waitFor("window 2 shell reaches its prompt") {
            let proc = fixture.rexCommand([
                "api", "call", "-s", sessionID, "com.superlogical.terminal.process",
                #"{"block_id":"\#(window2BlockID)"}"#,
            ])
            return proc.stdout.contains(#""cwd""#)
        }
        if testWindow.isKeyWindow {
            await waitFor("window 2 terminal takes first responder when window is key") {
                testWindow.firstResponder === window2Surface
            }
        } else {
            // A headless/background test window may not be key, which ensureFirstResponder
            // requires.
            testWindow.makeFirstResponder(window2Surface)
        }
        typeText("echo rex-pane-b\r", into: window2Surface, window: testWindow)
        await waitForViewportTextYielding("rex-pane-b", in: window2Surface)
        let capturedW2 = fixture.rexCommand(["capture", "-b", window2BlockID])
        XCTAssertEqual(capturedW2.status, 0, capturedW2.stderr)
        XCTAssertTrue(capturedW2.stdout.contains("rex-pane-b"), capturedW2.stdout)

        // (e) Clearing the OSC 7501 Program Status record in window 1 removes the badge live.
        let clearStatus = fixture.rexCommand([
            "send", "-s", sessionID, "-b", window1BlockID,
            "printf '\\033]7501;id=kwt:state=clear\\033\\\\'\n",
        ])
        XCTAssertEqual(clearStatus.status, 0, clearStatus.stderr)
        await waitFor("clearing OSC 7501 status removes badge from scene1") {
            attention1.attentionByEndpoint(in: scene1.snapshot)[endpointKey] == nil
        }

        // (c) Closing both windows keeps the session open in empty state, and
        // New Rex Window creates a working window.
        presentation.closeWindow(window2ID)
        await waitFor("closing window 2 leaves 1 window") {
            presentation.windows.count == 1
        }
        presentation.closeWindow(window1ID)
        await waitFor("closing last window enters empty session state") {
            presentation.hasReceivedView
                && presentation.windows.isEmpty
                && presentation.tree == nil
                && !presentation.isStopped
                && scene1.activeBackendTerminalSelection == selection
                && scene1.snapshot.host(id: hostID)?.backendTerminals
                .first(where: { $0.address == sessionID })?.detail == "0 windows"
        }

        presentation.newWindow()
        await waitFor("New Rex Window creates a working window from empty state") {
            guard presentation.windows.count == 1,
                  let blockID = presentation.tree?.paneIDs.first
            else { return false }
            return presentation.container.paneViews[blockID]?.content as? TerminalSurfaceView != nil
        }

        // (d) Killing the session while a second scene is open closes both scenes cleanly.
        scene2.startHerdrSessionDiscovery()
        await waitFor("scene2 discovers the Rex session") {
            scene2.snapshot.host(id: hostID)?.backendTerminals
                .contains(where: { $0.address == sessionID }) == true
        }
        try await scene2.openBackendTerminal(selection)
        await waitFor("scene2 Rex presentation is active") {
            scene2.shownRexWindow?.hasReceivedView == true
                && scene2.activeBackendTerminalSelection == selection
        }

        let killRequest = try await scene1.prepareRexSessionKill(selection)
        try await scene1.killRexSession(killRequest)

        await waitFor("killing Rex session closes both scenes and removes sidebar rows") {
            scene1.activeBackendTerminalSelection == nil
                && scene2.activeBackendTerminalSelection == nil
                && scene1.snapshot.host(id: hostID)?.backendTerminals
                .contains(where: { $0.address == sessionID }) == false
                && scene2.snapshot.host(id: hostID)?.backendTerminals
                .contains(where: { $0.address == sessionID }) == false
        }
        let postKillInventory = fixture.discoverTerminals()
        guard case let .available(remainingRows) = postKillInventory else {
            XCTFail("Expected running Rex inventory after kill, got \(postKillInventory)")
            return
        }
        XCTAssertFalse(
            remainingRows.contains(where: { $0.address == sessionID }),
            "Killed Rex session must no longer exist on the Rex server"
        )
    }

    // Retained across the entire test suite so ghostty_app_free is
    // never called while deferred ghostty_surface_free tasks are
    // still pending.
    private static var retainedRuntime: LibghosttyRuntime?
    private static var transientRuntimes: [LibghosttyRuntime] = []
    private var pasteboard: InMemoryTerminalPasteboard!
    private var surfaces: [TerminalSurfaceView] = []

    override func setUp() async throws {
        try await super.setUp()
        try skipUnlessLibghosttyReady()
        pasteboard = InMemoryTerminalPasteboard()
        TerminalPasteboardAccess.current = pasteboard
        LibghosttyRuntime.osc52ClipboardWriteDiagnosticObserver = nil
    }

    override func tearDown() async throws {
        for surface in surfaces {
            await surface.shutdown()
        }
        surfaces.removeAll()
        LibghosttyRuntime.osc52ClipboardWriteDiagnosticObserver = nil
        TerminalPasteboardAccess.reset()
        pasteboard = nil
        try await super.tearDown()
    }

    private func makeSurface(
        app: ghostty_app_t,
        configuration: TerminalSurfaceConfiguration,
        keyEventInterpreter: (([NSEvent]) -> Void)? = nil,
        textInputObserver: ((String) -> Void)? = nil,
        commandObserver: ((Selector) -> Void)? = nil
    ) -> TerminalSurfaceView {
        let surface = TerminalSurfaceView(
            app: app,
            configuration: configuration,
            keyEventInterpreter: keyEventInterpreter,
            textInputObserver: textInputObserver,
            commandObserver: commandObserver
        )
        surfaces.append(surface)
        return surface
    }

    private func requireAppHandle(
        from runtime: LibghosttyRuntime? = nil
    ) throws -> ghostty_app_t {
        let r = runtime ?? retainedRuntime()
        return try XCTUnwrap(
            r.unsafeAppHandle,
            "libghostty runtime app handle unavailable"
        )
    }

    private func makeExecutableScript(_ contents: String) -> URL {
        let scriptURL = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: false)
        try! contents.write(to: scriptURL, atomically: true, encoding: .utf8)
        try! FileManager.default.setAttributes(
            [.posixPermissions: 0o755],
            ofItemAtPath: scriptURL.path
        )
        return scriptURL
    }

    private func pythonCommand(_ arguments: String...) throws -> String {
        let executable = try XCTUnwrap(
            ProcessInfo.processInfo.environment["GHOSTHUB_TEST_PYTHON"],
            "Run terminal probes through tools/run_swift_tests.sh (make swift-test)."
        )
        // Python also uses argv[0] to locate its standard library. Let env
        // receive libghostty's login prefix and launch Python normally.
        return (["/usr/bin/env", executable] + arguments)
            .map(shellQuotedCommandArgument).joined(separator: " ")
    }

    func testExistingZellijSessionAttachesByExactName() async throws {
        guard let binary = ProcessInfo.processInfo.environment["GHOSTHUB_TEST_ZELLIJ"] else {
            throw XCTSkip("Run make test-zellij-attach with ZELLIJ_BINARY_PATH.")
        }
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: binary))
        // Zellij's macOS cache has no directory flag, so give the server a
        // scratch HOME as well as private config, data, logs, and sockets.
        let root = URL(fileURLWithPath: "/tmp/gz-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(
            at: root, withIntermediateDirectories: false,
            attributes: [.posixPermissions: 0o700]
        )
        defer { try? FileManager.default.removeItem(at: root) }
        for directory in ["home", "tmp", "sockets", "data"] {
            try FileManager.default.createDirectory(
                at: root.appendingPathComponent(directory),
                withIntermediateDirectories: false
            )
        }
        let shell = root.appendingPathComponent("shell")
        try """
        #!/bin/sh
        printf '\\n<session:%s>\\n' "$ZELLIJ_SESSION_NAME"
        printf '%s\\n' "$ZELLIJ_SESSION_NAME" >> "$HOME/shell-starts"
        export PS1='ready> '
        exec /bin/sh
        """.write(to: shell, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: shell.path)
        try "layout { pane; }\n".write(
            to: root.appendingPathComponent("test.kdl"), atomically: true, encoding: .utf8
        )
        try """
        default_shell "\(shell.path)"
        default_layout "\(root.path)/test.kdl"
        pane_frames false
        show_release_notes false
        show_startup_tips false
        show_setup_screen false
        """.write(to: root.appendingPathComponent("config.kdl"), atomically: true, encoding: .utf8)
        let executable = root.appendingPathComponent("zellij")
        let launch = [
            "/usr/bin/env", "-i", "HOME=\(root.path)/home", "PATH=/usr/bin:/bin",
            "TMPDIR=\(root.path)/tmp", "ZELLIJ_SOCKET_DIR=\(root.path)/sockets",
            "TERM=xterm-256color", "LANG=en_US.UTF-8", binary,
            "--config", "\(root.path)/config.kdl", "--data-dir", "\(root.path)/data",
        ].map(shellQuotedCommandArgument).joined(separator: " ")
        try "#!/bin/sh\nexec \(launch) \"$@\"\n".write(
            to: executable, atomically: true, encoding: .utf8
        )
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700],
            ofItemAtPath: executable.path
        )
        let names = ["review", "review 'two'"]
        defer {
            for name in names {
                let kill = Process()
                kill.executableURL = executable
                kill.arguments = ["kill-session", "--", name]
                try? kill.run()
                kill.waitUntilExit()
            }
        }
        for name in names {
            // Start outside the attachment path, as another terminal would.
            let command = [executable.path, "--session=\(name)"]
                .map(shellQuotedCommandArgument).joined(separator: " ")
            let view = makeSurface(
                app: try requireAppHandle(),
                configuration: .init(command: command)
            )
            let window = hostInWindow(view)
            // Establish server readiness independently of the creating
            // client's first paint; the attachment below must render it.
            let startsPath = root.appendingPathComponent("home/shell-starts")
            waitUntil(timeout: 10) {
                ((try? String(contentsOf: startsPath, encoding: .utf8)) ?? "")
                    .split(separator: "\n").contains(Substring(name))
            }
            XCTAssertTrue(((try? String(contentsOf: startsPath, encoding: .utf8)) ?? "")
                .split(separator: "\n").contains(Substring(name)))
            await view.shutdown()
            window.orderOut(nil)
        }
        // Two sessions, including an overlapping prefix and shell quotes,
        // distinguish exact-name attachment from chooser/first-session behavior.
        for name in names + [names[0]] {
            let command = try ZellijAttachmentInfo(sessionName: name, host: .local)
                .attachCommand(zellijPath: executable.path)
            let view = makeSurface(
                app: try requireAppHandle(),
                configuration: .init(command: command)
            )
            let window = hostInWindow(view)
            waitForViewportText("<session:\(name)>", in: view, timeout: 10)
            let text = readViewportText(from: view)
            XCTAssertTrue(text.contains("<session:\(name)>"), text)
            typeText("echo abcd\r", into: view, window: window)
            waitForViewportText("\nabcd", in: view)
            XCTAssertTrue(readViewportText(from: view).contains("\nabcd"))
            await view.shutdown()
            window.orderOut(nil)
        }
        let starts = try String(
            contentsOf: root.appendingPathComponent("home/shell-starts"),
            encoding: .utf8
        )
        XCTAssertEqual(
            starts,
            "review\nreview 'two'\n",
            "Detaching must preserve the original shells"
        )
    }

    private func makeRawInputProbeScript(readBytes: Int) -> URL {
        makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os
            import termios
            import tty
            import sys

            fd = sys.stdin.fileno()
            old = termios.tcgetattr(fd)
            print("<READY>", flush=True)
            try:
                tty.setraw(fd)
                data = os.read(fd, \(readBytes))
                print(f"<RAW:{data.hex()}>", flush=True)
            finally:
                termios.tcsetattr(fd, termios.TCSADRAIN, old)
            """
        )
    }

    private func makeBracketedPasteProbeScript(
        readBytes: Int
    ) -> URL {
        makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os
            import sys
            import termios
            import tty

            fd = sys.stdin.fileno()
            old = termios.tcgetattr(fd)
            os.write(sys.stdout.fileno(), b"\\x1b[?2004h")
            print("<READY>", flush=True)
            try:
                tty.setraw(fd)
                data = bytearray()
                while len(data) < \(readBytes):
                    chunk = os.read(fd, \(readBytes) - len(data))
                    if not chunk:
                        break
                    data.extend(chunk)
                print(f"<RAW:{data.hex()}>", flush=True)
            finally:
                termios.tcsetattr(fd, termios.TCSADRAIN, old)
                os.write(sys.stdout.fileno(), b"\\x1b[?2004l")
            """
        )
    }

    private func makeOSC52ReadProbeScript() -> URL {
        makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os
            import select
            import sys
            import termios
            import tty

            fd = sys.stdin.fileno()
            old = termios.tcgetattr(fd)
            print("<READY>", flush=True)
            try:
                tty.setraw(fd)
                os.write(sys.stdout.fileno(), b"\\x1b]52;c;?\\x07")
                readable, _, _ = select.select([fd], [], [], 3)
                data = os.read(fd, 256) if readable else b""
            finally:
                termios.tcsetattr(fd, termios.TCSADRAIN, old)
            print(f"<OSC52:{data.hex()}>", flush=True)
            """
        )
    }

    private func makeEnvironmentProbeScript(_ names: [String]) -> URL {
        let body = names.map { name in
            "print(\(name.debugDescription) + '=' + os.environ.get(\(name.debugDescription), ''))"
        }.joined(separator: "\n")

        return makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os
            \(body)
            """
        )
    }

    private func retainedRuntime() -> LibghosttyRuntime {
        if Self.retainedRuntime == nil {
            let (pipeline, _) = makeIsolatedSurfacePipeline()
            try! FileManager.default.createDirectory(
                at: pipeline.paths.configDirectory,
                withIntermediateDirectories: true
            )
            try! "shell = /bin/zsh\n".write(
                to: pipeline.paths.globalConfigFile,
                atomically: true,
                encoding: .utf8
            )
            Self.retainedRuntime = LibghosttyRuntime(pipeline: pipeline)
        }
        return Self.retainedRuntime!
    }

    private func runtimeWithTerminalConfig(
        _ contents: String,
        windowVsync: Bool = false
    ) throws -> LibghosttyRuntime {
        let (pipeline, _) = makeIsolatedSurfacePipeline(windowVsync: windowVsync)
        try FileManager.default.createDirectory(
            at: pipeline.paths.configDirectory,
            withIntermediateDirectories: true
        )
        try ("shell = /bin/zsh\n" + contents).write(
            to: pipeline.paths.globalConfigFile,
            atomically: true,
            encoding: .utf8
        )

        let runtime = LibghosttyRuntime(pipeline: pipeline)
        XCTAssertEqual(runtime.phase, .ready)
        Self.transientRuntimes.append(runtime)
        return runtime
    }

    private func runtimeWithClipboardReadsAllowed() throws -> LibghosttyRuntime {
        try runtimeWithTerminalConfig("clipboard-read = allow\n")
    }

    private func makeShellHome(
        rcFileName: String? = nil,
        rcContents: String? = nil
    ) -> URL {
        let homeDirectory = makeTemporaryDirectory()
        if let rcFileName, let rcContents {
            let rcFile = homeDirectory.appendingPathComponent(
                rcFileName, isDirectory: false
            )
            try! rcContents.write(
                to: rcFile, atomically: true, encoding: .utf8
            )
        }
        return homeDirectory
    }

    private func makeZshConfiguration(
        rcContents: String
    ) -> TerminalSurfaceConfiguration {
        let home = makeShellHome(
            rcFileName: ".zshrc", rcContents: rcContents
        )
        return TerminalSurfaceConfiguration(
            command: "/bin/zsh",
            environmentVariables: [
                "HOME": home.path,
                "ZDOTDIR": home.path,
            ]
        )
    }

    private func makeInteractiveBashConfiguration() -> TerminalSurfaceConfiguration {
        let home = makeShellHome()
        return TerminalSurfaceConfiguration(
            environmentVariables: [
                "HOME": home.path,
                "ZDOTDIR": home.path,
            ],
            initialInput:
            "exec env HOME='\(home.path)' "
                + "PS1='PROMPT> ' "
                + "BASH_SILENCE_DEPRECATION_WARNING=1 "
                + "/bin/bash --noprofile --norc -i\n"
        )
    }

    private func makeInteractiveEmacsZshConfiguration() -> TerminalSurfaceConfiguration {
        makeZshConfiguration(rcContents: """
        bindkey -e
        PROMPT='PROMPT> '
        RPROMPT=''
        """)
    }

    private func makeDefaultLocalZshConfiguration() -> TerminalSurfaceConfiguration {
        makeZshConfiguration(rcContents: """
        print -r -- "<ZSHRC_LOADED>"
        PROMPT='PROMPT> '
        RPROMPT=''
        """)
    }

    private func makeKeyEvent(
        characters: String,
        charactersIgnoringModifiers: String,
        modifiers: NSEvent.ModifierFlags,
        keyCode: UInt16,
        windowNumber: Int = 0,
        isARepeat: Bool = false
    ) -> NSEvent {
        NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: modifiers,
            timestamp: 1,
            windowNumber: windowNumber,
            context: nil,
            characters: characters,
            charactersIgnoringModifiers: charactersIgnoringModifiers,
            isARepeat: isARepeat,
            keyCode: keyCode
        )!
    }

    private func makeKeyUpEvent(
        characters: String,
        charactersIgnoringModifiers: String,
        modifiers: NSEvent.ModifierFlags,
        keyCode: UInt16,
        windowNumber: Int = 0
    ) -> NSEvent {
        NSEvent.keyEvent(
            with: .keyUp,
            location: .zero,
            modifierFlags: modifiers,
            timestamp: 1,
            windowNumber: windowNumber,
            context: nil,
            characters: characters,
            charactersIgnoringModifiers: charactersIgnoringModifiers,
            isARepeat: false,
            keyCode: keyCode
        )!
    }

    private func makeLeftMouseDownEvent(
        windowNumber: Int,
        location: NSPoint = NSPoint(x: 40, y: 40)
    ) -> NSEvent {
        NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: location,
            modifierFlags: [],
            timestamp: 1,
            windowNumber: windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1
        )!
    }

    private func makeTestWindow(
        contentView: NSView,
        size: CGSize = CGSize(width: 960, height: 640),
        settleDelay: TimeInterval = 0.25,
        requiresActiveApplication: Bool = false
    ) -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentView = contentView
        if requiresActiveApplication {
            NSApplication.shared.setActivationPolicy(.regular)
            NSApplication.shared.unhide(nil)
            window.orderFrontRegardless()
        }
        window.makeKeyAndOrderFront(nil)
        if requiresActiveApplication {
            NSRunningApplication.current.activate(
                options: [.activateAllWindows]
            )
        }
        window.displayIfNeeded()
        waitUntil(timeout: 1.0) { window.isKeyWindow }
        RunLoop.main.run(
            until: Date().addingTimeInterval(settleDelay)
        )
        return window
    }

    private func hostInWindow(
        _ view: TerminalSurfaceView,
        size: CGSize = CGSize(width: 960, height: 640),
        requiresActiveApplication: Bool = false
    ) -> NSWindow {
        let window = makeTestWindow(
            contentView: view,
            size: size,
            settleDelay: 0.1,
            requiresActiveApplication: requiresActiveApplication
        )
        window.makeFirstResponder(view)
        view.focusDidChange(true)
        view.sizeDidChange(size)
        return window
    }

    private func hostSwiftUIWindow<Content: View>(
        rootView: Content,
        size: CGSize = CGSize(width: 960, height: 640)
    ) -> NSWindow {
        makeTestWindow(
            contentView: NSHostingView(rootView: rootView),
            size: size
        )
    }

    private func hostInSwiftUIWindow(
        _ view: TerminalSurfaceView,
        size: CGSize = CGSize(width: 960, height: 640)
    ) -> NSWindow {
        let window = hostSwiftUIWindow(
            rootView: TerminalSurfaceSwiftUIView(surfaceView: view),
            size: size
        )
        window.makeFirstResponder(view)
        view.focusDidChange(true)
        return window
    }

    private func hostInWorkspaceWindow(
        size: CGSize = CGSize(width: 960, height: 640),
        tmuxContentBuilder: @escaping () -> AnyView?
    ) -> NSWindow {
        let bootstrap = WorkspaceBootstrap.preview()
        var snapshot = bootstrap.snapshot
        let selectedWorktreeID = bootstrap.selection.selectedWorktreeID
        if let selectedWorktreeID,
           let index = snapshot.worktrees.firstIndex(
               where: { $0.id == selectedWorktreeID }
           ) {
            snapshot.worktrees[index].tmuxSessionName = "test-session"
        }
        var selection = bootstrap.selection
        var columnVisibility = NavigationSplitViewVisibility.all
        var isCommandPalettePresented = false
        let activeTmuxSession = WorkspaceSidebarModel
            .tmuxSessionSelection(
                for: selection,
                in: snapshot
            )

        let rootView = RootView(
            display: WorkspaceDisplayState(
                snapshot: snapshot,
                activeTmuxSession: activeTmuxSession
            ),
            content: ContentBuilders(
                tmuxSessionContentBuilder: { _, _, _, _ in
                    tmuxContentBuilder()
                }
            ),
            selection: Binding(
                get: { selection },
                set: { selection = $0 }
            ),
            columnVisibility: Binding(
                get: { columnVisibility },
                set: { columnVisibility = $0 }
            ),
            isCommandPalettePresented: Binding(
                get: { isCommandPalettePresented },
                set: { isCommandPalettePresented = $0 }
            )
        )

        return makeTestWindow(
            contentView: NSHostingView(rootView: rootView),
            size: size,
            settleDelay: 0.5
        )
    }

    private func hostInGhosthubWorkspaceWindow(
        _ view: TerminalSurfaceView,
        size: CGSize = CGSize(width: 960, height: 640)
    ) -> NSWindow {
        let window = hostInWorkspaceWindow(
            size: size,
            tmuxContentBuilder: {
                return AnyView(TerminalSurfaceSwiftUIView(surfaceView: view))
            }
        )
        window.makeFirstResponder(view)
        view.focusDidChange(true)
        return window
    }

    private func descendantViews(
        in rootView: NSView?
    ) -> [NSView] {
        guard let rootView else { return [] }

        var result: [NSView] = [rootView]
        for subview in rootView.subviews {
            result.append(contentsOf: descendantViews(in: subview))
        }
        return result
    }

    private func sendText(
        _ text: String,
        to view: TerminalSurfaceView
    ) {
        guard let surface = view.surfaceHandle else {
            XCTFail("Expected surface handle")
            return
        }

        let length = text.utf8CString.count - 1
        text.withCString { pointer in
            ghostty_surface_text(surface, pointer, UInt(length))
        }
    }

    private func typeText(
        _ text: String,
        into view: TerminalSurfaceView,
        window: NSWindow? = nil
    ) {
        for scalar in text.unicodeScalars {
            let value = String(scalar)
            let keyCode: UInt16
            switch value {
            case "a": keyCode = 0
            case "b": keyCode = 11
            case "c": keyCode = 8
            case "d": keyCode = 2
            case "e": keyCode = 14
            case "h": keyCode = 4
            case "i": keyCode = 34
            case "n": keyCode = 45
            case "o": keyCode = 31
            case "p": keyCode = 35
            case "r": keyCode = 15
            case "t": keyCode = 17
            case "u": keyCode = 32
            case "x": keyCode = 7
            case "X": keyCode = 7
            case " ": keyCode = 49
            case "-": keyCode = 27
            case "\r": keyCode = 36
            default:
                sendText(value, to: view)
                continue
            }

            let event = makeKeyEvent(
                characters: value,
                charactersIgnoringModifiers: value.lowercased(),
                modifiers: value == "X" ? [.shift] : [],
                keyCode: keyCode,
                windowNumber: window?.windowNumber ?? 0
            )
            if let window {
                window.sendEvent(event)
            } else {
                view.keyDown(with: event)
            }
        }
    }

    private func readViewportText(
        from view: TerminalSurfaceView
    ) -> String {
        guard let surface = view.surfaceHandle else {
            return ""
        }

        var text = ghostty_text_s()
        let selection = ghostty_selection_s(
            top_left: ghostty_point_s(
                tag: GHOSTTY_POINT_VIEWPORT,
                coord: GHOSTTY_POINT_COORD_TOP_LEFT,
                x: 0,
                y: 0
            ),
            bottom_right: ghostty_point_s(
                tag: GHOSTTY_POINT_VIEWPORT,
                coord: GHOSTTY_POINT_COORD_BOTTOM_RIGHT,
                x: 0,
                y: 0
            ),
            rectangle: false
        )
        guard ghostty_surface_read_text(surface, selection, &text) else {
            return ""
        }
        defer { ghostty_surface_free_text(surface, &text) }
        return String(cString: text.text)
    }

    private func waitUntil(
        timeout: TimeInterval = 5.0,
        condition: @escaping () -> Bool
    ) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            if condition() {
                return
            }
        }
    }

    private func waitForViewportText(
        _ expected: String,
        in view: TerminalSurfaceView,
        timeout: TimeInterval = 5.0
    ) {
        waitUntil(timeout: timeout) {
            self.readViewportText(from: view).contains(expected)
        }
    }

    /// Waits by suspending the main actor instead of spinning the run loop.
    /// libghostty's IO thread stops when its 64-message app mailbox is full,
    /// and only `ghostty_app_tick` on the main queue drains it. A spinning
    /// `RunLoop` inside a main-actor job never runs those ticks, so output
    /// with many app messages, such as Rex's 256-color palette, would stall.
    private func waitForViewportTextYielding(
        _ expected: String,
        in view: TerminalSurfaceView,
        timeout: Duration = .seconds(20),
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        let deadline = ContinuousClock.now + timeout
        while !readViewportText(from: view).contains(expected), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertTrue(
            readViewportText(from: view).contains(expected),
            "Timed out waiting for \(expected) in the viewport",
            file: file, line: line
        )
    }

    private enum HostMode {
        case appKit
        case swiftUI
    }

    private enum EventRoute {
        case window
        case application
    }

    private func hostWindow(
        for view: TerminalSurfaceView,
        mode: HostMode,
        size: CGSize = CGSize(width: 960, height: 640)
    ) -> NSWindow {
        switch mode {
        case .appKit:
            return hostInWindow(view, size: size)
        case .swiftUI:
            return hostInSwiftUIWindow(view, size: size)
        }
    }

    private func interactiveChordTextMatches(
        in view: TerminalSurfaceView,
        successText: String,
        commandNotFoundText: String
    ) -> Bool {
        let contents = readViewportText(from: view)
        return contents.contains(successText)
            || contents.contains(commandNotFoundText)
    }

    private func dispatch(
        _ event: NSEvent,
        to window: NSWindow,
        route: EventRoute
    ) {
        switch route {
        case .window:
            window.sendEvent(event)
        case .application:
            NSApplication.shared.sendEvent(event)
        }
    }

    private func settleInputPipeline() {
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    }

    private func waitForProbeReady(in view: TerminalSurfaceView) {
        waitForViewportText("<READY>", in: view, timeout: 5.0)
    }

    @MainActor
    private final class ObserverHarness {
        private let storage = Storage()
        let view: TerminalSurfaceView

        var inserted: [String] { storage.inserted }
        var commands: [String] { storage.commands }

        init(
            appHandle: ghostty_app_t,
            owner: TerminalSurfaceViewInputTests
        ) {
            let s = storage
            view = owner.makeSurface(
                app: appHandle,
                configuration: TerminalSurfaceConfiguration(),
                textInputObserver: { s.inserted.append($0) },
                commandObserver: {
                    s.commands.append(NSStringFromSelector($0))
                }
            )
        }

        private final class Storage {
            var inserted: [String] = []
            var commands: [String] = []
        }
    }

    private func assertPTYReceives(
        readBytes: Int,
        characters: String,
        charactersIgnoringModifiers: String,
        modifiers: NSEvent.ModifierFlags,
        keyCode: UInt16,
        route: EventRoute = .window,
        expectedRaw: String,
        message: String,
        hostBuilder: (TerminalSurfaceView, CGSize) -> NSWindow
    ) throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: readBytes)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        let window = hostBuilder(view, CGSize(width: 800, height: 600))
        waitUntil(timeout: 5.0) { view.error == nil }
        if view.window !== window {
            waitUntil(timeout: 2.0) { view.window === window }
        }
        waitForProbeReady(in: view)

        dispatch(
            makeKeyEvent(
                characters: characters,
                charactersIgnoringModifiers: charactersIgnoringModifiers,
                modifiers: modifiers,
                keyCode: keyCode,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: route
        )
        waitForViewportText("<RAW:\(expectedRaw)>", in: view)

        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains("<RAW:\(expectedRaw)>"),
            "\(message). Contents: \(contents)"
        )
    }

    private func withTemporaryEnvironment<T>(
        _ overrides: [String: String?],
        body: () throws -> T
    ) rethrows -> T {
        var originalValues: [String: String?] = [:]
        for key in overrides.keys {
            if let value = getenv(key) {
                originalValues[key] = String(cString: value)
            } else {
                originalValues[key] = nil
            }
        }

        for (key, value) in overrides {
            if let value {
                setenv(key, value, 1)
            } else {
                unsetenv(key)
            }
        }

        defer {
            for (key, value) in originalValues {
                if let value {
                    setenv(key, value, 1)
                } else {
                    unsetenv(key)
                }
            }
        }

        return try body()
    }

    func testControlChordUsesInterpretKeyEventsOnSurfaceView() throws {
        let appHandle = try requireAppHandle()

        var interpretedEvents = 0
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(),
            keyEventInterpreter: { _ in interpretedEvents += 1 }
        )
        let window = hostInWindow(view)

        let event = makeKeyEvent(
            characters: "\u{1}",
            charactersIgnoringModifiers: "a",
            modifiers: [.control],
            keyCode: 0,
            windowNumber: window.windowNumber
        )

        window.sendEvent(event)

        XCTAssertEqual(
            interpretedEvents,
            1,
            "libghostty should use the standard AppKit translation path for control chords"
        )
    }

    func testPlainCharacterStillUsesInterpretKeyEventsOnSurfaceView() throws {
        let appHandle = try requireAppHandle()

        var interpretedEvents = 0
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(),
            keyEventInterpreter: { _ in interpretedEvents += 1 }
        )
        _ = hostInWindow(view)

        let event = makeKeyEvent(
            characters: "a",
            charactersIgnoringModifiers: "a",
            modifiers: [],
            keyCode: 0
        )

        view.keyDown(with: event)

        XCTAssertEqual(
            interpretedEvents,
            1,
            "Plain text input should continue to use AppKit text interpretation"
        )
    }

    func testControlChordsMapToAppKitCommandSelectors() throws {
        let appHandle = try requireAppHandle()
        let harness = ObserverHarness(appHandle: appHandle, owner: self)
        let window = hostInWindow(harness.view)

        for event in [
            makeKeyEvent(
                characters: "\u{1}",
                charactersIgnoringModifiers: "a",
                modifiers: [.control],
                keyCode: 0,
                windowNumber: window.windowNumber
            ),
            makeKeyEvent(
                characters: "\u{5}",
                charactersIgnoringModifiers: "e",
                modifiers: [.control],
                keyCode: 14,
                windowNumber: window.windowNumber
            ),
        ] {
            window.sendEvent(event)
        }

        XCTAssertEqual(harness.inserted, [])
        XCTAssertEqual(
            harness.commands,
            ["moveToBeginningOfParagraph:", "moveToEndOfParagraph:"],
            "Control chords should still map through AppKit's text interpretation selectors."
        )
    }

    func testReservedAppShortcutBypassesTerminalDispatchState() throws {
        let appHandle = try requireAppHandle()
        let harness = ObserverHarness(appHandle: appHandle, owner: self)
        let window = hostInWindow(harness.view)

        let event = makeKeyEvent(
            characters: "q",
            charactersIgnoringModifiers: "q",
            modifiers: [.command],
            keyCode: 12,
            windowNumber: window.windowNumber
        )

        XCTAssertFalse(
            harness.view.performKeyEquivalent(with: event),
            "Reserved app shortcuts must bypass terminal redispatch so the app menu can handle them."
        )
        XCTAssertEqual(harness.inserted, [])
        XCTAssertEqual(harness.commands, [])
    }

    func testMenuOwnedSidebarReleaseStopsBeforeTerminalDispatch() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let shortcuts = try ApplicationShortcutCatalog.resolve(overrides: [
            .toggleSidebar: .binding(
                try ApplicationKeyBinding(parsing: "ctrl+b")
            ),
        ])
        view.applicationShortcutsProvider = { shortcuts }
        let first = ShortcutMonitor(
            shortcuts: { shortcuts },
            perform: { _ in true }
        )
        let second = ShortcutMonitor(
            shortcuts: { shortcuts },
            perform: { _ in true }
        )
        let keyDown = makeKeyEvent(
            characters: "\u{2}",
            charactersIgnoringModifiers: "b",
            modifiers: [.control],
            keyCode: 11
        )
        let keyUp = makeKeyUpEvent(
            characters: "b",
            charactersIgnoringModifiers: "b",
            modifiers: [.control],
            keyCode: 11
        )

        let menuEvent = first.processForTesting(keyDown)
            .flatMap { second.processForTesting($0) }
        XCTAssertNotNil(menuEvent)

        let terminalEvent = first.processForTesting(keyUp)
            .flatMap { second.processForTesting($0) }
        XCTAssertNil(
            terminalEvent,
            "The menu-owned release must stop before the terminal or libghostty can observe it."
        )
    }

    func testTmuxSplitShortcutsReachAttachedClientHandler() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        var shortcuts: [TerminalPaneSplitShortcut] = []
        view.paneSplitShortcutHandler = { shortcuts.append($0) }

        for event in [
            makeKeyEvent(
                characters: "d",
                charactersIgnoringModifiers: "d",
                modifiers: .command,
                keyCode: 2,
                windowNumber: 0
            ),
            makeKeyEvent(
                characters: "D",
                charactersIgnoringModifiers: "d",
                modifiers: [.command, .shift],
                keyCode: 2,
                windowNumber: 0
            ),
        ] {
            XCTAssertTrue(view.handlePaneSplitShortcutForTesting(event))
        }

        XCTAssertEqual(shortcuts, [.right, .down])
    }

    func testKeyEquivalentFocusRecoverySkipsSuppressedSurface() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        // Reports itself key, so the test does not depend on taking the
        // user's active application.
        final class KeyWindow: NSWindow {
            override var isKeyWindow: Bool { true }
        }
        let window = KeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 400),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.contentView = view
        defer { window.contentView = nil }
        let paste = makeKeyEvent(
            characters: "v",
            charactersIgnoringModifiers: "v",
            modifiers: .command,
            keyCode: 9,
            windowNumber: window.windowNumber
        )

        // A pane the user moved away from gave up focus.
        view.suppressAutoFocus = true
        window.makeFirstResponder(nil)
        _ = view.performKeyEquivalent(with: paste)
        XCTAssertFalse(window.firstResponder === view)

        view.suppressAutoFocus = false
        _ = view.performKeyEquivalent(with: paste)
        XCTAssertTrue(window.firstResponder === view)
    }

    func testTmuxSplitShortcutRepeatIsConsumedWithoutSplitting() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        var shortcuts: [TerminalPaneSplitShortcut] = []
        view.paneSplitShortcutHandler = { shortcuts.append($0) }
        let event = makeKeyEvent(
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: .command,
            keyCode: 2,
            isARepeat: true
        )

        XCTAssertTrue(view.handlePaneSplitShortcutForTesting(event))
        XCTAssertEqual(shortcuts, [])
    }

    func testTmuxSplitShortcutConsumesKeyUpAfterCommandRelease() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        view.paneSplitShortcutHandler = { _ in }
        let keyDown = makeKeyEvent(
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: .command,
            keyCode: 2
        )
        let keyUp = makeKeyUpEvent(
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: [],
            keyCode: 2
        )

        XCTAssertTrue(view.handlePaneSplitShortcutForTesting(keyDown))
        XCTAssertNil(view.processLocalEventForTesting(keyUp))
    }

    func testCommandShiftBracketsAreReservedForTabNavigation() throws {
        let appHandle = try requireAppHandle()
        let harness = ObserverHarness(appHandle: appHandle, owner: self)
        let window = hostInWindow(harness.view)

        // Cmd-Shift-] (keyCode 30)
        let nextTabEvent = makeKeyEvent(
            characters: "}",
            charactersIgnoringModifiers: "]",
            modifiers: [.command, .shift],
            keyCode: 30,
            windowNumber: window.windowNumber
        )
        XCTAssertFalse(
            harness.view.performKeyEquivalent(with: nextTabEvent),
            "Cmd-Shift-] should be reserved for app tab navigation."
        )
        // Also verify the local event monitor passes it through
        let localResult = harness.view.processLocalEventForTesting(
            nextTabEvent
        )
        XCTAssertNotNil(
            localResult,
            "Cmd-Shift-] must not be consumed by localEventKeyDown."
        )

        // Cmd-Shift-[ (keyCode 33)
        let prevTabEvent = makeKeyEvent(
            characters: "{",
            charactersIgnoringModifiers: "[",
            modifiers: [.command, .shift],
            keyCode: 33,
            windowNumber: window.windowNumber
        )
        XCTAssertFalse(
            harness.view.performKeyEquivalent(with: prevTabEvent),
            "Cmd-Shift-[ should be reserved for app tab navigation."
        )
        let localResult2 = harness.view.processLocalEventForTesting(
            prevTabEvent
        )
        XCTAssertNotNil(
            localResult2,
            "Cmd-Shift-[ must not be consumed by localEventKeyDown."
        )
    }

    func testTerminalYieldsKeyboardFocusWhenSheetIsAttached() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view, requiresActiveApplication: true)
        waitUntil(timeout: 2.0) {
            view.window === window
                && view.focused
                && window.isKeyWindow
        }
        guard window.isKeyWindow else {
            throw XCTSkip(
                "Test requires window server"
                    + " - skipping in headless environment"
            )
        }

        let event = makeKeyEvent(
            characters: "c",
            charactersIgnoringModifiers: "c",
            modifiers: [.command],
            keyCode: 8,
            windowNumber: window.windowNumber
        )

        // With no sheet, the event should be consumed by the terminal
        let resultWithoutSheet = view.processLocalEventForTesting(event)
        XCTAssertNil(
            resultWithoutSheet,
            "Cmd-C should be consumed when no sheet is present."
        )

        // Attach a sheet with a text field as first responder
        let sheet = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: 200),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        let textField = NSTextField(
            frame: NSRect(x: 10, y: 10, width: 280, height: 24)
        )
        sheet.contentView?.addSubview(textField)
        window.beginSheet(sheet)

        // Wait for the sheet to fully attach before checking focus
        waitUntil(timeout: 2.0) {
            window.attachedSheet === sheet
        }
        XCTAssertTrue(
            sheet.makeFirstResponder(textField),
            "Text field should accept first responder in the sheet."
        )

        let resultWithSheet = view.processLocalEventForTesting(event)
        XCTAssertNotNil(
            resultWithSheet,
            "Cmd-C should pass through when a sheet is attached."
        )

        // After dismissing the sheet, terminal should reclaim focus
        window.endSheet(sheet)
        window.makeKeyAndOrderFront(nil)
        waitUntil(timeout: 2.0) {
            window.isKeyWindow && window.attachedSheet == nil
        }

        let resultAfterDismiss = view.processLocalEventForTesting(event)
        XCTAssertNil(
            resultAfterDismiss,
            "Cmd-C should be consumed again after sheet is dismissed."
        )
    }

    func testCommandPlusUsesSessionFontZoomHandler() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        waitUntil(timeout: 2.0) {
            view.window === window && view.focused
        }
        var handledCommands: [TerminalFontZoomCommand] = []
        view.fontZoomShortcutHandler = { command in
            handledCommands.append(command)
            return true
        }

        let event = makeKeyEvent(
            characters: "+",
            charactersIgnoringModifiers: "=",
            modifiers: [.command, .shift],
            keyCode: 24,
            windowNumber: window.windowNumber
        )

        XCTAssertTrue(
            view.handleFontZoomShortcutForTesting(event),
            "Cmd-+ should map to Ghosthub's runtime zoom command."
        )
        XCTAssertEqual(handledCommands, [.increase])
    }

    func testOptionDObservedAppKitCallbacksDoNotInvokeCommands() throws {
        let appHandle = try requireAppHandle()
        let harness = ObserverHarness(appHandle: appHandle, owner: self)
        let window = hostInWindow(harness.view)

        let event = makeKeyEvent(
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: [.option],
            keyCode: 2,
            windowNumber: window.windowNumber
        )

        window.sendEvent(event)

        XCTAssertLessThanOrEqual(harness.inserted.count, 1)
        XCTAssertTrue(
            harness.inserted.allSatisfy { $0 == "d" },
            "Option-modified printable keys should not surface unexpected AppKit text when the PTY path is handling Meta-D."
        )
        XCTAssertEqual(harness.commands, [])
    }

    func testSwiftUIWrapperKeepsTerminalFocusedForControlChords() throws {
        let appHandle = try requireAppHandle()

        var interpretedEvents = 0
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(),
            keyEventInterpreter: { _ in interpretedEvents += 1 }
        )
        let window = hostInSwiftUIWindow(view)

        waitUntil(timeout: 2.0) {
            view.window === window && view.focused
        }
        XCTAssertTrue(
            view.focused,
            "SwiftUI hosting should preserve the terminal's AppKit focus state"
        )

        let event = makeKeyEvent(
            characters: "\u{1}",
            charactersIgnoringModifiers: "a",
            modifiers: [.control],
            keyCode: 0,
            windowNumber: window.windowNumber
        )

        window.sendEvent(event)

        XCTAssertEqual(
            interpretedEvents,
            1,
            "Control chords should still use AppKit translation when the terminal is hosted in SwiftUI"
        )
    }

    func testApplicationDispatchedMouseDownNotifiesPrimaryInteractionExactlyOnce() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view, requiresActiveApplication: true)
        guard window.isKeyWindow else {
            throw XCTSkip(
                "Test requires window server - skipping in headless environment"
            )
        }

        var interactions = 0
        var focusedTransitions = 0
        view.onPrimaryInteraction = { interactions += 1 }
        view.onFocusChange = { focused in
            if focused {
                focusedTransitions += 1
            }
        }

        window.makeFirstResponder(nil)
        view.focusDidChange(false)
        settleInputPipeline()

        dispatch(
            makeLeftMouseDownEvent(windowNumber: window.windowNumber),
            to: window,
            route: .application
        )

        XCTAssertEqual(
            interactions,
            1,
            "A real application-dispatched click should notify pane activation exactly once."
        )
        XCTAssertEqual(
            focusedTransitions,
            1,
            "An unfocused pane click should repair focus state exactly once."
        )
    }

    func testClickOnOverlappingTerminalsReachesOnlyTheFrontOne() throws {
        let appHandle = try requireAppHandle()
        let back = makeSurface(app: appHandle, configuration: TerminalSurfaceConfiguration())
        let front = makeSurface(app: appHandle, configuration: TerminalSurfaceConfiguration())
        let container = NSView(frame: NSRect(x: 0, y: 0, width: 960, height: 640))
        back.frame = container.bounds
        front.frame = NSRect(x: 0, y: 0, width: 300, height: 300)
        container.addSubview(back)
        container.addSubview(front)
        let window = makeTestWindow(contentView: container, settleDelay: 0.1)
        window.makeFirstResponder(nil)
        var backInteractions = 0
        var frontInteractions = 0
        back.onPrimaryInteraction = { backInteractions += 1 }
        front.onPrimaryInteraction = { frontInteractions += 1 }

        dispatch(
            makeLeftMouseDownEvent(windowNumber: window.windowNumber),
            to: window,
            route: .application
        )
        XCTAssertEqual(frontInteractions, 1)
        XCTAssertEqual(backInteractions, 0, "A covered terminal must not claim the click.")

        dispatch(
            makeLeftMouseDownEvent(
                windowNumber: window.windowNumber, location: NSPoint(x: 600, y: 400)
            ),
            to: window,
            route: .application
        )
        XCTAssertEqual(backInteractions, 1)
        XCTAssertEqual(frontInteractions, 1)
    }

    func testRemovingOlderPaneObserverDoesNotClearNewerPaneObserver() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)

        let oldID = UUID()
        let newID = UUID()
        var oldInteractions = 0
        var newInteractions = 0

        view.registerPaneFocusObserver(
            id: oldID,
            onFocusChange: { _ in },
            onPrimaryInteraction: { oldInteractions += 1 }
        )
        view.registerPaneFocusObserver(
            id: newID,
            onFocusChange: { _ in },
            onPrimaryInteraction: { newInteractions += 1 }
        )

        view.unregisterPaneFocusObserver(id: oldID)
        dispatch(
            makeLeftMouseDownEvent(windowNumber: window.windowNumber),
            to: window,
            route: .application
        )

        XCTAssertEqual(oldInteractions, 0)
        XCTAssertEqual(
            newInteractions,
            1,
            "Removing an older pane observer must not clear a newer binding for the same surface."
        )
    }

    func testPaneCloseObserversReceiveCloseRequests() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        _ = hostInWindow(view)
        let observerID = UUID()
        var closeRequests = 0

        view.registerPaneCloseRequestObserver(
            id: observerID,
            onCloseRequest: { closeRequests += 1 }
        )

        view.notifyCloseRequestForTesting()

        XCTAssertEqual(
            closeRequests,
            1,
            "Pane close observers should be notified when the terminal requests a pane close."
        )
    }

    func testSurfaceClosedErrorNotifiesSurfaceCloseObserver() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let observerID = UUID()
        var reportedProcessAlive: Bool?

        view.registerSurfaceCloseObserver(
            id: observerID,
            onSurfaceClosed: { reportedProcessAlive = $0 }
        )
        view.error = TerminalSurfaceError.surfaceClosed(processAlive: false)

        XCTAssertEqual(
            reportedProcessAlive,
            false,
            "Surface close observers should be notified when libghostty closes a shell surface."
        )
    }

    func testClosingSurfaceCapturesSuccessfulChildExitCode() throws {
        let runtime = try runtimeWithTerminalConfig(
            "abnormal-command-exit-runtime = 0\n"
        )
        let appHandle = try requireAppHandle(from: runtime)
        let home = makeShellHome()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                environmentVariables: [
                    "HOME": home.path,
                    "SHELL": "/bin/zsh",
                    "ZDOTDIR": home.path,
                ],
                initialInput: "exec /bin/sh -c 'sleep 1; exit 0'\n"
            )
        )
        let window = hostInWindow(view)
        var reportedProcessAlive: Bool?
        view.registerSurfaceCloseObserver(id: UUID()) {
            reportedProcessAlive = $0
        }

        waitUntil(timeout: 10.0) {
            view.surfaceHandle.map(ghostty_surface_process_exited) == true
        }
        let surface = try XCTUnwrap(view.surfaceHandle)
        XCTAssertTrue(ghostty_surface_process_exited(surface))

        // The action callback also reports this status. Clear it so the
        // assertion below proves the close callback obtains the code from
        // libghostty's durable process-exit state instead.
        view.childExitCode = nil
        ghostty_surface_request_close(surface)

        waitUntil(timeout: 2.0) { reportedProcessAlive != nil }
        withExtendedLifetime(window) {}

        XCTAssertNotNil(reportedProcessAlive)
        XCTAssertEqual(reportedProcessAlive, false)
        XCTAssertEqual(
            view.childExitCode,
            0,
            "A normal status-zero close should carry its exit code through libghostty's close callback."
        )
    }

    /// Report-only: key dispatch to PTY echo and rendered layer contents.
    /// This does not measure compositor presentation or physical display latency.
    func testInputLatencyBenchmark() async throws {
        guard ProcessInfo.processInfo.environment["GHOSTHUB_BENCHMARK_INPUT"] == "1" else {
            throw XCTSkip("Run make benchmark-input in a macOS desktop session.")
        }
        defer { fflush(nil) } // The GUI launcher remains alive until its controller stops it.
        defer { _ = RenderWorkCounters.endRecording() }

        @MainActor
        final class Inventory: ObservableObject {
            @Published var snapshot: WorkspaceSnapshot {
                didSet { revision &+= 1 }
            }
            private(set) var revision: UInt64 = 0
            let sectionCache = WorkspaceSidebarSectionCache()

            init(snapshot: WorkspaceSnapshot) {
                self.snapshot = snapshot
            }
        }

        struct InputRoot: View {
            @ObservedObject var inventory: Inventory
            let activeSession: WorkspaceTmuxSessionSelection
            let surface: TerminalSurfaceView
            let settings: SettingsStore
            let sidebarVisible: Bool

            var body: some View {
                RootView(
                    display: WorkspaceDisplayState(
                        snapshot: inventory.snapshot,
                        sidebarSectionCache: inventory.sectionCache,
                        sidebarSnapshotRevision: inventory.revision,
                        activeTmuxSession: activeSession
                    ),
                    content: ContentBuilders(tmuxSessionContentBuilder: { _, _, _, _ in
                        AnyView(TerminalSurfaceSwiftUIView(surfaceView: surface))
                    }),
                    settingsStore: settings,
                    selection: .constant(WorkspaceSelection(selectedHostID: activeSession.hostID)),
                    columnVisibility: .constant(sidebarVisible ? .all : .detailOnly),
                    isCommandPalettePresented: .constant(false)
                )
            }
        }

        let probe = makeExecutableScript("""
        import os, sys, termios, tty
        fd = sys.stdin.fileno()
        old = termios.tcgetattr(fd)
        try:
            tty.setraw(fd)
            print("\\x1b[3;1H\\x1b[48;2;0;0;0m \\x1b[0m\\x1b[1;1H<READY>", end="", flush=True)
            count = 0
            while True:
                data = os.read(fd, 1)
                if not data:
                    break
                color = 255 if count % 2 == 0 else 0
                print(f"\\x1b[3;1H\\x1b[48;2;{color};{color};{color}m \\x1b[0m\\x1b[1;1H<ECHO:{count}:{data.hex()}>", end="", flush=True)
                count += 1
        finally:
            termios.tcsetattr(fd, termios.TCSADRAIN, old)
        """)
        defer { try? FileManager.default.removeItem(at: probe) }
        let probeCommand = try pythonCommand(probe.path)
        let tmuxPath = try XCTUnwrap(ProcessInfo.processInfo.environment["PATH"]?
            .split(separator: ":")
            .map { String($0) + "/tmux" }
            .first { FileManager.default.isExecutableFile(atPath: $0) })
        let server = try TestTmuxServer(
            tmuxPath: tmuxPath,
            socket: .runOwned(purpose: "input-latency")
        )
        defer { server.stop() }
        let suite = testDefaultsSuite()
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let (pipeline, configRoot) = makeIsolatedPipeline()
        defer { try? FileManager.default.removeItem(at: configRoot) }
        let settings = SettingsStore(configPipeline: pipeline, userDefaults: defaults)
        settings.setSessionPreviewMode(.off)
        let otherWindow = makeTestWindow(contentView: NSView(), requiresActiveApplication: true)
        defer { otherWindow.orderOut(nil) }
        // Production installs one application shortcut monitor per scene.
        var shortcutLookups = 0
        let shortcutMonitors = (0 ..< 2).map { _ in
            ShortcutMonitor(
                shortcuts: {
                    shortcutLookups += 1
                    return ApplicationShortcutCatalog.compiledDefaults
                },
                perform: { _ in false }
            )
        }
        shortcutMonitors.forEach { $0.install() }
        defer { shortcutMonitors.forEach { $0.uninstall() } }
        print("INPUT dispatch=application shortcut_monitors=\(shortcutMonitors.count)")
        for (nativeTmux, windowVsync) in [
            (false, false),
            (true, false),
            (false, true),
            (true, true),
        ] {
            if windowVsync, DisplayAvailability.activeCount() == 0 {
                print(
                    "INPUT backend=\(nativeTmux ? "tmux" : "pty") vsync=true unavailable (active_displays=0)"
                )
                continue
            }
            let runtime = try runtimeWithTerminalConfig(
                "window-padding-x = 0\nwindow-padding-y = 0\nbackground-opacity = 1\n",
                windowVsync: windowVsync
            )
            let appHandle = try requireAppHandle(from: runtime)
            let config = try XCTUnwrap(runtime.unsafeConfigHandle)
            let key = "window-vsync"
            var configuredVsync = !windowVsync
            XCTAssertTrue(key.withCString {
                ghostty_config_get(config, &configuredVsync, $0, UInt(key.utf8.count))
            })
            XCTAssertEqual(configuredVsync, windowVsync)
            for (rowCount, sidebarVisible) in [(100, true), (500, true), (500, false)] {
                let name = "input-\(rowCount)-\(sidebarVisible)-\(windowVsync)"
                let command: String
                if nativeTmux {
                    try server.createSession(name, command: probeCommand)
                    command = TmuxAttachmentInfo(
                        sessionName: name, host: .local,
                        socketName: server.socketName, launchMode: .attachOnly
                    ).attachCommand(tmuxPath: tmuxPath)
                } else {
                    command = probeCommand
                }
                let view = makeSurface(
                    app: appHandle,
                    configuration: TerminalSurfaceConfiguration(command: command)
                )
                let hostID = UUID()
                var host = HostSummary(
                    id: hostID,
                    name: "This Mac",
                    kind: .selfHost,
                    platform: .macOS
                )
                host.tmuxSessions = (0 ..< rowCount).map {
                    TmuxSessionSummary(
                        name: $0 == 0 ? name : "session-\($0)",
                        managed: false,
                        windows: [],
                        serverPID: "101",
                        sessionID: "$\($0)",
                        createdAt: "1000"
                    )
                }
                let snapshot = WorkspaceSnapshot(hosts: [host], projects: [], worktrees: [])
                let inventory = Inventory(snapshot: snapshot)
                let root = InputRoot(
                    inventory: inventory,
                    activeSession: WorkspaceTmuxSessionSelection(hostID: hostID, name: name),
                    surface: view,
                    settings: settings,
                    sidebarVisible: sidebarVisible
                ).defaultAppStorage(defaults)
                let window = makeTestWindow(contentView: NSHostingView(rootView: root))
                defer { window.orderOut(nil) }
                _ = try XCTUnwrap(view.surfaceHandle, "Benchmark surface must initialize.")
                window.makeFirstResponder(view)
                view.focusDidChange(true)
                waitForProbeReady(in: view)
                XCTAssertTrue(readViewportText(from: view).contains("<READY>"))
                let size = try XCTUnwrap(view.surfaceSize)
                let pixelX = Int(size.cell_width_px / 2)
                let pixelY = Int(size.cell_height_px * 2 + size.cell_height_px / 2)
                func hasRenderedMarker(white: Bool) -> Bool {
                    guard let frame = view.layer?.contents as? IOSurface,
                          IOSurfaceGetWidth(frame) > pixelX,
                          IOSurfaceGetHeight(frame) > pixelY,
                          IOSurfaceGetBytesPerElement(frame) == 4,
                          IOSurfaceLock(frame, [.readOnly], nil) == kIOReturnSuccess
                    else { return false }
                    defer { IOSurfaceUnlock(frame, [.readOnly], nil) }
                    let base = IOSurfaceGetBaseAddress(frame)
                    let pixel = base.assumingMemoryBound(to: UInt8.self)
                        + pixelY * IOSurfaceGetBytesPerRow(frame) + pixelX * 4
                    return (0 ..< 3).allSatisfy { white ? pixel[$0] > 240 : pixel[$0] < 15 }
                }
                let frameDeadline = ProcessInfo.processInfo.systemUptime + 2
                while !hasRenderedMarker(white: false),
                      ProcessInfo.processInfo.systemUptime < frameDeadline {
                    try await Task.sleep(for: .milliseconds(1))
                }
                guard hasRenderedMarker(white: false) else {
                    return XCTFail("The initial black marker did not reach the terminal layer.")
                }
                let terminalX = view.convert(view.bounds, to: window.contentView).minX
                if sidebarVisible {
                    XCTAssertGreaterThan(terminalX, 100, "The sidebar must occupy window space.")
                } else {
                    XCTAssertEqual(
                        terminalX,
                        0,
                        accuracy: 1,
                        "The terminal must fill the hidden sidebar's space."
                    )
                }
                var sequence = 0
                for (refocus, refreshInventory) in [(false, false), (false, true), (true, false)] {
                    if refocus {
                        otherWindow.makeKeyAndOrderFront(nil)
                        try await Task.sleep(for: .milliseconds(20))
                        guard otherWindow.isKeyWindow else {
                            print(
                                "INPUT backend=\(nativeTmux ? "tmux" : "pty") vsync=\(windowVsync) rows=\(rowCount) sidebar=\(sidebarVisible) refocus=unavailable (no key-window delivery)"
                            )
                            continue
                        }
                    }
                    var echoSamples: [Double] = []
                    var dispatchSamples: [Double] = []
                    var inventorySamples: [Double] = []
                    var frameSamples: [Double] = []
                    var longestEchoPoll = 0.0
                    let initialWakeups = runtime.runtimeState.wakeupCount
                    let initialShortcutLookups = shortcutLookups
                    RenderWorkCounters.beginRecording()
                    // Five warmups, then 30 measured keystrokes per scenario.
                    for index in 0 ..< 35 {
                        if refocus {
                            otherWindow.makeKeyAndOrderFront(nil)
                            XCTAssertTrue(
                                otherWindow.isKeyWindow,
                                "Refocus requires key-window delivery."
                            )
                            try await Task.sleep(for: .milliseconds(20))
                        }
                        let start = ProcessInfo.processInfo.systemUptime
                        if refocus {
                            window.makeKeyAndOrderFront(nil)
                            XCTAssertTrue(window.isKeyWindow, "Terminal window did not become key.")
                        }
                        XCTAssertTrue(window.firstResponder === view)
                        NSApplication.shared.sendEvent(makeKeyEvent(
                            characters: "x",
                            charactersIgnoringModifiers: "x",
                            modifiers: [],
                            keyCode: 7,
                            windowNumber: window.windowNumber
                        ))
                        let dispatched = ProcessInfo.processInfo.systemUptime
                        if refreshInventory {
                            // Deliberately overlap every key with a changed inventory
                            // publication; this is a stress case, not a refresh cadence.
                            var updated = inventory.snapshot
                            updated.hosts[0].tmuxSessions[rowCount - 1]
                                .windows = (0 ... (index % 2)).map {
                                    TmuxWindowSummary(id: "@\($0)", index: $0, name: "shell-\($0)")
                                }
                            inventory.snapshot = updated
                            window.contentView?.layoutSubtreeIfNeeded()
                            if index >= 5 {
                                inventorySamples.append(
                                    (ProcessInfo.processInfo.systemUptime - dispatched) * 1000
                                )
                            }
                        }
                        let white = sequence % 2 == 0
                        let marker = "<ECHO:\(sequence):78>"
                        sequence += 1
                        while !readViewportText(from: view).contains(marker),
                              ProcessInfo.processInfo.systemUptime - start < 2 {
                            let pumpStart = ProcessInfo.processInfo.systemUptime
                            try await Task.sleep(for: .milliseconds(1))
                            if index >= 5 {
                                longestEchoPoll = max(
                                    longestEchoPoll,
                                    ProcessInfo.processInfo.systemUptime - pumpStart
                                )
                            }
                        }
                        let echoed = ProcessInfo.processInfo.systemUptime
                        XCTAssertTrue(
                            readViewportText(from: view).contains(marker),
                            "Missing \(marker)"
                        )
                        while !hasRenderedMarker(white: white),
                              ProcessInfo.processInfo.systemUptime - start < 2 {
                            try await Task.sleep(for: .milliseconds(1))
                        }
                        let rendered = ProcessInfo.processInfo.systemUptime
                        guard hasRenderedMarker(white: white) else {
                            return XCTFail("Missing rendered marker for \(marker)")
                        }
                        if index >= 5 {
                            echoSamples.append((echoed - start) * 1000)
                            dispatchSamples.append((dispatched - start) * 1000)
                            frameSamples.append((rendered - start) * 1000)
                        }
                    }
                    echoSamples.sort()
                    dispatchSamples.sort()
                    inventorySamples.sort()
                    frameSamples.sort()
                    let counts = RenderWorkCounters.endRecording()
                    XCTAssertEqual(
                        shortcutLookups - initialShortcutLookups,
                        35 * shortcutMonitors.count,
                        "Every sampled key must pass through each scene's shortcut monitor."
                    )
                    if refreshInventory {
                        XCTAssertGreaterThan(counts.rootBodyEvaluations, 0)
                        if sidebarVisible {
                            XCTAssertGreaterThan(counts.sidebarSectionComputations, 0)
                            XCTAssertGreaterThan(counts.sidebarRowEvaluations, 0)
                        }
                    }
                    print(
                        "INPUT backend=\(nativeTmux ? "tmux" : "pty") vsync=\(windowVsync) rows=\(rowCount) sidebar=\(sidebarVisible) refocus=\(refocus) inventory_updates=\(refreshInventory) samples=30 echo_ms_p50=\(echoSamples[14]) echo_ms_p95=\(echoSamples[28]) frame_ms_p50=\(frameSamples[14]) frame_ms_p95=\(frameSamples[28]) dispatch_ms_p95=\(dispatchSamples[28]) longest_echo_poll_ms=\(longestEchoPoll * 1000) inventory_ms_p50=\(inventorySamples.isEmpty ? 0 : inventorySamples[14]) inventory_ms_p95=\(inventorySamples.isEmpty ? 0 : inventorySamples[28]) redraws=\(counts.rootBodyEvaluations) sections=\(counts.sidebarSectionComputations) row_evaluations=\(counts.sidebarRowEvaluations) wakeups=\(runtime.runtimeState.wakeupCount - initialWakeups)"
                    )
                }
                await view.shutdown()
                window.orderOut(nil)
            }
        }
    }

    func testControlASendsSOHToPTY() throws {
        try assertPTYReceives(
            readBytes: 1,
            characters: "\u{1}",
            charactersIgnoringModifiers: "a",
            modifiers: [.control],
            keyCode: 0,
            expectedRaw: "01",
            message: "Expected Ctrl-A to send 0x01 to the PTY"
        ) { view, size in self.hostInWindow(view, size: size) }
    }

    func testOptionDSendsMetaDToPTY() throws {
        try assertPTYReceives(
            readBytes: 2,
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: [.option],
            keyCode: 2,
            expectedRaw: "1b64",
            message: "Expected Option-D to send ESC d to the PTY"
        ) { view, size in self.hostInWindow(view, size: size) }
    }

    func testOptionDSendsMetaDToPTYWithPrintableOptionCharacter() throws {
        try assertPTYReceives(
            readBytes: 2,
            characters: "∂",
            charactersIgnoringModifiers: "d",
            modifiers: [.option],
            keyCode: 2,
            expectedRaw: "1b64",
            message: "Expected Option-D with a printable option character to send ESC d"
        ) { view, size in self.hostInWindow(view, size: size) }
    }

    func testInteractiveBashControlAMovesToBeginningOfLine() throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeInteractiveBashConfiguration(),
            hostMode: .appKit,
            commandNotFoundText: "Xecho: command not found"
        )
    }

    func testInteractiveBashControlAMovesToBeginningOfLineInSwiftUIHost() throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeInteractiveBashConfiguration(),
            hostMode: .swiftUI,
            eventRoute: .window,
            commandNotFoundText: "Xecho: command not found"
        )
    }

    func testInteractiveEmacsZshControlAMovesToBeginningOfLine() throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeInteractiveEmacsZshConfiguration(),
            hostMode: .appKit,
            eventRoute: .window,
            commandNotFoundText: "command not found: Xecho"
        )
    }

    func testInteractiveEmacsZshControlAMovesToBeginningOfLineInSwiftUIHost() throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeInteractiveEmacsZshConfiguration(),
            hostMode: .swiftUI,
            eventRoute: .window,
            commandNotFoundText: "command not found: Xecho"
        )
    }

    func testInteractiveEmacsZshControlAMovesToBeginningOfLineInSwiftUIHostViaApplicationDispatch(
    ) throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeInteractiveEmacsZshConfiguration(),
            hostMode: .swiftUI,
            eventRoute: .application,
            commandNotFoundText: "command not found: Xecho"
        )
    }

    func testDefaultShellControlAMovesToBeginningOfLineInGhosthubWorkspaceHost() throws {
        try assertInteractiveControlAMovesToBeginningOfLine(
            configuration: makeDefaultLocalZshConfiguration(),
            hostMode: .swiftUI,
            eventRoute: .application,
            commandNotFoundText: "command not found: Xecho",
            hostWindowBuilder: hostInGhosthubWorkspaceWindow
        )
    }

    func testDefaultShellControlEMovesToEndOfLineInGhosthubWorkspaceHost() throws {
        try assertInteractiveControlEMovesToEndOfLine(
            configuration: makeDefaultLocalZshConfiguration(),
            hostMode: .swiftUI,
            eventRoute: .application,
            commandNotFoundText: "command not found: abcX",
            hostWindowBuilder: hostInGhosthubWorkspaceWindow
        )
    }

    func testDirtyLauncherEnvironmentDoesNotBreakDefaultShellControlA() throws {
        try withTemporaryEnvironment([
            "EDITOR": "vim",
            "KITTY_INSTALLATION_DIR": "/Applications/kitty.app/Contents/Resources/kitty",
            "KITTY_PID": "2053",
            "KITTY_PUBLIC_KEY": "1:test",
            "KITTY_WINDOW_ID": "123",
            "VISUAL": "vim",
            "WINDOWID": "185",
            "__CFBundleIdentifier": "net.kovidgoyal.kitty",
            "TERMINFO": "/tmp/fake-terminfo",
        ]) {
            try assertInteractiveControlAMovesToBeginningOfLine(
                configuration: makeDefaultLocalZshConfiguration(),
                hostMode: .swiftUI,
                eventRoute: .application,
                commandNotFoundText: "command not found: Xecho"
            )
        }
    }

    func testDefaultShellUsesDefaultZshControlABindingInGhosthubWorkspaceHost() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: makeDefaultLocalZshConfiguration()
        )
        _ = hostInGhosthubWorkspaceWindow(
            view,
            size: CGSize(width: 1000, height: 700)
        )

        waitForViewportText("PROMPT> ", in: view, timeout: 10.0)
        // This command includes characters that `typeText` mixes between
        // async key events and direct text injection. Send it through a
        // single text path so the query stays ordered deterministically.
        sendText("bindkey '^A'", to: view)
        view.sendProgrammaticReturn()

        waitUntil(timeout: 10.0) {
            self.readViewportText(from: view).contains("\"^A\" beginning-of-line")
        }

        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains("\"^A\" beginning-of-line"),
            "Expected Ghosthub's default shell startup to preserve zsh's standard Ctrl-A binding. Contents: \(contents)"
        )
    }

    func testInteractiveZshCommandLoadsUserZshrcInGhosthubWorkspaceHost() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: makeDefaultLocalZshConfiguration()
        )
        _ = hostInGhosthubWorkspaceWindow(
            view,
            size: CGSize(width: 1000, height: 700)
        )

        waitForViewportText("<ZSHRC_LOADED>", in: view, timeout: 10.0)
        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains("<ZSHRC_LOADED>"),
            "Expected the explicit interactive zsh command to load the temporary .zshrc. Contents: \(contents)"
        )
    }

    func testDefaultLibghosttyShellIntegrationLoadsUserZshrc() throws {
        if ProcessInfo.processInfo.environment["RUNNER_ENVIRONMENT"]
            == "self-hosted" {
            throw XCTSkip(
                "The self-hosted runner service account cannot start macOS's account-login shell."
            )
        }

        let (pipeline, _) = makeIsolatedSurfacePipeline()
        let runtime = LibghosttyRuntime(pipeline: pipeline)
        Self.transientRuntimes.append(runtime)
        let appHandle = try requireAppHandle(from: runtime)

        let homeDirectory = makeTemporaryDirectory()
        let zshrc = homeDirectory.appendingPathComponent(".zshrc", isDirectory: false)
        try """
        print -r -- "<DEFAULT_ZSHRC_LOADED>"
        PROMPT='PROMPT> '
        RPROMPT=''
        """.write(to: zshrc, atomically: true, encoding: .utf8)

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                environmentVariables: [
                    "HOME": homeDirectory.path,
                    "SHELL": "/bin/zsh",
                    "ZDOTDIR": homeDirectory.path,
                ]
            )
        )
        _ = hostInGhosthubWorkspaceWindow(
            view,
            size: CGSize(width: 1000, height: 700)
        )

        waitForViewportText("<DEFAULT_ZSHRC_LOADED>", in: view, timeout: 10.0)
        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains("<DEFAULT_ZSHRC_LOADED>"),
            "Expected Ghosthub's default shell path to load the user's .zshrc via shell integration. Contents: \(contents)"
        )
    }

    func testForeignLauncherVariablesDoNotLeakIntoChildShell() throws {
        let appHandle = try requireAppHandle()

        try withTemporaryEnvironment([
            "EDITOR": "vim",
            "KITTY_WINDOW_ID": "123",
            "KITTY_PID": "456",
            "VISUAL": "vim",
            "WINDOWID": "185",
            "__CFBundleIdentifier": "net.kovidgoyal.kitty",
        ]) {
            let scriptURL = makeEnvironmentProbeScript([
                "EDITOR",
                "KITTY_WINDOW_ID",
                "KITTY_PID",
                "VISUAL",
                "WINDOWID",
                "__CFBundleIdentifier",
                "TERM_PROGRAM",
            ])
            let view = makeSurface(
                app: appHandle,
                configuration: TerminalSurfaceConfiguration(
                    command: try pythonCommand(scriptURL.path)
                )
            )
            _ = hostInWindow(view, size: CGSize(width: 800, height: 600))
            waitForViewportText("TERM_PROGRAM=", in: view)

            let contents = readViewportText(from: view)
            let lines = contents
                .split(whereSeparator: \.isNewline)
                .map(String.init)
            let keyValuePairs: [(String, String)] = lines.compactMap { line in
                guard let split = line.firstIndex(of: "=") else { return nil }
                return (
                    String(line[..<split]),
                    String(line[line.index(after: split)...])
                )
            }
            let values = Dictionary(
                uniqueKeysWithValues: keyValuePairs.map { (
                    $0.0,
                    $0.1.trimmingCharacters(in: .whitespaces)
                ) }
            )

            XCTAssertEqual(values["EDITOR"], "")
            XCTAssertEqual(values["KITTY_WINDOW_ID"], "")
            XCTAssertEqual(values["KITTY_PID"], "")
            XCTAssertEqual(values["VISUAL"], "")
            XCTAssertEqual(values["WINDOWID"], "")
            XCTAssertEqual(values["__CFBundleIdentifier"], "")
            XCTAssertTrue(
                values["TERM_PROGRAM"] == "ghosthub",
                "Expected Ghosthub to publish its own TERM_PROGRAM marker. Contents: \(contents)"
            )
        }
    }

    func testSurfacePublishesChildProcessIDAfterLaunchingShell() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand("-c", "import time; time.sleep(10)")
            )
        )
        _ = hostInWindow(view, size: CGSize(width: 800, height: 600))

        waitUntil(timeout: 5.0) {
            view.childProcessID != nil
        }

        XCTAssertNotNil(
            view.childProcessID,
            "Expected the libghostty surface to expose a live child PID for resource attribution."
        )
    }

    func testOptionDSendsMetaDToPTYViaApplicationDispatch() throws {
        try assertPTYReceives(
            readBytes: 2,
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: [.option],
            keyCode: 2,
            route: .application,
            expectedRaw: "1b64",
            message: "Expected Option-D to send ESC d through NSApp.sendEvent"
        ) { view, size in
            self.hostInSwiftUIWindow(view, size: size)
        }
    }

    func testControlASendsSOHToPTYInGhosthubWorkspaceHost() throws {
        try assertPTYReceives(
            readBytes: 1,
            characters: "\u{1}",
            charactersIgnoringModifiers: "a",
            modifiers: [.control],
            keyCode: 0,
            route: .application,
            expectedRaw: "01",
            message: "Expected Ctrl-A to send 0x01 through the full Ghosthub workspace host"
        ) { view, _ in
            self.hostInGhosthubWorkspaceWindow(
                view,
                size: CGSize(width: 1000, height: 700)
            )
        }
    }

    func testNativeTmuxWorkspaceSwitchesRenderedSurfaceWhenSelectionChanges()
        throws {
        final class SelectionModel: ObservableObject {
            @Published var selection: WorkspaceSelection
            @Published var columnVisibility: NavigationSplitViewVisibility = .detailOnly
            @Published var isCommandPalettePresented = false
            @Published var activeTmuxSession:
                WorkspaceTmuxSessionSelection?

            init(selection: WorkspaceSelection) {
                self.selection = selection
            }
        }

        struct RootHarness: View {
            @ObservedObject var model: SelectionModel
            let snapshot: WorkspaceSnapshot
            let surfacesBySession: [String: TerminalSurfaceView]

            var body: some View {
                RootView(
                    display: WorkspaceDisplayState(
                        snapshot: snapshot,
                        activeTmuxSession: model.activeTmuxSession
                    ),
                    content: ContentBuilders(
                        tmuxSessionContentBuilder: { _, sessionName, _, _ in
                            guard let surfaceView =
                                surfacesBySession[sessionName]
                            else { return nil }
                            return AnyView(
                                TerminalSurfaceSwiftUIView(
                                    surfaceView: surfaceView
                                )
                            )
                        }
                    ),
                    handlers: InteractionHandlers(
                        openTmuxSession: { session in
                            model.activeTmuxSession = session
                        },
                        closeTmuxSession: { session in
                            guard model.activeTmuxSession == session else {
                                return
                            }
                            model.activeTmuxSession = nil
                        }
                    ),
                    selection: Binding(
                        get: { model.selection },
                        set: { model.selection = $0 }
                    ),
                    columnVisibility: Binding(
                        get: { model.columnVisibility },
                        set: { model.columnVisibility = $0 }
                    ),
                    isCommandPalettePresented: Binding(
                        get: {
                            model.isCommandPalettePresented
                        },
                        set: {
                            model.isCommandPalettePresented = $0
                        }
                    )
                )
            }
        }

        let appHandle = try requireAppHandle()

        let hostID = UUID()
        let projectID = UUID()
        let firstWorktreeID = UUID()
        let secondWorktreeID = UUID()
        let snapshot = WorkspaceSnapshot(
            hosts: [
                HostSummary(
                    id: hostID,
                    name: "This Mac",
                    kind: .selfHost,
                    platform: .macOS
                ),
            ],
            projects: [
                ProjectSummary(
                    id: projectID,
                    hostID: hostID,
                    name: "ghosthub",
                    rootPath: "/tmp/ghosthub"
                ),
            ],
            worktrees: [
                WorktreeSummary(
                    id: firstWorktreeID,
                    hostID: hostID,
                    projectID: projectID,
                    name: "root",
                    path: "/tmp/ghosthub",
                    branch: "main",
                    tmuxSessionName: "root"
                ),
                WorktreeSummary(
                    id: secondWorktreeID,
                    hostID: hostID,
                    projectID: projectID,
                    name: "feature",
                    path: "/tmp/ghosthub-feature",
                    branch: "feature/split",
                    tmuxSessionName: "feature"
                ),
            ]
        )

        let surfaceA = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let surfaceB = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let surfacesBySession = [
            "root": surfaceA,
            "feature": surfaceB,
        ]

        let model = SelectionModel(
            selection: WorkspaceSelection(
                selectedHostID: hostID,
                selectedProjectID: projectID,
                selectedWorktreeID: firstWorktreeID
            )
        )

        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: CGSize(width: 1000, height: 700)),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentView = NSHostingView(
            rootView: RootHarness(
                model: model,
                snapshot: snapshot,
                surfacesBySession: surfacesBySession
            )
        )
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))

        XCTAssertTrue(descendantViews(in: window.contentView).contains(surfaceA))
        XCTAssertFalse(descendantViews(in: window.contentView).contains(surfaceB))

        model.selection = WorkspaceSelection(
            selectedHostID: hostID,
            selectedProjectID: projectID,
            selectedWorktreeID: secondWorktreeID
        )
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))

        XCTAssertFalse(descendantViews(in: window.contentView).contains(surfaceA))
        XCTAssertTrue(descendantViews(in: window.contentView).contains(surfaceB))
    }

    func testNonKeyWindowCannotMarkTerminalFocused() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = NSWindow(
            contentRect: NSRect(
                origin: .zero,
                size: CGSize(width: 960, height: 640)
            ),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        defer { window.orderOut(nil) }

        window.contentView = view
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        view.requestKeyboardFocus()
        XCTAssertTrue(window.makeFirstResponder(view))

        XCTAssertFalse(window.isKeyWindow)
        XCTAssertFalse(
            view.focused,
            "A terminal in a background window must reject every positive focus transition."
        )
    }

    func testWindowResigningKeyClearsTerminalFocus() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        view.focusDidChange(true)

        NotificationCenter.default.post(
            name: NSWindow.didResignKeyNotification,
            object: window
        )

        XCTAssertFalse(
            view.focused,
            "A terminal must lose libghostty focus when its window resigns key status."
        )
    }

    func testDetachingViewClearsFocusState() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        waitUntil(timeout: 2.0) { view.window === window && view.focused }

        window.contentView = NSView(frame: window.contentRect(forFrameRect: window.frame))
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        XCTAssertNil(view.window)
        XCTAssertFalse(
            view.focused,
            "Detached terminal surfaces must clear focus so cached worktrees cannot intercept command-key shortcuts."
        )
    }

    func testInitialAttachMarksVisibleWindowAsUnoccluded() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.occlusionSetter
        var occlusionStates: [Bool] = []
        TerminalSurfaceView.occlusionSetter = { _, visible in
            occlusionStates.append(visible)
        }
        defer {
            TerminalSurfaceView.occlusionSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)

        waitUntil(timeout: 2.0) {
            view.window === window && !occlusionStates.isEmpty
        }

        XCTAssertEqual(
            occlusionStates.first,
            true,
            "Attaching a live surface into a visible key window should mark it unoccluded immediately."
        )
        XCTAssertEqual(
            occlusionStates.last,
            true,
            "A newly attached visible surface must stay renderable after the first attach sync."
        )
    }

    func testInitialSwiftUIAttachAppliesCurrentSurfaceSize() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.sizeSetter
        var appliedSizes: [(width: UInt32, height: UInt32)] = []
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            appliedSizes.append((width, height))
            ghostty_surface_set_size(surface, width, height)
        }
        defer {
            TerminalSurfaceView.sizeSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInSwiftUIWindow(
            view,
            size: CGSize(width: 720, height: 460)
        )
        defer { window.orderOut(nil) }

        waitUntil(timeout: 2.0) {
            view.window === window && !appliedSizes.isEmpty
        }

        let expectedSize = view.convertToBacking(view.bounds.size)
        XCTAssertEqual(
            appliedSizes.last?.width,
            UInt32(expectedSize.width)
        )
        XCTAssertEqual(
            appliedSizes.last?.height,
            UInt32(expectedSize.height)
        )
    }

    func testLiveWindowResizeAppliesOnlyTheFinalSurfaceSize() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.sizeSetter
        var appliedSizes: [(width: UInt32, height: UInt32)] = []
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            appliedSizes.append((width, height))
            ghostty_surface_set_size(surface, width, height)
        }
        defer {
            TerminalSurfaceView.sizeSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        appliedSizes.removeAll()

        view.viewWillStartLiveResize()
        view.setFrameSize(NSSize(width: 700, height: 450))
        view.setFrameSize(NSSize(width: 760, height: 480))
        view.viewDidEndLiveResize()

        let expectedSize = view.convertToBacking(view.bounds.size)
        XCTAssertEqual(
            appliedSizes.count,
            1,
            "A live window drag must notify the PTY only after the final size is known."
        )
        XCTAssertEqual(appliedSizes.last?.width, UInt32(expectedSize.width))
        XCTAssertEqual(appliedSizes.last?.height, UInt32(expectedSize.height))
    }

    func testOversizedSurfaceResizeNeverReachesLibghostty() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.sizeSetter
        var appliedSizes: [(width: UInt32, height: UInt32)] = []
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            appliedSizes.append((width, height))
            ghostty_surface_set_size(surface, width, height)
        }
        defer {
            TerminalSurfaceView.sizeSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        appliedSizes.removeAll()

        view.sizeDidChange(CGSize(
            width: SurfacePixelSize.maximumDimension + 1,
            height: 480
        ))

        XCTAssertTrue(
            appliedSizes.isEmpty,
            "A size that can overflow libghostty's grid must be rejected before its C boundary."
        )
    }

    func testPresentationResizeAppliesOnlyTheFinalSurfaceSize() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.sizeSetter
        var appliedSizes: [(width: UInt32, height: UInt32)] = []
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            appliedSizes.append((width, height))
            ghostty_surface_set_size(surface, width, height)
        }
        defer {
            TerminalSurfaceView.sizeSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        appliedSizes.removeAll()

        view.setPresentationResizeDeferred(true)
        view.setFrameSize(NSSize(width: 700, height: 450))
        view.setFrameSize(NSSize(width: 760, height: 480))

        XCTAssertTrue(
            appliedSizes.isEmpty,
            "A presentation transition must keep the terminal grid stable."
        )

        view.setPresentationResizeDeferred(false)

        let expectedSize = view.convertToBacking(view.bounds.size)
        XCTAssertEqual(
            appliedSizes.count,
            1,
            "Ending a presentation transition must apply only its final size."
        )
        XCTAssertEqual(appliedSizes.last?.width, UInt32(expectedSize.width))
        XCTAssertEqual(appliedSizes.last?.height, UInt32(expectedSize.height))
    }

    func testPresentationResizeWaitsForOverlappingLiveResize() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.sizeSetter
        var appliedSizes: [(width: UInt32, height: UInt32)] = []
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            appliedSizes.append((width, height))
            ghostty_surface_set_size(surface, width, height)
        }
        defer {
            TerminalSurfaceView.sizeSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        appliedSizes.removeAll()

        view.viewWillStartLiveResize()
        view.setPresentationResizeDeferred(true)
        view.setFrameSize(NSSize(width: 760, height: 480))
        view.setPresentationResizeDeferred(false)

        XCTAssertTrue(
            appliedSizes.isEmpty,
            "Ending one resize transition must not flush another active transition."
        )

        view.viewDidEndLiveResize()

        XCTAssertEqual(appliedSizes.count, 1)
    }

    func testDetachingViewMarksSurfaceOccluded() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.occlusionSetter
        var occlusionStates: [Bool] = []
        TerminalSurfaceView.occlusionSetter = { _, visible in
            occlusionStates.append(visible)
        }
        defer {
            TerminalSurfaceView.occlusionSetter = previousSetter
        }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)
        waitUntil(timeout: 2.0) {
            view.window === window && view.focused && occlusionStates.contains(true)
        }

        window.contentView = NSView(frame: window.contentRect(forFrameRect: window.frame))
        waitUntil(timeout: 2.0) {
            view.window == nil && occlusionStates.last == false
        }

        XCTAssertEqual(
            occlusionStates.last,
            false,
            "Detaching a live surface from its window must mark it occluded so libghostty stops rendering."
        )
    }

    func testOptionDSendsMetaDToPTYInGhosthubWorkspaceHost() throws {
        try assertPTYReceives(
            readBytes: 2,
            characters: "d",
            charactersIgnoringModifiers: "d",
            modifiers: [.option],
            keyCode: 2,
            route: .application,
            expectedRaw: "1b64",
            message: "Expected Option-D to send ESC d through the full Ghosthub workspace host"
        ) { view, _ in
            self.hostInGhosthubWorkspaceWindow(
                view,
                size: CGSize(width: 1000, height: 700)
            )
        }
    }

    func testControlESendsENQToPTYInGhosthubWorkspaceHost() throws {
        try assertPTYReceives(
            readBytes: 1,
            characters: "\u{5}",
            charactersIgnoringModifiers: "e",
            modifiers: [.control],
            keyCode: 14,
            route: .application,
            expectedRaw: "05",
            message: "Expected Ctrl-E to send 0x05 through the full Ghosthub workspace host"
        ) { view, _ in
            self.hostInGhosthubWorkspaceWindow(
                view,
                size: CGSize(width: 1000, height: 700)
            )
        }
    }

    func testUnboundCmdShiftScreenshotKeysPassThrough() throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view)

        let screenshotKeys: [(keyCode: UInt16, chars: String, rawChars: String, label: String)] = [
            (20, "#", "3", "Cmd+Shift+3"),
            (21, "$", "4", "Cmd+Shift+4"),
            (23, "%", "5", "Cmd+Shift+5"),
        ]

        for key in screenshotKeys {
            let event = makeKeyEvent(
                characters: key.chars,
                charactersIgnoringModifiers: key.rawChars,
                modifiers: [.command, .shift],
                keyCode: key.keyCode,
                windowNumber: window.windowNumber
            )

            XCTAssertFalse(
                view.performKeyEquivalent(with: event),
                "\(key.label) must pass through to the system for screenshot handling."
            )
        }
    }

    // MARK: - tmuxPaneInputSink wiring

    func testTmuxPaneInputSinkReceivesPlainKeyAndSkipsLocalCore() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var sunkData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        dispatch(
            makeKeyEvent(
                characters: "a",
                charactersIgnoringModifiers: "a",
                modifiers: [],
                keyCode: 0,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        settleInputPipeline()

        XCTAssertEqual(
            sunkData,
            [Data("a".utf8)],
            "A pane-routed plain key should be encoded and forwarded to the tmux pane sink."
        )
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "Pane-routed keys must never reach the local core's PTY."
        )
    }

    func testTmuxPaneInputSinkForwardsIMETextCommittedWithReturn() throws {
        let appHandle = try requireAppHandle()
        var view: TerminalSurfaceView!
        var interpretation = 0
        view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(),
            keyEventInterpreter: { _ in
                defer { interpretation += 1 }
                if interpretation == 0 {
                    view.setMarkedText(
                        "´",
                        selectedRange: NSRange(location: 1, length: 0),
                        replacementRange: NSRange(location: NSNotFound, length: 0)
                    )
                } else {
                    view.insertTextForTesting("é")
                }
            }
        )
        var sunkData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        let window = hostInWindow(view)

        window.sendEvent(makeKeyEvent(
            characters: "e",
            charactersIgnoringModifiers: "e",
            modifiers: [.option],
            keyCode: 14,
            windowNumber: window.windowNumber
        ))
        settleInputPipeline()
        XCTAssertTrue(view.hasMarkedText())
        XCTAssertTrue(
            sunkData.isEmpty,
            "An in-progress IME/dead-key event must not emit pane bytes."
        )

        window.sendEvent(makeKeyEvent(
            characters: "\r",
            charactersIgnoringModifiers: "\r",
            modifiers: [],
            keyCode: 36,
            windowNumber: window.windowNumber
        ))
        settleInputPipeline()

        XCTAssertFalse(view.hasMarkedText())
        XCTAssertEqual(
            sunkData,
            [Data("é".utf8)],
            "Return must commit the IME payload without replacing it with CR."
        )
    }

    /// Pane-routed input preserves the same Meta-D bytes as libghostty's local
    /// encoder when macos-option-as-alt translates Option-D to plain "d".
    func testTmuxPaneInputSinkOptionDSendsMetaEscape() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var sunkData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        dispatch(
            makeKeyEvent(
                characters: "∂",
                charactersIgnoringModifiers: "d",
                modifiers: [.option],
                keyCode: 2,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        settleInputPipeline()

        XCTAssertEqual(
            sunkData,
            [Data([0x1b, 0x64])],
            "Pane-routed Option-D must preserve its Meta escape prefix."
        )
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "Pane-routed keys must never reach the local core's PTY."
        )
    }

    /// Ctrl-Enter must remain distinguishable from Enter when pane input is
    /// routed through tmux. CSI u carries the Control modifier without
    /// leaking the event to the silent local child.
    func testTmuxPaneInputSinkCtrlEnterSendsCSIU() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var sunkData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        dispatch(
            makeKeyEvent(
                characters: "\r",
                charactersIgnoringModifiers: "\r",
                modifiers: [.control],
                keyCode: 36,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        settleInputPipeline()

        XCTAssertEqual(
            sunkData,
            [Data("\u{1b}[13;5u".utf8)],
            "Pane-routed Ctrl-Enter must preserve Control via CSI u."
        )
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "Pane-routed keys must never reach the local core's PTY."
        )
    }

    /// macOS already supplies the canonical control byte for a shifted
    /// alphabetic chord. Preserve it so standard terminal bindings work.
    func testTmuxPaneInputSinkCtrlShiftLetterSendsControlByte() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var sunkData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        dispatch(
            makeKeyEvent(
                characters: "\u{12}",
                charactersIgnoringModifiers: "R",
                modifiers: [.control, .shift],
                keyCode: 15,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        settleInputPipeline()

        XCTAssertEqual(
            sunkData,
            [Data([0x12])],
            "Pane-routed Ctrl-Shift-R must preserve its control byte."
        )
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "Pane-routed keys must never reach the local core's PTY."
        )
    }

    /// Regression coverage for the dead-code paste chokepoint: fantastty's
    /// Cmd+V reaches its paste override through a menu re-dispatch inside
    /// performKeyEquivalent, but Ghosthub's local NSEvent monitor consumes
    /// Cmd+V and calls keyDown directly whenever the shortcut has a libghostty
    /// key binding (paste is bound by default) — so performKeyEquivalent
    /// never runs for it. This test dispatches through `.application`
    /// specifically to exercise that local-monitor precedence; it fails if
    /// the routing chokepoint lives anywhere performKeyEquivalent would run
    /// but the local monitor's keyDown short-circuit does not.
    func testPasteboardTmuxPaneInputSinkReceivesPasteOnCmdVViaApplicationDispatch() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        var sunkData: [Data] = []
        var pastedData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        view.tmuxPanePasteSink = { pastedData.append($0) }
        let window = hostInWindow(view, requiresActiveApplication: true)
        waitUntil(timeout: 2.0) {
            view.window === window && view.focused && window.isKeyWindow
        }
        guard window.isKeyWindow else {
            throw XCTSkip(
                "Test requires window server"
                    + " - skipping in headless environment"
            )
        }

        pasteboard.clearContents()
        pasteboard.setString("pane-routed-paste", forType: .string)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .application
        )
        settleInputPipeline()

        XCTAssertEqual(
            pastedData,
            [Data("pane-routed-paste".utf8)],
            "Cmd+V must use the tmux paste path when one is attached."
        )
        XCTAssertTrue(sunkData.isEmpty, "Paste must not use raw send-keys input.")
    }

    func testRemoteImagePasteConsumesCmdVBeforeItReachesThePTY() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        let png = Data([0x89, 0x50, 0x4E, 0x47])
        var receivedImage: TerminalClipboardImage?
        view.remoteImagePasteHandler = { receivedImage = $0 }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        pasteboard.setData(png, forType: .png)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .application
        )
        typeText("x", into: view, window: window)

        waitForViewportText("<RAW:78>", in: view)
        XCTAssertTrue(readViewportText(from: view).contains("<RAW:78>"))
        XCTAssertEqual(receivedImage?.pngData, png)
    }

    func testRemoteCtrlVWithImageReachesThePTY() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var receivedImage: TerminalClipboardImage?
        view.remoteImagePasteHandler = { receivedImage = $0 }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        pasteboard.setData(Data([0x89, 0x50, 0x4E, 0x47]), forType: .png)

        dispatch(
            makeKeyEvent(
                characters: "\u{16}",
                charactersIgnoringModifiers: "v",
                modifiers: [.control],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )

        waitForViewportText("<RAW:16>", in: view)
        XCTAssertTrue(readViewportText(from: view).contains("<RAW:16>"))
        XCTAssertNil(receivedImage)
    }

    func testRemoteImagePasteLatchCannotConsumeLaterCtrlV() throws {
        let appHandle = try requireAppHandle()
        let scriptURL = makeRawInputProbeScript(readBytes: 1)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.remoteImagePasteHandler = { _ in }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        pasteboard.setData(Data([0x89, 0x50, 0x4E, 0x47]), forType: .png)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        view.focusDidChange(false)
        view.focusDidChange(true)
        dispatch(
            makeKeyEvent(
                characters: "\u{16}",
                charactersIgnoringModifiers: "v",
                modifiers: [.control],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )
        typeText("x", into: view, window: window)

        waitForViewportText("<RAW:16>", in: view)
        XCTAssertTrue(readViewportText(from: view).contains("<RAW:16>"))
    }

    func testRemoteCmdVPrefersTextWhenClipboardAlsoHasImage() throws {
        let appHandle = try requireAppHandle()
        let pastedText = "ordinary text"
        let expectedData = Data("\u{1b}[200~\(pastedText)\u{1b}[201~".utf8)
        let expectedRaw = expectedData
            .map { String(format: "%02x", $0) }
            .joined()
        let scriptURL = makeBracketedPasteProbeScript(
            readBytes: expectedData.count
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        var receivedImage: TerminalClipboardImage?
        view.remoteImagePasteHandler = { receivedImage = $0 }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        pasteboard.declareTypes([.string, .png], owner: nil)
        pasteboard.setString(pastedText, forType: .string)
        pasteboard.setData(Data([0x89, 0x50, 0x4E, 0x47]), forType: .png)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .window
        )

        waitForViewportText("<RAW:\(expectedRaw)>", in: view)
        XCTAssertTrue(
            readViewportText(from: view).contains("<RAW:\(expectedRaw)>")
        )
        XCTAssertNil(receivedImage)
    }

    func testProgrammaticImagePathUsesBracketedPaste() throws {
        let appHandle = try requireAppHandle()
        let path = "/home/dev/.ghosthub/paste-images/paste-test.png"
        let expectedData = Data("\u{1b}[200~\(path)\u{1b}[201~".utf8)
        let expectedRaw = expectedData
            .map { String(format: "%02x", $0) }
            .joined()
        let scriptURL = makeBracketedPasteProbeScript(
            readBytes: expectedData.count
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true
        _ = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        XCTAssertTrue(view.pasteProgrammaticInput(path))

        waitForViewportText("<RAW:\(expectedRaw)>", in: view)
    }

    /// Regression coverage for roborev finding 1332: `isPasteShortcut`
    /// previously required device-independent flags to equal exactly
    /// `.command`, so Caps Lock being active (which contributes
    /// `.capsLock` to `deviceIndependentFlagsMask`) made the comparison
    /// fail and Cmd+V fell through to the local core instead of routing to
    /// the attached tmux pane sink.
    func testPasteboardTmuxPaneInputSinkReceivesPasteOnCmdVWithCapsLockActive() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        var sunkData: [Data] = []
        var pastedData: [Data] = []
        view.tmuxPaneInputSink = { sunkData.append($0) }
        view.tmuxPanePasteSink = { pastedData.append($0) }
        let window = hostInWindow(view, requiresActiveApplication: true)
        waitUntil(timeout: 2.0) {
            view.window === window && view.focused && window.isKeyWindow
        }
        guard window.isKeyWindow else {
            throw XCTSkip(
                "Test requires window server"
                    + " - skipping in headless environment"
            )
        }

        pasteboard.clearContents()
        pasteboard.setString("caps-lock-pane-routed-paste", forType: .string)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command, .capsLock],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .application
        )
        settleInputPipeline()

        XCTAssertEqual(
            pastedData,
            [Data("caps-lock-pane-routed-paste".utf8)],
            "Cmd+V must route to the tmux pane sink even when Caps Lock is active."
        )
        XCTAssertTrue(sunkData.isEmpty, "Paste must not use raw send-keys input.")
    }

    func testCmdVWithoutPaneSinkStaysLocal() throws {
        let appHandle = try requireAppHandle()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        let window = hostInWindow(view, requiresActiveApplication: true)
        waitUntil(timeout: 2.0) {
            view.window === window && view.focused && window.isKeyWindow
        }
        guard window.isKeyWindow else {
            throw XCTSkip(
                "Test requires window server"
                    + " - skipping in headless environment"
            )
        }

        let event = makeKeyEvent(
            characters: "v",
            charactersIgnoringModifiers: "v",
            modifiers: [.command],
            keyCode: 9,
            windowNumber: window.windowNumber
        )

        let localResult = view.processLocalEventForTesting(event)

        XCTAssertNil(
            localResult,
            "Cmd-V must still be consumed locally by the terminal when no tmux pane sink is attached."
        )
    }

    func testPasteboardUnsafeCmdVRequiresConfirmationBeforeRemotePaste() throws {
        let runtime = try runtimeWithClipboardReadsAllowed()
        let appHandle = try requireAppHandle(from: runtime)
        let pastedText = "remote-paste\n"
        // libghostty's paste encoder normalizes a line feed to the terminal's
        // carriage-return input outside bracketed-paste mode.
        let expectedRaw = Data("remote-paste\r".utf8)
            .map { String(format: "%02x", $0) }
            .joined()
        let scriptURL = makeRawInputProbeScript(
            readBytes: pastedText.utf8.count
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true
        let previousPresenter =
            TerminalSurfaceView.clipboardConfirmationPresenter
        var confirmation: ((Bool) -> Void)?
        var confirmationContents: String?
        var confirmationRequest: ghostty_clipboard_request_e?
        TerminalSurfaceView.clipboardConfirmationPresenter = {
            _, contents, request, completion in
            confirmationContents = contents
            confirmationRequest = request
            confirmation = completion
        }
        defer {
            TerminalSurfaceView.clipboardConfirmationPresenter =
                previousPresenter
        }
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        pasteboard.clearContents()
        pasteboard.setString(pastedText, forType: .string)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .application
        )

        waitUntil(timeout: 2.0) { confirmation != nil }
        XCTAssertEqual(confirmationContents, pastedText)
        XCTAssertEqual(
            confirmationRequest,
            GHOSTTY_CLIPBOARD_REQUEST_PASTE
        )
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "Unsafe multiline paste must not reach the PTY before approval."
        )

        confirmation?(true)
        waitForViewportText("<RAW:\(expectedRaw)>", in: view)
        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains("<RAW:\(expectedRaw)>"),
            "Approved Cmd-V must paste through a remote native tmux surface."
                + " Contents: \(contents)"
        )
    }

    func testPasteboardCmdVPreservesBracketedPasteFramingOnRemoteSurface() throws {
        let runtime = try runtimeWithClipboardReadsAllowed()
        let appHandle = try requireAppHandle(from: runtime)
        let pastedText = "first\nsecond"
        let expectedData = Data(
            "\u{1b}[200~\(pastedText)\u{1b}[201~".utf8
        )
        let expectedRaw = expectedData
            .map { String(format: "%02x", $0) }
            .joined()
        let scriptURL = makeBracketedPasteProbeScript(
            readBytes: expectedData.count
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true

        let previousPresenter =
            TerminalSurfaceView.clipboardConfirmationPresenter
        var confirmationRequests = 0
        TerminalSurfaceView.clipboardConfirmationPresenter = {
            _, _, _, _ in confirmationRequests += 1
        }
        defer {
            TerminalSurfaceView.clipboardConfirmationPresenter =
                previousPresenter
        }

        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        pasteboard.clearContents()
        pasteboard.setString(pastedText, forType: .string)

        dispatch(
            makeKeyEvent(
                characters: "v",
                charactersIgnoringModifiers: "v",
                modifiers: [.command],
                keyCode: 9,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: .application
        )

        waitForViewportText("<RAW:\(expectedRaw)>", in: view)
        XCTAssertEqual(confirmationRequests, 0)
        XCTAssertTrue(
            readViewportText(from: view).contains("<RAW:\(expectedRaw)>"),
            "Cmd-V must retain libghostty's bracketed-paste fenceposts."
        )
    }

    func testDeclinedPaneShortcutReachesTerminalBinding() throws {
        // Ghosthub reserves ⌘] for Rex pane focus. Outside a Rex window the
        // app declines it, and the user's terminal binding must still run.
        let runtime = try runtimeWithTerminalConfig("keybind = super+]=text:Z")
        let appHandle = try requireAppHandle(from: runtime)
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(makeRawInputProbeScript(readBytes: 1).path)
            )
        )
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        let event = makeKeyEvent(
            characters: "]",
            charactersIgnoringModifiers: "]",
            modifiers: [.command],
            keyCode: 30,
            windowNumber: window.windowNumber
        )
        XCTAssertTrue(TerminalSurfaceView.isReservedApplicationShortcut(
            flags: .command, chars: "]", keyCode: 30, hasPaneCloseHandler: false
        ))

        dispatch(event, to: window, route: .application)

        waitForViewportText("<RAW:5a>", in: view)
        XCTAssertTrue(readViewportText(from: view).contains("<RAW:5a>"))
    }

    func testPasteboardRemotePasteFollowsReboundSemanticShortcut() throws {
        let runtime = try runtimeWithTerminalConfig(
            """
            clipboard-read = allow
            keybind = super+v=unbind
            keybind = super+shift+v=paste_from_clipboard
            """
        )
        let appHandle = try requireAppHandle(from: runtime)
        let pastedText = "rebound paste"
        let expectedData = Data(pastedText.utf8)
        let expectedRaw = expectedData
            .map { String(format: "%02x", $0) }
            .joined()
        let scriptURL = makeRawInputProbeScript(
            readBytes: expectedData.count
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true
        let window = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)

        pasteboard.clearContents()
        pasteboard.setString(pastedText, forType: .string)

        let oldShortcut = makeKeyEvent(
            characters: "v",
            charactersIgnoringModifiers: "v",
            modifiers: [.command],
            keyCode: 9,
            windowNumber: window.windowNumber
        )
        let reboundShortcut = makeKeyEvent(
            characters: "V",
            charactersIgnoringModifiers: "v",
            modifiers: [.command, .shift],
            keyCode: 9,
            windowNumber: window.windowNumber
        )

        XCTAssertFalse(view.hasLibghosttyKeyBinding(for: oldShortcut))
        XCTAssertTrue(view.hasLibghosttyKeyBinding(for: reboundShortcut))

        dispatch(oldShortcut, to: window, route: .application)
        settleInputPipeline()
        XCTAssertFalse(
            readViewportText(from: view).contains("<RAW:"),
            "An unbound Cmd-V must not read or paste clipboard contents."
        )

        dispatch(reboundShortcut, to: window, route: .application)

        waitForViewportText("<RAW:\(expectedRaw)>", in: view)
        XCTAssertTrue(
            readViewportText(from: view).contains("<RAW:\(expectedRaw)>"),
            "Remote paste must follow libghostty's configured binding."
        )
    }

    func testPasteboardClipboardIsolatedSurfaceReturnsNoDataToOSC52ReadWhenAllowedByConfig() throws {
        let runtime = try runtimeWithClipboardReadsAllowed()
        let appHandle = try requireAppHandle(from: runtime)
        let scriptURL = makeOSC52ReadProbeScript()
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true

        pasteboard.clearContents()
        pasteboard.setString("local-secret", forType: .string)

        _ = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForProbeReady(in: view)
        let emptyOSC52Response = "<OSC52:1b5d35323b633b1b5c>"
        waitForViewportText(emptyOSC52Response, in: view)

        let contents = readViewportText(from: view)
        XCTAssertTrue(
            contents.contains(emptyOSC52Response),
            "Remote OSC 52 reads must receive an empty clipboard response."
                + " Contents: \(contents)"
        )
        XCTAssertFalse(
            contents.contains(
                Data("local-secret".utf8).base64EncodedString()
            ),
            "Remote OSC 52 reads must never receive local clipboard data."
        )
    }

    func testKittyClipboardReadsRespectRemoteIsolation() throws {
        let runtime = try runtimeWithClipboardReadsAllowed()
        let appHandle = try requireAppHandle(from: runtime)
        let scriptURL = makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os
            import select
            import sys
            import termios
            import tty

            fd = sys.stdin.fileno()
            old = termios.tcgetattr(fd)
            print("<READY>", flush=True)
            data = b""
            try:
                tty.setraw(fd)
                os.write(sys.stdout.fileno(), b"\\x1b]5522;type=read:id=r1;dGV4dC9wbGFpbg==\\x1b\\\\")
                while select.select([fd], [], [], 0.5)[0]:
                    data += os.read(fd, 4096)
            finally:
                termios.tcsetattr(fd, termios.TCSADRAIN, old)
            print(f"<KITTY:{data.hex()}>", flush=True)
            """
        )
        let secret = "local-secret"
        // Hex of the protocol's base64 payload for "local-secret".
        let encodedSecret = "6247396a595777746332566a636d5630"
        for blocked in [false, true] {
            let view = makeSurface(
                app: appHandle,
                configuration: TerminalSurfaceConfiguration(
                    command: try pythonCommand(scriptURL.path)
                )
            )
            view.blocksClipboardReads = blocked
            pasteboard.clearContents()
            pasteboard.setString(secret, forType: .string)
            _ = hostInWindow(view)
            waitForViewportText("<KITTY:", in: view)
            let output = readViewportText(from: view)
            // OSC 5522 replies prove the request reached the clipboard path.
            XCTAssertTrue(output.contains("1b5d353532323b"), output)
            XCTAssertEqual(output.contains(encodedSecret), !blocked, output)
        }
    }

    func testRemoteSurfaceWritesOSC52CopyToPasteboard() throws {
        let runtime = try runtimeWithTerminalConfig(
            "clipboard-write = allow\n"
        )
        let appHandle = try requireAppHandle(from: runtime)
        let copiedText = "remote tmux copy"
        let encodedText = Data(copiedText.utf8).base64EncodedString()
        let scriptURL = makeExecutableScript(
            """
            #!/usr/bin/env python3
            import os

            os.write(1, b"\\x1b]52;c;\(encodedText)\\x07")
            print("<WROTE>", flush=True)
            """
        )
        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration(
                command: try pythonCommand(scriptURL.path)
            )
        )
        view.blocksClipboardReads = true
        var diagnostics: [
            LibghosttyRuntime.OSC52ClipboardWriteDiagnostic
        ] = []
        LibghosttyRuntime.osc52ClipboardWriteDiagnosticObserver = {
            diagnostics.append($0)
        }

        pasteboard.clearContents()

        _ = hostInWindow(view)
        waitUntil(timeout: 5.0) { view.error == nil }
        waitForViewportText("<WROTE>", in: view)
        waitUntil(timeout: 3.0) {
            self.pasteboard.string(forType: .string) == copiedText
        }

        XCTAssertEqual(
            pasteboard.string(forType: .string),
            copiedText,
            "OSC 52 copy from a remote surface must reach the Mac clipboard."
        )
        XCTAssertEqual(
            diagnostics.last,
            .written(
                entryCount: 1,
                byteCount: copiedText.utf8.count
            )
        )
    }

    func testOSC52ClipboardDiagnosticReportsPasteboardRejection() {
        pasteboard.acceptsWrites = false
        let copiedText = "clipboard write"

        let diagnostic = LibghosttyRuntime.writeClipboardEntries(
            [
                .init(mime: "text/plain", data: copiedText),
                .init(
                    mime: LibghosttyRuntime.osc52ClipboardWriteMIME,
                    data: ""
                ),
            ],
            to: pasteboard
        )

        XCTAssertEqual(
            diagnostic,
            .pasteboardRejected(
                entryCount: 1,
                byteCount: copiedText.utf8.count
            )
        )
    }

    func testFocusDidChangeSkipsFocusSetterWhenPaneInputSinkIsSet() throws {
        let appHandle = try requireAppHandle()
        let previousSetter = TerminalSurfaceView.focusSetter
        var focusSetterCalls: [Bool] = []
        TerminalSurfaceView.focusSetter = { _, focused in
            focusSetterCalls.append(focused)
        }
        defer { TerminalSurfaceView.focusSetter = previousSetter }

        let view = makeSurface(
            app: appHandle,
            configuration: TerminalSurfaceConfiguration()
        )
        view.tmuxPaneInputSink = { _ in }
        _ = hostInWindow(view)

        view.focusDidChange(false)
        view.focusDidChange(true)

        XCTAssertTrue(
            focusSetterCalls.isEmpty,
            "focusSetter must never be invoked for a pane-routed surface, across mount and focus transitions."
        )
    }

    private func assertInteractiveControlChordMovement(
        configuration: TerminalSurfaceConfiguration,
        hostMode: HostMode,
        eventRoute: EventRoute = .window,
        textBeforeChord: String,
        chordCharacters: String,
        chordKey: String,
        chordKeyCode: UInt16,
        successText: String,
        commandNotFoundText: String,
        chordName: String,
        hostWindowBuilder: ((TerminalSurfaceView, CGSize) -> NSWindow)? = nil
    ) throws {
        let appHandle = try requireAppHandle()

        let view = makeSurface(
            app: appHandle,
            configuration: configuration
        )
        let window = if let hostWindowBuilder {
            hostWindowBuilder(view, CGSize(width: 800, height: 600))
        } else {
            hostWindow(
                for: view,
                mode: hostMode,
                size: CGSize(width: 800, height: 600)
            )
        }
        waitForViewportText("PROMPT> ", in: view, timeout: 10.0)

        typeText(textBeforeChord, into: view, window: window)
        dispatch(
            makeKeyEvent(
                characters: chordCharacters,
                charactersIgnoringModifiers: chordKey,
                modifiers: [.control],
                keyCode: chordKeyCode,
                windowNumber: window.windowNumber
            ),
            to: window,
            route: eventRoute
        )
        settleInputPipeline()
        typeText("X\r", into: view, window: window)

        waitUntil(timeout: 10.0) {
            self.interactiveChordTextMatches(
                in: view,
                successText: successText,
                commandNotFoundText: commandNotFoundText
            )
        }

        let contents = readViewportText(from: view)
        XCTAssertTrue(
            interactiveChordTextMatches(
                in: view,
                successText: successText,
                commandNotFoundText: commandNotFoundText
            ),
            "Expected \(chordName) to move cursor before inserting X in \(hostMode). Contents: \(contents)"
        )
    }

    private func assertInteractiveControlAMovesToBeginningOfLine(
        configuration: TerminalSurfaceConfiguration,
        hostMode: HostMode,
        eventRoute: EventRoute = .window,
        commandNotFoundText: String,
        hostWindowBuilder: ((TerminalSurfaceView, CGSize) -> NSWindow)? = nil
    ) throws {
        try assertInteractiveControlChordMovement(
            configuration: configuration,
            hostMode: hostMode,
            eventRoute: eventRoute,
            textBeforeChord: "echo abc",
            chordCharacters: "\u{1}",
            chordKey: "a",
            chordKeyCode: 0,
            successText: "PROMPT> Xecho abc",
            commandNotFoundText: commandNotFoundText,
            chordName: "Ctrl-A",
            hostWindowBuilder: hostWindowBuilder
        )
    }

    private func assertInteractiveControlEMovesToEndOfLine(
        configuration: TerminalSurfaceConfiguration,
        hostMode: HostMode,
        eventRoute: EventRoute = .window,
        commandNotFoundText: String,
        hostWindowBuilder: ((TerminalSurfaceView, CGSize) -> NSWindow)? = nil
    ) throws {
        try assertInteractiveControlChordMovement(
            configuration: configuration,
            hostMode: hostMode,
            eventRoute: eventRoute,
            textBeforeChord: "abc",
            chordCharacters: "\u{5}",
            chordKey: "e",
            chordKeyCode: 14,
            successText: "PROMPT> abcX",
            commandNotFoundText: commandNotFoundText,
            chordName: "Ctrl-E",
            hostWindowBuilder: hostWindowBuilder
        )
    }

}
