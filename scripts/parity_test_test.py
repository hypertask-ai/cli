#!/usr/bin/env python3

import base64
import contextlib
import importlib.util
import io
import os
import sys
import unittest
from pathlib import Path
from unittest import mock


SPEC = importlib.util.spec_from_file_location(
    "parity_test", Path(__file__).with_name("parity_test.py")
)
assert SPEC is not None and SPEC.loader is not None
parity_test = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = parity_test
SPEC.loader.exec_module(parity_test)


class ParityTest(unittest.TestCase):
    def test_read_cases_use_agent_readable_endpoints(self) -> None:
        self.assertNotIn(("agents", "list"), [case.args for case in parity_test.READ_CASES])

    def test_normalize_ignores_values_but_keeps_keys_and_types(self) -> None:
        left = {"success": True, "task": {"id": 1, "title": "control"}}
        right = {"success": True, "task": {"id": 2, "title": "rust"}}
        wrong = {"success": True, "task": {"id": "2", "title": "rust"}}

        self.assertEqual(
            parity_test.normalize(left, frozenset()),
            parity_test.normalize(right, frozenset()),
        )
        self.assertNotEqual(
            parity_test.normalize(left, frozenset()),
            parity_test.normalize(wrong, frozenset()),
        )

    def test_write_round_trip_runs_every_write_and_archives(self) -> None:
        responses = [
            {"success": True, "task": {"ticketNumber": "HTPR-1"}},
            {"success": True, "comment": {"id": 1}},
            {"success": True},
            {"success": True},
            {"success": True},
            {"success": True},
        ]
        with mock.patch.object(parity_test, "run_json", side_effect=responses) as run_json:
            result = parity_test.write_round_trip(["cli"], "token", "throwaway", "test")

        self.assertEqual(
            list(result), ["create", "comment", "move", "assign", "update", "archive"]
        )
        self.assertEqual(
            run_json.call_args_list[-1].args[1],
            ["tasks", "update", "HTPR-1", "--status", "Archive", "--json"],
        )

    def test_write_round_trip_archives_after_an_intermediate_failure(self) -> None:
        responses = [
            {"success": True, "task": {"ticketNumber": "HTPR-2"}},
            AssertionError("comment failed"),
            {"success": True},
        ]
        with mock.patch.object(parity_test, "run_json", side_effect=responses) as run_json:
            with self.assertRaisesRegex(AssertionError, "comment failed"):
                parity_test.write_round_trip(["cli"], "token", "throwaway", "test")

        self.assertEqual(
            run_json.call_args_list[-1].args[1],
            ["tasks", "update", "HTPR-2", "--status", "Archive", "--json"],
        )

    def test_write_parity_rejects_a_shape_difference(self) -> None:
        node = {"create": {"success": True, "task": {"link": {"url": "x"}}}}
        rust = {"create": {"success": True, "task": {}}}
        with mock.patch.object(parity_test, "write_round_trip", side_effect=[node, rust]):
            with self.assertRaisesRegex(AssertionError, "create: JSON shape differs"):
                parity_test.write_parity(["node"], ["rust"], "token")

    def test_live_parity_token_requires_a_non_expiring_agent_jwt(self) -> None:
        agent = (
            "header."
            + base64.urlsafe_b64encode(
                b'{"agentId":"582e3d15-9b51-433c-a1af-904e6116c446"}'
            ).decode().rstrip("=")
            + ".sig"
        )
        personal = (
            "header."
            + base64.urlsafe_b64encode(
                b'{"userId":6,"exp":1780000000}'
            ).decode().rstrip("=")
            + ".sig"
        )

        parity_test.require_live_parity_token(agent)
        with self.assertRaisesRegex(AssertionError, "non-expiring agent JWT"):
            parity_test.require_live_parity_token(personal)
        with self.assertRaisesRegex(AssertionError, "non-expiring agent JWT"):
            parity_test.require_live_parity_token("")
        with self.assertRaisesRegex(AssertionError, "non-expiring agent JWT"):
            parity_test.require_live_parity_token("not-a-jwt")

    def test_actionable_unknown_command_keeps_the_parity_error_shape(self) -> None:
        stderr = (
            "valid commands: list get\n"
            "hypertask: that command does not exist\n"
            "Next: choose one of the valid commands listed above.\n"
        )
        self.assertEqual(parity_test.error_shape(stderr), "unknown-command")

    def test_error_shape_names_the_missing_argument_in_every_wording(self) -> None:
        for stderr in (
            "error: missing required argument 'project-id'",
            "required argument: project-id\nNext: run the same command with --help.",
            "the following required arguments were not provided:\n  <project-id>\nNext: run the same command with --help.",
        ):
            self.assertEqual(parity_test.error_shape(stderr), "missing-required-argument:project-id")

    def test_arguments_allow_an_extra_optional_rust_positional(self) -> None:
        node = (("ticket-or-task-id", False, True),)
        self.assertTrue(parity_test.arguments_compatible(node, node))
        self.assertTrue(
            parity_test.arguments_compatible(node, (("ticket-or-task-id", False, True), ("section", False, False)))
        )
        self.assertFalse(
            parity_test.arguments_compatible(node, (("ticket-or-task-id", False, True), ("section", False, True)))
        )
        self.assertFalse(parity_test.arguments_compatible(node, ()))
        self.assertFalse(
            parity_test.arguments_compatible(node, (("ticket", False, True), ("section", False, False)))
        )
        self.assertFalse(
            parity_test.arguments_compatible(node, (("ticket-or-task-id", True, True), ("section", False, False)))
        )

    def test_write_mode_requires_an_explicit_token(self) -> None:
        environment = {"HT_TOKEN": "", "HYPERTASKS_JWT_TOKEN": ""}
        with mock.patch.dict(os.environ, environment, clear=False):
            with mock.patch.object(sys, "argv", ["parity_test.py", "--write"]):
                with contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as error:
                        parity_test.main()

        self.assertEqual(error.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
