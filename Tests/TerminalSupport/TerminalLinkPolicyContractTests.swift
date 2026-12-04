import Foundation
import GhosthubTerminalSupport
import Testing

private struct LinkFixture: Decodable {
    var schema_version: Int
    var notes: String
    var cases: [LinkCase]
}

private struct LinkCase: Decodable, CustomTestStringConvertible {
    var id: String
    var kind: String
    var host: String
    var input: String
    var expected: Expected

    var testDescription: String { id }

    struct Expected: Decodable {
        var action: String
        var url: String?
        var reason: String?
        var base: String?
        var candidates: [String]?
        var authority: String?
    }
}

private func loadFixture() throws -> LinkFixture {
    let root = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .appendingPathComponent("contracts")
    let manifest = try JSONSerialization.jsonObject(
        with: Data(contentsOf: root.appendingPathComponent("manifest.json"))
    ) as? [String: Any]
    let entries = manifest?["fixtures"] as? [[String: Any]] ?? []
    let entry = try #require(entries.first {
        $0["id"] as? String == "links.open-target.v1"
    })
    let path = try #require(entry["path"] as? String)
    return try JSONDecoder().decode(
        LinkFixture.self,
        from: Data(contentsOf: root.appendingPathComponent(path))
    )
}

struct TerminalLinkPolicyContractTests {
    @Test func fixtureIsTheCurrentSchema() throws {
        let fixture = try loadFixture()
        #expect(fixture.schema_version == 1)
        #expect(!fixture.notes.isEmpty)
        #expect(Set(fixture.cases.map(\.id)).count == fixture.cases.count)
    }

    @Test(arguments: try loadFixture().cases)
    private func decisionMatchesContract(_ testCase: LinkCase) throws {
        let kind = try #require(TerminalLinkKind(rawValue: testCase.kind))
        let host = try #require(TerminalLinkHost(rawValue: testCase.host))
        let decision = TerminalLinkPolicy.decide(
            testCase.input,
            kind: kind,
            host: host
        )
        let expected = testCase.expected
        switch expected.action {
        case "external":
            let url = try #require(expected.url)
            #expect(decision == .openExternally(url))
        case "refuse":
            let rawReason = try #require(expected.reason)
            let reason = try #require(
                TerminalLinkDecision.Refusal(rawValue: rawReason)
            )
            #expect(decision == .refuse(reason))
        case "preview":
            let rawBase = try #require(expected.base)
            let base = try #require(TerminalFileTarget.Base(rawValue: rawBase))
            let candidates = try #require(expected.candidates)
            #expect(decision == .preview(TerminalFileTarget(
                base: base,
                candidates: candidates,
                authority: expected.authority
            )))
        default:
            Issue.record("Unknown action \(expected.action)")
        }
    }
}
