import Foundation
import GhosthubTransport
import Synchronization
import Testing
@testable import GhosthubApp

private struct CapturedAccountCommand: Equatable, Sendable {
    var executable: String
    var arguments: [String]
    var timeout: TimeInterval
    var environmentOverrides: [String: String]
}

@Suite("Account command runner")
struct AccountCommandRunnerTests {
    @Test("local commands run through the configured account login shell")
    func localLoginShell() {
        let captured = Mutex<CapturedAccountCommand?>(nil)
        let runner = AccountCommandRunner(
            processRunner: { executable, arguments, timeout, overrides in
                captured.withLock { value in
                    value = CapturedAccountCommand(
                        executable: executable,
                        arguments: arguments,
                        timeout: timeout,
                        environmentOverrides: overrides
                    )
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: "ready\n",
                    stderr: "note\n"
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )

        let result = runner.runLocalLoginShell(
            command: "printf ready",
            timeout: 4
        )

        #expect(result == AccountCommandOutput(
            status: 0,
            stdout: "ready\n",
            stderr: "note\n"
        ))
        #expect(captured.withLock { $0?.executable } == "/bin/account-shell")
        #expect(captured.withLock { $0?.arguments.first } == "-lc")
        #expect(captured.withLock { $0?.arguments.last }?.contains("printf ready") == true)
        #expect(captured.withLock { $0?.timeout } == 4)
    }

    @Test("remote commands keep SSH output streams separate and use supplied routing")
    func remoteLoginShell() {
        let captured = Mutex<CapturedAccountCommand?>(nil)
        let runner = AccountCommandRunner(
            processRunner: { executable, arguments, timeout, overrides in
                captured.withLock { value in
                    value = CapturedAccountCommand(
                        executable: executable,
                        arguments: arguments,
                        timeout: timeout,
                        environmentOverrides: overrides
                    )
                }
                return AccountCommandOutput(
                    status: 17,
                    stdout: "protocol\n",
                    stderr: "diagnostic\n"
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )
        let host = SSHHostInfo(
            user: "dev",
            hostname: "build.example",
            port: 2222
        )

        let result = runner.runRemoteLoginShell(
            host: host,
            connectionArguments: ["-F", "/tmp/ssh config"],
            command: "printf remote",
            timeout: 6
        )

        #expect(result.status == 17)
        #expect(result.stdout == "protocol\n")
        #expect(result.stderr == "diagnostic\n")
        let command = captured.withLock { $0?.arguments.last } ?? ""
        #expect(command.contains("/usr/bin/ssh"))
        #expect(command.contains("BatchMode=yes"))
        #expect(command.contains("/tmp/ssh config"))
        #expect(command.contains("2222"))
        #expect(command.contains("dev@build.example"))
        #expect(command.contains("${SHELL:-/bin/sh}"))
    }

    @Test("idempotent remote commands retry a refused multiplexed session")
    func remoteLoginShellRetriesRefusedSession() {
        let attempts = Mutex(0)
        let runner = AccountCommandRunner(
            processRunner: { _, _, _, _ in
                let attempt = attempts.withLock { value in
                    value += 1
                    return value
                }
                if attempt == 1 {
                    return AccountCommandOutput(
                        status: 255,
                        stdout: "",
                        stderr: """
                        mux_client_request_session: session request failed: Session open refused by peer
                        Connection closed by UNKNOWN port 65535
                        """
                    )
                }
                return AccountCommandOutput(
                    status: 0,
                    stdout: "ready\n",
                    stderr: ""
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )

        let result = runner.runRemoteLoginShell(
            host: SSHHostInfo(
                user: "dev",
                hostname: "build.example",
                port: 22
            ),
            connectionArguments: ["-S", "/tmp/kwt.sock"],
            command: "printf ready",
            timeout: 6,
            retryPolicy: .idempotent
        )

        #expect(result.status == 0)
        #expect(result.stdout == "ready\n")
        #expect(attempts.withLock { $0 } == 2)
    }

    @Test("remote commands do not retry refused sessions by default")
    func remoteLoginShellDoesNotRetryRefusedSessionByDefault() {
        let attempts = Mutex(0)
        let runner = AccountCommandRunner(
            processRunner: { _, _, _, _ in
                attempts.withLock { $0 += 1 }
                return AccountCommandOutput(
                    status: 255,
                    stdout: "",
                    stderr: """
                    mux_client_request_session: session request failed: Session open refused by peer
                    Connection closed by UNKNOWN port 65535
                    """
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )

        let result = runner.runRemoteLoginShell(
            host: SSHHostInfo(
                user: "dev",
                hostname: "build.example",
                port: 22
            ),
            connectionArguments: ["-S", "/tmp/kwt.sock"],
            command: "printf ready",
            timeout: 6
        )

        #expect(result.status == 255)
        #expect(attempts.withLock { $0 } == 1)
    }

    @Test("remote commands do not retry other SSH failures")
    func remoteLoginShellDoesNotRetryOtherFailures() {
        let attempts = Mutex(0)
        let runner = AccountCommandRunner(
            processRunner: { _, _, _, _ in
                attempts.withLock { $0 += 1 }
                return AccountCommandOutput(
                    status: 255,
                    stdout: "",
                    stderr: "Permission denied (publickey).\n"
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )

        let result = runner.runRemoteLoginShell(
            host: SSHHostInfo(
                user: "dev",
                hostname: "build.example",
                port: 22
            ),
            connectionArguments: ["-S", "/tmp/kwt.sock"],
            command: "printf ready",
            timeout: 6,
            retryPolicy: .idempotent
        )

        #expect(result.status == 255)
        #expect(attempts.withLock { $0 } == 1)
    }

    @Test("remote commands bound refused session retries")
    func remoteLoginShellBoundsRefusedSessionRetries() {
        let attempts = Mutex(0)
        let runner = AccountCommandRunner(
            processRunner: { _, _, _, _ in
                attempts.withLock { $0 += 1 }
                return AccountCommandOutput(
                    status: 255,
                    stdout: "",
                    stderr: """
                    mux_client_request_session: session request failed: Session open refused by peer
                    Connection closed by UNKNOWN port 65535
                    """
                )
            },
            loginShellProvider: { "/bin/account-shell" },
            sessionBudget: SSHSessionBudget(sleep: { _ in })
        )

        let result = runner.runRemoteLoginShell(
            host: SSHHostInfo(
                user: "dev",
                hostname: "build.example",
                port: 22
            ),
            connectionArguments: ["-S", "/tmp/kwt.sock"],
            command: "printf ready",
            timeout: 6,
            retryPolicy: .idempotent
        )

        #expect(result.status == 255)
        #expect(attempts.withLock { $0 } == SSHSessionBudget.maximumRefusalAttempts)
    }

    @Test("subprocesses do not inherit enclosing multiplexer clients")
    func sanitizedEnvironment() {
        let sanitized = AccountCommandRunner.sanitizedProcessEnvironment([
            "PATH": "/usr/bin",
            "TMUX": "/tmp/tmux-501/default,1,0",
            "TMUX_PANE": "%3",
            "HERDR_ENV": "production",
            "HERDR_SESSION": "review",
            "HERDR_SOCKET_PATH": "/tmp/herdr.sock",
            "HERDR_CLIENT_SOCKET_PATH": "/tmp/herdr-client.sock",
            "HERDR_PANE_ID": "pane-1",
            "HERDR_TAB_ID": "tab-1",
            "HERDR_WORKSPACE_ID": "workspace-1",
            "HERDR_BIN_PATH": "/usr/bin/herdr",
            "HERDR_ACTIVE_WORKSPACE_ID": "workspace-1",
            "HERDR_ACTIVE_TAB_ID": "tab-1",
            "HERDR_ACTIVE_PANE_ID": "pane-1",
            "HERDR_ACTIVE_PANE_CWD": "/tmp/review",
            "HC_SESSION": "review",
            "HC_SOCKET": "/tmp/core.sock",
            "HC_TERMINAL_ID": "t7",
            "HC_TERMINAL_SOCKET": "/tmp/core.sock",
            "ZELLIJ": "0",
            "ZELLIJ_PANE_ID": "7",
            "ZELLIJ_SESSION_NAME": "review",
        ])

        #expect(sanitized == ["PATH": "/usr/bin"])
    }

    @Test("callers can reserve bounded headroom for expanded protocols")
    func configurableOutputLimit() {
        let rejected = AccountCommandRunner.runProcess(
            executable: "/usr/bin/printf",
            arguments: ["123456789"],
            timeout: 1,
            maximumOutputBytes: 8
        )
        let accepted = AccountCommandRunner.runProcess(
            executable: "/usr/bin/printf",
            arguments: ["123456789"],
            timeout: 1,
            maximumOutputBytes: 16
        )

        #expect(rejected.status == AccountCommandRunner.outputExceededStatus)
        #expect(rejected.stdout.isEmpty)
        #expect(accepted.status == 0)
        #expect(accepted.stdout == "123456789")
    }

    @Test("a standard output sink receives every byte, including NUL")
    func standardOutputSinkReceivesBinary() {
        let received = Mutex(Data())
        let result = AccountCommandRunner.runProcess(
            executable: "/bin/sh",
            arguments: ["-c", "printf 'a\\000b'; head -c 200000 /dev/zero"],
            timeout: 5,
            maximumOutputBytes: 16,
            standardOutputSink: { chunk in
                received.withLock { $0.append(chunk) }
                return true
            }
        )

        #expect(result.status == 0)
        #expect(result.stdout.isEmpty)
        let bytes = received.withLock { $0 }
        #expect(bytes.count == 200_003)
        #expect(Array(bytes.prefix(3)) == [0x61, 0x00, 0x62])
    }

    @Test("continuous output still respects cancellation and deadlines", arguments: [true, false])
    func interruptContinuousOutput(cancel: Bool) async {
        let result = await Task.detached {
            AccountCommandRunner.runProcess(
                executable: "/usr/bin/yes",
                arguments: [],
                timeout: cancel ? 5 : 0.2,
                standardOutputSink: { _ in
                    if cancel {
                        withUnsafeCurrentTask { $0?.cancel() }
                    }
                    return true
                }
            )
        }.value

        #expect(result
            .status ==
            (cancel ? AccountCommandRunner.cancelledStatus : AccountCommandRunner.timedOutStatus))
    }

    @Test("closing both pipes does not finish a running command")
    func deadlineAfterEOF() {
        let result = AccountCommandRunner.runProcess(
            executable: "/bin/sh",
            arguments: ["-c", "exec 1>&- 2>&-; exec sleep 5"],
            timeout: 0.2
        )

        #expect(result.status == AccountCommandRunner.timedOutStatus)
    }

    @Test("a sink that refuses output stops the process")
    func standardOutputSinkStopsProcess() {
        let started = Date()
        let result = AccountCommandRunner.runProcess(
            executable: "/bin/sh",
            arguments: ["-c", "printf start; exec sleep 30"],
            timeout: 20,
            standardOutputSink: { _ in false }
        )

        #expect(result.status == AccountCommandRunner.outputExceededStatus)
        #expect(Date().timeIntervalSince(started) < 10)
    }
}
