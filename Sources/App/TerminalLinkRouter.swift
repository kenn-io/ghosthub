import AppKit
import Foundation
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTransport

/// Decides what a Command-click on a link in a session does: open it in a
/// browser or mail app, preview the file it names, or do nothing.
@MainActor
final class TerminalLinkRouter {
    static let shared = TerminalLinkRouter()

    private let openExternally: (URL) -> Void
    private let preview: (TerminalFileTarget, TerminalPreviewSource) -> Void
    private let refuse: () -> Void

    init(
        openExternally: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) },
        preview: @escaping (TerminalFileTarget, TerminalPreviewSource) -> Void = {
            TerminalFilePreviewPresenter.shared.present($0, from: $1)
        },
        refuse: @escaping () -> Void = { NSSound.beep() }
    ) {
        self.openExternally = openExternally
        self.preview = preview
        self.refuse = refuse
    }

    /// Builds a surface's handler. The source is read when the click arrives,
    /// so it reflects the attachment the surface shows at that moment.
    func handler(
        source: @escaping @MainActor () -> TerminalPreviewSource?
    ) -> (TerminalLinkOpenRequest) -> Void {
        { [self] request in
            guard let source = source() else {
                refuse()
                return
            }
            route(request, from: source)
        }
    }

    /// Builds a handler for a surface whose source cannot change while the
    /// handler is installed.
    func handler(source: TerminalPreviewSource) -> (TerminalLinkOpenRequest) -> Void {
        handler { source }
    }

    func route(_ request: TerminalLinkOpenRequest, from source: TerminalPreviewSource) {
        switch TerminalLinkPolicy.decide(
            request.text,
            kind: request.kind,
            host: Self.linkHost(for: source.host)
        ) {
        case let .openExternally(text):
            guard let url = URL(string: text) else {
                refuse()
                return
            }
            openExternally(url)
        case let .preview(target):
            var source = source
            source.clickedCell = request.cell
            preview(target, source)
        case .refuse:
            refuse()
        }
    }

    static func linkHost(for host: CommandHost) -> TerminalLinkHost {
        switch host {
        case .local:
            .local
        case let .ssh(info):
            info.platform == .posix ? .remote : .remoteNoFiles
        }
    }
}
