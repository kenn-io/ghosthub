import Foundation
import GhosthubTestSupport
import Testing
import GhosthubWorkspace
@testable import GhosthubUI

struct KeyboardNavigationModelTests {
    @Test("worktree siblings stay inside one repository and wrap")
    func worktreeSiblingsAreRepositoryLocal() throws {
        let bootstrap = WorkspaceBootstrap.preview()
        let sections = WorkspaceSidebarModel.sections(
            in: bootstrap.snapshot
        )
        let project = try #require(
            sections.flatMap(\.projects).first { $0.worktrees.count >= 2 }
        )
        let context = KeyboardNavigationContext(
            snapshot: bootstrap.snapshot
        )
        let first = try #require(project.worktreeRows.first?.target)
        let last = try #require(project.worktreeRows.last?.target)

        #expect(
            KeyboardNavigationModel.siblingTargets(
                for: first,
                in: context
            ) == project.worktreeRows.map(\.target)
        )
        #expect(KeyboardNavigationModel.steppedTarget(
            from: last,
            step: 1,
            in: context
        ) == first)
        #expect(KeyboardNavigationModel.steppedTarget(
            from: first,
            step: -1,
            in: context
        ) == last)
    }

    @Test("sessions on a host step through one list across backends")
    func hostSessionSiblingGroups() {
        let hostID = UUID()
        let directoryOne = DirectoryWorkspaceSummary(
            id: UUID(), hostID: hostID, name: "one", path: "/tmp/one",
            tmuxSessionName: "dir-one", sessionLive: true
        )
        let directoryTwo = DirectoryWorkspaceSummary(
            id: UUID(), hostID: hostID, name: "two", path: "/tmp/two",
            tmuxSessionName: "dir-two", sessionLive: true
        )
        let snapshot = WorkspaceSnapshot(
            hosts: [.fixture(
                id: hostID,
                tmuxSessions: [
                    .init(name: "alpha", managed: false, windows: []),
                    .init(name: "hidden", managed: false, windows: []),
                    .init(name: "omega", managed: false, windows: []),
                ],
                herdrSessions: [
                    .init(name: "running-a", isDefault: false, state: .running),
                    .init(name: "stopped", isDefault: false, state: .stopped),
                    .init(name: "running-z", isDefault: false, state: .running),
                ],
                backendTerminals: [
                    .init(kind: .herdrCore, address: "t1"),
                    .init(kind: .herdrCore, address: "t2"),
                    .init(kind: .rex, address: "block:aa"),
                    .init(kind: .rex, address: "block:bb"),
                ],
                zellijSessions: [
                    .init(name: "zellij-a"),
                    .init(name: "zellij-z"),
                ]
            )], projects: [], worktrees: [],
            directoryWorkspaces: [directoryOne, directoryTwo]
        )
        let context = KeyboardNavigationContext(
            snapshot: snapshot,
            tmuxSessionVisibility: .init(hiddenPatterns: ["hidden"])
        )

        #expect(KeyboardNavigationModel.siblingTargets(
            for: .directoryWorkspace(directoryOne.id), in: context
        ) == [
            .directoryWorkspace(directoryOne.id),
            .directoryWorkspace(directoryTwo.id),
        ])
        // Hidden tmux sessions and stopped Herdr sessions are skipped; the
        // rest follow the sidebar's default backend-then-name order.
        let sessions: [WorkspaceNavigationTarget] = [
            .tmuxSession(hostID: hostID, name: "alpha"),
            .tmuxSession(hostID: hostID, name: "omega"),
            .zellijSession(hostID: hostID, name: "zellij-a"),
            .zellijSession(hostID: hostID, name: "zellij-z"),
            .backendTerminal(hostID: hostID, kind: .herdrCore, address: "t1"),
            .backendTerminal(hostID: hostID, kind: .herdrCore, address: "t2"),
            .herdrSession(hostID: hostID, name: "running-a"),
            .herdrSession(hostID: hostID, name: "running-z"),
            .backendTerminal(hostID: hostID, kind: .rex, address: "block:aa"),
            .backendTerminal(hostID: hostID, kind: .rex, address: "block:bb"),
        ]
        for current in sessions {
            #expect(KeyboardNavigationModel.siblingTargets(
                for: current, in: context
            ) == sessions)
        }
        #expect(KeyboardNavigationModel.siblingTargets(
            for: .herdrSession(hostID: hostID, name: "stopped"), in: context
        ).isEmpty)

        // A saved tmux session restores when opened, so stepping skips it too.
        var savedSnapshot = snapshot
        savedSnapshot.hosts[0].savedTmuxSessions = [SavedTmuxSession(
            id: "s1",
            socket: .init(path: "/tmp/tmux-501/default", name: "default"),
            session: "saved"
        )]
        #expect(KeyboardNavigationModel.siblingTargets(
            for: .tmuxSession(hostID: hostID, name: "alpha"),
            in: KeyboardNavigationContext(
                snapshot: savedSnapshot,
                tmuxSessionVisibility: .init(hiddenPatterns: ["hidden"])
            )
        ) == sessions)
        #expect(KeyboardNavigationModel.steppedTarget(
            from: .tmuxSession(hostID: hostID, name: "omega"),
            step: 1,
            in: context
        ) == .zellijSession(hostID: hostID, name: "zellij-a"))
    }

    @Test("session navigation follows the chosen sort")
    func sessionNavigationFollowsSort() {
        let hostID = UUID()
        let snapshot = WorkspaceSnapshot.fixture(hosts: [.fixture(
            id: hostID,
            tmuxSessions: [.init(name: "zed", managed: false, windows: [])],
            zellijSessions: [.init(name: "alpha")]
        )])
        let context = KeyboardNavigationContext(
            snapshot: snapshot,
            sessionSort: .name
        )

        #expect(KeyboardNavigationModel.siblingTargets(
            for: .tmuxSession(hostID: hostID, name: "zed"), in: context
        ) == [
            .zellijSession(hostID: hostID, name: "alpha"),
            .tmuxSession(hostID: hostID, name: "zed"),
        ])
    }

    @Test("tmux sibling targets stay valid under ten concurrent consumers")
    func tmuxSiblingTargetsSurviveAllocationPressure() async {
        let hostID = UUID()
        let names = (0 ..< 24).map {
            "session-\($0)-\(String(repeating: "x", count: 48))"
        }.sorted {
            $0.localizedStandardCompare($1) == .orderedAscending
        }
        let rows = names.map { name in
            WorkspaceSidebarRow(
                target: .tmuxSession(hostID: hostID, name: name),
                icon: .tmuxSession,
                title: name
            )
        }
        let expected = rows.map(\.target)
        let current = expected[expected.count / 2]

        let allSucceeded = await withTaskGroup(
            of: Bool.self,
            returning: Bool.self
        ) { group in
            for worker in 0 ..< 10 {
                group.addTask {
                    for iteration in 0 ..< 2_000 {
                        let noise = Array(
                            repeating: Int32(worker + iteration),
                            count: 512 + ((worker + iteration) % 512)
                        )
                        let actual = withExtendedLifetime(noise) {
                            KeyboardNavigationModel.matchingTargets(
                                in: rows,
                                currentTarget: current
                            )
                        }
                        guard actual == expected else { return false }
                    }
                    return true
                }
            }
            for await succeeded in group where !succeeded {
                return false
            }
            return true
        }

        #expect(allSucceeded)
    }

    @Test("directory navigation and shortcuts follow the grouped sidebar hierarchy per host")
    func directoryNavigationFollowsSidebarHierarchy() {
        let hostID = UUID()
        let windowsHostID = UUID()
        func directory(
            _ name: String,
            path: String,
            host: UUID = hostID
        ) -> DirectoryWorkspaceSummary {
            DirectoryWorkspaceSummary(
                id: UUID(), hostID: host, name: name, path: path,
                tmuxSessionName: name, sessionLive: true
            )
        }
        let repo = ProjectSummary(id: UUID(), hostID: hostID, name: "repo", rootPath: "/repo")
        let hubZ = directory("z", path: "/hub/z")
        let other = directory("other", path: "/other")
        let hub = directory("hub", path: "/hub")
        let repoNotes = directory("notes", path: "/repo/notes")
        let hubTeamZ = directory("team-z", path: "/hub/team/z")
        let hubA = directory("a", path: "/hub/a")
        let hubTeamA = directory("team-a", path: "/hub/team/a")
        let winZ = directory("z", path: "/hub/z", host: windowsHostID)
        let winHub = directory("hub", path: "/hub", host: windowsHostID)
        let winA = directory("a", path: "/hub/a", host: windowsHostID)

        let snapshot = WorkspaceSnapshot(
            hosts: [
                .fixture(id: hostID, name: "This Mac", kind: .selfHost, platform: .macOS),
                .fixture(id: windowsHostID, name: "Windows", kind: .remote, platform: .windows),
            ],
            projects: [repo],
            worktrees: [],
            directoryWorkspaces: [
                hubZ, other, hub, repoNotes, hubTeamZ, hubA, hubTeamA,
                winZ, winHub, winA,
            ]
        )
        let context = KeyboardNavigationContext(
            snapshot: snapshot, groupsProjectsByFolder: true
        )
        // The flat list sorts by shown name, and navigation follows it.
        #expect(
            KeyboardNavigationModel.siblingTargets(
                for: .directoryWorkspace(hub.id),
                in: KeyboardNavigationContext(snapshot: snapshot)
            ) == [hubA, hub, repoNotes, other, hubTeamA, hubTeamZ, hubZ]
                .map { .directoryWorkspace($0.id) }
        )

        let expected: [WorkspaceNavigationTarget] = [
            .directoryWorkspace(repoNotes.id),
            .directoryWorkspace(other.id),
            .directoryWorkspace(hub.id),
            .directoryWorkspace(hubA.id),
            .directoryWorkspace(hubTeamA.id),
            .directoryWorkspace(hubTeamZ.id),
            .directoryWorkspace(hubZ.id),
        ]
        #expect(
            KeyboardNavigationModel.siblingTargets(
                for: .directoryWorkspace(hub.id),
                in: context
            ) == expected
        )
        #expect(
            KeyboardNavigationModel.steppedTarget(
                from: .directoryWorkspace(hub.id),
                step: 1,
                in: context
            ) == .directoryWorkspace(hubA.id)
        )
        #expect(
            KeyboardNavigationModel.steppedTarget(
                from: .directoryWorkspace(hubA.id),
                step: 1,
                in: context
            ) == .directoryWorkspace(hubTeamA.id)
        )
        #expect(
            KeyboardNavigationModel.targetForShortcutIndex(
                1,
                from: .directoryWorkspace(hub.id),
                in: context
            ) == .directoryWorkspace(repoNotes.id)
        )
        #expect(
            KeyboardNavigationModel.targetForShortcutIndex(
                4,
                from: .directoryWorkspace(hub.id),
                in: context
            ) == .directoryWorkspace(hubA.id)
        )
        #expect(
            KeyboardNavigationModel.targetForShortcutIndex(
                7,
                from: .directoryWorkspace(hub.id),
                in: context
            ) == .directoryWorkspace(hubZ.id)
        )
        // Windows hosts display flat directory rows without folder nesting.
        #expect(
            KeyboardNavigationModel.siblingTargets(
                for: .directoryWorkspace(winHub.id),
                in: context
            ) == [
                .directoryWorkspace(winZ.id),
                .directoryWorkspace(winHub.id),
                .directoryWorkspace(winA.id),
            ]
        )
    }

    @Test("single, missing, and non-session targets pass through")
    func unavailableTargetsPassThrough() {
        let snapshot = WorkspaceSnapshot.fixture(hosts: [.fixture()])
        let context = KeyboardNavigationContext(snapshot: snapshot)

        #expect(KeyboardNavigationModel.steppedTarget(
            from: .host(snapshot.hosts[0].id), step: 1, in: context
        ) == nil)
        #expect(KeyboardNavigationModel.targetForShortcutIndex(
            1,
            from: .tmuxSession(
                hostID: snapshot.hosts[0].id,
                name: "missing"
            ),
            in: context
        ) == nil)
    }

}
