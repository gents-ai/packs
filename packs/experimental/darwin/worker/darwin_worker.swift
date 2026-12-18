// Self-contained macOS native desktop worker for `gents/darwin`.
// Launched as a Gents `PluginService`: binds strictly to 127.0.0.1, emits one
// JSON connection descriptor on stdout (`{endpoint, token, platform, ...}`),
// and serves authenticated loopback HTTP requests for screen observation,
// authoritative Accessibility (`AXUIElement`) metadata inspection & background
// actions, Quartz Drive input, and concurrent `/stop` cancellation.
//
// Zero third-party packages; uses only standard macOS frameworks.

import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation
import ScreenCaptureKit
import Security
import Vision

// MARK: - CLI arguments

struct Config {
    var port: UInt16 = 18775
    var stateDir: String = NSTemporaryDirectory()
    var fake: Bool = false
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
        default:
            break
        }
        i += 1
    }
    return cfg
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

final class LockedBox<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T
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
}

struct CachedFrame {
    let frameSeq: Int
    let pid: pid_t
    let appName: String
    let windowId: UInt32?
    let elements: [Int: CachedElement]
}

/// Password managers and credential vaults excluded from desktop observation,
/// screen capture, and automation by default.
private let PROTECTED_CREDENTIAL_BUNDLES: Set<String> = [
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.apple.passwords",
    "com.apple.keychainaccess",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
    "com.dashlane.dashlanephonefinal",
    "com.lastpass.lastpassmacdesktop",
]

private let PROTECTED_CREDENTIAL_NAMES: Set<String> = [
    "1password",
    "passwords",
    "keychain access",
    "bitwarden",
    "keepassxc",
    "dashlane",
    "lastpass",
]

private func isProtectedCredentialApp(name: String?, bundleId: String?) -> Bool {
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

final class DesktopEngine: @unchecked Sendable {
    let fake: Bool
    private let lock = NSLock()
    private let actionLock = NSLock()
    private var frameSeq: Int = 0
    private var latestFrame: CachedFrame?
    private var stopRequested: Bool = false
    private var fakeSearchValue: String = ""

    init(fake: Bool) {
        self.fake = fake
    }

    private func isStopRequested() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopRequested
    }

    private func clearStopRequested() {
        lock.lock()
        stopRequested = false
        lock.unlock()
    }

    // MARK: Doctor

    func doctor(params: [String: Any] = [:]) -> [String: Any] {
        let requestPerms = (params["request_permissions"] as? Bool) ?? false
        if fake {
            return [
                "platform": "macos",
                "fake": true,
                "accessibility_trusted": true,
                "screen_recording_granted": true,
                "permissions_requested": requestPerms,
                "frontmost_app": ["name": "FixtureApp", "bundle_id": "dev.gents.FixtureApp", "pid": 4242],
                "displays": [["index": 0, "width": 1440, "height": 900, "scale": 2.0]],
            ]
        }
        var axTrusted = AXIsProcessTrusted()
        var screenGranted = CGPreflightScreenCaptureAccess()
        var promptedPermission: String? = nil
        var settingsPane: String? = nil
        if requestPerms {
            // macOS suppresses a second TCC modal when two prompts fire back-to-back,
            // so request Accessibility first and Screen Recording once Accessibility is trusted,
            // then open the matching Privacy & Security pane directly (same pattern as Freefall).
            if !axTrusted {
                let opts = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
                axTrusted = AXIsProcessTrustedWithOptions(opts)
                promptedPermission = "accessibility"
                settingsPane = "Privacy_Accessibility"
            } else if !screenGranted {
                screenGranted = CGRequestScreenCaptureAccess()
                promptedPermission = "screen_recording"
                settingsPane = "Privacy_ScreenCapture"
            }
        }
        var frontInfo: Any = NSNull()
        var displays: [[String: Any]] = []
        DispatchQueue.main.sync {
            if let pane = settingsPane,
               let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") {
                NSWorkspace.shared.open(url)
            }
            if let app = NSWorkspace.shared.frontmostApplication {
                frontInfo = [
                    "name": app.localizedName ?? "",
                    "bundle_id": app.bundleIdentifier ?? "",
                    "pid": Int(app.processIdentifier),
                ]
            }
            displays = NSScreen.screens.enumerated().map { idx, screen in
                [
                    "index": idx,
                    "width": Int(screen.frame.width),
                    "height": Int(screen.frame.height),
                    "scale": Double(screen.backingScaleFactor),
                ]
            }
        }
        var resp: [String: Any] = [
            "platform": "macos",
            "fake": false,
            "accessibility_trusted": axTrusted,
            "screen_recording_granted": screenGranted,
            "permissions_requested": requestPerms,
            "frontmost_app": frontInfo,
            "displays": displays,
        ]
        if let prompted = promptedPermission {
            resp["prompted_permission"] = prompted
        }
        if !axTrusted && !screenGranted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Accessibility prompt, then call op=doctor with request_permissions=true again to request Screen & System Audio Recording."
                : "Call op=doctor with request_permissions=true to prompt for Accessibility first."
            resp["setup_hint"] = "Grant Accessibility first (prompted now when request_permissions=true), then re-run op=doctor with request_permissions=true for Screen & System Audio Recording, then run `gents runtime service restart --home ~/.gents`."
        } else if !axTrusted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Accessibility prompt, then re-run op=doctor to confirm."
                : "Call op=doctor with request_permissions=true to prompt for Accessibility."
            resp["setup_hint"] = "Grant Accessibility in System Settings > Privacy & Security, then re-run op=doctor."
        } else if !screenGranted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Screen & System Audio Recording prompt, then run `gents runtime service restart --home ~/.gents` so the worker picks up the new grant."
                : "Call op=doctor with request_permissions=true to prompt for Screen & System Audio Recording."
            resp["setup_hint"] = "Grant Screen & System Audio Recording in System Settings > Privacy & Security, then run `gents runtime service restart --home ~/.gents`."
        }
        return resp
    }

    // MARK: Apps

    func apps() -> [String: Any] {
        if fake {
            return [
                "apps": [
                    ["pid": 4242, "name": "FixtureApp", "bundle_id": "dev.gents.FixtureApp", "active": true],
                    ["pid": 4243, "name": "Safari", "bundle_id": "com.apple.Safari", "active": false],
                ]
            ]
        }
        var list: [[String: Any]] = []
        DispatchQueue.main.sync {
            list = NSWorkspace.shared.runningApplications
                .filter { $0.activationPolicy == .regular }
                .map { app in
                    [
                        "pid": Int(app.processIdentifier),
                        "name": app.localizedName ?? "",
                        "bundle_id": app.bundleIdentifier ?? "",
                        "active": app.isActive,
                    ]
                }
        }
        return ["apps": list]
    }

    // MARK: Target App Resolution

    private func parsePositivePid(_ raw: Any?) -> pid_t? {
        guard let v = raw as? Int, v > 0, v <= Int(Int32.max) else { return nil }
        return pid_t(v)
    }

    private func resolveTargetApp(targetApp: String?, targetPid: pid_t?) -> (pid: pid_t, name: String, bundleId: String)? {
        var resolved: (pid_t, String, String)?
        DispatchQueue.main.sync {
            if let pid = targetPid, let app = NSRunningApplication(processIdentifier: pid) {
                resolved = (pid, app.localizedName ?? app.bundleIdentifier ?? "pid:\(pid)", app.bundleIdentifier ?? "")
                return
            }
            if let query = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines), !query.isEmpty {
                let lower = query.lowercased()
                let running = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }
                if let exact = running.first(where: {
                    ($0.localizedName?.lowercased() == lower) || ($0.bundleIdentifier?.lowercased() == lower)
                }) {
                    resolved = (exact.processIdentifier, exact.localizedName ?? exact.bundleIdentifier ?? query, exact.bundleIdentifier ?? "")
                    return
                }
                if let partial = running.first(where: {
                    $0.localizedName?.lowercased().contains(lower) ?? false
                }) {
                    resolved = (partial.processIdentifier, partial.localizedName ?? partial.bundleIdentifier ?? query, partial.bundleIdentifier ?? "")
                    return
                }
                return
            }
            if let front = NSWorkspace.shared.frontmostApplication {
                resolved = (front.processIdentifier, front.localizedName ?? front.bundleIdentifier ?? "pid:\(front.processIdentifier)", front.bundleIdentifier ?? "")
            }
        }
        return resolved
    }

    // MARK: Observe

    func observe(params: [String: Any]) -> (Int, [String: Any]) {
        let targetAppName = params["target_app"] as? String
        let targetPidParam = parsePositivePid(params["target_pid"])
        let windowIdParam = (params["window_id"] as? Int).flatMap { $0 > 0 ? UInt32($0) : nil }
        let privateMode = (params["private_mode"] as? Bool) ?? false
        let maxWidth = max(320, min(2560, (params["max_width"] as? Int) ?? 1280))
        let includeImage = (params["include_image"] as? Bool) ?? true
        let includeOcr = (params["include_ocr"] as? Bool) ?? false

        lock.lock()
        frameSeq += 1
        let seq = frameSeq
        let currentFakeSearch = fakeSearchValue
        lock.unlock()

        if fake {
            let pid = targetPidParam ?? 4242
            let appName = targetAppName ?? "FixtureApp"
            let elems: [CachedElement] = [
                CachedElement(
                    id: 1, pid: pid, role: "AXSearchField", title: "Search", label: "Search",
                    inDialog: false, isPassword: false,
                    frame: ["x": 40, "y": 40, "w": 240, "h": 32], axElement: nil
                ),
                CachedElement(
                    id: 2, pid: pid, role: "AXButton", title: "Find", label: "Find",
                    inDialog: false, isPassword: false,
                    frame: ["x": 290, "y": 40, "w": 80, "h": 32], axElement: nil
                ),
                CachedElement(
                    id: 3, pid: pid, role: "AXStaticText",
                    title: currentFakeSearch.isEmpty ? "Ready" : "Results for \(currentFakeSearch)",
                    label: "Status", inDialog: false, isPassword: false,
                    frame: ["x": 40, "y": 90, "w": 320, "h": 24], axElement: nil
                ),
                CachedElement(
                    id: 4, pid: pid, role: "AXSecureTextField", title: "Password", label: "Password",
                    inDialog: false, isPassword: true,
                    frame: ["x": 40, "y": 130, "w": 240, "h": 32], axElement: nil
                ),
            ]
            lock.lock()
            latestFrame = CachedFrame(
                frameSeq: seq,
                pid: pid,
                appName: appName,
                windowId: windowIdParam,
                elements: Dictionary(uniqueKeysWithValues: elems.map { ($0.id, $0) })
            )
            lock.unlock()
            var out: [String: Any] = [
                "frame_seq": seq,
                "private_mode": privateMode,
                "frontmost_app": appName,
                "target_app": appName,
                "target_pid": Int(pid),
                "width": 640,
                "height": 400,
                "elements": elems.map(serializeElement),
            ]
            if includeImage {
                out["image_base64"] = tinyFakeJpegBase64()
                out["image_mime"] = "image/jpeg"
            }
            if includeOcr {
                out["ocr_text"] = currentFakeSearch.isEmpty ? "FixtureApp Ready" : "Results for \(currentFakeSearch)"
            }
            out["windows"] = [["window_id": 1001, "title": appName, "frame": ["x": 0, "y": 0, "w": 640, "h": 400]]]
            return (200, out)
        }

        guard let target = resolveTargetApp(targetApp: targetAppName, targetPid: targetPidParam) else {
            return (404, ["error": "target application is not running"])
        }
        let pid = target.pid
        let appName = target.name
        if isProtectedCredentialApp(name: appName, bundleId: target.bundleId) {
            return (403, ["error": "refused: credential manager \(appName) is protected from desktop observation and automation"])
        }

        let windows = listWindows(pid: pid)
        var targetWinTitle: String?
        var targetWinFrame: [String: Int]?
        if let wantWin = windowIdParam {
            guard let matched = windows.first(where: { ($0["window_id"] as? Int) == Int(wantWin) }) else {
                return (404, ["error": "window_id \(wantWin) was not found among visible windows for \(appName)"])
            }
            targetWinTitle = matched["title"] as? String
            targetWinFrame = matched["frame"] as? [String: Int]
        }

        let elements = AXIsProcessTrusted()
            ? collectAxElements(pid: pid, targetWindowTitle: targetWinTitle, targetWindowFrame: targetWinFrame, strictSingleWindow: windowIdParam != nil)
            : []
        lock.lock()
        latestFrame = CachedFrame(
            frameSeq: seq,
            pid: pid,
            appName: appName,
            windowId: windowIdParam,
            elements: Dictionary(uniqueKeysWithValues: elements.map { ($0.id, $0) })
        )
        lock.unlock()

        var frontName = appName
        if !privateMode {
            DispatchQueue.main.sync {
                frontName = NSWorkspace.shared.frontmostApplication?.localizedName ?? appName
            }
        }

        var out: [String: Any] = [
            "frame_seq": seq,
            "private_mode": privateMode,
            "frontmost_app": frontName,
            "target_app": appName,
            "target_pid": Int(pid),
            "accessibility_trusted": AXIsProcessTrusted(),
            "windows": windows,
            "elements": elements.map(serializeElement),
        ]
        if let w = windowIdParam {
            out["window_id"] = Int(w)
        }

        if includeImage || includeOcr {
            let capturePid: pid_t? = (privateMode || windowIdParam != nil) ? pid : nil
            let captureWidth = includeOcr ? max(maxWidth, 1600) : maxWidth
            if let cgImage = captureImage(privatePid: capturePid, windowId: windowIdParam, maxWidth: captureWidth) {
                if includeOcr {
                    out["ocr_text"] = recognizeText(cgImage)
                }
                if includeImage {
                    let jpegSource: CGImage
                    if cgImage.width > maxWidth {
                        jpegSource = resizeImage(cgImage, maxWidth: maxWidth) ?? cgImage
                    } else {
                        jpegSource = cgImage
                    }
                    if let encoded = encodeBoundedJpeg(jpegSource) {
                        out["width"] = encoded.width
                        out["height"] = encoded.height
                        out["image_base64"] = encoded.base64
                        out["image_mime"] = "image/jpeg"
                    }
                }
            } else if privateMode || windowIdParam != nil {
                return (409, ["error": "window capture failed closed: no matching visible window for \(appName) or Screen Recording not granted"])
            } else {
                out["image_error"] = "Screen Recording permission required to capture frames"
            }
        }
        return (200, out)
    }

    // MARK: Authoritative Element Inspection & Visual Safety Frame (called by plugin before safety gate)

    func inspectElements(params: [String: Any]) -> (Int, [String: Any]) {
        guard let ids = params["element_ids"] as? [Int] else {
            return (400, ["error": "element_ids array is required"])
        }
        let targetApp = params["target_app"] as? String
        let targetPid = parsePositivePid(params["target_pid"])
        let includeImage = (params["include_image"] as? Bool) ?? false
        let privateMode = (params["private_mode"] as? Bool) ?? false
        let windowIdParam = (params["window_id"] as? Int).flatMap { $0 > 0 ? UInt32($0) : nil }
        let maxWidth = max(320, min(1600, (params["max_width"] as? Int) ?? 1024))
        let pointerPoints = parseMarkerPoints(params["marker_points"])

        lock.lock()
        let frame = latestFrame
        lock.unlock()

        var found: [[String: Any]] = []
        var targetBoxes: [[String: Int]] = []
        var respFrameSeq: Any = NSNull()
        var respPid: pid_t? = targetPid
        var respWindowId: UInt32? = windowIdParam
        var respApp: String = targetApp ?? ""

        if !ids.isEmpty {
            guard let current = frame else {
                return (409, ["error": "no active observation; call op=observe first"])
            }
            if let wantPid = targetPid, wantPid != current.pid {
                return (409, ["error": "cached observation belongs to pid \(current.pid), not requested pid \(wantPid); re-observe"])
            }
            if let wantApp = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines),
               !wantApp.isEmpty,
               current.appName.lowercased() != wantApp.lowercased() {
                return (409, ["error": "cached observation belongs to \(current.appName), not \(wantApp); re-observe"])
            }
            if let wantWin = windowIdParam, let curWin = current.windowId, wantWin != curWin {
                return (409, ["error": "cached observation belongs to window_id \(curWin), not requested window_id \(wantWin); re-observe"])
            }
            respFrameSeq = current.frameSeq
            respPid = current.pid
            respWindowId = current.windowId ?? windowIdParam
            respApp = current.appName
            for id in ids {
                if let el = current.elements[id] {
                    found.append(serializeElement(el))
                    if let f = el.frame {
                        targetBoxes.append(f)
                    }
                }
            }
        } else if let current = frame {
            respFrameSeq = current.frameSeq
            if respPid == nil { respPid = current.pid }
            if respApp.isEmpty { respApp = current.appName }
        } else if !fake, let resolved = resolveTargetApp(targetApp: targetApp, targetPid: targetPid) {
            if isProtectedCredentialApp(name: resolved.name, bundleId: resolved.bundleId) {
                return (403, ["error": "refused: credential manager \(resolved.name) is protected from desktop observation and automation"])
            }
            respPid = resolved.pid
            respApp = resolved.name
        }
        if isProtectedCredentialApp(name: respApp, bundleId: nil) {
            return (403, ["error": "refused: credential manager \(respApp) is protected from desktop observation and automation"])
        }

        var out: [String: Any] = [
            "frame_seq": respFrameSeq,
            "target_pid": respPid.map { Int($0) } as Any? ?? NSNull(),
            "window_id": respWindowId.map { Int($0) } as Any? ?? NSNull(),
            "target_app": respApp,
            "elements": found,
        ]

        if includeImage {
            if fake {
                out["width"] = 640
                out["height"] = 400
                out["image_base64"] = tinyFakeJpegBase64()
                out["image_mime"] = "image/jpeg"
            } else {
                let capturePid: pid_t? = (privateMode || windowIdParam != nil) ? respPid : nil
                if let captured = captureImageWithOrigin(privatePid: capturePid, windowId: windowIdParam, maxWidth: maxWidth) {
                    let annotated = annotateSafetyTargets(
                        captured.image,
                        sourceRect: captured.sourceRect,
                        boxes: targetBoxes,
                        points: pointerPoints
                    ) ?? captured.image
                    if let encoded = encodeBoundedJpeg(annotated, maxBase64Bytes: 220_000) {
                        out["width"] = encoded.width
                        out["height"] = encoded.height
                        out["image_base64"] = encoded.base64
                        out["image_mime"] = "image/jpeg"
                    }
                } else {
                    out["image_error"] = "Screen Recording permission required or target window unavailable"
                }
            }
        }
        return (200, out)
    }

    private func parseMarkerPoints(_ raw: Any?) -> [(x: Int, y: Int)] {
        guard let arr = raw as? [[String: Any]] else { return [] }
        var out: [(Int, Int)] = []
        for item in arr.prefix(16) {
            if let x = item["x"] as? Int, let y = item["y"] as? Int {
                out.append((x, y))
            }
        }
        return out
    }

    /// Draws high-contrast target highlights directly on an in-memory copy of
    /// the captured frame so multimodal decision models see the exact button or
    /// pixel coordinate an action is about to hit.
    private func annotateSafetyTargets(
        _ image: CGImage,
        sourceRect: CGRect,
        boxes: [[String: Int]],
        points: [(x: Int, y: Int)]
    ) -> CGImage? {
        if boxes.isEmpty && points.isEmpty { return image }
        let w = image.width
        let h = image.height
        guard w > 0, h > 0, sourceRect.width > 0, sourceRect.height > 0 else { return image }
        let cs = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
            space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return image
        }
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        let sx = CGFloat(w) / sourceRect.width
        let sy = CGFloat(h) / sourceRect.height

        ctx.setStrokeColor(red: 1.0, green: 0.15, blue: 0.15, alpha: 0.95)
        ctx.setFillColor(red: 1.0, green: 0.15, blue: 0.15, alpha: 0.18)
        ctx.setLineWidth(max(2.5, CGFloat(w) / 360.0))

        for b in boxes {
            guard let bx = b["x"], let by = b["y"], let bw = b["w"], let bh = b["h"], bw > 0, bh > 0 else { continue }
            let rx = (CGFloat(bx) - sourceRect.origin.x) * sx
            // CoreGraphics origin is bottom-left; macOS screen/AX coordinates are top-left.
            let ryTop = (CGFloat(by) - sourceRect.origin.y) * sy
            let rw = CGFloat(bw) * sx
            let rh = CGFloat(bh) * sy
            let rect = CGRect(x: rx, y: CGFloat(h) - ryTop - rh, width: rw, height: rh)
            ctx.fill(rect)
            ctx.stroke(rect)
        }
        for pt in points {
            let px = (CGFloat(pt.x) - sourceRect.origin.x) * sx
            let py = CGFloat(h) - ((CGFloat(pt.y) - sourceRect.origin.y) * sy)
            let r: CGFloat = max(12.0, CGFloat(w) / 70.0)
            ctx.strokeEllipse(in: CGRect(x: px - r, y: py - r, width: r * 2, height: r * 2))
            ctx.move(to: CGPoint(x: px - r * 1.4, y: py))
            ctx.addLine(to: CGPoint(x: px + r * 1.4, y: py))
            ctx.move(to: CGPoint(x: px, y: py - r * 1.4))
            ctx.addLine(to: CGPoint(x: px, y: py + r * 1.4))
            ctx.strokePath()
        }
        return ctx.makeImage()
    }

    private func serializeElement(_ el: CachedElement) -> [String: Any] {
        var dict: [String: Any] = [
            "id": el.id,
            "role": el.role,
            "title": el.title,
            "label": el.label,
            "in_dialog": el.inDialog,
            "is_password": el.isPassword,
        ]
        if let f = el.frame {
            dict["frame"] = f
        }
        return dict
    }

    private func tinyFakeJpegBase64() -> String {
        let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: 16,
            pixelsHigh: 16,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        )
        if let rep, let data = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.6]) {
            return data.base64EncodedString()
        }
        return ""
    }

    private func encodeBoundedJpeg(_ image: CGImage, maxBase64Bytes: Int = 280_000) -> (width: Int, height: Int, base64: String)? {
        let rep = NSBitmapImageRep(cgImage: image)
        for q in [0.65, 0.45, 0.30, 0.20] {
            if let data = rep.representation(using: .jpeg, properties: [.compressionFactor: q]) {
                let b64 = data.base64EncodedString()
                if b64.utf8.count <= maxBase64Bytes {
                    return (image.width, image.height, b64)
                }
            }
        }
        // Downscale by half as a final fallback so large Retina screenshots always fit.
        let halfW = max(320, image.width / 2)
        let halfH = max(180, image.height / 2)
        let cs = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil, width: halfW, height: halfH, bitsPerComponent: 8, bytesPerRow: 0,
            space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return nil
        }
        ctx.interpolationQuality = .medium
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: halfW, height: halfH))
        guard let smaller = ctx.makeImage() else { return nil }
        let smallRep = NSBitmapImageRep(cgImage: smaller)
        guard let data = smallRep.representation(using: .jpeg, properties: [.compressionFactor: 0.35]) else {
            return nil
        }
        return (halfW, halfH, data.base64EncodedString())
    }

    private func listWindows(pid: pid_t) -> [[String: Any]] {
        guard let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            return []
        }
        var out: [[String: Any]] = []
        for entry in info {
            guard let ownerPid = entry[kCGWindowOwnerPID as String] as? Int32,
                  ownerPid == pid,
                  let layer = entry[kCGWindowLayer as String] as? Int,
                  layer == 0,
                  let winId = entry[kCGWindowNumber as String] as? Int else {
                continue
            }
            let title = (entry[kCGWindowName as String] as? String) ?? ""
            var frame: [String: Int] = ["x": 0, "y": 0, "w": 0, "h": 0]
            if let bounds = entry[kCGWindowBounds as String] as? [String: Any] {
                let w = Int((bounds["Width"] as? Double) ?? 0)
                let h = Int((bounds["Height"] as? Double) ?? 0)
                if w <= 1 || h <= 1 { continue }
                frame = [
                    "x": Int((bounds["X"] as? Double) ?? 0),
                    "y": Int((bounds["Y"] as? Double) ?? 0),
                    "w": w,
                    "h": h,
                ]
            }
            out.append(["window_id": winId, "title": title, "frame": frame])
            if out.count >= 24 { break }
        }
        return out
    }

    private func resizeImage(_ image: CGImage, maxWidth: Int) -> CGImage? {
        guard image.width > maxWidth, maxWidth > 0 else { return image }
        let targetW = maxWidth
        let targetH = max(1, Int(Double(image.height) * (Double(targetW) / Double(max(1, image.width)))))
        let cs = CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil, width: targetW, height: targetH, bitsPerComponent: 8, bytesPerRow: 0,
            space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return nil
        }
        ctx.interpolationQuality = .high
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: targetW, height: targetH))
        return ctx.makeImage()
    }

    private func recognizeText(_ image: CGImage, maxChars: Int = 12_000) -> String {
        let req = VNRecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.usesLanguageCorrection = true
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        do {
            try handler.perform([req])
        } catch {
            logErr("Vision OCR error: \(error)")
            return ""
        }
        guard let obs = req.results else { return "" }
        // Sort top-to-bottom (Vision y=1 is top), then left-to-right.
        let sorted = obs.sorted { a, b in
            let ay = a.boundingBox.midY
            let by = b.boundingBox.midY
            if abs(ay - by) > 0.015 { return ay > by }
            return a.boundingBox.minX < b.boundingBox.minX
        }
        var lines: [String] = []
        var total = 0
        for item in sorted {
            guard let text = item.topCandidates(1).first?.string.trimmingCharacters(in: .whitespacesAndNewlines),
                  !text.isEmpty else {
                continue
            }
            if total + text.count + 1 > maxChars { break }
            lines.append(text)
            total += text.count + 1
        }
        return lines.joined(separator: "\n")
    }

    private func captureImage(privatePid: pid_t?, windowId: UInt32?, maxWidth: Int) -> CGImage? {
        return captureImageWithOrigin(privatePid: privatePid, windowId: windowId, maxWidth: maxWidth)?.image
    }

    private func captureImageWithOrigin(privatePid: pid_t?, windowId: UInt32?, maxWidth: Int) -> (image: CGImage, sourceRect: CGRect)? {
        guard CGPreflightScreenCaptureAccess() else { return nil }
        let sem = DispatchSemaphore(value: 0)
        let box = LockedBox<(CGImage, CGRect)?>(nil)
        Task {
            defer { sem.signal() }
            do {
                let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                let filter: SCContentFilter
                let sourceRect: CGRect
                if let wantId = windowId {
                    guard let win = content.windows.first(where: {
                        $0.windowID == wantId
                            && (privatePid == nil || $0.owningApplication?.processID == privatePid)
                            && $0.frame.width > 1
                            && $0.frame.height > 1
                    }) else {
                        return
                    }
                    filter = SCContentFilter(desktopIndependentWindow: win)
                    sourceRect = win.frame
                } else if let pid = privatePid {
                    guard let win = content.windows.first(where: {
                        $0.owningApplication?.processID == pid
                            && $0.windowLayer == 0
                            && $0.frame.width > 1
                            && $0.frame.height > 1
                    }) else {
                        return
                    }
                    filter = SCContentFilter(desktopIndependentWindow: win)
                    sourceRect = win.frame
                } else {
                    guard let display = content.displays.first else { return }
                    let excludedVaults = content.windows.filter { win in
                        isProtectedCredentialApp(
                            name: win.owningApplication?.applicationName,
                            bundleId: win.owningApplication?.bundleIdentifier
                        )
                    }
                    filter = SCContentFilter(display: display, excludingWindows: excludedVaults)
                    sourceRect = CGRect(x: CGFloat(display.frame.origin.x), y: CGFloat(display.frame.origin.y), width: CGFloat(display.width), height: CGFloat(display.height))
                }
                let origW = sourceRect.width
                let origH = sourceRect.height
                let targetW = max(1, min(Int(origW), maxWidth))
                let targetH = max(1, Int(Double(origH) * (Double(targetW) / Double(max(1.0, origW)))))
                let cfg = SCStreamConfiguration()
                cfg.width = targetW
                cfg.height = targetH
                cfg.showsCursor = true
                cfg.capturesAudio = false
                let img = try await SCScreenshotManager.captureImage(
                    contentFilter: filter,
                    configuration: cfg
                )
                box.set((img, sourceRect))
            } catch {
                logErr("ScreenCaptureKit error: \(error)")
            }
        }
        _ = sem.wait(timeout: .now() + 8.0)
        return box.get()
    }

    private func axString(_ element: AXUIElement, _ attr: String) -> String {
        var value: CFTypeRef?
        let err = AXUIElementCopyAttributeValue(element, attr as CFString, &value)
        guard err == .success, let str = value as? String else { return "" }
        return str.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func axFrame(_ element: AXUIElement) -> [String: Int]? {
        var posRef: CFTypeRef?
        var sizeRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, kAXPositionAttribute as CFString, &posRef) == .success,
              AXUIElementCopyAttributeValue(element, kAXSizeAttribute as CFString, &sizeRef) == .success,
              let posVal = posRef, let sizeVal = sizeRef,
              CFGetTypeID(posVal) == AXValueGetTypeID(),
              CFGetTypeID(sizeVal) == AXValueGetTypeID() else {
            return nil
        }
        var pt = CGPoint.zero
        var sz = CGSize.zero
        AXValueGetValue(posVal as! AXValue, .cgPoint, &pt)
        AXValueGetValue(sizeVal as! AXValue, .cgSize, &sz)
        if sz.width <= 0 || sz.height <= 0 { return nil }
        return ["x": Int(pt.x), "y": Int(pt.y), "w": Int(sz.width), "h": Int(sz.height)]
    }

    private func collectAxElements(
        pid: pid_t,
        targetWindowTitle: String? = nil,
        targetWindowFrame: [String: Int]? = nil,
        strictSingleWindow: Bool = false,
        maxElements: Int = 120,
        maxDepth: Int = 10
    ) -> [CachedElement] {
        let appEl = AXUIElementCreateApplication(pid)
        var results: [CachedElement] = []
        var nextId = 1
        let interestingRoles: Set<String> = [
            "AXButton", "AXTextField", "AXSearchField", "AXTextArea", "AXSecureTextField",
            "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXComboBox", "AXLink",
            "AXTab", "AXStaticText", "AXSlider",
        ]

        func walk(_ el: AXUIElement, depth: Int, inDialog: Bool) {
            if depth > maxDepth || results.count >= maxElements { return }
            let role = axString(el, kAXRoleAttribute)
            if role == "AXMenuBar" || role == "AXMenuBarItem" { return }
            let subrole = axString(el, kAXSubroleAttribute)
            let nowInDialog = inDialog || role == "AXSheet" || subrole == "AXDialog" || subrole == "AXSystemDialog"
            let isPassword = role == "AXSecureTextField"
                || subrole.lowercased().contains("secure")
                || subrole.lowercased().contains("password")

            // Never descend into or read values of secure/password fields.
            if isPassword {
                let title = String(axString(el, kAXTitleAttribute).prefix(120))
                let label = String(axString(el, kAXDescriptionAttribute).prefix(120))
                results.append(CachedElement(
                    id: nextId, pid: pid, role: role, title: title, label: label,
                    inDialog: nowInDialog, isPassword: true, frame: axFrame(el), axElement: el
                ))
                nextId += 1
                return
            }

            var title = axString(el, kAXTitleAttribute)
            // On macOS, AXStaticText stores visible text in kAXValueAttribute (never read on password fields).
            if role == "AXStaticText" && title.isEmpty {
                title = axString(el, kAXValueAttribute)
            }
            let desc = axString(el, kAXDescriptionAttribute)
            let placeholder = axString(el, "AXPlaceholderValue")
            let label = !desc.isEmpty ? desc : placeholder

            if interestingRoles.contains(role) && (!title.isEmpty || !label.isEmpty || role == "AXTextField" || role == "AXSearchField" || role == "AXTextArea") {
                results.append(CachedElement(
                    id: nextId, pid: pid, role: role,
                    title: String(title.prefix(120)),
                    label: String(label.prefix(120)),
                    inDialog: nowInDialog,
                    isPassword: false,
                    frame: axFrame(el),
                    axElement: el
                ))
                nextId += 1
            }

            var childrenRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(el, kAXChildrenAttribute as CFString, &childrenRef) == .success,
               let children = childrenRef as? [AXUIElement] {
                for child in children {
                    if results.count >= maxElements { break }
                    walk(child, depth: depth + 1, inDialog: nowInDialog)
                }
            }
        }

        // Scope AX traversal to the requested window (when `window_id` was
        // given) or the focused window so `#N` IDs never collide across windows.
        var roots: [AXUIElement] = []
        var windowsRef: CFTypeRef?
        let allWins: [AXUIElement]
        if AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &windowsRef) == .success,
           let wins = windowsRef as? [AXUIElement] {
            allWins = wins
        } else {
            allWins = []
        }

        if strictSingleWindow {
            // Prefer exact frame match (within 4pt tolerance), then exact title match.
            if let wantFrame = targetWindowFrame,
               let wx = wantFrame["x"], let wy = wantFrame["y"], let ww = wantFrame["w"], let wh = wantFrame["h"],
               let byFrame = allWins.first(where: { w in
                   guard let f = axFrame(w), let x = f["x"], let y = f["y"], let bw = f["w"], let bh = f["h"] else {
                       return false
                   }
                   return abs(x - wx) <= 4 && abs(y - wy) <= 4 && abs(bw - ww) <= 4 && abs(bh - wh) <= 4
               }) {
                roots.append(byFrame)
            } else if let wantTitle = targetWindowTitle, !wantTitle.isEmpty,
                      let byTitle = allWins.first(where: { axString($0, kAXTitleAttribute) == wantTitle }) {
                roots.append(byTitle)
            }
            // If window_id was explicitly requested and no matching AXWindow exists, return empty rather than mixing another window.
        } else {
            var focusedRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(appEl, kAXFocusedWindowAttribute as CFString, &focusedRef) == .success,
               let fw = focusedRef {
                roots.append(fw as! AXUIElement)
            } else if let firstWin = allWins.first {
                roots.append(firstWin)
            }
            if roots.isEmpty {
                roots.append(appEl)
            }
        }
        for root in roots {
            if results.count >= maxElements { break }
            walk(root, depth: 0, inDialog: false)
        }
        return results
    }

    // MARK: Act

    func act(params: [String: Any]) -> (Int, [String: Any]) {
        let mode = (params["mode"] as? String) ?? "dry_run"
        let allowDrive = (params["allow_drive"] as? Bool) ?? false
        let confirmed = (params["confirmed"] as? Bool) ?? false
        let expectedFrameSeq = params["expected_frame_seq"] as? Int
        let expectedWindowId = (params["expected_window_id"] as? Int).flatMap { $0 > 0 ? UInt32($0) : nil }
        let targetPid = parsePositivePid(params["target_pid"])
        let targetApp = params["target_app"] as? String
        guard let commands = params["commands"] as? [[String: Any]] else {
            return (400, ["error": "commands array is required"])
        }
        if mode == "dry_run" {
            return (200, ["mode": "dry_run", "executed": 0, "aborted": false, "results": []])
        }

        if !fake {
            if isProtectedCredentialApp(name: targetApp, bundleId: targetApp) {
                return (403, ["error": "refusing to automate protected credential manager: \(targetApp ?? "unknown")"])
            }
            if let resolved = resolveTargetApp(targetApp: targetApp, targetPid: targetPid),
               isProtectedCredentialApp(name: resolved.name, bundleId: resolved.bundleId) {
                return (403, ["error": "refusing to automate protected credential manager: \(resolved.name)"])
            }
        }

        actionLock.lock()
        defer { actionLock.unlock() }
        clearStopRequested()

        // Enforce total wait budget server-side (10s max).
        var totalWait = 0
        for cmd in commands {
            if (cmd["verb"] as? String) == "wait", let args = cmd["args"] as? [String: Any] {
                totalWait += max(0, (args["ms"] as? Int) ?? 0)
            }
        }
        if totalWait > 10_000 {
            return (400, ["error": "total wait across batch exceeds 10000 ms"])
        }

        // Snapshot frame once and validate epoch/target binding when element commands are present.
        let hasElementCmd = commands.contains { ($0["class"] as? String) == "element_act" }
        lock.lock()
        let currentFrame = latestFrame
        lock.unlock()
        if hasElementCmd {
            guard let frame = currentFrame else {
                return (409, ["error": "no cached observation for element commands; call op=observe first"])
            }
            if let expSeq = expectedFrameSeq, expSeq != frame.frameSeq {
                return (409, ["error": "observation changed (expected frame_seq \(expSeq), current \(frame.frameSeq)); re-observe"])
            }
            if let expWin = expectedWindowId, let curWin = frame.windowId, expWin != curWin {
                return (409, ["error": "window_id \(expWin) does not match cached observation window_id \(curWin); re-observe"])
            }
            if let wantPid = targetPid, wantPid != frame.pid {
                return (409, ["error": "target_pid \(wantPid) does not match cached observation pid \(frame.pid); re-observe"])
            }
            if let wantApp = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines),
               !wantApp.isEmpty,
               frame.appName.lowercased() != wantApp.lowercased() {
                return (409, ["error": "target_app \(wantApp) does not match cached observation \(frame.appName); re-observe"])
            }
        }

        var results: [[String: Any]] = []
        for cmd in commands {
            if isStopRequested() {
                return (200, ["mode": mode, "executed": results.count, "aborted": true, "stopped": true, "results": results])
            }
            let verb = (cmd["verb"] as? String) ?? ""
            let cls = (cmd["class"] as? String) ?? ""
            let args = (cmd["args"] as? [String: Any]) ?? [:]
            if verb != "wait" {
                if mode == "background" && (cls == "pointer_act" || cls == "keyboard_act") {
                    return (403, ["error": "background mode refuses pointer/keyboard command: \(verb)"])
                }
                if mode == "drive" && !allowDrive {
                    return (403, ["error": "drive mode requires allow_drive=true"])
                }
            }
            let outcome = executeOne(mode: mode, verb: verb, args: args, frame: currentFrame, confirmed: confirmed)
            results.append(outcome)
            if (outcome["ok"] as? Bool) != true {
                return (200, ["mode": mode, "executed": results.count, "aborted": true, "results": results])
            }
        }
        return (200, ["mode": mode, "executed": results.count, "aborted": false, "results": results])
    }

    private func executeOne(mode: String, verb: String, args: [String: Any], frame: CachedFrame?, confirmed: Bool) -> [String: Any] {
        if verb == "wait" {
            let ms = min(10_000, max(0, (args["ms"] as? Int) ?? 0))
            if !fake && ms > 0 {
                var remaining = ms
                while remaining > 0 {
                    if isStopRequested() {
                        return ["verb": verb, "ok": false, "error": "stopped during wait"]
                    }
                    let slice = min(50, remaining)
                    Thread.sleep(forTimeInterval: Double(slice) / 1000.0)
                    remaining -= slice
                }
            }
            return ["verb": verb, "ok": true, "ms": ms]
        }

        if fake {
            if verb == "el_press" || verb == "el_focus" || verb == "el_type" {
                guard let id = args["element_id"] as? Int, let item = frame?.elements[id] else {
                    return ["verb": verb, "ok": false, "error": "element not in current frame"]
                }
                if item.isPassword && !confirmed {
                    return ["verb": verb, "ok": false, "error": "password element requires confirmation"]
                }
            }
            if verb == "el_type", let text = args["text"] as? String {
                lock.lock()
                fakeSearchValue = text
                lock.unlock()
            }
            return ["verb": verb, "ok": true, "fake": true]
        }

        switch verb {
        case "el_press", "el_focus", "el_type":
            guard let id = args["element_id"] as? Int,
                  let item = frame?.elements[id],
                  let el = item.axElement else {
                return ["verb": verb, "ok": false, "error": "element #\(args["element_id"] ?? -1) not in current table; call op=observe first"]
            }
            if item.isPassword && !confirmed {
                return ["verb": verb, "element_id": id, "ok": false, "error": "password field requires explicit confirmation"]
            }
            // Re-verify live PID and role right before acting (TOCTOU EpochVerified guard).
            var livePid: pid_t = 0
            if AXUIElementGetPid(el, &livePid) != .success || livePid != item.pid {
                return ["verb": verb, "element_id": id, "ok": false, "error": "element #\(id) PID changed; re-observe"]
            }
            let currentRole = axString(el, kAXRoleAttribute)
            if currentRole.isEmpty || currentRole != item.role {
                return ["verb": verb, "element_id": id, "ok": false, "error": "element #\(id) changed role (\(item.role) -> \(currentRole)); re-observe"]
            }
            if verb == "el_press" {
                let err = AXUIElementPerformAction(el, kAXPressAction as CFString)
                return ["verb": verb, "element_id": id, "ok": err == .success, "ax_status": err.rawValue]
            } else if verb == "el_focus" {
                let err = AXUIElementSetAttributeValue(el, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                return ["verb": verb, "element_id": id, "ok": err == .success, "ax_status": err.rawValue]
            } else {
                let text = (args["text"] as? String) ?? ""
                _ = AXUIElementSetAttributeValue(el, kAXFocusedAttribute as CFString, kCFBooleanTrue)
                let err = AXUIElementSetAttributeValue(el, kAXValueAttribute as CFString, text as CFTypeRef)
                return ["verb": verb, "element_id": id, "ok": err == .success, "ax_status": err.rawValue]
            }

        case "open":
            guard let target = args["target"] as? String, !target.isEmpty else {
                return ["verb": verb, "ok": false, "error": "missing open target"]
            }
            if target.hasPrefix("-") {
                return ["verb": verb, "ok": false, "error": "open target cannot start with '-'"]
            }
            if isProtectedCredentialApp(name: target, bundleId: target) {
                return ["verb": verb, "target": target, "ok": false, "error": "refusing to open protected credential manager: \(target)"]
            }
            let lower = target.lowercased()
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            if lower.hasPrefix("https://") || lower.hasPrefix("http://") {
                proc.arguments = mode == "background" ? ["-g", "--", target] : ["--", target]
            } else {
                if target.contains("/") || target.contains("\\") || target.hasPrefix("~") {
                    return ["verb": verb, "ok": false, "error": "open refuses filesystem paths"]
                }
                proc.arguments = mode == "background" ? ["-g", "-a", target] : ["-a", target]
            }
            do {
                try proc.run()
                let deadline = Date().addingTimeInterval(5.0)
                while proc.isRunning && Date() < deadline {
                    if isStopRequested() {
                        proc.terminate()
                        return ["verb": verb, "target": target, "ok": false, "error": "stopped"]
                    }
                    Thread.sleep(forTimeInterval: 0.05)
                }
                if proc.isRunning {
                    proc.terminate()
                    return ["verb": verb, "target": target, "ok": false, "error": "open timed out"]
                }
                return ["verb": verb, "target": target, "ok": proc.terminationStatus == 0]
            } catch {
                return ["verb": verb, "target": target, "ok": false, "error": "\(error)"]
            }

        case "move", "click", "drag", "scroll", "type", "press", "hold", "release", "hold_mouse", "release_mouse":
            return executeDriveEvent(verb: verb, args: args)

        default:
            return ["verb": verb, "ok": false, "error": "unsupported verb \(verb)"]
        }
    }

    private func executeDriveEvent(verb: String, args: [String: Any]) -> [String: Any] {
        guard AXIsProcessTrusted() else {
            return ["verb": verb, "ok": false, "error": "Accessibility permission required for drive mode"]
        }
        guard let src = CGEventSource(stateID: .hidSystemState) else {
            return ["verb": verb, "ok": false, "error": "could not create CGEventSource"]
        }
        switch verb {
        case "move":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            guard let ev = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left) else {
                return ["verb": verb, "ok": false, "error": "failed creating mouseMoved event"]
            }
            ev.post(tap: .cghidEventTap)
            return ["verb": verb, "ok": true]
        case "click":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            let btn = (args["button"] as? String) ?? "left"
            let count = max(1, min(3, (args["count"] as? Int) ?? 1))
            let (down, up, cgBtn): (CGEventType, CGEventType, CGMouseButton) = {
                switch btn {
                case "right": return (.rightMouseDown, .rightMouseUp, .right)
                case "middle": return (.otherMouseDown, .otherMouseUp, .center)
                default: return (.leftMouseDown, .leftMouseUp, .left)
                }
            }()
            for clickIdx in 1...count {
                guard let eDown = CGEvent(mouseEventSource: src, mouseType: down, mouseCursorPosition: pt, mouseButton: cgBtn),
                      let eUp = CGEvent(mouseEventSource: src, mouseType: up, mouseCursorPosition: pt, mouseButton: cgBtn) else {
                    return ["verb": verb, "ok": false, "error": "failed creating click events"]
                }
                eDown.setIntegerValueField(.mouseEventClickState, value: Int64(clickIdx))
                eUp.setIntegerValueField(.mouseEventClickState, value: Int64(clickIdx))
                eDown.post(tap: .cghidEventTap)
                Thread.sleep(forTimeInterval: 0.01)
                eUp.post(tap: .cghidEventTap)
            }
            return ["verb": verb, "ok": true]
        case "hold_mouse", "release_mouse":
            let btn = (args["button"] as? String) ?? "left"
            let loc = CGEvent(source: nil)?.location ?? CGPoint.zero
            let (evType, cgBtn): (CGEventType, CGMouseButton) = {
                switch (verb == "hold_mouse", btn) {
                case (true, "right"): return (.rightMouseDown, .right)
                case (false, "right"): return (.rightMouseUp, .right)
                case (true, "middle"): return (.otherMouseDown, .center)
                case (false, "middle"): return (.otherMouseUp, .center)
                case (true, _): return (.leftMouseDown, .left)
                case (false, _): return (.leftMouseUp, .left)
                }
            }()
            guard let ev = CGEvent(mouseEventSource: src, mouseType: evType, mouseCursorPosition: loc, mouseButton: cgBtn) else {
                return ["verb": verb, "ok": false, "error": "failed creating mouse event"]
            }
            ev.post(tap: .cghidEventTap)
            return ["verb": verb, "ok": true]
        case "drag":
            let p1 = CGPoint(x: (args["x1"] as? Int) ?? 0, y: (args["y1"] as? Int) ?? 0)
            let p2 = CGPoint(x: (args["x2"] as? Int) ?? 0, y: (args["y2"] as? Int) ?? 0)
            guard let d = CGEvent(mouseEventSource: src, mouseType: .leftMouseDown, mouseCursorPosition: p1, mouseButton: .left),
                  let m = CGEvent(mouseEventSource: src, mouseType: .leftMouseDragged, mouseCursorPosition: p2, mouseButton: .left),
                  let u = CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: p2, mouseButton: .left) else {
                return ["verb": verb, "ok": false, "error": "failed creating drag events"]
            }
            d.post(tap: .cghidEventTap)
            Thread.sleep(forTimeInterval: 0.02)
            m.post(tap: .cghidEventTap)
            Thread.sleep(forTimeInterval: 0.02)
            u.post(tap: .cghidEventTap)
            return ["verb": verb, "ok": true]
        case "scroll":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            let dx = Int32((args["dx"] as? Int) ?? 0)
            let dy = Int32((args["dy"] as? Int) ?? 0)
            CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)?
                .post(tap: .cghidEventTap)
            guard let ev = CGEvent(scrollWheelEvent2Source: src, units: .line, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) else {
                return ["verb": verb, "ok": false, "error": "failed creating scroll event"]
            }
            ev.post(tap: .cghidEventTap)
            return ["verb": verb, "ok": true]
        case "type":
            let text = (args["text"] as? String) ?? ""
            for ch in text {
                if isStopRequested() {
                    return ["verb": verb, "ok": false, "error": "stopped during type"]
                }
                if ch == "\n" || ch == "\r" {
                    CGEvent(keyboardEventSource: src, virtualKey: 36, keyDown: true)?.post(tap: .cghidEventTap)
                    CGEvent(keyboardEventSource: src, virtualKey: 36, keyDown: false)?.post(tap: .cghidEventTap)
                } else if ch == "\t" {
                    CGEvent(keyboardEventSource: src, virtualKey: 48, keyDown: true)?.post(tap: .cghidEventTap)
                    CGEvent(keyboardEventSource: src, virtualKey: 48, keyDown: false)?.post(tap: .cghidEventTap)
                } else {
                    var units = Array(String(ch).utf16)
                    if let down = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: true),
                       let up = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: false) {
                        down.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
                        up.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
                        down.post(tap: .cghidEventTap)
                        up.post(tap: .cghidEventTap)
                    }
                }
                Thread.sleep(forTimeInterval: 0.005)
            }
            return ["verb": verb, "ok": true]
        case "press", "hold", "release":
            let combo = (args["key"] as? String) ?? ""
            guard let (keyCode, flags) = parseKeyCombo(combo) else {
                return ["verb": verb, "ok": false, "error": "unmapped key combo \(combo)"]
            }
            if verb == "press" || verb == "hold" {
                guard let down = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: true) else {
                    return ["verb": verb, "ok": false, "error": "failed creating keyDown"]
                }
                down.flags = flags
                down.post(tap: .cghidEventTap)
            }
            if verb == "press" || verb == "release" {
                guard let up = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: false) else {
                    return ["verb": verb, "ok": false, "error": "failed creating keyUp"]
                }
                up.flags = flags
                up.post(tap: .cghidEventTap)
            }
            return ["verb": verb, "ok": true]
        default:
            return ["verb": verb, "ok": false, "error": "unsupported drive verb \(verb)"]
        }
    }

    private func parseKeyCombo(_ combo: String) -> (CGKeyCode, CGEventFlags)? {
        let parts = combo.lowercased().split(separator: "+").map(String.init)
        guard let mainKey = parts.last else { return nil }
        var flags: CGEventFlags = []
        for mod in parts.dropLast() {
            switch mod {
            case "cmd": flags.insert(.maskCommand)
            case "ctrl": flags.insert(.maskControl)
            case "opt": flags.insert(.maskAlternate)
            case "shift": flags.insert(.maskShift)
            default: return nil
            }
        }
        let table: [String: CGKeyCode] = [
            "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
            "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19,
            "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28,
            "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "return": 36,
            "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45,
            "m": 46, ".": 47, "tab": 48, "space": 49, "`": 50, "backspace": 51, "escape": 53,
            "home": 115, "pageup": 116, "forwarddelete": 117, "end": 119, "pagedown": 121,
            "left": 123, "right": 124, "down": 125, "up": 126,
        ]
        guard let code = table[mainKey] else { return nil }
        return (code, flags)
    }

    func stop() -> [String: Any] {
        lock.lock()
        stopRequested = true
        lock.unlock()
        return ["stopped": true, "fake": fake]
    }
}

// MARK: - Hardened Loopback HTTP/1.1 Server

func writeResponse(fd: Int32, status: Int, body: [String: Any]) {
    let reason: String = {
        switch status {
        case 200: return "OK"
        case 400: return "Bad Request"
        case 401: return "Unauthorized"
        case 403: return "Forbidden"
        case 404: return "Not Found"
        case 409: return "Conflict"
        case 413: return "Payload Too Large"
        default: return "Internal Server Error"
        }
    }()
    let jsonData = (try? JSONSerialization.data(withJSONObject: body, options: [])) ?? Data("{}".utf8)
    let header = "HTTP/1.1 \(status) \(reason)\r\nContent-Type: application/json\r\nContent-Length: \(jsonData.count)\r\nConnection: close\r\n\r\n"
    var payload = Data(header.utf8)
    payload.append(jsonData)
    payload.withUnsafeBytes { raw in
        guard let base = raw.baseAddress else { return }
        var sent = 0
        while sent < payload.count {
            let n = Darwin.write(fd, base.advanced(by: sent), payload.count - sent)
            if n < 0 {
                if errno == EINTR { continue }
                break
            }
            if n == 0 { break }
            sent += n
        }
    }
}

enum ReadError: Error {
    case malformed
    case tooLarge
}

func readRequest(fd: Int32) -> Result<(method: String, path: String, headers: [String: String], body: Data), ReadError> {
    var buffer = Data()
    var chunk = [UInt8](repeating: 0, count: 8192)
    let maxBytes = 4 * 1024 * 1024
    var headerEndIndex: Int?
    var contentLength = 0

    while true {
        let n = Darwin.read(fd, &chunk, chunk.count)
        if n < 0 {
            if errno == EINTR { continue }
            break
        }
        if n == 0 { break }
        if buffer.count + n > maxBytes {
            return .failure(.tooLarge)
        }
        buffer.append(chunk, count: n)
        if headerEndIndex == nil, let range = buffer.range(of: Data("\r\n\r\n".utf8)) {
            headerEndIndex = range.upperBound
            let headerStr = String(data: buffer.subdata(in: 0..<range.lowerBound), encoding: .utf8) ?? ""
            for line in headerStr.split(separator: "\r\n").dropFirst() {
                if let colon = line.firstIndex(of: ":") {
                    let k = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
                    let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                    if k == "content-length" {
                        guard let len = Int(v), len >= 0 else {
                            return .failure(.malformed)
                        }
                        if len > maxBytes {
                            return .failure(.tooLarge)
                        }
                        contentLength = len
                    }
                }
            }
        }
        if let end = headerEndIndex {
            let (totalNeeded, overflow) = end.addingReportingOverflow(contentLength)
            if overflow || totalNeeded > maxBytes {
                return .failure(.tooLarge)
            }
            if buffer.count >= totalNeeded {
                break
            }
        }
    }

    guard let end = headerEndIndex else { return .failure(.malformed) }
    let headerData = buffer.subdata(in: 0..<(end - 4))
    guard let headerText = String(data: headerData, encoding: .utf8) else { return .failure(.malformed) }
    let lines = headerText.components(separatedBy: "\r\n")
    guard let reqLine = lines.first else { return .failure(.malformed) }
    let parts = reqLine.split(separator: " ")
    guard parts.count >= 2 else { return .failure(.malformed) }
    var headers: [String: String] = [:]
    for line in lines.dropFirst() {
        if let colon = line.firstIndex(of: ":") {
            let k = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
            let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            headers[k] = v
        }
    }
    let bodyEnd = end + contentLength
    guard bodyEnd <= buffer.count else { return .failure(.malformed) }
    let body = buffer.subdata(in: end..<bodyEnd)
    return .success((String(parts[0]), String(parts[1]), headers, body))
}

func handleClient(clientFd: Int32, token: String, engine: DesktopEngine, fake: Bool) {
    defer { Darwin.close(clientFd) }
    var tv = timeval(tv_sec: 15, tv_usec: 0)
    setsockopt(clientFd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
    setsockopt(clientFd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

    let req: (method: String, path: String, headers: [String: String], body: Data)
    switch readRequest(fd: clientFd) {
    case .success(let parsed):
        req = parsed
    case .failure(.tooLarge):
        writeResponse(fd: clientFd, status: 413, body: ["error": "request body exceeds 4 MiB limit"])
        return
    case .failure(.malformed):
        writeResponse(fd: clientFd, status: 400, body: ["error": "malformed HTTP request"])
        return
    }

    if req.method == "GET" && req.path == "/health" {
        writeResponse(fd: clientFd, status: 200, body: ["status": "ready", "platform": "macos", "fake": fake])
        return
    }
    let expectedAuth = "Bearer \(token)"
    guard let provided = req.headers["authorization"], constantTimeEquals(provided, expectedAuth) else {
        writeResponse(fd: clientFd, status: 401, body: ["error": "unauthorized"])
        return
    }
    let params: [String: Any]
    if req.body.isEmpty {
        params = [:]
    } else if let obj = (try? JSONSerialization.jsonObject(with: req.body, options: [])) as? [String: Any] {
        params = obj
    } else {
        writeResponse(fd: clientFd, status: 400, body: ["error": "request body must be JSON object"])
        return
    }

    switch (req.method, req.path) {
    case ("POST", "/doctor"):
        writeResponse(fd: clientFd, status: 200, body: engine.doctor(params: params))
    case ("POST", "/apps"):
        writeResponse(fd: clientFd, status: 200, body: engine.apps())
    case ("POST", "/observe"):
        let (status, body) = engine.observe(params: params)
        writeResponse(fd: clientFd, status: status, body: body)
    case ("POST", "/inspect_elements"):
        let (status, body) = engine.inspectElements(params: params)
        writeResponse(fd: clientFd, status: status, body: body)
    case ("POST", "/act"):
        let (status, body) = engine.act(params: params)
        writeResponse(fd: clientFd, status: status, body: body)
    case ("POST", "/stop"):
        writeResponse(fd: clientFd, status: 200, body: engine.stop())
    default:
        writeResponse(fd: clientFd, status: 404, body: ["error": "unknown route \(req.method) \(req.path)"])
    }
}

func startServer(cfg: Config) {
    signal(SIGPIPE, SIG_IGN)
    let token = randomHexToken(byteCount: 32)
    let engine = DesktopEngine(fake: cfg.fake)

    let serverFd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
    guard serverFd >= 0 else {
        logErr("socket() failed")
        exit(1)
    }
    var reuse: Int32 = 1
    setsockopt(serverFd, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))

    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = cfg.port.bigEndian
    addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

    let bindResult = withUnsafePointer(to: &addr) { ptr in
        ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
            Darwin.bind(serverFd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
        }
    }
    guard bindResult == 0 else {
        logErr("bind(127.0.0.1:\(cfg.port)) failed: errno=\(errno)")
        exit(1)
    }
    guard Darwin.listen(serverFd, 16) == 0 else {
        logErr("listen() failed")
        exit(1)
    }

    // PluginService contract: first stdout line is the JSON connection descriptor.
    let announce: [String: Any] = [
        "endpoint": "http://127.0.0.1:\(cfg.port)",
        "token": token,
        "platform": "macos",
        "fake": cfg.fake,
        "capabilities": ["doctor", "apps", "observe", "inspect_elements", "background", "drive", "open", "stop"],
    ]
    if let data = try? JSONSerialization.data(withJSONObject: announce, options: []),
       let line = String(data: data, encoding: .utf8) {
        print(line)
        fflush(stdout)
    }

    // Run accept loop on a background queue and keep RunLoop.main alive so
    // AppKit (NSWorkspace, NSScreen) and ScreenCaptureKit stay fresh and deadlock-free.
    let acceptQueue = DispatchQueue(label: "gents.darwin.accept")
    let requestQueue = DispatchQueue(label: "gents.darwin.requests", attributes: .concurrent)
    acceptQueue.async {
        while true {
            var clientAddr = sockaddr_in()
            var clientLen = socklen_t(MemoryLayout<sockaddr_in>.size)
            let clientFd = withUnsafeMutablePointer(to: &clientAddr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.accept(serverFd, sockPtr, &clientLen)
                }
            }
            if clientFd < 0 { continue }
            requestQueue.async {
                handleClient(clientFd: clientFd, token: token, engine: engine, fake: cfg.fake)
            }
        }
    }
    RunLoop.main.run()
}

let cfg = parseArgs()
startServer(cfg: cfg)
