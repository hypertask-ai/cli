#!/usr/bin/env python3

import contextlib
import copy
import io
import json
import unittest
from unittest import mock

import gen_openapi_models as gen


class LiveCheckTest(unittest.TestCase):
    def setUp(self):
        self.local = json.loads(gen.SPEC.read_text(encoding="utf-8"))
        self.live = copy.deepcopy(self.local)
        self.title = self.live["paths"]["/api/mcp/projects/{projectId}"]["patch"]["requestBody"]["content"][
            "application/json"]["schema"]["properties"]["title"]

    def check(self):
        output = io.StringIO()
        with mock.patch.object(gen, "fetch", return_value=self.live), \
                contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            return gen.check_live("live"), output.getvalue()

    def test_wording_and_a_copy_ahead_of_live_pass(self):
        self.title["description"] = "New wording"
        self.assertEqual(self.check()[0], 0)
        del self.live["paths"]["/api/mcp/tasks"]
        code, output = self.check()
        self.assertEqual(code, 0)
        self.assertIn("are not live", output)

    def test_a_new_route_or_a_changed_type_on_live_fails(self):
        self.live["paths"]["/api/mcp/new"] = {"get": {"parameters": [{"name": "q", "in": "query"}]}}
        self.title["type"] = "integer"
        code, output = self.check()
        self.assertEqual(code, 1)
        self.assertIn("+ GET /api/mcp/new query q\n", output)
        self.assertIn("+ PATCH /api/mcp/projects/{projectId} body application/json.title: integer\n", output)
        self.assertIn("- PATCH /api/mcp/projects/{projectId} body application/json.title: string\n", output)


if __name__ == "__main__":
    unittest.main()
