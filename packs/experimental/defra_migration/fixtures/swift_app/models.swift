public struct TaskItem: Equatable, Identifiable, Sendable {
    public let id: Int64
    public let title: String
    public let done: Bool
    public let note: String?

    public init(id: Int64, title: String, done: Bool, note: String?) {
        self.id = id
        self.title = title
        self.done = done
        self.note = note
    }
}

public protocol TaskStore {
    func put(_ item: TaskItem) throws
    func all() throws -> [TaskItem]
    func remove(_ id: Int64) throws
}
