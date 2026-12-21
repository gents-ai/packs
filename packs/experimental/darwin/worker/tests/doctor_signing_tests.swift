import Foundation
import Security

@main
struct DoctorSigningTests {
    static func main() {
        let exe = kSecCodeInfoMainExecutable as String
        let flags = kSecCodeInfoFlags as String
        let host: [String: Any] = [exe: URL(fileURLWithPath: "/fixture/gents"),
                                   flags: SecCodeSignatureFlags([.runtime, .adhoc]).rawValue]
        let denied: [String: Any] = ["accessibility_trusted": false, "screen_recording_granted": false,
                                     "next_step": "Accessibility first", "setup_hint": "original"]
        for (ax, screen) in [(false, false), (true, false), (false, true)] {
            var response = denied
            response["accessibility_trusted"] = ax
            response["screen_recording_granted"] = screen
            let prompt = ax ? "screen_recording" : "accessibility"
            response["prompted_permission"] = prompt
            response["next_step"] = "Approve \(prompt)"
            addHostSigningHint(to: &response) { host }
            let evidence = response["host_signing"] as? [String: Any]
            precondition(evidence?["ad_hoc"] as? Bool == true)
            precondition(evidence?["executable"] as? String == "gents")
            precondition(evidence?["source"] as? String == "worker_parent")
            let hint = response["setup_hint"] as? String ?? ""
            precondition(hint.contains("may belong to a differently signed build"))
            precondition(hint.contains("Terminal") && hint.contains("Gents Desktop"))
            precondition(hint.hasSuffix("original"))
            precondition(response["prompted_permission"] as? String == prompt)
            precondition((response["next_step"] as? String)?.hasSuffix("Approve \(prompt)") == true)
        }

        var signed = host
        signed[flags] = SecCodeSignatureFlags.runtime.rawValue
        var worker = host
        worker[exe] = URL(fileURLWithPath: "/fixture/darwin-worker-test")
        for info in [nil, signed, worker, [:]] {
            var response = denied
            addHostSigningHint(to: &response) { info }
            precondition(NSDictionary(dictionary: denied).isEqual(to: response))
        }

        for restarting in [true, false] {
            var response = denied
            response["worker_restarting"] = restarting
            response["accessibility_trusted"] = true
            response["screen_recording_granted"] = !restarting
            addHostSigningHint(to: &response) { fatalError("Do not probe a granted or restarting worker") }
        }
    }
}
