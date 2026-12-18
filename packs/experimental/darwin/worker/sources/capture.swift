import AppKit
import CoreGraphics
import Foundation
import ScreenCaptureKit
import Vision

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

extension DesktopEngine {
    func parseMarkerPoints(_ raw: Any?) -> [(x: Int, y: Int)] {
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
    func annotateSafetyTargets(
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

    func tinyFakeJpegBase64() -> String {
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

    func encodeBoundedJpeg(_ image: CGImage, maxBase64Bytes: Int = 280_000) -> (width: Int, height: Int, base64: String)? {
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

    func resizeImage(_ image: CGImage, maxWidth: Int) -> CGImage? {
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

    func recognizeText(_ image: CGImage, maxChars: Int = 12_000) -> String {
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

    func captureImage(privatePid: pid_t?, windowId: UInt32?, maxWidth: Int) -> CGImage? {
        return captureImageWithOrigin(privatePid: privatePid, windowId: windowId, maxWidth: maxWidth)?.image
    }

    func captureImageWithOrigin(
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
}
