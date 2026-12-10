"""Synthetic T3 Code server for Rust app screenshots.

Serves the HTTP and WebSocket calls the Rust app makes to a local T3 Code
server, with made-up projects and threads. It writes T3 Code's
`server-runtime.json` and a fake `t3` CLI that prints a pairing token, so
the app discovers and pairs with it as it would with a real server.

Usage: fake_t3_server.py T3_HOME WATCHLIST_FILE

WATCHLIST_FILE is Ghosthub's `t3-watchlist.json`; the script adds some of
the synthetic threads to it so they show in the sidebar.
"""

import base64
import hashlib
import json
import os
import struct
import sys
import threading
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ENVIRONMENT_ID = "env-capture"
SERVER_VERSION = "0.0.0-capture"
WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

NOW = datetime.now(timezone.utc).replace(microsecond=0)


def stamp(minutes_ago):
    return (NOW - timedelta(minutes=minutes_ago)).isoformat().replace("+00:00", "Z")


PROJECTS = [
    {"id": "proj-api", "title": "api-server", "workspaceRoot": "/home/dev/api-server"},
    {"id": "proj-docs", "title": "docs-site", "workspaceRoot": "/home/dev/docs-site"},
]
for project in PROJECTS:
    project["defaultModelSelection"] = {"instanceId": "agent", "model": "model-a"}

THREADS = [
    {
        "id": "thr-retries",
        "projectId": "proj-api",
        "title": "Add retry budget to webhook sender",
        "branch": "feat/webhook-retries",
        "activeRunId": "run-1",
        "status": "running",
        "updatedAt": stamp(1),
    },
    {
        "id": "thr-login",
        "projectId": "proj-api",
        "title": "Fix flaky login redirect test",
        "branch": "fix/login-redirect",
        "pendingRuntimeRequest": {"kind": "approval"},
        "updatedAt": stamp(4),
    },
    {
        "id": "thr-notes",
        "projectId": "proj-docs",
        "title": "Draft release notes for 2.4",
        "branch": "docs/release-2-4",
        "snoozedAt": stamp(60),
        "updatedAt": stamp(60),
    },
    {
        "id": "thr-cache",
        "projectId": "proj-api",
        "title": "Move CI cache to the new runners",
        "branch": "ci/runner-cache",
        "settledAt": stamp(180),
        "updatedAt": stamp(180),
    },
    {
        "id": "thr-search",
        "projectId": "proj-api",
        "title": "Profile slow search queries",
        "branch": "perf/search-index",
        "activeRunId": "run-2",
        "status": "running",
        "updatedAt": stamp(2),
    },
    {
        "id": "thr-limits",
        "projectId": "proj-docs",
        "title": "Document API rate limits",
        "branch": "docs/rate-limits",
        "updatedAt": stamp(30),
    },
]

# Threads the scenario adds to Ghosthub's sidebar watchlist.
WATCHED = ["thr-retries", "thr-login", "thr-notes", "thr-cache"]

lock = threading.Lock()


def project_title(project_id):
    return next((p["title"] for p in PROJECTS if p["id"] == project_id), None)


def search(query):
    words = query.lower().split()
    matches, threads = [], []
    with lock:
        for thread in THREADS:
            title = thread["title"].lower()
            if words and all(word in title for word in words):
                matches.append(
                    {
                        "threadId": thread["id"],
                        "projectId": thread["projectId"],
                        "snippet": thread["title"],
                        "quality": 0.9,
                        "hits": 1,
                    }
                )
                threads.append(
                    {"id": thread["id"], "projectId": thread["projectId"], "title": thread["title"]}
                )
    return {"matches": matches, "threads": threads}


def dispatch(payload):
    kind = payload.get("type")
    with lock:
        if kind == "thread.settle":
            for thread in THREADS:
                if thread["id"] == payload.get("threadId"):
                    thread["settledAt"] = stamp(0)
                    thread.pop("activeRunId", None)
                    thread.pop("status", None)
        elif kind == "project.create":
            PROJECTS.append(
                {
                    "id": payload.get("projectId"),
                    "title": payload.get("title"),
                    "workspaceRoot": payload.get("workspaceRoot"),
                }
            )
        elif kind == "thread.create":
            THREADS.append(
                {
                    "id": payload.get("threadId"),
                    "projectId": payload.get("projectId"),
                    "title": payload.get("title") or "New thread",
                    "updatedAt": stamp(0),
                }
            )
    return {}


def answer(request):
    tag = request.get("tag")
    payload = request.get("payload") or {}
    if tag == "orchestration.searchThreads":
        value = search(payload.get("query", ""))
    elif tag == "orchestration.dispatchCommand":
        value = dispatch(payload)
    elif tag == "server.getConfig":
        value = {"settings": {"defaultModelSelection": {"instanceId": "agent", "model": "model-a"}}}
    else:
        value = {}
    return {
        "_tag": "Exit",
        "requestId": request.get("id"),
        "exit": {"_tag": "Success", "value": value},
    }


def read_frame(stream):
    header = stream.read(2)
    if len(header) < 2:
        return None, None
    opcode = header[0] & 0x0F
    length = header[1] & 0x7F
    if length == 126:
        length = struct.unpack("!H", stream.read(2))[0]
    elif length == 127:
        length = struct.unpack("!Q", stream.read(8))[0]
    mask = stream.read(4) if header[1] & 0x80 else b"\0\0\0\0"
    data = bytes(b ^ mask[i % 4] for i, b in enumerate(stream.read(length)))
    return opcode, data


def write_frame(stream, opcode, data):
    length = len(data)
    if length < 126:
        header = struct.pack("!BB", 0x80 | opcode, length)
    elif length < 1 << 16:
        header = struct.pack("!BBH", 0x80 | opcode, 126, length)
    else:
        header = struct.pack("!BBQ", 0x80 | opcode, 127, length)
    stream.write(header + data)
    stream.flush()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def send_json(self, value, headers=()):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for name, header_value in headers:
            self.send_header(name, header_value)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/.well-known/t3/environment":
            self.send_json({"environmentId": ENVIRONMENT_ID, "orchestrationProtocolVersion": 2})
        elif path == "/api/auth/session":
            self.send_json({"authenticated": True})
        elif path == "/api/orchestration/shell":
            with lock:
                self.send_json({"projects": PROJECTS, "threads": THREADS})
        elif path == "/ws":
            self.websocket()
        else:
            self.send_error(404)

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        if self.path == "/api/auth/browser-session":
            cookie = "t3_session=capture; Path=/; HttpOnly; Max-Age=86400"
            self.send_json({"ok": True}, [("Set-Cookie", cookie)])
        else:
            self.send_error(404)

    def websocket(self):
        key = self.headers.get("Sec-WebSocket-Key", "")
        accept = base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest())
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", accept.decode())
        self.end_headers()
        self.wfile.flush()
        while True:
            opcode, data = read_frame(self.rfile)
            if opcode is None or opcode == 0x8:
                break
            if opcode == 0x9:
                write_frame(self.wfile, 0xA, data)
            elif opcode == 0x1:
                reply = answer(json.loads(data))
                write_frame(self.wfile, 0x1, json.dumps(reply).encode())
        self.close_connection = True


def main():
    t3_home, watchlist_file = sys.argv[1], sys.argv[2]
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]

    userdata = os.path.join(t3_home, "userdata")
    os.makedirs(userdata, exist_ok=True)
    runtime = {
        "version": 1,
        "pid": os.getpid(),
        "host": "127.0.0.1",
        "port": port,
        "origin": f"http://127.0.0.1:{port}",
        "serverVersion": SERVER_VERSION,
    }
    cli_dir = os.path.join(t3_home, "runtime", "versions", SERVER_VERSION)
    os.makedirs(cli_dir, exist_ok=True)
    cli = os.path.join(cli_dir, "t3")
    with open(cli, "w") as file:
        file.write("#!/bin/sh\necho 'Token: capture-pairing-token'\n")
    os.chmod(cli, 0o755)

    watchlist = {
        "version": 1,
        "threads": [
            {
                "hostKey": "local",
                "environmentID": ENVIRONMENT_ID,
                "threadID": thread["id"],
                "title": thread["title"],
                "projectName": project_title(thread["projectId"]),
                "branch": thread["branch"],
                "lastOpenedAt": thread["updatedAt"],
            }
            for thread in THREADS
            if thread["id"] in WATCHED
        ],
    }
    os.makedirs(os.path.dirname(watchlist_file), exist_ok=True)
    with open(watchlist_file, "w") as file:
        json.dump(watchlist, file)

    # Written last: the scenario waits for this file before starting the app.
    with open(os.path.join(userdata, "server-runtime.json"), "w") as file:
        json.dump(runtime, file)
    server.serve_forever()


if __name__ == "__main__":
    main()
