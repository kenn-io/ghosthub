import AppKit
import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTransport
import Testing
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
