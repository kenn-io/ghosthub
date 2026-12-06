import AppKit
import CoreGraphics
import Darwin
import Foundation
import GhosthubSettings
import GhosthubTerminal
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
        let env = ProcessInfo.processInfo.environment
        guard let directory = env["GHOSTHUB_T3_SCREENSHOT_DIR"],
              !directory.isEmpty
        else { return }

        let baseDir = try #require(
            env["GHOSTHUB_T3_DEMO_BASE_DIR"].flatMap { $0.isEmpty ? nil : $0 },
            "Set GHOSTHUB_T3_DEMO_BASE_DIR to an isolated running t3 serve --base-dir directory."
        )
        let threadID = try #require(
            env["GHOSTHUB_T3_DEMO_THREAD_ID"].flatMap { $0.isEmpty ? nil : $0 },
            "Set GHOSTHUB_T3_DEMO_THREAD_ID to a thread ID on the isolated t3 server."
        )
        let openDiff = env["GHOSTHUB_T3_DEMO_OPEN_DIFF"] == "1"

        let outputDirectory = URL(fileURLWithPath: directory, isDirectory: true)
        try FileManager.default.createDirectory(
            at: outputDirectory,
            withIntermediateDirectories: true
        )

        let liveServer = try await LiveIsolatedT3Session.connect(
            baseDir: baseDir,
            threadID: threadID
        )

        let fixture = try SyntheticWorkspaceFixture(liveThreadID: threadID)
        defer { fixture.cleanup() }

        try await captureWorkspaceAndFinder(
            fixture: fixture,
            liveServer: liveServer,
            openDiff: openDiff,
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
    @Test("exports standalone Settings → T3 Code screenshot")
    func exportT3SettingsScreenshot() throws {
        guard let outputPath = ProcessInfo.processInfo.environment[
            "GHOSTHUB_T3_SETTINGS_SCREENSHOT_PATH"
        ], !outputPath.isEmpty else { return }

        let parentDir = URL(fileURLWithPath: outputPath).deletingLastPathComponent()
        try FileManager.default.createDirectory(
            at: parentDir,
            withIntermediateDirectories: true
        )

        let fixture = try SyntheticWorkspaceFixture(liveThreadID: "t3-settings-preview")
        defer { fixture.cleanup() }
        try captureAppearanceSheet(fixture: fixture, to: outputPath)
    }

    @MainActor
    @Test("exports side-by-side narrow tmux and T3 Code hero screenshots")
    func exportHeroScreenshots() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let directory = env["GHOSTHUB_HERO_SCREENSHOT_DIR"],
              !directory.isEmpty
        else { return }

        let baseDir = try #require(
            env["GHOSTHUB_T3_DEMO_BASE_DIR"].flatMap { $0.isEmpty ? nil : $0 },
            "Set GHOSTHUB_T3_DEMO_BASE_DIR to an isolated running t3 serve --base-dir directory."
        )
        let threadID = try #require(
            env["GHOSTHUB_T3_DEMO_THREAD_ID"].flatMap { $0.isEmpty ? nil : $0 },
            "Set GHOSTHUB_T3_DEMO_THREAD_ID to a thread ID on the isolated t3 server."
        )
        let repoPath = env["GHOSTHUB_HERO_DEMO_REPO_PATH"] ?? "/tmp/ghosthub-t3-hero/repos/dispatch"

        let outputDirectory = URL(fileURLWithPath: directory, isDirectory: true)
        try FileManager.default.createDirectory(
            at: outputDirectory,
            withIntermediateDirectories: true
        )

        let liveServer = try await LiveIsolatedT3Session.connect(
            baseDir: baseDir,
            threadID: threadID
        )
        let fixture = try SyntheticWorkspaceFixture(liveThreadID: threadID)
        defer { fixture.cleanup() }

        try await captureHeroT3Window(
            fixture: fixture,
            liveServer: liveServer,
            outputPath: outputDirectory.appendingPathComponent("hero-t3.png").path
        )

        try await captureHeroTmuxWindow(
            fixture: fixture,
            repoPath: repoPath,
            outputPath: outputDirectory.appendingPathComponent("hero-tmux.png").path
        )
    }

    @MainActor
    private func captureHeroT3Window(
        fixture: SyntheticWorkspaceFixture,
        liveServer: LiveIsolatedT3Session,
        outputPath: String
    ) async throws {
        let loader = LiveWebViewLoader()
        let state = ScreenshotWorkspaceState(
            selection: fixture.initialSelection,
            isFinderPresented: false
        )

        var appearance = T3AppearancePreferences()
        appearance.colorScheme = .dark
        appearance.usesCustomLayoutAndTypography = true
        appearance.chatWidth = .full
        appearance.interfaceFontSize = 13
        appearance.codeFontSize = 12
        appearance.diffLayout = .stacked
        appearance.diffColorScheme = .redGreen
        appearance.wordWrap = true
        let appearancePayload = T3DesktopClientSettingsReader.resolvedPayload(
            preferences: appearance,
            interfaceAppearance: .dark,
            desktopSettingsFile: URL(fileURLWithPath: "/nonexistent/client-settings.json")
        )

        let dataStore = WKWebsiteDataStore.nonPersistent()
        for cookie in liveServer.cookies {
            await dataStore.httpCookieStore.setCookie(cookie)
        }

        let rootView = ScreenshotRootHost(
            display: fixture.displayState,
            settingsStore: fixture.settingsStore,
            worktreeFlagStore: fixture.flagStore,
            state: state,
            columnVisibility: .detailOnly,
            dataStore: dataStore,
            threadURL: liveServer.threadURL,
            appearancePayload: appearancePayload,
            webViewLoader: loader
        )
        .defaultAppStorage(fixture.defaults)
        .preferredColorScheme(.dark)

        let hostingController = NSHostingController(rootView: rootView)
        let windowSize = NSSize(width: 640, height: 680)
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: windowSize),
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
        window.setContentSize(windowSize)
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
            isSidebarVisible: false,
            sidebarWidth: 0,
            canCreateWorktree: false,
            sessionTitle: titlePresentation,
            onToggleSidebar: {},
            onQuickLaunch: {},
            onSettings: {},
            onNewWorktree: {}
        )

        window.orderFrontRegardless()
        defer { window.close() }

        try await loader.waitUntilFinished(timeout: 15)
        let webView = try #require(loader.webView)
        try await waitForT3ThreadContent(in: webView, timeout: 15)
        await settleAsync(window: window, duration: .milliseconds(700))

        let webSnapshot = try await webView.takeSnapshot(configuration: nil)
        let image = try captureWindowComposite(
            window,
            webView: webView,
            webSnapshot: webSnapshot
        )
        try writePNG(image, to: outputPath)
    }

    @MainActor
    private func captureHeroTmuxWindow(
        fixture: SyntheticWorkspaceFixture,
        repoPath: String,
        outputPath: String
    ) async throws {
        let tmuxPath = [
            "/opt/homebrew/bin/tmux",
            "/usr/local/bin/tmux",
            "/usr/bin/tmux",
        ].first(where: { FileManager.default.isExecutableFile(atPath: $0) })
        let resolvedTmux = try #require(tmuxPath, "tmux binary is required for hero-tmux capture")

        let server = try TestTmuxServer(
            tmuxPath: resolvedTmux,
            socket: .runOwned(purpose: "hero-shot")
        )
        defer { server.stop() }

        let scriptURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("ghosthub-hero-tmux-\(UUID().uuidString).sh")
        defer { try? FileManager.default.removeItem(at: scriptURL) }
        let script = """
        #!/bin/sh
        clear
        printf '\\033[1;36mdev@gpu-01\\033[0m \\033[1;34m~/code/dispatch\\033[0m \\033[35mfix/stream-backoff\\033[0m\\n'
        printf '\\033[32m❯\\033[0m go test -race -v ./...\\n'
        printf '\\033[90m=== RUN   TestNextDelayGrowthAndCap\\033[0m\\n'
        printf '\\033[32m--- PASS:\\033[0m TestNextDelayGrowthAndCap (0.00s)\\n'
        printf '\\033[90m=== RUN   TestNextDelayDeterministicJitter\\033[0m\\n'
        printf '\\033[32m--- PASS:\\033[0m TestNextDelayDeterministicJitter (0.00s)\\n'
        printf '\\033[90m=== RUN   TestNextDelayResetAndOverflow\\033[0m\\n'
        printf '\\033[32m--- PASS:\\033[0m TestNextDelayResetAndOverflow (0.00s)\\n'
        printf '\\033[32mPASS\\033[0m\\n'
        printf 'ok  \\texample.test/dispatch\\t0.214s\\n\\n'
        printf '\\033[1;36mdev@gpu-01\\033[0m \\033[1;34m~/code/dispatch\\033[0m \\033[35mfix/stream-backoff\\033[0m\\n'
        printf '\\033[32m❯\\033[0m git diff --stat\\n'
        printf ' reconnect.go      |  \\033[32m48 +++++++++++++++\\033[31m--\\033[0m\\n'
        printf ' reconnect_test.go | \\033[32m134 +++++++++++++++++++++++\\033[31m--\\033[0m\\n'
        printf ' 2 files changed, 182 insertions(+), 4 deletions(-)\\n\\n'
        printf '\\033[1;36mdev@gpu-01\\033[0m \\033[1;34m~/code/dispatch\\033[0m \\033[35mfix/stream-backoff\\033[0m\\n'
        printf '\\033[32m❯\\033[0m git status -sb\\n'
        printf '\\033[32m##\\033[0m \\033[1mfix/stream-backoff\\033[0m\\n'
        printf ' \\033[33mM\\033[0m reconnect.go\\n'
        printf ' \\033[33mM\\033[0m reconnect_test.go\\n\\n'
        printf '\\033[1;36mdev@gpu-01\\033[0m \\033[1;34m~/code/dispatch\\033[0m \\033[35mfix/stream-backoff\\033[0m\\n'
        printf '\\033[32m❯\\033[0m '
        exec /bin/sleep 120
        """
        try script.write(to: scriptURL, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes(
            [.posixPermissions: 0o700],
            ofItemAtPath: scriptURL.path
        )

        try server.createSession("eval-runner", command: scriptURL.path)

        func runTmux(_ arguments: [String]) throws {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: resolvedTmux)
            process.arguments = server.connectionArguments + arguments
            process.environment = ProcessInfo.processInfo.environment
            try process.run()
            process.waitUntilExit()
        }

        try runTmux(["set-option", "-g", "status-right", " \"gpu-01\""])
        try runTmux(["set-option", "-g", "status-left", "[eval-runner] "])
        try runTmux(["set-option", "-g", "status-left-length", "20"])
        try runTmux(["set-option", "-g", "status-style", "bg=#1c2430,fg=#9bb0c9"])
        try runTmux([
            "set-option",
            "-g",
            "window-status-current-style",
            "bg=#263242,fg=#7fd8ff,bold",
        ])
        try runTmux(["rename-window", "-t", "eval-runner:0", "zsh"])

        let remoteHost = try #require(
            fixture.snapshot.hosts.first(where: { $0.kind == .remote })
        )
        let activeTmux = WorkspaceTmuxSessionSelection(
            hostID: remoteHost.id,
            name: "eval-runner"
        )
        let tmuxDisplay = WorkspaceDisplayState(
            snapshot: fixture.snapshot,
            activeTmuxSession: activeTmux,
            activeTmuxSessionIsConnected: true,
            isT3FinderAvailable: true,
            t3FinderCatalogs: fixture.displayState.t3FinderCatalogs,
            watchedT3Threads: fixture.displayState.watchedT3Threads,
            unwatchedT3AttentionCount: fixture.displayState.unwatchedT3AttentionCount
        )
        let state = ScreenshotWorkspaceState(
            selection: WorkspaceSelection(selectedHostID: remoteHost.id),
            isFinderPresented: false
        )

        let configTempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("ghosthub-hero-config-\(UUID().uuidString)", isDirectory: true)
        let configDir = configTempRoot
            .appendingPathComponent(".config", isDirectory: true)
            .appendingPathComponent("ghosthub", isDirectory: true)
        try FileManager.default.createDirectory(
            at: configDir,
            withIntermediateDirectories: true
        )
        defer { try? FileManager.default.removeItem(at: configTempRoot) }

        let pipeline = LibghosttyConfigPipeline(
            paths: .init(configDirectory: configDir)
        )
        let heroGhosttyConf = """
        window-vsync = false
        font-size = 13
        background = 12151a
        foreground = e6ebf2
        window-padding-x = 12
        window-padding-y = 10
        """
        try heroGhosttyConf.write(
            to: pipeline.paths.terminalAppearanceConfigFile,
            atomically: true,
            encoding: .utf8
        )

        let runtime = LibghosttyRuntime(pipeline: pipeline)
        let coordinator = TerminalSurfaceCoordinator(runtime: runtime)
        var attachEnv = ["TMUX": ""]
        if let tmuxTmpDir = ProcessInfo.processInfo.environment["TMUX_TMPDIR"] {
            attachEnv["TMUX_TMPDIR"] = tmuxTmpDir
        }
        let surface = try #require(
            coordinator.surface(
                for: SurfaceKey(
                    worktreeID: nil,
                    hostID: remoteHost.id,
                    target: .tmuxSession
                ),
                configuration: TerminalSurfaceConfiguration(
                    workingDirectory: repoPath,
                    command: "\(resolvedTmux) \(server.connectionArguments.joined(separator: " ")) attach-session -t eval-runner",
                    environmentVariables: attachEnv
                )
            )
        )
        do {
            let rootView = RootView(
                display: tmuxDisplay,
                content: ContentBuilders(
                    tmuxSessionContentBuilder: { _, _, _, _ in
                        AnyView(HeroTerminalSurfaceRepresentable(view: surface))
                    }
                ),
                settingsStore: fixture.settingsStore,
                worktreeFlagStore: fixture.flagStore,
                selection: Binding(
                    get: { state.selection },
                    set: { state.selection = $0 }
                )
            )
            .defaultAppStorage(fixture.defaults)
            .preferredColorScheme(.dark)

            let hostingController = NSHostingController(rootView: rootView)
            let windowSize = NSSize(width: 780, height: 680)
            let window = NSWindow(
                contentRect: NSRect(origin: .zero, size: windowSize),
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
            window.setContentSize(windowSize)
            window.center()

            let titlebarController = CompactWorkspaceTitlebarController()
            let titlePresentation = SessionTitlebarPresentation.resolve(
                activeTmuxSession: activeTmux,
                activeHerdrSession: nil,
                activeZellijSession: nil,
                activeBackendTerminal: nil,
                activeT3Thread: nil,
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

            window.orderFrontRegardless()
            defer { window.close() }

            // Wait for libghostty to attach to tmux and draw the final frame.
            await settleAsync(window: window, duration: .milliseconds(1600))
            let image = try captureSingleWindow(window)
            try writePNG(image, to: outputPath)
            await surface.shutdown()
        } catch {
            await surface.shutdown()
            throw error
        }
    }

    @MainActor
    private func captureWorkspaceAndFinder(
        fixture: SyntheticWorkspaceFixture,
        liveServer: LiveIsolatedT3Session,
        openDiff: Bool,
        workspacePath: String,
        finderPath: String
    ) async throws {
        let loader = LiveWebViewLoader()
        let state = ScreenshotWorkspaceState(
            selection: fixture.initialSelection,
            isFinderPresented: false
        )

        var appearance = T3AppearancePreferences()
        appearance.colorScheme = .dark
        appearance.usesCustomLayoutAndTypography = true
        appearance.chatWidth = .wide
        appearance.interfaceFontSize = 13
        appearance.codeFontSize = 12
        appearance.diffLayout = .stacked
        appearance.diffColorScheme = .redGreen
        appearance.wordWrap = true
        let appearancePayload = T3DesktopClientSettingsReader.resolvedPayload(
            preferences: appearance,
            interfaceAppearance: .dark,
            desktopSettingsFile: URL(fileURLWithPath: "/nonexistent/client-settings.json")
        )

        let dataStore = WKWebsiteDataStore.nonPersistent()
        for cookie in liveServer.cookies {
            await dataStore.httpCookieStore.setCookie(cookie)
        }

        let rootView = ScreenshotRootHost(
            display: fixture.displayState,
            settingsStore: fixture.settingsStore,
            worktreeFlagStore: fixture.flagStore,
            state: state,
            dataStore: dataStore,
            threadURL: liveServer.threadURL,
            appearancePayload: appearancePayload,
            webViewLoader: loader
        )
        .defaultAppStorage(fixture.defaults)
        .preferredColorScheme(.dark)

        let hostingController = NSHostingController(rootView: rootView)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1360, height: 840),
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
        window.setContentSize(NSSize(width: 1360, height: 840))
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

        window.orderFrontRegardless()
        defer { window.close() }

        try await loader.waitUntilFinished(timeout: 15)
        let webView = try #require(loader.webView)
        try await waitForT3ThreadContent(in: webView, timeout: 15)

        if openDiff {
            await openDiffPanelIfAvailable(in: webView)
            try await waitForDiffContent(in: webView, timeout: 12)
            await expandAllDiffsIfAvailable(in: webView)
            await settleAsync(window: window, duration: .milliseconds(900))
        } else {
            await settleAsync(window: window, duration: .milliseconds(700))
        }

        // Force WebKit to flush composited scroll tiles (such as T3 Code's
        // virtualized message timeline) and composite the snapshot cleanly.
        let webSnapshot = try await webView.takeSnapshot(configuration: nil)
        let workspaceImage = try captureWindowComposite(
            window,
            webView: webView,
            webSnapshot: webSnapshot
        )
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
        await settleAsync(window: window, duration: .milliseconds(450))
        popoverWindow.contentView?.layoutSubtreeIfNeeded()
        popoverWindow.displayIfNeeded()

        let finderImage = try captureWindowComposite(
            window,
            webView: webView,
            webSnapshot: webSnapshot
        )
        try writePNG(finderImage, to: finderPath)
    }

    @MainActor
    private func waitForT3ThreadContent(
        in webView: WKWebView,
        timeout: TimeInterval
    ) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            let result = try? await webView.evaluateJavaScript("""
            (() => {
              const text = (document.body && document.body.innerText) || "";
              const path = window.location.pathname || "";
              if (path.startsWith("/pair")) return "PAIRING";
              if (text.includes("NextDelay") && text.includes("Ask anything") && !text.includes("Connecting to server")) {
                const container = document.querySelector(".legend-list-content-container");
                if (container) {
                  for (const child of container.children) {
                    if (child.innerText && child.innerText.includes("NextDelay")) {
                      if (getComputedStyle(child).opacity !== "1") {
                        // Headless swiftpm-testing-helper throttles WebKit rAF
                        // so LegendList's initial opacity:0 fade-in never fires.
                        child.style.opacity = "1";
                      }
                    }
                  }
                }
                return "READY:" + text.length;
              }
              return "WAITING:" + path + ":" + text.length;
            })();
            """)
            if let status = result as? String {
                if status.hasPrefix("READY:") {
                    return
                }
                if status == "PAIRING" {
                    throw NSError(
                        domain: "T3CodeScreenshotTests",
                        code: 1,
                        userInfo: [
                            NSLocalizedDescriptionKey:
                                "T3 Code redirected to /pair instead of loading the authenticated thread.",
                        ]
                    )
                }
            }
            try? await Task.sleep(for: .milliseconds(250))
        }
        let snapshotText = await (try? webView.evaluateJavaScript(
            "document.body ? document.body.innerText.slice(0, 600) : ''"
        )) as? String ?? ""
        throw NSError(
            domain: "T3CodeScreenshotTests",
            code: 2,
            userInfo: [
                NSLocalizedDescriptionKey:
                    "Timed out waiting for T3 Code thread messages to render. Body: \(snapshotText)",
            ]
        )
    }

    @MainActor
    private func waitForDiffContent(
        in webView: WKWebView,
        timeout: TimeInterval
    ) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            let ready = await (try? webView.evaluateJavaScript("""
            (() => {
              const text = (document.body && document.body.innerText) || "";
              return text.includes("Diff") && text.includes("reconnect.go") && text.includes("reconnect_test.go");
            })();
            """)) as? Bool ?? false
            if ready {
                return
            }
            try? await Task.sleep(for: .milliseconds(250))
        }
    }

    @MainActor
    private func openDiffPanelIfAvailable(in webView: WKWebView) async {
        // Trigger T3 Code's Diff toggle via Cmd-D only (never click arbitrary
        // buttons that might launch an external editor).
        _ = try? await webView.evaluateJavaScript("""
        (() => {
          window.dispatchEvent(new KeyboardEvent('keydown', { key: 'd', metaKey: true, bubbles: true }));
          return true;
        })();
        """)
    }

    @MainActor
    private func expandAllDiffsIfAvailable(in webView: WKWebView) async {
        _ = try? await webView.evaluateJavaScript("""
        (() => {
          const buttons = Array.from(document.querySelectorAll('button'));
          const expandBtn = buttons.find((b) => {
            const meta = ((b.getAttribute('aria-label') || '') + ' ' + (b.getAttribute('title') || '')).toLowerCase();
            return meta.includes('expand') && !meta.includes('open') && !meta.includes('editor') && !meta.includes('cursor');
          });
          if (expandBtn) {
            expandBtn.click();
            return true;
          }
          return false;
        })();
        """)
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
        fixture.settingsStore.selectedDomain = .t3Code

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
        settle(window: sheet, duration: 0.3)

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
    private func captureWindowComposite(
        _ window: NSWindow,
        webView: WKWebView? = nil,
        webSnapshot: NSImage? = nil
    ) throws -> CGImage {
        let baseImage = try captureSingleWindow(window)
        let visibleChildren = (window.childWindows ?? []).filter {
            $0.isVisible && $0.frame.width >= 100 && $0.frame.height >= 100
        }
        guard !visibleChildren.isEmpty || (webView != nil && webSnapshot != nil) else {
            return baseImage
        }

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

        if let webView,
           let webSnapshot,
           let webCGImage = webSnapshot.cgImage(forProposedRect: nil, context: nil, hints: nil) {
            let webRectInWindow = webView.convert(webView.bounds, to: nil)
            let rect = CGRect(
                x: webRectInWindow.minX * scaleX,
                y: webRectInWindow.minY * scaleY,
                width: webRectInWindow.width * scaleX,
                height: webRectInWindow.height * scaleY
            )
            context.draw(webCGImage, in: rect)
        }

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

private struct LiveIsolatedT3Session: Sendable {
    let origin: URL
    let environmentID: String
    let threadURL: URL
    let cookies: [HTTPCookie]

    static func connect(
        baseDir: String,
        threadID: String
    ) async throws -> LiveIsolatedT3Session {
        let probe = T3CodeRuntimeProbe.probeLocalRuntimeDirectly(
            environment: ["T3CODE_HOME": baseDir]
        )
        guard case let .running(runtime) = probe,
              let origin = URL(string: runtime.origin)
        else {
            throw NSError(
                domain: "T3CodeScreenshotTests",
                code: 10,
                userInfo: [
                    NSLocalizedDescriptionKey:
                        "Isolated t3 serve is not running under \(baseDir).",
                ]
            )
        }

        let envIDPath = URL(fileURLWithPath: baseDir)
            .appendingPathComponent("userdata/environment-id")
        let environmentID = try String(contentsOf: envIDPath, encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)

        let t3Path = ProcessInfo.processInfo.environment["GHOSTHUB_T3_BINARY"]
            ?? "\(NSHomeDirectory())/.local/bin/t3"
        let pairProcess = Process()
        pairProcess.executableURL = URL(fileURLWithPath: t3Path)
        pairProcess.arguments = [
            "pair", "--base-dir", baseDir, "--ttl", "5m", "--label", "ghosthub-screenshot",
        ]
        var pairEnv = ProcessInfo.processInfo.environment
        pairEnv["T3CODE_HOME"] = baseDir
        pairProcess.environment = pairEnv
        let stdout = Pipe()
        pairProcess.standardOutput = stdout
        pairProcess.standardError = Pipe()
        try pairProcess.run()
        pairProcess.waitUntilExit()
        let pairOutput = String(
            decoding: stdout.fileHandleForReading.readDataToEndOfFile(),
            as: UTF8.self
        )
        guard let token = T3CodePairOutputParser.parseToken(from: pairOutput) else {
            throw NSError(
                domain: "T3CodeScreenshotTests",
                code: 11,
                userInfo: [
                    NSLocalizedDescriptionKey:
                        "Failed to parse pairing token from t3 pair output: \(pairOutput)",
                ]
            )
        }

        let exchangeURL = origin.appendingPathComponent("api/auth/browser-session")
        var request = URLRequest(url: exchangeURL)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(["credential": token])

        let config = URLSessionConfiguration.ephemeral
        config.httpCookieAcceptPolicy = .never
        config.httpShouldSetCookies = false
        let session = URLSession(configuration: config)
        let (_, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse,
              (200 ..< 300).contains(http.statusCode)
        else {
            throw NSError(
                domain: "T3CodeScreenshotTests",
                code: 12,
                userInfo: [
                    NSLocalizedDescriptionKey: "Failed to exchange T3 pairing token for session cookie.",
                ]
            )
        }
        var headerFields: [String: String] = [:]
        for (key, value) in http.allHeaderFields {
            if let k = key as? String, let v = value as? String {
                headerFields[k] = v
            }
        }
        let cookies = HTTPCookie.cookies(
            withResponseHeaderFields: headerFields,
            for: exchangeURL
        )
        guard !cookies.isEmpty,
              let threadURL = T3ThreadSummary.threadURL(
                  origin: origin,
                  environmentID: environmentID,
                  threadID: threadID
              )
        else {
            throw NSError(
                domain: "T3CodeScreenshotTests",
                code: 13,
                userInfo: [
                    NSLocalizedDescriptionKey: "Missing session cookie or invalid thread URL.",
                ]
            )
        }
        return LiveIsolatedT3Session(
            origin: origin,
            environmentID: environmentID,
            threadURL: threadURL,
            cookies: cookies
        )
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
private final class LiveWebViewLoader: NSObject, WKNavigationDelegate {
    weak var webView: WKWebView?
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

private struct LiveT3WebView: NSViewRepresentable {
    let dataStore: WKWebsiteDataStore
    let threadURL: URL
    let appearancePayload: T3ResolvedAppearancePayload
    let loader: LiveWebViewLoader

    func makeNSView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = dataStore
        configuration.userContentController.addUserScript(
            T3ThreadWebViewModel.pinnedThreadUserScript()
        )
        configuration.userContentController.addUserScript(
            WKUserScript(
                source: T3ThreadWebViewModel.appearanceApplyScript(
                    for: appearancePayload,
                    dispatchStorageEvents: false
                ),
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true
            )
        )
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = loader
        webView.appearance = NSAppearance(named: .darkAqua)
        webView.setValue(false, forKey: "drawsBackground")
        loader.webView = webView
        webView.load(URLRequest(url: threadURL))
        return webView
    }

    func updateNSView(_ nsView: WKWebView, context: Context) {}
}

private struct HeroTerminalSurfaceRepresentable: NSViewRepresentable {
    let view: TerminalSurfaceView

    func makeNSView(context: Context) -> TerminalSurfaceView {
        view
    }

    func updateNSView(_ nsView: TerminalSurfaceView, context: Context) {}
}

private struct ScreenshotRootHost: View {
    let display: WorkspaceDisplayState
    let settingsStore: SettingsStore
    let worktreeFlagStore: WorktreeFlagStore
    @ObservedObject var state: ScreenshotWorkspaceState
    var columnVisibility: NavigationSplitViewVisibility = .all
    let dataStore: WKWebsiteDataStore
    let threadURL: URL
    let appearancePayload: T3ResolvedAppearancePayload
    let webViewLoader: LiveWebViewLoader

    var body: some View {
        RootView(
            display: display,
            content: ContentBuilders(
                t3ThreadContentBuilder: { _, _ in
                    AnyView(
                        LiveT3WebView(
                            dataStore: dataStore,
                            threadURL: threadURL,
                            appearancePayload: appearancePayload,
                            loader: webViewLoader
                        )
                    )
                }
            ),
            settingsStore: settingsStore,
            worktreeFlagStore: worktreeFlagStore,
            selection: $state.selection,
            columnVisibility: .constant(columnVisibility),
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

    init(liveThreadID: String) throws {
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
            threadID: liveThreadID,
            title: "Stream backoff",
            projectName: "dispatch",
            serverOrigin: remoteOrigin,
            isPinned: true,
            isSettled: false,
            isRunning: false,
            needsApproval: false,
            pullRequestCount: 0,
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
            isRunning: true,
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
                threads: [remoteFuzzThread, remoteBenchThread, remoteBackoffThread],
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
