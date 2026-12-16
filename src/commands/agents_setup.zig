const std = @import("std");
const common = @import("../command_context.zig");
const Context = common.Context;
const config = @import("../config.zig");
const json = @import("../json_util.zig");
const output = @import("../output.zig");

const CreateResult = struct {
    id: []u8,
    name: []u8,
    token: []u8,
};

pub fn run(context: *const Context) !void {
    const requested_name = try requireName(context);
    const projects = try projectIds(context);
    defer context.allocator.free(projects);
    const mission = try optionalText(context, "mission", "--mission must contain text; pass --mission \"What this agent does\"");
    const profile = try optionalProfile(context);
    const base_url = try effectiveBaseUrl(context);
    const management_token = common.managementToken(context);
    if (management_token.len == 0) return output.invalidOptions(
        "agents setup needs --management-key <htmk_...> or a saved login; run: hypertask agents setup --name \"My Agent\" --management-key <htmk_...> (or set HYPERTASK_MANAGEMENT_KEY, or run: hypertask login --token <token>)",
    );

    var local_cfg = context.cfg.*;
    if (base_url) |url| local_cfg.api_url = url;
    const active = Context{
        .client = context.client,
        .allocator = context.allocator,
        .args = context.args,
        .cfg = if (base_url != null) &local_cfg else context.cfg,
        .json = context.json,
        .request_recorder = context.request_recorder,
    };

    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.string("display_name", requested_name);
    if (projects.len != 0) try body.integerValues("project_ids", projects);
    try body.string("role", "write");

    var create_response = try active.fetchWithToken(management_token, .POST, "/mcp/admin/agents", try body.finish());
    defer create_response.deinit();
    if (!create_response.isSuccess()) return active.finish(&create_response);
    const created = try parseCreateResult(context.allocator, create_response.body, requested_name);

    try config.saveSetup(context.cfg, created.token, active.cfg.api_url, mission, profile);

    var hello_response = try active.fetchWithToken(created.token, .GET, "/mcp/hello", null);
    defer hello_response.deinit();
    if (!hello_response.isSuccess()) {
        std.debug.print("agent {s} was created and its token was saved; sign-in check failed. Run: hypertask status\n", .{created.id});
        return active.finish(&hello_response);
    }
    try printSummary(&active, hello_response.body, created, mission, profile, context.args.has("print-token"));
}

fn requireName(context: *const Context) ![]const u8 {
    const raw = context.args.get("name") orelse return output.invalidOptions(
        "agents setup needs --name <display-name>; run: hypertask agents setup --name \"My Agent\" --management-key <htmk_...>",
    );
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (trimmed.len == 0 or trimmed.len > 60) return output.invalidOptions(
        "--name must contain 1 to 60 printable characters; pass --name \"My Agent\"",
    );
    for (trimmed) |byte| {
        if (!std.ascii.isPrint(byte)) return output.invalidOptions(
            "--name must contain 1 to 60 printable characters; pass --name \"My Agent\"",
        );
    }
    return trimmed;
}

fn projectIds(context: *const Context) ![]i64 {
    const inputs = try common.optionList(context, "project");
    defer context.allocator.free(inputs);
    var seen = std.AutoHashMap(i64, void).init(context.allocator);
    defer seen.deinit();
    var result: std.ArrayListUnmanaged(i64) = .{};
    errdefer result.deinit(context.allocator);
    for (inputs) |input| {
        const id = std.fmt.parseInt(i64, input, 10) catch {
            std.debug.print("--project must be a positive integer, got \"{s}\"; pass --project <board-id> (repeatable or comma-separated)\n", .{input});
            return error.InvalidOptions;
        };
        if (id <= 0) {
            std.debug.print("--project must be a positive integer, got \"{s}\"; pass --project <board-id> (repeatable or comma-separated)\n", .{input});
            return error.InvalidOptions;
        }
        const entry = try seen.getOrPut(id);
        if (!entry.found_existing) try result.append(context.allocator, id);
    }
    if (result.items.len > 100) {
        std.debug.print("--project accepts at most 100 board ids; pass only the boards this agent needs\n", .{});
        return error.InvalidOptions;
    }
    return result.toOwnedSlice(context.allocator);
}

fn optionalText(context: *const Context, name: []const u8, message: []const u8) ![]const u8 {
    const raw = context.args.get(name) orelse return "";
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (trimmed.len == 0) {
        std.debug.print("{s}\n", .{message});
        return error.InvalidOptions;
    }
    return trimmed;
}

fn optionalProfile(context: *const Context) ![]const u8 {
    const raw = context.args.get("profile") orelse return "";
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    if (trimmed.len == 0 or trimmed.len > 60) {
        std.debug.print("--profile must contain 1 to 60 printable characters; pass --profile \"work\"\n", .{});
        return error.InvalidOptions;
    }
    for (trimmed) |byte| {
        if (!std.ascii.isPrint(byte)) {
            std.debug.print("--profile must contain 1 to 60 printable characters; pass --profile \"work\"\n", .{});
            return error.InvalidOptions;
        }
    }
    return trimmed;
}

fn effectiveBaseUrl(context: *const Context) !?[]const u8 {
    const raw = context.args.get("base-url") orelse return null;
    const trimmed = std.mem.trim(u8, raw, " \t\r\n");
    const normalized = std.mem.trimRight(u8, trimmed, "/");
    if (!validBaseUrl(normalized)) {
        std.debug.print("--base-url must be an http or https URL; pass --base-url https://api.hypertask.ai/api\n", .{});
        return error.InvalidOptions;
    }
    if (context.args.get("api-url")) |api_raw| {
        const api = std.mem.trimRight(u8, std.mem.trim(u8, api_raw, " \t\r\n"), "/");
        if (!std.mem.eql(u8, normalized, api)) {
            std.debug.print("--base-url and --api-url disagree; pass only one\n", .{});
            return error.InvalidOptions;
        }
    }
    return normalized;
}

fn validBaseUrl(value: []const u8) bool {
    if (value.len == 0) return false;
    for (value) |byte| if (byte <= ' ' or byte == 0x7f) return false;
    const uri = std.Uri.parse(value) catch return false;
    var host_buffer: [std.Uri.host_name_max]u8 = undefined;
    const host = uri.getHost(&host_buffer) catch return false;
    return host.len != 0 and (std.ascii.eqlIgnoreCase(uri.scheme, "http") or std.ascii.eqlIgnoreCase(uri.scheme, "https"));
}

fn parseCreateResult(allocator: std.mem.Allocator, body: []const u8, requested_name: []const u8) !CreateResult {
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, body, .{}) catch return error.InvalidResponse;
    defer parsed.deinit();
    const agent = json.objectField(parsed.value, "agent") orelse {
        std.debug.print("the server did not return the new agent. Run: hypertask agents list\n", .{});
        return error.InvalidResponse;
    };
    const id = json.stringField(agent, "id") orelse {
        std.debug.print("the server returned no agent id. Run: hypertask agents list\n", .{});
        return error.InvalidResponse;
    };
    if (id.len == 0) {
        std.debug.print("the server returned no agent id. Run: hypertask agents list\n", .{});
        return error.InvalidResponse;
    }
    const token = json.stringField(parsed.value, "token") orelse blk: {
        const nested = json.stringField(agent, "token") orelse {
            std.debug.print("the server created agent {s} but returned no bearer token. Run: hypertask agents rotate-token --id {s} --management-key <htmk_...>\n", .{ id, id });
            return error.InvalidResponse;
        };
        break :blk nested;
    };
    if (token.len == 0) {
        std.debug.print("the server created agent {s} but returned no bearer token. Run: hypertask agents rotate-token --id {s} --management-key <htmk_...>\n", .{ id, id });
        return error.InvalidResponse;
    }
    const name = json.stringField(agent, "display_name") orelse json.stringField(agent, "displayName") orelse requested_name;
    const owned_id = try allocator.dupe(u8, id);
    errdefer allocator.free(owned_id);
    const owned_name = try allocator.dupe(u8, name);
    errdefer allocator.free(owned_name);
    return .{
        .id = owned_id,
        .name = owned_name,
        .token = try allocator.dupe(u8, token),
    };
}

fn printSummary(
    context: *const Context,
    body: []const u8,
    created: CreateResult,
    mission: []const u8,
    profile: []const u8,
    print_token: bool,
) !void {
    const parsed = std.json.parseFromSlice(std.json.Value, context.allocator, body, .{}) catch {
        std.debug.print("agent {s} was created and its token was saved, but the sign-in check returned an unexpected response. Run: hypertask status\n", .{created.id});
        return error.InvalidResponse;
    };
    defer parsed.deinit();
    const agent = json.objectField(parsed.value, "agent");
    const hello_id = if (agent) |value| json.stringField(value, "id") else null;
    if (hello_id == null) {
        std.debug.print("agent {s} was created and its token was saved, but the sign-in check returned an unexpected response. Run: hypertask status\n", .{created.id});
        return error.InvalidResponse;
    }
    if (!std.mem.eql(u8, hello_id.?, created.id)) {
        std.debug.print("setup could not verify agent {s}: the server answered for agent {s}. Run: hypertask agents rotate-token --id {s} --management-key <htmk_...>\n", .{ created.id, hello_id.?, created.id });
        return error.InvalidResponse;
    }
    const hello_name = if (agent) |value| json.stringField(value, "displayName") orelse json.stringField(value, "display_name") orelse created.name else created.name;
    const user = json.objectField(parsed.value, "user");
    const owner_name = if (user) |value| json.stringField(value, "displayName") orelse json.stringField(value, "email") else null;
    const owner_email = if (user) |value| json.stringField(value, "email") else null;
    const boards = json.arrayField(parsed.value, "boards") orelse &[_]std.json.Value{};
    const boards_total = json.integerField(parsed.value, "boardsTotal", true) orelse @as(i64, @intCast(boards.len));

    if (context.json) {
        var object = try json.Object.init(context.allocator);
        defer object.deinit();
        try object.boolean("success", true);
        try object.boolean("ready", true);
        try object.boolean("verified", true);
        try object.string("name", hello_name);
        try object.string("id", created.id);
        var agent_object = try json.Object.init(context.allocator);
        defer agent_object.deinit();
        try agent_object.string("id", created.id);
        try agent_object.string("name", hello_name);
        try agent_object.string("displayName", hello_name);
        try object.raw("agent", try agent_object.finish());
        if (owner_name) |value| {
            var owner = try json.Object.init(context.allocator);
            defer owner.deinit();
            try owner.string("displayName", value);
            if (owner_email) |email| try owner.string("email", email);
            try object.raw("owner", try owner.finish());
        }
        try object.string("configPath", "~/.hypertask/config.json");
        try object.string("apiUrl", context.cfg.api_url);
        try object.boolean("saved", true);
        if (mission.len != 0) try object.string("mission", mission);
        if (profile.len != 0) try object.string("profile", profile);
        try boardsJson(&object, context.allocator, boards);
        try object.integer("boardsTotal", boards_total);
        if (print_token) try object.string("token", created.token);
        try context.print(try object.finish());
        return;
    }

    var text: std.Io.Writer.Allocating = .init(context.allocator);
    defer text.deinit();
    const writer = &text.writer;
    try writer.print("Agent ready: {s} ({s})\n", .{ hello_name, created.id });
    if (profile.len != 0) try writer.print("Profile: {s}\n", .{profile});
    if (mission.len != 0) try writer.print("Mission: {s}\n", .{mission});
    if (owner_name) |value| {
        if (owner_email) |email| {
            try writer.print("Owner: {s} ({s})\n", .{ value, email });
        } else try writer.print("Owner: {s}\n", .{value});
    }
    try writer.writeAll("Boards: ");
    var wrote_board = false;
    for (boards) |board| {
        const id = json.integerField(board, "id", true) orelse continue;
        const title = json.stringField(board, "title") orelse json.stringField(board, "name") orelse "";
        if (wrote_board) try writer.writeAll(", ");
        wrote_board = true;
        if (title.len != 0) {
            try writer.print("{d} {s}", .{ id, title });
        } else try writer.print("{d}", .{id});
    }
    if (!wrote_board) try writer.writeAll("none");
    try writer.writeByte('\n');
    try writer.print("Saved to ~/.hypertask/config.json for {s}\n", .{context.cfg.api_url});
    if (print_token) try writer.print("Token: {s}\n", .{created.token});
    try output.print(text.written());
}

fn boardsJson(object: *json.Object, allocator: std.mem.Allocator, boards: []const std.json.Value) !void {
    var buffer: std.Io.Writer.Allocating = .init(allocator);
    defer buffer.deinit();
    try buffer.writer.writeByte('[');
    var first = true;
    for (boards) |board| {
        const id = json.integerField(board, "id", true) orelse continue;
        const title = json.stringField(board, "title") orelse json.stringField(board, "name") orelse "";
        const url = json.stringField(board, "boardUrl") orelse json.stringField(board, "url");
        if (!first) try buffer.writer.writeByte(',');
        first = false;
        var item = try json.Object.init(allocator);
        defer item.deinit();
        try item.integer("id", id);
        try item.string("title", title);
        if (url) |value| try item.string("url", value);
        try buffer.writer.writeAll(try item.finish());
    }
    try buffer.writer.writeByte(']');
    try object.raw("boards", buffer.written());
}
