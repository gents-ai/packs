import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

extension DesktopEngine {
    func cgWindowFrame(_ entry: [String: Any]) -> [String: Int]? {
        guard let bounds = entry[kCGWindowBounds as String] as? [String: Any] else { return nil }
        return [
            "x": Int((bounds["X"] as? Double) ?? 0),
            "y": Int((bounds["Y"] as? Double) ?? 0),
            "w": Int((bounds["Width"] as? Double) ?? 0),
            "h": Int((bounds["Height"] as? Double) ?? 0),
        ]
    }

    /// Titles/frames of this app's AX windows that are minimized (Dock).
    func axMinimizedWindows(pid: pid_t) -> [(title: String, frame: [String: Int]?)] {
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

    func framesClose(_ a: [String: Int]?, _ b: [String: Int]?) -> Bool {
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
    func listWindows(pid: pid_t) -> [[String: Any]] {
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
    func hasOnScreenWindow(pid: pid_t, windowId: UInt32?) -> Bool {
        return !onScreenWindowEntries(pid: pid, windowId: windowId).isEmpty
    }

    /// Window ids + frames of the app's visible windows; changes while a
    /// Space-switch slide animation is still moving them.
    func onScreenSignature(pid: pid_t, windowId: UInt32?) -> String {
        return onScreenWindowEntries(pid: pid, windowId: windowId).map { e -> String in
            let f = cgWindowFrame(e) ?? [:]
            return "\(e[kCGWindowNumber as String] ?? 0):\(f["x"] ?? 0),\(f["y"] ?? 0),\(f["w"] ?? 0),\(f["h"] ?? 0)"
        }.sorted().joined(separator: ";")
    }

    func onScreenWindowEntries(pid: pid_t, windowId: UInt32?) -> [[String: Any]] {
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

    func frontmostInfo() -> (pid: pid_t, name: String, bundleId: String)? {
        var out: (pid_t, String, String)?
        DispatchQueue.main.sync {
            if let app = NSWorkspace.shared.frontmostApplication {
                out = (app.processIdentifier, app.localizedName ?? app.bundleIdentifier ?? "pid:\(app.processIdentifier)", app.bundleIdentifier ?? "")
            }
        }
        return out
    }

    func sleepMs(_ ms: Int) {
        Thread.sleep(forTimeInterval: Double(ms) / 1000.0)
    }


    /// Runs `/usr/bin/open` (bounded 3s) to activate a running app through
    /// LaunchServices when `NSRunningApplication.activate` is refused by
    /// macOS cooperative activation. Note: this sends a reopen event, which
    /// may create a new window for apps that currently have none.
    func launchServicesActivate(bundleId: String, name: String) -> Bool {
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
    func bringToFront(pid: pid_t, name: String, bundleId: String, windowId: UInt32?, timeoutMs: Int? = nil) -> [String: Any] {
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
    func restorePreviousFocus(_ report: [String: Any]?, isInterrupted: (() -> Bool)? = nil) -> Bool {
        guard isInterrupted?() != true,
              let report,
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
        // activation back to the target, so re-check and retry once unless
        // the operator intervened.
        for _ in 0..<2 {
            if isInterrupted?() == true { return false }
            _ = bringToFront(pid: prevPid, name: name, bundleId: bundleId, windowId: nil, timeoutMs: focusTimeoutMs)
            sleepMs(150)
            if isInterrupted?() == true { return false }
            if frontmostInfo()?.pid == prevPid { return true }
        }
        return false
    }

    /// Precise, actionable reason for a failed window/app capture.
    func classifyCaptureFailure(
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
            if !fake && probeFreshScreenRecordingGrant() {
                var out = result(
                    "worker_restarting_for_permission",
                    "Screen Recording permission is now granted; darwin worker is restarting to pick it up",
                    "Retry this call now — the runtime will respawn the worker with live Screen Recording access."
                )
                out["worker_restarting"] = true
                return out
            }
            return result(
                "screen_recording_denied",
                "window capture failed closed: Screen Recording is not granted to the darwin worker",
                "Grant Screen & System Audio Recording in System Settings > Privacy & Security, then re-run op=doctor (the worker will auto-restart once the grant is detected)."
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

    static let driveInputVerbs: Set<String> = ["move", "click", "drag", "scroll", "type", "press", "hold", "hold_mouse"]

    /// Topmost normal window owner at a global point, unless a higher-layer
    /// window of `allowPid` (menu, popover) covers it. nil = no window there.
    func windowOwnerAt(x: Int, y: Int, allowPid: pid_t) -> (pid: pid_t, name: String)? {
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
    func driveFocusGuard(_ pin: inout FocusPin, verb: String, args: [String: Any]) -> [String: Any]? {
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
    func repinAfterOpen(_ pin: inout FocusPin, target: String) {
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

    /// Resolves the drive-mode focus pin and performs the optional/automatic
    /// activation before an `/act` batch. A non-nil `abort` entry in the
    /// report means no input may be sent.
    func prepareActFocus(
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
}
