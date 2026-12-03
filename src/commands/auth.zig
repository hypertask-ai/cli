const std = @import("std");
const Context = @import("../command_context.zig").Context;
const config = @import("../config.zig");
const json = @import("../json_util.zig");
const output = @import("../output.zig");
const http = @import("../http.zig");
const device_login = @import("device_login.zig");

const saved_login = "{\"success\":true,\"saved\":true,\"configPath\":\"~/.hypertask/config.json\"}";

pub fn login(context: *const Context) !void {
    const device_token = if (context.args.get("code")) |code|
        try device_login.login(context, code)
    else if (context.args.get("token") == null)
        try browserLogin(context)
    else
        null;
    defer if (device_token) |issued| context.allocator.free(issued);
    const login_token = device_token orelse context.args.get("token").?;
    try config.saveToken(context.cfg, login_token, context.cfg.api_url);
    if (device_token != null) try device_login.acknowledge(context, login_token);
    var timer = std.time.Timer.start() catch return context.print(saved_login);
    const deadline_ns = 1500 * std.time.ns_per_ms;
    const job = LoginGuideJob.init(context, login_token) catch return context.print(saved_login);
    const elapsed = timer.read();
    if (elapsed >= deadline_ns) {
        job.deinit();
        return context.print(saved_login);
    }
    const worker = std.Thread.spawn(.{}, LoginGuideJob.run, .{job}) catch {
        job.deinit();
        return context.print(saved_login);
    };
    job.done.timedWait(deadline_ns - elapsed) catch {
        // A stalled worker owns its client and all memory until process exit.
        // Never join it or free its state on this best-effort timeout path.
        worker.detach();
        return context.print(saved_login);
    };
    worker.join();
    defer job.deinit();
    const guide = job.guide orelse return context.print(saved_login);
    // Human guidance is already formatted, not a JSON response to render.
    try output.print(guide);
}

const BrowserApproval = struct {
    id: []const u8,
    approvalUrl: []const u8,
    expiresAt: []const u8,
    interval: u64 = 5,
};

const BrowserPoll = struct {
    interval: u64,

    fn accept(self: *BrowserPoll, status_code: std.http.Status, document: std.json.Value) !?[]const u8 {
        if (status_code == .ok) {
            const issued = json.stringField(document, "token") orelse return error.DeviceLoginUnavailable;
            if (issued.len == 0) return error.DeviceLoginUnavailable;
            return issued;
        }
        const code = json.stringField(document, "error") orelse return error.DeviceLoginUnavailable;
        if (status_code == .bad_request and std.mem.eql(u8, code, "authorization_pending")) return null;
        if (status_code == .too_many_requests and std.mem.eql(u8, code, "slow_down")) {
            self.interval = @min(self.interval + 5, 300);
            return null;
        }
        if (status_code == .forbidden and std.mem.eql(u8, code, "access_denied")) return error.DeviceLoginDenied;
        if (status_code == .bad_request and std.mem.eql(u8, code, "expired_token")) return error.DeviceLoginExpired;
        return error.DeviceLoginRejected;
    }
};

fn browserDeviceUrl(allocator: std.mem.Allocator, api_url: []const u8, endpoint: []const u8) ![]u8 {
    var uri = try std.Uri.parse(api_url);
    var buffer: [std.Uri.host_name_max]u8 = undefined;
    const host = try uri.getHost(&buffer);
    if (std.ascii.eqlIgnoreCase(host, "api.hypertask.ai")) uri.host = .{ .raw = "app.hypertask.ai" };
    return std.fmt.allocPrint(allocator, "{f}/api/cli/device/{s}", .{ uri.fmt(.{ .scheme = true, .authority = true }), endpoint });
}

fn clientName(value: []const u8) ![]const u8 {
    const trimmed = std.mem.trim(u8, value, " \t\r\n");
    if (trimmed.len == 0 or trimmed.len > 60) return output.invalidOptions("--name must contain 1 to 60 printable characters.");
    for (trimmed) |byte| {
        if (!std.ascii.isPrint(byte)) return output.invalidOptions("--name must contain 1 to 60 printable characters.");
    }
    return trimmed;
}

fn browserPost(context: *const Context, url: []const u8, body: []const u8, timeout: u64) !http.Response {
    if (context.request_recorder) |recorder| return recorder.fetch(.POST, url, body);
    return device_login.boundedRequest(context.allocator, url, .POST, body, null, timeout);
}

fn printApproval(context: *const Context, approval: BrowserApproval) !void {
    const uri = std.Uri.parse(approval.approvalUrl) catch return error.DeviceLoginUnavailable;
    if (uri.host == null or (!std.mem.eql(u8, uri.scheme, "https") and !std.mem.eql(u8, uri.scheme, "http"))) return error.DeviceLoginUnavailable;
    for (approval.approvalUrl) |byte| {
        if (byte <= ' ' or byte == 0x7f) return error.DeviceLoginUnavailable;
    }
    if (context.json) {
        var object = try json.Object.init(context.allocator);
        defer object.deinit();
        try object.string("status", "authorization_pending");
        try object.string("approvalUrl", approval.approvalUrl);
        try object.string("expiresAt", approval.expiresAt);
        return context.print(try object.finish());
    }
    const message = try std.fmt.allocPrint(context.allocator, "Open this link to approve sign-in: {s}", .{approval.approvalUrl});
    defer context.allocator.free(message);
    if (context.request_recorder) |recorder| return recorder.notePrinted(message);
    // output.print writes directly to the file descriptor, including when piped.
    try output.print(message);
}

fn browserLogin(context: *const Context) ![]u8 {
    const allocator = context.allocator;
    const claimant = device_login.secret();
    const verifier = device_login.secret();
    const proof = device_login.challenge(&verifier);
    var hostname: [60]u8 = undefined;
    const default_name: []const u8 = name: {
        if (@import("builtin").os.tag != .windows) {
            var buffer: [std.posix.HOST_NAME_MAX]u8 = undefined;
            const host = std.posix.gethostname(&buffer) catch break :name "hypertask-cli";
            const short = std.mem.trim(u8, host, " \t\r\n");
            if (short.len == 0) break :name "hypertask-cli";
            for (short) |byte| if (!std.ascii.isPrint(byte)) break :name "hypertask-cli";
            const len = @min(short.len, hostname.len);
            @memcpy(hostname[0..len], short[0..len]);
            break :name hostname[0..len];
        }
        break :name "hypertask-cli";
    };
    const name = try clientName(context.args.get("name") orelse default_name);
    var request = try json.Object.init(allocator);
    defer request.deinit();
    try request.string("claimant", &claimant);
    try request.string("challenge", &proof);
    try request.string("clientName", name);
    const request_url = try browserDeviceUrl(allocator, context.cfg.api_url, "request");
    defer allocator.free(request_url);
    const poll_url = try browserDeviceUrl(allocator, context.cfg.api_url, "token");
    defer allocator.free(poll_url);
    var timer = try std.time.Timer.start();
    const deadline = 300 * std.time.ns_per_s;
    var response = browserPost(context, request_url, try request.finish(), 8 * std.time.ns_per_s) catch return error.DeviceLoginUnavailable;
    defer response.deinit();
    if (!response.isSuccess()) return error.DeviceLoginUnavailable;
    const parsed = std.json.parseFromSlice(BrowserApproval, allocator, response.body, .{ .ignore_unknown_fields = true }) catch return error.DeviceLoginUnavailable;
    defer parsed.deinit();
    const approval = parsed.value;
    if (approval.id.len == 0) return error.DeviceLoginUnavailable;
    try printApproval(context, approval);

    var poll = try json.Object.init(allocator);
    defer poll.deinit();
    try poll.string("id", approval.id);
    try poll.string("claimant", &claimant);
    try poll.string("verifier", &verifier);
    const body = try poll.finish();
    var state = BrowserPoll{ .interval = std.math.clamp(approval.interval, 1, 300) };
    var attempts: usize = 0;
    while (timer.read() < deadline and attempts < 300) : (attempts += 1) {
        if (context.request_recorder == null) std.Thread.sleep(@min(state.interval * std.time.ns_per_s, deadline -| timer.read()));
        if (timer.read() >= deadline) break;
        var polled = browserPost(context, poll_url, body, @min(8 * std.time.ns_per_s, deadline -| timer.read())) catch continue;
        defer polled.deinit();
        const document = std.json.parseFromSlice(std.json.Value, allocator, polled.body, .{}) catch return error.DeviceLoginUnavailable;
        defer document.deinit();
        if (try state.accept(polled.status, document.value)) |issued| return allocator.dupe(u8, issued);
    }
    return error.DeviceLoginExpired;
}

const LoginGuideJob = struct {
    arena: std.heap.ArenaAllocator,
    api_url: []const u8,
    token: []const u8,
    json_mode: bool,
    guide: ?[]const u8 = null,
    done: std.Thread.Semaphore = .{},

    fn init(context: *const Context, login_token: []const u8) !*LoginGuideJob {
        const job = try std.heap.page_allocator.create(LoginGuideJob);
        job.* = .{
            .arena = std.heap.ArenaAllocator.init(std.heap.page_allocator),
            .api_url = undefined,
            .token = undefined,
            .json_mode = context.json,
        };
        errdefer job.deinit();
        const owned = job.arena.allocator();
        job.api_url = try owned.dupe(u8, context.cfg.api_url);
        job.token = try owned.dupe(u8, login_token);
        return job;
    }

    fn run(self: *LoginGuideJob) void {
        defer self.done.post();
        var client = std.http.Client{ .allocator = std.heap.page_allocator };
        defer client.deinit();
        const allocator = self.arena.allocator();
        var response = http.requestWithToken(&client, allocator, self.api_url, self.token, .GET, "/mcp/hello", null) catch return;
        defer response.deinit();
        if (!response.isSuccess()) return;
        self.guide = buildLoginGuide(allocator, response.body, self.json_mode) catch null;
    }

    fn deinit(self: *LoginGuideJob) void {
        self.arena.deinit();
        std.heap.page_allocator.destroy(self);
    }
};

const LoginHello = struct {
    const User = struct { displayName: ?[]const u8 = null, email: ?[]const u8 = null };
    const Board = struct { id: i64, title: []const u8, boardUrl: []const u8 };
    const Step = struct { step: []const u8, command: []const u8 };

    success: bool = true,
    user: User,
    agent: ?struct { displayName: ?[]const u8 = null } = null,
    boards: []const Board,
    boardsTotal: ?i64 = null,
    startBoard: ?Board = null,
    nextSteps: ?[]const Step = null,
};

fn buildLoginGuide(allocator: std.mem.Allocator, body: []const u8, json_mode: bool) ![]u8 {
    const parsed = try std.json.parseFromSlice(LoginHello, allocator, body, .{ .ignore_unknown_fields = true });
    defer parsed.deinit();
    const hello = parsed.value;
    if (!hello.success) return error.InvalidResponse;
    const user_name = hello.user.displayName orelse hello.user.email orelse return error.InvalidResponse;
    const name = if (hello.agent) |agent| agent.displayName orelse user_name else user_name;
    const board = hello.startBoard orelse if (hello.boards.len != 0) hello.boards[0] else null;
    const total = hello.boardsTotal orelse @as(i64, @intCast(hello.boards.len));
    var fallback = [_]LoginHello.Step{
        .{ .step = "See the board", .command = "" },
        .{ .step = "Create a first task", .command = "" },
        .{ .step = "Read the board rules", .command = "" },
    };
    defer for (fallback) |step| {
        if (step.command.len != 0) allocator.free(step.command);
    };
    if (hello.nextSteps == null) if (board) |value| {
        fallback[0].command = try std.fmt.allocPrint(allocator, "hypertask task list --project {d}", .{value.id});
        fallback[1].command = try std.fmt.allocPrint(allocator, "hypertask task create --project {d} --title \"My first task\"", .{value.id});
        fallback[2].command = try std.fmt.allocPrint(allocator, "hypertask project playbook {d}", .{value.id});
    };
    const steps = hello.nextSteps orelse if (board != null) &fallback else &.{};

    if (!json_mode) {
        var text: std.Io.Writer.Allocating = .init(allocator);
        defer text.deinit();
        const writer = &text.writer;
        try writer.print("Signed in as {s}", .{name});
        if (hello.agent != null) try writer.print(" (agent of {s})", .{user_name});
        try writer.writeByte('\n');
        if (board) |value| {
            try writer.print("Board: {s}\n{s}\n", .{ value.title, value.boardUrl });
            if (total > 1) try writer.print("You have {d} boards: hypertask project list\n", .{total});
        } else {
            try writer.writeAll("No board yet. Create one in your Hypertask web app.\n");
        }
        if (steps.len != 0) {
            try writer.writeAll("\nNext steps your agent can run now:\n");
            for (steps, 0..) |step, index| {
                try writer.print("  {d}. {s}:", .{ index + 1, step.step });
                try writer.splatByteAll(' ', @max(1, 23 -| step.step.len));
                try writer.print("{s}\n", .{step.command});
            }
        }
        try writer.writeAll("\nOr just ask your agent: \"What's on my Hypertask board?\"\n");
        return text.toOwnedSlice();
    }

    var object = try json.Object.init(allocator);
    defer object.deinit();
    try object.boolean("success", true);
    try object.boolean("saved", true);
    try object.string("configPath", "~/.hypertask/config.json");
    var identity = try json.Object.init(allocator);
    defer identity.deinit();
    try identity.string("name", name);
    if (hello.agent != null) try identity.string("owner", user_name);
    try object.raw("signedInAs", try identity.finish());
    if (board) |value| {
        var board_object = try json.Object.init(allocator);
        defer board_object.deinit();
        try board_object.integer("id", value.id);
        try board_object.string("title", value.title);
        try board_object.string("url", value.boardUrl);
        try object.raw("board", try board_object.finish());
    } else try object.nullValue("board");
    var next_steps: std.Io.Writer.Allocating = .init(allocator);
    defer next_steps.deinit();
    try next_steps.writer.writeByte('[');
    for (steps, 0..) |step, index| {
        if (index != 0) try next_steps.writer.writeByte(',');
        var next = try json.Object.init(allocator);
        defer next.deinit();
        try next.string("step", step.step);
        try next.string("command", step.command);
        try next_steps.writer.writeAll(try next.finish());
    }
    try next_steps.writer.writeByte(']');
    try object.raw("nextSteps", next_steps.written());
    if (total > 1) {
        var more = try json.Object.init(allocator);
        defer more.deinit();
        try more.integer("total", total);
        try more.string("command", "hypertask project list");
        try object.raw("moreBoards", try more.finish());
    }
    return allocator.dupe(u8, try object.finish());
}

pub fn logout(context: *const Context) !void {
    if (context.args.get("token") != null) {
        try context.print("{\"success\":true,\"message\":\"Saved authentication unchanged\"}");
        return;
    }
    if (context.cfg.token.len != 0) {
        var response = context.fetchRaw(.DELETE, "/mcp/token", null) catch null;
        if (response) |*value| value.deinit();
    }
    try config.clear(context.allocator);
    try context.print("{\"success\":true,\"message\":\"Logged out\"}");
}

pub fn status(context: *const Context) !void {
    var object = try json.Object.init(context.allocator);
    defer object.deinit();
    const has_token = context.cfg.token.len != 0;
    var authenticated = false;
    var verified = !has_token;
    var state: []const u8 = "missing_token";
    var reason_copy: ?[]u8 = null;
    defer if (reason_copy) |reason| context.allocator.free(reason);
    var failure: ?anyerror = if (has_token) null else error.NoToken;
    if (has_token) {
        if (context.fetchRaw(.GET, "/mcp/hello", null)) |value| {
            var response = value;
            defer response.deinit();
            const parsed = std.json.parseFromSlice(std.json.Value, context.allocator, response.body, .{}) catch null;
            defer if (parsed) |document| document.deinit();
            if (parsed) |document| {
                if (document.value == .object) {
                    const success = document.value.object.get("success");
                    authenticated = response.isSuccess() and success != null and success.? == .bool and success.?.bool;
                    if (json.stringField(document.value, "reason")) |reason| {
                        reason_copy = try context.allocator.dupe(u8, reason);
                        state = reason_copy.?;
                    }
                }
            }
            if (authenticated) {
                verified = true;
                state = "authenticated";
            } else if (response.status == .unauthorized or response.status == .forbidden) {
                verified = true;
                if (reason_copy == null) state = "invalid_token";
                failure = error.ApiAuthentication;
            } else {
                state = "unverified";
                failure = error.InvalidResponse;
            }
        } else |_| {
            state = "unverified";
            failure = error.InvalidResponse;
        }
    }
    try object.boolean("authenticated", authenticated);
    try object.boolean("verified", verified);
    try object.string("status", state);
    try object.boolean("hasToken", has_token);
    if (!authenticated) {
        try object.string("message", if (verified) config.recovery_hint else "Could not verify this login. Check the connection and retry: hypertask status");
    }
    try appendTokenIdentity(context.allocator, &object, context.cfg.token);
    try object.string("apiUrl", context.cfg.api_url);
    const path = try config.configPath(context.allocator);
    try object.string("configPath", path);
    try context.print(try object.finish());
    if (failure) |err| return err;
}

fn appendTokenIdentity(allocator: std.mem.Allocator, object: *json.Object, token_value: []const u8) !void {
    var segments = std.mem.splitScalar(u8, token_value, '.');
    _ = segments.next() orelse return appendUnknownIdentity(object);
    const encoded_payload = segments.next() orelse return appendUnknownIdentity(object);
    _ = segments.next() orelse return appendUnknownIdentity(object);
    if (segments.next() != null) return appendUnknownIdentity(object);

    const decoded_size = std.base64.url_safe_no_pad.Decoder.calcSizeForSlice(encoded_payload) catch return appendUnknownIdentity(object);
    const payload = try allocator.alloc(u8, decoded_size);
    defer allocator.free(payload);
    std.base64.url_safe_no_pad.Decoder.decode(payload, encoded_payload) catch return appendUnknownIdentity(object);

    const parsed = std.json.parseFromSlice(std.json.Value, allocator, payload, .{}) catch return appendUnknownIdentity(object);
    defer parsed.deinit();
    if (parsed.value != .object) return appendUnknownIdentity(object);

    const agent_id = parsed.value.object.get("agentId");
    const is_agent = if (agent_id) |value| value == .string or value == .integer else false;
    try object.string("identity", if (is_agent) "agent" else "user");
    if (agent_id) |value| {
        switch (value) {
            .string => |id| try object.string("agentId", id),
            .integer => |id| try object.integer("agentId", id),
            else => try object.nullValue("agentId"),
        }
    } else {
        try object.nullValue("agentId");
    }

    const exp = parsed.value.object.get("exp");
    if (exp != null and exp.? == .integer) {
        if (try formatExpiry(allocator, exp.?.integer)) |formatted| {
            defer allocator.free(formatted);
            try object.string("expiresAt", formatted);
            return;
        }
    }
    try object.nullValue("expiresAt");
}

fn appendUnknownIdentity(object: *json.Object) !void {
    try object.string("identity", "user");
    try object.nullValue("agentId");
    try object.nullValue("expiresAt");
}

fn formatExpiry(allocator: std.mem.Allocator, seconds: i64) !?[]u8 {
    if (seconds < 0 or seconds > 253_402_300_799) return null;
    const epoch_seconds = std.time.epoch.EpochSeconds{ .secs = @intCast(seconds) };
    const year_day = epoch_seconds.getEpochDay().calculateYearDay();
    const month_day = year_day.calculateMonthDay();
    const day_seconds = epoch_seconds.getDaySeconds();
    return try std.fmt.allocPrint(
        allocator,
        "{d:0>4}-{d:0>2}-{d:0>2}T{d:0>2}:{d:0>2}:{d:0>2}.000Z",
        .{
            year_day.year,
            month_day.month.numeric(),
            month_day.day_index + 1,
            day_seconds.getHoursIntoDay(),
            day_seconds.getMinutesIntoHour(),
            day_seconds.getSecondsIntoMinute(),
        },
    );
}

pub fn token(context: *const Context, subcommand: []const u8) !void {
    if (std.mem.eql(u8, subcommand, "set-management-key")) {
        const key = try context.args.requirePositional(2, "key");
        if (!std.mem.startsWith(u8, key, "htmk_")) return output.invalidOptions("management key must start with htmk_");
        try config.saveManagementKey(context.allocator, key);
        try context.print("{\"success\":true,\"saved\":true,\"configPath\":\"~/.hypertask/config.json\"}");
        return;
    }
    if (!std.mem.eql(u8, subcommand, "refresh")) return output.unknownCommand("unknown token command");
    try context.requireAuth();
    var response = try context.fetch(.POST, "/mcp/token/refresh", null);
    defer response.deinit();

    if (!response.isSuccess()) return output.finish(&response);

    var saved = false;
    if (context.args.get("token") == null and !try config.hasEnvironmentToken(context.allocator)) {
        const parsed = try std.json.parseFromSlice(std.json.Value, context.allocator, response.body, .{});
        defer parsed.deinit();
        if (parsed.value.object.get("token")) |token_value| if (token_value == .string) {
            try config.saveToken(context.cfg, token_value.string, context.cfg.api_url);
            saved = true;
        };
    }
    if (!saved) return context.print(response.body);

    const parsed = try std.json.parseFromSlice(std.json.Value, context.allocator, response.body, .{});
    defer parsed.deinit();
    var object = try json.Object.init(context.allocator);
    defer object.deinit();
    try object.boolean("success", true);
    if (parsed.value.object.get("token")) |value| if (value == .string) try object.string("token", value.string);
    if (parsed.value.object.get("expiresAt")) |value| if (value == .string) try object.string("expiresAt", value.string);
    try object.boolean("saved", true);
    try context.print(try object.finish());
}

const agent_hello =
    \\{"success":true,"user":{"displayName":"Maria Lopez","email":"m@example.com"},"agent":{"id":"agent-1","displayName":"Claude Code"},"boards":[{"id":9142,"title":"Product Launch","boardUrl":"https://app.hypertask.ai/project?id=9142"}],"boardsTotal":1}
;

const agent_guide =
    \\Signed in as Claude Code (agent of Maria Lopez)
    \\Board: Product Launch
    \\https://app.hypertask.ai/project?id=9142
    \\
    \\Next steps your agent can run now:
    \\  1. See the board:          hypertask task list --project 9142
    \\  2. Create a first task:    hypertask task create --project 9142 --title "My first task"
    \\  3. Read the board rules:   hypertask project playbook 9142
    \\
    \\Or just ask your agent: "What's on my Hypertask board?"
    \\
;

test "browser login secrets are independent 32-byte base64url values with S256 proof" {
    const claimant = device_login.secret();
    const verifier = device_login.secret();
    try std.testing.expect(!std.mem.eql(u8, &claimant, &verifier));
    for ([_][]const u8{ &claimant, &verifier }) |value| {
        try std.testing.expectEqual(@as(usize, 43), value.len);
        for (value) |byte| try std.testing.expect(std.ascii.isAlphanumeric(byte) or byte == '-' or byte == '_');
        var decoded: [32]u8 = undefined;
        try std.base64.url_safe_no_pad.Decoder.decode(&decoded, value);
    }
    try std.testing.expectEqualStrings("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", &device_login.challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
}

test "browser login builds request and poll URLs from the configured API" {
    const cases = [_]struct { api: []const u8, origin: []const u8 }{
        .{ .api = config.default_api_url, .origin = "https://app.hypertask.ai" },
        .{ .api = "https://API.HYPERTASK.AI:443/api/", .origin = "https://app.hypertask.ai:443" },
        .{ .api = "http://api.hypertask.ai/api", .origin = "http://app.hypertask.ai" },
        .{ .api = "https://app.hypertask.ai/api/", .origin = "https://app.hypertask.ai" },
        .{ .api = "http://localhost:3000/api", .origin = "http://localhost:3000" },
        .{ .api = "https://staging.example/", .origin = "https://staging.example" },
        .{ .api = "https://api.hypertask.ai.example/api", .origin = "https://api.hypertask.ai.example" },
    };
    for (cases) |case| {
        for ([_][]const u8{ "request", "token" }) |endpoint| {
            const url = try browserDeviceUrl(std.testing.allocator, case.api, endpoint);
            defer std.testing.allocator.free(url);
            const expected = try std.fmt.allocPrint(std.testing.allocator, "{s}/api/cli/device/{s}", .{ case.origin, endpoint });
            defer std.testing.allocator.free(expected);
            try std.testing.expectEqualStrings(expected, url);
        }
    }
}

test "browser login names are trimmed printable and bounded" {
    try std.testing.expectEqualStrings("Build agent", try clientName(" \tBuild agent\r\n"));
    try std.testing.expectEqual(@as(usize, 60), (try clientName("a" ** 60)).len);
    for ([_][]const u8{ "", "  ", "a" ** 61, "agent\nname", "agent\x1bname", "agent\x7f" }) |invalid| {
        try std.testing.expectError(error.InvalidOptions, clientName(invalid));
    }
}

const browser_approval = "{\"id\":\"12345678-1234-4234-8234-123456789012\",\"approvalUrl\":\"https://app.hypertask.ai/login/agent?device=fixture\",\"expiresAt\":\"2030-01-01T00:05:00.000Z\"}";

fn testBrowserLogin(responses: []const []const u8, statuses: []const std.http.Status, expected_error: ?anyerror) !void {
    const allocator = std.testing.allocator;
    var parsed = try @import("../args.zig").parse(allocator, &.{ "login", "--name", " Build agent ", "--json" });
    defer parsed.deinit();
    try @import("../option_validate.zig").rejectUnknownOptions(allocator, &parsed);
    try parsed.requireValues();
    var cfg = config.Config{ .allocator = allocator };
    defer cfg.deinit();
    var recorder = @import("../command_context.zig").RequestRecorder.init(allocator);
    defer recorder.deinit();
    recorder.responses = responses;
    recorder.response_statuses = statuses;
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = Context{ .client = &client, .allocator = allocator, .args = &parsed, .cfg = &cfg, .json = true, .request_recorder = &recorder };
    const result = browserLogin(&context);
    if (expected_error) |err| {
        try std.testing.expectError(err, result);
    } else {
        const issued = try result;
        defer allocator.free(issued);
        try std.testing.expectEqualStrings("issued-token", issued);
    }
    try std.testing.expectEqual(responses.len, recorder.responses_index);
    try std.testing.expectEqualStrings("", cfg.token);
    const announced = try std.json.parseFromSlice(std.json.Value, allocator, recorder.printed.?, .{});
    defer announced.deinit();
    try std.testing.expectEqualStrings("https://app.hypertask.ai/login/agent?device=fixture", json.stringField(announced.value, "approvalUrl").?);
    const request = recorder.calls.items[0];
    try std.testing.expectEqual(std.http.Method.POST, request.method);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/api/cli/device/request", request.path);
    const requested = try std.json.parseFromSlice(std.json.Value, allocator, request.body.?, .{});
    defer requested.deinit();
    try std.testing.expectEqualStrings("Build agent", json.stringField(requested.value, "clientName").?);
    try std.testing.expectEqual(@as(usize, 3), requested.value.object.count());
    const claimant = json.stringField(requested.value, "claimant").?;
    for (recorder.calls.items[1..]) |poll| {
        try std.testing.expectEqual(std.http.Method.POST, poll.method);
        try std.testing.expectEqualStrings("https://app.hypertask.ai/api/cli/device/token", poll.path);
        const polled = try std.json.parseFromSlice(std.json.Value, allocator, poll.body.?, .{});
        defer polled.deinit();
        try std.testing.expectEqualStrings("12345678-1234-4234-8234-123456789012", json.stringField(polled.value, "id").?);
        try std.testing.expectEqualStrings(claimant, json.stringField(polled.value, "claimant").?);
        const verifier = json.stringField(polled.value, "verifier").?;
        try std.testing.expectEqual(@as(usize, 43), verifier.len);
        try std.testing.expect(!std.mem.eql(u8, claimant, verifier));
        try std.testing.expectEqualStrings(&device_login.challenge(verifier), json.stringField(requested.value, "challenge").?);
        try std.testing.expectEqual(@as(usize, 3), polled.value.object.count());
    }
}

test "browser login announces approval then polls pending and slowdown until approved" {
    try testBrowserLogin(&.{ browser_approval, "{\"error\":\"authorization_pending\"}", "{\"error\":\"slow_down\"}", "{\"token\":\"issued-token\"}" }, &.{ .ok, .bad_request, .too_many_requests, .ok }, null);
}

test "browser login stops on denial expiry or malformed token without changing credentials" {
    try testBrowserLogin(&.{ browser_approval, "{\"error\":\"access_denied\"}" }, &.{ .ok, .forbidden }, error.DeviceLoginDenied);
    try testBrowserLogin(&.{ browser_approval, "{\"error\":\"expired_token\"}" }, &.{ .ok, .bad_request }, error.DeviceLoginExpired);
    try testBrowserLogin(&.{ browser_approval, "{\"token\":\"\"}" }, &.{ .ok, .ok }, error.DeviceLoginUnavailable);
}

test "browser login defaults to five seconds and adds five on slowdown" {
    const parsed = try std.json.parseFromSlice(BrowserApproval, std.testing.allocator, browser_approval, .{});
    defer parsed.deinit();
    var state = BrowserPoll{ .interval = parsed.value.interval };
    try std.testing.expectEqual(@as(u64, 5), state.interval);
    const pending = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, "{\"error\":\"authorization_pending\"}", .{});
    defer pending.deinit();
    try std.testing.expectEqual(@as(?[]const u8, null), try state.accept(.bad_request, pending.value));
    try std.testing.expectEqual(@as(u64, 5), state.interval);
    const slow = try std.json.parseFromSlice(std.json.Value, std.testing.allocator, "{\"error\":\"slow_down\"}", .{});
    defer slow.deinit();
    try std.testing.expectEqual(@as(?[]const u8, null), try state.accept(.too_many_requests, slow.value));
    try std.testing.expectEqual(@as(u64, 10), state.interval);
    _ = try state.accept(.too_many_requests, slow.value);
    try std.testing.expectEqual(@as(u64, 15), state.interval);
    try std.testing.expectEqual(@as(u8, 4), output.exitCode(error.DeviceLoginDenied));
    try std.testing.expectEqual(@as(u8, 4), output.exitCode(error.DeviceLoginExpired));
}

test "login worker copies normalized API URL and login token instead of raw arguments" {
    const allocator = std.testing.allocator;
    const args = @import("../args.zig");
    var parsed = try args.parse(allocator, &.{ "login", "--token", "new-token", "--api-url", "http://host/api/" });
    defer parsed.deinit();
    var cfg = try config.loadAllowingEmptyToken(allocator, parsed.get("token"), parsed.get("api-url"), null);
    defer cfg.deinit();
    var client = std.http.Client{ .allocator = allocator };
    defer client.deinit();
    const context = Context{ .client = &client, .allocator = allocator, .args = &parsed, .cfg = &cfg, .json = true };
    const job = try LoginGuideJob.init(&context, parsed.get("token").?);
    defer job.deinit();
    try std.testing.expectEqualStrings("http://host/api/", parsed.get("api-url").?);
    try std.testing.expectEqualStrings("http://host/api", job.api_url);
    try std.testing.expectEqualStrings("new-token", job.token);
    try std.testing.expect(job.api_url.ptr != cfg.api_url.ptr);
    try std.testing.expect(job.token.ptr != parsed.get("token").?.ptr);
}

test "login guide honors two server steps for read-only agents" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"email":"m@example.com"},"boards":[{"id":7,"title":"Only Board","boardUrl":"https://example.test/board/7"}],"nextSteps":[{"step":"Browse tasks","command":"hypertask task list --project 7","tool":"renamed_list_tool","arguments":{"project_id":7}},{"step":"Check rules","command":"hypertask project playbook 7","tool":"renamed_rules_tool"}]}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    try std.testing.expect(std.mem.startsWith(u8, result, saved_login[0 .. saved_login.len - 1]));
    const parsed = try std.json.parseFromSlice(std.json.Value, allocator, result, .{});
    defer parsed.deinit();
    const steps = parsed.value.object.get("nextSteps").?.array.items;
    try std.testing.expectEqual(@as(usize, 2), steps.len);
    try std.testing.expectEqualStrings("Browse tasks", json.stringField(steps[0], "step").?);
    try std.testing.expectEqualStrings("hypertask task list --project 7", json.stringField(steps[0], "command").?);
    try std.testing.expectEqualStrings("Check rules", json.stringField(steps[1], "step").?);
    try std.testing.expectEqualStrings("hypertask project playbook 7", json.stringField(steps[1], "command").?);
    const human = try buildLoginGuide(allocator, body, false);
    defer allocator.free(human);
    try std.testing.expect(std.mem.indexOf(u8, human, "1. Browse tasks:") != null);
    try std.testing.expect(std.mem.indexOf(u8, human, "2. Check rules:") != null);
    try std.testing.expect(std.mem.indexOf(u8, human, "create") == null);
}

test "login guide does not invent commands for explicitly empty server steps" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"email":"m@example.com"},"boards":[{"id":7,"title":"Only Board","boardUrl":"https://example.test/board/7"}],"nextSteps":[]}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    try std.testing.expect(std.mem.endsWith(u8, result, "\"nextSteps\":[]}"));
    const human = try buildLoginGuide(allocator, body, false);
    defer allocator.free(human);
    try std.testing.expect(std.mem.indexOf(u8, human, "Next steps") == null);
}

test "login guide shows agent owner and exact next steps" {
    const allocator = std.testing.allocator;
    const human = try buildLoginGuide(allocator, agent_hello, false);
    defer allocator.free(human);
    try std.testing.expectEqualStrings(agent_guide, human);
    const result = try buildLoginGuide(allocator, agent_hello, true);
    defer allocator.free(result);
    try std.testing.expectEqualStrings(
        \\{"success":true,"saved":true,"configPath":"~/.hypertask/config.json","signedInAs":{"name":"Claude Code","owner":"Maria Lopez"},"board":{"id":9142,"title":"Product Launch","url":"https://app.hypertask.ai/project?id=9142"},"nextSteps":[{"step":"See the board","command":"hypertask task list --project 9142"},{"step":"Create a first task","command":"hypertask task create --project 9142 --title \"My first task\""},{"step":"Read the board rules","command":"hypertask project playbook 9142"}]}
    , result);
}

test "login guide accepts old server user and first board without agent" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"displayName":"Maria Lopez","email":"m@example.com"},"boards":[{"id":7,"title":"Only Board","boardUrl":"https://app.hypertask.ai/project?id=7"}]}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    const parsed = try std.json.parseFromSlice(std.json.Value, allocator, result, .{});
    defer parsed.deinit();
    const identity = json.objectField(parsed.value, "signedInAs").?;
    try std.testing.expectEqualStrings("Maria Lopez", json.stringField(identity, "name").?);
    try std.testing.expect(identity.object.get("owner") == null);
    try std.testing.expectEqual(@as(i64, 7), json.integerField(json.objectField(parsed.value, "board").?, "id", false).?);
    const human = try buildLoginGuide(allocator, body, false);
    defer allocator.free(human);
    try std.testing.expect(std.mem.startsWith(u8, human, "Signed in as Maria Lopez\nBoard: Only Board\n"));
}

test "login guide prefers startBoard and lists additional boards" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"email":"m@example.com"},"agent":null,"boards":[{"id":1,"title":"Alpha","boardUrl":"https://app.hypertask.ai/project?id=1"}],"boardsTotal":3,"startBoard":{"id":2,"title":"Beta","boardUrl":"https://app.hypertask.ai/project?id=2"}}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    const parsed = try std.json.parseFromSlice(std.json.Value, allocator, result, .{});
    defer parsed.deinit();
    try std.testing.expectEqual(@as(i64, 2), json.integerField(json.objectField(parsed.value, "board").?, "id", false).?);
    const more = json.objectField(parsed.value, "moreBoards").?;
    try std.testing.expectEqual(@as(i64, 3), json.integerField(more, "total", false).?);
    try std.testing.expectEqualStrings("hypertask project list", json.stringField(more, "command").?);
    const human = try buildLoginGuide(allocator, body, false);
    defer allocator.free(human);
    try std.testing.expect(std.mem.startsWith(u8, human, "Signed in as m@example.com\nBoard: Beta\nhttps://app.hypertask.ai/project?id=2\nYou have 3 boards: hypertask project list\n"));
    try std.testing.expect(std.mem.indexOf(u8, human, "hypertask task list --project 2") != null);
}

test "login guide handles no boards and missing agent display name" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"email":"m@example.com"},"agent":{"id":"agent-1"},"boards":[],"boardsTotal":0,"startBoard":null}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    try std.testing.expectEqualStrings(
        \\{"success":true,"saved":true,"configPath":"~/.hypertask/config.json","signedInAs":{"name":"m@example.com","owner":"m@example.com"},"board":null,"nextSteps":[]}
    , result);
    const human = try buildLoginGuide(allocator, body, false);
    defer allocator.free(human);
    try std.testing.expectEqualStrings("Signed in as m@example.com (agent of m@example.com)\nNo board yet. Create one in your Hypertask web app.\n\nOr just ask your agent: \"What's on my Hypertask board?\"\n", human);
}

test "login guide escapes server strings and rejects invalid hello" {
    const allocator = std.testing.allocator;
    const body =
        \\{"user":{"displayName":"Maria \"M\"\nLopez"},"boards":[{"id":1,"title":"Product \"Launch\"","boardUrl":"https://app.hypertask.ai/project?id=1"}]}
    ;
    const result = try buildLoginGuide(allocator, body, true);
    defer allocator.free(result);
    const parsed = try std.json.parseFromSlice(std.json.Value, allocator, result, .{});
    defer parsed.deinit();
    try std.testing.expectEqualStrings("Maria \"M\"\nLopez", json.stringField(json.objectField(parsed.value, "signedInAs").?, "name").?);
    try std.testing.expectEqualStrings("Product \"Launch\"", json.stringField(json.objectField(parsed.value, "board").?, "title").?);
    for ([_][]const u8{ "not json", "null", "{}", "[]", "{\"user\":null,\"boards\":[]}", "{\"success\":false,\"user\":{\"email\":\"m@example.com\"},\"boards\":[]}" }) |invalid| {
        if (buildLoginGuide(allocator, invalid, true)) |unexpected| {
            allocator.free(unexpected);
            return error.ExpectedInvalidHello;
        } else |_| {}
    }
}
