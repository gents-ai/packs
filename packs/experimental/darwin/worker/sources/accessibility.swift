import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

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
    var allowedRolesLower: Set<String>? = nil
    var includePressableFallback: Bool = false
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
let AX_EDITABLE_TEXT_ROLES: Set<String> = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"]

/// Roles whose visible text lives in `AXValue` rather than `AXTitle`.
let AX_VALUE_AS_NAME_ROLES: Set<String> = ["AXStaticText", "AXHeading"]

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
    private(set) var hasLoadingIndicator = false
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
            "loading": hasLoadingIndicator,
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

    /// True for an `AXProgressIndicator` that is indeterminate or actively mid-range
    /// (between min and max); completed or idle progress bars return false.
    private func isProgressIndicatorActive(_ el: AXUIElement) -> Bool {
        var valRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, kAXValueAttribute as CFString, &valRef) == .success,
              let val = valRef else {
            return true
        }
        guard let num = (val as? NSNumber)?.doubleValue, num.isFinite else {
            return true
        }
        var minRef: CFTypeRef?
        var maxRef: CFTypeRef?
        let minVal = (AXUIElementCopyAttributeValue(el, kAXMinValueAttribute as CFString, &minRef) == .success)
            ? ((minRef as? NSNumber)?.doubleValue ?? 0.0)
            : 0.0
        let maxVal = (AXUIElementCopyAttributeValue(el, kAXMaxValueAttribute as CFString, &maxRef) == .success)
            ? ((maxRef as? NSNumber)?.doubleValue ?? 1.0)
            : 1.0
        return num > minVal && num < maxVal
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
        if role == "AXBusyIndicator" || (role == "AXProgressIndicator" && isProgressIndicatorActive(el)) {
            hasLoadingIndicator = true
        }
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
        let roleLower = role.lowercased()
        let roleMatchesFilter = budget.allowedRolesLower == nil || budget.allowedRolesLower!.contains(roleLower)

        // Never read values of, or descend into, secure/credential-like fields.
        if secure || secretLike {
            if roleMatchesFilter {
                append(role: role, title: n.title, label: n.desc.isEmpty ? n.placeholder : n.desc,
                       inDialog: nowInDialog, isPassword: true, el: el, value: "", actions: [])
            }
            return
        }

        let mayUsePressableFallback = budget.allowedRolesLower == nil || budget.includePressableFallback
        var title = n.title
        var value = ""
        if roleMatchesFilter {
            if title.isEmpty && AX_VALUE_AS_NAME_ROLES.contains(role) {
                title = axDisplayValue(el)
            } else if editable || AX_STATE_VALUE_ROLES.contains(role) {
                value = axDisplayValue(el)
            }
        }
        var label = !n.desc.isEmpty ? n.desc : n.placeholder
        if roleMatchesFilter && role == "AXRow" && title.isEmpty && label.isEmpty {
            label = summarizeDescendantText(el)
        }

        var include = false
        var actions: [String]? = nil
        if roleMatchesFilter && AX_INTERESTING_ROLES.contains(role) {
            include = !title.isEmpty || !label.isEmpty || editable
        } else if (roleMatchesFilter || mayUsePressableFallback)
                    && (!title.isEmpty || !label.isEmpty)
                    && !AX_NEVER_ACTIONABLE_ROLES.contains(role) {
            // Electron/Chromium expose clickable divs/icons as named AXGroup/AXImage nodes with AXPress.
            let names = axActionNames(el)
            actions = names
            include = names.contains("AXPress") || (roleMatchesFilter && budget.allowedRolesLower != nil)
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

extension DesktopEngine {
    func focusedAxWindowFrame(pid: pid_t) -> CGRect? {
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

    func axString(_ element: AXUIElement, _ attr: String) -> String {
        var value: CFTypeRef?
        let err = AXUIElementCopyAttributeValue(element, attr as CFString, &value)
        guard err == .success, let str = value as? String else { return "" }
        return str.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    func axFrame(_ element: AXUIElement) -> [String: Int]? {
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

    func collectAxElementsWithStats(
        pid: pid_t,
        targetWindowTitle: String? = nil,
        targetWindowFrame: [String: Int]? = nil,
        strictSingleWindow: Bool = false,
        maxElements: Int = 200,
        maxNodes: Int = 6_000,
        timeBudget: TimeInterval = 2.5,
        allowRetry: Bool = true,
        allowedRolesLower: Set<String>? = nil,
        includePressableFallback: Bool = false
    ) -> (elements: [CachedElement], stats: [String: Any]) {
        let appEl = AXUIElementCreateApplication(pid)
        // Bound each AX IPC so one hung app cannot stall the whole walk.
        AXUIElementSetMessagingTimeout(appEl, Float(min(1.0, max(0.15, timeBudget))))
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
        let elementCap = allowedRolesLower == nil ? 500 : 2_000
        budget.maxElements = max(1, min(elementCap, maxElements))
        budget.maxNodes = max(1_000, min(20_000, maxNodes))
        budget.timeBudget = max(0.08, timeBudget)
        budget.allowedRolesLower = allowedRolesLower
        budget.includePressableFallback = includePressableFallback
        var walker = AxTreeWalker(pid: pid, budget: budget)
        for root in roots { walker.walkRoot(root) }
        var escalated: String?
        var retried = false
        // WebKit/Chromium/Electron build web-content AX trees lazily on first
        // request: retry once only when the raw AX tree itself is nearly empty
        // (never because a role filter matched few elements in a healthy tree).
        let treeNearlyEmpty = (allowedRolesLower == nil)
            ? (walker.results.count < 3)
            : (walker.nodesVisited < 25 && walker.results.count < 3)
        if allowRetry && treeNearlyEmpty, roots.contains(where: { !CFEqual($0, appEl) }) {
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
        return (walker.results, stats)
    }

    func collectAxElements(
        pid: pid_t,
        targetWindowTitle: String? = nil,
        targetWindowFrame: [String: Int]? = nil,
        strictSingleWindow: Bool = false,
        maxElements: Int = 200
    ) -> [CachedElement] {
        collectAxElementsWithStats(
            pid: pid,
            targetWindowTitle: targetWindowTitle,
            targetWindowFrame: targetWindowFrame,
            strictSingleWindow: strictSingleWindow,
            maxElements: maxElements
        ).elements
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
    func selectRow(_ row: AXUIElement) -> (ok: Bool, via: String)? {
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
}
