import gzip
import hashlib
import importlib.util
import json
import os
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen

spec = importlib.util.spec_from_file_location(
    "ingest_worker", Path(__file__).parents[1] / "ingest_worker.py"
)
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)

BODY = bytes(range(256)) * 4096  # 1 MiB that no single read covers
ROWS = json.dumps([{"n": n} for n in range(2000)]).encode()


class Origin(BaseHTTPRequestHandler):
    """A server that can cut a transfer short, once per path."""

    protocol_version = "HTTP/1.1"
    cut = set()
    seen = []

    def log_message(self, *args):
        pass

    def do_GET(self):  # noqa: N802
        Origin.seen.append((self.path, self.headers.get("range")))
        if self.path == "/rows.json":
            return self.send_body(ROWS, "application/json")
        if self.path == "/gzip":
            return self.send_body(gzip.compress(ROWS), "application/json", encoding="gzip")
        if self.path.startswith("/list"):
            page = int(self.path.partition("page=")[2] or 1)
            body = json.dumps([{"n": 2 * page - 1, "s": "é"}, {"n": 2 * page}]).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json; charset=utf-8")
            self.send_header("content-length", str(len(body)))
            if page < 3:
                self.send_header("link", f'</list?page={page + 1}>; rel="next", </list?page=3>; rel="last"')
            self.end_headers()
            return self.wfile.write(body)
        if self.path == "/paged-object":
            body = b'{"items": []}'
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.send_header("link", '</paged-object>; rel="next"')
            self.end_headers()
            return self.wfile.write(body)
        if self.path == "/limited":
            if self.path not in Origin.cut:
                Origin.cut.add(self.path)
                self.send_response(429)
                self.send_header("retry-after", "7")
                self.send_header("content-length", "0")
                return self.end_headers()
            return self.send_body(ROWS, "application/json")
        if self.path == "/forbidden":
            return self.send_body(b"no", "text/plain", status=403)
        if self.path == "/missing":
            return self.send_body(b"no", "text/plain", status=404)
        if self.path == "/hop":
            self.send_response(302)
            self.send_header("location", "/rows.json")
            self.send_header("content-length", "0")
            return self.end_headers()
        if self.path == "/loop":
            self.send_response(302)
            self.send_header("location", "/loop")
            self.send_header("content-length", "0")
            return self.end_headers()
        if self.path == "/to-internal":
            self.send_response(302)
            self.send_header("location", "http://10.0.0.1/secret")
            self.send_header("content-length", "0")
            return self.end_headers()
        if self.path in ("/cut-ranged", "/cut-unranged"):
            ranged = self.path == "/cut-ranged"
            start = 0
            given = self.headers.get("range")
            if ranged and given:
                start = int(given[len("bytes="):].rstrip("-"))
            first = self.path not in Origin.cut
            Origin.cut.add(self.path)
            self.send_response(206 if start else 200)
            self.send_header("content-type", "application/octet-stream")
            self.send_header("content-length", str(len(BODY) - start))
            if ranged:
                self.send_header("etag", '"v1"')
            if start:
                self.send_header("content-range", f"bytes {start}-{len(BODY) - 1}/{len(BODY)}")
            self.end_headers()
            if first:
                self.wfile.write(BODY[: len(BODY) // 2])
                self.wfile.flush()
                self.close_connection = True
                return self.connection.shutdown(2)
            return self.wfile.write(BODY[start:])
        self.send_body(b"", "text/plain", status=404)

    def send_body(self, body, kind, status=200, encoding=None):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        if encoding:
            self.send_header("content-encoding", encoding)
        self.end_headers()
        self.wfile.write(body)


class WorkerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.origin = ThreadingHTTPServer(("127.0.0.1", 0), Origin)
        threading.Thread(target=cls.origin.serve_forever, daemon=True).start()
        cls.port = cls.origin.server_address[1]

    @classmethod
    def tearDownClass(cls):
        cls.origin.shutdown()
        cls.origin.server_close()

    def setUp(self):
        Origin.cut = set()
        Origin.seen = []
        self.spool = tempfile.TemporaryDirectory()
        self.addCleanup(self.spool.cleanup)
        sleep = patch.object(worker.time, "sleep")
        sleep.start()
        self.addCleanup(sleep.stop)

    def url(self, path):
        return f"http://127.0.0.1:{self.port}{path}"

    def fetch(self, url, allowed=True, max_bytes=worker.DEFAULT_MAX_BYTES):
        fetch = worker.Fetch("t", url, max_bytes)
        hosts = {("127.0.0.1", self.port)} if allowed else set()
        worker.download(fetch, self.spool.name, hosts)
        return fetch.view()

    def test_a_download_lands_in_the_spool_named_by_its_hash(self):
        view = self.fetch(self.url("/rows.json"))
        self.assertEqual(view["state"], "done", view)
        file = view["file"]
        self.assertEqual(file["sha256"], hashlib.sha256(ROWS).hexdigest())
        self.assertEqual(file["name"], file["sha256"] + ".json")
        self.assertEqual(file["bytes"], len(ROWS))
        self.assertEqual(Path(file["path"]).read_bytes(), ROWS)
        self.assertEqual(os.listdir(self.spool.name), [file["name"]])

    def test_a_cut_transfer_resumes_where_the_server_honours_ranges(self):
        view = self.fetch(self.url("/cut-ranged"))
        self.assertEqual(view["state"], "done", view)
        self.assertEqual(view["file"]["sha256"], hashlib.sha256(BODY).hexdigest())
        self.assertEqual(
            Origin.seen, [("/cut-ranged", None), ("/cut-ranged", f"bytes={len(BODY) // 2}-")]
        )

    def test_a_cut_transfer_starts_over_where_the_server_has_no_ranges(self):
        view = self.fetch(self.url("/cut-unranged"))
        self.assertEqual(view["state"], "done", view)
        self.assertEqual(view["file"]["sha256"], hashlib.sha256(BODY).hexdigest())
        self.assertEqual(Origin.seen, [("/cut-unranged", None), ("/cut-unranged", None)])

    def test_a_gzip_answer_is_stored_decoded(self):
        view = self.fetch(self.url("/gzip"))
        self.assertEqual(view["state"], "done", view)
        self.assertEqual(Path(view["file"]["path"]).read_bytes(), ROWS)

    def test_redirects_are_followed_and_reported(self):
        view = self.fetch(self.url("/hop"))
        self.assertEqual(view["state"], "done", view)
        self.assertEqual(view["file"]["final_url"], self.url("/rows.json"))
        self.assertIn("redirected more than", self.fetch(self.url("/loop"))["error"])

    def test_failures_leave_nothing_in_the_spool(self):
        self.assertEqual(self.fetch(self.url("/missing"))["error"], "the server answered HTTP 404")
        over = self.fetch(self.url("/rows.json"), max_bytes=100)
        self.assertIn("larger than max_bytes (100)", over["error"])
        self.assertEqual(os.listdir(self.spool.name), [])

    def test_a_paged_list_is_fetched_to_its_last_page_as_one_row_per_line(self):
        view = self.fetch(self.url("/list"))
        self.assertEqual(view["state"], "done", view)
        file = view["file"]
        lines = Path(file["path"]).read_text(encoding="utf-8").splitlines()
        self.assertEqual([json.loads(line)["n"] for line in lines], [1, 2, 3, 4, 5, 6])
        self.assertEqual(json.loads(lines[0]), {"n": 1, "s": "é"})
        self.assertEqual((file["pages"], file["name"][-7:]), (3, ".ndjson"))
        self.assertEqual(file["sha256"], hashlib.sha256(Path(file["path"]).read_bytes()).hexdigest())
        self.assertEqual([path for path, _ in Origin.seen], ["/list", "/list?page=2", "/list?page=3"])
        self.assertNotIn("link", file)
        self.assertEqual(self.fetch(self.url("/rows.json"))["file"]["pages"], 1)
        self.assertIn("is not a JSON array", self.fetch(self.url("/paged-object"))["error"])
        self.assertIn("larger than max_bytes", self.fetch(self.url("/list"), max_bytes=30)["error"])
        self.assertEqual(sorted(os.listdir(self.spool.name)), sorted({file["name"], self.fetch(self.url("/rows.json"))["file"]["name"]}))

    def test_a_next_page_on_another_host_is_not_followed(self):
        meta = {"link": '<https://elsewhere.example/list?page=2>; rel="next"'}
        self.assertIsNone(worker.next_page(meta, "https://api.example/list"))
        meta = {"link": '</a?page=9>; rel="last", </a?page=2>; rel="prev next"'}
        self.assertEqual(worker.next_page(meta, "https://api.example/a"), "https://api.example/a?page=2")
        self.assertIsNone(worker.next_page({"link": None}, "https://api.example/a"))

    def test_a_rate_limit_is_waited_out_and_any_other_refusal_fails(self):
        view = self.fetch(self.url("/limited"))
        self.assertEqual(view["state"], "done", view)
        worker.time.sleep.assert_any_call(7)
        self.assertNotIn("waiting", view)
        self.assertEqual(self.fetch(self.url("/forbidden"))["error"], "the server answered HTTP 403")

    def test_operator_headers_go_only_to_their_host_over_https(self):
        held = worker.Worker(self.spool.name, set(), {"API.example.org": {"Authorization": "Bearer t"}})
        self.assertEqual(held.headers_for("https://api.example.org/x"), {"Authorization": "Bearer t"})
        self.assertEqual(held.headers_for("http://api.example.org/x"), {})
        self.assertEqual(held.headers_for("https://other.example.org/x"), {})

    def test_internal_addresses_are_refused_unless_allowed(self):
        refused = self.fetch(self.url("/rows.json"), allowed=False)
        self.assertEqual(refused["state"], "failed")
        self.assertIn("internal address 127.0.0.1", refused["error"])
        self.assertIn("internal address 10.0.0.1", self.fetch(self.url("/to-internal"))["error"])
        self.assertEqual(Origin.seen, [("/to-internal", None)])
        for address in ["10.1.2.3", "192.168.1.1", "169.254.169.254", "100.64.0.1", "::1",
                        "fd00::1", "::ffff:127.0.0.1", "0.0.0.0", "224.0.0.1"]:
            self.assertFalse(worker.public(address), address)
        for address in ["1.1.1.1", "2606:4700:4700::1111"]:
            self.assertTrue(worker.public(address), address)

    def test_urls_that_are_not_plain_http_are_refused(self):
        for url in ["ftp://example.org/a", "file:///etc/passwd", "https://u:p@example.org/",
                    "https:///nohost", "", "https://example.org:99999/"]:
            with self.assertRaises(worker.Refused, msg=url):
                worker.parse_url(url)


class ServiceTest(unittest.TestCase):
    def setUp(self):
        self.spool = tempfile.TemporaryDirectory()
        self.addCleanup(self.spool.cleanup)
        self.worker = worker.Worker(self.spool.name, set())
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), worker.handler_for(self.worker))
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"

    def call(self, method, path, body=None, token=None):
        request = Request(
            self.base + path,
            method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={"authorization": f"Bearer {token or self.worker.token}"},
        )
        try:
            with urlopen(request) as response:
                return response.status, json.load(response)
        except HTTPError as error:
            return error.code, json.load(error)

    def test_every_request_needs_the_token(self):
        self.assertEqual(self.call("POST", "/fetch", {"url": "https://example.org/"}, token="no")[0], 401)
        self.assertEqual(self.call("GET", "/fetch/abc", token="no")[0], 401)

    def test_a_refused_url_is_answered_at_once_and_a_started_fetch_can_be_waited_on(self):
        status, body = self.call("POST", "/fetch", {"url": "ftp://example.org/a"})
        self.assertEqual((status, body["error"]), (422, "url must be http or https"))
        self.assertEqual(self.call("GET", "/fetch/unknown")[0], 404)

        status, started = self.call("POST", "/fetch", {"url": "http://127.0.0.1:9/x"})
        self.assertEqual(status, 200)
        status, view = self.call("GET", f"/fetch/{started['id']}?wait=10")
        self.assertEqual(view["state"], "failed", view)
        self.assertIn("internal address", view["error"])


if __name__ == "__main__":
    unittest.main()
