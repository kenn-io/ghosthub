import Combine
import Foundation
import GhosthubTerminalSupport
import GhosthubWorkspace

private extension Double {
    var roundedFontSize: Double {
        (self * 2.0).rounded() / 2.0
    }
}

@MainActor
public final class SettingsStore: ObservableObject {
    private enum DefaultsKey {
        static let confirmBeforeQuitting =
            "ghosthub.settings.application.confirmBeforeQuitting"
        static let autoInstallAgentHooks =
            "ghosthub.settings.agents.autoInstallHooks"
        static let onboardingCompleted =
            "ghosthub.settings.application.onboardingCompleted"
        static let continueInterruptedAgents =
            "ghosthub.settings.sessions.continueInterruptedAgents"
        static let hideRootCheckout = "ghosthub.settings.worktrees.hideRootCheckout"
        static let showHiddenWorktreesByDefault = "ghosthub.settings.worktrees.showHiddenWorktreesByDefault"
        static let hideKwtManagedSessions =
            "ghosthub.settings.worktrees.hideKwtManagedSessions"
        static let interfaceAppearance = "ghosthub.settings.appearance.interfaceAppearance"
        static let showMacOSNotifications =
            "ghosthub.settings.notifications.showMacOSNotifications"
        static let attentionSound =
            "ghosthub.settings.notifications.attentionSound"
        static let shareAnonymousUsageData =
            "ghosthub.settings.privacy.shareAnonymousUsageData"
        static let terminalTheme =
            "ghosthub.settings.terminalAppearance.theme"
        static let terminalAppliesThemeToTmuxSessions =
            "ghosthub.settings.terminalAppearance.appliesThemeToTmuxSessions"
        static let terminalUsesCustomFont =
            "ghosthub.settings.terminalAppearance.usesCustomFont"
        static let terminalFontFamily =
            "ghosthub.settings.terminalAppearance.fontFamily"
        static let terminalFontSize =
            "ghosthub.settings.terminalAppearance.fontSize"
        static let sessionPreviewMode =
            "ghosthub.settings.terminal.sessionPreviewMode"
        static let sidebarSessionSort =
            "ghosthub.settings.sidebar.sessionSort"
        static let sidebarBackendLabelStyle =
            "ghosthub.settings.sidebar.backendLabelStyle"
        static let sidebarRowHeight = "ghosthub.settings.sidebar.rowHeight"
        static let sidebarGroupsProjectsByFolder =
            "ghosthub.settings.sidebar.groupProjectsByFolder"
        static let sidebarT3ThreadVisibility =
            "ghosthub.settings.sidebar.t3ThreadVisibility"
        static let sshHosts = "ghosthub.settings.hosts.ssh"
        static let exeAccounts = "ghosthub.settings.hosts.exeAccounts"
        static let t3ColorScheme = "ghosthub.settings.t3Appearance.colorScheme"
        static let t3UsesCustomLayoutAndTypography =
            "ghosthub.settings.t3Appearance.usesCustomLayoutAndTypography"
        static let t3ChatWidth = "ghosthub.settings.t3Appearance.chatWidth"
        static let t3InterfaceFontSize = "ghosthub.settings.t3Appearance.interfaceFontSize"
        static let t3CodeFontSize = "ghosthub.settings.t3Appearance.codeFontSize"
        static let t3DiffLayout = "ghosthub.settings.t3Appearance.diffLayout"
        static let t3DiffColorScheme = "ghosthub.settings.t3Appearance.diffColorScheme"
        static let t3WordWrap = "ghosthub.settings.t3Appearance.wordWrap"
    }

    public static let shared = SettingsStore(
        configPipeline: LibghosttyConfigPipeline(
            paths: LibghosttyConfigPaths(
                configDirectory: ConfigHome.resolved()
            )
        )
    )

    public static let defaultTerminalPreferences = TerminalPreferences(
        cursorStyle: .block,
        allowShellIntegrationToControlCursor: false,
        hideMouseWhileTyping: true,
        copySelectionToClipboard: true
    )

    public static let defaultTerminalAppearancePreferences =
        TerminalAppearancePreferences(
            theme: .followConfig,
            appliesThemeToTmuxSessions: false,
            usesCustomFont: false,
            fontFamily: "Berkeley Mono",
            fontSize: 13
        )

    public static let defaultWorktreePreferences = WorktreePreferences(
        hideRootCheckout: false,
        showHiddenWorktreesByDefault: false,
        hideKwtManagedSessions: true
    )

    public static let defaultTmuxSessionPreferences = TmuxSessionPreferences()

    public static let defaultSessionPreviewMode: SessionPreviewMode = .off

    @Published public var selectedDomain: SettingsDomain = .appearance
    /// The next Settings window opens Hosts with a new host to fill in, as
    /// the welcome sheet's Add a Host asks.
    public var startsNewSSHHost = false
    @Published public private(set) var confirmBeforeQuitting: Bool
    /// Off until chosen: Ghosthub then installs and updates kwt's agent
    /// hooks on this Mac and every macOS and Linux SSH host.
    @Published public private(set) var autoInstallAgentHooks: Bool
    /// The welcome sheet was finished or skipped.
    @Published public private(set) var onboardingCompleted: Bool
    /// Off by default: restoring a saved tmux session then also tells agents
    /// that were mid-turn when the host restarted to continue.
    @Published public private(set) var continueInterruptedAgents: Bool
    @Published public private(set) var interfaceAppearance: AppearancePreference
    @Published public private(set) var notificationConfiguration: NotificationsConfiguration
    @Published public private(
        set
    ) var terminalAppearancePreferences: TerminalAppearancePreferences
    @Published public private(set) var terminalPreferences: TerminalPreferences
    @Published public private(set) var t3AppearancePreferences: T3AppearancePreferences
    @Published public private(set) var sessionPreviewMode: SessionPreviewMode
    @Published public private(set) var sidebarPreferences: SidebarPreferences
    @Published public private(set) var worktreePreferences: WorktreePreferences
    @Published public private(set) var tmuxSessionPreferences: TmuxSessionPreferences
    @Published public private(set) var shareAnonymousUsageData: Bool
    @Published public private(set) var sshHosts: [SSHHost]
    @Published public private(set) var exeAccounts: [ExeAccount]
    @Published public private(set) var lastErrorMessage: String?
    @Published public private(set) var shortcutPreferences: ShortcutPreferences
    @Published public private(
        set
    ) var shortcutConfigurationIssue: ShortcutConfigurationIssue?

    private let configPipeline: LibghosttyConfigPipeline
    private let userDefaults: UserDefaults

    public var terminalConfigFile: URL {
        configPipeline.paths.globalConfigFile
    }

    public var terminalAppearanceConfigFile: URL {
        configPipeline.paths.terminalAppearanceConfigFile
    }

    public var appConfigFile: URL {
        configPipeline.paths.configDirectory.appendingPathComponent(
            "config.toml",
            isDirectory: false
        )
    }

    public init(
        configPipeline: LibghosttyConfigPipeline = .live,
        userDefaults: UserDefaults = .standard
    ) {
        self.configPipeline = configPipeline
        self.userDefaults = userDefaults

        let loadedConfirmBeforeQuitting = Self.loadConfirmBeforeQuitting(
            using: userDefaults
        )
        let loadedContinueInterruptedAgents = userDefaults.bool(
            forKey: DefaultsKey.continueInterruptedAgents
        )
        let loadedAppearance = Self.loadInterfaceAppearance(
            using: userDefaults
        )
        let loadedNotifications = Self.loadNotificationConfiguration(
            using: userDefaults
        )
        let loadedTerminalAppearance =
            Self.loadTerminalAppearancePreferences(
                using: userDefaults
            )
        let loadedTerminal = Self.loadTerminalPreferences(
            using: configPipeline
        )
        let loadedT3Appearance = Self.loadT3AppearancePreferences(
            using: userDefaults
        )
        let loadedSessionPreviewMode = Self.loadSessionPreviewMode(
            using: userDefaults
        )
        let loadedWorktrees = Self.loadWorktreePreferences(
            using: userDefaults
        )
        let loadedSidebar = Self.loadSidebarPreferences(using: userDefaults)
        let loadedTmuxSessions = Self.loadTmuxSessionPreferences(
            from: configPipeline.paths.configDirectory.appendingPathComponent(
                "config.toml",
                isDirectory: false
            )
        )
        let loadedShareAnonymousUsageData =
            Self.loadShareAnonymousUsageData(
                using: userDefaults
            )
        let loadedSSHHosts = Self.loadSSHHosts(using: userDefaults)
        let loadedExeAccounts = Self.loadExeAccounts(using: userDefaults)
        let loadedShortcuts = ShortcutPreferences.load(
            from: configPipeline.paths.configDirectory.appendingPathComponent(
                "config.toml",
                isDirectory: false
            )
        )

        confirmBeforeQuitting = loadedConfirmBeforeQuitting
        autoInstallAgentHooks = userDefaults.bool(forKey: DefaultsKey.autoInstallAgentHooks)
        onboardingCompleted = userDefaults.bool(forKey: DefaultsKey.onboardingCompleted)
        continueInterruptedAgents = loadedContinueInterruptedAgents
        interfaceAppearance = loadedAppearance
        notificationConfiguration = loadedNotifications
        terminalAppearancePreferences = loadedTerminalAppearance
        terminalPreferences = loadedTerminal
        t3AppearancePreferences = loadedT3Appearance
        sessionPreviewMode = loadedSessionPreviewMode
        sidebarPreferences = loadedSidebar
        worktreePreferences = loadedWorktrees
        tmuxSessionPreferences = loadedTmuxSessions
        shareAnonymousUsageData = loadedShareAnonymousUsageData
        sshHosts = loadedSSHHosts
        exeAccounts = loadedExeAccounts
        switch loadedShortcuts {
        case let .success(preferences):
            shortcutPreferences = preferences
            shortcutConfigurationIssue = nil
        case let .failure(issue):
            shortcutPreferences = .compiledDefaults
            shortcutConfigurationIssue = issue
        }
        persistTerminalPreferences()
        persistTerminalAppearancePreferences()
    }

    public func reload() {
        confirmBeforeQuitting = Self.loadConfirmBeforeQuitting(
            using: userDefaults
        )
        autoInstallAgentHooks = userDefaults.bool(forKey: DefaultsKey.autoInstallAgentHooks)
        onboardingCompleted = userDefaults.bool(forKey: DefaultsKey.onboardingCompleted)
        continueInterruptedAgents = userDefaults.bool(
            forKey: DefaultsKey.continueInterruptedAgents
        )
        interfaceAppearance = Self.loadInterfaceAppearance(
            using: userDefaults
        )
        notificationConfiguration =
            Self.loadNotificationConfiguration(
                using: userDefaults
            )
        terminalAppearancePreferences =
            Self.loadTerminalAppearancePreferences(
                using: userDefaults
            )
        terminalPreferences = Self.loadTerminalPreferences(
            using: configPipeline
        )
        t3AppearancePreferences = Self.loadT3AppearancePreferences(
            using: userDefaults
        )
        sessionPreviewMode = Self.loadSessionPreviewMode(
            using: userDefaults
        )
        worktreePreferences = Self.loadWorktreePreferences(using: userDefaults)
        sidebarPreferences = Self.loadSidebarPreferences(using: userDefaults)
        tmuxSessionPreferences = Self.loadTmuxSessionPreferences(
            from: appConfigFile
        )
        shareAnonymousUsageData =
            Self.loadShareAnonymousUsageData(
                using: userDefaults
            )

        sshHosts = Self.loadSSHHosts(using: userDefaults)
        exeAccounts = Self.loadExeAccounts(using: userDefaults)
        reloadShortcutConfiguration()
        lastErrorMessage = nil
    }

    public func reloadShortcutConfiguration() {
        switch ShortcutPreferences.load(from: appConfigFile) {
        case let .success(preferences):
            shortcutPreferences = preferences
            shortcutConfigurationIssue = nil
        case let .failure(issue):
            shortcutConfigurationIssue = issue
        }
    }

    public func setInterfaceAppearance(
        _ appearance: AppearancePreference
    ) {
        interfaceAppearance = appearance
        userDefaults.set(
            appearance.rawValue,
            forKey: DefaultsKey.interfaceAppearance
        )
    }

    public func setConfirmBeforeQuitting(_ enabled: Bool) {
        confirmBeforeQuitting = enabled
        userDefaults.set(
            enabled,
            forKey: DefaultsKey.confirmBeforeQuitting
        )
    }

    public func setAutoInstallAgentHooks(_ enabled: Bool) {
        autoInstallAgentHooks = enabled
        userDefaults.set(enabled, forKey: DefaultsKey.autoInstallAgentHooks)
    }

    public func setOnboardingCompleted(_ completed: Bool) {
        onboardingCompleted = completed
        userDefaults.set(completed, forKey: DefaultsKey.onboardingCompleted)
    }

    public func setContinueInterruptedAgents(_ enabled: Bool) {
        continueInterruptedAgents = enabled
        userDefaults.set(
            enabled,
            forKey: DefaultsKey.continueInterruptedAgents
        )
    }

    public func setShowMacOSNotifications(_ enabled: Bool) {
        var updated = notificationConfiguration
        updated.showMacOSNotifications = enabled
        updated.showDockBadge = enabled
        notificationConfiguration = updated
        userDefaults.set(
            enabled,
            forKey: DefaultsKey.showMacOSNotifications
        )
    }

    public func setNotificationAttentionSound(
        _ sound: WorkspaceNotificationSound
    ) {
        var updated = notificationConfiguration
        updated.attentionSound = sound
        notificationConfiguration = updated
        userDefaults.set(
            sound.rawValue,
            forKey: DefaultsKey.attentionSound
        )
    }

    public func setShareAnonymousUsageData(_ enabled: Bool) {
        shareAnonymousUsageData = enabled
        userDefaults.set(
            enabled,
            forKey: DefaultsKey.shareAnonymousUsageData
        )
    }

    public func setSessionPreviewMode(_ mode: SessionPreviewMode) {
        sessionPreviewMode = mode
        userDefaults.set(
            mode.rawValue,
            forKey: DefaultsKey.sessionPreviewMode
        )
    }

    public func setSidebarPreferences(_ preferences: SidebarPreferences) {
        sidebarPreferences = preferences
        userDefaults.set(
            preferences.sessionSort.rawValue,
            forKey: DefaultsKey.sidebarSessionSort
        )
        userDefaults.set(
            preferences.backendLabelStyle.rawValue,
            forKey: DefaultsKey.sidebarBackendLabelStyle
        )
        userDefaults.set(
            preferences.rowHeight.rawValue,
            forKey: DefaultsKey.sidebarRowHeight
        )
        userDefaults.set(
            preferences.groupsProjectsByFolder,
            forKey: DefaultsKey.sidebarGroupsProjectsByFolder
        )
        userDefaults.set(
            preferences.t3ThreadVisibility.rawValue,
            forKey: DefaultsKey.sidebarT3ThreadVisibility
        )
    }

    public func setT3AppearancePreferences(
        _ preferences: T3AppearancePreferences
    ) {
        let normalized = T3AppearancePreferences(
            colorScheme: preferences.colorScheme,
            usesCustomLayoutAndTypography: preferences.usesCustomLayoutAndTypography,
            chatWidth: preferences.chatWidth,
            interfaceFontSize: preferences.interfaceFontSize,
            codeFontSize: preferences.codeFontSize,
            diffLayout: preferences.diffLayout,
            diffColorScheme: preferences.diffColorScheme,
            wordWrap: preferences.wordWrap
        )
        t3AppearancePreferences = normalized
        userDefaults.set(
            normalized.colorScheme.rawValue,
            forKey: DefaultsKey.t3ColorScheme
        )
        userDefaults.set(
            normalized.usesCustomLayoutAndTypography,
            forKey: DefaultsKey.t3UsesCustomLayoutAndTypography
        )
        userDefaults.set(
            normalized.chatWidth.rawValue,
            forKey: DefaultsKey.t3ChatWidth
        )
        userDefaults.set(
            normalized.interfaceFontSize,
            forKey: DefaultsKey.t3InterfaceFontSize
        )
        userDefaults.set(
            normalized.codeFontSize,
            forKey: DefaultsKey.t3CodeFontSize
        )
        userDefaults.set(
            normalized.diffLayout.rawValue,
            forKey: DefaultsKey.t3DiffLayout
        )
        userDefaults.set(
            normalized.diffColorScheme.rawValue,
            forKey: DefaultsKey.t3DiffColorScheme
        )
        userDefaults.set(
            normalized.wordWrap,
            forKey: DefaultsKey.t3WordWrap
        )
    }

    public var resolvedT3AppearancePayload: T3ResolvedAppearancePayload {
        T3DesktopClientSettingsReader.resolvedPayload(
            preferences: t3AppearancePreferences,
            interfaceAppearance: interfaceAppearance
        )
    }

    @discardableResult
    public func refreshShareAnonymousUsageData() -> Bool {
        _ = userDefaults.synchronize()
        let enabled = Self.loadShareAnonymousUsageData(
            using: userDefaults
        )
        if shareAnonymousUsageData != enabled {
            shareAnonymousUsageData = enabled
        }
        return enabled
    }

    public func setTerminalTheme(_ theme: TerminalTheme) {
        updateTerminalAppearancePreferences { preferences in
            preferences.theme = theme
        }
        persistTerminalAppearanceDefaults()
        persistTerminalAppearancePreferences()
    }

    public func setTerminalThemeAppliesToTmuxSessions(_ enabled: Bool) {
        updateTerminalAppearancePreferences { preferences in
            preferences.appliesThemeToTmuxSessions = enabled
        }
        persistTerminalAppearanceDefaults()
    }

    public func setUseCustomTerminalFont(_ enabled: Bool) {
        updateTerminalAppearancePreferences { preferences in
            preferences.usesCustomFont = enabled
            if enabled {
                seedFontFromTerminalConfig(&preferences)
            }
        }
        persistTerminalAppearanceDefaults()
        persistTerminalAppearancePreferences()
    }

    private func seedFontFromTerminalConfig(
        _ preferences: inout TerminalAppearancePreferences
    ) {
        let defaults = Self.defaultTerminalAppearancePreferences
        let familyIsDefault =
            preferences.fontFamily == defaults.fontFamily
        let sizeIsDefault =
            preferences.fontSize == defaults.fontSize
        guard familyIsDefault || sizeIsDefault else { return }

        guard let contents = try? String(
            contentsOf: terminalConfigFile,
            encoding: .utf8
        ) else { return }

        if familyIsDefault,
           let raw = TOMLConfigParser.parseConfigValue(
               for: "font-family", in: contents
           ) {
            let family = TOMLConfigParser.unquoteTOMLString(raw)
            if !family.isEmpty {
                preferences.fontFamily = family
            }
        }
        if sizeIsDefault,
           let sizeStr = TOMLConfigParser.parseConfigValue(
               for: "font-size", in: contents
           ),
           let size = Double(sizeStr) {
            preferences.fontSize = min(
                max(size.roundedFontSize, 8), 32
            )
        }
    }

    public func setTerminalFontFamily(_ family: String) {
        updateTerminalAppearancePreferences { preferences in
            preferences.fontFamily = family
        }
        persistTerminalAppearanceDefaults()
        persistTerminalAppearancePreferences()
    }

    public func setTerminalFontSize(_ size: Double) {
        updateTerminalAppearancePreferences { preferences in
            preferences.fontSize = min(max(size.roundedFontSize, 8), 32)
        }
        persistTerminalAppearanceDefaults()
        persistTerminalAppearancePreferences()
    }

    public func setCursorStyle(_ cursorStyle: CursorStyle) {
        updateTerminalPreferences { preferences in
            preferences.cursorStyle = cursorStyle
        }
        persistTerminalPreferences()
    }

    public func setAllowShellIntegrationToControlCursor(_ enabled: Bool) {
        updateTerminalPreferences { preferences in
            preferences.allowShellIntegrationToControlCursor = enabled
        }
        persistTerminalPreferences()
    }

    public func setHideMouseWhileTyping(_ enabled: Bool) {
        updateTerminalPreferences { preferences in
            preferences.hideMouseWhileTyping = enabled
        }
        persistTerminalPreferences()
    }

    public func setCopySelectionToClipboard(_ enabled: Bool) {
        updateTerminalPreferences { preferences in
            preferences.copySelectionToClipboard = enabled
        }
        persistTerminalPreferences()
    }

    public func setHideRootCheckout(_ enabled: Bool) {
        updateWorktreePreferences { preferences in
            preferences.hideRootCheckout = enabled
        }
        userDefaults.set(enabled, forKey: DefaultsKey.hideRootCheckout)
    }

    public func setShowHiddenWorktreesByDefault(_ enabled: Bool) {
        updateWorktreePreferences { preferences in
            preferences.showHiddenWorktreesByDefault = enabled
        }
        userDefaults.set(enabled, forKey: DefaultsKey.showHiddenWorktreesByDefault)
    }

    public func setHideKwtManagedSessions(_ enabled: Bool) {
        updateWorktreePreferences { preferences in
            preferences.hideKwtManagedSessions = enabled
        }
        userDefaults.set(enabled, forKey: DefaultsKey.hideKwtManagedSessions)
    }

    @discardableResult
    public func setHiddenTmuxSessionPatterns(_ patterns: [String]) -> Bool {
        let updated = TmuxSessionPreferences(
            hiddenSessionPatterns: Self.normalizedPatterns(patterns)
        )
        guard updated != tmuxSessionPreferences else { return true }
        do {
            try persistTmuxSessionPreferences(updated)
            tmuxSessionPreferences = updated
            lastErrorMessage = nil
            return true
        } catch {
            lastErrorMessage = error.localizedDescription
            return false
        }
    }

    @discardableResult
    public func setShortcutOverrides(
        _ overrides: [
            ApplicationShortcutAction: ApplicationShortcutOverride
        ]
    ) -> Bool {
        let candidate: ShortcutPreferences
        do {
            candidate = try ShortcutPreferences(overrides: overrides)
        } catch let error as ApplicationShortcutResolutionError {
            shortcutConfigurationIssue = .init(
                action: error.affectedAction,
                message: error.localizedDescription
            )
            return false
        } catch {
            shortcutConfigurationIssue = .init(
                action: nil,
                message: error.localizedDescription
            )
            return false
        }
        guard candidate != shortcutPreferences
            || shortcutConfigurationIssue != nil
        else { return true }

        do {
            try configPipeline.fileManager.createDirectory(
                at: configPipeline.paths.configDirectory,
                withIntermediateDirectories: true,
                attributes: nil
            )
            let contents = if configPipeline.fileManager.fileExists(
                atPath: appConfigFile.path
            ) {
                try String(contentsOf: appConfigFile, encoding: .utf8)
            } else {
                ""
            }
            var values: [String: String?] = [:]
            for definition in ApplicationShortcutCatalog.definitions {
                values.updateValue(
                    overrides[definition.action]?.configValue,
                    forKey: definition.configKey
                )
            }
            let updated = AppConfigEditor.replacingStrings(
                sectionName: "keyboard.shortcuts",
                values: values,
                in: contents
            )
            try updated.write(
                to: appConfigFile,
                atomically: true,
                encoding: .utf8
            )
            shortcutPreferences = candidate
            shortcutConfigurationIssue = nil
            return true
        } catch {
            shortcutConfigurationIssue = .init(
                action: nil,
                message: "Could not save shortcut configuration: \(error.localizedDescription)"
            )
            return false
        }
    }

    public func setSSHHosts(_ sshHosts: [SSHHost]) {
        self.sshHosts =
            SSHHostSanitizer.sshHosts(sshHosts)
        persistSSHHosts()
    }

    public func setExeAccounts(_ accounts: [ExeAccount]) {
        exeAccounts = ExeAccountSanitizer.storedAccounts(accounts)
        persistExeAccounts()
    }

    private func updateTerminalPreferences(
        _ update: (inout TerminalPreferences) -> Void
    ) {
        var updated = terminalPreferences
        update(&updated)
        terminalPreferences = updated
    }

    private func updateTerminalAppearancePreferences(
        _ update: (inout TerminalAppearancePreferences) -> Void
    ) {
        var updated = terminalAppearancePreferences
        update(&updated)
        terminalAppearancePreferences = updated
    }

    private func updateWorktreePreferences(
        _ update: (inout WorktreePreferences) -> Void
    ) {
        var updated = worktreePreferences
        update(&updated)
        worktreePreferences = updated
    }

    private func persistTerminalPreferences() {
        do {
            let didCreate = try configPipeline.prepareGlobalConfig()
            var contents = try String(
                contentsOf: terminalConfigFile,
                encoding: .utf8
            )

            if didCreate, contents.isEmpty {
                contents = LibghosttyConfigPipeline.defaultGlobalConfigContents
            }

            let managedBlock = ManagedBlockEditor.renderManagedTerminalBlock(
                for: terminalPreferences
            )
            contents = ManagedBlockEditor.replacingManagedTerminalBlock(
                in: contents,
                with: managedBlock
            )

            try configPipeline.writeGlobalConfig(contents)
            lastErrorMessage = nil
        } catch {
            lastErrorMessage = error.localizedDescription
        }
    }

    private func persistTerminalAppearancePreferences() {
        do {
            try configPipeline.fileManager.createDirectory(
                at: configPipeline.paths.configDirectory,
                withIntermediateDirectories: true,
                attributes: nil
            )
            let overlay = ConfigSectionEditor.renderTerminalAppearanceOverlay(
                for: terminalAppearancePreferences
            )
            let overlayFile = terminalAppearanceConfigFile
            if let overlay {
                try overlay.write(
                    to: overlayFile,
                    atomically: true,
                    encoding: .utf8
                )
            } else if configPipeline.fileManager.fileExists(
                atPath: overlayFile.path
            ) {
                try configPipeline.fileManager.removeItem(at: overlayFile)
            }
            lastErrorMessage = nil
        } catch {
            lastErrorMessage = error.localizedDescription
        }
    }

    /// Persist the app-native terminal appearance values to
    /// UserDefaults.
    private func persistTerminalAppearanceDefaults() {
        let ta = terminalAppearancePreferences
        userDefaults.set(
            ta.theme.rawValue,
            forKey: DefaultsKey.terminalTheme
        )
        userDefaults.set(
            ta.appliesThemeToTmuxSessions,
            forKey: DefaultsKey.terminalAppliesThemeToTmuxSessions
        )
        userDefaults.set(
            ta.usesCustomFont,
            forKey: DefaultsKey.terminalUsesCustomFont
        )
        userDefaults.set(
            ta.fontFamily,
            forKey: DefaultsKey.terminalFontFamily
        )
        userDefaults.set(
            ta.fontSize.roundedFontSize,
            forKey: DefaultsKey.terminalFontSize
        )
    }

    private func persistSSHHosts() {
        do {
            let data = try JSONEncoder().encode(sshHosts)
            userDefaults.set(data, forKey: DefaultsKey.sshHosts)
            lastErrorMessage = nil
        } catch {
            lastErrorMessage = error.localizedDescription
        }
    }

    private func persistExeAccounts() {
        do {
            let data = try JSONEncoder().encode(exeAccounts)
            userDefaults.set(data, forKey: DefaultsKey.exeAccounts)
            lastErrorMessage = nil
        } catch {
            lastErrorMessage = "Could not save exe.dev accounts: \(error.localizedDescription)"
        }
    }

    private func persistTmuxSessionPreferences(
        _ preferences: TmuxSessionPreferences
    ) throws {
        try configPipeline.fileManager.createDirectory(
            at: configPipeline.paths.configDirectory,
            withIntermediateDirectories: true,
            attributes: nil
        )
        let contents = if configPipeline.fileManager.fileExists(
            atPath: appConfigFile.path
        ) {
            try String(contentsOf: appConfigFile, encoding: .utf8)
        } else {
            ""
        }
        let updated = AppConfigEditor.replacingStringArray(
            sectionName: "tmux",
            key: "hidden_session_patterns",
            values: preferences.hiddenSessionPatterns,
            in: contents
        )
        try updated.write(
            to: appConfigFile,
            atomically: true,
            encoding: .utf8
        )
    }

    private static func loadSSHHosts(
        using userDefaults: UserDefaults
    ) -> [SSHHost] {
        guard let data = userDefaults.data(forKey: DefaultsKey.sshHosts),
              let hosts = try? JSONDecoder().decode(
                  [SSHHost].self,
                  from: data
              )
        else { return [] }
        return SSHHostSanitizer.sshHosts(hosts)
    }

    private static func loadExeAccounts(
        using userDefaults: UserDefaults
    ) -> [ExeAccount] {
        guard let data = userDefaults.data(forKey: DefaultsKey.exeAccounts),
              let accounts = try? JSONDecoder().decode(
                  [ExeAccount].self,
                  from: data
              )
        else { return [] }
        return ExeAccountSanitizer.storedAccounts(accounts)
    }

    private static func loadTerminalPreferences(
        using configPipeline: LibghosttyConfigPipeline
    ) -> TerminalPreferences {
        let defaults = defaultTerminalPreferences
        let contents: String
        do {
            _ = try configPipeline.prepareGlobalConfig()
            contents = try String(
                contentsOf: configPipeline.paths.globalConfigFile,
                encoding: .utf8
            )
        } catch {
            return defaults
        }

        let cursorStyle = TOMLConfigParser.parseConfigValue(
            for: "cursor-style",
            in: contents
        )
        .flatMap(CursorStyle.init(rawValue:))
        ?? defaults.cursorStyle
        let allowShellIntegrationToControlCursor =
            TOMLConfigParser.parseShellIntegrationCursorBehavior(
                in: contents
            ) ?? defaults.allowShellIntegrationToControlCursor
        let hideMouseWhileTyping = TOMLConfigParser.parseBoolConfigValue(
            for: "mouse-hide-while-typing",
            in: contents
        ) ?? defaults.hideMouseWhileTyping
        let copySelectionToClipboard = TOMLConfigParser.parseCopyOnSelect(
            in: contents
        ) ?? defaults.copySelectionToClipboard
        return TerminalPreferences(
            cursorStyle: cursorStyle,
            allowShellIntegrationToControlCursor: allowShellIntegrationToControlCursor,
            hideMouseWhileTyping: hideMouseWhileTyping,
            copySelectionToClipboard: copySelectionToClipboard
        )
    }

    private static func loadInterfaceAppearance(
        using userDefaults: UserDefaults
    ) -> AppearancePreference {
        userDefaults.string(
            forKey: DefaultsKey.interfaceAppearance
        )
        .flatMap(AppearancePreference.init(rawValue:))
        ?? .system
    }

    private static func loadT3AppearancePreferences(
        using userDefaults: UserDefaults
    ) -> T3AppearancePreferences {
        let defaults = T3AppearancePreferences()
        return T3AppearancePreferences(
            colorScheme: userDefaults.string(
                forKey: DefaultsKey.t3ColorScheme
            ).flatMap(T3AppearanceColorScheme.init(rawValue:))
                ?? defaults.colorScheme,
            usesCustomLayoutAndTypography: userDefaults.object(
                forKey: DefaultsKey.t3UsesCustomLayoutAndTypography
            ) as? Bool ?? defaults.usesCustomLayoutAndTypography,
            chatWidth: userDefaults.string(
                forKey: DefaultsKey.t3ChatWidth
            ).flatMap(T3ChatWidth.init(rawValue:))
                ?? defaults.chatWidth,
            interfaceFontSize: userDefaults.object(
                forKey: DefaultsKey.t3InterfaceFontSize
            ) as? Int ?? defaults.interfaceFontSize,
            codeFontSize: userDefaults.object(
                forKey: DefaultsKey.t3CodeFontSize
            ) as? Int ?? defaults.codeFontSize,
            diffLayout: userDefaults.string(
                forKey: DefaultsKey.t3DiffLayout
            ).flatMap(T3DiffLayout.init(rawValue:))
                ?? defaults.diffLayout,
            diffColorScheme: userDefaults.string(
                forKey: DefaultsKey.t3DiffColorScheme
            ).flatMap(T3DiffColorScheme.init(rawValue:))
                ?? defaults.diffColorScheme,
            wordWrap: userDefaults.object(
                forKey: DefaultsKey.t3WordWrap
            ) as? Bool ?? defaults.wordWrap
        )
    }

    private static func loadSidebarPreferences(
        using userDefaults: UserDefaults
    ) -> SidebarPreferences {
        let defaults = SidebarPreferences()
        return SidebarPreferences(
            sessionSort: userDefaults.string(
                forKey: DefaultsKey.sidebarSessionSort
            ).flatMap(SidebarSessionSort.init(rawValue:))
                ?? defaults.sessionSort,
            backendLabelStyle: userDefaults.string(
                forKey: DefaultsKey.sidebarBackendLabelStyle
            ).flatMap(SidebarBackendLabelStyle.init(rawValue:))
                ?? defaults.backendLabelStyle,
            rowHeight: userDefaults.string(
                forKey: DefaultsKey.sidebarRowHeight
            ).flatMap(SidebarRowHeight.init(rawValue:))
                ?? defaults.rowHeight,
            groupsProjectsByFolder: userDefaults.object(
                forKey: DefaultsKey.sidebarGroupsProjectsByFolder
            ) as? Bool ?? defaults.groupsProjectsByFolder,
            t3ThreadVisibility: userDefaults.string(
                forKey: DefaultsKey.sidebarT3ThreadVisibility
            ).flatMap(SidebarT3ThreadVisibility.init(rawValue:))
                ?? defaults.t3ThreadVisibility
        )
    }

    private static func loadSessionPreviewMode(
        using userDefaults: UserDefaults
    ) -> SessionPreviewMode {
        userDefaults.string(
            forKey: DefaultsKey.sessionPreviewMode
        )
        .flatMap(SessionPreviewMode.init(rawValue:))
        ?? defaultSessionPreviewMode
    }

    private static func loadConfirmBeforeQuitting(
        using userDefaults: UserDefaults
    ) -> Bool {
        userDefaults.object(
            forKey: DefaultsKey.confirmBeforeQuitting
        ) as? Bool ?? true
    }

    private static func loadNotificationConfiguration(
        using userDefaults: UserDefaults
    ) -> NotificationsConfiguration {
        var configuration =
            WorkspaceConfiguration.defaults().notifications
        if let showMacOS = userDefaults.object(
            forKey: DefaultsKey.showMacOSNotifications
        ) as? Bool {
            configuration.showMacOSNotifications = showMacOS
            configuration.showDockBadge = showMacOS
        }
        if let sound = userDefaults.string(
            forKey: DefaultsKey.attentionSound
        )
        .flatMap(WorkspaceNotificationSound.init(rawValue:)) {
            configuration.attentionSound = sound
        }
        return configuration
    }

    private static func loadTerminalAppearancePreferences(
        using userDefaults: UserDefaults
    ) -> TerminalAppearancePreferences {
        var preferences = defaultTerminalAppearancePreferences
        if let theme = userDefaults.string(
            forKey: DefaultsKey.terminalTheme
        )
        .flatMap(TerminalTheme.init(rawValue:)) {
            preferences.theme = theme
        }
        if let appliesThemeToTmuxSessions = userDefaults.object(
            forKey: DefaultsKey.terminalAppliesThemeToTmuxSessions
        ) as? Bool {
            preferences.appliesThemeToTmuxSessions =
                appliesThemeToTmuxSessions
        }
        if let usesCustomFont = userDefaults.object(
            forKey: DefaultsKey.terminalUsesCustomFont
        ) as? Bool {
            preferences.usesCustomFont = usesCustomFont
        }
        if let family = userDefaults.string(
            forKey: DefaultsKey.terminalFontFamily
        ), !family.isEmpty {
            preferences.fontFamily = family
        }
        if let size = userDefaults.object(
            forKey: DefaultsKey.terminalFontSize
        ) as? Double, size > 0 {
            preferences.fontSize = min(
                max(size.roundedFontSize, 8), 32
            )
        }
        return preferences
    }

    private static func loadWorktreePreferences(
        using userDefaults: UserDefaults
    ) -> WorktreePreferences {
        let defaults = defaultWorktreePreferences
        return WorktreePreferences(
            hideRootCheckout: userDefaults.object(
                forKey: DefaultsKey.hideRootCheckout
            ) as? Bool ?? defaults.hideRootCheckout,
            showHiddenWorktreesByDefault: userDefaults.object(
                forKey: DefaultsKey.showHiddenWorktreesByDefault
            ) as? Bool ?? defaults.showHiddenWorktreesByDefault,
            hideKwtManagedSessions: userDefaults.object(
                forKey: DefaultsKey.hideKwtManagedSessions
            ) as? Bool ?? defaults.hideKwtManagedSessions
        )
    }

    private static func loadTmuxSessionPreferences(
        from configFile: URL
    ) -> TmuxSessionPreferences {
        guard let contents = try? String(
            contentsOf: configFile,
            encoding: .utf8
        ),
            let patterns = TOMLConfigParser.parseAppConfigStringArrayValue(
                sectionName: "tmux",
                key: "hidden_session_patterns",
                in: contents
            )
        else {
            return defaultTmuxSessionPreferences
        }
        return TmuxSessionPreferences(
            hiddenSessionPatterns: normalizedPatterns(patterns)
        )
    }

    private static func normalizedPatterns(_ patterns: [String]) -> [String] {
        var seen: Set<String> = []
        return patterns.compactMap { pattern in
            let trimmed = pattern.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            guard !trimmed.isEmpty, seen.insert(trimmed).inserted else {
                return nil
            }
            return trimmed
        }
    }

    private static func loadShareAnonymousUsageData(
        using userDefaults: UserDefaults
    ) -> Bool {
        userDefaults.object(
            forKey: DefaultsKey.shareAnonymousUsageData
        ) as? Bool ?? true
    }

}

extension WorkspaceConfiguration {
    /// Build the workspace configuration from the app-native
    /// settings store. Presets remain built in while notification
    /// preferences come from UserDefaults.
    @MainActor
    public static func fromSettings(
        _ store: SettingsStore
    ) -> WorkspaceConfiguration {
        var configuration = WorkspaceConfiguration.defaults()
        configuration.notifications =
            store.notificationConfiguration
        return configuration
    }
}
