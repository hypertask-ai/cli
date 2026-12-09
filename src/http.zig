const std = @import("std");
const config = @import("config.zig");
const helper_guard = @import("helper_guard.zig");

// Command-thread status only; the reporting worker cannot overwrite it.
pub threadlocal var last_status: ?u16 = null;

pub const Response = struct {
    status: std.http.Status,
    body: []u8,
    allocator: std.mem.Allocator,

    pub fn isSuccess(self: Response) bool {
        const code = @intFromEnum(self.status);
        return code >= 200 and code < 300;
    }

    pub fn deinit(self: *Response) void {
        self.allocator.free(self.body);
        self.* = undefined;
    }
};

const RequestHeaders = struct {
    headers: [4]std.http.Header,
    count: usize,
};

fn requestPayload(method: std.http.Method, body: ?[]const u8) ?[]const u8 {
    if (body) |value| return value;
    return if (method.requestHasBody()) "" else null;
}

fn requestHeaders() std.http.Client.Request.Headers {
    return .{
        // Avoid std.http's automatic decompressor, whose fixed history buffer
        // can panic while rebasing a compressed response.
        .accept_encoding = .{ .override = "identity" },
    };
}

fn buildRequestHeaders(authorization: []const u8, body: ?[]const u8) RequestHeaders {
    var result: RequestHeaders = undefined;
    result.headers[0] = .{ .name = "Authorization", .value = authorization };
    result.headers[1] = .{ .name = "X-CLI-Version", .value = @import("version.zig").number };
    result.headers[2] = .{ .name = "User-Agent", .value = "hypertask/" ++ @import("version.zig").number };
    result.count = 3;
    if (body != null) {
        result.headers[3] = .{ .name = "Content-Type", .value = "application/json" };
        result.count = 4;
    }
    return result;
}

pub fn request(
    client: *std.http.Client,
    allocator: std.mem.Allocator,
    cfg: *const config.Config,
    method: std.http.Method,
    path_and_query: []const u8,
    body: ?[]const u8,
) !Response {
    return requestWithToken(client, allocator, cfg.api_url, cfg.token, method, path_and_query, body);
}

pub fn requestWithToken(
    client: *std.http.Client,
    allocator: std.mem.Allocator,
    api_url: []const u8,
    token: []const u8,
    method: std.http.Method,
    path_and_query: []const u8,
    body: ?[]const u8,
) !Response {
    try helper_guard.check(allocator, method, path_and_query);
    const url = try std.fmt.allocPrint(allocator, "{s}{s}", .{ api_url, path_and_query });
    defer allocator.free(url);
    const authorization = try std.fmt.allocPrint(allocator, "Bearer {s}", .{token});
    defer allocator.free(authorization);
    const headers = buildRequestHeaders(authorization, requestPayload(method, body));
    return send(client, allocator, method, url, headers.headers[0..headers.count], body);
}

fn effectivePort(uri: std.Uri) ?u16 {
    if (uri.port) |port| return port;
    if (std.ascii.eqlIgnoreCase(uri.scheme, "http")) return 80;
    if (std.ascii.eqlIgnoreCase(uri.scheme, "https")) return 443;
    return null;
}

fn sameOrigin(a: std.Uri, b: std.Uri) !bool {
    if (!std.ascii.eqlIgnoreCase(a.scheme, b.scheme)) return false;
    if (effectivePort(a) != effectivePort(b)) return false;

    var a_host_buffer: [std.Uri.host_name_max]u8 = undefined;
    var b_host_buffer: [std.Uri.host_name_max]u8 = undefined;
    const a_host = try a.getHost(&a_host_buffer);
    const b_host = try b.getHost(&b_host_buffer);
    return std.ascii.eqlIgnoreCase(a_host, b_host);
}

fn isHttpsDowngrade(from: std.Uri, to: std.Uri) bool {
    return std.ascii.eqlIgnoreCase(from.scheme, "https") and
        std.ascii.eqlIgnoreCase(to.scheme, "http");
}

fn withoutAuthorization(headers: []const std.http.Header, buffer: []std.http.Header) []const std.http.Header {
    var count: usize = 0;
    for (headers) |header| {
        if (std.ascii.eqlIgnoreCase(header.name, "Authorization")) continue;
        buffer[count] = header;
        count += 1;
    }
    return buffer[0..count];
}

fn sendRequestHead(req: *std.http.Client.Request, payload: ?[]const u8) !std.http.Client.Response {
    if (payload) |value| {
        req.transfer_encoding = .{ .content_length = value.len };
        var body_writer = try req.sendBodyUnflushed(&.{});
        try body_writer.writer.writeAll(value);
        try body_writer.end();
        try req.connection.?.flush();
    } else {
        try req.sendBodiless();
    }
    return req.receiveHead(&.{});
}

const max_rate_limit_waits: u8 = 3;
const default_rate_limit_wait_seconds: u64 = 5;
const max_rate_limit_wait_seconds: u64 = 15;

fn retryAfterHeader(head: std.http.Client.Response.Head) ?[]const u8 {
    var headers = head.iterateHeaders();
    while (headers.next()) |header| {
        if (std.ascii.eqlIgnoreCase(header.name, "Retry-After")) return header.value;
    }
    return null;
}

fn rateLimitWaitSeconds(retry_after: ?[]const u8) u64 {
    const raw = retry_after orelse return default_rate_limit_wait_seconds;
    const seconds = std.fmt.parseInt(u64, std.mem.trim(u8, raw, " \t"), 10) catch return default_rate_limit_wait_seconds;
    return std.math.clamp(seconds, 1, max_rate_limit_wait_seconds);
}

/// A throttled request may be repeated only when a second copy cannot create a
/// second resource, so only bodiless reads and deletes replay: a POST, PUT or
/// PATCH is sent once and its 429 is reported.

fn rateLimitRetryAllowed(method: std.http.Method, payload: ?[]const u8) bool {
    if (payload != null) return false;
    return switch (method) {
        .GET, .HEAD, .DELETE => true,
        else => false,
    };
}

/// Whether a response to this method and status carries a body at all.
///
/// Zig 0.15.2's `http.Method.responseHasBody` lists PUT and TRACE as bodiless
/// responses, so `Response.reader` hands back an empty reader and a server's
/// 4xx body for a PUT is dropped. Decide from the status line instead: only
/// HEAD, 1xx, 204 and 304 are bodyless by the HTTP specification.
fn responseHasBody(method: std.http.Method, status: std.http.Status) bool {
    if (method == .HEAD) return false;
    if (status.class() == .informational) return false;
    return status != .no_content and status != .not_modified;
}

/// Drive one request against an absolute URL with caller-owned headers. The
/// Hypertask bearer token is never added here, so a command can post to a
/// handler running on the author's own machine without leaking credentials.
pub fn send(
    client: *std.http.Client,
    allocator: std.mem.Allocator,
    method: std.http.Method,
    url: []const u8,
    extra_headers: []const std.http.Header,
    body: ?[]const u8,
) !Response {
    last_status = null;
    try helper_guard.checkUrl(allocator, method, url);
    var response_buffer: std.Io.Writer.Allocating = .init(allocator);
    defer response_buffer.deinit();

    const payload = requestPayload(method, body);
    const original_uri = try std.Uri.parse(url);
    var current_url = try allocator.dupe(u8, url);
    defer allocator.free(current_url);
    const redirect_buffer = try allocator.alloc(u8, 8 * 1024);
    defer allocator.free(redirect_buffer);
    const filtered_headers = try allocator.alloc(std.http.Header, extra_headers.len);
    defer allocator.free(filtered_headers);
    var redirects_remaining: u16 = 3;
    const idempotent = (method == .GET or method == .HEAD) and payload == null;
    var retry_available = idempotent;
    var rate_limit_waits_remaining: u8 = if (rateLimitRetryAllowed(method, payload)) max_rate_limit_waits else 0;

    while (true) {
        const uri = try std.Uri.parse(current_url);
        const request_extra_headers = if (try sameOrigin(original_uri, uri))
            extra_headers
        else
            withoutAuthorization(extra_headers, filtered_headers);

        // Drive the request manually instead of client.fetch: fetch's error
        // mapping unwraps a null body error on mid-body connection resets
        // (undefined behavior in ReleaseFast builds) and treats a clean early
        // close before Content-Length is satisfied as success, silently
        // returning a truncated body.
        const next_url: ?[]u8 = request: {
            var req = try client.request(method, uri, .{
                .redirect_behavior = .unhandled,
                .headers = requestHeaders(),
                .extra_headers = request_extra_headers,
            });
            defer req.deinit();
            var response = sendRequestHead(&req, payload) catch |err| {
                const connection = req.connection.?;
                connection.closing = true;
                const cause = switch (err) {
                    error.ReadFailed => connection.getReadError() orelse error.HttpTransferFailed,
                    error.WriteFailed => connection.stream_writer.err orelse err,
                    else => err,
                };
                const retryable = err == error.ReadFailed or switch (cause) {
                    error.HttpConnectionClosing,
                    error.ConnectionResetByPeer,
                    error.BrokenPipe,
                    error.HttpRequestTruncated,
                    => true,
                    else => false,
                };
                if (retry_available and retryable and req.reader.state != .received_head) {
                    retry_available = false;
                    continue;
                }
                return cause;
            };
            last_status = @intFromEnum(response.head.status);

            if (response.head.status == .too_many_requests and rate_limit_waits_remaining > 0) {
                retry_available = false;
                rate_limit_waits_remaining -= 1;
                const wait_seconds = rateLimitWaitSeconds(retryAfterHeader(response.head));
                std.debug.print("hypertask: the server is rate limiting this request; waiting {d}s before retrying\n", .{wait_seconds});
                req.connection.?.closing = true;
                std.Thread.sleep(wait_seconds * std.time.ns_per_s);
                continue;
            }

            if (payload == null and method != .HEAD and response.head.status.class() == .redirect and
                response.head.status != .not_modified)
            {
                retry_available = false;
                if (redirects_remaining == 0) return error.TooManyHttpRedirects;
                const location = response.head.location orelse return error.HttpRedirectLocationMissing;
                if (location.len > redirect_buffer.len) return error.HttpRedirectLocationOversize;
                @memcpy(redirect_buffer[0..location.len], location);
                var unused_redirect_buffer = redirect_buffer;
                const next_uri = uri.resolveInPlace(location.len, &unused_redirect_buffer) catch |err| switch (err) {
                    error.UnexpectedCharacter, error.InvalidFormat, error.InvalidPort => return error.HttpRedirectLocationInvalid,
                    error.NoSpaceLeft => return error.HttpRedirectLocationOversize,
                };
                if (isHttpsDowngrade(uri, next_uri)) return error.HttpRedirectDowngrade;
                const resolved_url = try std.fmt.allocPrint(allocator, "{f}", .{next_uri.fmt(.all)});
                errdefer allocator.free(resolved_url);

                var discard_buffer: [64]u8 = undefined;
                const redirect_reader = response.reader(&discard_buffer);
                _ = redirect_reader.discardRemaining() catch |err| switch (err) {
                    error.ReadFailed => return response.bodyErr() orelse error.HttpTransferFailed,
                };
                break :request resolved_url;
            }

            const content_encoding = response.head.content_encoding;
            const expected_length = response.head.content_length;
            const decompress_buffer: []u8 = switch (content_encoding) {
                // Zig 0.15.2's buffered flate decoder overruns its window on
                // fixed-Huffman matches. Decode directly into the growing writer.
                .identity, .deflate, .gzip => &.{},
                .zstd => try allocator.alloc(u8, std.compress.zstd.default_window_len),
                .compress => return error.UnsupportedCompressionMethod,
            };
            defer if (decompress_buffer.len != 0) allocator.free(decompress_buffer);
            var transfer_buffer: [64]u8 = undefined;
            const body_error: ?anyerror = read_body: {
                if (!responseHasBody(method, response.head.status)) break :read_body null;
                const reader = req.reader.bodyReader(&transfer_buffer, response.head.transfer_encoding, response.head.content_length);
                const written = reader.streamRemaining(&response_buffer.writer) catch |err| switch (err) {
                    error.ReadFailed => break :read_body response.bodyErr() orelse (req.connection.?.getReadError() orelse error.HttpTransferFailed),
                    else => |e| return e,
                };
                if (expected_length) |expected| if (written < expected) break :read_body error.HttpRequestTruncated;
                break :read_body null;
            };
            if (body_error) |cause| {
                req.connection.?.closing = true;
                const retryable = switch (cause) {
                    error.ConnectionResetByPeer,
                    error.HttpConnectionClosing,
                    error.HttpRequestTruncated,
                    error.HttpChunkTruncated,
                    error.EndOfStream,
                    error.HttpTransferFailed,
                    => true,
                    else => false,
                };
                if (retry_available and retryable) {
                    retry_available = false;
                    response_buffer.clearRetainingCapacity();
                    continue;
                }
                return cause;
            }

            var decoded_buffer: std.Io.Writer.Allocating = .init(allocator);
            defer decoded_buffer.deinit();
            const response_body = if (content_encoding == .identity) response_buffer.written() else decoded: {
                // Flate can probe EOF more than once; Zig's Content-Length
                // reader changes union state on the first EOF and cannot repeat it.
                var input: std.Io.Reader = .fixed(response_buffer.written());
                var decompress: std.http.Decompress = undefined;
                const decoder = decompress.init(&input, decompress_buffer, content_encoding);
                _ = decoder.streamRemaining(&decoded_buffer.writer) catch |err| switch (err) {
                    error.ReadFailed => return error.HttpTransferFailed,
                    else => |e| return e,
                };
                break :decoded decoded_buffer.written();
            };
            return .{
                .status = response.head.status,
                .body = try allocator.dupe(u8, response_body),
                .allocator = allocator,
            };
        };

        allocator.free(current_url);
        current_url = next_url.?;
        redirects_remaining -= 1;
    }
}

pub fn get(client: *std.http.Client, allocator: std.mem.Allocator, cfg: *const config.Config, path: []const u8) !Response {
    return request(client, allocator, cfg, .GET, path, null);
}

pub fn post(client: *std.http.Client, allocator: std.mem.Allocator, cfg: *const config.Config, path: []const u8, body: []const u8) !Response {
    return request(client, allocator, cfg, .POST, path, body);
}

pub fn put(client: *std.http.Client, allocator: std.mem.Allocator, cfg: *const config.Config, path: []const u8, body: []const u8) !Response {
    return request(client, allocator, cfg, .PUT, path, body);
}

pub fn patch(client: *std.http.Client, allocator: std.mem.Allocator, cfg: *const config.Config, path: []const u8, body: []const u8) !Response {
    return request(client, allocator, cfg, .PATCH, path, body);
}

pub fn delete(client: *std.http.Client, allocator: std.mem.Allocator, cfg: *const config.Config, path: []const u8, body: ?[]const u8) !Response {
    return request(client, allocator, cfg, .DELETE, path, body);
}

test "body-capable methods receive an empty payload instead of panicking" {
    try std.testing.expectEqualStrings("", requestPayload(.POST, null).?);
    try std.testing.expectEqualStrings("{}", requestPayload(.POST, "{}").?);
    try std.testing.expect(requestPayload(.GET, null) == null);
}

test "request headers identify htz with and without a JSON body" {
    const without_body = buildRequestHeaders("Bearer test", null);
    try std.testing.expectEqual(@as(usize, 3), without_body.count);
    try std.testing.expectEqualStrings("User-Agent", without_body.headers[2].name);
    try std.testing.expectEqualStrings("hypertask/" ++ @import("version.zig").number, without_body.headers[2].value);

    const with_body = buildRequestHeaders("Bearer test", "{}");
    try std.testing.expectEqual(@as(usize, 4), with_body.count);
    try std.testing.expectEqualStrings("User-Agent", with_body.headers[2].name);
    try std.testing.expectEqualStrings("hypertask/" ++ @import("version.zig").number, with_body.headers[2].value);
    try std.testing.expectEqualStrings("Content-Type", with_body.headers[3].name);
}

test "requests opt out of automatic response decompression" {
    switch (requestHeaders().accept_encoding) {
        .override => |value| try std.testing.expectEqualStrings("identity", value),
        else => return error.UnexpectedAcceptEncoding,
    }
}

test "redirect origins include scheme host and effective port" {
    const original = try std.Uri.parse("https://example.com/path");
    try std.testing.expect(try sameOrigin(original, try std.Uri.parse("https://EXAMPLE.com:443/next")));
    try std.testing.expect(!try sameOrigin(original, try std.Uri.parse("https://example.com:444/next")));
    try std.testing.expect(!try sameOrigin(original, try std.Uri.parse("https://other.example.com/next")));
    try std.testing.expect(!try sameOrigin(original, try std.Uri.parse("http://example.com/next")));
}

test "HTTPS redirects cannot downgrade to HTTP" {
    const https = try std.Uri.parse("https://example.com/start");
    const http = try std.Uri.parse("http://example.com/next");
    try std.testing.expect(isHttpsDowngrade(https, http));
    try std.testing.expect(!isHttpsDowngrade(http, https));
}

test "rate limit waits follow Retry-After within fifteen seconds" {
    try std.testing.expectEqual(@as(u64, 7), rateLimitWaitSeconds("7"));
    try std.testing.expectEqual(@as(u64, 1), rateLimitWaitSeconds("0"));
    try std.testing.expectEqual(max_rate_limit_wait_seconds, rateLimitWaitSeconds("3600"));
    try std.testing.expectEqual(@as(u64, 15), rateLimitWaitSeconds("16"));
    try std.testing.expectEqual(default_rate_limit_wait_seconds, rateLimitWaitSeconds(null));
    try std.testing.expectEqual(default_rate_limit_wait_seconds, rateLimitWaitSeconds("Wed, 21 Oct 2026 07:28:00 GMT"));
    try std.testing.expectEqual(@as(u8, 3), max_rate_limit_waits);
}

test "response bodies follow the status line rather than the method table" {
    try std.testing.expect(responseHasBody(.PUT, .too_many_requests));
    try std.testing.expect(responseHasBody(.PUT, .ok));
    try std.testing.expect(responseHasBody(.GET, .ok));
    try std.testing.expect(responseHasBody(.POST, .bad_request));
    try std.testing.expect(!responseHasBody(.HEAD, .ok));
    try std.testing.expect(!responseHasBody(.GET, .no_content));
    try std.testing.expect(!responseHasBody(.GET, .not_modified));
    try std.testing.expect(!responseHasBody(.GET, .@"continue"));
}

test "rate limit retries skip requests that could be duplicated" {
    try std.testing.expect(rateLimitRetryAllowed(.GET, null));
    try std.testing.expect(rateLimitRetryAllowed(.HEAD, null));
    try std.testing.expect(rateLimitRetryAllowed(.DELETE, null));
    // Body-carrying methods are sent once: a second copy could duplicate work
    // and a retried body read comes back truncated.
    try std.testing.expect(!rateLimitRetryAllowed(.POST, "{}"));
    try std.testing.expect(!rateLimitRetryAllowed(.PUT, ""));
    try std.testing.expect(!rateLimitRetryAllowed(.PATCH, "{}"));
    try std.testing.expect(!rateLimitRetryAllowed(.GET, "body"));
    try std.testing.expect(!rateLimitRetryAllowed(.DELETE, "body"));
    try std.testing.expect(!rateLimitRetryAllowed(.POST, null));
    try std.testing.expect(!rateLimitRetryAllowed(.PATCH, null));
}

test "HTTP success includes precisely the 2xx range" {
    for ([_]u16{ 199, 200, 204, 299, 300, 400, 500 }) |code| {
        const response = Response{ .status = @enumFromInt(code), .body = &.{}, .allocator = std.testing.allocator };
        try std.testing.expectEqual(code >= 200 and code < 300, response.isSuccess());
    }
}
