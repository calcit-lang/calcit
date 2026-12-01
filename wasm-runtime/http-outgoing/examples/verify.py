"""Replay the bounded transport against a loopback upstream with real Wasmtime."""

import http.client
import os
import re
import subprocess
import tempfile
import threading
import time
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LIMIT = 4 * 1024 * 1024


class Upstream(BaseHTTPRequestHandler):
    def record_request(self):
        with self.server.lock:
            self.server.paths.append(self.path)

    def log_message(self, *args):
        pass

    def respond(self, body, declared_length=None):
        self.send_response(201)
        self.send_header("Content-Length", str(len(body) if declared_length is None else declared_length))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.record_request()
        try:
            if self.path == "/not-found":
                self.send_response(404)
                self.send_header("X-Route", "first")
                self.send_header("X-Route", "second")
                self.send_header("Content-Length", "7")
                self.end_headers()
                self.wfile.write(b"missing")
                return
            if self.path == "/slow":
                time.sleep(1.2)
            if self.path == "/drip":
                self.send_response(201)
                self.send_header("Content-Length", "7")
                self.end_headers()
                for _ in range(7):
                    self.wfile.write(b"x")
                    self.wfile.flush()
                    time.sleep(0.12)
                return
            if self.path == "/short":
                self.respond(b"x", declared_length=16)
                return
            self.respond({"/empty": b"", "/exact": b"x" * 16, "/big": b"x" * 17}.get(self.path, b"hello"))
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_POST(self):
        self.record_request()
        if self.path == "/early":
            self.send_response(413)
            self.send_header("Content-Length", "4")
            self.end_headers()
            self.wfile.write(b"full")
            self.wfile.flush()
            time.sleep(0.3)
            return
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = bytearray()
            while True:
                size = int(self.rfile.readline(), 16)
                if not size:
                    assert self.rfile.readline() == b"\r\n"
                    break
                data.extend(self.rfile.read(size))
                assert self.rfile.read(2) == b"\r\n"
        else:
            data = self.rfile.read(int(self.headers["Content-Length"]))
        self.respond(data)


def port_from_log(process, log):
    until = time.monotonic() + 10
    while time.monotonic() < until:
        output = os.pread(log.fileno(), 16384, 0)
        match = re.search(rb"Serving HTTP on http://127\.0\.0\.1:(\d+)/", output)
        if match:
            return int(match.group(1))
        if process.poll() is not None:
            raise RuntimeError(output.decode(errors="replace"))
        time.sleep(0.05)
    raise TimeoutError("Wasmtime did not report its listening port")


def run(upstream, output):
    subprocess.run(["cargo", "build", "--locked", "--release", "--lib", "--example", "loopback",
                    "--target", "wasm32-unknown-unknown", "--target-dir", str(output)], cwd=ROOT, check=True)
    build = output / "wasm32-unknown-unknown/release"
    client, transport, component = (output / name for name in ("client.wasm", "transport.wasm", "service.wasm"))
    for source, packaged in [(build / "examples/loopback.wasm", client), (build / "calcit_wasm_http_outgoing.wasm", transport)]:
        subprocess.run(["wasm-tools", "component", "new", source, "-o", packaged], check=True)
    subprocess.run(["wasm-tools", "compose", client, "-d", transport, "-o", component], check=True)
    full = (bytes(range(251)) * (LIMIT // 251 + 1))[:LIMIT]
    cases = [
        ("/get", 201, b"hello"), ("/post", 201, bytes([0, 255, 128, 65])),
        ("/not-found", 404, b"missing"), ("/zero-limit", 502, b"response-too-large"),
        ("/absolute-url", 502, b"invalid-target"), ("/network-path", 502, b"invalid-target"),
        ("/early", 413, b"full"), ("/empty", 201, b""), ("/exact", 201, b"x" * 16), ("/full", 201, full),
        ("/over", 502, b"request-too-large"), ("/big", 502, b"response-too-large"),
        ("/bad-limit", 502, b"invalid-limit"), ("/zero-time", 502, b"invalid-limit"),
        ("/short", 502, b"transport"), ("/slow", 502, b"deadline"),
        ("/drip", 502, b"deadline"), ("/get", 201, b"hello"),
    ]
    verify_requests(component, [], [("/get", 502, b"denied")])
    verify_requests(component, ["--env", "CALCIT_HTTP_UPSTREAM=https://user@invalid"], [("/get", 502, b"invalid-target")])
    with upstream.lock:
        assert not upstream.paths, upstream.paths
    verify_requests(component, ["--env", f"CALCIT_HTTP_UPSTREAM=http://127.0.0.1:{upstream.server_port}"], cases)
    with upstream.lock:
        assert set(upstream.paths).isdisjoint({"/over", "/bad-limit", "/zero-time"}), upstream.paths
    for entry, needs_upstream in [("http", True), ("health", False)]:
        dest = output / entry
        subprocess.run([os.environ.get("CALCIT_BIN", "calcit"), "wasi", "--entry", entry, "--world", "http",
                        "--emit-path", dest], cwd=ROOT / "examples/calcit", check=True)
        service = dest / "program.wasm"
        wit = subprocess.check_output(["wasm-tools", "component", "wit", service], text=True)
        assert ("import wasi:http/outgoing-handler@0.2.12" in wit) == needs_upstream, wit
        assert "import calcit:http/upstream" not in wit, wit
        if needs_upstream:
            config = ["--env", f"CALCIT_HTTP_UPSTREAM=http://127.0.0.1:{upstream.server_port}"]
            verify_requests(service, config, [("/get", 200, b"hello"), ("/post", 200, bytes([0, 255, 128, 65])),
                                              ("/slow", 502, b"deadline"), ("/get", 200, b"hello")], binary_post=True)
        else:
            assert "import wasi:cli/environment" not in wit, wit
            verify_requests(service, [], [("/health", 200, b"healthy")])
    print(f"Passed {len(cases)} outbound transport cases and two deployment configuration checks; direct CLI services passed GET, binary POST, timeout, recovery, and inbound-only import checks")


def verify_requests(component, configuration, cases, binary_post=False):
    with tempfile.TemporaryFile() as log, subprocess.Popen(
        ["wasmtime", "serve", "-Scli=y", *configuration, "--max-instance-reuse-count", "16", "--addr", "127.0.0.1:0", str(component)],
        stderr=log,
    ) as server:
        try:
            port = port_from_log(server, log)
            for path, status, expected in cases:
                with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
                    if binary_post and path == "/post":
                        conn.request("POST", path, body=bytes([0, 255, 128, 65]), headers={"Content-Type": "application/octet-stream"})
                    else:
                        conn.request("GET", path)
                    response = conn.getresponse()
                    actual = response.read()
                    assert (response.status, len(actual)) == (status, len(expected)), (path, response.status, len(actual))
                    assert actual == expected, path
                    if path == "/not-found":
                        assert response.headers.get_all("X-Route") == ["first", "second"]
        finally:
            server.terminate()



if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Upstream) as upstream, tempfile.TemporaryDirectory() as work:
        upstream.lock = threading.Lock()
        upstream.paths = []
        thread = threading.Thread(target=upstream.serve_forever)
        thread.start()
        try:
            run(upstream, Path(work))
        finally:
            upstream.shutdown()
            thread.join()
