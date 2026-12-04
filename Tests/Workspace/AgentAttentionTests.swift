import Foundation
import GhosthubWorkspace
import Testing

@Suite("Agent attention")
struct AgentAttentionTests {
    @Test("parses values written by kwt agent-hook", arguments: [
        ("done 1800000000 claude", AgentHookState.done, 1_800_000_000, "claude"),
        ("approval 17 codex", AgentHookState.approval, 17, "codex"),
    ])
    func parsesHookValue(value: String, state: AgentHookState, stamp: Int, agent: String) {
        #expect(
            TmuxPaneAgentState(paneID: "%3", optionValue: value)
                == TmuxPaneAgentState(paneID: "%3", state: state, stamp: stamp, agent: agent)
        )
    }

    @Test("ignores values the hook would not write", arguments: [
        "", "done", "done 12", "sleeping 12 claude", "done soon claude", "done 0 claude",
        "done 12 claude extra",
    ])
    func rejectsForeignValue(value: String) {
        #expect(TmuxPaneAgentState(paneID: "%3", optionValue: value) == nil)
    }

    @Test("a pending approval or question outranks a finished turn and survives acknowledgement")
    func blockedPanesAlwaysShow() {
        let session = summary([
            pane("%1", .done, 300, "claude"),
            pane("%2", .input, 100, "codex"),
            pane("%3", .approval, 50, "gemini"),
        ])

        #expect(session.agentAttention(acknowledgedDoneStamp: 999) == .approval(agent: "gemini"))
        #expect(
            summary([pane("%2", .input, 100, "codex"), pane("%1", .done, 300, "claude")])
                .agentAttention(acknowledgedDoneStamp: 999) == .input(agent: "codex")
        )
    }

    @Test("a finished turn shows until acknowledged, then a working agent shows")
    func finishedTurnAcknowledgement() {
        let session = summary([
            pane("%1", .done, 200, "claude"),
            pane("%2", .working, 250, "codex"),
        ])

        #expect(session.agentAttention(acknowledgedDoneStamp: nil) == .finished(agent: "claude"))
        #expect(session.agentAttention(acknowledgedDoneStamp: 199) == .finished(agent: "claude"))
        #expect(session.agentAttention(acknowledgedDoneStamp: 200) == .working(agent: "codex"))
        #expect(session.latestAgentDoneStamp == 200)
        #expect(summary([pane("%1", .done, 200, "claude")])
            .agentAttention(acknowledgedDoneStamp: 200) == nil)
    }

    @Test("a replacement session with the same name has its own acknowledgement key")
    func acknowledgementKeyTracksIdentity() {
        let host = UUID()
        var original = summary([])
        original.sessionID = "$1"
        original.createdAt = "100"
        var replacement = original
        replacement.sessionID = "$2"
        replacement.createdAt = "200"

        #expect(original.agentAttentionKey(hostID: host) != replacement
            .agentAttentionKey(hostID: host))
        #expect(original.agentAttentionKey(hostID: host) == original
            .agentAttentionKey(hostID: host))
    }

    @Test("labels name the agent and the reason")
    func labels() {
        #expect(AgentAttention.approval(agent: "claude").label == "Claude needs approval")
        #expect(AgentAttention.approval(agent: "claude-code").label == "Claude needs approval")
        #expect(AgentAttention.input(agent: "codex").label == "Codex is waiting for input")
        #expect(AgentAttention.finished(agent: "muse").label == "Muse finished")
    }

    @Test("RFC 3339 timestamps parse to exact integer nanoseconds across precisions and offsets")
    func rexTimestampNanoseconds() {
        // 2026-06-15T12:00:00Z = 1781524800 seconds
        let baseSec: Int64 = 1_781_524_800
        #expect(
            RexTimestampParser.nanoseconds(from: "2026-06-15T12:00:00Z")
                == baseSec * 1_000_000_000
        )
        #expect(
            RexTimestampParser.nanoseconds(from: "2026-06-15T06:00:00.428-06:00")
                == baseSec * 1_000_000_000 + 428_000_000
        )
        #expect(
            RexTimestampParser.nanoseconds(from: "2026-06-15T06:00:00.437729-06:00")
                == baseSec * 1_000_000_000 + 437_729_000
        )
        // Distinct nanosecond timestamps at ~1.78e18 ns must not collide under IEEE 754 rounding.
        let nsA = RexTimestampParser.nanoseconds(from: "2026-06-15T12:00:00.123456788Z")
        let nsB = RexTimestampParser.nanoseconds(from: "2026-06-15T12:00:00.123456789Z")
        #expect(nsA == baseSec * 1_000_000_000 + 123_456_788)
        #expect(nsB == baseSec * 1_000_000_000 + 123_456_789)
        #expect(nsA != nsB)
        #expect(RexTimestampParser.nanoseconds(from: "2026-06-15T14:30:00+02:30")
            == baseSec * 1_000_000_000)
        // Invalid timestamps return nil.
        for bad in ["", "2026-06-15", "2026-06-15T12:00:00", "2026-02-30T12:00:00Z", "not-a-date"] {
            #expect(RexTimestampParser.nanoseconds(from: bad) == nil)
        }
    }

    @Test(
        "Rex Program Status records map to attention states with approval > input > done > working"
    )
    func rexProgramStatusMappingAndPriority() {
        let auth = RexProgramStatus(
            state: "blocked", kind: "auth", app: "claude-code",
            updatedAt: "2026-06-15T12:00:01Z"
        )
        let permission = RexProgramStatus(
            state: "blocked", kind: "permission", app: "codex",
            updatedAt: "2026-06-15T12:00:02Z"
        )
        let question = RexProgramStatus(
            state: "blocked", kind: "question", app: "codex", effectiveApp: "claude-code",
            updatedAt: "2026-06-15T12:00:03Z"
        )
        let unknownBlocked = RexProgramStatus(
            state: "blocked", kind: "future-kind", app: "gemini",
            updatedAt: "2026-06-15T12:00:04Z"
        )
        let done = RexProgramStatus(
            state: "done", app: "codex",
            updatedAt: "2026-06-15T12:00:05.500Z"
        )
        let errored = RexProgramStatus(
            state: "error", app: "claude-code",
            updatedAt: "2026-06-15T12:00:06.250Z"
        )
        let working = RexProgramStatus(
            state: "working", app: "claude-code",
            updatedAt: "2026-06-15T12:00:07Z"
        )
        let idle = RexProgramStatus(
            state: "idle", app: "claude-code",
            updatedAt: "2026-06-15T12:00:08Z"
        )

        func rexRow(_ statuses: [String: [String: RexProgramStatus]]?) -> BackendTerminalSummary {
            BackendTerminalSummary(
                kind: .rex, address: "session:a", title: "work", detail: "1 window",
                rexWindowIDs: ["window:1"], rexStatusesByBlock: statuses
            )
        }

        // Omitted statuses (old server) yields nil.
        #expect(rexRow(nil).rexAgentAttention(acknowledgedDoneStamp: nil) == nil)
        // Idle and unknown states produce no badge.
        #expect(rexRow(["block:1": ["kwt": idle]])
            .rexAgentAttention(acknowledgedDoneStamp: nil) == nil)

        // Approval outranks everything and survives acknowledgement; newest approval wins.
        let all = rexRow([
            "block:1": ["kwt": auth, "native": permission],
            "block:2": ["kwt": question, "w": working],
            "block:3": ["kwt": done],
        ])
        #expect(all
            .rexAgentAttention(acknowledgedDoneStamp: Int64.max) == .approval(agent: "codex"))

        // Input outranks done/working; effective_app overrides app when present; unknown blocked
        // kind maps to input.
        let inputPreferringEffective = rexRow(["block:1": ["kwt": question, "d": done]])
        #expect(inputPreferringEffective.rexAgentAttention(acknowledgedDoneStamp: nil)
            == .input(agent: "claude-code"))
        let inputUnknownKind = rexRow(["block:1": ["kwt": unknownBlocked]])
        #expect(inputUnknownKind.rexAgentAttention(acknowledgedDoneStamp: nil)
            == .input(agent: "gemini"))

        // Done/error map to finished, acknowledge at exact nanosecond stamp, then fall back to
        // working.
        let doneAndWorking = rexRow([
            "block:1": ["kwt": done],
            "block:2": ["kwt": errored, "w": working],
        ])
        let newestDoneStamp = RexTimestampParser.nanoseconds(from: errored.updatedAt)!
        #expect(doneAndWorking.latestRexAgentDoneStamp == newestDoneStamp)
        #expect(doneAndWorking.rexAgentAttention(acknowledgedDoneStamp: nil)
            == .finished(agent: "claude-code"))
        #expect(doneAndWorking.rexAgentAttention(acknowledgedDoneStamp: newestDoneStamp - 1)
            == .finished(agent: "claude-code"))
        #expect(doneAndWorking.rexAgentAttention(acknowledgedDoneStamp: newestDoneStamp)
            == .working(agent: "claude-code"))

        // Acknowledgement key distinguishes Rex sessions and hosts.
        let hostA = UUID()
        let hostB = UUID()
        #expect(rexRow([:]).rexAgentAttentionKey(hostID: hostA)
            != rexRow([:]).rexAgentAttentionKey(hostID: hostB))
    }

    private func summary(_ panes: [TmuxPaneAgentState]) -> TmuxSessionSummary {
        TmuxSessionSummary(
            name: "desk", socketName: "kwt", managed: false, windows: [],
            serverPID: "10", sessionID: "$1", createdAt: "100", agentPanes: panes
        )
    }

    private func pane(
        _ id: String, _ state: AgentHookState, _ stamp: Int, _ agent: String
    ) -> TmuxPaneAgentState {
        TmuxPaneAgentState(paneID: id, state: state, stamp: stamp, agent: agent)
    }
}
