import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

extension DesktopEngine {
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
                // Filter the live AX walk case-insensitively to requested roles
                // (or interactive roles + pressable nodes + any explicit roles
                // in mixed batches) so static chat/document text does not
                // exhaust the element budget on large windows.
                let explicitLower = labelRefs.compactMap {
                    ($0["role"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
                }.filter { !$0.isEmpty }
                let allTyped = (explicitLower.count == labelRefs.count && !explicitLower.isEmpty)
                let roleFilterLower: Set<String> = allTyped
                    ? Set(explicitLower)
                    : Set(Self.interactiveLabelRoles.map { $0.lowercased() }).union(explicitLower)
                let liveWalk: (elements: [CachedElement], stats: [String: Any]) = AXIsProcessTrusted()
                    ? collectAxElementsWithStats(
                        pid: resolved.pid,
                        targetWindowTitle: targetWinTitle,
                        targetWindowFrame: targetWinFrame,
                        strictSingleWindow: windowIdParam != nil,
                        maxElements: 1_500,
                        maxNodes: 15_000,
                        allowedRolesLower: roleFilterLower,
                        includePressableFallback: !allTyped
                    )
                    : ([], [:])
                let liveElems = liveWalk.elements
                labelWalkTruncated = (liveWalk.stats["truncated"] as? String) != nil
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

    static let interactiveLabelRoles: Set<String> = [
        "AXLink", "AXButton", "AXTreeItem", "AXTab", "AXRadioButton", "AXRow",
        "AXOutlineRow", "AXMenuItem", "AXCheckBox", "AXPopUpButton",
        "AXDisclosureTriangle", "AXTextField", "AXSearchField", "AXTextArea", "AXComboBox",
    ]

    func resolveLabelRefs(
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
            func candidateSummary(_ el: CachedElement) -> [String: Any] {
                // Omit filtered walk `id` so callers never mistake it for a
                // numeric `#N` ID from `op=observe`.
                var d = serializeElement(el, compact: false)
                d.removeValue(forKey: "id")
                return d
            }
            if matches.isEmpty {
                let suggestions = pool
                    .filter { el in nameFields(el).contains { $0.lowercased().contains(lowerQuery) } }
                    .prefix(4)
                    .map { candidateSummary($0) }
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
                        "error": "AX walk was truncated before uniqueness of \(query.debugDescription) could be guaranteed; narrow with role=<AXRole> or call op=observe and pass #N",
                        "candidates": [candidateSummary(chosen)],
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
                    "error": "\(matches.count) accessibility elements matched \(query.debugDescription); pass role=<AXRole> or call op=observe and pass #N",
                    "candidates": matches.prefix(8).map { candidateSummary($0) },
                ])
            }
        }
        return out
    }

}
