#!/usr/bin/env python3
"""Root help groups every command, version answers in JSON, and PowerShell completion works."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

GROUPS = ["Core", "Boards & Structure", "Docs & Comments", "Inbox & Activity", "AI & Agents", "Auth & Setup"]


def run(binary, home, *args):
    env = {"PATH": os.environ.get("PATH", ""), "HOME": home, "HYPERTASK_NO_ERROR_REPORTS": "1"}
    result = subprocess.run([binary, *args], env=env, capture_output=True, text=True, timeout=30)
    assert result.returncode == 0 and not result.stderr, (args, result.returncode, result.stderr)
    return result.stdout


def test_root_help(binary, home):
    page = run(binary, home, "--help")
    sections = dict(re.findall(r"^(\S[^\n]*):\n((?:  [^\n]*\n?)+)", page, re.MULTILINE))
    assert [title for title in sections if title in GROUPS] == GROUPS, list(sections)
    rows = [re.fullmatch(r"  ([a-z-]+) {2,}(\S.*)", line) for title in GROUPS for line in sections[title].splitlines()]
    assert all(rows), page
    catalog = json.loads(run(binary, home, "capabilities", "--json"))
    assert sorted(row[1] for row in rows) == sorted(command["name"] for command in catalog["commands"]), page
    assert max(map(len, page.splitlines())) <= 110, page
    for args in (["help"], []):
        assert run(binary, home, *args) == page, args


def test_version(binary, home):
    plain = run(binary, home, "version")
    number = re.fullmatch(r"hypertask (\d+\.\d+\.\d+) \(rust\)\n", plain)
    assert number and run(binary, home, "--version") == plain, plain
    for args in (["version", "--json"], ["--json", "version"]):
        assert json.loads(run(binary, home, *args)) == {"version": number[1], "runtime": "rust"}, args


def powershell_matches(pwsh, script, home, line):
    command = f". '{script}'; (TabExpansion2 '{line}' {len(line)}).CompletionMatches.CompletionText"
    env = {**os.environ, "HOME": home}
    result = subprocess.run([pwsh, "-NoProfile", "-NonInteractive", "-Command", command], env=env,
                            capture_output=True, text=True, timeout=120)
    assert result.returncode == 0 and not result.stderr, (line, result.stderr)
    return result.stdout.split()


def test_powershell(binary, home):
    text = run(binary, home, "completion", "powershell")
    assert "Register-ArgumentCompleter -Native -CommandName hypertask" in text, text[-500:]
    assert "--idempotency-key" in text
    pwsh = shutil.which("pwsh")
    if not pwsh:
        print("pwsh is not installed: checked the PowerShell script text only")
        return
    script = Path(home) / "hypertask.ps1"
    script.write_text(text, encoding="utf-8")
    assert powershell_matches(pwsh, script, home, "hypertask ta") == ["task"]
    assert powershell_matches(pwsh, script, home, "hypertask tickets cr") == ["create"]
    assert powershell_matches(pwsh, script, home, "hypertask task create --project 15 --mark") == ["--markdown"]
    assert "--title" not in powershell_matches(pwsh, script, home, "hypertask task create --project ")


def main():
    binary = str(Path(sys.argv[1]).resolve())
    tests = [test_root_help, test_version, test_powershell]
    with tempfile.TemporaryDirectory() as home:
        for test in tests:
            test(binary, home)
    print(f"discovery output passed: {len(tests)} passed, 0 failed")


main()
