import AppKit
import GhosthubSettings
import GhosthubTerminalSupport
import GhosthubTestSupport
import GhosthubWorkspace
import SwiftUI
import Testing
@testable import GhosthubUI

/// Activation work gate: bounds the render work a key-window switch may
/// trigger, so regressions that route focus changes through broad view
/// invalidation (the 0.8.0 window-switch lag class) fail CI immediately.
///
/// The harness hosts two real `RootView` windows and flips the
/// `controlActiveState` environment between them, which is the mechanism
/// AppKit uses to deliver key-window changes to SwiftUI content. Driving it
/// directly keeps the gate deterministic on headless CI runners, where real
/// key-window transitions are not reliable. App-scene invalidation (e.g.
/// focused-value reads on the `App` itself) happens above any hostable
/// view, so it stays outside this gate's reach.
@Suite(.serialized)
@MainActor
struct ActivationWorkGateTests {
    @Test(
        "flag changes update only their row and preserve previews",
        arguments: [100, 500], [SessionPreviewMode.off, .alwaysLive]
    )
    func worktreeFlagPublication(worktreeCount: Int, previewMode: SessionPreviewMode) async throws {
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let gate = await GateEnvironment(worktreeCount: worktreeCount, previewMode: previewMode)
        defer { gate.close() }
        for view in gate.hostingViews {
            let projects = try #require(accessibilityElement(
                "sidebar-section-disclosure-projects:\(gate.snapshot.hosts[0].id.uuidString)",
                in: view
            ))
            _ = projects.perform(NSSelectorFromString("accessibilityPerformPress"))
            await gate.settle()
            let project = try #require(accessibilityElement(
                "Expand \(gate.snapshot.projects[0].sidebarTitle)",
                attribute: "accessibilityLabel", in: view
            ))
            _ = project.perform(NSSelectorFromString("accessibilityPerformPress"))
            await gate.settle()
        }
        let worktree = gate.snapshot.worktrees[0]
        let key = try #require(WorktreeFlagKey.resolve(worktreeID: worktree.id, in: gate.snapshot))
        let selections = gate.windowModels.map(\.selection)
        let previewBuilds = gate.windowModels.map(\.previewBuilds)
        let previewMountChanges = gate.windowModels.map(\.previewMountChanges)
        let expandedPreviews = gate.windowModels.map(\.expandedPreviewIDs)
        RenderWorkCounters.beginRecording()
        try gate.flagStore.setFlagged(true, for: key)
        await gate.settle()
        let counts = RenderWorkCounters.endRecording()
        #expect(counts.rootBodyEvaluations == 0)
        #expect(counts.sidebarSectionComputations == 0)
        #expect(counts.sidebarRowEvaluations > 0)
        #expect(counts.sidebarRowEvaluations <= 16)
        #expect(gate.windowModels.map(\.selection) == selections)
        #expect(gate.windowModels.map(\.previewMountChanges) == previewMountChanges)
        #expect(gate.windowModels.map(\.expandedPreviewIDs) == expandedPreviews)
        for (before, model) in zip(previewBuilds, gate.windowModels) {
            #expect(model.previewBuilds - before <= 4)
        }
        for view in gate.hostingViews {
            let row = try #require(accessibilityElement(
                worktree.name, attribute: "accessibilityLabel", in: view
            ))
            #expect((row.value(forKey: "accessibilityValue") as? String)?
                .contains("Flagged") == true)
        }
    }

    @Test("activation preference refresh does not redraw unchanged windows", arguments: [100, 500])
    func activationPreferenceRefreshDoesNotRedrawWindows(sessionCount: Int) async {
        let gate = await GateEnvironment(sessionCount: sessionCount)
        defer { gate.close() }

        RenderWorkCounters.beginRecording()
        for _ in 0 ..< Budget.switches {
            // Telemetry reloads this shared preference on application activation.
            gate.settingsStore.refreshShareAnonymousUsageData()
            await gate.settle()
        }
        let counts = RenderWorkCounters.endRecording()
        #expect(counts.rootBodyEvaluations == 0)
        #expect(counts.sidebarSectionComputations == 0)
    }

    @Test("expanding a sidebar group affects only its window")
    func sidebarDisclosureIsWindowLocal() async throws {
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let gate = await GateEnvironment()
        defer { gate.close() }
        let identifier = "sidebar-section-disclosure-projects:\(gate.snapshot.hosts[0].id.uuidString)"
        let first = try #require(accessibilityElement(identifier, in: gate.hostingViews[0]))
        let second = try #require(accessibilityElement(identifier, in: gate.hostingViews[1]))
        #expect(first.value(forKey: "accessibilityValue") as? String == "Collapsed")
        #expect(second.value(forKey: "accessibilityValue") as? String == "Collapsed")

        _ = first.perform(NSSelectorFromString("accessibilityPerformPress"))
        await gate.activateWindow(1)

        #expect(first.value(forKey: "accessibilityValue") as? String == "Expanded")
        #expect(second.value(forKey: "accessibilityValue") as? String == "Collapsed")
    }

    @Test("session selection builds only rows near the viewport", arguments: [100, 500])
    func sidebarSelectionWork(sessionCount: Int) async throws {
        let gate = await GateEnvironment(sessionCount: sessionCount)
        defer { gate.close() }
        var samples: [Double] = []
        RenderWorkCounters.beginRecording()
        for index in 0 ..< 10 {
            let start = ProcessInfo.processInfo.systemUptime
            await gate.selectSession(index + 2)
            samples.append((ProcessInfo.processInfo.systemUptime - start) * 1000)
        }
        let counts = RenderWorkCounters.endRecording()
        samples.sort()
        print(
            "SIDEBAR rows=\(sessionCount) selection_ms p50=\(samples[4]) p95=\(samples[9]) rows_built=\(counts.sidebarRowEvaluations) drag_items=\(counts.sidebarDragItems)"
        )
        #expect(counts.sidebarRowEvaluations > 0)
        // About one viewport of 28 pt rows per selection; independent of
        // the session count.
        #expect(counts.sidebarRowEvaluations <= 300)
        #expect(counts.sidebarSectionComputations == 0)
        #expect(counts.sidebarDragItems <= sessionCount * 20)

        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        try await gate.scrollSidebar(toBottom: true)
        try await gate.pressSidebarRow(named: "session-\(sessionCount - 1)")
    }

    @Test("Always Live keeps offscreen previews mounted while scrolling")
    func alwaysLivePreviewsRemainMounted() async throws {
        let gate = await GateEnvironment(sessionCount: 100, previewMode: .alwaysLive)
        defer { gate.close() }
        #expect(gate.windowModels[0].expandedPreviewIDs.count == 100)
        try await gate.scrollSidebar(toBottom: true)
        #expect(gate.windowModels[0].expandedPreviewIDs.count == 100)
        try await gate.scrollSidebar(toBottom: false)
        #expect(gate.windowModels[0].expandedPreviewIDs.count == 100)
    }

    @Test("scrolling builds only newly visible rows")
    func scrollingBuildsOnlyNewRows() async throws {
        let gate = await GateEnvironment(sessionCount: 200, worktreeCount: 40)
        defer { gate.close() }
        RenderWorkCounters.beginRecording()
        try gate.scrollSidebar(steps: 40, by: 30)
        await gate.settle()
        let counts = RenderWorkCounters.endRecording()
        #expect(counts.sidebarSectionComputations == 0)
        #expect(counts.sidebarDragItems == 0)
        #expect(counts.sidebarRowEvaluations <= 120)
    }

    @Test("moving the pointer across rows rebuilds no rows")
    func pointerMovementBuildsNoRows() async {
        let gate = await GateEnvironment(sessionCount: 200, worktreeCount: 40)
        defer { gate.close() }
        await gate.movePointer(toWindowY: 400)
        RenderWorkCounters.beginRecording()
        for row in 1 ... 10 {
            await gate.movePointer(toWindowY: 400 - CGFloat(row) * 28)
        }
        await gate.settle(for: 0.3)
        let counts = RenderWorkCounters.endRecording()
        #expect(counts.sidebarDragItems == 0)
        #expect(counts.sidebarRowEvaluations == 0)
    }

    @Test("expanded projects construct only worktree rows near the viewport", arguments: [100, 500])
    func expandedWorktreeInteractions(worktreeCount: Int) async throws {
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let gate = await GateEnvironment(worktreeCount: worktreeCount)
        defer { gate.close() }
        let projectsID = "sidebar-section-disclosure-projects:\(gate.snapshot.hosts[0].id.uuidString)"
        let projects = try #require(accessibilityElement(projectsID, in: gate.hostingViews[0]))
        _ = projects.perform(NSSelectorFromString("accessibilityPerformPress"))
        await gate.settle()
        #expect(projects.value(forKey: "accessibilityValue") as? String == "Expanded")
        let projectLabel = "Expand \(gate.snapshot.projects[0].sidebarTitle)"
        let project = try #require(accessibilityElement(
            projectLabel,
            attribute: "accessibilityLabel",
            in: gate.hostingViews[0]
        ))
        RenderWorkCounters.beginRecording()
        let start = ProcessInfo.processInfo.systemUptime
        _ = project.perform(NSSelectorFromString("accessibilityPerformPress"))
        await gate.settle(for: 0.001)
        let disclosureMS = (ProcessInfo.processInfo.systemUptime - start) * 1000
        let disclosureCounts = RenderWorkCounters.endRecording()
        #expect(project.value(forKey: "accessibilityValue") as? String == "Expanded")
        #expect(disclosureCounts.sidebarRowEvaluations > 0)
        // A 1000 × 700 window constructs 105 rows including prefetch and
        // repeated layout, at both inventory sizes. Allow framework headroom.
        #expect(disclosureCounts.sidebarRowEvaluations <= 140)
        #expect(disclosureCounts.sidebarDragItems <= (worktreeCount + 4) * 4)
        print(
            "WORKTREES rows=\(worktreeCount) disclosure_ms=\(disclosureMS) rows_built=\(disclosureCounts.sidebarRowEvaluations)"
        )

        var samples: [Double] = []
        RenderWorkCounters.beginRecording()
        for index in 1 ... 10 {
            let start = ProcessInfo.processInfo.systemUptime
            await gate.selectWorktree(index)
            samples.append((ProcessInfo.processInfo.systemUptime - start) * 1000)
        }
        let counts = RenderWorkCounters.endRecording()
        samples.sort()
        print(
            "WORKTREES rows=\(worktreeCount) selection_ms_p50=\(samples[4]) selection_ms_p95=\(samples[9]) rows_built=\(counts.sidebarRowEvaluations) drag_items=\(counts.sidebarDragItems)"
        )
        #expect(counts.sidebarRowEvaluations > 0)
        #expect(counts.sidebarRowEvaluations <= 100 * 10)
        #expect(counts.sidebarSectionComputations == 0)
        #expect(counts.sidebarDragItems <= (worktreeCount + 4) * 4 * 10)

        let firstWorktree = gate.snapshot.worktrees[0]
        let changesID = "worktree-changes-disclosure-\(firstWorktree.id.uuidString)"
        let changes = try #require(accessibilityElement(changesID, in: gate.hostingViews[0]))
        _ = changes.perform(NSSelectorFromString("accessibilityPerformPress"))
        await gate.settle()
        #expect(accessibilityElement(changesID, in: gate.hostingViews[0])?
            .value(forKey: "accessibilityValue") as? String == "Expanded")

        try await gate.scrollSidebar(toBottom: true)
        let lastWorktree = try #require(gate.snapshot.worktrees.last)
        try await gate.pressSidebarRow(named: lastWorktree.name)

        try await gate.scrollSidebar(toBottom: false)
        let restoredChanges = try #require(accessibilityElement(
            changesID,
            in: gate.hostingViews[0]
        ))
        #expect(restoredChanges.value(forKey: "accessibilityValue") as? String == "Expanded")
    }

    @Test("changed-file polls isolate their sidebar render work", arguments: [100, 500])
    func changedFilePublication(worktreeCount: Int) async throws {
        @MainActor
        final class Polls {
            var fileNumber = 0
            var completed = 0
        }
        let polls = Polls()
        let (refreshes, trigger) = AsyncStream<Void>.makeStream()
        defer { trigger.finish() }
        let fixture = makeWorkspaceEnvironment(
            projectConfig: { $0.scopedKey = "example.com/team/project" },
            worktrees: (0 ..< worktreeCount).map { index in
                { worktree in
                    worktree.name = "worktree-\(index)"
                    worktree.path = "/tmp/sidebar-fixture/worktree-\(index)"
                    worktree.generation = String(repeating: "a", count: 32)
                }
            }
        )
        let suite = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let sidebar = WorkspaceSidebarView(
            snapshot: fixture.snapshot,
            sectionCache: WorkspaceSidebarSectionCache(),
            selection: .constant(fixture.selection),
            visibility: .default,
            isWorktreeChangesPollingEligible: true,
            loadWorktreeChanges: { worktree in
                let number = await polls.fileNumber
                return WorktreeFileChanges(
                    repository: fixture.project.scopedKey,
                    path: worktree.path,
                    generation: worktree.generation!,
                    state: .modified,
                    summary: WorktreeChangeSummary(modified: 1),
                    files: [WorktreeFileChange(
                        path: "file-\(number).swift", originalPath: nil, index: nil,
                        worktree: .modified
                    )],
                    observedAt: "now"
                )
            },
            worktreeChangesSleep: { _ in
                await MainActor.run { polls.completed += 1 }
                var iterator = refreshes.makeAsyncIterator()
                guard await iterator.next() != nil else { throw CancellationError() }
            }
        ).defaultAppStorage(defaults)
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let hostingView = NSHostingView(rootView: sidebar)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 700),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.contentView = hostingView
        window.orderFront(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
            _ = RenderWorkCounters.endRecording()
        }
        for (identifier, attribute) in [
            (
                "sidebar-section-disclosure-projects:\(fixture.host.id.uuidString)",
                "accessibilityIdentifier"
            ),
            ("Expand \(fixture.project.sidebarTitle)", "accessibilityLabel"),
            (
                "worktree-changes-disclosure-\(fixture.worktrees[0].id.uuidString)",
                "accessibilityIdentifier"
            ),
        ] {
            hostingView.layoutSubtreeIfNeeded()
            let disclosure = try #require(accessibilityElement(
                identifier,
                attribute: attribute,
                in: hostingView
            ))
            _ = disclosure.perform(NSSelectorFromString("accessibilityPerformPress"))
        }
        func waitForPoll(_ count: Int) async throws {
            for _ in 0 ..< 2000 {
                if polls.completed >= count {
                    return
                }
                try await Task.sleep(for: .milliseconds(1))
            }
            throw NSError(domain: "ChangedFileRendering", code: 1)
        }
        try await waitForPoll(1)
        hostingView.layoutSubtreeIfNeeded()
        for changed in [false, true] {
            var samples: [Double] = []
            var rows = 0
            for _ in 0 ..< 10 {
                if changed {
                    polls.fileNumber += 1
                }
                let next = polls.completed + 1
                RenderWorkCounters.beginRecording()
                let start = ProcessInfo.processInfo.systemUptime
                trigger.yield(())
                try await waitForPoll(next)
                hostingView.layoutSubtreeIfNeeded()
                samples.append((ProcessInfo.processInfo.systemUptime - start) * 1000)
                let counts = RenderWorkCounters.endRecording()
                rows += counts.sidebarRowEvaluations
                #expect(counts.sidebarSectionComputations == 0)
                let label = "file-\(polls.fileNumber).swift, working tree modified"
                #expect(accessibilityElement(
                    label,
                    attribute: "accessibilityLabel",
                    in: hostingView
                ) != nil)
            }
            samples.sort()
            print(
                "CHANGES worktrees=\(worktreeCount) changed=\(changed) p50_ms=\(samples[4]) p95_ms=\(samples[9]) rows_built=\(rows)"
            )
            #expect(rows == 0)
        }

        // Refresh and remount must still reach the loader after moving the
        // polling task into a child view. Keep these outside the timed samples.
        polls.fileNumber += 1
        var next = polls.completed + 1
        let refresh = try #require(accessibilityElement(
            "worktree-changes-refresh",
            in: hostingView
        ))
        _ = refresh.perform(NSSelectorFromString("accessibilityPerformPress"))
        try await waitForPoll(next)
        hostingView.layoutSubtreeIfNeeded()
        #expect(accessibilityElement(
            "file-\(polls.fileNumber).swift, working tree modified",
            attribute: "accessibilityLabel", in: hostingView
        ) != nil)

        let changesID = "worktree-changes-disclosure-\(fixture.worktrees[0].id.uuidString)"
        for expanded in [false, true] {
            if expanded {
                polls.fileNumber += 1
            }
            next = polls.completed + 1
            let disclosure = try #require(accessibilityElement(changesID, in: hostingView))
            _ = disclosure.perform(NSSelectorFromString("accessibilityPerformPress"))
            hostingView.layoutSubtreeIfNeeded()
            #expect(accessibilityElement(changesID, in: hostingView)?
                .value(forKey: "accessibilityValue") as? String ==
                (expanded ? "Expanded" : "Collapsed"))
            if expanded {
                try await waitForPoll(next)
                hostingView.layoutSubtreeIfNeeded()
                #expect(accessibilityElement(
                    "file-\(polls.fileNumber).swift, working tree modified",
                    attribute: "accessibilityLabel", in: hostingView
                ) != nil)
            }
        }
    }

    /// A lazy stack that mixes one-line rows with an open Changes panel
    /// re-estimates its height as rows enter and leave, and each resize moves
    /// the visible range again. AppKit aborts the app when that repeats.
    @Test("scrolling past an open Changes panel keeps the sidebar's height and pauses polling")
    func scrollingPastChangesPanel() async throws {
        @MainActor
        final class Polls {
            var completed = 0
        }
        let polls = Polls()
        let (refreshes, trigger) = AsyncStream<Void>.makeStream()
        defer { trigger.finish() }
        let fixture = makeWorkspaceEnvironment(
            projectConfig: { $0.scopedKey = "example.com/team/project" },
            worktrees: (0 ..< 100).map { index in
                { worktree in
                    worktree.name = "worktree-\(index)"
                    worktree.path = "/tmp/sidebar-fixture/worktree-\(index)"
                    worktree.generation = String(repeating: "a", count: 32)
                }
            }
        )
        let suite = testDefaultsSuite()
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let sidebar = WorkspaceSidebarView(
            snapshot: fixture.snapshot,
            sectionCache: WorkspaceSidebarSectionCache(),
            selection: .constant(fixture.selection),
            visibility: .default,
            isWorktreeChangesPollingEligible: true,
            loadWorktreeChanges: { worktree in
                WorktreeFileChanges(
                    repository: fixture.project.scopedKey,
                    path: worktree.path,
                    generation: worktree.generation!,
                    state: .modified,
                    summary: WorktreeChangeSummary(modified: 60),
                    files: (0 ..< 60).map { index in
                        WorktreeFileChange(
                            path: "file-\(index).swift", originalPath: nil, index: nil,
                            worktree: .modified
                        )
                    },
                    observedAt: "now"
                )
            },
            worktreeChangesSleep: { _ in
                await MainActor.run { polls.completed += 1 }
                var iterator = refreshes.makeAsyncIterator()
                guard await iterator.next() != nil else { throw CancellationError() }
            }
        ).defaultAppStorage(defaults)
        let app = NSApplication.shared
        let wasEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface")
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        defer { app.setValue(wasEnhanced, forKey: "accessibilityEnhancedUserInterface") }
        let hostingView = NSHostingView(rootView: sidebar)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 700),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.contentView = hostingView
        window.orderFront(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }
        for (identifier, attribute) in [
            (
                "sidebar-section-disclosure-projects:\(fixture.host.id.uuidString)",
                "accessibilityIdentifier"
            ),
            ("Expand \(fixture.project.sidebarTitle)", "accessibilityLabel"),
            (
                "worktree-changes-disclosure-\(fixture.worktrees[3].id.uuidString)",
                "accessibilityIdentifier"
            ),
        ] {
            hostingView.layoutSubtreeIfNeeded()
            let disclosure = try #require(accessibilityElement(
                identifier, attribute: attribute, in: hostingView
            ))
            _ = disclosure.perform(NSSelectorFromString("accessibilityPerformPress"))
        }
        func layOut(until condition: () -> Bool) async throws {
            for _ in 0 ..< 2000 {
                hostingView.layoutSubtreeIfNeeded()
                if condition() {
                    return
                }
                try await Task.sleep(for: .milliseconds(1))
            }
            Issue.record("The sidebar did not settle")
        }
        try await layOut { polls.completed == 1 }
        let scrollView = try #require(viewDescendants(of: hostingView)
            .compactMap { $0 as? NSScrollView }.first)
        let document = try #require(scrollView.documentView)
        func scroll(to y: CGFloat) {
            scrollView.contentView.scroll(to: NSPoint(x: 0, y: y))
            scrollView.reflectScrolledClipView(scrollView.contentView)
            hostingView.layoutSubtreeIfNeeded()
        }

        var heights: [CGFloat] = []
        for y in stride(from: CGFloat(0), through: 3000, by: 100) {
            scroll(to: y)
            heights.append(document.frame.height)
        }
        let shortest = try #require(heights.min())
        let tallest = try #require(heights.max())
        // SwiftUI rounds the document to whole points.
        #expect(tallest - shortest <= 1)

        // The panel is offscreen: an elapsed interval must not load again.
        trigger.yield(())
        for _ in 0 ..< 20 {
            hostingView.layoutSubtreeIfNeeded()
            await Task.yield()
        }
        #expect(polls.completed == 1)
        scroll(to: 0)
        try await layOut { polls.completed > 1 }
    }

    /// "Show more" has no upper limit, so the visible part of a panel can be a
    /// tiny fraction of its height.
    @Test("a Changes panel over 100 times taller than the viewport keeps polling while visible")
    func tallChangesPanelKeepsPolling() async throws {
        @MainActor
        final class Polls {
            var completed = 0
        }
        let polls = Polls()
        let (refreshes, trigger) = AsyncStream<Void>.makeStream()
        defer { trigger.finish() }
        let fixture = makeWorkspaceEnvironment(
            projectConfig: { $0.scopedKey = "example.com/team/project" },
            worktrees: [{ worktree in
                worktree.path = "/tmp/sidebar-fixture/worktree"
                worktree.generation = String(repeating: "a", count: 32)
            }]
        )
        let worktree = fixture.worktrees[0]
        let identity = try #require(WorktreeChangesIdentity.resolve(
            worktreeID: worktree.id, in: fixture.snapshot
        ))
        let store = WorktreeChangesStore()
        store.setExpanded(true, worktreeID: worktree.id)
        let viewportHeight: CGFloat = 20
        let panel = WorktreeChangesPanel(
            identity: identity,
            worktree: worktree,
            store: store,
            isEligible: true,
            currentSnapshot: { fixture.snapshot },
            load: { worktree in
                WorktreeFileChanges(
                    repository: fixture.project.scopedKey,
                    path: worktree.path,
                    generation: worktree.generation!,
                    state: .modified,
                    summary: WorktreeChangeSummary(modified: 200),
                    files: (0 ..< 200).map { index in
                        WorktreeFileChange(
                            path: "file-\(index).swift", originalPath: nil, index: nil,
                            worktree: .modified
                        )
                    },
                    observedAt: "now"
                )
            },
            sleep: { _ in
                await MainActor.run { polls.completed += 1 }
                var iterator = refreshes.makeAsyncIterator()
                guard await iterator.next() != nil else { throw CancellationError() }
            },
            refreshInventory: {}
        )
        let hostingView = NSHostingView(rootView: ScrollView { panel }
            .frame(height: viewportHeight))
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 200),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.contentView = hostingView
        window.orderFront(nil)
        defer {
            window.contentView = nil
            window.orderOut(nil)
        }
        func layOut(until condition: () -> Bool) async throws {
            for _ in 0 ..< 2000 {
                hostingView.layoutSubtreeIfNeeded()
                if condition() {
                    return
                }
                try await Task.sleep(for: .milliseconds(1))
            }
            Issue.record("The panel did not poll")
        }
        try await layOut { polls.completed == 1 }
        let scrollView = try #require(viewDescendants(of: hostingView)
            .compactMap { $0 as? NSScrollView }.first)
        let document = try #require(scrollView.documentView)
        try await layOut { document.frame.height > 100 * viewportHeight }

        // Read from the middle, where the panel fills the whole viewport.
        scrollView.contentView.scroll(to: NSPoint(x: 0, y: document.frame.height / 2))
        scrollView.reflectScrolledClipView(scrollView.contentView)
        for _ in 0 ..< 20 {
            hostingView.layoutSubtreeIfNeeded()
            await Task.yield()
        }
        trigger.yield(())
        try await layOut { polls.completed == 2 }
    }

    /// Budgets are a ratchet at the measured baseline plus 30%: 10 switches
    /// cost exactly 20 root body evaluations (one per window per switch)
    /// and no sidebar section recomputation. The headroom absorbs a stray
    /// framework re-evaluation, while any new per-switch invalidation source
    /// adds at least one root evaluation per switch (+10 here) and trips the
    /// gate. The section budget has no headroom because activation changes
    /// none of its inputs. Lower the budgets when render work shrinks; never
    /// raise them without profiling why the work grew.
    private enum Budget {
        static let switches = 10
        static let rootBodyEvaluations = 26
        static let sidebarSectionComputations = 0
    }

    @Test("key-window switching stays within the render work budget", arguments: [100, 500])
    func keyWindowSwitchingStaysWithinRenderWorkBudget(sessionCount: Int) async {
        let gate = await GateEnvironment(sessionCount: sessionCount)
        defer { gate.close() }

        RenderWorkCounters.beginRecording()
        for index in 0 ..< Budget.switches {
            await gate.activateWindow(index.isMultiple(of: 2) ? 1 : 0)
        }
        let counts = RenderWorkCounters.endRecording()

        #expect(
            counts.rootBodyEvaluations <= Budget.rootBodyEvaluations
        )
        #expect(
            counts.sidebarSectionComputations
                <= Budget.sidebarSectionComputations
        )
    }

    @Test("gate counters register render work")
    func gateCountersRegisterRenderWork() async {
        let gate = await GateEnvironment()
        defer { gate.close() }

        RenderWorkCounters.beginRecording()
        await gate.activateWindow(1)
        #expect(RenderWorkCounters.endRecording().rootBodyEvaluations > 0)

        RenderWorkCounters.beginRecording()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.01) {
            _ = WorkspaceSidebarModel.sections(in: gate.snapshot)
        }
        await gate.settle()
        #expect(
            RenderWorkCounters.endRecording().sidebarSectionComputations == 1
        )
    }
}

/// SwiftUI nodes expose these accessors without adopting NSAccessibilityProtocol.
@MainActor
private func accessibilityElement(
    _ identifier: String,
    attribute: String = "accessibilityIdentifier",
    in element: NSObject
) -> NSObject? {
    let id = element.responds(to: NSSelectorFromString(attribute))
        ? element.value(forKey: attribute) as? String : nil
    if id == identifier {
        return element
    }
    let children = element.responds(to: NSSelectorFromString("accessibilityChildren"))
        ? element.value(forKey: "accessibilityChildren") as? [NSObject] : nil
    for child in children ?? [] {
        if let match = accessibilityElement(identifier, attribute: attribute, in: child) {
            return match
        }
    }
    return nil
}

// MARK: - Harness

@MainActor
private final class GateEnvironment {
    let snapshot: WorkspaceSnapshot

    let windowModels: [GateWindowModel]
    private let windows: [NSWindow]
    let hostingViews: [NSHostingView<GateHarness>]
    let settingsStore: SettingsStore
    let flagStore: WorktreeFlagStore
    private let tempRoot: URL
    private let defaults: UserDefaults
    private let defaultsSuiteName: String
    private let sidebarToggleTarget = NSObject()

    init(
        sessionCount: Int = 4,
        worktreeCount: Int = 3,
        previewMode: SessionPreviewMode = .off
    ) async {
        let worktreeNames = (0 ..< worktreeCount).map { "worktree-\($0)" }
        let sessionNames = (0 ..< sessionCount).map { "session-\($0)" }
        var environment = makeWorkspaceEnvironment(
            hostConfig: { host in
                host.tmuxSessions = (sessionNames + worktreeNames).enumerated().map { index, name in
                    TmuxSessionSummary(
                        name: name,
                        managed: false,
                        windows: [],
                        serverPID: "101",
                        sessionID: "$\(index)",
                        createdAt: "1000"
                    )
                }
            },
            worktrees: worktreeNames.enumerated().map { index, name in
                { worktree in
                    worktree.name = name
                    worktree.branch = name
                    worktree.path = "/tmp/sidebar-fixture/\(name)"
                    worktree.tmuxSessionName = name
                    worktree.tmuxAttachMode = .direct
                    worktree.generation = String(format: "%032x", index + 1)
                }
            }
        )
        environment.snapshot.projects[0].scopedKey = "github.com/example/project"
        snapshot = environment.snapshot

        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(
            at: tempRoot,
            withIntermediateDirectories: true
        )
        defaultsSuiteName = testDefaultsSuite()
        defaults = UserDefaults(suiteName: defaultsSuiteName)!
        defaults.removePersistentDomain(forName: defaultsSuiteName)
        flagStore = WorktreeFlagStore(userDefaults: defaults)
        settingsStore = SettingsStore(
            configPipeline: LibghosttyConfigPipeline(
                paths: LibghosttyConfigPaths(
                    configDirectory: tempRoot.appendingPathComponent(
                        ".config",
                        isDirectory: true
                    )
                )
            ),
            userDefaults: defaults
        )

        var models: [GateWindowModel] = []
        var hostingViews: [NSHostingView<GateHarness>] = []
        var windows: [NSWindow] = []
        for index in 0 ..< 2 {
            let model = GateWindowModel(
                snapshot: environment.snapshot,
                selection: environment.selection,
                activeSession: WorkspaceTmuxSessionSelection(
                    hostID: environment.host.id,
                    name: sessionNames[index]
                ),
                isActive: index == 0,
                previewMode: previewMode
            )
            let hostingView = NSHostingView(
                rootView: GateHarness(
                    model: model,
                    settingsStore: settingsStore,
                    flagStore: flagStore,
                    defaults: defaults,
                    sidebarToggleTarget: sidebarToggleTarget
                )
            )
            let window = NSWindow(
                contentRect: NSRect(x: 0, y: 0, width: 1000, height: 700),
                styleMask: [.titled],
                backing: .buffered,
                defer: false
            )
            window.contentView = hostingView
            window.orderFront(nil)
            models.append(model)
            hostingViews.append(hostingView)
            windows.append(window)
        }
        windowModels = models
        self.hostingViews = hostingViews
        self.windows = windows
        await settle()
    }

    func activateWindow(_ index: Int) async {
        for (modelIndex, model) in windowModels.enumerated() {
            model.isActive = modelIndex == index
        }
        await settle()
    }

    func selectSession(_ index: Int) async {
        let model = windowModels[0]
        let session = WorkspaceTmuxSessionSelection(
            hostID: snapshot.hosts[0].id,
            name: "session-\(index)"
        )
        model.selection.select(
            .tmuxSession(hostID: session.hostID, name: session.name),
            in: snapshot
        )
        model.activeSession = session
        await settle(for: 0.001)
    }

    func selectWorktree(_ index: Int) async {
        let model = windowModels[0]
        let worktree = snapshot.worktrees[index]
        model.selection.select(.worktree(worktree.id), in: snapshot)
        model.activeSession = WorkspaceSidebarModel.tmuxSessionSelection(for: worktree)
        await settle(for: 0.001)
    }

    /// Scrolls one small step at a time, laying out after each, the way a
    /// trackpad scroll reaches SwiftUI.
    func scrollSidebar(steps: Int, by distance: CGFloat) throws {
        let scrollView = try sidebarScrollView()
        for step in 1 ... steps {
            scrollView.contentView.scroll(to: NSPoint(x: 0, y: CGFloat(step) * distance))
            scrollView.reflectScrolledClipView(scrollView.contentView)
            hostingViews[0].layoutSubtreeIfNeeded()
            hostingViews[0].displayIfNeeded()
        }
    }

    /// Delivers pointer movement straight to the sidebar window's hosting
    /// view; tracking areas do not fire for a test process's windows.
    func movePointer(toWindowY y: CGFloat) async {
        let view = hostingViews[0]
        guard let event = NSEvent.mouseEvent(
            with: .mouseMoved,
            location: NSPoint(x: 120, y: y),
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: view.window?.windowNumber ?? 0,
            context: nil,
            eventNumber: 0,
            clickCount: 0,
            pressure: 0
        ) else { return }
        view.mouseMoved(with: event)
        await settle(for: 0.01)
    }

    private func sidebarScrollView() throws -> NSScrollView {
        try #require(viewDescendants(of: hostingViews[0])
            .compactMap { $0 as? NSScrollView }
            .first { ($0.documentView?.bounds.height ?? 0) > $0.contentView.bounds.height })
    }

    func scrollSidebar(toBottom: Bool) async throws {
        let scrollView = try sidebarScrollView()
        let document = try #require(scrollView.documentView)
        scrollView.contentView.scroll(to: NSPoint(
            x: 0,
            y: toBottom ? document.bounds.height - scrollView.contentView.bounds.height : 0
        ))
        scrollView.reflectScrolledClipView(scrollView.contentView)
        await settle()
    }

    func pressSidebarRow(named name: String) async throws {
        let row = try #require(accessibilityElement(
            name,
            attribute: "accessibilityLabel",
            in: hostingViews[0]
        ))
        _ = row.perform(NSSelectorFromString("accessibilityPerformPress"))
        await settle()
        let selectedRow = try #require(accessibilityElement(
            name,
            attribute: "accessibilityLabel",
            in: hostingViews[0]
        ))
        #expect((selectedRow.value(forKey: "accessibilityValue") as? String)?
            .contains("Selected") == true)
    }

    func close() {
        for window in windows {
            window.orderOut(nil)
        }
        defaults.removePersistentDomain(forName: defaultsSuiteName)
        try? FileManager.default.removeItem(at: tempRoot)
    }

    func settle(for duration: TimeInterval = 0.05) async {
        for hostingView in hostingViews {
            hostingView.layoutSubtreeIfNeeded()
        }
        // A nested run loop cannot drain the main queue while this test holds it.
        try? await Task.sleep(for: .seconds(duration))
        for hostingView in hostingViews {
            hostingView.layoutSubtreeIfNeeded()
        }
    }
}

@MainActor
private final class GateWindowModel: ObservableObject {
    let snapshot: WorkspaceSnapshot
    let sidebarSectionCache = WorkspaceSidebarSectionCache()
    let previewMode: SessionPreviewMode
    let previewableSessionIDs: Set<String>
    var expandedPreviewIDs: Set<String> = []
    var previewBuilds = 0
    var previewMountChanges = 0
    @Published var selection: WorkspaceSelection
    @Published var activeSession: WorkspaceTmuxSessionSelection?
    @Published var columnVisibility: NavigationSplitViewVisibility = .all
    @Published var isCommandPalettePresented = false
    @Published var isActive: Bool

    init(
        snapshot: WorkspaceSnapshot,
        selection: WorkspaceSelection,
        activeSession: WorkspaceTmuxSessionSelection,
        isActive: Bool,
        previewMode: SessionPreviewMode
    ) {
        self.snapshot = snapshot
        self.selection = selection
        self.activeSession = activeSession
        self.isActive = isActive
        self.previewMode = previewMode
        previewableSessionIDs = Set(snapshot.hosts.flatMap { host in
            host.tmuxSessions
                .map { WorkspaceTmuxSessionSelection(hostID: host.id, name: $0.name).id }
        })
    }
}

private struct GateHarness: View {
    @ObservedObject var model: GateWindowModel
    let settingsStore: SettingsStore
    let flagStore: WorktreeFlagStore
    let defaults: UserDefaults
    let sidebarToggleTarget: AnyObject

    var body: some View {
        RootView(
            display: WorkspaceDisplayState(
                snapshot: model.snapshot,
                sidebarSectionCache: model.sidebarSectionCache,
                activeTmuxSession: model.activeSession,
                previewableTmuxSessionIDs: model.previewableSessionIDs,
                sessionPreviewMode: model.previewMode
            ),
            content: ContentBuilders(
                tmuxSessionContentBuilder: { _, _, _, _ in
                    AnyView(Color.clear)
                },
                tmuxSessionPreviewBuilder: { _, _ in
                    model.previewBuilds += 1
                    return AnyView(Color.clear.frame(height: 40))
                }
            ),
            handlers: InteractionHandlers(
                openTmuxSession: { model.activeSession = $0 },
                setTmuxSessionPreviewExpanded: { session, expanded in
                    model.previewMountChanges += 1
                    if expanded {
                        model.expandedPreviewIDs.insert(session.id)
                    } else {
                        model.expandedPreviewIDs.remove(session.id)
                    }
                }
            ),
            sidebarToggleTarget: sidebarToggleTarget,
            settingsStore: settingsStore,
            worktreeFlagStore: flagStore,
            selection: $model.selection,
            columnVisibility: $model.columnVisibility,
            isCommandPalettePresented: $model.isCommandPalettePresented
        )
        .defaultAppStorage(defaults)
        .environment(
            \.controlActiveState,
            model.isActive ? .key : .inactive
        )
    }
}
