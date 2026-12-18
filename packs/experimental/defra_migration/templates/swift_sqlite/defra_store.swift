#if os(macOS)
import CDefra
#else
import DefraFFI
#endif
import Foundation

public final class DefraStore: TaskStore {
    private let node: UInt

    public init(directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        _ = try Self.check(defra_mobile_init(), operation: "initialize")

        let config = try Self.jsonString(["dbPath": directory.path, "inMemory": false])
        let opened = config.withCString { defra_mobile_open_node($0) }
        defer { defra_free_string(opened.error) }
        guard opened.status == 0, opened.node_ptr != 0 else {
            throw DefraError.failure("open", opened.error.map { String(cString: $0) } ?? "Missing node handle")
        }

        do {
            try Self.schema.withCString {
                _ = try Self.check(defra_mobile_ensure_schema(opened.node_ptr, $0), operation: "ensure schema")
            }
        } catch {
            _ = try? Self.check(defra_mobile_close_node(opened.node_ptr), operation: "close")
            throw error
        }
        node = opened.node_ptr
    }

    deinit {
        _ = try? Self.check(defra_mobile_close_node(node), operation: "close")
    }

    public func put(_ item: TaskItem) throws {
        let query = """
            mutation Put($id: Int!, $title: String!, $done: Boolean!, $note: String, $creationNonce: String!) {
                tasks: upsert_MigratedTask(
                    filter: {legacyId: {_eq: $id}},
                    add: {legacyId: $id, title: $title, done: $done, note: $note, creationNonce: $creationNonce},
                    update: {title: $title, done: $done, note: $note}
                ) { _docID }
            }
            """
        let variables: [String: Any] = [
            "id": item.id,
            "title": item.title,
            "done": item.done,
            "note": item.note as Any? ?? NSNull(),
            // Defra derives document IDs from creation fields and retains deleted IDs.
            "creationNonce": UUID().uuidString,
        ]
        let written: [MutationResult] = try execute(query, variables: variables, operation: "put")
        guard written.count == 1 else {
            throw DefraError.failure("put", "Expected one task, received \(written.count)")
        }
    }

    public func all() throws -> [TaskItem] {
        let rows: [StoredTask] = try execute(
            "{ tasks: MigratedTask { legacyId title done note } }",
            operation: "read"
        )
        return rows.map(\.item).sorted { $0.id < $1.id }
    }

    func count() throws -> Int {
        // The v0.20.0 top-level COUNT can materialize all documents.
        // Page through the legacy ID index to bound memory during verification.
        let query = """
            query CountPage($lower: Int!, $limit: Int!) {
                tasks: MigratedTask(limit: $limit, order: {legacyId: ASC},
                    filter: {legacyId: {_geq: $lower}}) { legacyId }
            }
            """
        let pageSize = 256
        var lowerBound = Int64.min
        var count = 0
        while true {
            let page: [LegacyID] = try execute(
                query,
                variables: ["lower": lowerBound, "limit": pageSize],
                operation: "count"
            )
            count += page.count
            guard page.count == pageSize, let last = page.last, last.legacyId < .max else {
                return count
            }
            lowerBound = last.legacyId + 1
        }
    }

    func item(withID id: Int64) throws -> TaskItem? {
        let query = """
            query Find($id: Int!) {
                tasks: MigratedTask(filter: {legacyId: {_eq: $id}}) { legacyId title done note }
            }
            """
        let rows: [StoredTask] = try execute(query, variables: ["id": id], operation: "find")
        return rows.first?.item
    }

    public func remove(_ id: Int64) throws {
        let query = """
            mutation Remove($id: Int!) {
                tasks: delete_MigratedTask(filter: {legacyId: {_eq: $id}}) { _docID }
            }
            """
        let _: [MutationResult] = try execute(query, variables: ["id": id], operation: "remove")
    }

    private static let schema = """
        type MigratedTask {
            legacyId: Int! @index(unique: true)
            creationNonce: String!
            title: String!
            done: Boolean!
            note: String
        }
        """

    private func execute<Result: Decodable>(
        _ query: String,
        variables: [String: Any] = [:],
        operation: String
    ) throws -> Result {
        let request = try Self.jsonString(["query": query, "variables": variables])
        let result = request.withCString { defra_mobile_execute(node, $0) }
        guard let json = try Self.check(result, operation: operation) else {
            throw DefraError.failure(operation, "Missing GraphQL response")
        }
        let response = try JSONDecoder().decode(GraphQLResponse<Result>.self, from: Data(json.utf8))
        if let errors = response.errors, !errors.isEmpty {
            throw DefraError.failure(operation, errors.map(\.message).joined(separator: ", "))
        }
        guard let tasks = response.data?.tasks else {
            throw DefraError.failure(operation, "Missing task results")
        }
        return tasks
    }

    private static func jsonString(_ object: [String: Any]) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: object), as: UTF8.self)
    }

    private static func check(_ result: FfiResult, operation: String) throws -> String? {
        defer {
            defra_free_string(result.error)
            defra_free_string(result.value)
        }
        guard result.status == 0 else {
            throw DefraError.failure(operation, result.error.map { String(cString: $0) } ?? "Status \(result.status)")
        }
        return result.value.map { String(cString: $0) }
    }

    private struct StoredTask: Decodable {
        let legacyId: Int64
        let title: String
        let done: Bool
        let note: String?

        var item: TaskItem {
            TaskItem(id: legacyId, title: title, done: done, note: note)
        }
    }

    private struct LegacyID: Decodable {
        let legacyId: Int64
    }

    private struct MutationResult: Decodable {
        let _docID: String
    }

    private struct GraphQLResponse<Result: Decodable>: Decodable {
        struct Payload: Decodable {
            let tasks: Result?
        }

        struct Issue: Decodable {
            let message: String
        }

        let data: Payload?
        let errors: [Issue]?
    }

    private enum DefraError: LocalizedError {
        case failure(String, String)

        var errorDescription: String? {
            switch self {
            case let .failure(operation, message):
                return "DefraDB \(operation) failed: \(message)"
            }
        }
    }
}
