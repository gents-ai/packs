import Foundation

public final class AppStore: TaskStore {
    private let store: DefraStore

    public init(directory: URL) throws {
        store = try SQLiteUpgrade.open(in: directory)
    }

    public func put(_ item: TaskItem) throws {
        try store.put(item)
    }

    public func all() throws -> [TaskItem] {
        try store.all()
    }

    public func remove(_ id: Int64) throws {
        try store.remove(id)
    }
}
