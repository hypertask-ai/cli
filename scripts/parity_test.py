#!/usr/bin/env python3
"""Read-only behavioral parity checks for the Node and Rust Hypertask CLIs."""

from __future__ import annotations

import argparse
import base64
import difflib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_RUST_CLI = ROOT / "rust" / "target" / "release" / "hypertask"
PROJECT = os.environ.get("HYPERTASK_PARITY_PROJECT", "15")
TICKET = os.environ.get("HYPERTASK_PARITY_TICKET", "HTPR-5783")
WRITE_PROJECT = "15"
WRITE_SECTION = "In Progress"
WRITE_ASSIGNEE = "6"
DERIVED_NODE_FIELDS = frozenset({"has_more", "next_offset", "nextCursor", "link", "uniqueIndex"})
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


@dataclass(frozen=True)
class ReadCase:
    args: tuple[str, ...]
    ignored_fields: frozenset[str] = DERIVED_NODE_FIELDS

    @property
    def name(self) -> str:
        return " ".join(self.args)

READ_CASES = (
    ReadCase(("context",), DERIVED_NODE_FIELDS | {"urlFormats"}),
    ReadCase(("teams", "list")),
    ReadCase(("project", "list", "--limit", "2")),
    ReadCase(("project", "show", PROJECT)),
    ReadCase(("project", "manifest", PROJECT)),
    ReadCase(("project", "playbook", PROJECT)),
    ReadCase(("project", "instructions", PROJECT)),
    ReadCase(("project", "members", PROJECT)),
    ReadCase(("project", "sections", PROJECT)),
    ReadCase(("project", "labels", PROJECT), DERIVED_NODE_FIELDS | {"projectId"}),
    ReadCase(("labels", "list", "--project", PROJECT), DERIVED_NODE_FIELDS | {"projectId"}),
    ReadCase(("section", "list", "--project", PROJECT)),
    ReadCase(("fields", "list", "--project", PROJECT)),
    ReadCase(("task", "list", "--project", PROJECT, "--limit", "2")),
    ReadCase(("task", "get", TICKET)),
    ReadCase(("task", "context", TICKET, "--project", PROJECT, "--summary")),
    ReadCase(("task", "tree", "--ticket", TICKET)),
    ReadCase(("task", "relations", TICKET)),
    ReadCase(("task", "related", TICKET)),
    ReadCase(("search", TICKET, "--project", PROJECT), DERIVED_NODE_FIELDS | {"limit", "offset"}),
    ReadCase(("comment", "list", TICKET)),
    ReadCase(("pages", "list", "--project", PROJECT)),
    ReadCase(("skills", "list")),
    ReadCase(("inbox", "list")),
    ReadCase(("inbox", "composition", "--project", PROJECT)),
    ReadCase(("report", "list", "--project", PROJECT)),
    ReadCase(("time", "running")),
    ReadCase(("time", "report")),
    ReadCase(("view", "list", "--project", PROJECT)),
)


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


def resolve_node_cli(explicit: str | None) -> list[str]:
    configured = explicit or os.environ.get("HYPERTASK_NODE_BIN")
    if configured:
        return shlex.split(configured)

    installed = shutil.which("hypertask-node")
    if installed:
        return [installed]

    cli_root = Path.home() / "projects" / "hypertask-mcp" / "CLI"
    tsx = cli_root / "node_modules" / ".bin" / "tsx"
    source = cli_root / "cli_anything" / "hypertask" / "hypertask_cli.ts"
    if tsx.is_file() and source.is_file():
        return [str(tsx), str(source)]

    raise AssertionError(
        "Node CLI not found; set HYPERTASK_NODE_BIN to its executable command"
    )


def resolve_rust_cli(explicit: str | None) -> list[str]:
    cli = Path(explicit).expanduser() if explicit else DEFAULT_RUST_CLI
    if not cli.is_file():
        raise AssertionError(f"Rust CLI not found at {cli}; run `cargo build --manifest-path rust/Cargo.toml --release --locked` first or pass --rust-cli")
    return [str(cli.resolve())]


def reject_same_executable(node_cli: list[str], rust_cli: list[str]) -> None:
    node_executable = shutil.which(node_cli[0]) or node_cli[0]
    if Path(node_executable).resolve() == Path(rust_cli[0]).resolve():
        raise AssertionError("Node and Rust CLI commands resolve to the same executable")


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
        # Compare names and variadic only. Rust may loosen required=True to
        # False when a flag mode (e.g. task unassign --all) makes the
        # positional optional; that is still a Node-compatible catalog.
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
    node_arguments: tuple[tuple[str, bool, bool], ...],
    rust_arguments: tuple[tuple[str, bool, bool], ...],
) -> bool:
    """Rust may add an optional positional a Node caller simply omits (HTPR-8388)."""
    if len(rust_arguments) < len(node_arguments):
        return False
    shared = zip(node_arguments, rust_arguments)
    if any(node_arg[:2] != rust_arg[:2] for node_arg, rust_arg in shared):
        return False
    return not any(required for _, _, required in rust_arguments[len(node_arguments) :])


def capabilities(node_cli: list[str], rust_cli: list[str]) -> None:
    node = leaf_catalog(run_json(node_cli, ["capabilities", "--json"], "Node capabilities"))
    rust = leaf_catalog(run_json(rust_cli, ["capabilities", "--json"], "Rust capabilities"))
    missing = sorted(node.keys() - rust.keys())
    # The Node CLI is retired, so the Rust CLI is the living catalog: every
    # Node option must still exist in Rust, but Rust-only options (added after
    # the frozen 2.0.6 reference, e.g. task update --add-labels) are progress,
    # not drift.
    changed = []
    supersets = 0
    for name in node.keys() & rust.keys():
        node_arguments, node_options = node[name]
        rust_arguments, rust_options = rust[name]
        if not arguments_compatible(node_arguments, rust_arguments) or not set(node_options) <= set(rust_options):
            changed.append(name)
        elif node_options != rust_options:
            supersets += 1
    if missing or changed:
        raise AssertionError(
            "capability catalogs differ\n"
            f"missing in Rust: {missing}\n"
            f"different arguments/options: {changed}"
        )
    print(
        f"capability parity passed ({len(node)} Node leaves, "
        f"{len(rust) - len(node)} additional Rust leaves, "
        f"{supersets} Rust-option supersets)"
    )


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


def json_diff(node: Any, rust: Any) -> str:
    node_lines = json.dumps(node, indent=2, sort_keys=True).splitlines()
    rust_lines = json.dumps(rust, indent=2, sort_keys=True).splitlines()
    lines = list(difflib.unified_diff(node_lines, rust_lines, fromfile="Node", tofile="Rust", lineterm=""))
    if len(lines) > 120:
        lines = [*lines[:120], f"... diff truncated ({len(lines) - 120} more lines)"]
    return "\n".join(lines)


def read_only_parity(node_cli: list[str], rust_cli: list[str]) -> None:
    failures: list[str] = []
    for case in READ_CASES:
        try:
            node = normalize(run_json(node_cli, [*case.args, "--json"], f"Node {case.name}"), case.ignored_fields)
            rust = normalize(run_json(rust_cli, [*case.args, "--json"], f"Rust {case.name}"), case.ignored_fields)
            if node != rust:
                failures.append(f"{case.name}: JSON differs\n{json_diff(node, rust)}")
        except AssertionError as error:
            failures.append(f"{case.name}: {error}")
    if failures:
        raise AssertionError("read-only parity failures:\n\n" + "\n\n".join(failures))
    print(f"read-only JSON parity passed ({len(READ_CASES)} commands)")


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


def write_parity(node_cli: list[str], rust_cli: list[str], token: str) -> None:
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    node = write_round_trip(
        node_cli, token, f"hypertask parity write {stamp} control", "Node"
    )
    rust = write_round_trip(
        rust_cli, token, f"hypertask parity write {stamp} rust", "Rust"
    )
    failures: list[str] = []
    for operation in node:
        node_shape = normalize(node[operation], frozenset())
        rust_shape = normalize(rust[operation], frozenset())
        if node_shape != rust_shape:
            failures.append(f"{operation}: JSON shape differs\n{json_diff(node_shape, rust_shape)}")
    if failures:
        raise AssertionError("write parity failures:\n\n" + "\n\n".join(failures))
    print(f"write parity passed ({len(node)} commands)")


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
    if process.returncode != 0:
        # The native CLI verifies fake .test credentials; the frozen Node reference does not.
        if process.returncode != 4 or status.get("status") != "unverified" or status.get("authenticated") is not False:
            raise AssertionError(f"status failed unexpectedly: {process.stderr}")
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


def auth_matrix(node_cli: list[str], rust_cli: list[str]) -> None:
    saved_api = "https://saved.example.test/api"
    argument_api = "https://argument.example.test/api"
    environment_api = "https://environment.example.test/api"
    shared_cases = (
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
    )
    with tempfile.TemporaryDirectory(prefix="hypertask-parity-") as directory:
        home = Path(directory)
        write_config(home, "saved", saved_api)
        for cli in (node_cli, rust_cli):
            for agent_id, api_url, args, environment in shared_cases:
                assert_status(cli, home, agent_id, api_url, args=args, env_overrides=environment)
        assert_status(
            rust_cli,
            home,
            "ht-environment",
            saved_api,
            env_overrides={"HT_TOKEN": jwt("ht-environment"), "HYPERTASKS_JWT_TOKEN": jwt("jwt-environment")},
        )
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
        if status.returncode != 4 or "authenticated: false" not in status.stdout or "status: unverified" not in status.stdout:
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


def negative_cases(node_cli: list[str], rust_cli: list[str]) -> None:
    cases = (
        (("task", "get"), 2),
        (("project", "show"), 2),
        (("comment", "list"), 2),
        (("task", "does-not-exist"), 1),
    )
    with tempfile.TemporaryDirectory(prefix="hypertask-parity-") as directory:
        home = Path(directory)
        write_config(home, "negative", "https://saved.example.test/api")
        env = isolated_env(home)
        failures: list[str] = []
        for case, expected_rust_code in cases:
            node = run(node_cli, [*case, "--json"], env=env)
            rust = run(rust_cli, [*case, "--json"], env=env)
            node_shape = error_shape(node.stderr)
            rust_shape = error_shape(rust.stderr)
            if (
                rust.returncode != expected_rust_code
                or node_shape != rust_shape
                or node_shape == "unclassified"
                or "Next:" not in rust.stderr
            ):
                failures.append(
                    f"{' '.join(case)}: Node={node.returncode}/{node_shape}, "
                    f"Rust={rust.returncode}/{rust_shape}, expected Rust={expected_rust_code} with Next"
                )
        if failures:
            raise AssertionError("negative parity failures:\n" + "\n".join(failures))
    print(f"negative parity passed ({len(cases)} cases)")


def main() -> int:
    parser = argparse.ArgumentParser()
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--capabilities-only", action="store_true")
    modes.add_argument("--architecture-only", action="store_true")
    modes.add_argument("--write", action="store_true")
    parser.add_argument("--token", help="JWT for --write; defaults to HT_TOKEN or HYPERTASKS_JWT_TOKEN")
    parser.add_argument("--node-cli", help="Node CLI executable command")
    parser.add_argument("--rust-cli", help="Rust CLI executable path")
    options = parser.parse_args()
    try:
        if options.architecture_only:
            architecture()
            return 0
        write_token = None
        if options.write:
            write_token = options.token or os.environ.get("HT_TOKEN") or os.environ.get("HYPERTASKS_JWT_TOKEN")
            if not write_token:
                parser.error("--write requires --token, HT_TOKEN, or HYPERTASKS_JWT_TOKEN")
        node_cli = resolve_node_cli(options.node_cli)
        rust_cli = resolve_rust_cli(options.rust_cli)
        reject_same_executable(node_cli, rust_cli)
        capabilities(node_cli, rust_cli)
        if options.write:
            assert write_token is not None
            write_parity(node_cli, rust_cli, write_token)
        elif not options.capabilities_only:
            require_live_parity_token()
            read_only_parity(node_cli, rust_cli)
            auth_matrix(node_cli, rust_cli)
            human_output(rust_cli)
            negative_cases(node_cli, rust_cli)
    except (AssertionError, json.JSONDecodeError, OSError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
