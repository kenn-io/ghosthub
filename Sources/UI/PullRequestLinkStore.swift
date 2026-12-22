import Foundation
import Observation

/// Remembers the pull request each worktree was imported from.
///
/// kwt inventory does not report pull-request links, so Ghosthub keeps the URL
/// returned by the import. Keys include the worktree generation, which keeps a
/// checkout recreated at the same path from inheriting an old link.
@MainActor
@Observable
public final class PullRequestLinkStore {
    public static let shared = PullRequestLinkStore()
    static let preferenceKey = "workspacePullRequestLinksV1"

    private var links: [WorktreeFlagKey: String]
    private let defaults: UserDefaults

    public init(userDefaults: UserDefaults = .standard) {
        defaults = userDefaults
        links = userDefaults.data(forKey: Self.preferenceKey).flatMap {
            try? JSONDecoder().decode([WorktreeFlagKey: String].self, from: $0)
        } ?? [:]
    }

    public func link(for key: WorktreeFlagKey) -> String? {
        links[key]
    }

    public func record(_ link: String, for key: WorktreeFlagKey) {
        guard links[key] != link else { return }
        links[key] = link
        if let data = try? JSONEncoder().encode(links) {
            defaults.set(data, forKey: Self.preferenceKey)
        }
    }

    /// Links come from the worktree's host, so only web pages may be opened.
    nonisolated static func webURL(_ link: String?) -> URL? {
        guard let link, let url = URL(string: link),
              let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              url.host?.isEmpty == false
        else { return nil }
        return url
    }
}
