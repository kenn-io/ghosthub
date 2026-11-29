import Foundation
import GhosthubWorkspace
import Testing

@Suite("worktree file changes")
struct WorktreeFileChangesTests {
    @Test(
        "semantic states preserve the kwt wire contract",
        arguments: [
            "modified", "added", "deleted", "renamed", "copied",
            "conflicted", "untracked",
        ]
    )
    func semanticStates(rawValue: String) throws {
        let value = try JSONDecoder().decode(
            WorktreeFileState.self,
            from: Data("\"\(rawValue)\"".utf8)
        )

        #expect(value.rawValue == rawValue)
    }

    @Test("changed files sort by resulting path then rename origin")
    func presentationOrder() {
        let files = [
            WorktreeFileChange(
                path: "z.swift",
                originalPath: "a.swift",
                index: .renamed,
                worktree: nil
            ),
            WorktreeFileChange(
                path: "a.swift",
                originalPath: nil,
                index: nil,
                worktree: .modified
            ),
        ]

        #expect(files.sortedForPresentation().map(\.path) == [
            "a.swift", "z.swift",
        ])
    }
}
