"""Headless login against a loopback approval server, run by hosted CI."""

import base64
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import selectors
import socket
import subprocess
import sys
import tempfile
import threading
import time


def test_headless_login(binary):
    passed = 0
    for mode, outcome in (("json", "approved"), ("human", "approved"), ("json", "denied"), ("human", "expired")):
        calls = []
        approved = threading.Event()
        poll_times = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def respond(self, status, body):
                raw = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                calls.append((self.path, body, self.headers.get("Authorization")))
                if self.path == "/api/cli/device/request":
                    self.respond(200, {"id": "device-fixture", "approvalUrl": origin + "/approve", "expiresAt": "2030-01-01T00:05:00.000Z", "interval": 1})
                elif self.path == "/api/cli/device/token":
                    poll_times.append(time.monotonic())
                    if outcome == "denied":
                        self.respond(403, {"error": "access_denied"})
                    elif outcome == "expired":
                        self.respond(400, {"error": "expired_token"})
                    elif len(poll_times) == 1:
                        self.respond(400, {"error": "authorization_pending"})
                    elif len(poll_times) == 2 and mode == "json":
                        self.respond(429, {"error": "slow_down"})
                    elif approved.is_set():
                        self.respond(200, {"token": "issued-token"})
                    else:
                        self.respond(400, {"error": "authorization_pending"})
                else:
                    self.respond(404, {"error": "unexpected route"})

            def do_GET(self):
                calls.append((self.path, None, self.headers.get("Authorization")))
                if self.path == "/api/mcp/hello":
                    self.respond(200, {"success": True, "user": {"id": 7, "email": "agent@example.test"}, "boards": []})
                else:
                    self.respond(404, {"error": "unexpected route"})

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        origin = f"http://127.0.0.1:{server.server_port}"
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as home:
                config_path = Path(home) / ".hypertask" / "config.json"
                config_path.parent.mkdir()
                old_config = json.dumps({"token": "saved-old-token", "apiUrl": origin + "/api", "managementKey": "keep-management-key"})
                config_path.write_text(old_config)
                env = {"PATH": os.environ.get("PATH", ""), "HOME": home, "HT_TOKEN": "stale-environment-token"}
                args = [binary, "login"]
                if mode == "human":
                    args += ["--human", "--name", " Build agent "]
                else:
                    args += ["--json"]
                process = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    with selectors.DefaultSelector() as selector:
                        selector.register(process.stdout, selectors.EVENT_READ)
                        assert selector.select(timeout=3), "approval URL was buffered or login tried to refresh an old token"
                    first_line = process.stdout.readline()
                    assert process.poll() is None, "login must wait after printing approval"
                    assert not poll_times, "approval must be printed before polling"
                    url = origin + "/approve"
                    if mode == "json":
                        assert json.loads(first_line) == {"status": "authorization_pending", "approvalUrl": url, "expiresAt": "2030-01-01T00:05:00.000Z"}, first_line
                    else:
                        assert first_line == f"Open this link to approve sign-in: {url}\n", first_line
                    approved.set()
                    remaining, stderr = process.communicate(timeout=20)
                finally:
                    if process.poll() is None:
                        process.kill()
                        process.communicate()

                assert calls[0][0] == "/api/cli/device/request", calls
                requested = calls[0][1]
                assert set(requested) == {"claimant", "challenge", "clientName"}, requested
                assert requested["clientName"] == ("Build agent" if mode == "human" else socket.gethostname().strip()[:60]), requested
                assert re.fullmatch(r"[A-Za-z0-9_-]{43}", requested["claimant"]), requested
                polls = [body for path, body, _ in calls if path == "/api/cli/device/token"]
                for body in polls:
                    assert set(body) == {"id", "claimant", "verifier"}, body
                    assert body["id"] == "device-fixture" and body["claimant"] == requested["claimant"], body
                    assert re.fullmatch(r"[A-Za-z0-9_-]{43}", body["verifier"]), body
                    assert body["verifier"] != body["claimant"], body
                    challenge = base64.urlsafe_b64encode(hashlib.sha256(body["verifier"].encode()).digest()).decode().rstrip("=")
                    assert challenge == requested["challenge"], body
                    assert body == polls[0], "polls must reuse the same proof"
                assert all(authorization is None for path, _, authorization in calls if "/cli/device/" in path), calls
                assert (first_line + remaining).count(url) == 1, first_line + remaining
                if outcome == "approved":
                    assert process.returncode == 0 and not stderr, (process.returncode, stderr)
                    saved = json.loads(config_path.read_text())
                    assert saved["token"] == "issued-token" and saved["apiUrl"] == origin + "/api", saved
                    assert saved["managementKey"] == "keep-management-key", saved
                    hellos = [authorization for path, _, authorization in calls if path == "/api/mcp/hello"]
                    assert hellos == ["Bearer issued-token", "Bearer issued-token"], calls
                    if mode == "json":
                        assert json.loads(remaining)["saved"] is True, remaining
                        assert poll_times[2] - poll_times[1] >= 5.9, poll_times
                    else:
                        assert "Signed in as agent@example.test" in remaining, remaining
                    assert poll_times[1] - poll_times[0] >= 0.9, poll_times
                else:
                    assert process.returncode == 10, (process.returncode, stderr)
                    assert ("declined" if outcome == "denied" else "expired") in stderr, stderr
                    assert config_path.read_text() == old_config, "failed login changed saved credentials"
                    assert len(polls) == 1, polls
                    if mode == "json":
                        failure = json.loads(remaining)
                        assert (failure["success"], failure["kind"], failure["exitCode"]) == (False, "auth", 10), failure
                    else:
                        assert not remaining, remaining
                passed += 1
        finally:
            server.shutdown()
            server.server_close()
            thread.join()
    return passed


if __name__ == "__main__":
    print(f"headless login passed: {test_headless_login(sys.argv[1])} journeys")
