const std = @import("std");
const args = @import("args.zig");
const config = @import("config.zig");
const http = @import("http.zig");
const output = @import("output.zig");

pub const RecordedCall = struct {
    method: std.http.Method,
    path: []u8,
    body: ?[]u8,
};

pub const RequestRecorder = struct {
    allocator: std.mem.Allocator,
    method: ?std.http.Method = null,
    path: ?[]u8 = null,
    body: ?[]u8 = null,
    calls: std.ArrayListUnmanaged(RecordedCall) = .{},
    // Set when a command prints a successful result during a recorded run.
    printed: ?[]u8 = null,
    // Scripted response bodies handed back one per fetch; "{}" once exhausted.
    responses: []const []const u8 = &.{},
    responses_index: usize = 0,
    response_status: std.http.Status = .ok,
    response_statuses: []const std.http.Status = &.{},
    fetch_error: ?anyerror = null,
    response_errors: []const ?anyerror = &.{},

    pub fn init(allocator: std.mem.Allocator) RequestRecorder {
        return .{ .allocator = allocator };
    }

    pub fn deinit(self: *RequestRecorder) void {
        for (self.calls.items) |call| {
            self.allocator.free(call.path);
            if (call.body) |value| self.allocator.free(value);
        }
        self.calls.deinit(self.allocator);
        if (self.printed) |value| self.allocator.free(value);
        self.* = undefined;
    }

    pub fn notePrinted(self: *RequestRecorder, body: []const u8) !void {
        const copy = try self.allocator.dupe(u8, body);
        if (self.printed) |previous| self.allocator.free(previous);
        self.printed = copy;
    }

    pub fn fetch(self: *RequestRecorder, method: std.http.Method, path: []const u8, body: ?[]const u8) !http.Response {
        if (self.fetch_error) |err| return err;
        if (self.responses_index < self.response_errors.len) {
            if (self.response_errors[self.responses_index]) |err| {
                self.responses_index += 1;
                return err;
            }
        }
        const next_path = try self.allocator.dupe(u8, path);
        errdefer self.allocator.free(next_path);
        const next_body = if (body) |value| try self.allocator.dupe(u8, value) else null;
        errdefer if (next_body) |value| self.allocator.free(value);
        const scripted = if (self.responses_index < self.responses.len) self.responses[self.responses_index] else "{}";
        const status = if (self.responses_index < self.response_statuses.len) self.response_statuses[self.responses_index] else self.response_status;
        self.responses_index += 1;
        const response_body = try self.allocator.dupe(u8, scripted);
        errdefer self.allocator.free(response_body);

        try self.calls.append(self.allocator, .{
            .method = method,
            .path = next_path,
            .body = next_body,
        });
        self.method = method;
        self.path = next_path;
        self.body = next_body;
        return .{
            .status = status,
            .body = response_body,
            .allocator = self.allocator,
        };
    }
};

pub const Context = struct {
    client: *std.http.Client,
    allocator: std.mem.Allocator,
    args: *const args.Parsed,
    cfg: *const config.Config,
    json: bool,
    request_recorder: ?*RequestRecorder = null,

    pub fn requireAuth(self: *const Context) !void {
        try self.cfg.requireToken();
    }

    pub fn print(self: *const Context, body: []const u8) !void {
        if (self.request_recorder) |recorder| return recorder.notePrinted(body);
        try output.printResponse(self.allocator, body, self.json);
    }

    pub fn finish(self: *const Context, response: *http.Response) !void {
        if (self.request_recorder != null) {
            if (!response.isSuccess()) return error.CommandFailed;
            return;
        }
        try output.finishResponse(self.allocator, response, self.json);
    }

    pub fn call(self: *const Context, method: std.http.Method, path: []const u8, body: ?[]const u8) !void {
        var response = try self.fetch(method, path, body);
        defer response.deinit();
        try self.finish(&response);
    }

    pub fn fetch(self: *const Context, method: std.http.Method, path: []const u8, body: ?[]const u8) !http.Response {
        var response = try self.fetchRaw(method, path, body);
        if (!output.responseReportsFailure(self.allocator, response.body)) return response;

        defer response.deinit();
        if (self.request_recorder != null) return error.CommandFailed;
        try output.finish(&response);
        return error.ApiFailure;
    }

    pub fn fetchRaw(self: *const Context, method: std.http.Method, path: []const u8, body: ?[]const u8) !http.Response {
        try self.requireAuth();
        if (self.request_recorder) |recorder| return recorder.fetch(method, path, body);
        return http.request(self.client, self.allocator, self.cfg, method, path, body);
    }

    pub fn callWithToken(self: *const Context, token: []const u8, method: std.http.Method, path: []const u8, body: ?[]const u8) !void {
        if (token.len == 0) return error.NoToken;
        var response = if (self.request_recorder) |recorder| try recorder.fetch(method, path, body) else try http.requestWithToken(self.client, self.allocator, self.cfg.api_url, token, method, path, body);
        defer response.deinit();
        try self.finish(&response);
    }

    pub fn fetchWithToken(self: *const Context, token: []const u8, method: std.http.Method, path: []const u8, body: ?[]const u8) !http.Response {
        if (token.len == 0) return error.NoToken;
        var response = if (self.request_recorder) |recorder| try recorder.fetch(method, path, body) else try http.requestWithToken(self.client, self.allocator, self.cfg.api_url, token, method, path, body);
        if (!output.responseReportsFailure(self.allocator, response.body)) return response;
        defer response.deinit();
        if (self.request_recorder != null) return error.CommandFailed;
        try output.finish(&response);
        return error.ApiFailure;
    }
};

pub fn int(value: []const u8, label: []const u8) !i64 {
    const parsed = std.fmt.parseInt(i64, value, 10) catch {
        std.debug.print("invalid integer for {s}: {s}\n", .{ label, value });
        return error.InvalidInteger;
    };
    return parsed;
}

pub fn positiveInt(value: []const u8, label: []const u8) !i64 {
    const parsed = try int(value, label);
    if (parsed <= 0) {
        std.debug.print("{s} must be a positive integer\n", .{label});
        return error.InvalidInteger;
    }
    return parsed;
}

pub fn readFile(allocator: std.mem.Allocator, path: []const u8, limit: usize) ![]u8 {
    return std.fs.cwd().readFileAlloc(allocator, path, limit) catch |err| {
        @import("error_reports.zig").input_failure = true;
        std.debug.print("cannot read {s}: {s}\n", .{ path, @errorName(err) });
        return err;
    };
}

/// Expand repeated comma-separated options into one slice.
pub fn optionList(context: *const Context, name: []const u8) ![]const []const u8 {
    const repeated = try context.args.getAll(context.allocator, name);
    var result: std.ArrayListUnmanaged([]const u8) = .{};
    for (repeated) |entry| {
        var pieces = std.mem.splitScalar(u8, entry, ',');
        while (pieces.next()) |piece| {
            const trimmed = std.mem.trim(u8, piece, " \t\r\n");
            if (trimmed.len != 0) try result.append(context.allocator, trimmed);
        }
    }
    return result.toOwnedSlice(context.allocator);
}

pub fn managementToken(context: *const Context) []const u8 {
    return context.args.get("management-key") orelse context.cfg.managementToken();
}

pub fn requireDeleteConfirmation(confirmed: bool) !void {
    if (!confirmed) return error.ConfirmationRequired;
}

test "scripted HTTP statuses pair with their response bodies" {
    var recorder = RequestRecorder.init(std.testing.allocator);
    defer recorder.deinit();
    recorder.responses = &.{ "heartbeat", "unavailable" };
    recorder.response_statuses = &.{ .ok, .service_unavailable };
    var first = try recorder.fetch(.POST, "/mcp/chat/heartbeat", "{}");
    defer first.deinit();
    var second = try recorder.fetch(.GET, "/mcp/chat/pending", null);
    defer second.deinit();
    try std.testing.expectEqual(std.http.Status.ok, first.status);
    try std.testing.expectEqualStrings("heartbeat", first.body);
    try std.testing.expectEqual(std.http.Status.service_unavailable, second.status);
    try std.testing.expectEqualStrings("unavailable", second.body);
}
