import Foundation
import SwiftUI
import Tasks

@main
@MainActor
struct TasksApp: App {
    @StateObject private var model = TasksModel()

    var body: some Scene {
        WindowGroup {
            TaskList(model: model)
        }
    }
}

private struct TaskList: View {
    @ObservedObject var model: TasksModel

    var body: some View {
        NavigationStack {
            List {
                if let error = model.error {
                    Text(error).foregroundStyle(.red)
                }

                if model.ready {
                    HStack {
                        TextField("New task", text: $model.title)
                        Button("Add") { Task { await model.add() } }
                            .disabled(model.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }

                    ForEach(model.items) { item in
                        Button {
                            Task { await model.perform(.toggle(item.id)) }
                        } label: {
                            Label(item.title, systemImage: item.done ? "checkmark.circle.fill" : "circle")
                        }
                        .accessibilityValue(item.done ? "Done" : "Open")
                    }
                    .onDelete { offsets in
                        let ids = offsets.map { model.items[$0].id }
                        Task { await model.perform(.remove(ids)) }
                    }
                } else if model.busy {
                    ProgressView("Opening tasks")
                }
            }
            .disabled(model.busy)
            .navigationTitle("Tasks")
        }
        .task {
            if !model.ready {
                await model.perform()
            }
        }
    }
}

@MainActor
private final class TasksModel: ObservableObject {
    @Published var title = ""
    @Published private(set) var items: [TaskItem] = []
    @Published private(set) var error: String?
    @Published private(set) var ready = false
    @Published private(set) var busy = false

    private let database = TaskDatabase()

    func add() async {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty, await perform(.add(trimmed)) {
            title = ""
        }
    }

    @discardableResult
    func perform(_ operation: TaskDatabase.Operation? = nil) async -> Bool {
        guard !busy else { return false }
        busy = true
        defer { busy = false }
        do {
            items = try await database.perform(operation)
            ready = true
            error = nil
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }
}

private actor TaskDatabase {
    enum Operation: Sendable {
        case add(String)
        case toggle(Int64)
        case remove([Int64])
    }

    private var store: AppStore?

    func perform(_ operation: Operation?) throws -> [TaskItem] {
        let store = try open()
        switch operation {
        case let .add(title):
            let next = (try store.all().last?.id ?? 0).addingReportingOverflow(1)
            guard !next.overflow else {
                throw CocoaError(.validationNumberTooLarge)
            }
            try store.put(TaskItem(id: next.partialValue, title: title, done: false, note: nil))
        case let .toggle(id):
            if let task = try store.all().first(where: { $0.id == id }) {
                try store.put(TaskItem(id: id, title: task.title, done: !task.done, note: task.note))
            }
        case let .remove(ids):
            for id in ids {
                try store.remove(id)
            }
        case nil:
            break
        }
        return try store.all()
    }

    private func open() throws -> AppStore {
        if let store { return store }

        let support = try FileManager.default.url(
            for: .applicationSupportDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: true
        )
        let opened = try AppStore(directory: support.appendingPathComponent("DefraMigrationTasks"))
        store = opened
        return opened
    }
}
