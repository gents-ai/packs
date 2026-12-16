# Swift task app fixture

The Swift package exposes one store API for the accompanying SwiftUI task list. The initial app stores tasks at `DefraMigrationTasks/tasks.sqlite3` under the app's Application Support directory. Tasks have a signed 64-bit integer ID, a title, a completion flag, and an optional note.

Run the store contract tests on macOS with Xcode or the Swift command-line toolchain. The fixture uses the system SQLite library.

```sh
cd packs/experimental/defra_migration
work=$(mktemp -d)
python3 scripts/migrate.py example "$work/app"
swift test --package-path "$work/app"
```

To run the UI, create a SwiftUI multiplatform app in Xcode targeting iOS 16 or macOS 13 and add the generated app directory as a local package dependency. Link its `Tasks` library product to the app target and use the generated `App/TasksApp.swift` as the app target's Swift source. Choose a Mac or iOS Simulator run destination. Keep the app's bundle identifier and data container when running the upgraded version so it opens the same Application Support directory.
