import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit

final class DesktopEngine: @unchecked Sendable {
    let fake: Bool
    let lock = NSLock()
    let actionLock = NSLock()
    let overlay: ActivityOverlay
    var frameSeq: Int = 0
    var latestFrame: CachedFrame?
    var latestLabelFrame: CachedFrame?
    var lastWindowTitleByKey: [String: String] = [:]
    var lastHumanInputAt: Date?
    let workerStartedAt: Date = Date()
    var stopRequested: Bool = false
    var heldMouseButtons: Set<String> = []
    var heldKeys: Set<CGKeyCode> = []
    var fakeSearchValue: String = ""
    /// Last ScreenCaptureKit failure (for precise capture error reporting).
    let lastCaptureError = LockedBox<String?>(nil)
    let focusTimeoutMs = 1500

    init(fake: Bool) {
        self.fake = fake
        self.overlay = ActivityOverlay(disabled: fake)
        if !fake, let idle = Self.rawHidIdleSeconds() {
            self.lastHumanInputAt = Date().addingTimeInterval(-idle)
        }
    }

    func isStopRequested() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopRequested
    }

    func clearStopRequested() {
        lock.lock()
        stopRequested = false
        lock.unlock()
    }

    func recordSyntheticInput() {
        SyntheticInputClock.shared.record()
    }

    func recordHumanInput() {
        lock.lock()
        lastHumanInputAt = Date()
        lock.unlock()
    }

    private static func rawHidIdleSeconds() -> Double? {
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
        return minIdle.isFinite ? minIdle : nil
    }

    /// Lightweight, permission-free operator-activity signal using macOS HID
    /// idle time filtered against our own synthetic event timestamps so Gents'
    /// own drive events never reset `operator_idle_secs`.
    func operatorActivityReport() -> (active: Bool, idleSecs: Double) {
        if fake {
            return (false, 999.0)
        }
        guard let minIdle = Self.rawHidIdleSeconds() else {
            return (false, 999.0)
        }
        let now = Date()
        let lastEventAt = now.addingTimeInterval(-minIdle)
        let lastSynth = SyntheticInputClock.shared.lastTimestamp()
        let effectiveIdle: Double
        lock.lock()
        if lastEventAt > lastSynth.addingTimeInterval(0.25) {
            if lastHumanInputAt == nil || lastEventAt > lastHumanInputAt! {
                lastHumanInputAt = lastEventAt
            }
            effectiveIdle = max(0.0, now.timeIntervalSince(lastHumanInputAt!))
        } else if let prevHuman = lastHumanInputAt {
            // Respect confirmed HumanInputTap timestamps recorded even within
            // 250ms of synthetic input while preventing synthetic events from
            // resetting idle time.
            effectiveIdle = (prevHuman >= lastSynth)
                ? max(0.0, now.timeIntervalSince(prevHuman))
                : max(minIdle, now.timeIntervalSince(prevHuman))
        } else {
            effectiveIdle = max(minIdle, now.timeIntervalSince(workerStartedAt))
        }
        lock.unlock()
        let rounded = (effectiveIdle * 10.0).rounded() / 10.0
        return (effectiveIdle < 5.0, rounded)
    }

    func windowTitleKey(pid: pid_t, windowId: UInt32?) -> String {
        if let w = windowId { return "pid:\(pid):win:\(w)" }
        return "pid:\(pid)"
    }

    func activeWindowTitle(pid: pid_t, windowId: UInt32?, explicitTitle: String?, windows: [[String: Any]]) -> String {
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

    func checkAndUpdateExternalWindowChange(pid: pid_t, windowId: UInt32?, currentTitle: String, recordOnly: Bool) -> [String: Any]? {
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

    func clearSyntheticHolds() {
        lock.lock()
        heldMouseButtons.removeAll()
        heldKeys.removeAll()
        lock.unlock()
    }

    func recordMouseHold(button: String, held: Bool) {
        lock.lock()
        if held {
            heldMouseButtons.insert(button)
        } else {
            heldMouseButtons.remove(button)
        }
        lock.unlock()
    }

    func recordKeyHold(keyCode: CGKeyCode, held: Bool) {
        lock.lock()
        if held {
            heldKeys.insert(keyCode)
        } else {
            heldKeys.remove(keyCode)
        }
        lock.unlock()
    }

    func releaseAllSyntheticHolds() {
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
        let staleTcc = !screenGranted && probeFreshScreenRecordingGrant()
        if staleTcc {
            resp["stale_tcc_detected"] = true
            resp["screen_recording_granted_fresh"] = true
            resp["worker_restarting"] = true
        }
        if staleTcc && axTrusted {
            resp["next_step"] = "Screen Recording is now granted; the darwin worker is restarting to pick up the new permission. Retry op=doctor or op=observe now."
        } else if !axTrusted && !screenGranted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Accessibility prompt, then call op=doctor with request_permissions=true again to request Screen & System Audio Recording."
                : "Call op=doctor with request_permissions=true to prompt for Accessibility first."
            resp["setup_hint"] = "Grant Accessibility first (prompted now when request_permissions=true), then re-run op=doctor with request_permissions=true for Screen & System Audio Recording."
        } else if !axTrusted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Accessibility prompt, then re-run op=doctor to confirm."
                : "Call op=doctor with request_permissions=true to prompt for Accessibility."
            resp["setup_hint"] = "Grant Accessibility in System Settings > Privacy & Security, then re-run op=doctor."
        } else if !screenGranted {
            resp["next_step"] = requestPerms
                ? "Approve the macOS Screen & System Audio Recording prompt, then re-run op=doctor (the worker will auto-restart once the grant is detected)."
                : "Call op=doctor with request_permissions=true to prompt for Screen & System Audio Recording."
            resp["setup_hint"] = "Grant Screen & System Audio Recording in System Settings > Privacy & Security, then re-run op=doctor (the worker will auto-restart once the grant is detected)."
        }
        addHostSigningHint(to: &resp)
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

    func parsePositivePid(_ raw: Any?) -> pid_t? {
        guard let v = raw as? Int, v > 0, v <= Int(Int32.max) else { return nil }
        return pid_t(v)
    }

    func resolveTargetApp(targetApp: String?, targetPid: pid_t?) -> (pid: pid_t, name: String, bundleId: String)? {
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

        let axWalk: (elements: [CachedElement], stats: [String: Any]) = AXIsProcessTrusted()
            ? collectAxElementsWithStats(
                pid: pid,
                targetWindowTitle: targetWinTitle,
                targetWindowFrame: targetWinFrame,
                strictSingleWindow: windowIdParam != nil,
                maxElements: (params["max_elements"] as? Int) ?? 200
            )
            : ([], [:])
        let elements = axWalk.elements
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

        let walkStats = axWalk.stats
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
            "ax_walk": walkStats,
        ]
        if (walkStats["loading"] as? Bool) == true {
            out["loading"] = true
        }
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
                if (why["worker_restarting"] as? Bool) == true {
                    out["worker_restarting"] = true
                }
            } else {
                let why = classifyCaptureFailure(pid: pid, appName: appName, windowId: nil, windows: windows, attemptedBringToFront: wantFront)
                if !CGPreflightScreenCaptureAccess() && probeFreshScreenRecordingGrant() {
                    out["image_error_code"] = "worker_restarting_for_permission"
                    out["worker_restarting"] = true
                    out["image_error"] = "Screen Recording permission is now granted; darwin worker is restarting to pick it up — retry this call."
                } else {
                    let code = CGPreflightScreenCaptureAccess() ? "capture_failed" : "screen_recording_denied"
                    out["image_error_code"] = code
                    out["image_error"] = code == "screen_recording_denied"
                        ? "Screen Recording permission required to capture frames"
                        : ((why["capture_error"] as? String).map { "display capture failed: \($0)" } ?? "display capture failed")
                }
            }
        }
        return withFocus(200, out)
    }

    func serializeElement(_ el: CachedElement, compact: Bool = false) -> [String: Any] {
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

    func serializeElements(_ elements: [CachedElement], compact: Bool, byteBudget: Int = 260_000) -> (items: [[String: Any]], truncatedByBytes: Bool) {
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

    func rectFromFrameDict(_ frame: [String: Int]?) -> CGRect? {
        guard let f = frame, let x = f["x"], let y = f["y"], let w = f["w"], let h = f["h"], w > 0, h > 0 else {
            return nil
        }
        return CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))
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
