"""The ingest pack's download worker.

A pack service: the runtime starts it, reads one JSON readiness line from
stdout and hands that object to the `ingest_fetch` plugin as `service`. The
plugin then asks over loopback HTTP for a URL to be downloaded into the spool
folder; the body never passes through the plugin, so its size is bounded only
by `max_bytes` and the disk.

Standard library only: the worker runs wherever `python3` does.

    POST /fetch            {"url": ..., "max_bytes": ...}  ->  {"id": ...}
    GET  /fetch/<id>?wait=<seconds>                        ->  the fetch's state

Every request carries `Authorization: Bearer <token>` with the token of the
readiness line. The worker opens no connection to an address that is not
public unless that host and port were named with `--allow-host`. It sends no
credentials but the headers the operator set for a host in `GENTS_INGEST_HEADERS`.
"""

import argparse
import hashlib
import http.client
import ipaddress
import json
import os
import secrets
import socket
import ssl
import sys
import threading
import time
import urllib.parse
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

USER_AGENT = "gents-ingest/0.1"
MAX_REDIRECTS = 5
MAX_ATTEMPTS = 4
IDLE_TIMEOUT_SECS = 30
CONNECT_TIMEOUT_SECS = 10
READ_BYTES = 256 * 1024
DEFAULT_MAX_BYTES = 2 * 1024 * 1024 * 1024
MAX_LIVE_FETCHES = 4
MAX_WAIT_SECS = 15
KEPT_FETCHES = 256
MAX_URL_CHARS = 2048
MAX_REQUEST_BYTES = 64 * 1024
MAX_PAGES = 20000
MAX_RATE_LIMIT_WAIT_SECS = 3700

EXTENSIONS = {
    "application/json": ".json",
    "application/x-ndjson": ".ndjson",
    "application/jsonl": ".ndjson",
    "application/x-jsonlines": ".ndjson",
    "text/csv": ".csv",
    "text/tab-separated-values": ".tsv",
    "text/plain": ".txt",
    "text/html": ".html",
    "application/xml": ".xml",
    "text/xml": ".xml",
    "application/pdf": ".pdf",
    "application/zip": ".zip",
    "application/gzip": ".gz",
}
URL_EXTENSIONS = {".json", ".ndjson", ".jsonl", ".csv", ".tsv", ".txt", ".xml", ".pdf", ".zip", ".gz"}


class Refused(Exception):
    """The fetch was not attempted or cannot succeed by trying again."""


class Interrupted(Exception):
    """The transfer broke off and may be resumed."""


def parse_url(url):
    if not isinstance(url, str) or not url:
        raise Refused("url must be a non-empty string")
    if len(url) > MAX_URL_CHARS:
        raise Refused(f"url is longer than {MAX_URL_CHARS} characters")
    try:
        parts = urllib.parse.urlsplit(url)
        port = parts.port
    except ValueError as error:
        raise Refused(f"url is not a URL: {error}") from None
    if parts.scheme not in ("http", "https"):
        raise Refused("url must be http or https")
    if parts.username is not None or parts.password is not None:
        raise Refused("url must not carry credentials")
    if not parts.hostname:
        raise Refused("url names no host")
    return parts, port or (443 if parts.scheme == "https" else 80)


def public(address):
    ip = ipaddress.ip_address(address)
    if ip.version == 6 and ip.ipv4_mapped is not None:
        ip = ip.ipv4_mapped
    return ip.is_global and not ip.is_multicast


def checked_addresses(host, port, allowed):
    """The addresses `host` resolves to, all of them public or the host allowed.

    The caller connects to one of exactly these, so a second lookup cannot
    swap in an internal address after the check.
    """
    try:
        found = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
    except OSError:
        raise Interrupted(f"{host} did not resolve") from None
    addresses = list(dict.fromkeys(info[4][0] for info in found))
    if not addresses:
        raise Interrupted(f"{host} did not resolve")
    if (host.lower(), port) in allowed:
        return addresses
    for address in addresses:
        if not public(address):
            raise Refused(
                f"{host} resolves to the internal address {address}; the worker reaches public "
                f"addresses only, unless the operator starts it with --allow-host {host}:{port}"
            )
    return addresses


class PinnedConnection(http.client.HTTPConnection):
    """A connection to one already-checked address, whatever the host says."""

    def __init__(self, host, port, address, tls):
        super().__init__(host, port, timeout=IDLE_TIMEOUT_SECS)
        self.address = address
        self.tls = tls

    def connect(self):
        self.sock = socket.create_connection((self.address, self.port), CONNECT_TIMEOUT_SECS)
        self.sock.settimeout(IDLE_TIMEOUT_SECS)
        if self.tls is not None:
            self.sock = self.tls.wrap_socket(self.sock, server_hostname=self.host)


def open_response(url, headers, allowed):
    """Follows redirects, checking every hop; returns (connection, response, final url)."""
    for _ in range(MAX_REDIRECTS + 1):
        parts, port = parse_url(url)
        addresses = checked_addresses(parts.hostname, port, allowed)
        tls = ssl.create_default_context() if parts.scheme == "https" else None
        connection = PinnedConnection(parts.hostname, port, addresses[0], tls)
        target = parts.path or "/"
        if parts.query:
            target += "?" + parts.query
        try:
            connection.request("GET", target, headers=headers)
            response = connection.getresponse()
        except ssl.SSLCertVerificationError as error:
            connection.close()
            raise Refused(f"{parts.hostname} failed TLS verification: {error.verify_message}") from None
        except (OSError, http.client.HTTPException) as error:
            connection.close()
            raise Interrupted(f"{parts.hostname} could not be reached: {error}") from None
        if response.status in (301, 302, 303, 307, 308):
            location = response.getheader("location")
            connection.close()
            if not location:
                raise Refused(f"the server answered HTTP {response.status} without a location")
            url = urllib.parse.urljoin(url, location)
            continue
        return connection, response, url
    raise Refused(f"the server redirected more than {MAX_REDIRECTS} times")


def extension(content_type, url):
    kind = (content_type or "").split(";")[0].strip().lower()
    if kind in EXTENSIONS:
        return EXTENSIONS[kind]
    suffix = os.path.splitext(urllib.parse.urlsplit(url).path)[1].lower()
    return suffix if suffix in URL_EXTENSIONS else ".bin"


class Fetch:
    def __init__(self, fetch_id, url, max_bytes):
        self.id = fetch_id
        self.url = url
        self.max_bytes = max_bytes
        self.changed = threading.Condition()
        self.state = "fetching"
        self.bytes = 0
        self.expected = None
        self.error = None
        self.file = None
        self.pages = None
        self.waiting = None

    def progress(self, written, expected, pages=None):
        with self.changed:
            self.bytes = written
            self.expected = expected
            if pages is not None:
                self.pages = pages

    def pause(self, why, seconds):
        with self.changed:
            self.waiting = None if why is None else {
                "why": why,
                "until": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + seconds)),
            }

    def view(self):
        with self.changed:
            view = {"id": self.id, "state": self.state, "url": self.url, "bytes": self.bytes}
            if self.pages is not None:
                view["pages"] = self.pages
            if self.waiting is not None and self.state == "fetching":
                view["waiting"] = self.waiting
            if self.expected is not None:
                view["expected_bytes"] = self.expected
            if self.error is not None:
                view["error"] = self.error
            if self.file is not None:
                view["file"] = self.file
            return view

    def wait(self, seconds):
        with self.changed:
            self.changed.wait_for(lambda: self.state != "fetching", timeout=seconds)

    def finish(self, state, **fields):
        with self.changed:
            self.state = state
            for name, value in fields.items():
                setattr(self, name, value)
            self.changed.notify_all()


def rate_limit_wait(response):
    """Seconds a 403 or 429 asks the client to stay away, or None when it is not a rate limit."""
    retry_after = response.getheader("retry-after") or ""
    if retry_after.isdigit():
        return int(retry_after)
    if response.getheader("x-ratelimit-remaining") == "0":
        reset = response.getheader("x-ratelimit-reset") or ""
        if reset.isdigit():
            return max(1, int(reset) - int(time.time()) + 2)
    return None


def transfer(fetch, url, out, budget, allowed, headers_for):
    """Writes one URL's body into `out`, resuming a broken transfer where the server lets it.

    Returns the response's metadata and the body's size and hash. `budget` is
    the most bytes this body may hold.
    """
    digest = hashlib.sha256()
    written = 0
    validator = None
    base = fetch.bytes
    start = out.tell()
    attempt = 0
    while True:
        if attempt >= MAX_ATTEMPTS:
            raise Refused(f"{last}; gave up after {MAX_ATTEMPTS} attempts")
        headers = {"User-Agent": USER_AGENT, "Accept": "*/*", "Accept-Encoding": "identity"}
        headers.update(headers_for(url))
        if written and validator:
            headers["Range"] = f"bytes={written}-"
            headers["If-Range"] = validator
        try:
            connection, response, final_url = open_response(url, headers, allowed)
        except Interrupted as error:
            last = str(error)
            time.sleep(min(2**attempt, 8))
            attempt += 1
            continue
        try:
            resumed = response.status == 206 and written and (
                response.getheader("content-range") or ""
            ).startswith(f"bytes {written}-")
            if resumed:
                pass
            elif response.status in (206, 416) and written:
                # The server cannot continue from here: start over, without a range.
                validator = None
                last = f"the server could not resume at byte {written}"
                attempt += 1
                continue
            elif response.status in (403, 429) and rate_limit_wait(response) is not None:
                wait = rate_limit_wait(response)
                if wait > MAX_RATE_LIMIT_WAIT_SECS:
                    raise Refused(
                        f"the server's rate limit asks for a {wait} s wait, longer than the worker waits"
                    )
                fetch.pause(f"rate limited by {urllib.parse.urlsplit(url).hostname}", wait)
                time.sleep(wait)
                fetch.pause(None, 0)
                continue
            elif 200 <= response.status < 300:
                out.seek(start)
                out.truncate()
                digest = hashlib.sha256()
                written = 0
            else:
                raise Refused(f"the server answered HTTP {response.status}")
            encoding = (response.getheader("content-encoding") or "identity").lower()
            if encoding not in ("identity", "gzip", "x-gzip"):
                raise Refused(f"the server answered with content-encoding {encoding}")
            inflate = zlib.decompressobj(16 + zlib.MAX_WBITS) if "gzip" in encoding else None
            validator = None if inflate else (
                response.getheader("etag") or response.getheader("last-modified")
            )
            if validator and validator.startswith("W/"):
                validator = None
            length = response.getheader("content-length")
            expected = written + int(length) if length and length.isdigit() and not inflate else None
            meta = {
                "final_url": final_url,
                "http_status": 200,
                "content_type": response.getheader("content-type"),
                "etag": response.getheader("etag"),
                "last_modified": response.getheader("last-modified"),
                "link": response.getheader("link"),
            }
            try:
                while True:
                    chunk = response.read(READ_BYTES)
                    if not chunk:
                        break
                    if inflate:
                        chunk = inflate.decompress(chunk)
                    written += len(chunk)
                    if written > budget:
                        raise Refused(
                            f"the body is larger than max_bytes ({fetch.max_bytes}); "
                            "ask for it again with a larger max_bytes"
                        )
                    digest.update(chunk)
                    out.write(chunk)
                    fetch.progress(base + written, None if expected is None else base + expected)
            except (OSError, http.client.HTTPException, zlib.error) as error:
                last = f"the transfer was cut off after {written} bytes: {error}"
                time.sleep(min(2**attempt, 8))
                attempt += 1
                continue
            if expected is not None and written != expected:
                last = f"the transfer ended at {written} of {expected} bytes"
                time.sleep(min(2**attempt, 8))
                attempt += 1
                continue
            return meta, written, digest
        finally:
            connection.close()


def next_page(meta, url):
    """The `rel="next"` target of a Link header (RFC 8288), when it stays on the same host."""
    for part in (meta.get("link") or "").split(","):
        target, _, params = part.partition(";")
        relations = [p.split("=", 1)[1].strip().strip('"') for p in params.split(";") if "=" in p and p.split("=", 1)[0].strip() == "rel"]
        if any("next" in relation.split() for relation in relations):
            target = urllib.parse.urljoin(url, target.strip().strip("<>"))
            here, there = urllib.parse.urlsplit(url), urllib.parse.urlsplit(target)
            if (here.scheme, here.netloc) == (there.scheme, there.netloc):
                return target
    return None


def is_json(meta):
    kind = (meta.get("content_type") or "").split(";")[0].strip().lower()
    return kind == "application/json" or kind.endswith("+json")


def download(fetch, spool, allowed, headers_for=lambda url: {}):
    """Streams the URL into the spool.

    A JSON answer that names a next page (`Link: <...>; rel="next"`) is one page
    of a list: every page is fetched and the rows of all of them are written,
    one per line, as a single NDJSON file, so a paged API yields its whole list.
    """
    part = os.path.join(spool, f".part-{fetch.id}")
    page = os.path.join(spool, f".page-{fetch.id}")
    try:
        with open(part, "wb") as out:
            meta, written, digest = transfer(fetch, fetch.url, out, fetch.max_bytes, allowed, headers_for)
            out.flush()
            os.fsync(out.fileno())
        pages = 1
        following = next_page(meta, meta["final_url"]) if is_json(meta) else None
        if following:
            digest = hashlib.sha256()
            written = 0
            source = part
            with open(os.path.join(spool, f".rows-{fetch.id}"), "wb") as rows:
                while True:
                    with open(source, "rb") as body:
                        try:
                            items = json.load(body)
                        except ValueError:
                            raise Refused(f"page {pages} of the list is not valid JSON") from None
                    if not isinstance(items, list):
                        raise Refused(f"page {pages} of the list is not a JSON array")
                    for item in items:
                        line = json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
                        written += len(line)
                        if written > fetch.max_bytes:
                            raise Refused(
                                f"the list is larger than max_bytes ({fetch.max_bytes}); "
                                "ask for it again with a larger max_bytes"
                            )
                        digest.update(line)
                        rows.write(line)
                    fetch.progress(written, None, pages)
                    if not following:
                        break
                    if pages >= MAX_PAGES:
                        raise Refused(f"the list runs past {MAX_PAGES} pages")
                    with open(page, "wb") as out:
                        with fetch.changed:
                            fetch.bytes = written
                        page_meta, _, _ = transfer(
                            fetch, following, out, fetch.max_bytes, allowed, headers_for
                        )
                    following = next_page(page_meta, page_meta["final_url"])
                    source = page
                    pages += 1
                rows.flush()
                os.fsync(rows.fileno())
            os.replace(rows.name, part)
            meta["content_type"] = "application/x-ndjson"
        meta.pop("link", None)
        sha256 = digest.hexdigest()
        name = sha256 + extension(meta["content_type"], meta["final_url"])
        os.replace(part, os.path.join(spool, name))
        fetch.finish(
            "done",
            bytes=written,
            file={
                "name": name,
                "path": os.path.join(spool, name),
                "bytes": written,
                "sha256": sha256,
                "pages": pages,
                "fetched_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                **meta,
            },
        )
    except Refused as error:
        fetch.finish("failed", error=str(error))
    except Exception as error:  # noqa: BLE001 - a fetch never takes the worker down
        fetch.finish("failed", error=f"the worker failed: {error!r}")
    finally:
        for leftover in (part, page, os.path.join(spool, f".rows-{fetch.id}")):
            try:
                os.unlink(leftover)
            except FileNotFoundError:
                pass


class Worker:
    def __init__(self, spool, allowed, headers=None):
        self.spool = spool
        self.allowed = allowed
        self.headers = {host.lower(): dict(values) for host, values in (headers or {}).items()}
        self.token = secrets.token_hex(32)
        self.lock = threading.Lock()
        self.fetches = {}

    def start(self, url, max_bytes):
        parse_url(url)
        if not isinstance(max_bytes, int) or isinstance(max_bytes, bool) or max_bytes < 1:
            raise Refused("max_bytes must be a positive integer")
        with self.lock:
            live = [f for f in self.fetches.values() if f.state == "fetching"]
            for fetch in live:
                if fetch.url == url:
                    return fetch
            if len(live) >= MAX_LIVE_FETCHES:
                raise Refused(
                    f"{MAX_LIVE_FETCHES} downloads are already running; wait for one to finish"
                )
            for old in list(self.fetches)[: max(0, len(self.fetches) - KEPT_FETCHES + 1)]:
                if self.fetches[old].state != "fetching":
                    del self.fetches[old]
            fetch = Fetch(secrets.token_hex(8), url, max_bytes)
            self.fetches[fetch.id] = fetch
        threading.Thread(
            target=download, args=(fetch, self.spool, self.allowed, self.headers_for), daemon=True
        ).start()
        return fetch

    def headers_for(self, url):
        """The operator's headers for this URL's host, sent over HTTPS only."""
        parts = urllib.parse.urlsplit(url)
        return self.headers.get((parts.hostname or "").lower(), {}) if parts.scheme == "https" else {}

    def find(self, fetch_id):
        with self.lock:
            return self.fetches.get(fetch_id)


def handler_for(worker):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format, *args):  # noqa: A002 - the base class's name
            sys.stderr.write("%s %s\n" % (self.address_string(), format % args))

        def answer(self, status, body):
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def authorized(self):
            given = self.headers.get("authorization", "")
            if secrets.compare_digest(given, f"Bearer {worker.token}"):
                return True
            self.answer(401, {"error": "missing or wrong bearer token"})
            return False

        def do_POST(self):  # noqa: N802 - the base class's name
            if not self.authorized():
                return
            if self.path != "/fetch":
                return self.answer(404, {"error": "unknown path"})
            length = self.headers.get("content-length", "")
            if not length.isdigit() or int(length) > MAX_REQUEST_BYTES:
                return self.answer(400, {"error": "the request needs a small JSON body"})
            try:
                body = json.loads(self.rfile.read(int(length)))
                if not isinstance(body, dict):
                    raise ValueError
            except ValueError:
                return self.answer(400, {"error": "the request body is not a JSON object"})
            try:
                fetch = worker.start(body.get("url"), body.get("max_bytes", DEFAULT_MAX_BYTES))
            except Refused as error:
                return self.answer(422, {"error": str(error)})
            self.answer(200, fetch.view())

        def do_GET(self):  # noqa: N802 - the base class's name
            if not self.authorized():
                return
            parts = urllib.parse.urlsplit(self.path)
            if not parts.path.startswith("/fetch/"):
                return self.answer(404, {"error": "unknown path"})
            fetch = worker.find(parts.path[len("/fetch/"):])
            if fetch is None:
                return self.answer(404, {"error": "no such fetch; the worker may have restarted"})
            wait = urllib.parse.parse_qs(parts.query).get("wait", ["0"])[0]
            if wait.isdigit() and int(wait):
                fetch.wait(min(int(wait), MAX_WAIT_SECS))
            self.answer(200, fetch.view())

    return Handler


def allowed_hosts(entries):
    allowed = set()
    for entry in entries:
        host, _, port = entry.rpartition(":")
        if not host or not port.isdigit():
            raise SystemExit(f"--allow-host takes host:port, not {entry!r}")
        allowed.add((host.lower(), int(port)))
    return allowed


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--spool",
        default=os.environ.get("GENTS_INGEST_DIR") or os.path.expanduser("~/gents-ingest"),
        help="folder downloads are written to; defaults to $GENTS_INGEST_DIR, then ~/gents-ingest",
    )
    parser.add_argument("--port", type=int, default=0, help="loopback port; 0 picks a free one")
    parser.add_argument(
        "--allow-host",
        action="append",
        default=[],
        metavar="HOST:PORT",
        help="also reach this host and port when it is not a public address",
    )
    args = parser.parse_args(argv)
    spool = os.path.realpath(args.spool)
    os.makedirs(spool, exist_ok=True)
    for name in os.listdir(spool):
        if name.startswith((".part-", ".page-", ".rows-")):
            os.unlink(os.path.join(spool, name))
    try:
        headers = json.loads(os.environ.get("GENTS_INGEST_HEADERS") or "{}")
        if not isinstance(headers, dict) or not all(isinstance(v, dict) for v in headers.values()):
            raise ValueError
    except ValueError:
        raise SystemExit('GENTS_INGEST_HEADERS must be JSON like {"api.example.org": {"Authorization": "Bearer ..."}}')
    worker = Worker(spool, allowed_hosts(args.allow_host), headers)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), handler_for(worker))
    server.daemon_threads = True
    ready = {
        "endpoint": f"http://127.0.0.1:{server.server_address[1]}",
        "token": worker.token,
        "spool": spool,
    }
    sys.stdout.write(json.dumps(ready) + "\n")
    sys.stdout.flush()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
