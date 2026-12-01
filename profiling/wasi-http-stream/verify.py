"""Verify the preview-3 service with a split upload and a multi-chunk body."""

import http.client
import os
import re
import subprocess
import sys
import time
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryFile


def check_split_upload(port):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
        conn.putrequest("POST", "/echo")
        conn.putheader("Transfer-Encoding", "chunked")
        conn.endheaders()
        conn.send(b"2\r\n\x00\xff\r\n")
        response = conn.getresponse()
        assert response.status == 201
        # A whole-request buffer would time out here waiting for the next chunk.
        assert response.read(2) == bytes([255, 0])
        conn.send(b"2\r\n\x80A\r\n0\r\n\r\n")
        assert response.read() == bytes([127, 190])


def check_route(port, path, status, chunks):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
        conn.request("POST", path, body=iter(chunks), encode_chunked=True)
        response = conn.getresponse()
        assert response.status == status, (path, response.status)
        assert response.read() == bytes(255 - byte for chunk in chunks for byte in chunk)


def serving_port(host, log):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        # Keep the child's append position intact while reading its startup log.
        output = os.pread(log.fileno(), 16384, 0)
        match = re.search(rb"Serving HTTP on http://127\.0\.0\.1:(\d+)/", output)
        if match:
            return int(match.group(1))
        if host.poll() is not None:
            raise RuntimeError(output.decode(errors="replace"))
        time.sleep(0.05)
    raise TimeoutError("Wasmtime did not report a listening address within 10 seconds")


def main(component):
    args = ["wasmtime", "serve", "-W", "max-memory-size=8388608",
            "--addr", "127.0.0.1:0", str(component)]
    with TemporaryFile() as log, subprocess.Popen(args, stderr=log) as host:
        try:
            port = serving_port(host, log)
            check_split_upload(port)
            check_route(port, "/echo", 201, [])
            check_route(port, "/echo", 201, [bytes(range(256)) * 256] * 32)
            check_route(port, "/missing", 404, [])
        finally:
            host.terminate()
    print(f"Passed split upload, empty body, 2 MiB transform and routing ({component.stat().st_size} bytes)")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
