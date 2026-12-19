import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

extension DesktopEngine {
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
                self.recordHumanInput()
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
        let preActPid: pid_t? = targetPid ?? currentLabelFrame?.pid ?? currentFrame?.pid ?? pinStart?.pid
        let preActElemCount: Int = currentFrame?.elements.count ?? 0
        let preActTitle: String = {
            guard !fake, observeAfter, let pid = preActPid, pid > 0 else { return "" }
            return activeWindowTitle(pid: pid, windowId: expectedWindowId, explicitTitle: nil, windows: listWindows(pid: pid))
        }()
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
                    let obsTargetApp: String?
                    let obsTargetPid: pid_t?
                    let obsWindowId: UInt32?
                    if let p = pin, p.pid > 0 {
                        obsTargetApp = p.name
                        obsTargetPid = p.pid
                        obsWindowId = expectedWindowId
                    } else if let opened = lastOpenedApp {
                        obsTargetApp = opened
                        obsTargetPid = nil
                        obsWindowId = nil
                    } else {
                        obsTargetApp = targetApp
                        obsTargetPid = targetPid
                        obsWindowId = expectedWindowId
                    }
                    if let pid = obsTargetPid { obsParams["target_pid"] = Int(pid) }
                    if let app = obsTargetApp { obsParams["target_app"] = app }
                    if let w = obsWindowId { obsParams["window_id"] = Int(w) }

                    var settled = true
                    var settleMs = 0
                    var stillLoading = false
                    if !fake {
                        let settleStart = Date()
                        let settleDeadline = min(actStarted.addingTimeInterval(6.5), settleStart.addingTimeInterval(1.8))
                        sleepMs(160)
                        // For navigation/view switches or active spinners, poll
                        // lightweight AX snapshots (no image/OCR, bounded by
                        // remaining settle budget) until content stabilizes.
                        let settleTarget = resolveTargetApp(targetApp: obsTargetApp, targetPid: obsTargetPid)
                        if let st = settleTarget,
                           AXIsProcessTrusted(),
                           !isProtectedCredentialApp(name: st.name, bundleId: st.bundleId),
                           Date() < settleDeadline {
                            let stWindows = listWindows(pid: st.pid)
                            var stWinTitle: String?
                            var stWinFrame: [String: Int]?
                            if let wantWin = obsWindowId,
                               let matched = stWindows.first(where: { ($0["window_id"] as? Int) == Int(wantWin) }) {
                                stWinTitle = matched["title"] as? String
                                stWinFrame = matched["frame"] as? [String: Int]
                            }
                            func probeAx() -> (count: Int, title: String, busy: Bool)? {
                                let remaining = settleDeadline.timeIntervalSinceNow
                                guard remaining >= 0.08 else { return nil }
                                let walk = collectAxElementsWithStats(
                                    pid: st.pid,
                                    targetWindowTitle: stWinTitle,
                                    targetWindowFrame: stWinFrame,
                                    strictSingleWindow: obsWindowId != nil,
                                    maxElements: observeMaxElements,
                                    timeBudget: min(0.8, remaining),
                                    allowRetry: false
                                )
                                let busy = (walk.stats["loading"] as? Bool) == true
                                let title = activeWindowTitle(
                                    pid: st.pid,
                                    windowId: obsWindowId,
                                    explicitTitle: nil,
                                    windows: listWindows(pid: st.pid)
                                )
                                return (walk.elements.count, title, busy)
                            }
                            if var prev = probeAx() {
                                stillLoading = prev.busy
                                let sameTargetAsPre = (preActPid == st.pid)
                                let navigated = (lastOpenedApp != nil)
                                    || (sameTargetAsPre && !preActTitle.isEmpty && !prev.title.isEmpty && prev.title != preActTitle)
                                let shrunk = sameTargetAsPre && preActElemCount > 20 && prev.count < (preActElemCount * 7) / 10
                                if prev.busy || navigated || shrunk {
                                    settled = false
                                    var everGrew = false
                                    while !isStopRequested() && inputTap?.detected != true && Date() < settleDeadline {
                                        let sleepSlice = min(220, max(0, Int(settleDeadline.timeIntervalSinceNow * 1000) - 90))
                                        if sleepSlice <= 0 { break }
                                        sleepMs(sleepSlice)
                                        if isStopRequested() || inputTap?.detected == true { break }
                                        guard let cur = probeAx() else { break }
                                        stillLoading = cur.busy
                                        let elapsed = Date().timeIntervalSince(settleStart)
                                        if cur.count > prev.count {
                                            everGrew = true
                                        }
                                        let stable = !cur.busy && cur.count == prev.count && cur.title == prev.title
                                        let awaitingHydration = (navigated || shrunk) && !everGrew && elapsed < 0.65
                                        if stable && !awaitingHydration {
                                            settled = true
                                            break
                                        }
                                        prev = cur
                                    }
                                }
                            } else {
                                settled = false
                            }
                        }
                        settleMs = Int(Date().timeIntervalSince(settleStart) * 1000)
                    }
                    let (obsStatus, rawObsBody) = observe(params: obsParams)
                    if obsStatus == 200 {
                        var obsBody = rawObsBody
                        obsBody["settled"] = settled
                        obsBody["settle_ms"] = settleMs
                        if !settled || stillLoading {
                            obsBody["loading"] = true
                        }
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
            // Keep HumanInputTap active across post-action observation AND
            // focus restoration so operator input during either window never
            // leaves synthetic holds stuck or loses focus back to the batch.
            defer { inputTap?.stop() }
            let interruptedCheck: () -> Bool = { inputTap?.detected == true }
            var humanInterrupted = interruptedCheck()
            if !humanInterrupted {
                if var report = focusReport {
                    if restoreFocus {
                        report["restored"] = restorePreviousFocus(report, isInterrupted: interruptedCheck)
                    }
                    b["focus"] = report
                } else if restoreFocus, !fake, mode == "drive", let start = pinStart, start.pid > 0 {
                    // Drive batch may have moved focus via `open`; return to the batch-start app.
                    b["focus"] = ["restored": restorePreviousFocus(["previous_pid": Int(start.pid), "target_pid": -1], isInterrupted: interruptedCheck)]
                }
                humanInterrupted = interruptedCheck()
            } else if let report = focusReport {
                b["focus"] = report
            }
            if humanInterrupted {
                // Release any synthetic hold left open across commands if the
                // operator took control during settle, observe, or restore.
                releaseAllSyntheticHolds()
                // Scope human-input cancellation to this batch so later observe/decide calls work normally.
                clearStopRequested()
                b["human_interrupted"] = true
                if !initialHumanInterrupted {
                    b["focus_restore_skipped"] = "human_input_detected"
                }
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

    func executeOne(mode: String, verb: String, args: [String: Any], frame: CachedFrame?, confirmed: Bool) -> [String: Any] {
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

    func executeDriveEvent(verb: String, args: [String: Any]) -> [String: Any] {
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
}
