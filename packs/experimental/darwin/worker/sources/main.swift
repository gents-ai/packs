import AppKit
import CoreGraphics
import Darwin
import Foundation

func writeResponse(fd: Int32, status: Int, body: [String: Any]) {
    let reason: String = {
        switch status {
        case 200: return "OK"
        case 400: return "Bad Request"
        case 401: return "Unauthorized"
        case 403: return "Forbidden"
        case 404: return "Not Found"
        case 409: return "Conflict"
        case 413: return "Payload Too Large"
        case 503: return "Service Unavailable"
        default: return "Internal Server Error"
        }
    }()
    let jsonData = (try? JSONSerialization.data(withJSONObject: body, options: [])) ?? Data("{}".utf8)
    let header = "HTTP/1.1 \(status) \(reason)\r\nContent-Type: application/json\r\nContent-Length: \(jsonData.count)\r\nConnection: close\r\n\r\n"
    var payload = Data(header.utf8)
    payload.append(jsonData)
    payload.withUnsafeBytes { raw in
        guard let base = raw.baseAddress else { return }
        var sent = 0
        while sent < payload.count {
            let n = Darwin.write(fd, base.advanced(by: sent), payload.count - sent)
            if n < 0 {
                if errno == EINTR { continue }
                break
            }
            if n == 0 { break }
            sent += n
        }
    }
}

enum ReadError: Error {
    case malformed
    case tooLarge
}

func readRequest(fd: Int32) -> Result<(method: String, path: String, headers: [String: String], body: Data), ReadError> {
    var buffer = Data()
    var chunk = [UInt8](repeating: 0, count: 8192)
    let maxBytes = 4 * 1024 * 1024
    var headerEndIndex: Int?
    var contentLength = 0

    while true {
        let n = Darwin.read(fd, &chunk, chunk.count)
        if n < 0 {
            if errno == EINTR { continue }
            break
        }
        if n == 0 { break }
        if buffer.count + n > maxBytes {
            return .failure(.tooLarge)
        }
        buffer.append(chunk, count: n)
        if headerEndIndex == nil, let range = buffer.range(of: Data("\r\n\r\n".utf8)) {
            headerEndIndex = range.upperBound
            let headerStr = String(data: buffer.subdata(in: 0..<range.lowerBound), encoding: .utf8) ?? ""
            for line in headerStr.split(separator: "\r\n").dropFirst() {
                if let colon = line.firstIndex(of: ":") {
                    let k = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
                    let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                    if k == "content-length" {
                        guard let len = Int(v), len >= 0 else {
                            return .failure(.malformed)
                        }
                        if len > maxBytes {
                            return .failure(.tooLarge)
                        }
                        contentLength = len
                    }
                }
            }
        }
        if let end = headerEndIndex {
            let (totalNeeded, overflow) = end.addingReportingOverflow(contentLength)
            if overflow || totalNeeded > maxBytes {
                return .failure(.tooLarge)
            }
            if buffer.count >= totalNeeded {
                break
            }
        }
    }

    guard let end = headerEndIndex else { return .failure(.malformed) }
    let headerData = buffer.subdata(in: 0..<(end - 4))
    guard let headerText = String(data: headerData, encoding: .utf8) else { return .failure(.malformed) }
    let lines = headerText.components(separatedBy: "\r\n")
    guard let reqLine = lines.first else { return .failure(.malformed) }
    let parts = reqLine.split(separator: " ")
    guard parts.count >= 2 else { return .failure(.malformed) }
    var headers: [String: String] = [:]
    for line in lines.dropFirst() {
        if let colon = line.firstIndex(of: ":") {
            let k = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
            let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            headers[k] = v
        }
    }
    let bodyEnd = end + contentLength
    guard bodyEnd <= buffer.count else { return .failure(.malformed) }
    let body = buffer.subdata(in: end..<bodyEnd)
    return .success((String(parts[0]), String(parts[1]), headers, body))
}

func handleClient(clientFd: Int32, token: String, engine: DesktopEngine, fake: Bool) {
    defer { Darwin.close(clientFd) }
    var tv = timeval(tv_sec: 15, tv_usec: 0)
    setsockopt(clientFd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
    setsockopt(clientFd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

    let req: (method: String, path: String, headers: [String: String], body: Data)
    switch readRequest(fd: clientFd) {
    case .success(let parsed):
        req = parsed
    case .failure(.tooLarge):
        writeResponse(fd: clientFd, status: 413, body: ["error": "request body exceeds 4 MiB limit"])
        return
    case .failure(.malformed):
        writeResponse(fd: clientFd, status: 400, body: ["error": "malformed HTTP request"])
        return
    }

    if req.method == "GET" && req.path == "/health" {
        writeResponse(fd: clientFd, status: 200, body: ["status": "ready", "platform": "macos", "fake": fake])
        return
    }
    let expectedAuth = "Bearer \(token)"
    guard let provided = req.headers["authorization"], constantTimeEquals(provided, expectedAuth) else {
        writeResponse(fd: clientFd, status: 401, body: ["error": "unauthorized"])
        return
    }
    let params: [String: Any]
    if req.body.isEmpty {
        params = [:]
    } else if let obj = (try? JSONSerialization.jsonObject(with: req.body, options: [])) as? [String: Any] {
        params = obj
    } else {
        writeResponse(fd: clientFd, status: 400, body: ["error": "request body must be JSON object"])
        return
    }

    let (status, body): (Int, [String: Any])
    switch (req.method, req.path) {
    case ("POST", "/doctor"):
        (status, body) = (200, engine.doctor(params: params))
    case ("POST", "/apps"):
        (status, body) = (200, engine.apps())
    case ("POST", "/observe"):
        (status, body) = engine.observe(params: params)
    case ("POST", "/inspect_elements"):
        (status, body) = engine.inspectElements(params: params)
    case ("POST", "/act"):
        (status, body) = engine.act(params: params)
    case ("POST", "/stop"):
        (status, body) = (200, engine.stop())
    case ("POST", "/restart"):
        (status, body) = (200, ["restarting": true, "worker_restarting": true, "pid": Int(getpid())])
    default:
        (status, body) = (404, ["error": "unknown route \(req.method) \(req.path)"])
    }
    writeResponse(fd: clientFd, status: status, body: body)
    if (body["worker_restarting"] as? Bool) == true {
        DispatchQueue.global().asyncAfter(deadline: .now() + .milliseconds(50)) {
            logErr("exiting cleanly to pick up fresh macOS TCC permissions")
            exit(0)
        }
    }
}

func startServer(cfg: Config) {
    signal(SIGPIPE, SIG_IGN)
    if !cfg.fake {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
    }
    let token = randomHexToken(byteCount: 32)
    let engine = DesktopEngine(fake: cfg.fake)

    let serverFd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
    guard serverFd >= 0 else {
        logErr("socket() failed")
        exit(1)
    }
    var reuse: Int32 = 1
    setsockopt(serverFd, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))

    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = cfg.port.bigEndian
    addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

    let bindResult = withUnsafePointer(to: &addr) { ptr in
        ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
            Darwin.bind(serverFd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
        }
    }
    guard bindResult == 0 else {
        logErr("bind(127.0.0.1:\(cfg.port)) failed: errno=\(errno)")
        exit(1)
    }
    guard Darwin.listen(serverFd, 16) == 0 else {
        logErr("listen() failed")
        exit(1)
    }

    // PluginService contract: first stdout line is the JSON connection descriptor.
    let announce: [String: Any] = [
        "endpoint": "http://127.0.0.1:\(cfg.port)",
        "token": token,
        "platform": "macos",
        "fake": cfg.fake,
        "capabilities": ["doctor", "apps", "observe", "inspect_elements", "background", "drive", "open", "stop", "ocr_targets", "ocr_click", "el_select", "type_methods"],
    ]
    if let data = try? JSONSerialization.data(withJSONObject: announce, options: []),
       let line = String(data: data, encoding: .utf8) {
        print(line)
        fflush(stdout)
    }

    // Run accept loop on a background queue and keep RunLoop.main alive so
    // AppKit (NSWorkspace, NSScreen) and ScreenCaptureKit stay fresh and deadlock-free.
    let acceptQueue = DispatchQueue(label: "gents.darwin.accept")
    let requestQueue = DispatchQueue(label: "gents.darwin.requests", attributes: .concurrent)
    acceptQueue.async {
        while true {
            var clientAddr = sockaddr_in()
            var clientLen = socklen_t(MemoryLayout<sockaddr_in>.size)
            let clientFd = withUnsafeMutablePointer(to: &clientAddr) { ptr in
                ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                    Darwin.accept(serverFd, sockPtr, &clientLen)
                }
            }
            if clientFd < 0 { continue }
            requestQueue.async {
                handleClient(clientFd: clientFd, token: token, engine: engine, fake: cfg.fake)
            }
        }
    }
    RunLoop.main.run()
}

let cfg = parseArgs()
if cfg.checkScreenRecording {
    exit(CGPreflightScreenCaptureAccess() ? 0 : 1)
}
startServer(cfg: cfg)
