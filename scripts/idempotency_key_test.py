#!/usr/bin/env python3
"""Creates carry one idempotency key across every retry, proven against a loopback server that replays like Hypertask."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import threading


CLI = Path(sys.argv[1]).resolve()
CREATES = {
    "/mcp/tasks/create": ("task", "create", "--project", "15", "--title", "Safe retry"),
    "/mcp/comments": ("comment", "add", "HTPR-1", "--text", "<p>Safe retry</p>"),
}
UNFLAGGED = {
    "/mcp/admin/keys": ("admin", "keys", "create", "--name", "K"),
    "/mcp/custom-fields": ("fields", "create", "--project", "15", "--name", "F"),
    "/mcp/decisions": ("decision", "create", "HTPR-1", "--question", "Q", "--option", "a", "--option", "b"),
    "/mcp/drafts": ("draft", "create", "HTPR-1", "--text", "x"),
    "/mcp/projects/15/labels": ("labels", "create", "--project", "15", "--name", "L"),
    "/mcp/projects/15/sections": ("section", "create", "--project", "15", "--title", "S"),
    "/mcp/skills": ("skills", "create", "--name", "s", "--body", "b"),
    "/mcp/time/log": ("time", "log", "HTPR-1", "30"),
    "/mcp/time/start": ("time", "start", "HTPR-1"),
    "/mcp/view": ("view", "create", "--project", "15", "--title", "V"),
    "/mcp/webhooks": ("webhook", "configure", "--url", "https://example.test/hook"),
}
GENERATED = re.compile(r"ht-cli-[0-9a-f]{32}")
HINT = re.compile(r"\nNext: .*retry the same command with --idempotency-key (\S+) ")
OUTAGE = {"success": False, "error": "fixture outage"}


class Handler(BaseHTTPRequestHandler):
    """Saves an item per new key and body, then loses the reply in the way `faults` says."""

    protocol_version = "HTTP/1.1"
    faults = []
    always = None
    keys = []
    items = []
    replays = {}

    def log_message(self, *_):
        pass

    def reply(self, status, body, headers=()):
        raw = json.dumps(body).encode()
        self.send_response(status)
        for name, value in (*headers, ("Content-Length", str(len(raw))), ("Connection", "close")):
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)
        self.close_connection = True

    def do_GET(self):
        self.reply(200, {"success": True, "tasks": [{"id": 1, "projectId": 15, "ticketNumber": "HTPR-1"}]})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path == "/mcp/ai/improve":
            return self.reply(200, {"success": True, "html": "<p>Improved</p>"})
        key = self.headers.get("Idempotency-Key")
        self.keys.append(key)
        fault = self.always or (self.faults.pop(0) if self.faults else None)
        if fault == "refuse":
            return self.reply(422, {"success": False, "error": "fixture refusal"})
        if fault == "limit":
            return self.reply(429, {"success": False, "error": "slow down"}, [("Retry-After", "1")])
        created = self.replays.get((self.path, key, raw)) if key else None
        if created is None:
            self.items.append(self.path)
            number = len(self.items)
            created = {"success": True, "task": {"id": number, "ticketNumber": f"HTPR-{number}", "projectId": 15},
                       "comment": {"id": number}}
            if key:
                self.replays[(self.path, key, raw)] = created
        if fault == "drop":
            self.connection.shutdown(socket.SHUT_RDWR)
            self.close_connection = True
            return None
        return self.reply(503, OUTAGE) if fault == "outage" else self.reply(200, created)


def reset(faults=(), always=None):
    Handler.faults, Handler.always = list(faults), always
    Handler.keys, Handler.items, Handler.replays = [], [], {}


def check_create(run, path, create):
    reset()
    results = [run(*create), run(*create)]
    assert all(result.returncode == 0 for result in results), results
    assert len(set(Handler.keys)) == 2 and all(GENERATED.fullmatch(key or "") for key in Handler.keys), Handler.keys
    assert Handler.items == [path] * 2, "two separate runs are two separate items"

    for faults in (["drop"], ["outage"], ["outage", "outage"], ["limit"], ["limit", "outage"]):
        reset(faults)
        result = run(*create)
        assert result.returncode == 0, (faults, result)
        assert len(Handler.keys) == len(faults) + 1 and len(set(Handler.keys)) == 1, (faults, Handler.keys)
        assert GENERATED.fullmatch(Handler.keys[0] or ""), (faults, Handler.keys)
        assert Handler.items == [path], (faults, Handler.items)

    for flag in (["--idempotency-key", "my-key-123"], ["--idempotency-key=my-key-123"]):
        reset(["outage"])
        result = run(*create, *flag)
        assert result.returncode == 0 and Handler.keys == ["my-key-123"] * 2, (flag, result, Handler.keys)
        assert run(*create, *flag).returncode == 0 and Handler.items == [path], (flag, Handler.items)

    for always, code, attempts in (("outage", 7, 3), ("drop", 8, 2)):
        reset(always=always)
        result = run(*create)
        hint = HINT.search(result.stderr)
        assert result.returncode == code and len(Handler.keys) == attempts, (always, result, Handler.keys)
        assert hint and set(Handler.keys) == {hint[1]} and GENERATED.fullmatch(hint[1]), (always, result, Handler.keys)
        failure = json.loads(result.stdout)
        assert failure["success"] is False and failure["exitCode"] == code, result
        assert always != "outage" or OUTAGE["error"] in failure["error"], result
        Handler.always = None
        rerun = run(*create, "--idempotency-key", hint[1])
        assert rerun.returncode == 0 and Handler.items == [path], (always, rerun, Handler.items)

    reset(always="refuse")
    result = run(*create)
    assert result.returncode == 2 and len(Handler.keys) == 1, (result, Handler.keys)
    assert "--idempotency-key" not in result.stderr, result

    for bad in ("", " ", "two words", "k" * 257):
        reset()
        result = run(*create, "--idempotency-key", bad)
        assert result.returncode == 2 and not Handler.keys, (bad, result, Handler.keys)


def check_unflagged(run, path, create):
    for fault in ("drop", "outage"):
        reset([fault])
        result = run(*create)
        assert result.returncode == 0, (fault, result)
        assert len(Handler.keys) == 2 and len(set(Handler.keys)) == 1, (path, fault, Handler.keys)
        assert GENERATED.fullmatch(Handler.keys[0] or "") and Handler.items == [path], (fault, Handler.keys, Handler.items)


def check_controls(run):
    reset()
    for _ in range(2):
        assert run("raw", "POST", "/mcp/tasks/create", "{}").returncode == 0
    assert Handler.keys == [None, None] and len(Handler.items) == 2, "the server must save unkeyed creates twice"

    reset(always="outage")
    assert run("raw", "POST", "/mcp/tasks/create", "{}").returncode == 7
    assert Handler.keys == [None], "a create without a key must never be repeated"

    for words in (("admin", "tokens", "mint"), ("admin", "agents", "create", "--name", "A")):
        reset(always="outage")
        assert run(*words).returncode == 7 and Handler.keys == [None], (words, Handler.keys)

    reset(always="outage")
    result = run(*CREATES["/mcp/comments"], "--improve")
    assert result.returncode == 7 and len(set(Handler.keys)) == 1, (result, Handler.keys)
    assert "hypertask comment list" in result.stderr and "with --idempotency-key" not in result.stderr, result


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    runs = 0
    try:
        with tempfile.TemporaryDirectory(prefix="hypertask-idempotency-") as home:
            env = {"PATH": os.defpath, "HOME": home, "HYPERTASK_NO_ERROR_REPORTS": "1", "VCC_HELPER": "0",
                   "VCC_HELPER_PROC_ROOT": str(Path(home) / "no-proc")}

            def run(*args):
                nonlocal runs
                runs += 1
                command = [str(CLI), "--token", "offline-fixture", "--json",
                           "--api-url", f"http://127.0.0.1:{server.server_port}", *args]
                return subprocess.run(command, env=env, capture_output=True, text=True, timeout=15)

            check_controls(run)
            for path, create in CREATES.items():
                check_create(run, path, create)
            for path, create in UNFLAGGED.items():
                check_unflagged(run, path, create)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
    print(f"idempotency key contract passed ({runs} runs)")


if __name__ == "__main__":
    main()
