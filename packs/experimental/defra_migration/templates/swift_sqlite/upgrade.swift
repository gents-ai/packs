import CryptoKit
import Darwin
import Foundation

enum SQLiteUpgrade {
    enum Checkpoint: Equatable {
        case afterWrite(Int64)
        case afterCheckpoint(Int64)
        case beforeCutover
    }

    enum UpgradeError: LocalizedError, Equatable {
        case invalidCheckpoint
        case sourceChanged
        case destinationMissing
        case destinationNotEmpty
        case verificationFailed

        var errorDescription: String? {
            switch self {
            case .invalidCheckpoint:
                return "The task migration checkpoint is invalid."
            case .sourceChanged:
                return "The SQLite tasks changed after the migration started."
            case .destinationMissing:
                return "The task migration destination is missing."
            case .destinationNotEmpty:
                return "The task migration destination already contains tasks."
            case .verificationFailed:
                return "The copied tasks differ from the SQLite snapshot."
            }
        }
    }

    private struct State: Codable {
        let version: Int
        let sourceFingerprint: String
        let recordCount: Int
        var nextIndex: Int
        var completed: Bool
    }

    static func open(
        in directory: URL,
        interrupt: ((Checkpoint) throws -> Void)? = nil
    ) throws -> DefraStore {
        let files = FileManager.default
        try files.createDirectory(at: directory, withIntermediateDirectories: true)

        let lock = directory.appendingPathComponent("defra-upgrade.lock")
        let checkpoint = directory.appendingPathComponent("defra-upgrade.json")
        let destination = directory.appendingPathComponent("defra", isDirectory: true)

        return try withLock(at: lock) {
            let saved = try loadState(at: checkpoint)
            if let saved, saved.completed {
                guard files.fileExists(atPath: destination.path) else {
                    throw UpgradeError.destinationMissing
                }
                return try DefraStore(directory: destination)
            }

            return try SQLiteStore.withMigrationSnapshot(in: directory) { source in
                let (sourceFingerprint, recordCount) = try fingerprint(source)
                if let saved {
                    guard saved.sourceFingerprint == sourceFingerprint, saved.recordCount == recordCount else {
                        throw UpgradeError.sourceChanged
                    }
                    if saved.nextIndex > 0, !files.fileExists(atPath: destination.path) {
                        throw UpgradeError.destinationMissing
                    }
                }

                let store = try DefraStore(directory: destination)
                var state: State
                if let saved {
                    state = saved
                } else {
                    guard try store.count() == 0 else {
                        throw UpgradeError.destinationNotEmpty
                    }
                    state = State(
                        version: 1,
                        sourceFingerprint: sourceFingerprint,
                        recordCount: recordCount,
                        nextIndex: 0,
                        completed: false
                    )
                    try save(state, at: checkpoint)
                }

                var index = 0
                try source?.forEach { item in
                    defer { index += 1 }
                    guard index >= state.nextIndex else { return }

                    try store.put(item)
                    try interrupt?(.afterWrite(item.id))

                    state.nextIndex = index + 1
                    try save(state, at: checkpoint)
                    try interrupt?(.afterCheckpoint(item.id))
                }

                guard try store.count() == recordCount else {
                    throw UpgradeError.verificationFailed
                }
                try source?.forEach { item in
                    guard let copied = try store.item(withID: item.id),
                          copied.id == item.id,
                          copied.title.utf8.elementsEqual(item.title.utf8),
                          copied.done == item.done,
                          sameText(copied.note, item.note) else {
                        throw UpgradeError.verificationFailed
                    }
                }
                try interrupt?(.beforeCutover)

                state.completed = true
                try save(state, at: checkpoint)
                return store
            }
        }
    }

    private static func loadState(at checkpoint: URL) throws -> State? {
        let data: Data
        do {
            data = try Data(contentsOf: checkpoint)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            return nil
        }

        guard let state = try? JSONDecoder().decode(State.self, from: data),
              state.version == 1,
              state.recordCount >= 0,
              state.nextIndex >= 0,
              state.nextIndex <= state.recordCount,
              !state.completed || state.nextIndex == state.recordCount else {
            throw UpgradeError.invalidCheckpoint
        }
        return state
    }

    private static func save(_ state: State, at checkpoint: URL) throws {
        try JSONEncoder().encode(state).write(to: checkpoint, options: .atomic)
    }

    private static func fingerprint(
        _ source: SQLiteStore.MigrationSnapshot?
    ) throws -> (String, Int) {
        var hash = SHA256()
        hash.update(data: Data([source == nil ? 0 : 1]))

        func append(_ number: Int64) {
            var value = number.bigEndian
            withUnsafeBytes(of: &value) { hash.update(bufferPointer: $0) }
        }

        func append(_ string: String) {
            append(Int64(string.utf8.count))
            hash.update(data: Data(string.utf8))
        }

        var count = 0
        try source?.forEach { item in
            count += 1
            append(item.id)
            append(item.title)
            hash.update(data: Data([item.done ? 1 : 0]))
            if let note = item.note {
                hash.update(data: Data([1]))
                append(note)
            } else {
                hash.update(data: Data([0]))
            }
        }
        append(Int64(count))
        return (hash.finalize().map { String(format: "%02x", $0) }.joined(), count)
    }

    private static func sameText(_ left: String?, _ right: String?) -> Bool {
        switch (left, right) {
        case (nil, nil):
            return true
        case let (left?, right?):
            return left.utf8.elementsEqual(right.utf8)
        default:
            return false
        }
    }

    private static func withLock<Result>(at url: URL, _ body: () throws -> Result) throws -> Result {
        let descriptor = Darwin.open(url.path, O_CREAT | O_RDWR | O_CLOEXEC, S_IRUSR | S_IWUSR)
        guard descriptor >= 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        defer { Darwin.close(descriptor) }

        while flock(descriptor, LOCK_EX) == -1 {
            guard errno == EINTR else {
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
            }
        }
        return try body()
    }
}
