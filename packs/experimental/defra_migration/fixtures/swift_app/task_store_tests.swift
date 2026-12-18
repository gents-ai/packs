import Foundation
import Tasks
import XCTest

final class TaskStoreTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: directory)
    }

    func testTypedValuesAndOrderingSurviveReopen() throws {
        let first = TaskItem(id: .min, title: "café\u{0}雪", done: false, note: nil)
        let second = TaskItem(id: 0, title: "", done: true, note: "")
        let third = TaskItem(id: .max, title: "Last", done: false, note: "a\u{0}b")

        do {
            let store = try AppStore(directory: directory)
            XCTAssertEqual(try store.all(), [])
            try store.put(third)
            try store.put(second)
            try store.put(first)
            XCTAssertEqual(try store.all(), [first, second, third])
        }

        let reopened = try AppStore(directory: directory)
        XCTAssertEqual(try reopened.all(), [first, second, third])
    }

    func testReplacingAndRemovingPersistWithoutDuplicates() throws {
        let task = TaskItem(id: 5, title: "Draft", done: false, note: "Keep")
        let replacement = TaskItem(id: 5, title: "Sent", done: true, note: nil)
        let another = TaskItem(id: 12, title: "Archive", done: false, note: nil)

        do {
            let store = try AppStore(directory: directory)
            try store.put(task)
            try store.put(another)
            try store.put(replacement)
            try store.put(replacement)
            try store.remove(-1)
            XCTAssertEqual(try store.all(), [replacement, another])
            try store.remove(5)
            try store.remove(5)
        }

        let reopened = try AppStore(directory: directory)
        XCTAssertEqual(try reopened.all(), [another])
    }
}
