import CSQLite
import Foundation

extension SQLiteStore {
    enum SnapshotError: LocalizedError {
        case unsupportedSchema

        var errorDescription: String? {
            "The SQLite task schema is unsupported."
        }
    }

    struct MigrationSnapshot {
        fileprivate let store: SQLiteStore

        func forEach(_ body: (TaskItem) throws -> Void) throws {
            try store.forEachTask(body)
        }
    }

    static func withMigrationSnapshot<Result>(
        in directory: URL,
        _ body: (MigrationSnapshot?) throws -> Result
    ) throws -> Result {
        let file = databaseURL(in: directory)
        guard FileManager.default.fileExists(atPath: file.path) else {
            return try body(nil)
        }

        let store = try SQLiteStore(file: file, flags: SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX)
        // Hold SQLite's write reservation until the destination has been verified and published.
        try store.execute("BEGIN IMMEDIATE")
        defer { try? store.execute("ROLLBACK") }
        try store.validateMigrationSchema()
        return try body(MigrationSnapshot(store: store))
    }

    private func validateMigrationSchema() throws {
        try withStatement("PRAGMA user_version") { statement in
            try check(sqlite3_step(statement), expecting: SQLITE_ROW)
            // The fixture uses SQLite's default schema version.
            guard sqlite3_column_int64(statement, 0) == 0 else {
                throw SnapshotError.unsupportedSchema
            }
        }

        // SQLite stores the CREATE statement without the IF NOT EXISTS clause.
        let taskSchema = Self.createTasksTable.replacingOccurrences(of: " IF NOT EXISTS", with: "")
        try withStatement("SELECT type, name, sql FROM sqlite_schema") { statement in
            guard sqlite3_step(statement) == SQLITE_ROW,
                  try readText(from: statement, at: 0) == "table",
                  try readText(from: statement, at: 1) == "tasks",
                  try readText(from: statement, at: 2) == taskSchema,
                  sqlite3_step(statement) == SQLITE_DONE else {
                throw SnapshotError.unsupportedSchema
            }
        }
    }
}
