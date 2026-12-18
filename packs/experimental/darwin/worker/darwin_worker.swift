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
import Carbon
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

private let DARWIN_SYNTHETIC_EVENT_TAG: Int64 = 0x4745_4E54_5344_4152

private func postSynthetic(_ ev: CGEvent) {
    ev.setIntegerValueField(.eventSourceUserData, value: DARWIN_SYNTHETIC_EVENT_TAG)
    ev.post(tap: .cghidEventTap)
}

/// Listen-only CGEventTap active during drive-mode batches: ignores synthetic
/// events tagged with `DARWIN_SYNTHETIC_EVENT_TAG` and immediately aborts the
/// batch if the human touches the mouse or keyboard (same safety pattern as
/// Freefall's `InputTap.swift`).
final class HumanInputTap: @unchecked Sendable {
    private let lock = NSLock()
    private var tap: CFMachPort?
    private var runLoop: CFRunLoop?
    private var finished: DispatchSemaphore?
    private var _detected = false
    private var firstMovePoint: CGPoint?
    private let onInterrupt: () -> Void
    private static let moveThresholdPt: CGFloat = 24.0

    init(onInterrupt: @escaping () -> Void) {
        self.onInterrupt = onInterrupt
    }

    var detected: Bool {
        lock.lock()
        defer { lock.unlock() }
        return _detected
    }

    fileprivate func handleEvent(_ type: CGEventType, _ event: CGEvent) {
        if event.getIntegerValueField(.eventSourceUserData) == DARWIN_SYNTHETIC_EVENT_TAG {
            return
        }
        var shouldFire = false
        lock.lock()
        if !_detected {
            if type == .mouseMoved {
                let loc = event.location
                if let origin = firstMovePoint {
                    let dx = loc.x - origin.x
                    let dy = loc.y - origin.y
                    if (dx * dx + dy * dy) >= (Self.moveThresholdPt * Self.moveThresholdPt) {
                        _detected = true
                        shouldFire = true
                    }
                } else {
                    firstMovePoint = loc
                }
            } else {
                _detected = true
                shouldFire = true
            }
        }
        lock.unlock()
        if shouldFire {
            onInterrupt()
        }
    }

    func start() -> Bool {
        let mask: CGEventMask =
            (1 << CGEventType.leftMouseDown.rawValue)
            | (1 << CGEventType.rightMouseDown.rawValue)
            | (1 << CGEventType.otherMouseDown.rawValue)
            | (1 << CGEventType.mouseMoved.rawValue)
            | (1 << CGEventType.leftMouseDragged.rawValue)
            | (1 << CGEventType.rightMouseDragged.rawValue)
            | (1 << CGEventType.scrollWheel.rawValue)
            | (1 << CGEventType.keyDown.rawValue)
            | (1 << CGEventType.flagsChanged.rawValue)
        let refcon = Unmanaged.passUnretained(self).toOpaque()
        let callback: CGEventTapCallBack = { _, type, event, userInfo in
            if let userInfo {
                let instance = Unmanaged<HumanInputTap>.fromOpaque(userInfo).takeUnretainedValue()
                if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
                    instance.lock.lock()
                    let port = instance.tap
                    instance.lock.unlock()
                    if let port {
                        CGEvent.tapEnable(tap: port, enable: true)
                    }
                    return Unmanaged.passUnretained(event)
                }
                instance.handleEvent(type, event)
            }
            return Unmanaged.passUnretained(event)
        }
        guard let port = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .listenOnly,
            eventsOfInterest: mask,
            callback: callback,
            userInfo: refcon
        ) else {
            return false
        }
        let ready = DispatchSemaphore(value: 0)
        let done = DispatchSemaphore(value: 0)
        lock.lock()
        tap = port
        finished = done
        lock.unlock()
        let thread = Thread {
            let rl = CFRunLoopGetCurrent()
            let src = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0)
            CFRunLoopAddSource(rl, src, .commonModes)
            CGEvent.tapEnable(tap: port, enable: true)
            self.lock.lock()
            self.runLoop = rl
            self.lock.unlock()
            ready.signal()
            CFRunLoopRun()
            if let src {
                CFRunLoopRemoveSource(rl, src, .commonModes)
            }
            done.signal()
        }
        thread.start()
        if ready.wait(timeout: .now() + 0.5) != .success {
            stop()
            return false
        }
        return true
    }

    func stop() {
        lock.lock()
        let port = tap
        let rl = runLoop
        let done = finished
        tap = nil
        runLoop = nil
        finished = nil
        lock.unlock()
        if let port {
            CGEvent.tapEnable(tap: port, enable: false)
            CFMachPortInvalidate(port)
        }
        if let rl {
            CFRunLoopStop(rl)
        }
        if let done {
            _ = done.wait(timeout: .now() + 0.25)
        }
    }
}

/// Lightweight, click-through, non-activating macOS visual indicator showing
/// when Gents is observing, acting in the background, or driving the desktop.
/// Uses `sharingType = .none` and `ignoresMouseEvents = true` so it never
/// steals focus, never blocks clicks, and never appears in ScreenCaptureKit
/// captures or Vision OCR. Completely disabled in `fake` mode.
final class ActivityOverlay: @unchecked Sendable {
    private let disabled: Bool
    private var pillPanel: NSPanel?
    private var pillLabel: NSTextField?
    private var dotView: NSView?
    private var pillGen: Int = 0
    private var pulsePanel: NSPanel?
    private var pulseGen: Int = 0

    init(disabled: Bool) {
        self.disabled = disabled
    }

    private func primaryScreenHeight() -> CGFloat {
        if let primary = NSScreen.screens.first(where: { $0.frame.origin == .zero }) {
            return primary.frame.height
        }
        return NSScreen.main?.frame.height ?? 900
    }

    private func appKitRect(fromQuartz r: CGRect) -> NSRect {
        let h = primaryScreenHeight()
        return NSRect(x: r.origin.x, y: h - (r.origin.y + r.height), width: r.width, height: r.height)
    }

    private func screen(forQuartzRect r: CGRect?) -> NSScreen? {
        guard let r else { return NSScreen.main ?? NSScreen.screens.first }
        let ak = appKitRect(fromQuartz: r)
        let center = NSPoint(x: ak.midX, y: ak.midY)
        return NSScreen.screens.first(where: { $0.frame.contains(center) })
            ?? NSScreen.screens.max(by: { a, b in
                let ia = a.frame.intersection(ak)
                let ib = b.frame.intersection(ak)
                return (ia.isNull ? 0 : ia.width * ia.height) < (ib.isNull ? 0 : ib.width * ib.height)
            })
            ?? NSScreen.main
            ?? NSScreen.screens.first
    }

    private func makeOverlayPanel(frame: NSRect, shadow: Bool) -> NSPanel {
        let p = NSPanel(
            contentRect: frame,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        p.level = .statusBar
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = shadow
        p.ignoresMouseEvents = true
        p.isReleasedWhenClosed = false
        p.hidesOnDeactivate = false
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        p.sharingType = .none
        return p
    }

    func showStatus(_ text: String, color: NSColor, near quartzRect: CGRect? = nil, holdSeconds: Double = 1.6) {
        guard !disabled else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, let scr = self.screen(forQuartzRect: quartzRect) else { return }
            self.pillGen += 1
            let gen = self.pillGen

            let font = NSFont.systemFont(ofSize: 12, weight: .medium)
            let measured = (text as NSString).size(withAttributes: [.font: font])
            let pillW = min(max(160, ceil(measured.width) + 42), max(220, scr.visibleFrame.width - 40))
            let pillH: CGFloat = 30
            let originX = scr.visibleFrame.midX - pillW / 2
            let originY = scr.visibleFrame.maxY - pillH - 12
            let frame = NSRect(x: originX, y: originY, width: pillW, height: pillH)

            let panel: NSPanel
            let label: NSTextField
            let dot: NSView
            if let existing = self.pillPanel, let existingLabel = self.pillLabel, let existingDot = self.dotView {
                panel = existing
                label = existingLabel
                dot = existingDot
                panel.setFrame(frame, display: true)
            } else {
                panel = self.makeOverlayPanel(frame: frame, shadow: true)
                let root = NSView(frame: NSRect(origin: .zero, size: frame.size))
                root.wantsLayer = true
                root.layer?.backgroundColor = NSColor(white: 0.09, alpha: 0.88).cgColor
                root.layer?.cornerRadius = pillH / 2
                root.layer?.borderWidth = 1.0
                root.layer?.borderColor = NSColor(white: 1.0, alpha: 0.16).cgColor
                root.autoresizingMask = [.width, .height]

                dot = NSView(frame: NSRect(x: 12, y: (pillH - 8) / 2, width: 8, height: 8))
                dot.wantsLayer = true
                dot.layer?.cornerRadius = 4
                root.addSubview(dot)

                label = NSTextField(labelWithString: text)
                label.font = font
                label.textColor = .white
                label.lineBreakMode = .byTruncatingTail
                label.frame = NSRect(x: 26, y: 6, width: pillW - 38, height: 18)
                label.autoresizingMask = [.width]
                root.addSubview(label)

                panel.contentView = root
                self.pillPanel = panel
                self.pillLabel = label
                self.dotView = dot
            }
            dot.layer?.backgroundColor = color.cgColor
            label.stringValue = text
            label.frame = NSRect(x: 26, y: 6, width: pillW - 38, height: 18)
            panel.orderFrontRegardless()

            DispatchQueue.main.asyncAfter(deadline: .now() + holdSeconds) { [weak self] in
                guard let self, self.pillGen == gen else { return }
                self.pillPanel?.orderOut(nil)
            }
        }
    }

    func flashRect(_ quartzRect: CGRect, color: NSColor, duration: Double = 0.75) {
        guard !disabled, quartzRect.width > 1, quartzRect.height > 1 else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.pulseGen += 1
            let gen = self.pulseGen
            let padded = quartzRect.insetBy(dx: -4, dy: -4)
            let frame = self.appKitRect(fromQuartz: padded)
            let panel = self.pulsePanel ?? self.makeOverlayPanel(frame: frame, shadow: false)
            self.pulsePanel = panel
            panel.setFrame(frame, display: true)
            let v = NSView(frame: NSRect(origin: .zero, size: frame.size))
            v.wantsLayer = true
            v.layer?.cornerRadius = 7
            v.layer?.borderWidth = 2.5
            v.layer?.borderColor = color.withAlphaComponent(0.95).cgColor
            v.layer?.backgroundColor = color.withAlphaComponent(0.14).cgColor
            panel.contentView = v
            panel.orderFrontRegardless()

            DispatchQueue.main.asyncAfter(deadline: .now() + duration) { [weak self] in
                guard let self, self.pulseGen == gen else { return }
                self.pulsePanel?.orderOut(nil)
            }
        }
    }

    func flashPoint(_ quartzPoint: CGPoint, color: NSColor, duration: Double = 0.65) {
        guard !disabled else { return }
        let r: CGFloat = 16
        let box = CGRect(x: quartzPoint.x - r, y: quartzPoint.y - r, width: r * 2, height: r * 2)
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.pulseGen += 1
            let gen = self.pulseGen
            let frame = self.appKitRect(fromQuartz: box)
            let panel = self.pulsePanel ?? self.makeOverlayPanel(frame: frame, shadow: false)
            self.pulsePanel = panel
            panel.setFrame(frame, display: true)
            let v = NSView(frame: NSRect(origin: .zero, size: frame.size))
            v.wantsLayer = true
            v.layer?.cornerRadius = r
            v.layer?.borderWidth = 2.5
            v.layer?.borderColor = color.withAlphaComponent(0.95).cgColor
            v.layer?.backgroundColor = color.withAlphaComponent(0.18).cgColor
            panel.contentView = v
            panel.orderFrontRegardless()

            DispatchQueue.main.asyncAfter(deadline: .now() + duration) { [weak self] in
                guard let self, self.pulseGen == gen else { return }
                self.pulsePanel?.orderOut(nil)
            }
        }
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
    private let overlay: ActivityOverlay
    private var frameSeq: Int = 0
    private var latestFrame: CachedFrame?
    private var latestLabelFrame: CachedFrame?
    private var lastWindowTitleByKey: [String: String] = [:]
    private var lastSyntheticInputAt: Date = .distantPast
    private var stopRequested: Bool = false
    private var heldMouseButtons: Set<String> = []
    private var heldKeys: Set<CGKeyCode> = []
    private var fakeSearchValue: String = ""
    /// Last ScreenCaptureKit failure (for precise capture error reporting).
    private let lastCaptureError = LockedBox<String?>(nil)

    init(fake: Bool) {
        self.fake = fake
        self.overlay = ActivityOverlay(disabled: fake)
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

    private func recordSyntheticInput() {
        lock.lock()
        lastSyntheticInputAt = Date()
        lock.unlock()
    }

    /// Lightweight, permission-free operator-activity signal using macOS HID
    /// idle time compared against our own last synthetic event timestamp.
    private func operatorActivityReport() -> (active: Bool, idleSecs: Double) {
        if fake {
            return (false, 999.0)
        }
        let types: [CGEventType] = [
            .leftMouseDown, .rightMouseDown, .mouseMoved, .scrollWheel, .keyDown, .flagsChanged,
        ]
        var minIdle = Double.infinity
        for t in types {
            let secs = CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: t)
            if secs.isFinite && secs >= 0 && secs < minIdle {
                minIdle = secs
            }
        }
        if !minIdle.isFinite {
            return (false, 999.0)
        }
        lock.lock()
        let synthAge = Date().timeIntervalSince(lastSyntheticInputAt)
        lock.unlock()
        let rounded = (minIdle * 10.0).rounded() / 10.0
        let active = minIdle < 5.0 && (synthAge > minIdle + 0.25)
        return (active, rounded)
    }

    private func windowTitleKey(pid: pid_t, windowId: UInt32?) -> String {
        if let w = windowId { return "pid:\(pid):win:\(w)" }
        return "pid:\(pid)"
    }

    private func activeWindowTitle(pid: pid_t, windowId: UInt32?, explicitTitle: String?, windows: [[String: Any]]) -> String {
        if let explicit = explicitTitle?.trimmingCharacters(in: .whitespacesAndNewlines), !explicit.isEmpty {
            return explicit
        }
        if let w = windowId,
           let matched = windows.first(where: { ($0["window_id"] as? Int) == Int(w) }),
           let title = (matched["title"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !title.isEmpty {
            return title
        }
        if AXIsProcessTrusted() {
            let appEl = AXUIElementCreateApplication(pid)
            for attr in [kAXFocusedWindowAttribute, kAXMainWindowAttribute] {
                var winRef: CFTypeRef?
                if AXUIElementCopyAttributeValue(appEl, attr as CFString, &winRef) == .success,
                   let winRef, CFGetTypeID(winRef) == AXUIElementGetTypeID() {
                    let winEl = unsafeBitCast(winRef, to: AXUIElement.self)
                    let title = axString(winEl, kAXTitleAttribute).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !title.isEmpty {
                        return title
                    }
                }
            }
        }
        if let onScreen = windows.first(where: { ($0["on_current_space"] as? Bool) == true }),
           let title = (onScreen["title"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !title.isEmpty {
            return title
        }
        return ""
    }

    private func checkAndUpdateExternalWindowChange(pid: pid_t, windowId: UInt32?, currentTitle: String, recordOnly: Bool) -> [String: Any]? {
        guard !currentTitle.isEmpty else { return nil }
        let key = windowTitleKey(pid: pid, windowId: windowId)
        lock.lock()
        let prev = lastWindowTitleByKey[key]
        lastWindowTitleByKey[key] = currentTitle
        lock.unlock()
        if !recordOnly, let prev, !prev.isEmpty, prev != currentTitle {
            return [
                "reason": "window_title_changed",
                "previous_title": prev,
                "current_title": currentTitle,
            ]
        }
        return nil
    }

    private func clearSyntheticHolds() {
        lock.lock()
        heldMouseButtons.removeAll()
        heldKeys.removeAll()
        lock.unlock()
    }

    private func recordMouseHold(button: String, held: Bool) {
        lock.lock()
        if held {
            heldMouseButtons.insert(button)
        } else {
            heldMouseButtons.remove(button)
        }
        lock.unlock()
    }

    private func recordKeyHold(keyCode: CGKeyCode, held: Bool) {
        lock.lock()
        if held {
            heldKeys.insert(keyCode)
        } else {
            heldKeys.remove(keyCode)
        }
        lock.unlock()
    }

    private func releaseAllSyntheticHolds() {
        lock.lock()
        let buttons = heldMouseButtons
        let keys = heldKeys
        heldMouseButtons.removeAll()
        heldKeys.removeAll()
        lock.unlock()
        guard !fake, (!buttons.isEmpty || !keys.isEmpty),
              let src = CGEventSource(stateID: .hidSystemState) else { return }
        let loc = CGEvent(source: nil)?.location ?? CGPoint.zero
        for btn in buttons {
            let (evType, cgBtn): (CGEventType, CGMouseButton) = {
                switch btn {
                case "right": return (.rightMouseUp, .right)
                case "middle": return (.otherMouseUp, .center)
                default: return (.leftMouseUp, .left)
                }
            }()
            if let ev = CGEvent(mouseEventSource: src, mouseType: evType, mouseCursorPosition: loc, mouseButton: cgBtn) {
                postSynthetic(ev)
            }
        }
        for keyCode in keys {
            if let up = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: false) {
                postSynthetic(up)
            }
        }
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
            if let pid = targetPid {
                // An explicit PID that is no longer running must never fall
                // back to another app (e.g. the frontmost one).
                if let app = NSRunningApplication(processIdentifier: pid) {
                    resolved = (pid, app.localizedName ?? app.bundleIdentifier ?? "pid:\(pid)", app.bundleIdentifier ?? "")
                }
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
        let compact = (params["compact"] as? Bool) ?? false
        let maxWidth = max(320, min(2560, (params["max_width"] as? Int) ?? 1280))
        let includeImage = (params["include_image"] as? Bool) ?? true
        let includeOcr = (params["include_ocr"] as? Bool) ?? false
        let wantFront = (params["bring_to_front"] as? Bool) ?? false
        let restoreFocus = (params["restore_focus"] as? Bool) ?? false

        lock.lock()
        frameSeq += 1
        let seq = frameSeq
        let currentFakeSearch = fakeSearchValue
        lock.unlock()
        // `#oN` targets only ever refer to the latest observation.
        A11yFallbackState.shared.setOcr(nil)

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
            let serialized = serializeElements(elems, compact: compact)
            lock.lock()
            latestFrame = CachedFrame(
                frameSeq: seq,
                pid: pid,
                appName: appName,
                bundleId: "dev.gents.FixtureApp",
                windowId: windowIdParam,
                elements: Dictionary(uniqueKeysWithValues: elems.map { ($0.id, $0) }),
                captureRect: CGRect(x: 0, y: 0, width: 640, height: 400)
            )
            lock.unlock()
            var out: [String: Any] = [
                "frame_seq": seq,
                "private_mode": privateMode,
                "frontmost_app": appName,
                "target_is_frontmost": true,
                "target_app": appName,
                "target_pid": Int(pid),
                "width": 640,
                "height": 400,
                "elements": serialized.items,
            ]
            if serialized.truncatedByBytes {
                out["elements_truncated_by_bytes"] = true
            }
            if includeImage {
                out["image_base64"] = tinyFakeJpegBase64()
                out["image_mime"] = "image/jpeg"
            }
            if includeOcr {
                out["ocr_text"] = currentFakeSearch.isEmpty ? "FixtureApp Ready" : "Results for \(currentFakeSearch)"
                let items = fakeOcrItems()
                A11yFallbackState.shared.setOcr(CachedOcr(frameSeq: seq, pid: pid, items: items))
                out["ocr_items"] = items.map(serializeOcrItem)
            }
            out["windows"] = [["window_id": 1001, "title": appName, "frame": ["x": 0, "y": 0, "w": 640, "h": 400], "on_current_space": true, "state": "on_screen"]]
            out["target_on_current_space"] = true
            if wantFront {
                out["focus"] = ["requested": true, "fake": true, "method": "already_frontmost", "activated": true, "window_on_screen": true, "restored": false]
            }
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

        // Optional Space switch: activate the target before listing/capturing,
        // and re-activate the previously frontmost app on every exit path.
        var focusReport: [String: Any]? = nil
        if wantFront {
            focusReport = bringToFront(pid: pid, name: appName, bundleId: target.bundleId, windowId: windowIdParam)
        }
        func withFocus(_ status: Int, _ body: [String: Any]) -> (Int, [String: Any]) {
            guard var report = focusReport else { return (status, body) }
            if restoreFocus { report["restored"] = restorePreviousFocus(report) }
            var b = body
            b["focus"] = report
            return (status, b)
        }

        let windows = listWindows(pid: pid)
        var targetWinTitle: String?
        var targetWinFrame: [String: Int]?
        if let wantWin = windowIdParam {
            guard let matched = windows.first(where: { ($0["window_id"] as? Int) == Int(wantWin) }) else {
                return withFocus(404, [
                    "error_code": "window_not_found",
                    "error": "window_id \(wantWin) was not found among \(appName)'s windows on any Space",
                    "windows": windows,
                ])
            }
            targetWinTitle = matched["title"] as? String
            targetWinFrame = matched["frame"] as? [String: Int]
        }

        let elements = AXIsProcessTrusted()
            ? collectAxElements(pid: pid, targetWindowTitle: targetWinTitle, targetWindowFrame: targetWinFrame, strictSingleWindow: windowIdParam != nil, maxElements: (params["max_elements"] as? Int) ?? 200)
            : []
        let preferredRect: CGRect? = rectFromFrameDict(targetWinFrame)
            ?? focusedAxWindowFrame(pid: pid)
            ?? elements.compactMap { rectFromFrameDict($0.frame) }.first
            ?? windows
                .first(where: { ($0["on_current_space"] as? Bool) == true })
                .flatMap { rectFromFrameDict($0["frame"] as? [String: Int]) }
        lock.lock()
        latestFrame = CachedFrame(
            frameSeq: seq,
            pid: pid,
            appName: appName,
            bundleId: target.bundleId,
            windowId: windowIdParam,
            elements: Dictionary(uniqueKeysWithValues: elements.map { ($0.id, $0) }),
            captureRect: preferredRect
        )
        lock.unlock()

        let frontApp = frontmostInfo()
        let targetIsFrontmost = (frontApp?.pid == pid)
        let serialized = serializeElements(elements, compact: compact)
        let currentWinTitle = activeWindowTitle(pid: pid, windowId: windowIdParam, explicitTitle: targetWinTitle, windows: windows)
        let isInternalAfterAct = (params["_internal_after_act"] as? Bool) == true
        let externalChange = checkAndUpdateExternalWindowChange(
            pid: pid,
            windowId: windowIdParam,
            currentTitle: currentWinTitle,
            recordOnly: isInternalAfterAct
        )
        let opActivity = operatorActivityReport()
        if !isInternalAfterAct {
            overlay.showStatus(
                "Gents · observing \(appName)",
                color: NSColor(calibratedRed: 0.20, green: 0.83, blue: 0.60, alpha: 1.0),
                near: preferredRect,
                holdSeconds: 1.1
            )
        }

        var out: [String: Any] = [
            "frame_seq": seq,
            "private_mode": privateMode,
            "target_is_frontmost": targetIsFrontmost,
            "operator_active": opActivity.active,
            "operator_idle_secs": opActivity.idleSecs,
            "target_app": appName,
            "target_pid": Int(pid),
            "accessibility_trusted": AXIsProcessTrusted(),
            "windows": windows,
            "target_on_current_space": windows.contains { ($0["on_current_space"] as? Bool) == true },
            "elements": serialized.items,
            "ax_walk": A11yFallbackState.shared.getWalkStats(),
        ]
        if !currentWinTitle.isEmpty {
            out["window_title"] = currentWinTitle
        }
        if let externalChange {
            out["external_change"] = externalChange
        }
        if serialized.truncatedByBytes {
            out["elements_truncated_by_bytes"] = true
        }
        if !privateMode {
            out["frontmost_app"] = frontApp?.name ?? ""
        } else if targetIsFrontmost {
            out["frontmost_app"] = appName
        }
        if let w = windowIdParam {
            out["window_id"] = Int(w)
        }

        if includeImage || includeOcr {
            let explicitTarget = (targetAppName?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
                || (targetPidParam != nil)
            let capturePid: pid_t? = (privateMode || windowIdParam != nil || explicitTarget) ? pid : nil
            let captureWidth = includeOcr ? max(maxWidth, 1600) : maxWidth
            lastCaptureError.set(nil)
            var captured = captureImageWithOrigin(
                privatePid: capturePid, windowId: windowIdParam, maxWidth: captureWidth, preferredRect: preferredRect
            )
            if captured == nil, wantFront, capturePid != nil, hasOnScreenWindow(pid: pid, windowId: windowIdParam) {
                // ScreenCaptureKit's shareable content can lag a Space switch.
                sleepMs(250)
                captured = captureImageWithOrigin(
                    privatePid: capturePid, windowId: windowIdParam, maxWidth: captureWidth, preferredRect: preferredRect
                )
            }
            if let captured = captured {
                let cgImage = captured.image
                lock.lock()
                if let cur = latestFrame, cur.frameSeq == seq {
                    latestFrame = CachedFrame(
                        frameSeq: cur.frameSeq,
                        pid: cur.pid,
                        appName: cur.appName,
                        bundleId: cur.bundleId,
                        windowId: cur.windowId,
                        elements: cur.elements,
                        captureRect: captured.sourceRect
                    )
                }
                lock.unlock()
                out["capture_rect"] = [
                    "x": Int(captured.sourceRect.origin.x),
                    "y": Int(captured.sourceRect.origin.y),
                    "w": Int(captured.sourceRect.width),
                    "h": Int(captured.sourceRect.height),
                ]
                if includeOcr {
                    let items = recognizeTextItems(cgImage, sourceRect: captured.sourceRect)
                    A11yFallbackState.shared.setOcr(CachedOcr(frameSeq: seq, pid: pid, items: items))
                    out["ocr_text"] = String(items.map(\.text).joined(separator: "\n").prefix(12_000))
                    out["ocr_items"] = items.map(serializeOcrItem)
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
                return withFocus(409, classifyCaptureFailure(
                    pid: pid, appName: appName, windowId: windowIdParam,
                    windows: listWindows(pid: pid), attemptedBringToFront: wantFront
                ))
            } else if explicitTarget {
                let why = classifyCaptureFailure(
                    pid: pid, appName: appName, windowId: nil,
                    windows: listWindows(pid: pid), attemptedBringToFront: wantFront
                )
                out["image_error_code"] = (why["error_code"] as? String) ?? "capture_failed"
                out["image_error"] = (why["error"] as? String) ?? "target window capture failed"
                if let hint = why["hint"] as? String {
                    out["image_hint"] = hint
                }
            } else {
                let why = classifyCaptureFailure(pid: pid, appName: appName, windowId: nil, windows: windows, attemptedBringToFront: wantFront)
                let code = CGPreflightScreenCaptureAccess() ? "capture_failed" : "screen_recording_denied"
                out["image_error_code"] = code
                out["image_error"] = code == "screen_recording_denied"
                    ? "Screen Recording permission required to capture frames"
                    : ((why["capture_error"] as? String).map { "display capture failed: \($0)" } ?? "display capture failed")
            }
        }
        return withFocus(200, out)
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

        let labelRefs = (params["label_refs"] as? [[String: Any]]) ?? []
        var labelElementsSource: [CachedElement] = []
        var labelSeq: Int = 0
        var labelWalkTruncated = false

        if !ids.isEmpty {
            guard let current = frame else {
                return (409, ["error": "no active observation; call op=observe first"])
            }
            if let wantPid = targetPid, wantPid != current.pid {
                return (409, ["error": "cached observation belongs to pid \(current.pid), not requested pid \(wantPid); re-observe"])
            }
            if let wantApp = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines),
               !wantApp.isEmpty,
               current.appName.lowercased() != wantApp.lowercased(),
               current.bundleId.lowercased() != wantApp.lowercased() {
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
        } else if !fake,
                  ((targetApp?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false) || targetPid != nil) {
            guard let resolved = resolveTargetApp(targetApp: targetApp, targetPid: targetPid) else {
                return (404, ["error": "target application is not running"])
            }
            if isProtectedCredentialApp(name: resolved.name, bundleId: resolved.bundleId) {
                return (403, ["error": "refused: credential manager \(resolved.name) is protected from desktop observation and automation"])
            }
            respPid = resolved.pid
            respApp = resolved.name
            if let current = frame, current.pid == resolved.pid {
                respFrameSeq = current.frameSeq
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

        if !labelRefs.isEmpty {
            if fake {
                let fakePid = respPid ?? targetPid ?? frame?.pid ?? 4242
                let fakeApp = respApp.isEmpty ? (targetApp ?? frame?.appName ?? "FixtureApp") : respApp
                let fakeFrame: CachedFrame
                if let current = frame, current.pid == fakePid {
                    fakeFrame = current
                } else {
                    _ = observe(params: ["target_app": fakeApp, "target_pid": Int(fakePid), "include_image": false, "include_ocr": false, "_internal_after_act": true])
                    lock.lock()
                    let refreshed = latestFrame
                    lock.unlock()
                    guard let refreshed else {
                        return (500, ["error": "failed creating fake label frame"])
                    }
                    fakeFrame = refreshed
                }
                lock.lock()
                latestLabelFrame = fakeFrame
                lock.unlock()
                if ids.isEmpty {
                    respFrameSeq = fakeFrame.frameSeq
                    respPid = fakeFrame.pid
                    respApp = fakeFrame.appName
                }
                labelSeq = fakeFrame.frameSeq
                labelElementsSource = fakeFrame.elements.values.sorted { $0.id < $1.id }
            } else {
                guard let resolved = resolveTargetApp(
                    targetApp: respApp.isEmpty ? targetApp : respApp,
                    targetPid: respPid ?? targetPid
                ) else {
                    return (404, ["error": "target application is not running"])
                }
                if isProtectedCredentialApp(name: resolved.name, bundleId: resolved.bundleId) {
                    return (403, ["error": "refused: credential manager \(resolved.name) is protected from desktop observation and automation"])
                }
                let windows = listWindows(pid: resolved.pid)
                var targetWinTitle: String?
                var targetWinFrame: [String: Int]?
                if let wantWin = windowIdParam {
                    guard let matched = windows.first(where: { ($0["window_id"] as? Int) == Int(wantWin) }) else {
                        return (404, ["error_code": "window_not_found", "error": "window_id \(wantWin) was not found among \(resolved.name)'s windows"])
                    }
                    targetWinTitle = matched["title"] as? String
                    targetWinFrame = matched["frame"] as? [String: Int]
                }
                let liveElems = AXIsProcessTrusted()
                    ? collectAxElements(pid: resolved.pid, targetWindowTitle: targetWinTitle, targetWindowFrame: targetWinFrame, strictSingleWindow: windowIdParam != nil, maxElements: 1000)
                    : []
                let walkStats = A11yFallbackState.shared.getWalkStats()
                labelWalkTruncated = (walkStats["truncated"] as? String) != nil
                let liveRect = rectFromFrameDict(targetWinFrame)
                    ?? focusedAxWindowFrame(pid: resolved.pid)
                    ?? liveElems.compactMap { rectFromFrameDict($0.frame) }.first
                lock.lock()
                frameSeq += 1
                let newSeq = frameSeq
                latestLabelFrame = CachedFrame(
                    frameSeq: newSeq,
                    pid: resolved.pid,
                    appName: resolved.name,
                    bundleId: resolved.bundleId,
                    windowId: windowIdParam,
                    elements: Dictionary(uniqueKeysWithValues: liveElems.map { ($0.id, $0) }),
                    captureRect: liveRect
                )
                lock.unlock()
                if ids.isEmpty {
                    respFrameSeq = newSeq
                    respPid = resolved.pid
                    respWindowId = windowIdParam
                    respApp = resolved.name
                }
                labelSeq = newSeq
                labelElementsSource = liveElems
            }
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

        if !labelRefs.isEmpty {
            let resolvedLabels = resolveLabelRefs(
                labelRefs,
                elements: labelElementsSource,
                frameSeq: labelSeq,
                walkTruncated: labelWalkTruncated
            )
            out["label_targets"] = resolvedLabels
            for r in resolvedLabels where (r["status"] as? String) == "resolved" {
                if let el = r["element"] as? [String: Any], let f = el["frame"] as? [String: Int] {
                    targetBoxes.append(f)
                }
            }
        }

        if let ocrRefs = params["ocr_refs"] as? [[String: Any]], !ocrRefs.isEmpty {
            let resolved = resolveOcrRefs(ocrRefs, cache: A11yFallbackState.shared.getOcr(), wantPid: targetPid)
            out["ocr_targets"] = resolved
            for r in resolved where (r["status"] as? String) == "resolved" {
                if let f = r["frame"] as? [String: Int] { targetBoxes.append(f) }
            }
        }

        if includeImage {
            if fake {
                out["width"] = 640
                out["height"] = 400
                out["image_base64"] = tinyFakeJpegBase64()
                out["image_mime"] = "image/jpeg"
            } else {
                let explicitTarget = (targetApp?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
                    || (targetPid != nil)
                let capturePid: pid_t? = (privateMode || windowIdParam != nil || explicitTarget) ? respPid : nil
                let inspectPreferredRect: CGRect? = targetBoxes.first.flatMap(rectFromFrameDict)
                    ?? pointerPoints.first.map { CGRect(x: CGFloat($0.x), y: CGFloat($0.y), width: 1, height: 1) }
                    ?? frame?.captureRect
                    ?? respPid.flatMap { focusedAxWindowFrame(pid: $0) }
                lastCaptureError.set(nil)
                if let captured = captureImageWithOrigin(
                    privatePid: capturePid,
                    windowId: windowIdParam,
                    maxWidth: maxWidth,
                    preferredRect: inspectPreferredRect
                ) {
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
                    if let p = capturePid {
                        let why = classifyCaptureFailure(pid: p, appName: respApp, windowId: windowIdParam, windows: listWindows(pid: p), attemptedBringToFront: false)
                        out["image_error"] = why["error"]
                        out["image_error_code"] = why["error_code"]
                    }
                }
            }
        }
        return (200, out)
    }

    private static let interactiveLabelRoles: Set<String> = [
        "AXLink", "AXButton", "AXTreeItem", "AXTab", "AXRadioButton", "AXRow",
        "AXOutlineRow", "AXMenuItem", "AXCheckBox", "AXPopUpButton",
        "AXDisclosureTriangle", "AXTextField", "AXSearchField", "AXTextArea", "AXComboBox",
    ]

    private func resolveLabelRefs(
        _ refs: [[String: Any]],
        elements: [CachedElement],
        frameSeq: Int,
        walkTruncated: Bool
    ) -> [[String: Any]] {
        var out: [[String: Any]] = []
        for ref in refs {
            let lineIndex = (ref["line_index"] as? Int) ?? 0
            let query = ((ref["query"] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let roleFilter = (ref["role"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !query.isEmpty else {
                out.append(["line_index": lineIndex, "status": "not_found", "error": "empty label query"])
                continue
            }
            let pool: [CachedElement] = {
                if let r = roleFilter, !r.isEmpty {
                    return elements.filter { $0.role.caseInsensitiveCompare(r) == .orderedSame }
                }
                return elements
            }()
            let normQuery = normalizeMatchText(query)
            let lowerQuery = query.lowercased()
            func nameFields(_ el: CachedElement) -> [String] {
                let combined = [el.title, el.label].filter { !$0.isEmpty }.joined(separator: " ")
                return [el.title, el.label, combined].filter { !$0.isEmpty }
            }
            var matches: [CachedElement] = []
            if !normQuery.isEmpty {
                matches = pool.filter { el in
                    nameFields(el).contains { normalizeMatchText($0) == normQuery }
                }
            }
            if matches.isEmpty {
                matches = pool.filter { el in
                    nameFields(el).contains { $0.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() == lowerQuery }
                }
            }
            if matches.isEmpty && !normQuery.isEmpty {
                matches = pool.filter { el in
                    nameFields(el).contains { containsWordPhrase($0, query) }
                }
            }
            if matches.count > 1 {
                let interactive = matches.filter { el in
                    el.actions.contains("AXPress") || el.actions.contains("AXPick")
                        || Self.interactiveLabelRoles.contains(el.role)
                }
                if !interactive.isEmpty {
                    matches = interactive
                }
            }
            if matches.count > 1,
               let firstFrame = matches.first?.frame,
               matches.allSatisfy({ framesClose($0.frame, firstFrame) }) {
                let pressable = matches.filter { $0.actions.contains("AXPress") || $0.actions.contains("AXPick") }
                if pressable.count == 1 {
                    matches = pressable
                }
            }
            if matches.isEmpty {
                let suggestions = pool
                    .filter { el in nameFields(el).contains { $0.lowercased().contains(lowerQuery) } }
                    .prefix(4)
                    .map { serializeElement($0, compact: true) }
                var entry: [String: Any] = [
                    "line_index": lineIndex,
                    "status": "not_found",
                    "query": query,
                    "error": "no accessibility element matched \(query.debugDescription) by exact or whole-word label",
                ]
                if !suggestions.isEmpty {
                    entry["suggestions"] = suggestions
                }
                out.append(entry)
            } else if matches.count == 1, let chosen = matches.first {
                if walkTruncated {
                    out.append([
                        "line_index": lineIndex,
                        "status": "ambiguous",
                        "query": query,
                        "truncated": true,
                        "error": "AX walk was truncated before uniqueness of \(query.debugDescription) could be guaranteed; inspect candidate and pass #N",
                        "candidates": [serializeElement(chosen, compact: false)],
                    ])
                } else {
                    out.append([
                        "line_index": lineIndex,
                        "status": "resolved",
                        "query": query,
                        "element_id": chosen.id,
                        "frame_seq": frameSeq,
                        "element": serializeElement(chosen, compact: false),
                    ])
                }
            } else {
                out.append([
                    "line_index": lineIndex,
                    "status": "ambiguous",
                    "query": query,
                    "error": "\(matches.count) accessibility elements matched \(query.debugDescription); pass role=<AXRole> or #N",
                    "candidates": matches.prefix(8).map { serializeElement($0, compact: false) },
                ])
            }
        }
        return out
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

    private func serializeElement(_ el: CachedElement, compact: Bool = false) -> [String: Any] {
        if !compact {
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
            if !el.value.isEmpty && !el.isPassword {
                dict["value"] = el.value
            }
            if !el.actions.isEmpty {
                dict["actions"] = el.actions
            }
            if el.externalUrl {
                dict["external_url"] = true
            }
            return dict
        }
        var dict: [String: Any] = [
            "id": el.id,
            "role": el.role,
        ]
        if !el.title.isEmpty {
            dict["title"] = el.title
        }
        if !el.label.isEmpty && el.label != el.title {
            dict["label"] = el.label
        }
        if el.inDialog {
            dict["in_dialog"] = true
        }
        if el.isPassword {
            dict["is_password"] = true
        }
        if el.externalUrl {
            dict["external_url"] = true
        }
        if !el.value.isEmpty && !el.isPassword {
            dict["value"] = el.value
        }
        return dict
    }

    private func serializeElements(_ elements: [CachedElement], compact: Bool, byteBudget: Int = 260_000) -> (items: [[String: Any]], truncatedByBytes: Bool) {
        var out: [[String: Any]] = []
        var usedBytes = 2
        var truncated = false
        for el in elements {
            if compact,
               el.title.isEmpty,
               el.label.isEmpty,
               el.value.isEmpty,
               !el.isPassword,
               !AX_EDITABLE_TEXT_ROLES.contains(el.role) {
                continue
            }
            let item = serializeElement(el, compact: compact)
            let est = (try? JSONSerialization.data(withJSONObject: item, options: []).count) ?? 128
            if !out.isEmpty && (usedBytes + est + 1) > byteBudget {
                truncated = true
                break
            }
            out.append(item)
            usedBytes += est + 1
        }
        return (out, truncated)
    }

    private func rectFromFrameDict(_ frame: [String: Int]?) -> CGRect? {
        guard let f = frame, let x = f["x"], let y = f["y"], let w = f["w"], let h = f["h"], w > 0, h > 0 else {
            return nil
        }
        return CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))
    }

    private func focusedAxWindowFrame(pid: pid_t) -> CGRect? {
        guard AXIsProcessTrusted() else { return nil }
        let appEl = AXUIElementCreateApplication(pid)
        for attr in [kAXFocusedWindowAttribute, kAXMainWindowAttribute] {
            var winRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(appEl, attr as CFString, &winRef) == .success,
               let winRef, CFGetTypeID(winRef) == AXUIElementGetTypeID() {
                let winEl = unsafeBitCast(winRef, to: AXUIElement.self)
                if let r = rectFromFrameDict(axFrame(winEl)) {
                    return r
                }
            }
        }
        return nil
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

    // MARK: Spaces, window state & focus (darwin-spaces)
    //
    // macOS only lets ScreenCaptureKit capture pixels of windows on the
    // *current* Space (off-Space windows fail with SCStreamError -3811), while
    // Accessibility reads work across Spaces. These helpers therefore:
    //   * list windows across all Spaces with an `on_current_space` flag and a
    //     `state` (`on_screen`, `minimized`, `app_hidden`, `off_space`),
    //   * classify capture failures precisely instead of blaming Screen Recording,
    //   * optionally bring the target app to the current Space (public
    //     `NSRunningApplication.activate`, falling back to LaunchServices
    //     `open`), polling until a target window is on screen, then restore the
    //     previously frontmost app,
    //   * guard drive-mode input so events are never posted to a different app.
    // No private CGS/SkyLight Space APIs are used.

    /// Bounded wait for a target window to reach the current Space after activation.
    private let focusTimeoutMs = 1500

    private func cgWindowFrame(_ entry: [String: Any]) -> [String: Int]? {
        guard let bounds = entry[kCGWindowBounds as String] as? [String: Any] else { return nil }
        return [
            "x": Int((bounds["X"] as? Double) ?? 0),
            "y": Int((bounds["Y"] as? Double) ?? 0),
            "w": Int((bounds["Width"] as? Double) ?? 0),
            "h": Int((bounds["Height"] as? Double) ?? 0),
        ]
    }

    /// Titles/frames of this app's AX windows that are minimized (Dock).
    private func axMinimizedWindows(pid: pid_t) -> [(title: String, frame: [String: Int]?)] {
        guard AXIsProcessTrusted() else { return [] }
        let appEl = AXUIElementCreateApplication(pid)
        var windowsRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &windowsRef) == .success,
              let wins = windowsRef as? [AXUIElement] else {
            return []
        }
        var out: [(String, [String: Int]?)] = []
        for w in wins.prefix(64) {
            var minRef: CFTypeRef?
            if AXUIElementCopyAttributeValue(w, kAXMinimizedAttribute as CFString, &minRef) == .success,
               let minimized = minRef as? Bool, minimized {
                out.append((axString(w, kAXTitleAttribute), axFrame(w)))
            }
        }
        return out
    }

    private func framesClose(_ a: [String: Int]?, _ b: [String: Int]?) -> Bool {
        guard let a, let b else { return false }
        for k in ["x", "y", "w", "h"] {
            guard let av = a[k], let bv = b[k], abs(av - bv) <= 4 else { return false }
        }
        return true
    }

    /// Lists the app's normal (layer 0) windows across ALL Spaces. On-screen
    /// windows come first (front-to-back) with the historical size filter;
    /// off-screen windows are included only when they look like real windows
    /// (titled, or matched to a minimized AX window) so per-Space menu-bar
    /// strips and ordered-out helper panels are skipped.
    private func listWindows(pid: pid_t) -> [[String: Any]] {
        guard let info = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            return []
        }
        var appHidden = false
        DispatchQueue.main.sync {
            appHidden = NSRunningApplication(processIdentifier: pid)?.isHidden ?? false
        }
        var onScreen: [[String: Any]] = []
        var offScreen: [[String: Any]] = []
        var minimizedCache: [(title: String, frame: [String: Int]?)]?
        for entry in info {
            guard let ownerPid = entry[kCGWindowOwnerPID as String] as? Int32,
                  ownerPid == pid,
                  let layer = entry[kCGWindowLayer as String] as? Int,
                  layer == 0,
                  let winId = entry[kCGWindowNumber as String] as? Int,
                  let frame = cgWindowFrame(entry),
                  let w = frame["w"], let h = frame["h"], w > 1, h > 1 else {
                continue
            }
            let title = (entry[kCGWindowName as String] as? String) ?? ""
            let isOn = (entry[kCGWindowIsOnscreen as String] as? Bool) ?? false
            let alpha = (entry[kCGWindowAlpha as String] as? Double) ?? 1.0
            if alpha <= 0 { continue }  // fully transparent strips are never real targets
            if isOn {
                onScreen.append([
                    "window_id": winId, "title": title, "frame": frame,
                    "on_current_space": true, "state": "on_screen",
                ])
                continue
            }
            if w < 50 || h < 50 { continue }
            if minimizedCache == nil { minimizedCache = axMinimizedWindows(pid: pid) }
            let minimized = minimizedCache!.contains { m in
                (!title.isEmpty && m.title == title) || framesClose(m.frame, frame)
            }
            if title.isEmpty && !minimized { continue }
            let state = minimized ? "minimized" : (appHidden ? "app_hidden" : "off_space")
            offScreen.append([
                "window_id": winId, "title": title, "frame": frame,
                "on_current_space": false, "state": state,
            ])
        }
        return Array((onScreen + offScreen).prefix(24))
    }

    /// True when the app owns a visible normal window on the current Space
    /// (optionally a specific `window_id`).
    private func hasOnScreenWindow(pid: pid_t, windowId: UInt32?) -> Bool {
        return !onScreenWindowEntries(pid: pid, windowId: windowId).isEmpty
    }

    /// Window ids + frames of the app's visible windows; changes while a
    /// Space-switch slide animation is still moving them.
    private func onScreenSignature(pid: pid_t, windowId: UInt32?) -> String {
        return onScreenWindowEntries(pid: pid, windowId: windowId).map { e -> String in
            let f = cgWindowFrame(e) ?? [:]
            return "\(e[kCGWindowNumber as String] ?? 0):\(f["x"] ?? 0),\(f["y"] ?? 0),\(f["w"] ?? 0),\(f["h"] ?? 0)"
        }.sorted().joined(separator: ";")
    }

    private func onScreenWindowEntries(pid: pid_t, windowId: UInt32?) -> [[String: Any]] {
        guard let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            return []
        }
        return info.filter { entry in
            guard (entry[kCGWindowOwnerPID as String] as? Int32) == pid,
                  (entry[kCGWindowLayer as String] as? Int) == 0,
                  ((entry[kCGWindowAlpha as String] as? Double) ?? 1.0) > 0,
                  let f = cgWindowFrame(entry), (f["w"] ?? 0) >= 50, (f["h"] ?? 0) >= 50 else {
                return false
            }
            if let want = windowId {
                return (entry[kCGWindowNumber as String] as? Int) == Int(want)
            }
            return true
        }
    }

    private func frontmostInfo() -> (pid: pid_t, name: String, bundleId: String)? {
        var out: (pid_t, String, String)?
        DispatchQueue.main.sync {
            if let app = NSWorkspace.shared.frontmostApplication {
                out = (app.processIdentifier, app.localizedName ?? app.bundleIdentifier ?? "pid:\(app.processIdentifier)", app.bundleIdentifier ?? "")
            }
        }
        return out
    }

    private func sleepMs(_ ms: Int) {
        Thread.sleep(forTimeInterval: Double(ms) / 1000.0)
    }


    /// Runs `/usr/bin/open` (bounded 3s) to activate a running app through
    /// LaunchServices when `NSRunningApplication.activate` is refused by
    /// macOS cooperative activation. Note: this sends a reopen event, which
    /// may create a new window for apps that currently have none.
    private func launchServicesActivate(bundleId: String, name: String) -> Bool {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        if !bundleId.isEmpty {
            proc.arguments = ["-b", bundleId]
        } else if !name.isEmpty, !name.hasPrefix("-"), !name.contains("/") {
            proc.arguments = ["-a", name]
        } else {
            return false
        }
        do {
            try proc.run()
        } catch {
            return false
        }
        let deadline = Date().addingTimeInterval(3.0)
        while proc.isRunning && Date() < deadline { sleepMs(25) }
        if proc.isRunning { proc.terminate(); return false }
        return proc.terminationStatus == 0
    }

    /// Activates `pid` (switching Spaces if macOS's "switch to a Space with
    /// open windows" preference is on) and polls until it is frontmost and,
    /// when it has real windows, one of them (or `windowId`) is on screen.
    /// Returns a `focus` report; never throws.
    private func bringToFront(pid: pid_t, name: String, bundleId: String, windowId: UInt32?, timeoutMs: Int? = nil) -> [String: Any] {
        let budget = timeoutMs ?? focusTimeoutMs
        let start = Date()
        let prev = frontmostInfo()
        var report: [String: Any] = [
            "requested": true,
            "target_pid": Int(pid),
            "target_app": name,
            "previous_app": prev?.name ?? NSNull(),
            "previous_pid": prev.map { Int($0.pid) } ?? NSNull(),
        ]
        // Only wait for a window when the app actually has one somewhere.
        let expectWindow = windowId != nil || !listWindows(pid: pid).isEmpty
        // Ready = frontmost + (window on screen) + window frames unchanged since
        // the previous poll, i.e. any Space-switch slide animation has finished
        // (mid-animation windows report shifted frames, and the Space switch
        // completing can re-activate the destination Space's app).
        var lastSig: String? = nil
        var settled = false
        func ready() -> Bool {
            guard frontmostInfo()?.pid == pid else { lastSig = nil; return false }
            guard expectWindow else { settled = true; return true }
            let sig = onScreenSignature(pid: pid, windowId: windowId)
            defer { lastSig = sig }
            guard !sig.isEmpty, sig == lastSig else { return false }
            settled = true
            return true
        }
        func finish(_ method: String) -> [String: Any] {
            let isFront = frontmostInfo()?.pid == pid
            report["method"] = method
            report["activated"] = isFront
            report["settled"] = settled
            report["window_on_screen"] = hasOnScreenWindow(pid: pid, windowId: windowId)
            report["waited_ms"] = Int(Date().timeIntervalSince(start) * 1000)
            return report
        }
        // Two samples are needed to prove the frames are stable.
        if ready() { return finish("already_frontmost") }
        sleepMs(60)
        if ready() { return finish("already_frontmost") }

        var activated = false
        DispatchQueue.main.sync {
            guard let app = NSRunningApplication(processIdentifier: pid) else { return }
            if app.isHidden { app.unhide() }
            if #available(macOS 14.0, *) {
                activated = app.activate()
            } else {
                activated = app.activate(options: [.activateIgnoringOtherApps])
            }
        }
        var method = "activate"
        // Give the cooperative activation path a short window, then fall back.
        let firstDeadline = Date().addingTimeInterval(Double(min(budget, 400)) / 1000.0)
        while Date() < firstDeadline {
            if frontmostInfo()?.pid == pid { break }
            if isStopRequested() { return finish("stopped") }
            sleepMs(25)
        }
        if frontmostInfo()?.pid != pid {
            method = activated ? "activate+open" : "open"
            _ = launchServicesActivate(bundleId: bundleId, name: name)
        }
        let deadline = start.addingTimeInterval(Double(budget) / 1000.0)
        while Date() < deadline {
            if ready() { break }
            if isStopRequested() { return finish("stopped") }
            sleepMs(40)
        }
        return finish(method)
    }

    /// Re-activates the app that was frontmost before `bringToFront`.
    private func restorePreviousFocus(_ report: [String: Any]?) -> Bool {
        guard let report,
              let prevPid = (report["previous_pid"] as? Int).map({ pid_t($0) }),
              let targetPid = report["target_pid"] as? Int,
              Int(prevPid) != targetPid else {
            return false
        }
        if frontmostInfo()?.pid == prevPid { return true }
        var bundleId = ""
        var name = ""
        var alive = false
        DispatchQueue.main.sync {
            if let app = NSRunningApplication(processIdentifier: prevPid) {
                alive = true
                bundleId = app.bundleIdentifier ?? ""
                name = app.localizedName ?? ""
            }
        }
        guard alive else { return false }
        // Verify the restore sticks: a just-finished Space switch can hand
        // activation back to the target, so re-check and retry once.
        for _ in 0..<2 {
            _ = bringToFront(pid: prevPid, name: name, bundleId: bundleId, windowId: nil, timeoutMs: focusTimeoutMs)
            sleepMs(150)
            if frontmostInfo()?.pid == prevPid { return true }
        }
        return false
    }

    /// Precise, actionable reason for a failed window/app capture.
    private func classifyCaptureFailure(
        pid: pid_t,
        appName: String,
        windowId: UInt32?,
        windows: [[String: Any]],
        attemptedBringToFront: Bool
    ) -> [String: Any] {
        let scError = lastCaptureError.get()
        func result(_ code: String, _ msg: String, _ hint: String) -> [String: Any] {
            var out: [String: Any] = ["error_code": code, "error": msg, "hint": hint, "windows": windows]
            if let scError { out["capture_error"] = scError }
            return out
        }
        if !CGPreflightScreenCaptureAccess() {
            return result(
                "screen_recording_denied",
                "window capture failed closed: Screen Recording is not granted to the darwin worker",
                "Grant Screen & System Audio Recording in System Settings > Privacy & Security, then restart the runtime."
            )
        }
        let offSpaceHint = attemptedBringToFront
            ? "bring_to_front was attempted but no \(appName) window reached the current Space within \(focusTimeoutMs) ms; check System Settings > Desktop & Dock > \"When switching to an application, switch to a Space with open windows\", or the window may be ordered out."
            : "macOS can only capture windows on the current Space. Re-call with bring_to_front: true (optionally restore_focus: true), or use AX-only reads (include_image: false), which work across Spaces."
        let states: [String]
        if let wantWin = windowId {
            guard let entry = windows.first(where: { ($0["window_id"] as? Int) == Int(wantWin) }) else {
                return result("window_not_found", "window capture failed closed: window_id \(wantWin) does not belong to \(appName)", "Call op=observe without window_id to list the app's windows.")
            }
            states = [(entry["state"] as? String) ?? "on_screen"]
        } else {
            states = windows.compactMap { $0["state"] as? String }
        }
        if states.isEmpty {
            return result("no_windows", "window capture failed closed: \(appName) has no open windows", "Open a window first (e.g. `open \"\(appName)\"` with bring_to_front: true).")
        }
        if states.contains("on_screen") {
            return result("capture_failed", "window capture failed closed: ScreenCaptureKit could not capture the on-screen \(appName) window", "Retry op=observe; see capture_error for the ScreenCaptureKit error.")
        }
        if states.contains("off_space") {
            return result("window_off_space", "window capture failed closed: \(appName) window is not on the current Space", offSpaceHint)
        }
        if states.contains("app_hidden") {
            return result("app_hidden", "window capture failed closed: \(appName) is hidden (cmd+h)", "Re-call with bring_to_front: true to unhide and activate it.")
        }
        return result("window_minimized", "window capture failed closed: \(appName) window is minimized to the Dock", "Un-minimize the window (it cannot be captured while minimized); AX reads still work.")
    }

    /// Drive-mode focus pin: input events are only posted while `pid` is frontmost.
    struct FocusPin {
        var pid: pid_t
        var name: String
        var bundleId: String
        var refocusBudget: Int = 1
    }

    private static let driveInputVerbs: Set<String> = ["move", "click", "drag", "scroll", "type", "press", "hold", "hold_mouse"]

    /// Topmost normal window owner at a global point, unless a higher-layer
    /// window of `allowPid` (menu, popover) covers it. nil = no window there.
    private func windowOwnerAt(x: Int, y: Int, allowPid: pid_t) -> (pid: pid_t, name: String)? {
        guard let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            return nil
        }
        let selfPid = ProcessInfo.processInfo.processIdentifier
        for entry in info {  // front-to-back
            guard let f = cgWindowFrame(entry), let fx = f["x"], let fy = f["y"], let fw = f["w"], let fh = f["h"],
                  x >= fx, x < fx + fw, y >= fy, y < fy + fh,
                  ((entry[kCGWindowAlpha as String] as? Double) ?? 1.0) > 0,
                  let owner = entry[kCGWindowOwnerPID as String] as? Int32 else {
                continue
            }
            if owner == selfPid { continue }
            let layer = (entry[kCGWindowLayer as String] as? Int) ?? 0
            if layer != 0 {
                if owner == allowPid { return (owner, "") }
                continue
            }
            return (owner, (entry[kCGWindowOwnerName as String] as? String) ?? "pid:\(owner)")
        }
        return nil
    }

    /// Verifies the pinned app is frontmost (re-activating once per batch) and,
    /// for pointer events, that the point lands on one of its windows. Returns
    /// a failed result entry, or nil when it is safe to post the event.
    private func driveFocusGuard(_ pin: inout FocusPin, verb: String, args: [String: Any]) -> [String: Any]? {
        if pin.pid <= 0 {
            return [
                "verb": verb, "ok": false, "error_code": "focus_lost",
                "error": pin.name.hasPrefix("pid:")
                    ? "refusing to send \(verb) input: target \(pin.name) is not running"
                    : "refusing to send \(verb) input: target \(pin.name) is not running (add an `open \"\(pin.name)\"` line first)",
                "target_app": pin.name,
            ]
        }
        if frontmostInfo()?.pid != pin.pid {
            if pin.refocusBudget > 0 {
                pin.refocusBudget -= 1
                _ = bringToFront(pid: pin.pid, name: pin.name, bundleId: pin.bundleId, windowId: nil, timeoutMs: 1000)
            }
            if let front = frontmostInfo(), front.pid != pin.pid {
                return [
                    "verb": verb, "ok": false, "error_code": "focus_lost",
                    "error": "refusing to send \(verb) input: frontmost app is \(front.name) (pid \(front.pid)), not the target \(pin.name) (pid \(pin.pid))",
                    "frontmost_app": front.name, "frontmost_pid": Int(front.pid),
                    "target_app": pin.name, "target_pid": Int(pin.pid),
                ]
            }
        }
        if verb == "click" || verb == "scroll" || verb == "drag" {
            let px = (args["x"] as? Int) ?? (args["x1"] as? Int)
            let py = (args["y"] as? Int) ?? (args["y1"] as? Int)
            if let px, let py, let owner = windowOwnerAt(x: px, y: py, allowPid: pin.pid), owner.pid != pin.pid {
                return [
                    "verb": verb, "ok": false, "error_code": "pointer_target_mismatch",
                    "error": "refusing to \(verb) at (\(px), \(py)): the topmost window there belongs to \(owner.name) (pid \(owner.pid)), not the target \(pin.name)",
                    "hit_app": owner.name, "hit_pid": Int(owner.pid),
                    "target_app": pin.name, "target_pid": Int(pin.pid),
                ]
            }
        }
        return nil
    }

    /// After a drive-mode `open`, pin input to whatever the open brought forward.
    private func repinAfterOpen(_ pin: inout FocusPin, target: String) {
        let isUrl = target.lowercased().hasPrefix("http://") || target.lowercased().hasPrefix("https://")
        let deadline = Date().addingTimeInterval(Double(focusTimeoutMs) / 1000.0)
        while Date() < deadline {
            if isUrl {
                if let front = frontmostInfo(), front.pid != pin.pid {
                    pin = FocusPin(pid: front.pid, name: front.name, bundleId: front.bundleId, refocusBudget: pin.refocusBudget)
                    return
                }
            } else if let app = resolveTargetApp(targetApp: target, targetPid: nil) {
                pin = FocusPin(pid: app.pid, name: app.name, bundleId: app.bundleId, refocusBudget: pin.refocusBudget)
                if frontmostInfo()?.pid == app.pid { return }
            }
            sleepMs(40)
        }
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

    private func captureImageWithOrigin(
        privatePid: pid_t?,
        windowId: UInt32?,
        maxWidth: Int,
        preferredRect: CGRect? = nil
    ) -> (image: CGImage, sourceRect: CGRect)? {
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
                        self.lastCaptureError.set("window \(wantId) is not in on-screen shareable content")
                        return
                    }
                    filter = SCContentFilter(desktopIndependentWindow: win)
                    sourceRect = win.frame
                } else if let pid = privatePid {
                    // Prefer a real window matching preferredRect (focused AX window),
                    // else first real window over thin/transparent title-bar strips.
                    let candidates = content.windows.filter {
                        $0.owningApplication?.processID == pid
                            && $0.windowLayer == 0
                            && $0.frame.width > 1
                            && $0.frame.height > 1
                    }
                    let realCandidates = candidates.filter { $0.frame.width >= 50 && $0.frame.height >= 50 }
                    let pool = realCandidates.isEmpty ? candidates : realCandidates
                    let bestByRect: SCWindow? = {
                        guard let target = preferredRect else { return nil }
                        if let exact = pool.first(where: { win in
                            abs(win.frame.origin.x - target.origin.x) <= 8
                                && abs(win.frame.origin.y - target.origin.y) <= 8
                                && abs(win.frame.width - target.width) <= 8
                                && abs(win.frame.height - target.height) <= 8
                        }) {
                            return exact
                        }
                        let containing = pool.filter { $0.frame.insetBy(dx: -4, dy: -4).contains(target) }
                        if let smallest = containing.min(by: { ($0.frame.width * $0.frame.height) < ($1.frame.width * $1.frame.height) }) {
                            return smallest
                        }
                        return pool.max(by: { a, b in
                            let ia = a.frame.intersection(target)
                            let ib = b.frame.intersection(target)
                            let areaA = ia.isNull ? 0 : ia.width * ia.height
                            let areaB = ib.isNull ? 0 : ib.width * ib.height
                            let unionA = max(1, a.frame.width * a.frame.height + target.width * target.height - areaA)
                            let unionB = max(1, b.frame.width * b.frame.height + target.width * target.height - areaB)
                            return (areaA / unionA) < (areaB / unionB)
                        }).flatMap { win in
                            let inter = win.frame.intersection(target)
                            return (!inter.isNull && inter.width * inter.height > 0) ? win : nil
                        }
                    }()
                    guard let win = bestByRect ?? (preferredRect == nil ? pool.first : nil) else {
                        self.lastCaptureError.set("no matching on-screen window for pid \(pid) in shareable content")
                        return
                    }
                    filter = SCContentFilter(desktopIndependentWindow: win)
                    sourceRect = win.frame
                } else {
                    let chosenDisplay: SCDisplay? = {
                        if let target = preferredRect {
                            let center = CGPoint(x: target.midX, y: target.midY)
                            if let byArea = content.displays.max(by: { a, b in
                                let ia = a.frame.intersection(target)
                                let ib = b.frame.intersection(target)
                                let areaA = ia.isNull ? 0 : ia.width * ia.height
                                let areaB = ib.isNull ? 0 : ib.width * ib.height
                                return areaA < areaB
                            }) {
                                let inter = byArea.frame.intersection(target)
                                if !inter.isNull && inter.width * inter.height > 0 {
                                    return byArea
                                }
                            }
                            if let byCenter = content.displays.first(where: { $0.frame.contains(center) }) {
                                return byCenter
                            }
                        }
                        return content.displays.first
                    }()
                    guard let display = chosenDisplay else { return }
                    let selfPid = ProcessInfo.processInfo.processIdentifier
                    let excludedVaults = content.windows.filter { win in
                        win.owningApplication?.processID == selfPid
                            || isProtectedCredentialApp(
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
                self.lastCaptureError.set("\(error)")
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
        maxElements: Int = 200
    ) -> [CachedElement] {
        let appEl = AXUIElementCreateApplication(pid)
        // Bound each AX IPC so one hung app cannot stall the whole walk.
        AXUIElementSetMessagingTimeout(appEl, 1.0)
        // Electron/Chromium build their AX tree only when asked (once per pid).
        let enablement = AxAppEnabler.shared.ensure(pid: pid, appElement: appEl)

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
        var budget = AxWalkBudget()
        budget.maxElements = max(1, min(500, maxElements))
        var walker = AxTreeWalker(pid: pid, budget: budget)
        for root in roots { walker.walkRoot(root) }
        var escalated: String?
        var retried = false
        // WebKit/Chromium/Electron build web-content AX trees lazily on first
        // request: a (nearly) empty first walk is retried once, escalating the
        // Electron/Chromium switch if that has not been tried yet.
        if walker.results.count < 3, roots.contains(where: { !CFEqual($0, appEl) }) {
            escalated = AxAppEnabler.shared.escalate(pid: pid, appElement: appEl)
            if escalated == nil { Thread.sleep(forTimeInterval: 0.5) }
            retried = true
            walker = AxTreeWalker(pid: pid, budget: budget)
            for root in roots { walker.walkRoot(root) }
        }
        var stats = walker.stats
        stats["app_kind"] = enablement.kind
        stats["retried"] = retried
        stats["ax_enabled"] = enablement.enabled + (escalated.map { [$0] } ?? [])
        A11yFallbackState.shared.setWalkStats(stats)
        return walker.results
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
        let actStarted = Date()
        let wantFront = (params["bring_to_front"] as? Bool) ?? false
        let restoreFocus = (params["restore_focus"] as? Bool) ?? false
        let observePrivateMode = (params["private_mode"] as? Bool) ?? false
        let observeCompact = (params["compact"] as? Bool) ?? false
        let observeAfter = (params["observe_after"] as? Bool) ?? false
        let observeIncludeImage = (params["include_image"] as? Bool) ?? true
        let observeIncludeOcr = (params["include_ocr"] as? Bool) ?? false
        let observeMaxWidth = max(320, min(2560, (params["max_width"] as? Int) ?? 1024))
        let observeMaxElements = max(1, min(500, (params["max_elements"] as? Int) ?? 200))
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

        let inputTap: HumanInputTap? = (!fake && mode == "drive" && allowDrive)
            ? HumanInputTap { [weak self] in
                guard let self else { return }
                self.lock.lock()
                self.stopRequested = true
                self.lock.unlock()
            }
            : nil
        if let tap = inputTap, !tap.start() {
            return (403, [
                "error": "cannot start human-input monitor (CGEventTap); grant Accessibility or Input Monitoring to pause drive mode on operator input",
                "error_code": "input_monitor_unavailable",
            ])
        }
        defer { inputTap?.stop() }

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

        let hasNumericElementCmd = commands.contains {
            ($0["class"] as? String) == "element_act"
                && (($0["args"] as? [String: Any])?["from_label_frame"] as? Bool) != true
        }
        let hasLabelElementCmd = commands.contains {
            ($0["class"] as? String) == "element_act"
                && (($0["args"] as? [String: Any])?["from_label_frame"] as? Bool) == true
        }
        lock.lock()
        let currentFrame = latestFrame
        let currentLabelFrame = latestLabelFrame
        lock.unlock()
        if hasNumericElementCmd {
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
               frame.appName.lowercased() != wantApp.lowercased(),
               frame.bundleId.lowercased() != wantApp.lowercased() {
                return (409, ["error": "target_app \(wantApp) does not match cached observation \(frame.appName); re-observe"])
            }
        }
        if hasLabelElementCmd {
            guard let lFrame = currentLabelFrame else {
                return (409, ["error": "no resolved label frame; retry label command"])
            }
            if let wantPid = targetPid, wantPid != lFrame.pid {
                return (409, ["error": "target_pid \(wantPid) does not match resolved label pid \(lFrame.pid); retry"])
            }
            if let wantApp = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines),
               !wantApp.isEmpty,
               lFrame.appName.lowercased() != wantApp.lowercased(),
               lFrame.bundleId.lowercased() != wantApp.lowercased() {
                return (409, ["error": "target_app \(wantApp) does not match resolved label app \(lFrame.appName); retry"])
            }
        }

        // Focus/Space handling (darwin-spaces): drive mode always pins input to
        // the target (or the app frontmost at batch start); background mode
        // only activates when bring_to_front=true.
        let pinStart = fake ? nil : frontmostInfo()
        var (pin, focusReport) = (mode == "drive" && !allowDrive)
            ? (nil, nil)
            : prepareActFocus(mode: mode, wantFront: wantFront, targetApp: targetApp, targetPid: targetPid, windowId: expectedWindowId, commands: commands)
        // Detect external window movement before running this batch (e.g. operator
        // navigated the app to another channel/document between darwin calls).
        var preActExternalChange: [String: Any]? = nil
        if !fake {
            let checkPid = pin?.pid ?? targetPid ?? currentLabelFrame?.pid ?? currentFrame?.pid
            if let checkPid, checkPid > 0 {
                let preTitle = activeWindowTitle(pid: checkPid, windowId: expectedWindowId, explicitTitle: nil, windows: listWindows(pid: checkPid))
                preActExternalChange = checkAndUpdateExternalWindowChange(
                    pid: checkPid,
                    windowId: expectedWindowId,
                    currentTitle: preTitle,
                    recordOnly: false
                )
            }
        }
        var lastOpenedApp: String? = nil
        if !fake {
            let labelApp = pin?.name ?? targetApp ?? currentLabelFrame?.appName ?? currentFrame?.appName ?? "desktop"
            let nearRect = currentLabelFrame?.captureRect ?? currentFrame?.captureRect ?? (pin?.pid ?? targetPid).flatMap { focusedAxWindowFrame(pid: $0) }
            if mode == "drive" {
                overlay.showStatus(
                    "Gents · driving \(labelApp) (move or type to pause)",
                    color: NSColor(calibratedRed: 0.96, green: 0.62, blue: 0.04, alpha: 1.0),
                    near: nearRect,
                    holdSeconds: 2.2
                )
            } else {
                overlay.showStatus(
                    "Gents · background \(labelApp)",
                    color: NSColor(calibratedRed: 0.23, green: 0.51, blue: 0.96, alpha: 1.0),
                    near: nearRect,
                    holdSeconds: 1.5
                )
            }
        }
        func done(_ body: [String: Any]) -> (Int, [String: Any]) {
            var b = body
            if let ext = preActExternalChange {
                b["external_change"] = ext
            }
            let opActivity = operatorActivityReport()
            b["operator_active"] = opActivity.active
            b["operator_idle_secs"] = opActivity.idleSecs
            let effPid = pin?.pid ?? targetPid ?? currentLabelFrame?.pid ?? currentFrame?.pid
            if !fake, let effPid, effPid > 0 {
                b["target_is_frontmost"] = (frontmostInfo()?.pid == effPid)
            }
            let initialHumanInterrupted = inputTap?.detected == true
            if initialHumanInterrupted {
                b["human_interrupted"] = true
                b["stopped"] = true
                b["aborted"] = true
                if b["error"] == nil {
                    b["error"] = "human_input_detected: paused because you touched the mouse or keyboard"
                }
                overlay.showStatus(
                    "Gents · paused (you took control)",
                    color: NSColor(calibratedRed: 0.94, green: 0.27, blue: 0.27, alpha: 1.0),
                    near: currentFrame?.captureRect,
                    holdSeconds: 1.8
                )
            }
            if (b["aborted"] as? Bool) == true {
                releaseAllSyntheticHolds()
            }
            // Capture post-action observation BEFORE restoring focus so the
            // target window stays visible on the current Space during capture.
            let execCount = (b["executed"] as? Int) ?? 0
            let cancelled = initialHumanInterrupted || isStopRequested() || (b["stopped"] as? Bool) == true
            if observeAfter && execCount > 0 && !cancelled {
                if !fake && Date().timeIntervalSince(actStarted) >= 7.5 {
                    b["observation_error"] = [
                        "error": "skipped post-action observation: insufficient time budget remaining",
                        "error_code": "observation_budget_exceeded",
                    ]
                } else {
                    if !fake {
                        sleepMs(180)
                    }
                    var obsParams: [String: Any] = [
                        "private_mode": observePrivateMode,
                        "compact": observeCompact,
                        "include_image": observeIncludeImage,
                        "include_ocr": observeIncludeOcr,
                        "max_width": observeMaxWidth,
                        "max_elements": observeMaxElements,
                        "bring_to_front": false,
                        "restore_focus": false,
                        "_internal_after_act": true,
                    ]
                    if let p = pin, p.pid > 0 {
                        obsParams["target_pid"] = Int(p.pid)
                        obsParams["target_app"] = p.name
                        if let w = expectedWindowId {
                            obsParams["window_id"] = Int(w)
                        }
                    } else if let opened = lastOpenedApp {
                        obsParams["target_app"] = opened
                    } else {
                        if let pid = targetPid { obsParams["target_pid"] = Int(pid) }
                        if let app = targetApp { obsParams["target_app"] = app }
                        if let w = expectedWindowId {
                            obsParams["window_id"] = Int(w)
                        }
                    }
                    let (obsStatus, rawObsBody) = observe(params: obsParams)
                    if obsStatus == 200 {
                        var obsBody = rawObsBody
                        if let encoded = try? JSONSerialization.data(withJSONObject: obsBody, options: []),
                           encoded.count > 450_000 {
                            obsBody.removeValue(forKey: "image_base64")
                            obsBody["image_error"] = "post-action frame omitted to stay within plugin response size budget"
                        }
                        b["observation"] = obsBody
                    } else {
                        b["observation_error"] = rawObsBody
                    }
                }
            }
            // Keep monitoring operator input until right before focus restoration
            // so we never steal focus back if the human switched apps during settle/capture.
            inputTap?.stop()
            let humanInterrupted = inputTap?.detected == true
            if humanInterrupted {
                // Scope human-input cancellation to this batch so later observe/decide calls work normally.
                clearStopRequested()
                b["human_interrupted"] = true
                if !initialHumanInterrupted {
                    b["focus_restore_skipped"] = "human_input_detected"
                }
            }
            if !humanInterrupted {
                if var report = focusReport {
                    if restoreFocus { report["restored"] = restorePreviousFocus(report) }
                    b["focus"] = report
                } else if restoreFocus, !fake, mode == "drive", let start = pinStart, start.pid > 0 {
                    // Drive batch may have moved focus via `open`; return to the batch-start app.
                    b["focus"] = ["restored": restorePreviousFocus(["previous_pid": Int(start.pid), "target_pid": -1])]
                }
            } else if let report = focusReport {
                b["focus"] = report
            }
            let postPid = pin?.pid ?? targetPid ?? currentLabelFrame?.pid ?? currentFrame?.pid
            if !fake, !observeAfter, let postPid, postPid > 0 {
                let postTitle = activeWindowTitle(pid: postPid, windowId: expectedWindowId, explicitTitle: nil, windows: listWindows(pid: postPid))
                _ = checkAndUpdateExternalWindowChange(pid: postPid, windowId: expectedWindowId, currentTitle: postTitle, recordOnly: true)
            }
            if let p = pin {
                b["focus_guard"] = ["pinned_app": p.name, "pinned_pid": Int(p.pid), "refocused": p.refocusBudget == 0]
            }
            return (200, b)
        }
        if let failure = focusReport?["abort"] as? [String: Any] {
            focusReport?["abort"] = nil
            return done(["mode": mode, "executed": 0, "aborted": true, "results": [failure]])
        }

        var results: [[String: Any]] = []
        for cmd in commands {
            if isStopRequested() {
                return done(["mode": mode, "executed": results.count, "aborted": true, "stopped": true, "results": results])
            }
            let verb = (cmd["verb"] as? String) ?? ""
            let cls = (cmd["class"] as? String) ?? ""
            var args = (cmd["args"] as? [String: Any]) ?? [:]
            if verb != "wait" {
                if mode == "background" && (cls == "pointer_act" || cls == "keyboard_act") {
                    return (403, ["error": "background mode refuses pointer/keyboard command: \(verb)"])
                }
                if mode == "drive" && !allowDrive {
                    return (403, ["error": "drive mode requires allow_drive=true"])
                }
            }
            if verb == "open" && wantFront { args["foreground"] = true }
            if mode == "drive", !fake, var p = pin, Self.driveInputVerbs.contains(verb) {
                let failure = driveFocusGuard(&p, verb: verb, args: args)
                pin = p
                if let failure {
                    results.append(failure)
                    return done(["mode": mode, "executed": results.count, "aborted": true, "results": results])
                }
                if isStopRequested() {
                    return done(["mode": mode, "executed": results.count, "aborted": true, "stopped": true, "results": results])
                }
            }
            let cmdFrame = ((args["from_label_frame"] as? Bool) == true) ? currentLabelFrame : currentFrame
            let outcome = executeOne(mode: mode, verb: verb, args: args, frame: cmdFrame, confirmed: confirmed)
            results.append(outcome)
            if (outcome["ok"] as? Bool) != true {
                return done(["mode": mode, "executed": results.count, "aborted": true, "results": results])
            }
            if verb == "open", let target = args["target"] as? String {
                let lower = target.lowercased()
                if !lower.hasPrefix("http://") && !lower.hasPrefix("https://") {
                    lastOpenedApp = target
                }
                if mode == "drive", !fake, var p = pin {
                    repinAfterOpen(&p, target: target)
                    pin = p
                }
            }
        }
        return done(["mode": mode, "executed": results.count, "aborted": false, "results": results])
    }

    /// Resolves the drive-mode focus pin and performs the optional/automatic
    /// activation before an `/act` batch. A non-nil `abort` entry in the
    /// report means no input may be sent.
    private func prepareActFocus(
        mode: String,
        wantFront: Bool,
        targetApp: String?,
        targetPid: pid_t?,
        windowId: UInt32?,
        commands: [[String: Any]]
    ) -> (FocusPin?, [String: Any]?) {
        guard !fake, mode == "drive" || (mode == "background" && wantFront) else { return (nil, nil) }
        let hasInput = commands.contains { Self.driveInputVerbs.contains(($0["verb"] as? String) ?? "") }
        let appQuery = targetApp?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let explicit = targetPid != nil || !appQuery.isEmpty
        var pin: FocusPin?
        var report: [String: Any]?
        if explicit {
            if let t = resolveTargetApp(targetApp: targetApp, targetPid: targetPid),
               targetPid == nil || t.pid == targetPid {
                if wantFront || (mode == "drive" && hasInput) {
                    report = bringToFront(pid: t.pid, name: t.name, bundleId: t.bundleId, windowId: windowId)
                }
                pin = FocusPin(pid: t.pid, name: t.name, bundleId: t.bundleId)
            } else {
                // Target not running (yet): only an `open` line may re-pin it.
                pin = FocusPin(pid: -1, name: appQuery.isEmpty ? "pid:\(targetPid ?? 0)" : appQuery, bundleId: "")
            }
        } else if let front = frontmostInfo() {
            pin = FocusPin(pid: front.pid, name: front.name, bundleId: front.bundleId)
        }
        if mode == "drive", hasInput, var r = report, (r["activated"] as? Bool) != true,
           let firstInput = commands.firstIndex(where: { Self.driveInputVerbs.contains(($0["verb"] as? String) ?? "") }),
           !commands[..<firstInput].contains(where: { ($0["verb"] as? String) == "open" }) {
            let front = frontmostInfo()
            r["abort"] = [
                "verb": (commands[firstInput]["verb"] as? String) ?? "", "ok": false, "error_code": "focus_failed",
                "error": "could not bring \(pin?.name ?? "target") to the front within \(focusTimeoutMs) ms (frontmost: \(front?.name ?? "unknown")); no input was sent",
            ]
            report = r
        }
        if mode == "background" { pin = nil }
        return (pin, report)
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
            if verb == "ocr_click" {
                return executeOcrClick(args: args, fake: true) { _ in [:] }
            }
            if verb == "el_press" || verb == "el_focus" || verb == "el_type" || verb == "el_select" {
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
        case "el_press", "el_focus", "el_type", "el_select":
            guard let id = args["element_id"] as? Int,
                  let item = frame?.elements[id],
                  let el = item.axElement else {
                return ["verb": verb, "ok": false, "error": "element #\(args["element_id"] ?? -1) not in current table; call op=observe first"]
            }
            if item.isPassword && !confirmed {
                return ["verb": verb, "element_id": id, "ok": false, "error": "password field requires explicit confirmation"]
            }
            if (args["from_label_frame"] as? Bool) == true,
               let wantSeq = args["label_frame_seq"] as? Int,
               let actualSeq = frame?.frameSeq,
               wantSeq != actualSeq {
                return ["verb": verb, "element_id": id, "ok": false, "error": "resolved label frame expired (\(wantSeq) != \(actualSeq)); retry"]
            }
            // Re-verify live PID, role, and (for label targets) live element text right before acting.
            var livePid: pid_t = 0
            if AXUIElementGetPid(el, &livePid) != .success || livePid != item.pid {
                return ["verb": verb, "element_id": id, "ok": false, "error": "element #\(id) PID changed; re-observe"]
            }
            let currentRole = axString(el, kAXRoleAttribute)
            if currentRole.isEmpty || currentRole != item.role {
                return ["verb": verb, "element_id": id, "ok": false, "error": "element #\(id) changed role (\(item.role) -> \(currentRole)); re-observe"]
            }
            if let expectedLabel = args["expected_label"] as? String, !expectedLabel.isEmpty {
                let liveTitle = axString(el, kAXTitleAttribute)
                let liveDesc = axString(el, kAXDescriptionAttribute)
                let liveVal = AX_VALUE_AS_NAME_ROLES.contains(currentRole) ? axDisplayValue(el) : ""
                let liveCombined = [liveTitle.isEmpty ? liveVal : liveTitle, liveDesc]
                    .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                    .filter { !$0.isEmpty }
                    .joined(separator: " ")
                if normalizeMatchText(liveCombined) != normalizeMatchText(expectedLabel)
                    && liveCombined.lowercased() != expectedLabel.lowercased() {
                    return ["verb": verb, "element_id": id, "ok": false, "error": "element label changed before execution (expected \(expectedLabel.debugDescription), live \(liveCombined.debugDescription)); retry"]
                }
            }
            if let r = rectFromFrameDict(item.frame) {
                overlay.flashRect(
                    r,
                    color: NSColor(calibratedRed: 0.23, green: 0.51, blue: 0.96, alpha: 1.0),
                    duration: 0.75
                )
            }
            if verb == "el_press" {
                let r = pressElementWithFallback(el, allowAncestorFallback: item.role != "AXLink")
                return ["verb": verb, "element_id": id, "ok": r.ok, "ax_status": r.status, "via": r.via]
            } else if verb == "el_select" {
                let r = selectElementFallback(el)
                return ["verb": verb, "element_id": id, "ok": r.ok, "ax_status": r.status, "via": r.via]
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
            // Background `open` stays behind the user's current app/Space unless
            // the caller asked for bring_to_front (`foreground`).
            let openInBackground = mode == "background" && !((args["foreground"] as? Bool) ?? false)
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            if lower.hasPrefix("https://") || lower.hasPrefix("http://") {
                proc.arguments = openInBackground ? ["-g", "--", target] : ["--", target]
            } else {
                if target.contains("/") || target.contains("\\") || target.hasPrefix("~") {
                    return ["verb": verb, "ok": false, "error": "open refuses filesystem paths"]
                }
                proc.arguments = openInBackground ? ["-g", "-a", target] : ["-a", target]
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

        case "ocr_click":
            return executeOcrClick(args: args, fake: false) { clickArgs in
                executeDriveEvent(verb: "click", args: clickArgs)
            }

        default:
            return ["verb": verb, "ok": false, "error": "unsupported verb \(verb)"]
        }
    }

    private func executeDriveEvent(verb: String, args: [String: Any]) -> [String: Any] {
        guard AXIsProcessTrusted() else {
            return ["verb": verb, "ok": false, "error": "Accessibility permission required for drive mode"]
        }
        if isStopRequested() && verb != "release_mouse" && verb != "release" {
            return ["verb": verb, "ok": false, "error": "stopped before input"]
        }
        guard let src = CGEventSource(stateID: .hidSystemState) else {
            return ["verb": verb, "ok": false, "error": "could not create CGEventSource"]
        }
        defer { recordSyntheticInput() }
        switch verb {
        case "move":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            guard let ev = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left) else {
                return ["verb": verb, "ok": false, "error": "failed creating mouseMoved event"]
            }
            postSynthetic(ev)
            return ["verb": verb, "ok": true]
        case "click":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            overlay.flashPoint(pt, color: NSColor(calibratedRed: 0.96, green: 0.62, blue: 0.04, alpha: 1.0))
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
                if isStopRequested() {
                    return ["verb": verb, "ok": false, "error": "stopped during click"]
                }
                guard let eDown = CGEvent(mouseEventSource: src, mouseType: down, mouseCursorPosition: pt, mouseButton: cgBtn),
                      let eUp = CGEvent(mouseEventSource: src, mouseType: up, mouseCursorPosition: pt, mouseButton: cgBtn) else {
                    return ["verb": verb, "ok": false, "error": "failed creating click events"]
                }
                eDown.setIntegerValueField(.mouseEventClickState, value: Int64(clickIdx))
                eUp.setIntegerValueField(.mouseEventClickState, value: Int64(clickIdx))
                postSynthetic(eDown)
                Thread.sleep(forTimeInterval: 0.01)
                postSynthetic(eUp)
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
            postSynthetic(ev)
            recordMouseHold(button: btn, held: verb == "hold_mouse")
            return ["verb": verb, "ok": true]
        case "drag":
            let p1 = CGPoint(x: (args["x1"] as? Int) ?? 0, y: (args["y1"] as? Int) ?? 0)
            let p2 = CGPoint(x: (args["x2"] as? Int) ?? 0, y: (args["y2"] as? Int) ?? 0)
            overlay.flashPoint(p1, color: NSColor(calibratedRed: 0.96, green: 0.62, blue: 0.04, alpha: 1.0))
            guard let d = CGEvent(mouseEventSource: src, mouseType: .leftMouseDown, mouseCursorPosition: p1, mouseButton: .left),
                  let m = CGEvent(mouseEventSource: src, mouseType: .leftMouseDragged, mouseCursorPosition: p2, mouseButton: .left),
                  let u = CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: p2, mouseButton: .left) else {
                return ["verb": verb, "ok": false, "error": "failed creating drag events"]
            }
            postSynthetic(d)
            Thread.sleep(forTimeInterval: 0.02)
            if isStopRequested() {
                if let cancelUp = CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: p1, mouseButton: .left) {
                    postSynthetic(cancelUp)
                }
                return ["verb": verb, "ok": false, "error": "stopped during drag"]
            }
            postSynthetic(m)
            Thread.sleep(forTimeInterval: 0.02)
            postSynthetic(u)
            if isStopRequested() {
                return ["verb": verb, "ok": false, "error": "stopped during drag"]
            }
            return ["verb": verb, "ok": true]
        case "scroll":
            let pt = CGPoint(x: (args["x"] as? Int) ?? 0, y: (args["y"] as? Int) ?? 0)
            overlay.flashPoint(pt, color: NSColor(calibratedRed: 0.23, green: 0.51, blue: 0.96, alpha: 1.0), duration: 0.45)
            let dx = Int32((args["dx"] as? Int) ?? 0)
            let dy = Int32((args["dy"] as? Int) ?? 0)
            if let moveEv = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left) {
                postSynthetic(moveEv)
            }
            guard let ev = CGEvent(scrollWheelEvent2Source: src, units: .line, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) else {
                return ["verb": verb, "ok": false, "error": "failed creating scroll event"]
            }
            postSynthetic(ev)
            return ["verb": verb, "ok": true]
        case "type":
            let text = (args["text"] as? String) ?? ""
            let method = (args["method"] as? String) ?? "auto"
            return typeTextFallback(text, method: method, src: src, isStopped: { self.isStopRequested() })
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
                postSynthetic(down)
                if verb == "hold" {
                    recordKeyHold(keyCode: keyCode, held: true)
                }
            }
            if verb == "press" || verb == "release" {
                guard let up = CGEvent(keyboardEventSource: src, virtualKey: keyCode, keyDown: false) else {
                    return ["verb": verb, "ok": false, "error": "failed creating keyUp"]
                }
                up.flags = flags
                postSynthetic(up)
                if verb == "release" {
                    recordKeyHold(keyCode: keyCode, held: false)
                }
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
        overlay.showStatus(
            "Gents · stopped",
            color: NSColor(calibratedRed: 0.94, green: 0.27, blue: 0.27, alpha: 1.0),
            holdSeconds: 1.4
        )
        return ["stopped": true, "fake": fake]
    }
}

// MARK: - Accessibility fallbacks (AX tree walk, Electron/Chromium enablement,
// structured OCR targets, layout-aware typing, press/select fallbacks)
//
// Everything in this section is self-contained: `DesktopEngine` only calls in
// through `collectAxElements`, `observe` (OCR items), `inspectElements`
// (`ocr_refs`), and `executeOne` (`el_press` fallback, `el_select`,
// `ocr_click`, `type`).

/// Budget for one Accessibility tree walk. Depth only counts semantically
/// meaningful nodes: unnamed pass-through containers (`AXGroup`,
/// `AXScrollArea`, ...) that Chromium/Electron nest dozens deep are free, while
/// node, element, and wall-clock budgets bound the total cost.
struct AxWalkBudget {
    var maxElements: Int = 200
    var maxNodes: Int = 6_000
    var maxSemanticDepth: Int = 32
    var maxRawDepth: Int = 120
    var timeBudget: TimeInterval = 2.5
}

private let AX_INTERESTING_ROLES: Set<String> = [
    "AXButton", "AXTextField", "AXSearchField", "AXTextArea", "AXSecureTextField",
    "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXComboBox", "AXLink",
    "AXTab", "AXStaticText", "AXSlider",
    "AXRow", "AXCell", "AXMenuItem", "AXMenuButton", "AXHeading",
    "AXDisclosureTriangle", "AXIncrementor",
]

/// Editable text roles whose `AXValue` is user content (reported as `value`,
/// never folded into the element name used by the safety name floor).
private let AX_EDITABLE_TEXT_ROLES: Set<String> = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"]

/// Roles whose visible text lives in `AXValue` rather than `AXTitle`.
private let AX_VALUE_AS_NAME_ROLES: Set<String> = ["AXStaticText", "AXHeading"]

/// Roles whose `AXValue` is control state (checked, slider position, selection).
private let AX_STATE_VALUE_ROLES: Set<String> = [
    "AXCheckBox", "AXRadioButton", "AXSlider", "AXDisclosureTriangle", "AXIncrementor",
    "AXPopUpButton", "AXValueIndicator", "AXProgressIndicator",
]

/// Unnamed containers that do not consume semantic depth.
private let AX_PASS_THROUGH_ROLES: Set<String> = [
    "AXGroup", "AXGenericElement", "AXUnknown", "AXSplitGroup", "AXScrollArea",
    "AXLayoutArea", "AXLayoutItem", "AXList", "AXWebArea", "AXSection", "AXLandmarkMain",
]

/// Containers never reported as clickable elements even when named.
private let AX_NEVER_ACTIONABLE_ROLES: Set<String> = [
    "AXApplication", "AXWindow", "AXSheet", "AXWebArea", "AXScrollArea", "AXSplitGroup",
    "AXToolbar", "AXTable", "AXOutline", "AXList", "AXTabGroup", "AXMenu", "AXBrowser",
    "AXColumn", "AXScrollBar", "AXSplitter", "AXDrawer", "AXGrowArea",
]

private let AX_REPORTED_ACTIONS: Set<String> = [
    "AXPress", "AXPick", "AXShowMenu", "AXIncrement", "AXDecrement", "AXConfirm", "AXCancel",
]

/// Word/phrase hints marking a text field as credential-like. Such fields are
/// treated exactly like `AXSecureTextField`: value never read, typing needs
/// confirmation.
private let SECRET_FIELD_HINTS: [String] = [
    "password", "passcode", "passwd", "passphrase", "secret", "api key", "apikey",
    "token", "one time code", "one-time code", "otp", "2fa", "verification code",
    "security code", "cvv", "cvc", "card number", "pin",
]

private func normalizedWords(_ s: String) -> [String] {
    let folded = s.folding(options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive], locale: nil)
    var words: [String] = []
    var cur = ""
    for ch in folded {
        if ch.isLetter || ch.isNumber {
            cur.append(ch)
        } else if !cur.isEmpty {
            words.append(cur)
            cur = ""
        }
    }
    if !cur.isEmpty { words.append(cur) }
    return words
}

/// Lower-cased, diacritic-folded, punctuation-stripped, single-spaced text.
func normalizeMatchText(_ s: String) -> String {
    normalizedWords(s).joined(separator: " ")
}

/// Whole-word phrase containment on normalized text.
func containsWordPhrase(_ haystack: String, _ needle: String) -> Bool {
    let h = normalizeMatchText(haystack)
    let n = normalizeMatchText(needle)
    if n.isEmpty || h.isEmpty { return false }
    return (" " + h + " ").contains(" " + n + " ")
}

func looksLikeSecretField(_ texts: [String]) -> Bool {
    let joined = texts.joined(separator: " ")
    if joined.isEmpty { return false }
    return SECRET_FIELD_HINTS.contains { containsWordPhrase(joined, $0) }
}

/// One batched IPC round-trip per node (`AXUIElementCopyMultipleAttributeValues`).
struct AxNodeInfo {
    var role = ""
    var subrole = ""
    var title = ""
    var desc = ""
    var placeholder = ""
    var identifier = ""
    var children: [AXUIElement] = []
}

private let AX_BATCH_ATTRS: [String] = [
    kAXRoleAttribute, kAXSubroleAttribute, kAXTitleAttribute, kAXDescriptionAttribute,
    "AXPlaceholderValue", "AXIdentifier", kAXChildrenAttribute,
]

func axFetchNode(_ el: AXUIElement) -> AxNodeInfo? {
    var valuesRef: CFArray?
    let err = AXUIElementCopyMultipleAttributeValues(el, AX_BATCH_ATTRS as CFArray, AXCopyMultipleAttributeOptions(), &valuesRef)
    guard err == .success, let arr = valuesRef as? [AnyObject], arr.count == AX_BATCH_ATTRS.count else {
        return nil
    }
    func str(_ i: Int) -> String {
        ((arr[i] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }
    var info = AxNodeInfo()
    info.role = str(0)
    info.subrole = str(1)
    info.title = str(2)
    info.desc = str(3)
    info.placeholder = str(4)
    info.identifier = str(5)
    info.children = (arr[6] as? [AXUIElement]) ?? []
    if info.role.isEmpty { return nil }
    return info
}

/// Reads `AXValue` as display text. Callers must never invoke this on secure
/// or credential-like fields.
func axDisplayValue(_ el: AXUIElement) -> String {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, kAXValueAttribute as CFString, &value) == .success, let v = value else {
        return ""
    }
    if let s = v as? String { return s.trimmingCharacters(in: .whitespacesAndNewlines) }
    if let n = v as? NSNumber { return n.stringValue }
    if let a = v as? NSAttributedString { return a.string.trimmingCharacters(in: .whitespacesAndNewlines) }
    return ""
}

func axActionNames(_ el: AXUIElement) -> [String] {
    var names: CFArray?
    guard AXUIElementCopyActionNames(el, &names) == .success, let arr = names as? [String] else { return [] }
    return arr
}

func axIsSettable(_ el: AXUIElement, _ attr: String) -> Bool {
    var settable: DarwinBoolean = false
    return AXUIElementIsAttributeSettable(el, attr as CFString, &settable) == .success && settable.boolValue
}

func axElementAttr(_ el: AXUIElement, _ attr: String) -> AXUIElement? {
    var ref: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, attr as CFString, &ref) == .success, let r = ref,
          CFGetTypeID(r) == AXUIElementGetTypeID() else { return nil }
    return (r as! AXUIElement)
}

func axElementsAttr(_ el: AXUIElement, _ attr: String) -> [AXUIElement]? {
    var ref: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, attr as CFString, &ref) == .success else { return nil }
    return ref as? [AXUIElement]
}

func axFrameOf(_ element: AXUIElement) -> [String: Int]? {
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

/// Budgeted depth-first walk producing the `#N` element table.
final class AxTreeWalker {
    let pid: pid_t
    let budget: AxWalkBudget
    private let started = Date()
    private let deadline: Date
    private(set) var results: [CachedElement] = []
    private var nextId = 1
    private(set) var nodesVisited = 0
    private(set) var maxRawDepthSeen = 0
    private(set) var maxSemanticDepthSeen = 0
    private(set) var depthPruned = 0
    private(set) var truncated: String?
    private var visited = Set<AXUIElement>()

    init(pid: pid_t, budget: AxWalkBudget) {
        self.pid = pid
        self.budget = budget
        self.deadline = Date().addingTimeInterval(budget.timeBudget)
    }

    var stats: [String: Any] {
        [
            "nodes_visited": nodesVisited,
            "elements": results.count,
            "max_raw_depth": maxRawDepthSeen,
            "max_semantic_depth": maxSemanticDepthSeen,
            "depth_pruned": depthPruned,
            "truncated": truncated.map { $0 as Any } ?? NSNull(),
            "elapsed_ms": Int(Date().timeIntervalSince(started) * 1000),
            "budget": [
                "max_elements": budget.maxElements,
                "max_nodes": budget.maxNodes,
                "max_semantic_depth": budget.maxSemanticDepth,
                "time_budget_ms": Int(budget.timeBudget * 1000),
            ],
        ]
    }

    private func exhausted() -> Bool {
        if truncated != nil { return true }
        if results.count >= budget.maxElements { truncated = "max_elements"; return true }
        if nodesVisited >= budget.maxNodes { truncated = "max_nodes"; return true }
        if Date() >= deadline { truncated = "time_budget"; return true }
        return false
    }

    func walkRoot(_ root: AXUIElement) {
        walk(root, rawDepth: 0, semDepth: 0, inDialog: false, webOriginHost: nil)
    }

    private func append(role: String, title: String, label: String, inDialog: Bool, isPassword: Bool,
                        el: AXUIElement, value: String, actions: [String], externalUrl: Bool = false) {
        results.append(CachedElement(
            id: nextId, pid: pid, role: role,
            title: String(title.prefix(500)),
            label: String(label.prefix(500)),
            inDialog: inDialog, isPassword: isPassword,
            frame: axFrameOf(el), axElement: el,
            value: String(value.prefix(500)),
            actions: actions,
            externalUrl: externalUrl
        ))
        nextId += 1
    }

    /// Short text summary of a row's descendants (Finder list rows, sidebar
    /// items, Reminders rows) so rows are addressable by name.
    private func summarizeDescendantText(_ el: AXUIElement) -> String {
        var queue: [(AXUIElement, Int)] = [(el, 0)]
        var texts: [String] = []
        var seen = 0
        while !queue.isEmpty && texts.count < 3 && seen < 16 {
            let (cur, depth) = queue.removeFirst()
            seen += 1
            nodesVisited += 1
            guard let n = axFetchNode(cur) else { continue }
            if n.role == "AXSecureTextField" || n.subrole.lowercased().contains("secure") { continue }
            if depth > 0 {
                var text = n.title
                if text.isEmpty && (AX_VALUE_AS_NAME_ROLES.contains(n.role) || AX_EDITABLE_TEXT_ROLES.contains(n.role)) {
                    if AX_EDITABLE_TEXT_ROLES.contains(n.role) && looksLikeSecretField([n.title, n.desc, n.placeholder, n.identifier]) {
                        continue
                    }
                    text = axDisplayValue(cur)
                }
                if text.isEmpty && n.role != "AXImage" { text = n.desc }
                if !text.isEmpty && !texts.contains(text) { texts.append(String(text.prefix(160))) }
            }
            if depth < 3 {
                for c in n.children.prefix(8) { queue.append((c, depth + 1)) }
            }
        }
        return texts.joined(separator: " · ")
    }

    private static let sensitiveUrlSegments: [String] = [
        "/confirm", "/verify", "/unsubscribe", "/delete", "/remove",
        "/logout", "/signout", "/checkout", "/pay", "/oauth", "/authorize",
    ]

    private func axUrlString(_ el: AXUIElement) -> String? {
        var ref: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, kAXURLAttribute as CFString, &ref) == .success, let ref else {
            return nil
        }
        if let url = ref as? URL { return url.absoluteString }
        if let s = ref as? String { return s }
        return nil
    }

    private func linkIsExternalOrSensitive(_ el: AXUIElement, webOriginHost: String?) -> Bool {
        guard let raw = axUrlString(el)?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return false
        }
        let lower = raw.lowercased()
        if Self.sensitiveUrlSegments.contains(where: { lower.contains($0) }) {
            return true
        }
        if lower.hasPrefix("#") || lower.hasPrefix("/") {
            return false
        }
        guard let parsed = URL(string: raw), let scheme = parsed.scheme?.lowercased() else {
            return true
        }
        if scheme == "http" || scheme == "https" {
            guard let linkHost = parsed.host?.lowercased(), !linkHost.isEmpty else { return true }
            guard let pageHost = webOriginHost?.lowercased(), !pageHost.isEmpty else { return true }
            return linkHost != pageHost
        }
        return true
    }

    private func walk(_ el: AXUIElement, rawDepth: Int, semDepth: Int, inDialog: Bool, webOriginHost: String?) {
        if exhausted() { return }
        if rawDepth > budget.maxRawDepth || semDepth > budget.maxSemanticDepth {
            depthPruned += 1
            return
        }
        if visited.contains(el) { return }
        visited.insert(el)
        nodesVisited += 1
        maxRawDepthSeen = max(maxRawDepthSeen, rawDepth)
        maxSemanticDepthSeen = max(maxSemanticDepthSeen, semDepth)
        guard let n = axFetchNode(el) else { return }
        let role = n.role
        if role == "AXMenuBar" || role == "AXMenuBarItem" { return }
        let currentOriginHost: String? = {
            if role == "AXWebArea", let raw = axUrlString(el), let host = URL(string: raw)?.host?.lowercased(), !host.isEmpty {
                return host
            }
            return webOriginHost
        }()
        let nowInDialog = inDialog || role == "AXSheet" || n.subrole == "AXDialog" || n.subrole == "AXSystemDialog"
        let subLower = n.subrole.lowercased()
        let editable = AX_EDITABLE_TEXT_ROLES.contains(role)
        let secure = role == "AXSecureTextField" || subLower.contains("secure") || subLower.contains("password")
        let secretLike = editable && looksLikeSecretField([n.title, n.desc, n.placeholder, n.identifier])

        // Never read values of, or descend into, secure/credential-like fields.
        if secure || secretLike {
            append(role: role, title: n.title, label: n.desc.isEmpty ? n.placeholder : n.desc,
                   inDialog: nowInDialog, isPassword: true, el: el, value: "", actions: [])
            return
        }

        var title = n.title
        var value = ""
        if title.isEmpty && AX_VALUE_AS_NAME_ROLES.contains(role) {
            title = axDisplayValue(el)
        } else if editable || AX_STATE_VALUE_ROLES.contains(role) {
            value = axDisplayValue(el)
        }
        var label = !n.desc.isEmpty ? n.desc : n.placeholder
        if role == "AXRow" && title.isEmpty && label.isEmpty {
            label = summarizeDescendantText(el)
        }

        var include = false
        var actions: [String]? = nil
        if AX_INTERESTING_ROLES.contains(role) {
            include = !title.isEmpty || !label.isEmpty || editable
        } else if (!title.isEmpty || !label.isEmpty) && !AX_NEVER_ACTIONABLE_ROLES.contains(role) {
            // Electron/Chromium expose clickable divs/icons as named AXGroup/AXImage nodes with AXPress.
            let names = axActionNames(el)
            actions = names
            include = names.contains("AXPress")
        }
        if include {
            let acts = (actions ?? axActionNames(el)).filter { AX_REPORTED_ACTIONS.contains($0) }
            let extUrl = (role == "AXLink") && linkIsExternalOrSensitive(el, webOriginHost: currentOriginHost)
            append(role: role, title: title, label: label, inDialog: nowInDialog, isPassword: false,
                   el: el, value: value, actions: acts, externalUrl: extUrl)
        }

        var kids = n.children
        if role == "AXTable" || role == "AXOutline" {
            // Huge lists expose every row as a child; only walk what is on screen.
            if let vis = axElementsAttr(el, kAXVisibleRowsAttribute), !vis.isEmpty {
                var k: [AXUIElement] = []
                if let header = axElementAttr(el, kAXHeaderAttribute) { k.append(header) }
                k.append(contentsOf: vis)
                kids = k
            }
        }
        let passThrough = AX_PASS_THROUGH_ROLES.contains(role) && n.title.isEmpty && n.desc.isEmpty
        let nextSem = passThrough ? semDepth : semDepth + 1
        for child in kids {
            if exhausted() { break }
            walk(child, rawDepth: rawDepth + 1, semDepth: nextSem, inDialog: nowInDialog, webOriginHost: currentOriginHost)
        }
    }
}

/// Turns on Electron (`AXManualAccessibility`) / Chromium
/// (`AXEnhancedUserInterface`) accessibility trees once per pid.
///
/// Trade-off: `AXEnhancedUserInterface` is the VoiceOver signal and makes
/// Chromium slower and can break window-manager animations, so it is only set
/// on known Chromium browsers and only when `AXManualAccessibility` was refused
/// or the walk still came back (nearly) empty.
final class AxAppEnabler: @unchecked Sendable {
    static let shared = AxAppEnabler()
    private let lock = NSLock()
    private var state: [pid_t: (kind: String, enabled: [String], escalated: Bool)] = [:]

    private static let chromiumBundlePrefixes = [
        "com.google.chrome", "com.brave.browser", "com.microsoft.edgemac", "com.vivaldi.vivaldi",
        "org.chromium.chromium", "company.thebrowser.browser", "com.operasoftware.opera",
        "com.naver.whale", "ru.yandex.desktop.yandex-browser",
    ]

    static func appKind(pid: pid_t) -> String {
        guard let app = NSRunningApplication(processIdentifier: pid) else { return "unknown" }
        let bundleId = (app.bundleIdentifier ?? "").lowercased()
        if chromiumBundlePrefixes.contains(where: { bundleId.hasPrefix($0) }) { return "chromium" }
        if let url = app.bundleURL {
            let fw = url.appendingPathComponent("Contents/Frameworks")
            let fm = FileManager.default
            if fm.fileExists(atPath: fw.appendingPathComponent("Electron Framework.framework").path) { return "electron" }
            if fm.fileExists(atPath: fw.appendingPathComponent("Chromium Embedded Framework.framework").path) { return "cef" }
        }
        return "native"
    }

    /// Chromium answers the `AXEnhancedUserInterface` write with
    /// `kAXErrorNotImplemented` (-25208) yet honors it, so success is judged by
    /// reading the attribute back.
    private func enable(_ appEl: AXUIElement, _ attr: String) -> Bool {
        if AXUIElementSetAttributeValue(appEl, attr as CFString, kCFBooleanTrue) == .success { return true }
        var v: CFTypeRef?
        guard AXUIElementCopyAttributeValue(appEl, attr as CFString, &v) == .success else { return false }
        return (v as? Bool) == true || (v as? NSNumber)?.boolValue == true
    }

    /// Returns (kind, enabled attributes, newlyEnabled).
    func ensure(pid: pid_t, appElement: AXUIElement) -> (kind: String, enabled: [String], newly: Bool) {
        lock.lock()
        if let s = state[pid] {
            lock.unlock()
            return (s.kind, s.enabled, false)
        }
        lock.unlock()
        let kind = AxAppEnabler.appKind(pid: pid)
        var enabled: [String] = []
        if kind == "electron" || kind == "cef" || kind == "chromium" {
            if enable(appElement, "AXManualAccessibility") {
                enabled.append("AXManualAccessibility")
            } else if kind == "chromium", enable(appElement, "AXEnhancedUserInterface") {
                enabled.append("AXEnhancedUserInterface")
            }
        }
        lock.lock()
        state[pid] = (kind, enabled, false)
        lock.unlock()
        if !enabled.isEmpty {
            // Chromium builds its tree asynchronously after the switch flips.
            Thread.sleep(forTimeInterval: 0.4)
        }
        return (kind, enabled, !enabled.isEmpty)
    }

    /// One-shot escalation when a walk came back (nearly) empty. Returns the
    /// attribute newly enabled, if any.
    func escalate(pid: pid_t, appElement: AXUIElement) -> String? {
        lock.lock()
        guard var s = state[pid], !s.escalated else {
            lock.unlock()
            return nil
        }
        s.escalated = true
        state[pid] = s
        lock.unlock()
        var attr: String?
        if !s.enabled.contains("AXManualAccessibility"),
           AXUIElementSetAttributeValue(appElement, "AXManualAccessibility" as CFString, kCFBooleanTrue) == .success {
            attr = "AXManualAccessibility"
        } else if s.kind == "chromium" && !s.enabled.contains("AXEnhancedUserInterface"),
                  enable(appElement, "AXEnhancedUserInterface") {
            attr = "AXEnhancedUserInterface"
        }
        if let a = attr {
            lock.lock()
            s.enabled.append(a)
            state[pid] = s
            lock.unlock()
            Thread.sleep(forTimeInterval: 0.6)
        }
        return attr
    }
}

// MARK: Structured OCR targets (`#oN`)

struct OcrItem {
    let id: Int
    let text: String
    let confidence: Float
    /// Global screen points, top-left origin (same space as AX frames and Quartz clicks).
    let frame: CGRect
    let candidate: VNRecognizedText?
    let sourceRect: CGRect
}

struct CachedOcr {
    let frameSeq: Int
    let pid: pid_t?
    let items: [OcrItem]
}

final class A11yFallbackState: @unchecked Sendable {
    static let shared = A11yFallbackState()
    private let lock = NSLock()
    private var ocr: CachedOcr?
    private var walkStats: [String: Any] = [:]

    func setOcr(_ v: CachedOcr?) { lock.lock(); ocr = v; lock.unlock() }
    func getOcr() -> CachedOcr? { lock.lock(); defer { lock.unlock() }; return ocr }
    func setWalkStats(_ v: [String: Any]) { lock.lock(); walkStats = v; lock.unlock() }
    func getWalkStats() -> [String: Any] { lock.lock(); defer { lock.unlock() }; return walkStats }
}

/// Converts a Vision normalized box (bottom-left origin) inside `sourceRect`
/// (global screen points, top-left origin) to global screen points. Retina
/// backing scale never enters: Vision boxes are normalized to the image.
func visionBoxToScreen(_ bb: CGRect, sourceRect: CGRect) -> CGRect {
    CGRect(
        x: sourceRect.minX + bb.minX * sourceRect.width,
        y: sourceRect.minY + (1.0 - bb.maxY) * sourceRect.height,
        width: bb.width * sourceRect.width,
        height: bb.height * sourceRect.height
    )
}

func recognizeTextItems(_ image: CGImage, sourceRect: CGRect, maxItems: Int = 400, languageCorrection: Bool = true) -> [OcrItem] {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = languageCorrection
    let handler = VNImageRequestHandler(cgImage: image, options: [:])
    do {
        try handler.perform([req])
    } catch {
        logErr("Vision OCR error: \(error)")
        return []
    }
    guard let obs = req.results else { return [] }
    let sorted = obs.sorted { a, b in
        let ay = a.boundingBox.midY
        let by = b.boundingBox.midY
        if abs(ay - by) > 0.015 { return ay > by }
        return a.boundingBox.minX < b.boundingBox.minX
    }
    var items: [OcrItem] = []
    for o in sorted {
        guard let cand = o.topCandidates(1).first else { continue }
        let text = cand.string.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { continue }
        items.append(OcrItem(
            id: items.count + 1, text: text, confidence: cand.confidence,
            frame: visionBoxToScreen(o.boundingBox, sourceRect: sourceRect),
            candidate: cand, sourceRect: sourceRect
        ))
        if items.count >= maxItems { break }
    }
    return items
}

func rectDict(_ r: CGRect) -> [String: Int] {
    ["x": Int(r.minX.rounded()), "y": Int(r.minY.rounded()), "w": Int(r.width.rounded()), "h": Int(r.height.rounded())]
}

func serializeOcrItem(_ it: OcrItem) -> [String: Any] {
    [
        "id": "o\(it.id)",
        "text": it.text,
        "confidence": (Double(it.confidence) * 100).rounded() / 100,
        "frame": rectDict(it.frame),
        "center": ["x": Int(it.frame.midX.rounded()), "y": Int(it.frame.midY.rounded())],
    ]
}

func fakeOcrItems() -> [OcrItem] {
    let src = CGRect(x: 0, y: 0, width: 640, height: 400)
    let rows: [(String, CGRect)] = [
        ("FixtureApp Ready", CGRect(x: 40, y: 10, width: 200, height: 20)),
        ("Leave Server", CGRect(x: 40, y: 200, width: 120, height: 24)),
        ("Cancel", CGRect(x: 180, y: 200, width: 60, height: 24)),
        ("Cancel", CGRect(x: 300, y: 240, width: 60, height: 24)),
        ("Verona ⌄", CGRect(x: 40, y: 60, width: 90, height: 20)),
    ]
    return rows.enumerated().map { idx, r in
        OcrItem(id: idx + 1, text: r.0, confidence: 0.98, frame: r.1, candidate: nil, sourceRect: src)
    }
}

/// Resolves `#oN` / `click_text "..."` references against the cached OCR.
/// Exact (normalized) line matches win; otherwise a single whole-word
/// substring occurrence is accepted. Anything else is `ambiguous` or
/// `not_found` and the plugin fails closed.
func resolveOcrRefs(_ refs: [[String: Any]], cache: CachedOcr?, wantPid: pid_t?) -> [[String: Any]] {
    var out: [[String: Any]] = []
    for ref in refs.prefix(32) {
        let lineIndex = (ref["line_index"] as? Int) ?? -1
        var entry: [String: Any] = ["line_index": lineIndex]
        guard let cache = cache else {
            entry["status"] = "stale"
            entry["error"] = "no cached OCR; call op=observe with include_ocr=true first"
            out.append(entry)
            continue
        }
        entry["frame_seq"] = cache.frameSeq
        if let wantPid = wantPid, let cpid = cache.pid, wantPid != cpid {
            entry["status"] = "stale"
            entry["error"] = "cached OCR belongs to pid \(cpid), not \(wantPid); re-observe"
            out.append(entry)
            continue
        }
        var chosen: OcrItem?
        var matchRect: CGRect?
        var matched = ""
        if let id = ref["ocr_id"] as? Int {
            entry["ref"] = "#o\(id)"
            if let it = cache.items.first(where: { $0.id == id }) {
                chosen = it
                matchRect = it.frame
                matched = it.text
            } else {
                entry["status"] = "not_found"
                entry["error"] = "#o\(id) is not in the current OCR table; re-observe"
            }
        } else if let query = ref["query"] as? String {
            entry["query"] = query
            let q = normalizeMatchText(query)
            if q.isEmpty {
                entry["status"] = "not_found"
                entry["error"] = "query has no letters or digits"
            } else {
                let exact = cache.items.filter { normalizeMatchText($0.text) == q }
                var partial: [OcrItem] = []
                var occurrences = 0
                if exact.isEmpty {
                    for it in cache.items {
                        let h = " " + normalizeMatchText(it.text) + " "
                        let n = " " + q + " "
                        var count = 0
                        var searchRange = h.startIndex..<h.endIndex
                        while let r = h.range(of: n, range: searchRange) {
                            count += 1
                            searchRange = h.index(before: r.upperBound)..<h.endIndex
                        }
                        if count > 0 {
                            partial.append(it)
                            occurrences += count
                        }
                    }
                }
                let pool = exact.isEmpty ? partial : exact
                let total = exact.isEmpty ? occurrences : exact.count
                if total == 1, let it = pool.first {
                    chosen = it
                    matched = exact.isEmpty ? query : it.text
                    matchRect = it.frame
                    if exact.isEmpty, let cand = it.candidate,
                       let r = it.text.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]),
                       let box = try? cand.boundingBox(for: r)?.boundingBox {
                        matchRect = visionBoxToScreen(box, sourceRect: it.sourceRect)
                    }
                } else if total == 0 {
                    entry["status"] = "not_found"
                    entry["error"] = "no OCR text matches \(query.debugDescription)"
                } else {
                    entry["status"] = "ambiguous"
                    entry["error"] = "\(total) OCR matches for \(query.debugDescription); use click #oN with an explicit id"
                    entry["candidates"] = pool.prefix(8).map(serializeOcrItem)
                }
            }
        } else {
            entry["status"] = "not_found"
            entry["error"] = "ocr ref needs ocr_id or query"
        }
        if let it = chosen, let rect = matchRect {
            if it.confidence < 0.35 {
                entry["status"] = "low_confidence"
                entry["error"] = "OCR confidence \(it.confidence) is too low to click safely"
                entry["candidates"] = [serializeOcrItem(it)]
            } else {
                entry["status"] = "resolved"
                entry["ocr_id"] = it.id
                entry["id"] = "o\(it.id)"
                entry["text"] = it.text
                entry["matched_text"] = matched
                entry["confidence"] = (Double(it.confidence) * 100).rounded() / 100
                entry["frame"] = rectDict(rect)
                entry["center"] = ["x": Int(rect.midX.rounded()), "y": Int(rect.midY.rounded())]
            }
        }
        out.append(entry)
    }
    return out
}

/// Captures an arbitrary global screen rect (points) at `scale`x for
/// verification OCR. Credential managers are excluded.
func captureScreenRegion(_ rect: CGRect, scale: CGFloat = 3.0) -> CGImage? {
    guard CGPreflightScreenCaptureAccess() else { return nil }
    let sem = DispatchSemaphore(value: 0)
    let box = LockedBox<CGImage?>(nil)
    Task {
        defer { sem.signal() }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            let center = CGPoint(x: rect.midX, y: rect.midY)
            guard let display = content.displays.first(where: { $0.frame.contains(center) }) else { return }
            let selfPid = ProcessInfo.processInfo.processIdentifier
            let excluded = content.windows.filter { win in
                win.owningApplication?.processID == selfPid
                    || isProtectedCredentialApp(name: win.owningApplication?.applicationName, bundleId: win.owningApplication?.bundleIdentifier)
            }
            let filter = SCContentFilter(display: display, excludingWindows: excluded)
            let local = rect.offsetBy(dx: -display.frame.minX, dy: -display.frame.minY)
                .intersection(CGRect(origin: .zero, size: display.frame.size))
            guard !local.isNull, local.width >= 2, local.height >= 2 else { return }
            let cfg = SCStreamConfiguration()
            cfg.sourceRect = local
            cfg.width = max(8, Int(local.width * scale))
            cfg.height = max(8, Int(local.height * scale))
            cfg.showsCursor = false
            cfg.capturesAudio = false
            let img = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg)
            box.set(img)
        } catch {
            logErr("ScreenCaptureKit region error: \(error)")
        }
    }
    _ = sem.wait(timeout: .now() + 5.0)
    return box.get()
}

// MARK: Layout-aware keyboard typing

/// Reverse map from characters to (virtual keycode, modifiers) for the current
/// keyboard layout via `UCKeyTranslate`, so Chromium/Electron (which ignore
/// keycode-0 unicode-only events) receive real key events.
final class KeyboardLayoutMap: @unchecked Sendable {
    static let shared = KeyboardLayoutMap()
    private let lock = NSLock()
    private var layoutId = ""
    private var map: [String: (CGKeyCode, CGEventFlags)] = [:]

    /// Must be called off the main thread; hops to main for TIS.
    func refresh() -> String {
        var id = ""
        var newMap: [String: (CGKeyCode, CGEventFlags)]?
        DispatchQueue.main.sync {
            guard let src = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue()
                ?? TISCopyCurrentASCIICapableKeyboardLayoutInputSource()?.takeRetainedValue() else { return }
            if let idPtr = TISGetInputSourceProperty(src, kTISPropertyInputSourceID) {
                id = Unmanaged<CFString>.fromOpaque(idPtr).takeUnretainedValue() as String
            }
            lock.lock()
            let cachedId = layoutId
            lock.unlock()
            if id == cachedId && !id.isEmpty { return }
            var layoutSrc = src
            if TISGetInputSourceProperty(layoutSrc, kTISPropertyUnicodeKeyLayoutData) == nil,
               let ascii = TISCopyCurrentASCIICapableKeyboardLayoutInputSource()?.takeRetainedValue() {
                layoutSrc = ascii
            }
            guard let dataPtr = TISGetInputSourceProperty(layoutSrc, kTISPropertyUnicodeKeyLayoutData) else { return }
            let data = Unmanaged<CFData>.fromOpaque(dataPtr).takeUnretainedValue()
            guard let bytes = CFDataGetBytePtr(data) else { return }
            let layout = UnsafeRawPointer(bytes).assumingMemoryBound(to: UCKeyboardLayout.self)
            let kbdType = UInt32(LMGetKbdType())
            let modSets: [(UInt32, CGEventFlags)] = [
                (0, []),
                (UInt32(shiftKey >> 8) & 0xFF, .maskShift),
                (UInt32(optionKey >> 8) & 0xFF, .maskAlternate),
                (UInt32((shiftKey | optionKey) >> 8) & 0xFF, [.maskShift, .maskAlternate]),
            ]
            var m: [String: (CGKeyCode, CGEventFlags)] = [:]
            for (mods, flags) in modSets {
                for code in 0..<128 {
                    // Skip keypad codes so digits/operators map to the main row.
                    if (65...92).contains(code) { continue }
                    var dead: UInt32 = 0
                    var len = 0
                    var chars = [UniChar](repeating: 0, count: 4)
                    let err = UCKeyTranslate(
                        layout, UInt16(code), UInt16(kUCKeyActionDown), mods, kbdType,
                        OptionBits(kUCKeyTranslateNoDeadKeysBit), &dead, 4, &len, &chars
                    )
                    guard err == noErr, len > 0 else { continue }
                    let s = String(utf16CodeUnits: chars, count: len)
                    guard s.count == 1, let scalar = s.unicodeScalars.first,
                          scalar.value >= 0x20, scalar.value != 0x7F else { continue }
                    if m[s] == nil { m[s] = (CGKeyCode(code), flags) }
                }
            }
            newMap = m
        }
        lock.lock()
        defer { lock.unlock() }
        if let m = newMap {
            map = m
            layoutId = id
        }
        return layoutId
    }

    func lookup(_ s: String) -> (CGKeyCode, CGEventFlags)? {
        lock.lock()
        defer { lock.unlock() }
        return map[s]
    }
}

extension DesktopEngine {
    private func postKey(_ src: CGEventSource, code: CGKeyCode, flags: CGEventFlags, unicode: String?) {
        guard let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true),
              let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false) else { return }
        down.flags = flags
        up.flags = flags
        if let u = unicode {
            var units = Array(u.utf16)
            down.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
            up.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
        }
        postSynthetic(down)
        postSynthetic(up)
    }

    /// `method`: `auto` (layout keycodes, unicode-event fallback per char),
    /// `unicode` (legacy keycode-0 unicode events), or `paste` (clipboard +
    /// cmd+v with the previous clipboard restored).
    func typeTextFallback(_ text: String, method: String, src: CGEventSource, isStopped: () -> Bool) -> [String: Any] {
        if method == "paste" {
            return pasteTextFallback(text, src: src, isStopped: isStopped)
        }
        let layout = KeyboardLayoutMap.shared.refresh()
        var keyed = 0
        var unicodeOnly = 0
        for ch in text {
            if isStopped() {
                return ["verb": "type", "ok": false, "error": "stopped during type", "keyed_chars": keyed, "unicode_chars": unicodeOnly]
            }
            if ch == "\n" || ch == "\r" || ch == "\r\n" {
                postKey(src, code: 36, flags: [], unicode: nil)
            } else if ch == "\t" {
                postKey(src, code: 48, flags: [], unicode: nil)
            } else if method != "unicode", let (code, flags) = KeyboardLayoutMap.shared.lookup(String(ch)) {
                postKey(src, code: code, flags: flags, unicode: String(ch))
                keyed += 1
            } else {
                postKey(src, code: 0, flags: [], unicode: String(ch))
                unicodeOnly += 1
            }
            Thread.sleep(forTimeInterval: 0.008)
        }
        return [
            "verb": "type", "ok": true, "method": method == "unicode" ? "unicode" : "keys",
            "layout": layout, "keyed_chars": keyed, "unicode_chars": unicodeOnly,
        ]
    }

    private func pasteTextFallback(_ text: String, src: CGEventSource, isStopped: () -> Bool) -> [String: Any] {
        if isStopped() {
            return ["verb": "type", "ok": false, "error": "stopped before paste"]
        }
        var saved: [[(NSPasteboard.PasteboardType, Data)]] = []
        var ourChange = 0
        DispatchQueue.main.sync {
            let pb = NSPasteboard.general
            saved = (pb.pasteboardItems ?? []).map { item in
                item.types.compactMap { t in item.data(forType: t).map { (t, $0) } }
            }
            pb.clearContents()
            let item = NSPasteboardItem()
            item.setString(text, forType: .string)
            // nspasteboard.org markers: clipboard managers skip transient/concealed content.
            for marker in ["org.nspasteboard.TransientType", "org.nspasteboard.ConcealedType", "org.nspasteboard.AutoGeneratedType"] {
                item.setData(Data(), forType: NSPasteboard.PasteboardType(marker))
            }
            pb.writeObjects([item])
            ourChange = pb.changeCount
        }
        var abortedBeforePaste = false
        if isStopped() {
            abortedBeforePaste = true
        } else {
            _ = KeyboardLayoutMap.shared.refresh()
            let vCode = KeyboardLayoutMap.shared.lookup("v")?.0 ?? 9
            if isStopped() {
                abortedBeforePaste = true
            } else {
                postKey(src, code: vCode, flags: .maskCommand, unicode: nil)
                // Apps (notably Chromium) read the pasteboard asynchronously.
                Thread.sleep(forTimeInterval: 0.4)
            }
        }
        var restored = false
        DispatchQueue.main.sync {
            let pb = NSPasteboard.general
            guard pb.changeCount == ourChange else { return }
            pb.clearContents()
            if !saved.isEmpty {
                let items: [NSPasteboardItem] = saved.map { pairs in
                    let it = NSPasteboardItem()
                    for (t, d) in pairs { it.setData(d, forType: t) }
                    return it
                }
                pb.writeObjects(items)
            }
            restored = true
        }
        if abortedBeforePaste {
            return ["verb": "type", "ok": false, "error": "stopped before paste", "method": "paste", "clipboard_restored": restored]
        }
        return ["verb": "type", "ok": true, "method": "paste", "clipboard_restored": restored]
    }

    /// `AXPress`, then `AXPick`, then selecting the element or its enclosing
    /// row. Only falls back on `kAXErrorActionUnsupported` (-25206) so a busy
    /// app (`cannotComplete`) is never pressed twice.
    func pressElementWithFallback(_ el: AXUIElement, allowAncestorFallback: Bool = true) -> (ok: Bool, status: Int32, via: String) {
        let supported = axActionNames(el)
        if supported.isEmpty || supported.contains("AXPress") {
            let err = AXUIElementPerformAction(el, kAXPressAction as CFString)
            if err == .success { return (true, 0, "AXPress") }
            guard err == .actionUnsupported else { return (false, err.rawValue, "AXPress") }
        }
        if supported.contains("AXPick") {
            let e2 = AXUIElementPerformAction(el, "AXPick" as CFString)
            if e2 == .success { return (true, 0, "AXPick") }
        }
        if allowAncestorFallback {
            let sel = selectElementFallback(el)
            if sel.ok { return sel }
        }
        return (false, AXError.actionUnsupported.rawValue, "AXPress")
    }

    /// Selects an `AXRow` the way a user click does: `AXSelectedRows` on the
    /// owning outline/table (fires the app's selection-changed handler, e.g.
    /// Finder sidebar navigation), else `AXSelected` on the row itself.
    private func selectRow(_ row: AXUIElement) -> (ok: Bool, via: String)? {
        if let owner = axElementAttr(row, kAXParentAttribute), axIsSettable(owner, kAXSelectedRowsAttribute) {
            let e = AXUIElementSetAttributeValue(owner, kAXSelectedRowsAttribute as CFString, [row] as CFArray)
            if e == .success { return (true, "AXSelectedRows") }
        }
        if axIsSettable(row, kAXSelectedAttribute) {
            let e = AXUIElementSetAttributeValue(row, kAXSelectedAttribute as CFString, kCFBooleanTrue)
            if e == .success { return (true, "AXSelected") }
        }
        return nil
    }

    /// Selects the element (rows via their outline/table), or its nearest
    /// `AXRow`/`AXCell` ancestor (Finder sidebar items, list/outline rows).
    func selectElementFallback(_ el: AXUIElement) -> (ok: Bool, status: Int32, via: String) {
        var selfRole: CFTypeRef?
        AXUIElementCopyAttributeValue(el, kAXRoleAttribute as CFString, &selfRole)
        if (selfRole as? String) == "AXRow", let r = selectRow(el) {
            return (true, 0, r.via)
        }
        if axIsSettable(el, kAXSelectedAttribute) {
            let e = AXUIElementSetAttributeValue(el, kAXSelectedAttribute as CFString, kCFBooleanTrue)
            if e == .success { return (true, 0, "AXSelected") }
        }
        var cur = el
        for _ in 0..<3 {
            guard let parent = axElementAttr(cur, kAXParentAttribute) else { break }
            var roleRef: CFTypeRef?
            AXUIElementCopyAttributeValue(parent, kAXRoleAttribute as CFString, &roleRef)
            let role = (roleRef as? String) ?? ""
            if role == "AXRow", let r = selectRow(parent) {
                return (true, 0, "ancestor AXRow \(r.via)")
            }
            if role == "AXRow" || role == "AXCell" {
                if axIsSettable(parent, kAXSelectedAttribute) {
                    let e = AXUIElementSetAttributeValue(parent, kAXSelectedAttribute as CFString, kCFBooleanTrue)
                    if e == .success { return (true, 0, "ancestor \(role) AXSelected") }
                }
                if axActionNames(parent).contains("AXPress") {
                    let e = AXUIElementPerformAction(parent, kAXPressAction as CFString)
                    if e == .success { return (true, 0, "ancestor \(role) AXPress") }
                }
            }
            if role == "AXWindow" || role == "AXApplication" { break }
            cur = parent
        }
        return (false, AXError.actionUnsupported.rawValue, "AXSelected")
    }

    /// Drive-mode click on a resolved OCR target. Re-checks the OCR epoch and
    /// re-OCRs the target rect right before clicking (fail closed if the text
    /// moved or vanished).
    func executeOcrClick(args: [String: Any], fake: Bool, click: ([String: Any]) -> [String: Any]) -> [String: Any] {
        let verb = "ocr_click"
        guard let ocrId = args["ocr_id"] as? Int,
              let seq = args["frame_seq"] as? Int,
              let x = args["x"] as? Int, let y = args["y"] as? Int,
              let expected = args["matched_text"] as? String else {
            return ["verb": verb, "ok": false, "error": "ocr_click requires a resolved OCR target (ocr_id, frame_seq, x, y, matched_text)"]
        }
        guard let cache = A11yFallbackState.shared.getOcr(), cache.frameSeq == seq,
              let item = cache.items.first(where: { $0.id == ocrId }) else {
            return ["verb": verb, "ok": false, "error": "OCR table changed since #o\(ocrId) was resolved; re-observe"]
        }
        let pt = CGPoint(x: x, y: y)
        guard item.frame.insetBy(dx: -3, dy: -3).contains(pt) else {
            return ["verb": verb, "ok": false, "error": "click point is outside OCR item #o\(ocrId)"]
        }
        let button = (args["button"] as? String) ?? "left"
        let count = (args["count"] as? Int) ?? 1
        if fake {
            return ["verb": verb, "ok": true, "fake": true, "ocr_id": ocrId, "x": x, "y": y]
        }
        var target = item.frame
        if let f = args["frame"] as? [String: Int], let fx = f["x"], let fy = f["y"], let fw = f["w"], let fh = f["h"] {
            target = CGRect(x: fx, y: fy, width: fw, height: fh)
        }
        let region = target.insetBy(dx: -max(12, target.height), dy: -max(6, target.height * 0.5))
        guard let img = captureScreenRegion(region) else {
            return ["verb": verb, "ok": false, "error": "could not re-capture target region for verification (Screen Recording?)"]
        }
        let live = recognizeTextItems(img, sourceRect: region, maxItems: 40, languageCorrection: false)
        let seen = live.map(\.text)
        guard live.contains(where: { containsWordPhrase($0.text, expected) }) else {
            return ["verb": verb, "ok": false, "error": "target text \(expected.debugDescription) is no longer visible at #o\(ocrId); re-observe", "seen": Array(seen.prefix(6))]
        }
        if isStopRequested() {
            return ["verb": verb, "ok": false, "error": "stopped before ocr click"]
        }
        var out = click(["x": x, "y": y, "button": button, "count": count])
        out["verb"] = verb
        out["ocr_id"] = ocrId
        out["verified_text"] = expected
        return out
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
    if !cfg.fake {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
    }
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
        "capabilities": ["doctor", "apps", "observe", "inspect_elements", "background", "drive", "open", "stop", "ocr_targets", "ocr_click", "el_select", "type_methods"],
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
