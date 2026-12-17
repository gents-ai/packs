// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Tasks",
    platforms: [.iOS(.v16), .macOS(.v13)],
    products: [.library(name: "Tasks", targets: ["Tasks"])],
    targets: [
        .systemLibrary(name: "CSQLite", pkgConfig: "sqlite3"),
        .target(name: "Tasks", dependencies: ["CSQLite"]),
        .testTarget(name: "TasksTests", dependencies: ["Tasks"]),
    ]
)
