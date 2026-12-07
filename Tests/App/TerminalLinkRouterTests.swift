import AppKit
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
        let presenter = TerminalFilePreviewPresenter(cache: cache, fetcher: localFetcher())
        let target = TerminalFileTarget(base: .root, candidates: [file.path])

        presenter.present(target, from: source(.local))
        let controller = try #require(presenter.openControllers.first)
        try await waitUntil { controller.previewView != nil || controller.errorMessage != nil }

        #expect(controller.errorMessage == nil)
        let previewed = try #require(controller.previewView?.previewItem?.previewItemURL)
        #expect(try Data(contentsOf: previewed) == Data("hello".utf8))
        #expect(controller.window?.title == "notes.txt")

        controller.close()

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
            fetcher: localFetcher()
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
            fetcher: localFetcher()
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

    @Test("an image preview copies PNG and TIFF via Copy and survives window close")
    func imagePreviewCopiesAndSurvivesClose() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-window-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("files/chart.png")
        try FileManager.default.createDirectory(
            at: file.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        let originalPNG = try makeImageData(width: 24, height: 12, type: .png)
        try originalPNG.write(to: file)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: root.appendingPathComponent("previews")),
            fetcher: localFetcher(),
            pasteboard: pasteboard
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

        // Exercise the exact AppKit responder chain used by Edit -> Copy (Cmd-C).
        let handled = controller.window?.firstResponder?
            .tryToPerform(#selector(NSText.copy(_:)), with: nil)
        #expect(handled == true)

        let previewed = try #require(controller.previewFileURL)
        controller.close()

        // Closing removes the temporary cache file, while the pasteboard keeps
        // the copied image bytes and no dangling file URL.
        #expect(!FileManager.default.fileExists(atPath: previewed.deletingLastPathComponent().path))
        #expect(pasteboard.data(forType: .png) == originalPNG)
        let tiffData = try #require(pasteboard.data(forType: .tiff))
        let tiffImage = try #require(NSImage(data: tiffData))
        #expect(tiffImage.size == NSSize(width: 24, height: 12))
        #expect(pasteboard.data(forType: .fileURL) == nil)
    }

    @Test("rotated non-PNG images copy upright as PNG and TIFF without lingering orientation")
    func rotatedJPEGCopiesUpright() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-rotate-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let jpegURL = root.appendingPathComponent("rotated.jpg")
        // 16x8 raw pixels tagged with EXIF orientation 6 (90° CW -> 8x16 upright).
        let jpegData = try makeImageData(
            width: 16,
            height: 8,
            type: .jpeg,
            orientation: .right
        )
        try jpegData.write(to: jpegURL)

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        #expect(TerminalPreviewImageClipboard.canCopyImage(at: jpegURL))
        #expect(TerminalPreviewImageClipboard.copyImage(at: jpegURL, to: pasteboard))

        let copiedPNG = try #require(pasteboard.data(forType: .png))
        let source = try #require(CGImageSourceCreateWithData(copiedPNG as CFData, nil))
        let decoded = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
        #expect(decoded.width == 8)
        #expect(decoded.height == 16)
        let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        #expect(properties?[kCGImagePropertyOrientation] == nil)
        #expect(pasteboard.data(forType: .tiff) != nil)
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
            pasteboard: pasteboard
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

    private func makeImageData(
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
        context.setFillColor(red: 0.15, green: 0.45, blue: 0.85, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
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
