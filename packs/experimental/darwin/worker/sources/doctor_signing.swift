import Foundation
import Security

// darwin_worker.swift execs the compiled worker, so its direct parent is the
// PluginService launcher. Validate the live process before reading its signature.
private func workerParentSigningInfo() -> [String: Any]? {
    let pid = getppid()
    let attributes = [kSecGuestAttributePid: pid] as CFDictionary
    var code: SecCode?
    var origin: SecStaticCode?
    var info: CFDictionary?
    guard pid > 1,
          SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess, let code,
          SecCodeCheckValidity(code, .noNetworkAccess, nil) == errSecSuccess,
          SecCodeCopyStaticCode(code, [], &origin) == errSecSuccess, let origin,
          SecCodeCopySigningInformation(origin, [], &info) == errSecSuccess,
          getppid() == pid else { return nil }
    return info as? [String: Any]
}

func addHostSigningHint(to response: inout [String: Any],
                        parentSigningInfo: () -> [String: Any]? = workerParentSigningInfo) {
    guard response["worker_restarting"] as? Bool != true,
          response["accessibility_trusted"] as? Bool == false || response["screen_recording_granted"] as? Bool == false,
          let next = response["next_step"] as? String,
          let setup = response["setup_hint"] as? String,
          let info = parentSigningInfo(),
          let executable = info[kSecCodeInfoMainExecutable as String] as? URL,
          executable.lastPathComponent.lowercased() == "gents",
          let flags = info[kSecCodeInfoFlags as String] as? UInt32,
          SecCodeSignatureFlags(rawValue: flags).contains(.adhoc) else { return }

    response["host_signing"] = [
        "source": "worker_parent",
        "executable": executable.lastPathComponent,
        "ad_hoc": true,
    ] as [String: Any]
    response["next_step"] = "If the permission is already enabled, see setup_hint instead of repeating prompts. Otherwise: \(next)"
    response["setup_hint"] = "The gents process is ad hoc signed. Check the launching app (e.g. Terminal or Gents Desktop) in System Settings > Privacy & Security. "
        + "If access is already enabled, the grant may belong to a differently signed build. Use a consistently signed build or re-add the launching app, then relaunch it and retry op=doctor. "
        + "Otherwise: \(setup)"
}
