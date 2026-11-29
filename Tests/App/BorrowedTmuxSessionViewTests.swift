import AppKit
import GhosthubTmux
import GhosthubWorkspace
import SwiftUI
import Testing
@testable import GhosthubApp

@MainActor
struct BorrowedTmuxSessionViewTests {
    @Test("reconnecting presentation promises automatic recovery")
    func reconnectingPresentation() {
        let view = makeView(
            recoveryState: .reconnecting(
                message:
                "Waiting for build-box. Ghosthub will reconnect automatically."
            )
        )

        #expect(view.recoveryTitle == "Connection interrupted")
        #expect(view.showsReconnectProgress)
        #expect(view.primaryRecoveryActionTitle == "Reconnect Now")
        #expect(!view.showsReviewConnection)
        #expect(view.showsHostSettingsAction)
    }

    @Test("attention presentation stops promising automatic recovery")
    func attentionPresentation() {
        let view = makeView(
            recoveryState: .needsAttention(
                message: "SSH authentication is required.",
                canReviewConnection: true
            )
        )

        #expect(view.recoveryTitle == "Connection needs attention")
        #expect(!view.showsReconnectProgress)
        #expect(view.showsReviewConnection)
        #expect(view.showsHostSettingsAction)
    }

    @Test("changed host identity does not offer ineffective native review")
    func changedHostIdentityPresentation() {
        let view = makeView(
            recoveryState: .needsAttention(
                message: "Verify the host and update its known-hosts entry.",
                canReviewConnection: false
            )
        )

        #expect(!view.showsReviewConnection)
        #expect(view.primaryRecoveryActionTitle == "Reconnect Now")
        #expect(view.showsHostSettingsAction)
    }

    @Test("a profile command retry requires explicit confirmation")
    func profileCommandRetryRequiresConfirmation() {
        let retainedCommand = "printf '%s\\n' 'retained command' -- --literal"
        let view = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "build-box",
            isRemoteHost: true,
            connectionState: .disconnected(
                reason: "The launch command may have already run."
            ),
            retryRequiresConfirmation: true,
            retryCommand: retainedCommand,
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onConfirmedRetryRequest: {},
            onHostSettingsRequest: {}
        )

        #expect(view.retryRequiresConfirmation)
        #expect(view.recoveryActionTitle == "Retry Command")
        #expect(view.retryConfirmationCommand == retainedCommand)
    }

    @Test("an exited tmux client is presented as a closed session")
    func endedSessionPresentation() {
        let view = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "build-box",
            isRemoteHost: true,
            connectionState: .disconnected(
                reason: "The tmux client exited."
            ),
            sessionClosed: true,
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onHostSettingsRequest: {}
        )

        #expect(view.disconnectionTitle == "Session ended")
        #expect(view.recoveryActionTitle == "Reopen")
        #expect(!view.showsHostSettingsAction)
    }

    @Test("a closed attachment does not claim the session ended")
    func closedAttachmentPresentation() {
        let view = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "build-box",
            isRemoteHost: true,
            connectionState: .disconnected(
                reason: "The tmux attachment closed."
            ),
            attachmentClosure: .detached,
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onHostSettingsRequest: {}
        )

        #expect(view.disconnectionTitle == "Attachment closed")
        #expect(view.recoveryActionTitle == "Reconnect")
        #expect(!view.showsHostSettingsAction)
    }

    @Test("a failed remote attachment offers host settings")
    func remoteAttachmentFailureShowsHostSettings() {
        let view = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "build-box",
            isRemoteHost: true,
            connectionState: .disconnected(reason: "SSH connection failed"),
            attachmentClosure: .processExited(code: 1),
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onHostSettingsRequest: {}
        )

        #expect(view.disconnectionTitle == "Unable to attach")
        #expect(view.disconnectionReason == "SSH connection failed")
        #expect(view.recoveryActionTitle == "Retry")
        #expect(view.showsHostSettingsAction)
    }

    @Test("local attachment failures do not offer remote host settings")
    func localFailureDoesNotShowHostSettings() {
        let view = BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "This Mac",
            isRemoteHost: false,
            connectionState: .disconnected(reason: "tmux unavailable"),
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onHostSettingsRequest: {}
        )

        #expect(!view.showsHostSettingsAction)
    }

    private func makeView(
        recoveryState: NativeSessionRecoveryState?
    ) -> BorrowedTmuxSessionView {
        BorrowedTmuxSessionView(
            handle: BorrowedTmuxSessionHandle(
                id: UUID(), hostID: UUID(), name: "editor", surfaceID: UUID()
            ),
            hostName: "build-box",
            isRemoteHost: true,
            connectionState: .disconnected(reason: nil),
            recoveryState: recoveryState,
            surface: { nil },
            onCloseRequest: {},
            onRetryRequest: {},
            onReconnectNow: {},
            onReviewConnection: {},
            onHostSettingsRequest: {}
        )
    }
}
