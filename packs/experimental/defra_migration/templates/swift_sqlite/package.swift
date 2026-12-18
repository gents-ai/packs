// swift-tools-version: 5.9
import Foundation
import PackageDescription

let packageDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let macLibrary = packageDirectory.appendingPathComponent("Vendor/DefraMac").path
let xcframework = "Vendor/DefraFFI.xcframework"
let hasXCFramework = FileManager.default.fileExists(atPath: packageDirectory.appendingPathComponent(xcframework).path)

var taskDependencies: [Target.Dependency] = [
    "CSQLite",
    .target(name: "CDefra", condition: .when(platforms: [.macOS])),
]
var targets: [Target] = [
    .systemLibrary(name: "CSQLite", pkgConfig: "sqlite3"),
    .systemLibrary(name: "CDefra"),
]
if hasXCFramework {
    taskDependencies.append(.target(name: "DefraFFI", condition: .when(platforms: [.iOS])))
    targets.append(.binaryTarget(name: "DefraFFI", path: xcframework))
}
targets.append(.target(
    name: "Tasks",
    dependencies: taskDependencies,
    linkerSettings: [
        .linkedFramework("SystemConfiguration", .when(platforms: [.iOS])),
        .linkedLibrary("defra_ffi", .when(platforms: [.macOS])),
        .unsafeFlags(["-L", macLibrary, "-Xlinker", "-rpath", "-Xlinker", macLibrary], .when(platforms: [.macOS])),
    ]
))
targets.append(.testTarget(name: "TasksTests", dependencies: ["Tasks"]))

let package = Package(
    name: "Tasks",
    platforms: [.iOS(.v16), .macOS(.v13)],
    products: [.library(name: "Tasks", targets: ["Tasks"])],
    targets: targets
)
