#!/usr/bin/env python3
"""Generate rust/crates/ht-api/src/generated.rs from spec/openapi.json.

Run without arguments to write the file, or with --check to fail when it is out of date.
--check-live compares spec/openapi.json with the live spec and fails when the live one has something the copy lacks.
The tables below hold everything the spec cannot say. An entry that no longer fits the spec stops the run.
"""

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import sys
import time
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parent.parent
SPEC = ROOT / "spec/openapi.json"
OUTPUT = ROOT / "rust/crates/ht-api/src/generated.rs"
LIVE_URL = "https://app.hypertask.ai/openapi.json"
FETCH_ATTEMPTS = 3
SHOWN_CHANGES = 60

# Fields with a type of their own in every model.
SHARED_TYPES = {
    "project_id": "BoardId",
    "task_id": "TaskId",
    "parent_task_id": "TaskId",
    "ticket_number": "TicketKey",
    "reply_to_comment_id": "CommentId",
    # The CLI forwards the user's text, so the server names the accepted values.
    "status": "String",
    "kind": "String",
    "sort_order": "String",
    "sort_by": "String",
}

# Schema keys that say nothing about the type.
ANNOTATIONS = {"title", "description", "default", "example", "examples"}


@dataclass(frozen=True)
class Model:
    name: str
    method: str
    path: str
    # Types that replace the one the spec gives.
    types: dict = field(default_factory=dict)
    # Fields the server accepts and the CLI sends, but the spec does not list.
    extra: dict = field(default_factory=dict)
    # Spec fields left out of the model.
    skip: tuple = ()
    # Query parameters that lead, in the order the CLI has always sent them.
    order: tuple = ()


MODELS = [
    Model(
        "CreateTaskRequest", "post", "/api/mcp/tasks/create",
        types={"labels": "Vec<LabelId>", "assignee": "Vec<i64>"},
        extra={"dry_run": "bool"},
    ),
    Model(
        "UpdateTaskRequest", "post", "/api/mcp/tasks/update",
        # The server detaches a task from its parent on null.
        types={"labels": "Vec<LabelId>", "assignee": "Vec<i64>", "parent_task_id": "Patch<TaskId>"},
        extra={"pull_request_url": "String", "add_labels": "Vec<LabelId>", "remove_labels": "Vec<LabelId>"},
    ),
    Model("FollowTaskRequest", "post", "/api/mcp/tasks/follow", types={"taskId": "TaskId"}),
    # The spec says `number`, but a lease lasts whole seconds.
    Model("ClaimLeaseRequest", "post", "/api/mcp/tasks/lease/claim", types={"ttl_seconds": "u64"}),
    Model("ReleaseLeaseRequest", "post", "/api/mcp/tasks/lease/release"),
    Model("AssignRequest", "post", "/api/mcp/assignees/assign"),
    Model("CreateSectionRequest", "post", "/api/mcp/projects/{projectId}/sections"),
    Model(
        "UpdateSectionRequest", "patch", "/api/mcp/projects/{projectId}/sections/{sectionId}",
        # A user id goes out as a number, an agent id as text, and null clears the rule.
        types={"auto_assign": "Patch<Value>"},
    ),
    # Start, stop, pause, resume and status all take this body.
    Model("TimerRequest", "post", "/api/mcp/time/start"),
    Model("LogTimeRequest", "post", "/api/mcp/time/log", types={"minutes": "i64"}),
    Model(
        "UpdateTimeRequest", "post", "/api/mcp/time/update",
        # The spec says `number` for the offset, but it is whole minutes.
        types={"entry_id": "i64", "minutes": "i64", "timezone_offset_minutes": "i64"},
    ),
    Model("DeleteTimeRequest", "post", "/api/mcp/time/delete", types={"entry_id": "i64"}),
    Model("CreateCommentRequest", "post", "/api/mcp/comments"),
    Model(
        "ListTasksQuery", "get", "/api/mcp/tasks",
        types={"offset": "String", "created_by": "String"},
        # Aliases of project_id, and the filters that ListArgs adds as `filter.<key>`.
        skip=("boardId", "board_id", "project", "projectId", "filter"),
        order=("project_id", "created_by", "sort_by", "sort_order", "status", "assigned_to", "section", "priority",
               "labels", "has_due_date", "limit", "offset"),
    ),
    Model(
        "ListProjectsQuery", "get", "/api/mcp/projects",
        types={"offset": "String"},
        skip=("filter",),
        order=("status", "limit", "offset"),
    ),
    Model("UpdateProjectRequest", "patch", "/api/mcp/projects/{projectId}"),
    Model("UpdateInstructionsRequest", "put", "/api/mcp/projects/{projectId}/instructions"),
    Model("ImproveTextRequest", "post", "/api/mcp/ai/improve"),
    Model("NotificationIdsRequest", "post", "/api/mcp/inbox/archive", types={"notification_ids": "Vec<i64>"}),
    Model("CreateKeyRequest", "post", "/api/mcp/admin/keys", types={"scope": "String", "expiresInDays": "i64"}),
    Model("RevokeKeyRequest", "delete", "/api/mcp/admin/keys"),
    Model("MintTokenRequest", "post", "/api/mcp/admin/tokens", types={"expires_in_days": "i64"}),
    Model("RevokeTokenRequest", "delete", "/api/mcp/admin/tokens"),
    Model(
        "ProblemDetails", "schema", "ProblemDetails",
        types={"status": "u16", "success": "bool", "allowed_values": "Vec<Value>"},
    ),
]


class SpecError(Exception):
    pass


@dataclass(frozen=True)
class Field:
    wire: str
    kind: str
    required: bool

    @property
    def name(self):
        name = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", self.wire).lower()
        return "r#type" if name == "type" else name


def pascal(text):
    return "".join(part[:1].upper() + part[1:] for part in re.split(r"[^A-Za-z0-9]+", text))


class Generator:
    def __init__(self, spec):
        self.spec = spec
        self.types = {}
        # Fields that became `Value` because the spec gives no single type.
        self.fallbacks = []
        # Structs that hold an f64, which has no `Eq`.
        self.inexact = set()
        self.open_refs = set()

    def render(self):
        models = [self.model(model) for model in MODELS]
        body = "\n".join([*self.types.values(), *models])
        ids = [name for name in ("BoardId", "CommentId", "TaskId", "TicketKey") if re.search(rf"\b{name}\b", body)]
        json_types = [name for name in ("Map", "Value") if re.search(rf"\b{name}\b", body)]
        json_types = json_types[0] if len(json_types) == 1 else f"{{{', '.join(json_types)}}}"
        return (
            "//! Generated from `spec/openapi.json` by `scripts/gen_openapi_models.py`. Do not edit.\n\n"
            "use ht_core::Query;\n"
            f"use ht_core::ids::{{{', '.join(ids)}}};\n"
            "use serde::{Deserialize, Serialize};\n"
            f"use serde_json::{json_types};\n\n"
            "use crate::tasks::{LabelId, Patch};\n\n"
        ) + body

    def model(self, model):
        source = self.spec["components"]["schemas"] if model.method == "schema" else self.spec["paths"]
        try:
            operation = source[model.path] if model.method == "schema" else source[model.path][model.method]
        except KeyError:
            raise SpecError(f"the spec has no {model.method.upper()} {model.path}") from None
        if model.method == "schema":
            schemas, required = operation["properties"], set(operation.get("required", []))
        elif model.method == "get":
            schemas = {item["name"]: item.get("schema") for item in operation["parameters"] if item["in"] == "query"}
            required = {item["name"] for item in operation["parameters"] if item.get("required")}
        else:
            schema = operation["requestBody"]["content"]["application/json"]["schema"]
            schemas, required = schema["properties"], set(schema.get("required", []))
        for name in [*model.types, *model.skip]:
            if name not in schemas:
                raise SpecError(f"{model.name}: the spec has no field {name}; drop it from the generator's tables")
        for name in model.extra:
            if name in schemas:
                raise SpecError(f"{model.name}: the spec now lists {name}; drop it from `extra`")
        fields = [
            Field(name, model.types.get(name) or self.type_of(schema, name, model.name), name in required)
            for name, schema in schemas.items() if name not in model.skip
        ]
        fields += [Field(name, kind, False) for name, kind in model.extra.items()]
        if model.method == "get":
            return self.query(model, fields, required)
        return self.struct(model.name, fields)

    def type_of(self, schema, name, owner):
        where = f"{owner}.{name}"
        if schema is None:
            raise SpecError(f"{where}: no schema")
        if name in SHARED_TYPES:
            return SHARED_TYPES[name]
        if "$ref" in schema:
            return self.reference(schema["$ref"], where)
        if branches := schema.get("anyOf") or schema.get("oneOf"):
            return self.union(branches, where)
        kind = schema.get("type")
        if not schema.keys() - ANNOTATIONS or kind == "null":
            return self.fallback(where, "no type in the spec")
        if isinstance(kind, list):
            if len(kind) == 2 and "null" in kind:
                other = next(item for item in kind if item != "null")
                return f"Patch<{self.type_of({**schema, 'type': other}, name, owner)}>"
        elif kind == "string":
            return self.enum(pascal(name), schema["enum"], where) if "enum" in schema else "String"
        elif kind == "boolean":
            return "bool"
        elif kind == "integer":
            return "u64" if schema.get("minimum", schema.get("exclusiveMinimum", -1)) >= 0 else "i64"
        elif kind == "number":
            return "f64"
        elif kind == "array":
            return f"Vec<{self.type_of(schema.get('items', {}), name, owner)}>"
        elif kind == "object" and schema.get("properties"):
            return self.nested(owner + pascal(name).removesuffix("s"), schema)
        elif kind == "object":
            return "Map<String, Value>"
        raise SpecError(f"{where}: unsupported schema {json.dumps(schema)}; add a type to the generator's tables")

    def fallback(self, where, reason):
        self.fallbacks.append(f"{where}: {reason}")
        return "Value"

    def reference(self, ref, where):
        """The struct of a component schema, generated on first use."""
        name = ref.removeprefix("#/components/schemas/")
        schema = self.spec.get("components", {}).get("schemas", {}).get(name)
        if schema is None:
            raise SpecError(f"{where}: the spec has no {ref}")
        if name in self.open_refs or any(model.method == "schema" and model.path == name for model in MODELS):
            return name
        if not schema.get("properties"):
            return self.type_of(schema, name, name)
        self.open_refs.add(name)
        self.nested(name, schema)
        self.open_refs.remove(name)
        return name

    def union(self, branches, where):
        """A value that may be text is sent as text, and one that may be a list is sent as a list."""
        items = []
        for branch in branches:
            inner = branch.get("items", {}) if branch.get("type") == "array" else branch
            items += inner.get("anyOf", [inner])
        if not any(item.get("type") == "string" for item in items):
            return self.fallback(where, "a union without text")
        return "Vec<String>" if any(branch.get("type") == "array" for branch in branches) else "String"

    def enum(self, name, values, where):
        lines = ["#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]", f"pub enum {name} {{"]
        for value in values:
            variant = pascal(value)
            if variant != value:
                lines.append(f'    #[serde(rename = "{value}")]')
            lines.append(f"    {variant},")
        self.define(name, "\n".join([*lines, "}", ""]), where)
        return name

    def nested(self, name, schema):
        required = schema.get("required", [])
        fields = [
            Field(key, self.type_of(value, key, name), key in required)
            for key, value in schema["properties"].items()
        ]
        self.define(name, self.struct(name, fields), name)
        return name

    def define(self, name, text, where):
        if self.types.setdefault(name, text) != text:
            raise SpecError(f"{where}: two different types are both named {name}")

    def equality(self, name, fields):
        """The equality traits a struct can derive."""
        words = {word for item in fields for word in re.findall(r"\w+", item.kind)}
        if words.isdisjoint({"f64", *self.inexact}):
            return "PartialEq, Eq"
        self.inexact.add(name)
        return "PartialEq"

    def struct(self, name, fields):
        lines = [
            f"#[derive(Clone, Debug, {self.equality(name, fields)}, Serialize, Deserialize)]",
            f"pub struct {name} {{",
        ]
        for item in fields:
            attributes = [f'rename = "{item.wire}"'] if item.name.removeprefix("r#") != item.wire else []
            kind = item.kind
            if kind.startswith("Patch<"):
                attributes += ['default = "Patch::keep"', 'skip_serializing_if = "Patch::is_keep"']
            elif not item.required:
                attributes.append('skip_serializing_if = "Option::is_none"')
                kind = f"Option<{kind}>"
            if attributes:
                lines.append(f"    #[serde({', '.join(attributes)})]")
            lines.append(f"    pub {item.name}: {kind},")
        return "\n".join([*lines, "}", ""])

    def query(self, model, fields, required):
        if required:
            raise SpecError(f"{model.name}: required query parameters are not supported: {sorted(required)}")
        by_wire = {item.wire: item for item in fields}
        if missing := [name for name in model.order if name not in by_wire]:
            raise SpecError(f"{model.name}: `order` names unknown fields: {missing}")
        fields = [by_wire[name] for name in model.order] + [item for item in fields if item.wire not in model.order]
        equality = self.equality(model.name, fields)
        struct = [f"#[derive(Clone, Debug, Default, {equality})]", f"pub struct {model.name} {{"]
        path = []
        for item in fields:
            is_list = item.kind.startswith("Vec<")
            struct.append(f"    pub {item.name}: {item.kind if is_list else f'Option<{item.kind}>'},")
            if item.kind == "Vec<String>":
                path += [f"for value in &self.{item.name} {{", f'    path.add("{item.wire}", value);', "}"]
            elif item.kind == "String":
                path.append(f'path.add_opt("{item.wire}", self.{item.name}.as_deref());')
            elif is_list or item.kind in ("Value", "Map<String, Value>"):
                raise SpecError(f"{model.name}.{item.wire}: unsupported query type {item.kind}")
            else:
                path += [f"if let Some(value) = &self.{item.name} {{",
                         f'    path.add("{item.wire}", &value.to_string());', "}"]
        return "\n".join([
            *struct,
            "}",
            "",
            f"impl {model.name} {{",
            "    /// The route with every parameter that is set.",
            "    #[must_use]",
            "    pub fn path(&self) -> Query {",
            f'        let mut path = Query::new("{model.path.removeprefix("/api")}");',
            *[f"        {line}" for line in path],
            "        path",
            "    }",
            "}",
            "",
        ])


def schema_lines(schema, where):
    if not isinstance(schema, dict):
        return
    if "$ref" in schema:
        yield f"{where}: {schema['$ref']}"
    kinds = schema.get("type", [])
    kinds = [kinds] if isinstance(kinds, str) else kinds
    if kinds:
        yield f"{where}: {' or '.join(sorted(kinds))}"
    values = [*schema.get("enum", []), *([schema["const"]] if "const" in schema else [])]
    for value in values:
        yield f"{where}: accepts {json.dumps(value)}"
    for name in schema.get("required", []):
        yield f"{where}.{name}: required"
    for name, child in schema.get("properties", {}).items():
        yield f"{where}.{name}"
        yield from schema_lines(child, f"{where}.{name}")
    yield from schema_lines(schema.get("items"), f"{where}[]")
    yield from schema_lines(schema.get("additionalProperties"), f"{where}.*")
    for branch in [*schema.get("anyOf", []), *schema.get("oneOf", []), *schema.get("allOf", [])]:
        yield from schema_lines(branch, where)


def content_lines(holder, where):
    if "$ref" in holder:
        yield f"{where}: {holder['$ref']}"
    for media, content in holder.get("content", {}).items():
        yield from schema_lines(content.get("schema"), f"{where} {media}")


def parameter_lines(parameter, where):
    if "$ref" not in parameter:
        where = f"{where} {parameter['in']} {parameter['name']}"
        yield where
    if parameter.get("required"):
        yield f"{where}: required"
    yield from schema_lines(parameter.get("schema"), where)
    yield from content_lines(parameter, where)


def signatures(spec):
    lines = set()
    for path, item in spec["paths"].items():
        for method, operation in item.items():
            if not isinstance(operation, dict):
                continue
            where = f"{method.upper()} {path}"
            lines.add(where)
            for parameter in [*item.get("parameters", []), *operation.get("parameters", [])]:
                lines.update(parameter_lines(parameter, where))
            body = operation.get("requestBody", {})
            if body.get("required"):
                lines.add(f"{where} body: required")
            lines.update(content_lines(body, f"{where} body"))
            for status, response in operation.get("responses", {}).items():
                lines.add(f"{where} {status}")
                lines.update(content_lines(response, f"{where} {status}"))
    components = spec.get("components", {})
    for name, schema in components.get("schemas", {}).items():
        lines.update(schema_lines(schema, f"schema {name}"))
    for name, parameter in components.get("parameters", {}).items():
        lines.update(parameter_lines(parameter, f"parameter {name}"))
    for name, response in components.get("responses", {}).items():
        lines.update(content_lines(response, f"response {name}"))
    return lines


def fetch(url):
    request = Request(url, headers={"Accept": "application/json", "User-Agent": "hypertask-cli-spec-check"})
    for attempt in range(1, FETCH_ATTEMPTS + 1):
        try:
            with urlopen(request, timeout=20) as response:
                return json.load(response)
        except (OSError, ValueError) as error:
            if attempt == FETCH_ATTEMPTS:
                raise SpecError(f"cannot read {url}: {error}") from None
            time.sleep(attempt * 2)


def check_live(url):
    live, local = signatures(fetch(url)), signatures(json.loads(SPEC.read_text(encoding="utf-8")))
    behind, ahead = sorted(live - local), sorted(local - live)
    if not behind:
        print(f"spec/openapi.json covers {url}" + (f"; {len(ahead)} entries are not live" if ahead else ""))
        return 0
    print(f"error: spec/openapi.json is behind {url}: {len(behind)} live entries are missing here (+), "
          f"{len(ahead)} entries here are not live (-)", file=sys.stderr)
    for sign, entries in (("+", behind), ("-", ahead)):
        for entry in entries[:SHOWN_CHANGES]:
            print(f"{sign} {entry}", file=sys.stderr)
        if len(entries) > SHOWN_CHANGES:
            print(f"{sign} ... and {len(entries) - SHOWN_CHANGES} more", file=sys.stderr)
    print("Update spec/openapi.json, then run: python3 scripts/gen_openapi_models.py", file=sys.stderr)
    return 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="exit 1 when the generated file is out of date")
    mode.add_argument("--check-live", nargs="?", const=LIVE_URL, metavar="URL",
                      help=f"exit 1 when spec/openapi.json is behind the live spec (default: {LIVE_URL})")
    options = parser.parse_args()
    name = OUTPUT.relative_to(ROOT)
    try:
        if options.check_live:
            return check_live(options.check_live)
        generator = Generator(json.loads(SPEC.read_text(encoding="utf-8")))
        wanted = generator.render()
    except SpecError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    for fallback in generator.fallbacks:
        print(f"note: {fallback}; the field is a serde_json Value")
    if not options.check:
        OUTPUT.write_text(wanted, encoding="utf-8", newline="\n")
        print(f"wrote {name}")
        return 0
    if not OUTPUT.is_file() or OUTPUT.read_text(encoding="utf-8") != wanted:
        print(f"error: {name} does not match spec/openapi.json; run: python3 scripts/gen_openapi_models.py",
              file=sys.stderr)
        return 1
    print(f"{name} matches spec/openapi.json")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
