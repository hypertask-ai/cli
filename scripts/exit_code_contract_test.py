#!/usr/bin/env python3
"""Every failure kind has its own exit code and, piped or with --json, one JSON object on stdout. Loopback only."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


CLI = Path(sys.argv[1]).resolve()
TOKEN = "offline-fixture-secret"
STATUSES = {400: (2, "usage"), 401: (10, "auth"), 403: (5, "permission"), 404: (4, "not_found"),
            422: (2, "usage"), 429: (6, "rate_limited"), 500: (7, "server"), 503: (7, "server")}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body):
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Retry-After", "0")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path == "/mcp/token/refresh":
            return self.reply(200, {"success": True, "token": "renewed"})
        status = int(self.path.rsplit("/", 1)[1])
        self.reply(status, {"success": False, "error": "fixture failure", "reason": "fixture_reason"})

    def do_GET(self):
        self.reply(429, {"success": False, "error": "slow down"})


def envelope(result, code, kind):
    assert result.returncode == code, (code, result)
    failure = json.loads(result.stdout)
    assert failure["success"] is False and failure["error"], failure
    assert (failure["kind"], failure["exitCode"]) == (kind, code), failure
    assert result.stderr.strip() and TOKEN not in result.stdout + result.stderr, result
    return failure


def check(run, base, home):
    for status, (code, kind) in STATUSES.items():
        call = ("--api-url", base, "raw", "POST", f"/mcp/status/{status}", "{}")
        flagged = run("--json", *call)
        failure = envelope(flagged, code, kind)
        assert failure["reason"] == "fixture_reason" and f"HTTP {status}" in failure["error"], failure
        plain = run(*call)
        envelope(plain, code, kind)
        assert (plain.stdout, plain.stderr) == (flagged.stdout, flagged.stderr) and "Next:" in plain.stderr, (plain, flagged)

    for words, message in ((("--json", "task", "list", "--bogus"), "unknown option: --bogus"),
                           (("task", "list", "--bogus", "--json"), "unknown option: --bogus"),
                           (("--json", "bogus-command"), "unknown command: bogus-command"),
                           (("--json", "task", "lst"), "unknown command: lst"),
                           (("--json", "task", "list", "--project"), "missing value for --project"),
                           (("--json", "task", "waiting-on", "HTPR-1"), "--user"),
                           (("--json", "--human", "version"), "--json and --human cannot be used together"),
                           (("status", "--human", "--json"), "--json and --human cannot be used together"),
                           (("--help", "--json", "--human"), "--json and --human cannot be used together"),
                           (("task", "list", "--help", "--json", "--human"), "--json and --human cannot be used together")):
        failure = envelope(run(*words), 2, "usage")
        assert message in failure["error"], failure
    offline = ("--api-url", "http://127.0.0.1:1", "raw", "GET", "/mcp/x")
    for words, token, code, kind in ((("tsk", "list"), TOKEN, 2, "usage"), (("task", "list", "--bogus"), TOKEN, 2, "usage"),
                                     (("task", "list", "--limit"), TOKEN, 2, "usage"),
                                     (("time", "log", "HTPR-1", "abc"), TOKEN, 2, "usage"),
                                     (("time", "report", "--board", "15x"), TOKEN, 2, "usage"),
                                     (("time", "report", "--from", "last week"), TOKEN, 2, "usage"),
                                     (offline, TOKEN, 8, "network"), (("task", "list"), None, 10, "auth")):
        plain = run(*words, token=token)
        envelope(plain, code, kind)
        flagged = run("--json", *words, token=token)
        assert (plain.stdout, plain.stderr) == (flagged.stdout, flagged.stderr) and "Next:" in plain.stderr, (plain, flagged)
        person = run("--human", *words, token=token)
        assert person.returncode == code and not person.stdout and "Next:" in person.stderr, person

    envelope(run("--json", "--api-url", "http://127.0.0.1:1", "raw", "GET", "/mcp/x"), 8, "network")
    envelope(run("--json", "task", "list", token=None), 10, "auth")
    status = envelope(run("--json", "status", token=None), 10, "auth")
    assert status["authenticated"] is False and status["status"] == "missing_token", status
    envelope(run("--json", "raw", "POST", "/mcp/x", "{}", VCC_HELPER="1"), 3, "refused")

    blocked = Path(home) / "not-a-directory"
    blocked.write_text("")
    saved = run("--json", "--api-url", "http://127.0.0.1:1", "login", HOME=str(blocked), USERPROFILE=str(blocked))
    envelope(saved, 9, "config")


def check_saved_config(run, base, home):
    path = Path(home) / ".hypertask" / "config.json"
    path.parent.mkdir(exist_ok=True)
    expiring = "e30." + base64.urlsafe_b64encode(b'{"exp":1000}').decode().rstrip("=") + ".sig"
    saved = {"token": expiring, "apiUrl": "http://127.0.0.1:1", "error_reports": False, "newer": {"setting": [1]}}

    def after(*words, code=0, **options):
        path.write_text(json.dumps(saved))
        result = run(*words, **options)
        assert result.returncode == code, result
        return json.loads(path.read_text())

    assert after("login", HYPERTASK_MANAGEMENT_KEY="htmk_env") == {**saved, "token": TOKEN}
    key = after("token", "set-management-key", "htmk_new", token=None, HYPERTASKS_JWT_TOKEN="env", HYPERTASKS_API_URL=base)
    assert key == {**saved, "managementKey": "htmk_new"}, key
    renewed = after("--api-url", base, "raw", "GET", "/mcp/x", token=None, code=6)
    assert renewed == {**saved, "token": "renewed"}, renewed

    path.write_text('{"token": "broken')
    for words in (("login",), ("token", "set-management-key", "htmk_new")):
        failure = envelope(run("--json", *words), 9, "config")
        assert str(path) in failure["error"] and path.read_text() == '{"token": "broken', failure
    path.unlink()


def check_full_disk(run):
    for words in (("version",), ("--version",), ("capabilities", "--json")):
        with open("/dev/full", "w") as full:
            lost = run(*words, stdout=full)
        assert lost.returncode == 1 and "cannot write the output: " in lost.stderr, lost


def check_crash(run, base):
    with open("/dev/full", "w") as full:
        crashed = run("--json", "--api-url", base, "raw", "GET", "/mcp/PRIVATE", stderr=full)
    assert crashed.returncode == 1 and "PRIVATE" not in crashed.stdout and TOKEN not in crashed.stdout, crashed
    failure = json.loads(crashed.stdout)
    assert (failure["kind"], failure["exitCode"]) == ("unexpected", 1), failure
    assert "command: raw, version: " in failure["error"], failure


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    runs = 0
    try:
        with tempfile.TemporaryDirectory(prefix="hypertask-exit-codes-") as home:
            def run(*args, token=TOKEN, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **extra):
                nonlocal runs
                runs += 1
                env = {"PATH": os.defpath, "HOME": home, "USERPROFILE": home, "HYPERTASK_NO_ERROR_REPORTS": "1",
                       "VCC_HELPER": "0", "VCC_HELPER_PROC_ROOT": str(Path(home) / "no-proc"), **extra}
                login = [] if token is None else ["--token", token]
                return subprocess.run([str(CLI), *login, *args], env=env, stdout=stdout, stderr=stderr,
                                      text=True, timeout=20)

            base = f"http://127.0.0.1:{server.server_port}"
            check(run, base, home)
            check_saved_config(run, base, home)
            if Path("/dev/full").exists():
                check_crash(run, base)
                check_full_disk(run)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
    print(f"exit code contract passed ({runs} runs)")


if __name__ == "__main__":
    main()
