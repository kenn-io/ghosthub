import AppKit
import Carbon.HIToolbox
import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTransport
import ImageIO
import Testing
import UniformTypeIdentifiers
@testable import GhosthubApp

@MainActor
private final class RouterRecorder {
    var opened: [URL] = []
    var previews: [TerminalFileTarget] = []
    var previewCells: [TerminalGridPoint?] = []
    var refusals = 0

    func router() -> TerminalLinkRouter {
        TerminalLinkRouter(
            openExternally: { self.opened.append($0) },
            preview: { target, source in
                self.previews.append(target)
                self.previewCells.append(source.clickedCell)
            },
            refuse: { self.refusals += 1 }
        )
    }
}

private func source(_ host: CommandHost) -> TerminalPreviewSource {
    TerminalPreviewSource(host: host, connectionArguments: [], workingDirectory: .unavailable)
}

private let posixHost = CommandHost.ssh(SSHHostInfo(
    user: "user-a",
    hostname: "host-a.example",
    port: nil
))
private let windowsHost = CommandHost.ssh(SSHHostInfo(
    user: nil,
    hostname: "host-b.example",
    port: nil,
    platform: .windows
))

@Suite("Terminal link router")
@MainActor
struct TerminalLinkRouterTests {
    @Test("web links open on this Mac from any session")
    func webLinks() {
        let recorder = RouterRecorder()
        let router = recorder.router()

        router.route(.init(text: "https://example.com/a", kind: .osc8), from: source(posixHost))
        router.route(.init(text: "https://example.com/b", kind: .unknown), from: source(.local))

        #expect(recorder.opened.map(\.absoluteString) == [
            "https://example.com/a", "https://example.com/b",
        ])
    }

    @Test("file links from a remote POSIX session preview the remote file")
    func remoteFilePreview() {
        let recorder = RouterRecorder()

        recorder.router().route(
            .init(text: "/srv/out/plot.png", kind: .unknown),
            from: source(posixHost)
        )

        #expect(recorder.previews == [TerminalFileTarget(
            base: .root,
            candidates: ["/srv/out/plot.png"]
        )])
        #expect(recorder.opened.isEmpty)
    }

    @Test("a preview knows where on screen the link was clicked")
    func previewCarriesClickedCell() {
        let recorder = RouterRecorder()
        let cell = TerminalGridPoint(column: 4, row: 17, columns: 80, rows: 24)

        recorder.router().route(
            .init(text: "out/plot.png", kind: .unknown, cell: cell),
            from: source(posixHost)
        )

        #expect(recorder.previewCells == [cell])
    }

    @Test("remote sessions cannot open other schemes on this Mac")
    func remoteSchemesRefused() {
        let recorder = RouterRecorder()

        recorder.router().route(
            .init(text: "ftp://host-a.example/x", kind: .osc8),
            from: source(posixHost)
        )

        #expect(recorder.refusals == 1)
        #expect(recorder.opened.isEmpty)
    }

    @Test("Windows sessions refuse file links")
    func windowsFilesRefused() {
        let recorder = RouterRecorder()

        recorder.router().route(
            .init(text: "/srv/a.png", kind: .unknown),
            from: source(windowsHost)
        )

        #expect(recorder.refusals == 1)
        #expect(recorder.previews.isEmpty)
    }

    @Test("a surface whose attachment is gone refuses clicks")
    func missingSource() {
        let recorder = RouterRecorder()
        let handler = recorder.router().handler { nil }

        handler(.init(text: "https://example.com", kind: .osc8))

        #expect(recorder.refusals == 1)
        #expect(recorder.opened.isEmpty)
    }
}

@Suite("Terminal preview cache")
struct TerminalPreviewCacheTests {
    private func makeCache() -> TerminalPreviewCache {
        TerminalPreviewCache(root: FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-cache-\(UUID().uuidString)"))
    }

    @Test("copies are private, named by extension, and quarantined")
    func entryLifecycle() throws {
        let cache = makeCache()
        defer { try? FileManager.default.removeItem(at: cache.root) }

        let (entry, handle) = try cache.makeEntry()
        try handle.write(contentsOf: Data("png".utf8))
        try handle.close()
        let url = try cache.finish(entry, originalName: "/srv/out/Plot.PNG")

        let folderMode = try FileManager.default
            .attributesOfItem(atPath: entry.folder.path)[.posixPermissions] as? Int
        let fileMode = try FileManager.default
            .attributesOfItem(atPath: url.path)[.posixPermissions] as? Int
        #expect(folderMode == 0o700)
        #expect(fileMode == 0o600)
        #expect(url.lastPathComponent == "preview.PNG")
        #expect(try Data(contentsOf: url) == Data("png".utf8))
        var value = [UInt8](repeating: 0, count: 128)
        let length = getxattr(url.path, "com.apple.quarantine", &value, value.count, 0, 0)
        let quarantine = String(decoding: value.prefix(max(length, 0)), as: UTF8.self)
        #expect(quarantine.hasPrefix("0081;"))
        #expect(quarantine.hasSuffix(";Ghosthub;"))

        cache.remove(entry)
        #expect(!FileManager.default.fileExists(atPath: entry.folder.path))
    }

    @Test(arguments: [
        ("a/b/report.pdf", "pdf"),
        ("notes.txt:12", nil),
        (".bashrc", nil),
        ("archive.tar.gz", "gz"),
        ("weird.p n g", nil),
        ("noext", nil),
    ] as [(String, String?)])
    func safeExtension(name: String, expected: String?) {
        #expect(TerminalPreviewCache.safeExtension(of: name) == expected)
    }

    @Test("sweeping removes only folders from earlier runs")
    func sweep() throws {
        let cache = makeCache()
        defer { try? FileManager.default.removeItem(at: cache.root) }
        let (old, oldHandle) = try cache.makeEntry()
        let (fresh, freshHandle) = try cache.makeEntry()
        try oldHandle.close()
        try freshHandle.close()
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSinceNow: -2 * TerminalPreviewCache.staleAge)],
            ofItemAtPath: old.folder.path
        )

        cache.sweep()

        #expect(!FileManager.default.fileExists(atPath: old.folder.path))
        #expect(FileManager.default.fileExists(atPath: fresh.folder.path))
    }
}

@Suite("Terminal file preview window", .serialized)
@MainActor
struct TerminalFilePreviewPresenterTests {
    private final class StubPreviewView: NSView, TerminalFilePreviewContentView {
        let previewFileURL: URL?
        private(set) var isClosed = false

        init(frame: NSRect, url: URL) {
            previewFileURL = url
            super.init(frame: frame)
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) {
            fatalError("init(coder:) is unavailable")
        }

        func closePreview() {
            isClosed = true
        }
    }

    private func stubPreviewView(
        frame: NSRect,
        url: URL
    ) -> (any TerminalFilePreviewContentView)? {
        StubPreviewView(frame: frame, url: url)
    }

    @Test("Carbon main event loop stays bound to the main thread before Quick Look previews")
    func carbonMainEventLoopMatchesMainThread() {
        // ViewBridge's `deferNSXPCInvocationOntoMainThread` checks
        // `GetCurrentEventLoop() == GetMainEventLoop()` before checking
        // `[NSThread isMainThread]`. If an earlier off-main-thread test entered
        // HIToolbox first, Carbon imprints on that worker thread and
        // `QLPreviewView`'s `NSRemoteView` XPC replies crash in `IMKClient`
        // (`unexpected thread`).
        #expect(Thread.isMainThread)
        #expect(GetCurrentEventLoop() == GetMainEventLoop())
    }

    @Test("a clicked file opens in Quick Look and its copy goes away on close")
    func previewAndClose() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-window-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("files/notes.txt")
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data("hello".utf8).write(to: file)
        let cache = TerminalPreviewCache(root: root.appendingPathComponent("previews"))
        let presenter = TerminalFilePreviewPresenter(
            cache: cache,
            fetcher: localFetcher(),
            makePreviewView: stubPreviewView
        )
        let target = TerminalFileTarget(base: .root, candidates: [file.path])

        presenter.present(target, from: source(.local))
        let controller = try #require(presenter.openControllers.first)
        try await waitUntil { controller.previewView != nil || controller.errorMessage != nil }

        #expect(controller.errorMessage == nil)
        let previewView = try #require(controller.previewView as? StubPreviewView)
        let previewed = try #require(previewView.previewFileURL)
        #expect(try Data(contentsOf: previewed) == Data("hello".utf8))
        #expect(controller.window?.title == "notes.txt")

        controller.close()

        #expect(previewView.isClosed)
        #expect(presenter.openControllers.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: previewed.deletingLastPathComponent().path))
    }

    @Test("clicking a link again reads the file again")
    func clickAgainReadsAgain() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-window-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: root.appendingPathComponent("previews")),
            fetcher: localFetcher(),
            makePreviewView: stubPreviewView
        )
        let file = root.appendingPathComponent("late.txt")
        let target = TerminalFileTarget(base: .root, candidates: [file.path])

        presenter.present(target, from: source(.local))
        let failed = try #require(presenter.openControllers.first)
        try await waitUntil { failed.errorMessage != nil }
        try Data("ready".utf8).write(to: file)
        presenter.present(target, from: source(.local))
        let retried = try #require(presenter.openControllers.first { $0 !== failed })
        defer { presenter.openControllers.forEach { $0.close() } }
        try await waitUntil { retried.previewView != nil || retried.errorMessage != nil }

        #expect(presenter.openControllers.count == 2)
        #expect(retried.errorMessage == nil)
        #expect(retried.previewView != nil)
    }

    @Test("a missing file shows why in the window")
    func missingFile() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-window-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: root),
            fetcher: localFetcher(),
            makePreviewView: stubPreviewView
        )

        presenter.present(
            TerminalFileTarget(base: .root, candidates: [root.path + "/gone.png"]),
            from: source(.local)
        )
        let controller = try #require(presenter.openControllers.first)
        defer { controller.close() }
        try await waitUntil { controller.errorMessage != nil }

        #expect(controller.errorMessage?.contains("does not exist") == true)
        #expect(controller.previewView == nil)
        #expect(!controller.canCopyImage)
        #expect(copyToolbarItem(in: controller) == nil)
    }

    @Test("an image preview copies PNG and TIFF asynchronously and survives immediate close")
    func imagePreviewCopiesAndSurvivesClose() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-window-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("files/chart.png")
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        let originalPNG = try makeQuadrantImageData(width: 32, height: 16, type: .png)
        try originalPNG.write(to: file)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: root.appendingPathComponent("previews")),
            fetcher: localFetcher(),
            pasteboard: pasteboard,
            makePreviewView: stubPreviewView
        )

        presenter.present(
            TerminalFileTarget(base: .root, candidates: [file.path]),
            from: source(.local)
        )
        let controller = try #require(presenter.openControllers.first)
        try await waitUntil { controller.previewView != nil || controller.errorMessage != nil }

        #expect(controller.canCopyImage)
        let toolbarItem = try #require(copyToolbarItem(in: controller))
        #expect(controller.validateUserInterfaceItem(toolbarItem))
        let copyMenuItem = NSMenuItem(
            title: "Copy",
            action: #selector(NSText.copy(_:)),
            keyEquivalent: "c"
        )
        #expect(controller.validateUserInterfaceItem(copyMenuItem))

        // Trigger Copy via AppKit's responder chain, then close immediately so
        // the temporary cache folder is removed while the background copy runs.
        let handled = controller.window?.firstResponder?
            .tryToPerform(#selector(NSText.copy(_:)), with: nil)
        #expect(handled == true)

        let previewed = try #require(controller.previewFileURL)
        controller.close()
        #expect(!FileManager.default.fileExists(atPath: previewed.deletingLastPathComponent().path))

        await controller.waitForPendingCopy()

        #expect(pasteboard.data(forType: .png) == originalPNG)
        let tiffData = try #require(pasteboard.data(forType: .tiff))
        let tiffImage = try #require(NSImage(data: tiffData))
        #expect(tiffImage.size == NSSize(width: 32, height: 16))
        #expect(pasteboard.data(forType: .fileURL) == nil)
    }

    @Test("background image copy runs off the main thread and does not clobber a newer clipboard")
    func backgroundCopyOffMainThreadAndRespectsNewerPasteboard() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-async-copy-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let file = root.appendingPathComponent("photo.png")
        try makeQuadrantImageData(width: 32, height: 16, type: .png).write(to: file)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        pasteboard.setString("before", forType: .string)

        let gate = CopyGate()
        let controller = TerminalFilePreviewWindowController(
            title: "photo.png",
            subtitle: "host: /photo.png",
            pasteboard: pasteboard,
            prepareImage: { data in
                await gate.enter(wasMainThread: Self.isOnMainThread())
                return TerminalPreviewImageClipboard.prepareImage(from: data)
            },
            makePreviewView: stubPreviewView
        )
        defer { controller.close() }
        controller.showFile(file)

        let copyTask = Task { await controller.copyImageToPasteboard() }
        let ranOnMainThread = await gate.waitUntilEntered()
        #expect(!ranOnMainThread)

        // Simulate a newer clipboard write arriving while encoding is in flight.
        pasteboard.clearContents()
        pasteboard.setString("newer-clipboard", forType: .string)
        await gate.resume()

        let wrote = await copyTask.value
        #expect(!wrote)
        #expect(pasteboard.string(forType: .string) == "newer-clipboard")
        #expect(pasteboard.data(forType: .png) == nil)
    }

    @Test("overlapping copies across two preview windows let the latest window win")
    func overlappingCopiesAcrossWindowsLatestWins() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-overlap-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let firstURL = root.appendingPathComponent("first.png")
        let secondURL = root.appendingPathComponent("second.png")
        let firstPNG = try makeQuadrantImageData(width: 32, height: 16, type: .png)
        let secondPNG = try makeQuadrantImageData(width: 48, height: 24, type: .png)
        try firstPNG.write(to: firstURL)
        try secondPNG.write(to: secondURL)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }

        let firstGate = CopyGate()
        let secondGate = CopyGate()
        let firstController = TerminalFilePreviewWindowController(
            title: "first.png",
            subtitle: "host: /first.png",
            pasteboard: pasteboard,
            prepareImage: { data in
                await firstGate.enter(wasMainThread: Self.isOnMainThread())
                return TerminalPreviewImageClipboard.prepareImage(from: data)
            },
            makePreviewView: stubPreviewView
        )
        let secondController = TerminalFilePreviewWindowController(
            title: "second.png",
            subtitle: "host: /second.png",
            pasteboard: pasteboard,
            prepareImage: { data in
                await secondGate.enter(wasMainThread: Self.isOnMainThread())
                return TerminalPreviewImageClipboard.prepareImage(from: data)
            },
            makePreviewView: stubPreviewView
        )
        defer {
            firstController.close()
            secondController.close()
        }
        firstController.showFile(firstURL)
        secondController.showFile(secondURL)

        // Start copy in window A, then start copy in window B before A finishes,
        // and let A finish its preparation first.
        let firstTask = Task { await firstController.copyImageToPasteboard() }
        _ = await firstGate.waitUntilEntered()

        let secondTask = Task { await secondController.copyImageToPasteboard() }
        _ = await secondGate.waitUntilEntered()

        await firstGate.resume()
        let firstWrote = await firstTask.value
        #expect(!firstWrote)

        await secondGate.resume()
        let secondWrote = await secondTask.value
        #expect(secondWrote)
        #expect(pasteboard.data(forType: .png) == secondPNG)
    }

    struct OrientationCase: Sendable {
        let orientation: CGImagePropertyOrientation
        let expectedWidth: Int
        let expectedHeight: Int
        // Expected quadrant colors in upright top-left visual order: (TL, TR, BL, BR).
        let topLeft: RGBColor
        let topRight: RGBColor
        let bottomLeft: RGBColor
        let bottomRight: RGBColor
    }

    struct RGBColor: Sendable {
        let r: UInt8
        let g: UInt8
        let b: UInt8

        static let red = RGBColor(r: 240, g: 20, b: 20)
        static let green = RGBColor(r: 20, g: 220, b: 20)
        static let blue = RGBColor(r: 20, g: 40, b: 240)
        static let yellow = RGBColor(r: 240, g: 220, b: 20)
    }

    @Test(
        "EXIF-oriented JPEGs place every colored quadrant in its expected upright position",
        arguments: [
            OrientationCase(
                orientation: .upMirrored,
                expectedWidth: 32,
                expectedHeight: 16,
                topLeft: .green,
                topRight: .red,
                bottomLeft: .yellow,
                bottomRight: .blue
            ),
            OrientationCase(
                orientation: .down,
                expectedWidth: 32,
                expectedHeight: 16,
                topLeft: .yellow,
                topRight: .blue,
                bottomLeft: .green,
                bottomRight: .red
            ),
            OrientationCase(
                orientation: .downMirrored,
                expectedWidth: 32,
                expectedHeight: 16,
                topLeft: .blue,
                topRight: .yellow,
                bottomLeft: .red,
                bottomRight: .green
            ),
            OrientationCase(
                orientation: .leftMirrored,
                expectedWidth: 16,
                expectedHeight: 32,
                topLeft: .red,
                topRight: .blue,
                bottomLeft: .green,
                bottomRight: .yellow
            ),
            OrientationCase(
                orientation: .right,
                expectedWidth: 16,
                expectedHeight: 32,
                topLeft: .blue,
                topRight: .red,
                bottomLeft: .yellow,
                bottomRight: .green
            ),
            OrientationCase(
                orientation: .rightMirrored,
                expectedWidth: 16,
                expectedHeight: 32,
                topLeft: .yellow,
                topRight: .green,
                bottomLeft: .blue,
                bottomRight: .red
            ),
            OrientationCase(
                orientation: .left,
                expectedWidth: 16,
                expectedHeight: 32,
                topLeft: .green,
                topRight: .yellow,
                bottomLeft: .red,
                bottomRight: .blue
            ),
        ]
    )
    func orientedJPEGCopiesUprightWithCorrectPixels(testCase: OrientationCase) throws {
        // Raw 32x16 pixels have 16x8 solid-color quadrants (aligned to JPEG
        // 8x8 blocks): TL=red, TR=green, BL=blue, BR=yellow.
        let jpegData = try makeQuadrantImageData(
            width: 32,
            height: 16,
            type: .jpeg,
            orientation: testCase.orientation
        )

        let prepared = try #require(TerminalPreviewImageClipboard.prepareImage(from: jpegData))
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        #expect(TerminalPreviewImageClipboard.write(prepared, to: pasteboard))

        let copiedPNG = try #require(pasteboard.data(forType: .png))
        let source = try #require(CGImageSourceCreateWithData(copiedPNG as CFData, nil))
        let decoded = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
        #expect(decoded.width == testCase.expectedWidth)
        #expect(decoded.height == testCase.expectedHeight)
        let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        #expect(properties?[kCGImagePropertyOrientation] == nil)
        #expect(pasteboard.data(forType: .tiff) != nil)

        // Sample the center of each upright quadrant (in top-left pixel coords)
        // with tolerance for JPEG chroma subsampling.
        let qxLeft = testCase.expectedWidth / 4
        let qxRight = (testCase.expectedWidth * 3) / 4
        let qyTop = testCase.expectedHeight / 4
        let qyBottom = (testCase.expectedHeight * 3) / 4
        let pixels = try rgbaPixels(of: decoded)
        assertColorNear(
            pixels.color(atX: qxLeft, y: qyTop),
            testCase.topLeft,
            tolerance: 35
        )
        assertColorNear(
            pixels.color(atX: qxRight, y: qyTop),
            testCase.topRight,
            tolerance: 35
        )
        assertColorNear(
            pixels.color(atX: qxLeft, y: qyBottom),
            testCase.bottomLeft,
            tolerance: 35
        )
        assertColorNear(
            pixels.color(atX: qxRight, y: qyBottom),
            testCase.bottomRight,
            tolerance: 35
        )
    }

    @Test("non-image and corrupt files disable Copy Image and leave the pasteboard untouched")
    func nonImageLeavesPasteboardUntouched() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-nonimage-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let textFile = root.appendingPathComponent("files/notes.txt")
        let corruptPNG = root.appendingPathComponent("files/corrupt.png")
        try FileManager.default.createDirectory(
            at: textFile.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data("plain text".utf8).write(to: textFile)
        try Data("not a png".utf8).write(to: corruptPNG)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        pasteboard.setString("keep-me", forType: .string)

        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: root.appendingPathComponent("previews")),
            fetcher: localFetcher(),
            pasteboard: pasteboard,
            makePreviewView: stubPreviewView
        )

        for file in [textFile, corruptPNG] {
            presenter.present(
                TerminalFileTarget(base: .root, candidates: [file.path]),
                from: source(.local)
            )
            let controller = try #require(presenter.openControllers.last)
            defer { controller.close() }
            try await waitUntil { controller.previewView != nil || controller.errorMessage != nil }

            #expect(!controller.canCopyImage)
            #expect(copyToolbarItem(in: controller) == nil)
            let copyMenuItem = NSMenuItem(
                title: "Copy",
                action: #selector(NSText.copy(_:)),
                keyEquivalent: "c"
            )
            #expect(!controller.validateUserInterfaceItem(copyMenuItem))
            controller.copy(nil)
            await controller.waitForPendingCopy()
            #expect(pasteboard.string(forType: .string) == "keep-me")
            #expect(pasteboard.data(forType: .png) == nil)
        }
    }

    private func copyToolbarItem(
        in controller: TerminalFilePreviewWindowController
    ) -> NSToolbarItem? {
        controller.window?.toolbar?.items.first {
            $0.itemIdentifier == TerminalFilePreviewWindowController.copyImageToolbarItemIdentifier
        }
    }

    /// Creates a raw image with four distinct quadrants in top-left visual
    /// coordinates: TL=red, TR=green, BL=blue, BR=yellow.
    private func makeQuadrantImageData(
        width: Int,
        height: Int,
        type: UTType,
        orientation: CGImagePropertyOrientation? = nil
    ) throws -> Data {
        let context = try #require(CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        let halfW = width / 2
        let halfH = height / 2
        // CGContext has bottom-left origin, so visual top is y = halfH..<height.
        func fill(_ rect: CGRect, _ color: RGBColor) {
            context.setFillColor(
                red: CGFloat(color.r) / 255,
                green: CGFloat(color.g) / 255,
                blue: CGFloat(color.b) / 255,
                alpha: 1
            )
            context.fill(rect)
        }
        fill(CGRect(x: 0, y: halfH, width: halfW, height: halfH), .red)
        fill(CGRect(x: halfW, y: halfH, width: halfW, height: halfH), .green)
        fill(CGRect(x: 0, y: 0, width: halfW, height: halfH), .blue)
        fill(CGRect(x: halfW, y: 0, width: halfW, height: halfH), .yellow)

        let image = try #require(context.makeImage())
        let data = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(
            data,
            type.identifier as CFString,
            1,
            nil
        ))
        var properties: [CFString: Any] = [:]
        if let orientation {
            properties[kCGImagePropertyOrientation] = orientation.rawValue
        }
        CGImageDestinationAddImage(destination, image, properties as CFDictionary)
        #expect(CGImageDestinationFinalize(destination))
        return data as Data
    }

    private struct RGBABuffer {
        let width: Int
        let bytes: [UInt8]

        func color(atX x: Int, y: Int) -> RGBColor {
            let offset = (y * width + x) * 4
            return RGBColor(r: bytes[offset], g: bytes[offset + 1], b: bytes[offset + 2])
        }
    }

    private func rgbaPixels(of image: CGImage) throws -> RGBABuffer {
        var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
        let context = try #require(CGContext(
            data: &bytes,
            width: image.width,
            height: image.height,
            bitsPerComponent: 8,
            bytesPerRow: image.width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        return RGBABuffer(width: image.width, bytes: bytes)
    }

    private func assertColorNear(
        _ actual: RGBColor,
        _ expected: RGBColor,
        tolerance: Int,
        sourceLocation: SourceLocation = #_sourceLocation
    ) {
        #expect(
            abs(Int(actual.r) - Int(expected.r)) <= tolerance,
            "red channel \(actual.r) differed from \(expected.r)",
            sourceLocation: sourceLocation
        )
        #expect(
            abs(Int(actual.g) - Int(expected.g)) <= tolerance,
            "green channel \(actual.g) differed from \(expected.g)",
            sourceLocation: sourceLocation
        )
        #expect(
            abs(Int(actual.b) - Int(expected.b)) <= tolerance,
            "blue channel \(actual.b) differed from \(expected.b)",
            sourceLocation: sourceLocation
        )
    }

    private nonisolated static func isOnMainThread() -> Bool {
        Thread.isMainThread
    }

    private actor CopyGate {
        private var enteredResult: Bool?
        private var enterContinuation: CheckedContinuation<Bool, Never>?
        private var resumed = false
        private var resumeContinuation: CheckedContinuation<Void, Never>?

        func enter(wasMainThread: Bool) async {
            enteredResult = wasMainThread
            enterContinuation?.resume(returning: wasMainThread)
            enterContinuation = nil
            if !resumed {
                await withCheckedContinuation { continuation in
                    resumeContinuation = continuation
                }
            }
        }

        func waitUntilEntered() async -> Bool {
            if let enteredResult {
                return enteredResult
            }
            return await withCheckedContinuation { continuation in
                enterContinuation = continuation
            }
        }

        func resume() {
            resumed = true
            resumeContinuation?.resume()
            resumeContinuation = nil
        }
    }

    private func localFetcher() -> TerminalFilePreviewFetcher {
        TerminalFilePreviewFetcher(runner: { _, _, command, timeout, sink in
            AccountCommandRunner.runProcess(
                executable: "/bin/sh",
                arguments: ["-c", command],
                timeout: timeout,
                standardOutputSink: sink
            )
        })
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(10)
        while !condition(), Date() < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
