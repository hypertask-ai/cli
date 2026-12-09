const std = @import("std");

pub const Option = struct {
    name: []const u8,
    value: ?[]const u8,
};

/// A small Commander-compatible parser. It preserves repeated options and lets
/// global options appear before or after a subcommand.
pub const Parsed = struct {
    positional: []const []const u8,
    options: []const Option,
    allocator: std.mem.Allocator,
    /// A non-boolean flag written last with no value. Reported only after
    /// unknown-option validation, so an unknown flag says "unknown option".
    missing_value: ?[]const u8 = null,

    pub fn deinit(self: *Parsed) void {
        self.allocator.free(self.positional);
        self.allocator.free(self.options);
        self.* = undefined;
    }

    pub fn has(self: *const Parsed, name: []const u8) bool {
        for (self.options) |option| {
            if (std.mem.eql(u8, option.name, name)) return true;
        }
        return false;
    }

    /// Return the last value, matching Commander's behavior for ordinary
    /// single-value options.
    pub fn get(self: *const Parsed, name: []const u8) ?[]const u8 {
        var result: ?[]const u8 = null;
        for (self.options) |option| {
            if (std.mem.eql(u8, option.name, name) and option.value != null) {
                result = option.value;
            }
        }
        return result;
    }

    pub fn count(self: *const Parsed, name: []const u8) usize {
        var result: usize = 0;
        for (self.options) |option| {
            if (std.mem.eql(u8, option.name, name) and option.value != null) result += 1;
        }
        return result;
    }

    pub fn getAll(self: *const Parsed, allocator: std.mem.Allocator, name: []const u8) ![]const []const u8 {
        var values: std.ArrayListUnmanaged([]const u8) = .{};
        for (self.options) |option| {
            if (std.mem.eql(u8, option.name, name)) {
                if (option.value) |value| try values.append(allocator, value);
            }
        }
        return values.toOwnedSlice(allocator);
    }

    /// True when `name` was given as a bare switch, without a value.
    pub fn hasFlag(self: *const Parsed, name: []const u8) bool {
        for (self.options) |option| {
            if (std.mem.eql(u8, option.name, name) and option.value == null) return true;
        }
        return false;
    }

    pub fn require(self: *const Parsed, name: []const u8) ![]const u8 {
        return self.get(name) orelse return missingOption(name);
    }

    pub fn requireValues(self: *const Parsed) !void {
        if (self.missing_value) |name| return missingOptionValue(name);
    }

    pub fn positionalAt(self: *const Parsed, index: usize) ?[]const u8 {
        return if (index < self.positional.len) self.positional[index] else null;
    }

    pub fn requirePositional(self: *const Parsed, index: usize, label: []const u8) ![]const u8 {
        return self.positionalAt(index) orelse return missingArgument(label);
    }
};

pub fn parse(allocator: std.mem.Allocator, argv: []const []const u8) !Parsed {
    var positional: std.ArrayListUnmanaged([]const u8) = .{};
    errdefer positional.deinit(allocator);
    var options: std.ArrayListUnmanaged(Option) = .{};
    errdefer options.deinit(allocator);

    var i: usize = 0;
    var positional_only = false;
    var missing_value: ?[]const u8 = null;
    while (i < argv.len) : (i += 1) {
        const value = argv[i];
        if (positional_only or !std.mem.startsWith(u8, value, "-") or std.mem.eql(u8, value, "-") or isNegativeInteger(value)) {
            try positional.append(allocator, value);
            continue;
        }
        if (std.mem.eql(u8, value, "--")) {
            positional_only = true;
            continue;
        }

        const prefix_len: usize = if (std.mem.startsWith(u8, value, "--")) 2 else 1;
        const raw = value[prefix_len..];
        if (std.mem.indexOfScalar(u8, raw, '=')) |equals| {
            try options.append(allocator, .{
                .name = canonicalName(raw[0..equals]),
                .value = raw[equals + 1 ..],
            });
            continue;
        }

        const name = canonicalName(raw);
        // `pages restore` and `task description-restore` take `--version <id>`;
        // a numeric value after the long flag is that id, not the global switch.
        if (std.mem.eql(u8, raw, "version") and i + 1 < argv.len and isPositiveInteger(argv[i + 1])) {
            i += 1;
            try options.append(allocator, .{ .name = name, .value = argv[i] });
            continue;
        }
        if (isBoolean(name)) {
            try options.append(allocator, .{ .name = name, .value = null });
            continue;
        }
        if (i + 1 >= argv.len) {
            try options.append(allocator, .{ .name = name, .value = null });
            missing_value = name;
            continue;
        }
        i += 1;
        try options.append(allocator, .{ .name = name, .value = argv[i] });
    }

    // Normalize the root shorthand before catalog validation, help, and dispatch.
    if (positional.items.len != 0 and std.mem.eql(u8, positional.items[0], "create-board")) {
        try positional.insert(allocator, 0, "project");
    }

    return .{
        .positional = try positional.toOwnedSlice(allocator),
        .options = try options.toOwnedSlice(allocator),
        .allocator = allocator,
        .missing_value = missing_value,
    };
}

fn isPositiveInteger(value: []const u8) bool {
    if (value.len == 0) return false;
    for (value) |byte| if (!std.ascii.isDigit(byte)) return false;
    return true;
}

fn isNegativeInteger(value: []const u8) bool {
    if (value.len < 2 or value[0] != '-') return false;
    for (value[1..]) |byte| if (!std.ascii.isDigit(byte)) return false;
    return true;
}

fn canonicalName(name: []const u8) []const u8 {
    if (std.mem.eql(u8, name, "h")) return "help";
    if (std.mem.eql(u8, name, "V")) return "version";
    return name;
}

fn isBoolean(name: []const u8) bool {
    const names = [_][]const u8{
        "help",              "version",          "json",         "human",
        "force",             "all",              "all-boards",   "enabled",
        "disabled",          "confirm",          "clear",        "restore",
        "create",            "stdin",            "off",          "has-due-date",
        "summary",           "markdown",         "clear-due",    "clear-parent",
        "comment",           "compose",          "html",         "canvas",
        "dry-run",           "apply",            "clear-description", "running",
        "default",           "clear-labels",     "clear-assignees", "add",
        "self",              "yes",              "improve",      "include-activity",
        "once",
    };
    for (names) |candidate| {
        if (std.mem.eql(u8, name, candidate)) return true;
    }
    return false;
}

fn missingOption(name: []const u8) error{MissingOption} {
    std.debug.print("required option: --{s}\n", .{name});
    return error.MissingOption;
}

fn missingOptionValue(name: []const u8) error{MissingOptionValue} {
    std.debug.print("missing value for --{s}\n", .{name});
    return error.MissingOptionValue;
}

fn missingArgument(label: []const u8) error{MissingArgument} {
    std.debug.print("required argument: {s}\n", .{label});
    return error.MissingArgument;
}

test "parse repeated and global options" {
    const argv = [_][]const u8{ "task", "list", "--label", "bug", "--label=urgent", "--json" };
    var parsed = try parse(std.testing.allocator, &argv);
    defer parsed.deinit();
    try std.testing.expectEqual(@as(usize, 2), parsed.positional.len);
    try std.testing.expectEqualStrings("urgent", parsed.get("label").?);
    try std.testing.expectEqual(@as(usize, 2), parsed.count("label"));
    try std.testing.expect(parsed.has("json"));
}

test "create-board shorthand preserves options and canonical project commands" {
    for ([_][]const []const u8{
        &.{ "create-board", "--help" },
        &.{ "project", "create-board", "--help" },
    }) |argv| {
        var parsed = try parse(std.testing.allocator, argv);
        defer parsed.deinit();
        try std.testing.expectEqual(@as(usize, 2), parsed.positional.len);
        try std.testing.expectEqualStrings("project", parsed.positional[0]);
        try std.testing.expectEqualStrings("create-board", parsed.positional[1]);
        try std.testing.expect(parsed.has("help"));
    }
    var parsed = try parse(std.testing.allocator, &.{ "projects", "create", "--stdin" });
    defer parsed.deinit();
    try std.testing.expectEqualStrings("projects", parsed.positional[0]);
    try std.testing.expectEqualStrings("create", parsed.positional[1]);
    try std.testing.expect(parsed.has("stdin"));
}

test "a trailing flag without a value is reported after parsing" {
    var parsed = try parse(std.testing.allocator, &.{ "task", "move", "HTPR-1", "--section" });
    defer parsed.deinit();
    try std.testing.expectEqualStrings("section", parsed.missing_value.?);
    try std.testing.expectError(error.MissingOptionValue, parsed.requireValues());
}

test "negative integers remain positional arguments" {
    const argv = [_][]const u8{ "time", "log", "RINT-32", "-30" };
    var parsed = try parse(std.testing.allocator, &argv);
    defer parsed.deinit();
    try std.testing.expectEqual(@as(usize, 4), parsed.positional.len);
    try std.testing.expectEqualStrings("-30", parsed.positional[3]);
}

test "comment improve is a bare boolean flag" {
    const argv = [_][]const u8{ "comment", "add", "HTPR-6574", "--improve", "--text", "<p>Draft</p>" };
    var parsed = try parse(std.testing.allocator, &argv);
    defer parsed.deinit();

    try std.testing.expect(parsed.has("improve"));
    try std.testing.expect(parsed.get("improve") == null);
    try std.testing.expectEqualStrings("<p>Draft</p>", parsed.get("text").?);
}

test "comment improve-command keeps its explicit value" {
    const argv = [_][]const u8{ "comment", "add", "HTPR-6574", "--improve", "--improve-command", "summarize", "--text", "<p>Draft</p>" };
    var parsed = try parse(std.testing.allocator, &argv);
    defer parsed.deinit();

    try std.testing.expectEqualStrings("summarize", parsed.get("improve-command").?);
    try std.testing.expectEqualStrings("<p>Draft</p>", parsed.get("text").?);
}

test "feedback parses positional note and optional metadata" {
    var parsed = try parse(std.testing.allocator, &.{ "--json", "feedback", "Unexpected failure", "--kind", "bug", "--tool", "task get", "--status=503", "--error-code", "upstream-error", "--error", "Unavailable", "--surface", "agent" });
    defer parsed.deinit();
    try parsed.requireValues();
    try std.testing.expectEqual(@as(usize, 2), parsed.positional.len);
    try std.testing.expectEqualStrings("Unexpected failure", parsed.positional[1]);
    try std.testing.expectEqualStrings("bug", parsed.get("kind").?);
    try std.testing.expectEqualStrings("task get", parsed.get("tool").?);
    try std.testing.expectEqualStrings("503", parsed.get("status").?);
    try std.testing.expectEqualStrings("upstream-error", parsed.get("error-code").?);
    try std.testing.expectEqualStrings("Unavailable", parsed.get("error").?);
    try std.testing.expectEqualStrings("agent", parsed.get("surface").?);
    try std.testing.expect(parsed.has("json"));
}
