import CryptoKit
import Darwin
import Foundation

private func fail(_ message: String, code: Int32 = 1) -> Never {
    FileHandle.standardError.write(Data("[darwin-launcher] \(message)\n".utf8))
    exit(code)
}

private func parseStateDir(_ args: [String]) -> String {
    var i = 1
    while i < args.count {
        if args[i] == "--state", i + 1 < args.count {
            return args[i + 1]
        }
        i += 1
    }
    return NSTemporaryDirectory()
}

private func resolveCacheDir(stateDir: String, fm: FileManager) -> URL {
    let persistent = fm.homeDirectoryForCurrentUser
        .appendingPathComponent("Library", isDirectory: true)
        .appendingPathComponent("Caches", isDirectory: true)
        .appendingPathComponent("gents-darwin-worker", isDirectory: true)
    if (try? fm.createDirectory(at: persistent, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])) != nil,
       access(persistent.path, W_OK | X_OK) == 0 {
        return persistent
    }
    let fallback = URL(fileURLWithPath: stateDir, isDirectory: true).appendingPathComponent("bin", isDirectory: true)
    do {
        try fm.createDirectory(at: fallback, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    } catch {
        fail("failed to create worker cache dir \(fallback.path): \(error)")
    }
    return fallback
}

private func computeSourceHash(sources: [URL]) -> String {
    var hasher = SHA256()
    hasher.update(data: Data("darwin-worker-v1-Onone\0".utf8))
    hasher.update(data: Data(ProcessInfo.processInfo.operatingSystemVersionString.utf8))
    hasher.update(data: Data([0]))
    if let attrs = try? FileManager.default.attributesOfItem(atPath: "/usr/bin/swiftc"),
       let mtime = attrs[.modificationDate] as? Date {
        hasher.update(data: Data("\(Int(mtime.timeIntervalSince1970))\0".utf8))
    }
    for url in sources {
        guard let data = try? Data(contentsOf: url) else {
            fail("failed to read worker source \(url.path)")
        }
        hasher.update(data: Data(url.lastPathComponent.utf8))
        hasher.update(data: Data([0]))
        hasher.update(data: data)
        hasher.update(data: Data([0]))
    }
    return hasher.finalize().prefix(8).map { String(format: "%02x", $0) }.joined()
}

let scriptURL = URL(fileURLWithPath: CommandLine.arguments[0])
    .standardizedFileURL
    .resolvingSymlinksInPath()
let sourcesDir = scriptURL.deletingLastPathComponent().appendingPathComponent("sources", isDirectory: true)
let fm = FileManager.default

guard let entries = try? fm.contentsOfDirectory(at: sourcesDir, includingPropertiesForKeys: nil) else {
    fail("missing worker sources directory at \(sourcesDir.path)")
}
let sourceFiles = entries
    .filter { $0.pathExtension == "swift" }
    .sorted { $0.lastPathComponent < $1.lastPathComponent }
guard !sourceFiles.isEmpty else {
    fail("no .swift sources found in \(sourcesDir.path)")
}

let stateDir = parseStateDir(CommandLine.arguments)
let binDir = resolveCacheDir(stateDir: stateDir, fm: fm)

let hash = computeSourceHash(sources: sourceFiles)
let binaryName = "darwin-worker-\(hash)"
let binaryURL = binDir.appendingPathComponent(binaryName)
let binaryPath = binaryURL.path

if access(binaryPath, X_OK) != 0 {
    let lockPath = binDir.appendingPathComponent(".build.lock").path
    let lockFd = open(lockPath, O_CREAT | O_RDWR, 0o600)
    if lockFd < 0 {
        fail("failed to open build lock \(lockPath): errno \(errno)")
    }
    defer {
        flock(lockFd, LOCK_UN)
        close(lockFd)
    }
    _ = flock(lockFd, LOCK_EX)

    if access(binaryPath, X_OK) != 0 {
        let tmpPath = "\(binaryPath).tmp.\(getpid())"
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/swiftc")
        proc.arguments = ["-Onone", "-o", tmpPath] + sourceFiles.map(\.path)
        proc.standardOutput = FileHandle.standardError
        proc.standardError = FileHandle.standardError
        do {
            try proc.run()
            proc.waitUntilExit()
        } catch {
            unlink(tmpPath)
            fail("failed to launch /usr/bin/swiftc: \(error)")
        }
        if proc.terminationStatus != 0 {
            unlink(tmpPath)
            fail("swiftc exited with status \(proc.terminationStatus)", code: proc.terminationStatus)
        }
        if rename(tmpPath, binaryPath) != 0 {
            let err = errno
            unlink(tmpPath)
            fail("failed to install compiled worker binary: errno \(err)")
        }
        if let existing = try? fm.contentsOfDirectory(atPath: binDir.path) {
            for name in existing where name.hasPrefix("darwin-worker-") && name != binaryName && !name.contains(".tmp.") {
                try? fm.removeItem(at: binDir.appendingPathComponent(name))
            }
        }
    }
}

let execArgs = [binaryPath] + Array(CommandLine.arguments.dropFirst())
var cArgs: [UnsafeMutablePointer<CChar>?] = execArgs.map { strdup($0) }
cArgs.append(nil)
Darwin.execv(binaryPath, &cArgs)
fail("execv(\(binaryPath)) failed: errno \(errno)")
