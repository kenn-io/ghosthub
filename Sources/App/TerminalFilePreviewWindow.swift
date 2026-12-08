import AppKit
import Foundation
import GhosthubTerminalSupport
import ImageIO
import Quartz
import UniformTypeIdentifiers

@MainActor
protocol TerminalFilePreviewContentView: NSView {
    var previewFileURL: URL? { get }
    func closePreview()
}

extension QLPreviewView: TerminalFilePreviewContentView {
    var previewFileURL: URL? { previewItem?.previewItemURL }

    func closePreview() {
        close()
    }
}

/// Opens one Quick Look window per previewed file and owns its private copy
/// until the window closes.
@MainActor
final class TerminalFilePreviewPresenter {
    static let shared = TerminalFilePreviewPresenter()

    private let cache: TerminalPreviewCache
    private let fetcher: TerminalFilePreviewFetcher
    private let pasteboard: NSPasteboard
    private let makePreviewView: TerminalFilePreviewWindowController.PreviewViewFactory
    private var windows: [UUID: TerminalFilePreviewWindowController] = [:]
    private var swept = false

    init(
        cache: TerminalPreviewCache = TerminalPreviewCache(),
        fetcher: TerminalFilePreviewFetcher = TerminalFilePreviewFetcher(),
        pasteboard: NSPasteboard = .general,
        makePreviewView: @escaping TerminalFilePreviewWindowController.PreviewViewFactory
            = TerminalFilePreviewWindowController.defaultPreviewView
    ) {
        self.cache = cache
        self.fetcher = fetcher
        self.pasteboard = pasteboard
        self.makePreviewView = makePreviewView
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
            subtitle: "\(source.hostName): \(target.displayPath)",
            pasteboard: pasteboard,
            makePreviewView: makePreviewView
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

/// Prepares and writes a previewed raster image into a pasteboard as in-memory
/// PNG and TIFF data so the copied image remains valid after the preview window
/// closes and deletes its temporary cache file.
enum TerminalPreviewImageClipboard {
    struct PreparedImage: Sendable {
        let pngData: Data?
        let tiffData: Data?
    }

    static func canCopyImage(at url: URL) -> Bool {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              isRasterImage(source)
        else { return false }
        return true
    }

    static func prepareImage(from data: Data) -> PreparedImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              isRasterImage(source),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil)
        else { return nil }

        let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        let orientation = (properties?[kCGImagePropertyOrientation] as? UInt32)
            .flatMap(CGImagePropertyOrientation.init(rawValue:)) ?? .up
        let sourceType = (CGImageSourceGetType(source) as String?).flatMap(UTType.init)

        let pngData: Data?
        let tiffData: Data?
        if sourceType == .png, orientation == .up {
            pngData = data
            tiffData = encode(cgImage, as: .tiff, properties: properties)
        } else {
            let upright = applyOrientation(orientation, to: cgImage)
            let normalizedProperties = strippingOrientation(from: properties)
            pngData = encode(upright, as: .png, properties: normalizedProperties)
            tiffData = encode(upright, as: .tiff, properties: normalizedProperties)
        }

        guard pngData != nil || tiffData != nil else { return nil }
        return PreparedImage(pngData: pngData, tiffData: tiffData)
    }

    @MainActor
    @discardableResult
    static func write(
        _ prepared: PreparedImage,
        to pasteboard: NSPasteboard = .general
    ) -> Bool {
        guard prepared.pngData != nil || prepared.tiffData != nil else { return false }
        let item = NSPasteboardItem()
        if let pngData = prepared.pngData {
            item.setData(pngData, forType: .png)
        }
        if let tiffData = prepared.tiffData {
            item.setData(tiffData, forType: .tiff)
        }
        pasteboard.clearContents()
        return pasteboard.writeObjects([item])
    }

    private static func isRasterImage(_ source: CGImageSource) -> Bool {
        guard let rawType = CGImageSourceGetType(source) as String?,
              let type = UTType(rawType),
              type.conforms(to: .image)
        else { return false }
        return CGImageSourceGetCount(source) > 0
    }

    private static func encode(
        _ image: CGImage,
        as type: UTType,
        properties: [CFString: Any]?
    ) -> Data? {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data,
            type.identifier as CFString,
            1,
            nil
        ) else { return nil }
        CGImageDestinationAddImage(destination, image, properties as CFDictionary?)
        guard CGImageDestinationFinalize(destination) else { return nil }
        return data as Data
    }

    private static func strippingOrientation(from properties: [CFString: Any]?)
        -> [CFString: Any]? {
        guard var copy = properties else { return nil }
        copy.removeValue(forKey: kCGImagePropertyOrientation)
        if var tiff = copy[kCGImagePropertyTIFFDictionary] as? [CFString: Any] {
            tiff.removeValue(forKey: kCGImagePropertyTIFFOrientation)
            copy[kCGImagePropertyTIFFDictionary] = tiff
        }
        return copy
    }

    private static func applyOrientation(
        _ orientation: CGImagePropertyOrientation,
        to image: CGImage
    ) -> CGImage {
        guard orientation != .up else { return image }
        let srcWidth = CGFloat(image.width)
        let srcHeight = CGFloat(image.height)
        let swapsAxes = switch orientation {
        case .left, .leftMirrored, .right, .rightMirrored:
            true
        default:
            false
        }
        let dstWidth = swapsAxes ? image.height : image.width
        let dstHeight = swapsAxes ? image.width : image.height
        let colorSpace = (image.colorSpace?.model == .rgb ? image.colorSpace : nil)
            ?? CGColorSpace(name: CGColorSpace.sRGB)
            ?? CGColorSpaceCreateDeviceRGB()
        guard let context = CGContext(
            data: nil,
            width: dstWidth,
            height: dstHeight,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return image }

        var transform = CGAffineTransform.identity
        switch orientation {
        case .up:
            break
        case .upMirrored:
            transform = transform.translatedBy(x: srcWidth, y: 0).scaledBy(x: -1, y: 1)
        case .down:
            transform = transform.translatedBy(x: srcWidth, y: srcHeight).rotated(by: .pi)
        case .downMirrored:
            transform = transform.translatedBy(x: 0, y: srcHeight).scaledBy(x: 1, y: -1)
        case .leftMirrored:
            transform = transform.translatedBy(x: srcHeight, y: srcWidth)
                .scaledBy(x: -1, y: 1)
                .rotated(by: -.pi / 2)
        case .right:
            transform = transform.translatedBy(x: 0, y: srcWidth).rotated(by: -.pi / 2)
        case .rightMirrored:
            transform = transform.translatedBy(x: 0, y: 0)
                .scaledBy(x: -1, y: 1)
                .rotated(by: .pi / 2)
        case .left:
            transform = transform.translatedBy(x: srcHeight, y: 0).rotated(by: .pi / 2)
        }
        context.concatenate(transform)
        context.draw(image, in: CGRect(x: 0, y: 0, width: srcWidth, height: srcHeight))
        return context.makeImage() ?? image
    }
}

@MainActor
private final class TerminalPreviewClipboardCoordinator {
    static let shared = TerminalPreviewClipboardCoordinator()

    private struct ActiveCopy {
        let requestID: UUID
        let task: Task<Bool, Never>
    }

    private var activeCopies: [NSPasteboard.Name: ActiveCopy] = [:]

    func startCopy(
        from url: URL,
        pasteboard: NSPasteboard,
        prepareImage: @escaping @Sendable (Data) async -> TerminalPreviewImageClipboard
            .PreparedImage?,
        onCopied: @escaping @MainActor () -> Void
    ) -> Task<Bool, Never>? {
        // Keep an open descriptor so an immediate Cmd-W that unlinks the cache
        // file cannot prevent the background copy from finishing.
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }

        let key = pasteboard.name
        activeCopies[key]?.task.cancel()
        let expectedChangeCount = pasteboard.changeCount
        let requestID = UUID()

        let task = Task<Bool, Never> { @MainActor [weak self] in
            let prepared = await Task.detached(priority: .userInitiated) {
                defer { try? handle.close() }
                guard !Task.isCancelled,
                      let data = try? handle.readToEnd(),
                      !Task.isCancelled
                else { return TerminalPreviewImageClipboard.PreparedImage?.none }
                return await prepareImage(data)
            }.value

            guard let self else { return false }
            defer {
                if activeCopies[key]?.requestID == requestID {
                    activeCopies[key] = nil
                }
            }
            guard !Task.isCancelled,
                  activeCopies[key]?.requestID == requestID,
                  let prepared,
                  pasteboard.changeCount == expectedChangeCount
            else { return false }

            let wrote = TerminalPreviewImageClipboard.write(prepared, to: pasteboard)
            if wrote {
                onCopied()
            }
            return wrote
        }
        activeCopies[key] = ActiveCopy(requestID: requestID, task: task)
        return task
    }
}

/// A window that shows a spinner while the copy arrives, then the file in
/// Quick Look, or why it could not be shown.
@MainActor
final class TerminalFilePreviewWindowController:
    NSWindowController,
    NSWindowDelegate,
    NSToolbarDelegate,
    NSUserInterfaceValidations {
    private static let toolbarIdentifier = NSToolbar.Identifier("TerminalFilePreviewToolbar")
    static let copyImageToolbarItemIdentifier = NSToolbarItem.Identifier(
        "TerminalFilePreviewCopyImage"
    )
    private static let copyImageSymbol = NSImage(
        systemSymbolName: "doc.on.doc",
        accessibilityDescription: "Copy Image"
    )
    private static let copiedImageSymbol = NSImage(
        systemSymbolName: "checkmark",
        accessibilityDescription: "Copied"
    )

    typealias PreviewViewFactory = @MainActor (NSRect, URL) -> (any TerminalFilePreviewContentView)?

    static func defaultPreviewView(
        frame: NSRect,
        url: URL
    ) -> (any TerminalFilePreviewContentView)? {
        guard let view = QLPreviewView(frame: frame, style: .normal) else {
            return nil
        }
        view.autostarts = true
        view.previewItem = url as NSURL
        return view
    }

    var onClose: (() -> Void)?
    private(set) var previewView: (any TerminalFilePreviewContentView)?
    private(set) var previewFileURL: URL?
    private(set) var canCopyImage = false
    private(set) var errorMessage: String?
    private let pasteboard: NSPasteboard
    private let prepareImage: @Sendable (Data) async -> TerminalPreviewImageClipboard.PreparedImage?
    private let makePreviewView: PreviewViewFactory
    private let container = NSView()
    private weak var copyToolbarItem: NSToolbarItem?
    private var lastCopyTask: Task<Bool, Never>?
    private var copyFeedbackTask: Task<Void, Never>?

    init(
        title: String,
        subtitle: String,
        pasteboard: NSPasteboard = .general,
        prepareImage: @escaping @Sendable (Data) async -> TerminalPreviewImageClipboard
            .PreparedImage? = { data in
                TerminalPreviewImageClipboard.prepareImage(from: data)
            },
        makePreviewView: @escaping PreviewViewFactory = TerminalFilePreviewWindowController
            .defaultPreviewView
    ) {
        self.pasteboard = pasteboard
        self.prepareImage = prepareImage
        self.makePreviewView = makePreviewView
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
        let toolbar = NSToolbar(identifier: Self.toolbarIdentifier)
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        window.toolbar = toolbar
        window.toolbarStyle = .unified
        window.delegate = self
        window.center()
        showLoading()
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    func showFile(_ url: URL) {
        guard let view = makePreviewView(container.bounds, url) else {
            showError("Quick Look cannot show this file.")
            return
        }
        errorMessage = nil
        previewFileURL = url
        updateCopyImageAvailability(TerminalPreviewImageClipboard.canCopyImage(at: url))
        replaceContent(with: view)
        previewView = view
    }

    func showError(_ message: String) {
        let label = NSTextField(wrappingLabelWithString: message)
        label.alignment = .center
        label.textColor = .secondaryLabelColor
        label.setAccessibilityIdentifier("TerminalFilePreviewError")
        errorMessage = message
        previewFileURL = nil
        updateCopyImageAvailability(false)
        replaceContent(with: label, centered: true)
    }

    @objc func copy(_ sender: Any?) {
        copyImage(sender)
    }

    @objc func copyImage(_: Any?) {
        _ = startCopyImage()
    }

    @discardableResult
    func copyImageToPasteboard() async -> Bool {
        guard let task = startCopyImage() else { return false }
        return await task.value
    }

    func waitForPendingCopy() async {
        _ = await lastCopyTask?.value
    }

    @discardableResult
    private func startCopyImage() -> Task<Bool, Never>? {
        guard canCopyImage, let url = previewFileURL else { return nil }
        let task = TerminalPreviewClipboardCoordinator.shared.startCopy(
            from: url,
            pasteboard: pasteboard,
            prepareImage: prepareImage,
            onCopied: { [weak self] in
                guard let self, previewFileURL == url else { return }
                showCopiedFeedback()
            }
        )
        lastCopyTask = task
        return task
    }

    func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
        if item.action == #selector(NSText.copy(_:)) || item.action == #selector(copyImage(_:)) {
            return canCopyImage
        }
        return true
    }

    func toolbarDefaultItemIdentifiers(_: NSToolbar) -> [NSToolbarItem.Identifier] {
        canCopyImage
            ? [.flexibleSpace, Self.copyImageToolbarItemIdentifier]
            : [.flexibleSpace]
    }

    func toolbarAllowedItemIdentifiers(_: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.flexibleSpace, Self.copyImageToolbarItemIdentifier]
    }

    func toolbar(
        _: NSToolbar,
        itemForItemIdentifier itemIdentifier: NSToolbarItem.Identifier,
        willBeInsertedIntoToolbar _: Bool
    ) -> NSToolbarItem? {
        guard itemIdentifier == Self.copyImageToolbarItemIdentifier else { return nil }
        let item = NSToolbarItem(itemIdentifier: itemIdentifier)
        item.label = "Copy Image"
        item.paletteLabel = "Copy Image"
        item.toolTip = "Copy Image (⌘C)"
        item.image = Self.copyImageSymbol
        item.isBordered = true
        item.target = self
        item.action = #selector(copyImage(_:))
        copyToolbarItem = item
        return item
    }

    private func updateCopyImageAvailability(_ available: Bool) {
        copyFeedbackTask?.cancel()
        copyFeedbackTask = nil
        canCopyImage = available
        copyToolbarItem?.image = Self.copyImageSymbol
        guard let toolbar = window?.toolbar else { return }
        let existingIndex = toolbar.items.firstIndex {
            $0.itemIdentifier == Self.copyImageToolbarItemIdentifier
        }
        if available, existingIndex == nil {
            toolbar.insertItem(
                withItemIdentifier: Self.copyImageToolbarItemIdentifier,
                at: toolbar.items.count
            )
        } else if !available, let index = existingIndex {
            toolbar.removeItem(at: index)
        }
        toolbar.validateVisibleItems()
    }

    private func showCopiedFeedback() {
        copyFeedbackTask?.cancel()
        copyToolbarItem?.image = Self.copiedImageSymbol
        copyFeedbackTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(1500))
            guard !Task.isCancelled, let self else { return }
            copyToolbarItem?.image = Self.copyImageSymbol
            copyFeedbackTask = nil
        }
    }

    private func showLoading() {
        let spinner = NSProgressIndicator()
        spinner.style = .spinning
        spinner.controlSize = .regular
        spinner.startAnimation(nil)
        spinner.setAccessibilityLabel("Loading")
        previewFileURL = nil
        updateCopyImageAvailability(false)
        replaceContent(with: spinner, centered: true)
    }

    private func replaceContent(with view: NSView, centered: Bool = false) {
        previewView?.closePreview()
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
        copyFeedbackTask?.cancel()
        copyFeedbackTask = nil
        previewFileURL = nil
        canCopyImage = false
        previewView?.closePreview()
        previewView = nil
        let onClose = onClose
        self.onClose = nil
        onClose?()
    }
}
