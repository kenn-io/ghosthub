import AppKit
import Foundation
import GhosthubTerminalSupport
import Quartz

/// Opens one Quick Look window per previewed file and owns its private copy
/// until the window closes.
@MainActor
final class TerminalFilePreviewPresenter {
    static let shared = TerminalFilePreviewPresenter()

    private let cache: TerminalPreviewCache
    private let fetcher: TerminalFilePreviewFetcher
    private var windows: [UUID: TerminalFilePreviewWindowController] = [:]
    private var swept = false

    init(
        cache: TerminalPreviewCache = TerminalPreviewCache(),
        fetcher: TerminalFilePreviewFetcher = TerminalFilePreviewFetcher()
    ) {
        self.cache = cache
        self.fetcher = fetcher
    }

    var openControllers: [TerminalFilePreviewWindowController] { Array(windows.values) }

    func present(_ target: TerminalFileTarget, from source: TerminalPreviewSource) {
        // Every click reads the file again in its own window. The same link
        // can name a different file after the folder, route, or file changes.
        let key = UUID()
        if !swept {
            swept = true
            cache.sweep()
        }
        let controller = TerminalFilePreviewWindowController(
            title: (target.displayPath as NSString).lastPathComponent,
            subtitle: "\(source.hostName): \(target.displayPath)"
        )
        windows[key] = controller
        controller.showWindow(nil)

        let entry: TerminalPreviewCache.Entry
        let handle: FileHandle
        do {
            (entry, handle) = try cache.makeEntry()
        } catch {
            controller.onClose = { [weak self] in self?.windows[key] = nil }
            controller.showError(TerminalFilePreviewFailure(
                reason: .cache(error.localizedDescription),
                path: target.displayPath,
                hostName: source.hostName
            ).localizedDescription)
            return
        }
        let cache = cache
        let fetcher = fetcher
        let task = Task { [weak controller] in
            let result = await fetcher.fetch(target, from: source, into: handle)
            try? handle.close()
            guard !Task.isCancelled, let controller else { return }
            switch result {
            case let .success(fetched):
                do {
                    let url = try cache.finish(entry, originalName: fetched.candidate)
                    controller.showFile(url)
                } catch {
                    controller.showError(TerminalFilePreviewFailure(
                        reason: .cache(error.localizedDescription),
                        path: target.displayPath,
                        hostName: source.hostName
                    ).localizedDescription)
                }
            case let .failure(failure):
                controller.showError(failure.localizedDescription)
            }
        }
        controller.onClose = { [weak self] in
            task.cancel()
            cache.remove(entry)
            self?.windows[key] = nil
        }
    }
}

/// A window that shows a spinner while the copy arrives, then the file in
/// Quick Look, or why it could not be shown.
@MainActor
final class TerminalFilePreviewWindowController: NSWindowController, NSWindowDelegate {
    var onClose: (() -> Void)?
    private(set) var previewView: QLPreviewView?
    private(set) var errorMessage: String?
    private let container = NSView()

    init(title: String, subtitle: String) {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 760, height: 560),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = title
        window.subtitle = subtitle
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.contentMinSize = NSSize(width: 320, height: 240)
        window.contentView = container
        super.init(window: window)
        window.delegate = self
        window.center()
        showLoading()
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    func showFile(_ url: URL) {
        guard let view = QLPreviewView(frame: container.bounds, style: .normal) else {
            showError("Quick Look cannot show this file.")
            return
        }
        view.autostarts = true
        view.previewItem = url as NSURL
        errorMessage = nil
        replaceContent(with: view)
        previewView = view
    }

    func showError(_ message: String) {
        let label = NSTextField(wrappingLabelWithString: message)
        label.alignment = .center
        label.textColor = .secondaryLabelColor
        label.setAccessibilityIdentifier("TerminalFilePreviewError")
        errorMessage = message
        replaceContent(with: label, centered: true)
    }

    private func showLoading() {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .regular
        spinner.startAnimation(nil)
        spinner.setAccessibilityLabel("Loading")
        replaceContent(with: spinner, centered: true)
    }

    private func replaceContent(with view: NSView, centered: Bool = false) {
        previewView?.close()
        previewView = nil
        container.subviews.forEach { $0.removeFromSuperview() }
        view.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(view)
        if centered {
            NSLayoutConstraint.activate([
                view.centerXAnchor.constraint(equalTo: container.centerXAnchor),
                view.centerYAnchor.constraint(equalTo: container.centerYAnchor),
                view.widthAnchor.constraint(
                    lessThanOrEqualTo: container.widthAnchor,
                    constant: -48
                ),
            ])
        } else {
            NSLayoutConstraint.activate([
                view.leadingAnchor.constraint(equalTo: container.leadingAnchor),
                view.trailingAnchor.constraint(equalTo: container.trailingAnchor),
                view.topAnchor.constraint(equalTo: container.topAnchor),
                view.bottomAnchor.constraint(equalTo: container.bottomAnchor),
            ])
        }
    }

    func windowWillClose(_: Notification) {
        previewView?.close()
        previewView = nil
        let onClose = onClose
        self.onClose = nil
        onClose?()
    }
}
