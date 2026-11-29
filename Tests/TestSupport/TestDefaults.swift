import Foundation

/// A preferences suite name for one test. A plain suite name keeps its file
/// in ~/Library/Preferences, and removePersistentDomain(forName:) empties the
/// file without deleting it, so every test run left files there. An absolute
/// path as the suite name keeps the file at that path, under the temporary
/// directory.
public func testDefaultsSuite() -> String {
    let directory = FileManager.default.temporaryDirectory
        .appendingPathComponent("ghosthub-test-defaults", isDirectory: true)
    try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    return directory.appendingPathComponent(UUID().uuidString).path
}
