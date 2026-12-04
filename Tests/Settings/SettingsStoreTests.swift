import Combine
import Foundation
import GhosthubTestSupport
import Testing
@testable import GhosthubTerminalSupport
@testable import GhosthubSettings
import GhosthubWorkspace

@MainActor
final class SettingsStoreTests {
    private let tempRoot: URL
    private let suiteName: String
    private let defaults: UserDefaults
    private let paths: LibghosttyConfigPaths

    init() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                UUID().uuidString, isDirectory: true
            )
        try FileManager.default.createDirectory(
            at: tempRoot, withIntermediateDirectories: true
        )
        let configDir = tempRoot
            .appendingPathComponent(".config", isDirectory: true)
            .appendingPathComponent("ghosthub", isDirectory: true)
        paths = LibghosttyConfigPaths(configDirectory: configDir)

        suiteName = testDefaultsSuite()
        defaults = try #require(
            UserDefaults(suiteName: suiteName)
        )
    }

    deinit {
        UserDefaults(suiteName: suiteName)?
            .removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: tempRoot)
    }

    // MARK: - Fixture Helpers

    private func makeSUT() -> SettingsStore {
        SettingsStore(
            configPipeline: LibghosttyConfigPipeline(paths: paths),
            userDefaults: defaults
        )
    }

    private func writeAppConfig(toml: String) throws {
        try FileManager.default.createDirectory(
            at: paths.configDirectory,
            withIntermediateDirectories: true
        )
        let configToml = paths.configDirectory
            .appendingPathComponent("config.toml")
        try toml.write(
            to: configToml, atomically: true, encoding: .utf8
        )
    }

    private func writeGlobalConfig(_ content: String) throws {
        try FileManager.default.createDirectory(
            at: paths.configDirectory,
            withIntermediateDirectories: true
        )
        try content.write(
            to: paths.globalConfigFile,
            atomically: true,
            encoding: .utf8
        )
    }

    private func readAppConfig() throws -> String {
        let configToml = paths.configDirectory
            .appendingPathComponent("config.toml")
        return try String(contentsOf: configToml, encoding: .utf8)
    }

    private func readGlobalConfig() throws -> String {
        try String(
            contentsOf: paths.globalConfigFile, encoding: .utf8
        )
    }

    private func readTerminalAppearanceConfig() throws -> String {
        try String(
            contentsOf: paths.terminalAppearanceConfigFile,
            encoding: .utf8
        )
    }

    private func assertFileContains(
        _ content: String,
        at url: URL,
        message: @autoclosure () -> String = "",
        sourceLocation: SourceLocation = #_sourceLocation
    ) throws {
        let text = try String(contentsOf: url, encoding: .utf8)
        let renderedMessage = message()
        if !text.contains(content) {
            Issue.record(
                Comment(rawValue: renderedMessage.isEmpty
                    ? "Expected \(url.path) to contain '\(content)'."
                    : renderedMessage),
                sourceLocation: sourceLocation
            )
        }
        #expect(text.contains(content), sourceLocation: sourceLocation)
    }

    private func assertContainsAll(
        _ text: String,
        _ substrings: String...,
        sourceLocation: SourceLocation = #_sourceLocation
    ) {
        for substring in substrings {
            #expect(
                text.contains(substring),
                "Expected text to contain '\(substring)'",
                sourceLocation: sourceLocation
            )
        }
    }

    private func extractManagedBlock(
        from contents: String
    ) -> String {
        contents.components(
            separatedBy: "# >>> Ghosthub managed terminal settings >>>"
        ).last?.components(
            separatedBy: "# <<< Ghosthub managed terminal settings <<<"
        ).first ?? ""
    }

    // MARK: - Tests

    @Test("session previews default to off and persist stable raw values")
    func sessionPreviewModePersistence() {
        let store = makeSUT()

        #expect(store.sessionPreviewMode == .off)

        for mode in SessionPreviewMode.allCases {
            store.setSessionPreviewMode(mode)
            #expect(makeSUT().sessionPreviewMode == mode)
        }
    }

    @Test("unknown session preview modes fall back to off")
    func unknownSessionPreviewModeFallsBackToOff() {
        defaults.set(
            "future-mode",
            forKey: "ghosthub.settings.terminal.sessionPreviewMode"
        )

        #expect(makeSUT().sessionPreviewMode == .off)
    }

    @Test
    func testLoadingDefaultsReflectsGhosthubTerminalDefaults() {
        let store = makeSUT()

        #expect(store.interfaceAppearance == .system)
        #expect(store.notificationConfiguration.showMacOSNotifications)
        #expect(
            store.notificationConfiguration.attentionSound
                == .systemDefault
        )
        #expect(store.terminalPreferences.cursorStyle == .block)
        #expect(!store.terminalPreferences.allowShellIntegrationToControlCursor)
        #expect(store.terminalPreferences.hideMouseWhileTyping)
        #expect(store.terminalPreferences.copySelectionToClipboard)
        #expect(
            store.terminalAppearancePreferences
                == SettingsStore.defaultTerminalAppearancePreferences
        )
        #expect(
            !store.terminalAppearancePreferences
                .appliesThemeToTmuxSessions
        )
        #expect(!store.worktreePreferences.hideRootCheckout)
        #expect(store.worktreePreferences.hideKwtManagedSessions)
        #expect(store.tmuxSessionPreferences.hiddenSessionPatterns.isEmpty)
        #expect(store.shareAnonymousUsageData)
        #expect(
            store.shortcutPreferences.resolved
                == ApplicationShortcutCatalog.compiledDefaults
        )
    }

    @Test("startup preserves a symlinked terminal config")
    func startupPreservesSymlinkedTerminalConfig() throws {
        let managedDirectory = tempRoot.appendingPathComponent(
            "managed-config",
            isDirectory: true
        )
        let managedConfig = managedDirectory.appendingPathComponent(
            "ghostty.conf",
            isDirectory: false
        )
        try FileManager.default.createDirectory(
            at: managedDirectory,
            withIntermediateDirectories: true
        )
        try FileManager.default.createDirectory(
            at: paths.configDirectory,
            withIntermediateDirectories: true
        )
        try LibghosttyConfigPipeline.defaultGlobalConfigContents.write(
            to: managedConfig,
            atomically: true,
            encoding: .utf8
        )
        try FileManager.default.createSymbolicLink(
            at: paths.globalConfigFile,
            withDestinationURL: managedConfig
        )

        _ = makeSUT()

        let destination = try? FileManager.default
            .destinationOfSymbolicLink(
                atPath: paths.globalConfigFile.path
            )
        #expect(destination == managedConfig.path)
        let managedContents = try String(
            contentsOf: managedConfig,
            encoding: .utf8
        )
        #expect(managedContents.contains(
            "# >>> Ghosthub managed terminal settings >>>"
        ))
    }

    @Test(
        "a new ghostty.conf sets each terminal setting once",
        arguments: [
            "term",
            "cursor-style",
            "mouse-hide-while-typing",
            "copy-on-select",
            "shell-integration",
        ]
    )
    func newConfigSetsEachTerminalSettingOnce(key: String) throws {
        // The pipeline may create the file before the settings store runs,
        // and the store then rewrites it on every launch.
        _ = try LibghosttyConfigPipeline(paths: paths).prepareGlobalConfig()
        _ = makeSUT()
        _ = makeSUT()

        let contents = try String(
            contentsOf: paths.globalConfigFile,
            encoding: .utf8
        )
        let settings = contents.split(separator: "\n").filter {
            $0.split(separator: "=", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespaces) == key
        }
        #expect(settings.count == 1)
    }

    @Test("startup uses defaults and reports invalid shortcut config")
    func invalidStartupShortcutConfigUsesDefaults() throws {
        try writeAppConfig(toml: """
        [keyboard.shortcuts]
        next-sibling = "shift+tab"
        """)

        let store = makeSUT()

        #expect(
            store.shortcutPreferences.resolved
                == ApplicationShortcutCatalog.compiledDefaults
        )
        #expect(store.shortcutConfigurationIssue?.action == .nextSibling)

        #expect(store.setShortcutOverrides(
            store.shortcutPreferences.overrides
        ))
        #expect(try !readAppConfig().contains("next-sibling"))
        #expect(store.shortcutConfigurationIssue == nil)
    }

    @Test("invalid live reload retains the last valid registry")
    func invalidLiveReloadRetainsShortcuts() throws {
        try writeAppConfig(toml: """
        [keyboard.shortcuts]
        next-sibling = "cmd+k"
        """)
        let store = makeSUT()
        let valid = store.shortcutPreferences
        try writeAppConfig(toml: """
        [keyboard.shortcuts]
        next-sibling = 42
        """)

        store.reloadShortcutConfiguration()

        #expect(store.shortcutPreferences == valid)
        #expect(store.shortcutConfigurationIssue?.action == .nextSibling)
    }

    @Test("shortcut persistence validates before changing disk or state")
    func invalidShortcutPersistenceIsAtomic() throws {
        try writeAppConfig(toml: """
        [keyboard.shortcuts]
        future-action = "future"
        """)
        let store = makeSUT()
        let original = try readAppConfig()
        let originalPreferences = store.shortcutPreferences

        let didPersist = store.setShortcutOverrides([
            .nextSibling: .binding(
                try ApplicationKeyBinding(parsing: "cmd+k")
            ),
            .previousSibling: .binding(
                try ApplicationKeyBinding(parsing: "cmd+k")
            ),
        ])

        #expect(!didPersist)
        #expect(try readAppConfig() == original)
        #expect(store.shortcutPreferences == originalPreferences)
    }

    @Test("shortcut persistence writes normalized values once")
    func persistsShortcutOverrides() throws {
        try writeAppConfig(toml: """
        [keyboard.shortcuts]
        next-sibling = "ctrl+tab"
        future-action = "future"
        """)
        let store = makeSUT()

        let didPersist = store.setShortcutOverrides([
            .nextSibling: .binding(
                try ApplicationKeyBinding(parsing: "CMD+K")
            ),
            .splitRight: .unbound,
        ])

        #expect(didPersist)
        #expect(store.shortcutConfigurationIssue == nil)
        let contents = try readAppConfig()
        #expect(contents.contains("next-sibling = \"cmd+k\""))
        #expect(contents.contains("split-right = \"none\""))
        #expect(contents.contains("future-action = \"future\""))
    }

    @Test("quit confirmation defaults to enabled and persists")
    func quitConfirmationPreferencePersists() {
        let store = makeSUT()
        #expect(store.confirmBeforeQuitting)

        store.setConfirmBeforeQuitting(false)

        let reloaded = makeSUT()

        #expect(!reloaded.confirmBeforeQuitting)
    }

    @Test("automatic agent hooks and the finished welcome stay off until chosen, then persist")
    func agentHookAndWelcomePreferencesPersist() {
        let store = makeSUT()
        #expect(!store.autoInstallAgentHooks)
        #expect(!store.onboardingCompleted)

        store.setAutoInstallAgentHooks(true)
        store.setOnboardingCompleted(true)

        let reloaded = makeSUT()
        #expect(reloaded.autoInstallAgentHooks)
        #expect(reloaded.onboardingCompleted)
    }

    @Test("continuing interrupted agents is off until chosen, then persists")
    func continueInterruptedAgentsPersists() {
        #expect(!makeSUT().continueInterruptedAgents)

        makeSUT().setContinueInterruptedAgents(true)

        #expect(makeSUT().continueInterruptedAgents)
    }

    @Test("duplicate exe.dev destinations remain available for correction")
    func duplicateExeDestinationsRemainInSettings() {
        let accounts = [
            ExeAccount(
                configKey: "personal",
                name: "Personal",
                sshDestination: "exe.dev"
            ),
            ExeAccount(
                configKey: "work",
                name: "Work",
                sshDestination: "exe.dev"
            ),
        ]
        makeSUT().setExeAccounts(accounts)

        let reloaded = makeSUT()

        #expect(reloaded.exeAccounts == accounts)
        #expect(
            ExeAccountSanitizer.discoverableAccounts(
                reloaded.exeAccounts
            ).isEmpty
        )
    }

    @Test
    func exeAccountsStoredBeforeTagFiltersStillLoad() {
        let legacy = Data("""
        [{"configKey":"personal","name":"Personal","sshDestination":"exe.dev","isEnabled":true}]
        """.utf8)
        defaults.set(legacy, forKey: "ghosthub.settings.hosts.exeAccounts")

        #expect(makeSUT().exeAccounts == [ExeAccount(
            configKey: "personal",
            name: "Personal",
            sshDestination: "exe.dev"
        )])
    }

    @Test
    func exeAccountTagFiltersSurviveAReload() {
        makeSUT().setExeAccounts([ExeAccount(
            configKey: "personal",
            name: "Personal",
            sshDestination: "exe.dev",
            tagFilter: "dev, prod"
        )])

        #expect(makeSUT().exeAccounts.first?.tagFilter == "dev, prod")
    }

    @Test
    func testLoadingHiddenTmuxSessionPatternsFromAppConfig() throws {
        try writeAppConfig(toml: """
        [tmux]
        hidden_session_patterns = ["forge-*", "scratch-?"]
        """)

        let store = makeSUT()

        #expect(
            store.tmuxSessionPreferences.hiddenSessionPatterns
                == ["forge-*", "scratch-?"]
        )
    }

    @Test
    func testUpdatingHiddenTmuxSessionPatternsPreservesAppConfig() throws {
        try writeAppConfig(toml: """
        [general]
        default_shell = "/bin/bash"
        """)
        let store = makeSUT()

        store.setHiddenTmuxSessionPatterns([
            " forge-* ", "", "scratch-?", "forge-*",
        ])

        #expect(
            store.tmuxSessionPreferences.hiddenSessionPatterns
                == ["forge-*", "scratch-?"]
        )
        let contents = try readAppConfig()
        #expect(contents.contains("default_shell = \"/bin/bash\""))

        let reloaded = makeSUT()
        #expect(
            reloaded.tmuxSessionPreferences.hiddenSessionPatterns
                == ["forge-*", "scratch-?"]
        )
    }

    @Test
    func testUnchangedHiddenTmuxSessionPatternsDoNotCreateAppConfig() {
        let store = makeSUT()

        store.setHiddenTmuxSessionPatterns([])

        #expect(
            !FileManager.default.fileExists(
                atPath: store.appConfigFile.path
            )
        )
    }

    @Test
    func testFailedHiddenTmuxSessionPatternWriteCanBeRetried() throws {
        try FileManager.default.createDirectory(
            at: paths.configDirectory,
            withIntermediateDirectories: true
        )
        let configFile = paths.configDirectory
            .appendingPathComponent("config.toml")
        try FileManager.default.createDirectory(
            at: configFile,
            withIntermediateDirectories: false
        )
        let store = makeSUT()

        #expect(!store.setHiddenTmuxSessionPatterns(["forge-*"]))
        #expect(store.tmuxSessionPreferences.hiddenSessionPatterns.isEmpty)
        #expect(store.lastErrorMessage != nil)

        try FileManager.default.removeItem(at: configFile)
        #expect(store.setHiddenTmuxSessionPatterns(["forge-*"]))
        #expect(
            store.tmuxSessionPreferences.hiddenSessionPatterns
                == ["forge-*"]
        )
        #expect(store.lastErrorMessage == nil)
    }

    @Test
    func testRefreshingAnonymousUsageDataPublishesOnlyChanges() {
        let store = makeSUT()
        let otherStore = makeSUT()
        var invalidations = 0
        var values: [Bool] = []
        let objectObservation = store.objectWillChange.sink {
            invalidations += 1
        }
        let valueObservation = store.$shareAnonymousUsageData
            .dropFirst()
            .sink { values.append($0) }
        defer {
            objectObservation.cancel()
            valueObservation.cancel()
        }

        #expect(store.refreshShareAnonymousUsageData())
        #expect(invalidations == 0)
        #expect(values.isEmpty)

        otherStore.setShareAnonymousUsageData(false)
        #expect(!store.refreshShareAnonymousUsageData())
        #expect(!store.shareAnonymousUsageData)
        #expect(!store.refreshShareAnonymousUsageData())
        #expect(invalidations == 1)
        #expect(values == [false])
    }

    @Test
    func testUpdatingTerminalPreferencesWritesManagedConfigBlock() throws {
        let store = makeSUT()

        store.setCursorStyle(.underline)
        store.setAllowShellIntegrationToControlCursor(false)
        store.setHideMouseWhileTyping(false)
        store.setCopySelectionToClipboard(false)

        let contents = try readGlobalConfig()

        assertContainsAll(
            contents,
            "# >>> Ghosthub managed terminal settings >>>",
            "term = xterm-256color",
            "cursor-style = underline",
            "mouse-hide-while-typing = false",
            "copy-on-select = false",
            "shell-integration = detect",
            "shell-integration-features = no-cursor"
        )

        // macos-option-as-alt = true exists from the default config
        // template but is NOT in the managed block, so user overrides
        // placed outside the managed section survive rewrites.
        #expect(contents.contains("macos-option-as-alt = true"))
        let managedBlock = extractManagedBlock(from: contents)
        #expect(managedBlock.contains("macos-option-as-alt") == false)
        #expect(managedBlock.contains("shell-integration-features = no-cursor"))
        #expect(store.lastErrorMessage == nil)
    }

    @Test
    func testUpdatingTerminalAppearanceWritesOverlayWithoutMutatingConfig() throws {
        let store = makeSUT()

        store.setTerminalTheme(.homebrew)
        store.setUseCustomTerminalFont(true)
        store.setTerminalFontFamily("Monaco")
        store.setTerminalFontSize(14.5)

        let overlay = try readTerminalAppearanceConfig()
        let globalConfig = try readGlobalConfig()

        assertContainsAll(
            overlay,
            "font-family = \"Monaco\"",
            "font-size = 14.5"
        )
        #expect(!overlay.contains("background = "))
        #expect(!overlay.contains("foreground = "))

        assertContainsAll(
            globalConfig,
            "font-family = Berkeley Mono"
        )
        #expect(globalConfig.contains("theme =") == false)
        #expect(globalConfig.contains("background = #000000") == false)
        #expect(globalConfig.contains("font-family = \"Monaco\"") == false)
    }

    @Test
    func testTmuxThemeDoesNotCreateTerminalAppearanceOverlay() {
        let store = makeSUT()

        store.setTerminalTheme(.ocean)
        #expect(
            FileManager.default.fileExists(
                atPath: paths.terminalAppearanceConfigFile.path
            ) == false
        )

        store.setUseCustomTerminalFont(true)
        #expect(FileManager.default.fileExists(
            atPath: paths.terminalAppearanceConfigFile.path
        ))
    }

    @Test
    func testWorktreePreferencesPersistAcrossStoreReload() {
        let pipeline = LibghosttyConfigPipeline(paths: paths)
        let store = SettingsStore(
            configPipeline: pipeline,
            userDefaults: defaults
        )

        store.setInterfaceAppearance(.dark)
        store.setShowMacOSNotifications(false)
        store.setNotificationAttentionSound(.glass)
        store.setShareAnonymousUsageData(false)
        store.setHideRootCheckout(true)
        store.setShowHiddenWorktreesByDefault(true)
        store.setHideKwtManagedSessions(false)
        store.setTerminalTheme(.clearDark)
        store.setTerminalThemeAppliesToTmuxSessions(true)
        store.setUseCustomTerminalFont(true)
        store.setTerminalFontFamily("Monaco")
        store.setTerminalFontSize(15.5)
        let reloaded = SettingsStore(
            configPipeline: pipeline,
            userDefaults: defaults
        )

        #expect(reloaded.interfaceAppearance == .dark)
        #expect(!reloaded.notificationConfiguration.showMacOSNotifications)
        #expect(!reloaded.notificationConfiguration.showDockBadge)
        #expect(reloaded.notificationConfiguration.attentionSound == .glass)
        #expect(!reloaded.shareAnonymousUsageData)
        #expect(reloaded.worktreePreferences.hideRootCheckout)
        #expect(reloaded.worktreePreferences.showHiddenWorktreesByDefault)
        #expect(!reloaded.worktreePreferences.hideKwtManagedSessions)
        #expect(reloaded.terminalAppearancePreferences.theme == .clearDark)
        #expect(
            reloaded.terminalAppearancePreferences
                .appliesThemeToTmuxSessions
        )
        #expect(reloaded.terminalAppearancePreferences.usesCustomFont)
        #expect(reloaded.terminalAppearancePreferences.fontFamily == "Monaco")
        #expect(reloaded.terminalAppearancePreferences.fontSize == 15.5)
    }

    @Test
    func testUpdatingInterfaceAppearanceDoesNotTouchAppConfigToml() throws {
        try writeAppConfig(toml: """
        [general]
        default_shell = "/bin/bash"
        """)

        let store = makeSUT()
        store.setInterfaceAppearance(.light)

        // Appearance remains in UserDefaults. config.toml owns only explicit
        // file-backed settings such as standalone tmux session visibility.
        let contents = try readAppConfig()
        #expect(contents.contains("appearance") == false)

        let reloaded = makeSUT()
        #expect(reloaded.interfaceAppearance == .light)
    }

    @Test
    func testSSHHostConfigurationPersistsOutsideAppConfig() throws {
        try writeAppConfig(toml: """
        [[hosts]]
        config_key = "local"
        name = "This Mac"
        workspace_root = "/Users/example/code"

        [general]
        appearance = "system"
        """)

        let store = makeSUT()
        store.setSSHHosts([
            SSHHost(
                configKey: "office",
                name: "Office Studio",
                platform: .linux,
                sshDestination: "office"
            ),
        ])

        let contents = try readAppConfig()
        #expect(contents.contains("config_key = \"local\""))
        #expect(contents.contains("workspace_root = \"/Users/example/code\""))
        #expect(!contents.contains("config_key = \"office\""))
        #expect(store.lastErrorMessage == nil)
        let reloaded = makeSUT()
        #expect(reloaded.sshHosts.map(\.configKey) == ["office"])
        #expect(try #require(reloaded.sshHosts.first).compression)
    }

    @Test(
        "SSH compression survives settings edits and reloads",
        arguments: [
            ("", true),
            (", \"compression\": true", true),
            (", \"compression\": false", false),
        ]
    )
    func testSSHCompressionPersists(
        compressionField: String,
        expected: Bool
    ) throws {
        defaults.set(Data("""
        [{
          "configKey": "remote",
          "name": "Remote",
          "platform": "linux",
          "sshDestination": "dev@example.test"\(compressionField)
        }]
        """.utf8), forKey: "ghosthub.settings.hosts.ssh")

        let store = makeSUT()
        var draft = SettingsViewDraft(store: store)
        #expect(try #require(draft.sshHosts.first).compression == expected)

        draft.sshHosts[0].name = " Renamed Remote "
        _ = draft.persist(to: store)
        let reloaded = makeSUT()
        #expect(try #require(reloaded.sshHosts.first).compression == expected)

        draft = SettingsViewDraft(store: reloaded)
        draft.sshHosts[0].compression.toggle()
        #expect(draft.persist(to: reloaded).shouldRefreshHosts)
        #expect(try #require(makeSUT().sshHosts.first).compression == !expected)
    }

    @Test(
        "SSH agent forwarding survives settings edits and reloads",
        arguments: [
            ("", Bool?.none),
            (", \"forwardAgent\": true", true),
            (", \"forwardAgent\": false", false),
        ]
    )
    func testSSHAgentForwardingPersists(
        agentField: String,
        expected: Bool?
    ) throws {
        defaults.set(Data("""
        [{
          "configKey": "remote",
          "name": "Remote",
          "platform": "linux",
          "sshDestination": "dev@example.test"\(agentField)
        }]
        """.utf8), forKey: "ghosthub.settings.hosts.ssh")

        let store = makeSUT()
        var draft = SettingsViewDraft(store: store)
        #expect(try #require(draft.sshHosts.first).forwardAgent == expected)

        draft.sshHosts[0].name = " Renamed Remote "
        _ = draft.persist(to: store)
        let reloaded = makeSUT()
        #expect(try #require(reloaded.sshHosts.first).forwardAgent == expected)

        draft = SettingsViewDraft(store: reloaded)
        draft.sshHosts[0].forwardAgent = expected != true
        #expect(draft.persist(to: reloaded).shouldRefreshHosts)
        #expect(try #require(makeSUT().sshHosts.first).forwardAgent == (expected != true))
        draft.sshHosts[0].forwardAgent = nil
        #expect(draft.persist(to: reloaded).shouldRefreshHosts)
        #expect(try #require(makeSUT().sshHosts.first).forwardAgent == nil)
    }

    @Test
    func testSSHHostsIgnoreLegacyAppConfig() throws {
        try writeAppConfig(toml: """
        # >>> Ghosthub managed remote hosts >>>
        [[hosts]]
        config_key = "office"
        name = "Office Studio"
        platform = "linux"
        ssh_destination = ["not", "valid"]
        # <<< Ghosthub managed remote hosts <<<
        """)

        let store = makeSUT()

        #expect(store.sshHosts.isEmpty)
    }

    @Test
    func testAllowingShellIntegrationToControlCursorPreservesManualValue() throws {
        try writeGlobalConfig("""
        shell-integration-features = title,cursor
        """)

        let store = makeSUT()
        #expect(
            store.terminalPreferences.allowShellIntegrationToControlCursor
        )

        store.setCursorStyle(.underline)

        let contents = try readGlobalConfig()
        #expect(contents.contains("shell-integration-features = title,cursor"))
        let managedBlock = extractManagedBlock(from: contents)
        #expect(managedBlock.contains("shell-integration-features") == false)
    }

    @Test
    func testAllowingShellIntegrationToControlCursorRemovesLegacyManagedNoCursorOverride() throws {
        try writeGlobalConfig("""
        shell-integration = detect

        # >>> Ghosthub managed terminal settings >>>
        cursor-style = block
        shell-integration-features = no-cursor
        # <<< Ghosthub managed terminal settings <<<
        """)

        let store = makeSUT()
        #expect(
            store.terminalPreferences.allowShellIntegrationToControlCursor == false
        )

        store.setAllowShellIntegrationToControlCursor(true)

        let contents = try readGlobalConfig()
        #expect(contents.contains("shell-integration-features = no-cursor") == false)
        let managedBlock = extractManagedBlock(from: contents)
        #expect(managedBlock.contains("shell-integration-features") == false)
        #expect(contents.contains("shell-integration = detect"))
    }

    @Test
    func testAllowingShellIntegrationToControlCursorPreservesManualNoCursorOverrideOutsideManagedBlock(
    ) throws {
        try writeGlobalConfig("""
        shell-integration = detect
        shell-integration-features = no-cursor
        """)

        let store = makeSUT()
        store.setAllowShellIntegrationToControlCursor(true)

        let contents = try readGlobalConfig()
        #expect(contents.contains("shell-integration-features = no-cursor"))
        let managedBlock = extractManagedBlock(from: contents)
        #expect(managedBlock.contains("shell-integration-features") == false)
    }

    @Test
    func testHideRootCheckoutPublishesUpdatedPreferences() {
        let store = makeSUT()
        var receivedHideRootCheckout = false

        let cancellable = store.$worktreePreferences
            .dropFirst()
            .sink { preferences in
                if preferences.hideRootCheckout {
                    receivedHideRootCheckout = true
                }
            }

        store.setHideRootCheckout(true)

        withExtendedLifetime(cancellable) {
            #expect(receivedHideRootCheckout)
        }
        #expect(store.worktreePreferences.hideRootCheckout)
    }

    @Test
    func testManagedBlockOverridesTrailingManualSettings() throws {
        let pipeline = LibghosttyConfigPipeline(paths: paths)

        // Bootstrap the config file with a managed block, then
        // append a manual override after it.
        let store = SettingsStore(
            configPipeline: pipeline,
            userDefaults: defaults
        )
        store.setCursorStyle(.bar)

        var contents = try readGlobalConfig()
        contents.append("\ncursor-style = underline\n")
        try contents.write(
            to: paths.globalConfigFile,
            atomically: true,
            encoding: .utf8
        )

        // Now update cursor style through the store again. The
        // managed block should be appended at EOF so it wins over
        // the manual override.
        store.setCursorStyle(.block)

        let updatedContents = try readGlobalConfig()

        // The managed block must appear after the manual override.
        let managedRange = try #require(
            updatedContents.range(of: "# >>> Ghosthub managed terminal settings >>>")
        )
        let manualRange = try #require(
            updatedContents.range(of: "cursor-style = underline")
        )

        #expect(managedRange.lowerBound > manualRange.lowerBound)

        // Reload should read the managed value (last-wins = block).
        let reloaded = SettingsStore(
            configPipeline: pipeline,
            userDefaults: defaults
        )
        #expect(reloaded.terminalPreferences.cursorStyle == .block)
    }

    @Test
    func testEnablingFontOverrideSeedsFromTerminalConfig() throws {
        try writeGlobalConfig("""
        font-family = JetBrains Mono
        font-size = 16
        """)

        let store = makeSUT()

        #expect(
            store.terminalAppearancePreferences.fontFamily
                == "Berkeley Mono"
        )
        #expect(
            store.terminalAppearancePreferences.fontSize == 13
        )

        store.setUseCustomTerminalFont(true)

        #expect(
            store.terminalAppearancePreferences.fontFamily
                == "JetBrains Mono"
        )
        #expect(
            store.terminalAppearancePreferences.fontSize == 16
        )

        let overlay = try readTerminalAppearanceConfig()
        #expect(overlay.contains("font-family = \"JetBrains Mono\""))
        #expect(overlay.contains("font-size = 16"))
    }

    @Test
    func testEnablingFontOverrideSeedsFromQuotedTerminalConfig() throws {
        try writeGlobalConfig("""
        font-family = "Fira Code"
        font-size = 14
        """)

        let store = makeSUT()
        store.setUseCustomTerminalFont(true)

        #expect(
            store.terminalAppearancePreferences.fontFamily
                == "Fira Code"
        )
        #expect(
            store.terminalAppearancePreferences.fontSize == 14
        )

        let overlay = try readTerminalAppearanceConfig()
        #expect(overlay.contains("font-family = \"Fira Code\""))
    }

    @Test
    func testEnablingFontOverrideSeedsFromSingleQuotedTerminalConfig() throws {
        try writeGlobalConfig("""
        font-family = 'IBM Plex Mono'
        font-size = 15
        """)

        let store = makeSUT()
        store.setUseCustomTerminalFont(true)

        #expect(
            store.terminalAppearancePreferences.fontFamily
                == "IBM Plex Mono"
        )
        #expect(
            store.terminalAppearancePreferences.fontSize == 15
        )
    }

    @Test
    func testT3AppearancePersistsAndClampsFontSizes() {
        let store = makeSUT()
        store.setT3AppearancePreferences(
            T3AppearancePreferences(
                colorScheme: .dark,
                usesCustomLayoutAndTypography: true,
                chatWidth: .full,
                interfaceFontSize: 99,
                codeFontSize: 2,
                diffLayout: .split,
                diffColorScheme: .blueOrange,
                wordWrap: false
            )
        )

        let reloaded = makeSUT().t3AppearancePreferences
        #expect(reloaded.colorScheme == .dark)
        #expect(reloaded.usesCustomLayoutAndTypography)
        #expect(reloaded.chatWidth == .full)
        #expect(reloaded.interfaceFontSize == 20)
        #expect(reloaded.codeFontSize == 10)
        #expect(reloaded.diffLayout == .split)
        #expect(reloaded.diffColorScheme == .blueOrange)
        #expect(!reloaded.wordWrap)
    }

    @Test
    func testT3DesktopReaderFiltersAllowlistedAppearanceKeysAndAppliesOverrides() throws {
        let desktopSettings = tempRoot.appendingPathComponent("client-settings.json")
        let rawJSON = """
        {
          "chatWidth": "full",
          "fontSizeInterface": 15,
          "fontSizeCode": 25,
          "fontSizePrompt": 1e19,
          "fontFamilySans": "Inter",
          "appearanceContrast": 110,
          "diffLayout": "split",
          "diffColorScheme": "invalid-scheme",
          "wordWrap": false,
          "browserProfiles": ["secret-profile"],
          "favorites": ["private-model"],
          "voiceMicrophone": "Studio Mic"
        }
        """
        try rawJSON.write(to: desktopSettings, atomically: true, encoding: .utf8)

        let inherited = T3DesktopClientSettingsReader.resolvedPayload(
            preferences: T3AppearancePreferences(
                colorScheme: .matchGhosthub,
                usesCustomLayoutAndTypography: false
            ),
            interfaceAppearance: .dark,
            desktopSettingsFile: desktopSettings
        )
        #expect(inherited.appearanceMode == "dark")
        let inheritedObject = try #require(
            try JSONSerialization.jsonObject(
                with: Data(inherited.clientSettingsPatchJSON.utf8)
            ) as? [String: Any]
        )
        #expect(inheritedObject["chatWidth"] as? String == "full")
        #expect(inheritedObject["fontSizeInterface"] as? Int == 15)
        #expect(inheritedObject["fontSizeCode"] as? Int == 18)
        #expect(inheritedObject["fontSizePrompt"] == nil)
        #expect(inheritedObject["fontFamilySans"] as? String == "Inter")
        #expect(inheritedObject["appearanceContrast"] as? Int == 110)
        #expect(inheritedObject["diffLayout"] as? String == "split")
        #expect(inheritedObject["diffColorScheme"] as? String == "red-green")
        #expect(inheritedObject["wordWrap"] as? Bool == false)
        #expect(inheritedObject["browserProfiles"] == nil)
        #expect(inheritedObject["favorites"] == nil)
        #expect(inheritedObject["voiceMicrophone"] == nil)

        // Custom overrides replace the 6 Ghosthub-managed keys while keeping extra
        // allowlisted desktop typography keys such as fontFamilySans.
        let custom = T3DesktopClientSettingsReader.resolvedPayload(
            preferences: T3AppearancePreferences(
                colorScheme: .light,
                usesCustomLayoutAndTypography: true,
                chatWidth: .wide,
                interfaceFontSize: 17,
                codeFontSize: 12,
                diffLayout: .stacked,
                diffColorScheme: .blueOrange,
                wordWrap: true
            ),
            interfaceAppearance: .dark,
            desktopSettingsFile: desktopSettings
        )
        #expect(custom.appearanceMode == "light")
        let customObject = try #require(
            try JSONSerialization.jsonObject(
                with: Data(custom.clientSettingsPatchJSON.utf8)
            ) as? [String: Any]
        )
        #expect(customObject["chatWidth"] as? String == "wide")
        #expect(customObject["fontSizeInterface"] as? Int == 17)
        #expect(customObject["fontSizeCode"] as? Int == 12)
        #expect(customObject["diffLayout"] as? String == "stacked")
        #expect(customObject["diffColorScheme"] as? String == "blue-orange")
        #expect(customObject["wordWrap"] as? Bool == true)
        #expect(customObject["fontFamilySans"] as? String == "Inter")

        // Without a desktop settings file, disabling custom overrides reverts the
        // managed keys back to T3's documented defaults.
        let missingFile = tempRoot.appendingPathComponent("missing-client-settings.json")
        let reverted = T3DesktopClientSettingsReader.resolvedPayload(
            preferences: T3AppearancePreferences(
                colorScheme: .matchGhosthub,
                usesCustomLayoutAndTypography: false,
                chatWidth: .full
            ),
            interfaceAppearance: .system,
            desktopSettingsFile: missingFile
        )
        #expect(reverted.appearanceMode == "system")
        let revertedObject = try #require(
            try JSONSerialization.jsonObject(
                with: Data(reverted.clientSettingsPatchJSON.utf8)
            ) as? [String: Any]
        )
        #expect(revertedObject["chatWidth"] as? String == "comfortable")
        #expect(revertedObject["fontSizeInterface"] as? Int == 16)
        #expect(revertedObject["fontSizeCode"] as? Int == 13)
        #expect(revertedObject["diffLayout"] as? String == "stacked")
        #expect(revertedObject["diffColorScheme"] as? String == "red-green")
        #expect(revertedObject["wordWrap"] as? Bool == true)
    }

}
