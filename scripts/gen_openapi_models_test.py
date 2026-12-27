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


class TypeRulesTest(unittest.TestCase):
    def setUp(self):
        point = {"type": "object", "properties": {"x": {"type": "number"}}, "required": ["x"]}
        line = {"type": "object", "properties": {
            "from": {"$ref": "#/components/schemas/Point"},
            "next": {"type": "array", "items": {"$ref": "#/components/schemas/Line"}},
        }}
        schemas = {"Point": point, "Line": line, "Name": {"type": "string"}, "ProblemDetails": point}
        self.generator = gen.Generator({"components": {"schemas": schemas}})

    def kind(self, schema, name="value"):
        return self.generator.type_of(schema, name, "Owner")

    def test_a_ref_is_the_named_struct_generated_once(self):
        ref = {"$ref": "#/components/schemas/Point"}
        self.assertEqual(self.kind(ref), "Point")
        self.assertEqual(self.kind({"type": "array", "items": ref}), "Vec<Point>")
        self.assertEqual(list(self.generator.types), ["Point"])
        self.assertIn("    pub x: f64,\n", self.generator.types["Point"])

    def test_a_ref_to_itself_a_plain_type_or_a_listed_model_ends(self):
        self.assertEqual(self.kind({"$ref": "#/components/schemas/Line"}), "Line")
        self.assertIn("    pub next: Option<Vec<Line>>,\n", self.generator.types["Line"])
        self.assertEqual(self.kind({"$ref": "#/components/schemas/Name"}), "String")
        self.assertEqual(self.kind({"$ref": "#/components/schemas/ProblemDetails"}), "ProblemDetails")
        self.assertNotIn("ProblemDetails", self.generator.types)
        with self.assertRaisesRegex(gen.SpecError, "the spec has no #/components/schemas/Gone"):
            self.kind({"$ref": "#/components/schemas/Gone"})

    def test_a_struct_with_a_number_has_no_eq(self):
        self.assertEqual(self.kind({"type": "number"}), "f64")
        self.assertEqual(self.kind({"type": ["number", "null"]}), "Patch<f64>")
        self.kind({"$ref": "#/components/schemas/Line"})
        for name in ("Point", "Line"):
            self.assertIn("PartialEq, Serialize", self.generator.types[name])
        self.assertIn("PartialEq, Eq, Serialize", self.generator.struct("Plain", [gen.Field("a", "Value", True)]))

    def test_untyped_schemas_and_unions_without_text_are_reported_values(self):
        union = [{"type": "integer"}, {"type": "boolean"}]
        for schema in ({"description": "Any value"}, {"type": "null"}, {"anyOf": union}, {"oneOf": union}):
            self.assertEqual(self.kind(schema), "Value")
        self.assertEqual(self.kind({"type": "array"}), "Vec<Value>")
        self.assertEqual(len(self.generator.fallbacks), 5)
        self.assertEqual(self.generator.fallbacks[0], "Owner.value: no type in the spec")
        self.assertEqual(self.generator.fallbacks[2], "Owner.value: a union without text")

    def test_known_shapes_are_not_fallbacks(self):
        self.assertEqual(self.kind({"type": "object"}), "Map<String, Value>")
        self.assertEqual(self.kind({"anyOf": [{"type": "string"}, {"type": "integer"}]}), "String")
        self.assertEqual(self.kind({}, "status"), "String")
        self.assertEqual(self.generator.fallbacks, [])
        for schema in (None, {"type": "tuple"}):
            with self.assertRaises(gen.SpecError):
                self.kind(schema)

    def test_the_real_spec_gives_the_follow_and_lease_requests(self):
        generator = gen.Generator(json.loads(gen.SPEC.read_text(encoding="utf-8")))
        text = generator.render()
        follow = text.split("pub struct FollowTaskRequest {")[1].split("}")[0]
        self.assertIn("    pub action: Action,\n", follow)
        self.assertIn('    #[serde(rename = "taskId")]\n    pub task_id: TaskId,\n', follow)
        self.assertIn("    pub remind_at: Option<String>,\n", follow)
        self.assertIn("    pub ttl_seconds: Option<u64>,\n", text)
        self.assertEqual(generator.fallbacks, [
            "ClaimLeaseRequest.lease_token: no type in the spec",
            "ReleaseLeaseRequest.lease_token: no type in the spec",
        ])

    def test_the_real_spec_gives_the_assign_section_and_time_requests(self):
        text = gen.Generator(json.loads(gen.SPEC.read_text(encoding="utf-8"))).render()
        for name, field in [
            ("AssignRequest", "intent: Option<Intent>"), ("CreateSectionRequest", "after_section_id: Option<u64>"),
            ("UpdateSectionRequest", "is_done: Patch<bool>"), ("UpdateSectionRequest", "auto_assign: Patch<Value>"),
            ("LogTimeRequest", "note: Patch<String>"), ("UpdateTimeRequest", "timezone_offset_minutes: Option<i64>"),
        ]:
            self.assertIn(f"    pub {field},", text.split(f"pub struct {name} {{")[1].split("\n}")[0])


if __name__ == "__main__":
    unittest.main()
