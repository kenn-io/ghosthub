import Darwin
import Foundation
import GhosthubHerdr
import GhosthubTmux
import GhosthubTransport
import GhosthubZellij

struct AccountCommandOutput: Equatable, Sendable {
    var status: Int32
    var stdout: String
    var stderr: String

    /// A remote command was requested without kwt-reviewed SSH arguments.
    /// Callers must borrow a lease first; this never reaches OpenSSH.
    static let leaseRequired = AccountCommandOutput(
        status: 255,
        stdout: "",
        stderr: "ssh_lease_required: remote commands need a kwt SSH lease"
    )
}

/// Runs synchronous work that blocks (processes, SSH commands, session
/// waits) as a task on dispatch threads instead of Swift's shared worker
/// pool. That pool has one thread per core, and a command waiting for an
/// SSH session can need async work, such as leasing another master, that
/// only the pool runs. The work is still a task, so `Task.isCancelled`
/// reports its caller's cancellation.
enum BlockingTask {
    /// Runs each job on a global dispatch queue. A queue adds threads when
    /// its running ones block, which the shared pool never does.
    private final class Executor: TaskExecutor {
        private let queue: DispatchQueue

        init(qos: DispatchQoS.QoSClass) {
            queue = DispatchQueue.global(qos: qos)
        }

        func enqueue(_ job: consuming ExecutorJob) {
            let job = UnownedJob(job)
            let executor = asUnownedTaskExecutor()
            queue.async { job.runSynchronously(on: executor) }
        }
    }

    private static let userInitiated = Executor(qos: .userInitiated)
    private static let utility = Executor(qos: .utility)
    private static let background = Executor(qos: .background)
    private static let standard = Executor(qos: .default)

    static func run<Value: Sendable>(
        priority: TaskPriority = .utility,
        _ operation: @escaping @Sendable () -> Value
    ) async -> Value {
        let task = detached(priority: priority, operation)
        return await withTaskCancellationHandler {
            await task.value
        } onCancel: {
            task.cancel()
        }
    }

    static func runThrowing<Value: Sendable>(
        priority: TaskPriority = .utility,
        _ operation: @escaping @Sendable () throws -> Value
    ) async throws -> Value {
        let task = Task.detached(
            executorPreference: executor(for: priority),
            priority: priority,
            operation: operation
        )
        return try await withTaskCancellationHandler {
            try await task.value
        } onCancel: {
            task.cancel()
        }
    }

    /// Runs work that must finish even when the caller is cancelled, such
    /// as cleaning up after a cancelled command.
    static func runToCompletion<Value: Sendable>(
        priority: TaskPriority = .utility,
        _ operation: @escaping @Sendable () -> Value
    ) async -> Value {
        await detached(priority: priority, operation).value
    }

    private static func detached<Value: Sendable>(
        priority: TaskPriority,
        _ operation: @escaping @Sendable () -> Value
    ) -> Task<Value, Never> {
        Task.detached(
            executorPreference: executor(for: priority),
            priority: priority,
            operation: operation
        )
    }

    private static func executor(for priority: TaskPriority) -> Executor {
        switch priority {
        case .userInitiated: userInitiated
        case .utility: utility
        case .background: background
        default: standard
        }
    }
}

private final class AccountCommandOutputCollector: @unchecked Sendable {
    private let lock = NSLock()
    private let limit: Int
    private var data = Data()
    private var overflowed = false

    init(limit: Int) {
        self.limit = limit
    }

    func append(_ chunk: Data) {
        lock.lock()
        defer { lock.unlock() }
        let remaining = max(0, limit - data.count)
        data.append(chunk.prefix(remaining))
        if chunk.count > remaining {
            overflowed = true
        }
    }

    func snapshot() -> (data: Data, overflowed: Bool) {
        lock.lock()
        defer { lock.unlock() }
        return (data, overflowed)
    }

    var didOverflow: Bool {
        lock.lock()
        defer { lock.unlock() }
        return overflowed
    }
}

struct AccountCommandRunner: Sendable {
    enum RemoteRetryPolicy: Sendable {
        case never
        case idempotent
    }

    static let timedOutStatus: Int32 = -124
    static let outputExceededStatus: Int32 = -125
    static let cancelledStatus: Int32 = -130
    static let defaultMaximumOutputBytes = 1 * 1_024 * 1_024

    typealias ProcessRunner = @Sendable (
        _ executable: String,
        _ arguments: [String],
        _ timeout: TimeInterval,
        _ environmentOverrides: [String: String]
    ) -> AccountCommandOutput

    private let processRunner: ProcessRunner
    private let loginShellProvider: @Sendable () -> String
    private let sessionBudget: SSHSessionBudget

    init(
        processRunner: ProcessRunner? = nil,
        maximumOutputBytes: Int = Self.defaultMaximumOutputBytes,
        loginShellProvider: @escaping @Sendable () -> String = Self.loginShell,
        sessionBudget: SSHSessionBudget = .shared
    ) {
        self.processRunner = processRunner ?? {
            executable, arguments, timeout, environmentOverrides in
            Self.runProcess(
                executable: executable,
                arguments: arguments,
                timeout: timeout,
                environmentOverrides: environmentOverrides,
                maximumOutputBytes: maximumOutputBytes
            )
        }
        self.loginShellProvider = loginShellProvider
        self.sessionBudget = sessionBudget
    }

    func runLocalLoginShell(
        command: String,
        timeout: TimeInterval,
        environmentOverrides: [String: String] = [:]
    ) -> AccountCommandOutput {
        processRunner(
            loginShellProvider(),
            ["-lc", postLoginShellCommand(command)],
            timeout,
            environmentOverrides
        )
    }

    func runRemoteLoginShell(
        host: SSHHostInfo,
        connectionArguments: [String],
        command: String,
        timeout: TimeInterval,
        retryPolicy: RemoteRetryPolicy = .never
    ) -> AccountCommandOutput {
        let retryRefusal = if case .idempotent = retryPolicy {
            true
        } else {
            false
        }
        return sessionBudget.run(
            arguments: connectionArguments,
            timeout: timeout,
            retryRefusal: retryRefusal
        ) { connectionArguments in
            let invocation = (["/usr/bin/ssh"] + Self.remoteLoginArguments(
                host: host,
                connectionArguments: connectionArguments,
                command: command
            )).map(shellQuotedCommandArgument).joined(separator: " ")
            return runLocalLoginShell(command: invocation, timeout: timeout)
        }
    }

    /// Runs a lightweight POSIX `sh -c` command over an existing kwt SSH lease
    /// without starting either a local or remote login shell. Use for cheap
    /// periodic probes (like checking a runtime state file) that do not rely
    /// on login-shell `PATH` setup.
    func runRemoteNonLoginShell(
        host: SSHHostInfo,
        connectionArguments: [String],
        command: String,
        timeout: TimeInterval,
        retryPolicy: RemoteRetryPolicy = .never
    ) -> AccountCommandOutput {
        let retryRefusal = if case .idempotent = retryPolicy {
            true
        } else {
            false
        }
        return sessionBudget.run(
            arguments: connectionArguments,
            timeout: timeout,
            retryRefusal: retryRefusal
        ) { connectionArguments in
            var arguments = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
            arguments.append(contentsOf: connectionArguments)
            if let port = host.port {
                arguments.append(contentsOf: ["-p", String(port)])
            }
            let target = host.user.map { "\($0)@\(host.hostname)" } ?? host.hostname
            arguments.append(contentsOf: [
                "--", target, "sh -c \(shellQuotedCommandArgument(command))",
            ])
            return processRunner("/usr/bin/ssh", arguments, timeout, [:])
        }
    }

    static func loginShell() -> String {
        if let pw = getpwuid(getuid()), let shell = pw.pointee.pw_shell {
            let value = String(cString: shell)
            if !value.isEmpty {
                return value
            }
        }
        return "/bin/zsh"
    }

    static func runLoginShell(
        shell: String,
        command: String,
        timeout: TimeInterval,
        captureStandardError: Bool = false,
        environmentOverrides: [String: String] = [:],
        maximumOutputBytes: Int = defaultMaximumOutputBytes
    ) -> (status: Int32, stdout: String) {
        let output = AccountCommandRunner(
            maximumOutputBytes: maximumOutputBytes,
            loginShellProvider: { shell }
        ).runLocalLoginShell(
            command: command,
            timeout: timeout,
            environmentOverrides: environmentOverrides
        )
        return (
            output.status,
            captureStandardError
                ? output.stdout + output.stderr
                : output.stdout
        )
    }

    static func runProcessInLoginShell(
        executable: String,
        arguments: [String],
        timeout: TimeInterval,
        captureStandardError: Bool = false,
        accountShell: String = loginShell(),
        environmentOverrides: [String: String] = [:],
        maximumOutputBytes: Int = defaultMaximumOutputBytes
    ) -> (status: Int32, stdout: String) {
        let command = ([executable] + arguments)
            .map(shellQuotedCommandArgument)
            .joined(separator: " ")
        return runLoginShell(
            shell: accountShell,
            command: command,
            timeout: timeout,
            captureStandardError: captureStandardError,
            environmentOverrides: environmentOverrides,
            maximumOutputBytes: maximumOutputBytes
        )
    }

    /// Runs one remote command through kwt without exposing OpenSSH arguments
    /// to the app.
    static func runRemoteLoginShell(
        host: SSHHostInfo,
        command: String,
        timeout: TimeInterval,
        commandClient: KwtSSHCommandClient = KwtSSHCommandClient()
    ) async -> AccountCommandOutput {
        await commandClient.run(on: host, command: command, timeout: timeout)
    }

    static func remoteLoginCommand(
        host: SSHHostInfo,
        command: String
    ) -> String {
        if host.platform == .windows {
            return powerShellEncodedCommand(command)
        }
        return accountLoginShellCommand(command)
    }

    /// Runs a process with captured output. A `standardOutputSink` receives
    /// standard output as raw bytes instead of capturing it; returning false
    /// stops the process and reports `outputExceededStatus`.
    static func runProcess(
        executable: String,
        arguments: [String],
        timeout: TimeInterval,
        environmentOverrides: [String: String] = [:],
        maximumOutputBytes: Int = defaultMaximumOutputBytes,
        standardOutputSink: ((Data) -> Bool)? = nil
    ) -> AccountCommandOutput {
        var outputDescriptors = [Int32](repeating: -1, count: 2)
        guard outputDescriptors.withUnsafeMutableBufferPointer({ descriptors in
            pipe(descriptors.baseAddress!)
        }) == 0 else {
            return AccountCommandOutput(status: 127, stdout: "", stderr: "")
        }
        let outputRead = outputDescriptors[0]
        let outputWrite = outputDescriptors[1]
        var errorDescriptors = [Int32](repeating: -1, count: 2)
        guard errorDescriptors.withUnsafeMutableBufferPointer({ descriptors in
            pipe(descriptors.baseAddress!)
        }) == 0 else {
            close(outputRead)
            close(outputWrite)
            return AccountCommandOutput(status: 127, stdout: "", stderr: "")
        }
        let errorRead = errorDescriptors[0]
        let errorWrite = errorDescriptors[1]
        var fileActions: posix_spawn_file_actions_t? = nil
        var attributes: posix_spawnattr_t? = nil
        posix_spawn_file_actions_init(&fileActions)
        posix_spawnattr_init(&attributes)
        defer {
            posix_spawn_file_actions_destroy(&fileActions)
            posix_spawnattr_destroy(&attributes)
        }
        posix_spawn_file_actions_adddup2(
            &fileActions, outputWrite, STDOUT_FILENO
        )
        posix_spawn_file_actions_adddup2(
            &fileActions, errorWrite, STDERR_FILENO
        )
        posix_spawn_file_actions_addclose(&fileActions, outputRead)
        posix_spawn_file_actions_addclose(&fileActions, outputWrite)
        posix_spawn_file_actions_addclose(&fileActions, errorRead)
        posix_spawn_file_actions_addclose(&fileActions, errorWrite)
        posix_spawnattr_setflags(
            &attributes,
            Int16(POSIX_SPAWN_SETPGROUP | POSIX_SPAWN_CLOEXEC_DEFAULT)
        )
        posix_spawnattr_setpgroup(&attributes, 0)

        var processID = pid_t(0)
        let argumentStrings = [executable] + arguments
        var cArguments = argumentStrings.map { strdup($0) }
        defer { cArguments.forEach { free($0) } }
        cArguments.append(nil)
        var environment = sanitizedProcessEnvironment(
            ProcessInfo.processInfo.environment
        )
        environment.merge(environmentOverrides) { _, override in override }
        var cEnvironment = environment.map {
            strdup("\($0.key)=\($0.value)")
        }
        defer { cEnvironment.forEach { free($0) } }
        cEnvironment.append(nil)
        let spawnStatus = executable.withCString { executablePath in
            cArguments.withUnsafeMutableBufferPointer { arguments in
                cEnvironment.withUnsafeMutableBufferPointer { environment in
                    posix_spawn(
                        &processID,
                        executablePath,
                        &fileActions,
                        &attributes,
                        arguments.baseAddress!,
                        environment.baseAddress!
                    )
                }
            }
        }
        close(outputWrite)
        close(errorWrite)
        guard spawnStatus == 0 else {
            close(outputRead)
            close(errorRead)
            return AccountCommandOutput(status: 127, stdout: "", stderr: "")
        }

        defer { close(outputRead) }
        defer { close(errorRead) }
        let outputFlags = fcntl(outputRead, F_GETFL)
        let errorFlags = fcntl(errorRead, F_GETFL)
        guard outputFlags >= 0,
              errorFlags >= 0,
              fcntl(
                  outputRead,
                  F_SETFL,
                  outputFlags | O_NONBLOCK
              ) == 0,
              fcntl(errorRead, F_SETFL, errorFlags | O_NONBLOCK) == 0 else {
            kill(-processID, SIGKILL)
            var waitStatus = Int32(0)
            _ = waitpid(processID, &waitStatus, 0)
            return AccountCommandOutput(status: 127, stdout: "", stderr: "")
        }
        let output = AccountCommandOutputCollector(
            limit: max(0, maximumOutputBytes)
        )
        let errorOutput = AccountCommandOutputCollector(
            limit: max(0, maximumOutputBytes)
        )
        var readBuffer = [UInt8](repeating: 0, count: 64 * 1_024)
        let deadline = Date().addingTimeInterval(timeout)
        var interruptedStatus: Int32?
        var sinkRejectedOutput = false
        var waitStatus = Int32(0)
        var processFinished = false
        var outputReachedEOF = false
        var errorReachedEOF = false
        let maximumReadsPerDrain = 16
        var pipes = [
            pollfd(fd: outputRead, events: Int16(POLLIN), revents: 0),
            pollfd(fd: errorRead, events: Int16(POLLIN), revents: 0),
        ]

        func currentInterruptionStatus() -> Int32? {
            if withUnsafeCurrentTask(body: { $0?.isCancelled == true }) {
                return cancelledStatus
            }
            if Date() >= deadline {
                return timedOutStatus
            }
            if output.didOverflow || errorOutput.didOverflow
                || sinkRejectedOutput {
                return outputExceededStatus
            }
            return nil
        }

        func drain(
            descriptor: Int32,
            collector: AccountCommandOutputCollector,
            reachedEOF: inout Bool
        ) {
            var readsRemaining = maximumReadsPerDrain
            while !reachedEOF, readsRemaining > 0 {
                let count = read(descriptor, &readBuffer, readBuffer.count)
                readsRemaining -= 1
                if count > 0 {
                    let chunk = Data(readBuffer.prefix(Int(count)))
                    if descriptor == outputRead, let standardOutputSink {
                        if !standardOutputSink(chunk) {
                            sinkRejectedOutput = true
                            break
                        }
                    } else {
                        collector.append(chunk)
                    }
                    continue
                }
                if count == 0 {
                    reachedEOF = true
                    break
                }
                if errno == EINTR {
                    continue
                }
                if errno != EAGAIN, errno != EWOULDBLOCK {
                    reachedEOF = true
                }
                break
            }
        }

        while !processFinished || !outputReachedEOF || !errorReachedEOF {
            drain(
                descriptor: outputRead,
                collector: output,
                reachedEOF: &outputReachedEOF
            )
            drain(
                descriptor: errorRead,
                collector: errorOutput,
                reachedEOF: &errorReachedEOF
            )
            if let status = currentInterruptionStatus() {
                interruptedStatus = status
            }
            if interruptedStatus != nil {
                break
            }
            if !processFinished {
                let waited = waitpid(processID, &waitStatus, WNOHANG)
                processFinished = waited == processID
            }
            if processFinished, outputReachedEOF, errorReachedEOF {
                break
            }
            if let status = currentInterruptionStatus() {
                interruptedStatus = status
                break
            }
            // EOF stays readable. Once both pipes close, only the child can
            // finish, so keep the bounded wait without polling a hung-up pipe.
            pipes.removeAll { $0.fd == outputRead ? outputReachedEOF : errorReachedEOF }
            if pipes.isEmpty {
                usleep(10_000)
            } else {
                let count = nfds_t(pipes.count)
                if poll(&pipes, count, 10) < 0, errno != EINTR {
                    usleep(10_000)
                }
            }
        }
        if let interruptedStatus {
            // The child is the leader of an isolated process group. Negative
            // PID delivery reaches the login shell/SSH process and every
            // descendant, even if the leader has already exited.
            kill(-processID, SIGTERM)
            usleep(100_000)
            kill(-processID, SIGKILL)
            // Give orphaned descendants a brief chance to be reaped before
            // returning. This remains bounded and avoids leaking a killed
            // login-shell child into the caller's next probe.
            usleep(100_000)
            if !processFinished {
                _ = waitpid(processID, &waitStatus, 0)
            }
            return AccountCommandOutput(
                status: interruptedStatus,
                stdout: "",
                stderr: ""
            )
        }
        let collected = output.snapshot()
        let collectedError = errorOutput.snapshot()
        if collected.overflowed || collectedError.overflowed {
            return AccountCommandOutput(
                status: outputExceededStatus,
                stdout: "",
                stderr: ""
            )
        }
        return AccountCommandOutput(
            status: exitStatus(from: waitStatus),
            stdout: String(decoding: collected.data, as: UTF8.self),
            stderr: String(decoding: collectedError.data, as: UTF8.self)
        )
    }

    static func sanitizedProcessEnvironment(
        _ environment: [String: String]
    ) -> [String: String] {
        environment.filter {
            $0.key != "TMUX"
                && $0.key != "TMUX_PANE"
                && !HerdrEnvironment.controlVariables.contains($0.key)
                && !ZellijEnvironment.controlVariables.contains($0.key)
        }
    }

    private static func remoteLoginArguments(
        host: SSHHostInfo,
        connectionArguments: [String],
        command: String
    ) -> [String] {
        var arguments = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
        arguments.append(contentsOf: connectionArguments)
        if let port = host.port {
            arguments.append(contentsOf: ["-p", String(port)])
        }
        let target = host.user.map { "\($0)@\(host.hostname)" } ?? host.hostname
        arguments.append(contentsOf: [
            "--", target, remoteLoginCommand(host: host, command: command),
        ])
        return arguments
    }

    private static func exitStatus(from waitStatus: Int32) -> Int32 {
        if waitStatus & 0x7f == 0 {
            return (waitStatus >> 8) & 0xff
        }
        return 128 + (waitStatus & 0x7f)
    }
}
