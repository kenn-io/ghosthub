import Combine
import Foundation
import Testing
@testable import GhosthubTerminalSupport

private extension LibghosttyRuntimeState {
    func recordActions(
        _ actions: LibghosttyRuntimeActionEvent...
    ) {
        for action in actions {
            recordAction(action)
        }
    }
}

@MainActor
struct LibghosttyRuntimeStateTests {
    var state = LibghosttyRuntimeState()

    @Test("childExitSubject receives childExited actions")
    func childExitSubjectReceivesChildExitedAction() {
        let action = LibghosttyRuntimeActionEvent.childExited(
            exitCode: 0,
            runtimeMS: 5000
        )

        let received = collectEvents(from: state.childExitSubject) {
            state.recordAction(action)
        }

        #expect(received == [action])
    }

    @Test("childExitSubject ignores non-child actions")
    func childExitSubjectDoesNotReceiveNonChildActions() {
        let received = collectEvents(from: state.childExitSubject) {
            state.recordActions(
                .quit, .ringBell, .render, .newSplit(.right)
            )
        }

        #expect(received.isEmpty)
    }

    @Test("splitActionSubject receives split actions")
    func splitActionSubjectReceivesSplitActions() {
        let received = collectEvents(from: state.splitActionSubject) {
            state.recordAction(
                .newSplit(.right), sourceSurfaceIdentity: 41
            )
            state.recordAction(.gotoSplit(.left))
            state.recordAction(.resizeSplit(.up, 10))
            state.recordAction(.equalizeSplits)
            state.recordAction(.toggleSplitZoom)
        }

        let expected: [LibghosttyRuntimeSplitAction] = [
            LibghosttyRuntimeSplitAction(
                action: .newSplit(.right),
                sourceSurfaceIdentity: 41
            ),
            LibghosttyRuntimeSplitAction(action: .gotoSplit(.left)),
            LibghosttyRuntimeSplitAction(action: .resizeSplit(.up, 10)),
            LibghosttyRuntimeSplitAction(action: .equalizeSplits),
            LibghosttyRuntimeSplitAction(action: .toggleSplitZoom),
        ]
        #expect(received == expected)
    }

    @Test("splitActionSubject ignores non-split actions")
    func splitActionSubjectDoesNotReceiveNonSplitActions() {
        let received = collectEvents(from: state.splitActionSubject) {
            state.recordActions(
                .quit, .render,
                .childExited(exitCode: 1, runtimeMS: 100),
                .setTitle("foo")
            )
        }

        #expect(received.isEmpty)
    }
}
