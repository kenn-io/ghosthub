import Testing

/// Asserts that `body` throws an error equal to `expected`.
public func expectThrowsEqual<E: Error & Equatable, T>(
    _ expected: E,
    sourceLocation: SourceLocation = #_sourceLocation,
    _ body: () throws -> T
) {
    do {
        _ = try body()
        Issue.record(
            "Expected \(expected) to be thrown.",
            sourceLocation: sourceLocation
        )
    } catch let error as E {
        #expect(error == expected, sourceLocation: sourceLocation)
    } catch {
        Issue.record(
            "Expected \(expected) to be thrown, got \(error).",
            sourceLocation: sourceLocation
        )
    }
}
