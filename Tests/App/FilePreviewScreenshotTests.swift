import AppKit
import Foundation
import GhosthubTerminalSupport
import GhosthubTransport
import Testing
@testable import GhosthubApp

/// Captures the preview window with synthetic data for docs and pull
/// requests. Quick Look draws out of process, so the capture uses the
/// system screenshot tool on the real window.
@Suite("File preview screenshots", .serialized)
@MainActor
struct FilePreviewScreenshotTests {
    @Test("exports the preview and error windows")
    func exportWindows() async throws {
        guard let directory = ProcessInfo.processInfo
            .environment["GHOSTHUB_FILE_PREVIEW_SCREENSHOT_DIR"] else { return }
        let output = URL(fileURLWithPath: directory, isDirectory: true)
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("preview-shot-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: home) }
        try FileManager.default.createDirectory(
            at: home.appendingPathComponent("runs/sweep-4"),
            withIntermediateDirectories: true
        )
        try chartPNG().write(to: home.appendingPathComponent("runs/sweep-4/loss.png"))

        let presenter = TerminalFilePreviewPresenter(
            cache: TerminalPreviewCache(root: home.appendingPathComponent(".previews")),
            fetcher: TerminalFilePreviewFetcher(runner: { _, _, command, timeout, sink in
                AccountCommandRunner.runProcess(
                    executable: "/bin/sh",
                    arguments: ["-c", command],
                    timeout: timeout,
                    environmentOverrides: ["HOME": home.path],
                    standardOutputSink: sink
                )
            })
        )
        let source = TerminalPreviewSource(
            host: .local,
            hostName: "host-a.example",
            connectionArguments: [],
            workingDirectory: .unavailable
        )

        presenter.present(
            TerminalFileTarget(base: .home, candidates: ["runs/sweep-4/loss.png"]),
            from: source
        )
        let preview = try #require(presenter.openControllers.first)
        try await waitUntil { preview.previewView != nil }
        try await Task.sleep(for: .seconds(2))
        try capture(preview, to: output.appendingPathComponent("file-preview.png"))
        preview.close()

        presenter.present(
            TerminalFileTarget(base: .root, candidates: ["/srv/reports/q3.pdf"]),
            from: source
        )
        let failure = try #require(presenter.openControllers.first)
        failure.window?.setContentSize(NSSize(width: 520, height: 300))
        try await waitUntil { failure.errorMessage != nil }
        try await Task.sleep(for: .milliseconds(300))
        try capture(failure, to: output.appendingPathComponent("file-preview-missing.png"))
        failure.close()
    }

    private func capture(_ controller: NSWindowController, to url: URL) throws {
        let window = try #require(controller.window)
        window.makeKeyAndOrderFront(nil)
        window.displayIfNeeded()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        process.arguments = ["-x", "-o", "-l", String(window.windowNumber), url.path]
        try process.run()
        process.waitUntilExit()
        #expect(process.terminationStatus == 0)
    }

    /// A synthetic training-loss chart.
    private func chartPNG() throws -> Data {
        let size = NSSize(width: 900, height: 560)
        let image = NSImage(size: size, flipped: false) { rect in
            NSColor.white.setFill()
            rect.fill()
            let plot = rect.insetBy(dx: 70, dy: 60)
            NSColor(white: 0.85, alpha: 1).setStroke()
            for step in 0 ... 4 {
                let y = plot.minY + plot.height * CGFloat(step) / 4
                let line = NSBezierPath()
                line.move(to: NSPoint(x: plot.minX, y: y))
                line.line(to: NSPoint(x: plot.maxX, y: y))
                line.stroke()
            }
            func curve(_ decay: Double, _ floor: Double, _ color: NSColor) {
                let path = NSBezierPath()
                for index in 0 ... 120 {
                    let t = Double(index) / 120
                    let wobble = 0.015 * sin(t * 60 + decay)
                    let value = floor + (1 - floor) * exp(-decay * t) + wobble
                    let point = NSPoint(
                        x: plot.minX + plot.width * t,
                        y: plot.minY + plot.height * CGFloat(value)
                    )
                    index == 0 ? path.move(to: point) : path.line(to: point)
                }
                color.setStroke()
                path.lineWidth = 3
                path.stroke()
            }
            curve(4.5, 0.12, NSColor(red: 0.16, green: 0.45, blue: 0.85, alpha: 1))
            curve(3.2, 0.22, NSColor(red: 0.9, green: 0.45, blue: 0.15, alpha: 1))
            let attributes: [NSAttributedString.Key: Any] = [
                .font: NSFont.systemFont(ofSize: 22, weight: .semibold),
                .foregroundColor: NSColor(white: 0.2, alpha: 1),
            ]
            NSString("loss by step").draw(
                at: NSPoint(x: plot.minX, y: plot.maxY + 16),
                withAttributes: attributes
            )
            return true
        }
        let tiff = try #require(image.tiffRepresentation)
        let bitmap = try #require(NSBitmapImageRep(data: tiff))
        return try #require(bitmap.representation(using: .png, properties: [:]))
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(10)
        while !condition(), Date() < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
