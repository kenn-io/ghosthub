import Foundation
import Testing
@testable import GhosthubApp

@MainActor
private final class ReconnectAttemptCounter {
    private(set) var count = 0
    private(set) var active = 0
    private(set) var maximumActive = 0
    private(set) var cancellations = 0

    @discardableResult
    func begin() -> Int {
        count += 1
        active += 1
        maximumActive = max(maximumActive, active)
        return count
    }

    func end(cancelled: Bool = false) {
        active -= 1
        if cancelled {
            cancellations += 1
        }
    }
}

private actor ReconnectAttemptGate {
    private var continuation: CheckedContinuation<Void, Never>?
    private var blocked = false

    func wait() async {
        blocked = true
        await withCheckedContinuation { continuation = $0 }
    }

    func isBlocked() -> Bool {
        blocked
    }

    func open() {
        blocked = false
        continuation?.resume()
        continuation = nil
    }
}

private actor ReconnectSleepRecorder {
    private(set) var count = 0

    func sleep(_ duration: Duration) async throws {
        count += 1
        try await Task.sleep(for: duration)
    }
}

private actor FirstReconnectDeadline {
    private var continuation: CheckedContinuation<Void, any Error>?
    private var callCount = 0

    func sleep() async throws {
        callCount += 1
        guard callCount == 1 else {
            try await Task.sleep(for: .seconds(10))
            return
        }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                self.continuation = continuation
                if Task.isCancelled {
                    cancel()
                }
            }
        } onCancel: {
            Task { await self.cancel() }
        }
    }

    func isBlocked() -> Bool {
        continuation != nil
    }

    func expire() {
        continuation?.resume()
        continuation = nil
    }

    private func cancel() {
        continuation?.resume(throwing: CancellationError())
        continuation = nil
    }
}

@Suite("Session reconnect supervisor", .serialized)
@MainActor
struct SessionReconnectSupervisorTests {
    @Test("browser authentication survives the reconnect probe deadline")
    func waitsForBrowserAuthentication() async {
        let attempts = ReconnectAttemptCounter()
        let deadlines = ReconnectSleepRecorder()
        let approval = AsyncStream<Void>.makeStream()
        let supervisor = SessionReconnectSupervisor(
            probeDeadline: .milliseconds(10),
            probeSleep: { try await deadlines.sleep($0) }
        )
        supervisor.isWaitingForAuthentication = { true }
        supervisor.start {
            attempts.begin()
            var iterator = approval.stream.makeAsyncIterator()
            _ = await iterator.next()
            attempts.end(cancelled: Task.isCancelled)
            return .stop
        }
        await waitUntil { await deadlines.count >= 3 }
        #expect(supervisor.isRunning)
        #expect(attempts.count == 1)
        #expect(attempts.cancellations == 0)
        approval.continuation.finish()
        await waitUntilMainActor { !supervisor.isRunning }
        #expect(attempts.cancellations == 0)
    }

    @Test(
        "probe runtime counts against the attempt-start interval",
        arguments: [
            (
                Duration.seconds(1),
                Duration.milliseconds(250),
                Duration.milliseconds(750)
            ),
            (Duration.seconds(2), Duration.seconds(3), Duration.zero),
            (Duration.seconds(30), Duration.seconds(15), Duration.seconds(15)),
        ]
    )
    func remainingDelay(
        interval: Duration,
        elapsed: Duration,
        expected: Duration
    ) {
        #expect(SessionReconnectSupervisor.remainingDelay(
            interval: interval,
            elapsed: elapsed
        ) == expected)
    }

    @Test("failed attempts continue until one stops the supervisor")
    func retriesUntilStopped() async {
        let attempts = ReconnectAttemptCounter()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.milliseconds(1)],
            probeDeadline: .seconds(1)
        )
        supervisor.start {
            let count = attempts.begin()
            attempts.end()
            return count == 3 ? .stop : .retry
        }

        await waitUntilMainActor {
            attempts.count == 3 && !supervisor.isRunning
        }

        #expect(!supervisor.isRunning)
    }

    @Test(
        "backend stop conditions halt without scheduling another attempt",
        arguments: [
            "session absent",
            "capability unavailable",
            "non-transport exit",
        ]
    )
    func backendStopConditionsHalt(reason _: String) async {
        let attempts = ReconnectAttemptCounter()
        let sleeps = ReconnectSleepRecorder()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.seconds(10)],
            probeDeadline: .seconds(1),
            sleep: { try await sleeps.sleep($0) }
        )
        supervisor.start {
            attempts.begin()
            attempts.end()
            return .stop
        }

        await waitUntilMainActor {
            attempts.count == 1 && !supervisor.isRunning
        }

        #expect(await sleeps.count == 0)
        #expect(attempts.count == 1)
    }

    @Test("Reconnect Now interrupts the pending delay")
    func reconnectNowInterruptsDelay() async {
        let attempts = ReconnectAttemptCounter()
        let sleeps = ReconnectSleepRecorder()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.seconds(10)],
            probeDeadline: .seconds(1),
            sleep: { try await sleeps.sleep($0) }
        )
        supervisor.start {
            let count = attempts.begin()
            attempts.end()
            return count == 2 ? .stop : .retry
        }
        await waitUntil { await sleeps.count == 1 }

        supervisor.reconnectNow()
        await waitUntilMainActor(timeout: .milliseconds(250)) {
            attempts.count == 2 && !supervisor.isRunning
        }

        #expect(!supervisor.isRunning)
    }

    @Test("Reconnect Now during a failed probe skips the next delay")
    func reconnectNowDuringProbeSkipsDelay() async {
        let attempts = ReconnectAttemptCounter()
        let gate = ReconnectAttemptGate()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.seconds(30)],
            sleep: { _ in Issue.record("Unexpected delay after Reconnect Now") }
        )
        supervisor.start {
            let count = attempts.begin()
            defer { attempts.end() }
            if count == 1 {
                await gate.wait()
                return .retry
            }
            return .stop
        }
        await waitUntil { await gate.isBlocked() }
        supervisor.reconnectNow()
        await gate.open()

        await waitUntilMainActor { !supervisor.isRunning }
        #expect(attempts.count == 2)
        #expect(attempts.maximumActive == 1)
    }

    @Test("Reconnect Now never overlaps an in-flight attempt")
    func reconnectNowDoesNotOverlapProbe() async {
        let attempts = ReconnectAttemptCounter()
        let gate = ReconnectAttemptGate()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.milliseconds(1)],
            probeDeadline: .seconds(1)
        )
        supervisor.start {
            let count = attempts.begin()
            if count == 1 {
                await gate.wait()
            }
            attempts.end()
            return count == 2 ? .stop : .retry
        }
        await waitUntil { await gate.isBlocked() }

        supervisor.reconnectNow()
        try? await Task.sleep(for: .milliseconds(25))
        #expect(attempts.count == 1)
        #expect(attempts.maximumActive == 1)

        await gate.open()
        await waitUntilMainActor { attempts.count == 2 }
        #expect(attempts.maximumActive == 1)
    }

    @Test("cancel ignores a stale attempt completion")
    func cancelIgnoresStaleCompletion() async {
        let attempts = ReconnectAttemptCounter()
        let gate = ReconnectAttemptGate()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.milliseconds(1)],
            probeDeadline: .seconds(1)
        )
        supervisor.start {
            attempts.begin()
            await gate.wait()
            attempts.end()
            return .retry
        }
        await waitUntil { await gate.isBlocked() }

        supervisor.cancel()
        await gate.open()
        try? await Task.sleep(for: .milliseconds(25))

        #expect(attempts.count == 1)
        #expect(!supervisor.isRunning)
    }

    @Test("overlong probes are cancelled before retrying")
    func cancelsOverlongProbe() async {
        let attempts = ReconnectAttemptCounter()
        let deadline = FirstReconnectDeadline()
        let supervisor = SessionReconnectSupervisor(
            intervals: [.milliseconds(1)],
            probeDeadline: .milliseconds(20),
            probeSleep: { _ in try await deadline.sleep() }
        )
        supervisor.start {
            let count = attempts.begin()
            guard count == 1 else {
                attempts.end()
                return .stop
            }
            do {
                try await Task.sleep(for: .seconds(10))
                attempts.end()
            } catch {
                attempts.end(cancelled: true)
            }
            return .retry
        }
        await waitUntil { await deadline.isBlocked() }
        #expect(attempts.count == 1)
        await deadline.expire()

        await waitUntilMainActor {
            attempts.count == 2 && !supervisor.isRunning
        }

        #expect(attempts.cancellations == 1)
        #expect(attempts.maximumActive == 1)
        #expect(!supervisor.isRunning)
    }
}
