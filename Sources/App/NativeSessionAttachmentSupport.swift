import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubWorkspace

@MainActor
protocol NativeSessionPaneSurfacing: AnyObject {
    var blocksClipboardReads: Bool { get set }
    var remoteImagePasteHandler: ((TerminalClipboardImage) -> Void)? {
        get set
    }
    var paneSplitShortcutHandler: ((TerminalPaneSplitShortcut) -> Void)? {
        get set
    }
    var linkOpenHandler: ((TerminalLinkOpenRequest) -> Void)? { get set }
    var terminalOperationErrorMessage: String? { get set }
    var terminalFindController: TerminalFindController { get set }
    var hasEffectiveKeyboardFocus: Bool { get }
    /// Keeps the surface on screen but stops it taking keystrokes or focus.
    var isKeyboardInteractionSuspended: Bool { get set }
    /// Stops the surface taking keyboard focus by itself when it appears or
    /// its window becomes key. A request still focuses it.
    var suppressAutoFocus: Bool { get set }
    /// Tells the terminal whether it has focus, which sets how its cursor
    /// draws and whether the program gets a focus report.
    func focusDidChange(_ focused: Bool)
    /// Gives up keyboard focus if the surface holds it, so typing does not
    /// reach it, and draws it unfocused.
    func resignKeyboardFocus()
    var launchError: Error? { get }
    /// True when `launchError` describes a transient condition that a later
    /// attach can recover from, rather than a rejected launch.
    var launchFailureIsRetryable: Bool { get }
    var childExitCode: UInt32? { get }
    func requestKeyboardFocus()
    @discardableResult
    func pasteProgrammaticInput(_ string: String) -> Bool
    @discardableResult
    func sizeForPreviewGrid(columns: Int, rows: Int) -> Bool
    func clearPreviewGridSize()
    func registerSurfaceCloseObserver(
        id: UUID,
        onSurfaceClosed: @escaping (Bool, UInt32?) -> Void
    )
}

extension NativeSessionPaneSurfacing {
    var remoteImagePasteHandler: ((TerminalClipboardImage) -> Void)? {
        get { nil }
        set {}
    }

    var paneSplitShortcutHandler: ((TerminalPaneSplitShortcut) -> Void)? {
        get { nil }
        set {}
    }

    var linkOpenHandler: ((TerminalLinkOpenRequest) -> Void)? {
        get { nil }
        set {}
    }

    var terminalOperationErrorMessage: String? {
        get { nil }
        set {}
    }

    var terminalFindController: TerminalFindController {
        get { .unavailable }
        set {}
    }

    var hasEffectiveKeyboardFocus: Bool { false }

    var isKeyboardInteractionSuspended: Bool {
        get { false }
        set {}
    }

    var suppressAutoFocus: Bool {
        get { false }
        set {}
    }

    func focusDidChange(_: Bool) {}

    func resignKeyboardFocus() {}

    var launchFailureIsRetryable: Bool { false }

    func requestKeyboardFocus() {}

    @discardableResult
    func pasteProgrammaticInput(_: String) -> Bool {
        false
    }

    @discardableResult
    func sizeForPreviewGrid(columns _: Int, rows _: Int) -> Bool {
        false
    }

    func clearPreviewGridSize() {}
}

extension TerminalSurfaceView: NativeSessionPaneSurfacing {
    var launchError: Error? { error }

    func resignKeyboardFocus() {
        if let window, window.firstResponder === self {
            window.makeFirstResponder(nil)
        }
        focusDidChange(false)
    }

    func registerSurfaceCloseObserver(
        id: UUID,
        onSurfaceClosed: @escaping (Bool, UInt32?) -> Void
    ) {
        registerSurfaceCloseObserver(id: id) { [weak self] processAlive in
            onSurfaceClosed(processAlive, self?.childExitCode)
        }
    }
}

@MainActor
protocol NativeSessionSurfaceStoring: AnyObject {
    func paneSurface(
        for key: SurfaceKey,
        configuration: TerminalSurfaceConfiguration
    ) -> NativeSessionPaneSurfacing?
    func paneSurfaceIfPresent(for key: SurfaceKey) -> NativeSessionPaneSurfacing?
    func surfaceIdentity(for key: SurfaceKey) -> UInt?
    func removeSurface(for key: SurfaceKey)
}

extension NativeSessionSurfaceStoring {
    func paneSurfaceIfPresent(for _: SurfaceKey) -> NativeSessionPaneSurfacing? {
        nil
    }

    func surfaceIdentity(for _: SurfaceKey) -> UInt? {
        nil
    }
}

extension TerminalSurfaceCoordinator: NativeSessionSurfaceStoring {
    func paneSurface(
        for key: SurfaceKey,
        configuration: TerminalSurfaceConfiguration
    ) -> NativeSessionPaneSurfacing? {
        surface(for: key, configuration: configuration)
    }

    func surfaceIdentity(for key: SurfaceKey) -> UInt? {
        surfaceIfPresent(for: key)?.surfaceIdentity
    }

    func paneSurfaceIfPresent(for key: SurfaceKey) -> NativeSessionPaneSurfacing? {
        surfaceIfPresent(for: key)
    }
}

struct RemoteExitStatusStore {
    let directory: URL

    init(
        directory: URL = FileManager.default.temporaryDirectory
            .appendingPathComponent(
                "ghosthub-session-exit-\(UUID().uuidString)",
                isDirectory: true
            )
    ) {
        self.directory = directory
    }

    func prepare() -> URL? {
        do {
            try FileManager.default.createDirectory(
                at: directory,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
            try FileManager.default.setAttributes(
                [.posixPermissions: 0o700],
                ofItemAtPath: directory.path
            )
            let url = directory.appendingPathComponent(
                UUID().uuidString,
                isDirectory: false
            )
            guard FileManager.default.createFile(
                atPath: url.path,
                contents: Data(),
                attributes: [.posixPermissions: 0o600]
            ) else { return nil }
            try FileManager.default.setAttributes(
                [.posixPermissions: 0o600],
                ofItemAtPath: url.path
            )
            return url
        } catch {
            return nil
        }
    }

    func consume(_ url: URL?) -> UInt32? {
        guard let url else { return nil }
        defer { try? FileManager.default.removeItem(at: url) }
        guard let value = try? String(contentsOf: url, encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        else { return nil }
        return UInt32(value)
    }

    func remove(_ url: URL?) {
        guard let url else { return }
        try? FileManager.default.removeItem(at: url)
    }
}

/// How a borrowed Zellij or backend-terminal attachment ended.
enum BorrowedSessionAttachmentClosure: Equatable {
    case detached
    case processExited(code: UInt32?)
    case launchFailed
    /// SSH transport failed before the terminal client could start.
    case retryableTransportFailure
    /// The terminal surface could not be created. Transient — no display was
    /// available to render it — so recovery keeps trying instead of latching.
    case surfaceUnavailable
}
