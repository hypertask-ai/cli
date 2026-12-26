#!/usr/bin/env python3
"""A burst of concurrent CLI runs recovers from 429s and 503 blips against a loopback server."""

from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

CLI = Path(sys.argv[1]).resolve()
NOTICE = "hypertask: the server is rate limiting this request; waiting 1s before retrying\n"
SCENARIOS = {
    "calm": [],
    "limited-zero": [(429, "0")],
    "limited-one": [(429, "1")],
    "limited-twice": [(429, "0"), (429, "1")],
    "limited-thrice": [(429, "1"), (429, "0"), (429, "1")],
    "blip": [(503, None)],
    "blip-twice": [(503, None), (502, None)],
    "blip-then-limited": [(504, None), (429, "0")],
    "limited-then-blip": [(429, "1"), (503, None)],
    "delete-limited": [(429, "0")],
    "post-limited": [(429, "0"), (429, "1")],
    "patch-limited": [(429, "1")],
    "patch-failed": [(500, None)],
    "patch-limited-60": [(429, "60")],
    "patch-limited-120": [(429, "120")],
}
ALONE = {"patch-failed", "patch-limited-60", "patch-limited-120"}
RUNS_PER_SCENARIO = 2
HERD = 12


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 128


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    attempts = Counter()
    arrivals = defaultdict(list)
    lock = threading.Lock()

    def log_message(self, *_):
        pass

    def respond(self):
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        with self.lock:
            self.arrivals[self.path].append(time.monotonic())
            attempt = self.attempts[self.path]
            self.attempts[self.path] += 1
        failures = SCENARIOS[self.path.split("/")[2]]
        status, retry_after = failures[attempt] if attempt < len(failures) else (200, None)
        body = json.dumps({"success": status == 200, "path": self.path}).encode()
        self.send_response(status)
        if retry_after is not None:
            self.send_header("Retry-After", retry_after)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_PATCH = do_DELETE = respond


def command_for(base, scenario, path):
    prefix = scenario.partition("-")[0].upper()
    method = prefix if prefix in ("DELETE", "POST", "PATCH") else "GET"
    body = ["{}"] if method in ("POST", "PATCH") else []
    return [str(CLI), "--token", "offline-fixture", "--api-url", base, "--json", "raw", method, path, *body]


def check_failed_write(base, env):
    path = "/mcp/patch-failed/0"
    result = subprocess.run(command_for(base, "patch-failed", path), env=env, capture_output=True, text=True, timeout=45)
    assert (result.returncode, Handler.attempts[path]) == (7, 1), (result, Handler.attempts[path])


def check_long_wait(base, env, header, seconds):
    scenario = f"patch-limited-{header}"
    command = command_for(base, scenario, f"/mcp/{scenario}/0")
    with subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True) as process:
        try:
            notice = process.stderr.readline()
        finally:
            process.kill()
    assert notice == NOTICE.replace("1s", f"{seconds}s"), (header, notice)


def check_stagger():
    gaps = [later - first for first, later in (Handler.arrivals[f"/mcp/patch-limited/{n}"] for n in range(HERD))]
    assert min(gaps) >= 0.99, gaps
    assert max(gaps) - min(gaps) > 0.2, gaps


def main():
    server = Server(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="hypertask-stress-") as home:
            env = {"PATH": os.defpath, "HOME": home, "USERPROFILE": home, "HYPERTASK_NO_ERROR_REPORTS": "1",
                   "VCC_HELPER": "0", "VCC_HELPER_PROC_ROOT": str(Path(home) / "no-proc")}
            base = f"http://127.0.0.1:{server.server_port}"

            def invoke(job):
                scenario, number = job
                path = f"/mcp/{scenario}/{number}"
                command = command_for(base, scenario, path)
                return scenario, path, subprocess.run(command, env=env, capture_output=True, text=True, timeout=45)

            shared = [scenario for scenario in SCENARIOS if scenario not in ALONE]
            jobs = [(scenario, number) for number in range(RUNS_PER_SCENARIO) for scenario in shared]
            jobs += [("patch-limited", number) for number in range(RUNS_PER_SCENARIO, HERD)]
            started = time.monotonic()
            with ThreadPoolExecutor(max_workers=len(jobs)) as pool:
                results = list(pool.map(invoke, jobs))
            elapsed = time.monotonic() - started
            check_failed_write(base, env)
            check_long_wait(base, env, "60", 60)
            check_long_wait(base, env, "120", 65)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

    problems = []
    for scenario, path, result in results:
        failures = SCENARIOS[scenario]
        limits = sum(status == 429 for status, _ in failures)
        want = (0, json.dumps({"success": True, "path": path}) + "\n", NOTICE * limits, len(failures) + 1)
        got = (result.returncode, result.stdout, result.stderr, Handler.attempts[path])
        if got != want:
            problems.append(f"{path}: got {got}, want {want}")
    assert not problems, "\n".join(problems)
    check_stagger()
    limited = sum(status == 429 for scenario, _ in jobs for status, _ in SCENARIOS[scenario])
    blips = sum(status != 429 for scenario, _ in jobs for status, _ in SCENARIOS[scenario])
    print(f"rate limit stress passed: {len(jobs)} commands, {limited} rate limits and {blips} outages absorbed, "
          f"0 unhandled, {elapsed:.1f}s")


if __name__ == "__main__":
    main()
