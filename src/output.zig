const std = @import("std");
const http = @import("http.zig");
const config = @import("config.zig");

pub fn print(body: []const u8) !void {
    const stdout = std.fs.File.stdout();
    try stdout.writeAll(body);
    if (body.len == 0 or body[body.len - 1] != '\n') try stdout.writeAll("\n");
}

pub fn printResponse(allocator: std.mem.Allocator, body: []const u8, json: bool) !void {
    if (json) return print(body);
    const formatted = try formatHuman(allocator, body);
    defer allocator.free(formatted);
    try print(formatted);
}

pub fn finish(response: *http.Response) !void {
    try print(response.body);
    if (!response.isSuccess()) {
        noteApiFailure(response.allocator, response.status, response.body);
        return apiError(response.status);
    }
    if (responseReportsFailure(response.allocator, response.body)) return error.ApiFailure;
}

pub fn responseReportsFailure(allocator: std.mem.Allocator, body: []const u8) bool {
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, body, .{}) catch return false;
    defer parsed.deinit();
    if (parsed.value != .object) return false;
    const success = parsed.value.object.get("success") orelse return false;
    return success == .bool and !success.bool;
}

fn apiError(status: std.http.Status) anyerror {
    return switch (status) {
        .bad_request, .unprocessable_entity => error.ApiInvalidInput,
        .unauthorized, .forbidden => error.ApiAuthentication,
        .not_found => error.ApiNotFound,
        .too_many_requests => error.ApiRateLimited,
        else => error.ApiFailure,
    };
}

const ErrorInfo = struct {
    err: anyerror,
    code: u8,
    summary: ?[]const u8 = null,
};

const error_info = [_]ErrorInfo{
    .{ .err = error.DeviceLoginSavedNotConnected, .code = 4, .summary = "credential saved; run hypertask project list to finish connecting" },
    .{ .err = error.DeviceLoginExpired, .code = 4, .summary = "sign-in code expired; start again in your browser" },
    .{ .err = error.DeviceLoginDenied, .code = 4, .summary = "agent sign-in was declined or is unavailable" },
    .{ .err = error.DeviceLoginRejected, .code = 4, .summary = "agent sign-in was rejected; start again" },
    .{ .err = error.DeviceLoginUnavailable, .code = 4, .summary = "agent sign-in is unavailable; try again later" },
    .{ .err = error.InvalidInterval, .code = 2, .summary = "--interval must be a whole number of seconds from 1 to 60" },
    .{ .err = error.InvalidChatText, .code = 2, .summary = "--text must contain 1 to 8000 characters" },
    .{ .err = error.InvalidChatId, .code = 2, .summary = "chat-id must identify a chat session" },
    .{ .err = error.NoChatMessageToReplyTo, .code = 2, .summary = "this chat has no human message to reply to" },
    .{ .err = error.ChatAgentTokenRequired, .code = 4, .summary = "Agent Chat requires an authorized agent token" },
    .{ .err = error.ChatEndpointUnavailable, .code = 4, .summary = "chat endpoint or session not found; the app must support POST /api/mcp/chat/heartbeat and GET /api/mcp/chat/pending" },
    .{ .err = error.ChatRequestRejected, .code = 4, .summary = "the server rejected the chat request" },
    .{ .err = error.ChatPollFailed, .code = 4, .summary = "the chat request failed; retry after the server recovers" },
    .{ .err = error.BrokenPipe, .code = 141 },
    .{ .err = error.AmbiguousTaskIdentifier, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.ApiInvalidInput, .code = 2, .summary = "the server rejected the command input" },
    .{ .err = error.ConfirmationRequired, .code = 2 },
    .{ .err = error.ConflictingProjectChanges, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.FileNotFound, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidFilter, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidInteger, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidJsonObject, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidManifest, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidMethod, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidOptions, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidProject, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.InvalidTicket, .code = 2, .summary = "command input is invalid" },
    .{ .err = error.MissingAgentIdentity, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingArgument, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingOption, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingOptionValue, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingProject, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingProjectChanges, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingSubcommand, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingTask, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.MissingWebhookSecret, .code = 2, .summary = "required command input is missing" },
    .{ .err = error.NoToken, .code = 2, .summary = "authentication token is missing" },
    .{ .err = error.UnknownOption, .code = 2, .summary = "the command does not accept that option" },
    .{ .err = error.UnknownCommand, .code = 1, .summary = "that command does not exist" },
    .{ .err = error.ApiAuthentication, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.ApiFailure, .code = 4, .summary = "the server could not complete the command" },
    .{ .err = error.ApiRateLimited, .code = 4, .summary = "the server is rate limiting this request (too many requests in the last minute)" },
    .{ .err = error.ApiNotFound, .code = 4, .summary = "the requested item was not found" },
    .{ .err = error.AssigneeNotConfirmed, .code = 4, .summary = "the server could not complete the command" },
    .{ .err = error.AssigneeNotRemoved, .code = 4, .summary = "the server could not complete the command" },
    .{ .err = error.CapabilityAgentMismatch, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.CapabilityAgentOverride, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.CapabilityExpired, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.CapabilityTicketMismatch, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.CommandFailed, .code = 4, .summary = "the server could not complete the command" },
    .{ .err = error.SectionChangeNotConfirmed, .code = 4, .summary = "the section change was not confirmed by a readback" },
    .{ .err = error.FeaturesUnavailable, .code = 4, .summary = "live features are unavailable on this server (GET /api/mcp/features returned 404); update the server" },
    .{ .err = error.FeedbackNotEnabled, .code = 4, .summary = "Feedback is not enabled for this account" },
    .{ .err = error.FeedbackRateLimited, .code = 4, .summary = "Feedback rate limit reached, try again later" },
    .{ .err = error.FieldNotFound, .code = 4, .summary = "the requested item was not found" },
    .{ .err = error.InvalidResponse, .code = 4, .summary = "the server returned a response the CLI could not use" },
    .{ .err = error.LabelNotFound, .code = 4, .summary = "the requested item was not found" },
    .{ .err = error.ModeMismatch, .code = 4, .summary = "the server returned a response the CLI could not use" },
    .{ .err = error.ProjectAccessDenied, .code = 4, .summary = "this token does not have the required access" },
    .{ .err = error.ProjectNotFound, .code = 4, .summary = "the requested item was not found" },
    .{ .err = error.SectionNotFound, .code = 4 },
    .{ .err = error.TaskNotFound, .code = 4, .summary = "the requested item was not found" },
};

fn errorInfo(err: anyerror) ErrorInfo {
    for (error_info) |info| if (info.err == err) return info;
    return .{ .err = err, .code = 1 };
}

pub fn isExpectedFailure(err: anyerror) bool {
    switch (err) {
        error.ApiFailure, error.CommandFailed, error.InvalidResponse, error.ModeMismatch, error.AssigneeNotConfirmed, error.AssigneeNotRemoved => return false,
        else => {},
    }
    for (error_info) |info| if (info.err == err) return true;
    return false;
}

pub fn exitCode(err: anyerror) u8 {
    return errorInfo(err).code;
}

const server_failure_limit = 512;
threadlocal var server_failure_buf: [server_failure_limit]u8 = undefined;
threadlocal var server_failure_detail: ?[]const u8 = null;

pub fn clearServerFailure() void {
    server_failure_detail = null;
}

/// Remember the HTTP status and server text for the next ApiFailure or
/// CommandFailed line. The summary stays the same; the detail is appended.
pub fn noteApiFailure(allocator: std.mem.Allocator, status: std.http.Status, body: []const u8) void {
    var text_buf: [server_failure_limit - 16]u8 = undefined;
    const text = serverFailureText(allocator, body, &text_buf);
    const code = @intFromEnum(status);
    const written = if (text.len == 0)
        std.fmt.bufPrint(&server_failure_buf, "HTTP {d}", .{code}) catch return
    else
        std.fmt.bufPrint(&server_failure_buf, "HTTP {d}: {s}", .{ code, text }) catch return;
    server_failure_detail = written;
}

fn serverFailureText(allocator: std.mem.Allocator, body: []const u8, dest: []u8) []const u8 {
    const trimmed = std.mem.trim(u8, body, " \t\r\n");
    if (trimmed.len == 0) return dest[0..0];
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, trimmed, .{}) catch return copyFailureText(trimmed, dest);
    defer parsed.deinit();
    if (parsed.value == .object) {
        if (failureField(parsed.value, "error")) |value| return copyFailureText(value, dest);
        if (failureField(parsed.value, "message")) |value| return copyFailureText(value, dest);
    }
    return dest[0..0];
}

fn failureField(value: std.json.Value, name: []const u8) ?[]const u8 {
    const field = value.object.get(name) orelse return null;
    if (field != .string) return null;
    const text = std.mem.trim(u8, field.string, " \t\r\n");
    if (text.len == 0) return null;
    return text;
}

fn copyFailureText(source: []const u8, dest: []u8) []const u8 {
    var used: usize = 0;
    for (source) |byte| {
        if (used >= dest.len) break;
        dest[used] = switch (byte) {
            '\t', '\r', '\n' => ' ',
            else => byte,
        };
        used += 1;
    }
    return dest[0..used];
}

fn serverFailureSuffix(err: anyerror) ?[]const u8 {
    return switch (err) {
        error.ApiFailure, error.CommandFailed => server_failure_detail,
        else => null,
    };
}

pub fn printFailure(err: anyerror) void {
    defer server_failure_detail = null;
    // The reader closed stdout early (`| head`); exit quietly like standard Unix tools.
    if (err == error.BrokenPipe) return;
    if (err == error.SectionNotFound) {
        std.debug.print("Next: {s}\n", .{nextStep(err)});
        return;
    }

    const summary = errorInfo(err).summary;
    if (summary) |message| {
        if (serverFailureSuffix(err)) |detail| {
            std.debug.print("hypertask: {s} ({s})\n", .{ message, detail });
        } else {
            std.debug.print("hypertask: {s}\n", .{message});
        }
    } else {
        std.debug.print("hypertask: command failed ({s})\n", .{@errorName(err)});
    }
    if (err == error.FeaturesUnavailable) return;
    const invite = if (err == error.ApiAuthentication) boardInviteHint() else null;
    std.debug.print("Next: {s}\n", .{invite orelse nextStep(err)});
}

fn boardInviteHint() ?[]const u8 {
    const detail = server_failure_detail orelse return null;
    const marker = "Ask a member of ";
    const start = std.mem.indexOf(u8, detail, marker) orelse return null;
    const sentence = detail[start..];
    if (std.mem.indexOf(u8, sentence, "project invite") == null) return null;
    return sentence;
}

fn nextStep(err: anyerror) []const u8 {
    return switch (err) {
        error.UnknownCommand, error.MissingSubcommand => "choose one of the valid commands listed above.",
        error.UnknownOption => "retry with one of the accepted flags listed above.",
        error.InvalidMethod => "retry with one of the valid methods listed above.",
        error.SectionNotFound => "pick a column from the list above; boards without QA use their review column (for example AI Review).",
        error.LabelNotFound => "retry with one of the labels listed above.",
        error.AmbiguousTaskIdentifier => "retry with the full ticket key or internal id described above.",
        error.NoToken => config.token_hint ++ ".",
        error.MissingAgentIdentity => "pass --agent-id or set HT_AGENT_ID, then retry.",
        error.MissingWebhookSecret => "set the webhook secret environment variable named above, then retry.",
        error.FeedbackNotEnabled => "ask the account owner to enable feedback.",
        error.FeedbackRateLimited => "wait before filing feedback again.",
        error.ApiRateLimited => "the CLI already waited and retried; wait a minute, then retry the same command once.",
        error.ApiAuthentication => config.recovery_hint,
        error.ProjectAccessDenied => "ask the project owner to add it.",
        error.CapabilityAgentMismatch,
        error.CapabilityAgentOverride,
        error.CapabilityExpired,
        error.CapabilityTicketMismatch,
        => "request a fresh capability for this agent and ticket.",
        error.ApiNotFound, error.FieldNotFound, error.ProjectNotFound, error.TaskNotFound => "check the requested identifier and retry.",
        error.AssigneeNotConfirmed, error.AssigneeNotRemoved => "read the task back, then retry only if its assignees are still wrong.",
        error.SectionChangeNotConfirmed => "read the task back, then retry the section change if it is still in the old section.",
        error.FileNotFound, error.InvalidJsonObject, error.InvalidManifest => "fix the file or JSON input named above, then retry.",
        error.ApiInvalidInput,
        error.ConfirmationRequired,
        error.ConflictingProjectChanges,
        error.InvalidFilter,
        error.InvalidInteger,
        error.InvalidOptions,
        error.InvalidProject,
        error.InvalidTicket,
        error.MissingArgument,
        error.MissingOption,
        error.MissingOptionValue,
        error.MissingProject,
        error.MissingProjectChanges,
        error.MissingTask,
        => "run the same command with --help.",
        else => "retry the same command once.",
    };
}

pub fn finishResponse(allocator: std.mem.Allocator, response: *http.Response, json: bool) !void {
    if (!response.isSuccess() or responseReportsFailure(allocator, response.body)) return finish(response);
    try printResponse(allocator, response.body, json);
}

pub fn formatHuman(allocator: std.mem.Allocator, body: []const u8) ![]u8 {
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, body, .{}) catch {
        return allocator.dupe(u8, body);
    };
    defer parsed.deinit();

    var result: std.ArrayListUnmanaged(u8) = .{};
    errdefer result.deinit(allocator);
    try renderValue(allocator, result.writer(allocator), parsed.value, 0);
    while (result.items.len > 0 and result.items[result.items.len - 1] == '\n') {
        _ = result.pop();
    }
    return result.toOwnedSlice(allocator);
}

fn renderValue(allocator: std.mem.Allocator, writer: anytype, value: std.json.Value, indent: usize) anyerror!void {
    switch (value) {
        .object => |object| {
            var iterator = object.iterator();
            while (iterator.next()) |entry| {
                try writeIndent(writer, indent);
                try writeSanitized(writer, entry.key_ptr.*);
                if (isScalar(entry.value_ptr.*)) {
                    try writer.writeAll(": ");
                    try writeCell(allocator, writer, entry.value_ptr.*);
                    try writer.writeByte('\n');
                } else {
                    try writer.writeAll(":\n");
                    try renderValue(allocator, writer, entry.value_ptr.*, indent + 2);
                }
            }
        },
        .array => |array| try renderArray(allocator, writer, array.items, indent),
        else => {
            try writeIndent(writer, indent);
            try writeCell(allocator, writer, value);
            try writer.writeByte('\n');
        },
    }
}

fn renderArray(allocator: std.mem.Allocator, writer: anytype, values: []const std.json.Value, indent: usize) anyerror!void {
    if (values.len == 0) {
        try writeIndent(writer, indent);
        try writer.writeAll("(none)\n");
        return;
    }

    if (canRenderTable(values)) return renderObjectTable(allocator, writer, values, indent);

    for (values) |value| {
        try writeIndent(writer, indent);
        try writer.writeByte('-');
        if (isScalar(value)) {
            try writer.writeByte(' ');
            try writeCell(allocator, writer, value);
            try writer.writeByte('\n');
        } else {
            try writer.writeByte('\n');
            try renderValue(allocator, writer, value, indent + 2);
        }
    }
}

fn canRenderTable(values: []const std.json.Value) bool {
    if (values.len == 0 or values[0] != .object) return false;
    const headers = values[0].object;
    for (values) |value| {
        if (value != .object or value.object.count() != headers.count()) return false;
        var iterator = headers.iterator();
        while (iterator.next()) |entry| {
            const cell = value.object.get(entry.key_ptr.*) orelse return false;
            if (!isScalar(cell)) return false;
        }
    }
    return true;
}

fn renderObjectTable(allocator: std.mem.Allocator, writer: anytype, values: []const std.json.Value, indent: usize) !void {
    const headers = values[0].object;
    try writeIndent(writer, indent);
    var header_iterator = headers.iterator();
    var first = true;
    while (header_iterator.next()) |entry| {
        if (!first) try writer.writeByte('\t');
        first = false;
        try writeSanitized(writer, entry.key_ptr.*);
    }
    try writer.writeByte('\n');

    for (values) |value| {
        try writeIndent(writer, indent);
        header_iterator = headers.iterator();
        first = true;
        while (header_iterator.next()) |entry| {
            if (!first) try writer.writeByte('\t');
            first = false;
            if (value.object.get(entry.key_ptr.*)) |cell| {
                try writeCell(allocator, writer, cell);
            } else {
                try writer.writeByte('-');
            }
        }
        try writer.writeByte('\n');
    }
}

fn isScalar(value: std.json.Value) bool {
    return switch (value) {
        .object, .array => false,
        else => true,
    };
}

fn writeCell(allocator: std.mem.Allocator, writer: anytype, value: std.json.Value) !void {
    switch (value) {
        .null => try writer.writeByte('-'),
        .bool => |boolean| try writer.writeAll(if (boolean) "true" else "false"),
        .integer => |integer| try writer.print("{d}", .{integer}),
        .float => |float| try writer.print("{d}", .{float}),
        .number_string => |number| try writer.writeAll(number),
        .string => |string| try writeSanitized(writer, string),
        .object, .array => {
            const raw = try std.json.Stringify.valueAlloc(allocator, value, .{});
            defer allocator.free(raw);
            try writeSanitized(writer, raw);
        },
    }
}

fn writeIndent(writer: anytype, count: usize) !void {
    for (0..count) |_| try writer.writeByte(' ');
}

fn writeSanitized(writer: anytype, value: []const u8) !void {
    for (value) |byte| {
        try writer.writeByte(switch (byte) {
            '\t', '\r', '\n' => ' ',
            else => byte,
        });
    }
}

pub fn invalidOptions(message: []const u8) error{InvalidOptions} {
    std.debug.print("{s}\n", .{message});
    return error.InvalidOptions;
}

pub fn unknownCommand(message: []const u8) error{UnknownCommand} {
    std.debug.print("{s}\n", .{message});
    return error.UnknownCommand;
}

test "success false is a failure even with a successful HTTP status" {
    try std.testing.expect(responseReportsFailure(std.testing.allocator, "{\"success\":false,\"error\":\"not done\"}"));
    try std.testing.expect(!responseReportsFailure(std.testing.allocator, "{\"success\":true}"));
    try std.testing.expect(!responseReportsFailure(std.testing.allocator, "{\"tasks\":[]}"));
}

test "exit codes document command input and server failures" {
    try std.testing.expectEqual(@as(u8, 1), exitCode(error.UnknownCommand));
    try std.testing.expectEqual(@as(u8, 2), exitCode(error.UnknownOption));
    try std.testing.expectEqual(@as(u8, 2), exitCode(error.MissingOptionValue));
    try std.testing.expectEqual(@as(u8, 2), exitCode(error.MissingTask));
    try std.testing.expectEqual(@as(u8, 2), exitCode(error.NoToken));
    try std.testing.expectEqual(@as(u8, 4), exitCode(error.ProjectAccessDenied));
    try std.testing.expectEqual(@as(u8, 4), exitCode(error.InvalidResponse));
}

test "a closed stdout pipe exits like SIGPIPE" {
    try std.testing.expectEqual(@as(u8, 141), exitCode(error.BrokenPipe));
}

test "human output formats status fields without JSON syntax" {
    const formatted = try formatHuman(std.testing.allocator,
        \\{"authenticated":true,"hasToken":true,"apiUrl":"https://api.hypertask.ai/api"}
    );
    defer std.testing.allocator.free(formatted);
    try std.testing.expectEqualStrings(
        \\authenticated: true
        \\hasToken: true
        \\apiUrl: https://api.hypertask.ai/api
    , formatted);
}

test "human output formats object arrays as tabular rows" {
    const formatted = try formatHuman(std.testing.allocator,
        \\{"success":true,"tasks":[{"ticketNumber":"HTPR-1","title":"First"},{"ticketNumber":"HTPR-2","title":"Second"}]}
    );
    defer std.testing.allocator.free(formatted);
    try std.testing.expectEqualStrings(
        "success: true\ntasks:\n  ticketNumber\ttitle\n  HTPR-1\tFirst\n  HTPR-2\tSecond",
        formatted,
    );
}

test "human output expands nested list fields without raw JSON cells" {
    const formatted = try formatHuman(std.testing.allocator,
        \\{"tasks":[{"ticketNumber":"HTPR-1","labels":[{"name":"Bug"}]}]}
    );
    defer std.testing.allocator.free(formatted);
    try std.testing.expectEqualStrings(
        \\tasks:
        \\  -
        \\    ticketNumber: HTPR-1
        \\    labels:
        \\      name
        \\      Bug
    , formatted);
}

test "human output preserves non-JSON responses" {
    const formatted = try formatHuman(std.testing.allocator, "plain text");
    defer std.testing.allocator.free(formatted);
    try std.testing.expectEqualStrings("plain text", formatted);
}

test "a server failure line keeps its summary and adds status and server text" {
    const posix = std.posix;
    const expected = "hypertask: the server could not complete the command (HTTP 503: Move task failed: 503)\nNext: retry the same command once.\n";
    for ([_][]const u8{
        "{\"success\":false,\"error\":\"Move task failed: 503\"}",
        "Move task failed: 503",
        "{\"message\":\"Move task failed: 503\"}",
    }) |body| {
        noteApiFailure(std.testing.allocator, .service_unavailable, body);
        const pipe = try posix.pipe();
        defer posix.close(pipe[0]);
        {
            defer posix.close(pipe[1]);
            const saved_stderr = try posix.dup(2);
            defer posix.close(saved_stderr);
            try posix.dup2(pipe[1], 2);
            defer posix.dup2(saved_stderr, 2) catch {};
            printFailure(error.CommandFailed);
        }
        var captured: [512]u8 = undefined;
        const printed = try posix.read(pipe[0], &captured);
        try std.testing.expectEqualStrings(expected, captured[0..printed]);
    }

    noteApiFailure(std.testing.allocator, .ok, "{\"success\":false,\"error\":\"Move task failed: 503\"}");
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        printFailure(error.ApiFailure);
    }
    var captured: [512]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    try std.testing.expectEqualStrings(
        "hypertask: the server could not complete the command (HTTP 200: Move task failed: 503)\nNext: retry the same command once.\n",
        captured[0..printed],
    );
    try std.testing.expect(server_failure_detail == null);
}

test "chat errors distinguish input from API failures" {
    for ([_]anyerror{ error.InvalidInterval, error.InvalidChatText, error.InvalidChatId, error.NoChatMessageToReplyTo }) |err| {
        try std.testing.expectEqual(@as(u8, 2), exitCode(err));
    }
    for ([_]anyerror{ error.ChatAgentTokenRequired, error.ChatEndpointUnavailable, error.ChatRequestRejected, error.ChatPollFailed }) |err| {
        try std.testing.expectEqual(@as(u8, 4), exitCode(err));
    }
}

test "board access refusal names project invite" {
    const sentence = "Ask a member of board 15 to run: hypertask project invite 15 --user 11111111-1111-4111-8111-111111111111";
    const body = "{\"success\":false,\"error\":\"" ++ sentence ++ "\"}";
    noteApiFailure(std.testing.allocator, .forbidden, body);
    const posix = std.posix;
    const pipe = try posix.pipe();
    defer posix.close(pipe[0]);
    {
        defer posix.close(pipe[1]);
        const saved_stderr = try posix.dup(2);
        defer posix.close(saved_stderr);
        try posix.dup2(pipe[1], 2);
        defer posix.dup2(saved_stderr, 2) catch {};
        printFailure(error.ApiAuthentication);
    }
    var captured: [1024]u8 = undefined;
    const printed = try posix.read(pipe[0], &captured);
    const expected = "hypertask: this token does not have the required access\nNext: " ++ sentence ++ "\n";
    try std.testing.expectEqualStrings(expected, captured[0..printed]);
    try std.testing.expect(std.mem.indexOf(u8, captured[0..printed], "project invite") != null);
}

test "authentication failure gives the recovery page and executable next steps" {
    const guidance = nextStep(error.ApiAuthentication);
    for ([_][]const u8{ "https://app.hypertask.ai/agents", "hypertask agents rotate-token --id", "--management-key", "hypertask login --token", "cannot be refreshed" }) |expected| {
        try std.testing.expect(std.mem.indexOf(u8, guidance, expected) != null);
    }
}
