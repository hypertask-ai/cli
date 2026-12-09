const std = @import("std");
const common = @import("../command_context.zig");
const Context = common.Context;
const json = @import("../json_util.zig");
const resolve = @import("../resolve.zig");
const query = @import("../query.zig");
const output = @import("../output.zig");
const improve_command = @import("../improve_command.zig");

pub fn run(context: *const Context, subcommand: []const u8) !void {
    if (std.mem.eql(u8, subcommand, "improve")) return improve(context);
    if (std.mem.eql(u8, subcommand, "write")) return write(context);
    return error.UnknownCommand;
}

fn improve(context: *const Context) !void {
    const text = context.args.positionalAt(2) orelse try std.fs.File.stdin().readToEndAlloc(context.allocator, 2 * 1024 * 1024);
    var project: i64 = undefined;
    if (context.args.get("task")) |ticket| {
        project = (try resolve.task(context, ticket)).project_id;
    } else project = try common.positiveInt(try context.args.require("project"), "project");
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("project_id", project);
    try body.string("text", text);
    try body.string("command", try improve_command.parse(context.allocator, context.args.get("command") orelse "improve-readability"));
    try context.call(.POST, "/mcp/ai/improve", try body.finish());
}

fn write(context: *const Context) !void {
    const prompt = try context.args.requirePositional(2, "prompt");
    if (context.args.has("create")) return createFromPrompt(context, prompt);
    var task_ids: []const []const u8 = &.{};
    var one_task_id: [1][]const u8 = undefined;
    var task_id: ?i64 = null;
    var task_title: []const u8 = "";
    var task_description: []const u8 = "";
    var project: i64 = undefined;
    if (context.args.get("task")) |ticket| {
        var path = try query.Builder.init(context.allocator, "/mcp/tasks");
        defer path.deinit();
        try resolve.addTaskIdentifierQueryForProject(&path, context.allocator, ticket, context.args.get("project"));
        var task_response = try context.fetch(.GET, path.path(), null);
        defer task_response.deinit();
        const task_document = try std.json.parseFromSlice(std.json.Value, context.allocator, task_response.body, .{});
        defer task_document.deinit();
        const rows = task_document.value.object.get("tasks") orelse return error.InvalidResponse;
        if (rows.array.items.len != 1) return error.TaskNotFound;
        const task_value = rows.array.items[0];
        task_id = json.integerField(task_value, "id", false) orelse return error.InvalidResponse;
        project = json.integerField(task_value, "projectId", false) orelse return error.InvalidResponse;
        if (task_value.object.get("title")) |value| {
            if (value == .string) task_title = try context.allocator.dupe(u8, value.string);
        }
        if (task_value.object.get("description")) |value| {
            if (value == .string) task_description = try context.allocator.dupe(u8, value.string);
        }
        one_task_id[0] = try std.fmt.allocPrint(context.allocator, "{d}", .{task_id.?});
        task_ids = &one_task_id;
    } else project = try common.positiveInt(try context.args.require("project"), "project");
    if (context.args.has("apply") and task_id == null) return error.MissingTask;
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("project_id", project);
    try body.string("prompt", prompt);
    const requested_mode = try writerMode(context.args.get("mode") orelse "task-writer");
    try body.string("mode", requested_mode);
    try body.integers("task_ids", task_ids);
    try body.string("task_title", task_title);
    try body.string("task_description", task_description);
    try body.string("custom_instructions", context.args.get("instructions") orelse "");
    if (!context.args.has("apply")) return context.call(.POST, "/mcp/ai/task-writer", try body.finish());
    var generated = try context.fetch(.POST, "/mcp/ai/task-writer", try body.finish());
    defer generated.deinit();

    if (!generated.isSuccess()) return output.finish(&generated);
    const document = try std.json.parseFromSlice(std.json.Value, context.allocator, generated.body, .{});
    defer document.deinit();
    const produced_mode = json.stringField(document.value, "mode") orelse return error.InvalidResponse;
    if (!std.mem.eql(u8, produced_mode, requested_mode)) return error.ModeMismatch;
    var apply_body = try json.Object.init(context.allocator);
    defer apply_body.deinit();
    try apply_body.integer("task_id", task_id.?);
    const html = json.stringField(document.value, "html") orelse "";
    const apply_path = if (std.mem.eql(u8, produced_mode, "write_with_ai")) "/mcp/comments" else "/mcp/tasks/update";
    if (std.mem.eql(u8, produced_mode, "write_with_ai")) {
        try apply_body.string("text", html);
    } else {
        if (html.len != 0) try apply_body.string("description", html);
        if (json.stringField(document.value, "title")) |value| try apply_body.string("title", value);
        if (json.integerField(document.value, "priority", false)) |value| try apply_body.integer("priority", value);
        if (json.integerField(document.value, "estimate", false)) |value| try apply_body.integer("estimate", value);
    }
    var applied = try context.fetch(.POST, apply_path, try apply_body.finish());
    defer applied.deinit();

    if (!applied.isSuccess()) return output.finish(&applied);
    try context.print(try json.mergeRawField(context.allocator, generated.body, "applied", "true"));
}

/// One forgiving call: the board context and the rough note go up together and
/// the server writes the ticket, so no `--task` and no second call are needed.
fn createFromPrompt(context: *const Context, prompt: []const u8) !void {
    if (context.args.get("task") != null or context.args.has("apply")) {
        std.debug.print("Error: ai write --create files a new ticket; drop --task and --apply\n", .{});
        return error.InvalidOptions;
    }
    const project = try common.positiveInt(try context.args.require("project"), "project");
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("project_id", project);
    try body.boolean("compose", true);
    try body.string("prompt", prompt);
    try body.string("custom_instructions", context.args.get("instructions") orelse "");
    try context.call(.POST, "/mcp/tasks/create", try body.finish());
}

fn writerMode(value: []const u8) error{InvalidOptions}![]const u8 {
    if (std.mem.eql(u8, value, "task-writer")) return "task_writer";
    if (std.mem.eql(u8, value, "write-with-ai")) return "write_with_ai";
    std.debug.print("invalid mode: {s}\nvalid modes: task-writer, write-with-ai\n", .{value});
    return error.InvalidOptions;
}
