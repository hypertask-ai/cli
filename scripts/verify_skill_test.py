#!/usr/bin/env python3
"""The verify skill is well formed, and cli-verify drives a binary offline in isolation without leaking tokens."""
import json, os, re, subprocess, sys, tempfile
from pathlib import Path

SKILL = Path(__file__).resolve().parents[1] / ".claude" / "skills" / "verify"
HELPER = SKILL / "bin" / "cli-verify"
AREAS = ["parity-discovery", "auth-context", "tasks-comments", "boards-views", "fault-and-stress", "write-idempotency"]
FEATURE_H2 = ["Sub-features", "How to get to it (user POV)", "Driving it with cli-verify", "Gotchas"]
SENTINEL = "e30.ambient.sentinel-secret"
MOCK = r'''#!/usr/bin/env python3
import json, os, sys, urllib.request
if any(v == "%s" for v in os.environ.values()): sys.exit(99)
a = [x for x in sys.argv[1:] if x != "--json"]
if a in (["--version"], ["--help"]): print("hypertask 9.9.9 (mock)")
elif a in (["capabilities"], ["commands"]):
    names = ["capabilities", "login", "status", "project", "task", "comment", "view"]
    print(json.dumps({"commands": [{"name": n} for n in names], "urlFormats": {}}))
elif a in (["bogus-command"], ["task", "list", "--bogus"]):
    print("unknown command: bogus-command", file=sys.stderr)
    if "--json" in sys.argv: print(json.dumps({"success": False, "error": "unknown", "kind": "usage", "exitCode": 2}))
    sys.exit(2)
elif a == ["status"] and os.environ.get("HYPERTASKS_JWT_TOKEN"):
    token = os.environ["HYPERTASKS_JWT_TOKEN"]
    hello = os.environ["HYPERTASKS_API_URL"] + "/mcp/hello"
    urllib.request.urlopen(urllib.request.Request(hello, headers={"Authorization": "Bearer " + token})).read()
    print(json.dumps({"authenticated": True, "echoedToken": token}))
else:
    print("hypertask: authentication token is missing https://app.hypertask.ai/agents", file=sys.stderr)
    print(json.dumps({"success": False, "error": "no token", "kind": "auth", "exitCode": 10})); sys.exit(10)
''' % SENTINEL


def h2s(path):
    return re.findall(r"^## (.+)$", path.read_text(), re.M)


def check_layout():
    text = (SKILL / "SKILL.md").read_text()
    front = re.match(r"---\n(.*?)\n---\n", text, re.S).group(1)
    assert "name: verify" in front and "Rust" in front, front
    assert {"Launch", "Doctor", "Drive", "Evidence", "Cleanup", "Helpers"} <= set(h2s(SKILL / "SKILL.md"))
    readme = (SKILL / "features" / "README.md").read_text()
    for area in AREAS:
        assert f"./{area}.md" in readme, area
        assert h2s(SKILL / "features" / f"{area}.md") == FEATURE_H2, area
    assert os.access(HELPER, os.X_OK), "cli-verify is not executable"


def verify(binary, home, out, *args):
    env = {"PATH": os.environ["PATH"], "HOME": home, "HT_TOKEN": SENTINEL, "HYPERTASKS_JWT_TOKEN": SENTINEL}
    proc = subprocess.run([str(HELPER), *args, "--bin", binary, "--stub", "--out", out],
                          env=env, capture_output=True, text=True, timeout=300)
    evidence = Path(out) / f"{args[-1]}.json"
    text = proc.stdout + proc.stderr + (evidence.read_text() if evidence.exists() else "")
    assert SENTINEL not in text and "cli-verify-stub-secret" not in text, "token leaked"
    return proc, json.loads(proc.stdout), evidence


def main():
    check_layout()
    with tempfile.TemporaryDirectory() as tmp:
        binary = sys.argv[1] if len(sys.argv) > 1 else str(SKILL.parents[2] / "rust" / "target" / "release" / "hypertask")
        real = os.access(binary, os.X_OK)
        if not real:
            binary = os.path.join(tmp, "mock-hypertask")
            Path(binary).write_text(MOCK)
            os.chmod(binary, 0o755)
        home, out = os.path.join(tmp, "home"), os.path.join(tmp, "evidence")
        config = Path(home) / ".hypertask" / "config.json"
        config.parent.mkdir(parents=True)
        config.write_text('{"token":"%s"}' % SENTINEL)
        runs = [("doctor",)] + [("drive", area) for area in (AREAS if real else AREAS[:1])]
        for args in runs:
            proc, result, evidence = verify(binary, home, out, *args)
            assert proc.returncode == 0 and result["ok"], (args, result)
            proof = json.loads(evidence.read_text())
            assert proof["home_removed"] and proof["steps"], args
            assert real or args != ("doctor",) or "[REDACTED]" in evidence.read_text(), "echoed token not redacted"
            if args == ("doctor",):
                assert sorted(drive["name"] for drive in proof["data"]["drives"]) == sorted(AREAS), proof["data"]
        live = subprocess.run([str(HELPER), "drive", "fault-and-stress", "--bin", binary, "--api-url", "http://127.0.0.1:1"],
                              capture_output=True, text=True, timeout=30)
        assert live.returncode == 2 and "only runs against the loopback stub" in live.stderr, live
        for board in ("15", "4060"):
            refused = subprocess.run([sys.executable, str(HELPER), "drive", "write-idempotency", "--bin", binary, "--board", board,
                                      "--api-url", "http://127.0.0.1:1"], capture_output=True, text=True, timeout=30)
            assert refused.returncode == 2 and not refused.stdout and "not a sandbox board" in refused.stderr, refused
        assert config.read_text() == '{"token":"%s"}' % SENTINEL, "ambient config changed"
        proc, result, _ = verify(os.path.join(tmp, "missing"), home, out, "doctor")
        assert proc.returncode == 1 and not result["ok"] and "not an executable" in result["error"]
    print(f"verify skill passed: {len(runs) + 5} checks against {'the binary' if real else 'a mock CLI'}")


main()
