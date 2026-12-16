const std = @import("std");
const args = @import("args.zig");
const command_context = @import("command_context.zig");
const config = @import("config.zig");
const router = @import("router.zig");

fn expectRequest(argv: []const []const u8, method: std.http.Method, path: []const u8, body: ?[]const u8) !void {
    return expectRequestWithResponses(argv, &.{}, method, path, body);
}

fn expectRequestWithResponses(argv: []const []const u8, responses: []const []const u8, method: std.http.Method, path: []const u8, body: ?[]const u8) !void {
    return expectRequestCountWithResponses(argv, responses, null, method, path, body);
}

fn expectRequestCountWithResponses(argv: []const []const u8, responses: []const []const u8, expected_count: ?usize, method: std.http.Method, path: []const u8, body: ?[]const u8) !void {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = responses;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &parsed,
        .cfg = &cfg,
        .json = true,
        .request_recorder = &recorder,
    };

    try @import("option_validate.zig").rejectUnknownOptions(allocator, &parsed);
    try router.dispatch(&context);
    if (expected_count) |count| try std.testing.expectEqual(count, recorder.responses_index);
    try std.testing.expectEqual(method, recorder.method.?);
    try std.testing.expectEqualStrings(path, recorder.path.?);
    if (body) |expected| {
        try std.testing.expectEqualStrings(expected, recorder.body.?);
    } else {
        try std.testing.expect(recorder.body == null);
    }
}

fn expectDispatchError(expected: anyerror, argv: []const []const u8) !void {
    return expectDispatchErrorWithResponses(argv, &.{}, expected);
}

fn expectDispatchErrorWithResponses(argv: []const []const u8, responses: []const []const u8, expected: anyerror) !void {
    return expectDispatchErrorAfterRequests(argv, responses, expected, null, null, null);
}

fn expectDispatchErrorAfterRequests(
    argv: []const []const u8,
    responses: []const []const u8,
    expected: anyerror,
    expected_count: ?usize,
    method: ?std.http.Method,
    path: ?[]const u8,
) !void {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = responses;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &parsed,
        .cfg = &cfg,
        .json = true,
        .request_recorder = &recorder,
    };

    try std.testing.expectError(expected, router.dispatch(&context));
    if (expected_count) |count| try std.testing.expectEqual(count, recorder.responses_index);
    if (method) |expected_method| try std.testing.expectEqual(expected_method, recorder.method.?);
    if (path) |expected_path| try std.testing.expectEqualStrings(expected_path, recorder.path.?);
}

fn expectRefusedWrite(argv: []const []const u8, responses: []const []const u8) !void {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = responses;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &parsed,
        .cfg = &cfg,
        .json = true,
        .request_recorder = &recorder,
    };

    try std.testing.expectError(error.AmbiguousTaskIdentifier, router.dispatch(&context));
    try std.testing.expectEqual(@as(usize, 1), recorder.responses_index);
    try std.testing.expectEqual(std.http.Method.GET, recorder.method.?);
    try std.testing.expectEqualStrings("/mcp/tasks?task_id=1172", recorder.path.?);
}

test "a write refuses a bare task id without a project" {
    const resolved = "{\"success\":true,\"tasks\":[{\"id\":1172,\"projectId\":15,\"ticketNumber\":\"HTPR-481\",\"boardTitle\":\"Hypertask\"}]}";
    try expectRefusedWrite(&.{ "activity", "add", "1172", "--text", "note" }, &.{resolved});
    try expectRefusedWrite(&.{ "comment", "add", "1172", "--text", "note" }, &.{resolved});
    try expectRefusedWrite(&.{ "task", "update", "1172", "--title", "x" }, &.{resolved});
    try expectRequest(
        &.{ "comment", "add", "id:1172", "--text", "note" },
        .POST,
        "/mcp/comments",
        "{\"task_id\":1172,\"text\":\"<p>note</p>\"}",
    );
}

test "board reads take the board as a flag or positionally, never two answers" {
    try expectRequest(&.{ "project", "sections", "15", "--project", "15" }, .GET, "/mcp/projects/15/sections", null);
    try expectDispatchError(error.InvalidOptions, &.{ "project", "sections", "15", "--project", "16" });
    try expectDispatchError(error.MissingProject, &.{ "project", "sections" });
}

test "helper write command refuses before HTTP and read command reaches HTTP" {
    const helper_guard = @import("helper_guard.zig");
    helper_guard.testing.helper = true;
    defer helper_guard.testing.helper = null;
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var cfg = config.Config{ .allocator = allocator, .token = "test-token", .api_url = "not-a-url" };
    defer cfg.deinit();
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    var write_args = try args.parse(allocator, &.{ "comment", "add", "TEST-1", "--text", "blocked" });
    defer write_args.deinit();
    var context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &write_args,
        .cfg = &cfg,
        .json = true,
    };
    try std.testing.expectError(error.HelperWriteForbidden, router.dispatch(&context));
    var read_args = try args.parse(allocator, &.{ "task", "list", "--project", "15" });
    defer read_args.deinit();
    context.args = &read_args;
    try std.testing.expectError(error.UnexpectedCharacter, router.dispatch(&context));
    try std.testing.expectError(error.HelperWriteForbidden, @import("http.zig").send(&client, allocator, .POST, "not-a-url", &.{}, "{}"));
}

test "time log forwards optional note date and timezone fields" {
    try expectRequest(
        &.{ "--json", "time", "log", "RINT-86", "30", "--date", "2026-09-30", "--note", "x", "--timezone-offset-minutes", "-60" },
        .POST,
        "/mcp/time/log",
        "{\"task\":\"RINT-86\",\"minutes\":30,\"date\":\"2026-09-30\",\"timezone_offset_minutes\":-60,\"note\":\"x\"}",
    );
    try expectRequest(
        &.{ "time", "log", "RINT-86", "30" },
        .POST,
        "/mcp/time/log",
        "{\"task\":\"RINT-86\",\"minutes\":30}",
    );
    try expectRequest(
        &.{ "time", "log", "RINT-86", "30", "--note", "" },
        .POST,
        "/mcp/time/log",
        "{\"task\":\"RINT-86\",\"minutes\":30,\"note\":\"\"}",
    );
}

test "time update accepts note-only and date-only changes without minutes" {
    try expectRequest(
        &.{ "time", "update", "119", "--note", "x" },
        .POST,
        "/mcp/time/update",
        "{\"entry_id\":119,\"note\":\"x\"}",
    );
    try expectRequest(
        &.{ "time", "edit", "119", "--note", "" },
        .POST,
        "/mcp/time/update",
        "{\"entry_id\":119,\"note\":\"\"}",
    );
    try expectRequest(
        &.{ "time", "update", "119", "--date", "2026-09-30", "--timezone-offset-minutes", "-60" },
        .POST,
        "/mcp/time/update",
        "{\"entry_id\":119,\"date\":\"2026-09-30\",\"timezone_offset_minutes\":-60}",
    );
    try expectRequest(
        &.{ "time", "update", "119", "--minutes", "25", "--date", "2026-09-30", "--note", "corrected" },
        .POST,
        "/mcp/time/update",
        "{\"entry_id\":119,\"minutes\":25,\"date\":\"2026-09-30\",\"note\":\"corrected\"}",
    );
}

test "time mutations reject empty changes and metadata on negative corrections" {
    try expectDispatchError(error.InvalidOptions, &.{ "time", "update", "119" });
    try expectDispatchError(error.InvalidOptions, &.{ "time", "update", "119", "--timezone-offset-minutes", "-60" });
    try expectDispatchError(error.InvalidInteger, &.{ "time", "update", "119", "--minutes", "0", "--note", "x" });
    try expectDispatchError(error.InvalidInteger, &.{ "time", "log", "RINT-86", "0", "--note", "x" });
    try expectDispatchError(error.InvalidInteger, &.{ "time", "log", "RINT-86", "30", "--timezone-offset-minutes", "invalid" });
    for ([_][]const u8{ "--note", "--date", "--timezone-offset-minutes" }) |flag| {
        try expectDispatchError(error.InvalidOptions, &.{ "time", "log", "RINT-86", "-30", flag, "1" });
    }
}

test "ticket root is the same command as task" {
    for ([_][]const u8{ "ticket", "tickets" }) |root| {
        try expectRequest(
            &.{ root, "get", "htpr-5661" },
            .GET,
            "/mcp/tasks?ticket_number=HTPR-5661",
            null,
        );
    }
}

test "singular label root reaches the project labels route" {
    try expectRequest(
        &.{ "label", "list", "--project", "15" },
        .GET,
        "/mcp/projects/15/labels",
        null,
    );
}

test "router dispatches task and decision aliases" {
    try expectRequest(
        &.{ "task", "list", "--project", "15" },
        .GET,
        "/mcp/tasks?project_id=15&limit=10&offset=0",
        null,
    );
    try expectRequest(
        &.{ "tasks", "list", "--project", "15", "--filter", "section=AI Review", "--filter", "has_pr=red", "--fields", "title,url", "--limit", "20" },
        .GET,
        "/mcp/tasks?project_id=15&offset=0&fields=title%2Curl&limit=20&filter.section=AI%20Review&filter.has_pr=red",
        null,
    );
    try expectRequest(
        &.{ "tasks", "list", "--project", "15" },
        .GET,
        "/mcp/tasks?project_id=15&limit=10&offset=0",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "tasks", "list", "--project", "15", "--filter", "updated_since=2026-09-18T20:17:00Z" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":4}],\"total\":2,\"limit\":100,\"offset\":0,\"nextCursor\":\"normal-cursor\"}",
            "{\"success\":true,\"tasks\":[{\"id\":3}],\"total\":2,\"limit\":100,\"offset\":0,\"nextCursor\":null}",
            "{\"success\":true,\"tasks\":[{\"id\":2}],\"total\":2,\"limit\":100,\"offset\":0,\"nextCursor\":\"archive-cursor\"}",
            "{\"success\":true,\"tasks\":[{\"id\":1}],\"total\":2,\"limit\":100,\"offset\":0,\"nextCursor\":null}",
        },
        4,
        .GET,
        "/mcp/tasks?project_id=15&limit=100&offset=0&filter.updated_since=2026-09-18T20%3A17%3A00Z&status=Archive&cursor=archive-cursor",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "tasks", "list", "--project", "15", "--filter", "updated_since=2026-09-18T20:17:00Z", "--filter", "status=Archive" },
        &.{"{\"success\":true,\"tasks\":[],\"total\":0,\"limit\":100,\"offset\":0,\"nextCursor\":null}"},
        1,
        .GET,
        "/mcp/tasks?project_id=15&limit=100&offset=0&filter.updated_since=2026-09-18T20%3A17%3A00Z&filter.status=Archive",
        null,
    );
    try expectRequest(
        &.{ "decision", "list", "htpr-123", "--status", "pending" },
        .GET,
        "/mcp/decisions?ticket_number=HTPR-123&status=pending",
        null,
    );
    try expectRequest(
        &.{ "decisions", "list", "HTPR-123", "--status", "pending" },
        .GET,
        "/mcp/decisions?ticket_number=HTPR-123&status=pending",
        null,
    );
}

test "every HTPR-6530 list command forwards --limit" {
    try expectRequestWithResponses(
        &.{ "comment", "list", "HTPR-6530", "--limit", "3" },
        &.{"{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}"},
        .GET,
        "/mcp/comments?ticket_number=HTPR-6530&limit=3",
        null,
    );
    try expectRequestWithResponses(
        &.{ "comment", "list", "HTPR-6516", "--include-activity" },
        &.{"{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}"},
        .GET,
        "/mcp/comments?ticket_number=HTPR-6516&include_activity=true",
        null,
    );
    try expectRequestWithResponses(
        &.{ "comment", "list", "--task", "HTPR-8438" },
        &.{"{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}"},
        .GET,
        "/mcp/comments?ticket_number=HTPR-8438",
        null,
    );
    try expectRequestWithResponses(
        &.{ "comment", "list", "HTPR-8438", "--task", "HTPR-1000" },
        &.{"{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}"},
        .GET,
        "/mcp/comments?ticket_number=HTPR-8438",
        null,
    );
    try expectDispatchError(error.MissingArgument, &.{ "comment", "list" });
    try expectRequest(
        &.{ "section", "list", "--project", "15", "--limit", "3" },
        .GET,
        "/mcp/projects/15/sections?limit=3",
        null,
    );
    try expectRequest(
        &.{ "column", "list", "--project", "15", "--limit", "3" },
        .GET,
        "/mcp/projects/15/sections?limit=3",
        null,
    );
    try expectRequest(
        &.{ "columns", "list", "--project", "15", "--limit", "3" },
        .GET,
        "/mcp/projects/15/sections?limit=3",
        null,
    );
    try expectRequest(
        &.{ "labels", "list", "--project", "15", "--limit", "3" },
        .GET,
        "/mcp/projects/15/labels?limit=3",
        null,
    );
    try expectRequest(
        &.{ "agents", "list", "--management-key", "test-key", "--limit", "3" },
        .GET,
        "/mcp/admin/agents?limit=3",
        null,
    );
}

test "tasks list resolves --labels into a labels query filter" {
    try expectRequestWithResponses(
        &.{ "tasks", "list", "--project", "15", "--labels", "auto-error" },
        &.{"{\"labels\":[{\"id\":\"auto-error-label-id\",\"name\":\"auto-error\"}]}"},
        .GET,
        "/mcp/tasks?project_id=15&labels=auto-error-label-id&limit=10&offset=0",
        null,
    );
}

test "tasks list --label alias also filters" {
    try expectRequestWithResponses(
        &.{ "tasks", "list", "--project", "15", "--label", "auto-error" },
        &.{"{\"labels\":[{\"id\":\"auto-error-label-id\",\"name\":\"auto-error\"}]}"},
        .GET,
        "/mcp/tasks?project_id=15&labels=auto-error-label-id&limit=10&offset=0",
        null,
    );
}

test "task agent-log reads tickets and task ids with optional filters" {
    try expectRequestCountWithResponses(
        &.{ "tasks", "agent-log", "HTPR-7620", "--limit", "5", "--agent", "11111111-1111-4111-8111-111111111111" },
        &.{"{\"success\":true,\"activities\":[]}"},
        1,
        .GET,
        "/mcp/tasks/HTPR-7620/agent-activity?limit=5&agent_id=11111111-1111-4111-8111-111111111111",
        null,
    );
    try expectRequest(
        &.{ "task", "agent-log", "35007" },
        .GET,
        "/mcp/tasks/35007/agent-activity?limit=20",
        null,
    );
    try expectRequest(
        &.{ "tasks", "agent-log", "HTPR-7620", "--limit", "100", "--human" },
        .GET,
        "/mcp/tasks/HTPR-7620/agent-activity?limit=100",
        null,
    );
    try expectRequest(
        &.{ "task", "agent-log", "HTPR-7620/?#", "--limit", "1", "--agent", "agent/one +&" },
        .GET,
        "/mcp/tasks/HTPR-7620%2F%3F%23/agent-activity?limit=1&agent_id=agent%2Fone%20%2B%26",
        null,
    );
}

test "task agent-log refuses invalid limits" {
    for ([_][]const u8{ "0", "", "999999999999999999999999999999" }) |value| {
        try expectDispatchError(error.InvalidInteger, &.{ "tasks", "agent-log", "HTPR-7620", "--limit", value });
    }
    for ([_][]const u8{ "abc", "101", "-1", "1.5", "+1", "1_0" }) |value| {
        try expectDispatchError(error.InvalidOptions, &.{ "tasks", "agent-log", "HTPR-7620", "--limit", value });
    }
}

test "task agent-log requires a ticket or task id" {
    try expectDispatchError(error.MissingArgument, &.{ "tasks", "agent-log" });
    try expectDispatchError(error.MissingArgument, &.{ "task", "agent-log", "--limit", "5" });
}

test "task agent-log resolves a bare board number inside the named project" {
    try expectRequestCountWithResponses(
        &.{ "task", "agent-log", "1529", "--project", "2060", "--limit", "5" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"project_id\":2060}]}",
            "{\"success\":true,\"tasks\":[{\"id\":42,\"projectId\":15}]}",
            "{\"success\":true,\"activities\":[]}",
        },
        3,
        .GET,
        "/mcp/tasks/667788/agent-activity?limit=5",
        null,
    );
}

test "task move honors --project for a bare board number" {
    try expectSectionOutcome(
        &.{ "task", "move", "1529", "--project", "2060", "--section", "Doing" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"project_id\":2060}]}",
            "{\"success\":true,\"tasks\":[{\"id\":42,\"projectId\":15}]}",
            "{\"sections\":[{\"id\":11,\"section_title\":\"Doing\"}]}",
            "{\"success\":true,\"tasks\":[{\"id\":667788}]}",
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"sectionId\":11,\"marker\":\"readback-only\"}]}",
        },
        &.{},
        .{
            .count = 5,
            .stderr = "",
            .write_body = "{\"task_id\":667788,\"sectionId\":11}",
            .read_path = "/mcp/tasks?task_id=667788",
            .printed_lacks = "readback-only",
        },
    );
}

test "task move takes the destination section as the second argument" {
    try expectSectionOutcome(
        &.{ "task", "move", "1529", "--project", "2060", "Doing" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"project_id\":2060}]}",
            "{\"success\":true,\"tasks\":[{\"id\":42,\"projectId\":15}]}",
            "{\"sections\":[{\"id\":11,\"section_title\":\"Doing\"}]}",
            "{\"success\":true,\"tasks\":[{\"id\":667788}]}",
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"sectionId\":11}]}",
        },
        &.{},
        .{
            .count = 5,
            .stderr = "",
            .write_body = "{\"task_id\":667788,\"sectionId\":11}",
            .read_path = "/mcp/tasks?task_id=667788",
        },
    );
}

const section_failure_line = "hypertask: the server could not complete the command (HTTP 503: Move task failed: 503)\nNext: retry the same command once.\n";
const section_unconfirmed_line = "hypertask: the section change was not confirmed by a readback\nNext: read the task back, then retry the section change if it is still in the old section.\n";

test "a failed section move reports the server text and does not read the task back" {
    try expectSectionOutcome(
        &.{ "task", "move", "HTPR-6805", "--section", "Done" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"projectId\":101}]}",
            "{\"sections\":[{\"id\":2,\"section_title\":\"Done\"}]}",
            "{\"success\":false,\"error\":\"Move task failed: 503\"}",
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"sectionId\":2}]}",
        },
        &.{ .ok, .ok, .service_unavailable },
        .{
            .count = 3,
            .err = error.CommandFailed,
            .stderr = section_failure_line,
            .write_body = "{\"task_id\":35007,\"sectionId\":2}",
        },
    );
}

test "a failed section update is not turned into success by a later read" {
    try expectSectionOutcome(
        &.{ "task", "update", "HTPR-6805", "--section", "Done" },
        &.{
            "{\"tasks\":[{\"id\":35007,\"projectId\":101}]}",
            "{\"sections\":[{\"id\":2,\"section_title\":\"Done\"}]}",
            "{\"success\":false,\"error\":\"Move task failed: 503\"}",
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"sectionId\":2}]}",
        },
        &.{},
        .{
            .count = 3,
            .err = error.CommandFailed,
            .stderr = "hypertask: the server could not complete the command (HTTP 200: Move task failed: 503)\nNext: retry the same command once.\n",
            .write_body = "{\"ticket_number\":\"HTPR-6805\",\"sectionId\":2}",
        },
    );
}

test "a section move is printed only after the readback shows that section" {
    try expectSectionOutcome(
        &.{ "task", "move", "HTPR-6805", "--section", "Done" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"projectId\":101,\"ticketNumber\":\"HTPR-6805\"}]}",
            "{\"sections\":[{\"id\":2,\"section_title\":\"Done\"}]}",
            "{\"success\":true,\"task\":{\"id\":35007,\"ticketNumber\":\"HTPR-6805\",\"projectId\":101,\"sectionId\":2}}",
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"sectionId\":1,\"marker\":\"readback-only\"}]}",
        },
        &.{},
        .{
            .count = 4,
            .err = error.SectionChangeNotConfirmed,
            .stderr = section_unconfirmed_line,
            .write_body = "{\"task_id\":35007,\"sectionId\":2}",
            .read_path = "/mcp/tasks?task_id=35007",
            .printed_lacks = "readback-only",
        },
    );
    try expectSectionOutcome(
        &.{ "task", "update", "HTPR-6805", "--section", "Done" },
        &.{
            "{\"tasks\":[{\"id\":35007,\"projectId\":101,\"ticketNumber\":\"HTPR-6805\"}]}",
            "{\"sections\":[{\"id\":2,\"section_title\":\"Done\"}]}",
            "{\"success\":true,\"task\":{\"id\":35007,\"ticketNumber\":\"HTPR-6805\",\"projectId\":101,\"sectionId\":2}}",
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"sectionId\":2,\"marker\":\"readback-only\"}]}",
        },
        &.{},
        .{
            .count = 4,
            .stderr = "",
            .write_body = "{\"ticket_number\":\"HTPR-6805\",\"sectionId\":2}",
            .read_path = "/mcp/tasks?task_id=35007",
            .printed_has = "https://app.hypertask.ai/detail/project-101/6805",
            .printed_lacks = "readback-only",
        },
    );
}

test "task move --to keeps a bare number as a task id unless --project names its board" {
    try expectRequest(
        &.{ "task", "move", "667788", "--to", "15" },
        .POST,
        "/mcp/tasks/move",
        "{\"task_id\":667788,\"target_project_id\":15}",
    );
    try expectRequestCountWithResponses(
        &.{ "task", "move", "1529", "--project", "2060", "--to", "15" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":667788,\"project_id\":2060}]}",
            "{\"success\":true,\"tasks\":[{\"id\":42,\"projectId\":15}]}",
        },
        3,
        .POST,
        "/mcp/tasks/move",
        "{\"task_id\":667788,\"target_project_id\":15}",
    );
}

test "task get distinguishes internal ids from project ticket indexes" {
    try expectRequestWithResponses(
        &.{ "tasks", "get", "5661", "--project", "15" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":9001,\"projectId\":15}]}",
            "{\"success\":true,\"tasks\":[]}",
        },
        .GET,
        "/mcp/tasks?task_id=9001",
        null,
    );
    try expectRequestWithResponses(
        &.{ "tasks", "get", "40451", "--project", "15" },
        &.{
            "{\"success\":true,\"tasks\":[]}",
            "{\"success\":true,\"tasks\":[{\"id\":40451,\"projectId\":15}]}",
        },
        .GET,
        "/mcp/tasks?task_id=40451",
        null,
    );
    try expectDispatchErrorWithResponses(
        &.{ "tasks", "get", "5834", "--project", "15" },
        &.{
            "{\"success\":true,\"tasks\":[{\"id\":100,\"projectId\":15}]}",
            "{\"success\":true,\"tasks\":[{\"id\":200,\"projectId\":15}]}",
        },
        error.AmbiguousTaskIdentifier,
    );
    try expectRequest(
        &.{ "tasks", "get", "htpr-5661" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-5661",
        null,
    );
    try expectRequest(
        &.{ "tasks", "view", "htpr-5661" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-5661",
        null,
    );
    try expectRequest(
        &.{ "tasks", "get", "id:35672" },
        .GET,
        "/mcp/tasks?task_id=35672",
        null,
    );
    try expectRequest(
        &.{ "tasks", "get", "6162" },
        .GET,
        "/mcp/tasks?task_id=6162",
        null,
    );
    try expectRequest(
        &.{ "tasks", "get", "htpr-5661", "--fields", "title,section" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-5661&fields=title%2Csection",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "comment", "add", "id:6162", "--text", "hi" },
        &.{
            "{\"success\":true,\"comments\":[]}",
        },
        1,
        .POST,
        "/mcp/comments",
        "{\"task_id\":6162,\"text\":\"<p>hi</p>\"}",
    );
}

test "task get and comment add read the ticket from --ticket, the same flag as --task" {
    try expectRequest(
        &.{ "task", "get", "--ticket", "HTPR-8539" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-8539",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "comment", "add", "--ticket", "id:6162", "--text", "hi" },
        &.{
            "{\"success\":true,\"comments\":[]}",
        },
        1,
        .POST,
        "/mcp/comments",
        "{\"task_id\":6162,\"text\":\"<p>hi</p>\"}",
    );
}

test "comment list with a bare number names the ticket it read" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try expectRequestCountWithResponses(
            &.{ "comment", "list", "--task", "6162", "--limit", "1" },
            &.{
                "{\"success\":true,\"tasks\":[{\"id\":6162,\"projectId\":15,\"ticketNumber\":\"HTPR-8082\",\"boardTitle\":\"Hypertask\"}]}",
                "{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}",
            },
            2,
            .GET,
            "/mcp/comments?task_id=6162&limit=1",
            null,
        );
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "6162 is task id 6162: HTPR-8082 on Hypertask.") != null);
}

test "task get and comment add take --task instead of the positional" {
    try expectRequest(
        &.{ "task", "get", "--task", "HTPR-8509" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-8509",
        null,
    );
    try expectRequest(
        &.{ "comment", "add", "--task", "HTPR-8509", "--text", "hello" },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-8509\",\"text\":\"<p>hello</p>\"}",
    );
}

test "the positional still names the task when --task is also given" {
    try expectRequest(
        &.{ "task", "get", "HTPR-8509", "--task", "HTPR-8510" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-8509",
        null,
    );
    try expectDispatchError(error.MissingArgument, &.{ "task", "get" });
    try expectDispatchError(error.MissingArgument, &.{ "comment", "add", "--text", "hi" });
}

test "root create-board uses project validation and request routing" {
    const argv = [_][]const u8{ "--json", "create-board", "--title", "Pecunia", "--team", "team-1", "--description", "Finance board" };
    var parsed = try args.parse(std.testing.allocator, &argv);
    defer parsed.deinit();
    try @import("option_validate.zig").rejectUnknownOptions(std.testing.allocator, &parsed);
    try router.validateCommandPath(std.testing.allocator, parsed.positional, true);
    try expectRequest(
        &argv,
        .POST,
        "/mcp/teams/team-1/boards",
        "{\"title\":\"Pecunia\",\"sections\":[{\"title\":\"To Do\"},{\"title\":\"In Progress\"},{\"title\":\"Done\"}],\"description\":\"Finance board\"}",
    );
}

test "root create-board rejects undeclared options and extra arguments" {
    var unknown = try args.parse(std.testing.allocator, &.{ "create-board", "--typo", "value" });
    defer unknown.deinit();
    try std.testing.expectError(error.UnknownOption, @import("option_validate.zig").rejectUnknownOptions(std.testing.allocator, &unknown));
    var extra = try args.parse(std.testing.allocator, &.{ "create-board", "unexpected" });
    defer extra.deinit();
    try std.testing.expectError(error.InvalidOptions, router.validateCommandPath(std.testing.allocator, extra.positional, true));
}

test "project update sends the new title" {
    try expectRequest(
        &.{ "projects", "update", "5500", "--title", "Agent Toolkit" },
        .PATCH,
        "/mcp/projects/5500",
        "{\"title\":\"Agent Toolkit\"}",
    );
}

test "pages restore takes --version <id> instead of the global version switch" {
    try expectRequest(
        &.{ "pages", "restore", "642", "--version", "3427" },
        .POST,
        "/mcp/pages/restore",
        "{\"id\":642,\"version_id\":3427}",
    );
    try expectRequest(
        &.{ "pages", "restore", "--version", "3427", "642" },
        .POST,
        "/mcp/pages/restore",
        "{\"id\":642,\"version_id\":3427}",
    );
    try expectDispatchError(error.MissingOption, &.{ "pages", "restore", "642" });
}

test "project github lists and sets a board's repositories" {
    try expectRequest(
        &.{ "project", "github", "15" },
        .GET,
        "/mcp/projects/15/github",
        null,
    );
    try expectRequestWithResponses(
        &.{ "project", "github", "15", "set", "--repository-ids", "456,789" },
        &.{ "{\"success\":true,\"version\":\"v1\"}", "{}" },
        .PUT,
        "/mcp/projects/15/github",
        "{\"repositoryIds\":[\"456\",\"789\"],\"version\":\"v1\"}",
    );
}

test "project delete requires explicit confirmation" {
    try expectDispatchError(error.ConfirmationRequired, &.{ "projects", "delete", "15" });
}

test "task list accepts priority names" {
    try expectRequest(
        &.{ "task", "list", "--project", "15", "--priority", "high", "--limit", "1" },
        .GET,
        "/mcp/tasks?project_id=15&priority=2&offset=0&limit=1",
        null,
    );
}

test "task list accepts --assignee as another name for --assigned-to" {
    try expectRequest(
        &.{ "task", "list", "--project", "15", "--assignee", "6" },
        .GET,
        "/mcp/tasks?project_id=15&assigned_to=6&limit=10&offset=0",
        null,
    );
    try expectRequest(
        &.{ "task", "list", "--project", "15", "--assignee", "me,unassigned" },
        .GET,
        "/mcp/tasks?project_id=15&assigned_to=me&assigned_to=unassigned&limit=10&offset=0",
        null,
    );
}

test "task commands reject unknown priorities before making a request" {
    try expectDispatchError(error.InvalidOptions, &.{ "task", "list", "--project", "15", "--priority", "impossible", "--limit", "1" });
    try expectDispatchError(error.InvalidOptions, &.{ "task", "create", "--project", "15", "--title", "x", "--priority", "eventually" });
    try expectDispatchError(error.InvalidOptions, &.{ "task", "update", "HTPR-1", "--priority", "eventually" });
}

test "messages poll rejects invalid cursors before making a request" {
    try expectDispatchError(error.InvalidInteger, &.{ "messages", "poll", "--since", "-1" });
    try expectDispatchError(error.InvalidInteger, &.{ "messages", "poll", "--since", "not-a-number" });
}

test "webhook configure passes server-owned event names through" {
    try expectRequest(
        &.{ "webhook", "configure", "--event", "comment.mention", "--event", "task.assigned", "--event", "task.unassigned", "--event", "comment.created", "--event", "task.updated", "--event", "task.created", "--event", "chat.message" },
        .POST,
        "/mcp/webhooks",
        "{\"action\":\"configure\",\"agent_id\":\"self\",\"events\":[\"comment.mention\",\"task.assigned\",\"task.unassigned\",\"comment.created\",\"task.updated\",\"task.created\",\"chat.message\"]}",
    );
}

test "agents webhook compatibility path dispatches webhook commands" {
    try expectRequest(
        &.{ "agents", "webhook", "get" },
        .GET,
        "/mcp/webhooks?agent_id=self",
        null,
    );
    try expectRequest(
        &.{ "agents", "webhook", "configure", "--agent", "agent-1", "--event", "chat.message" },
        .POST,
        "/mcp/webhooks",
        "{\"action\":\"configure\",\"agent_id\":\"agent-1\",\"events\":[\"chat.message\"]}",
    );
    try expectRequest(
        &.{ "agents", "webhook", "rotate-secret", "--agent", "agent-1" },
        .POST,
        "/mcp/webhooks",
        "{\"action\":\"rotate\",\"agent_id\":\"agent-1\"}",
    );
}

test "command handlers build request bodies and query strings without HTTP" {
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--title", "Fix it", "--priority", "high", "--estimate", "3" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"title\":\"Fix it\",\"priority\":2,\"estimate\":3}",
    );
    try expectRequest(
        &.{ "task", "update", "HTPR-5899", "--pull-request", "https://github.com/hypertask-ai/hypertask/pull/149" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-5899\",\"pull_request_url\":\"https://github.com/hypertask-ai/hypertask/pull/149\"}",
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6234", "--project", "15", "--add-labels", "QA ✅" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"qa-label-id\",\"name\":\"QA ✅\"}]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6234\",\"project_id\":15,\"add_labels\":[\"qa-label-id\"]}",
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6479", "--project", "15", "--add-label", "youtube" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"youtube-id\",\"name\":\"youtube\"}]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6479\",\"project_id\":15,\"add_labels\":[\"youtube-id\"]}",
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6479", "--project", "15", "--labels", "youtube" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"youtube-id\",\"name\":\"youtube\"}]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6479\",\"project_id\":15,\"labels\":[\"youtube-id\"]}",
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6234", "--project", "15", "--remove-labels", "11111111-2222-4333-8444-555555555555", "--add-labels", "CLI" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"cli-label-id\",\"name\":\"CLI\"}]}", "{\"labels\":[]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6234\",\"project_id\":15,\"add_labels\":[\"cli-label-id\"],\"remove_labels\":[\"11111111-2222-4333-8444-555555555555\"]}",
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6479", "--project", "15", "--remove-label", "CLI" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"cli-label-id\",\"name\":\"CLI\"}]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6479\",\"project_id\":15,\"remove_labels\":[\"cli-label-id\"]}",
    );
    try expectDispatchError(error.InvalidOptions, &.{ "task", "update", "HTPR-6479", "--labels", "youtube", "--add-label", "CLI" });
    try expectRequest(
        &.{ "decision", "create", "htpr-123", "--question", "Pick", "--option", "A", "--option", "B" },
        .POST,
        "/mcp/decisions",
        "{\"ticket_number\":\"HTPR-123\",\"question\":\"Pick\",\"options\":[\"A\",\"B\"]}",
    );
    try expectRequest(
        &.{ "section", "create", "--project", "15", "--title", "Done", "--after", "9" },
        .POST,
        "/mcp/projects/15/sections",
        "{\"title\":\"Done\",\"after_section_id\":9}",
    );
    try expectRequest(
        &.{ "view", "create", "--project", "15", "--title", "Focus", "--label", "bug", "--assignee", "agent-1", "--match", "all", "--default" },
        .POST,
        "/mcp/view",
        "{\"project_id\":15,\"title\":\"Focus\",\"filters\":{\"label_names\":[\"bug\"],\"assignee_ids\":[\"agent-1\"],\"match\":\"all\"},\"set_as_default\":true}",
    );
    try expectRequest(
        &.{ "view", "create", "--project", "15", "--title", "Focus", "--empty-columns", "Hidden" },
        .POST,
        "/mcp/view",
        "{\"project_id\":15,\"title\":\"Focus\",\"board_empty_sections\":\"Hidden\"}",
    );
    try expectRequest(
        &.{ "view", "update", "11111111-2222-4333-8444-555555555555", "--empty-columns", "Hidden" },
        .PATCH,
        "/mcp/view/11111111-2222-4333-8444-555555555555",
        "{\"board_empty_sections\":\"Hidden\"}",
    );
    try expectRequest(
        &.{ "view", "update", "11111111-2222-4333-8444-555555555555", "--title", "Focus" },
        .PATCH,
        "/mcp/view/11111111-2222-4333-8444-555555555555",
        "{\"title\":\"Focus\"}",
    );
    try expectDispatchErrorAfterRequests(
        &.{ "view", "update", "11111111-2222-4333-8444-555555555555", "--empty-columns", "Hide" },
        &.{},
        error.InvalidOptions,
        0,
        null,
        null,
    );
    try expectDispatchErrorAfterRequests(
        &.{ "view", "create", "--project", "15", "--title", "Focus", "--empty-columns", "yes" },
        &.{},
        error.InvalidOptions,
        0,
        null,
        null,
    );
    try expectRequest(
        &.{ "inbox", "archive", "3", "4" },
        .POST,
        "/mcp/inbox/archive",
        "{\"notification_ids\":[3,4]}",
    );
    try expectRequest(
        &.{ "messages", "poll", "--since", "10" },
        .GET,
        "/mcp/inbox/list",
        null,
    );
    try expectRequest(
        &.{ "draft", "create", "id:123", "--text", "Hello", "--comment" },
        .POST,
        "/mcp/drafts",
        "{\"task_id\":123,\"text\":\"Hello\",\"draft_type\":\"comment\"}",
    );
    try expectRequest(
        &.{ "draft", "create", "6162", "--project", "15", "--text", "Hello", "--comment" },
        .POST,
        "/mcp/drafts",
        "{\"unique_index\":6162,\"project_id\":15,\"text\":\"Hello\",\"draft_type\":\"comment\"}",
    );
    try expectRequest(
        &.{ "pages", "get", "7", "--format", "html" },
        .GET,
        "/mcp/pages/get?id=7&format=html",
        null,
    );
    try expectRequest(
        &.{ "project", "manifest", "--project", "15" },
        .GET,
        "/mcp/projects/15/manifest",
        null,
    );
    try expectRequest(
        &.{ "project", "sections", "--project", "15" },
        .GET,
        "/mcp/projects/15/sections",
        null,
    );
    try expectRequest(
        &.{ "project", "members", "--project", "15" },
        .GET,
        "/mcp/projects/15/members",
        null,
    );
    try expectRequest(
        &.{ "project", "labels", "--project", "15" },
        .GET,
        "/mcp/projects/15/labels",
        null,
    );
    try expectRequest(
        &.{ "project", "labels", "15" },
        .GET,
        "/mcp/projects/15/labels",
        null,
    );
    try expectRequest(
        &.{ "labels", "list", "--project", "15" },
        .GET,
        "/mcp/projects/15/labels",
        null,
    );
    try expectRequest(
        &.{ "project", "invite", "15", "--user", "6" },
        .POST,
        "/mcp/projects/15/members",
        "{\"projectId\":15,\"userToAdd\":6}",
    );
    try expectRequest(
        &.{ "projects", "delete", "15", "--yes" },
        .POST,
        "/mcp/projects/archive",
        "{\"project_id\":15,\"status\":\"Deleted\"}",
    );
    try expectRequest(
        &.{ "comment", "add", "HTPR-123", "--text", "Hello", "--markdown" },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-123\",\"text\":\"Hello\",\"content_type\":\"markdown\"}",
    );
    try expectRequest(
        &.{ "comment", "react", "216402", "--emoji", "✅" },
        .POST,
        "/mcp/comments/216402/reactions",
        "{\"emoji\":\"✅\",\"active\":true}",
    );
    try expectRequest(
        &.{ "comment", "unreact", "216402", "--emoji", "✅" },
        .POST,
        "/mcp/comments/216402/reactions",
        "{\"emoji\":\"✅\",\"active\":false}",
    );
}

test "task update claims and releases a lease after the server reports none" {
    try expectRequestCountWithResponses(
        &.{ "task", "update", "HTPR-5805", "--title", "Keep title" },
        &.{
            "{\"success\":false,\"tasks\":[],\"error\":\"Failed to update 1 task(s). Caller holds no agent mutation lease for this task. Claim one with POST /mcp/tasks/lease/claim before this write.\"}",
            "{\"success\":true,\"tasks\":[{\"id\":41043,\"projectId\":15}]}",
            "{\"success\":true,\"lease\":{\"taskId\":41043}}",
            "{\"success\":true,\"task\":{\"id\":41043,\"ticketNumber\":\"HTPR-5805\",\"projectId\":15}}",
            "{\"success\":true}",
        },
        5,
        .POST,
        "/mcp/tasks/lease/release",
        "{\"task_id\":41043}",
    );
}

test "comment reactions require an emoji" {
    try expectDispatchError(error.MissingOption, &.{ "comment", "react", "216402" });
    try expectDispatchError(error.MissingOption, &.{ "comment", "unreact", "216402" });
}

test "task update clears labels with an empty value or --clear-labels" {
    for ([_][]const []const u8{
        &.{ "tasks", "update", "HTPR-7621", "--labels", "" },
        &.{ "tasks", "update", "HTPR-7621", "--clear-labels" },
        &.{ "tasks", "update", "HTPR-7621", "--clear-labels", "--labels", "" },
    }) |argv| {
        try expectRequest(
            argv,
            .POST,
            "/mcp/tasks/update",
            "{\"ticket_number\":\"HTPR-7621\",\"labels\":[]}",
        );
    }
    try expectRequestWithResponses(
        &.{ "tasks", "update", "HTPR-7621", "--labels", "A" },
        &.{ "{\"tasks\":[{\"id\":35007,\"projectId\":15}]}", "{\"labels\":[{\"id\":\"a-label-id\",\"name\":\"A\"}]}" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-7621\",\"labels\":[\"a-label-id\"]}",
    );
}

test "task update refuses conflicting label clear and edit options" {
    try expectDispatchError(error.InvalidOptions, &.{ "tasks", "update", "HTPR-7621", "--clear-labels", "--labels", "A" });
    for ([_][]const u8{ "--add-labels", "--add-label", "--remove-labels", "--remove-label" }) |option| {
        try expectDispatchError(error.InvalidOptions, &.{ "tasks", "update", "HTPR-7621", "--clear-labels", option, "X" });
        try expectDispatchError(error.InvalidOptions, &.{ "tasks", "update", "HTPR-7621", "--labels", "", option, "X" });
    }
}

test "task update empty assignee or --clear-assignees unassigns through the assign route" {
    // Empty --assignee used to POST /mcp/tasks/update with no fields and get
    // missing_field. Assignee rows that agents created also survive assignee:[].
    // Clear by walking current rows through the existing unassign path.
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6519", "--assignee", "" },
        &.{ "{\"tasks\":[{\"id\":41043,\"assignees\":[]}]}", "{\"tasks\":[{\"id\":41043,\"assignees\":[]}]}" },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-6519",
        null,
    );
    try expectRequestWithResponses(
        &.{ "task", "update", "HTPR-6519", "--clear-assignees" },
        &.{
            "{\"tasks\":[{\"id\":41043,\"assignees\":[{\"id\":6,\"agent\":{\"id\":\"agent-1\"}}]}]}",
            "{\"tasks\":[{\"id\":41043,\"assignees\":[{\"id\":6,\"agent\":{\"id\":\"agent-1\"}}]}]}",
            "{\"assignees\":[]}",
            "{\"tasks\":[{\"id\":41043,\"assignees\":[]}]}",
        },
        .GET,
        "/mcp/tasks?ticket_number=HTPR-6519",
        null,
    );
    try expectRequest(
        &.{ "task", "update", "HTPR-6519", "--assignee", "6,7" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6519\",\"assignee\":[6,7]}",
    );
}

test "task update resolves named assignees; task create still requires numeric user ids" {
    for ([_][]const u8{ "Some Agent", "agent-1", "6,Runner 7" }) |value| {
        try expectDispatchError(error.TaskNotFound, &.{ "task", "update", "id:41043", "--assignee", value });
        try expectDispatchError(error.InvalidInteger, &.{ "task", "create", "--project", "15", "--title", "T", "--assignee", value });
    }
}

test "the local agent dev loop refuses to guess an agent or a handler URL" {
    // `--agent` has no default on purpose: a stray `agent dev` in the wrong
    // shell must not be able to repoint a live agent's webhook.
    try expectDispatchError(error.MissingOption, &.{ "agent", "dev", "--port", "3000" });
    try expectDispatchError(error.MissingOption, &.{ "agent", "dev", "--agent", "a1" });
    try expectDispatchError(error.InvalidOptions, &.{ "agent", "dev", "--agent", "a1", "--port", "3000", "--path", "hook" });
    try expectDispatchError(error.MissingOption, &.{ "agent", "replay", "run_1" });
    try expectDispatchError(error.InvalidOptions, &.{ "agent", "replay", "run_1", "--url", "file:///etc/passwd" });
}

test "agent owner reads owner from hello" {
    const hello = "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria Lopez\",\"email\":\"m@example.com\"},\"agent\":{\"id\":\"agent-1\",\"displayName\":\"Claude Code\"},\"boards\":[]}";
    try expectRequestCountWithResponses(
        &.{ "agent", "owner", "--json" },
        &.{hello},
        1,
        .GET,
        "/mcp/hello",
        null,
    );
}

test "agent owner rejects user-only hello" {
    const hello = "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria\"},\"boards\":[]}";
    try expectDispatchErrorWithResponses(&.{ "agent", "owner" }, &.{hello}, error.InvalidOptions);
}

test "agent join adds the active agent to the positional board" {
    const hello = "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria Lopez\"},\"agent\":{\"id\":\"agent-1\",\"displayName\":\"Claude Code\"},\"boards\":[]}";
    const joined = "{\"success\":true,\"projectId\":15,\"member\":{\"id\":6}}";
    try expectRequestCountWithResponses(
        &.{ "agent", "join", "15" },
        &.{ hello, joined },
        2,
        .POST,
        "/mcp/projects/15/members",
        "{\"userToAdd\":\"agent-1\"}",
    );
}

test "agent join takes the board as --project or --board" {
    const hello = "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria Lopez\"},\"agent\":{\"id\":\"agent-1\",\"displayName\":\"Claude Code\"},\"boards\":[]}";
    const joined = "{\"success\":true,\"projectId\":16,\"member\":{\"id\":6}}";
    for ([_][]const []const u8{ &.{ "--project", "16" }, &.{ "--board", "16" } }) |flag| {
        try expectRequestCountWithResponses(
            &.{ "agent", "join", flag[0], flag[1] },
            &.{ hello, joined },
            2,
            .POST,
            "/mcp/projects/16/members",
            "{\"userToAdd\":\"agent-1\"}",
        );
    }
}

test "agent join refuses a user login and names project invite" {
    const hello = "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria\"},\"boards\":[]}";
    try expectDispatchErrorWithResponses(&.{ "agent", "join", "15" }, &.{hello}, error.InvalidOptions);
}

test "agent join refuses two boards in one call" {
    try expectDispatchError(error.InvalidOptions, &.{ "agent", "join", "15", "--project", "16" });
    try expectDispatchError(error.InvalidOptions, &.{ "agent", "join", "--project", "15", "--board", "16" });
    try expectDispatchError(error.MissingProject, &.{ "agent", "join" });
}

test "task waiting-on requires a ticket and a valid user before HTTP" {
    try expectDispatchError(error.MissingArgument, &.{ "task", "waiting-on", "--user", "6" });
    try expectDispatchError(error.MissingOption, &.{ "task", "waiting-on", "HTPR-7723" });
    try expectDispatchError(error.MissingOption, &.{ "tasks", "waiting-on", "HTPR-7723", "--user" });
    for ([_][]const u8{ "0", "9223372036854775808" }) |value| {
        try expectDispatchError(error.InvalidInteger, &.{ "task", "waiting-on", "HTPR-7723", "--user", value });
    }
}

test "task waiting-on posts resolved numeric task and user ids or explicit null" {
    for ([_][]const u8{ "task", "tasks" }) |root| {
        try expectRequestCountWithResponses(
            &.{ root, "waiting-on", "htpr-7723", "--user", "6", "--json" },
            &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
            2,
            .POST,
            "/mcp/tasks/waiting-on",
            "{\"taskId\":49511,\"userId\":6}",
        );
        try expectRequestCountWithResponses(
            &.{ root, "waiting-on", "49511", "--user", "none" },
            &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
            2,
            .POST,
            "/mcp/tasks/waiting-on",
            "{\"taskId\":49511,\"userId\":null,\"blockerCommentId\":null}",
        );
    }
    try expectRequestCountWithResponses(
        &.{ "task", "waiting-on", "7723", "--project", "15", "--user", "6" },
        &.{ "{\"tasks\":[{\"id\":49511,\"projectId\":15}]}", "{\"tasks\":[]}" },
        3,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"userId\":6}",
    );
    try expectDispatchErrorWithResponses(
        &.{ "task", "waiting-on", "7723", "--project", "15", "--user", "6" },
        &.{ "{\"tasks\":[{\"id\":49511,\"projectId\":15}]}", "{\"tasks\":[{\"id\":7723,\"projectId\":15}]}" },
        error.AmbiguousTaskIdentifier,
    );
    try expectRequestCountWithResponses(
        &.{ "task", "waiting-on", "id:49511", "--project", "15", "--user", "6" },
        &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
        2,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"userId\":6}",
    );
}

test "task blocker-comment validates inputs before HTTP" {
    try expectDispatchError(error.MissingArgument, &.{ "task", "blocker-comment", "--comment-id", "101" });
    try expectDispatchError(error.MissingOption, &.{ "task", "blocker-comment", "HTPR-7724" });
    try expectDispatchError(error.MissingOption, &.{ "tasks", "blocker-comment", "HTPR-7724", "--comment-id" });
    for ([_][]const u8{ "", "invalid", "-1", "1.5", "+101", "me" }) |value| {
        try expectDispatchError(error.InvalidOptions, &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", value });
    }
    for ([_][]const u8{ "0", "9223372036854775808" }) |value| {
        try expectDispatchError(error.InvalidInteger, &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", value });
    }
}

test "task blocker-comment marks or clears only the comment through both aliases" {
    for ([_][]const u8{ "task", "tasks" }) |root| {
        try expectRequestCountWithResponses(
            &.{ root, "blocker-comment", "htpr-7724", "--comment-id", "101", "--json" },
            &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
            2,
            .POST,
            "/mcp/tasks/waiting-on",
            "{\"taskId\":49511,\"blockerCommentId\":101}",
        );
        try expectRequestCountWithResponses(
            &.{ root, "blocker-comment", "id:49511", "--comment-id", "none" },
            &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
            2,
            .POST,
            "/mcp/tasks/waiting-on",
            "{\"taskId\":49511,\"blockerCommentId\":null}",
        );
    }
}

test "task blocker-comment sends the reason only when it clears the marker" {
    try expectRequestCountWithResponses(
        &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", "none", "--reason", "  Answered on the ticket  " },
        &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
        2,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"blockerCommentId\":null,\"reason\":\"Answered on the ticket\"}",
    );
    for ([_][]const u8{ "", "invalid" }) |value| {
        try expectDispatchError(error.InvalidOptions, &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", "101", "--reason", value });
    }
    try expectDispatchError(error.InvalidOptions, &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", "none", "--reason", "   " });
    const long_reason = "a" ** 501;
    try expectDispatchError(error.InvalidOptions, &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", "none", "--reason", long_reason });
    try expectRequestCountWithResponses(
        &.{ "task", "blocker-comment", "HTPR-7724", "--comment-id", "none", "--reason", "a" ** 500 },
        &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
        2,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"blockerCommentId\":null,\"reason\":\"" ++ ("a" ** 500) ++ "\"}",
    );
}

test "task waiting-on sends the reason when it clears the blocker" {
    try expectRequestCountWithResponses(
        &.{ "task", "waiting-on", "HTPR-7723", "--user", "none", "--reason", "Answered, no longer waiting" },
        &.{"{\"tasks\":[{\"id\":49511,\"projectId\":15}]}"},
        2,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"userId\":null,\"blockerCommentId\":null,\"reason\":\"Answered, no longer waiting\"}",
    );
    try expectDispatchError(error.InvalidOptions, &.{ "task", "waiting-on", "HTPR-7723", "--user", "6", "--reason", "Answered" });
}

test "task blocker-comment resolves board numbers and refuses ambiguity" {
    try expectRequestCountWithResponses(
        &.{ "task", "blocker-comment", "7724", "--project", "15", "--comment-id", "102" },
        &.{ "{\"tasks\":[{\"id\":49511,\"projectId\":15}]}", "{\"tasks\":[]}" },
        3,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"blockerCommentId\":102}",
    );
    try expectDispatchErrorWithResponses(
        &.{ "task", "blocker-comment", "7724", "--project", "15", "--comment-id", "102" },
        &.{ "{\"tasks\":[{\"id\":49511,\"projectId\":15}]}", "{\"tasks\":[{\"id\":7724,\"projectId\":15}]}" },
        error.AmbiguousTaskIdentifier,
    );
}

test "task waiting-on me uses the authenticated user and refuses unreadable identity" {
    try expectRequestCountWithResponses(
        &.{ "tasks", "waiting-on", "HTPR-7723", "--user", "me" },
        &.{ "{\"user\":{\"id\":6},\"agent\":{\"id\":\"agent-1\"}}", "{\"tasks\":[{\"id\":49511,\"projectId\":15}]}" },
        3,
        .POST,
        "/mcp/tasks/waiting-on",
        "{\"taskId\":49511,\"userId\":6}",
    );
    for ([_][]const u8{ "{}", "null", "{\"user\":null}", "{\"user\":{\"id\":0}}", "{\"user\":{\"id\":\"agent-1\"}}" }) |response| {
        try expectDispatchErrorWithResponses(
            &.{ "task", "waiting-on", "HTPR-7723", "--user", "me" },
            &.{response},
            error.InvalidResponse,
        );
    }
    try expectDispatchErrorWithResponses(
        &.{ "task", "waiting-on", "HTPR-7723", "--user", "me" },
        &.{"{\"success\":false,\"error\":\"Unauthorized\"}"},
        error.CommandFailed,
    );
}

test "task assign --self sends assign_self without requiring --assignee" {
    try expectRequest(
        &.{ "task", "assign", "HTPR-6136", "--self" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"assign_self\":true,\"intent\":\"assign\"}",
    );
}

test "task relations and description-history take --project" {
    try expectRequest(
        &.{ "task", "relations", "HTPR-8409", "--project", "15" },
        .GET,
        "/mcp/tasks/relations?ticket_number=HTPR-8409&project_id=15",
        null,
    );
    try expectRequest(
        &.{ "task", "description-history", "HTPR-8409", "--project", "15" },
        .GET,
        "/mcp/tasks/description-versions?ticket_number=HTPR-8409&project_id=15",
        null,
    );
}

test "task related resolves the ticket on the board --project names" {
    try expectRequestCountWithResponses(
        &.{ "task", "related", "HTPR-8409", "--project", "15" },
        &.{ "{\"tasks\":[{\"id\":38870,\"ticketNumber\":\"HTPR-8409\",\"projectId\":15}]}", "{\"success\":true,\"tasks\":[]}" },
        2,
        .GET,
        "/mcp/tasks/related?task_id=38870",
        null,
    );
}

test "task assign and move-to-inbox carry --project into the body" {
    try expectRequest(
        &.{ "task", "assign", "HTPR-8409", "--project", "15", "--assignee", "7" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-8409\",\"project_id\":15,\"user_id\":7,\"intent\":\"assign\"}",
    );
    try expectRequest(
        &.{ "task", "move-to-inbox", "HTPR-8409", "--project", "15" },
        .POST,
        "/mcp/inbox/move",
        "{\"ticket_number\":\"HTPR-8409\",\"project_id\":15}",
    );
}

test "every task subcommand that takes a ticket argument declares --project" {
    const catalog = @embedFile("capabilities.json");
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, catalog, .{});
    defer parsed.deinit();
    const ticket_arguments = [_][]const u8{ "ticket-or-task-id", "ticket-or-id", "ticket", "source", "target" };
    var task_commands: ?[]std.json.Value = null;
    for ((parsed.value.object.get("commands") orelse return error.TestUnexpectedResult).array.items) |command| {
        const name = command.object.get("name") orelse continue;
        if (std.mem.eql(u8, name.string, "task")) task_commands = (command.object.get("commands") orelse continue).array.items;
    }
    var checked: usize = 0;
    for (task_commands orelse return error.TestUnexpectedResult) |command| {
        const name = (command.object.get("name") orelse continue).string;
        const arguments = command.object.get("arguments") orelse continue;
        var takes_ticket = false;
        for (arguments.array.items) |argument| {
            const argument_name = argument.object.get("name") orelse continue;
            for (ticket_arguments) |wanted| {
                if (std.mem.eql(u8, argument_name.string, wanted)) takes_ticket = true;
            }
        }
        if (!takes_ticket) continue;
        checked += 1;
        var declares = false;
        if (command.object.get("options")) |options| {
            for (options.array.items) |option| {
                const flags = option.object.get("flags") orelse continue;
                if (std.mem.indexOf(u8, flags.string, "--project") != null) declares = true;
            }
        }
        if (!declares) std.debug.print("task {s} takes a ticket argument and does not declare --project\n", .{name});
        try std.testing.expect(declares);
    }
    try std.testing.expect(checked >= 15);
}

test "task assign --assignee <agent-uuid> is confirmed by that exact agent in the response" {
    try expectRequestWithResponses(
        &.{ "task", "assign", "HTPR-6136", "--assignee", "agent-1" },
        &.{"{\"assignees\":[{\"userId\":6,\"agent\":{\"id\":\"agent-1\"}}]}"},
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"agent-1\",\"intent\":\"assign\"}",
    );
}

test "task assign --assignee <agent-uuid> fails when the response shows a different agent" {
    try expectDispatchErrorWithResponses(
        &.{ "task", "assign", "HTPR-6136", "--assignee", "agent-1" },
        &.{"{\"assignees\":[{\"userId\":6,\"agent\":{\"id\":\"agent-2\"}}]}"},
        error.AssigneeNotConfirmed,
    );
}

test "task assign --agent <display name> resolves the agent id on the ticket's board" {
    // HTPR-8538: an agent knows its own display name, not its uuid, and the
    // assign route only reads agent_id. One members read turns the name into
    // the id before the single write.
    try expectRequestCountWithResponses(
        &.{ "task", "assign", "HTPR-6136", "--agent", "Runner 3" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"projectId\":15,\"ticketNumber\":\"HTPR-6136\"}]}",
            "{\"success\":true,\"members\":[{\"id\":6,\"displayName\":\"Valentin Yeo\"},{\"id\":\"agent-1\",\"displayName\":\"Runner 3\"}]}",
            "{\"assignees\":[{\"userId\":6,\"agent\":{\"id\":\"agent-1\"}}]}",
        },
        3,
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"agent-1\",\"intent\":\"assign\"}",
    );
}

test "task unassign --agent <display name> resolves the agent id and verifies the row is gone" {
    try expectRequestCountWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--agent", "Runner 3" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"projectId\":15,\"ticketNumber\":\"HTPR-6136\"}]}",
            "{\"success\":true,\"members\":[{\"id\":\"agent-1\",\"displayName\":\"Runner 3\"}]}",
            "{\"assignees\":[{\"userId\":6}]}",
        },
        3,
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"agent-1\",\"intent\":\"unassign\"}",
    );
}

test "task assign --agent me is the --self request and reads no member list" {
    try expectRequest(
        &.{ "task", "assign", "HTPR-6136", "--agent", "me" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"assign_self\":true,\"intent\":\"assign\"}",
    );
}

test "task assign --agent <uuid> sends the id without a member read" {
    try expectRequestWithResponses(
        &.{ "task", "assign", "HTPR-6136", "--agent", "7e72ef7c-26b7-45a3-b189-9482ed0ead59" },
        &.{"{\"assignees\":[{\"userId\":6,\"agent\":{\"id\":\"7e72ef7c-26b7-45a3-b189-9482ed0ead59\"}}]}"},
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"7e72ef7c-26b7-45a3-b189-9482ed0ead59\",\"intent\":\"assign\"}",
    );
}

test "task assign --agent refuses an unknown name before any write" {
    try expectDispatchErrorAfterRequests(
        &.{ "task", "assign", "HTPR-6136", "--agent", "No Such Agent" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"projectId\":15,\"ticketNumber\":\"HTPR-6136\"}]}",
            "{\"success\":true,\"members\":[{\"id\":\"agent-1\",\"displayName\":\"Runner 3\"}]}",
        },
        error.InvalidOptions,
        2,
        .GET,
        "/mcp/projects/15/members",
    );
}

test "task assign --agent refuses two agents with the same name before any write" {
    try expectDispatchErrorAfterRequests(
        &.{ "task", "assign", "HTPR-6136", "--agent", "Runner 3" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"projectId\":15,\"ticketNumber\":\"HTPR-6136\"}]}",
            "{\"success\":true,\"members\":[{\"id\":\"agent-1\",\"displayName\":\"Runner 3\"},{\"id\":\"agent-2\",\"displayName\":\"runner 3\"}]}",
        },
        error.InvalidOptions,
        2,
        .GET,
        "/mcp/projects/15/members",
    );
}

test "task assign --agent never sends a person's name as an agent id" {
    try expectDispatchErrorAfterRequests(
        &.{ "task", "assign", "HTPR-6136", "--agent", "Valentin Yeo" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"projectId\":15,\"ticketNumber\":\"HTPR-6136\"}]}",
            "{\"success\":true,\"members\":[{\"id\":6,\"displayName\":\"Valentin Yeo\"},{\"id\":\"agent-1\",\"displayName\":\"Runner 3\"}]}",
        },
        error.InvalidOptions,
        2,
        .GET,
        "/mcp/projects/15/members",
    );
}

test "task assign --agent refuses a numeric id and both agent flags together" {
    try expectDispatchErrorAfterRequests(
        &.{ "task", "assign", "HTPR-6136", "--agent", "6" },
        &.{},
        error.InvalidOptions,
        0,
        null,
        null,
    );
    try expectDispatchErrorAfterRequests(
        &.{ "task", "assign", "HTPR-6136", "--agent", "Runner 3", "--assignee", "6" },
        &.{},
        error.InvalidOptions,
        0,
        null,
        null,
    );
}

test "task unassign --assignee <agent-uuid> succeeds when the row is gone" {
    try expectRequestWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "agent-1" },
        &.{"{\"assignees\":[{\"userId\":6}]}"},
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"agent-1\",\"intent\":\"unassign\"}",
    );
}

test "task unassign --assignee <agent-uuid> fails when the agent row survives" {
    try expectDispatchErrorWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "agent-1" },
        &.{"{\"assignees\":[{\"userId\":6,\"agent\":{\"id\":\"agent-1\"}}]}"},
        error.AssigneeNotRemoved,
    );
}

test "task unassign --assignee <user-id> removes agent-linked rows via their agent id" {
    // HTPR-6311: `tasks get` shows this row under user id 6, but a user_id
    // unassign silently no-ops on agent-linked rows.
    try expectRequestWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "6" },
        &.{ "{\"tasks\":[{\"id\":38870,\"assignees\":[{\"id\":6,\"agent\":{\"id\":\"agent-1\"}}]}]}", "{}" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"agent_id\":\"agent-1\",\"intent\":\"unassign\"}",
    );
}

test "task unassign --assignee <user-id> removes a plain row via user_id" {
    try expectRequestWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "6" },
        &.{ "{\"tasks\":[{\"id\":38870,\"assignees\":[{\"id\":6}]}]}", "{}" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"user_id\":6,\"intent\":\"unassign\"}",
    );
}

test "task unassign --assignee <user-id> removes plain and agent rows, then verifies" {
    try expectRequestWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "6" },
        &.{
            "{\"tasks\":[{\"id\":38870,\"assignees\":[{\"id\":6,\"agent\":{\"id\":\"agent-1\"}},{\"id\":6}]}]}",
            "{}",
            "{\"assignees\":[]}",
        },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"user_id\":6,\"intent\":\"unassign\"}",
    );
}

test "task unassign --assignee <user-id> with no matching rows stays an idempotent no-op" {
    try expectRequestWithResponses(
        &.{ "task", "unassign", "HTPR-6136", "--assignee", "6" },
        &.{ "{\"tasks\":[{\"id\":38870,\"assignees\":[{\"id\":7}]}]}", "{}" },
        .POST,
        "/mcp/assignees/assign",
        "{\"ticket_number\":\"HTPR-6136\",\"user_id\":6,\"intent\":\"unassign\"}",
    );
}

test "comment add accepts positional text" {
    try expectRequest(
        &.{ "comment", "add", "HTPR-6501", "First paragraph\n\nSecond paragraph" },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-6501\",\"text\":\"<p>First paragraph</p><p>Second paragraph</p>\"}",
    );
}

test "comment add bare --improve posts the default rewrite" {
    try expectRequestCountWithResponses(
        &.{ "comment", "add", "HTPR-6574", "--improve", "--text", "<p>Draft</p>" },
        &.{
            "{\"tasks\":[{\"id\":42349,\"projectId\":15}]}",
            "{\"html\":\"<p>Improved readability</p>\"}",
            "{}",
        },
        3,
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-6574\",\"text\":\"<p>Improved readability</p>\"}",
    );
}

test "comment add --improve-command posts the requested rewrite" {
    try expectRequestCountWithResponses(
        &.{ "comment", "add", "HTPR-6574", "--improve", "--improve-command", "summarize", "--text", "<p>Draft</p>" },
        &.{
            "{\"tasks\":[{\"id\":42349,\"projectId\":15}]}",
            "{\"html\":\"<p>Summary</p>\"}",
            "{}",
        },
        3,
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-6574\",\"text\":\"<p>Summary</p>\"}",
    );
}

test "task create composes from a rough note without a title" {
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--compose", "--prompt", "broken pdf link" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"compose\":true,\"prompt\":\"broken pdf link\"}",
    );
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--compose", "--prompt", "broken pdf link", "--title", "Report link", "--instructions", "keep it short", "--priority", "high" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"title\":\"Report link\",\"compose\":true,\"prompt\":\"broken pdf link\",\"custom_instructions\":\"keep it short\",\"priority\":2}",
    );
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--compose", "--description", "<p>broken pdf link</p>" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"compose\":true,\"description\":\"<p>broken pdf link</p>\"}",
    );
    // The plain path is untouched: a title is required and no compose field is sent.
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--title", "Foo" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"title\":\"Foo\"}",
    );
    try expectDispatchError(error.MissingOption, &.{ "task", "create", "--project", "15" });
    try expectDispatchError(error.MissingArgument, &.{ "task", "create", "--project", "15", "--compose" });
    try expectDispatchError(error.MissingArgument, &.{ "task", "create", "--project", "15", "--compose", "--instructions", "keep it short" });
    try expectDispatchError(error.InvalidOptions, &.{ "task", "create", "--project", "15", "--title", "Foo", "--prompt", "note" });
}

test "ai write creates a composed ticket in one call" {
    try expectRequest(
        &.{ "ai", "write", "--project", "15", "--create", "rough messy note" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"compose\":true,\"prompt\":\"rough messy note\",\"custom_instructions\":\"\"}",
    );
    try expectRequest(
        &.{ "ai", "write", "rough messy note", "--project", "15", "--create", "--instructions", "keep it short" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"compose\":true,\"prompt\":\"rough messy note\",\"custom_instructions\":\"keep it short\"}",
    );
    try expectDispatchError(error.InvalidOptions, &.{ "ai", "write", "note", "--project", "15", "--create", "--task", "HTPR-4650" });
    try expectDispatchError(error.InvalidOptions, &.{ "ai", "write", "note", "--project", "15", "--create", "--apply" });
    try expectDispatchError(error.MissingOption, &.{ "ai", "write", "note", "--create" });
    // The existing task path still drafts and applies through the Task Writer.
    try expectRequestCountWithResponses(
        &.{ "ai", "write", "tighten this", "--task", "HTPR-4650", "--project", "15", "--apply" },
        &.{
            "{\"tasks\":[{\"id\":35007,\"projectId\":15,\"title\":\"Report\",\"description\":\"Body\"}]}",
            "{\"mode\":\"task_writer\",\"html\":\"<p>tight</p>\",\"title\":\"Report link\"}",
            "{\"success\":true,\"task\":{\"id\":35007}}",
        },
        3,
        .POST,
        "/mcp/tasks/update",
        "{\"task_id\":35007,\"description\":\"<p>tight</p>\",\"title\":\"Report link\"}",
    );
}

test "the catalog advertises compose create and ai write --create" {
    const catalog = @embedFile("capabilities.json");
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, catalog, .{});
    defer parsed.deinit();
    var task_options: ?[]std.json.Value = null;
    var ai_options: ?[]std.json.Value = null;
    for ((parsed.value.object.get("commands") orelse return error.TestUnexpectedResult).array.items) |command| {
        const parent = (command.object.get("name") orelse continue).string;
        for ((command.object.get("commands") orelse continue).array.items) |subcommand| {
            const name = (subcommand.object.get("name") orelse continue).string;
            const options = subcommand.object.get("options") orelse continue;
            if (std.mem.eql(u8, parent, "task") and std.mem.eql(u8, name, "create")) task_options = options.array.items;
            if (std.mem.eql(u8, parent, "ai") and std.mem.eql(u8, name, "write")) ai_options = options.array.items;
        }
    }
    const create_options = task_options orelse return error.TestUnexpectedResult;
    for ([_][]const u8{ "--compose", "--prompt <text>", "--instructions <text>" }) |flag| {
        try std.testing.expect(optionsInclude(create_options, flag));
    }
    // A plain create still needs words: --title drops to optional only through --compose.
    for (create_options) |option| {
        const flags = (option.object.get("flags") orelse continue).string;
        if (!std.mem.eql(u8, flags, "--title <text>")) continue;
        try std.testing.expect(!(option.object.get("required") orelse return error.TestUnexpectedResult).bool);
    }
    const write_options = ai_options orelse return error.TestUnexpectedResult;
    try std.testing.expect(optionsInclude(write_options, "--create"));
    try std.testing.expect(!optionsInclude(write_options, "--compose"));
}

fn optionsInclude(options: []std.json.Value, wanted: []const u8) bool {
    for (options) |option| {
        const flags = (option.object.get("flags") orelse continue).string;
        if (std.mem.eql(u8, flags, wanted)) return true;
    }
    return false;
}

test "comment add and task descriptions wrap bare text in HTML paragraphs" {
    try expectRequest(
        &.{ "comment", "add", "HTPR-6501", "--text", "First paragraph\n\nSecond paragraph" },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-6501\",\"text\":\"<p>First paragraph</p><p>Second paragraph</p>\"}",
    );
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--title", "Wrapped", "--description", "First paragraph\n\nSecond paragraph" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"title\":\"Wrapped\",\"description\":\"<p>First paragraph</p><p>Second paragraph</p>\"}",
    );
    try expectRequest(
        &.{ "task", "update", "HTPR-6501", "--description", "First paragraph\n\nSecond paragraph" },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6501\",\"description\":\"<p>First paragraph</p><p>Second paragraph</p>\"}",
    );
}

test "comment add and task descriptions keep leading HTML block tags" {
    try expectRequest(
        &.{ "comment", "add", "HTPR-6501", "--text", "<blockquote>Already HTML</blockquote>" },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-6501\",\"text\":\"<blockquote>Already HTML</blockquote>\"}",
    );
    try expectRequest(
        &.{ "task", "create", "--project", "15", "--title", "HTML", "--description", "<h2>Already HTML</h2>" },
        .POST,
        "/mcp/tasks/create",
        "{\"project_id\":15,\"title\":\"HTML\",\"description\":\"<h2>Already HTML</h2>\"}",
    );
}

test "task update --description-file reads the file and takes precedence over --description" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(.{ .sub_path = "description.html", .data = "<p>from file</p>" });
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    const path = try std.fs.path.join(std.testing.allocator, &.{ directory, "description.html" });
    defer std.testing.allocator.free(path);

    try expectRequest(
        &.{ "task", "update", "HTPR-6136", "--description", "ignored", "--description-file", path },
        .POST,
        "/mcp/tasks/update",
        "{\"ticket_number\":\"HTPR-6136\",\"description\":\"<p>from file</p>\"}",
    );
}

test "pages update preserves type unless explicitly requested" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(.{ .sub_path = "report.html", .data = "<h1>Report</h1>" });
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    const path = try std.fs.path.join(std.testing.allocator, &.{ directory, "report.html" });
    defer std.testing.allocator.free(path);

    try expectRequest(
        &.{ "pages", "update", "265", "--markdown-file", path },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"<h1>Report</h1>\",\"mode\":\"replace\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--content", "<h1>Report</h1>", "--canvas" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"<h1>Report</h1>\",\"content_type\":\"html_canvas\",\"mode\":\"replace\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--content", "<h1>Report</h1>", "--html" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"<h1>Report</h1>\",\"content_type\":\"html\",\"mode\":\"replace\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--content", "# Report", "--markdown" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"# Report\",\"content_type\":\"markdown\",\"mode\":\"replace\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--content", "# Report", "--mode", "prepend" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"# Report\",\"mode\":\"prepend\"}",
    );
    try expectRequest(
        &.{ "pages", "append", "265", "--content", "More" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"More\",\"mode\":\"append\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--title", "Report" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"title\":\"Report\"}",
    );
}

test "pages create keeps markdown default and explicit canvas" {
    try expectRequest(
        &.{ "pages", "create", "--task", "HTPR-6893", "--content", "# Report" },
        .POST,
        "/mcp/pages/create",
        "{\"ticket_number\":\"HTPR-6893\",\"content\":\"# Report\",\"content_type\":\"markdown\"}",
    );
    try expectRequest(
        &.{ "pages", "create", "--task", "HTPR-6893", "--content", "<h1>Report</h1>", "--canvas" },
        .POST,
        "/mcp/pages/create",
        "{\"ticket_number\":\"HTPR-6893\",\"content\":\"<h1>Report</h1>\",\"content_type\":\"html_canvas\"}",
    );
}

test "pages create takes --project to pick the project a ticket number belongs to" {
    try expectRequest(
        &.{ "pages", "create", "--task", "8419", "--project", "15", "--title", "Report", "--content", "# Report" },
        .POST,
        "/mcp/pages/create",
        "{\"task_id\":8419,\"project_id\":15,\"title\":\"Report\",\"content\":\"# Report\",\"content_type\":\"markdown\"}",
    );
    try expectRequest(
        &.{ "pages", "create", "--task", "HTPR-8419", "--project", "15", "--content", "# Report" },
        .POST,
        "/mcp/pages/create",
        "{\"ticket_number\":\"HTPR-8419\",\"project_id\":15,\"content\":\"# Report\",\"content_type\":\"markdown\"}",
    );
}

fn tmpFile(tmp: *std.testing.TmpDir, sub_path: []const u8, data: []const u8) ![]const u8 {
    try tmp.dir.writeFile(.{ .sub_path = sub_path, .data = data });
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    return std.fs.path.join(std.testing.allocator, &.{ directory, sub_path });
}

test "pages read content from --html-file and --content-file" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const html_path = try tmpFile(&tmp, "report.html", "<h1>Report</h1>");
    defer std.testing.allocator.free(html_path);
    const content_path = try tmpFile(&tmp, "notes.md", "# Notes");
    defer std.testing.allocator.free(content_path);

    try expectRequest(
        &.{ "pages", "create", "--task", "HTPR-6893", "--html-file", html_path },
        .POST,
        "/mcp/pages/create",
        "{\"ticket_number\":\"HTPR-6893\",\"content\":\"<h1>Report</h1>\",\"content_type\":\"html\"}",
    );
    try expectRequest(
        &.{ "pages", "create", "--task", "HTPR-6893", "--content-file", content_path },
        .POST,
        "/mcp/pages/create",
        "{\"ticket_number\":\"HTPR-6893\",\"content\":\"# Notes\",\"content_type\":\"markdown\"}",
    );
    try expectRequest(
        &.{ "pages", "update", "265", "--content-file", content_path },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"# Notes\",\"mode\":\"replace\"}",
    );
    try expectRequest(
        &.{ "pages", "append", "265", "--html-file", html_path },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"content\":\"<h1>Report</h1>\",\"content_type\":\"html\",\"mode\":\"append\"}",
    );
}

test "pages --html-file carries a report larger than one argv string" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const size = 200 * 1024;
    const html = try std.testing.allocator.alloc(u8, size);
    defer std.testing.allocator.free(html);
    @memset(html, 'x');
    const html_path = try tmpFile(&tmp, "big.html", html);
    defer std.testing.allocator.free(html_path);

    const body = try std.fmt.allocPrint(std.testing.allocator, "{{\"id\":265,\"content\":\"{s}\",\"content_type\":\"html\",\"mode\":\"replace\"}}", .{html});
    defer std.testing.allocator.free(body);

    try expectRequest(
        &.{ "pages", "update", "265", "--html-file", html_path },
        .POST,
        "/mcp/pages/update",
        body,
    );
}

test "agents get reads one owned agent" {
    try expectRequest(
        &.{ "agents", "get", "--id", "a0e75f8c-9080-47bd-b09a-71c55bd34a87" },
        .GET,
        "/mcp/agents/a0e75f8c-9080-47bd-b09a-71c55bd34a87",
        null,
    );
    try expectRequest(
        &.{ "agents", "get", "a0e75f8c-9080-47bd-b09a-71c55bd34a87" },
        .GET,
        "/mcp/agents/a0e75f8c-9080-47bd-b09a-71c55bd34a87",
        null,
    );
    try expectDispatchError(error.MissingArgument, &.{ "agents", "get" });
}

test "agents update --visibility sends a visibility-only body" {
    try expectRequest(
        &.{ "agents", "update", "--id", "agent-1", "--visibility", "TEAM" },
        .PATCH,
        "/mcp/agents/agent-1",
        "{\"visibility\":\"TEAM\"}",
    );
    try expectRequest(
        &.{ "agents", "update", "--id", "agent-1", "--visibility", "PRIVATE" },
        .PATCH,
        "/mcp/agents/agent-1",
        "{\"visibility\":\"PRIVATE\"}",
    );
}

test "agents update --name sends a display_name body" {
    try expectRequest(
        &.{ "agents", "update", "--id", "agent-1", "--name", "Ops Script" },
        .PATCH,
        "/mcp/agents/agent-1",
        "{\"display_name\":\"Ops Script\"}",
    );
}

test "agents update refuses to mix visibility with project changes or an unknown value" {
    try expectDispatchError(
        error.InvalidOptions,
        &.{ "agents", "update", "--id", "agent-1", "--visibility", "TEAM", "--add-project", "15" },
    );
    try expectDispatchError(
        error.InvalidOptions,
        &.{ "agents", "update", "--id", "agent-1", "--visibility", "PUBLIC" },
    );
    try expectDispatchError(
        error.InvalidOptions,
        &.{ "agents", "update", "--id", "agent-1", "--visibility", "TEAM", "--name", "Ops Script" },
    );
}

test "agents update refuses to mix --name with project changes" {
    try expectDispatchError(
        error.InvalidOptions,
        &.{ "agents", "update", "--id", "agent-1", "--name", "Ops Script", "--add-project", "15" },
    );
}

test "agents setup help lists flags and example" {
    try router.validateCommandPath(std.testing.allocator, &.{ "agents", "setup" }, true);
    var out: [16384]u8 = undefined;
    const printed = try expectHelpRequest(&.{ "agents", "setup", "--help" }, &out);
    try std.testing.expect(std.mem.indexOf(u8, printed, "Usage: hypertask agents setup [options]") != null);
    for ([_][]const u8{ "--name <display-name> (required)", "--project <id>", "--mission <text>", "--management-key <htmk>", "--base-url <url>", "--profile <name>", "--print-token" }) |flag| {
        try std.testing.expect(std.mem.indexOf(u8, printed, flag) != null);
    }
    try std.testing.expect(std.mem.indexOf(u8, printed, "Example:\n  hypertask agents setup --name <display-name>") != null);
}

test "agents setup rejects missing and invalid inputs before any request" {
    const posix = std.posix;
    const cases = [_]struct { argv: []const []const u8, expected: []const u8 }{
        .{ .argv = &.{ "agents", "setup" }, .expected = "--name <display-name>" },
        .{ .argv = &.{ "agents", "setup", "--name", "   " }, .expected = "--name must contain 1 to 60 printable characters" },
        .{ .argv = &.{ "agents", "setup", "--name", "Agent", "--project", "0" }, .expected = "--project must be a positive integer" },
        .{ .argv = &.{ "agents", "setup", "--name", "Agent", "--project", "abc" }, .expected = "--project must be a positive integer" },
        .{ .argv = &.{ "agents", "setup", "--name", "Agent", "--base-url", "ftp://example.test" }, .expected = "--base-url must be an http or https URL" },
        .{ .argv = &.{ "agents", "setup", "--name", "Agent", "--mission", "   " }, .expected = "--mission must contain text" },
        .{ .argv = &.{ "agents", "setup", "--name", "Agent", "--profile", "a" ** 61 }, .expected = "--profile must contain 1 to 60 printable characters" },
    };
    for (cases) |case| {
        const pipe = try posix.pipe();
        {
            defer posix.close(pipe[1]);
            const saved_stderr = try posix.dup(2);
            defer posix.close(saved_stderr);
            try posix.dup2(pipe[1], 2);
            defer posix.dup2(saved_stderr, 2) catch {};
            try expectDispatchError(error.InvalidOptions, case.argv);
        }
        var captured: [2048]u8 = undefined;
        const printed = try posix.read(pipe[0], &captured);
        posix.close(pipe[0]);
        try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], case.expected) != null);
    }

    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var parsed = try args.parse(allocator, &.{ "agents", "setup", "--name", "Agent" });
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{ .client = &client, .allocator = allocator, .args = &parsed, .cfg = &cfg, .json = true, .request_recorder = &recorder };
    const pipe = try posix.pipe();
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.InvalidOptions, router.dispatch(&context));
    }
    var captured: [2048]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    posix.close(pipe[0]);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "--management-key <htmk_...>") != null);
    try std.testing.expectEqual(@as(usize, 0), recorder.responses_index);
}

test "agents setup creates an agent, saves its token, and verifies sign-in" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    const directory = try tmp.dir.realpathAlloc(allocator, ".");
    const config_path = try std.fs.path.join(allocator, &.{ directory, "config.json" });
    config.testing.config_path = config_path;
    defer config.testing.config_path = null;

    const argv = [_][]const u8{ "agents", "setup", "--name", "Release Agent", "--project", "15,42", "--project", "15", "--mission", "Ship releases", "--profile", "release", "--management-key", "htmk_test", "--base-url", "https://example.test/api/" };
    var parsed = try args.parse(allocator, &argv);
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator, .token = "old-token", .management_key = "htmk_test" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = &.{
        "{\"success\":true,\"agent\":{\"id\":\"agent-1\",\"display_name\":\"Release Agent\"},\"token\":\"new-agent-token\"}",
        "{\"success\":true,\"user\":{\"id\":6,\"displayName\":\"Maria Lopez\",\"email\":\"m@example.com\"},\"agent\":{\"id\":\"agent-1\",\"displayName\":\"Release Agent\"},\"boards\":[{\"id\":15,\"title\":\"Product Launch\",\"name\":\"Product Launch\",\"boardUrl\":\"https://app.hypertask.ai/project?id=15\"},{\"id\":42,\"title\":\"Docs\",\"name\":\"Docs\",\"boardUrl\":\"https://app.hypertask.ai/project?id=42\"}],\"boardsTotal\":2}",
    };
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{ .client = &client, .allocator = allocator, .args = &parsed, .cfg = &cfg, .json = true, .request_recorder = &recorder };
    try @import("option_validate.zig").rejectUnknownOptions(allocator, &parsed);
    try router.dispatch(&context);

    try std.testing.expectEqual(@as(usize, 2), recorder.calls.items.len);
    try std.testing.expectEqual(std.http.Method.POST, recorder.calls.items[0].method);
    try std.testing.expectEqualStrings("/mcp/admin/agents", recorder.calls.items[0].path);
    try std.testing.expectEqualStrings("{\"display_name\":\"Release Agent\",\"project_ids\":[15,42],\"role\":\"write\"}", recorder.calls.items[0].body.?);
    try std.testing.expectEqual(std.http.Method.GET, recorder.calls.items[1].method);
    try std.testing.expectEqualStrings("/mcp/hello", recorder.calls.items[1].path);

    const json_util = @import("json_util.zig");
    const printed = recorder.printed orelse return error.TestUnexpectedResult;
    try std.testing.expect(std.mem.indexOf(u8, printed, "new-agent-token") == null);
    const output_doc = try std.json.parseFromSlice(std.json.Value, allocator, printed, .{});
    defer output_doc.deinit();
    try std.testing.expectEqualStrings("Release Agent", json_util.stringField(output_doc.value, "name").?);
    try std.testing.expectEqualStrings("agent-1", json_util.stringField(output_doc.value, "id").?);
    const boards = json_util.arrayField(output_doc.value, "boards").?;
    try std.testing.expectEqual(@as(usize, 2), boards.len);
    try std.testing.expectEqual(@as(i64, 15), json_util.integerField(boards[0], "id", true).?);
    try std.testing.expectEqualStrings("Product Launch", json_util.stringField(boards[0], "title").?);

    const raw = try tmp.dir.readFileAlloc(allocator, "config.json", 4096);
    const saved = try std.json.parseFromSlice(std.json.Value, allocator, raw, .{});
    defer saved.deinit();
    try std.testing.expectEqualStrings("new-agent-token", json_util.stringField(saved.value, "token").?);
    try std.testing.expectEqualStrings("https://example.test/api", json_util.stringField(saved.value, "apiUrl").?);
    try std.testing.expectEqualStrings("htmk_test", json_util.stringField(saved.value, "managementKey").?);
    try std.testing.expectEqualStrings("Ship releases", json_util.stringField(saved.value, "mission").?);
    try std.testing.expectEqualStrings("release", json_util.stringField(saved.value, "profile").?);

    var printed_args = try args.parse(allocator, &.{ "agents", "setup", "--name", "Release Agent", "--project", "15", "--print-token" });
    defer printed_args.deinit();
    recorder.responses_index = 0;
    const printed_context = command_context.Context{ .client = &client, .allocator = allocator, .args = &printed_args, .cfg = &cfg, .json = true, .request_recorder = &recorder };
    try router.dispatch(&printed_context);
    try std.testing.expect(std.mem.indexOf(u8, recorder.printed.?, "new-agent-token") != null);
}

// The refused-sharing answer the user actually reads is the server's error
// body, so assert it reaches stdout before the exit code is chosen.
test "a refused visibility change prints the server error body" {
    const posix = std.posix;
    const http = @import("http.zig");
    const output = @import("output.zig");

    var body_storage =
        ("{\"success\":false,\"error\":\"Enable a provider key before sharing this agent with the team (TEAM_VISIBILITY_KEY_REQUIRED)\"}").*;
    var response = http.Response{ .status = .conflict, .body = &body_storage, .allocator = std.testing.allocator };

    const pipe = try posix.pipe();
    const saved_stdout = try posix.dup(1);
    try posix.dup2(pipe[1], 1);
    const result = output.finish(&response);
    try posix.dup2(saved_stdout, 1);
    posix.close(saved_stdout);
    posix.close(pipe[1]);

    try std.testing.expectError(error.ApiFailure, result);
    var captured: [512]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    posix.close(pipe[0]);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "TEAM_VISIBILITY_KEY_REQUIRED") != null);
}

test "task update label catalog states replace vs add" {
    const catalog = @embedFile("capabilities.json");
    try std.testing.expect(std.mem.indexOf(u8, catalog, "Replace the ticket's entire label set") != null);
    try std.testing.expect(std.mem.indexOf(u8, catalog, "--add-label <list>") != null);
    try std.testing.expect(std.mem.indexOf(u8, catalog, "--remove-label <list>") != null);
}

test "view create and update catalog offers empty column visibility" {
    const catalog = @embedFile("capabilities.json");
    const flag = "--empty-columns <Show|Hidden>";
    const description = "Show keeps empty columns visible. Hidden hides columns that have no tickets.";
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, catalog, .{});
    defer parsed.deinit();
    var view_commands: ?[]std.json.Value = null;
    for ((parsed.value.object.get("commands") orelse return error.TestUnexpectedResult).array.items) |command| {
        const name = command.object.get("name") orelse continue;
        if (std.mem.eql(u8, name.string, "view")) view_commands = (command.object.get("commands") orelse continue).array.items;
    }
    var found: usize = 0;
    for (view_commands orelse return error.TestUnexpectedResult) |command| {
        const name = (command.object.get("name") orelse continue).string;
        if (!std.mem.eql(u8, name, "create") and !std.mem.eql(u8, name, "update")) continue;
        var listed = false;
        for ((command.object.get("options") orelse return error.TestUnexpectedResult).array.items) |option| {
            const flags = (option.object.get("flags") orelse continue).string;
            const text = (option.object.get("description") orelse continue).string;
            if (std.mem.eql(u8, flags, flag) and std.mem.eql(u8, text, description)) listed = true;
        }
        try std.testing.expect(listed);
        found += 1;
    }
    try std.testing.expectEqual(@as(usize, 2), found);
}

test "task link catalog lists the relation types and the default" {
    const catalog = @embedFile("capabilities.json");
    try std.testing.expect(std.mem.indexOf(u8, catalog, "--type <type>") != null);
    try std.testing.expect(std.mem.indexOf(u8, catalog, "Relation type: RelatedTo (the default), BlockedBy, or BlockedTo") != null);
}

test "update reuses ticket resolution for section and labels" {
    try expectSectionOutcome(
        &.{ "task", "update", "HTPR-6805", "--section", "Done", "--labels", "CLI" },
        &.{
            "{\"tasks\":[{\"id\":35007,\"projectId\":101}]}",
            "{\"sections\":[{\"id\":2,\"section_title\":\"Done\"}]}",
            "{\"labels\":[{\"id\":\"cli-label-id\",\"name\":\"CLI\"}]}",
            "{\"success\":true,\"task\":{\"id\":35007,\"ticketNumber\":\"HTPR-6805\",\"projectId\":101,\"sectionId\":2}}",
            "{\"success\":true,\"tasks\":[{\"id\":35007,\"sectionId\":2,\"marker\":\"readback-only\"}]}",
        },
        &.{},
        .{
            .count = 5,
            .stderr = "",
            .write_body = "{\"ticket_number\":\"HTPR-6805\",\"sectionId\":2,\"labels\":[\"cli-label-id\"]}",
            .read_path = "/mcp/tasks?task_id=35007",
            .printed_has = "https://app.hypertask.ai/detail/project-101/6805",
            .printed_lacks = "readback-only",
        },
    );
}

const SectionOutcome = struct {
    count: usize,
    err: ?anyerror = null,
    stderr: []const u8,
    write_body: []const u8,
    read_path: ?[]const u8 = null,
    printed_has: ?[]const u8 = null,
    printed_lacks: ?[]const u8 = null,
};

fn expectSectionOutcome(
    argv: []const []const u8,
    responses: []const []const u8,
    statuses: []const std.http.Status,
    expected: SectionOutcome,
) !void {
    const posix = std.posix;
    const output = @import("output.zig");
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = responses;
    recorder.response_statuses = statuses;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &parsed,
        .cfg = &cfg,
        .json = true,
        .request_recorder = &recorder,
    };

    try @import("option_validate.zig").rejectUnknownOptions(allocator, &parsed);
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stdout = try posix.dup(1);
        defer posix.close(saved_stdout);
        try posix.dup2(pipe[1], 1);
        defer posix.dup2(saved_stdout, 1) catch {};
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        const result = router.dispatch(&context);
        result catch |err| output.printFailure(err);
        if (expected.err) |err| {
            try std.testing.expectError(err, result);
            try std.testing.expectEqual(@as(u8, 4), output.exitCode(err));
        } else {
            try result;
        }
    }
    var captured: [2048]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expectEqualStrings(expected.stderr, captured[0..printed]);
    try std.testing.expectEqual(expected.count, recorder.calls.items.len);

    const last = recorder.calls.items[recorder.calls.items.len - 1];
    if (expected.read_path) |read_path| {
        const write = recorder.calls.items[recorder.calls.items.len - 2];
        try std.testing.expectEqual(std.http.Method.POST, write.method);
        try std.testing.expectEqualStrings("/mcp/tasks/update", write.path);
        try std.testing.expectEqualStrings(expected.write_body, write.body.?);
        try std.testing.expectEqual(std.http.Method.GET, last.method);
        try std.testing.expectEqualStrings(read_path, last.path);
        try std.testing.expect(last.body == null);
    } else {
        try std.testing.expectEqual(std.http.Method.POST, last.method);
        try std.testing.expectEqualStrings("/mcp/tasks/update", last.path);
        try std.testing.expectEqualStrings(expected.write_body, last.body.?);
    }
    if (expected.err != null) {
        try std.testing.expect(recorder.printed == null);
    } else {
        const body = recorder.printed orelse return error.MissingPrintedSectionChange;
        if (expected.printed_has) |needle| try std.testing.expect(std.mem.indexOf(u8, body, needle) != null);
        if (expected.printed_lacks) |needle| try std.testing.expect(std.mem.indexOf(u8, body, needle) == null);
    }
}

test "feedback posts default category and explicit metadata and note" {
    const response = "{\"success\":true,\"ticketNumber\":\"TEST-1\",\"url\":\"https://example.test/1\",\"deduped\":false,\"count\":1}";
    try expectRequestCountWithResponses(
        &.{ "feedback", "Unexpected failure" },
        &.{response},
        1,
        .POST,
        "/mcp/feedback",
        "{\"surface\":\"cli\",\"client\":\"hypertask-cli\",\"category\":\"other\",\"note\":\"Unexpected failure\"}",
    );
    try expectRequestCountWithResponses(
        &.{ "feedback", "Failed \"again\"\n", "--category", "call_failed", "--tool", "task get", "--status", "503", "--error-code", "upstream-error", "--error", "Unavailable", "--surface", "agent", "--json" },
        &.{response},
        1,
        .POST,
        "/mcp/feedback",
        "{\"surface\":\"agent\",\"client\":\"hypertask-cli\",\"category\":\"call_failed\",\"tool\":\"task-get\",\"status\":503,\"errorCode\":\"upstream-error\",\"error\":\"Unavailable\",\"note\":\"Failed \\\"again\\\"\\n\"}",
    );
}

test "feedback accepts every category without a note" {
    const response = "{\"success\":true,\"ticketNumber\":\"TEST-1\",\"url\":\"https://example.test/1\",\"deduped\":false,\"count\":1}";
    try expectRequestCountWithResponses(
        &.{"feedback"},
        &.{response},
        1,
        .POST,
        "/mcp/feedback",
        "{\"surface\":\"cli\",\"client\":\"hypertask-cli\",\"category\":\"other\"}",
    );
    for ([_][]const u8{ "call_failed", "empty_result", "unexpected_result", "auth_failed", "slow", "user_reported_broken", "other" }) |category| {
        const body = try std.fmt.allocPrint(std.testing.allocator, "{{\"surface\":\"cli\",\"client\":\"hypertask-cli\",\"category\":\"{s}\"}}", .{category});
        defer std.testing.allocator.free(body);
        try expectRequestCountWithResponses(&.{ "feedback", "--category", category }, &.{response}, 1, .POST, "/mcp/feedback", body);
    }
}

test "feedback refuses a listing word instead of filing it as a note" {
    for ([_][]const u8{ "list", "ls", "show", "get", "status" }) |word| {
        try expectDispatchError(error.InvalidOptions, &.{ "feedback", word });
    }
    const response = "{\"success\":true,\"ticketNumber\":\"TEST-1\",\"url\":\"https://example.test/1\",\"deduped\":false,\"count\":1}";
    try expectRequestCountWithResponses(
        &.{ "feedback", "listing is confusing" },
        &.{response},
        1,
        .POST,
        "/mcp/feedback",
        "{\"surface\":\"cli\",\"client\":\"hypertask-cli\",\"category\":\"other\",\"note\":\"listing is confusing\"}",
    );
}

test "feedback rejects invalid category surface and status" {
    for ([_][]const u8{ "", "broken", "CALL_FAILED", "call-failed" }) |category| {
        try expectDispatchError(error.InvalidOptions, &.{ "feedback", "--category", category });
    }
    try expectDispatchError(error.InvalidOptions, &.{ "feedback", "failure", "--surface", "web" });
    for ([_][]const u8{ "abc", "99", "600", "-1" }) |status| {
        try expectDispatchError(error.InvalidInteger, &.{ "feedback", "failure", "--status", status });
    }
    try expectDispatchErrorWithResponses(&.{ "feedback", "failure" }, &.{"{\"success\":false,\"error\":\"not filed\"}"}, error.CommandFailed);
    try expectDispatchErrorWithResponses(&.{ "feedback", "failure" }, &.{"{}"}, error.InvalidResponse);
}

test "comment add sends each explicit kind and omits it by default" {
    for ([_][]const u8{ "question", "qa", "done" }) |kind| {
        const body = try std.fmt.allocPrint(std.testing.allocator, "{{\"ticket_number\":\"HTPR-7341\",\"text\":\"<p>Test</p>\",\"kind\":\"{s}\"}}", .{kind});
        defer std.testing.allocator.free(body);
        try expectRequest(
            &.{ "comment", "add", "HTPR-7341", "--text", "<p>Test</p>", "--kind", kind },
            .POST,
            "/mcp/comments",
            body,
        );
    }
    try expectRequestWithResponses(
        &.{ "comment", "add", "HTPR-7341", "--text", "<p>Test</p>" },
        &.{"{\"success\":true,\"comment\":{\"id\":1}}"},
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-7341\",\"text\":\"<p>Test</p>\"}",
    );
}

test "comment add --file sends the file HTML unchanged" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(.{ .sub_path = "comment.html", .data = "<p>from file</p>\n<ul><li>one</li></ul>\n" });
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    const path = try std.fs.path.join(std.testing.allocator, &.{ directory, "comment.html" });
    defer std.testing.allocator.free(path);

    try expectRequest(
        &.{ "comment", "add", "HTPR-7341", "--file", path },
        .POST,
        "/mcp/comments",
        "{\"ticket_number\":\"HTPR-7341\",\"text\":\"<p>from file</p>\\n<ul><li>one</li></ul>\"}",
    );
}

test "comment add catalog says --file holds HTML" {
    const catalog = @embedFile("capabilities.json");
    try std.testing.expect(std.mem.indexOf(u8, catalog, "--file <path>") != null);
    try std.testing.expect(std.mem.indexOf(u8, catalog, "the file holds HTML") != null);
}

test "comment update --file sends the file text" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(.{ .sub_path = "edited.html", .data = "<p>edited</p>\n<ul><li>one</li></ul>" });
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    const path = try std.fs.path.join(std.testing.allocator, &.{ directory, "edited.html" });
    defer std.testing.allocator.free(path);

    try expectRequest(
        &.{ "comment", "update", "119", "--file", path },
        .PATCH,
        "/mcp/comments/119",
        "{\"text\":\"<p>edited</p>\\n<ul><li>one</li></ul>\"}",
    );
}

test "comment update keeps --text and refuses neither" {
    try expectRequest(
        &.{ "comment", "update", "119", "--text", "<p>edited</p>" },
        .PATCH,
        "/mcp/comments/119",
        "{\"text\":\"<p>edited</p>\"}",
    );
    try expectDispatchError(error.MissingOption, &.{ "comment", "update", "119" });
}

test "comment add rejects invalid kind before resolving or improving" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    for ([_][]const u8{ "chatter", "Question", "" }) |kind| {
        var parsed = try args.parse(allocator, &.{ "comment", "add", "7341", "--project", "15", "--text", "Test", "--improve", "--kind", kind });
        defer parsed.deinit();
        var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
        defer cfg.deinit();
        var recorder = command_context.RequestRecorder.init(allocator);
        defer recorder.deinit();
        var client = std.http.Client{ .allocator = allocator };
        defer client.deinit();
        const context = command_context.Context{
            .client = &client,
            .allocator = allocator,
            .args = &parsed,
            .cfg = &cfg,
            .json = true,
            .request_recorder = &recorder,
        };
        try std.testing.expectError(error.InvalidOptions, router.dispatch(&context));
        try std.testing.expectEqual(@as(usize, 0), recorder.responses_index);
        try std.testing.expect(recorder.method == null);
    }
}

test "search accepts projected rows without enrichment fields" {
    const cases = [_]struct { fields: []const u8, row: []const u8 }{
        .{ .fields = "title", .row = "{\"title\":\"Search\"}" },
        .{ .fields = "id,title", .row = "{\"id\":32507,\"title\":\"Search\"}" },
        .{ .fields = "description", .row = "{\"description\":\"\"}" },
        .{ .fields = "agent", .row = "{}" },
    };
    for (cases) |case| {
        const response = try std.fmt.allocPrint(std.testing.allocator, "{{\"success\":true,\"tasks\":[{s}],\"total\":1,\"boardId\":15,\"nextCursor\":null}}", .{case.row});
        defer std.testing.allocator.free(response);
        const path = try std.fmt.allocPrint(std.testing.allocator, "/mcp/tasks/search?q=search&limit=10&fields={s}", .{if (std.mem.eql(u8, case.fields, "id,title")) "id%2Ctitle" else case.fields});
        defer std.testing.allocator.free(path);
        try expectRequestCountWithResponses(
            &.{ "search", "search", "--fields", case.fields },
            &.{response},
            1,
            .GET,
            path,
            null,
        );
    }
}

test "search accepts the query option" {
    try expectRequestCountWithResponses(
        &.{ "search", "--query", "search" },
        &.{"{\"success\":true,\"tasks\":[{\"id\":1,\"title\":\"Search\",\"description\":\"Body\"}],\"total\":1}"},
        1,
        .GET,
        "/mcp/tasks/search?q=search&limit=10",
        null,
    );
}

test "search catalog marks the positional optional and keeps the query option" {
    const catalog = @embedFile("capabilities.json");
    var parsed = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, catalog, .{});
    defer parsed.deinit();
    var search: ?std.json.Value = null;
    for ((parsed.value.object.get("commands") orelse return error.TestUnexpectedResult).array.items) |command| {
        if (std.mem.eql(u8, command.object.get("name").?.string, "search")) search = command;
    }
    const search_command = search orelse return error.TestUnexpectedResult;
    const arguments = search_command.object.get("arguments").?.array.items;
    try std.testing.expectEqual(@as(usize, 1), arguments.len);
    try std.testing.expectEqualStrings("query", arguments[0].object.get("name").?.string);
    try std.testing.expect(!arguments[0].object.get("required").?.bool);
    var has_query_option = false;
    for (search_command.object.get("options").?.array.items) |option| {
        if (std.mem.startsWith(u8, option.object.get("flags").?.string, "--query")) has_query_option = true;
    }
    try std.testing.expect(has_query_option);
}

test "search aliases honor projected fields" {
    const response = "{\"success\":true,\"tasks\":[{\"title\":\"Search\"}],\"total\":1,\"nextCursor\":null}";
    try expectRequestCountWithResponses(
        &.{ "tasks", "search", "search", "--fields", "title" },
        &.{response},
        1,
        .GET,
        "/mcp/tasks/search?q=search&limit=10&fields=title",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "tasks", "list", "--search", "search", "--fields", "title" },
        &.{response},
        1,
        .GET,
        "/mcp/tasks/search?q=search&limit=10&fields=title",
        null,
    );
}

test "search accepts empty results nullable metadata and unknown fields" {
    for ([_][]const u8{
        "{\"success\":true,\"tasks\":[],\"total\":0}",
        "{\"success\":true,\"tasks\":[],\"total\":0,\"nextCursor\":null}",
        "{\"success\":true,\"tasks\":[{\"id\":1,\"description\":\"Body\",\"ticketNumber\":null,\"dueDate\":null,\"type\":\"future-kind\"}],\"total\":1,\"nextCursor\":\"1\",\"partial\":true}",
    }) |response| {
        try expectRequestCountWithResponses(
            &.{ "search", "search" },
            &.{response},
            1,
            .GET,
            "/mcp/tasks/search?q=search&limit=10",
            null,
        );
    }
}

test "search rejects malformed response fields and API failure envelopes" {
    for ([_][]const u8{ "[]", "{}", "{\"tasks\":null}", "{\"tasks\":{}}", "{\"tasks\":[null]}", "{\"tasks\":[{\"id\":\"1\"}]}" }) |response| {
        try expectDispatchErrorWithResponses(&.{ "search", "search" }, &.{response}, error.InvalidResponse);
    }
    try expectDispatchErrorWithResponses(&.{ "search", "search", "--fields", "title" }, &.{"{\"tasks\":[null]}"}, error.InvalidResponse);
    try expectDispatchErrorWithResponses(&.{ "search", "search" }, &.{"{\"success\":false,\"error\":\"Search failed\"}"}, error.CommandFailed);
}

test "search still enriches unprojected empty descriptions" {
    for ([_][]const u8{ "", " , " }) |fields| {
        try expectRequestCountWithResponses(
            &.{ "search", "search", "--fields", fields },
            &.{
                "{\"success\":true,\"tasks\":[{\"id\":32507,\"ticketNumber\":\"HTPR-5658\",\"projectId\":15,\"description\":\"\"}],\"total\":1}",
                "{\"success\":true,\"tasks\":[{\"id\":32507,\"description\":\"Full description\"}]}",
            },
            2,
            .GET,
            "/mcp/tasks?task_id=32507",
            null,
        );
    }
}

const features_response =
    \\{"success":true,"scope":"Features available to this login","features":[{"key":"feature-without-name","description":"No destination yet.","shippedOn":"2026-01-01","available":true},{"key":"named-feature","name":"Views","url":"https://app.hypertask.ai/my-tasks","description":"Organize your work.","available":true},{"key":"core-inbox","name":"Inbox","url":"https://app.hypertask.ai/inbox","description":"Read your notifications.","available":true},{"key":"core-decisions","name":"Decisions","url":"https://app.hypertask.ai/inbox?split=Decisions","description":"Answer Question: mentions.","available":true},{"key":"nullable-feature","name":null,"url":null,"description":"Nullable metadata.","available":true}]}
;

fn expectFeaturesOutput(argv: []const []const u8, response: []const u8, status: std.http.Status, fetch_error: ?anyerror, expected_error: ?anyerror, expected_output: []const u8) !void {
    const posix = std.posix;
    const output = @import("output.zig");
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    try @import("option_validate.zig").rejectUnknownOptions(allocator, &parsed);
    try parsed.requireValues();
    try router.validateCommandPath(allocator, parsed.positional, true);
    var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
    defer cfg.deinit();
    var recorder = command_context.RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = &.{response};
    recorder.response_status = status;
    recorder.fetch_error = fetch_error;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = command_context.Context{
        .client = &client,
        .allocator = allocator,
        .args = &parsed,
        .cfg = &cfg,
        .json = true,
        .request_recorder = &recorder,
    };

    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stdout = try posix.dup(1);
        defer posix.close(saved_stdout);
        try posix.dup2(pipe[1], 1);
        defer posix.dup2(saved_stdout, 1) catch {};
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        const result = router.dispatch(&context);
        result catch |err| output.printFailure(err);
        if (expected_error) |err| {
            try std.testing.expectError(err, result);
            try std.testing.expect(output.exitCode(err) != 0);
        } else {
            try result;
        }
    }
    var captured: [4096]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expectEqualStrings(expected_output, captured[0..printed]);
    if (fetch_error == null) {
        try std.testing.expectEqual(@as(usize, 1), recorder.responses_index);
        try std.testing.expectEqual(std.http.Method.GET, recorder.method.?);
        try std.testing.expectEqualStrings("/mcp/features", recorder.path.?);
        try std.testing.expect(recorder.body == null);
    }
}

test "help features routes to live catalog and prints core destinations first" {
    try expectFeaturesOutput(&.{ "help", "features" }, features_response, .ok, null, null,
        \\Inbox: Read your notifications. (https://app.hypertask.ai/inbox)
        \\Decisions: Answer Question: mentions. (https://app.hypertask.ai/inbox?split=Decisions)
        \\feature-without-name: No destination yet.
        \\Views: Organize your work. (https://app.hypertask.ai/my-tasks)
        \\nullable-feature: Nullable metadata.
        \\
    );
}

test "help features json preserves the complete server response" {
    for ([_][]const []const u8{ &.{ "help", "features", "--json" }, &.{ "--json", "help", "features" } }) |argv| {
        try expectFeaturesOutput(argv, features_response, .ok, null, null, features_response ++ "\n");
    }
}

test "help features on an older server prints one clear line and fails" {
    for ([_][]const []const u8{ &.{ "help", "features" }, &.{ "help", "features", "--json" } }) |argv| {
        try expectFeaturesOutput(argv, "{\"success\":false,\"error\":\"Not found\"}", .not_found, null, error.FeaturesUnavailable, "hypertask: live features are unavailable on this server (GET /api/mcp/features returned 404); update the server\n");
    }
}

test "help features propagates transport failure instead of claiming an old server" {
    try expectFeaturesOutput(&.{ "help", "features" }, "", .ok, error.ConnectionRefused, error.ConnectionRefused, "hypertask: command failed (ConnectionRefused)\nNext: retry the same command once.\n");
}

test "help features retains the existing authentication failure path" {
    for ([_]std.http.Status{ .unauthorized, .forbidden }) |status| {
        try expectFeaturesOutput(&.{ "help", "features" }, "{\"success\":false,\"error\":\"Access denied\"}", status, null, error.ApiAuthentication, "{\"success\":false,\"error\":\"Access denied\"}\nhypertask: this token does not have the required access\nNext: " ++ config.recovery_hint ++ "\n");
    }
}

test "help features rejects missing or unknown subcommands and extra arguments" {
    try std.testing.expectError(error.MissingSubcommand, router.validateCommandPath(std.testing.allocator, &.{"help"}, true));
    try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "help", "unknown" }, true));
    try std.testing.expectError(error.InvalidOptions, router.validateCommandPath(std.testing.allocator, &.{ "help", "features", "extra" }, true));
    try expectDispatchError(error.UnknownCommand, &.{ "help", "unknown" });
}

fn expectHelpRequest(argv: []const []const u8, out: []u8) ![]const u8 {
    const posix = std.posix;
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var parsed = try args.parse(allocator, argv);
    defer parsed.deinit();
    const topic = router.requestedHelpTopic(allocator, &parsed) orelse return error.NotAHelpRequest;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stdout = try posix.dup(1);
        defer posix.close(saved_stdout);
        try posix.dup2(pipe[1], 1);
        defer posix.dup2(saved_stdout, 1) catch {};
        try router.printHelp(allocator, topic);
    }
    const printed = try posix.read(pipe[0], out);
    return out[0..printed];
}

test "a help request answers any command path, not only features" {
    for ([_]struct { topic: []const []const u8, flag: []const []const u8 }{
        .{ .topic = &.{ "help", "feedback" }, .flag = &.{ "feedback", "--help" } },
        .{ .topic = &.{ "help", "task", "list" }, .flag = &.{ "task", "list", "--help" } },
        .{ .topic = &.{"help"}, .flag = &.{"--help"} },
    }) |pair| {
        var topic_output: [16384]u8 = undefined;
        var flag_output: [16384]u8 = undefined;
        const from_topic = try expectHelpRequest(pair.topic, &topic_output);
        const from_flag = try expectHelpRequest(pair.flag, &flag_output);
        try std.testing.expectEqualStrings(from_flag, from_topic);
        try std.testing.expect(std.mem.indexOf(u8, from_topic, "Usage: hypertask") != null);
    }
}

test "the top level help page lists the commands" {
    var out: [16384]u8 = undefined;
    const printed = try expectHelpRequest(&.{"help"}, &out);
    try std.testing.expect(std.mem.indexOf(u8, printed, "\nCommands: feedback login") != null);
    try std.testing.expect(std.mem.indexOf(u8, printed, " valid commands:") == null);
}

test "a help request for an unknown topic names a working form" {
    var out: [16384]u8 = undefined;
    const printed = try expectHelpRequest(&.{ "help", "nosuchtopic" }, &out);
    try std.testing.expect(std.mem.indexOf(u8, printed, "no help page for: hypertask nosuchtopic") != null);
    try std.testing.expect(std.mem.indexOf(u8, printed, "run `hypertask help`") != null);
    try std.testing.expect(std.mem.indexOf(u8, printed, "valid commands") == null);
}

test "help features stays its own command, not a help page" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    for ([_][]const []const u8{ &.{ "help", "features" }, &.{ "help", "features", "--json" } }) |argv| {
        var parsed = try args.parse(allocator, argv);
        defer parsed.deinit();
        try std.testing.expect(router.requestedHelpTopic(allocator, &parsed) == null);
    }
}

test "a trailing help word answers the page of the command above it" {
    for ([_][]const []const u8{ &.{ "task", "help" }, &.{ "ticket", "help" } }) |argv| {
        var topic_output: [16384]u8 = undefined;
        var flag_output: [16384]u8 = undefined;
        const from_word = try expectHelpRequest(argv, &topic_output);
        const from_flag = try expectHelpRequest(&.{ argv[0], "--help" }, &flag_output);
        try std.testing.expectEqualStrings(from_flag, from_word);
        try std.testing.expect(std.mem.indexOf(u8, from_word, "Usage: hypertask task <command>") != null);
        try std.testing.expect(std.mem.indexOf(u8, from_word, "unknown command: help") == null);
    }
}

test "the task help page says where a ticket's comments are read" {
    var out: [16384]u8 = undefined;
    const printed = try expectHelpRequest(&.{ "task", "help" }, &out);
    try std.testing.expect(std.mem.indexOf(u8, printed, "a ticket's comments are read with: hypertask comment list <ticket>") != null);
    var other: [16384]u8 = undefined;
    const comments = try expectHelpRequest(&.{ "comment", "help" }, &other);
    try std.testing.expect(std.mem.indexOf(u8, comments, "a ticket's comments are read with:") == null);
}

test "a help word under a command with no subcommands stays an argument" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    for ([_][]const []const u8{ &.{ "search", "help" }, &.{ "task", "search", "help" }, &.{ "task", "get", "help" } }) |argv| {
        var parsed = try args.parse(allocator, argv);
        defer parsed.deinit();
        try std.testing.expect(router.requestedHelpTopic(allocator, &parsed) == null);
    }
}

test "an unknown command names the closest real command" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{"task.comments"}, true));
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "did you mean: comment\n") != null);
    try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "task", "comments" }, true));
    try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{"taks"}, true));
}

test "an unknown subcommand names the word that is wrong" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "task", "comments" }, true));
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "unknown command: comments\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "valid commands:") != null);
}

test "the unknown command reply never claims the program is missing" {
    const output = @import("output.zig");
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        if (router.validateCommandPath(std.testing.allocator, &.{ "task", "comments" }, true)) |_| {
            return error.TestUnexpectedResult;
        } else |err| output.printFailure(err);
    }
    var captured: [2048]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    const reply = captured[0..printed];
    try std.testing.expect(std.mem.indexOf(u8, reply, "unknown command: comments\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, reply, "valid commands:") != null);
    try std.testing.expect(std.mem.indexOf(u8, reply, "a ticket's comments are read with: hypertask comment list <ticket>\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, reply, "hypertask: that command does not exist\n") != null);
    try std.testing.expect(std.mem.indexOf(u8, reply, "command not found") == null);
}

test "the ticket root answers a comments guess where comments are read" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "ticket", "comments" }, true));
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "a ticket's comments are read with: hypertask comment list <ticket>\n") != null);
}

test "activity add opens a runtime run and saves raw text without creating a comment" {
    for ([_][]const []const u8{
        &.{ "--text", "Agent note" },
        &.{ "--body", "Agent note" },
        &.{"Agent note"},
        &.{ "--text", "Agent note", "--json" },
    }) |input| {
        var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
        defer arena.deinit();
        const allocator = arena.allocator();
        const argv = try std.mem.concat(allocator, []const u8, &.{ &.{ "activity", "add", "HTPR-6501" }, input });
        var parsed = try args.parse(allocator, argv);
        var cfg = config.Config{ .allocator = allocator, .token = "test-token" };
        var recorder = command_context.RequestRecorder.init(allocator);
        recorder.responses = &.{
            "{\"tasks\":[{\"id\":94391,\"projectId\":15}]}",
            "{\"success\":true,\"run\":{\"id\":\"run/one\"}}",
            "{\"success\":true,\"activity\":{\"id\":\"note-one\"}}",
        };
        var client = std.http.Client{ .allocator = allocator };
        defer client.deinit();
        const context = command_context.Context{ .client = &client, .allocator = allocator, .args = &parsed, .cfg = &cfg, .json = false, .request_recorder = &recorder };
        try router.dispatch(&context);
        try std.testing.expectEqual(@as(usize, 3), recorder.calls.items.len);
        const calls = recorder.calls.items;
        try std.testing.expectEqual(std.http.Method.GET, calls[0].method);
        try std.testing.expectEqualStrings("/mcp/tasks?ticket_number=HTPR-6501", calls[0].path);
        try std.testing.expectEqual(std.http.Method.POST, calls[1].method);
        try std.testing.expectEqualStrings("/mcp/agents/runs", calls[1].path);
        try std.testing.expectEqualStrings("{\"taskId\":94391,\"source\":\"runtime\"}", calls[1].body.?);
        try std.testing.expectEqual(std.http.Method.POST, calls[2].method);
        try std.testing.expectEqualStrings("/mcp/agents/runs/run%2Fone/activities", calls[2].path);
        try std.testing.expectEqualStrings("{\"type\":\"thought\",\"text\":\"Agent note\"}", calls[2].body.?);
        try std.testing.expectEqualStrings(if (parsed.has("json")) recorder.responses[2] else "Saved to the agent log (no comment, nobody notified). Use --kind question|qa|done to post a comment for people.", recorder.printed.?);
    }
}

test "activity add reports API failures and malformed runs without falling back to comments" {
    const task = "{\"tasks\":[{\"id\":94391,\"projectId\":15}]}";
    const argv: []const []const u8 = &.{ "activity", "add", "HTPR-6501", "--text", "Agent note" };
    try expectDispatchErrorAfterRequests(argv, &.{ task, "{\"success\":false,\"error\":\"refused\"}" }, error.CommandFailed, 2, .POST, "/mcp/agents/runs");
    try expectDispatchErrorAfterRequests(argv, &.{ task, "{\"run\":{}}" }, error.InvalidResponse, 2, .POST, "/mcp/agents/runs");
    try expectDispatchErrorAfterRequests(argv, &.{ task, "{\"run\":{\"id\":\"run-one\"}}", "{\"success\":false,\"error\":\"stopped\"}" }, error.CommandFailed, 3, .POST, "/mcp/agents/runs/run-one/activities");
    try expectDispatchErrorAfterRequests(&.{ "activity", "add", "HTPR-6501", "--text", "  " }, &.{}, error.MissingOption, 0, null, null);
}

test "audienceless comment add still uses the comments endpoint" {
    try expectRequest(&.{ "comment", "add", "HTPR-6501", "--text", "Agent note" }, .POST, "/mcp/comments", "{\"ticket_number\":\"HTPR-6501\",\"text\":\"<p>Agent note</p>\"}");
}

test "activity last names where a ticket's agent log is read" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "activity", "last" }, true));
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "hypertask task agent-log <ticket>") != null);
}

test "task comments names where a ticket's comments are read" {
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, &.{ "task", "comments" }, true));
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "hypertask comment list <ticket>") != null);
    try router.validateCommandPath(std.testing.allocator, &.{ "comment", "list" }, true);
}

test "a board read names the section command" {
    const posix = std.posix;
    for ([_][]const []const u8{ &.{"board"}, &.{ "boards", "sections" } }) |path| {
        const pipe = try posix.pipe();
        defer posix.close(pipe[0]);
        {
            defer posix.close(pipe[1]);
            const saved_stderr = try posix.dup(2);
            defer posix.close(saved_stderr);
            try posix.dup2(pipe[1], 2);
            defer posix.dup2(saved_stderr, 2) catch {};
            try std.testing.expectError(error.UnknownCommand, router.validateCommandPath(std.testing.allocator, path, false));
        }
        var captured: [2048]u8 = undefined;
        const printed = try posix.read(pipe[0], &captured);
        try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "unknown command:") != null);
        try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "hypertask section list --project <id>") != null);
    }
}

test "top level and comment add help name the Decisions inbox" {
    const posix = std.posix;
    for ([_][]const []const u8{ &.{}, &.{ "comment", "add" }, &.{ "comments", "add" } }) |path| {
        const pipe = try posix.pipe();
        defer posix.close(pipe[0]);
        {
            defer posix.close(pipe[1]);
            const saved_stdout = try posix.dup(1);
            defer posix.close(saved_stdout);
            try posix.dup2(pipe[1], 1);
            defer posix.dup2(saved_stdout, 1) catch {};
            try router.printHelp(std.testing.allocator, path);
        }
        var captured: [8192]u8 = undefined;
        const printed = try posix.read(pipe[0], &captured);
        try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "A Question: comment that @mentions a person using a real mention shows up in their Inbox, split Decisions when enabled: https://app.hypertask.ai/inbox?split=Decisions.") != null);
        if (path.len == 0) try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "hypertask help features") != null);
    }
}

test "comment list forwards include-activity with JSON and a limit" {
    try expectRequestCountWithResponses(
        &.{ "--json", "comment", "list", "HTPR-7546", "--include-activity", "--limit", "5" },
        &.{"{\"success\":true,\"comments\":[],\"total\":0,\"offset\":0}"},
        1,
        .GET,
        "/mcp/comments?ticket_number=HTPR-7546&limit=5&include_activity=true",
        null,
    );
}

test "restored catalog options reach existing request builders" {
    try expectRequest(
        &.{ "project", "labels", "15", "--fields", "name", "--limit", "5" },
        .GET,
        "/mcp/projects/15/labels?fields=name&limit=5",
        null,
    );
    try expectRequest(
        &.{ "admin", "agents", "list", "--limit", "5" },
        .GET,
        "/mcp/admin/agents?limit=5",
        null,
    );
    try expectRequestCountWithResponses(
        &.{ "task", "search", "query", "--fields", "title", "--cursor", "next" },
        &.{"{\"success\":true,\"tasks\":[{\"title\":\"Search\"}],\"total\":1}"},
        1,
        .GET,
        "/mcp/tasks/search?q=query&limit=10&fields=title&cursor=next",
        null,
    );
    try expectRequest(
        &.{ "fields", "get", "7546", "--project", "15" },
        .GET,
        "/mcp/tasks?unique_index=7546&project_id=15",
        null,
    );
    try expectRequest(
        &.{ "pages", "append", "265", "--content", "Text", "--title", "Report", "--if-version", "1", "--note", "Appended" },
        .POST,
        "/mcp/pages/update",
        "{\"id\":265,\"title\":\"Report\",\"content\":\"Text\",\"mode\":\"append\",\"if_version\":1,\"note\":\"Appended\"}",
    );
    try expectRequest(
        &.{ "skills", "create", "--name", "Skill", "--enabled" },
        .POST,
        "/mcp/skills",
        "{\"name\":\"Skill\",\"enabled\":true}",
    );
}

test "blockers alias and inbox filters request the blockers endpoint" {
    try expectRequest(&.{"blockers"}, .GET, "/mcp/inbox/list?waiting_on=me", null);
    try expectRequest(&.{ "blockers", "--user", "me" }, .GET, "/mcp/inbox/list?waiting_on=me", null);
    try expectRequest(&.{ "blockers", "--user", "42", "--project", "15", "--project", "16" }, .GET, "/mcp/inbox/list?waiting_on=42&projectId=15&projectId=16", null);
    try expectRequest(&.{ "inbox", "list", "--user", "42" }, .GET, "/mcp/inbox/list?waiting_on=42", null);
    try expectRequest(&.{ "inbox", "list", "--waiting-on", "me" }, .GET, "/mcp/inbox/list?waiting_on=me", null);
    try expectRequest(&.{ "blockers", "--waiting-on", "42", "--project", "15", "--project", "16", "--state", "no-question" }, .GET, "/mcp/inbox/list?waiting_on=42&projectId=15&projectId=16&state=no-question", null);
    try expectRequest(&.{ "inbox", "list", "--waiting-on", "42", "--project", "15", "--project", "16", "--state", "answered" }, .GET, "/mcp/inbox/list?waiting_on=42&projectId=15&projectId=16&state=answered", null);
}

test "blockers reject invalid filters before requesting" {
    try expectDispatchError(error.InvalidInteger, &.{ "blockers", "--user", "bad" });
    try expectDispatchError(error.InvalidInteger, &.{ "blockers", "--user", "0" });
    try expectDispatchError(error.InvalidOptions, &.{ "blockers", "--user", "me", "--user", "42" });
    try expectDispatchError(error.InvalidOptions, &.{ "blockers", "--user", "me", "--waiting-on", "42" });
    try expectDispatchError(error.InvalidOptions, &.{ "inbox", "list", "--user", "me", "--waiting-on", "42" });
    try expectDispatchError(error.InvalidOptions, &.{ "blockers", "--waiting-on", "me", "--waiting-on", "42" });
    try expectDispatchError(error.InvalidOptions, &.{ "blockers", "--state", "waiting", "--state", "answered" });
    try expectDispatchErrorAfterRequests(&.{ "blockers", "--waiting-on", "0" }, &.{}, error.InvalidInteger, 0, null, null);
    try expectDispatchErrorAfterRequests(&.{ "blockers", "--waiting-on", "+1" }, &.{}, error.InvalidInteger, 0, null, null);
    try expectDispatchErrorAfterRequests(&.{ "blockers", "--project", "15", "--project", "bad" }, &.{}, error.InvalidInteger, 0, null, null);
    try expectDispatchErrorAfterRequests(&.{ "blockers", "--state", "invalid" }, &.{}, error.InvalidOptions, 0, null, null);
    try expectDispatchErrorAfterRequests(&.{ "inbox", "list", "--project", "15" }, &.{}, error.InvalidOptions, 0, null, null);
}

test "blockers commands are listed and accept their filters" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    for ([_][]const []const u8{
        &.{ "blockers", "--user", "me", "--project", "15", "--state", "waiting" },
        &.{ "inbox", "list", "--waiting-on", "me", "--project", "15" },
    }) |argv| {
        var parsed = try args.parse(arena.allocator(), argv);
        defer parsed.deinit();
        try router.validateCommandPath(arena.allocator(), parsed.positional, true);
        try @import("option_validate.zig").rejectUnknownOptions(arena.allocator(), &parsed);
    }
}

test "owner renewal keeps the existing agent ID and uses the token endpoint" {
    try expectRequest(
        &.{ "agents", "rotate-token", "--id", "existing-agent", "--management-key", "owner-key" },
        .POST,
        "/mcp/admin/agents/existing-agent/token",
        null,
    );
}
