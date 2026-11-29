import Foundation
import Testing
@testable import GhosthubWorkspace

struct SurfaceKeyTests {
    let hostID = UUID()
    let worktreeID = UUID()

    @Test("scoped key includes host worktree target and leaf")
    func scopedKeyIncludesHostWorktreeTargetAndLeaf() {
        let leafID = UUID()
        let key = SurfaceKey(
            worktreeID: worktreeID,
            hostID: hostID,
            target: .worktreeShell,
            leafID: leafID
        )

        let expected = "surface:"
            + "\(hostID.uuidString):"
            + "\(worktreeID.uuidString):"
            + "worktreeShell:"
            + leafID.uuidString
        #expect(
            key.scopedKey == expected
        )
    }

    @Test("scoped key uses console and root sentinels")
    func scopedKeyUsesConsoleAndRootSentinels() {
        let key = SurfaceKey(
            worktreeID: nil,
            hostID: hostID,
            target: .console
        )

        #expect(
            key.scopedKey ==
                "surface:\(hostID.uuidString):console:console:root"
        )
    }

    @Test("Herdr session keys have their own surface target")
    func herdrSessionSurfaceTarget() {
        let key = SurfaceKey(
            worktreeID: nil,
            hostID: hostID,
            target: .herdrSession
        )

        #expect(
            key.scopedKey
                == "surface:\(hostID.uuidString):console:herdrSession:root"
        )
    }
}
