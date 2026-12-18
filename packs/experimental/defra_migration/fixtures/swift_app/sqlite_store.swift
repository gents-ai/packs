import CSQLite
import Foundation

public final class SQLiteStore: TaskStore {
    enum StoreError: LocalizedError {
        case sqlite(code: Int32, message: String)
        case invalidText
        case invalidTask

        var errorDescription: String? {
            switch self {
            case let .sqlite(code, message):
                return "SQLite error \(code) (\(message))"
            case .invalidText:
                return "The SQLite database contains invalid UTF-8 text."
            case .invalidTask:
                return "The SQLite database has a task outside the supported schema."
            }
        }
    }

    static let createTasksTable = """
        CREATE TABLE IF NOT EXISTS tasks (
            id INTEGER PRIMARY KEY,
            title TEXT NOT NULL,
            done INTEGER NOT NULL CHECK (done IN (0, 1)),
            note TEXT
        )
        """

    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
    private let database: OpaquePointer

    public convenience init(directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try self.init(
            file: Self.databaseURL(in: directory),
            flags: SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX | SQLITE_OPEN_CREATE
        )
        try execute(Self.createTasksTable)
    }

    init(file: URL, flags: Int32) throws {
        var handle: OpaquePointer?
        let result = sqlite3_open_v2(file.path, &handle, flags, nil)
        guard result == SQLITE_OK, let handle else {
            let message = handle.map { String(cString: sqlite3_errmsg($0)) } ?? "Unable to open database"
            sqlite3_close(handle)
            throw StoreError.sqlite(code: result, message: message)
        }
        database = handle
        try check(sqlite3_busy_timeout(database, 5_000))
    }

    deinit {
        sqlite3_close(database)
    }

    public func put(_ item: TaskItem) throws {
        try withStatement("""
            INSERT INTO tasks (id, title, done, note) VALUES (?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET title = excluded.title, done = excluded.done, note = excluded.note
            """) { statement in
            try check(sqlite3_bind_int64(statement, 1, item.id))
            try bind(item.title, to: statement, at: 2)
            try check(sqlite3_bind_int(statement, 3, item.done ? 1 : 0))
            if let note = item.note {
                try bind(note, to: statement, at: 4)
            } else {
                try check(sqlite3_bind_null(statement, 4))
            }
            try check(sqlite3_step(statement), expecting: SQLITE_DONE)
        }
    }

    public func all() throws -> [TaskItem] {
        var items: [TaskItem] = []
        try forEachTask { items.append($0) }
        return items
    }

    public func remove(_ id: Int64) throws {
        try withStatement("DELETE FROM tasks WHERE id = ?") { statement in
            try check(sqlite3_bind_int64(statement, 1, id))
            try check(sqlite3_step(statement), expecting: SQLITE_DONE)
        }
    }

    static func databaseURL(in directory: URL) -> URL {
        directory.appendingPathComponent("tasks.sqlite3")
    }

    func forEachTask(_ body: (TaskItem) throws -> Void) throws {
        try withStatement("SELECT id, title, done, note FROM tasks ORDER BY id") { statement in
            var result = sqlite3_step(statement)
            while result == SQLITE_ROW {
                let noteType = sqlite3_column_type(statement, 3)
                guard sqlite3_column_type(statement, 0) == SQLITE_INTEGER,
                      sqlite3_column_type(statement, 1) == SQLITE_TEXT,
                      sqlite3_column_type(statement, 2) == SQLITE_INTEGER,
                      noteType == SQLITE_NULL || noteType == SQLITE_TEXT else {
                    throw StoreError.invalidTask
                }

                let done = sqlite3_column_int64(statement, 2)
                guard done == 0 || done == 1 else {
                    throw StoreError.invalidTask
                }

                try body(TaskItem(
                    id: sqlite3_column_int64(statement, 0),
                    title: readText(from: statement, at: 1),
                    done: done == 1,
                    note: noteType == SQLITE_NULL ? nil : readText(from: statement, at: 3)
                ))
                result = sqlite3_step(statement)
            }
            try check(result, expecting: SQLITE_DONE)
        }
    }

    func execute(_ sql: String) throws {
        try check(sqlite3_exec(database, sql, nil, nil, nil))
    }

    func withStatement<Result>(
        _ sql: String,
        _ body: (OpaquePointer) throws -> Result
    ) throws -> Result {
        var statement: OpaquePointer?
        try check(sqlite3_prepare_v2(database, sql, -1, &statement, nil))
        guard let statement else {
            throw StoreError.sqlite(code: SQLITE_ERROR, message: "Missing prepared statement")
        }
        defer { sqlite3_finalize(statement) }
        return try body(statement)
    }

    private func bind(_ text: String, to statement: OpaquePointer, at index: Int32) throws {
        let length = UInt64(text.utf8.count)
        let result = text.withCString {
            sqlite3_bind_text64(statement, index, $0, length, Self.transient, UInt8(SQLITE_UTF8))
        }
        try check(result)
    }

    func readText(from statement: OpaquePointer, at index: Int32) throws -> String {
        guard let utf8 = sqlite3_column_text(statement, index) else {
            throw StoreError.invalidText
        }
        let length = Int(sqlite3_column_bytes(statement, index))
        let bytes = UnsafeBufferPointer(start: utf8, count: length)
        guard let text = String(bytes: bytes, encoding: .utf8) else {
            throw StoreError.invalidText
        }
        return text
    }

    func check(_ result: Int32, expecting expected: Int32 = SQLITE_OK) throws {
        guard result == expected else {
            throw StoreError.sqlite(code: result, message: String(cString: sqlite3_errmsg(database)))
        }
    }
}
