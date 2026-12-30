#!/usr/bin/env python3
"""Behavioral contract checks for the compiled Hypertask CLI."""

from __future__ import annotations

import argparse
import base64
import difflib
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable, Iterator
from urllib.error import HTTPError
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_RUST_CLI = ROOT / "rust" / "target" / "release" / "hypertask"
CAPABILITY_CONTRACT = ROOT / "tests" / "golden" / "capability-contract.json"
DEFAULT_API_URL = "https://api.hypertask.ai/api"
PROJECT = os.environ.get("HYPERTASK_PARITY_PROJECT", "15")
TICKET = os.environ.get("HYPERTASK_PARITY_TICKET", "HTPR-5783")
WRITE_PROJECT = "15"
WRITE_SECTION = "In Progress"
WRITE_ASSIGNEE = "6"
STABLE_SCALAR_FIELDS = frozenset({"authenticated", "hasToken", "identity", "success"})
ANSI_ESCAPE = re.compile(r"\x1b\[[0-9;]*m")
LIVE_PARITY_TOKEN_HELP = (
    "HYPERTASK_PARITY_TOKEN must be a non-expiring agent JWT with read access "
    "to board 15. Mint one with `hypertask agents create --name 'CLI Live Parity' "
    "--project 15 --role read` and set the hypertask-ai/cli secret."
)


def jwt_payload(token: str) -> dict[str, Any]:
    parts = token.split(".")
    if len(parts) != 3:
        raise AssertionError(LIVE_PARITY_TOKEN_HELP)
    padded = parts[1] + "=" * (-len(parts[1]) % 4)
    try:
        payload = json.loads(base64.urlsafe_b64decode(padded))
    except (ValueError, json.JSONDecodeError) as error:
        raise AssertionError(LIVE_PARITY_TOKEN_HELP) from error
    if not isinstance(payload, dict):
        raise AssertionError(LIVE_PARITY_TOKEN_HELP)
    return payload


def require_live_parity_token(token: str | None = None) -> None:
    raw = token if token is not None else (
        os.environ.get("HT_TOKEN") or os.environ.get("HYPERTASKS_JWT_TOKEN") or ""
    )
    if not raw.strip():
        raise AssertionError(LIVE_PARITY_TOKEN_HELP)
    payload = jwt_payload(raw)
    agent_id = payload.get("agentId")
    if not isinstance(agent_id, str) or not agent_id.strip():
        raise AssertionError(LIVE_PARITY_TOKEN_HELP)
    if "exp" in payload:
        raise AssertionError(LIVE_PARITY_TOKEN_HELP)


def last_reply(replies: list[Any]) -> Any:
    return replies[-1]


def merged_context(replies: list[Any]) -> Any:
    catalog = json.loads((ROOT / "src" / "capabilities.json").read_text(encoding="utf-8"))
    return {**replies[0], "projects": replies[1]["projects"], "urlFormats": catalog["urlFormats"]}


def shown_project(replies: list[Any]) -> Any:
    return {"success": True, "project": next(p for p in replies[-1]["projects"] if p["id"] == int(PROJECT))}


def inbox_streams(replies: list[Any]) -> Any:
    reply = dict(replies[-1])
    legacy = reply.pop("notifications", None)
    streams = (reply.get("user_notifications"), legacy)
    reply["user_notifications"] = next((rows for rows in streams if isinstance(rows, list)), [])
    return {"success": True, **reply}


@dataclass(frozen=True)
class ReadCase:
    args: tuple[str, ...]
    expected: Callable[[list[Any]], Any] = last_reply
    ignored_fields: frozenset[str] = frozenset()

    @property
    def name(self) -> str:
        return " ".join(self.args)


READ_CASES = (
    ReadCase(("context",), merged_context),
    ReadCase(("teams", "list"), lambda replies: replies[0]["teams"]),
    ReadCase(("project", "list", "--limit", "2")),
    ReadCase(("project", "show", PROJECT), shown_project),
    ReadCase(("project", "manifest", PROJECT)),
    ReadCase(("project", "playbook", PROJECT)),
    ReadCase(("project", "instructions", PROJECT)),
    ReadCase(("project", "members", PROJECT)),
    ReadCase(("project", "sections", PROJECT)),
    ReadCase(("project", "labels", PROJECT)),
    ReadCase(("labels", "list", "--project", PROJECT)),
    ReadCase(("section", "list", "--project", PROJECT)),
    ReadCase(("fields", "list", "--project", PROJECT)),
    ReadCase(("task", "list", "--project", PROJECT, "--limit", "2")),
    ReadCase(("task", "get", TICKET)),
    ReadCase(("task", "context", TICKET, "--project", PROJECT, "--summary")),
    ReadCase(("task", "tree", "--ticket", TICKET)),
    ReadCase(("task", "relations", TICKET)),
    ReadCase(("task", "related", TICKET)),
    ReadCase(("search", TICKET, "--project", PROJECT), lambda replies: replies[0], frozenset({"link", "description"})),
    ReadCase(("comment", "list", TICKET), lambda replies: {**replies[-1], "has_more": False}),
    ReadCase(("pages", "list", "--project", PROJECT)),
    ReadCase(("skills", "list")),
    ReadCase(("inbox", "list"), inbox_streams),
    ReadCase(("inbox", "composition", "--project", PROJECT)),
    ReadCase(("report", "list", "--project", PROJECT)),
    ReadCase(("time", "running")),
    ReadCase(("time", "report")),
    ReadCase(("view", "list", "--project", PROJECT)),
)


class RecordingProxy(BaseHTTPRequestHandler):
    upstream = DEFAULT_API_URL
    replies: list[Any] = []

    def do_GET(self) -> None:
        headers = {name: value for name, value in self.headers.items() if name.lower() not in {"host", "connection"}}
        try:
            with urlopen(Request(self.upstream + self.path, headers=headers), timeout=60) as reply:
                status, received, body = reply.status, reply.headers, reply.read()
        except HTTPError as error:
            status, received, body = error.code, error.headers, error.read()
        if status == 200:
            self.replies.append(json.loads(body))
        self.send_response(status)
        for name in ("Content-Type", "Retry-After"):
            if received.get(name):
                self.send_header(name, received[name])
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args: object) -> None:
        pass


@contextmanager
def recording_proxy(upstream: str) -> Iterator[str]:
    RecordingProxy.upstream = upstream.rstrip("/")
    server = ThreadingHTTPServer(("127.0.0.1", 0), RecordingProxy)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        server.shutdown()
        server.server_close()


def run(
    cli: list[str],
    args: list[str] | tuple[str, ...],
    *,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [*cli, *args],
        cwd=ROOT,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )


def resolve_rust_cli(explicit: str | None) -> list[str]:
    cli = Path(explicit).expanduser() if explicit else DEFAULT_RUST_CLI
    if not cli.is_file():
        raise AssertionError(f"Rust CLI not found at {cli}; run `cargo build --release --locked` in rust/ first or pass --rust-cli")
    return [str(cli.resolve())]


def parse_json(process: subprocess.CompletedProcess[str], label: str) -> Any:
    if process.returncode != 0:
        raise AssertionError(
            f"{label} exited {process.returncode}\n"
            f"stdout: {process.stdout.strip()}\n"
            f"stderr: {process.stderr.strip()}"
        )
    try:
        return json.loads(process.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(f"{label} did not print JSON: {process.stdout!r}") from error


def run_json(
    cli: list[str],
    args: list[str],
    label: str,
    *,
    env: dict[str, str] | None = None,
) -> Any:
    process = run(cli, args, env=env)
    for delay in (5, 10):
        if "rate limit exceeded" not in (process.stdout + process.stderr).lower():
            break
        time.sleep(delay)
        process = run(cli, args, env=env)
    return parse_json(process, label)


def leaf_catalog(document: dict[str, Any]) -> dict[str, tuple[tuple[tuple[str, bool, bool], ...], tuple[str, ...]]]:
    leaves: dict[str, tuple[tuple[tuple[str, bool, bool], ...], tuple[str, ...]]] = {}

    def visit(command: dict[str, Any], parents: tuple[str, ...]) -> None:
        path = parents + (command["name"],)
        children = command.get("commands", [])
        if children:
            for child in children:
                visit(child, path)
            return
        arguments = tuple(
            (arg["name"], bool(arg["variadic"]), bool(arg["required"]))
            for arg in command.get("arguments", [])
        )
        options = tuple(option["flags"] for option in command.get("options", []))
        leaves[" ".join(path)] = (arguments, options)

    for command in document["commands"]:
        visit(command, ())
    return leaves


def arguments_compatible(
    contract_arguments: tuple[tuple[str, bool, bool], ...],
    rust_arguments: tuple[tuple[str, bool, bool], ...],
) -> bool:
    """Rust may add an optional positional an existing caller simply omits (HTPR-8388)."""
    if len(rust_arguments) < len(contract_arguments):
        return False
    shared = zip(contract_arguments, rust_arguments)
    if any(tuple(contract_arg[:2]) != rust_arg[:2] for contract_arg, rust_arg in shared):
        return False
    return not any(required for _, _, required in rust_arguments[len(contract_arguments) :])


def capabilities(rust_cli: list[str]) -> None:
    contract = json.loads(CAPABILITY_CONTRACT.read_text(encoding="utf-8"))
    rust = leaf_catalog(run_json(rust_cli, ["capabilities", "--json"], "capabilities"))
    missing = sorted(contract.keys() - rust.keys())
    changed = sorted(
        name
        for name in contract.keys() & rust.keys()
        if not arguments_compatible(contract[name]["arguments"], rust[name][0])
        or not set(contract[name]["options"]) <= set(rust[name][1])
    )
    if missing or changed:
        raise AssertionError(
            "the CLI broke the capability contract\n"
            f"missing commands: {missing}\n"
            f"different arguments/options: {changed}"
        )
    print(f"capability contract passed ({len(contract)} commands, {len(rust) - len(contract)} added since)")


def architecture() -> None:
    required = [
        "src/capabilities.json",
        "rust/crates/ht-core/src/config.rs",
        "rust/crates/ht-core/src/error.rs",
        "rust/crates/ht-core/src/http.rs",
        "rust/crates/ht-core/src/lib.rs",
        "rust/crates/ht-core/src/query.rs",
        "rust/crates/ht-cli/src/main.rs",
        "rust/crates/ht-cli/src/discovery.rs",
        "rust/crates/ht-cli/src/output.rs",
        "rust/crates/ht-cli/src/commands/admin.rs",
        "rust/crates/ht-cli/src/commands/agent/mod.rs",
        "rust/crates/ht-cli/src/commands/agents/mod.rs",
        "rust/crates/ht-cli/src/commands/ai.rs",
        "rust/crates/ht-cli/src/commands/auth.rs",
        "rust/crates/ht-cli/src/commands/comment.rs",
        "rust/crates/ht-cli/src/commands/decision.rs",
        "rust/crates/ht-cli/src/commands/draft.rs",
        "rust/crates/ht-cli/src/commands/feedback.rs",
        "rust/crates/ht-cli/src/commands/fields.rs",
        "rust/crates/ht-cli/src/commands/inbox.rs",
        "rust/crates/ht-cli/src/commands/labels.rs",
        "rust/crates/ht-cli/src/commands/messages.rs",
        "rust/crates/ht-cli/src/commands/meta.rs",
        "rust/crates/ht-cli/src/commands/mod.rs",
        "rust/crates/ht-cli/src/commands/pages.rs",
        "rust/crates/ht-cli/src/commands/project.rs",
        "rust/crates/ht-cli/src/commands/report.rs",
        "rust/crates/ht-cli/src/commands/resolve.rs",
        "rust/crates/ht-cli/src/commands/section.rs",
        "rust/crates/ht-cli/src/commands/skills.rs",
        "rust/crates/ht-cli/src/commands/task/mod.rs",
        "rust/crates/ht-cli/src/commands/time.rs",
        "rust/crates/ht-cli/src/commands/user.rs",
        "rust/crates/ht-cli/src/commands/view.rs",
        "rust/crates/ht-cli/src/commands/webhook.rs",
    ]
    missing = [path for path in required if not (ROOT / path).is_file()]
    if missing:
        raise AssertionError(f"missing architecture files: {missing}")
    print("architecture check passed")


def is_dynamic_field(key: str) -> bool:
    lowered = key.lower()
    if lowered in {"id", "ids", "configpath", "correlationid"}:
        return True
    if key.endswith(("Id", "Ids", "At", "Date", "Time", "Timestamp")):
        return True
    return lowered.endswith(("_id", "_ids", "_at", "_date", "_time", "_timestamp"))


def json_type(value: Any) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, list):
        return "array"
    return "object"


def normalize(value: Any, ignored_fields: frozenset[str], key: str = "") -> Any:
    if is_dynamic_field(key):
        return f"<{json_type(value)}>"
    if isinstance(value, dict):
        return {
            child_key: normalize(child, ignored_fields, child_key)
            for child_key, child in sorted(value.items())
            if child_key not in ignored_fields
        }
    if isinstance(value, list):
        children = [normalize(child, ignored_fields, key) for child in value]
        unique = {json.dumps(child, sort_keys=True): child for child in children}
        return [unique[encoded] for encoded in sorted(unique)]
    if key in STABLE_SCALAR_FIELDS:
        return value
    return f"<{json_type(value)}>"


def json_diff(expected: Any, actual: Any) -> str:
    expected_lines = json.dumps(expected, indent=2, sort_keys=True).splitlines()
    actual_lines = json.dumps(actual, indent=2, sort_keys=True).splitlines()
    lines = list(difflib.unified_diff(expected_lines, actual_lines, fromfile="server", tofile="CLI", lineterm=""))
    if len(lines) > 120:
        lines = [*lines[:120], f"... diff truncated ({len(lines) - 120} more lines)"]
    return "\n".join(lines)


def live_reads(rust_cli: list[str], upstream: str) -> None:
    failures: list[str] = []
    with recording_proxy(upstream) as api_url:
        env = {**os.environ, "HYPERTASKS_API_URL": api_url}
        for case in READ_CASES:
            RecordingProxy.replies.clear()
            try:
                actual = normalize(run_json(rust_cli, [*case.args, "--json"], case.name, env=env), case.ignored_fields)
                if not RecordingProxy.replies:
                    raise AssertionError("the CLI sent no request")
                expected = normalize(case.expected(RecordingProxy.replies), case.ignored_fields)
                if actual != expected:
                    failures.append(f"{case.name}: JSON differs from the server reply\n{json_diff(expected, actual)}")
            except AssertionError as error:
                failures.append(f"{case.name}: {error}")
    if failures:
        raise AssertionError("live read failures:\n\n" + "\n\n".join(failures))
    print(f"live read contract passed ({len(READ_CASES)} commands)")


def write_environment(token: str) -> dict[str, str]:
    env = os.environ.copy()
    env["HT_TOKEN"] = token
    env["HYPERTASKS_JWT_TOKEN"] = token
    return env


def write_round_trip(
    cli: list[str], token: str, title: str, label: str
) -> dict[str, Any]:
    env = write_environment(token)
    ticket: str | None = None
    archived = False
    results: dict[str, Any] = {}
    try:
        results["create"] = run_json(
            cli,
            ["tasks", "create", "--project", WRITE_PROJECT, "--title", title, "--json"],
            f"{label} create",
            env=env,
        )
        ticket = results["create"]["task"]["ticketNumber"]
        results["comment"] = run_json(
            cli,
            ["comment", "add", ticket, "--text", "hypertask parity write check", "--json"],
            f"{label} comment",
            env=env,
        )
        results["move"] = run_json(
            cli,
            ["tasks", "move", ticket, "--section", WRITE_SECTION, "--json"],
            f"{label} move",
            env=env,
        )
        results["assign"] = run_json(
            cli,
            ["tasks", "assign", ticket, "--assignee", WRITE_ASSIGNEE, "--json"],
            f"{label} assign",
            env=env,
        )
        results["update"] = run_json(
            cli,
            ["tasks", "update", ticket, "--title", f"{title} updated", "--json"],
            f"{label} update",
            env=env,
        )
        results["archive"] = run_json(
            cli,
            ["tasks", "update", ticket, "--status", "Archive", "--json"],
            f"{label} archive",
            env=env,
        )
        archived = True
        return results
    finally:
        if ticket is not None and not archived:
            active_error = sys.exc_info()[0] is not None
            try:
                run_json(
                    cli,
                    ["tasks", "update", ticket, "--status", "Archive", "--json"],
                    f"{label} cleanup",
                    env=env,
                )
            except (AssertionError, json.JSONDecodeError, OSError) as cleanup_error:
                if not active_error:
                    raise
                print(f"cleanup failed for {ticket}: {cleanup_error}", file=sys.stderr)


def write_contract(rust_cli: list[str], token: str) -> None:
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    results = write_round_trip(rust_cli, token, f"hypertask contract write {stamp}", "CLI")
    failed = [operation for operation, reply in results.items() if reply.get("success") is not True]
    if failed:
        raise AssertionError(f"writes without a success reply: {failed}")
    task = results["create"]["task"]
    if not (task.get("id") and task.get("ticketNumber") and task.get("link", {}).get("url")):
        raise AssertionError(f"create reply lacks id, ticketNumber or link.url: {task}")
    print(f"write contract passed ({len(results)} commands)")


def jwt(agent_id: str) -> str:
    payload = base64.urlsafe_b64encode(
        json.dumps({"agentId": agent_id, "exp": 2_000_000_000}, separators=(",", ":")).encode()
    ).decode().rstrip("=")
    return f"e30.{payload}.signature"


def isolated_env(home: Path, **overrides: str) -> dict[str, str]:
    env = os.environ.copy()
    for key in ("HT_TOKEN", "HYPERTASKS_JWT_TOKEN", "HYPERTASKS_API_URL"):
        env.pop(key, None)
    env["HOME"] = str(home)
    env.update(overrides)
    return env


def assert_status(
    cli: list[str],
    home: Path,
    expected_agent: str,
    expected_api: str,
    *,
    args: tuple[str, ...] = (),
    env_overrides: dict[str, str] | None = None,
) -> None:
    process = run(cli, [*args, "status", "--json"], env=isolated_env(home, **(env_overrides or {})))
    status = json.loads(process.stdout)
    if process.returncode != 8 or status.get("status") != "unverified" or status.get("authenticated") is not False:
        raise AssertionError(f"status did not report an unreachable API as unverified: {process}")
    if status.get("agentId") != expected_agent or status.get("apiUrl") != expected_api:
        raise AssertionError(
            f"status selected agent/api {status.get('agentId')!r}/{status.get('apiUrl')!r}; "
            f"expected {expected_agent!r}/{expected_api!r}"
        )


def write_config(home: Path, agent_id: str, api_url: str) -> None:
    config_dir = home / ".hypertask"
    config_dir.mkdir()
    (config_dir / "config.json").write_text(
        json.dumps({"token": jwt(agent_id), "apiUrl": api_url}), encoding="utf-8"
    )


def auth_matrix(rust_cli: list[str]) -> None:
    saved_api = "https://saved.example.test/api"
    argument_api = "https://argument.example.test/api"
    environment_api = "https://environment.example.test/api"
    cases = (
        ("saved", saved_api, (), {}),
        (
            "argument",
            argument_api,
            ("--token", jwt("argument"), "--api-url", argument_api),
            {"HT_TOKEN": jwt("ht-environment"), "HYPERTASKS_JWT_TOKEN": jwt("jwt-environment")},
        ),
        ("jwt-environment", saved_api, (), {"HYPERTASKS_JWT_TOKEN": jwt("jwt-environment")}),
        ("saved", saved_api, (), {"HT_TOKEN": "", "HYPERTASKS_API_URL": ""}),
        ("saved", environment_api, (), {"HYPERTASKS_API_URL": environment_api}),
        (
            "ht-environment",
            saved_api,
            (),
            {"HT_TOKEN": jwt("ht-environment"), "HYPERTASKS_JWT_TOKEN": jwt("jwt-environment")},
        ),
    )
    with tempfile.TemporaryDirectory(prefix="hypertask-parity-") as directory:
        home = Path(directory)
        write_config(home, "saved", saved_api)
        for agent_id, api_url, args, environment in cases:
            assert_status(rust_cli, home, agent_id, api_url, args=args, env_overrides=environment)
    print("authentication source matrix passed")


def assert_not_json_object(process: subprocess.CompletedProcess[str], label: str) -> None:
    if process.returncode != 0:
        raise AssertionError(f"{label} exited {process.returncode}: {process.stderr.strip()}")
    try:
        parsed = json.loads(process.stdout)
    except json.JSONDecodeError:
        return
    if isinstance(parsed, dict):
        raise AssertionError(f"{label} printed a JSON object")


def human_output(rust_cli: list[str]) -> None:
    with tempfile.TemporaryDirectory(prefix="hypertask-parity-") as directory:
        home = Path(directory)
        write_config(home, "human", "https://saved.example.test/api")
        env = isolated_env(home)
        status = run(rust_cli, ["--human", "status"], env=env)
        if status.returncode != 8 or "authenticated: false" not in status.stdout or "status: unverified" not in status.stdout:
            raise AssertionError(f"offline human status did not report unverified: {status}")
        if status.stdout.lstrip().startswith("{"):
            raise AssertionError("human status printed JSON")
        assert_not_json_object(run(rust_cli, ["capabilities"], env=env), "bare capabilities")
    print("human output checks passed")


def error_shape(stderr: str) -> str:
    cleaned = ANSI_ESCAPE.sub("", stderr)
    missing = re.search(r"missing required argument ['\"]?([^'\"\s]+)", cleaned, re.IGNORECASE)
    if not missing:
        missing = re.search(r"required argument:\s*([^\s]+)", cleaned, re.IGNORECASE)
    if not missing:
        missing = re.search(r"required arguments were not provided:\s*<([^>\s]+)>", cleaned, re.IGNORECASE)
    if missing:
        return f"missing-required-argument:{missing.group(1)}"
    if re.search(r"unknown command|command not found|command does not exist|UnknownCommand|not a valid subcommand", cleaned, re.IGNORECASE):
        return "unknown-command"
    return "unclassified"


def negative_cases(rust_cli: list[str]) -> None:
    cases = (
        (("task", "get"), "missing-required-argument:ticket-or-task-id"),
        (("project", "show"), "missing-required-argument:project-id"),
        (("comment", "list"), "missing-required-argument:ticket-or-task-id"),
        (("task", "does-not-exist"), "unknown-command"),
    )
    with tempfile.TemporaryDirectory(prefix="hypertask-parity-") as directory:
        home = Path(directory)
        write_config(home, "negative", "https://saved.example.test/api")
        env = isolated_env(home)
        failures: list[str] = []
        for case, expected_shape in cases:
            result = run(rust_cli, [*case, "--json"], env=env)
            shape = error_shape(result.stderr)
            if result.returncode != 2 or shape != expected_shape or "Next:" not in result.stderr:
                failures.append(
                    f"{' '.join(case)}: {result.returncode}/{shape}, expected 2/{expected_shape} with Next"
                )
        if failures:
            raise AssertionError("negative case failures:\n" + "\n".join(failures))
    print(f"negative cases passed ({len(cases)} cases)")


def main() -> int:
    parser = argparse.ArgumentParser()
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--capabilities-only", action="store_true")
    modes.add_argument("--architecture-only", action="store_true")
    modes.add_argument("--write", action="store_true")
    parser.add_argument("--token", help="JWT for --write; defaults to HT_TOKEN or HYPERTASKS_JWT_TOKEN")
    parser.add_argument("--rust-cli", help="Rust CLI executable path")
    options = parser.parse_args()
    # The live server names the latest release, and an older build under test would replace itself with it.
    os.environ["HYPERTASK_NO_AUTO_UPDATE"] = "1"
    try:
        if options.architecture_only:
            architecture()
            return 0
        write_token = None
        if options.write:
            write_token = options.token or os.environ.get("HT_TOKEN") or os.environ.get("HYPERTASKS_JWT_TOKEN")
            if not write_token:
                parser.error("--write requires --token, HT_TOKEN, or HYPERTASKS_JWT_TOKEN")
        rust_cli = resolve_rust_cli(options.rust_cli)
        capabilities(rust_cli)
        if options.write:
            assert write_token is not None
            write_contract(rust_cli, write_token)
        elif not options.capabilities_only:
            auth_matrix(rust_cli)
            human_output(rust_cli)
            negative_cases(rust_cli)
            require_live_parity_token()
            live_reads(rust_cli, os.environ.get("HYPERTASKS_API_URL") or DEFAULT_API_URL)
    except (AssertionError, json.JSONDecodeError, OSError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
