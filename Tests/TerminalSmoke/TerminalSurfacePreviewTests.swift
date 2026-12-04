import AppKit
import CoreVideo
import Darwin
import GhosttyKit
import GhosthubTmux
import GhosthubTransport
import IOSurface
import os
import SwiftUI
import XCTest
@testable import GhosthubApp
@testable import GhosthubTerminal
@testable import GhosthubTerminalSupport

@MainActor
final class TerminalSurfacePreviewTests: XCTestCase {
    private static var retainedRuntime: LibghosttyRuntime?
    private var surfaces: [TerminalSurfaceView] = []

    override func setUpWithError() throws {
        try super.setUpWithError()
        try skipUnlessLibghosttyReady()
    }

    override func tearDown() async throws {
        for surface in surfaces {
            await surface.shutdown()
        }
        surfaces.removeAll()
        try await super.tearDown()
    }

    func testSurfaceShutdownStopsChildProcessGroup() async throws {
        let view = try makeSurface()
        let launchDeadline = Date().addingTimeInterval(5)
        while view.childProcessID == nil, Date() < launchDeadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        let childPID = try XCTUnwrap(view.childProcessID)
        // A published PID can still share the runner's group until setsid().
        var processGroup = getpgid(childPID)
        while processGroup != childPID, Date() < launchDeadline {
            try await Task.sleep(for: .milliseconds(20))
            processGroup = getpgid(childPID)
        }
        guard processGroup == childPID else {
            return XCTFail(
                "Child \(childPID) did not establish its process group; "
                    + "group=\(processGroup), runnerGroup=\(getpgrp())"
            )
        }

        await view.shutdown()

        let deadline = Date().addingTimeInterval(2)
        while kill(-processGroup, 0) == 0, Date() < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        let groupResult = kill(-processGroup, 0)
        let groupError = errno
        XCTAssertEqual(groupResult, -1, "Child process group \(processGroup) survived shutdown")
        XCTAssertEqual(groupError, ESRCH)
    }

    func testLibghosttyFindSearchesSurfaceOutput() async throws {
        // Keep one writer: an interactive shell can repaint injected output
        // while it starts. This child prints the fixture and stays alive.
        let command = #"printf 'needle one\nneedle two\nneedle three\n'; exec /bin/cat"#
        let view = try makeSurface(configuration: TerminalSurfaceConfiguration(
            command: "/usr/bin/env /bin/sh -c \(shellQuotedCommandArgument(command))"
        ))
        view.installLibghosttyFindController()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let viewportText = { () -> String in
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
        let expectedOutput = "needle one\nneedle two\nneedle three"
        let outputDeadline = Date().addingTimeInterval(5)
        while !viewportText().contains(expectedOutput),
              Date() < outputDeadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        guard viewportText().contains(expectedOutput) else {
            return XCTFail("expected the child to publish all three Find fixture lines")
        }

        let controller = view.terminalFindController
        controller.open()
        controller.updateQuery("needle")
        let deadline = Date().addingTimeInterval(3)
        while Date() < deadline {
            if case .match(total: 3, selected: _) = controller.result {
                break
            }
            try await Task.sleep(for: .milliseconds(20))
        }

        guard case let .match(total, selected) = controller.result else {
            let visibleMatches = viewportText().components(separatedBy: "needle").count - 1
            return XCTFail(
                "expected libghostty to publish a Find match; "
                    + "result=\(controller.result), working=\(controller.isWorking), "
                    + "visible matches=\(visibleMatches)"
            )
        }
        XCTAssertEqual(total, 3)
        XCTAssertNil(selected)
        controller.findNext()
        let navigationDeadline = Date().addingTimeInterval(3)
        while Date() < navigationDeadline {
            if case .match(total: 3, selected: .some) = controller.result {
                break
            }
            try await Task.sleep(for: .milliseconds(20))
        }
        guard case let .match(_, navigatedSelection) = controller.result else {
            return XCTFail("expected libghostty to retain Find results")
        }
        XCTAssertNotNil(navigatedSelection)
        controller.close()
        XCTAssertFalse(controller.isOpen)
        XCTAssertEqual(controller.result, .idle)
    }

    func testBorrowedTmuxFindBarAppearsWhenControllerOpens() throws {
        let surface = try makeSurface()
        let controller = TerminalFindController(
            isAvailable: true,
            sessionProvider: { nil }
        )
        surface.terminalFindController = controller
        let presented = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(),
                hostID: UUID(),
                name: "find-rendering",
                surfaceID: UUID()
            ),
            hostName: "This Mac",
            isRemoteHost: false,
            connectionState: .connected,
            surface: { surface },
            onCloseRequest: {},
            onRetryRequest: {},
            onHostSettingsRequest: {}
        )
        let hostingView = NSHostingView(rootView: presented)
        hostingView.frame = NSRect(x: 0, y: 0, width: 960, height: 640)
        let window = NSWindow(
            contentRect: hostingView.frame,
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentView = hostingView
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }

        controller.open()
        let deadline = Date().addingTimeInterval(1)
        while !containsSearchField(in: hostingView), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        XCTAssertTrue(containsSearchField(in: hostingView))
    }

    func testParkingClosesFindBeforeHidingTheSurface() throws {
        let view = try makeSurface()
        view.installLibghosttyFindController()
        view.terminalFindController.open()

        view.setParkedForPreview(true)

        XCTAssertFalse(view.terminalFindController.isOpen)
        XCTAssertTrue(view.isParkedForPreview)
    }

    func testSnapshotProducesGPUFrameWithoutMutatingSurface() async throws {
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        try waitForIOSurface(in: view)
        let originalSuperview = view.superview
        let originalFrame = view.frame
        let originalSurfaceSize = try XCTUnwrap(view.surfaceSize)
        let ioSurface = try XCTUnwrap(view.layer?.contents as? IOSurface)
        let snapshotter = TerminalSurfaceSnapshotter()

        let captured = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: nil
        )
        let snapshot = try XCTUnwrap(captured)
        let previewFrame = try XCTUnwrap(snapshot.frame)

        XCTAssertEqual(snapshot.captureToken.surfaceID, IOSurfaceGetID(ioSurface))
        XCTAssertEqual(IOSurfaceGetWidth(previewFrame.ioSurface), 320)
        XCTAssertNotNil(
            IOSurfaceCopyValue(previewFrame.ioSurface, kIOSurfaceColorSpace)
        )
        XCTAssertEqual(
            previewFrame.pixelSize,
            TerminalPreviewGeometry.thumbnailSize(
                sourceSize: CGSize(
                    width: IOSurfaceGetWidth(ioSurface),
                    height: IOSurfaceGetHeight(ioSurface)
                ),
                outputWidth: 320
            )
        )
        XCTAssertFalse(previewFrame.ioSurface === ioSurface)
        XCTAssertTrue(view.superview === originalSuperview)
        XCTAssertEqual(view.frame, originalFrame)
        XCTAssertEqual(view.surfaceSize?.width_px, originalSurfaceSize.width_px)
        XCTAssertEqual(view.surfaceSize?.height_px, originalSurfaceSize.height_px)
        XCTAssertNotNil(view.surfaceHandle)
    }

    func testHiddenWindowPreservesPresentedTerminalFrame() async throws {
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        try waitForIOSurface(in: view)

        window.orderOut(nil)
        // Let the renderer process the real window's occlusion notification
        // and release its swap chain before inspecting the presented image.
        try await Task.sleep(for: .milliseconds(300))

        let ioSurface = try XCTUnwrap(view.layer?.contents as? IOSurface)
        var state: IOSurfacePurgeabilityState = []
        XCTAssertEqual(
            ioSurface.setPurgeable(.purgeableKeepCurrent, oldState: &state),
            kIOReturnSuccess
        )
        XCTAssertEqual(
            state, [],
            "The image retained by Core Animation must survive hidden-surface cleanup"
        )
    }

    func testPreviewDisplaysGPUFramesThroughCoreAnimation() throws {
        let firstSurface = try makeIOSurface(width: 400, height: 300)
        let replacementSurface = try makeIOSurface(width: 800, height: 400)
        let firstFrame = TerminalSurfacePreviewFrame(
            ioSurface: firstSurface,
            pixelSize: CGSize(width: 400, height: 300)
        )
        let replacementFrame = TerminalSurfacePreviewFrame(
            ioSurface: replacementSurface,
            pixelSize: CGSize(width: 800, height: 400)
        )
        let preview = TerminalSurfacePreviewView(frame: NSRect(
            x: 0,
            y: 0,
            width: 320,
            height: 200
        ))

        preview.display(firstFrame)

        XCTAssertTrue(
            preview.layer?.contents as? IOSurface === firstSurface
        )
        XCTAssertEqual(preview.layer?.contentsGravity, .resize)
        XCTAssertTrue(preview.layer?.actions?["contents"] is NSNull)

        preview.display(replacementFrame)

        XCTAssertTrue(
            preview.layer?.contents as? IOSurface === replacementSurface
        )
    }

    func testSnapshotPreservesSourceAspectAcrossPreviewShapes() async throws {
        let view = try makeSurface()
        view.layer?.backgroundColor = NSColor.black.cgColor
        let snapshotter = TerminalSurfaceSnapshotter()

        for (sourceSize, expectedOutputSize) in [
            (CGSize(width: 400, height: 300), CGSize(width: 320, height: 240)),
            (CGSize(width: 800, height: 400), CGSize(width: 320, height: 160)),
            (CGSize(width: 320, height: 400), CGSize(width: 320, height: 400)),
            (CGSize(width: 800, height: 200), CGSize(width: 320, height: 80)),
        ] {
            let sourceSurface = try makeIOSurface(
                width: Int(sourceSize.width),
                height: Int(sourceSize.height)
            )
            XCTAssertEqual(IOSurfaceLock(sourceSurface, [], nil), kIOReturnSuccess)
            memset(
                try XCTUnwrap(IOSurfaceGetBaseAddress(sourceSurface)),
                0xFF,
                IOSurfaceGetAllocSize(sourceSurface)
            )
            XCTAssertEqual(IOSurfaceUnlock(sourceSurface, [], nil), kIOReturnSuccess)
            view.layer?.contents = sourceSurface
            let captured = try await snapshotter.snapshot(
                of: view,
                outputWidth: 320,
                previousCaptureToken: nil
            )
            let frame = try XCTUnwrap(captured?.frame)

            XCTAssertEqual(frame.pixelSize, expectedOutputSize)
            XCTAssertEqual(IOSurfaceGetWidth(frame.ioSurface), 320)
            XCTAssertEqual(
                IOSurfaceGetHeight(frame.ioSurface),
                Int(expectedOutputSize.height)
            )
            XCTAssertEqual(IOSurfaceLock(frame.ioSurface, [.readOnly], nil), kIOReturnSuccess)
            let pixels = try XCTUnwrap(IOSurfaceGetBaseAddress(frame.ioSurface))
                .assumingMemoryBound(to: UInt8.self)
            let rowBytes = IOSurfaceGetBytesPerRow(frame.ioSurface)
            let corner = pixels
            let center = pixels
                + Int(expectedOutputSize.height / 2) * rowBytes
                + 160 * 4
            XCTAssertGreaterThan(Int(corner[0]) + Int(corner[1]) + Int(corner[2]), 700)
            XCTAssertGreaterThan(Int(center[0]) + Int(center[1]) + Int(center[2]), 700)
            XCTAssertEqual(
                IOSurfaceUnlock(frame.ioSurface, [.readOnly], nil),
                kIOReturnSuccess
            )
        }
    }

    func testSnapshotUsesMetalCompatibleStrideForOddOutputWidth() async throws {
        let view = try makeSurface()
        let sourceSurface = try makeIOSurface(width: 400, height: 300)
        XCTAssertEqual(IOSurfaceLock(sourceSurface, [], nil), kIOReturnSuccess)
        memset(
            try XCTUnwrap(IOSurfaceGetBaseAddress(sourceSurface)),
            0xFF,
            IOSurfaceGetAllocSize(sourceSurface)
        )
        XCTAssertEqual(IOSurfaceUnlock(sourceSurface, [], nil), kIOReturnSuccess)
        view.layer?.contents = sourceSurface

        let captured = try await TerminalSurfaceSnapshotter().snapshot(
            of: view,
            outputWidth: 301,
            previousCaptureToken: nil
        )
        let frame = try XCTUnwrap(captured?.frame)
        XCTAssertEqual(frame.pixelSize, CGSize(width: 301, height: 226))
        XCTAssertEqual(IOSurfaceGetBytesPerRow(frame.ioSurface) % 16, 0)
        XCTAssertEqual(IOSurfaceLock(frame.ioSurface, [.readOnly], nil), kIOReturnSuccess)
        let center = try XCTUnwrap(IOSurfaceGetBaseAddress(frame.ioSurface))
            .assumingMemoryBound(to: UInt8.self)
            + 113 * IOSurfaceGetBytesPerRow(frame.ioSurface)
            + 150 * 4
        XCTAssertGreaterThan(Int(center[0]) + Int(center[1]) + Int(center[2]), 700)
        XCTAssertEqual(
            IOSurfaceUnlock(frame.ioSurface, [.readOnly], nil),
            kIOReturnSuccess
        )
    }

    func testSnapshotSkipsAnUnchangedIOSurfaceToken() async throws {
        let view = try makeSurface()
        view.layer?.contents = try makeIOSurface()
        let stableToken = TerminalSurfaceCaptureToken(
            surfaceID: 1,
            seed: 1
        )
        let snapshotter = TerminalSurfaceSnapshotter { _ in stableToken }
        let captured = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: nil
        )
        let first = try XCTUnwrap(captured)
        XCTAssertEqual(first.captureToken, stableToken)

        let unchanged = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: first.captureToken
        )

        XCTAssertNil(unchanged)
    }

    func testSnapshotRetriesAnIOSurfaceGenerationChange() async throws {
        let view = try makeSurface()
        let ioSurface = try makeIOSurface()
        view.layer?.contents = ioSurface
        let surfaceID = IOSurfaceGetID(ioSurface)
        let tokenReads = OSAllocatedUnfairLock(initialState: 0)
        let snapshotter = TerminalSurfaceSnapshotter(captureToken: { _ in
            tokenReads.withLock { reads in
                defer { reads += 1 }
                return TerminalSurfaceCaptureToken(
                    surfaceID: surfaceID,
                    seed: reads == 0 ? 1 : 2
                )
            }
        })

        let captured = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: nil
        )

        XCTAssertEqual(captured?.captureToken.seed, 2)
        XCTAssertEqual(tokenReads.withLock { $0 }, 4)
    }

    func testSnapshotCapturesReplacementIOSurfaceWithRepeatedSeed() async throws {
        let view = try makeSurface()
        let firstSurface = try makeIOSurface()
        let replacementSurface = try makeIOSurface()
        XCTAssertNotEqual(
            IOSurfaceGetID(firstSurface),
            IOSurfaceGetID(replacementSurface)
        )
        XCTAssertEqual(
            IOSurfaceGetSeed(firstSurface),
            IOSurfaceGetSeed(replacementSurface)
        )
        view.layer?.contents = firstSurface
        let snapshotter = TerminalSurfaceSnapshotter()
        let firstCapture = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: nil
        )
        let first = try XCTUnwrap(firstCapture)

        view.layer?.contents = replacementSurface
        let replacement = try await snapshotter.snapshot(
            of: view,
            outputWidth: 320,
            previousCaptureToken: first.captureToken
        )

        XCTAssertNotNil(replacement)
        XCTAssertEqual(
            replacement?.captureToken.surfaceID,
            IOSurfaceGetID(replacementSurface)
        )
    }

    func testFreshSnapshotBypassesAnInFlightCoalescedRequest() async throws {
        let view = try makeSurface()
        let ioSurface = try makeIOSurface()
        view.layer?.contents = ioSurface
        let surfaceID = IOSurfaceGetID(ioSurface)
        let firstReadStarted = expectation(description: "first capture started")
        let freshReadStarted = expectation(description: "fresh capture started")
        let releaseFirstRead = DispatchSemaphore(value: 0)
        let tokenReads = OSAllocatedUnfairLock(initialState: 0)
        let snapshotter = TerminalSurfaceSnapshotter(captureToken: { _ in
            let read = tokenReads.withLock { reads in
                reads += 1
                return reads
            }
            if read == 1 {
                firstReadStarted.fulfill()
                releaseFirstRead.wait()
                return TerminalSurfaceCaptureToken(
                    surfaceID: surfaceID,
                    seed: 1
                )
            }
            if read == 2 {
                freshReadStarted.fulfill()
            }
            return TerminalSurfaceCaptureToken(
                surfaceID: surfaceID,
                seed: 2
            )
        })
        let first = Task {
            try await snapshotter.snapshot(
                of: view,
                outputWidth: 320,
                previousCaptureToken: nil
            )
        }
        await fulfillment(of: [firstReadStarted], timeout: 1)
        defer { first.cancel() }

        let fresh = Task {
            try await snapshotter.snapshot(
                of: view,
                outputWidth: 320,
                previousCaptureToken: nil,
                coalescesInFlight: false
            )
        }
        await fulfillment(of: [freshReadStarted], timeout: 1)
        releaseFirstRead.signal()
        let snapshot = try await fresh.value

        XCTAssertEqual(snapshot?.captureToken.seed, 2)
    }

    func testSnapshotRejectsMissingContentsWithoutMutatingSurface() async throws {
        let view = try makeSurface()
        view.layer?.contents = nil
        let originalFrame = view.frame

        do {
            _ = try await TerminalSurfaceSnapshotter().snapshot(
                of: view,
                outputWidth: 320,
                previousCaptureToken: nil
            )
            XCTFail("Expected missing IOSurface failure")
        } catch {
            XCTAssertEqual(error as? TerminalSurfaceSnapshotError, .missingIOSurface)
        }
        XCTAssertEqual(view.frame, originalFrame)
        XCTAssertNil(view.superview)
    }

    func testSnapshotRejectsZeroOutputSize() async throws {
        let view = try makeSurface()

        do {
            _ = try await TerminalSurfaceSnapshotter().snapshot(
                of: view,
                outputWidth: 0,
                previousCaptureToken: nil
            )
            XCTFail("Expected invalid output size failure")
        } catch {
            XCTAssertEqual(
                error as? TerminalSurfaceSnapshotError,
                .invalidOutputSize
            )
        }
    }

    func testParkedStateResignsFocusWithoutMutatingKeyViewLinks() throws {
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let nextView = NSButton(title: "Next", target: nil, action: nil)
        view.nextKeyView = nextView
        nextView.nextKeyView = view
        XCTAssertTrue(window.firstResponder === view)

        view.setParkedForPreview(true)

        XCTAssertTrue(view.isParkedForPreview)
        XCTAssertFalse(view.acceptsFirstResponder)
        XCTAssertFalse(view.canBecomeKeyView)
        XCTAssertFalse(window.firstResponder === view)
        XCTAssertFalse(view.focused)
        XCTAssertTrue(view.nextKeyView === nextView)
        XCTAssertTrue(nextView.nextKeyView === view)

        view.setParkedForPreview(false)

        XCTAssertFalse(view.isParkedForPreview)
        XCTAssertTrue(view.acceptsFirstResponder)
        XCTAssertTrue(view.canBecomeKeyView)
        XCTAssertFalse(window.firstResponder === view)
        XCTAssertTrue(view.nextKeyView === nextView)
        XCTAssertTrue(nextView.nextKeyView === view)
    }

    func testParkedStateSuppressesPointerTrackingAndDelivery() throws {
        let originalButtonSender = TerminalMouseEventHandler.mouseButtonSender
        let originalSender = TerminalMouseEventHandler.mousePositionSender
        let originalPressureSender = TerminalMouseEventHandler.mousePressureSender
        var buttonActions: [UInt32] = []
        var positions: [(Double, Double)] = []
        var pressureStages: [UInt32] = []
        TerminalMouseEventHandler.mouseButtonSender = {
            _, action, _, _ in
            buttonActions.append(action.rawValue)
            return true
        }
        TerminalMouseEventHandler.mousePositionSender = { _, x, y, _ in
            positions.append((x, y))
        }
        TerminalMouseEventHandler.mousePressureSender = { _, stage, _ in
            pressureStages.append(stage)
        }
        defer {
            TerminalMouseEventHandler.mouseButtonSender = originalButtonSender
            TerminalMouseEventHandler.mousePositionSender = originalSender
            TerminalMouseEventHandler.mousePressureSender = originalPressureSender
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        view.updateTrackingAreas()
        XCTAssertFalse(view.trackingAreas.isEmpty)
        let event = try XCTUnwrap(NSEvent.mouseEvent(
            with: .mouseMoved,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 0,
            pressure: 0
        ))
        let mouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 1
        ))
        view.mouseDown(with: mouseDown)

        view.setParkedForPreview(true)
        view.mouseMoved(with: event)

        XCTAssertTrue(view.trackingAreas.isEmpty)
        XCTAssertEqual(buttonActions, [
            GHOSTTY_MOUSE_PRESS.rawValue,
            GHOSTTY_MOUSE_RELEASE.rawValue,
        ])
        XCTAssertEqual(pressureStages, [0])
        XCTAssertEqual(positions.count, 2)
        XCTAssertEqual(positions.last?.0, -1)
        XCTAssertEqual(positions.last?.1, -1)

        view.setParkedForPreview(false)
        view.mouseMoved(with: event)

        XCTAssertFalse(view.trackingAreas.isEmpty)
        XCTAssertEqual(positions.count, 3)
    }

    func testCommandPointerEventsUseLatestDraggedLocation() throws {
        // Command bypasses a program's mouse reporting only while the
        // program captures the mouse.
        let originalCaptureQuery = TerminalMouseEventHandler.mouseCaptureQuery
        TerminalMouseEventHandler.mouseCaptureQuery = { _ in true }
        defer { TerminalMouseEventHandler.mouseCaptureQuery = originalCaptureQuery }
        let originalButtonSender = TerminalMouseEventHandler.mouseButtonSender
        let originalPositionSender =
            TerminalMouseEventHandler.mousePositionSender
        var buttonModifiers: [UInt32] = []
        var positions: [(Double, Double, UInt32)] = []
        TerminalMouseEventHandler.mouseButtonSender = {
            _, _, button, mods in
            if button.rawValue == GHOSTTY_MOUSE_LEFT.rawValue {
                buttonModifiers.append(mods.rawValue)
            }
            return true
        }
        TerminalMouseEventHandler.mousePositionSender = {
            _, x, y, mods in
            positions.append((x, y, mods.rawValue))
        }
        defer {
            TerminalMouseEventHandler.mouseButtonSender = originalButtonSender
            TerminalMouseEventHandler.mousePositionSender =
                originalPositionSender
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let commandChanged = try XCTUnwrap(NSEvent.keyEvent(
            with: .flagsChanged,
            location: .zero,
            modifierFlags: [.command],
            timestamp: 0.9,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "",
            charactersIgnoringModifiers: "",
            isARepeat: false,
            keyCode: 0x37
        ))
        let mouseMoved = try XCTUnwrap(NSEvent.mouseEvent(
            with: .mouseMoved,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 0,
            pressure: 0
        ))
        let dragMouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 3,
            clickCount: 1,
            pressure: 1
        ))
        let mouseDragged = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDragged,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [],
            timestamp: 1.1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 4,
            clickCount: 1,
            pressure: 1
        ))
        let dragMouseUp = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [],
            timestamp: 1.2,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 5,
            clickCount: 1,
            pressure: 0
        ))
        let commandMouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [.command],
            timestamp: 1.3,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 6,
            clickCount: 1,
            pressure: 1
        ))
        let commandMouseUp = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [.command],
            timestamp: 1.4,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 7,
            clickCount: 1,
            pressure: 0
        ))

        view.mouseEntered(with: mouseMoved)
        view.mouseMoved(with: mouseMoved)
        view.mouseDown(with: dragMouseDown)
        view.mouseDragged(with: mouseDragged)
        view.mouseUp(with: dragMouseUp)
        positions.removeAll()
        buttonModifiers.removeAll()
        view.flagsChanged(with: commandChanged)
        view.mouseDown(with: commandMouseDown)
        view.mouseUp(with: commandMouseUp)

        XCTAssertEqual(positions.count, 2)
        for position in positions {
            XCTAssertEqual(position.0, 40)
            XCTAssertEqual(position.1, Double(view.frame.height) - 40)
        }
        XCTAssertEqual(buttonModifiers.count, 2)
        for modifier in positions.map(\.2) + buttonModifiers {
            XCTAssertNotEqual(
                modifier & GHOSTTY_MODS_SUPER.rawValue,
                0
            )
            XCTAssertNotEqual(
                modifier & GHOSTTY_MODS_SHIFT.rawValue,
                0
            )
        }
    }

    func testCommandMouseDownSendsPositionBeforePressWithoutMovement() throws {
        // Command bypasses a program's mouse reporting only while the
        // program captures the mouse.
        let originalCaptureQuery = TerminalMouseEventHandler.mouseCaptureQuery
        TerminalMouseEventHandler.mouseCaptureQuery = { _ in true }
        defer { TerminalMouseEventHandler.mouseCaptureQuery = originalCaptureQuery }
        let originalButtonSender = TerminalMouseEventHandler.mouseButtonSender
        let originalPositionSender =
            TerminalMouseEventHandler.mousePositionSender
        var sequence: [String] = []
        var position: (Double, Double, UInt32)?
        TerminalMouseEventHandler.mouseButtonSender = {
            _, action, button, _ in
            if action.rawValue == GHOSTTY_MOUSE_PRESS.rawValue,
               button.rawValue == GHOSTTY_MOUSE_LEFT.rawValue {
                sequence.append("press")
            }
            return true
        }
        TerminalMouseEventHandler.mousePositionSender = {
            _, x, y, mods in
            sequence.append("position")
            position = (x, y, mods.rawValue)
        }
        defer {
            TerminalMouseEventHandler.mouseButtonSender = originalButtonSender
            TerminalMouseEventHandler.mousePositionSender =
                originalPositionSender
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let mouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 20, y: 30),
            modifierFlags: [.command],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1
        ))

        view.mouseDown(with: mouseDown)

        let sentPosition = try XCTUnwrap(position)
        XCTAssertEqual(sequence, ["position", "press"])
        XCTAssertEqual(sentPosition.0, 20)
        XCTAssertEqual(sentPosition.1, Double(view.frame.height) - 30)
        XCTAssertNotEqual(
            sentPosition.2 & GHOSTTY_MODS_SUPER.rawValue,
            0
        )
        XCTAssertNotEqual(
            sentPosition.2 & GHOSTTY_MODS_SHIFT.rawValue,
            0
        )
    }

    func testLeftMouseGestureKeepsInitialCaptureRouteWhenCommandChanges() throws {
        let originalButtonSender = TerminalMouseEventHandler.mouseButtonSender
        let originalPositionSender =
            TerminalMouseEventHandler.mousePositionSender
        var buttonEvents: [(UInt32, UInt32)] = []
        var positionModifiers: [UInt32] = []
        TerminalMouseEventHandler.mouseButtonSender = {
            _, action, button, mods in
            if button.rawValue == GHOSTTY_MOUSE_LEFT.rawValue {
                buttonEvents.append((action.rawValue, mods.rawValue))
            }
            return true
        }
        TerminalMouseEventHandler.mousePositionSender = {
            _, _, _, mods in
            positionModifiers.append(mods.rawValue)
        }
        defer {
            TerminalMouseEventHandler.mouseButtonSender = originalButtonSender
            TerminalMouseEventHandler.mousePositionSender =
                originalPositionSender
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let mouseMoved = try XCTUnwrap(NSEvent.mouseEvent(
            with: .mouseMoved,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 0,
            pressure: 0
        ))
        let mouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [],
            timestamp: 1.1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 1
        ))
        let commandChanged = try XCTUnwrap(NSEvent.keyEvent(
            with: .flagsChanged,
            location: .zero,
            modifierFlags: [.command],
            timestamp: 1.2,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "",
            charactersIgnoringModifiers: "",
            isARepeat: false,
            keyCode: 0x37
        ))
        let mouseDragged = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDragged,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [.command],
            timestamp: 1.3,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 3,
            clickCount: 1,
            pressure: 1
        ))
        let mouseUp = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: NSPoint(x: 40, y: 40),
            modifierFlags: [.command],
            timestamp: 1.4,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 4,
            clickCount: 1,
            pressure: 0
        ))

        view.mouseMoved(with: mouseMoved)
        view.mouseDown(with: mouseDown)
        positionModifiers.removeAll()
        view.flagsChanged(with: commandChanged)
        view.mouseDragged(with: mouseDragged)
        view.mouseUp(with: mouseUp)

        XCTAssertEqual(buttonEvents.count, 2)
        XCTAssertEqual(buttonEvents[0].0, GHOSTTY_MOUSE_PRESS.rawValue)
        XCTAssertEqual(buttonEvents[1].0, GHOSTTY_MOUSE_RELEASE.rawValue)
        XCTAssertEqual(
            buttonEvents[0].1 & GHOSTTY_MODS_SHIFT.rawValue,
            0
        )
        XCTAssertEqual(
            buttonEvents[1].1 & GHOSTTY_MODS_SHIFT.rawValue,
            0
        )
        XCTAssertEqual(
            buttonEvents[1].1 & GHOSTTY_MODS_SUPER.rawValue,
            GHOSTTY_MODS_SUPER.rawValue
        )
        XCTAssertEqual(positionModifiers.count, 2)
        for modifiers in positionModifiers {
            XCTAssertEqual(modifiers & GHOSTTY_MODS_SHIFT.rawValue, 0)
            XCTAssertEqual(
                modifiers & GHOSTTY_MODS_SUPER.rawValue,
                GHOSTTY_MODS_SUPER.rawValue
            )
        }
    }

    func testParkingReleasesUnconsumedRightPressWithOriginalModifiers() throws {
        let originalButtonSender = TerminalMouseEventHandler.mouseButtonSender
        var actions: [(UInt32, UInt32, UInt32)] = []
        TerminalMouseEventHandler.mouseButtonSender = {
            _, action, button, modifiers in
            actions.append((action.rawValue, button.rawValue, modifiers.rawValue))
            return action.rawValue != GHOSTTY_MOUSE_PRESS.rawValue
        }
        defer {
            TerminalMouseEventHandler.mouseButtonSender = originalButtonSender
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let rightMouseDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .rightMouseDown,
            location: NSPoint(x: 20, y: 20),
            modifierFlags: [.shift],
            timestamp: 1,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 3,
            clickCount: 1,
            pressure: 1
        ))

        view.rightMouseDown(with: rightMouseDown)
        view.setParkedForPreview(true)

        XCTAssertEqual(actions.count, 2)
        XCTAssertEqual(actions[0].0, GHOSTTY_MOUSE_PRESS.rawValue)
        XCTAssertEqual(actions[0].1, GHOSTTY_MOUSE_RIGHT.rawValue)
        XCTAssertEqual(actions[1].0, GHOSTTY_MOUSE_RELEASE.rawValue)
        XCTAssertEqual(actions[1].1, GHOSTTY_MOUSE_RIGHT.rawValue)
        XCTAssertEqual(actions[1].2, actions[0].2)
    }

    func testParkingHostIsNoninteractiveAndPreservesSurfaceSize() throws {
        let originalOcclusionSetter = TerminalSurfaceView.occlusionSetter
        let originalSizeSetter = TerminalSurfaceView.sizeSetter
        let originalContentScaleSetter = TerminalSurfaceView.contentScaleSetter
        var occlusionStates: [Bool] = []
        var surfaceSizes: [(UInt32, UInt32)] = []
        var contentScales: [(Double, Double)] = []
        TerminalSurfaceView.occlusionSetter = { surface, visible in
            occlusionStates.append(visible)
            originalOcclusionSetter(surface, visible)
        }
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            surfaceSizes.append((width, height))
            originalSizeSetter(surface, width, height)
        }
        TerminalSurfaceView.contentScaleSetter = { surface, xScale, yScale in
            contentScales.append((xScale, yScale))
            originalContentScaleSetter(surface, xScale, yScale)
        }
        defer {
            TerminalSurfaceView.occlusionSetter = originalOcclusionSetter
            TerminalSurfaceView.sizeSetter = originalSizeSetter
            TerminalSurfaceView.contentScaleSetter = originalContentScaleSetter
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        try waitForIOSurface(in: view)
        let originalFrame = view.frame
        let originalBounds = view.bounds
        let originalSurfaceSize = try XCTUnwrap(view.surfaceSize)
        let root = NSView(frame: try XCTUnwrap(window.contentView).bounds)
        window.contentView = root
        let host = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(host)
        surfaceSizes.removeAll()
        contentScales.removeAll()

        try host.park(view)
        view.viewDidChangeBackingProperties()

        XCTAssertTrue(host.contains(view))
        XCTAssertTrue(view.superview === host)
        XCTAssertEqual(view.frame, originalFrame)
        XCTAssertEqual(view.bounds, originalBounds)
        XCTAssertEqual(view.surfaceSize?.width_px, originalSurfaceSize.width_px)
        XCTAssertEqual(view.surfaceSize?.height_px, originalSurfaceSize.height_px)
        XCTAssertEqual(view.surfaceSize?.columns, originalSurfaceSize.columns)
        XCTAssertEqual(view.surfaceSize?.rows, originalSurfaceSize.rows)
        XCTAssertTrue(surfaceSizes.isEmpty)
        XCTAssertEqual(contentScales.count, 1)
        XCTAssertEqual(contentScales.first?.0, window.backingScaleFactor)
        XCTAssertEqual(contentScales.first?.1, window.backingScaleFactor)
        XCTAssertNil(host.hitTest(CGPoint(x: 10, y: 10)))
        XCTAssertEqual(host.accessibilityChildren()?.count, 0)
        XCTAssertFalse(host.isAccessibilityElement())
        XCTAssertTrue(view.layer?.contents is IOSurface)

        host.unpark(view)

        XCTAssertFalse(host.contains(view))
        XCTAssertNil(view.superview)
        XCTAssertFalse(view.isParkedForPreview)
        XCTAssertEqual(view.frame, originalFrame)
        XCTAssertEqual(view.bounds, originalBounds)
        XCTAssertEqual(occlusionStates.last, false)
    }

    func testInteractiveRemountRepublishesWindowContentScale() throws {
        let originalContentScaleSetter = TerminalSurfaceView.contentScaleSetter
        var contentScales: [(Double, Double)] = []
        TerminalSurfaceView.contentScaleSetter = { surface, xScale, yScale in
            contentScales.append((xScale, yScale))
            originalContentScaleSetter(surface, xScale, yScale)
        }
        defer {
            TerminalSurfaceView.contentScaleSetter = originalContentScaleSetter
        }
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        try waitForIOSurface(in: view)
        let root = NSView(frame: try XCTUnwrap(window.contentView).bounds)
        window.contentView = root
        let host = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(host)
        try host.park(view)

        contentScales.removeAll()
        host.unpark(view)
        root.addSubview(view)

        XCTAssertEqual(contentScales.last?.0, window.backingScaleFactor)
        XCTAssertEqual(contentScales.last?.1, window.backingScaleFactor)
    }

    func testUnparkingOccludesSurfaceBeforeReparenting() throws {
        let originalOcclusionSetter = TerminalSurfaceView.occlusionSetter
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let root = NSView(frame: try XCTUnwrap(window.contentView).bounds)
        window.contentView = root
        let host = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(host)
        try host.park(view)
        var occlusionEvents: [(visible: Bool, wasParked: Bool)] = []
        TerminalSurfaceView.occlusionSetter = { surface, visible in
            occlusionEvents.append((visible, view.superview === host))
            originalOcclusionSetter(surface, visible)
        }
        defer {
            TerminalSurfaceView.occlusionSetter = originalOcclusionSetter
        }

        host.unpark(view)

        XCTAssertEqual(occlusionEvents.first?.visible, false)
        XCTAssertEqual(occlusionEvents.first?.wasParked, true)
        XCTAssertNil(view.superview)
    }

    func testApplicationReactivationDefersParkedRenderingUntilKeySceneResume()
        async throws {
        // Exercise a visible window even when WindowServer occludes test windows.
        final class VisibleWindow: NSWindow {
            override var occlusionState: NSWindow.OcclusionState { .visible }
        }
        let surface = try makeSurface()
        let secondSurface = try makeSurface()
        let originalOcclusionSetter = TerminalSurfaceView.occlusionSetter
        var occlusionStates: [(visible: Bool, mounted: Bool)] = []
        TerminalSurfaceView.occlusionSetter = { handle, visible in
            if handle == surface.surfaceHandle {
                occlusionStates.append((visible, surface.superview != nil))
            }
            originalOcclusionSetter(handle, visible)
        }
        defer {
            TerminalSurfaceView.occlusionSetter = originalOcclusionSetter
        }

        surface.frame = NSRect(x: 0, y: 0, width: 640, height: 400)
        let root = NSView(frame: surface.frame)
        let window = VisibleWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let parkingHost = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(parkingHost)
        let key = TmuxPreviewKey(
            hostID: UUID(),
            name: "parked-activity",
            socketName: nil
        )
        var sceneIsKey = true
        let coordinator = TmuxSessionPreviewCoordinator(
            mode: .live,
            budget: LivePreviewBudget(limit: 2),
            capture: { _, _ in nil },
            isKeyWindow: { sceneIsKey }
        )
        defer { coordinator.shutdown() }
        coordinator.installParkingHost(parkingHost)
        coordinator.register(.init(
            key: key,
            surface: { surface },
            handleID: { UUID() },
            generation: { nil },
            identity: {
                TmuxSessionIdentity(
                    serverPID: "101",
                    sessionID: "$1",
                    createdAt: "1000"
                )
            },
            connectionState: { .connected },
            isActive: { false },
            activate: {}
        ))
        coordinator.setExpanded(true, for: key)
        XCTAssertTrue(parkingHost.contains(surface))
        let secondKey = TmuxPreviewKey(
            hostID: key.hostID,
            name: "second-parked-activity",
            socketName: nil
        )
        coordinator.register(.init(
            key: secondKey,
            surface: { secondSurface },
            handleID: { UUID() },
            generation: { nil },
            identity: {
                TmuxSessionIdentity(
                    serverPID: "101",
                    sessionID: "$2",
                    createdAt: "1000"
                )
            },
            connectionState: { .connected },
            isActive: { false },
            activate: {}
        ))
        occlusionStates.removeAll()

        coordinator.applicationDidResignActive()

        XCTAssertTrue(parkingHost.contains(surface))
        XCTAssertEqual(occlusionStates.last?.visible, false)
        let resignationEventCount = occlusionStates.count

        coordinator.applicationDidBecomeActive()

        XCTAssertTrue(parkingHost.contains(surface))
        XCTAssertEqual(occlusionStates.count, resignationEventCount)
        coordinator.setExpanded(true, for: secondKey)
        XCTAssertEqual(occlusionStates.count, resignationEventCount)
        XCTAssertFalse(parkingHost.contains(secondSurface))
        let resumeDeadline = Date().addingTimeInterval(2)
        while !occlusionStates.contains(where: \.visible),
              Date() < resumeDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(occlusionStates.contains(where: \.visible))

        coordinator.applicationDidResignActive()
        sceneIsKey = false
        occlusionStates.removeAll()

        coordinator.applicationDidBecomeActive()

        // Unmounting may report occlusion, but a non-key scene must never
        // resume its still-mounted fleet, even in a headless WindowServer.
        XCTAssertTrue(occlusionStates.allSatisfy { !$0.mounted && !$0.visible })
        XCTAssertFalse(parkingHost.contains(surface))
    }

    func testReacquisitionWaitsForAvailableParkingWithoutPolling() async throws {
        for missingHost in [true, false] {
            let surface = try makeSurface()
            let activeSurface = try makeSurface()
            let root = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 400))
            let window = NSWindow(
                contentRect: root.frame,
                styleMask: [.titled],
                backing: .buffered,
                defer: false
            )
            window.contentView = root
            window.orderFront(nil)
            defer { window.orderOut(nil) }
            let host = LivePreviewParkingHost(frame: root.bounds)
            root.addSubview(host)
            let sleeps = OSAllocatedUnfairLock(initialState: [Duration]())
            var capturedKeys: [TmuxPreviewKey] = []
            let coordinator = TmuxSessionPreviewCoordinator(
                mode: .alwaysLive,
                capture: { presentation, _ in
                    capturedKeys.append(presentation.key)
                    return nil
                },
                isKeyWindow: { true },
                sleep: { duration in
                    sleeps.withLock { $0.append(duration) }
                    try await Task.sleep(for: duration)
                },
                activationDelay: .milliseconds(20)
            )
            defer { coordinator.shutdown() }
            coordinator.applicationDidResignActive()
            if !missingHost {
                coordinator.installParkingHost(host)
            }
            let key = TmuxPreviewKey(hostID: UUID(), name: "waiting-preview", socketName: nil)
            let activeKey = TmuxPreviewKey(
                hostID: key.hostID,
                name: "active-preview",
                socketName: nil
            )
            let handleID = UUID()
            let activeHandleID = UUID()
            var surfaceAvailable = missingHost
            coordinator.register(.init(
                key: key,
                surface: { surfaceAvailable ? surface : nil },
                handleID: { handleID },
                generation: { nil },
                identity: {
                    TmuxSessionIdentity(serverPID: "101", sessionID: "$1", createdAt: "1000")
                },
                connectionState: { .connected },
                isActive: { false },
                activate: {}
            ))
            coordinator.register(.init(
                key: activeKey,
                surface: { activeSurface },
                handleID: { activeHandleID },
                generation: { nil },
                identity: {
                    TmuxSessionIdentity(serverPID: "101", sessionID: "$2", createdAt: "1000")
                },
                connectionState: { .connected },
                isActive: { true },
                activate: {}
            ))
            coordinator.setExpanded(true, for: key)
            coordinator.setExpanded(true, for: activeKey)
            coordinator.applicationDidBecomeActive()
            let captureDeadline = Date().addingTimeInterval(2)
            while capturedKeys.count < 2, Date() < captureDeadline {
                try await Task.sleep(for: .milliseconds(10))
            }

            XCTAssertGreaterThanOrEqual(capturedKeys.filter { $0 == activeKey }.count, 2)
            let parkingSleeps = sleeps.withLock {
                $0.filter { $0 == .milliseconds(20) || $0 == .milliseconds(10) }
            }
            XCTAssertEqual(parkingSleeps, [.milliseconds(20)])
            XCTAssertFalse(host.contains(surface))
            surfaceAvailable = true
            if missingHost {
                coordinator.installParkingHost(host)
            } else {
                coordinator.presentationDidChange(key)
            }
            XCTAssertFalse(host.contains(surface))
            let deadline = Date().addingTimeInterval(2)
            while !host.contains(surface), Date() < deadline {
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertTrue(host.contains(surface))
        }
    }

    func testParkingAppliesTheRequestedTmuxGridAndRestoresGeometry() throws {
        let view = try makeSurface()
        let originalFrame = view.frame
        XCTAssertTrue(view.sizeForPreviewGrid(columns: 100, rows: 30))
        XCTAssertTrue(view.sizeForPreviewGrid(columns: 100, rows: 30))
        let root = NSView(frame: originalFrame)
        let window = NSWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let host = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(host)

        try host.park(view)

        let previewSize = try XCTUnwrap(view.surfaceSize)
        XCTAssertEqual(Int(previewSize.columns), 100)
        XCTAssertEqual(Int(previewSize.rows), 30)
        XCTAssertEqual(view.frame, originalFrame)
        XCTAssertEqual(view.bounds.size, originalFrame.size)
        host.unpark(view)
        XCTAssertEqual(view.frame, originalFrame)
    }

    func testPreviewSizingConvergesAfterRejectedInitialApply() throws {
        let view = try makeSurface()
        let realSizeSetter = TerminalSurfaceView.sizeSetter
        defer { TerminalSurfaceView.sizeSetter = realSizeSetter }
        // Simulate libghostty not adopting the resize while the surface is
        // still initializing.
        TerminalSurfaceView.sizeSetter = { _, _, _ in }

        XCTAssertFalse(view.sizeForPreviewGrid(columns: 123, rows: 41))

        TerminalSurfaceView.sizeSetter = realSizeSetter
        view.ensurePreviewGridSize()

        let converged = try XCTUnwrap(view.surfaceSize)
        XCTAssertEqual(Int(converged.columns), 123)
        XCTAssertEqual(Int(converged.rows), 41)
    }

    func testEnsurePreviewGridSizeIsIdleOnceAdopted() throws {
        let view = try makeSurface()
        XCTAssertTrue(view.sizeForPreviewGrid(columns: 96, rows: 28))
        let realSizeSetter = TerminalSurfaceView.sizeSetter
        defer { TerminalSurfaceView.sizeSetter = realSizeSetter }
        var resizeCount = 0
        TerminalSurfaceView.sizeSetter = { surface, width, height in
            resizeCount += 1
            realSizeSetter(surface, width, height)
        }

        view.ensurePreviewGridSize()

        XCTAssertEqual(resizeCount, 0)
        let size = try XCTUnwrap(view.surfaceSize)
        XCTAssertEqual(Int(size.columns), 96)
        XCTAssertEqual(Int(size.rows), 28)
    }

    func testPromotionPreservesPreviewGridUntilInteractiveMount() throws {
        let view = try makeSurface()
        XCTAssertTrue(view.sizeForPreviewGrid(columns: 100, rows: 30))
        let previewSize = try XCTUnwrap(view.surfaceSize)

        view.clearPreviewGridSize()

        XCTAssertEqual(view.surfaceSize?.width_px, previewSize.width_px)
        XCTAssertEqual(view.surfaceSize?.height_px, previewSize.height_px)
        XCTAssertEqual(view.surfaceSize?.columns, previewSize.columns)
        XCTAssertEqual(view.surfaceSize?.rows, previewSize.rows)

        let interactiveBounds = NSRect(
            x: 0,
            y: 0,
            width: 960,
            height: 640
        )
        let root = NSView(frame: interactiveBounds)
        let window = NSWindow(
            contentRect: interactiveBounds,
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        view.frame = .zero
        view.bounds = .zero
        root.addSubview(view)
        view.frame = interactiveBounds
        view.sizeDidChange(interactiveBounds.size)
        view.refreshGridSize()
        defer { window.orderOut(nil) }
        let interactiveSize = try XCTUnwrap(
            SurfacePixelSize(view.convertToBacking(view.bounds.size))
        )
        XCTAssertEqual(view.surfaceSize?.width_px, interactiveSize.width)
        XCTAssertEqual(view.surfaceSize?.height_px, interactiveSize.height)
    }

    func testUnparkingAnUnopenedZeroSizeSurfaceDoesNotPublishInvalidScale()
        throws {
        let view = try makeSurface()
        view.frame = .zero
        view.bounds = .zero
        let root = NSView(frame: NSRect(
            x: 0,
            y: 0,
            width: 640,
            height: 400
        ))
        let window = NSWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let host = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(host)

        try host.park(view)
        host.unpark(view)

        XCTAssertNil(view.superview)
        XCTAssertEqual(view.frame, .zero)
        XCTAssertEqual(view.bounds, .zero)
    }

    func testParkingRejectsAStillMountedSurface() throws {
        let view = try makeSurface()
        let window = hostInWindow(view)
        defer { window.orderOut(nil) }
        let host = LivePreviewParkingHost(frame: window.contentView?.bounds ?? .zero)

        XCTAssertThrowsError(try host.park(view)) { error in
            XCTAssertEqual(
                error as? LivePreviewParkingError,
                .surfaceStillMounted
            )
        }
        XCTAssertFalse(view.isParkedForPreview)
        XCTAssertFalse(host.contains(view))
    }

    func testPreviewRemovalUnparksAfterNativeSurfaceLookupIsRemoved() throws {
        let surface = try makeSurface()
        surface.frame = NSRect(x: 0, y: 0, width: 640, height: 400)
        let root = NSView(frame: surface.frame)
        let window = NSWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let parkingHost = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(parkingHost)
        let key = TmuxPreviewKey(
            hostID: UUID(),
            name: "removed-native-surface",
            socketName: nil
        )
        var nativeSurface: TerminalSurfaceView? = surface
        let coordinator = TmuxSessionPreviewCoordinator(
            mode: .live,
            budget: LivePreviewBudget(limit: 1),
            capture: { _, _ in nil },
            isKeyWindow: { true }
        )
        coordinator.installParkingHost(parkingHost)
        coordinator.register(.init(
            key: key,
            surface: { nativeSurface },
            handleID: { UUID() },
            generation: { nil },
            identity: {
                TmuxSessionIdentity(
                    serverPID: "101",
                    sessionID: "$1",
                    createdAt: "1000"
                )
            },
            connectionState: { .connected },
            isActive: { false },
            activate: {}
        ))
        coordinator.setExpanded(true, for: key)
        XCTAssertTrue(parkingHost.contains(surface))

        nativeSurface = nil
        coordinator.remove(key, reason: .close)

        XCTAssertFalse(parkingHost.contains(surface))
        XCTAssertNil(surface.superview)
        XCTAssertFalse(surface.isParkedForPreview)
    }

    func testPreviewActivationUnparksBeforeTheNormalTmuxMount() async throws {
        let surface = try makeSurface()
        surface.frame = NSRect(x: 0, y: 0, width: 640, height: 400)
        XCTAssertTrue(surface.sizeForPreviewGrid(columns: 116, rows: 94))
        let root = NSView(frame: surface.frame)
        let window = NSWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let parkingHost = LivePreviewParkingHost(frame: root.bounds)
        root.addSubview(parkingHost)
        let key = TmuxPreviewKey(
            hostID: UUID(),
            name: "previewed",
            socketName: nil
        )
        let handle = BorrowedTmuxSessionHandle(
            id: UUID(),
            hostID: key.hostID,
            name: key.name,
            surfaceID: UUID(),
            socketName: nil
        )
        var isActive = false
        var mount: NSHostingView<BorrowedTmuxSessionView>?
        let coordinator = TmuxSessionPreviewCoordinator(
            mode: .live,
            budget: LivePreviewBudget(limit: 1),
            capture: { presentation, _ in
                XCTAssertTrue(
                    presentation.surface()?.superview === parkingHost
                )
                return TerminalSurfaceSnapshot(
                    frame: TerminalSurfacePreviewFrame(
                        ioSurface: try self.makeIOSurface(
                            width: 32,
                            height: 20
                        ),
                        pixelSize: CGSize(width: 32, height: 20)
                    ),
                    captureToken: TerminalSurfaceCaptureToken(
                        surfaceID: 1,
                        seed: 1
                    )
                )
            },
            isKeyWindow: { true }
        )
        coordinator.installParkingHost(parkingHost)
        coordinator.register(.init(
            key: key,
            surface: { surface },
            handleID: { handle.id },
            generation: { nil },
            identity: {
                TmuxSessionIdentity(
                    serverPID: "101",
                    sessionID: "$1",
                    createdAt: "1000"
                )
            },
            connectionState: { .connected },
            isActive: { isActive },
            activate: {}
        ))
        coordinator.setExpanded(true, for: key)
        XCTAssertTrue(surface.superview === parkingHost)
        XCTAssertTrue(surface.isParkedForPreview)
        surface.clearPreviewGridSize()

        coordinator.prepareToActivate(key) {
            XCTAssertNil(surface.superview)
            XCTAssertFalse(surface.isParkedForPreview)
            isActive = true
            let presented = BorrowedTmuxSessionView(
                handle: handle,
                hostName: "This Mac",
                isRemoteHost: false,
                connectionState: .connected,
                surface: { surface },
                onCloseRequest: {},
                onRetryRequest: {},
                onHostSettingsRequest: {}
            )
            let hostingView = NSHostingView(rootView: presented)
            hostingView.frame = root.bounds
            root.addSubview(hostingView)
            mount = hostingView
        }
        await coordinator.waitForPendingWork()
        try await Task.sleep(for: .milliseconds(50))

        XCTAssertNotNil(mount)
        XCTAssertFalse(surface.superview === parkingHost)
        XCTAssertNotNil(surface.superview)
        XCTAssertFalse(surface.isParkedForPreview)
        XCTAssertFalse(surface.suppressAutoFocus)
        XCTAssertTrue(isActive)
        let interactiveSize = try XCTUnwrap(
            SurfacePixelSize(surface.convertToBacking(surface.bounds.size))
        )
        XCTAssertEqual(surface.surfaceSize?.width_px, interactiveSize.width)
        XCTAssertEqual(surface.surfaceSize?.height_px, interactiveSize.height)
        try waitForIOSurface(in: surface, matching: interactiveSize)
        let interactiveIOSurface = try XCTUnwrap(
            surface.layer?.contents as? IOSurface
        )
        XCTAssertEqual(
            IOSurfaceGetWidth(interactiveIOSurface),
            Int(interactiveSize.width)
        )
        XCTAssertEqual(
            IOSurfaceGetHeight(interactiveIOSurface),
            Int(interactiveSize.height)
        )
    }

    func testParkingAdapterWaitsForAVisibleWorkspaceWindow() throws {
        let surface = try makeSurface()
        surface.frame = NSRect(x: 0, y: 0, width: 640, height: 400)
        let key = TmuxPreviewKey(
            hostID: UUID(),
            name: "park-after-mount",
            socketName: nil
        )
        let coordinator = TmuxSessionPreviewCoordinator(
            mode: .live,
            budget: LivePreviewBudget(limit: 1),
            capture: { _, _ in nil },
            isKeyWindow: { true }
        )
        coordinator.register(.init(
            key: key,
            surface: { surface },
            handleID: { UUID() },
            generation: { nil },
            identity: {
                TmuxSessionIdentity(
                    serverPID: "101",
                    sessionID: "$1",
                    createdAt: "1000"
                )
            },
            connectionState: { .connected },
            isActive: { false },
            activate: {}
        ))
        coordinator.setExpanded(true, for: key)
        let container = TmuxSessionPreviewParkingView.ParkingContainer(
            previewCoordinator: coordinator
        )

        XCTAssertNil(surface.superview)

        let root = NSView(frame: surface.frame)
        let window = NSWindow(
            contentRect: root.frame,
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        container.frame = root.bounds
        root.addSubview(container)

        XCTAssertTrue(
            surface.superview === container.parkingHost
        )
        XCTAssertTrue(surface.isParkedForPreview)

        container.removeFromSuperview()

        XCTAssertNil(surface.superview)
        XCTAssertFalse(surface.isParkedForPreview)
    }

    private func makeSurface(
        configuration: TerminalSurfaceConfiguration = TerminalSurfaceConfiguration()
    ) throws -> TerminalSurfaceView {
        let runtime = retainedRuntime()
        let app = try XCTUnwrap(runtime.unsafeAppHandle)
        let view = TerminalSurfaceView(
            app: app,
            configuration: configuration
        )
        _ = try XCTUnwrap(
            view.surfaceHandle,
            view.error?.localizedDescription
                ?? "libghostty surface creation failed"
        )
        surfaces.append(view)
        return view
    }

    private func makeIOSurface(
        width: Int = 32,
        height: Int = 32
    ) throws -> IOSurface {
        try XCTUnwrap(IOSurfaceCreate([
            kIOSurfaceWidth: width,
            kIOSurfaceHeight: height,
            kIOSurfaceBytesPerElement: 4,
            kIOSurfaceBytesPerRow: width * 4,
            kIOSurfacePixelFormat: kCVPixelFormatType_32BGRA,
        ] as CFDictionary))
    }

    private func retainedRuntime() -> LibghosttyRuntime {
        if Self.retainedRuntime == nil {
            let (pipeline, _) = makeIsolatedSurfacePipeline()
            try! FileManager.default.createDirectory(
                at: pipeline.paths.configDirectory,
                withIntermediateDirectories: true
            )
            let config = LibghosttyConfigPipeline.defaultGlobalConfigContents
                + "\nshell = /bin/zsh\n"
            try! config.write(
                to: pipeline.paths.globalConfigFile,
                atomically: true,
                encoding: .utf8
            )
            Self.retainedRuntime = LibghosttyRuntime(pipeline: pipeline)
        }
        return Self.retainedRuntime!
    }

    private func hostInWindow(_ view: TerminalSurfaceView) -> NSWindow {
        let size = CGSize(width: 960, height: 640)
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.contentView = view
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
        view.focusDidChange(true)
        view.sizeDidChange(size)
        return window
    }

    private func containsSearchField(in view: NSView) -> Bool {
        view is NSSearchField
            || view.subviews.contains { containsSearchField(in: $0) }
    }

    private func waitForIOSurface(
        in view: TerminalSurfaceView,
        matching pixelSize: SurfacePixelSize? = nil
    ) throws {
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            if let ioSurface = view.layer?.contents as? IOSurface {
                guard let pixelSize else { return }
                if IOSurfaceGetWidth(ioSurface) == Int(pixelSize.width),
                   IOSurfaceGetHeight(ioSurface) == Int(pixelSize.height) {
                    return
                }
            }
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        XCTFail("libghostty did not render the expected IOSurface before the deadline")
    }
}
