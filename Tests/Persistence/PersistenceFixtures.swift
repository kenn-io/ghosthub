import Foundation
import GRDB
import Testing
@testable import GhosthubPersistence

enum TestConstants {
    static let referenceDate = Date(
        timeIntervalSince1970: 1_700_000_000
    )
}

// MARK: - Temp Database URL

func withTempDatabaseURL<T>(
    perform body: (URL) throws -> T
) throws -> T {
    let tempDirectory = FileManager.default.temporaryDirectory
        .appendingPathComponent(
            UUID().uuidString, isDirectory: true
        )
    try FileManager.default.createDirectory(
        at: tempDirectory,
        withIntermediateDirectories: true
    )
    defer { try? FileManager.default.removeItem(at: tempDirectory) }
    let databaseURL = tempDirectory
        .appendingPathComponent("ghosthub.db")
    return try body(databaseURL)
}

// MARK: - SQLite Schema Introspection

func getSQLiteObjectNames(
    in database: WorkspaceDatabase,
    type: String
) throws -> [String] {
    try database.read { db in
        try Row.fetchAll(
            db,
            sql: """
            SELECT name
            FROM sqlite_master
            WHERE type = ? AND name NOT LIKE 'sqlite_%'
            ORDER BY name
            """,
            arguments: [type]
        ).compactMap { row in
            row["name"] as String?
        }
    }
}

func expectDatesClose(
    _ date1: Date?,
    _ date2: Date?,
    tolerance: TimeInterval = 1.0,
    sourceLocation: SourceLocation = #_sourceLocation
) throws {
    let d1 = try #require(
        date1, sourceLocation: sourceLocation
    )
    let d2 = try #require(
        date2, sourceLocation: sourceLocation
    )
    #expect(
        abs(d1.timeIntervalSince1970 - d2.timeIntervalSince1970)
            < tolerance,
        sourceLocation: sourceLocation
    )
}
