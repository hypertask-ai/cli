const std = @import("std");
const builtin = @import("builtin");
const json = @import("json_util.zig");

pub const testing = if (builtin.is_test) struct {
    pub var config_path: ?[]const u8 = null;
} else struct {};

pub const default_api_url = "https://api.hypertask.ai/api";
const legacy_api_url = "https://app.hypertask.ai/api";

pub const TokenSource = enum {
    saved,
    environment,
    argument,
};

pub const Config = struct {
    token: []const u8 = "",
    token_source: TokenSource = .saved,
    error_reports: bool = true,
    management_key: []const u8 = "",
    api_url: []const u8 = default_api_url,
    mission: []const u8 = "",
    profile: []const u8 = "",
    allocator: std.mem.Allocator,
    owned_token: ?[]u8 = null,
    owned_management_key: ?[]u8 = null,
    owned_api_url: ?[]u8 = null,
    owned_mission: ?[]u8 = null,
    owned_profile: ?[]u8 = null,

    pub fn deinit(self: *Config) void {
        if (self.owned_token) |value| self.allocator.free(value);
        if (self.owned_management_key) |value| self.allocator.free(value);
        if (self.owned_api_url) |value| self.allocator.free(value);
        if (self.owned_mission) |value| self.allocator.free(value);
        if (self.owned_profile) |value| self.allocator.free(value);
        self.* = undefined;
    }

    pub fn requireToken(self: *const Config) !void {
        if (self.token.len == 0) {
            std.debug.print("no token: " ++ token_hint ++ ", or pass --token / HT_TOKEN\n", .{});
            return error.NoToken;
        }
    }

    pub fn replaceToken(self: *Config, token: []const u8) !void {
        try setOwned(self.allocator, &self.owned_token, &self.token, token);
        self.token_source = .saved;
    }

    pub fn managementToken(self: *const Config) []const u8 {
        return if (self.management_key.len != 0) self.management_key else self.token;
    }
};

const FileConfig = struct {
    token: ?[]const u8 = null,
    managementKey: ?[]const u8 = null,
    apiUrl: ?[]const u8 = null,
    mission: ?[]const u8 = null,
    profile: ?[]const u8 = null,
    error_reports: bool = true,
};

const environment_token_names = [_][]const u8{
    "HYPERTASKS_JWT_TOKEN",
    "HT_AGENT_TOKEN",
    "HT_TOKEN",
};

pub const token_hint = "create or open an agent at https://app.hypertask.ai/agents, copy its token, then run: hypertask login --token <token>";
pub const recovery_hint = "Open https://app.hypertask.ai/agents. An owner can renew the SAME agent using: hypertask agents rotate-token --id <agent-id> --management-key <owner-management-key>. The old token stops working. Then run: hypertask login --token <new-token>. For environment or --token logins, replace that token at its source. Revoked tokens cannot be refreshed; do not create another identity.";

pub fn load(allocator: std.mem.Allocator, token_override: ?[]const u8, api_url_override: ?[]const u8, management_override: ?[]const u8) !Config {
    const result = try loadAllowingEmptyToken(allocator, token_override, api_url_override, management_override);
    if (result.token.len == 0) {
        var empty = result;
        empty.deinit();
        return error.NoToken;
    }
    return result;
}

pub fn loadAllowingEmptyToken(allocator: std.mem.Allocator, token_override: ?[]const u8, api_url_override: ?[]const u8, management_override: ?[]const u8) !Config {
    var result = Config{ .allocator = allocator };
    errdefer result.deinit();

    const path = try configPath(allocator);
    defer allocator.free(path);
    try loadFile(allocator, path, &result);

    if (std.mem.eql(u8, result.api_url, legacy_api_url)) {
        try setOwned(allocator, &result.owned_api_url, &result.api_url, default_api_url);
    }
    for (environment_token_names) |name| {
        if (try applyEnvironmentVariable(allocator, &result.owned_token, &result.token, name)) result.token_source = .environment;
    }
    if (try environmentVariable(allocator, "HYPERTASK_MANAGEMENT_KEY")) |value| {
        defer allocator.free(value);
        try setOwned(allocator, &result.owned_management_key, &result.management_key, value);
    }
    _ = try applyEnvironmentVariable(allocator, &result.owned_api_url, &result.api_url, "HYPERTASKS_API_URL");
    if (token_override) |value| {
        try setOwned(allocator, &result.owned_token, &result.token, value);
        result.token_source = .argument;
    }
    if (management_override) |value| try setOwned(allocator, &result.owned_management_key, &result.management_key, value);
    if (api_url_override) |value| try setOwned(allocator, &result.owned_api_url, &result.api_url, value);

    while (result.api_url.len > 0 and result.api_url[result.api_url.len - 1] == '/') {
        const trimmed = result.api_url[0 .. result.api_url.len - 1];
        try setOwned(allocator, &result.owned_api_url, &result.api_url, trimmed);
    }
    return result;
}

fn loadFile(allocator: std.mem.Allocator, path: []const u8, result: *Config) !void {
    const raw = std.fs.cwd().readFileAlloc(allocator, path, 1024 * 1024) catch return;
    defer allocator.free(raw);
    const parsed = std.json.parseFromSlice(FileConfig, allocator, raw, .{
        .ignore_unknown_fields = true,
        .allocate = .alloc_always,
    }) catch return;
    defer parsed.deinit();
    result.error_reports = parsed.value.error_reports;
    if (parsed.value.token) |value| try setOwned(allocator, &result.owned_token, &result.token, value);
    if (parsed.value.managementKey) |value| try setOwned(allocator, &result.owned_management_key, &result.management_key, value);
    if (parsed.value.apiUrl) |value| try setOwned(allocator, &result.owned_api_url, &result.api_url, value);
    if (parsed.value.mission) |value| try setOwned(allocator, &result.owned_mission, &result.mission, value);
    if (parsed.value.profile) |value| try setOwned(allocator, &result.owned_profile, &result.profile, value);
}

fn environmentVariable(allocator: std.mem.Allocator, name: []const u8) !?[]u8 {
    return std.process.getEnvVarOwned(allocator, name) catch |err| switch (err) {
        error.EnvironmentVariableNotFound => null,
        else => return err,
    };
}

fn applyEnvironmentVariable(allocator: std.mem.Allocator, owned: *?[]u8, target: *[]const u8, name: []const u8) !bool {
    const value = try environmentVariable(allocator, name);
    defer if (value) |present| allocator.free(present);
    return applyEnvironmentOverride(allocator, owned, target, value);
}

fn applyEnvironmentOverride(allocator: std.mem.Allocator, owned: *?[]u8, target: *[]const u8, value: ?[]const u8) !bool {
    const present = value orelse return false;
    if (present.len == 0) return false;
    try setOwned(allocator, owned, target, present);
    return true;
}

pub fn hasEnvironmentToken(allocator: std.mem.Allocator) !bool {
    for (environment_token_names) |name| {
        const value = try environmentVariable(allocator, name);
        defer if (value) |present| allocator.free(present);
        if (value) |present| if (present.len != 0) return true;
    }
    return false;
}

fn setOwned(allocator: std.mem.Allocator, owned: *?[]u8, target: *[]const u8, value: []const u8) !void {
    const replacement = try allocator.dupe(u8, value);
    if (owned.*) |old| allocator.free(old);
    owned.* = replacement;
    target.* = replacement;
}

pub fn configPath(allocator: std.mem.Allocator) ![]u8 {
    if (builtin.is_test) {
        if (testing.config_path) |path| return allocator.dupe(u8, path);
    }
    const home = try homeDirectory(allocator);
    defer allocator.free(home);
    return std.fs.path.join(allocator, &.{ home, ".hypertask", "config.json" });
}

fn homeDirectory(allocator: std.mem.Allocator) ![]u8 {
    for ([_][]const u8{ "HOME", "USERPROFILE" }) |name| {
        const value = try environmentVariable(allocator, name);
        if (value) |present| {
            if (present.len != 0) return present;
            allocator.free(present);
        }
    }
    return error.NoHome;
}

pub fn saveToken(existing: *const Config, token: []const u8, api_url: ?[]const u8) !void {
    try writeConfig(existing.allocator, token, existing.management_key, api_url orelse existing.api_url, existing.error_reports, existing.mission, existing.profile);
}

pub fn saveSetup(existing: *const Config, token: []const u8, api_url: []const u8, mission: []const u8, profile: []const u8) !void {
    try writeConfig(existing.allocator, token, existing.management_key, api_url, existing.error_reports, mission, profile);
}

pub fn saveManagementKey(allocator: std.mem.Allocator, management_key: []const u8) !void {
    var existing = try load(allocator, null, null, null);
    defer existing.deinit();
    try writeConfig(allocator, existing.token, management_key, existing.api_url, existing.error_reports, existing.mission, existing.profile);
}

pub fn clear(allocator: std.mem.Allocator) !void {
    var existing = try loadAllowingEmptyToken(allocator, null, null, null);
    defer existing.deinit();
    try writeConfig(allocator, "", "", default_api_url, existing.error_reports, "", "");
}

fn writeConfig(allocator: std.mem.Allocator, token: []const u8, management_key: []const u8, api_url: []const u8, error_reports: bool, mission: []const u8, profile: []const u8) !void {
    const path = try configPath(allocator);
    defer allocator.free(path);
    const directory = std.fs.path.dirname(path) orelse return error.NoHome;
    try secureConfigDirectory(directory);
    try writeConfigFile(allocator, path, token, management_key, api_url, error_reports, mission, profile);
}

fn secureConfigDirectory(path: []const u8) !void {
    std.fs.makeDirAbsolute(path) catch |err| if (err != error.PathAlreadyExists) return err;
    if (comptime std.fs.has_executable_bit) {
        var directory = try std.fs.openDirAbsolute(path, .{ .iterate = true, .no_follow = true });
        defer directory.close();
        try directory.chmod(0o700);
    }
}

fn writeConfigFile(allocator: std.mem.Allocator, path: []const u8, token: []const u8, management_key: []const u8, api_url: []const u8, error_reports: bool, mission: []const u8, profile: []const u8) !void {
    var object = try json.Object.init(allocator);
    defer object.deinit();
    if (token.len != 0) try object.string("token", token);
    if (management_key.len != 0) try object.string("managementKey", management_key);
    try object.string("apiUrl", api_url);
    if (mission.len != 0) try object.string("mission", mission);
    if (profile.len != 0) try object.string("profile", profile);
    try object.boolean("error_reports", error_reports);
    const body = try object.finish();

    const temporary_path = try std.fmt.allocPrint(allocator, "{s}.tmp-{x}", .{ path, std.crypto.random.int(u64) });
    defer allocator.free(temporary_path);
    errdefer std.fs.deleteFileAbsolute(temporary_path) catch {};

    var file = try std.fs.cwd().createFile(temporary_path, .{ .exclusive = true, .mode = 0o600 });
    var file_open = true;
    defer if (file_open) file.close();
    if (comptime std.fs.has_executable_bit) try file.chmod(0o600);
    try file.writeAll(body);
    try file.writeAll("\n");
    try file.sync();
    file.close();
    file_open = false;
    try std.fs.renameAbsolute(temporary_path, path);
}

test "config file round trips saved values" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const directory = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(directory);
    const path = try std.fs.path.join(std.testing.allocator, &.{ directory, "config.json" });
    defer std.testing.allocator.free(path);

    try writeConfigFile(std.testing.allocator, path, "saved-token", "management-key", "https://example.test/api", false, "", "");
    var loaded = Config{ .allocator = std.testing.allocator };
    defer loaded.deinit();
    try loadFile(std.testing.allocator, path, &loaded);

    try std.testing.expect(!loaded.error_reports);
    try std.testing.expectEqualStrings("saved-token", loaded.token);
    try std.testing.expectEqualStrings("management-key", loaded.management_key);
    try std.testing.expectEqualStrings("https://example.test/api", loaded.api_url);
}

test "config writes repair permissive file and directory modes" {
    if (comptime !std.fs.has_executable_bit) return;

    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const root = try tmp.dir.realpathAlloc(std.testing.allocator, ".");
    defer std.testing.allocator.free(root);
    const directory_path = try std.fs.path.join(std.testing.allocator, &.{ root, ".hypertask" });
    defer std.testing.allocator.free(directory_path);
    const config_path = try std.fs.path.join(std.testing.allocator, &.{ directory_path, "config.json" });
    defer std.testing.allocator.free(config_path);

    try std.fs.makeDirAbsolute(directory_path);
    var permissive_directory = try std.fs.openDirAbsolute(directory_path, .{ .iterate = true });
    try permissive_directory.chmod(0o777);
    permissive_directory.close();
    var permissive_file = try std.fs.cwd().createFile(config_path, .{ .mode = 0o666 });
    try permissive_file.chmod(0o666);
    permissive_file.close();

    try secureConfigDirectory(directory_path);
    try writeConfigFile(std.testing.allocator, config_path, "saved-token", "management-key", default_api_url, true, "", "");

    var secured_directory = try std.fs.openDirAbsolute(directory_path, .{ .iterate = true });
    defer secured_directory.close();
    const directory_stat = try secured_directory.stat();
    var secured_file = try std.fs.openFileAbsolute(config_path, .{});
    defer secured_file.close();
    const file_stat = try secured_file.stat();
    try std.testing.expectEqual(@as(std.fs.File.Mode, 0o700), directory_stat.mode & 0o777);
    try std.testing.expectEqual(@as(std.fs.File.Mode, 0o600), file_stat.mode & 0o777);
}

test "HT_AGENT_TOKEN counts as an environment credential" {
    var recognized = false;
    for (environment_token_names) |name| {
        if (std.mem.eql(u8, name, "HT_AGENT_TOKEN")) recognized = true;
    }
    try std.testing.expect(recognized);
}

test "environment overrides ignore empty values" {
    var owned: ?[]u8 = null;
    defer if (owned) |value| std.testing.allocator.free(value);
    var target: []const u8 = "saved";

    try std.testing.expect(!try applyEnvironmentOverride(std.testing.allocator, &owned, &target, ""));
    try std.testing.expectEqualStrings("saved", target);

    try std.testing.expect(try applyEnvironmentOverride(std.testing.allocator, &owned, &target, "replacement"));
    try std.testing.expectEqualStrings("replacement", target);
}

test "existing config without error report preference remains enabled" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(.{ .sub_path = "config.json", .data = "{\"token\":\"saved-token\"}" });
    const path = try tmp.dir.realpathAlloc(std.testing.allocator, "config.json");
    defer std.testing.allocator.free(path);
    var loaded = Config{ .allocator = std.testing.allocator };
    defer loaded.deinit();
    try loadFile(std.testing.allocator, path, &loaded);
    try std.testing.expect(loaded.error_reports);
}
