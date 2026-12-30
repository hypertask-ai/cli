#!/usr/bin/env python3
"""Check that a person at a terminal gets readable text while pipes and agents get JSON."""
import fcntl
import json
import os
import pty
import struct
import subprocess
import sys
import tempfile
import termios
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BODY = (ROOT / "tests/golden/task-list.json").read_text().strip()
ESCAPE = "\x1b["
DENIED = '{"success":false,"error":"Project not found or access denied"}'
FAILURES = {
    "401": (10, '{"success":false,"error":"Unauthorized"}', ("login was rejected", "Unauthorized")),
    "403": (5, DENIED, ("does not have access", "Project not found or access denied", "Keep the current token")),
    "404": (4, '{"title":"Not Found","status":404,"detail":"No such board"}', ("was not found: No such board",)),
}
REJECTED = json.dumps({
    "success": False, "reason": "invalid_token", "error": "Unauthorized. Invalid or missing authentication token.",
    "detail": "Authentication required. Open https://app.hypertask.ai/agents. An owner can renew the same agent: "
              "hypertask agents rotate-token --id <agent-id>. Older CLI? Update available: https://example.test",
})
POINTERS = {
    ("tsk", "list"): "Did you mean 'hypertask task'?",
    ("boards", "list"): "hypertask project list",
    ("doctor",): "hypertask status",
    ("auth", "status"): "hypertask status",
    ("task", "delete", "HTPR-1"): "hypertask task update <id> --status Deleted",
    ("task", "archive", "HTPR-1"): "hypertask task update <id> --status Archive\n",
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        status = self.path.split("/")[1]
        if status.startswith("latest-"):
            self.send_response(401)
            self.send_header("x-cli-latest-version", status.removeprefix("latest-"))
            self.send_header("Content-Length", str(len(REJECTED)))
            self.end_headers()
            self.wfile.write(REJECTED.encode())
            return
        body = (FAILURES[status][1] if status in FAILURES else BODY).encode()
        self.send_response(int(status) if status in FAILURES else 200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args: object) -> None:
        pass


def run_on_terminal(command: list[str], env: dict[str, str]) -> tuple[int, str, str]:
    primary, secondary = pty.openpty()
    fcntl.ioctl(secondary, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 100, 0, 0))
    process = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=secondary, stderr=subprocess.PIPE)
    os.close(secondary)
    shown = b""
    while True:
        try:
            chunk = os.read(primary, 65536)
        except OSError:
            break
        if not chunk:
            break
        shown += chunk
    _, stderr = process.communicate(timeout=30)
    os.close(primary)
    return process.returncode, shown.decode().replace("\r\n", "\n"), stderr.decode()


def on_terminal(command: list[str], env: dict[str, str]) -> str:
    code, shown, stderr = run_on_terminal(command, env)
    assert code == 0, (code, stderr)
    return shown


def check_failures(binary: str, base: str, env: dict[str, str]) -> None:
    for status, (code, _, words) in FAILURES.items():
        command = [binary, "--api-url", f"{base}/{status}", "task", "list", "--project", "15"]
        human = subprocess.run([*command, "--human"], env=env, capture_output=True, text=True, timeout=30)
        for failed in (run_on_terminal(command, env), (human.returncode, human.stdout, human.stderr)):
            assert failed[:2] == (code, ""), failed
            assert "{" not in failed[2] and "\nNext: " in failed[2], failed
            assert all(word in failed[2] for word in words), failed
            assert "required access" not in failed[2] and ("Keep the current token" in failed[2]) == (status == "403"), failed
        piped = subprocess.run(command, env=env, capture_output=True, text=True, timeout=30)
        code_json, shown, _ = run_on_terminal([*command, "--json"], env)
        assert (piped.returncode, piped.stdout) == (code, shown), (piped, shown)
        envelope = json.loads(shown)
        assert (code_json, envelope["exitCode"], envelope["success"]) == (code, code, False), envelope
    for words, pointer in POINTERS.items():
        code, shown, stderr = run_on_terminal([binary, *words], env)
        assert (code, shown) == (2, "") and pointer in stderr and "valid commands:" not in stderr, stderr


def check_rejected_login(binary: str, base: str, env: dict[str, str]) -> None:
    for latest, is_newer in (("0.2.1", False), ("99.0.0", True)):
        for words in (("task", "list", "--project", "15"), ("status",)):
            code, shown, stderr = run_on_terminal([binary, "--api-url", f"{base}/latest-{latest}", *words], env)
            assert code == 10 and "login was rejected" in stderr and stderr.count("Next: ") == 1, (code, stderr)
            assert ("Update available: 99.0.0" in stderr) == is_newer, stderr
            assert "rotate-token" not in shown + stderr and "Older CLI" not in shown + stderr, (shown, stderr)
            assert len(stderr) < 400, stderr


def main() -> int:
    binary = str(Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "rust/target/release/hypertask").resolve())
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            env = {
                "PATH": os.environ.get("PATH", ""), "HOME": home, "TERM": "xterm-256color", "HT_TOKEN": "test-token",
                "HYPERTASK_NO_ERROR_REPORTS": "1", "HYPERTASK_NO_AUTO_UPDATE": "1",
            }
            command = [binary, "--api-url", f"http://127.0.0.1:{server.server_port}", "task", "list", "--project", "15"]

            def piped(*flags: str) -> str:
                done = subprocess.run([*command, *flags], env=env, capture_output=True, text=True, timeout=30)
                assert done.returncode == 0, done
                return done.stdout

            assert piped() == BODY + "\n" == piped("--json"), piped()
            table = piped("--human")
            assert ESCAPE not in table and "<p>" not in table and "{" not in table, table
            assert table.splitlines()[0].split() == ["TICKET", "TITLE", "COLUMN", "ASSIGNEE", "UPDATED"], table
            assert len(table) < len(BODY), table

            colored = on_terminal(command, env)
            assert ESCAPE in colored and "HTPR-5787" in colored and "{" not in colored, colored
            assert on_terminal(command, {**env, "NO_COLOR": "1"}) == table
            assert on_terminal([*command, "--json"], env) == BODY + "\n"
            for name, value in (("HYPERTASK_OUTPUT", "json"), ("CLAUDECODE", "1"), ("CODEX_CI", "1"), ("TERM", "dumb")):
                assert on_terminal(command, {**env, name: value}) == BODY + "\n", name
            check_failures(binary, f"http://127.0.0.1:{server.server_port}", env)
            check_rejected_login(binary, f"http://127.0.0.1:{server.server_port}", env)
    finally:
        server.shutdown()
    print("human terminal checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
