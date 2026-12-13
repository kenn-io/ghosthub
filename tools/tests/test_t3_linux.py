"""Opt-in Linux viewer check with a real WebKit network process."""

import json
import os
import subprocess
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest


pytestmark = pytest.mark.skipif(
    os.environ.get("GHOSTHUB_TEST_WEBKIT") != "1",
    reason="requires a Linux display and the WebKitGTK 4.1 runtime",
)


@contextmanager
def viewer_process(origin: ThreadingHTTPServer, home: Path):
    viewer = Path(__file__).resolve().parents[2] / "rust/ui/src/t3_linux.py"
    payload = {
        "url": f"http://127.0.0.1:{origin.server_port}/thread",
        "host": "Studio",
        "cookie": {"name": "t3_session", "value": "studio", "path": "/", "secure": False},
        "script": "",
    }
    with subprocess.Popen(
        ["/usr/bin/python3", "-I", str(viewer)],
        stdin=subprocess.PIPE,
        stdout=origin.socket,
        env={**os.environ, "HOME": str(home)},
    ) as child:
        try:
            child.stdin.write((json.dumps(payload) + "\n").encode())
            child.stdin.flush()
            yield child
        finally:
            if child.poll() is None:
                child.kill()


def test_ssh_viewer_limits_session_requests_to_one_port(tmp_path: Path) -> None:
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
        try:
            with viewer_process(origin, tmp_path) as child:
                assert complete.wait(timeout=15), f"viewer exited with {child.poll()}"
                assert (origin.server_port, "/thread", "t3_session=studio") in requests
                assert not [r for r in requests if r[0] == other.server_port]
                child.stdin.close()
                assert child.wait(timeout=5) == 0
        finally:
            origin.shutdown()
            other.shutdown()


@pytest.mark.skipif(not os.environ.get("DISPLAY"), reason="Ctrl+R uses xdotool under X11")
def test_ctrl_r_replaces_an_in_flight_reload(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("GDK_BACKEND", "x11")
    first_load = threading.Event()
    reloading = threading.Event()
    release = threading.Event()
    completed = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/thread" and not first_load.is_set():
                # Commit a document so Ctrl+R has a current URL to reload.
                first_load.set()
                body = b"<script>window.onload = () => location.reload()</script>"
            elif self.path == "/thread" and not reloading.is_set():
                reloading.set()
                release.wait()
                return
            elif self.path == "/thread":
                body = b'<script>fetch("/done")</script>'
            else:
                if self.path == "/done":
                    completed.set()
                body = b""
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as origin:
        threading.Thread(target=origin.serve_forever, daemon=True).start()
        try:
            with viewer_process(origin, tmp_path) as child:
                assert reloading.wait(timeout=15)
                subprocess.run(
                    [
                        "xdotool", "search", "--all", "--onlyvisible", "--pid", str(child.pid),
                        "--name", "^T3 Code", "windowfocus", "key", "ctrl+r",
                    ],
                    check=True,
                    timeout=5,
                )
                assert completed.wait(timeout=15), f"viewer exited with {child.poll()}"
                assert child.poll() is None
                child.stdin.close()
                assert child.wait(timeout=5) == 0
        finally:
            release.set()
            origin.shutdown()


def test_ssh_viewer_reports_a_failed_document_load(tmp_path: Path) -> None:
    requested = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            # Close the connection without an HTTP response.
            requested.set()
            self.close_connection = True

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as origin:
        threading.Thread(target=origin.serve_forever, daemon=True).start()
        try:
            with viewer_process(origin, tmp_path) as child:
                assert child.wait(timeout=15) == 1
                assert requested.is_set()
        finally:
            origin.shutdown()
