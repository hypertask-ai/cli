#!/usr/bin/env python3
"""Check that a newer release starts one silent background update a day, using a copy of the binary and no real network.

The update asks GitHub over HTTPS. HTTPS_PROXY points at the stub, so each attempt shows up here as a CONNECT, is held
open while the commands finish, and is then refused.
"""
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
BODY = (ROOT / "tests/golden/task-list.json").read_text().strip()
DAY = 86_400
attempts: list[str] = []
release = threading.Event()


class Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        self.send_response(200)
        self.send_header("x-cli-latest-version", self.path.split("/")[1])
        self.send_header("Content-Length", str(len(BODY.encode())))
        self.end_headers()
        self.wfile.write(BODY.encode())

    def do_CONNECT(self) -> None:
        attempts.append(self.path)
        release.wait(30)
        self.send_error(502)

    def log_message(self, *_args: object) -> None:
        pass


def wait_for_attempts(count: int) -> None:
    deadline = time.monotonic() + 15
    while len(attempts) < count and time.monotonic() < deadline:
        time.sleep(0.05)
    assert attempts == ["api.github.com:443"] * count, (count, attempts)


def main() -> int:
    source = Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "rust/target/release/hypertask").resolve()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    try:
        with tempfile.TemporaryDirectory() as home:
            binary = Path(home) / "hypertask"
            shutil.copy2(source, binary)
            stamp = Path(home) / ".hypertask/last-auto-update-check"
            env = {"PATH": os.defpath, "HOME": home, "HT_TOKEN": "test-token", "HYPERTASK_NO_ERROR_REPORTS": "1",
                   "HTTPS_PROXY": base, "NO_PROXY": "127.0.0.1"}

            def run(*args: str, **extra: str) -> subprocess.CompletedProcess[str]:
                return subprocess.run([str(binary), *args], env={**env, **extra}, capture_output=True, text=True,
                                      timeout=20)

            def read_board(latest: str = "99.0.0", **extra: str) -> None:
                done = run("--api-url", f"{base}/{latest}", "task", "list", "--project", "15", **extra)
                assert (done.returncode, done.stdout, done.stderr) == (0, BODY + "\n", ""), done

            version = run("--version").stdout.split()[1]
            for latest in (version, "0.2.1", "not-a-version"):
                read_board(latest)
            for value in ("1", "true", "yes"):
                read_board(HYPERTASK_NO_AUTO_UPDATE=value)
            read_board(HYPERTASK_INTERNAL_BG_UPDATE="1")
            assert run("capabilities", "--json").returncode == 0
            assert not stamp.exists() and not attempts, attempts

            release.set()
            worker = run("update", HYPERTASK_INTERNAL_BG_UPDATE="1")
            assert (worker.returncode, worker.stdout, worker.stderr) == (0, "", ""), worker
            assert run("update").returncode != 0
            assert not stamp.exists(), "hypertask update must not count as a background attempt"
            wait_for_attempts(2)

            release.clear()
            with ThreadPoolExecutor(8) as pool:
                list(pool.map(lambda _: read_board(), range(8)))
            wait_for_attempts(3)
            assert abs(int(stamp.read_text()) - time.time()) < 120, stamp.read_text()
            read_board()

            stamp.write_text(str(int(time.time()) - DAY - 1))
            read_board()
            wait_for_attempts(4)
            release.set()
            time.sleep(1)
            wait_for_attempts(4)
            assert binary.read_bytes() == source.read_bytes(), "a failed update changed the program"
            left = sorted(path.name for path in Path(home).iterdir())
            assert left == [".hypertask", "hypertask"], left
    finally:
        release.set()
        server.shutdown()
    print("auto-update checks passed: one silent attempt a day, none when opted out or up to date")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
