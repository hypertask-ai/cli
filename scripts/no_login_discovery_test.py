#!/usr/bin/env python3
"""Discovery works without a token; headless login prints browser approval."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from htpr_7323_url_formats_test import EXPECTED_URL_FORMATS
from headless_login_test import test_headless_login

URL = "https://app.hypertask.ai/agents"
COMPLETE = 'source /dev/stdin; COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1)); _hypertask; echo "${COMPREPLY[*]}"'


def run(binary, home, *args):
    env = {"PATH": os.environ.get("PATH", ""), "HOME": home}
    return subprocess.run([binary, *args], env=env, capture_output=True, text=True, timeout=30)


def complete(script, *words):
    command = ["bash", "--norc", "-c", COMPLETE, "bash", "hypertask", *words]
    result = subprocess.run(command, input=script, capture_output=True, text=True, timeout=30)
    assert result.returncode == 0 and not result.stderr, (words, result.stderr)
    return result.stdout.split()


def test_completion(binary, home):
    scripts = {}
    for shell in ("bash", "zsh", "fish", "powershell"):
        result = run(binary, home, "completion", shell)
        assert result.returncode == 0 and "--idempotency-key" in result.stdout, (shell, result.stderr)
        scripts[shell] = result.stdout
    assert complete(scripts["bash"], "ta") == ["task"]
    assert complete(scripts["bash"], "tickets", "cr") == ["create"]
    assert complete(scripts["bash"], "task", "create", "--project", "15", "--mark") == ["--markdown"]
    assert complete(scripts["bash"], "task", "create", "--project", "") == []
    check = run(binary, home, "capabilities", "--check")
    assert check.returncode == 0 and json.loads(check.stdout) == {"ok": True, "drift": []}, check.stdout
    return 5


def main():
    binary = str(Path(sys.argv[1]).resolve())
    passed = 0
    with tempfile.TemporaryDirectory() as home:
        for args in (["capabilities", "--json"], ["commands", "--json"], ["capabilities"], ["commands"], ["--help"], []):
            result = run(binary, home, *args)
            assert result.returncode == 0, (args, result.returncode, result.stderr)
            assert "authentication token is missing" not in result.stderr, args
            if "--json" in args:
                assert json.loads(result.stdout)["urlFormats"] == EXPECTED_URL_FORMATS
            passed += 1
        status = run(binary, home, "task", "list")
        assert status.returncode == 10, status.returncode
        assert URL in status.stderr, status.stderr
        passed += 1
        passed += test_completion(binary, home)
    passed += test_headless_login(binary)
    print(f"no-login discovery passed: {passed} passed, 0 failed")


main()
