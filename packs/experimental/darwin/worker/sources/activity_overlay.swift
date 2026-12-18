import AppKit
import CoreGraphics
import Foundation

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
