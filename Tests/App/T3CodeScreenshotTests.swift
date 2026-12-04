import AppKit
import CoreGraphics
import Darwin
import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTestSupport
import GhosthubWorkspace
import SwiftUI
import Testing
import WebKit
@testable import GhosthubApp
@testable import GhosthubUI

@Suite("T3 Code documentation screenshots", .serialized)
struct T3CodeScreenshotTests {
    @MainActor
    @Test("exports T3 Code workspace, thread finder, and appearance screenshots")
    func exportT3Screenshots() async throws {
        guard let directory = ProcessInfo.processInfo
            .environment["GHOSTHUB_T3_SCREENSHOT_DIR"],
            !directory.isEmpty
        else { return }

        let outputDirectory = URL(fileURLWithPath: directory, isDirectory: true)
        try FileManager.default.createDirectory(
            at: outputDirectory,
            withIntermediateDirectories: true
        )

        let fixture = try SyntheticWorkspaceFixture()
        defer { fixture.cleanup() }

        try await captureWorkspaceAndFinder(
            fixture: fixture,
            workspacePath: outputDirectory
                .appendingPathComponent("guide-t3-code.png").path,
            finderPath: outputDirectory
                .appendingPathComponent("guide-t3-finder.png").path
        )

        try captureAppearanceSheet(
            fixture: fixture,
            to: outputDirectory
                .appendingPathComponent("guide-t3-appearance.png").path
        )
    }

    @MainActor
    private func captureWorkspaceAndFinder(
        fixture: SyntheticWorkspaceFixture,
        workspacePath: String,
        finderPath: String
    ) async throws {
        let loader = SyntheticWebViewLoader()
        let state = ScreenshotWorkspaceState(
            selection: fixture.initialSelection,
            isFinderPresented: false
        )

        let rootView = ScreenshotRootHost(
            display: fixture.displayState,
            settingsStore: fixture.settingsStore,
            worktreeFlagStore: fixture.flagStore,
            state: state,
            webViewLoader: loader,
            html: Self.syntheticT3ThreadHTML
        )
        .defaultAppStorage(fixture.defaults)
        .preferredColorScheme(.dark)

        let hostingController = NSHostingController(rootView: rootView)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 800),
            styleMask: [
                .titled, .closable, .miniaturizable, .resizable,
                .fullSizeContentView,
            ],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        window.contentViewController = hostingController
        window.setContentSize(NSSize(width: 1280, height: 800))
        window.center()

        let titlebarController = CompactWorkspaceTitlebarController()
        let titlePresentation = SessionTitlebarPresentation.resolve(
            activeTmuxSession: nil,
            activeHerdrSession: nil,
            activeZellijSession: nil,
            activeBackendTerminal: nil,
            activeT3Thread: fixture.activeT3Selection,
            in: fixture.snapshot
        )
        titlebarController.install(on: window)
        titlebarController.update(
            isSidebarVisible: true,
            sidebarWidth: WorkspaceSidebarWidthPolicy.defaultWidth,
            canCreateWorktree: true,
            sessionTitle: titlePresentation,
            onToggleSidebar: {},
            onQuickLaunch: {},
            onSettings: {},
            onNewWorktree: {}
        )

        window.makeKeyAndOrderFront(nil)
        defer { window.close() }

        try await loader.waitUntilFinished(timeout: 8)
        await settleAsync(window: window, duration: .milliseconds(450))

        let workspaceImage = try captureWindowComposite(window)
        try writePNG(workspaceImage, to: workspacePath)

        state.isFinderPresented = true
        let popoverDeadline = Date().addingTimeInterval(3)
        while visibleChildPopoverWindow(of: window) == nil,
              Date() < popoverDeadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        let popoverWindow = try #require(
            visibleChildPopoverWindow(of: window),
            "Expected T3ThreadFinderPopover to present a visible child window"
        )
        popoverWindow.appearance = NSAppearance(named: .darkAqua)
        await settleAsync(window: window, duration: .milliseconds(400))
        popoverWindow.contentView?.layoutSubtreeIfNeeded()
        popoverWindow.displayIfNeeded()

        let finderImage = try captureWindowComposite(window)
        try writePNG(finderImage, to: finderPath)
    }

    @MainActor
    private func captureAppearanceSheet(
        fixture: SyntheticWorkspaceFixture,
        to path: String
    ) throws {
        var appearance = T3AppearancePreferences()
        appearance.colorScheme = .matchGhosthub
        appearance.usesCustomLayoutAndTypography = true
        appearance.chatWidth = .wide
        appearance.interfaceFontSize = 14
        appearance.codeFontSize = 13
        appearance.diffLayout = .split
        appearance.diffColorScheme = .redGreen
        appearance.wordWrap = true
        fixture.settingsStore.setT3AppearancePreferences(appearance)
        fixture.settingsStore.selectedDomain = .appearance

        let controller = NSHostingController(
            rootView: Color.clear
                .sheet(isPresented: .constant(true)) {
                    SettingsView(store: fixture.settingsStore)
                        .defaultAppStorage(fixture.defaults)
                        .frame(width: 1040, height: 744)
                        .preferredColorScheme(.dark)
                }
        )
        let window = NSWindow(contentViewController: controller)
        window.setContentSize(CGSize(width: 1200, height: 900))
        window.appearance = NSAppearance(named: .darkAqua)
        window.center()
        window.makeKeyAndOrderFront(nil)
        defer { window.close() }

        let deadline = Date().addingTimeInterval(2)
        while window.attachedSheet == nil, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        let sheet = try #require(window.attachedSheet)
        sheet.appearance = NSAppearance(named: .darkAqua)
        settle(window: sheet, duration: 0.25)

        if let rootView = sheet.contentView {
            let scrollViews = collectScrollViews(in: rootView)
            if let detailScroll = scrollViews.max(by: { $0.frame.width < $1.frame.width }),
               let documentView = detailScroll.documentView {
                let maxY = max(
                    0,
                    documentView.bounds.height - detailScroll.contentView.bounds.height
                )
                // Frame the Cursor and T3 Code sections while keeping the
                // temporary test config path card below the viewport.
                let targetY = max(0, maxY - 170)
                detailScroll.contentView.scroll(to: NSPoint(x: 0, y: targetY))
                detailScroll.reflectScrolledClipView(detailScroll.contentView)
            }
        }
        settle(window: sheet, duration: 0.2)

        let image = try captureSingleWindow(sheet)
        try writePNG(image, to: path)
    }

    @MainActor
    private func settle(window: NSWindow, duration: TimeInterval) {
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(duration))
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    @MainActor
    private func settleAsync(window: NSWindow, duration: Duration) async {
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        try? await Task.sleep(for: duration)
        window.contentView?.superview?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    @MainActor
    private func visibleChildPopoverWindow(of window: NSWindow) -> NSWindow? {
        (window.childWindows ?? []).first { child in
            child.isVisible && child.frame.width >= 300 && child.frame.height >= 300
        }
    }

    @MainActor
    private func collectScrollViews(in view: NSView) -> [NSScrollView] {
        var result: [NSScrollView] = []
        if let scrollView = view as? NSScrollView {
            result.append(scrollView)
        }
        for subview in view.subviews {
            result.append(contentsOf: collectScrollViews(in: subview))
        }
        return result
    }

    @MainActor
    private func captureSingleWindow(_ window: NSWindow) throws -> CGImage {
        let library = try #require(dlopen(nil, RTLD_LAZY))
        defer { dlclose(library) }
        let symbol = try #require(dlsym(library, "CGWindowListCreateImage"))
        typealias CreateWindowImage = @convention(c) (
            CGRect, UInt32, CGWindowID, UInt32
        ) -> Unmanaged<CGImage>?
        let createImage = unsafeBitCast(symbol, to: CreateWindowImage.self)
        let imageOptions: CGWindowImageOption = [.boundsIgnoreFraming]
        return try #require(createImage(
            .null,
            CGWindowListOption.optionIncludingWindow.rawValue,
            CGWindowID(window.windowNumber),
            imageOptions.rawValue
        )).takeRetainedValue()
    }

    @MainActor
    private func captureWindowComposite(_ window: NSWindow) throws -> CGImage {
        let baseImage = try captureSingleWindow(window)
        let visibleChildren = (window.childWindows ?? []).filter {
            $0.isVisible && $0.frame.width >= 100 && $0.frame.height >= 100
        }
        guard !visibleChildren.isEmpty else { return baseImage }

        let scaleX = CGFloat(baseImage.width) / max(1, window.frame.width)
        let scaleY = CGFloat(baseImage.height) / max(1, window.frame.height)
        let colorSpace = baseImage.colorSpace ?? CGColorSpaceCreateDeviceRGB()
        let context = try #require(CGContext(
            data: nil,
            width: baseImage.width,
            height: baseImage.height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(
            baseImage,
            in: CGRect(x: 0, y: 0, width: baseImage.width, height: baseImage.height)
        )

        for child in visibleChildren {
            guard let childImage = try? captureSingleWindow(child) else { continue }
            let dx = (child.frame.minX - window.frame.minX) * scaleX
            let dy = (child.frame.minY - window.frame.minY) * scaleY
            let rect = CGRect(
                x: dx,
                y: dy,
                width: child.frame.width * scaleX,
                height: child.frame.height * scaleY
            )
            context.draw(childImage, in: rect)
        }

        return try #require(context.makeImage())
    }

    private func writePNG(_ image: CGImage, to path: String) throws {
        let bitmap = NSBitmapImageRep(cgImage: image)
        let png = try #require(bitmap.representation(using: .png, properties: [:]))
        try png.write(to: URL(fileURLWithPath: path), options: .atomic)
    }
}

@MainActor
private final class ScreenshotWorkspaceState: ObservableObject {
    @Published var selection: WorkspaceSelection
    @Published var isFinderPresented: Bool

    init(selection: WorkspaceSelection, isFinderPresented: Bool) {
        self.selection = selection
        self.isFinderPresented = isFinderPresented
    }
}

@MainActor
private final class SyntheticWebViewLoader: NSObject, WKNavigationDelegate {
    private var finished = false
    private var continuations: [CheckedContinuation<Void, Error>] = []

    func waitUntilFinished(timeout: TimeInterval) async throws {
        if finished {
            return
        }
        try await withCheckedThrowingContinuation { continuation in
            continuations.append(continuation)
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(timeout))
                if !self.finished {
                    let pending = self.continuations
                    self.continuations.removeAll()
                    for item in pending {
                        item.resume(throwing: CancellationError())
                    }
                }
            }
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        finished = true
        let pending = continuations
        continuations.removeAll()
        for item in pending {
            item.resume()
        }
    }
}

private struct SyntheticT3WebView: NSViewRepresentable {
    let html: String
    let loader: SyntheticWebViewLoader

    func makeNSView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = loader
        webView.appearance = NSAppearance(named: .darkAqua)
        webView.setValue(false, forKey: "drawsBackground")
        webView.loadHTMLString(html, baseURL: URL(string: "http://127.0.0.1/"))
        return webView
    }

    func updateNSView(_ nsView: WKWebView, context: Context) {}
}

private struct ScreenshotRootHost: View {
    let display: WorkspaceDisplayState
    let settingsStore: SettingsStore
    let worktreeFlagStore: WorktreeFlagStore
    @ObservedObject var state: ScreenshotWorkspaceState
    let webViewLoader: SyntheticWebViewLoader
    let html: String

    var body: some View {
        RootView(
            display: display,
            content: ContentBuilders(
                t3ThreadContentBuilder: { _, _ in
                    AnyView(
                        SyntheticT3WebView(
                            html: html,
                            loader: webViewLoader
                        )
                    )
                }
            ),
            settingsStore: settingsStore,
            worktreeFlagStore: worktreeFlagStore,
            selection: $state.selection,
            isT3ThreadFinderPresented: $state.isFinderPresented
        )
    }
}

@MainActor
private final class SyntheticWorkspaceFixture {
    let configDirectory: URL
    let defaultsSuiteName: String
    let defaults: UserDefaults
    let settingsStore: SettingsStore
    let flagStore: WorktreeFlagStore
    let snapshot: WorkspaceSnapshot
    let activeT3Selection: WorkspaceT3ThreadSelection
    let initialSelection: WorkspaceSelection
    let displayState: WorkspaceDisplayState

    init() throws {
        let fm = FileManager.default
        configDirectory = fm.temporaryDirectory
            .appendingPathComponent("ghosthub-t3-shot-cfg-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: configDirectory, withIntermediateDirectories: true)

        defaultsSuiteName = testDefaultsSuite()
        guard let defaults = UserDefaults(suiteName: defaultsSuiteName) else {
            throw CocoaError(.fileNoSuchFile)
        }
        self.defaults = defaults

        settingsStore = SettingsStore(
            configPipeline: LibghosttyConfigPipeline(
                paths: LibghosttyConfigPaths(configDirectory: configDirectory)
            ),
            userDefaults: defaults
        )
        settingsStore.setSSHHosts([
            SSHHost(
                configKey: "gpu-01",
                name: "gpu-01",
                platform: .linux,
                sshDestination: "dev@build.example.test"
            ),
        ])
        flagStore = WorktreeFlagStore(userDefaults: defaults)

        let localHostID = UUID()
        let remoteHostID = UUID()
        let localOrigin = "http://127.0.0.1:3773"
        let remoteOrigin = "http://127.0.0.1:49210"

        let localAuthThread = T3ThreadSummary(
            environmentID: "env-local-studio",
            threadID: "thr-auth-middleware",
            title: "JWT rotation",
            projectName: "router",
            serverOrigin: localOrigin,
            isPinned: false,
            isSettled: false,
            isRunning: false,
            needsApproval: true,
            pullRequestCount: 1,
            branch: "feat/jwt-rotation",
            updatedAt: "2026-12-04T14:32:00Z"
        )
        let localWalThread = T3ThreadSummary(
            environmentID: "env-local-studio",
            threadID: "thr-wal-checkpoint",
            title: "SQLite WAL checkpointing",
            projectName: "router",
            serverOrigin: localOrigin,
            isSettled: false,
            isRunning: false,
            needsApproval: false,
            branch: "chore/wal-tuning",
            updatedAt: "2026-12-04T12:15:00Z"
        )
        let localCliThread = T3ThreadSummary(
            environmentID: "env-local-studio",
            threadID: "thr-cli-help",
            title: "Update CLI flag help copy",
            projectName: "router",
            serverOrigin: localOrigin,
            isSettled: true,
            branch: "docs/cli-flags",
            updatedAt: "2026-12-03T19:40:00Z"
        )

        let remoteBackoffThread = T3ThreadSummary(
            environmentID: "env-remote-gpu01",
            threadID: "thr-stream-backoff",
            title: "Stream backoff",
            projectName: "dispatch",
            serverOrigin: remoteOrigin,
            isPinned: true,
            isSettled: false,
            isRunning: true,
            needsApproval: false,
            pullRequestCount: 1,
            branch: "fix/stream-backoff",
            updatedAt: "2026-12-04T14:38:00Z"
        )
        let remoteBenchThread = T3ThreadSummary(
            environmentID: "env-remote-gpu01",
            threadID: "thr-bench-decoder",
            title: "Decoder bench",
            projectName: "dispatch",
            serverOrigin: remoteOrigin,
            isSettled: false,
            isRunning: false,
            needsApproval: false,
            branch: "perf/zero-copy",
            updatedAt: "2026-12-04T13:20:00Z"
        )
        let remoteFuzzThread = T3ThreadSummary(
            environmentID: "env-remote-gpu01",
            threadID: "thr-fuzz-seed-412",
            title: "Parser fuzz seed #412",
            projectName: "dispatch",
            serverOrigin: remoteOrigin,
            isSettled: false,
            isRunning: false,
            needsApproval: true,
            branch: "fix/fuzz-seed-412",
            updatedAt: "2026-12-04T14:35:00Z"
        )

        let localHost = HostSummary(
            id: localHostID,
            configKey: "local",
            name: "studio.local",
            kind: .selfHost,
            platform: .macOS,
            preferredTransport: .local,
            lastKnownReachable: true,
            tmuxSessions: [
                TmuxSessionSummary(name: "release-watch", managed: false, windows: []),
                TmuxSessionSummary(name: "test-matrix", managed: false, windows: []),
            ],
            herdrSessions: [
                HerdrSessionSummary(name: "default", isDefault: true, state: .running),
            ],
            herdrAvailable: true,
            t3Threads: [localAuthThread],
            zellijSessions: [
                ZellijSessionSummary(name: "docs-preview"),
            ],
            zellijAvailable: true
        )

        let remoteHost = HostSummary(
            id: remoteHostID,
            configKey: "gpu-01",
            name: "gpu-01",
            kind: .remote,
            platform: .linux,
            sshDestination: "dev@build.example.test",
            preferredTransport: .ssh,
            lastKnownReachable: true,
            remoteHostname: "build.example.test",
            tmuxSessions: [
                TmuxSessionSummary(name: "eval-runner", managed: false, windows: []),
            ],
            backendTerminals: [
                BackendTerminalSummary(
                    kind: .rex,
                    address: "win:gpu-console",
                    title: "gpu-console"
                ),
            ],
            t3Threads: [remoteBackoffThread, remoteBenchThread],
            rexAvailable: true
        )

        let localProject = ProjectSummary(
            id: UUID(),
            hostID: localHostID,
            name: "router",
            rootPath: "/Users/dev/code/router",
            defaultBranch: "main"
        )
        let remoteProject = ProjectSummary(
            id: UUID(),
            hostID: remoteHostID,
            name: "dispatch",
            rootPath: "/srv/code/dispatch",
            defaultBranch: "main"
        )

        snapshot = WorkspaceSnapshot(
            hosts: [localHost, remoteHost],
            projects: [localProject, remoteProject],
            worktrees: [],
            sessions: []
        )

        activeT3Selection = WorkspaceT3ThreadSelection(
            hostID: remoteHostID,
            environmentID: remoteBackoffThread.environmentID,
            threadID: remoteBackoffThread.threadID
        )
        var selection = WorkspaceSelection(selectedHostID: remoteHostID)
        selection.select(
            .t3Thread(
                hostID: remoteHostID,
                environmentID: remoteBackoffThread.environmentID,
                threadID: remoteBackoffThread.threadID
            ),
            in: snapshot,
            visibility: WorktreeVisibility()
        )
        initialSelection = selection

        let watched: [WatchedT3Thread] = [
            WatchedT3Thread(
                hostKey: "gpu-01",
                environmentID: remoteBackoffThread.environmentID,
                threadID: remoteBackoffThread.threadID,
                title: remoteBackoffThread.title,
                projectName: remoteBackoffThread.projectName,
                branch: remoteBackoffThread.branch,
                lastOpenedAt: Date().addingTimeInterval(-30)
            ),
            WatchedT3Thread(
                hostKey: "local",
                environmentID: localAuthThread.environmentID,
                threadID: localAuthThread.threadID,
                title: localAuthThread.title,
                projectName: localAuthThread.projectName,
                branch: localAuthThread.branch,
                lastOpenedAt: Date().addingTimeInterval(-180)
            ),
            WatchedT3Thread(
                hostKey: "gpu-01",
                environmentID: remoteBenchThread.environmentID,
                threadID: remoteBenchThread.threadID,
                title: remoteBenchThread.title,
                projectName: remoteBenchThread.projectName,
                branch: remoteBenchThread.branch,
                lastOpenedAt: Date().addingTimeInterval(-900)
            ),
        ]

        let catalogs: [T3ThreadFinderModel.HostCatalog] = [
            T3ThreadFinderModel.HostCatalog(
                hostID: remoteHostID,
                hostKey: "gpu-01",
                hostName: "gpu-01",
                threads: [remoteBackoffThread, remoteFuzzThread, remoteBenchThread],
                isOnline: true
            ),
            T3ThreadFinderModel.HostCatalog(
                hostID: localHostID,
                hostKey: "local",
                hostName: "studio.local",
                threads: [localAuthThread, localWalThread, localCliThread],
                isOnline: true
            ),
        ]

        displayState = WorkspaceDisplayState(
            snapshot: snapshot,
            sidebarSectionCache: WorkspaceSidebarSectionCache(),
            sidebarSnapshotRevision: 1,
            isWorkspaceInventoryRefreshComplete: true,
            activeT3Thread: activeT3Selection,
            isT3FinderAvailable: true,
            t3FinderCatalogs: catalogs,
            watchedT3Threads: watched,
            unwatchedT3AttentionCount: 1
        )
    }

    func cleanup() {
        defaults.removePersistentDomain(forName: defaultsSuiteName)
        try? FileManager.default.removeItem(at: configDirectory)
    }
}

private extension T3CodeScreenshotTests {
    static let syntheticT3ThreadHTML = """
    <!doctype html>
    <html lang="en" class="dark">
    <head>
      <meta charset="utf-8" />
      <meta name="color-scheme" content="dark" />
      <style>
        :root {
          --bg: #121316;
          --surface: #181a1f;
          --surface-2: #1e2128;
          --border: rgba(255, 255, 255, 0.085);
          --border-strong: rgba(255, 255, 255, 0.14);
          --text: #eceef2;
          --text-dim: #9aa1ae;
          --text-faint: #6c7382;
          --accent: #66b8ff;
          --green: #4ade80;
          --green-bg: rgba(74, 222, 128, 0.12);
          --red: #f87171;
          --red-bg: rgba(248, 113, 113, 0.12);
          --amber: #fbbf24;
          --amber-bg: rgba(251, 191, 36, 0.13);
          --font-sans: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Inter", sans-serif;
          --font-mono: "SF Mono", "JetBrains Mono", ui-monospace, monospace;
        }
        * { box-sizing: border-box; }
        html, body {
          margin: 0;
          padding: 0;
          width: 100%;
          height: 100%;
          background: var(--bg);
          color: var(--text);
          font-family: var(--font-sans);
          font-size: 13.5px;
          line-height: 1.5;
          -webkit-font-smoothing: antialiased;
          overflow: hidden;
        }
        .shell {
          display: flex;
          flex-direction: column;
          height: 100vh;
          width: 100vw;
        }
        .topbar {
          height: 46px;
          padding: 0 18px;
          border-bottom: 1px solid var(--border);
          display: flex;
          align-items: center;
          justify-content: space-between;
          gap: 12px;
          background: #14161a;
          flex-shrink: 0;
        }
        .topbar-left {
          display: flex;
          align-items: center;
          gap: 10px;
          min-width: 0;
        }
        .thread-title {
          font-size: 13.5px;
          font-weight: 600;
          color: var(--text);
          white-space: nowrap;
        }
        .pill {
          display: inline-flex;
          align-items: center;
          gap: 5px;
          height: 22px;
          padding: 0 8px;
          border-radius: 999px;
          font-size: 11.5px;
          font-weight: 500;
          border: 1px solid var(--border);
          background: var(--surface);
          color: var(--text-dim);
          white-space: nowrap;
        }
        .pill.mono { font-family: var(--font-mono); font-size: 11px; }
        .pill.green {
          background: var(--green-bg);
          border-color: rgba(74, 222, 128, 0.25);
          color: #86efac;
        }
        .pill.blue {
          background: rgba(102, 184, 255, 0.12);
          border-color: rgba(102, 184, 255, 0.28);
          color: #93c5fd;
        }
        .dot {
          width: 6px;
          height: 6px;
          border-radius: 50%;
          display: inline-block;
        }
        .dot.green { background: var(--green); }
        .dot.blue { background: var(--accent); box-shadow: 0 0 8px var(--accent); }
        .topbar-right {
          display: flex;
          align-items: center;
          gap: 8px;
        }
        .body-grid {
          display: grid;
          grid-template-columns: minmax(0, 1fr) 316px;
          flex: 1;
          min-height: 0;
        }
        .chat-column {
          display: flex;
          flex-direction: column;
          min-height: 0;
          border-right: 1px solid var(--border);
        }
        .timeline {
          flex: 1;
          overflow: hidden;
          padding: 18px 24px 14px;
          display: flex;
          flex-direction: column;
          gap: 14px;
        }
        .user-msg {
          align-self: flex-end;
          max-width: 82%;
          background: #222631;
          border: 1px solid rgba(102, 184, 255, 0.2);
          border-radius: 12px;
          padding: 10px 14px;
          color: #f3f5f8;
          font-size: 13px;
          line-height: 1.48;
        }
        .agent-block {
          display: flex;
          flex-direction: column;
          gap: 10px;
        }
        .thought-chip {
          display: inline-flex;
          align-items: center;
          gap: 6px;
          font-size: 11.5px;
          color: var(--text-faint);
        }
        .agent-text {
          color: #dde1e9;
          font-size: 13px;
          line-height: 1.52;
          margin: 0;
        }
        .agent-text code {
          font-family: var(--font-mono);
          font-size: 11.8px;
          background: rgba(255, 255, 255, 0.06);
          border: 1px solid var(--border);
          border-radius: 4px;
          padding: 1px 5px;
          color: #dbeafe;
        }
        .tool-stack {
          display: flex;
          flex-direction: column;
          gap: 7px;
        }
        .tool-row {
          display: flex;
          align-items: center;
          justify-content: space-between;
          padding: 7px 11px;
          border-radius: 8px;
          background: var(--surface);
          border: 1px solid var(--border);
          font-size: 12px;
          color: var(--text-dim);
        }
        .tool-row-left {
          display: flex;
          align-items: center;
          gap: 8px;
          min-width: 0;
        }
        .tool-tag {
          font-size: 11px;
          font-weight: 600;
          color: var(--text-faint);
          text-transform: uppercase;
          letter-spacing: 0.04em;
        }
        .tool-path {
          font-family: var(--font-mono);
          font-size: 11.5px;
          color: var(--text);
        }
        .stat-add { color: var(--green); font-family: var(--font-mono); font-size: 11.5px; }
        .stat-del { color: var(--red); font-family: var(--font-mono); font-size: 11.5px; }
        .diff-card {
          border-radius: 9px;
          border: 1px solid var(--border);
          background: #15171c;
          overflow: hidden;
        }
        .diff-header {
          padding: 7px 12px;
          background: var(--surface);
          border-bottom: 1px solid var(--border);
          display: flex;
          align-items: center;
          justify-content: space-between;
          font-family: var(--font-mono);
          font-size: 11.5px;
        }
        .diff-lines {
          margin: 0;
          padding: 6px 0;
          font-family: var(--font-mono);
          font-size: 11.5px;
          line-height: 1.52;
        }
        .dl {
          display: grid;
          grid-template-columns: 36px 18px 1fr;
          padding: 0 12px;
          white-space: pre;
        }
        .dl.ctx { color: #8c95a6; }
        .dl.del { background: var(--red-bg); color: #fca5a5; }
        .dl.add { background: var(--green-bg); color: #bbf7d0; }
        .ln { color: #575e6c; user-select: none; }
        .test-card {
          display: flex;
          align-items: center;
          justify-content: space-between;
          padding: 8px 12px;
          border-radius: 8px;
          background: rgba(74, 222, 128, 0.07);
          border: 1px solid rgba(74, 222, 128, 0.22);
          font-size: 12px;
        }
        .test-cmd {
          font-family: var(--font-mono);
          font-size: 11.5px;
          color: #d1fae5;
        }
        .test-result {
          font-family: var(--font-mono);
          font-size: 11px;
          color: #86efac;
          font-weight: 600;
        }
        .working-banner {
          display: flex;
          align-items: center;
          gap: 8px;
          font-size: 12px;
          color: #93c5fd;
          padding: 2px 2px 0;
        }
        .composer-wrap {
          padding: 10px 20px 16px;
          border-top: 1px solid var(--border);
          background: #131519;
          flex-shrink: 0;
        }
        .composer {
          border: 1px solid var(--border-strong);
          border-radius: 12px;
          background: var(--surface);
          padding: 10px 12px 9px;
          display: flex;
          flex-direction: column;
          gap: 10px;
        }
        .composer-placeholder {
          color: var(--text-faint);
          font-size: 13px;
        }
        .composer-bar {
          display: flex;
          align-items: center;
          justify-content: space-between;
        }
        .composer-pills {
          display: flex;
          align-items: center;
          gap: 6px;
        }
        .send-btn {
          height: 26px;
          padding: 0 11px;
          border-radius: 7px;
          background: #eceef2;
          color: #111317;
          font-size: 11.5px;
          font-weight: 600;
          display: inline-flex;
          align-items: center;
          gap: 5px;
        }
        .inspector {
          background: #14161b;
          padding: 16px;
          display: flex;
          flex-direction: column;
          gap: 14px;
          overflow: hidden;
        }
        .panel-card {
          background: var(--surface);
          border: 1px solid var(--border);
          border-radius: 10px;
          padding: 12px 13px;
          display: flex;
          flex-direction: column;
          gap: 9px;
        }
        .card-kicker {
          display: flex;
          align-items: center;
          justify-content: space-between;
          font-size: 11px;
          font-weight: 600;
          text-transform: uppercase;
          letter-spacing: 0.05em;
          color: var(--text-faint);
        }
        .pr-title {
          font-size: 13px;
          font-weight: 600;
          color: var(--text);
          line-height: 1.35;
        }
        .pr-meta {
          font-family: var(--font-mono);
          font-size: 11px;
          color: var(--text-dim);
        }
        .checks {
          display: flex;
          flex-direction: column;
          gap: 5px;
          padding-top: 4px;
          border-top: 1px solid var(--border);
        }
        .check-row {
          display: flex;
          align-items: center;
          justify-content: space-between;
          font-size: 11.8px;
          color: var(--text-dim);
        }
        .check-ok {
          color: var(--green);
          font-family: var(--font-mono);
          font-size: 11px;
        }
        .file-list {
          display: flex;
          flex-direction: column;
          gap: 6px;
        }
        .file-row {
          display: flex;
          align-items: center;
          justify-content: space-between;
          gap: 8px;
          font-family: var(--font-mono);
          font-size: 11.2px;
          padding: 5px 7px;
          border-radius: 6px;
          background: rgba(255, 255, 255, 0.025);
        }
        .file-row.active {
          background: rgba(102, 184, 255, 0.1);
          border: 1px solid rgba(102, 184, 255, 0.22);
        }
        .file-name {
          color: var(--text);
          overflow: hidden;
          text-overflow: ellipsis;
          white-space: nowrap;
        }
        .host-note {
          margin-top: auto;
          padding: 10px 12px;
          border-radius: 9px;
          border: 1px solid var(--border);
          background: rgba(255, 255, 255, 0.02);
          display: flex;
          flex-direction: column;
          gap: 4px;
        }
        .host-note-title {
          font-size: 11.5px;
          font-weight: 600;
          color: var(--text-dim);
        }
        .host-note-sub {
          font-family: var(--font-mono);
          font-size: 11px;
          color: var(--text-faint);
        }
      </style>
    </head>
    <body>
      <div class="shell">
        <header class="topbar">
          <div class="topbar-left">
            <span class="thread-title">Stream backoff</span>
            <span class="pill mono">acme/dispatch</span>
            <span class="pill mono">fix/stream-backoff</span>
            <span class="pill green"><span class="dot green"></span>PR #184</span>
          </div>
          <div class="topbar-right">
            <span class="pill blue"><span class="dot blue"></span>Working</span>
            <span class="pill mono">Diff</span>
          </div>
        </header>

        <div class="body-grid">
          <main class="chat-column">
            <div class="timeline">
              <div class="user-msg">
                Remote SSH tunnels drop silently when Wi-Fi switches networks. Add exponential backoff with jitter and preserve frame order across reconnects.
              </div>

              <div class="agent-block">
                <div class="thought-chip">
                  <span>&#9662;</span>
                  <span>Thought for 14s &middot; Inspected reconnect loop and frame queue</span>
                </div>

                <p class="agent-text">
                  Added bounded exponential backoff with deterministic jitter in <code>ReconnectPolicy</code> and switched the outbound ring buffer to drain sequence-numbered frames before resuming live writes after tunnel recovery.
                </p>

                <div class="tool-stack">
                  <div class="tool-row">
                    <div class="tool-row-left">
                      <span class="tool-tag">Read</span>
                      <span class="tool-path">src/tunnel/reconnect.rs, src/tunnel/buffer.rs</span>
                    </div>
                    <span>2 files</span>
                  </div>

                  <div class="diff-card">
                    <div class="diff-header">
                      <span>src/tunnel/reconnect.rs</span>
                      <span><span class="stat-add">+42</span> <span class="stat-del">-11</span></span>
                    </div>
                    <div class="diff-lines">
                      <div class="dl ctx"><span class="ln">84</span><span> </span><span>pub fn next_delay(&amp;mut self) -&gt; Duration {</span></div>
                      <div class="dl del"><span class="ln">85</span><span>-</span><span>    Duration::from_secs(2)</span></div>
                      <div class="dl add"><span class="ln">85</span><span>+</span><span>    let exp = self.base_ms.saturating_mul(1u64 &lt;&lt; self.attempt.min(5));</span></div>
                      <div class="dl add"><span class="ln">86</span><span>+</span><span>    let capped = exp.min(self.max_ms);</span></div>
                      <div class="dl add"><span class="ln">87</span><span>+</span><span>    let jitter = self.jitter_source.sample(capped / 4);</span></div>
                      <div class="dl add"><span class="ln">88</span><span>+</span><span>    self.attempt = self.attempt.saturating_add(1);</span></div>
                      <div class="dl add"><span class="ln">89</span><span>+</span><span>    Duration::from_millis(capped.saturating_add(jitter))</span></div>
                      <div class="dl ctx"><span class="ln">90</span><span> </span><span>}</span></div>
                    </div>
                  </div>

                  <div class="test-card">
                    <span class="test-cmd">$ cargo test --package dispatch-tunnel</span>
                    <span class="test-result">&#10003; 18 passed &middot; 0.42s</span>
                  </div>
                </div>

                <div class="working-banner">
                  <span class="dot blue"></span>
                  <span>Running reconnect soak test across simulated Wi-Fi drop&hellip;</span>
                </div>
              </div>
            </div>

            <div class="composer-wrap">
              <div class="composer">
                <div class="composer-placeholder">Ask for follow-up changes or press &#8984;&#8629; to send&hellip;</div>
                <div class="composer-bar">
                  <div class="composer-pills">
                    <span class="pill mono">GPT-5.3 Codex &middot; High</span>
                    <span class="pill">Full Access</span>
                    <span class="pill mono">fix/stream-backoff</span>
                  </div>
                  <div class="send-btn">Send &#8984;&#8629;</div>
                </div>
              </div>
            </div>
          </main>

          <aside class="inspector">
            <div class="panel-card">
              <div class="card-kicker">
                <span>Pull Request #184</span>
                <span class="pill green" style="height:19px;font-size:10.5px;">Open</span>
              </div>
              <div class="pr-title">Fix SSH tunnel reconnect ordering and backoff</div>
              <div class="pr-meta">fix/stream-backoff &rarr; main &middot; <span class="stat-add">+89</span> <span class="stat-del">-24</span></div>
              <div class="checks">
                <div class="check-row"><span>cargo-test (linux)</span><span class="check-ok">&#10003; 42s</span></div>
                <div class="check-row"><span>clippy &amp; rustfmt</span><span class="check-ok">&#10003; 19s</span></div>
                <div class="check-row"><span>reconnect-sim</span><span class="check-ok">&#10003; 1m 08s</span></div>
              </div>
            </div>

            <div class="panel-card">
              <div class="card-kicker">
                <span>Changed Files</span>
                <span>3 files</span>
              </div>
              <div class="file-list">
                <div class="file-row active">
                  <span class="file-name">src/tunnel/reconnect.rs</span>
                  <span><span class="stat-add">+42</span> <span class="stat-del">-11</span></span>
                </div>
                <div class="file-row">
                  <span class="file-name">src/tunnel/buffer.rs</span>
                  <span><span class="stat-add">+29</span> <span class="stat-del">-9</span></span>
                </div>
                <div class="file-row">
                  <span class="file-name">tests/reconnect_order.rs</span>
                  <span><span class="stat-add">+18</span> <span class="stat-del">-4</span></span>
                </div>
              </div>
            </div>

            <div class="panel-card" style="margin-top:auto;">
              <div class="card-kicker">
                <span>Plan</span>
                <span>2 / 3</span>
              </div>
              <div class="checks" style="border-top:0;padding-top:0;">
                <div class="check-row"><span>Bounded jittered backoff</span><span class="check-ok">&#10003;</span></div>
                <div class="check-row"><span>Drain ordered frames on reconnect</span><span class="check-ok">&#10003;</span></div>
                <div class="check-row" style="color:var(--text);"><span>Soak test Wi-Fi switchover</span><span class="dot blue"></span></div>
              </div>
            </div>
          </aside>
        </div>
      </div>
    </body>
    </html>
    """
}
