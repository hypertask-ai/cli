const std = @import("std");
const common = @import("../command_context.zig");
const Context = common.Context;
const json = @import("../json_util.zig");
const query = @import("../query.zig");
const list_query = @import("../list_query.zig");
const resolve = @import("../resolve.zig");
const attachments = @import("../attachments.zig");
const http = @import("../http.zig");
const output = @import("../output.zig");
const rich_text = @import("../rich_text.zig");

pub fn run(context: *const Context, subcommand: []const u8) !void {
    if (std.mem.eql(u8, subcommand, "list")) return list(context);
    if (std.mem.eql(u8, subcommand, "next")) return next(context);
    if (std.mem.eql(u8, subcommand, "get") or std.mem.eql(u8, subcommand, "show") or std.mem.eql(u8, subcommand, "view")) return get(context);
    if (std.mem.eql(u8, subcommand, "agent-log")) return agentLog(context);
    if (std.mem.eql(u8, subcommand, "description-history")) return descriptionHistory(context);
    if (std.mem.eql(u8, subcommand, "description-restore")) return descriptionRestore(context);
    if (std.mem.eql(u8, subcommand, "context")) return taskContext(context);
    if (std.mem.eql(u8, subcommand, "tree")) return tree(context);
    if (std.mem.eql(u8, subcommand, "link")) return relationMutation(context, true);
    if (std.mem.eql(u8, subcommand, "unlink")) return relationMutation(context, false);
    if (std.mem.eql(u8, subcommand, "relations")) return relations(context);
    if (std.mem.eql(u8, subcommand, "related")) return related(context);
    if (std.mem.eql(u8, subcommand, "create")) return create(context);
    if (std.mem.eql(u8, subcommand, "update")) return update(context);
    if (std.mem.eql(u8, subcommand, "assign")) return assign(context, "assign");
    if (std.mem.eql(u8, subcommand, "unassign")) return assign(context, "unassign");
    if (std.mem.eql(u8, subcommand, "waiting-on")) return waitingOn(context);
    if (std.mem.eql(u8, subcommand, "blocker-comment")) return blockerComment(context);
    if (std.mem.eql(u8, subcommand, "move-to-inbox")) return moveToInbox(context);
    if (std.mem.eql(u8, subcommand, "move")) return move(context);
    if (std.mem.eql(u8, subcommand, "move-board") or std.mem.eql(u8, subcommand, "move-project")) return moveBoard(context);
    if (std.mem.eql(u8, subcommand, "search")) return search(context, 2);
    return error.UnknownCommand;
}

pub fn globalSearch(context: *const Context) !void {
    try search(context, 1);
}

fn list(context: *const Context) !void {
    if (context.args.get("search") != null) return searchValue(context, context.args.get("search").?);
    var path = try query.Builder.init(context.allocator, "/mcp/tasks");
    defer path.deinit();
    const mappings = [_][2][]const u8{
        .{ "project", "project_id" }, .{ "created-by", "created_by" },
        .{ "sort-by", "sort_by" },    .{ "sort-order", "sort_order" },
        .{ "status", "status" },
    };
    for (mappings) |mapping| if (context.args.get(mapping[0])) |value| try path.add(mapping[1], value);
    for (try common.optionList(context, "assigned-to")) |value| try path.add("assigned_to", value);
    for (try common.optionList(context, "assignee")) |value| try path.add("assigned_to", value);
    if (context.args.get("section")) |value| {
        if (context.args.get("project") == null) return error.MissingOption;
        try path.add("section", value);
    }
    for (try common.optionList(context, "priority")) |value| {
        const normalized = if (value.len == 1 and value[0] >= '0' and value[0] <= '4') value else switch (try priority(value)) {
            0 => "0",
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "4",
            else => unreachable,
        };
        try path.add("priority", normalized);
    }
    const from_labels = try common.optionList(context, "labels");
    const label_inputs = if (from_labels.len != 0) from_labels else try common.optionList(context, "label");
    const project_id = if (context.args.get("project")) |value| try common.positiveInt(value, "project") else null;
    const label_ids = try resolveLabelIds(context, label_inputs, project_id, false);
    for (label_ids) |value| try path.add("labels", value);
    if (context.args.has("has-due-date")) try path.add("has_due_date", "true");
    const all_updated = context.args.get("limit") == null and context.args.get("cursor") == null and context.args.get("offset") == null and try hasFilter(context, "updated_since");
    if (context.args.get("limit") == null) try path.add("limit", if (all_updated) "100" else "10");
    try path.add("offset", context.args.get("offset") orelse "0");
    try list_query.addListQuery(&path, context.args, context.allocator, true);
    if (all_updated) {
        const include_archive = context.args.get("status") == null and !try hasFilter(context, "status");
        return listAllPages(context, path.path(), include_archive);
    }
    var response = try context.fetch(.GET, path.path(), null);
    defer response.deinit();
    if (response.isSuccess() and !try std.json.validate(context.allocator, response.body)) {
        return error.InvalidResponse;
    }
    try context.finish(&response);
}

fn hasFilter(context: *const Context, name: []const u8) !bool {
    const filters = try context.args.getAll(context.allocator, "filter");
    defer context.allocator.free(filters);
    for (filters) |value| {
        const separator = std.mem.indexOfScalar(u8, value, '=') orelse continue;
        if (std.mem.eql(u8, value[0..separator], name)) return true;
    }
    return false;
}

fn listAllPages(context: *const Context, base_path: []const u8, include_archive: bool) !void {
    var arena = std.heap.ArenaAllocator.init(context.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var tasks = std.json.Array.init(allocator);
    var result: ?std.json.Value = null;
    var total: i64 = 0;
    var cursor: ?[]u8 = null;
    defer if (cursor) |value| context.allocator.free(value);

    const status_count: usize = if (include_archive) 2 else 1;
    for (0..status_count) |status_index| {
        if (cursor) |value| context.allocator.free(value);
        cursor = null;
        var first_page = true;
        while (true) {
            var path = try query.Builder.init(context.allocator, base_path);
            defer path.deinit();
            path.has_query = true;
            if (status_index == 1) try path.add("status", "Archive");
            if (cursor) |value| try path.add("cursor", value);
            var response = try context.fetch(.GET, path.path(), null);
            defer response.deinit();
            const page = try std.json.parseFromSliceLeaky(std.json.Value, allocator, response.body, .{ .allocate = .alloc_always });
            if (page != .object) return error.InvalidResponse;
            const page_tasks = page.object.get("tasks") orelse return error.InvalidResponse;
            if (page_tasks != .array) return error.InvalidResponse;
            try tasks.appendSlice(page_tasks.array.items);
            if (result == null) result = page;
            if (first_page) {
                const page_total = page.object.get("total") orelse return error.InvalidResponse;
                if (page_total != .integer) return error.InvalidResponse;
                total += page_total.integer;
                first_page = false;
            }

            const next_value = page.object.get("nextCursor") orelse break;
            if (next_value == .null) break;
            if (next_value != .string or next_value.string.len == 0) return error.InvalidResponse;
            if (cursor) |value| if (std.mem.eql(u8, value, next_value.string)) return error.InvalidResponse;
            const next_cursor = try context.allocator.dupe(u8, next_value.string);
            if (cursor) |value| context.allocator.free(value);
            cursor = next_cursor;
        }
    }

    if (context.args.get("sort") == null and context.args.get("sort-by") == null) {
        std.mem.sort(std.json.Value, tasks.items, {}, updatedTaskBefore);
    }
    var combined = result orelse return error.InvalidResponse;
    try combined.object.put("tasks", .{ .array = tasks });
    try combined.object.put("total", .{ .integer = total });
    try combined.object.put("limit", .{ .integer = @intCast(tasks.items.len) });
    try combined.object.put("offset", .{ .integer = 0 });
    try combined.object.put("nextCursor", .null);
    const body = try std.json.Stringify.valueAlloc(context.allocator, combined, .{});
    defer context.allocator.free(body);
    try context.print(body);
}

fn updatedTaskBefore(_: void, left: std.json.Value, right: std.json.Value) bool {
    const left_updated = if (left == .object and left.object.get("updatedAt") != null and left.object.get("updatedAt").? == .string)
        left.object.get("updatedAt").?.string
    else
        "";
    const right_updated = if (right == .object and right.object.get("updatedAt") != null and right.object.get("updatedAt").? == .string)
        right.object.get("updatedAt").?.string
    else
        "";
    const order = std.mem.order(u8, left_updated, right_updated);
    if (order != .eq) return order == .gt;
    const left_id = if (left == .object and left.object.get("id") != null and left.object.get("id").? == .integer) left.object.get("id").?.integer else 0;
    const right_id = if (right == .object and right.object.get("id") != null and right.object.get("id").? == .integer) right.object.get("id").?.integer else 0;
    return left_id < right_id;
}

fn next(context: *const Context) !void {
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/next");
    defer path.deinit();
    try path.add("project_id", try context.args.require("project"));
    if (context.args.get("label")) |value| try path.add("labels", value);
    try context.call(.GET, path.path(), null);
}

fn get(context: *const Context) !void {
    const identifier = try resolve.identifierArgument(context, 2);
    var path = try query.Builder.init(context.allocator, "/mcp/tasks");
    defer path.deinit();
    try addIdentifierQuery(&path, context, identifier);
    if (context.args.get("fields")) |fields| try path.add("fields", fields);
    // A bare number without --project is an internal id on any board (HTPR-8423),
    // so name the ticket and board this read landed on, or the flags that reach
    // the ticket number it probably was (HTPR-8288).
    const bare_number = resolve.isNumeric(identifier) and resolve.internalId(identifier) == null and context.args.get("project") == null;
    var response = context.fetch(.GET, path.path(), null) catch |err| {
        if (bare_number and (err == error.ApiNotFound or err == error.TaskNotFound))
            std.debug.print("{s}\n", .{try resolve.bareTaskIdMissNote(context.allocator, identifier)});
        return err;
    };
    defer response.deinit();
    if (bare_number) {
        if (try resolve.bareTaskIdNoteFromResponse(context.allocator, identifier, response.body)) |note|
            std.debug.print("{s}\n", .{note})
        else if (try resolve.bareTaskIdMissFromResponse(context.allocator, identifier, response.body)) |note|
            std.debug.print("{s}\n", .{note});
    }
    try context.finish(&response);
}

fn agentLog(context: *const Context) !void {
    const identifier = try context.args.requirePositional(2, "ticket-or-task-id");
    const limit_text = context.args.get("limit") orelse "20";
    for (limit_text) |byte| if (!std.ascii.isDigit(byte)) {
        return output.invalidOptions("--limit must be an integer between 1 and 100");
    };
    const limit = try common.positiveInt(limit_text, "limit");
    if (limit > 100) return output.invalidOptions("--limit must be an integer between 1 and 100");

    var path = try query.Builder.init(context.allocator, "/mcp/tasks/");
    defer path.deinit();
    if (context.args.get("project") != null) {
        // A bare board number without a project answers for the caller's default
        // board, so resolve it inside the named project and address the task id.
        const found = try resolve.task(context, identifier);
        const id_text = try std.fmt.allocPrint(context.allocator, "{d}", .{found.id});
        defer context.allocator.free(id_text);
        try path.buffer.appendSlice(context.allocator, id_text);
    } else {
        try query.encode(&path.buffer, context.allocator, identifier);
    }
    try path.buffer.appendSlice(context.allocator, "/agent-activity");
    try path.addInt("limit", limit);
    if (context.args.get("agent")) |value| try path.add("agent_id", value);
    try context.call(.GET, path.path(), null);
}

fn descriptionHistory(context: *const Context) !void {
    const identifier = try context.args.requirePositional(2, "ticket-or-id");
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/description-versions");
    defer path.deinit();
    try addIdentifierQuery(&path, context, identifier);
    try context.call(.GET, path.path(), null);
}

fn descriptionRestore(context: *const Context) !void {
    var body = try identifierBody(context, try context.args.requirePositional(2, "ticket-or-id"), null);
    defer body.deinit();
    try body.integer("version_id", try common.positiveInt(try context.args.require("version"), "version"));
    try context.call(.POST, "/mcp/tasks/description-restore", try body.finish());
}

fn taskContext(context: *const Context) !void {
    return ticketContext(context, try context.args.requirePositional(2, "ticket-or-id"));
}

pub fn ticketContext(context: *const Context, identifier: []const u8) !void {
    const found = try resolve.task(context, identifier);
    if (context.args.get("project")) |project| if (try common.positiveInt(project, "project") != found.project_id) return error.InvalidProject;
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/context");
    defer path.deinit();
    try path.addInt("task_id", found.id);
    try path.addInt("project_id", found.project_id);
    if (context.args.has("summary")) try path.add("summary", "true");
    try context.call(.GET, path.path(), null);
}

fn tree(context: *const Context) !void {
    if (context.args.get("ticket") == null and context.args.get("task-id") == null) return error.MissingOption;
    if (context.args.get("ticket") != null and context.args.get("task-id") != null) return error.InvalidOptions;
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/tree");
    defer path.deinit();
    if (context.args.get("ticket")) |value| try path.add("ticket_number", try resolve.normalizedTicket(context.allocator, value));
    if (context.args.get("task-id")) |value| try path.add("task_id", value);
    if (context.args.get("depth")) |value| try path.add("depth", value);
    try context.call(.GET, path.path(), null);
}

fn relationMutation(context: *const Context, link: bool) !void {
    const source = try resolve.task(context, try context.args.requirePositional(2, "source"));
    const target = try resolve.task(context, try context.args.requirePositional(3, "target"));
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("source_task_id", source.id);
    try body.integer("target_task_id", target.id);
    if (link) {
        if (context.args.get("type")) |value| try body.string("relation_type", value) else try body.nullValue("relation_type");
    }
    try context.call(if (link) .POST else .DELETE, "/mcp/tasks/relations", try body.finish());
}

fn relations(context: *const Context) !void {
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/relations");
    defer path.deinit();
    try addIdentifierQuery(&path, context, try context.args.requirePositional(2, "ticket-or-id"));
    try context.call(.GET, path.path(), null);
}

fn related(context: *const Context) !void {
    const found = try resolve.task(context, try context.args.requirePositional(2, "ticket-or-id"));
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/related");
    defer path.deinit();
    try path.addInt("task_id", found.id);
    try context.call(.GET, path.path(), null);
}

fn applyCommonFields(context: *const Context, body: *json.Object, project_id: ?i64, ticket: ?[]const u8, resolved_task: *?resolve.Task) !?i64 {
    var changed_section: ?i64 = null;
    if (try descriptionValue(context)) |value| {
        try body.string("description", value);
        if (context.args.has("markdown")) try body.string("content_type", "markdown");
    }
    // Preserve create/update field order, including due_date before priority only on update.
    if (ticket != null) {
        if (context.args.get("pull-request")) |value| try body.string("pull_request_url", value);
        if (context.args.has("clear-due")) try body.nullValue("due_date") else if (context.args.get("due")) |value| try body.string("due_date", value);
        if (context.args.get("status")) |value| try body.string("status", value);
    }
    if (context.args.get("priority")) |value| try body.integer("priority", try priority(value));
    if (context.args.get("estimate")) |value| try body.integer("estimate", try common.int(value, "estimate"));
    if (ticket == null) {
        if (context.args.get("due")) |value| try body.string("due_date", value);
    }
    if (context.args.get("section")) |value| {
        const project = project_id orelse blk: {
            if (resolved_task.* == null) resolved_task.* = try resolve.task(context, ticket.?);
            break :blk if (context.args.get("project")) |project_value| try common.positiveInt(project_value, "project") else resolved_task.*.?.project_id;
        };
        const section_id = try resolve.sectionId(context, project, value);
        changed_section = section_id;
        try body.integer(if (ticket == null) "section_id" else "sectionId", section_id);
    }
    if (ticket != null and context.args.has("clear-parent")) try body.nullValue("parent_task_id") else if (context.args.get("parent-task")) |value| try body.integer("parent_task_id", (try resolve.task(context, value)).id);
    return changed_section;
}

fn create(context: *const Context) !void {
    // Refuse before description notices or preparatory lookups.
    try @import("../helper_guard.zig").check(context.allocator, .POST, "/mcp/tasks/create");
    const project = try common.positiveInt(try context.args.require("project"), "project");
    const compose = context.args.has("compose");
    if (!compose and (context.args.get("prompt") != null or context.args.get("instructions") != null)) {
        std.debug.print("Error: --prompt and --instructions need --compose\n", .{});
        return error.InvalidOptions;
    }
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("project_id", project);
    if (context.args.get("title")) |title| {
        try body.string("title", title);
    } else if (!compose) {
        _ = try context.args.require("title");
    } else if (!hasComposeSource(context)) {
        // Compose still needs words to write from, or the ticket has no content.
        std.debug.print("Error: --compose needs --title, --prompt or --description\n", .{});
        return error.MissingArgument;
    }
    if (compose) {
        try body.boolean("compose", true);
        if (context.args.get("prompt")) |prompt| try body.string("prompt", prompt);
        if (context.args.get("instructions")) |instructions| try body.string("custom_instructions", instructions);
    }
    var resolved_task: ?resolve.Task = null;
    _ = try applyCommonFields(context, &body, project, null, &resolved_task);
    const labels = try resolveLabelIds(context, try common.optionList(context, "labels"), project, true);
    if (labels.len != 0) try body.identifiers("labels", labels);
    const assignees = try common.optionList(context, "assignee");
    try validateAssigneeIds(assignees);
    if (assignees.len != 0) try body.integers("assignee", assignees);
    const attach_inputs = try common.optionList(context, "attach");
    var response = try context.fetchRaw(.POST, "/mcp/tasks/create", try body.finish());
    defer response.deinit();
    if (resolve.projectAccessDeniedResponse(context.allocator, response.status, response.body)) return resolve.projectAccessDenied(project);
    const linked_body = try taskMutationBody(context, &response);
    if (attach_inputs.len == 0) return context.print(linked_body);
    const ticket = try responseTicket(context, response.body);
    const uploaded = try attachments.upload(context, ticket, null, attach_inputs);
    try context.print(try json.mergeRawField(context.allocator, linked_body, "attachments_uploaded", uploaded));
}

fn update(context: *const Context) !void {
    try @import("../helper_guard.zig").check(context.allocator, .POST, "/mcp/tasks/update");
    const ticket = try context.args.requirePositional(2, "ticket-or-task-id");
    var resolved_task: ?resolve.Task = null;
    var body = try identifierBody(context, ticket, &resolved_task);
    defer body.deinit();
    if (context.args.get("title")) |value| try body.string("title", value);
    const section_id = try applyCommonFields(context, &body, null, ticket, &resolved_task);
    const label_inputs = try common.optionList(context, "labels");
    const add_label_inputs = try collectLabelOptions(context, &.{ "add-labels", "add-label" });
    const remove_label_inputs = try collectLabelOptions(context, &.{ "remove-labels", "remove-label" });
    const clear_labels = context.args.has("clear-labels") or (context.args.has("labels") and label_inputs.len == 0);
    if (clear_labels and label_inputs.len != 0) return error.InvalidOptions;
    if ((context.args.has("labels") or clear_labels) and (context.args.has("add-labels") or context.args.has("add-label") or context.args.has("remove-labels") or context.args.has("remove-label"))) return error.InvalidOptions;
    if (clear_labels) {
        try body.identifiers("labels", &.{});
    } else if (label_inputs.len != 0 or add_label_inputs.len != 0 or remove_label_inputs.len != 0) {
        if (resolved_task == null) resolved_task = try resolve.task(context, ticket);
        const task_row = resolved_task.?;
        if (label_inputs.len != 0) {
            const labels = try resolveLabelIds(context, label_inputs, task_row.project_id, true);
            try body.identifiers("labels", labels);
        }
        if (add_label_inputs.len != 0) {
            const labels = try resolveLabelIds(context, add_label_inputs, task_row.project_id, true);
            try body.identifiers("add_labels", labels);
        }
        if (remove_label_inputs.len != 0) {
            const labels = try resolveLabelIds(context, remove_label_inputs, task_row.project_id, true);
            try body.identifiers("remove_labels", labels);
        }
    }
    const assignees = try common.optionList(context, "assignee");
    var user_assignees: std.ArrayListUnmanaged(i64) = .{};
    defer user_assignees.deinit(context.allocator);
    var agent_assignees: std.ArrayListUnmanaged([]const u8) = .{};
    defer agent_assignees.deinit(context.allocator);
    for (assignees) |value| {
        const target = try resolveBoardAssigneeTarget(context, ticket, &resolved_task, value);
        switch (target) {
            .user_id => |id| try user_assignees.append(context.allocator, id),
            .agent_id => |id| try agent_assignees.append(context.allocator, id),
        }
    }
    const clear_assignees = context.args.has("clear-assignees") or (context.args.has("assignee") and assignees.len == 0);
    if (clear_assignees) {
        // `assignee: []` on /mcp/tasks/update only drops human rows. Reuse the
        // existing unassign path so agent-linked rows (the usual id-6 chip) go too.
        try clearTaskAssignees(context, ticket);
    } else if (user_assignees.items.len != 0) {
        var as_strings: std.ArrayListUnmanaged([]const u8) = .{};
        defer as_strings.deinit(context.allocator);
        for (user_assignees.items) |id| {
            try as_strings.append(context.allocator, try std.fmt.allocPrint(context.allocator, "{d}", .{id}));
        }
        try body.integers("assignee", as_strings.items);
    }
    const attach_inputs = try common.optionList(context, "attach");
    const assign_agents_only = agent_assignees.items.len != 0 and user_assignees.items.len == 0 and
        !hasFieldUpdateOptions(context) and attach_inputs.len == 0 and !clear_assignees;
    if (assign_agents_only) {
        var arena = std.heap.ArenaAllocator.init(context.allocator);
        defer arena.deinit();
        for (agent_assignees.items) |agent_id| {
            try postAssigneeAssign(context, arena.allocator(), ticket, .{ .agent_id = agent_id });
        }
        var path = try query.Builder.init(context.allocator, "/mcp/tasks");
        defer path.deinit();
        try addIdentifierQuery(&path, context, ticket);
        var response = try context.fetch(.GET, path.path(), null);
        defer response.deinit();
        if (!response.isSuccess()) {
            try context.finish(&response);
            return;
        }
        return context.print(response.body);
    }
    const post_update = hasFieldUpdateOptions(context) or
        (context.args.has("assignee") and (user_assignees.items.len != 0 or agent_assignees.items.len != 0));
    var response = if (post_update)
        try fetchTaskUpdate(context, ticket, try body.finish())
    else blk: {
        var path = try query.Builder.init(context.allocator, "/mcp/tasks");
        defer path.deinit();
        try addIdentifierQuery(&path, context, ticket);
        break :blk try context.fetch(.GET, path.path(), null);
    };
    defer response.deinit();
    if (section_id) |expected| {
        if (!response.isSuccess() or output.responseReportsFailure(context.allocator, response.body)) {
            return failSectionWrite(context, &response);
        }
        const found = resolved_task orelse return error.InvalidResponse;
        try confirmSectionChange(context, found.id, expected);
    }
    if (!response.isSuccess()) {
        try context.finish(&response);
        return;
    }
    if (agent_assignees.items.len != 0) {
        var arena = std.heap.ArenaAllocator.init(context.allocator);
        defer arena.deinit();
        for (agent_assignees.items) |agent_id| {
            try postAssigneeAssign(context, arena.allocator(), ticket, .{ .agent_id = agent_id });
        }
    }
    const linked_body = try taskMutationBody(context, &response);
    if (attach_inputs.len == 0) return context.print(linked_body);
    const uploaded = try attachments.upload(context, ticket, null, attach_inputs);
    try context.print(try json.mergeRawField(context.allocator, linked_body, "attachments_uploaded", uploaded));
}

fn assign(context: *const Context, intent: []const u8) !void {
    const self_flag = context.args.has("self");
    const assignee = context.args.get("assignee");
    const agent = context.args.get("agent");
    if (self_flag and assignee != null) return output.invalidOptions("Error: use either --self or --assignee, not both");
    if (agent != null and (self_flag or assignee != null)) return output.invalidOptions("Error: use one of --agent, --assignee or --self");
    if (!self_flag and assignee == null and agent == null) return output.invalidOptions("Error: provide --agent <name|id>, --assignee <id> or --self");
    if (context.args.has("all")) {
        if (!std.mem.eql(u8, intent, "unassign")) return output.invalidOptions("Error: --all is only valid for tasks unassign");
        if (context.args.positionalAt(2) != null) return output.invalidOptions("Error: --all cannot be combined with a ticket argument");
        if (context.args.get("project") == null) return output.invalidOptions("Error: --all requires --project <id>");
        return unassignAll(context);
    }
    const identifier = try context.args.requirePositional(2, "ticket-or-task-id");
    const self_request = self_flag or (agent != null and agentNamesSelf(agent.?));
    if (!self_request and std.mem.eql(u8, intent, "unassign") and assignee != null and resolve.isNumeric(assignee.?)) {
        return unassignById(context, identifier, assignee.?);
    }
    const target: ?[]const u8 = if (self_request) null else if (assignee) |value| value else try resolveAgentTarget(context, identifier, agent.?);
    var body = try identifierBody(context, identifier, null);
    defer body.deinit();
    if (self_request) {
        try body.boolean("assign_self", true);
    } else if (assignee != null and resolve.isNumeric(target.?)) {
        try body.integer("user_id", try common.positiveInt(target.?, "assignee"));
    } else {
        try body.string("agent_id", target.?);
    }
    try body.string("intent", intent);
    var response = try context.fetch(.POST, "/mcp/assignees/assign", try body.finish());
    defer response.deinit();
    if (!response.isSuccess()) return context.finish(&response);
    // HTPR-6311: an agent id request must be confirmed by that exact agent id
    // in the resulting assignees, so a wrong or stuck attachment cannot pass
    // silently (the response's top-level `agent` field is the calling session,
    // not the assignee, and must never be read as one).
    if (target != null and !resolve.isNumeric(target.?)) {
        var arena = std.heap.ArenaAllocator.init(context.allocator);
        defer arena.deinit();
        const present = agentInAssignees(arena.allocator(), response.body, target.?);
        if (std.mem.eql(u8, intent, "assign")) {
            if (present != true) return unconfirmedAgent(target.?);
        } else {
            if (present == true) return stuckAssigneeAgent(target.?);
        }
    }
    try context.print(response.body);
}

/// HTPR-8538: `--agent` takes the agent the caller names, which is usually its
/// own display name: an agent knows "Runner 3", not its uuid. `me` and `self`
/// are the calling session, the same request `--self` sends.
fn agentNamesSelf(value: []const u8) bool {
    return std.ascii.eqlIgnoreCase(value, "me") or std.ascii.eqlIgnoreCase(value, "self");
}

fn resolveAgentTarget(context: *const Context, identifier: []const u8, value: []const u8) ![]const u8 {
    if (resolve.isNumeric(value)) return output.invalidOptions("Error: --agent names an agent, not a person; use --assignee <id> for a person");
    if (isAgentId(value)) return value;
    const task = try resolve.task(context, identifier);
    return resolveAgentName(context, context.allocator, task.project_id, value);
}

fn isAgentId(value: []const u8) bool {
    if (value.len != 36) return false;
    for (value, 0..) |byte, index| {
        const dash = index == 8 or index == 13 or index == 18 or index == 23;
        if (dash) {
            if (byte != '-') return false;
        } else if (!std.ascii.isHex(byte)) return false;
    }
    return true;
}

/// One exact agent name on the ticket's own board resolves to its agent id. An
/// unknown, duplicated or person name is refused before any write, because the
/// assign route cannot tell the caller which one it meant.
fn resolveAgentName(context: *const Context, allocator: std.mem.Allocator, project_id: i64, name: []const u8) ![]const u8 {
    const path = try std.fmt.allocPrint(allocator, "/mcp/projects/{d}/members", .{project_id});
    var response = try context.fetch(.GET, path, null);
    defer response.deinit();
    if (!response.isSuccess()) {
        try context.finish(&response);
        return error.CommandFailed;
    }

    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, response.body, .{}) catch return error.InvalidResponse;
    if (document != .object) return error.InvalidResponse;
    const members = document.object.get("members") orelse return error.InvalidResponse;
    if (members != .array) return error.InvalidResponse;

    var matches: std.ArrayListUnmanaged([]const u8) = .{};
    var person: ?i64 = null;
    for (members.array.items) |row| {
        if (row != .object) continue;
        const display_name = row.object.get("displayName") orelse continue;
        if (display_name != .string or !std.ascii.eqlIgnoreCase(display_name.string, name)) continue;
        const id = row.object.get("id") orelse continue;
        switch (id) {
            .string => |agent_id| try matches.append(allocator, agent_id),
            .integer => |user_id| person = user_id,
            else => {},
        }
    }
    if (matches.items.len == 1) return matches.items[0];
    if (matches.items.len > 1) {
        var ids: std.ArrayListUnmanaged(u8) = .{};
        for (matches.items, 0..) |agent_id, index| {
            if (index != 0) try ids.appendSlice(allocator, ", ");
            try ids.appendSlice(allocator, agent_id);
        }
        return output.invalidOptions(try std.fmt.allocPrint(allocator, "Error: {d} agents on this board are named \"{s}\": {s}. Pass the agent id: --agent <id>", .{ matches.items.len, name, ids.items }));
    }
    if (person) |user_id| return output.invalidOptions(try std.fmt.allocPrint(allocator, "Error: \"{s}\" is a person on this board (user {d}); assign a person with --assignee {d}", .{ name, user_id, user_id }));
    return output.invalidOptions(try std.fmt.allocPrint(allocator, "Error: no agent named \"{s}\" on this board. `hypertask project members {d}` lists the agents and their ids", .{ name, project_id }));
}

fn unassignById(context: *const Context, identifier: []const u8, user_id_text: []const u8) !void {
    var arena = std.heap.ArenaAllocator.init(context.allocator);
    defer arena.deinit();
    const body = try unassignByIdCore(context, arena.allocator(), identifier, user_id_text);
    try context.print(body);
}

fn unassignByIdQuiet(context: *const Context, allocator: std.mem.Allocator, identifier: []const u8, user_id_text: []const u8) !void {
    _ = try unassignByIdCore(context, allocator, identifier, user_id_text);
}

/// HTPR-6311: `tasks get` shows every assignee row under its numeric user id,
/// but a user_id unassign only matches plain rows and silently no-ops on
/// agent-linked rows. Unassign each displayed row with the id that actually
/// identifies it: agent-linked rows via their agent id, plain rows via user_id.
fn unassignByIdCore(context: *const Context, allocator: std.mem.Allocator, identifier: []const u8, user_id_text: []const u8) ![]const u8 {
    const user_id = try common.positiveInt(user_id_text, "assignee");
    var list_path = try query.Builder.init(context.allocator, "/mcp/tasks");
    defer list_path.deinit();
    try addIdentifierQuery(&list_path, context, identifier);
    var list_response = try context.fetch(.GET, list_path.path(), null);
    defer list_response.deinit();
    if (!list_response.isSuccess()) return error.CommandFailed;

    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, list_response.body, .{}) catch return error.InvalidResponse;
    var agent_ids: std.ArrayListUnmanaged([]const u8) = .{};
    var has_plain = false;
    if (document == .object) {
        if (document.object.get("tasks")) |tasks_value| {
            if (tasks_value == .array and tasks_value.array.items.len > 0 and tasks_value.array.items[0] == .object) {
                if (tasks_value.array.items[0].object.get("assignees")) |assignees_value| {
                    if (assignees_value == .array) {
                        for (assignees_value.array.items) |row| {
                            if (row != .object) continue;
                            if (rowUserId(row)) |row_user| {
                                if (row_user != user_id) continue;
                                if (agentIdOfRow(row)) |agent_id| {
                                    try agent_ids.append(allocator, agent_id);
                                } else {
                                    has_plain = true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    var final_body: ?[]const u8 = null;
    for (agent_ids.items) |agent_id| {
        final_body = try postAssigneeMutation(context, allocator, identifier, .{ .agent_id = agent_id });
    }
    if (has_plain or agent_ids.items.len == 0) {
        // No displayed row matched (or a plain row matched): the plain call is
        // either the removal itself or the old idempotent no-op.
        final_body = try postAssigneeMutation(context, allocator, identifier, .{ .user_id = user_id });
    }
    const body = final_body orelse return error.CommandFailed;
    for (agent_ids.items) |agent_id| {
        if (agentInAssignees(allocator, body, agent_id) == true) return stuckAssigneeAgent(agent_id);
    }
    if (has_plain and userRowInAssignees(allocator, body, user_id) == true) {
        return stuckAssigneeUser(user_id);
    }
    return body;
}

fn postAssigneeMutationQuiet(
    context: *const Context,
    allocator: std.mem.Allocator,
    identifier: []const u8,
    target: BulkAssigneeTarget,
) !void {
    var body = try identifierBody(context, identifier, null);
    defer body.deinit();
    switch (target) {
        .assign_self => try body.boolean("assign_self", true),
        .agent_id => |value| try body.string("agent_id", value),
        .user_id => |value| try body.integer("user_id", value),
    }
    try body.string("intent", "unassign");
    var response = try context.fetch(.POST, "/mcp/assignees/assign", try body.finish());
    defer response.deinit();
    if (!response.isSuccess()) return error.CommandFailed;
    try requireAssigneeSuccess(allocator, response.body);
    switch (target) {
        .agent_id => |value| if (agentInAssignees(allocator, response.body, value) != false) return stuckAssigneeAgent(value),
        .assign_self => if (selfStillAssigned(allocator, response.body)) return error.AssigneeNotRemoved,
        .user_id => |value| if (userRowInAssignees(allocator, response.body, value) == true) return stuckAssigneeUser(value),
    }
}

fn requireAssigneeSuccess(allocator: std.mem.Allocator, response_body: []const u8) !void {
    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, response_body, .{}) catch return error.InvalidResponse;
    if (document != .object) return error.InvalidResponse;
    if (document.object.get("success")) |success| {
        if (success == .bool and success.bool == false) return error.CommandFailed;
    }
}

fn selfStillAssigned(allocator: std.mem.Allocator, response_body: []const u8) bool {
    // assign_self unassign should leave no row whose agent matches the calling
    // session. When assignees are missing from the payload, fail closed.
    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, response_body, .{}) catch return true;
    if (document != .object) return true;
    const agent = document.object.get("agent") orelse return true;
    if (agent != .object) return true;
    const agent_id_value = agent.object.get("id") orelse return true;
    if (agent_id_value != .string) return true;
    return agentInAssignees(allocator, response_body, agent_id_value.string) != false;
}

const BulkAssigneeTarget = union(enum) {
    assign_self,
    agent_id: []const u8,
    user_id: i64,
};

const AssigneeTarget = union(enum) {
    agent_id: []const u8,
    user_id: i64,
};

fn postAssigneeMutation(
    context: *const Context,
    allocator: std.mem.Allocator,
    identifier: []const u8,
    target: AssigneeTarget,
) ![]const u8 {
    var body = try identifierBody(context, identifier, null);
    defer body.deinit();
    switch (target) {
        .agent_id => |value| try body.string("agent_id", value),
        .user_id => |value| try body.integer("user_id", value),
    }
    try body.string("intent", "unassign");
    var response = try context.fetch(.POST, "/mcp/assignees/assign", try body.finish());
    defer response.deinit();
    if (!response.isSuccess()) {
        try context.finish(&response);
        return error.CommandFailed;
    }
    return allocator.dupe(u8, response.body);
}

/// True when the response's assignees list contains a row linked to `agent_id`.
/// Null when the response carries no readable assignees list, so a shape
/// change degrades to the old pass-through instead of a false failure.
fn agentInAssignees(allocator: std.mem.Allocator, response_body: []const u8, agent_id: []const u8) ?bool {
    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, response_body, .{}) catch return null;
    const assignees = assigneesOfDocument(document) orelse return null;
    for (assignees) |row| {
        if (agentIdOfRow(row)) |row_agent| {
            if (std.mem.eql(u8, row_agent, agent_id)) return true;
        }
    }
    return false;
}

/// True when the response still shows a plain (not agent-linked) row for `user_id`.
fn userRowInAssignees(allocator: std.mem.Allocator, response_body: []const u8, user_id: i64) ?bool {
    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, response_body, .{}) catch return null;
    const assignees = assigneesOfDocument(document) orelse return null;
    for (assignees) |row| {
        if (agentIdOfRow(row) != null) continue;
        if (rowUserId(row)) |row_user| {
            if (row_user == user_id) return true;
        }
    }
    return false;
}

fn assigneesOfDocument(document: std.json.Value) ?[]std.json.Value {
    if (document != .object) return null;
    const assignees = document.object.get("assignees") orelse return null;
    if (assignees != .array) return null;
    return assignees.array.items;
}

/// Assignee rows use `userId` in mutation responses and `id` (the user id) in
/// task rows from GET /mcp/tasks.
fn rowUserId(row: std.json.Value) ?i64 {
    if (row != .object) return null;
    var field = row.object.get("userId");
    if (field == null) field = row.object.get("id");
    const value = field orelse return null;
    if (value != .integer) return null;
    return value.integer;
}

fn agentIdOfRow(row: std.json.Value) ?[]const u8 {
    if (row != .object) return null;
    const agent = row.object.get("agent") orelse return null;
    if (agent != .object) return null;
    const id = agent.object.get("id") orelse return null;
    if (id != .string or id.string.len == 0) return null;
    return id.string;
}

fn unconfirmedAgent(agent_id: []const u8) error{AssigneeNotConfirmed} {
    std.debug.print("Error: response did not confirm agent {s} in the task assignees\n", .{agent_id});
    return error.AssigneeNotConfirmed;
}

fn stuckAssigneeAgent(agent_id: []const u8) error{AssigneeNotRemoved} {
    std.debug.print("Error: agent {s} is still in the task assignees after unassign\n", .{agent_id});
    return error.AssigneeNotRemoved;
}

fn stuckAssigneeUser(user_id: i64) error{AssigneeNotRemoved} {
    std.debug.print("Error: user {d} is still in the task assignees after unassign\n", .{user_id});
    return error.AssigneeNotRemoved;
}

fn waitingOn(context: *const Context) !void {
    const identifier = try context.args.requirePositional(2, "ticket");
    const user = try context.args.require("user");
    const is_none = std.mem.eql(u8, user, "none");
    const is_agent = !is_none and !std.mem.eql(u8, user, "me") and !resolve.isNumeric(user);
    const user_id: ?i64 = if (is_none or is_agent) null else if (std.mem.eql(u8, user, "me")) blk: {
        var hello_response = try context.fetch(.GET, "/mcp/hello", null);
        defer hello_response.deinit();
        try requireSuccess(context, &hello_response);
        const document = try std.json.parseFromSlice(std.json.Value, context.allocator, hello_response.body, .{});
        defer document.deinit();
        if (document.value != .object) return error.InvalidResponse;
        const current_user = document.value.object.get("user") orelse return error.InvalidResponse;
        const id = json.integerField(current_user, "id", true) orelse return error.InvalidResponse;
        if (id <= 0) return error.InvalidResponse;
        break :blk id;
    } else blk: {
        break :blk try common.positiveInt(user, "user");
    };
    const reason = try clearReason(context, std.mem.eql(u8, user, "none"));
    const found = try resolve.task(context, identifier);
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("taskId", found.id);
    if (is_agent) {
        try body.string("agentId", user);
    } else if (user_id) |id| {
        try body.integer("userId", id);
    } else {
        try body.nullValue("userId");
        try body.nullValue("blockerCommentId");
    }
    if (reason.len != 0) try body.string("reason", reason);
    var response = try context.fetch(.POST, "/mcp/tasks/waiting-on", try body.finish());
    defer response.deinit();
    if (is_agent and response.isSuccess()) {
        const document = std.json.parseFromSliceLeaky(std.json.Value, context.allocator, response.body, .{}) catch return error.InvalidResponse;
        const task = if (document == .object) document.object.get("task") orelse return error.InvalidResponse else return error.InvalidResponse;
        const stored = if (task == .object) task.object.get("waitingOnAgentId") orelse return error.InvalidResponse else return error.InvalidResponse;
        if (stored != .string or !std.mem.eql(u8, stored.string, user)) {
            std.debug.print("Error: response did not confirm agent {s} as the waiting person\n", .{user});
            return error.CommandFailed;
        }
    }
    try context.print(try taskMutationBody(context, &response));
}

fn blockerComment(context: *const Context) !void {
    const identifier = try context.args.requirePositional(2, "ticket");
    const comment = try context.args.require("comment-id");
    const comment_id: ?i64 = if (std.mem.eql(u8, comment, "none")) null else blk: {
        if (!resolve.isNumeric(comment)) return output.invalidOptions("--comment-id must be a positive comment ID or none");
        break :blk try common.positiveInt(comment, "comment-id");
    };
    const reason = try clearReason(context, comment_id == null);
    const found = try resolve.task(context, identifier);
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("taskId", found.id);
    if (comment_id) |id| try body.integer("blockerCommentId", id) else try body.nullValue("blockerCommentId");
    if (reason.len != 0) try body.string("reason", reason);
    var response = try context.fetch(.POST, "/mcp/tasks/waiting-on", try body.finish());
    defer response.deinit();
    try context.print(try taskMutationBody(context, &response));
}

/// The server wants an agent to say why it clears a blocker, so the reason only
/// rides the paths that clear one.
fn clearReason(context: *const Context, clearing: bool) ![]const u8 {
    const given = context.args.get("reason") orelse return "";
    const reason = std.mem.trim(u8, given, " \t\r\n");
    if (!clearing) return output.invalidOptions("--reason only applies when clearing a blocker");
    if (reason.len == 0) return output.invalidOptions("--reason must say why the blocker is cleared");
    if (try std.unicode.utf8CountCodepoints(reason) > 500) return output.invalidOptions("--reason must be 500 characters or fewer");
    return reason;
}

fn moveToInbox(context: *const Context) !void {
    var body = try identifierBody(context, try context.args.requirePositional(2, "ticket-or-task-id"), null);
    defer body.deinit();
    if (context.args.get("user")) |value| try body.integer("user_id", try common.positiveInt(value, "user"));
    try context.call(.POST, "/mcp/inbox/move", try body.finish());
}

fn move(context: *const Context) !void {
    const identifier = try context.args.requirePositional(2, "ticket-or-task-id");
    const positional_section = context.args.positionalAt(3);
    // --to <project id> is a cross-board move (HTPR-6813): it used to be read as a
    // section name on the current board, which the server rejects.
    if (context.args.get("to")) |target_project| {
        // A bare number is a task id unless --project names its board (HTPR-8336).
        const task_id = if (resolve.isNumeric(identifier) and context.args.get("project") == null)
            try common.positiveInt(identifier, "task-id")
        else
            (try resolve.task(context, identifier)).id;
        const target_project_id = try common.positiveInt(target_project, "to");
        var body = try json.Object.init(context.allocator);
        defer body.deinit();
        try body.integer("task_id", task_id);
        try body.integer("target_project_id", target_project_id);
        if (positional_section orelse context.args.get("to-section")) |value| {
            try body.integer("target_section_id", try resolve.sectionId(context, target_project_id, value));
        }
        return context.call(.POST, "/mcp/tasks/move", try body.finish());
    }
    const section = positional_section orelse context.args.get("section") orelse context.args.get("to-section") orelse return error.MissingOption;
    const found = try resolve.task(context, identifier);
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("task_id", found.id);
    const section_id = try resolve.sectionId(context, found.project_id, section);
    try body.integer("sectionId", section_id);
    var response = try context.fetchRaw(.POST, "/mcp/tasks/update", try body.finish());
    defer response.deinit();
    if (!response.isSuccess() or output.responseReportsFailure(context.allocator, response.body)) {
        return failSectionWrite(context, &response);
    }
    try confirmSectionChange(context, found.id, section_id);
    try context.print(try taskMutationBody(context, &response));
}

fn failSectionWrite(context: *const Context, response: *http.Response) !void {
    output.noteApiFailure(context.allocator, response.status, response.body);
    if (context.request_recorder != null) return error.CommandFailed;
    try output.finish(response);
    return error.CommandFailed;
}

/// The write is not a completed section change until a fresh read shows it.
/// A mismatch does not print the write body.
fn confirmSectionChange(context: *const Context, task_id: i64, section_id: i64) !void {
    const path = try std.fmt.allocPrint(context.allocator, "/mcp/tasks?task_id={d}", .{task_id});
    defer context.allocator.free(path);
    var response = try context.fetchRaw(.GET, path, null);
    defer response.deinit();
    if (!response.isSuccess() or !readbackShowsSection(context.allocator, response.body, task_id, section_id)) {
        return error.SectionChangeNotConfirmed;
    }
}

fn readbackShowsSection(allocator: std.mem.Allocator, body: []const u8, task_id: i64, section_id: i64) bool {
    if (output.responseReportsFailure(allocator, body)) return false;
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, body, .{}) catch return false;
    defer parsed.deinit();
    if (parsed.value != .object) return false;
    if (json.arrayField(parsed.value, "tasks")) |tasks| {
        for (tasks) |task| if (taskShowsSection(task, task_id, section_id)) return true;
        return false;
    }
    if (parsed.value.object.get("task")) |task| return taskShowsSection(task, task_id, section_id);
    return taskShowsSection(parsed.value, task_id, section_id);
}

fn taskShowsSection(task: std.json.Value, task_id: i64, section_id: i64) bool {
    if (task != .object) return false;
    if (json.integerField(task, "id", true)) |id| if (id != task_id) return false;
    if (json.integerField(task, "sectionId", true)) |id| return id == section_id;
    if (json.integerField(task, "section_id", true)) |id| return id == section_id;
    if (json.objectField(task, "section")) |section| {
        if (json.integerField(section, "id", true)) |id| return id == section_id;
        if (json.integerField(section, "sectionId", true)) |id| return id == section_id;
    }
    return false;
}

fn moveBoard(context: *const Context) !void {
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("task_id", try common.positiveInt(try context.args.requirePositional(2, "task-id"), "task-id"));
    try body.integer("target_project_id", try common.positiveInt(try context.args.require("target-project"), "target-project"));
    if (context.args.get("target-section")) |value| try body.integer("target_section_id", try common.positiveInt(value, "target-section"));
    try context.call(.POST, "/mcp/tasks/move", try body.finish());
}

fn search(context: *const Context, positional_index: usize) !void {
    const value = context.args.positionalAt(positional_index) orelse
        context.args.get("query") orelse
        try context.args.requirePositional(positional_index, "query");
    try searchValue(context, value);
}

fn searchValue(context: *const Context, value: []const u8) !void {
    var path = try query.Builder.init(context.allocator, "/mcp/tasks/search");
    defer path.deinit();
    try path.add("q", value);
    if (context.args.get("limit") == null) try path.add("limit", "10");
    if (context.args.get("project")) |project| try path.add("project_id", project);
    try list_query.addListQuery(&path, context.args, context.allocator, false);

    var response = try context.fetch(.GET, path.path(), null);
    defer response.deinit();
    if (!response.isSuccess()) return context.finish(&response);

    var arena = std.heap.ArenaAllocator.init(context.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();
    var document = try std.json.parseFromSliceLeaky(std.json.Value, allocator, response.body, .{});
    if (document != .object) {
        std.debug.print("search response: expected an object\n", .{});
        return error.InvalidResponse;
    }
    const tasks = document.object.getPtr("tasks") orelse {
        std.debug.print("search response: missing tasks array\n", .{});
        return error.InvalidResponse;
    };
    if (tasks.* != .array) {
        std.debug.print("search response: expected tasks to be an array\n", .{});
        return error.InvalidResponse;
    }
    for (tasks.array.items, 0..) |task, index| {
        if (task != .object) {
            std.debug.print("search response: expected tasks[{d}] to be an object\n", .{index});
            return error.InvalidResponse;
        }
    }
    if (context.args.get("fields")) |fields| {
        if (std.mem.trim(u8, fields, " ,\t\r\n").len != 0) return context.print(response.body);
    }

    const batch_size = 4;
    var offset: usize = 0;
    while (offset < tasks.array.items.len) : (offset += batch_size) {
        const batch = tasks.array.items[offset..@min(offset + batch_size, tasks.array.items.len)];
        var details: [batch_size]SearchDetail = @splat(.{});
        defer for (&details) |*detail| detail.deinit(context.allocator);
        for (batch, 0..) |task, index| {
            if (hasDescription(task)) continue;
            const id = task.object.get("id");
            if (id == null or id.? != .integer) {
                std.debug.print("search response: expected tasks[{d}].id to be an integer for description lookup\n", .{offset + index});
                details[index].result = error.InvalidResponse;
                continue;
            }
            details[index].path = try std.fmt.allocPrint(context.allocator, "/mcp/tasks?task_id={d}", .{id.?.integer});
            if (context.request_recorder != null) {
                details[index].result = context.fetch(.GET, details[index].path.?, null);
            } else {
                if (std.Thread.spawn(.{}, SearchDetail.fetch, .{ &details[index], context })) |thread| {
                    details[index].thread = thread;
                } else |_| {
                    details[index].fetch(context);
                }
            }
        }
        for (&details) |*detail| detail.join();
        for (batch, 0..) |*task, index| {
            if (hasDescription(task.*)) {
                try addSearchTaskLink(allocator, task);
                continue;
            }
            var detail_response = try details[index].result;
            if (output.responseReportsFailure(context.allocator, detail_response.body)) return output.finish(&detail_response);
            if (!detail_response.isSuccess()) return context.finish(&detail_response);
            try mergeSearchTask(allocator, task, detail_response.body);
        }
    }

    const enriched = try std.json.Stringify.valueAlloc(context.allocator, document, .{});
    defer context.allocator.free(enriched);
    try context.print(enriched);
}

const SearchDetail = struct {
    path: ?[]u8 = null,
    thread: ?std.Thread = null,
    result: anyerror!http.Response = error.InvalidResponse,

    fn fetch(self: *SearchDetail, context: *const Context) void {
        // The client and response allocator are thread-safe; command arenas are not.
        self.result = http.request(context.client, std.heap.page_allocator, context.cfg, .GET, self.path.?, null);
    }

    fn join(self: *SearchDetail) void {
        if (self.thread) |thread| thread.join();
        self.thread = null;
    }

    fn deinit(self: *SearchDetail, allocator: std.mem.Allocator) void {
        self.join();
        if (self.path) |path| allocator.free(path);
        if (self.result) |response_value| {
            var response = response_value;
            response.deinit();
        } else |_| {}
    }
};

fn addIdentifierQuery(path: *query.Builder, context: *const Context, identifier: []const u8) !void {
    // Bare digits with --project need a read-only dual lookup before encoding so
    // list `id` and board indexes cannot silently collide on a mutation.
    if (resolve.isNumeric(identifier) and resolve.internalId(identifier) == null and context.args.get("project") != null) {
        const found = try resolve.task(context, identifier);
        try path.addInt("task_id", found.id);
        return;
    }
    try resolve.addTaskIdentifierQueryForProject(path, context.allocator, identifier, context.args.get("project"));
}

fn identifierBody(context: *const Context, identifier: []const u8, resolved_task: ?*?resolve.Task) !json.Object {
    try resolve.refuseBareWrite(context, identifier);
    var body = try json.Object.init(context.allocator);
    errdefer body.deinit();
    if (resolve.isNumeric(identifier) and resolve.internalId(identifier) == null and context.args.get("project") != null) {
        const found = try resolve.task(context, identifier);
        if (resolved_task) |cached| cached.* = found;
        try body.integer("task_id", found.id);
        return body;
    }
    try resolve.addTaskIdentifierBodyForProject(&body, context.allocator, identifier, context.args.get("project"));
    return body;
}

const bulk_unassign_statuses = [_][]const u8{ "Normal", "Archive", "Deleted" };
const bulk_unassign_page_size: usize = 100;

fn unassignAll(context: *const Context) !void {
    const project = try context.args.require("project");
    _ = try common.positiveInt(project, "project");
    const self_flag = context.args.has("self");
    const assignee = context.args.get("assignee");

    var arena = std.heap.ArenaAllocator.init(context.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    const assigned_to = if (self_flag) "me" else assignee.?;
    var task_ids: std.ArrayListUnmanaged(i64) = .{};
    var seen = std.AutoHashMap(i64, void).init(allocator);
    for (bulk_unassign_statuses) |status| {
        try collectAssignedTaskIds(context, allocator, &task_ids, &seen, project, assigned_to, status);
    }

    var succeeded: usize = 0;
    var failed: usize = 0;
    var failures: std.ArrayListUnmanaged([]const u8) = .{};
    for (task_ids.items) |task_id| {
        // id:N keeps --project from dual-resolving a board index that shares digits.
        const id_text = try std.fmt.allocPrint(allocator, "id:{d}", .{task_id});
        var task_arena = std.heap.ArenaAllocator.init(context.allocator);
        defer task_arena.deinit();
        const task_allocator = task_arena.allocator();
        const unassign_result: anyerror!void = blk: {
            if (!self_flag and resolve.isNumeric(assignee.?)) {
                break :blk unassignByIdQuiet(context, task_allocator, id_text, assignee.?);
            }
            const target: BulkAssigneeTarget = if (self_flag)
                .assign_self
            else if (resolve.isNumeric(assignee.?))
                .{ .user_id = try common.positiveInt(assignee.?, "assignee") }
            else
                .{ .agent_id = assignee.? };
            break :blk postAssigneeMutationQuiet(context, task_allocator, id_text, target);
        };
        unassign_result catch |err| {
            failed += 1;
            try failures.append(allocator, try std.fmt.allocPrint(allocator, "{d}:{s}", .{ task_id, @errorName(err) }));
            continue;
        };
        succeeded += 1;
    }

    var summary = try json.Object.init(context.allocator);
    defer summary.deinit();
    try summary.boolean("success", failed == 0);
    try summary.integer("attempted", @intCast(task_ids.items.len));
    try summary.integer("succeeded", @intCast(succeeded));
    try summary.integer("failed", @intCast(failed));
    if (failures.items.len != 0) try summary.strings("failures", failures.items);
    try context.print(try summary.finish());
    if (failed != 0) return error.CommandFailed;
}

fn collectAssignedTaskIds(
    context: *const Context,
    allocator: std.mem.Allocator,
    task_ids: *std.ArrayListUnmanaged(i64),
    seen: *std.AutoHashMap(i64, void),
    project: []const u8,
    assigned_to: []const u8,
    status: []const u8,
) !void {
    var offset: usize = 0;
    while (true) {
        var path = try query.Builder.init(context.allocator, "/mcp/tasks");
        defer path.deinit();
        try path.add("project_id", project);
        try path.add("assigned_to", assigned_to);
        try path.add("status", status);
        const limit_text = try std.fmt.allocPrint(allocator, "{d}", .{bulk_unassign_page_size});
        const offset_text = try std.fmt.allocPrint(allocator, "{d}", .{offset});
        try path.add("limit", limit_text);
        try path.add("offset", offset_text);
        var response = try context.fetch(.GET, path.path(), null);
        defer response.deinit();
        if (!response.isSuccess()) return error.CommandFailed;

        var page_arena = std.heap.ArenaAllocator.init(context.allocator);
        defer page_arena.deinit();
        const page_allocator = page_arena.allocator();
        const document = std.json.parseFromSliceLeaky(std.json.Value, page_allocator, response.body, .{}) catch return error.InvalidResponse;
        const tasks = if (document == .object) document.object.get("tasks") else null;
        if (tasks == null or tasks.? != .array) return error.InvalidResponse;
        if (tasks.?.array.items.len == 0) break;
        for (tasks.?.array.items) |row| {
            const id = json.integerField(row, "id", true) orelse return error.InvalidResponse;
            const entry = try seen.getOrPut(id);
            if (entry.found_existing) continue;
            try task_ids.append(allocator, id);
        }
        if (tasks.?.array.items.len < bulk_unassign_page_size) break;
        offset += tasks.?.array.items.len;
    }
}

fn validateAssigneeIds(values: []const []const u8) !void {
    for (values) |value| {
        _ = try common.positiveInt(value, "assignee");
    }
}

fn resolveBoardAssigneeTarget(context: *const Context, ticket: []const u8, resolved_task: *?resolve.Task, value: []const u8) !AssigneeTarget {
    if (resolve.isNumeric(value)) return .{ .user_id = try common.positiveInt(value, "assignee") };
    if (isAgentId(value)) return .{ .agent_id = value };
    if (resolved_task.* == null) resolved_task.* = try resolve.task(context, ticket);
    const task = resolved_task.*.?;
    const path = try std.fmt.allocPrint(context.allocator, "/mcp/projects/{d}/members", .{task.project_id});
    var response = try context.fetch(.GET, path, null);
    defer response.deinit();
    if (!response.isSuccess()) {
        try context.finish(&response);
        return error.CommandFailed;
    }
    const document = std.json.parseFromSliceLeaky(std.json.Value, context.allocator, response.body, .{}) catch return error.InvalidResponse;
    if (document != .object) return error.InvalidResponse;
    const members = document.object.get("members") orelse return error.InvalidResponse;
    if (members != .array) return error.InvalidResponse;

    var agent_matches: std.ArrayListUnmanaged([]const u8) = .{};
    var person_id: ?i64 = null;
    for (members.array.items) |row| {
        if (row != .object) continue;
        const display_name = row.object.get("displayName") orelse continue;
        if (display_name != .string or !std.ascii.eqlIgnoreCase(display_name.string, value)) continue;
        const id = row.object.get("id") orelse continue;
        switch (id) {
            .string => |agent_id| try agent_matches.append(context.allocator, agent_id),
            .integer => |user_id| person_id = user_id,
            else => {},
        }
    }
    if (agent_matches.items.len == 1) return .{ .agent_id = agent_matches.items[0] };
    if (agent_matches.items.len > 1) {
        var ids: std.ArrayListUnmanaged(u8) = .{};
        for (agent_matches.items, 0..) |agent_id, index| {
            if (index != 0) try ids.appendSlice(context.allocator, ", ");
            try ids.appendSlice(context.allocator, agent_id);
        }
        return output.invalidOptions(try std.fmt.allocPrint(
            context.allocator,
            "Error: {d} agents on this board are named \"{s}\": {s}. Pass the agent id: hypertask task assign {s} --agent <id>",
            .{ agent_matches.items.len, value, ids.items, ticket },
        ));
    }
    if (person_id) |user_id| return .{ .user_id = user_id };
    return output.invalidOptions(try std.fmt.allocPrint(
        context.allocator,
        "Error: no agent or member named \"{s}\" on this board. `hypertask project members {d}` lists members and agent ids",
        .{ value, task.project_id },
    ));
}

fn postAssigneeAssign(
    context: *const Context,
    allocator: std.mem.Allocator,
    identifier: []const u8,
    target: AssigneeTarget,
) !void {
    var body = try identifierBody(context, identifier, null);
    defer body.deinit();
    switch (target) {
        .agent_id => |value| try body.string("agent_id", value),
        .user_id => |value| try body.integer("user_id", value),
    }
    try body.string("intent", "assign");
    var response = try context.fetch(.POST, "/mcp/assignees/assign", try body.finish());
    defer response.deinit();
    if (!response.isSuccess()) {
        try context.finish(&response);
        return error.CommandFailed;
    }
    switch (target) {
        .agent_id => |agent_id| {
            if (agentInAssignees(allocator, response.body, agent_id) != true) return unconfirmedAgent(agent_id);
        },
        .user_id => {},
    }
}

fn priority(value: []const u8) !i64 {
    if (std.ascii.eqlIgnoreCase(value, "urgent")) return 1;
    if (std.ascii.eqlIgnoreCase(value, "high")) return 2;
    if (std.ascii.eqlIgnoreCase(value, "medium")) return 3;
    if (std.ascii.eqlIgnoreCase(value, "low")) return 4;
    if (std.ascii.eqlIgnoreCase(value, "none")) return 0;
    std.debug.print("invalid priority: {s}\nvalid priorities: urgent, high, medium, low, none\n", .{value});
    return error.InvalidOptions;
}

fn collectLabelOptions(context: *const Context, names: []const []const u8) ![]const []const u8 {
    var result: std.ArrayListUnmanaged([]const u8) = .{};
    for (names) |name| {
        try result.appendSlice(context.allocator, try common.optionList(context, name));
    }
    return result.toOwnedSlice(context.allocator);
}

fn hasFieldUpdateOptions(context: *const Context) bool {
    const names = [_][]const u8{
        "title", "description", "description-file", "pull-request", "priority", "estimate", "due", "clear-due", "status", "section", "labels", "clear-labels", "add-labels", "add-label", "remove-labels", "remove-label", "parent-task", "clear-parent",
    };
    for (names) |name| if (context.args.has(name)) return true;
    return false;
}

fn clearTaskAssignees(context: *const Context, identifier: []const u8) !void {
    var arena = std.heap.ArenaAllocator.init(context.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var list_path = try query.Builder.init(context.allocator, "/mcp/tasks");
    defer list_path.deinit();
    try addIdentifierQuery(&list_path, context, identifier);
    var list_response = try context.fetch(.GET, list_path.path(), null);
    defer list_response.deinit();
    if (!list_response.isSuccess()) return error.CommandFailed;

    const document = std.json.parseFromSliceLeaky(std.json.Value, allocator, list_response.body, .{}) catch return error.InvalidResponse;
    var user_ids: std.ArrayListUnmanaged(i64) = .{};
    if (document == .object) {
        if (document.object.get("tasks")) |tasks_value| {
            if (tasks_value == .array and tasks_value.array.items.len > 0 and tasks_value.array.items[0] == .object) {
                if (tasks_value.array.items[0].object.get("assignees")) |assignees_value| {
                    if (assignees_value == .array) {
                        for (assignees_value.array.items) |row| {
                            const user_id = rowUserId(row) orelse continue;
                            var seen = false;
                            for (user_ids.items) |existing| {
                                if (existing == user_id) {
                                    seen = true;
                                    break;
                                }
                            }
                            if (!seen) try user_ids.append(allocator, user_id);
                        }
                    }
                }
            }
        }
    }

    for (user_ids.items) |user_id| {
        const user_id_text = try std.fmt.allocPrint(allocator, "{d}", .{user_id});
        try unassignByIdQuiet(context, allocator, identifier, user_id_text);
    }
}

/// Reads --description-file if given (taking precedence), otherwise returns --description.
fn hasComposeSource(context: *const Context) bool {
    return context.args.get("prompt") != null or
        context.args.get("description") != null or
        context.args.get("description-file") != null;
}

fn descriptionValue(context: *const Context) !?[]const u8 {
    const value = if (context.args.get("description-file")) |path|
        try common.readFile(context.allocator, path, 2 * 1024 * 1024)
    else
        context.args.get("description") orelse return null;
    if (context.args.has("markdown")) return value;

    const normalized = try rich_text.normalize(context.allocator, value);
    if (normalized.wrapped) std.debug.print("Notice: wrapped bare text in HTML paragraph tags.\n", .{});
    return normalized.text;
}

fn responseTicket(context: *const Context, body: []const u8) ![]const u8 {
    const parsed = try std.json.parseFromSlice(std.json.Value, context.allocator, body, .{});
    defer parsed.deinit();
    const task_value = parsed.value.object.get("task") orelse return error.InvalidResponse;
    const ticket_value = task_value.object.get("ticketNumber") orelse return error.InvalidResponse;
    if (ticket_value != .string) return error.InvalidResponse;
    return context.allocator.dupe(u8, ticket_value.string);
}

fn resolveLabelIds(context: *const Context, inputs: []const []const u8, project_id: ?i64, always_fetch: bool) ![]const []const u8 {
    if (inputs.len == 0) return &.{};
    var needs_lookup = always_fetch;
    for (inputs) |value| if (!isLabelId(value)) {
        needs_lookup = true;
        break;
    };
    if (!needs_lookup) return inputs;
    const project = project_id orelse return error.MissingProject;
    const path = try std.fmt.allocPrint(context.allocator, "/mcp/projects/{d}/labels", .{project});
    defer context.allocator.free(path);
    var response = try context.fetchRaw(.GET, path, null);
    defer response.deinit();
    if (resolve.projectAccessDeniedResponse(context.allocator, response.status, response.body)) return resolve.projectAccessDenied(project);
    if (!response.isSuccess()) {
        try context.finish(&response);
        return error.CommandFailed;
    }
    const document = try std.json.parseFromSlice(std.json.Value, context.allocator, response.body, .{});
    defer document.deinit();
    if (document.value != .object) return error.InvalidResponse;
    const labels = document.value.object.get("labels") orelse return error.InvalidResponse;
    if (labels != .array) return error.InvalidResponse;
    var result: std.ArrayListUnmanaged([]const u8) = .{};
    for (inputs) |input| {
        if (isLabelId(input)) {
            try result.append(context.allocator, input);
            continue;
        }
        var match: ?[]const u8 = null;
        for (labels.array.items) |label| {
            const name = label.object.get("name") orelse continue;
            const id = label.object.get("id") orelse continue;
            if (name == .string and std.ascii.eqlIgnoreCase(name.string, input)) {
                match = switch (id) {
                    .string => |value| try context.allocator.dupe(u8, value),
                    .integer => |value| try std.fmt.allocPrint(context.allocator, "{d}", .{value}),
                    else => null,
                };
                break;
            }
        }
        try result.append(context.allocator, match orelse return labelNotFound(input, labels.array.items));
    }
    return result.toOwnedSlice(context.allocator);
}

fn labelNotFound(input: []const u8, labels: []const std.json.Value) error{LabelNotFound} {
    std.debug.print("label not found: {s}\nlabels may only contain:", .{input});
    var first = true;
    for (labels) |label| {
        if (label != .object) continue;
        const name = label.object.get("name") orelse continue;
        if (name != .string) continue;
        std.debug.print("{s} {s}", .{ if (first) "" else ",", name.string });
        first = false;
    }
    std.debug.print("\n", .{});
    return error.LabelNotFound;
}

fn isLabelId(value: []const u8) bool {
    if (resolve.isNumeric(value)) return true;
    return value.len == 36 and value[8] == '-' and value[13] == '-' and value[18] == '-' and value[23] == '-';
}

fn hasDescription(task: std.json.Value) bool {
    if (task != .object) return false;
    const description = task.object.get("description") orelse return false;
    return description == .string and description.string.len != 0;
}

fn mergeSearchTask(allocator: std.mem.Allocator, task: *std.json.Value, detail_body: []const u8) !void {
    const detail = try std.json.parseFromSliceLeaky(std.json.Value, allocator, detail_body, .{});
    if (detail != .object) return error.InvalidResponse;
    const detail_tasks = detail.object.get("tasks") orelse return error.InvalidResponse;
    if (detail_tasks != .array or detail_tasks.array.items.len == 0) return error.InvalidResponse;
    const detail_task = detail_tasks.array.items[0];
    if (detail_task != .object) return error.InvalidResponse;
    const description = detail_task.object.get("description") orelse return error.InvalidResponse;
    if (description != .string) return error.InvalidResponse;
    try task.object.put("description", .{ .string = try allocator.dupe(u8, description.string) });
    try addSearchTaskLink(allocator, task);
}

fn fetchTaskUpdate(context: *const Context, identifier: []const u8, body: []const u8) !http.Response {
    var response = try context.fetchRaw(.POST, "/mcp/tasks/update", body);
    if (!missingMutationLease(context.allocator, response.body)) return response;
    response.deinit();

    const task = try resolve.task(context, identifier);
    try claimMutationLease(context, task.id);
    defer releaseMutationLease(context, task.id) catch {};
    return context.fetchRaw(.POST, "/mcp/tasks/update", body);
}

fn missingMutationLease(allocator: std.mem.Allocator, response_body: []const u8) bool {
    const parsed = std.json.parseFromSlice(std.json.Value, allocator, response_body, .{}) catch return false;
    defer parsed.deinit();
    if (parsed.value != .object) return false;
    const error_value = parsed.value.object.get("error") orelse return false;
    return error_value == .string and std.mem.indexOf(u8, error_value.string, "Caller holds no agent mutation lease") != null;
}

fn claimMutationLease(context: *const Context, task_id: i64) !void {
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("task_id", task_id);
    try body.integer("ttl_seconds", 120);
    var response = try context.fetch(.POST, "/mcp/tasks/lease/claim", try body.finish());
    defer response.deinit();
    try requireSuccess(context, &response);
}

fn releaseMutationLease(context: *const Context, task_id: i64) !void {
    var body = try json.Object.init(context.allocator);
    defer body.deinit();
    try body.integer("task_id", task_id);
    var response = try context.fetch(.POST, "/mcp/tasks/lease/release", try body.finish());
    defer response.deinit();
    try requireSuccess(context, &response);
}

fn requireSuccess(context: *const Context, response: *http.Response) !void {
    if (!response.isSuccess()) return context.finish(response);
}

fn taskMutationBody(context: *const Context, response: *http.Response) ![]u8 {
    if (!response.isSuccess() or output.responseReportsFailure(context.allocator, response.body)) {
        try output.finish(response);
        return error.CommandFailed;
    }
    return addTaskLinkToResponse(context.allocator, response.body);
}

fn addTaskLinkToResponse(allocator: std.mem.Allocator, response_body: []const u8) ![]u8 {
    var document = try std.json.parseFromSliceLeaky(std.json.Value, allocator, response_body, .{});
    if (document != .object) return error.InvalidResponse;
    if (document.object.getPtr("task")) |task| try addSearchTaskLink(allocator, task);
    return std.json.Stringify.valueAlloc(allocator, document, .{});
}

fn addSearchTaskLink(allocator: std.mem.Allocator, task: *std.json.Value) !void {
    if (task.* != .object) return error.InvalidResponse;
    const ticket_value = task.object.get("ticketNumber") orelse return;
    const project_value = task.object.get("projectId") orelse return;
    if (ticket_value != .string or project_value != .integer) return;
    const unique_index = if (task.object.get("uniqueIndex")) |value| blk: {
        if (value != .integer) return;
        break :blk value.integer;
    } else blk: {
        const separator = std.mem.lastIndexOfScalar(u8, ticket_value.string, '-') orelse return;
        if (separator + 1 >= ticket_value.string.len) return;
        break :blk std.fmt.parseInt(i64, ticket_value.string[separator + 1 ..], 10) catch return;
    };
    if (unique_index <= 0 or project_value.integer <= 0) return;

    const url = try std.fmt.allocPrint(
        allocator,
        "https://app.hypertask.ai/detail/project-{d}/{d}",
        .{ project_value.integer, unique_index },
    );
    var link = std.json.ObjectMap.init(allocator);
    try link.put("url", .{ .string = url });
    try link.put("format", .{ .string = "https://app.hypertask.ai/detail/project-{projectId}/{uniqueIndex}" });
    try link.put("example", .{ .string = url });
    try task.object.put("link", .{ .object = link });
}

test "search response restores description and link" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    var task = try std.json.parseFromSliceLeaky(std.json.Value, allocator,
        \\{"id":32507,"ticketNumber":"HTPR-5658","title":"Status bar","description":"","projectId":15}
    , .{});
    try mergeSearchTask(allocator, &task,
        \\{"success":true,"tasks":[{"id":32507,"ticketNumber":"HTPR-5658","description":"<p>Full description</p>","projectId":15}]}
    );

    try std.testing.expectEqualStrings("<p>Full description</p>", task.object.get("description").?.string);
    const link = task.object.get("link").?.object;
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-15/5658", link.get("url").?.string);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-{projectId}/{uniqueIndex}", link.get("format").?.string);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-15/5658", link.get("example").?.string);
}

test "write responses include the control task link shape" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    const body = try addTaskLinkToResponse(allocator,
        \\{"success":true,"task":{"ticketNumber":"HTPR-5827","projectId":15}}
    );
    const parsed = try std.json.parseFromSliceLeaky(std.json.Value, allocator, body, .{});
    const link = parsed.object.get("task").?.object.get("link").?.object;
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-15/5827", link.get("url").?.string);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-{projectId}/{uniqueIndex}", link.get("format").?.string);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-15/5827", link.get("example").?.string);
}

test "task links prefer the unique index after a board move" {
    var arena = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena.deinit();
    const allocator = arena.allocator();

    const body = try addTaskLinkToResponse(allocator,
        \\{"success":true,"task":{"ticketNumber":"INAI-19","uniqueIndex":1668,"projectId":339}}
    );
    const parsed = try std.json.parseFromSliceLeaky(std.json.Value, allocator, body, .{});
    const link = parsed.object.get("task").?.object.get("link").?.object;
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-339/1668", link.get("url").?.string);
    try std.testing.expectEqualStrings("https://app.hypertask.ai/detail/project-339/1668", link.get("example").?.string);
}
