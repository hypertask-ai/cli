#!/usr/bin/env python3
"""Run every scripts/*_test.py against one compiled CLI binary, so a new or renamed suite cannot be left out."""

import os
from pathlib import Path
import subprocess
import sys
import time

SCRIPTS = Path(__file__).resolve().parent
SUITE_TIMEOUT = 300
OWN_ARGUMENTS = {
    "automerge_workflow_test.py": [],
    "parity_test.py": ["--architecture-only"],
    "parity_test_test.py": [],
}


def discover():
    return sorted(path.name for path in SCRIPTS.glob("*_test.py"))


def run_suite(name, binary):
    arguments = OWN_ARGUMENTS.get(name, [str(binary)])
    command = [sys.executable, str(SCRIPTS / name), *arguments]
    env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
    try:
        result = subprocess.run(command, cwd=SCRIPTS.parent, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True, timeout=SUITE_TIMEOUT)
    except subprocess.TimeoutExpired as error:
        output = error.stdout or b""
        return f"timed out after {SUITE_TIMEOUT}s", output if isinstance(output, str) else output.decode(errors="replace")
    if result.returncode != 0:
        return f"exit {result.returncode}", result.stdout
    if not result.stdout.strip():
        return "exited 0 without reporting any check", result.stdout
    return None, result.stdout


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: run_contract_suites.py <hypertask binary>")
    binary = Path(sys.argv[1]).resolve()
    if not os.access(binary, os.X_OK):
        sys.exit(f"not an executable: {binary}")
    suites = discover()
    unknown = sorted(set(OWN_ARGUMENTS) - set(suites))
    if unknown:
        sys.exit(f"suites named in OWN_ARGUMENTS are missing: {', '.join(unknown)}")
    failures = {}
    for name in suites:
        started = time.monotonic()
        problem, output = run_suite(name, binary)
        print(f"::group::{'FAIL' if problem else 'ok'} {name} ({time.monotonic() - started:.1f}s)")
        print(output.rstrip())
        print("::endgroup::", flush=True)
        if problem:
            failures[name] = problem
    for name, problem in failures.items():
        print(f"::error::{name}: {problem}")
    print(f"contract suites: {len(suites) - len(failures)} of {len(suites)} passed")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
