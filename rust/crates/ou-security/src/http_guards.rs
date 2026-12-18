//! HTTP hardening & abuse-prevention guards for OneUptime Axum services:
//! - `GzipRequestBody` & incremental `JsonElementTally`
//! - `MultipartFormData` strict RFC 7578 parser & limit enforcer
//! - `CaptchaVerifier` (hCaptcha `siteverify` POST client)
//! - `SameOriginRequest` (`Sec-Fetch-Site` + `Origin` + page-script header + JSON checks)
//! - `CorsConfig` & `cors_middleware` (with CloudEvents `OPTIONS` bypass)
//! - `StatusPageContentSecurityPolicy`
//! - `RedirectTarget` (same-origin redirect validation + raw query preservation)

use crate::node_env::{parse_boolean, parse_whole_number, Least};
use axum::body::Body;
use axum::http::{
    header, HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode,
};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::Json;
use bytes::Bytes;
use flate2::write::GzDecoder;
use http_body_util::{BodyExt as _, Limited};
use ou_config::EnvSource;
use ou_http_kit::trusting_process_roots;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{self, Write as _};
use std::sync::OnceLock;
use std::time::Duration;
use thiserror::Error;
use url::Url;

// ============================================================================
// 1. JsonElementTally & GzipRequestBody
// ============================================================================

/// Default ordinary request body byte cap (`1 MiB`).
pub const DEFAULT_REQUEST_BODY_BYTES: usize = 1024 * 1024;

/// Default ordinary JSON value cap (`100_000` values).
pub const DEFAULT_REQUEST_BODY_JSON_VALUES: usize = 100_000;

/// Large request body byte cap (`50 MiB`).
pub const LARGE_REQUEST_BODY_BYTES: usize = 50 * 1024 * 1024;

/// Large request JSON value cap (`1_000_000` values).
pub const LARGE_REQUEST_BODY_JSON_VALUES: usize = 1_000_000;

/// Authenticated report route JSON value cap (`8_000_000` values: probe collections
/// and `/telemetry-writer/insert`).
pub const REPORT_REQUEST_BODY_JSON_VALUES: usize = 8_000_000;

/// MCP OAuth request body byte cap (`64 KiB`).
pub const MCP_OAUTH_REQUEST_BODY_BYTES: usize = 64 * 1024;

/// Docs feedback and found-nothing report body byte cap (`2 KiB`).
pub const DOCS_REPORT_REQUEST_BODY_BYTES: usize = 2 * 1024;

/// Host collector OpAMP message body byte cap (`1 MiB`).
pub const OPAMP_MESSAGE_MAX_BYTES: usize = 1024 * 1024;

/// Route-level body byte and JSON value limits (`RequestBodyLimit.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestBodyLimit {
    /// Maximum compressed AND decompressed body bytes.
    pub bytes: usize,
    /// Maximum total JSON values (objects, arrays, strings, numbers, booleans, null).
    pub values: usize,
    /// Maximum JSON objects, arrays, and strings (including object keys).
    pub objects_arrays_and_strings: usize,
}

impl Default for RequestBodyLimit {
    fn default() -> Self {
        Self::ordinary()
    }
}

impl RequestBodyLimit {
    /// Ordinary route limit: `1 MiB` and `100_000` JSON values.
    pub const fn ordinary() -> Self {
        Self {
            bytes: DEFAULT_REQUEST_BODY_BYTES,
            values: DEFAULT_REQUEST_BODY_JSON_VALUES,
            objects_arrays_and_strings: DEFAULT_REQUEST_BODY_JSON_VALUES,
        }
    }

    /// The ordinary route limit as Node's `ORDINARY_REQUEST_BODY_LIMIT` sets it:
    /// `REQUEST_BODY_MAX_BYTES` and `REQUEST_BODY_MAX_JSON_VALUES` raise or lower
    /// [`RequestBodyLimit::ordinary`]'s 1 MiB and 100,000 values, read as
    /// `parseClampedIntegerFromEnv` reads them: a whole number above 0, held to what
    /// a large route takes (50 MiB and a million values). Anything else keeps the
    /// default, with Node's warning. They change no other route's limit.
    pub fn ordinary_from_env(env: &EnvSource) -> Self {
        // In Node's order, so their warnings are said in it.
        let bytes = parse_clamped(
            env,
            "REQUEST_BODY_MAX_BYTES",
            DEFAULT_REQUEST_BODY_BYTES,
            LARGE_REQUEST_BODY_BYTES,
        );
        let values = parse_clamped(
            env,
            "REQUEST_BODY_MAX_JSON_VALUES",
            DEFAULT_REQUEST_BODY_JSON_VALUES,
            LARGE_REQUEST_BODY_JSON_VALUES,
        );
        Self {
            bytes,
            values,
            objects_arrays_and_strings: values,
        }
    }

    /// Large route limit: `50 MiB` and `1_000_000` JSON values.
    pub const fn large() -> Self {
        Self {
            bytes: LARGE_REQUEST_BODY_BYTES,
            values: LARGE_REQUEST_BODY_JSON_VALUES,
            objects_arrays_and_strings: LARGE_REQUEST_BODY_JSON_VALUES,
        }
    }

    /// File upload route limit (`FILE_REQUEST_BODY_LIMIT`): `50 MiB` (`POST /api/file`,
    /// where a 10 MB file travels as ~36 MB of JSON numbers).
    pub const fn file() -> Self {
        Self {
            bytes: LARGE_REQUEST_BODY_BYTES,
            values: LARGE_REQUEST_BODY_BYTES.div_ceil(2),
            objects_arrays_and_strings: LARGE_REQUEST_BODY_JSON_VALUES,
        }
    }

    /// Authenticated report route limit (`REPORT_REQUEST_BODY_LIMIT`): `50 MiB` and
    /// `8_000_000` JSON values (probe collections and `/telemetry-writer/insert`).
    pub const fn report() -> Self {
        Self {
            bytes: LARGE_REQUEST_BODY_BYTES,
            values: REPORT_REQUEST_BODY_JSON_VALUES,
            objects_arrays_and_strings: REPORT_REQUEST_BODY_JSON_VALUES,
        }
    }

    /// A limit held by its byte size alone (at most one JSON value per two bytes).
    pub const fn held_by_size(bytes: usize) -> Self {
        let values = bytes.div_ceil(2);
        Self {
            bytes,
            values,
            objects_arrays_and_strings: values,
        }
    }

    /// MCP OAuth endpoint limit (`64 KiB`, `MCP_OAUTH_REQUEST_BODY_LIMIT`).
    pub const fn mcp_oauth() -> Self {
        Self::held_by_size(MCP_OAUTH_REQUEST_BODY_BYTES)
    }

    /// Docs feedback / found-nothing report limit (`2 KiB`, `DOCS_REPORT_REQUEST_BODY_LIMIT`).
    pub const fn docs_report() -> Self {
        Self::held_by_size(DOCS_REPORT_REQUEST_BODY_BYTES)
    }

    /// Host collector OpAMP message limit (`1 MiB`, `OPAMP_REQUEST_BODY_LIMIT`).
    pub const fn opamp() -> Self {
        Self::held_by_size(OPAMP_MESSAGE_MAX_BYTES)
    }
}

struct CompiledBodyRoutePattern {
    segments: Vec<String>,
    is_prefix: bool,
    limit: RequestBodyLimit,
    reads_body_after_authentication: bool,
    specificity: usize,
}

fn path_segments_lower(path: &str) -> Vec<String> {
    path.to_ascii_lowercase()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

fn build_body_route_patterns() -> HashMap<String, Vec<CompiledBodyRoutePattern>> {
    let mut by_first: HashMap<String, Vec<CompiledBodyRoutePattern>> = HashMap::new();

    let mut add = |prefixes: &[&str],
                   paths: &[&str],
                   limit: RequestBodyLimit,
                   reads_body_after_authentication: bool| {
        for prefix in prefixes {
            for path in paths {
                let full = format!("{prefix}{path}");
                let mut segments = path_segments_lower(&full);
                let is_prefix = segments.last().is_some_and(|s| s == "*");
                if is_prefix {
                    segments.pop();
                }
                let literal_segments = segments.iter().filter(|s| !s.starts_with(':')).count();
                let specificity = literal_segments * 2 + usize::from(!is_prefix);
                let first = segments.first().cloned().unwrap_or_default();
                by_first
                    .entry(first)
                    .or_default()
                    .push(CompiledBodyRoutePattern {
                        segments,
                        is_prefix,
                        limit,
                        reads_body_after_authentication,
                        specificity,
                    });
            }
        }
    };

    const ROOT_ONLY: &[&str] = &[""];
    const TELEMETRY_PREFIXES: &[&str] = &["/telemetry", ""];
    const PROBE_PREFIXES: &[&str] = &["/probe-ingest", "/ingestor", ""];
    const SERVER_MONITOR_PREFIXES: &[&str] = &["/server-monitor-ingest", ""];
    const INCOMING_REQUEST_PREFIXES: &[&str] = &["/incoming-request-ingest", ""];
    const IDENTITY_PREFIXES: &[&str] = &["/api/identity", ""];

    // LARGE_REQUEST_BODY_ROUTES (packages/Common/Server/Utils/RequestBodyLimit.ts)
    add(ROOT_ONLY, &["/api/file"], RequestBodyLimit::file(), false);
    add(
        TELEMETRY_PREFIXES,
        &[
            "/pyroscope/ingest",
            "/source-maps/v1/upload",
            "/dsyms/v1/upload",
        ],
        RequestBodyLimit::large(),
        true,
    );
    add(
        TELEMETRY_PREFIXES,
        &[
            "/fluentd/v1/logs",
            "/syslog/v1/logs",
            "/kubernetes-cost/ingest",
            "/change-events/v1/ingest",
            "/openlineage/api/v1/lineage",
            "/dbt/v1/artifacts",
            "/android-agent/v1/log-sessions",
            "/pyroscope/push.v1.PusherService/Push",
            "/fivetran/v1/webhook/:ingestionKeyId",
            "/airbyte/v1/webhook/:ingestionKey",
        ],
        RequestBodyLimit::large(),
        true,
    );
    add(
        PROBE_PREFIXES,
        &[
            "/probe/vmware/collection",
            "/probe/openstack/collection",
            "/probe/xcp-ng/collection",
            "/probe/storage-array/collection",
            "/probe/host/collection",
        ],
        RequestBodyLimit::report(),
        true,
    );
    add(
        ROOT_ONLY,
        &["/telemetry-writer/insert"],
        RequestBodyLimit::report(),
        true,
    );
    add(
        ROOT_ONLY,
        &["/probe-ingest/*", "/ingestor/*", "/probe/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &["/incoming-email/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        SERVER_MONITOR_PREFIXES,
        &["/server-monitor/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        INCOMING_REQUEST_PREFIXES,
        &["/incoming-request/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        TELEMETRY_PREFIXES,
        &["/security-events/v1/ingest"],
        RequestBodyLimit::large(),
        true,
    );
    add(
        ROOT_ONLY,
        &["/workflow/*", "/api/huntress/webhook/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &[
            "/runbook/*",
            "/runner-ingest/*",
            "/runbook-agent-ingest/*",
            "/kubernetes-ai-agent-ingest/*",
            "/resource-ai-agent-ingest/*",
            "/api/ai-agent-data/*",
            "/api/ai-agent-task/*",
            "/api/ai-agent-task-log/*",
        ],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &["/api/notification/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &[
            "/api/form/public/:shareKey/submit",
            "/api/form/custom-domain/submit",
        ],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &[
            "/api/tool-import/upload",
            "/api/security-watchlist/import",
            "/api/incident-video-call/:callId/transcript",
        ],
        RequestBodyLimit::large(),
        false,
    );
    for crud_path in [
        "/status-page",
        "/status-page-subscriber-notification-template",
        "/dashboard",
    ] {
        let create = format!("/api{crud_path}");
        let by_id = format!("/api{crud_path}/:id");
        let update_item = format!("/api{crud_path}/:id/update-item");
        add(
            ROOT_ONLY,
            &[&create, &by_id, &update_item],
            RequestBodyLimit::large(),
            false,
        );
    }
    add(
        IDENTITY_PREFIXES,
        &["/scim/*", "/status-page-scim/*"],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &[
            "/api/github/webhook",
            "/api/gitlab/webhook",
            "/api/gitlab/webhook/:codeRepositoryId",
            "/api/forgejo/webhook",
            "/api/forgejo/webhook/:codeRepositoryId",
            "/api/gitea/webhook",
            "/api/gitea/webhook/:codeRepositoryId",
            "/api/billing/webhook",
        ],
        RequestBodyLimit::large(),
        false,
    );
    add(
        ROOT_ONLY,
        &["/api/status-page/custom-domain-readiness/:proof"],
        RequestBodyLimit::large(),
        true,
    );

    // SMALL_REQUEST_BODY_ROUTES
    add(
        ROOT_ONLY,
        &["/mcp/oauth/*"],
        RequestBodyLimit::mcp_oauth(),
        false,
    );
    add(
        ROOT_ONLY,
        &["/docs/feedback", "/docs/search/found-nothing"],
        RequestBodyLimit::docs_report(),
        false,
    );
    add(
        TELEMETRY_PREFIXES,
        &["/opamp/v1"],
        RequestBodyLimit::opamp(),
        true,
    );

    by_first
}

fn body_route_patterns() -> &'static HashMap<String, Vec<CompiledBodyRoutePattern>> {
    static PATTERNS: OnceLock<HashMap<String, Vec<CompiledBodyRoutePattern>>> = OnceLock::new();
    PATTERNS.get_or_init(build_body_route_patterns)
}

fn pattern_matches(pattern: &CompiledBodyRoutePattern, segments: &[String]) -> bool {
    let length_ok = if pattern.is_prefix {
        segments.len() >= pattern.segments.len()
    } else {
        segments.len() == pattern.segments.len()
    };
    if !length_ok {
        return false;
    }
    pattern
        .segments
        .iter()
        .zip(segments.iter())
        .all(|(pat, actual)| pat.starts_with(':') || pat == actual)
}

fn find_body_route_pattern(path: &str) -> Option<&'static CompiledBodyRoutePattern> {
    let segments = path_segments_lower(path);
    let first = segments.first().map_or("", String::as_str);
    let candidates = body_route_patterns().get(first)?;
    let mut best: Option<&CompiledBodyRoutePattern> = None;
    for pattern in candidates {
        if pattern_matches(pattern, &segments)
            && best.is_none_or(|current| pattern.specificity > current.specificity)
        {
            best = Some(pattern);
        }
    }
    best
}

/// The [`RequestBodyLimit`] a request's path is held to (`getRequestBodyLimit` in
/// `RequestBodyLimit.ts`): matched case-insensitively and with or without trailing
/// slashes. Unlisted paths take `ordinary` (which honors `REQUEST_BODY_MAX_BYTES`);
/// listed large and small routes keep their own limits.
pub fn request_body_limit_for_path(path: &str, ordinary: RequestBodyLimit) -> RequestBodyLimit {
    find_body_route_pattern(path).map_or(ordinary, |pattern| pattern.limit)
}

/// Whether `path`'s route checks its caller's credential before reading its body
/// (`readsBodyAfterAuthentication` in `RequestBodyLimit.ts`).
pub fn reads_body_after_authentication(path: &str) -> bool {
    find_body_route_pattern(path).is_some_and(|pattern| pattern.reads_body_after_authentication)
}

/// Whether `path` is a compatible observability ingest endpoint (`isCompatibleIngestPath`
/// in `CompatibleIngest.ts`: Prometheus remote write, Loki, Splunk HEC, Datadog, Sentry),
/// matched case-insensitively with or without `/telemetry` prefix or trailing slashes.
pub fn is_compatible_ingest_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let trimmed = if lower.len() > 1 {
        let stripped = lower.trim_end_matches('/');
        if stripped.is_empty() {
            "/"
        } else {
            stripped
        }
    } else {
        lower.as_str()
    };
    let normalized = trimmed
        .strip_prefix("/telemetry")
        .filter(|rest| rest.starts_with('/'))
        .unwrap_or(trimmed);

    if matches!(
        normalized,
        "/prometheus/api/v1/write" | "/loki/api/v1/push" | "/api/v2/logs"
    ) {
        return true;
    }
    if normalized == "/services/collector" || normalized.starts_with("/services/collector/") {
        return true;
    }
    if normalized.strip_prefix("/datadog").is_some_and(|dd| {
        matches!(
            dd,
            "/api/v2/logs"
                | "/api/v1/series"
                | "/api/v2/series"
                | "/api/beta/sketches"
                | "/api/v1/check_run"
                | "/api/v1/validate"
                | "/intake"
                | "/api/v1/metadata"
                | "/api/v0.2/traces"
                | "/api/v0.2/stats"
                | "/v0.3/traces"
                | "/v0.4/traces"
                | "/v0.5/traces"
        )
    }) {
        return true;
    }
    normalized
        .strip_prefix("/sentry/api/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(project_id, tail)| {
            !project_id.is_empty() && matches!(tail, "envelope" | "store")
        })
}

/// Whether `path` reads its own request body directly (`isIngestRequestPath` in
/// `IngestRequestPath.ts`: OTLP, Session Replay, Vercel log drain, AWS Firehose /
/// GCP Pub/Sub cloud streams, compatible ingest endpoints, and routes with
/// `reads_body_after_authentication`).
pub fn is_ingest_request_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let trimmed = if lower.len() > 1 {
        let stripped = lower.trim_end_matches('/');
        if stripped.is_empty() {
            "/"
        } else {
            stripped
        }
    } else {
        lower.as_str()
    };
    if trimmed.contains("/otlp/v1/") || trimmed.contains("/session-replay/v1/") {
        return true;
    }
    if trimmed == "/vercel/v1/logs" || trimmed.ends_with("/telemetry/vercel/v1/logs") {
        return true;
    }
    let without_telemetry = trimmed
        .strip_prefix("/telemetry")
        .filter(|rest| rest.starts_with('/'))
        .unwrap_or(trimmed);
    if matches!(
        without_telemetry,
        "/aws-firehose/v1/metrics" | "/aws-firehose/v1/logs" | "/gcp-pubsub/v1/logs"
    ) {
        return true;
    }
    is_compatible_ingest_path(trimmed) || reads_body_after_authentication(trimmed)
}

/// `parseClampedIntegerFromEnv(name, default, ceiling)`: the whole number above 0
/// that `name` is set to, at most `ceiling`.
fn parse_clamped(env: &EnvSource, name: &str, default: usize, ceiling: usize) -> usize {
    let value = parse_whole_number(env, name, default as u64, Least::MoreThanZero);
    usize::try_from(value).map_or(ceiling, |value| value.min(ceiling))
}

/// Which JSON element ceiling was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonElementLimit {
    /// Total JSON values exceeded `values`.
    Values,
    /// Objects, arrays, and strings exceeded `objects_arrays_and_strings`.
    ObjectsArraysAndStrings,
}

/// Snapshot of counts recorded by `JsonElementTally`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonElementTallyCount {
    /// Total JSON values seen so far.
    pub values: usize,
    /// Objects, arrays, and strings seen so far.
    pub objects_arrays_and_strings: usize,
    /// Which ceiling was exceeded, or `None` if still within limits.
    pub passed: Option<JsonElementLimit>,
}

/// Streaming incremental JSON value counter (`JsonElementCount.ts` parity).
///
/// Works identically regardless of how UTF-8 bytes are chunked (inside strings,
/// across escaped quotes, or inside numeric/boolean literals).
#[derive(Debug, Clone)]
pub struct JsonElementTally {
    max_values: usize,
    max_objects_arrays_and_strings: usize,
    values: usize,
    objects_arrays_and_strings: usize,
    passed: Option<JsonElementLimit>,
    in_string: bool,
    backslashes: usize,
    in_literal: bool,
}

impl JsonElementTally {
    /// Creates a new tally enforcing `limit`.
    pub fn new(limit: RequestBodyLimit) -> Self {
        Self {
            max_values: limit.values,
            max_objects_arrays_and_strings: limit.objects_arrays_and_strings,
            values: 0,
            objects_arrays_and_strings: 0,
            passed: None,
            in_string: false,
            backslashes: 0,
            in_literal: false,
        }
    }

    /// Returns the current counts and whether a limit was passed.
    pub fn count(&self) -> JsonElementTallyCount {
        JsonElementTallyCount {
            values: self.values,
            objects_arrays_and_strings: self.objects_arrays_and_strings,
            passed: self.passed,
        }
    }

    /// Feeds a chunk of UTF-8 JSON bytes into the tally.
    /// Returns `false` immediately once any limit is exceeded.
    pub fn add(&mut self, bytes: &[u8]) -> bool {
        if self.passed.is_some() {
            return false;
        }

        let mut i = 0;
        while i < bytes.len() {
            if self.in_string {
                i = self.skip_string_bytes(bytes, i);
                continue;
            }

            let code = bytes[i];
            if self.in_literal {
                if !ends_json_literal(code) {
                    i += 1;
                    continue;
                }
                self.in_literal = false;
            }

            if !self.count_byte(code) {
                return false;
            }
            i += 1;
        }
        true
    }

    fn count_byte(&mut self, code: u8) -> bool {
        if is_json_separator(code) {
            return true;
        }
        if code == b'"' {
            self.in_string = true;
            self.backslashes = 0;
            return self.record_value(true);
        }
        if code == b'{' || code == b'[' {
            return self.record_value(true);
        }
        self.in_literal = true;
        self.record_value(false)
    }

    fn record_value(&mut self, is_obj_arr_or_str: bool) -> bool {
        self.values += 1;
        if is_obj_arr_or_str {
            self.objects_arrays_and_strings += 1;
        }
        if self.values > self.max_values {
            self.passed = Some(JsonElementLimit::Values);
            return false;
        }
        if self.objects_arrays_and_strings > self.max_objects_arrays_and_strings {
            self.passed = Some(JsonElementLimit::ObjectsArraysAndStrings);
            return false;
        }
        true
    }

    fn skip_string_bytes(&mut self, bytes: &[u8], start: usize) -> usize {
        let mut from = start;
        loop {
            let rel_quote = bytes[from..].iter().position(|&b| b == b'"');
            let Some(rel) = rel_quote else {
                let run = trailing_backslashes(bytes, bytes.len(), from);
                self.backslashes = if run == bytes.len() - from {
                    self.backslashes + run
                } else {
                    run
                };
                return bytes.len();
            };

            let quote = from + rel;
            let run = trailing_backslashes(bytes, quote, from);
            let total = if run == quote - from {
                self.backslashes + run
            } else {
                run
            };
            self.backslashes = 0;

            if total % 2 == 0 {
                self.in_string = false;
                return quote + 1;
            }
            from = quote + 1;
        }
    }
}

fn trailing_backslashes(bytes: &[u8], pos: usize, floor: usize) -> usize {
    let mut run = 0;
    let mut idx = pos;
    while idx > floor && bytes[idx - 1] == b'\\' {
        run += 1;
        idx -= 1;
    }
    run
}

fn is_json_separator(code: u8) -> bool {
    matches!(
        code,
        b',' | b':' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
    )
}

fn ends_json_literal(code: u8) -> bool {
    is_json_separator(code) || matches!(code, b'{' | b'[' | b'"')
}

/// Returns `true` for `application/json` or `application/*+json` content types
/// (matching `GzipRequestBody.ts`).
pub fn is_json_body_content_type(content_type: Option<&str>) -> bool {
    let Some(raw) = content_type else {
        return false;
    };
    let media_type = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media_type == "application/json"
        || (media_type.starts_with("application/") && media_type.ends_with("+json"))
}

/// Errors produced while inflating a `Content-Encoding: gzip` request body, each
/// said in the words `RequestBodyRefusal.ts` gives it.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum GzipBodyError {
    /// Compressed or decompressed payload exceeded `RequestBodyLimit.bytes` (`413`).
    #[error("{}", too_large_message(*limit))]
    TooLarge {
        /// Configured byte cap.
        limit: usize,
    },
    /// Decompressed JSON body exceeded a `RequestBodyLimit` value cap (`413`).
    #[error("{}", too_many_json_values_message(*passed, *limit))]
    TooManyJsonValues {
        /// Which of the two ceilings it passed.
        passed: JsonElementLimit,
        /// That ceiling.
        limit: usize,
    },
    /// Invalid or truncated gzip stream (`400`).
    #[error(
        "The request body is not the gzip or deflate data its Content-Encoding header says it is, so this did not finish. Compress the body as the header says, or send it uncompressed without the header."
    )]
    CorruptGzip,
}

/// Node's `NO_BREAK_SPACE`, between a number and its unit.
const NO_BREAK_SPACE: char = '\u{a0}';

/// What a body over `limit` bytes is told: `tooLargeForOneUptime` at the App's own
/// 50 MiB, and `getTooLargeForRouteMessage` below it.
pub fn request_body_too_large_message(limit: usize) -> String {
    too_large_message(limit)
}

/// Node's JSON `413 Payload Too Large` refusal (`StartServer.ts` /
/// `RequestBodyRefusal.ts`): `{"error": ...}` with `Connection: close`.
pub fn request_body_too_large_response(limit: usize) -> Response<Body> {
    let mut resp = (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(serde_json::json!({ "error": too_large_message(limit) })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    resp
}

/// What a request whose body stopped coming before it was all in is told
/// (`REQUEST_BODY_REFUSAL_MESSAGES.cutOff`, raw-body's `request.aborted`).
const BODY_CUT_OFF_MESSAGE: &str =
    "The request body did not arrive in full, so this did not finish. Send the request again.";

/// Node's `400` for a body that stopped coming before it was all in (`request.aborted`):
/// `{"error": ...}` with `Connection: close`.
fn body_cut_off_response() -> Response<Body> {
    let mut resp = (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": BODY_CUT_OFF_MESSAGE })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    resp
}

/// What a body over `limit` bytes is told: `tooLargeForOneUptime` at the App's own
/// 50 MiB, and `getTooLargeForRouteMessage` below it.
fn too_large_message(limit: usize) -> String {
    if limit == LARGE_REQUEST_BODY_BYTES {
        return "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file.".to_string();
    }
    format!(
        "What was sent is larger than the {} OneUptime takes in one request to this address, so this did not finish. Try again with less at once.",
        describe_body_limit(limit)
    )
}

/// `describeBodyLimit`: mebibytes to one decimal place without a trailing `.0`,
/// or else whole kibibytes, at least one.
fn describe_body_limit(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB {
        // `Number((bytes / MIB).toFixed(1))`: tenths, a half rounded up. Ten times a
        // byte count over a power of two is exact, so this rounds as `toFixed` does.
        let tenths = (bytes as f64 * 10.0 / MIB as f64).round();
        return format!("{}{NO_BREAK_SPACE}MB", tenths / 10.0);
    }
    format!(
        "{}{NO_BREAK_SPACE}KB",
        (bytes.saturating_add(512) / 1024).max(1)
    )
}

/// `getTooManyJsonValuesMessage`, with `describeCount`'s `en-US` digit grouping.
fn too_many_json_values_message(passed: JsonElementLimit, limit: usize) -> String {
    let what = match passed {
        JsonElementLimit::ObjectsArraysAndStrings => "JSON objects, arrays and strings",
        JsonElementLimit::Values => "JSON values (objects, arrays, strings and numbers)",
    };
    let digits = limit.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!(
        "The request body holds more than {grouped} {what}, the most OneUptime reads in one request to this address, so this did not finish. Send less in each request."
    )
}

impl IntoResponse for GzipBodyError {
    fn into_response(self) -> Response<Body> {
        let status = match self {
            Self::TooLarge { .. } | Self::TooManyJsonValues { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::CorruptGzip => StatusCode::BAD_REQUEST,
        };
        let mut resp = (
            status,
            Json(serde_json::json!({ "error": self.to_string() })),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        resp
    }
}

/// The refusal of a body whose tally passed one of its ceilings: the one it passed.
fn too_many_json_values(tally: &JsonElementTally) -> GzipBodyError {
    let (passed, limit) = match tally.count().passed {
        Some(JsonElementLimit::ObjectsArraysAndStrings) => (
            JsonElementLimit::ObjectsArraysAndStrings,
            tally.max_objects_arrays_and_strings,
        ),
        _ => (JsonElementLimit::Values, tally.max_values),
    };
    GzipBodyError::TooManyJsonValues { passed, limit }
}

struct LimitedDecompressWriter {
    max_bytes: usize,
    buf: Vec<u8>,
    tally: Option<JsonElementTally>,
    exceeded: Option<GzipBodyError>,
}

impl LimitedDecompressWriter {
    fn new(limit: RequestBodyLimit, count_json: bool) -> Self {
        Self {
            max_bytes: limit.bytes,
            buf: Vec::new(),
            tally: count_json.then(|| JsonElementTally::new(limit)),
            exceeded: None,
        }
    }

    /// Why writing through the decoder failed: the limit this writer refused at, or
    /// else a stream that is not valid gzip.
    fn failure(&mut self) -> GzipBodyError {
        self.exceeded.take().unwrap_or(GzipBodyError::CorruptGzip)
    }
}

impl io::Write for LimitedDecompressWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.max_bytes {
            self.exceeded = Some(GzipBodyError::TooLarge {
                limit: self.max_bytes,
            });
            return Err(io::Error::other("decompressed limit exceeded"));
        }
        if let Some(ref mut tally) = self.tally {
            if !tally.add(data) {
                self.exceeded = Some(too_many_json_values(tally));
                return Err(io::Error::other("json value limit exceeded"));
            }
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Streaming gzip request body middleware configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GzipRequestBody {
    /// Compressed, decompressed, and JSON-value ceilings.
    pub limit: RequestBodyLimit,
}

impl GzipRequestBody {
    /// Creates a `GzipRequestBody` guard with an explicit `RequestBodyLimit`.
    pub const fn new(limit: RequestBodyLimit) -> Self {
        Self { limit }
    }

    /// Inflates a compressed byte slice under both compressed and decompressed caps
    /// plus incremental `JsonElementTally` when `is_json` is `true`.
    pub fn inflate_bytes(
        &self,
        compressed: &[u8],
        is_json: bool,
    ) -> Result<Vec<u8>, GzipBodyError> {
        if compressed.is_empty() {
            return Ok(Vec::new());
        }
        if compressed.len() > self.limit.bytes {
            return Err(GzipBodyError::TooLarge {
                limit: self.limit.bytes,
            });
        }

        let writer = LimitedDecompressWriter::new(self.limit, is_json);
        let mut decoder = GzDecoder::new(writer);

        // Feed in 16 KiB slices so decompression bombs abort immediately without allocating full output.
        for chunk in compressed.chunks(16 * 1024) {
            if decoder.write_all(chunk).is_err() {
                return Err(decoder.get_mut().failure());
            }
        }
        Self::finish(decoder)
    }

    /// Ends the stream (checking gzip's trailer) and hands back what it inflated to.
    fn finish(mut decoder: GzDecoder<LimitedDecompressWriter>) -> Result<Vec<u8>, GzipBodyError> {
        if decoder.try_finish().is_err() {
            return Err(decoder.get_mut().failure());
        }
        Ok(std::mem::take(&mut decoder.get_mut().buf))
    }

    /// Streams an Axum HTTP `Body`, enforcing compressed cap, decompressed cap, and
    /// incremental JSON value count chunk-by-chunk.
    pub async fn inflate_body(
        &self,
        mut body: Body,
        declared_content_length: Option<usize>,
        is_json: bool,
    ) -> Result<Vec<u8>, GzipBodyError> {
        if let Some(declared) = declared_content_length {
            if declared > self.limit.bytes {
                return Err(GzipBodyError::TooLarge {
                    limit: self.limit.bytes,
                });
            }
        }

        let writer = LimitedDecompressWriter::new(self.limit, is_json);
        let mut decoder = GzDecoder::new(writer);
        let mut compressed_bytes: usize = 0;

        while let Some(frame_res) = body.frame().await {
            let Ok(frame) = frame_res else {
                return Err(GzipBodyError::CorruptGzip);
            };
            // A trailers frame holds no data: it inflates to nothing, as an empty chunk does.
            let chunk = frame.into_data().unwrap_or_default();
            compressed_bytes = compressed_bytes.saturating_add(chunk.len());
            if compressed_bytes > self.limit.bytes {
                return Err(GzipBodyError::TooLarge {
                    limit: self.limit.bytes,
                });
            }
            if decoder.write_all(&chunk).is_err() {
                return Err(decoder.get_mut().failure());
            }
        }

        if compressed_bytes == 0 {
            return Ok(Vec::new());
        }
        Self::finish(decoder)
    }

    /// Reads a JSON body that is not compressed before its route does, as Node's JSON parser
    /// read every one before routing (`createJsonBodyParserOptions`' verify,
    /// `RequestBodyJson`, #10183): held to the limit as it comes, and its values counted over
    /// its bytes, so no route parses JSON holding more values than it reads. A refusal is the
    /// answer: `413` in Node's words past either limit, `400` for a body that stopped coming
    /// before it was all in.
    pub async fn read_json_body(&self, mut body: Body) -> Result<Bytes, Response<Body>> {
        let mut tally = JsonElementTally::new(self.limit);
        let mut read: Vec<u8> = Vec::new();
        while let Some(frame) = body.frame().await {
            let Ok(frame) = frame else {
                return Err(body_cut_off_response());
            };
            // A trailers frame holds no data.
            let Ok(chunk) = frame.into_data() else {
                continue;
            };
            if read.len().saturating_add(chunk.len()) > self.limit.bytes {
                return Err(GzipBodyError::TooLarge {
                    limit: self.limit.bytes,
                }
                .into_response());
            }
            if !tally.add(&chunk) {
                return Err(too_many_json_values(&tally).into_response());
            }
            read.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(read))
    }

    /// Axum middleware transparently inflating `Content-Encoding: gzip` request bodies
    /// with decompression-bomb protection (`413` + `Connection: close`, or `400` on corrupt gzip).
    ///
    /// A body is gzip as Node's `isGzip` (`AppBodyParsers.ts`) reads it: the
    /// `Content-Encoding` Node's HTTP parser hands over, every value joined with
    /// `", "`, *includes* `gzip`, case and all. So `x-gzip` and `gzip, br` are
    /// inflated, and `GZIP` is not.
    ///
    /// A JSON body that is not compressed is read here, and its values counted, before the
    /// route sees it ([`Self::read_json_body`]), as Node's JSON parser read it. Any other body
    /// is held to the limit as it is read, as Node's body parsers held every body before
    /// routing (`RequestBodyParser`), whether it says its length or not: whatever reads it after
    /// this - an extractor, a webhook's signature check over its bytes - stops at the chunk
    /// that passes the limit, with the rest unread.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        let is_gzip = req
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|value| value.as_bytes().windows(4).any(|word| word == b"gzip"));

        if !is_gzip {
            let is_json = is_json_body_content_type(
                req.headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
            );
            if is_json {
                let (parts, body) = req.into_parts();
                return match self.read_json_body(body).await {
                    Ok(read) => next.run(Request::from_parts(parts, Body::from(read))).await,
                    Err(refusal) => refusal,
                };
            }
            let limit = self.limit.bytes;
            let held = req.map(|body| Body::new(Limited::new(body, limit)));
            return next.run(held).await;
        }

        let (mut parts, body) = req.into_parts();
        let declared_len = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<usize>().ok());
        let is_json = is_json_body_content_type(
            parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
        );

        match self.inflate_body(body, declared_len, is_json).await {
            Ok(inflated) => {
                parts.headers.remove(header::CONTENT_ENCODING);
                parts
                    .headers
                    .insert(header::CONTENT_LENGTH, HeaderValue::from(inflated.len()));
                let rebuilt = Request::from_parts(parts, Body::from(inflated));
                next.run(rebuilt).await
            }
            Err(err) => err.into_response(),
        }
    }
}

// ============================================================================
// 2. MultipartFormData
// ============================================================================

/// Default maximum single file size in multipart bodies (`50 MiB`).
pub const MAX_MULTIPART_FILE_BYTES: usize = 50 * 1024 * 1024;

/// Default maximum single field value size in multipart bodies (`25 MiB`).
pub const MAX_MULTIPART_FIELD_BYTES: usize = 25 * 1024 * 1024;

/// Shared ceiling on uploaded file count per multipart request (`50`).
pub const MAX_MULTIPART_FILES: usize = 50;

/// Shared ceiling on non-file fields per multipart request (`200`).
pub const MAX_MULTIPART_FIELDS: usize = 200;

/// Maximum bracket nesting depth allowed in multipart field names (`0`).
pub const MAX_MULTIPART_FIELD_NESTING_DEPTH: usize = 0;

/// Hardened multipart parser limits (`MultipartFormData.ts` parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultipartLimits {
    /// Inclusive max bytes per uploaded file (default `50 MiB`).
    pub max_file_size: usize,
    /// Inclusive max bytes per non-file text field (default `25 MiB`).
    pub max_field_size: usize,
    /// Inclusive max uploaded files (default `50`, downward-clampable only).
    pub max_files: usize,
    /// Inclusive max text fields (default `200`).
    pub max_fields: usize,
    /// Inclusive max total parts (`max_files + max_fields`).
    pub max_parts: usize,
    /// Maximum bracket nesting depth in field names (default `0`).
    pub max_field_nesting_depth: usize,
    /// Maximum total raw multipart body bytes (default `50 MiB`).
    pub max_body_bytes: usize,
}

impl Default for MultipartLimits {
    fn default() -> Self {
        Self {
            max_file_size: MAX_MULTIPART_FILE_BYTES,
            max_field_size: MAX_MULTIPART_FIELD_BYTES,
            max_files: MAX_MULTIPART_FILES,
            max_fields: MAX_MULTIPART_FIELDS,
            max_parts: MAX_MULTIPART_FILES + MAX_MULTIPART_FIELDS,
            max_field_nesting_depth: MAX_MULTIPART_FIELD_NESTING_DEPTH,
            max_body_bytes: MAX_MULTIPART_FILE_BYTES,
        }
    }
}

impl MultipartLimits {
    /// Clamps `max_files` strictly downward into `1..=MAX_MULTIPART_FILES` (never widens
    /// above the shared ceiling) and recalculates `max_parts = clamped + max_fields`.
    pub fn with_max_files(mut self, requested_max_files: usize) -> Self {
        let clamped = requested_max_files.clamp(1, MAX_MULTIPART_FILES);
        self.max_files = clamped;
        self.max_parts = clamped + self.max_fields;
        self
    }
}

/// Parsed non-file field from a `multipart/form-data` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartField {
    /// Form field name.
    pub name: String,
    /// UTF-8 field value.
    pub value: String,
}

/// Parsed uploaded file from a `multipart/form-data` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartFile {
    /// Form field name.
    pub field_name: String,
    /// Original client filename.
    pub file_name: String,
    /// Part `Content-Type` (defaults to `application/octet-stream`).
    pub content_type: String,
    /// Raw file bytes.
    pub data: Bytes,
}

/// Complete parsed multipart payload inserted into request extensions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMultipart {
    /// Non-file form fields.
    pub fields: Vec<MultipartField>,
    /// Uploaded files.
    pub files: Vec<MultipartFile>,
}

/// Errors produced by `MultipartFormData` parsing & limit enforcement.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MultipartError {
    /// A configured multipart size, count, or nesting ceiling was exceeded (`413`).
    #[error("Multipart request rejected: {code}.")]
    LimitExceeded {
        /// Exact Multer-compatible limit code (e.g. `LIMIT_FILE_SIZE`, `LIMIT_FILE_COUNT`).
        code: &'static str,
    },
    /// The whole body is over the route's byte limit (`413`), refused as the body
    /// reader in front of multer refuses it, in `RequestBodyRefusal.ts`'s words.
    #[error("{}", too_large_message(*limit))]
    TooLarge {
        /// The route's byte limit.
        limit: usize,
    },
    /// Malformed `Content-Type`, missing boundary, invalid headers, or truncated body
    /// (`400`): busboy's own words for what went wrong, which Node keeps out of its
    /// answer and answers with `multipartMalformed` instead.
    #[error(
        "The request body is not the multipart form its Content-Type header says it is, so this did not finish. Check the body and the boundary its Content-Type names, then send the request again."
    )]
    Malformed(String),
}

impl IntoResponse for MultipartError {
    fn into_response(self) -> Response<Body> {
        let status = match self {
            Self::LimitExceeded { .. } | Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Malformed(_) => StatusCode::BAD_REQUEST,
        };
        (
            status,
            Json(serde_json::json!({ "error": self.to_string() })),
        )
            .into_response()
    }
}

/// Hardened `multipart/form-data` parser & Axum middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MultipartFormData {
    /// Active size, count, and nesting limits.
    pub limits: MultipartLimits,
}

impl MultipartFormData {
    /// Creates a parser/middleware with explicit `MultipartLimits`.
    pub const fn new(limits: MultipartLimits) -> Self {
        Self { limits }
    }

    /// Parses a `multipart/form-data` body under `self.limits`.
    pub fn parse(
        &self,
        content_type: Option<&str>,
        body: &[u8],
    ) -> Result<ParsedMultipart, MultipartError> {
        // The body is read, and held to its limit, before busboy reads its boundary.
        if body.len() > self.limits.max_body_bytes {
            return Err(MultipartError::TooLarge {
                limit: self.limits.max_body_bytes,
            });
        }
        let boundary = extract_multipart_boundary(content_type)?;

        let delim = format!("--{boundary}");
        let delim_bytes = delim.as_bytes();
        let next_delim = format!("\r\n--{boundary}");
        let next_delim_bytes = next_delim.as_bytes();

        let first_pos = find_subslice(body, delim_bytes)
            .ok_or_else(|| MultipartError::Malformed("Unexpected end of form".to_string()))?;
        let mut cursor = first_pos + delim_bytes.len();

        let mut parsed = ParsedMultipart::default();
        let mut total_parts: usize = 0;

        loop {
            if body[cursor..].starts_with(b"--") {
                // Closing boundary `--boundary--` reached cleanly.
                break;
            }
            if !body[cursor..].starts_with(b"\r\n") {
                return Err(MultipartError::Malformed(
                    "Unexpected end of form".to_string(),
                ));
            }
            cursor += 2;

            let header_end_rel = find_subslice(&body[cursor..], b"\r\n\r\n")
                .ok_or_else(|| MultipartError::Malformed("Malformed part header".to_string()))?;
            let header_bytes = &body[cursor..cursor + header_end_rel];
            cursor += header_end_rel + 4;

            let next_boundary_rel = find_subslice(&body[cursor..], next_delim_bytes)
                .ok_or_else(|| MultipartError::Malformed("Unexpected end of form".to_string()))?;
            let part_body = &body[cursor..cursor + next_boundary_rel];
            cursor += next_boundary_rel + next_delim_bytes.len();

            total_parts += 1;
            if total_parts > self.limits.max_parts {
                return Err(MultipartError::LimitExceeded {
                    code: "LIMIT_PART_COUNT",
                });
            }

            let headers_str = std::str::from_utf8(header_bytes)
                .map_err(|_| MultipartError::Malformed("Malformed part header".to_string()))?;

            let mut disposition: Option<&str> = None;
            let mut part_content_type = "application/octet-stream".to_string();
            for line in headers_str.split("\r\n") {
                let (h_name, h_val) = line.split_once(':').ok_or_else(|| {
                    MultipartError::Malformed("Malformed part header".to_string())
                })?;
                let lower = h_name.trim().to_ascii_lowercase();
                if lower == "content-disposition" {
                    disposition = Some(h_val.trim());
                } else if lower == "content-type" {
                    part_content_type = h_val.trim().to_string();
                }
            }

            let disp = disposition
                .ok_or_else(|| MultipartError::Malformed("Malformed part header".to_string()))?;
            let (name, filename) = parse_content_disposition(disp)?;

            if nesting_depth(&name) > self.limits.max_field_nesting_depth {
                return Err(MultipartError::LimitExceeded {
                    code: "LIMIT_FIELD_NESTING",
                });
            }

            if let Some(file_name) = filename {
                if parsed.files.len() + 1 > self.limits.max_files {
                    return Err(MultipartError::LimitExceeded {
                        code: "LIMIT_FILE_COUNT",
                    });
                }
                if part_body.len() > self.limits.max_file_size {
                    return Err(MultipartError::LimitExceeded {
                        code: "LIMIT_FILE_SIZE",
                    });
                }
                parsed.files.push(MultipartFile {
                    field_name: name,
                    file_name,
                    content_type: part_content_type,
                    data: Bytes::copy_from_slice(part_body),
                });
            } else {
                if parsed.fields.len() + 1 > self.limits.max_fields {
                    return Err(MultipartError::LimitExceeded {
                        code: "LIMIT_FIELD_COUNT",
                    });
                }
                if part_body.len() > self.limits.max_field_size {
                    return Err(MultipartError::LimitExceeded {
                        code: "LIMIT_FIELD_VALUE",
                    });
                }
                // busboy decodes a field as UTF-8 the way `Buffer#utf8Slice` does:
                // what is not UTF-8 becomes U+FFFD, and the form is still read.
                let value = String::from_utf8_lossy(part_body).into_owned();
                parsed.fields.push(MultipartField { name, value });
            }
        }

        Ok(parsed)
    }

    /// Axum middleware parsing `multipart/*` requests under `self.limits` and inserting
    /// `ParsedMultipart` into request extensions. Non-multipart requests pass through untouched.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        let content_type = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);

        let is_multipart = content_type
            .as_deref()
            .is_some_and(|ct| ct.trim().to_ascii_lowercase().starts_with("multipart/"));
        if !is_multipart {
            return next.run(req).await;
        }

        let (mut parts, body) = req.into_parts();
        let Ok(raw) = axum::body::to_bytes(body, self.limits.max_body_bytes).await else {
            return MultipartError::TooLarge {
                limit: self.limits.max_body_bytes,
            }
            .into_response();
        };

        match self.parse(content_type.as_deref(), &raw) {
            Ok(parsed) => {
                parts.extensions.insert(parsed);
                let rebuilt = Request::from_parts(parts, Body::empty());
                next.run(rebuilt).await
            }
            Err(err) => err.into_response(),
        }
    }
}

fn extract_multipart_boundary(content_type: Option<&str>) -> Result<String, MultipartError> {
    let raw = content_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| MultipartError::Malformed("Missing Content-Type".to_string()))?;

    let mut segments = raw.split(';');
    let media_type = segments.next().unwrap_or("").trim().to_ascii_lowercase();
    if media_type != "multipart/form-data" {
        return Err(MultipartError::Malformed(format!(
            "Unsupported content type: {media_type}"
        )));
    }

    for param in segments {
        let trimmed = param.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("boundary") {
                let unquoted = v.trim().trim_matches('"').trim();
                if !unquoted.is_empty() && unquoted.len() <= 70 {
                    return Ok(unquoted.to_string());
                }
            }
        }
    }

    Err(MultipartError::Malformed(
        "Multipart: Boundary not found".to_string(),
    ))
}

fn parse_content_disposition(disp: &str) -> Result<(String, Option<String>), MultipartError> {
    let mut name: Option<String> = None;
    let mut filename: Option<String> = None;
    for part in disp.split(';').skip(1) {
        if let Some((k, v)) = part.trim().split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches('"').to_string();
            if key == "name" {
                name = Some(val);
            } else if key == "filename" {
                filename = Some(val);
            }
        }
    }
    let field_name = name
        .filter(|s| !s.is_empty())
        .ok_or_else(|| MultipartError::Malformed("Malformed part header".to_string()))?;
    Ok((field_name, filename))
}

fn nesting_depth(field_name: &str) -> usize {
    field_name
        .bytes()
        .filter(|&b| b == b'[' || b == b']')
        .count()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ============================================================================
// 3. CaptchaVerifier (hCaptcha siteverify)
// ============================================================================

/// Default hCaptcha verification endpoint (`Captcha.ts`).
pub const HCAPTCHA_VERIFY_URL: &str = "https://hcaptcha.com/siteverify";

/// Default hCaptcha HTTP request timeout (`5s`).
pub const CAPTCHA_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned by `CaptchaVerifier::verify` (all map to HTTP `400 Bad Request`).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CaptchaError {
    /// Token missing or blank.
    #[error("Captcha token is missing. Please complete the verification challenge.")]
    MissingToken,
    /// Captcha enabled without a secret key, upstream failure, or `success != true`.
    #[error("Captcha verification failed. Please try again.")]
    VerificationFailed,
}

impl IntoResponse for CaptchaError {
    fn into_response(self) -> Response<Body> {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": self.to_string() })),
        )
            .into_response()
    }
}

#[derive(Debug, Deserialize)]
struct HCaptchaSiteVerifyResponse {
    #[serde(default)]
    success: bool,
}

/// hCaptcha server-side `siteverify` POST client (`Captcha.ts` parity).
#[derive(Clone)]
pub struct CaptchaVerifier {
    enabled: bool,
    secret_key: Option<String>,
    verify_url: String,
    timeout: Duration,
}

/// The hCaptcha secret key is not printed.
impl std::fmt::Debug for CaptchaVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptchaVerifier")
            .field("enabled", &self.enabled)
            .field("has_secret_key", &self.secret_key.is_some())
            .field("verify_url", &self.verify_url)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl CaptchaVerifier {
    /// Creates a new `CaptchaVerifier` targeting the default hCaptcha endpoint with a 5s timeout.
    ///
    /// The secret is trimmed, unlike Node's `CAPTCHA_SECRET_KEY`, which is sent as
    /// written: whitespace around it is no part of the key hCaptcha issued, and
    /// sending it would only fail every verification.
    pub fn new(enabled: bool, secret_key: Option<String>) -> Self {
        Self {
            enabled,
            secret_key: secret_key
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            verify_url: HCAPTCHA_VERIFY_URL.to_string(),
            timeout: CAPTCHA_TIMEOUT,
        }
    }

    /// Loads `CAPTCHA_ENABLED` and `CAPTCHA_SECRET_KEY` from `env`.
    ///
    /// `CAPTCHA_ENABLED` is read as `parseBooleanEnvVar` reads it: `true` or `false`
    /// in any case, whitespace around it ignored. Anything else, `1` and `yes`
    /// included, keeps the default, off, and is logged with Node's warning.
    pub fn from_env(env: &EnvSource) -> Self {
        let enabled = parse_boolean(env, "CAPTCHA_ENABLED", false);
        let secret = env.get_non_empty("CAPTCHA_SECRET_KEY");
        Self::new(enabled, secret)
    }

    /// Overrides the verification endpoint URL (useful for local mock testing).
    pub fn with_verify_url(mut self, url: impl Into<String>) -> Self {
        self.verify_url = url.into();
        self
    }

    /// Overrides the HTTP timeout (defaults to 5 seconds).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Returns `true` when captcha is enabled and a secret key is configured.
    pub fn is_enabled(&self) -> bool {
        self.enabled && self.secret_key.is_some()
    }

    /// Verifies an hCaptcha response token against `siteverify`.
    pub async fn verify(
        &self,
        token: Option<&str>,
        remote_ip: Option<&str>,
    ) -> Result<(), CaptchaError> {
        if !self.enabled {
            return Ok(());
        }

        let Some(ref secret) = self.secret_key else {
            return Err(CaptchaError::VerificationFailed);
        };

        let trimmed = token.map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            return Err(CaptchaError::MissingToken);
        }

        let mut form: Vec<(&str, &str)> = vec![("secret", secret.as_str()), ("response", trimmed)];
        if let Some(ip) = remote_ip.map(str::trim).filter(|s| !s.is_empty()) {
            form.push(("remoteip", ip));
        }

        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(self.timeout)
            .build()
            .map_err(verification_failed)?;

        let resp = client
            .post(&self.verify_url)
            .form(&form)
            .send()
            .await
            .map_err(verification_failed)?;

        let body: HCaptchaSiteVerifyResponse = resp.json().await.map_err(verification_failed)?;

        if body.success {
            Ok(())
        } else {
            Err(CaptchaError::VerificationFailed)
        }
    }
}

/// hCaptcha could not be asked, or did not answer: `Captcha.ts` refuses with its
/// generic message, whatever went wrong.
fn verification_failed(_: reqwest::Error) -> CaptchaError {
    CaptchaError::VerificationFailed
}

// ============================================================================
// 4. SameOriginRequest
// ============================================================================

/// Helpers verifying browser `Sec-Fetch-Site`, `Origin`, page-script headers, and JSON
/// content types (`SameOriginRequest.ts` parity).
#[derive(Debug, Clone, Copy)]
pub struct SameOriginRequest;

impl SameOriginRequest {
    /// Computes this OneUptime instance's normalized browser `Origin` from
    /// `http_protocol` (`"http"`/`"https"` or `"http://"`/`"https://"`) and `host`.
    pub fn instance_origin(http_protocol: &str, host: &str) -> Option<String> {
        let host = host.trim();
        if host.is_empty() {
            return None;
        }
        let proto = http_protocol.trim().trim_end_matches("://");
        origin_of(&format!("{proto}://{host}"))
    }

    /// Returns `true` when browser headers indicate the request came from a page other
    /// than `instance_origin`.
    pub fn is_foreign_page_request(headers: &HeaderMap, instance_origin: Option<&str>) -> bool {
        let fetch_site = joined_header_value(headers, "sec-fetch-site").to_ascii_lowercase();
        if !fetch_site.is_empty() && fetch_site != "same-origin" && fetch_site != "none" {
            return true;
        }

        let origin = joined_header_value(headers, "origin");
        if origin.is_empty() {
            return false;
        }
        if origin == "null" {
            return true;
        }

        let Some(req_origin) = origin_of(&origin) else {
            return true;
        };
        let Some(expected) = instance_origin else {
            return true;
        };
        req_origin != expected
    }

    /// Same-origin check for custom-domain pages: compares `Sec-Fetch-Site` and verifies
    /// that any `Origin` header's hostname matches `hostname` (case-insensitive).
    pub fn is_foreign_page_request_to_host(headers: &HeaderMap, hostname: Option<&str>) -> bool {
        let fetch_site = joined_header_value(headers, "sec-fetch-site").to_ascii_lowercase();
        if !fetch_site.is_empty() && fetch_site != "same-origin" && fetch_site != "none" {
            return true;
        }

        let origin = joined_header_value(headers, "origin");
        if origin.is_empty() {
            return false;
        }
        if origin == "null" {
            return true;
        }

        let Some(origin_url) = http_origin_url(&origin) else {
            return true;
        };
        let Some(target_host) = hostname.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        !origin_url.host.eq_ignore_ascii_case(target_host)
    }

    /// Returns `true` iff `headers` carries header `name` with exact value `expected_value`
    /// (repeated headers are joined with `,`, failing closed).
    pub fn has_page_script_header(headers: &HeaderMap, name: &str, expected_value: &str) -> bool {
        if expected_value.is_empty() {
            return false;
        }
        joined_header_value(headers, name) == expected_value
    }

    /// Returns `true` iff `Content-Type` has media type `"application/json"` (with or
    /// without parameters such as `; charset=utf-8`).
    ///
    /// Node's HTTP parser keeps the first `Content-Type` a request sends and
    /// drops the rest, so `isJsonContentType` reads only that one.
    pub fn is_json_content_type(headers: &HeaderMap) -> bool {
        let first = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let media = first.split(';').next().unwrap_or("").trim();
        media.eq_ignore_ascii_case("application/json")
    }
}

fn joined_header_value(headers: &HeaderMap, name: &str) -> String {
    let mut joined = String::new();
    for val in headers.get_all(name) {
        if !joined.is_empty() {
            joined.push(',');
        }
        joined.push_str(val.to_str().unwrap_or("<non-utf8>"));
    }
    joined.trim().to_string()
}

/// An `http` or `https` URL's scheme, host and explicit port.
struct HttpOriginUrl {
    scheme: String,
    host: String,
    port: Option<u16>,
}

fn http_origin_url(raw_url: &str) -> Option<HttpOriginUrl> {
    let parsed = Url::parse(raw_url).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    Some(HttpOriginUrl {
        scheme: scheme.to_string(),
        host: parsed.host_str()?.to_string(),
        port: parsed.port(),
    })
}

fn origin_of(raw_url: &str) -> Option<String> {
    let HttpOriginUrl { scheme, host, port } = http_origin_url(raw_url)?;
    match port {
        Some(port) => Some(format!("{scheme}://{host}:{port}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

// ============================================================================
// 5. CorsConfig & CloudEvents OPTIONS Bypass
// ============================================================================

/// Exact `Access-Control-Expose-Headers` list matching `CorsOptions.ts`.
pub const CORS_EXPOSED_HEADERS: &[&str] = &[
    "x-oneuptime-replay-directive",
    "x-oneuptime-replay-config-epoch",
    "x-oneuptime-replay-reason",
    "Retry-After",
    "x-oneuptime-fields-left-out",
    "x-oneuptime-write-warning",
    "x-request-id",
];

/// Exact preflight cache lifetime (`24 hours` = `86400` seconds).
pub const CORS_PREFLIGHT_MAX_AGE_SECONDS: u64 = 86_400;

/// CloudEvents 1.0 abuse-protection request origin header.
pub const CLOUD_EVENTS_REQUEST_ORIGIN_HEADER: &str = "webhook-request-origin";

/// CloudEvents 1.0 abuse-protection response allowed-origin header.
pub const CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER: &str = "webhook-allowed-origin";

/// CloudEvents 1.0 abuse-protection response allowed-rate header.
pub const CLOUD_EVENTS_ALLOWED_RATE_HEADER: &str = "webhook-allowed-rate";

/// CORS middleware configuration matching `CorsOptions.ts` + `CorsMiddleware.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsConfig {
    /// Comma-joined `Access-Control-Expose-Headers` value.
    pub exposed_headers: String,
    /// `Access-Control-Max-Age` in seconds (default `86400`).
    pub max_age_seconds: u64,
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self {
            exposed_headers: CORS_EXPOSED_HEADERS.join(", "),
            max_age_seconds: CORS_PREFLIGHT_MAX_AGE_SECONDS,
        }
    }
}

impl CorsConfig {
    /// Returns `true` for a CloudEvents `OPTIONS` validation handshake
    /// (`WebHook-Request-Origin` present and `Access-Control-Request-Method` absent).
    ///
    /// Present means sent at all, as `WebhookVerification.isCloudEventsValidation`
    /// reads it: Node's HTTP parser hands it an empty value as `""` and a repeated
    /// one joined into one string, and neither is `null`.
    pub fn is_cloud_events_validation(method: &Method, headers: &HeaderMap) -> bool {
        method == Method::OPTIONS
            && headers.contains_key(CLOUD_EVENTS_REQUEST_ORIGIN_HEADER)
            && !headers.contains_key("access-control-request-method")
    }

    /// Builds the CloudEvents 1.0 `OPTIONS` validation `200 OK` response echoing a
    /// validated DNS hostname in `WebHook-Allowed-Origin`, or `None` if invalid.
    pub fn cloud_events_validation_response(headers: &HeaderMap) -> Option<Response<Body>> {
        let origin = single_header(headers, CLOUD_EVENTS_REQUEST_ORIGIN_HEADER)?;
        if !is_valid_hostname(&origin) {
            return None;
        }
        let origin_val = HeaderValue::from_str(&origin).ok()?;
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::OK;
        resp.headers_mut().insert(
            HeaderName::from_static(CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER),
            origin_val,
        );
        resp.headers_mut().insert(
            HeaderName::from_static(CLOUD_EVENTS_ALLOWED_RATE_HEADER),
            HeaderValue::from_static("*"),
        );
        resp.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        );
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Some(resp)
    }

    /// Axum CORS middleware:
    /// - Bypasses CORS for CloudEvents `OPTIONS` validation (letting the route answer with
    ///   `WebHook-Allowed-Origin`).
    /// - Answers browser `OPTIONS` preflights with `204`, reflecting
    ///   `Access-Control-Request-Headers`, `max-age: 86400`, and exact exposed headers.
    /// - Attaches `Access-Control-Allow-Origin: *` and `Access-Control-Expose-Headers` on
    ///   all non-preflight responses.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        if Self::is_cloud_events_validation(req.method(), req.headers()) {
            return next.run(req).await;
        }

        if req.method() == Method::OPTIONS {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::NO_CONTENT;
            let h = resp.headers_mut();
            h.insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET,HEAD,PUT,PATCH,POST,DELETE"),
            );
            if let Some(req_headers) = req.headers().get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
                h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, req_headers.clone());
                h.insert(
                    header::VARY,
                    HeaderValue::from_static("Access-Control-Request-Headers"),
                );
            }
            h.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from(self.max_age_seconds),
            );
            if let Ok(exposed) = HeaderValue::from_str(&self.exposed_headers) {
                h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, exposed);
            }
            return resp;
        }

        let mut resp = next.run(req).await;
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        if let Ok(exposed) = HeaderValue::from_str(&self.exposed_headers) {
            resp.headers_mut()
                .insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, exposed);
        }
        resp
    }
}

fn single_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&HeaderValue> = headers.get_all(name).iter().collect();
    if values.len() != 1 {
        return None;
    }
    values[0]
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

// ============================================================================
// 6. StatusPageContentSecurityPolicy
// ============================================================================

/// Exact fallback status-page CSP header value (`StatusPageContentSecurityPolicy.ts`).
pub const STATUS_PAGE_FALLBACK_CSP: &str =
    "script-src 'self' 'unsafe-inline' https:; script-src-attr 'none'; object-src 'none'; base-uri 'none'";

/// Fallback status-page Content-Security-Policy guard (applies ONLY to the index
/// document a status page renders at `/status-page`, `/status-page/`, and
/// `/status-page/*`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageContentSecurityPolicy;

/// Marks a response as the index document a status page renders, the one Node
/// renders through `getVariablesToRenderIndexPage`. Only a response carrying it
/// is given the fallback policy by [`StatusPageContentSecurityPolicy::handle`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusPageIndexDocument;

impl StatusPageContentSecurityPolicy {
    /// Returns `true` iff `path` is `/status-page`, `/status-page/`, or `/status-page/*`.
    pub fn is_fallback_document_path(path: &str) -> bool {
        let normalized = path.split('?').next().unwrap_or("");
        normalized == "/status-page"
            || normalized == "/status-page/"
            || normalized.starts_with("/status-page/")
    }

    /// Sets the fallback policy on the index document rendered for `path`, as
    /// `applyStatusPageContentSecurityPolicy` does: Node calls it only while it
    /// renders a status page's index document, so its feed, `llms.txt`, assets and
    /// API answers never carry the policy.
    pub fn apply(path: &str, headers: &mut HeaderMap) {
        if Self::is_fallback_document_path(path) {
            headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP),
            );
        }
    }

    /// Axum middleware giving the fallback policy to the index document a status
    /// page renders (a response marked [`StatusPageIndexDocument`]) at a
    /// `/status-page*` path, and to nothing else.
    pub async fn handle(req: Request<Body>, next: Next) -> Response<Body> {
        let path = req.uri().path().to_string();
        let mut resp = next.run(req).await;
        if resp.extensions().get::<StatusPageIndexDocument>().is_some() {
            Self::apply(&path, resp.headers_mut());
        }
        resp
    }
}

// ============================================================================
// 7. RedirectTarget
// ============================================================================

/// Errors returned when validating an untrusted redirect target.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RedirectTargetError {
    /// Redirect target was empty, external, protocol-relative, contained backslashes,
    /// control characters, or a dangerous scheme.
    #[error("unsafe redirect target: {0}")]
    UnsafeTarget(&'static str),
}

/// Safe same-origin redirect validation and raw query preservation (`RedirectTarget.ts`).
#[derive(Debug, Clone, Copy)]
pub struct RedirectTarget;

impl RedirectTarget {
    /// Validates that `target` is a safe same-origin relative path starting with a single `/`.
    ///
    /// Rejects:
    /// - empty targets
    /// - control characters (`<= 0x1f` or `0x7f`)
    /// - backslashes (`\`)
    /// - scheme-relative URLs (`//evil.com`)
    /// - absolute URLs / dangerous schemes (`https://evil.com`, `javascript:`, `data:`)
    pub fn validate_same_origin(target: &str) -> Result<String, RedirectTargetError> {
        if target.is_empty() {
            return Err(RedirectTargetError::UnsafeTarget("empty redirect target"));
        }
        if target.bytes().any(|b| b <= 0x1f || b == 0x7f) {
            return Err(RedirectTargetError::UnsafeTarget(
                "control characters are not allowed",
            ));
        }
        if target.contains('\\') {
            return Err(RedirectTargetError::UnsafeTarget(
                "backslashes are not allowed",
            ));
        }
        if !target.starts_with('/') {
            return Err(RedirectTargetError::UnsafeTarget(
                "redirect must start with '/'",
            ));
        }
        if target.starts_with("//") {
            return Err(RedirectTargetError::UnsafeTarget(
                "scheme-relative redirects are not allowed",
            ));
        }
        Ok(target.to_string())
    }

    /// Appends the raw query string from `original_url` verbatim to `target`
    /// (`RedirectTarget.withQueryOf` parity).
    pub fn with_query_of(original_url: &str, target: &str) -> String {
        let Some((_, query)) = original_url.split_once('?') else {
            return target.to_string();
        };
        if query.is_empty() {
            return target.to_string();
        }
        let sep = if target.contains('?') { '&' } else { '?' };
        format!("{target}{sep}{query}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inflating_writer_keeps_what_it_was_given_when_flushed() {
        let mut writer = LimitedDecompressWriter::new(RequestBodyLimit::ordinary(), false);
        assert_eq!(writer.write(b"abc").ok(), Some(3));
        assert!(writer.flush().is_ok());
        assert_eq!(writer.buf, b"abc");
    }
}
