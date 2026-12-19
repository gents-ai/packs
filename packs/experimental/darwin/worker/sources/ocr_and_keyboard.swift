import AppKit
import Carbon
import CoreGraphics
import Foundation
import Vision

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
    func postKey(_ src: CGEventSource, code: CGKeyCode, flags: CGEventFlags, unicode: String?) {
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

    func pasteTextFallback(_ text: String, src: CGEventSource, isStopped: () -> Bool) -> [String: Any] {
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

    func parseKeyCombo(_ combo: String) -> (CGKeyCode, CGEventFlags)? {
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
}
