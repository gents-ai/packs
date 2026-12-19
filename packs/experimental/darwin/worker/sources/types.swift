import ApplicationServices
import CoreGraphics
import Foundation
import Security

struct Config {
    var port: UInt16 = 18775
    var stateDir: String = NSTemporaryDirectory()
    var fake: Bool = false
    var checkScreenRecording: Bool = false
}

func parseArgs() -> Config {
    var cfg = Config()
    let args = CommandLine.arguments
    var i = 1
    while i < args.count {
        switch args[i] {
        case "--port":
            if i + 1 < args.count, let p = UInt16(args[i + 1]), p > 0 {
                cfg.port = p
                i += 1
            }
        case "--state":
            if i + 1 < args.count {
                cfg.stateDir = args[i + 1]
                i += 1
            }
        case "--fake":
            cfg.fake = true
        case "--check-screen-recording":
            cfg.checkScreenRecording = true
        default:
            break
        }
        i += 1
    }
    return cfg
}

/// macOS caches Screen Recording TCC grants per-process at launch.
/// Spawns a fresh child of this compiled binary to check whether the grant is
/// now live for newly spawned processes so a stale worker can recycle itself.
func probeFreshScreenRecordingGrant() -> Bool {
    guard let exePath = CommandLine.arguments.first,
          FileManager.default.isExecutableFile(atPath: exePath) else {
        return false
    }
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: exePath)
    proc.arguments = ["--check-screen-recording"]
    proc.standardInput = FileHandle.nullDevice
    proc.standardOutput = FileHandle.nullDevice
    proc.standardError = FileHandle.nullDevice
    let done = DispatchSemaphore(value: 0)
    proc.terminationHandler = { _ in done.signal() }
    do {
        try proc.run()
    } catch {
        return false
    }
    if done.wait(timeout: .now() + .milliseconds(1500)) == .timedOut {
        proc.terminate()
        _ = done.wait(timeout: .now() + .milliseconds(250))
        return false
    }
    return proc.terminationStatus == 0
}

func randomHexToken(byteCount: Int = 32) -> String {
    var bytes = [UInt8](repeating: 0, count: byteCount)
    let status = SecRandomCopyBytes(kSecRandomDefault, byteCount, &bytes)
    if status != errSecSuccess {
        for idx in 0..<byteCount {
            bytes[idx] = UInt8.random(in: 0...255)
        }
    }
    return bytes.map { String(format: "%02x", $0) }.joined()
}

func constantTimeEquals(_ a: String, _ b: String) -> Bool {
    let ab = Array(a.utf8)
    let bb = Array(b.utf8)
    guard ab.count == bb.count else { return false }
    var diff: UInt8 = 0
    for i in 0..<ab.count {
        diff |= ab[i] ^ bb[i]
    }
    return diff == 0
}

func logErr(_ msg: String) {
    if let data = ("[darwin-worker] \(msg)\n").data(using: .utf8) {
        FileHandle.standardError.write(data)
    }
}

let DARWIN_SYNTHETIC_EVENT_TAG: Int64 = 0x4745_4E54_5344_4152

final class SyntheticInputClock: @unchecked Sendable {
    static let shared = SyntheticInputClock()
    private let lock = NSLock()
    private var lastAt: Date = .distantPast

    func record() {
        lock.lock()
        lastAt = Date()
        lock.unlock()
    }

    func lastTimestamp() -> Date {
        lock.lock()
        defer { lock.unlock() }
        return lastAt
    }
}

func postSynthetic(_ ev: CGEvent) {
    ev.setIntegerValueField(.eventSourceUserData, value: DARWIN_SYNTHETIC_EVENT_TAG)
    SyntheticInputClock.shared.record()
    ev.post(tap: .cghidEventTap)
}

final class LockedBox<T>: @unchecked Sendable {
    let lock = NSLock()
    var value: T
    init(_ value: T) { self.value = value }
    func set(_ v: T) { lock.lock(); value = v; lock.unlock() }
    func get() -> T { lock.lock(); defer { lock.unlock() }; return value }
}

// MARK: - Accessibility & Desktop State

struct CachedElement {
    let id: Int
    let pid: pid_t
    let role: String
    let title: String
    let label: String
    let inDialog: Bool
    let isPassword: Bool
    let frame: [String: Int]?
    let axElement: AXUIElement?
    /// Non-secure `AXValue` (editable text content or control state). Never
    /// populated for secure/credential-like fields.
    var value: String = ""
    /// Subset of advertised AX actions (`AXPress`, `AXPick`, `AXShowMenu`, ...).
    var actions: [String] = []
    /// True when an `AXLink` points to a cross-origin/external URL or sensitive action path.
    var externalUrl: Bool = false
}

struct CachedFrame {
    let frameSeq: Int
    let pid: pid_t
    let appName: String
    let bundleId: String
    let windowId: UInt32?
    let elements: [Int: CachedElement]
    let captureRect: CGRect?
}

/// Password managers and credential vaults excluded from desktop observation,
/// screen capture, and automation by default.
let PROTECTED_CREDENTIAL_BUNDLES: Set<String> = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.apple.passwords",
    "com.apple.keychainaccess",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
    "com.dashlane.dashlanephonefinal",
    "com.lastpass.lastpassmacdesktop",
]

let PROTECTED_CREDENTIAL_NAMES: Set<String> = [
    "1password",
    "passwords",
    "keychain access",
    "bitwarden",
    "keepassxc",
    "dashlane",
    "lastpass",
]

func isProtectedCredentialApp(name: String?, bundleId: String?) -> Bool {
    if let b = bundleId?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
       !b.isEmpty,
       PROTECTED_CREDENTIAL_BUNDLES.contains(b) {
        return true
    }
    if let n = name?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
       !n.isEmpty,
       PROTECTED_CREDENTIAL_NAMES.contains(n) {
        return true
    }
    return false
}
