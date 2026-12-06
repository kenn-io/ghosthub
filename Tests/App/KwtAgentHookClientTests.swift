import Foundation
import GhosthubUI
import Testing
@testable import GhosthubApp

@Suite("kwt agent-hook client")
struct KwtAgentHookClientTests {
    private static let marker = "GHOSTHUB_KWT_AGENT_HOOK_JSON\n"

    @Test("builds status, install, and replace commands")
    func commands() {
        let prelude = "ghosthub_kwt_path=/opt/kwt; "
        #expect(
            KwtAgentHookClient.command(.status, binaryPrelude: prelude)
                .hasSuffix("agent-hook status --json")
        )
        #expect(
            KwtAgentHookClient.command(.install, binaryPrelude: prelude)
                .hasSuffix("agent-hook install --json")
        )
        #expect(
            KwtAgentHookClient.command(.replace, binaryPrelude: prelude)
                .hasSuffix("agent-hook install --replace --json")
        )
    }

    @Test("decodes status payload with and without foreign hooks")
    func decodesForeignEntries() throws {
        let payload = """
        {"agents":[
          {
            "agent":"claude",
            "display_name":"Claude Code",
            "available":true,
            "installed":false,
            "current":false,
            "foreign":[
              {
                "event":"Stop",
                "command":"kwt agent-hook run --agent claude --source kwt-tmux-agent-state",
                "managed_by":"skillshare"
              }
            ]
          },
          {
            "agent":"codex",
            "display_name":"Codex",
            "available":true,
            "installed":true,
            "current":true
          }
        ]}
        """
        let statuses = try KwtAgentHookClient.decode(
            (status: 0, stdout: Self.marker + payload),
            action: .status,
            hostLabel: "This Mac"
        )
        #expect(statuses.count == 2)
        #expect(statuses[0].hasForeignHooks)
        #expect(statuses[0].foreignOwnerLabel == "Managed by skillshare")
        #expect(statuses[0].foreign == [
            AgentHookForeignEntry(
                event: "Stop",
                command: "kwt agent-hook run --agent claude --source kwt-tmux-agent-state",
                managedBy: "skillshare"
            ),
        ])
        #expect(!statuses[1].hasForeignHooks)
        #expect(statuses[1].current)
    }

    @Test("install accepts non-zero exit when kwt skips foreign hooks and emits status JSON")
    func installDecodesForeignHookStatusOnNonZeroExit() throws {
        let payload = """
        {"agents":[
          {
            "agent":"claude",
            "display_name":"Claude Code",
            "available":true,
            "installed":false,
            "current":false,
            "foreign":[
              {"event":"Stop","command":"kwt agent-hook run --agent claude --source kwt-tmux-agent-state","managed_by":"skillshare"}
            ]
          },
          {
            "agent":"codex",
            "display_name":"Codex",
            "available":true,
            "installed":true,
            "current":true
          }
        ]}
        """
        let statuses = try KwtAgentHookClient.decode(
            (status: 1, stdout: Self.marker + payload),
            action: .install,
            hostLabel: "Build Server"
        )
        #expect(statuses.count == 2)
        #expect(statuses[0].hasForeignHooks)
        #expect(statuses[1].current)
    }

    @Test("non-zero exit still fails when no foreign hooks were reported or during replace/status")
    func nonZeroExitThrowsWithoutForeignInstallResult() {
        let cleanPayload = """
        {"agents":[{"agent":"claude","display_name":"Claude Code","available":true,"installed":false,"current":false}]}
        """
        let foreignPayload = """
        {"agents":[{"agent":"claude","display_name":"Claude Code","available":true,"installed":false,"current":false,"foreign":[{"event":"Stop","command":"kwt","managed_by":"skillshare"}]}]}
        """

        #expect(throws: KwtAgentHookError(action: .install, host: "This Mac")) {
            _ = try KwtAgentHookClient.decode(
                (status: 1, stdout: Self.marker + cleanPayload),
                action: .install,
                hostLabel: "This Mac"
            )
        }
        #expect(throws: KwtAgentHookError(action: .install, host: "This Mac")) {
            _ = try KwtAgentHookClient.decode(
                (status: 255, stdout: Self.marker + foreignPayload),
                action: .install,
                hostLabel: "This Mac"
            )
        }
        #expect(throws: KwtAgentHookError(action: .replace, host: "This Mac")) {
            _ = try KwtAgentHookClient.decode(
                (status: 1, stdout: Self.marker + foreignPayload),
                action: .replace,
                hostLabel: "This Mac"
            )
        }
        #expect(throws: KwtAgentHookError(action: .status, host: "This Mac")) {
            _ = try KwtAgentHookClient.decode(
                (status: 1, stdout: Self.marker + foreignPayload),
                action: .status,
                hostLabel: "This Mac"
            )
        }
    }
}
