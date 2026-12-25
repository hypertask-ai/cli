#!/usr/bin/env python3
"""Check that a person at a terminal gets readable text while pipes and agents keep the exact JSON."""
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


class Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = BODY.encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args: object) -> None:
        pass


def on_terminal(command: list[str], env: dict[str, str]) -> str:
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
    assert process.returncode == 0, (process.returncode, stderr)
    return shown.decode().replace("\r\n", "\n")


def main() -> int:
    binary = str(Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "rust/target/release/hypertask").resolve())
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            env = {
                "PATH": os.environ.get("PATH", ""), "HOME": home, "TERM": "xterm-256color", "HT_TOKEN": "test-token",
                "HYPERTASK_NO_ERROR_REPORTS": "1",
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
    finally:
        server.shutdown()
    print("human terminal checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
