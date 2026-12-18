import CoreGraphics
import Foundation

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
