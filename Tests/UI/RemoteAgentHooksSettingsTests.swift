import AppKit
import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTestSupport
import GhosthubWorkspace
import SwiftUI
import Synchronization
import Testing
@testable import GhosthubUI

@Suite("Remote host agent hooks in Settings")
struct RemoteAgentHooksSettingsTests {
    private static let buildServer = SSHHost(
        configKey: "build-server", name: "Build Server",
        platform: .linux, sshDestination: "user@build.example.test"
    )

    /// Opens Settings on the Hosts pane, where the first SSH host is
    /// selected, runs `body`, and closes the window.
    @MainActor
    private func withSettings(
        hosts: [SSHHost],
        actions: SettingsActions,
        _ body: (NSWindow) async throws -> Void
    ) async throws {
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
        store.setSSHHosts(hosts)
        store.selectedDomain = .hosts
        let window = NSWindow(
            contentViewController: NSHostingController(
                rootView: SettingsView(store: store, actions: actions)
                    .defaultAppStorage(defaults)
                    .frame(width: 1040, height: 744)
            )
        )
        // Off screen and behind other windows, so the test takes no focus.
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        defer { window.close() }
        try await body(window)
    }

    /// Awaits rather than spinning the run loop, so the section's load can
    /// resume on the main actor.
    @MainActor
    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(3)
        while !condition(), Date() < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    @MainActor
    @Test("a Linux host shows its hook status without a connection test")
    func linuxHostLoadsHookStatus() async throws {
        let requested = Mutex(Set<String?>())
        let actions = SettingsActions(loadAgentHooks: { host in
            _ = requested.withLock { $0.insert(host?.sshDestination) }
            return .success([])
        })
        try await withSettings(hosts: [Self.buildServer], actions: actions) { _ in
            try await waitUntil {
                requested.withLock { $0.contains("user@build.example.test") }
            }
        }

        #expect(requested.withLock { $0.contains("user@build.example.test") })
    }

    @MainActor
    private static func show(_ harness: HostsHarness, _ defaults: UserDefaults) -> NSWindow {
        let window = NSWindow(
            contentViewController: NSHostingController(
                rootView: harness
                    .defaultAppStorage(defaults)
                    .frame(width: 800, height: 744)
            )
        )
        window.setFrameOrigin(NSPoint(x: -20000, y: -20000))
        window.orderBack(nil)
        return window
    }

    @MainActor
    @Test("an unsaved address is checked only after Test Connection")
    func unsavedAddressWaitsForConnectionCheck() async throws {
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let requested = Mutex<[String?]>([])
        var actions = SettingsActions()
        actions.loadAgentHooks = { host in
            requested.withLock { $0.append(host?.sshDestination) }
            return .success([])
        }
        let state = HostsState(
            host: Self.buildServer, editedDestination: "user@typo.example.test"
        )
        let window = Self.show(HostsHarness(state: state, actions: actions), defaults)
        defer { window.close() }
        try await Task.sleep(for: .milliseconds(500))
        #expect(requested.withLock { $0 }.isEmpty)

        state.probeResult = HostProbeSummary(host: HostSummary(
            id: UUID(), configKey: "build-server", name: "Build Server",
            kind: .remote, platform: .linux, sshDestination: "user@typo.example.test"
        ))
        try await waitUntil { !requested.withLock { $0 }.isEmpty }

        #expect(requested.withLock { $0 } == ["user@typo.example.test"])
    }

    /// Whether the window shows the Add Project path field.
    @MainActor
    private static func showsProjectPathField(_ window: NSWindow) -> Bool {
        func search(_ view: NSView) -> Bool {
            if let field = view as? NSTextField,
               field.placeholderString == "/path/to/repository or ~/repository" {
                return true
            }
            return view.subviews.contains(where: search)
        }
        return window.contentView.map(search) ?? false
    }

    @MainActor
    @Test(
        "Add Project is offered only for a saved or tested connection",
        arguments: [false, true]
    )
    func addProjectWaitsForConfirmedConnection(tested: Bool) async throws {
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let saved = HostsState(host: Self.buildServer)
        let edited = HostsState(
            host: Self.buildServer, editedDestination: "user@typo.example.test"
        )
        let savedWindow = Self.show(
            HostsHarness(state: saved, actions: SettingsActions()),
            defaults
        )
        defer { savedWindow.close() }
        let editedWindow = Self.show(
            HostsHarness(state: edited, actions: SettingsActions()),
            defaults
        )
        defer { editedWindow.close() }
        if tested {
            edited.probeResult = HostProbeSummary(host: HostSummary(
                id: UUID(), configKey: "build-server", name: "Build Server",
                kind: .remote, platform: .linux, sshDestination: "user@typo.example.test"
            ))
        }
        try await waitUntil {
            Self.showsProjectPathField(savedWindow)
                && Self.showsProjectPathField(editedWindow) == tested
        }

        #expect(Self.showsProjectPathField(savedWindow))
        #expect(Self.showsProjectPathField(editedWindow) == tested)
    }

    @MainActor
    @Test("a connection check reloads hook status that could not load before it")
    func connectionCheckReloadsHookStatus() async throws {
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        // The first load fails as it would before the host key is approved.
        let loads = Mutex(0)
        var actions = SettingsActions()
        actions.loadAgentHooks = { _ in
            let attempt = loads.withLock { count in
                count += 1
                return count
            }
            return attempt == 1
                ? .failure(.message("Host key verification failed."))
                : .success([])
        }
        let state = HostsState(host: Self.buildServer)
        let window = Self.show(HostsHarness(state: state, actions: actions), defaults)
        defer { window.close() }
        try await waitUntil { loads.withLock { $0 } == 1 }

        // Test Connection approved the host and reached it.
        state.probeResult = HostProbeSummary(host: HostSummary(
            id: UUID(), configKey: "build-server", name: "Build Server",
            kind: .remote, platform: .linux,
            sshDestination: "user@build.example.test"
        ))
        try await waitUntil { loads.withLock { $0 } == 2 }

        #expect(loads.withLock { $0 } == 2)
    }

    @MainActor
    private static func accessibilityValue(_ key: String, on element: NSObject) -> Any? {
        guard element.responds(to: NSSelectorFromString(key)) else { return nil }
        return element.value(forKey: key)
    }

    @MainActor
    private static func accessibilityElement(
        _ identifier: String,
        in root: NSObject
    ) -> NSObject? {
        var visited: Set<ObjectIdentifier> = []
        func search(_ element: NSObject) -> NSObject? {
            guard visited.insert(ObjectIdentifier(element)).inserted else { return nil }
            if accessibilityValue("accessibilityIdentifier", on: element) as? String == identifier {
                return element
            }
            if let children = accessibilityValue("accessibilityChildren", on: element)
                as? [NSObject] {
                for child in children {
                    if let match = search(child) {
                        return match
                    }
                }
            }
            if let view = element as? NSView {
                for subview in view.subviews {
                    if let match = search(subview) {
                        return match
                    }
                }
            }
            return nil
        }
        return search(root)
    }

    @MainActor
    @Test("switching to Local Mac and back preserves an in-flight Replace Hooks operation")
    func switchingToLocalMacPreservesInFlightReplace() async throws {
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let suiteName = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let foreign = [AgentHookSetupStatus(
            agent: "claude",
            displayName: "Claude Code",
            available: true,
            installed: false,
            current: false,
            foreign: [
                AgentHookForeignEntry(
                    event: "Stop",
                    command: "kwt agent-hook run --agent claude --source kwt-tmux-agent-state",
                    managedBy: "skillshare"
                ),
            ]
        )]
        let replaced = [AgentHookSetupStatus(
            agent: "claude",
            displayName: "Claude Code",
            available: true,
            installed: true,
            current: true
        )]
        let (finishReplace, releaseReplace) = AsyncStream<Void>.makeStream()
        let replaceCalls = Mutex(0)
        let localLoads = Mutex(0)

        var actions = SettingsActions()
        actions.loadAgentHooks = { host in
            if host == nil {
                localLoads.withLock { $0 += 1 }
                return .success(replaced)
            }
            return .success(foreign)
        }
        actions.replaceAgentHooks = { _ in
            replaceCalls.withLock { $0 += 1 }
            for await _ in finishReplace {
                break
            }
            return .success(replaced)
        }

        let state = HostsState(host: Self.buildServer)
        let sshDraftID = try #require(state.selectedDraftID)
        let hostingView = NSHostingView(
            rootView: HostsHarness(state: state, actions: actions)
                .defaultAppStorage(defaults)
                .frame(width: 800, height: 1400)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 800, height: 1400)
        let window = NSWindow(
            contentRect: hostingView.frame,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = hostingView
        window.setFrameOrigin(NSPoint(x: -10_000, y: -10_000))
        window.orderFrontRegardless()
        defer { window.close() }
        func pump() {
            hostingView.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            hostingView.layoutSubtreeIfNeeded()
        }

        try await waitUntil {
            pump()
            return Self.accessibilityElement("replace-agent-hooks", in: hostingView) != nil
        }
        let initialButton = try #require(
            Self.accessibilityElement("replace-agent-hooks", in: hostingView)
        )
        _ = initialButton.perform(NSSelectorFromString("accessibilityPerformPress"))
        try await waitUntil {
            pump()
            return replaceCalls.withLock { $0 } == 1
        }

        // Switch to Local Mac, wait for Local Mac to load, then return to the SSH host.
        state.selectedDraftID = nil
        try await waitUntil {
            pump()
            return localLoads.withLock { $0 } >= 1
        }
        state.selectedDraftID = sshDraftID

        try await waitUntil {
            pump()
            return Self.accessibilityElement("replace-agent-hooks", in: hostingView) != nil
        }
        let returnedButton = try #require(
            Self.accessibilityElement("replace-agent-hooks", in: hostingView)
        )
        let title = (Self.accessibilityValue("accessibilityTitle", on: returnedButton) as? String)
            .flatMap { $0.isEmpty ? nil : $0 }
            ?? Self.accessibilityValue("accessibilityLabel", on: returnedButton) as? String
        let enabled = Self.accessibilityValue("accessibilityEnabled", on: returnedButton) as? Bool
            ?? Self.accessibilityValue("isAccessibilityEnabled", on: returnedButton) as? Bool
        #expect(title == "Replacing\u{2026}")
        #expect(enabled == false)
        _ = returnedButton.perform(NSSelectorFromString("accessibilityPerformPress"))
        pump()
        #expect(replaceCalls.withLock { $0 } == 1)

        // Complete the suspended Replace operation; the SSH host updates to Installed
        // and Replace Hooks disappears.
        releaseReplace.yield()
        try await waitUntil {
            pump()
            return Self.accessibilityElement("replace-agent-hooks", in: hostingView) == nil
        }
        #expect(Self.accessibilityElement("replace-agent-hooks", in: hostingView) == nil)
        #expect(replaceCalls.withLock { $0 } == 1)
    }
}

/// Host Settings state a test changes, as SettingsView owns it in the app.
@MainActor
@Observable
private final class HostsState {
    var drafts: [SSHHostDraft]
    var selectedDraftID: UUID?
    var probeResult: HostProbeSummary?

    let savedHosts: [SSHHost]

    /// Settings with `host` saved; `editedDestination` is an address typed
    /// in the form but not saved.
    init(host: SSHHost, editedDestination: String? = nil) {
        savedHosts = [host]
        var draft = SSHHostDraft(host)
        if let editedDestination {
            draft.sshDestination = editedDestination
        }
        drafts = [draft]
        selectedDraftID = draft.id
    }
}

private struct HostsHarness: View {
    @Bindable var state: HostsState
    let actions: SettingsActions

    var body: some View {
        HostsSettingsView(
            sshHosts: $state.drafts,
            selectedSSHHostDraftID: $state.selectedDraftID,
            hostProbeResult: $state.probeResult,
            hostProbeErrorMessage: .constant(nil),
            isProbingSSHHost: .constant(false),
            isInstallingRemoteKwt: .constant(false),
            remoteKwtInstallMessage: .constant(nil),
            tailscalePeers: .constant(nil),
            tailscaleError: .constant(nil),
            isLoadingTailscale: .constant(false),
            isTailscaleSheetPresented: .constant(false),
            isInstallingWindowsKwt: .constant(false),
            probeSSHHost: actions.probeSSHHost,
            pendingSSHHostKeyConfirmation: actions.pendingSSHHostKeyConfirmation,
            trustSSHHostKey: actions.trustSSHHostKey,
            sshAuthenticationView: actions.sshAuthenticationView,
            isSSHAuthenticationReady: actions.isSSHAuthenticationReady,
            cancelSSHAuthentication: actions.cancelSSHAuthentication,
            retainSSHAuthenticationForHandoff: actions.retainSSHAuthenticationForHandoff,
            installRemoteKwt: actions.installRemoteKwt,
            registerRemoteProject: actions.registerRemoteProject,
            loadTailscalePeers: actions.loadTailscalePeers,
            installWindowsKwt: actions.installWindowsKwt,
            loadAgentHooks: actions.loadAgentHooks,
            installAgentHooks: actions.installAgentHooks,
            replaceAgentHooks: actions.replaceAgentHooks,
            savedSSHHosts: state.savedHosts
        )
    }
}
