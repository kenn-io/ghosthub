import AppKit
import Foundation
import GhosttyKit
import XCTest
@testable import GhosthubTerminal
@testable import GhosthubTerminalSupport

/// Drives real Command-clicks through AppKit, libghostty's link matcher, and
/// the runtime's OPEN_URL routing.
@MainActor
final class TerminalLinkClickTests: XCTestCase {
    private static var retainedRuntime: LibghosttyRuntime?
    private var surfaces: [TerminalSurfaceView] = []
    private var windows: [NSWindow] = []

    override func setUp() async throws {
        try await super.setUp()
        try skipUnlessLibghosttyReady()
    }

    override func tearDown() async throws {
        for window in windows {
            window.orderOut(nil)
            window.contentView = nil
        }
        windows.removeAll()
        for surface in surfaces {
            await surface.shutdown()
        }
        surfaces.removeAll()
        try await super.tearDown()
    }

    func testCommandClickDeliversMatchedRelativePathUnresolved() throws {
        // Upstream joins a relative match to the reported folder when that
        // file exists on this Mac. Give it one, so only the bootstrap patch
        // keeps the text unresolved.
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("link-relative-\(UUID().uuidString)")
        try FileManager.default.createDirectory(
            at: directory.appendingPathComponent("out"),
            withIntermediateDirectories: true
        )
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        try Data("png".utf8).write(to: directory.appendingPathComponent("out/plot.png"))
        let view = try showSurface(
            printf: #"\033]7;file://localhost"# + directory.path + #"\033\\out/plot.png\n"#,
            expectedText: "out/plot.png"
        )
        waitUntil { view.pwd == directory.path }
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try commandClick(view, column: 2)
        waitUntil { !requests.isEmpty }

        XCTAssertEqual(
            requests.map { [$0.text, "\($0.kind)"] },
            [["out/plot.png", "\(TerminalLinkKind.unknown)"]]
        )
    }

    func testCommandClickReportsWhereTheLinkStarts() throws {
        let view = try showSurface(
            printf: #"first line\n  see out/plot.png\n"#,
            expectedText: "see out/plot.png"
        )
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try commandClick(view, column: 10, row: 1)
        waitUntil { !requests.isEmpty }

        let cell = try XCTUnwrap(requests.first?.cell)
        XCTAssertEqual([cell.column, cell.row], [6, 1])
        let surface = try XCTUnwrap(view.surfaceHandle)
        let size = ghostty_surface_size(surface)
        XCTAssertEqual([cell.columns, cell.rows], [Int(size.columns), Int(size.rows)])
    }

    func testLinkBesideTmuxPaneBorderStartsAfterTheBorder() throws {
        // Side-by-side tmux panes put a `│` between their text.
        let view = try showSurface(
            printf: "left/a.txt\u{2502}out/plot.png\\n",
            expectedText: "out/plot.png"
        )
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try commandClick(view, column: 14)
        waitUntil { !requests.isEmpty }

        XCTAssertEqual(requests.first?.text, "out/plot.png")
        XCTAssertEqual(requests.first?.cell?.column, 11)
    }

    func testCommandClickOpensLinkWhileProgramReportsMouse() throws {
        let view = try showSurface(
            printing: "/srv/report.pdf",
            enablingMouseReporting: true
        )
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try commandClick(view, column: 3)
        waitUntil { !requests.isEmpty }

        XCTAssertEqual(
            requests.map { [$0.text, "\($0.kind)"] },
            [["/srv/report.pdf", "\(TerminalLinkKind.unknown)"]]
        )
    }

    func testCommandClickDeliversOSC8Target() throws {
        let view = try showSurface(
            printf: #"\033]8;;file:///srv/a%%20b.png\033\\label-text\033]8;;\033\\\n"#
        )
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try commandClick(view, column: 2)
        waitUntil { !requests.isEmpty }

        XCTAssertEqual(
            requests.map { [$0.text, "\($0.kind)"] },
            [["file:///srv/a%20b.png", "\(TerminalLinkKind.osc8)"]]
        )
    }

    func testPlainClickDoesNotOpenLink() throws {
        let view = try showSurface(printing: "out/plot.png")
        var requests: [TerminalLinkOpenRequest] = []
        view.linkOpenHandler = { requests.append($0) }

        try click(view, column: 2, modifiers: [])
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))

        XCTAssertTrue(requests.isEmpty)
    }

    func testSurfaceWithoutHandlerOpensExistingLocalFile() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("link-click-\(UUID().uuidString)")
        try FileManager.default.createDirectory(
            at: directory,
            withIntermediateDirectories: true
        )
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("notes.txt")
        try Data("hello".utf8).write(to: file)

        let originalOpener = LibghosttyRuntime.urlOpener
        var opened: [URL] = []
        LibghosttyRuntime.urlOpener = { url in
            opened.append(url)
            return true
        }
        defer { LibghosttyRuntime.urlOpener = originalOpener }

        let view = try showSurface(
            printing: "./notes.txt",
            workingDirectory: directory.path
        )
        try commandClick(view, column: 2)
        waitUntil { !opened.isEmpty }

        XCTAssertEqual(
            opened.map(\.standardizedFileURL.path),
            [directory.appendingPathComponent("./notes.txt").standardizedFileURL.path]
        )
    }

    // MARK: - Helpers

    private func runtime() -> LibghosttyRuntime {
        if Self.retainedRuntime == nil {
            let (pipeline, _) = makeIsolatedSurfacePipeline()
            Self.retainedRuntime = LibghosttyRuntime(pipeline: pipeline)
        }
        return Self.retainedRuntime!
    }

    private func showSurface(
        printing text: String,
        enablingMouseReporting: Bool = false,
        workingDirectory: String? = nil
    ) throws -> TerminalSurfaceView {
        let mouse = enablingMouseReporting ? #"\033[?1000h\033[?1006h"# : ""
        return try showSurface(
            printf: "\(mouse)\(text)\\n",
            workingDirectory: workingDirectory,
            expectedText: text
        )
    }

    private func showSurface(
        printf format: String,
        workingDirectory: String? = nil,
        expectedText: String? = nil
    ) throws -> TerminalSurfaceView {
        let app = try XCTUnwrap(runtime().unsafeAppHandle)
        let quoted = "'" + format.replacingOccurrences(of: "'", with: #"'\''"#) + "'"
        let view = TerminalSurfaceView(
            app: app,
            configuration: TerminalSurfaceConfiguration(
                workingDirectory: workingDirectory,
                command: "printf \(quoted); exec sleep 60"
            )
        )
        surfaces.append(view)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 400),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        windows.append(window)
        window.contentView = view
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
        view.focusDidChange(true)
        view.sizeDidChange(window.contentLayoutRect.size)
        let surface = try XCTUnwrap(view.surfaceHandle)
        waitUntil(timeout: 5) {
            ghostty_surface_size(surface).cell_width_px > 0
                && self.screenText(view).contains(expectedText ?? "label-text")
        }
        return view
    }

    private func screenText(_ view: TerminalSurfaceView) -> String {
        guard let surface = view.surfaceHandle else { return "" }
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

    private func commandClick(_ view: TerminalSurfaceView, column: Int, row: Int = 0) throws {
        try click(view, column: column, row: row, modifiers: [.command])
    }

    private func click(
        _ view: TerminalSurfaceView,
        column: Int,
        row: Int = 0,
        modifiers: NSEvent.ModifierFlags
    ) throws {
        let window = try XCTUnwrap(view.window)
        let surface = try XCTUnwrap(view.surfaceHandle)
        let size = ghostty_surface_size(surface)
        let scale = window.backingScaleFactor
        let cellWidth = Double(size.cell_width_px) / scale
        let cellHeight = Double(size.cell_height_px) / scale
        let paddingX = (Double(size.width_px) / scale
            - cellWidth * Double(size.columns)) / 2
        let paddingY = (Double(size.height_px) / scale
            - cellHeight * Double(size.rows)) / 2
        let point = NSPoint(
            x: paddingX + cellWidth * (Double(column) + 0.5),
            y: view.frame.height - paddingY - cellHeight * (Double(row) + 0.5)
        )
        let location = view.convert(point, to: nil)
        func event(_ type: NSEvent.EventType, _ number: Int) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(
                with: type,
                location: location,
                modifierFlags: modifiers,
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: number,
                clickCount: type == .mouseMoved ? 0 : 1,
                pressure: type == .leftMouseDown ? 1 : 0
            ))
        }
        let flags = try XCTUnwrap(NSEvent.keyEvent(
            with: .flagsChanged,
            location: location,
            modifierFlags: modifiers,
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "",
            charactersIgnoringModifiers: "",
            isARepeat: false,
            keyCode: 0x37
        ))
        view.mouseEntered(with: try event(.mouseMoved, 1))
        view.flagsChanged(with: flags)
        view.mouseMoved(with: try event(.mouseMoved, 2))
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        view.mouseDown(with: try event(.leftMouseDown, 3))
        view.mouseUp(with: try event(.leftMouseUp, 4))
    }

    private func waitUntil(
        timeout: TimeInterval = 2.0,
        file: StaticString = #filePath,
        line: UInt = #line,
        condition: () -> Bool
    ) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if condition() {
                return
            }
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        XCTFail("Timed out waiting for condition", file: file, line: line)
    }
}
