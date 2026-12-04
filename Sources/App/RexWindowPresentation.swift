import AppKit
@preconcurrency import Combine
import Foundation
import GhosthubBackendTerminal
import GhosthubTerminal
import GhosthubTerminalSupport
import GhosthubTransport
import GhosthubWorkspace

/// A shell in a new Rex window, in a new session unless `sessionID` names
/// one. `label` names the new session, or the window in `sessionID`.
struct RexWindowRequest: Equatable, Sendable {
    var label: String?
    var sessionID: String?
    var cwd: String?
}

/// Shows one Rex session (its window tabs and the active window's panes)
/// through `kwt rex control --session`, attaching only the active window's
/// panes with `kwt rex attach --session SESSION_ID BLOCK_ID`. Rex owns the
/// session, windows, and layout; changes show once Rex reports them.
///
/// It also shows a Herdr desktop tab, through `HerdrTabChannel`, with each
/// pane attached by `herdr-core attach`. The Herdr desktop app owns that
/// layout, so it stays single-tab and read-only, without a Rex tab strip.
@MainActor
final class RexWindowPresentation: ObservableObject {
    /// One window entry for a Rex session's tab strip.
    struct WindowTab: Identifiable, Equatable, Sendable {
        let id: String
        let title: String
        let rawLabel: String
        let isActive: Bool
    }

    /// For Rex, `address` is the session ID (`session:...`); for Herdr Core,
    /// `address` is the desktop tab's `tab:` address.
    let selection: WorkspaceBackendTerminalSelection
    let container: TerminalSplitContainerView
    @Published private(set) var hasReceivedView = false
    private(set) var sessionID: String?
    @Published private(set) var activeWindowID: String?
    @Published private(set) var windows: [WindowTab] = []
    @Published private(set) var tree: TerminalSplitTree?
    private(set) var paneHandles: [String: BorrowedBackendTerminalHandle] = [:]
    private(set) var paneStatuses: [String: [String: RexProgramStatus]]?
    private(set) var isStopped = false

    /// The session (for Rex) or tab (for Herdr Core) is gone.
    var onWindowClosed: (() -> Void)?
    /// kwt rex control stopped without the session ending.
    var onChannelFailed: ((String) -> Void)?
    /// The user asked to close a pane. The caller confirms, then calls
    /// `closePane`.
    var onCloseRequested: ((String) -> Void)?
    /// The windows, panes, names, statuses, or focus changed.
    var onChange: (() -> Void)?

    private let host: CommandHost
    private let validated: SSHConnectionArgumentsSnapshot
    private let channel: any RexControlChannelling
    private let coordinator: NativeBackendTerminalCoordinator
    /// The SSH session that carries `kwt rex control`, if the host is remote.
    private let sshConnection: KwtSSHConnection?
    private var paneNames: [String: String] = [:]
    private var windowLabel = ""
    private var sessionLabel = ""
    private var paneDirectories: [String: String] = [:]
    private var paneStates: [String: ConnectionState] = [:]
    private var paneContents: [String: TerminalSurfaceView] = [:]
    private var keyboardSuspended = false
    /// The pane the user last chose, until Rex shows the session at or
    /// after the revision its focus request produced. Views and replies
    /// arrive in no fixed order, so an older view must not move keyboard
    /// focus back to an earlier choice.
    private var requestedFocus: String?
    private var focusRequestCount = 0
    private var windowGeneration = 0
    private var requestedFocusRevision: Int?
    /// The revision of the last view from Rex.
    private var viewRevision: Int?
    /// Panes waiting to attach again after a lost connection.
    private var reconnectTasks: [String: Task<Void, Never>] = [:]
    private var reconnectAttempts: [String: Int] = [:]
    private var isReconnectSuspended = false
    private var suspendedReconnectPaneIDs: Set<String> = []
    private let waitForReconnect: @MainActor (Int) async throws -> Void

    init(
        selection: WorkspaceBackendTerminalSelection,
        host: CommandHost,
        validated: SSHConnectionArgumentsSnapshot,
        channel: any RexControlChannelling,
        coordinator: NativeBackendTerminalCoordinator,
        sshConnection: KwtSSHConnection? = nil,
        container: TerminalSplitContainerView = TerminalSplitContainerView(),
        waitForReconnect: @escaping @MainActor (Int) async throws -> Void = { attempt in
            try await Task.sleep(for: .seconds(min(30, 1 << min(attempt, 5))))
        }
    ) {
        self.selection = selection
        self.host = host
        self.validated = validated
        self.channel = channel
        self.coordinator = coordinator
        self.sshConnection = sshConnection
        self.container = container
        self.waitForReconnect = waitForReconnect
        if selection.kind == .rex, RexInventory.isSessionID(selection.address) {
            sessionID = selection.address
        }
        container.isLayoutEditable = selection.kind == .rex
        channel.onView = { [weak self] view in self?.show(view) }
        channel.onExit = { [weak self] exit in self?.channelExited(exit) }
        coordinator.onStateChanged = { [weak self] handle, state in
            self?.paneStateChanged(handle, state)
        }
        coordinator.onSurfaceReady = { [weak self] handle in
            self?.paneReady(handle)
        }
        container.onResizeCommitted = { [weak self] divider, ratio in
            self?.resize(divider, to: ratio)
        }
        container.onLayerBoundsCommitted = { [weak self] layerID, bounds in
            self?.moveLayer(layerID, to: bounds)
        }
        container.onPaneDropped = { [weak self] blockID, drop in
            self?.dropPane(blockID, on: drop)
        }
        container.onLayerRestored = { [weak self] layerID in
            self?.showLayer(layerID)
        }
        container.onPaneClicked = { [weak self] blockID in
            self?.paneFocused(blockID)
        }
        container.onHeaderAction = { [weak self] blockID, action in
            self?.headerAction(action, blockID: blockID)
        }
        container.onPaneReconnect = { [weak self] blockID in
            self?.reconnectPane(blockID)
        }
    }

    /// True when this presentation owns a Rex session (supports window tabs
    /// and session/window actions), false for read-only Herdr desktop tabs.
    var isRexSession: Bool { selection.kind == .rex }

    /// Whether the user can split, close, float, resize, or move panes in the
    /// currently shown window. False for Herdr Core and for windowless Rex sessions.
    var isLayoutEditable: Bool { selection.kind == .rex && tree != nil }

    /// Whether pane layout tree is currently shown.
    var hasPaneLayout: Bool { tree != nil }

    /// The pane that has, or is about to get, focus: the user's latest
    /// choice, else the one Rex reports.
    var focusedPaneID: String? { requestedFocus ?? tree?.focusedPaneID }

    /// The tree as shown, with the user's latest focus choice.
    private var shownTree: TerminalSplitTree? {
        guard var tree else { return nil }
        tree.focusedPaneID = focusedPaneID
        return tree
    }

    /// True when one of the shown window's panes takes the keystrokes.
    var hasKeyboardFocus: Bool {
        paneHandles.values.contains { coordinator.hasKeyboardFocus(handle: $0) }
    }

    /// The sidebar row as this live view has it, which can be newer than the
    /// last inventory listing. Available for Rex even when the session has 0 windows.
    var row: BackendTerminalSummary? {
        guard hasReceivedView else { return nil }
        if selection.kind == .herdrCore {
            guard let tree else { return nil }
            return HerdrCoreInventory.tabRow(
                address: selection.address, name: windowLabel, spaceName: sessionLabel,
                paneCount: tree.paneIDs.count
            )
        }
        return RexInventory.sessionRow(
            sessionID: sessionID ?? selection.address,
            sessionLabel: sessionLabel,
            windowIDs: windows.map(\.id),
            statusesByBlock: paneStatuses
        )
    }

    /// A window in this Rex session, starting in the focused pane's directory
    /// if any. Works on both populated and empty Rex sessions once a view has arrived.
    var newWindowRequest: RexWindowRequest? {
        guard selection.kind == .rex, hasReceivedView, let sessionID else { return nil }
        return RexWindowRequest(
            sessionID: sessionID,
            cwd: focusedPaneID.flatMap { paneDirectories[$0] }
        )
    }

    func title(ofPane blockID: String) -> String {
        paneNames[blockID] ?? blockID
    }

    // MARK: Window and session requests

    func focusWindow(_ windowID: String) {
        guard isRexSession, RexInventory.isWindowID(windowID), windowID != activeWindowID else {
            return
        }
        request("session.focus_window", ["window_id": windowID])
    }

    func focusNextWindow() {
        guard isRexSession, windows.count > 1 else { return }
        request("session.focus_next_window", ["wrap": true])
    }

    func focusPreviousWindow() {
        guard isRexSession, windows.count > 1 else { return }
        request("session.focus_previous_window", ["wrap": true])
    }

    /// Opens a shell in a new window of this Rex session via the open control
    /// channel. Works for both populated and windowless Rex sessions.
    func newWindow() {
        guard isRexSession, hasReceivedView else { return }
        request("session.new_window", [
            "focus": true,
            "layout": ["block": shell(startingBeside: focusedPaneID)],
        ])
    }

    /// Renames one Rex window on the open control channel and awaits Rex's reply.
    func renameWindow(_ windowID: String, to label: String) async throws {
        guard isRexSession, !isStopped, RexInventory.isWindowID(windowID) else {
            throw CancellationError()
        }
        _ = try await channel.send(
            method: "session.set_window_label",
            params: ["window_id": windowID, "label": label]
        )
    }

    /// Closes one Rex window by explicit ID. The caller has confirmed.
    func closeWindow(_ windowID: String) {
        guard isRexSession, RexInventory.isWindowID(windowID) else { return }
        request("session.close_window", ["window_id": windowID])
    }

    /// Renames this Rex session on the open control channel and awaits Rex's reply.
    func renameSession(to label: String) async throws {
        guard isRexSession, !isStopped else {
            throw CancellationError()
        }
        _ = try await channel.send(
            method: "session.set_label",
            params: ["label": label]
        )
    }

    // MARK: Pane requests

    /// Splits the focused pane, as ⌘D and ⇧⌘D do in Rex.app. The new
    /// shell starts in the anchor pane's directory.
    func split(_ direction: TerminalPaneSplitShortcut, from blockID: String? = nil) {
        guard isLayoutEditable, let anchor = blockID ?? focusedPaneID else { return }
        request("session.new_split", [
            "anchor_id": anchor,
            "direction": direction == .right ? "horizontal" : "vertical",
            "side": "after",
            "focus": true,
            "layout": ["block": shell(startingBeside: anchor)],
        ])
    }

    /// A new shell block that starts in the pane's directory.
    private func shell(startingBeside blockID: String?) -> [String: any Sendable] {
        var shell: [String: any Sendable] = ["flavor": "com.superlogical.terminal.shell"]
        if let cwd = blockID.flatMap({ paneDirectories[$0] }) {
            shell["options"] = ["cwd": cwd]
        }
        return shell
    }

    /// Moves focus within the currently shown window.
    @discardableResult
    func moveFocus(_ move: TerminalSplitFocusMove) -> Bool {
        guard let tree = shownTree,
              let target = TerminalSplitLayout.pane(
                  move, from: tree, in: container.bounds, metrics: container.metrics
              )
        else { return false }
        paneFocused(target)
        return true
    }

    /// Opens a shell in a new floating window over the active Rex window, in
    /// the focused pane's directory.
    func newFloatingPane() {
        guard isLayoutEditable, let windowID = activeWindowID else { return }
        request("session.new_layer", [
            "window_id": windowID,
            "bounds": Self.boundsValue(newFloatingBounds()),
            "focus": true,
            "layout": ["block": shell(startingBeside: focusedPaneID)],
        ])
    }

    /// Moves a tiled pane into a floating window, or a floating one back
    /// into the tiled layout, as Rex.app's Float Pane does.
    func toggleFloating(_ blockID: String? = nil) {
        guard isLayoutEditable, let tree, let block = blockID ?? focusedPaneID else { return }
        if tree.floatingLayer(holding: block) == nil {
            request("session.float_block", [
                "block_id": block,
                "bounds": Self.boundsValue(newFloatingBounds()),
            ])
        } else if let anchor = tilingAnchor(for: block) {
            request("session.move_block", [
                "block_id": block,
                "anchor_block_id": anchor,
                "direction": "horizontal",
                "side": "after",
            ])
        }
    }

    /// Moves a pane dragged by its header beside the pane it was dropped
    /// on, or trades their places when dropped in that pane's middle.
    func dropPane(_ blockID: String, on drop: TerminalSplitPaneDrop) {
        guard isLayoutEditable else { return }
        let zone = drop.zone
        guard zone != .center else {
            request("session.swap_blocks", ["block_id": blockID, "other_block_id": drop.paneID])
            return
        }
        request("session.move_block", [
            "block_id": blockID,
            "anchor_block_id": drop.paneID,
            "direction": zone == .left || zone == .right ? "horizontal" : "vertical",
            "side": zone == .left || zone == .top ? "before" : "after",
        ])
    }

    /// True when the focused pane floats and Rex would let its window be
    /// minimized.
    var canMinimizeFocusedFloatingWindow: Bool {
        guard let tree, let focused = focusedPaneID else { return false }
        return TerminalSplitContainerView.actions(for: focused, in: tree).contains(.minimize)
    }

    /// Hides the floating window that holds the pane. Its panes keep
    /// running, and its capsule shows it again.
    func minimizeFloatingWindow(_ blockID: String? = nil) {
        guard isLayoutEditable,
              let block = blockID ?? focusedPaneID,
              let layer = tree?.floatingLayer(holding: block)
        else { return }
        request("session.set_layer_state", ["layer_id": layer.id, "state": "minimized"])
    }

    func toggleZoom(_ blockID: String? = nil) {
        guard let block = blockID ?? focusedPaneID else { return }
        request("session.zoom_block", ["block_id": block])
    }

    /// Ends the pane's program. The caller has confirmed.
    func closePane(_ blockID: String) {
        guard isLayoutEditable else { return }
        request("block.close", ["block_id": blockID])
    }

    /// A pane's terminal was clicked. Its floating window comes to the
    /// front even when the pane already has focus, since another Rex app
    /// may have raised a different window.
    func panePressed(_ blockID: String) {
        raiseLayer(holding: blockID)
    }

    /// A pane took keyboard focus or its header was clicked.
    func paneFocused(_ blockID: String) {
        guard paneHandles[blockID] != nil else { return }
        raiseLayer(holding: blockID)
        guard blockID != focusedPaneID else {
            // Already chosen, but another control may hold the keyboard.
            requestKeyboardFocus()
            return
        }
        requestedFocus = blockID
        requestedFocusRevision = nil
        focusRequestCount += 1
        let serial = focusRequestCount
        let originWindowID = activeWindowID
        let originWindowGeneration = windowGeneration
        render()
        requestKeyboardFocus()
        request(
            "session.focus_block", ["block_id": blockID],
            beforeSend: { [weak self] in
                guard let self else { return false }
                return windowGeneration == originWindowGeneration
                    && activeWindowID == originWindowID
                    && paneHandles[blockID] != nil
            },
            onFailure: { [weak self] in
                guard let self, focusRequestCount == serial else { return }
                updateFocus { $0.requestedFocus = nil }
            },
            onSuccess: { [weak self] revision in
                guard let self, focusRequestCount == serial else { return }
                // Rex always reports one; without it, Rex's focus is current.
                updateFocus {
                    $0.requestedFocusRevision = revision ?? 0
                    $0.settleRequestedFocus()
                }
            }
        )
    }

    private func updateFocus(_ change: (RexWindowPresentation) -> Void) {
        let previousFocus = focusedPaneID
        change(self)
        if focusedPaneID != previousFocus {
            render()
            requestKeyboardFocus()
        }
    }

    /// Hands focus back to Rex once its view includes the latest request.
    private func settleRequestedFocus() {
        guard let revision = requestedFocusRevision, let viewRevision,
              viewRevision >= revision
        else { return }
        requestedFocus = nil
        requestedFocusRevision = nil
    }

    /// Keeps the panes on screen but stops them taking keystrokes, such as
    /// while Ghosthub checks a session that may replace this window.
    func setKeyboardInteractionSuspended(_ suspended: Bool) {
        keyboardSuspended = suspended
        for handle in paneHandles.values {
            coordinator.setKeyboardInteractionSuspended(suspended, handle: handle)
        }
    }

    func requestKeyboardFocus() {
        guard !keyboardSuspended, let focused = focusedPaneID,
              let handle = paneHandles[focused]
        else { return }
        coordinator.requestKeyboardFocus(handle: handle)
    }

    /// Suspends automatic, manual, in-flight, and layout-driven pane
    /// attachments while a cross-window session kill fence is active; resumes
    /// eligible panes if the kill fails and lifts the fence.
    func setReconnectSuspended(_ suspended: Bool) {
        if suspended {
            guard !isReconnectSuspended else { return }
            isReconnectSuspended = true
            for (blockID, task) in reconnectTasks {
                task.cancel()
                suspendedReconnectPaneIDs.insert(blockID)
            }
            reconnectTasks.removeAll()
            var connectingHandles: [BorrowedBackendTerminalHandle] = []
            for (blockID, state) in paneStates {
                switch state {
                case .connecting, .reconnecting:
                    if let handle = paneHandles.removeValue(forKey: blockID) {
                        connectingHandles.append(handle)
                    }
                    paneStates[blockID] = .disconnected(reason: nil)
                    paneContents[blockID] = nil
                    suspendedReconnectPaneIDs.insert(blockID)
                case .disconnected:
                    if let handle = paneHandles[blockID],
                       coordinator.reconnectsAutomatically(handle) {
                        suspendedReconnectPaneIDs.insert(blockID)
                    }
                case .connected:
                    break
                }
            }
            for handle in connectingHandles {
                coordinator.detach(handle.selection)
            }
            render()
            return
        }
        guard isReconnectSuspended else { return }
        isReconnectSuspended = false
        let pending = suspendedReconnectPaneIDs
        suspendedReconnectPaneIDs.removeAll()
        if !isStopped {
            for blockID in pending
                where tree?.paneIDs.contains(blockID) == true {
                if paneHandles[blockID] == nil {
                    attach(blockID)
                } else if case .disconnected = paneStates[blockID],
                          let handle = paneHandles[blockID],
                          coordinator.reconnectsAutomatically(handle) {
                    scheduleReconnect(blockID)
                }
            }
        }
        render()
    }

    /// Closes the view. The panes keep running in Rex.
    func stop() {
        guard !isStopped else { return }
        isStopped = true
        focusRequestCount += 1
        windowGeneration += 1
        requestedFocus = nil
        requestedFocusRevision = nil
        channel.stop()
        reconnectTasks.values.forEach { $0.cancel() }
        reconnectTasks.removeAll()
        suspendedReconnectPaneIDs.removeAll()
        let handles = Array(paneHandles.values)
        paneHandles.removeAll()
        paneStates.removeAll()
        paneContents.removeAll()
        reconnectAttempts.removeAll()
        for handle in handles {
            coordinator.detach(handle.selection)
        }
        // The cards hold the terminal views; dropping them ends each pane's
        // attach client.
        container.apply(tree: nil, panes: [])
        let connection = sshConnection
        Task { try? await connection?.release() }
    }

    /// Stops the view and waits for its terminals and connections to close,
    /// as the scene does when it shuts down.
    func shutdown() async {
        let surfaces = Array(paneContents.values)
        stop()
        for surface in surfaces {
            await surface.shutdown()
        }
        await coordinator.shutdown()
        try? await sshConnection?.release()
    }

    // MARK: Views from Rex

    private func show(_ view: RexControlView) {
        guard !isStopped else { return }
        sessionID = view.sessionID
        if selection.kind == .herdrCore {
            showHerdrTab(view)
            return
        }
        showRexSession(view)
    }

    private func showHerdrTab(_ view: RexControlView) {
        guard let window = view.windows.first(where: { $0.id == selection.address }),
              let newTree = window.tree
        else {
            stop()
            onWindowClosed?()
            return
        }
        if !hasReceivedView {
            hasReceivedView = true
        }
        if activeWindowID != window.id {
            activeWindowID = window.id
        }
        let previousFocus = focusedPaneID
        if tree != newTree {
            tree = newTree
        }
        viewRevision = view.revision
        paneNames = view.paneNames
        windowLabel = window.label
        sessionLabel = view.sessionLabel
        paneDirectories = view.paneDirectories
        reconcileActiveWindowPanes(newTree, windowChanged: false, previousFocus: previousFocus)
        onChange?()
    }

    private func showRexSession(_ view: RexControlView) {
        if !hasReceivedView {
            hasReceivedView = true
        }
        sessionLabel = view.sessionLabel
        paneNames = view.paneNames
        paneDirectories = view.paneDirectories
        paneStatuses = view.paneStatuses
        viewRevision = view.revision

        let activeWindow = view.activeWindowID.flatMap { activeID in
            view.windows.first { $0.id == activeID }
        } ?? view.windows.first
        let nextActiveWindowID = activeWindow?.id

        let nextWindows = view.windows.map { window in
            let focusedName = window.focusedBlockID.flatMap { view.paneNames[$0] }
            let title = RexInventory.tabDisplayName(
                windowLabel: window.label,
                focusedPaneNames: [focusedName]
            )
            return WindowTab(
                id: window.id,
                title: title,
                rawLabel: window.label,
                isActive: window.id == nextActiveWindowID
            )
        }
        if windows != nextWindows {
            windows = nextWindows
        }

        let previousFocus = focusedPaneID
        let windowChanged = nextActiveWindowID != activeWindowID
        if windowChanged {
            // Invalidate any queued or in-flight focus requests and drop all
            // leaving pane handles before detaching old surfaces so no late
            // focus callback or paneReady can send a stale focus_block back to Rex.
            focusRequestCount += 1
            windowGeneration += 1
            requestedFocus = nil
            requestedFocusRevision = nil
            let leavingHandles = Array(paneHandles.values)
            paneHandles.removeAll()
            paneStates.removeAll()
            paneContents.removeAll()
            reconnectTasks.values.forEach { $0.cancel() }
            reconnectTasks.removeAll()
            reconnectAttempts.removeAll()
            suspendedReconnectPaneIDs.removeAll()
            for handle in leavingHandles {
                coordinator.detach(handle.selection)
            }
        }

        if activeWindowID != nextActiveWindowID {
            activeWindowID = nextActiveWindowID
        }
        windowLabel = activeWindow?.label ?? ""

        guard let newTree = activeWindow?.tree else {
            if tree != nil {
                tree = nil
            }
            // Keep the session view open in its empty state (offering New Rex Window).
            if !windowChanged, !paneHandles.isEmpty {
                let leavingHandles = Array(paneHandles.values)
                paneHandles.removeAll()
                paneStates.removeAll()
                paneContents.removeAll()
                reconnectTasks.values.forEach { $0.cancel() }
                reconnectTasks.removeAll()
                reconnectAttempts.removeAll()
                suspendedReconnectPaneIDs.removeAll()
                for handle in leavingHandles {
                    coordinator.detach(handle.selection)
                }
            }
            container.apply(tree: nil, panes: [])
            onChange?()
            return
        }

        if tree != newTree {
            tree = newTree
        }
        reconcileActiveWindowPanes(
            newTree,
            windowChanged: windowChanged,
            previousFocus: previousFocus
        )
        onChange?()
    }

    private func reconcileActiveWindowPanes(
        _ newTree: TerminalSplitTree,
        windowChanged: Bool,
        previousFocus: String?
    ) {
        let blockIDs = Set(newTree.paneIDs)
        if let requested = requestedFocus, !blockIDs.contains(requested) {
            requestedFocus = nil
            requestedFocusRevision = nil
        }
        settleRequestedFocus()
        let removedEntries = paneHandles.filter { !blockIDs.contains($0.key) }
        for (blockID, _) in removedEntries {
            paneHandles[blockID] = nil
            paneStates[blockID] = nil
            paneContents[blockID] = nil
            reconnectTasks.removeValue(forKey: blockID)?.cancel()
            reconnectAttempts[blockID] = nil
            suspendedReconnectPaneIDs.remove(blockID)
        }
        for (_, handle) in removedEntries {
            coordinator.detach(handle.selection)
        }
        for blockID in newTree.paneIDs where paneHandles[blockID] == nil {
            attach(blockID)
        }
        render()
        if windowChanged || focusedPaneID != previousFocus {
            requestKeyboardFocus()
        }
    }

    private func attach(_ blockID: String) {
        if isReconnectSuspended {
            paneStates[blockID] = .disconnected(reason: nil)
            suspendedReconnectPaneIDs.insert(blockID)
            return
        }
        let handle = coordinator.attach(
            WorkspaceBackendTerminalSelection(
                hostID: selection.hostID, kind: selection.kind, address: blockID
            ),
            host: host,
            validated: validated,
            rexSessionID: selection.kind == .rex ? sessionID : nil
        )
        paneHandles[blockID] = handle
        paneStates[blockID] = .connecting
        if keyboardSuspended {
            coordinator.setKeyboardInteractionSuspended(true, handle: handle)
        }
    }

    private func render() {
        guard let tree = shownTree else { return }
        // Only the focused pane may take keyboard focus as it appears or
        // its window becomes key; any other would report itself to Rex.
        for (blockID, handle) in paneHandles {
            coordinator.setAutoFocusSuppressed(blockID != tree.focusedPaneID, handle: handle)
        }
        container.apply(tree: tree, panes: tree.paneIDs.map { blockID in
            var pane = TerminalSplitContainerView.Pane(
                id: blockID, title: title(ofPane: blockID), content: paneContents[blockID]
            )
            if case let .disconnected(reason) = paneStates[blockID] {
                if reconnectTasks[blockID] != nil {
                    pane.overlayMessage = "Reconnecting…"
                } else {
                    pane.overlayMessage = reason ?? "This pane is no longer attached."
                    pane.offersReconnect = !isReconnectSuspended
                }
            }
            return pane
        })
    }

    // MARK: Pane attachments

    private func paneReady(_ handle: BorrowedBackendTerminalHandle) {
        guard let blockID = blockID(of: handle) else { return }
        if let surface = coordinator.surface(handle: handle) {
            if isLayoutEditable {
                surface.paneSplitShortcutHandler = { [weak self] direction in
                    self?.split(direction, from: blockID)
                }
            }
            surface.registerPaneFocusObserver(
                id: UUID(),
                onFocusChange: { [weak self] focused in
                    if focused {
                        self?.paneFocused(blockID)
                    }
                },
                onPrimaryInteraction: { [weak self] in
                    self?.panePressed(blockID)
                }
            )
            paneContents[blockID] = surface
        }
        render()
        if blockID == focusedPaneID, !keyboardSuspended {
            coordinator.requestKeyboardFocus(handle: handle)
        }
    }

    private func paneStateChanged(
        _ handle: BorrowedBackendTerminalHandle,
        _ state: ConnectionState
    ) {
        guard let blockID = blockID(of: handle) else { return }
        paneStates[blockID] = state
        switch state {
        case .connected:
            reconnectAttempts[blockID] = nil
            suspendedReconnectPaneIDs.remove(blockID)
        case .disconnected:
            paneContents[blockID] = nil
            if coordinator.reconnectsAutomatically(handle) {
                if isReconnectSuspended {
                    suspendedReconnectPaneIDs.insert(blockID)
                } else {
                    scheduleReconnect(blockID)
                }
            }
        default:
            break
        }
        render()
    }

    /// Attaches a pane again after a delay that grows with each attempt.
    private func scheduleReconnect(_ blockID: String) {
        guard !isReconnectSuspended else {
            suspendedReconnectPaneIDs.insert(blockID)
            return
        }
        let attempt = reconnectAttempts[blockID, default: 0]
        reconnectAttempts[blockID] = attempt + 1
        let waitForReconnect = waitForReconnect
        reconnectTasks[blockID]?.cancel()
        reconnectTasks[blockID] = Task { [weak self] in
            try? await waitForReconnect(attempt)
            guard !Task.isCancelled else { return }
            self?.reconnectPane(blockID)
        }
    }

    /// Replaces a pane's lost attachment with a new one. Rex still has the
    /// pane, so its program and screen are as it left them.
    func reconnectPane(_ blockID: String) {
        reconnectTasks.removeValue(forKey: blockID)?.cancel()
        guard !isStopped, !isReconnectSuspended, tree?.paneIDs.contains(blockID) == true,
              let old = paneHandles[blockID]
        else { return }
        paneHandles[blockID] = nil
        paneContents[blockID] = nil
        coordinator.detach(old.selection)
        attach(blockID)
        render()
    }

    private func blockID(of handle: BorrowedBackendTerminalHandle) -> String? {
        let blockID = handle.selection.address
        return paneHandles[blockID] == handle ? blockID : nil
    }

    // MARK: Helpers

    private func headerAction(_ action: TerminalSplitHeaderAction, blockID: String) {
        switch action {
        case .splitRight: split(.right, from: blockID)
        case .splitDown: split(.down, from: blockID)
        case .float, .tile: toggleFloating(blockID)
        case .minimize: minimizeFloatingWindow(blockID)
        case .zoom: toggleZoom(blockID)
        case .close: onCloseRequested?(blockID)
        }
    }

    /// Brings the floating window that holds the pane to the front.
    private func raiseLayer(holding blockID: String) {
        guard let tree, let layer = tree.floatingLayer(holding: blockID),
              tree.floatingLayers.last(where: { !$0.isMinimized })?.id != layer.id
        else { return }
        request("session.raise_layer", ["layer_id": layer.id])
    }

    private func moveLayer(_ layerID: String, to bounds: CGRect) {
        request("session.resize_layer", [
            "layer_id": layerID, "bounds": Self.boundsValue(bounds),
        ], onFailure: { [weak self] in
            self?.container.discardCommittedBounds(layerID: layerID)
        })
    }

    private func showLayer(_ layerID: String) {
        request("session.set_layer_state", [
            "layer_id": layerID, "state": "normal", "focus": true,
        ])
    }

    /// Where a new floating window goes: the middle of the window, a
    /// little lower and to the right for each one already shown, so none
    /// hides another exactly.
    private func newFloatingBounds() -> CGRect {
        let shown = tree?.floatingLayers.count { !$0.isMinimized } ?? 0
        let step = 0.03 * Double(shown % 5)
        return CGRect(x: 0.2 + step, y: 0.15 + step, width: 0.6, height: 0.6)
    }

    /// The tiled pane a floating pane returns beside: the one under the
    /// middle of its floating window, else the first.
    private func tilingAnchor(for blockID: String) -> String? {
        guard let tree, let root = tree.root else { return nil }
        let tiled = root.paneIDs
        let layout = TerminalSplitLayout.layout(
            tree, in: container.bounds, metrics: container.metrics, scale: 1
        )
        let layer = tree.floatingLayer(holding: blockID)
        if let frame = layout.floatingLayers.first(where: { $0.id == layer?.id })?.frame,
           let under = tiled.first(where: {
               layout.panes[$0]?.contains(CGPoint(x: frame.midX, y: frame.midY)) == true
           }) {
            return under
        }
        return tiled.first
    }

    private static func boundsValue(_ bounds: CGRect) -> [Double] {
        [bounds.minX, bounds.minY, bounds.width, bounds.height].map(Double.init)
    }

    private func resize(_ divider: TerminalSplitDivider, to ratio: Double) {
        request("session.resize_pane", [
            "before_block_id": divider.firstPaneID,
            "after_block_id": divider.secondPaneID,
            "direction": divider.axis == .horizontal ? "horizontal" : "vertical",
            "ratio": ratio,
        ], onFailure: { [weak self] in
            self?.container.discardCommittedRatio(splitID: divider.splitID)
        })
    }

    private func request(
        _ method: String,
        _ params: [String: any Sendable],
        beforeSend: (@MainActor () -> Bool)? = nil,
        onFailure: (@MainActor () -> Void)? = nil,
        onSuccess: (@MainActor (Int?) -> Void)? = nil
    ) {
        guard !isStopped else { return }
        let channel = channel
        Task { @MainActor [weak self] in
            guard let self, !isStopped, beforeSend?() ?? true else { return }
            do {
                let revision = try await channel.send(method: method, params: params)
                onSuccess?(revision)
            } catch is CancellationError {
                return
            } catch {
                AppLogger.shared.error(
                    "Rex \(method) failed: \(error)", context: "rex-window"
                )
                onFailure?()
            }
        }
    }

    private func channelExited(_ exit: RexControlChannelExit) {
        guard !isStopped else { return }
        stop()
        switch exit {
        case .ended:
            onWindowClosed?()
        case let .failed(message):
            onChannelFailed?(message)
        }
    }
}
