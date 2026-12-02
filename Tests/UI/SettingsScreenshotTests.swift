import AppKit
import Darwin
import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTestSupport
import SwiftUI
import Testing
@testable import GhosthubUI

@Suite("Settings documentation screenshots")
struct SettingsScreenshotTests {
    @MainActor
    @Test("exports Settings with synthetic details", arguments: [
        SettingsDomain.hosts, .keyboard, .privacy, .sidebar, .terminal,
    ])
    func settings(domain: SettingsDomain) throws {
        guard let directory = ProcessInfo.processInfo
            .environment["GHOSTHUB_SETTINGS_SCREENSHOT_DIR"] else { return }
        // The website already uses guide-terminal.png for the Appearance sheet.
        let name = domain == .terminal ? "terminal-settings" : domain.rawValue
        let path = URL(fileURLWithPath: directory)
            .appendingPathComponent("guide-\(name).png").path
        let configDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(
            at: configDirectory, withIntermediateDirectories: true
        )
        defer { try? FileManager.default.removeItem(at: configDirectory) }
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let store = SettingsStore(
            configPipeline: LibghosttyConfigPipeline(
                paths: LibghosttyConfigPaths(configDirectory: configDirectory)
            ),
            userDefaults: defaults
        )
        store.setSSHHosts([
            SSHHost(
                configKey: "build-server",
                name: "Build Server",
                platform: .linux,
                sshDestination: "user@build.example.test"
            ),
        ])
        store.selectedDomain = domain
        let agentHooks: [AgentHookSetupStatus] = [
            AgentHookSetupStatus(
                agent: "claude", displayName: "Claude Code",
                available: true, installed: true, current: true
            ),
            AgentHookSetupStatus(
                agent: "codex", displayName: "Codex",
                available: true, installed: true, current: true
            ),
        ]
        let actions = SettingsActions(loadAgentHooks: { _ in .success(agentHooks) })
        try Self.captureSheet(
            SettingsView(store: store, actions: actions)
                .defaultAppStorage(defaults)
                .frame(width: 1040, height: 744),
            to: path
        )
    }

    @MainActor
    @Test("exports the welcome sheet and the Agent Hooks list")
    func onboarding() async throws {
        guard let directory = ProcessInfo.processInfo
            .environment["GHOSTHUB_SETTINGS_SCREENSHOT_DIR"] else { return }
        let configDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(
            at: configDirectory, withIntermediateDirectories: true
        )
        defer { try? FileManager.default.removeItem(at: configDirectory) }
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let store = SettingsStore(
            configPipeline: LibghosttyConfigPipeline(
                paths: LibghosttyConfigPaths(configDirectory: configDirectory)
            ),
            userDefaults: defaults
        )
        store.setSSHHosts([
            SSHHost(
                configKey: "build-server",
                name: "Build Server",
                platform: .linux,
                sshDestination: "user@build.example.test"
            ),
            SSHHost(
                configKey: "studio",
                name: "Studio",
                platform: .macOS,
                sshDestination: "user@studio.example.test"
            ),
        ])

        try Self.captureSheet(
            OnboardingView(settingsStore: store, addHost: {}, finish: {}),
            to: URL(fileURLWithPath: directory)
                .appendingPathComponent("guide-welcome.png").path
        )

        // Settings → Agents lists every host's hooks from the shared
        // maintainer, so give it synthetic hosts and read them first.
        func status(_ agent: String, _ name: String, installed: Bool, current: Bool)
            -> AgentHookSetupStatus {
            AgentHookSetupStatus(
                agent: agent, displayName: name,
                available: true, installed: installed, current: current
            )
        }
        let hosts: [String: [AgentHookSetupStatus]] = [
            "": [
                status("claude", "Claude Code", installed: true, current: true),
                status("codex", "Codex", installed: true, current: true),
            ],
            "build-server": [
                status("claude", "Claude Code", installed: true, current: false),
                status("codex", "Codex", installed: true, current: true),
            ],
            "studio": [
                status("claude", "Claude Code", installed: false, current: false),
            ],
        ]
        let maintainer = AgentHookMaintainer.shared
        maintainer.status = { host in .success(hosts[host?.configKey ?? ""] ?? []) }
        defer { maintainer.status = nil }
        await maintainer.check(
            AgentHookTarget.all(sshHosts: store.sshHosts), installing: false
        )
        store.setAutoInstallAgentHooks(false)
        store.selectedDomain = .agents
        try Self.captureSheet(
            SettingsView(store: store)
                .defaultAppStorage(defaults)
                .frame(width: 1040, height: 744),
            to: URL(fileURLWithPath: directory)
                .appendingPathComponent("guide-agent-hooks.png").path
        )
    }

    /// Presents `content` as a dark sheet and writes the sheet's pixels,
    /// without window chrome, to `path`.
    @MainActor
    private static func captureSheet(_ content: some View, to path: String) throws {
        let controller = NSHostingController(
            rootView: Color.clear
                .sheet(isPresented: .constant(true)) {
                    content.preferredColorScheme(.dark)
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
        let frameView = try #require(sheet.contentView?.superview)
        frameView.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        frameView.layoutSubtreeIfNeeded()
        sheet.displayIfNeeded()
        // Match the demo capturer: the runtime retains this own-window API
        // even though current SDKs no longer expose it to new source.
        let library = try #require(dlopen(nil, RTLD_LAZY))
        defer { dlclose(library) }
        let symbol = try #require(dlsym(library, "CGWindowListCreateImage"))
        typealias CreateWindowImage = @convention(c) (
            CGRect, UInt32, CGWindowID, UInt32
        ) -> Unmanaged<CGImage>?
        let createImage = unsafeBitCast(symbol, to: CreateWindowImage.self)
        let imageOptions: CGWindowImageOption = [
            .boundsIgnoreFraming, .nominalResolution,
        ]
        let image = try #require(createImage(
            .null, CGWindowListOption.optionIncludingWindow.rawValue,
            CGWindowID(sheet.windowNumber), imageOptions.rawValue
        )).takeRetainedValue()
        let bitmap = NSBitmapImageRep(cgImage: image)
        let png = try #require(bitmap.representation(using: .png, properties: [:]))
        try png.write(to: URL(fileURLWithPath: path), options: .atomic)
    }
}
