"""Opt-in Linux viewer check with a real WebKit network process."""

import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest


@pytest.mark.skipif(
    os.environ.get("GHOSTHUB_TEST_WEBKIT") != "1",
    reason="requires a Linux display and the WebKitGTK 4.1 runtime",
)
def test_ssh_viewer_limits_session_requests_to_one_port(tmp_path: Path) -> None:
    viewer = Path(__file__).resolve().parents[2] / "rust/ui/src/t3_linux.py"
    complete = threading.Event()
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append((self.server.server_port, self.path, self.headers.get("Cookie")))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            if self.path == "/thread":
                self.wfile.write(page)
            elif self.path == "/done":
                complete.set()

    with (
        ThreadingHTTPServer(("127.0.0.1", 0), Handler) as origin,
        ThreadingHTTPServer(("127.0.0.1", 0), Handler) as other,
    ):
        page = f"""<script>
        const other = "127.0.0.1:{other.server_port}";
        Promise.allSettled([
            fetch("http://" + other + "/fetch", {{mode: "no-cors", credentials: "include"}}),
            new Promise(done => {{
                const image = new Image();
                image.onload = image.onerror = done;
                image.src = "http://" + other + "/image";
            }}),
            new Promise(done => {{
                const socket = new WebSocket("ws://" + other + "/socket");
                socket.onerror = socket.onopen = socket.onclose = done;
            }}),
        ]).then(() => fetch("/done"));
        </script>""".encode()
        for server in (origin, other):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        payload = {
            "url": f"http://127.0.0.1:{origin.server_port}/thread",
            "host": "Studio",
            "cookie": {"name": "t3_session", "value": "studio", "path": "/", "secure": False},
            "script": "",
        }
        try:
            with subprocess.Popen(
                ["/usr/bin/python3", "-I", str(viewer)],
                stdin=subprocess.PIPE,
                stdout=origin.socket,
                env={**os.environ, "HOME": str(tmp_path)},
            ) as child:
                try:
                    child.stdin.write((json.dumps(payload) + "\n").encode())
                    child.stdin.flush()
                    assert complete.wait(timeout=15), f"viewer exited with {child.poll()}"
                    assert (origin.server_port, "/thread", "t3_session=studio") in requests
                    assert not [r for r in requests if r[0] == other.server_port]
                    child.stdin.close()
                    assert child.wait(timeout=5) == 0
                finally:
                    if child.poll() is None:
                        child.kill()
        finally:
            origin.shutdown()
            other.shutdown()
