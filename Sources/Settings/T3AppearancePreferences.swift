import Foundation
import GhosthubWorkspace

public enum T3AppearanceColorScheme: String, CaseIterable, Identifiable, Sendable {
    case matchGhosthub = "match-ghosthub"
    case system
    case light
    case dark

    public var id: Self { self }

    public var title: String {
        switch self {
        case .matchGhosthub:
            return "Match Ghosthub"
        case .system:
            return "Follow System"
        case .light:
            return "Light"
        case .dark:
            return "Dark"
        }
    }

    public func resolvedT3Mode(
        interfaceAppearance: AppearancePreference
    ) -> String {
        switch self {
        case .matchGhosthub:
            switch interfaceAppearance {
            case .system:
                return "system"
            case .light:
                return "light"
            case .dark:
                return "dark"
            }
        case .system:
            return "system"
        case .light:
            return "light"
        case .dark:
            return "dark"
        }
    }
}

public enum T3ChatWidth: String, CaseIterable, Identifiable, Sendable {
    case comfortable
    case wide
    case full

    public var id: Self { self }

    public var title: String {
        switch self {
        case .comfortable:
            return "Comfortable"
        case .wide:
            return "Wide"
        case .full:
            return "Full"
        }
    }
}

public enum T3DiffLayout: String, CaseIterable, Identifiable, Sendable {
    case stacked
    case split

    public var id: Self { self }

    public var title: String {
        switch self {
        case .stacked:
            return "Stacked"
        case .split:
            return "Split"
        }
    }
}

public enum T3DiffColorScheme: String, CaseIterable, Identifiable, Sendable {
    case redGreen = "red-green"
    case blueOrange = "blue-orange"

    public var id: Self { self }

    public var title: String {
        switch self {
        case .redGreen:
            return "Red / Green"
        case .blueOrange:
            return "Blue / Orange"
        }
    }
}

public struct T3AppearancePreferences: Equatable, Sendable {
    public static let defaultInterfaceFontSize = 16
    public static let defaultCodeFontSize = 13
    public static let interfaceFontSizeRange = 12 ... 20
    public static let codeFontSizeRange = 10 ... 18

    public var colorScheme: T3AppearanceColorScheme
    public var usesCustomLayoutAndTypography: Bool
    public var chatWidth: T3ChatWidth
    public var interfaceFontSize: Int
    public var codeFontSize: Int
    public var diffLayout: T3DiffLayout
    public var diffColorScheme: T3DiffColorScheme
    public var wordWrap: Bool

    public init(
        colorScheme: T3AppearanceColorScheme = .matchGhosthub,
        usesCustomLayoutAndTypography: Bool = false,
        chatWidth: T3ChatWidth = .comfortable,
        interfaceFontSize: Int = defaultInterfaceFontSize,
        codeFontSize: Int = defaultCodeFontSize,
        diffLayout: T3DiffLayout = .stacked,
        diffColorScheme: T3DiffColorScheme = .redGreen,
        wordWrap: Bool = true
    ) {
        self.colorScheme = colorScheme
        self.usesCustomLayoutAndTypography = usesCustomLayoutAndTypography
        self.chatWidth = chatWidth
        self.interfaceFontSize = Self.clampedInterfaceFontSize(interfaceFontSize)
        self.codeFontSize = Self.clampedCodeFontSize(codeFontSize)
        self.diffLayout = diffLayout
        self.diffColorScheme = diffColorScheme
        self.wordWrap = wordWrap
    }

    public static func clampedInterfaceFontSize(_ size: Int) -> Int {
        min(max(size, interfaceFontSizeRange.lowerBound), interfaceFontSizeRange.upperBound)
    }

    public static func clampedCodeFontSize(_ size: Int) -> Int {
        min(max(size, codeFontSizeRange.lowerBound), codeFontSizeRange.upperBound)
    }
}

public struct T3ResolvedAppearancePayload: Equatable, Sendable {
    /// T3 Code's `t3code:theme-appearance-mode` (`system`, `light`, or `dark`).
    public let appearanceMode: String
    /// Sorted-key JSON object of allowlisted `t3code:client-settings:v1` appearance keys.
    public let clientSettingsPatchJSON: String

    public init(appearanceMode: String, clientSettingsPatchJSON: String) {
        self.appearanceMode = appearanceMode
        self.clientSettingsPatchJSON = clientSettingsPatchJSON
    }
}

public enum T3DesktopClientSettingsReader {
    public static var defaultSettingsFile: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".t3", isDirectory: true)
            .appendingPathComponent("userdata", isDirectory: true)
            .appendingPathComponent("client-settings.json", isDirectory: false)
    }

    private static let allowedHTMLPreviewWidths: Set<String> = ["chat", "wide", "full"]
    private static let allowedFontFamilyKeys = [
        "fontFamilySans",
        "fontFamilyComposer",
        "fontFamilyCode",
        "fontFamilyTerminal",
    ]

    public static func desktopSettingsExist(
        at fileURL: URL = defaultSettingsFile
    ) -> Bool {
        FileManager.default.fileExists(atPath: fileURL.path)
    }

    /// Reads appearance-only keys from T3 Code Desktop's `client-settings.json`.
    /// Non-appearance preferences (browser profiles, notifications, account/server keys)
    /// are excluded so Ghosthub never copies unrelated desktop state across hosts.
    public static func loadAppearancePatch(
        from fileURL: URL = defaultSettingsFile
    ) -> [String: Any] {
        guard let data = try? Data(contentsOf: fileURL),
              let raw = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            return [:]
        }

        var filtered: [String: Any] = [:]

        if let rawWidth = raw["chatWidth"] as? String,
           let width = T3ChatWidth(rawValue: rawWidth) {
            filtered["chatWidth"] = width.rawValue
        }
        if let rawPreviewWidth = raw["htmlPreviewWidth"] as? String,
           allowedHTMLPreviewWidths.contains(rawPreviewWidth) {
            filtered["htmlPreviewWidth"] = rawPreviewWidth
        }
        if let size = integerValue(raw["fontSizeInterface"]) {
            filtered["fontSizeInterface"] = T3AppearancePreferences.clampedInterfaceFontSize(size)
        }
        if let size = integerValue(raw["fontSizePrompt"]) {
            filtered["fontSizePrompt"] = T3AppearancePreferences.clampedInterfaceFontSize(size)
        }
        if let size = integerValue(raw["fontSizeCode"]) {
            filtered["fontSizeCode"] = T3AppearancePreferences.clampedCodeFontSize(size)
        }
        if let size = integerValue(raw["fontSizeTerminal"]) {
            filtered["fontSizeTerminal"] = min(max(size, 10), 20)
        }
        for key in allowedFontFamilyKeys {
            if let value = raw[key] as? String {
                filtered[key] = value
            }
        }
        if let smoothing = raw["fontSmoothing"] as? Bool {
            filtered["fontSmoothing"] = smoothing
        }
        if let contrast = integerValue(raw["appearanceContrast"]) {
            filtered["appearanceContrast"] = min(max(contrast, 75), 125)
        }
        if let opacity = integerValue(raw["glassOpacity"]) {
            filtered["glassOpacity"] = min(max(opacity, 0), 100)
        }
        if let rawLayout = raw["diffLayout"] as? String,
           let layout = T3DiffLayout(rawValue: rawLayout) {
            filtered["diffLayout"] = layout.rawValue
        }
        if let rawColor = raw["diffColorScheme"] as? String,
           let scheme = T3DiffColorScheme(rawValue: rawColor) {
            filtered["diffColorScheme"] = scheme.rawValue
        }
        if let collapsed = raw["diffFilesCollapsed"] as? Bool {
            filtered["diffFilesCollapsed"] = collapsed
        }
        if let wordWrap = raw["wordWrap"] as? Bool {
            filtered["wordWrap"] = wordWrap
        }
        if let math = raw["mathRenderingEnabled"] as? Bool {
            filtered["mathRenderingEnabled"] = math
        }

        return filtered
    }

    /// Returns a copy of `base` pre-populated with any matching values from
    /// T3 Code Desktop's `client-settings.json` so enabling custom overrides
    /// starts from the user's current look.
    public static func seededPreferences(
        from fileURL: URL = defaultSettingsFile,
        base: T3AppearancePreferences = T3AppearancePreferences()
    ) -> T3AppearancePreferences {
        let patch = loadAppearancePatch(from: fileURL)
        var seeded = base
        if let rawWidth = patch["chatWidth"] as? String,
           let width = T3ChatWidth(rawValue: rawWidth) {
            seeded.chatWidth = width
        }
        if let size = patch["fontSizeInterface"] as? Int {
            seeded.interfaceFontSize = T3AppearancePreferences.clampedInterfaceFontSize(size)
        }
        if let size = patch["fontSizeCode"] as? Int {
            seeded.codeFontSize = T3AppearancePreferences.clampedCodeFontSize(size)
        }
        if let rawLayout = patch["diffLayout"] as? String,
           let layout = T3DiffLayout(rawValue: rawLayout) {
            seeded.diffLayout = layout
        }
        if let rawColor = patch["diffColorScheme"] as? String,
           let scheme = T3DiffColorScheme(rawValue: rawColor) {
            seeded.diffColorScheme = scheme
        }
        if let wordWrap = patch["wordWrap"] as? Bool {
            seeded.wordWrap = wordWrap
        }
        return seeded
    }

    public static func resolvedPayload(
        preferences: T3AppearancePreferences,
        interfaceAppearance: AppearancePreference,
        desktopSettingsFile: URL = defaultSettingsFile
    ) -> T3ResolvedAppearancePayload {
        var patch = loadAppearancePatch(from: desktopSettingsFile)
        if preferences.usesCustomLayoutAndTypography {
            patch["chatWidth"] = preferences.chatWidth.rawValue
            patch["fontSizeInterface"] = preferences.interfaceFontSize
            patch["fontSizeCode"] = preferences.codeFontSize
            patch["diffLayout"] = preferences.diffLayout.rawValue
            patch["diffColorScheme"] = preferences.diffColorScheme.rawValue
            patch["wordWrap"] = preferences.wordWrap
        } else {
            // Ensure Ghosthub-managed keys revert cleanly to T3 defaults if no
            // desktop file provides them (for example after disabling overrides).
            if patch["chatWidth"] == nil {
                patch["chatWidth"] = T3ChatWidth.comfortable.rawValue
            }
            if patch["fontSizeInterface"] == nil {
                patch["fontSizeInterface"] = T3AppearancePreferences.defaultInterfaceFontSize
            }
            if patch["fontSizeCode"] == nil {
                patch["fontSizeCode"] = T3AppearancePreferences.defaultCodeFontSize
            }
            if patch["diffLayout"] == nil {
                patch["diffLayout"] = T3DiffLayout.stacked.rawValue
            }
            if patch["diffColorScheme"] == nil {
                patch["diffColorScheme"] = T3DiffColorScheme.redGreen.rawValue
            }
            if patch["wordWrap"] == nil {
                patch["wordWrap"] = true
            }
        }

        let json: String
        if let data = try? JSONSerialization.data(
            withJSONObject: patch,
            options: [.sortedKeys]
        ),
            let encoded = String(data: data, encoding: .utf8) {
            json = encoded
        } else {
            json = "{}"
        }

        return T3ResolvedAppearancePayload(
            appearanceMode: preferences.colorScheme.resolvedT3Mode(
                interfaceAppearance: interfaceAppearance
            ),
            clientSettingsPatchJSON: json
        )
    }

    private static func integerValue(_ raw: Any?) -> Int? {
        guard let number = raw as? NSNumber,
              CFGetTypeID(number) != CFBooleanGetTypeID()
        else {
            return nil
        }
        let value = number.doubleValue
        guard value.isFinite, value >= -1_000_000, value <= 1_000_000 else {
            return nil
        }
        return Int(value.rounded())
    }
}
