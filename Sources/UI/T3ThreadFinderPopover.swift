import GhosthubWorkspace
import SwiftUI

/// Compact cross-host T3 Code thread finder popover anchored to the sidebar
/// header. Combines instant client-side search across cached per-host shell
/// snapshots with debounced parallel `orchestration.searchThreads` queries.
public struct T3ThreadFinderPopover: View {
    public typealias ServerSearchHandler =
        @Sendable (_ query: String) async -> T3ServerSearchResult

    let catalogs: [T3ThreadFinderModel.HostCatalog]
    let watched: [WatchedT3Thread]
    let onOpen: (WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void
    let onOpenInNewWindow: (WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void
    let onSearchServers: ServerSearchHandler?
    let onNewThread: (() -> Void)?
    let onDismiss: () -> Void

    @State private var query = ""
    /// Ranked rows for the current catalogs, watchlist, query, and server
    /// hits. Ranking indexes and sorts every cached thread, so it runs only
    /// when one of those inputs changes, not when the highlight moves.
    @State private var items: [T3ThreadFinderItem] = []
    @State private var selectedItemID: String?
    @State private var serverHits: [T3ServerSearchHit] = []
    @State private var searchFailedHostNames: [String] = []
    @State private var isSearchingServers = false
    @State private var serverSearchTask: Task<Void, Never>?
    @FocusState private var isSearchFocused: Bool

    public init(
        catalogs: [T3ThreadFinderModel.HostCatalog],
        watched: [WatchedT3Thread],
        onOpen: @escaping (WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void,
        onOpenInNewWindow: @escaping (WorkspaceT3ThreadSelection, T3ThreadSummary) -> Void,
        onSearchServers: ServerSearchHandler? = nil,
        onNewThread: (() -> Void)? = nil,
        onDismiss: @escaping () -> Void
    ) {
        self.catalogs = catalogs
        self.watched = watched
        self.onOpen = onOpen
        self.onOpenInNewWindow = onOpenInNewWindow
        self.onSearchServers = onSearchServers
        self.onNewThread = onNewThread
        self.onDismiss = onDismiss
    }

    private func rerank() {
        items = T3ThreadFinderModel.items(
            catalogs: catalogs,
            watched: watched,
            query: query,
            serverHits: serverHits
        )
    }

    private var offlineHostNames: [String] {
        catalogs.filter { !$0.isOnline }.map(\.hostName)
    }

    public var body: some View {
        let currentItems = items
        let activeItems = currentItems.filter { $0.section == .active }
        let recentItems = currentItems.filter { $0.section == .recent }
        let matchItems = currentItems.filter { $0.section == .matches }
        let effectiveSelectedID = resolvedSelectedID(in: currentItems)

        VStack(spacing: 0) {
            searchBar
            Divider()
            if currentItems.isEmpty {
                emptyState
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 2) {
                            if !activeItems.isEmpty {
                                sectionHeader("Active & Needs Input")
                                ForEach(activeItems) { item in
                                    row(item, isSelected: item.id == effectiveSelectedID)
                                        .id(item.id)
                                }
                            }
                            if !recentItems.isEmpty {
                                sectionHeader("Recent")
                                ForEach(recentItems) { item in
                                    row(item, isSelected: item.id == effectiveSelectedID)
                                        .id(item.id)
                                }
                            }
                            if !matchItems.isEmpty {
                                ForEach(matchItems) { item in
                                    row(item, isSelected: item.id == effectiveSelectedID)
                                        .id(item.id)
                                }
                            }
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 6)
                    }
                    .onChange(of: effectiveSelectedID) { _, next in
                        guard let next else { return }
                        withAnimation(.easeOut(duration: 0.1)) {
                            proxy.scrollTo(next)
                        }
                    }
                }
            }
            Divider()
            footer
        }
        .frame(width: 390, height: 420)
        .onAppear {
            isSearchFocused = true
            rerank()
            selectedItemID = items.first?.id
        }
        .onDisappear {
            serverSearchTask?.cancel()
            serverSearchTask = nil
        }
        .onChange(of: query) { _, newValue in
            // Clears the previous query's server hits before ranking.
            scheduleServerSearch(for: newValue)
            rerank()
            selectedItemID = items.first?.id
        }
        .onChange(of: serverHits) { _, _ in rerank() }
        .onChange(of: catalogs) { _, _ in rerank() }
        .onChange(of: watched) { _, _ in rerank() }
        .onKeyPress(.downArrow) {
            moveSelection(by: 1, in: items)
            return .handled
        }
        .onKeyPress(.upArrow) {
            moveSelection(by: -1, in: items)
            return .handled
        }
        .onKeyPress(.escape) {
            onDismiss()
            return .handled
        }
        .onKeyPress(keys: [.return]) { press in
            guard let id = resolvedSelectedID(in: items),
                  let item = items.first(where: { $0.id == id })
            else {
                return .ignored
            }
            if press.modifiers.contains(.command) {
                onOpenInNewWindow(item.selection, item.thread)
            } else {
                onOpen(item.selection, item.thread)
            }
            onDismiss()
            return .handled
        }
    }

    private var searchBar: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
            TextField("Search T3 threads by title or message…", text: $query)
                .textFieldStyle(.plain)
                .font(.callout)
                .focused($isSearchFocused)
            if isSearchingServers {
                ProgressView()
                    .controlSize(.mini)
            }
            if !query.isEmpty {
                Button {
                    query = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
            }
            if let onNewThread, catalogs.contains(where: \.isOnline) {
                Button {
                    onDismiss()
                    onNewThread()
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 20, height: 20)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("New T3 Thread…")
                .accessibilityLabel("New T3 Thread")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
    }

    private func sectionHeader(_ title: String) -> some View {
        Text(title)
            .font(.caption2.weight(.semibold))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 8)
            .padding(.top, 6)
            .padding(.bottom, 2)
    }

    private func row(_ item: T3ThreadFinderItem, isSelected: Bool) -> some View {
        Button {
            if NSEvent.modifierFlags.contains(.command) {
                onOpenInNewWindow(item.selection, item.thread)
            } else {
                onOpen(item.selection, item.thread)
            }
            onDismiss()
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(item.thread.title)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(
                            item.thread.isOffline ? .secondary : .primary
                        )
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 4)
                    if item.isWatched {
                        Image(systemName: "pin.fill")
                            .font(.system(size: 9))
                            .foregroundStyle(.secondary)
                            .help("In sidebar")
                    }
                    if let badge = statusBadge(for: item.thread) {
                        Text(badge.label)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(badge.color)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(
                                Capsule().fill(badge.color.opacity(0.14))
                            )
                    }
                }
                HStack(spacing: 4) {
                    Text(subtitle(for: item))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                if let snippet = item.matchSnippet, !snippet.isEmpty {
                    Text(snippet)
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background {
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(
                        isSelected
                            ? Color.accentColor.opacity(0.18)
                            : Color.clear
                    )
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            if hovering {
                selectedItemID = item.id
            }
        }
        .contextMenu {
            Button("Open") {
                onOpen(item.selection, item.thread)
                onDismiss()
            }
            Button("Open in New Window") {
                onOpenInNewWindow(item.selection, item.thread)
                onDismiss()
            }
        }
    }

    private var emptyState: some View {
        let copy = Self.emptyStateCopy(
            query: query,
            isSearchingServers: isSearchingServers,
            searchFailedHostNames: searchFailedHostNames
        )
        return VStack(spacing: 6) {
            Spacer()
            Text(copy.title)
                .font(.callout.weight(.medium))
                .foregroundStyle(.secondary)
            if let detail = copy.detail {
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 16)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var footer: some View {
        HStack(spacing: 8) {
            if !items.isEmpty,
               let failureSummary = Self.searchUnavailableSummary(for: searchFailedHostNames) {
                Text(failureSummary)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            } else if !offlineHostNames.isEmpty {
                let summary = offlineHostNames.count == 1
                    ? "\(offlineHostNames[0]) offline"
                    : "\(offlineHostNames.count) hosts offline"
                Text(summary)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            Text("↵ Open · ⌘↵ New Window")
                .font(.caption2)
                .foregroundStyle(.tertiary)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }

    public nonisolated static func searchUnavailableSummary(for hostNames: [String]) -> String? {
        guard !hostNames.isEmpty else { return nil }
        if hostNames.count == 1 {
            return "Message search unavailable on \(hostNames[0])"
        }
        return "Message search unavailable on \(hostNames.count) hosts"
    }

    public nonisolated static func emptyStateCopy(
        query: String,
        isSearchingServers: Bool,
        searchFailedHostNames: [String]
    ) -> (title: String, detail: String?) {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            return ("No T3 Code threads found", nil)
        }
        if !isSearchingServers,
           let failureSummary = searchUnavailableSummary(for: searchFailedHostNames) {
            return ("No matching cached titles", failureSummary)
        }
        return ("No matching T3 Code threads", nil)
    }

    private func subtitle(for item: T3ThreadFinderItem) -> String {
        var parts: [String] = []
        if let project = item.thread.projectName {
            parts.append(project)
        }
        parts.append(item.hostName)
        if item.thread.pullRequestCount > 0 {
            parts.append(
                item.thread.pullRequestCount == 1
                    ? "1 PR"
                    : "\(item.thread.pullRequestCount) PRs"
            )
        }
        return parts.joined(separator: " · ")
    }

    private func statusBadge(
        for thread: T3ThreadSummary
    ) -> (label: String, color: Color)? {
        if thread.isOffline {
            return ("offline", .secondary)
        }
        if thread.needsApproval {
            return ("needs input", .purple)
        }
        if thread.isRunning {
            return ("working", .blue)
        }
        if thread.isSettled {
            return ("settled", .secondary)
        }
        return nil
    }

    private func resolvedSelectedID(in currentItems: [T3ThreadFinderItem]) -> String? {
        if let selectedItemID,
           currentItems.contains(where: { $0.id == selectedItemID }) {
            return selectedItemID
        }
        return currentItems.first?.id
    }

    private func moveSelection(by delta: Int, in currentItems: [T3ThreadFinderItem]) {
        guard !currentItems.isEmpty else { return }
        let currentIndex = currentItems.firstIndex { $0.id == selectedItemID } ?? 0
        let nextIndex = (currentIndex + delta + currentItems.count) % currentItems.count
        selectedItemID = currentItems[nextIndex].id
    }

    private func scheduleServerSearch(for rawQuery: String) {
        serverSearchTask?.cancel()
        serverSearchTask = nil
        // Clear previous query's server hits immediately so pressing Return
        // during the debounce window can never open a stale search hit.
        serverHits = []
        searchFailedHostNames = []

        let trimmed = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 2, let onSearchServers else {
            isSearchingServers = false
            return
        }

        isSearchingServers = true
        serverSearchTask = Task {
            try? await Task.sleep(for: .milliseconds(180))
            guard !Task.isCancelled else { return }
            let result = await onSearchServers(trimmed)
            guard !Task.isCancelled else { return }
            await MainActor.run {
                serverHits = result.hits
                searchFailedHostNames = result.failedHostNames
                isSearchingServers = false
            }
        }
    }
}
