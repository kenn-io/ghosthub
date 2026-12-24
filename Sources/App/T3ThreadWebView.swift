import AppKit
import Foundation
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTransport
import GhosthubWorkspace
import ObjectiveC
import SwiftUI
import WebKit

/// Pure navigation policy for embedded T3 Code thread webviews.
enum T3ThreadNavigationPolicy {
    enum Action: Equatable, Sendable {
        case allow
        case cancel
        case download
        case openExternal(URL)
        case triggerRepair
    }

    enum ResponseAction: Equatable, Sendable {
        case allow
        case cancel
        case download
    }

    struct SecurityOriginSnapshot: Equatable, Sendable {
        let scheme: String
        let host: String
        let port: Int
    }

    private static let externalBrowserSchemes: Set<String> = ["http", "https"]
    private static let allowedSubframeSchemes: Set<String> = [
        "http",
        "https",
        "about",
        "blob",
        "data",
    ]

    /// Reads `WKNavigationAction` request and `sourceFrame` via KVC because
    /// WebKit annotates both as `nonnull` but returns `nil` `sourceFrame` for
    /// API-initiated `WKWebView.load(_:)` in binaries linked against the macOS
    /// 15 SDK. Bridging that `nil` through the typed Swift properties traps in
    /// `URLRequest._unconditionallyBridgeFromObjectiveC(nil)`. A missing source
    /// frame means the app started the load, so it is not a subframe.
    @MainActor
    static func navigationSourceContext(
        from navigationAction: NSObject
    ) -> (
        targetURL: URL?,
        sourceOrigin: SecurityOriginSnapshot?,
        sourceIsSubframe: Bool
    ) {
        let targetURL = (navigationAction.value(forKey: "request") as? NSURLRequest)?.url
        guard let sourceFrame = navigationAction.value(forKey: "sourceFrame") as? NSObject else {
            return (targetURL, nil, false)
        }
        let sourceIsMainFrame: Bool = if let wkFrame = sourceFrame as? WKFrameInfo {
            wkFrame.isMainFrame
        } else {
            (sourceFrame.value(forKey: "isMainFrame") as? Bool) ?? false
        }
        let sourceOrigin: SecurityOriginSnapshot?
        if let origin = sourceFrame.value(forKey: "securityOrigin") as? NSObject {
            let scheme = (origin.value(forKey: "protocol") as? String) ?? ""
            let host = (origin.value(forKey: "host") as? String) ?? ""
            let port: Int = if let wkOrigin = origin as? WKSecurityOrigin {
                wkOrigin.port
            } else {
                (origin.value(forKey: "port") as? Int) ?? 0
            }
            sourceOrigin = SecurityOriginSnapshot(
                scheme: scheme,
                host: host,
                port: port
            )
        } else {
            sourceOrigin = nil
        }
        return (targetURL, sourceOrigin, !sourceIsMainFrame)
    }

    static func navigationDecision(
        targetURL: URL?,
        serverOrigin: URL?,
        isMainFrame: Bool,
        isLinkActivated: Bool,
        shouldPerformDownload: Bool = false,
        sourceOrigin: SecurityOriginSnapshot? = nil,
        sourceIsSubframe: Bool = false
    ) -> Action {
        guard let targetURL else { return .cancel }
        guard let scheme = targetURL.scheme?.lowercased() else { return .cancel }

        if shouldPerformDownload {
            if let sourceOrigin,
               !isSameOriginSecurityOrigin(sourceOrigin, serverOrigin: serverOrigin) {
                return .cancel
            }
            if scheme == "http" || scheme == "https" {
                if isSameOrigin(targetURL, serverOrigin: serverOrigin) {
                    if targetURL.path == "/pair" {
                        return isMainFrame ? .triggerRepair : .cancel
                    }
                    return .download
                }
                if isMainFrame, isLinkActivated, externalBrowserSchemes.contains(scheme) {
                    return .openExternal(targetURL)
                }
                return .cancel
            }
            if scheme == "blob" {
                return isSameOriginBlobURL(targetURL, serverOrigin: serverOrigin)
                    ? .download
                    : .cancel
            }
            if scheme == "data" {
                guard let sourceOrigin,
                      isSameOriginSecurityOrigin(sourceOrigin, serverOrigin: serverOrigin)
                else {
                    return .cancel
                }
                return .download
            }
            return .cancel
        }

        // Never let a sandboxed or cross-origin subframe navigate the main
        // frame or navigate itself onto the authenticated T3 server origin.
        if sourceIsSubframe,
           let sourceOrigin,
           !isSameOriginSecurityOrigin(sourceOrigin, serverOrigin: serverOrigin) {
            if isMainFrame || isSameOrigin(targetURL, serverOrigin: serverOrigin) {
                return .cancel
            }
        }

        if !isMainFrame {
            guard allowedSubframeSchemes.contains(scheme) else { return .cancel }
            // Never allow a subframe to hit a different loopback port (cookies are
            // scoped by hostname, independent of port, so another local listener
            // on 127.0.0.1 could otherwise receive the host's T3 session cookie).
            if scheme == "http" || scheme == "https",
               T3CodeRuntimeProbe.isLoopbackOrigin(targetURL),
               !isSameOrigin(targetURL, serverOrigin: serverOrigin) {
                return .cancel
            }
            return .allow
        }

        if isSameOrigin(targetURL, serverOrigin: serverOrigin) {
            if targetURL.path == "/pair" {
                return .triggerRepair
            }
            return .allow
        }

        // Only open cross-origin http(s) URLs in the external browser when the
        // user explicitly clicked a link. Script redirects, meta refreshes,
        // and non-web schemes (file://, ssh://, vscode://, etc.) are blocked.
        if isLinkActivated, externalBrowserSchemes.contains(scheme) {
            return .openExternal(targetURL)
        }
        return .cancel
    }

    static func navigationResponseDecision(
        responseURL: URL?,
        serverOrigin: URL?,
        isForMainFrame: Bool,
        canShowMIMEType: Bool,
        contentDisposition: String?
    ) -> ResponseAction {
        guard let responseURL else { return .cancel }
        guard let scheme = responseURL.scheme?.lowercased() else { return .cancel }

        let isAttachment = isAttachmentContentDisposition(contentDisposition)
        let wantsDownload = isAttachment || !canShowMIMEType

        if wantsDownload {
            if isForMainFrame, isAllowedDownloadURL(responseURL, serverOrigin: serverOrigin) {
                return .download
            }
            return .cancel
        }

        if isForMainFrame {
            return isSameOrigin(responseURL, serverOrigin: serverOrigin) ? .allow : .cancel
        }

        guard allowedSubframeSchemes.contains(scheme) else { return .cancel }
        if scheme == "http" || scheme == "https",
           T3CodeRuntimeProbe.isLoopbackOrigin(responseURL),
           !isSameOrigin(responseURL, serverOrigin: serverOrigin) {
            return .cancel
        }
        return .allow
    }

    static func allowsDownloadRedirect(
        targetURL: URL?,
        serverOrigin: URL?
    ) -> Bool {
        guard let targetURL,
              let scheme = targetURL.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              isSameOrigin(targetURL, serverOrigin: serverOrigin),
              targetURL.path != "/pair"
        else {
            return false
        }
        return true
    }

    static func allowsDownloadResponseURL(
        _ responseURL: URL?,
        serverOrigin: URL?
    ) -> Bool {
        guard let responseURL else { return false }
        return isAllowedDownloadURL(responseURL, serverOrigin: serverOrigin)
    }

    static func isSameOriginBlobURL(_ url: URL, serverOrigin: URL?) -> Bool {
        guard url.scheme?.lowercased() == "blob" else { return false }
        let raw = url.absoluteString
        guard raw.count > 5 else { return false }
        let innerRaw = String(raw.dropFirst(5))
        let unescapedBrackets = innerRaw
            .replacingOccurrences(of: "%5B", with: "[", options: .caseInsensitive)
            .replacingOccurrences(of: "%5D", with: "]", options: .caseInsensitive)
        guard let innerURL = URL(string: unescapedBrackets) ?? URL(string: innerRaw) else {
            return false
        }
        return isSameOrigin(innerURL, serverOrigin: serverOrigin)
    }

    private static func isAllowedDownloadURL(_ url: URL, serverOrigin: URL?) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        switch scheme {
        case "http", "https":
            return isSameOrigin(url, serverOrigin: serverOrigin) && url.path != "/pair"
        case "blob":
            return isSameOriginBlobURL(url, serverOrigin: serverOrigin)
        case "data":
            return serverOrigin != nil
        default:
            return false
        }
    }

    private static func isAttachmentContentDisposition(_ headerValue: String?) -> Bool {
        guard let headerValue else { return false }
        let dispositionType = headerValue
            .split(separator: ";", maxSplits: 1, omittingEmptySubsequences: false)
            .first?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        return dispositionType == "attachment"
    }

    /// Popups are gated by WebKit's `javaScriptCanOpenWindowsAutomatically = false`
    /// user-gesture check, because T3 Code opens external and PR links via
    /// `window.open` (reported by WebKit as `.other`, not `.linkActivated`).
    /// Only `http` and `https` schemes may open in the default browser.
    static func popupDecision(
        targetURL: URL?
    ) -> Action {
        guard let targetURL,
              let scheme = targetURL.scheme?.lowercased(),
              externalBrowserSchemes.contains(scheme)
        else {
            return .cancel
        }
        return .openExternal(targetURL)
    }

    static func isPairingURL(_ url: URL?, serverOrigin: URL?) -> Bool {
        guard let url,
              isSameOrigin(url, serverOrigin: serverOrigin)
        else {
            return false
        }
        return url.path == "/pair"
    }

    /// Returns the thread ID when `url` is T3 Code's route for a thread in
    /// `environmentID` on this server (`/<environmentID>/<threadID>`). Requiring
    /// the pane's own environment keeps other two-segment routes such as
    /// `/settings/general` from reading as threads.
    static func threadID(
        inRouteURL url: URL?,
        serverOrigin: URL?,
        environmentID: String
    ) -> String? {
        guard let url,
              !environmentID.isEmpty,
              isSameOrigin(url, serverOrigin: serverOrigin),
              let encodedPath = URLComponents(url: url, resolvingAgainstBaseURL: false)?
              .percentEncodedPath
        else {
            return nil
        }
        let segments = encodedPath.split(separator: "/", omittingEmptySubsequences: false)
        guard segments.count == 3,
              segments[0].isEmpty,
              segments[1].removingPercentEncoding == environmentID,
              let threadID = segments[2].removingPercentEncoding,
              !threadID.isEmpty
        else {
            return nil
        }
        return threadID
    }

    static func allowsOpenPanel(
        securityOriginScheme: String,
        securityOriginHost: String,
        securityOriginPort: Int,
        serverOrigin: URL?
    ) -> Bool {
        isSameOriginSecurityOrigin(
            SecurityOriginSnapshot(
                scheme: securityOriginScheme,
                host: securityOriginHost,
                port: securityOriginPort
            ),
            serverOrigin: serverOrigin
        )
    }

    static func isSameOriginSecurityOrigin(
        _ origin: SecurityOriginSnapshot,
        serverOrigin: URL?
    ) -> Bool {
        guard let serverOrigin,
              let expectedScheme = serverOrigin.scheme?.lowercased(),
              let expectedHost = serverOrigin.host
        else {
            return false
        }
        let actualScheme = origin.scheme.lowercased()
        guard actualScheme == expectedScheme,
              normalizedHost(origin.host) == normalizedHost(expectedHost)
        else {
            return false
        }
        return effectivePort(scheme: actualScheme, port: origin.port)
            == effectivePort(scheme: expectedScheme, port: serverOrigin.port)
    }

    static func isSameOrigin(_ url: URL, serverOrigin: URL?) -> Bool {
        guard let serverOrigin,
              let actualScheme = url.scheme?.lowercased(),
              let expectedScheme = serverOrigin.scheme?.lowercased(),
              let actualHost = url.host,
              let expectedHost = serverOrigin.host
        else {
            return false
        }
        return actualScheme == expectedScheme
            && normalizedHost(actualHost) == normalizedHost(expectedHost)
            && effectivePort(scheme: actualScheme, port: url.port)
            == effectivePort(scheme: expectedScheme, port: serverOrigin.port)
    }

    private static func normalizedHost(_ host: String) -> String {
        let lowercased = host.lowercased()
        if lowercased.hasPrefix("["), lowercased.hasSuffix("]"), lowercased.count >= 2 {
            return String(lowercased.dropFirst().dropLast())
        }
        return lowercased
    }

    private static func effectivePort(scheme: String, port: Int?) -> Int? {
        if let port, port > 0 {
            return port
        }
        switch scheme {
        case "http":
            return 80
        case "https":
            return 443
        default:
            return nil
        }
    }
}

/// Decides which key equivalents Ghosthub owns so an embedded T3 Code webview
/// cannot steal Ghosthub window, tab, sidebar, or Command Palette shortcuts,
/// while keeping text editing and T3-native shortcuts inside the webview.
enum T3WebViewKeyRoutingPolicy {
    private static let textEditingFixedBindings: Set<ApplicationKeyBinding> = Set(
        ["cmd+z", "cmd+shift+z", "cmd+x", "cmd+c", "cmd+v", "cmd+a"]
            .map { try! ApplicationKeyBinding(parsing: $0) }
    )

    private static let reservedFixedBindings: Set<ApplicationKeyBinding> = Set(
        (ApplicationShortcutCatalog.fixedShortcuts
            + ApplicationShortcutCatalog.nativeTabFallbackShortcuts)
            .map(\.binding)
            .filter { !textEditingFixedBindings.contains($0) }
    )

    @MainActor
    static func isReservedForGhosthub(
        flags: NSEvent.ModifierFlags,
        chars: String?,
        keyCode: UInt16,
        shortcuts: ResolvedApplicationShortcuts
    ) -> Bool {
        guard let binding = ApplicationKeyBinding(
            appKitModifierFlags: flags,
            charactersIgnoringModifiers: chars,
            keyCode: keyCode
        ) else {
            return false
        }

        if reservedFixedBindings.contains(binding) {
            return true
        }

        if let action = shortcuts.action(for: binding),
           ApplicationShortcutMenuModel.menuOwnedActions.contains(action) {
            return true
        }

        return false
    }
}

/// WKWebView subclass that yields Ghosthub's menu-owned and fixed app/window
/// key equivalents back to AppKit so `NSApp.mainMenu` and native tab shortcuts
/// always win over T3 Code's JavaScript keydown handlers.
final class T3ThreadWKWebView: WKWebView {
    private let shortcutsProvider: @MainActor () -> ResolvedApplicationShortcuts

    init(
        frame: CGRect,
        configuration: WKWebViewConfiguration,
        shortcutsProvider: @escaping @MainActor () -> ResolvedApplicationShortcuts = {
            SettingsStore.shared.shortcutPreferences.resolved
        }
    ) {
        self.shortcutsProvider = shortcutsProvider
        super.init(frame: frame, configuration: configuration)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard event.type == .keyDown else {
            return super.performKeyEquivalent(with: event)
        }
        if T3WebViewKeyRoutingPolicy.isReservedForGhosthub(
            flags: event.modifierFlags.intersection(.deviceIndependentFlagsMask),
            chars: event.charactersIgnoringModifiers?.lowercased(),
            keyCode: event.keyCode,
            shortcuts: shortcutsProvider()
        ) {
            return false
        }
        return super.performKeyEquivalent(with: event)
    }
}

/// Parameters forwarded from WebKit's `WKOpenPanelParameters` for `<input type="file">`.
struct T3WebViewOpenPanelRequest: Equatable, Sendable {
    let allowsMultipleSelection: Bool
    let allowsDirectories: Bool
}

@MainActor
protocol T3OpenPanelConfiguring: AnyObject {
    var canChooseFiles: Bool { get set }
    var canChooseDirectories: Bool { get set }
    var allowsMultipleSelection: Bool { get set }
    var canCreateDirectories: Bool { get set }
}

extension NSOpenPanel: T3OpenPanelConfiguring {}

/// Parameters forwarded from WebKit's `WKDownloadDelegate` when choosing a save destination.
struct T3WebViewSavePanelRequest: Equatable, Sendable {
    let suggestedFilename: String
    let defaultDirectoryURL: URL?
}

enum T3WebViewDownloadFilename {
    static let fallbackName = "download"

    /// Extracts a safe single filename component from WebKit's suggested download name.
    static func sanitize(_ suggestedFilename: String) -> String {
        let strippedControl = String(
            suggestedFilename.unicodeScalars.filter { scalar in
                !CharacterSet.controlCharacters.contains(scalar)
            }
        )
        let components = strippedControl.split(
            whereSeparator: { $0 == "/" || $0 == "\\" }
        )
        let rawComponent = components.last.map(String.init) ?? ""
        let trimmed = rawComponent
            .replacingOccurrences(of: ":", with: "_")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != ".", trimmed != ".." else {
            return fallbackName
        }
        return trimmed
    }
}

@MainActor
protocol T3SavePanelConfiguring: AnyObject {
    var nameFieldStringValue: String { get set }
    var directoryURL: URL? { get set }
    var canCreateDirectories: Bool { get set }
    var isExtensionHidden: Bool { get set }
}

extension NSSavePanel: T3SavePanelConfiguring {}

/// Hosts a single pinned T3 Code thread inside an isolated WKWebView backed by
/// that host's dedicated persistent WebKit data store.
@MainActor
final class T3ThreadWebViewModel: ObservableObject {
    enum LoadState: Equatable {
        case loading
        case ready
        case failed(String)
    }

    typealias EndpointPreparer = @Sendable (_ forceRepair: Bool, _ forceRePair: Bool) async throws
        -> T3PreparedWebViewEndpoint
    typealias AppearancePayloadProvider = @MainActor () -> T3ResolvedAppearancePayload
    typealias WebsiteDataStoreProvider = @MainActor (UUID) -> WKWebsiteDataStore
    typealias OpenPanelPresenter = @MainActor (
        _ request: T3WebViewOpenPanelRequest,
        _ window: NSWindow?,
        _ completion: @escaping @MainActor ([URL]?) -> Void
    ) -> (@MainActor () -> Void)
    typealias SavePanelPresenter = @MainActor (
        _ request: T3WebViewSavePanelRequest,
        _ window: NSWindow?,
        _ completion: @escaping @MainActor (URL?) -> Void
    ) -> (@MainActor () -> Void)
    typealias DownloadErrorPresenter = @MainActor (_ message: String, _ window: NSWindow?) -> Void

    @Published private(set) var loadState: LoadState = .loading
    @Published private(set) var selection: WorkspaceT3ThreadSelection
    @Published private(set) var title: String
    @Published private(set) var webView: WKWebView?

    let hostKey: String

    /// Called after T3 Code's own interface moves this pane to another thread
    /// (for example, opening a parent thread), so the owner can select and
    /// watch the thread that is now on screen. `selection` is already updated.
    var onInPageThreadNavigation: ((WorkspaceT3ThreadSelection) -> Void)?

    private let prepareEndpoint: EndpointPreparer
    private let appearancePayloadProvider: AppearancePayloadProvider
    private let websiteDataStoreProvider: WebsiteDataStoreProvider
    private let openPanelPresenter: OpenPanelPresenter
    private let savePanelPresenter: SavePanelPresenter
    private let downloadErrorPresenter: DownloadErrorPresenter

    private var activeDataStoreIdentifier: UUID?
    private var heldListenerLeases: [T3CodeLocalForwardListener.ViewLease] = []
    private(set) var loadedOrigin: URL?
    private var loadedEnvironmentID: String?
    private var coordinator: NavigationCoordinator?
    private var loadTask: Task<Void, Never>?
    private var repairResetTask: Task<Void, Never>?
    private var hasStartedLoad = false
    private var hasAttemptedRepair = false
    private var hasAttemptedLoadRecovery = false
    private var lastLoadUsedFastPath = false
    private var isRecoverableLoadFailure = false
    private var hasRetriedRecoverableFailureForCurrentOrigin = false

    init(
        selection: WorkspaceT3ThreadSelection,
        hostKey: String,
        commandHost: CommandHost,
        title: String,
        appearancePayloadProvider: @escaping AppearancePayloadProvider = {
            SettingsStore.shared.resolvedT3AppearancePayload
        },
        websiteDataStoreProvider: WebsiteDataStoreProvider? = nil,
        openPanelPresenter: OpenPanelPresenter? = nil,
        savePanelPresenter: SavePanelPresenter? = nil,
        downloadErrorPresenter: DownloadErrorPresenter? = nil
    ) {
        self.selection = selection
        self.hostKey = hostKey
        self.title = title
        self.appearancePayloadProvider = appearancePayloadProvider
        self.websiteDataStoreProvider = websiteDataStoreProvider ?? { identifier in
            T3CodeHostEndpointManager.websiteDataStore(forIdentifier: identifier)
        }
        self.openPanelPresenter = openPanelPresenter ?? Self.presentOpenPanel
        self.savePanelPresenter = savePanelPresenter ?? Self.presentSavePanel
        self.downloadErrorPresenter = downloadErrorPresenter ?? Self.presentDownloadError
        prepareEndpoint = { forceRepair, forceRePair in
            try await T3CodeHostEndpointManager.shared.prepareWebViewLoad(
                hostKey: hostKey,
                on: commandHost,
                forceRepair: forceRepair,
                forceRePair: forceRePair
            )
        }
    }

    init(
        selection: WorkspaceT3ThreadSelection,
        hostKey: String,
        title: String,
        appearancePayloadProvider: @escaping AppearancePayloadProvider = {
            T3DesktopClientSettingsReader.resolvedPayload(
                preferences: T3AppearancePreferences(),
                interfaceAppearance: .system
            )
        },
        websiteDataStoreProvider: WebsiteDataStoreProvider? = nil,
        openPanelPresenter: OpenPanelPresenter? = nil,
        savePanelPresenter: SavePanelPresenter? = nil,
        downloadErrorPresenter: DownloadErrorPresenter? = nil,
        prepareEndpoint: @escaping EndpointPreparer
    ) {
        self.selection = selection
        self.hostKey = hostKey
        self.title = title
        self.appearancePayloadProvider = appearancePayloadProvider
        self.websiteDataStoreProvider = websiteDataStoreProvider ?? { identifier in
            T3CodeHostEndpointManager.websiteDataStore(forIdentifier: identifier)
        }
        self.openPanelPresenter = openPanelPresenter ?? Self.presentOpenPanel
        self.savePanelPresenter = savePanelPresenter ?? Self.presentSavePanel
        self.downloadErrorPresenter = downloadErrorPresenter ?? Self.presentDownloadError
        self.prepareEndpoint = prepareEndpoint
    }

    init(
        selection: WorkspaceT3ThreadSelection,
        hostKey: String,
        title: String,
        appearancePayloadProvider: @escaping AppearancePayloadProvider = {
            T3DesktopClientSettingsReader.resolvedPayload(
                preferences: T3AppearancePreferences(),
                interfaceAppearance: .system
            )
        },
        websiteDataStoreProvider: WebsiteDataStoreProvider? = nil,
        openPanelPresenter: OpenPanelPresenter? = nil,
        savePanelPresenter: SavePanelPresenter? = nil,
        downloadErrorPresenter: DownloadErrorPresenter? = nil,
        prepareEndpoint: @escaping @Sendable (_ forceRepair: Bool) async throws
            -> T3PreparedWebViewEndpoint
    ) {
        self.selection = selection
        self.hostKey = hostKey
        self.title = title
        self.appearancePayloadProvider = appearancePayloadProvider
        self.websiteDataStoreProvider = websiteDataStoreProvider ?? { identifier in
            T3CodeHostEndpointManager.websiteDataStore(forIdentifier: identifier)
        }
        self.openPanelPresenter = openPanelPresenter ?? Self.presentOpenPanel
        self.savePanelPresenter = savePanelPresenter ?? Self.presentSavePanel
        self.downloadErrorPresenter = downloadErrorPresenter ?? Self.presentDownloadError
        self.prepareEndpoint = { forceRepair, forceRePair in
            try await prepareEndpoint(forceRepair || forceRePair)
        }
    }

    static func configureOpenPanel(
        _ panel: any T3OpenPanelConfiguring,
        for request: T3WebViewOpenPanelRequest
    ) {
        panel.canChooseFiles = true
        panel.canChooseDirectories = request.allowsDirectories
        panel.allowsMultipleSelection = request.allowsMultipleSelection
        panel.canCreateDirectories = false
    }

    static func makeOpenPanel(for request: T3WebViewOpenPanelRequest) -> NSOpenPanel {
        let panel = NSOpenPanel()
        configureOpenPanel(panel, for: request)
        return panel
    }

    static func presentOpenPanel(
        request: T3WebViewOpenPanelRequest,
        in window: NSWindow?,
        completion: @escaping @MainActor ([URL]?) -> Void
    ) -> (@MainActor () -> Void) {
        let panel = makeOpenPanel(for: request)
        let handleResponse: @MainActor (NSApplication.ModalResponse) -> Void = { response in
            completion(response == .OK ? panel.urls : nil)
        }
        if let window {
            panel.beginSheetModal(for: window) { response in
                handleResponse(response)
            }
        } else {
            panel.begin { response in
                handleResponse(response)
            }
        }
        return { [weak panel] in
            panel?.cancel(nil)
        }
    }

    static func configureSavePanel(
        _ panel: any T3SavePanelConfiguring,
        for request: T3WebViewSavePanelRequest
    ) {
        panel.nameFieldStringValue = request.suggestedFilename
        panel.directoryURL = request.defaultDirectoryURL
        panel.canCreateDirectories = true
        panel.isExtensionHidden = false
    }

    static func makeSavePanel(for request: T3WebViewSavePanelRequest) -> NSSavePanel {
        let panel = NSSavePanel()
        configureSavePanel(panel, for: request)
        return panel
    }

    static func presentSavePanel(
        request: T3WebViewSavePanelRequest,
        in window: NSWindow?,
        completion: @escaping @MainActor (URL?) -> Void
    ) -> (@MainActor () -> Void) {
        let panel = makeSavePanel(for: request)
        let handleResponse: @MainActor (NSApplication.ModalResponse) -> Void = { response in
            completion(response == .OK ? panel.url : nil)
        }
        if let window {
            panel.beginSheetModal(for: window) { response in
                handleResponse(response)
            }
        } else {
            panel.begin { response in
                handleResponse(response)
            }
        }
        return { [weak panel] in
            panel?.cancel(nil)
        }
    }

    static func presentDownloadError(
        message: String,
        in window: NSWindow?
    ) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Couldn't save file"
        alert.informativeText = message
        if let window {
            alert.beginSheetModal(for: window)
        } else {
            alert.runModal()
        }
    }

    /// Returns a canonical file URL for destination conflict tracking by
    /// resolving symlinks on the existing parent directory while keeping the
    /// requested leaf filename intact.
    static func canonicalDestinationURL(for url: URL) -> URL {
        let parent = url.deletingLastPathComponent().resolvingSymlinksInPath()
        return parent.appendingPathComponent(url.lastPathComponent).standardizedFileURL
    }

    /// Returns true if any filesystem entry (including a broken symlink) exists at `url`.
    static func pathExists(at url: URL) -> Bool {
        var statBuf = stat()
        return lstat(url.path, &statBuf) == 0
    }

    /// Commits a downloaded file from its sibling staging path to the user-chosen
    /// destination. Only replaces an existing destination when `allowReplacingExisting`
    /// is true (meaning the file already existed when `NSSavePanel` confirmed).
    static func commitDownloadedFile(
        from stagingURL: URL,
        to destinationURL: URL,
        allowReplacingExisting: Bool,
        fileManager: FileManager = .default
    ) throws {
        let destinationExists = pathExists(at: destinationURL)
        if destinationExists {
            guard allowReplacingExisting else {
                throw CocoaError(
                    .fileWriteFileExists,
                    userInfo: [
                        NSFilePathErrorKey: destinationURL.path,
                        NSLocalizedDescriptionKey:
                            "\"\(destinationURL.lastPathComponent)\" already exists at that location.",
                    ]
                )
            }
            _ = try fileManager.replaceItemAt(
                destinationURL,
                withItemAt: stagingURL,
                backupItemName: nil,
                options: []
            )
        } else {
            try fileManager.moveItem(at: stagingURL, to: destinationURL)
        }
    }

    func ensureLoaded() {
        guard !hasStartedLoad else { return }
        startLoad(forceRepair: false, forceRePair: false)
    }

    /// Switches to another thread on the same host. When the T3 SPA is already
    /// booted and ready on the same origin, navigates client-side via
    /// `history.pushState` (triggering TanStack Router's push listener) so
    /// switching threads takes milliseconds with zero SPA reload.
    func navigate(
        to newSelection: WorkspaceT3ThreadSelection,
        title newTitle: String
    ) {
        let sameThread = selection == newSelection
        let environmentChanged = !selection.environmentID.isEmpty
            && !newSelection.environmentID.isEmpty
            && selection.environmentID != newSelection.environmentID
        selection = newSelection
        title = newTitle

        let expectedPath = T3ThreadSummary.encodedThreadPath(
            environmentID: newSelection.environmentID,
            threadID: newSelection.threadID
        )
        if sameThread {
            if case .failed = loadState, isRecoverableLoadFailure {
                reload(forceRepair: false)
                return
            }
            if loadState == .ready,
               loadTask == nil,
               let webView,
               let expectedPath,
               webView.url?.path != expectedPath,
               let script = Self.spaNavigateScript(encodedPath: expectedPath) {
                webView.evaluateJavaScript(script) { _, _ in }
                return
            }
            ensureLoaded()
            return
        }

        if environmentChanged {
            teardownWebView()
            loadedOrigin = nil
            startLoad(forceRepair: false, forceRePair: false)
            return
        }

        guard loadState == .ready,
              loadTask == nil,
              let webView,
              let loadedOrigin,
              webView.url?.host?.lowercased() == loadedOrigin.host?.lowercased(),
              webView.url?.port == loadedOrigin.port,
              let encodedPath = expectedPath,
              let script = Self.spaNavigateScript(encodedPath: encodedPath)
        else {
            startLoad(forceRepair: false, forceRePair: false)
            return
        }

        webView.evaluateJavaScript(script) { [weak self] _, error in
            guard let self, error != nil else { return }
            Task { @MainActor [weak self] in
                guard let self, selection == newSelection else { return }
                startLoad(forceRepair: false, forceRePair: false)
            }
        }
    }

    private static func spaNavigateScript(encodedPath: String) -> String? {
        guard let jsonPathData = try? JSONEncoder().encode(encodedPath),
              let jsonPath = String(data: jsonPathData, encoding: .utf8)
        else {
            return nil
        }
        return """
        (() => {
          const next = \(jsonPath);
          if (window.location.pathname === next) return true;
          const current = (window.history.state && typeof window.history.state === "object")
            ? window.history.state
            : {};
          const nextIndex = typeof current.__TSR_index === "number"
            ? current.__TSR_index + 1
            : 1;
          window.history.pushState({ ...current, __TSR_index: nextIndex }, "", next);
          return true;
        })();
        """
    }

    func reload(forceRepair: Bool = false) {
        repairResetTask?.cancel()
        repairResetTask = nil
        hasAttemptedRepair = false
        hasAttemptedLoadRecovery = forceRepair
        if let webView {
            installUserScripts(
                on: webView.configuration.userContentController,
                appearancePayload: appearancePayloadProvider()
            )
        }
        startLoad(forceRepair: forceRepair, forceRePair: false)
    }

    /// Updates the document-start scripts and live-applies T3 appearance
    /// settings to the active webview without reloading the SPA.
    func applyAppearance(_ payload: T3ResolvedAppearancePayload) {
        guard let webView else { return }
        installUserScripts(
            on: webView.configuration.userContentController,
            appearancePayload: payload
        )
        guard loadState == .ready,
              let scheme = webView.url?.scheme?.lowercased(),
              scheme == "http" || scheme == "https"
        else {
            return
        }
        let script = Self.appearanceApplyScript(
            for: payload,
            dispatchStorageEvents: true
        )
        webView.evaluateJavaScript(script) { _, _ in }
    }

    /// Automatically reloads the webview when a remote host's SSH tunnel
    /// reconnects on a new loopback port, tears down the retained view if the
    /// host's T3 environment changed, or retries a recoverable document load
    /// failure once discovery confirms the server is reachable again (including
    /// restarts on the same port).
    func reconcileServerOrigin(
        _ origin: URL,
        hostJustRecovered: Bool = false,
        discoveredEnvironmentID: String? = nil
    ) {
        if let discoveredEnvironmentID,
           !discoveredEnvironmentID.isEmpty,
           !selection.environmentID.isEmpty,
           discoveredEnvironmentID != selection.environmentID {
            loadTask?.cancel()
            loadTask = nil
            repairResetTask?.cancel()
            repairResetTask = nil
            teardownWebView()
            loadedOrigin = nil
            isRecoverableLoadFailure = false
            loadState = .failed(
                "This T3 Code host's environment changed. Re-open the thread from the T3 finder."
            )
            return
        }
        guard hasStartedLoad, loadTask == nil else {
            return
        }
        if loadedOrigin != nil, loadedOrigin != origin {
            hasRetriedRecoverableFailureForCurrentOrigin = false
            reload(forceRepair: false)
            return
        }
        if hostJustRecovered {
            hasRetriedRecoverableFailureForCurrentOrigin = false
        }
        if case .failed = loadState,
           isRecoverableLoadFailure,
           loadedOrigin == nil || !hasRetriedRecoverableFailureForCurrentOrigin {
            hasRetriedRecoverableFailureForCurrentOrigin = true
            reload(forceRepair: false)
        }
    }

    /// Tears down the retained WebView when discovery reports that the host's
    /// T3 Code server is no longer running so it cannot keep retrying an
    /// unavailable endpoint, while leaving the model recoverable once the
    /// server returns.
    func markServerUnavailable() {
        guard hasStartedLoad else { return }
        loadTask?.cancel()
        loadTask = nil
        repairResetTask?.cancel()
        repairResetTask = nil
        teardownWebView()
        loadedOrigin = nil
        isRecoverableLoadFailure = true
        hasRetriedRecoverableFailureForCurrentOrigin = false
        loadState = .failed("T3 Code server is not running on this host.")
    }

    func shutdown() {
        loadTask?.cancel()
        loadTask = nil
        repairResetTask?.cancel()
        repairResetTask = nil
        hasStartedLoad = false
        loadedOrigin = nil
        isRecoverableLoadFailure = false
        hasRetriedRecoverableFailureForCurrentOrigin = false
        teardownWebView()
    }

    private func teardownWebView() {
        coordinator?.invalidate()
        coordinator = nil
        let retiringWebView = webView
        webView = nil
        activeDataStoreIdentifier = nil

        let leasesToRelease = heldListenerLeases
        heldListenerLeases.removeAll()

        guard let retiringWebView else {
            for lease in leasesToRelease {
                lease.release()
            }
            return
        }

        retiringWebView.stopLoading()
        retiringWebView.uiDelegate = nil
        retiringWebView.configuration.userContentController.removeAllUserScripts()
        retiringWebView.removeFromSuperview()

        guard !leasesToRelease.isEmpty else {
            retiringWebView.navigationDelegate = nil
            retiringWebView.loadHTMLString("", baseURL: nil)
            return
        }

        // Keep app-owned loopback listener leases held until the retiring
        // WKWebView finishes navigating off the T3 origin to `about:blank`
        // (unloading its JS timers and subresources) or its WebContent
        // process terminates. Dropping the last view reference alone can
        // free the port while WebKit is still sending authenticated requests.
        RetiringWebViewDelegate(leases: leasesToRelease).retire(retiringWebView)
    }

    private func startLoad(forceRepair: Bool, forceRePair: Bool) {
        loadTask?.cancel()
        repairResetTask?.cancel()
        repairResetTask = nil
        hasStartedLoad = true
        isRecoverableLoadFailure = false
        loadState = .loading

        let prepare = prepareEndpoint
        let environmentID = selection.environmentID
        let threadID = selection.threadID

        loadTask = Task { @MainActor [weak self] in
            defer {
                if let self, !Task.isCancelled {
                    self.loadTask = nil
                }
            }
            do {
                let endpoint = try await prepare(forceRepair, forceRePair)
                guard let self, !Task.isCancelled else {
                    endpoint.listenerLease?.release()
                    return
                }
                if !environmentID.isEmpty,
                   !endpoint.environmentID.isEmpty,
                   environmentID != endpoint.environmentID {
                    endpoint.listenerLease?.release()
                    teardownWebView()
                    loadedOrigin = nil
                    isRecoverableLoadFailure = false
                    loadState = .failed(
                        "This T3 Code host's environment changed. Re-open the thread from the T3 finder."
                    )
                    return
                }
                let resolvedEnvironment = environmentID.isEmpty
                    ? endpoint.environmentID
                    : environmentID
                guard let targetURL = T3ThreadSummary.threadURL(
                    origin: endpoint.origin,
                    environmentID: resolvedEnvironment,
                    threadID: threadID
                ) else {
                    endpoint.listenerLease?.release()
                    isRecoverableLoadFailure = false
                    loadState = .failed("Unable to build T3 Code thread URL.")
                    return
                }
                if activeDataStoreIdentifier != nil,
                   activeDataStoreIdentifier != endpoint.dataStoreIdentifier {
                    teardownWebView()
                }
                let view = ensureWebView(dataStoreIdentifier: endpoint.dataStoreIdentifier)
                if let lease = endpoint.listenerLease {
                    heldListenerLeases.append(lease)
                }
                if loadedOrigin != endpoint.origin {
                    hasRetriedRecoverableFailureForCurrentOrigin = false
                }
                loadedOrigin = endpoint.origin
                loadedEnvironmentID = resolvedEnvironment
                lastLoadUsedFastPath = endpoint.usedFastPath
                coordinator?.updateServerOrigin(endpoint.origin)
                view.load(URLRequest(url: targetURL))
            } catch {
                guard let self, !Task.isCancelled else { return }
                isRecoverableLoadFailure = true
                loadState = .failed(error.localizedDescription)
            }
        }
    }

    private func ensureWebView(dataStoreIdentifier: UUID) -> WKWebView {
        if let webView, activeDataStoreIdentifier == dataStoreIdentifier {
            return webView
        }
        teardownWebView()
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = websiteDataStoreProvider(dataStoreIdentifier)
        // Enforce WebKit's user-gesture gate so background scripts cannot open
        // browser windows, while click-triggered `window.open` (such as PR
        // links in T3 Code) still reaches `createWebViewWith`.
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        installUserScripts(
            on: configuration.userContentController,
            appearancePayload: appearancePayloadProvider()
        )

        let view = T3ThreadWKWebView(frame: .zero, configuration: configuration)
        view.allowsMagnification = true

        let coordinator = NavigationCoordinator(
            onFinish: { [weak self] in
                guard let self else { return }
                hasAttemptedLoadRecovery = false
                isRecoverableLoadFailure = false
                hasRetriedRecoverableFailureForCurrentOrigin = false
                loadState = .ready
                // Now that the replacement origin finished loading, release any
                // older origin's loopback listener leases.
                if let currentOrigin = loadedOrigin {
                    var keptCurrent: T3CodeLocalForwardListener.ViewLease?
                    for lease in heldListenerLeases {
                        if lease.origin == currentOrigin {
                            keptCurrent?.release()
                            keptCurrent = lease
                        } else {
                            lease.release()
                        }
                    }
                    heldListenerLeases = keptCurrent.map { [$0] } ?? []
                }
                // Keep `hasAttemptedRepair` sticky across immediate post-load
                // client-side `/pair` redirects so a rejected cookie cannot
                // trigger an unbounded re-pairing loop; only clear it after
                // the page stays authenticated off `/pair` for a settle window.
                repairResetTask?.cancel()
                if hasAttemptedRepair {
                    repairResetTask = Task { @MainActor [weak self] in
                        try? await Task.sleep(for: .seconds(3))
                        guard let self, !Task.isCancelled else { return }
                        if !T3ThreadNavigationPolicy.isPairingURL(
                            webView?.url,
                            serverOrigin: loadedOrigin
                        ) {
                            hasAttemptedRepair = false
                        }
                    }
                }
            },
            onFail: { [weak self] message in
                guard let self else { return }
                if lastLoadUsedFastPath, !hasAttemptedLoadRecovery, loadTask == nil {
                    hasAttemptedLoadRecovery = true
                    startLoad(forceRepair: true, forceRePair: false)
                    return
                }
                isRecoverableLoadFailure = true
                loadState = .failed(message)
            },
            onPairingRequired: { [weak self] in
                self?.handlePairingRedirect()
            },
            onURLChange: { [weak self] url in
                self?.followInPageThreadNavigation(to: url)
            },
            onWebContentProcessTerminated: { [weak self] in
                self?.handleWebContentProcessTerminated()
            },
            onRunOpenPanel: openPanelPresenter,
            onRunSavePanel: savePanelPresenter,
            onDownloadError: downloadErrorPresenter
        )
        coordinator.observeURL(of: view)
        view.navigationDelegate = coordinator
        view.uiDelegate = coordinator
        self.coordinator = coordinator
        activeDataStoreIdentifier = dataStoreIdentifier
        webView = view
        return view
    }

    /// Ghosthub's own thread switches set `selection` before they change the
    /// URL, so a URL for a different thread means T3 Code navigated by itself.
    private func followInPageThreadNavigation(to url: URL?) {
        guard loadState == .ready,
              loadTask == nil,
              let loadedEnvironmentID,
              let threadID = T3ThreadNavigationPolicy.threadID(
                  inRouteURL: url,
                  serverOrigin: loadedOrigin,
                  environmentID: loadedEnvironmentID
              ),
              threadID != selection.threadID
        else {
            return
        }
        let next = WorkspaceT3ThreadSelection(
            hostID: selection.hostID,
            environmentID: loadedEnvironmentID,
            threadID: threadID
        )
        selection = next
        title = threadID
        onInPageThreadNavigation?(next)
    }

    private func handlePairingRedirect() {
        repairResetTask?.cancel()
        repairResetTask = nil
        // Ignore duplicate KVO/didFinish callbacks while a repair load is already running.
        guard loadTask == nil else { return }
        guard !hasAttemptedRepair else {
            isRecoverableLoadFailure = false
            loadState = .failed("T3 Code session expired. Retry to pair again.")
            return
        }
        hasAttemptedRepair = true
        startLoad(forceRepair: true, forceRePair: true)
    }

    private func handleWebContentProcessTerminated() {
        loadTask?.cancel()
        loadTask = nil
        repairResetTask?.cancel()
        repairResetTask = nil
        teardownWebView()
        isRecoverableLoadFailure = true
        hasRetriedRecoverableFailureForCurrentOrigin = false
        loadState = .failed("T3 Code view stopped unexpectedly. Retry to reload.")
    }

    private func installUserScripts(
        on controller: WKUserContentController,
        appearancePayload: T3ResolvedAppearancePayload
    ) {
        controller.removeAllUserScripts()
        controller.addUserScript(Self.pinnedThreadUserScript())
        controller.addUserScript(
            WKUserScript(
                source: Self.appearanceApplyScript(
                    for: appearancePayload,
                    dispatchStorageEvents: false
                ),
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true
            )
        )
    }

    static func appearanceApplyScript(
        for payload: T3ResolvedAppearancePayload,
        dispatchStorageEvents: Bool
    ) -> String {
        let modeJSON: String
        if let data = try? JSONEncoder().encode(payload.appearanceMode),
           let encoded = String(data: data, encoding: .utf8) {
            modeJSON = encoded
        } else {
            modeJSON = "\"system\""
        }
        let dispatchLiteral = dispatchStorageEvents ? "true" : "false"
        return """
        (() => {
          try {
            const patch = \(payload.clientSettingsPatchJSON);
            const mode = \(modeJSON);
            const settingsKey = "t3code:client-settings:v1";
            let current = {};
            try {
              const raw = window.localStorage.getItem(settingsKey);
              if (raw) {
                const parsed = JSON.parse(raw);
                if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
                  current = parsed;
                }
              }
            } catch {}
            const nextSettings = JSON.stringify({ ...current, ...patch });
            window.localStorage.setItem(settingsKey, nextSettings);

            const modeKey = "t3code:theme-appearance-mode";
            const followKey = "t3code:theme-follow-system";
            const themeKey = "t3code:theme";
            window.localStorage.setItem(modeKey, mode);
            window.localStorage.setItem(followKey, mode === "system" ? "true" : "false");
            const existingTheme = window.localStorage.getItem(themeKey);
            if (!existingTheme || existingTheme === "system" || existingTheme === "light" || existingTheme === "dark") {
              window.localStorage.setItem(themeKey, mode);
            }

            if (\(dispatchLiteral)) {
              window.dispatchEvent(new StorageEvent("storage", {
                key: settingsKey,
                newValue: nextSettings
              }));
              window.dispatchEvent(new StorageEvent("storage", {
                key: modeKey,
                newValue: mode
              }));
            }
          } catch {}
        })();
        """
    }

    /// Keeps T3 Code's left sidebar collapsed and hides only its sidebar chrome
    /// so Ghosthub shows the thread and its metadata/PR status card directly.
    static func pinnedThreadUserScript() -> WKUserScript {
        let source = """
        (() => {
          try {
            localStorage.setItem("chat_thread_sidebar_open", "false");
          } catch {}
          const installStyle = () => {
            if (document.getElementById("ghosthub-t3-pinned-style")) return;
            const style = document.createElement("style");
            style.id = "ghosthub-t3-pinned-style";
            style.textContent = `
              [data-slot="sidebar"],
              [data-slot="sidebar-rail"],
              [data-sidebar="trigger"] {
                display: none !important;
              }
            `;
            (document.head || document.documentElement).appendChild(style);
          };
          if (document.documentElement) {
            installStyle();
          } else {
            document.addEventListener("DOMContentLoaded", installStyle, { once: true });
          }
        })();
        """
        return WKUserScript(
            source: source,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        )
    }

    @MainActor
    private final class NavigationCoordinator:
        NSObject,
        WKNavigationDelegate,
        WKUIDelegate,
        WKDownloadDelegate {
        private struct ActiveDownload {
            let download: WKDownload
            var cancelSavePanel: (@MainActor () -> Void)?
            var finalDestinationURL: URL?
            var stagingURL: URL?
            var allowReplacingExisting = false
        }

        private var serverOrigin: URL?
        private var urlObservation: NSKeyValueObservation?
        private weak var observedWebView: WKWebView?
        private var isInvalidated = false
        private var openPanelCancellations: [UUID: @MainActor () -> Void] = [:]
        private var activeDownloads: [ObjectIdentifier: ActiveDownload] = [:]
        private let onFinish: () -> Void
        private let onFail: (String) -> Void
        private let onPairingRequired: () -> Void
        private let onURLChange: (URL?) -> Void
        private let onWebContentProcessTerminated: () -> Void
        private let onRunOpenPanel: OpenPanelPresenter
        private let onRunSavePanel: SavePanelPresenter
        private let onDownloadError: DownloadErrorPresenter

        init(
            serverOrigin: URL? = nil,
            onFinish: @escaping () -> Void,
            onFail: @escaping (String) -> Void,
            onPairingRequired: @escaping () -> Void,
            onURLChange: @escaping (URL?) -> Void,
            onWebContentProcessTerminated: @escaping () -> Void,
            onRunOpenPanel: @escaping OpenPanelPresenter,
            onRunSavePanel: @escaping SavePanelPresenter,
            onDownloadError: @escaping DownloadErrorPresenter
        ) {
            self.serverOrigin = serverOrigin
            self.onFinish = onFinish
            self.onFail = onFail
            self.onPairingRequired = onPairingRequired
            self.onURLChange = onURLChange
            self.onWebContentProcessTerminated = onWebContentProcessTerminated
            self.onRunOpenPanel = onRunOpenPanel
            self.onRunSavePanel = onRunSavePanel
            self.onDownloadError = onDownloadError
        }

        func observeURL(of webView: WKWebView) {
            observedWebView = webView
            urlObservation?.invalidate()
            // TanStack Router changes routes through the History API (a
            // `replaceState("/pair")` for unauthenticated sessions, a
            // `pushState` when T3 Code opens another thread), which does not
            // fire WKNavigationDelegate methods; KVO on `webView.url` catches it.
            urlObservation = webView.observe(\.url, options: [.new]) { [weak self] view, _ in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if T3ThreadNavigationPolicy.isPairingURL(
                        view.url,
                        serverOrigin: serverOrigin
                    ) {
                        onPairingRequired()
                    } else {
                        onURLChange(view.url)
                    }
                }
            }
        }

        func invalidate() {
            isInvalidated = true
            urlObservation?.invalidate()
            urlObservation = nil
            observedWebView = nil
            let activePanels = openPanelCancellations
            openPanelCancellations.removeAll()
            for cancel in activePanels.values {
                cancel()
            }
            let downloads = activeDownloads
            activeDownloads.removeAll()
            for entry in downloads.values {
                entry.download.delegate = nil
                entry.cancelSavePanel?()
                entry.download.cancel()
                if let stagingURL = entry.stagingURL {
                    try? FileManager.default.removeItem(at: stagingURL)
                }
            }
        }

        func updateServerOrigin(_ origin: URL) {
            serverOrigin = origin
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            if T3ThreadNavigationPolicy.isPairingURL(webView.url, serverOrigin: serverOrigin) {
                onPairingRequired()
                return
            }
            onFinish()
        }

        func webView(
            _ webView: WKWebView,
            didFail navigation: WKNavigation!,
            withError error: Error
        ) {
            handleError(error)
        }

        func webView(
            _ webView: WKWebView,
            didFailProvisionalNavigation navigation: WKNavigation!,
            withError error: Error
        ) {
            handleError(error)
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            onWebContentProcessTerminated()
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
        ) {
            let isMainFrame = navigationAction.targetFrame?.isMainFrame ?? true
            let isLinkActivated = navigationAction.navigationType == .linkActivated
            let context = T3ThreadNavigationPolicy.navigationSourceContext(from: navigationAction)
            let decision = T3ThreadNavigationPolicy.navigationDecision(
                targetURL: context.targetURL,
                serverOrigin: serverOrigin,
                isMainFrame: isMainFrame,
                isLinkActivated: isLinkActivated,
                shouldPerformDownload: navigationAction.shouldPerformDownload,
                sourceOrigin: context.sourceOrigin,
                sourceIsSubframe: context.sourceIsSubframe
            )
            switch decision {
            case .allow:
                decisionHandler(.allow)
            case .cancel:
                decisionHandler(.cancel)
            case .download:
                decisionHandler(.download)
            case let .openExternal(url):
                NSWorkspace.shared.open(url)
                decisionHandler(.cancel)
            case .triggerRepair:
                decisionHandler(.cancel)
                onPairingRequired()
            }
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationResponse: WKNavigationResponse,
            decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
        ) {
            let contentDisposition = (navigationResponse.response as? HTTPURLResponse)?
                .value(forHTTPHeaderField: "Content-Disposition")
            let decision = T3ThreadNavigationPolicy.navigationResponseDecision(
                responseURL: navigationResponse.response.url,
                serverOrigin: serverOrigin,
                isForMainFrame: navigationResponse.isForMainFrame,
                canShowMIMEType: navigationResponse.canShowMIMEType,
                contentDisposition: contentDisposition
            )
            switch decision {
            case .allow:
                decisionHandler(.allow)
            case .cancel:
                decisionHandler(.cancel)
            case .download:
                decisionHandler(.download)
            }
        }

        func webView(
            _ webView: WKWebView,
            navigationAction: WKNavigationAction,
            didBecome download: WKDownload
        ) {
            adoptDownload(download)
        }

        func webView(
            _ webView: WKWebView,
            navigationResponse: WKNavigationResponse,
            didBecome download: WKDownload
        ) {
            adoptDownload(download)
        }

        private func adoptDownload(_ download: WKDownload) {
            guard !isInvalidated else {
                download.cancel()
                return
            }
            download.delegate = self
            activeDownloads[ObjectIdentifier(download)] = ActiveDownload(download: download)
        }

        func download(
            _ download: WKDownload,
            willPerformHTTPRedirection response: HTTPURLResponse,
            newRequest request: URLRequest,
            decisionHandler: @escaping @MainActor (WKDownload.RedirectPolicy) -> Void
        ) {
            guard !isInvalidated,
                  activeDownloads[ObjectIdentifier(download)] != nil,
                  T3ThreadNavigationPolicy.allowsDownloadRedirect(
                      targetURL: request.url,
                      serverOrigin: serverOrigin
                  )
            else {
                decisionHandler(.cancel)
                return
            }
            decisionHandler(.allow)
        }

        func download(
            _ download: WKDownload,
            decideDestinationUsing response: URLResponse,
            suggestedFilename: String,
            completionHandler: @escaping @MainActor (URL?) -> Void
        ) {
            let key = ObjectIdentifier(download)
            guard !isInvalidated,
                  activeDownloads[key] != nil,
                  T3ThreadNavigationPolicy.allowsDownloadResponseURL(
                      response.url,
                      serverOrigin: serverOrigin
                  )
            else {
                activeDownloads.removeValue(forKey: key)
                completionHandler(nil)
                return
            }

            var pendingCompletion: (@MainActor (URL?) -> Void)? = completionHandler
            let finishOnce: @MainActor (URL?) -> Void = { [weak self] chosenURL in
                guard let completion = pendingCompletion else { return }
                pendingCompletion = nil
                guard let self else {
                    completion(nil)
                    return
                }
                guard let chosenURL else {
                    activeDownloads.removeValue(forKey: key)
                    completion(nil)
                    return
                }
                let normalizedDestination = T3ThreadWebViewModel
                    .canonicalDestinationURL(for: chosenURL)
                let hasConflictingTransfer = activeDownloads.contains { otherKey, entry in
                    guard otherKey != key,
                          let existingDestination = entry.finalDestinationURL else {
                        return false
                    }
                    return T3ThreadWebViewModel.canonicalDestinationURL(for: existingDestination)
                        == normalizedDestination
                }
                if hasConflictingTransfer {
                    activeDownloads.removeValue(forKey: key)
                    completion(nil)
                    if !isInvalidated {
                        let window = (download.webView ?? observedWebView)?.window
                        onDownloadError(
                            "Another download is already saving to \"\(chosenURL.lastPathComponent)\".",
                            window
                        )
                    }
                    return
                }
                let allowReplacingExisting = T3ThreadWebViewModel.pathExists(at: chosenURL)
                let stagingURL = chosenURL
                    .deletingLastPathComponent()
                    .appendingPathComponent(".ghosthub-download-\(UUID().uuidString).tmp")
                activeDownloads[key]?.cancelSavePanel = nil
                activeDownloads[key]?.finalDestinationURL = chosenURL
                activeDownloads[key]?.stagingURL = stagingURL
                activeDownloads[key]?.allowReplacingExisting = allowReplacingExisting
                completion(stagingURL)
            }

            let request = T3WebViewSavePanelRequest(
                suggestedFilename: T3WebViewDownloadFilename.sanitize(suggestedFilename),
                defaultDirectoryURL: FileManager.default.urls(
                    for: .downloadsDirectory,
                    in: .userDomainMask
                ).first
            )
            var cancelPresentedPanel: (@MainActor () -> Void)?
            activeDownloads[key]?.cancelSavePanel = {
                finishOnce(nil)
                cancelPresentedPanel?()
            }
            let window = (download.webView ?? observedWebView)?.window
            let cancel = onRunSavePanel(request, window) { chosenURL in
                finishOnce(chosenURL)
            }
            if pendingCompletion != nil {
                cancelPresentedPanel = cancel
            } else if isInvalidated {
                cancel()
            }
        }

        func downloadDidFinish(_ download: WKDownload) {
            let key = ObjectIdentifier(download)
            guard let entry = activeDownloads.removeValue(forKey: key) else { return }
            guard let stagingURL = entry.stagingURL,
                  let destinationURL = entry.finalDestinationURL
            else {
                return
            }
            do {
                try T3ThreadWebViewModel.commitDownloadedFile(
                    from: stagingURL,
                    to: destinationURL,
                    allowReplacingExisting: entry.allowReplacingExisting
                )
            } catch {
                try? FileManager.default.removeItem(at: stagingURL)
                if !isInvalidated {
                    let window = (download.webView ?? observedWebView)?.window
                    onDownloadError(error.localizedDescription, window)
                }
            }
        }

        func download(
            _ download: WKDownload,
            didFailWithError error: Error,
            resumeData: Data?
        ) {
            let key = ObjectIdentifier(download)
            guard let entry = activeDownloads.removeValue(forKey: key) else { return }
            entry.cancelSavePanel?()
            if let stagingURL = entry.stagingURL {
                try? FileManager.default.removeItem(at: stagingURL)
            }
            let nsError = error as NSError
            let isCancelled = nsError.domain == NSURLErrorDomain
                && nsError.code == NSURLErrorCancelled
            if !isInvalidated, !isCancelled {
                let window = (download.webView ?? observedWebView)?.window
                onDownloadError(error.localizedDescription, window)
            }
        }

        func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            let decision = T3ThreadNavigationPolicy.popupDecision(
                targetURL: navigationAction.request.url
            )
            if case let .openExternal(url) = decision {
                NSWorkspace.shared.open(url)
            }
            return nil
        }

        func webView(
            _ webView: WKWebView,
            runOpenPanelWith parameters: WKOpenPanelParameters,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping @MainActor ([URL]?) -> Void
        ) {
            guard !isInvalidated,
                  T3ThreadNavigationPolicy.allowsOpenPanel(
                      securityOriginScheme: frame.securityOrigin.protocol,
                      securityOriginHost: frame.securityOrigin.host,
                      securityOriginPort: frame.securityOrigin.port,
                      serverOrigin: serverOrigin
                  )
            else {
                completionHandler(nil)
                return
            }

            let token = UUID()
            var pendingCompletion: (@MainActor ([URL]?) -> Void)? = completionHandler
            let finishOnce: @MainActor ([URL]?) -> Void = { [weak self] urls in
                guard let completion = pendingCompletion else { return }
                pendingCompletion = nil
                self?.openPanelCancellations.removeValue(forKey: token)
                completion(urls)
            }

            let request = T3WebViewOpenPanelRequest(
                allowsMultipleSelection: parameters.allowsMultipleSelection,
                allowsDirectories: parameters.allowsDirectories
            )
            var cancelPresentedPanel: (@MainActor () -> Void)?
            openPanelCancellations[token] = {
                finishOnce(nil)
                cancelPresentedPanel?()
            }
            let cancel = onRunOpenPanel(request, webView.window) { urls in
                finishOnce(urls)
            }
            if pendingCompletion != nil {
                cancelPresentedPanel = cancel
            } else if isInvalidated {
                cancel()
            }
        }

        private func handleError(_ error: Error) {
            let nsError = error as NSError
            if nsError.domain == NSURLErrorDomain, nsError.code == NSURLErrorCancelled {
                return
            }
            if nsError.domain == "WebKitErrorDomain", nsError.code == 102 {
                return
            }
            onFail(error.localizedDescription)
        }
    }

    private final class LeaseBatch: @unchecked Sendable {
        private let lock = NSLock()
        private var leases: [T3CodeLocalForwardListener.ViewLease]

        init(_ leases: [T3CodeLocalForwardListener.ViewLease]) {
            self.leases = leases
        }

        func releaseAll() {
            let toRelease = lock.withLock { () -> [T3CodeLocalForwardListener.ViewLease] in
                let current = leases
                leases.removeAll()
                return current
            }
            for lease in toRelease {
                lease.release()
            }
        }

        deinit {
            releaseAll()
        }
    }

    /// Holds loopback listener leases on a retiring `WKWebView` via an
    /// associated object until `about:blank` finishes unloading the old
    /// authenticated document, the WebContent process terminates, or the
    /// `WKWebView` itself deallocates.
    @MainActor
    private final class RetiringWebViewDelegate: NSObject, WKNavigationDelegate {
        private static var associationKey: UInt8 = 0
        private let leaseBatch: LeaseBatch
        private var blankNavigation: WKNavigation?
        private var unloadingView: WKWebView?

        init(leases: [T3CodeLocalForwardListener.ViewLease]) {
            leaseBatch = LeaseBatch(leases)
        }

        func retire(_ webView: WKWebView) {
            objc_setAssociatedObject(
                webView,
                &Self.associationKey,
                self,
                .OBJC_ASSOCIATION_RETAIN_NONATOMIC
            )
            webView.navigationDelegate = self
            blankNavigation = webView.loadHTMLString("", baseURL: nil)
            if blankNavigation != nil {
                unloadingView = webView
            }
        }

        private func finishRetirement(for webView: WKWebView) {
            unloadingView = nil
            blankNavigation = nil
            leaseBatch.releaseAll()
            if webView.navigationDelegate === self {
                webView.navigationDelegate = nil
            }
            objc_setAssociatedObject(
                webView,
                &Self.associationKey,
                nil,
                .OBJC_ASSOCIATION_ASSIGN
            )
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
        ) {
            let isMainFrame = navigationAction.targetFrame?.isMainFrame ?? true
            let scheme = navigationAction.request.url?.scheme?.lowercased()
            if isMainFrame, scheme == "about" {
                decisionHandler(.allow)
            } else {
                decisionHandler(.cancel)
            }
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard navigation === blankNavigation else {
                return
            }
            guard webView.url == nil || webView.url?.scheme?.lowercased() == "about" else {
                unloadingView = nil
                return
            }
            finishRetirement(for: webView)
        }

        // If the unload fails, break the retain cycle but leave the leases
        // attached to the view while another owner can still use it.
        func webView(
            _ webView: WKWebView,
            didFail navigation: WKNavigation!,
            withError error: Error
        ) {
            if navigation === blankNavigation {
                unloadingView = nil
            }
        }

        func webView(
            _ webView: WKWebView,
            didFailProvisionalNavigation navigation: WKNavigation!,
            withError error: Error
        ) {
            if navigation === blankNavigation {
                unloadingView = nil
            }
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            finishRetirement(for: webView)
        }
    }
}

private struct T3ThreadWebViewContainer: NSViewRepresentable {
    let webView: WKWebView

    func makeNSView(context: Context) -> NSView {
        let host = NSView(frame: .zero)
        attach(webView, to: host)
        return host
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        if webView.superview !== nsView {
            for subview in nsView.subviews where subview !== webView {
                subview.removeFromSuperview()
            }
            attach(webView, to: nsView)
        }
    }

    private func attach(_ webView: WKWebView, to container: NSView) {
        webView.removeFromSuperview()
        webView.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(webView)
        NSLayoutConstraint.activate([
            webView.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            webView.topAnchor.constraint(equalTo: container.topAnchor),
            webView.bottomAnchor.constraint(equalTo: container.bottomAnchor),
        ])
    }
}

struct T3ThreadWebView: View {
    @ObservedObject var model: T3ThreadWebViewModel

    var body: some View {
        ZStack {
            if let webView = model.webView {
                T3ThreadWebViewContainer(webView: webView)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            switch model.loadState {
            case .ready:
                EmptyView()
            case .loading:
                ProgressView()
                    .controlSize(.regular)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case let .failed(message):
                ContentUnavailableView {
                    Label("T3 Code unavailable", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(message)
                } actions: {
                    Button("Retry") {
                        model.reload(forceRepair: true)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(.windowBackground)
            }
        }
        .onAppear {
            model.ensureLoaded()
        }
        .task(id: model.hostKey) {
            model.ensureLoaded()
        }
    }
}
