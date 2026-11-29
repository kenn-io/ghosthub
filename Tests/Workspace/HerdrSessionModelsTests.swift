import Foundation
import Testing
@testable import GhosthubWorkspace

@Suite("Herdr session models")
struct HerdrSessionModelsTests {
    @Test("selection identity is scoped by host and exact session name")
    func selectionIdentity() {
        let hostID = UUID(uuidString: "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE")!
        let selection = WorkspaceHerdrSessionSelection(
            hostID: hostID,
            name: "review"
        )

        #expect(selection.id == "\(hostID.uuidString):review")
    }
}
