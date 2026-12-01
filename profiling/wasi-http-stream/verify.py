"""Verify the preview-3 service with a split upload and a multi-chunk body."""

import http.client
import socket
import subprocess
import sys
import time
from contextlib import closing
from pathlib import Path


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


def main(component):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    args = ["wasmtime", "serve", "-W", "max-memory-size=8388608",
            "--addr", f"127.0.0.1:{port}", str(component)]
    with subprocess.Popen(args) as host:
        try:
            for _ in range(100):
                if host.poll() is not None:
                    raise RuntimeError("Wasmtime exited before serving requests")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                        break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            check_split_upload(port)
            check_route(port, "/echo", 201, [])
            check_route(port, "/echo", 201, [bytes(range(256)) * 256] * 32)
            check_route(port, "/missing", 404, [])
        finally:
            host.terminate()
    print(f"Passed split upload, empty body, 2 MiB transform and routing ({component.stat().st_size} bytes)")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
