import Foundation
@testable import Tasks
import XCTest

final class DefraVerificationTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: directory)
    }

    func testCountSpansPagesAndPointReadHandlesExtremes() throws {
        let store = try DefraStore(directory: directory)
        XCTAssertEqual(try store.count(), 0)

        let ids: [Int64] = [.min] + Array(-100...154) + [.max]
        for id in ids {
            try store.put(TaskItem(id: id, title: "Task \(id)", done: false, note: nil))
        }

        XCTAssertEqual(try store.count(), ids.count)
        XCTAssertEqual(try store.item(withID: .min)?.id, .min)
        XCTAssertEqual(try store.item(withID: .max)?.id, .max)
        XCTAssertNil(try store.item(withID: 155))
    }

    func testDeletedTaskCanBeRecreatedWithIdenticalValues() throws {
        let task = TaskItem(id: 5, title: "Draft", done: false, note: nil)
        do {
            let store = try DefraStore(directory: directory)
            try store.put(task)
            try store.remove(task.id)
            XCTAssertNil(try store.item(withID: task.id))
        }

        let reopened = try DefraStore(directory: directory)
        try reopened.put(task)
        try reopened.put(task)
        XCTAssertEqual(try reopened.all(), [task])
    }
}
