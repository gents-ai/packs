import CSQLite
import Foundation
import XCTest
@testable import Tasks

final class UpgradeTests: XCTestCase {
    private enum Interrupted: Error {
        case simulated
    }

    private let items = [
        TaskItem(id: .min, title: "cafe\u{301}\u{0}雪", done: false, note: nil),
        TaskItem(id: 5, title: "Sent", done: true, note: ""),
        TaskItem(id: .max, title: "", done: false, note: "a\u{0}b")
    ]

    private var directory: URL!

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: directory)
    }

    func testReplaysWriteWithoutCheckpointAndPreservesSQLite() throws {
        try seedSQLite()
        let source = SQLiteStore.databaseURL(in: directory)
        let original = try Data(contentsOf: source)
        try stopUpgrade(at: .afterWrite(.min))

        var written: [Int64] = []
        let store = try SQLiteUpgrade.open(in: directory) { checkpoint in
            if case let .afterWrite(id) = checkpoint { written.append(id) }
        }

        XCTAssertEqual(written, items.map(\.id))
        XCTAssertEqual(try store.all(), items)
        XCTAssertEqual(try Data(contentsOf: source), original)
    }

    func testResumesAfterLastCheckpointedRow() throws {
        try seedSQLite()
        try stopUpgrade(at: .afterCheckpoint(.min))

        var written: [Int64] = []
        let store = try SQLiteUpgrade.open(in: directory) { checkpoint in
            if case let .afterWrite(id) = checkpoint { written.append(id) }
        }
        XCTAssertEqual(written, [5, .max])
        XCTAssertEqual(try store.all(), items)
    }

    func testAppCutsOverAfterVerificationAndKeepsSubsequentEdits() throws {
        try seedSQLite()
        try stopUpgrade(at: .beforeCutover)
        var checkpoints: [SQLiteUpgrade.Checkpoint] = []
        do {
            let resumed = try SQLiteUpgrade.open(in: directory) { checkpoints.append($0) }
            XCTAssertEqual(try resumed.all(), items)
        }
        XCTAssertEqual(checkpoints, [.beforeCutover])

        let edited = TaskItem(id: 5, title: "Edited", done: false, note: "Defra only")
        do {
            let app = try AppStore(directory: directory)
            try app.put(edited)
            try app.remove(.min)
        }

        let reopened = try AppStore(directory: directory)
        XCTAssertEqual(try reopened.all(), [edited, items[2]])
        let legacy = try SQLiteStore(directory: directory)
        XCTAssertEqual(try legacy.all(), items)
    }

    func testChangedSourceStopsResumeBeforeCutover() throws {
        try seedSQLite()
        try stopUpgrade(at: .afterCheckpoint(.min))
        let changed = TaskItem(id: 5, title: "Changed", done: true, note: "")
        do {
            let sqlite = try SQLiteStore(directory: directory)
            try sqlite.put(changed)
        }

        XCTAssertThrowsError(try AppStore(directory: directory)) {
            XCTAssertEqual($0 as? SQLiteUpgrade.UpgradeError, .sourceChanged)
        }
        let sqlite = try SQLiteStore(directory: directory)
        XCTAssertEqual(try sqlite.all(), [items[0], changed, items[2]])
    }

    func testDifferentDestinationContentsStopCutoverEvenWithMatchingCount() throws {
        try seedSQLite()
        try stopUpgrade(at: .beforeCutover)
        do {
            let destination = directory.appendingPathComponent("defra", isDirectory: true)
            let defra = try DefraStore(directory: destination)
            try defra.put(TaskItem(id: 5, title: "Corrupted", done: true, note: ""))
        }

        XCTAssertThrowsError(try AppStore(directory: directory)) {
            XCTAssertEqual($0 as? SQLiteUpgrade.UpgradeError, .verificationFailed)
        }
        XCTAssertEqual(try SQLiteStore(directory: directory).all(), items)
    }

    func testUnknownSchemaFailsBeforeCreatingDefra() throws {
        try seedSQLite()
        try executeSQLite("PRAGMA user_version = 17")
        assertUnsupportedSchema()
        XCTAssertEqual(try SQLiteStore(directory: directory).all(), items)
    }

    func testExtraSchemaObjectsStopBeforeCreatingDefra() throws {
        try seedSQLite()
        let objects = [
            ("CREATE TABLE extra (value TEXT)", "DROP TABLE extra"),
            ("CREATE VIEW extra AS SELECT id FROM tasks", "DROP VIEW extra"),
            ("CREATE TRIGGER extra AFTER INSERT ON tasks BEGIN SELECT 1; END", "DROP TRIGGER extra"),
            ("CREATE INDEX extra ON tasks(title)", "DROP INDEX extra"),
        ]
        for (create, drop) in objects {
            try executeSQLite(create)
            assertUnsupportedSchema()
            try executeSQLite(drop)
        }
    }

    func testInvalidUTF8StopsBeforeCreatingDefra() throws {
        try seedSQLite()
        try executeSQLite("UPDATE tasks SET title = CAST(X'80' AS TEXT) WHERE id = 5")
        XCTAssertThrowsError(try AppStore(directory: directory)) {
            guard case SQLiteStore.StoreError.invalidText = $0 else {
                return XCTFail("Unexpected error \($0)")
            }
        }
        assertDestinationAbsent()
    }

    func testFreshInstallDoesNotCreateSQLite() throws {
        let store = try AppStore(directory: directory)
        XCTAssertEqual(try store.all(), [])
        try store.put(items[0])

        let source = SQLiteStore.databaseURL(in: directory)
        XCTAssertFalse(FileManager.default.fileExists(atPath: source.path))
    }

    private func executeSQLite(_ sql: String) throws {
        let source = SQLiteStore.databaseURL(in: directory)
        var database: OpaquePointer?
        let result = sqlite3_open_v2(source.path, &database, SQLITE_OPEN_READWRITE, nil)
        defer { sqlite3_close(database) }
        XCTAssertEqual(result, SQLITE_OK)
        XCTAssertEqual(sqlite3_exec(database, sql, nil, nil, nil), SQLITE_OK)
    }

    private func assertUnsupportedSchema() {
        XCTAssertThrowsError(try AppStore(directory: directory)) {
            guard case SQLiteStore.SnapshotError.unsupportedSchema = $0 else {
                return XCTFail("Unexpected error \($0)")
            }
        }
        assertDestinationAbsent()
    }

    private func assertDestinationAbsent() {
        let destination = directory.appendingPathComponent("defra", isDirectory: true)
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.path))
    }

    private func seedSQLite() throws {
        let store = try SQLiteStore(directory: directory)
        for item in items.reversed() {
            try store.put(item)
        }
    }

    private func stopUpgrade(at stop: SQLiteUpgrade.Checkpoint) throws {
        XCTAssertThrowsError(try SQLiteUpgrade.open(in: directory) { checkpoint in
            if checkpoint == stop { throw Interrupted.simulated }
        }) {
            XCTAssertTrue($0 is Interrupted, "Unexpected error \($0)")
        }
    }
}
