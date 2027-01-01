//! HTTP hardening & abuse-prevention guards for OneUptime Axum services:
//! - `GzipRequestBody` & incremental `JsonElementTally`
//! - `CaptchaVerifier` (hCaptcha `siteverify` POST client)
//! - `SameOriginRequest` (`Sec-Fetch-Site` + `Origin` + page-script header + JSON checks)
//! - `CorsConfig` & `cors_middleware` (with CloudEvents `OPTIONS` bypass)
//! - `StatusPageContentSecurityPolicy`

pub(super) use crate::node_env::{parse_boolean, parse_whole_number, Least};
pub(super) use axum::body::Body;
pub(super) use axum::http::{
    header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode,
};
pub(super) use axum::middleware::Next;
pub(super) use axum::response::IntoResponse;
pub(super) use axum::Json;
pub(super) use bytes::Bytes;
pub(super) use flate2::write::{GzDecoder, ZlibDecoder};
pub(super) use http_body_util::BodyExt as _;
use ou_config::limits::MAX_GZIP_STREAMS;
pub(super) use ou_config::EnvSource;
pub(super) use ou_http_kit::trusting_process_roots;
pub(super) use serde::Deserialize;
use serde_json::{spells_raw_value_key, LONGEST_RAW_VALUE_KEY, RAW_VALUE_KEY};
pub(super) use std::collections::HashMap;
pub(super) use std::io::{self, Write as _};
pub(super) use std::sync::OnceLock;
pub(super) use std::time::Duration;
pub(super) use thiserror::Error;
pub(super) use url::Url;

mod policies;

pub use policies::*;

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

    /// The most memory a body within this limit takes ([`JsonElementTallyCount::memory`]).
    fn most_memory(&self) -> usize {
        let most = JsonElementTallyCount {
            values: self.values,
            objects_arrays_and_strings: self.objects_arrays_and_strings,
            passed: None,
        };
        most.memory(self.bytes)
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
    // Read before its key is checked, and a few lines long.
    add(
        PROBE_PREFIXES,
        &["/register"],
        RequestBodyLimit::ordinary(),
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
    // Its key is in its address, and anybody can send one: only a monitor's is read.
    add(
        INCOMING_REQUEST_PREFIXES,
        &["/incoming-request/*"],
        RequestBodyLimit::large(),
        true,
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
            "/host-ai-agent-ingest/*",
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
            "/api/form/public/:shareKey/follow-up/reply",
            "/api/form/custom-domain/submit",
            "/api/form/custom-domain/follow-up/reply",
            "/api/status-page/forms/:statusPageId/:formId/submit",
            "/api/status-page/forms/:statusPageId/:formId/follow-up/reply",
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

/// `path` as the compatible endpoints are told apart by it: in lower case, without trailing
/// slashes and without `/telemetry` before it.
fn compatible_path(path: &str) -> String {
    let path = path.trim_end_matches('/').to_ascii_lowercase();
    match path.strip_prefix("/telemetry") {
        Some(rest) if rest.starts_with('/') => rest.to_string(),
        _ => path,
    }
}

/// Whether a [`compatible_path`] is one of Splunk's HTTP Event Collector.
fn is_splunk_collector_path(path: &str) -> bool {
    path.strip_prefix("/services/collector")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether `path` is a compatible observability ingest endpoint (`isCompatibleIngestPath`
/// in `CompatibleIngest.ts`: Prometheus remote write, Loki, Splunk HEC, Datadog, Sentry),
/// matched case-insensitively with or without `/telemetry` prefix or trailing slashes.
pub fn is_compatible_ingest_path(path: &str) -> bool {
    let path = compatible_path(path);
    let normalized = path.as_str();

    if matches!(
        normalized,
        "/prometheus/api/v1/write" | "/loki/api/v1/push" | "/api/v2/logs"
    ) {
        return true;
    }
    if is_splunk_collector_path(normalized) {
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
    /// An object has [`RAW_VALUE_KEY`]. serde_json reads the text under it as JSON of its own,
    /// whose values are not counted: none may.
    UncountedValues,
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

/// About what an object, a list or a text takes in memory, and any other value.
const OBJECT_LIST_OR_TEXT_MEMORY: usize = 256;
const OTHER_VALUE_MEMORY: usize = 64;

impl JsonElementTallyCount {
    /// About how much memory a body of `bytes` takes once its route has read it: the body, what
    /// is copied out of it, and its JSON values.
    pub fn memory(&self, bytes: usize) -> usize {
        let others = self
            .values
            .saturating_sub(self.objects_arrays_and_strings)
            .saturating_mul(OTHER_VALUE_MEMORY);
        self.objects_arrays_and_strings
            .saturating_mul(OBJECT_LIST_OR_TEXT_MEMORY)
            .saturating_add(others)
            .saturating_add(bytes.saturating_mul(2))
    }
}

/// Whether the bytes a [`JsonElementTally`] reads are JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsJson {
    Yes,
    /// Nothing says so, and all that was read so far can be.
    Perhaps,
    No,
}

/// Streaming incremental JSON value counter (`JsonElementCount.ts` parity).
///
/// Works identically regardless of how UTF-8 bytes are chunked (inside strings,
/// across escaped quotes, or inside numeric/boolean literals).
#[derive(Debug, Clone)]
pub struct JsonElementTally {
    is_json: IsJson,
    max_values: usize,
    max_objects_arrays_and_strings: usize,
    values: usize,
    objects_arrays_and_strings: usize,
    passed: Option<JsonElementLimit>,
    in_string: bool,
    backslashes: usize,
    in_literal: bool,
    /// The last string as far as it is written, for as long as it can be [`RAW_VALUE_KEY`].
    key: Option<Vec<u8>>,
}

impl JsonElementTally {
    /// Creates a new tally enforcing `limit`.
    pub fn new(limit: RequestBodyLimit) -> Self {
        Self {
            is_json: IsJson::Yes,
            max_values: limit.values,
            max_objects_arrays_and_strings: limit.objects_arrays_and_strings,
            values: 0,
            objects_arrays_and_strings: 0,
            passed: None,
            in_string: false,
            backslashes: 0,
            in_literal: false,
            key: None,
        }
    }

    /// [`Self::new`] for a body whose `Content-Type` does not say that it is JSON: its values are
    /// counted until it turns out to be something else.
    pub fn of_any_body(limit: RequestBodyLimit) -> Self {
        Self {
            is_json: IsJson::Perhaps,
            ..Self::new(limit)
        }
    }

    /// For the bytes of a packed body: nothing in them is counted.
    fn of_packed_bytes(limit: RequestBodyLimit) -> Self {
        Self {
            is_json: IsJson::No,
            ..Self::new(limit)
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
        while i < bytes.len() && self.is_json != IsJson::No {
            if self.in_string {
                let end = self.skip_string_bytes(bytes, i);
                self.keep_key(&bytes[i..end - usize::from(!self.in_string)]);
                i = end;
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

    /// Keeps `written`, which goes on with a string, for as long as that can be a key of
    /// serde_json's own.
    fn keep_key(&mut self, written: &[u8]) {
        let Some(key) = &mut self.key else {
            return;
        };
        let first = key.first().or(written.first());
        let may_be_it = first.is_none_or(|first| matches!(first, b'$' | b'\\'));
        if may_be_it && key.len() + written.len() <= LONGEST_RAW_VALUE_KEY {
            key.extend_from_slice(written);
        } else {
            self.key = None;
        }
    }

    fn count_byte(&mut self, code: u8) -> bool {
        if code == b':' && self.key.as_deref().is_some_and(spells_raw_value_key) {
            self.passed = Some(JsonElementLimit::UncountedValues);
            return false;
        }
        if is_json_separator(code) {
            return true;
        }
        if self.is_json == IsJson::Perhaps {
            let is_first = self.values == 0;
            // A byte order mark, or a blank that a route trims before it reads.
            if is_first && !code.is_ascii_graphic() {
                return true;
            }
            let is_list_or_object = matches!(code, b'{' | b'[');
            let is_other_value = matches!(code, b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n');
            if !is_list_or_object && (is_first || !is_other_value) {
                self.is_json = IsJson::No;
                return true;
            }
        }
        if code == b'"' {
            self.in_string = true;
            self.backslashes = 0;
            self.key = Some(Vec::new());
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
        JsonElementLimit::UncountedValues => {
            return format!(
                "The request body has the key \"{RAW_VALUE_KEY}\", which OneUptime does not read, so this did not finish. Leave that key out, or give it another name, then send the request again."
            );
        }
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

/// Counts the values of a body, `is_json` when its `Content-Type` says that it is JSON.
fn tally_of(limit: RequestBodyLimit, is_json: bool) -> JsonElementTally {
    if is_json {
        JsonElementTally::new(limit)
    } else {
        JsonElementTally::of_any_body(limit)
    }
}

/// Refuses JSON of more values than `limit` allows, before it is parsed, or says how many it has.
pub fn count_json_values(
    json: &[u8],
    limit: RequestBodyLimit,
) -> Result<JsonElementTallyCount, GzipBodyError> {
    let mut tally = JsonElementTally::new(limit);
    if tally.add(json) {
        Ok(tally.count())
    } else {
        Err(too_many_json_values(&tally))
    }
}

/// The refusal of a body whose tally passed one of its ceilings: the one it passed.
fn too_many_json_values(tally: &JsonElementTally) -> GzipBodyError {
    let passed = tally.count().passed.unwrap_or(JsonElementLimit::Values);
    let limit = match passed {
        JsonElementLimit::Values => tally.max_values,
        JsonElementLimit::ObjectsArraysAndStrings => tally.max_objects_arrays_and_strings,
        JsonElementLimit::UncountedValues => 0,
    };
    GzipBodyError::TooManyJsonValues { passed, limit }
}

struct LimitedDecompressWriter {
    max_bytes: usize,
    /// The number of the stream it is unpacked from: gzip may come in several.
    stream_number: usize,
    /// How much was unpacked.
    length: usize,
    /// Whether that is kept, or only counted.
    is_kept: bool,
    buf: Vec<u8>,
    tally: JsonElementTally,
    exceeded: Option<GzipBodyError>,
}

impl LimitedDecompressWriter {
    fn new(limit: RequestBodyLimit, is_json: bool) -> Self {
        Self {
            max_bytes: limit.bytes,
            stream_number: 1,
            length: 0,
            is_kept: true,
            buf: Vec::new(),
            tally: tally_of(limit, is_json),
            exceeded: None,
        }
    }

    /// One that keeps nothing of what it is given.
    fn that_counts(limit: RequestBodyLimit, is_json: bool) -> Self {
        Self {
            is_kept: false,
            ..Self::new(limit, is_json)
        }
    }

    /// Moves on to the decoder of the next stream. The limits hold for all of them together.
    fn for_next_stream(&mut self) -> io::Result<Self> {
        if self.stream_number == MAX_GZIP_STREAMS {
            self.exceeded = Some(GzipBodyError::TooLarge {
                limit: self.max_bytes,
            });
            return Err(io::Error::other("gzip stream limit exceeded"));
        }
        Ok(Self {
            stream_number: self.stream_number + 1,
            buf: std::mem::take(&mut self.buf),
            tally: self.tally.clone(),
            exceeded: None,
            ..*self
        })
    }

    /// Why writing through the decoder failed: the limit this writer refused at, or
    /// else a stream that is not valid gzip.
    fn failure(&mut self) -> GzipBodyError {
        self.exceeded.take().unwrap_or(GzipBodyError::CorruptGzip)
    }
}

impl io::Write for LimitedDecompressWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.length.saturating_add(data.len()) > self.max_bytes {
            self.exceeded = Some(GzipBodyError::TooLarge {
                limit: self.max_bytes,
            });
            return Err(io::Error::other("decompressed limit exceeded"));
        }
        if !self.tally.add(data) {
            self.exceeded = Some(too_many_json_values(&self.tally));
            return Err(io::Error::other("json value limit exceeded"));
        }
        self.length += data.len();
        if self.is_kept {
            self.buf.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether the `Content-Encoding` of `headers` says that the body is packed, in whatever way.
fn says_packed(headers: &HeaderMap) -> bool {
    let is_packed = |value: &HeaderValue| {
        let named = value.as_bytes().trim_ascii();
        !named.is_empty() && !named.eq_ignore_ascii_case(b"identity")
    };
    let mut named = headers.get_all(header::CONTENT_ENCODING).iter();
    named.any(is_packed)
}

/// Whether the `Content-Type` of `headers` says that the body is JSON.
fn says_json(headers: &HeaderMap) -> bool {
    let content_type = headers.get(header::CONTENT_TYPE);
    is_json_body_content_type(content_type.and_then(|value| value.to_str().ok()))
}

/// How a request's body is packed, in the ways that are unpacked here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packing {
    Gzip,
    Deflate,
}

impl Packing {
    /// What the `Content-Encoding` of `headers` says, as Node reads it: gzip where it *includes*
    /// `gzip`, case and all (`isGzip`, `AppBodyParsers.ts`), so `x-gzip` and `gzip, br` too, and
    /// not `GZIP`; deflate where it is that one word, in any case (body-parser).
    fn of(headers: &HeaderMap) -> Option<Self> {
        let named: Vec<&[u8]> = headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .map(HeaderValue::as_bytes)
            .collect();
        let is_gzip = |value: &&[u8]| value.windows(4).any(|word| word == b"gzip");
        match named.as_slice() {
            values if values.iter().any(is_gzip) => Some(Self::Gzip),
            [value] if value.trim_ascii().eq_ignore_ascii_case(b"deflate") => Some(Self::Deflate),
            _ => None,
        }
    }
}

/// Unpacks gzip, as it comes. It may be several streams, one after another: all are read, as zlib
/// does, up to zeros that only fill the body up.
struct GzipStreams {
    stream: GzDecoder<LimitedDecompressWriter>,
    /// Whether the last stream was read, and zeros followed it.
    is_filled_up: bool,
}

impl GzipStreams {
    fn write_all(&mut self, mut packed: &[u8]) -> io::Result<()> {
        while !packed.is_empty() && !self.is_filled_up {
            let read = self.stream.write(packed)?;
            packed = &packed[read..];
            // A stream that takes nothing more has ended.
            if read == 0 {
                self.go_on_with(packed)?;
            }
        }
        Ok(())
    }

    /// Begins the next stream, unless `rest`, what follows the one that has ended, is zeros.
    fn go_on_with(&mut self, rest: &[u8]) -> io::Result<()> {
        self.is_filled_up = rest.starts_with(&[0]);
        if !self.is_filled_up {
            self.stream.try_finish()?;
            let unpacked = self.stream.get_mut().for_next_stream()?;
            self.stream = GzDecoder::new(unpacked);
        }
        Ok(())
    }
}

/// Unpacks a body, as it comes, into a [`LimitedDecompressWriter`].
enum Unpacker {
    Gzip(GzipStreams),
    Deflate(ZlibDecoder<LimitedDecompressWriter>),
}

impl Unpacker {
    fn new(packing: Packing, writer: LimitedDecompressWriter) -> Self {
        match packing {
            Packing::Gzip => Self::Gzip(GzipStreams {
                stream: GzDecoder::new(writer),
                is_filled_up: false,
            }),
            Packing::Deflate => Self::Deflate(ZlibDecoder::new(writer)),
        }
    }

    fn unpacked(&mut self) -> &mut LimitedDecompressWriter {
        match self {
            Self::Gzip(gzip) => gzip.stream.get_mut(),
            Self::Deflate(decoder) => decoder.get_mut(),
        }
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), GzipBodyError> {
        let written = match self {
            Self::Gzip(gzip) => gzip.write_all(chunk),
            Self::Deflate(decoder) => decoder.write_all(chunk),
        };
        written.map_err(|_| self.unpacked().failure())
    }

    /// Ends the stream, checking what it says of itself at its end: what it held.
    fn finish(&mut self) -> Result<&mut LimitedDecompressWriter, GzipBodyError> {
        let ended = match self {
            Self::Gzip(gzip) => gzip.stream.try_finish(),
            Self::Deflate(decoder) => decoder.try_finish(),
        };
        ended.map_err(|_| self.unpacked().failure())?;
        Ok(self.unpacked())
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
    /// plus incremental `JsonElementTally`, `is_json` when its `Content-Type` says it is JSON.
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
        let mut unpacker = Unpacker::new(Packing::Gzip, writer);

        // Feed in 16 KiB slices so decompression bombs abort immediately without allocating full output.
        for chunk in compressed.chunks(16 * 1024) {
            unpacker.write(chunk)?;
        }
        Ok(std::mem::take(&mut unpacker.finish()?.buf))
    }

    /// Streams an Axum HTTP `Body` of gzip, enforcing compressed cap, decompressed cap, and
    /// incremental JSON value count chunk-by-chunk.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn inflate_body(
        &self,
        body: Body,
        declared_content_length: Option<usize>,
        is_json: bool,
    ) -> Result<Vec<u8>, GzipBodyError> {
        let writer = LimitedDecompressWriter::new(self.limit, is_json);
        let unpacker = Unpacker::new(Packing::Gzip, writer);
        self.unpack(body, declared_content_length, unpacker).await
    }

    /// [`Self::inflate_body`], packed as `unpacker` reads it.
    async fn unpack(
        &self,
        mut body: Body,
        declared_content_length: Option<usize>,
        mut unpacker: Unpacker,
    ) -> Result<Vec<u8>, GzipBodyError> {
        if let Some(declared) = declared_content_length {
            if declared > self.limit.bytes {
                return Err(GzipBodyError::TooLarge {
                    limit: self.limit.bytes,
                });
            }
        }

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
            unpacker.write(&chunk)?;
        }

        if compressed_bytes == 0 {
            return Ok(Vec::new());
        }
        Ok(std::mem::take(&mut unpacker.finish()?.buf))
    }

    /// Reads a body that is not compressed before its route does, as Node's body parsers
    /// read every one before routing (`createJsonBodyParserOptions`' verify,
    /// `RequestBodyJson`, #10183): held to the limit as it comes, and its values counted over
    /// its bytes, so no route parses JSON holding more values than it reads. `is_json` when its
    /// `Content-Type` says so. A refusal is the answer: `413` in Node's words past either limit,
    /// `400` for a body that stopped coming before it was all in.
    pub async fn read_body(&self, body: Body, is_json: bool) -> Result<Bytes, Response<Body>> {
        self.read_counting(body, &mut tally_of(self.limit, is_json))
            .await
    }

    /// Reads a request's body up to the limit, as it was sent, and says about how much memory it
    /// takes once its route has read it ([`JsonElementTallyCount::memory`]). So the request can
    /// wait for that before [`Self::handle`] unpacks its body and hands it on. A refusal is the
    /// answer, as there.
    pub async fn receive(
        &self,
        req: Request<Body>,
    ) -> Result<(Request<Body>, usize), Response<Body>> {
        let (parts, body) = req.into_parts();
        let is_json = says_json(&parts.headers);
        let packing = Packing::of(&parts.headers);
        let mut tally = if packing.is_some() {
            JsonElementTally::of_packed_bytes(self.limit)
        } else {
            tally_of(self.limit, is_json)
        };
        let sent = self.read_counting(body, &mut tally).await?;
        let memory = if sent.is_empty() {
            0
        } else if let Some(packing) = packing {
            self.memory_unpacked(&sent, packing, is_json)
                .map_err(IntoResponse::into_response)?
        } else if says_packed(&parts.headers) {
            // Some routes unpack what this guard does not: it may come to all that they take.
            self.limit.most_memory()
        } else {
            tally.count().memory(sent.len())
        };
        Ok((Request::from_parts(parts, Body::from(sent)), memory))
    }

    /// About how much memory a packed body takes once it is unpacked and read. Nothing of it is
    /// kept.
    fn memory_unpacked(
        &self,
        sent: &[u8],
        packing: Packing,
        is_json: bool,
    ) -> Result<usize, GzipBodyError> {
        let writer = LimitedDecompressWriter::that_counts(self.limit, is_json);
        let mut unpacker = Unpacker::new(packing, writer);
        for chunk in sent.chunks(16 * 1024) {
            unpacker.write(chunk)?;
        }
        let unpacked = unpacker.finish()?;
        Ok(unpacked.tally.count().memory(unpacked.length))
    }

    /// Reads a body to its end and keeps nothing of it, for a request that is answered without it:
    /// many senders read no answer before all of theirs is sent. Refused as [`Self::receive`]
    /// refuses one past the limit, or cut off.
    pub async fn read_past(&self, mut body: Body) -> Result<(), Response<Body>> {
        let mut length: usize = 0;
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| body_cut_off_response())?;
            let chunk = frame.into_data().unwrap_or_default();
            length = length.saturating_add(chunk.len());
            if length > self.limit.bytes {
                return Err(request_body_too_large_response(self.limit.bytes));
            }
        }
        Ok(())
    }

    /// [`Self::read_body`], with its values counted in `tally`.
    async fn read_counting(
        &self,
        mut body: Body,
        tally: &mut JsonElementTally,
    ) -> Result<Bytes, Response<Body>> {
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
                return Err(too_many_json_values(tally).into_response());
            }
            read.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(read))
    }

    /// Axum middleware transparently unpacking request bodies whose `Content-Encoding` says gzip
    /// or deflate (`Packing::of`), with decompression-bomb protection (`413` +
    /// `Connection: close`, or `400` for one that is not what the header says).
    ///
    /// A body that is not compressed is read here, and its values counted, before the route
    /// sees it ([`Self::read_body`]), whether it says its length or not: it is read no further
    /// than the chunk that passes the limit. Any body that can be JSON is counted, whatever its
    /// `Content-Type` says.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        if Packing::of(req.headers()).is_some() {
            return match self.unpacked(req).await {
                Ok(unpacked) => next.run(unpacked).await,
                Err(refusal) => refusal,
            };
        }
        let is_json = says_json(req.headers());
        let (parts, body) = req.into_parts();
        let read = match self.read_body(body, is_json).await {
            Ok(read) => read,
            Err(refusal) => return refusal,
        };
        let held = Request::from_parts(parts, Body::from(read));
        next.run(held).await
    }

    /// `req` with its body unpacked, and headers that say so. One whose headers do not say gzip or
    /// deflate stays as it is. A refusal is the answer.
    pub async fn unpacked(self, req: Request<Body>) -> Result<Request<Body>, Response<Body>> {
        let Some(packing) = Packing::of(req.headers()) else {
            return Ok(req);
        };
        let (mut parts, body) = req.into_parts();
        let declared_len = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<usize>().ok());
        let is_json = says_json(&parts.headers);

        let writer = LimitedDecompressWriter::new(self.limit, is_json);
        let unpacker = Unpacker::new(packing, writer);
        let inflated = self.unpack(body, declared_len, unpacker).await;
        let inflated = inflated.map_err(IntoResponse::into_response)?;
        parts.headers.remove(header::CONTENT_ENCODING);
        parts
            .headers
            .insert(header::CONTENT_LENGTH, HeaderValue::from(inflated.len()));
        Ok(Request::from_parts(parts, Body::from(inflated)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    fn gzip(text: &str) -> io::Result<Vec<u8>> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes())?;
        encoder.finish()
    }

    /// Unpacks `packed`, which comes in chunks of `size` and begins with the body's stream of
    /// that number.
    fn unpacked(
        packed: &[u8],
        size: usize,
        stream_number: usize,
    ) -> Result<Vec<u8>, GzipBodyError> {
        let writer = LimitedDecompressWriter {
            stream_number,
            ..LimitedDecompressWriter::new(RequestBodyLimit::ordinary(), true)
        };
        let mut unpacker = Unpacker::new(Packing::Gzip, writer);
        for chunk in packed.chunks(size) {
            unpacker.write(chunk)?;
        }
        Ok(std::mem::take(&mut unpacker.finish()?.buf))
    }

    #[test]
    fn all_gzip_streams_of_a_body_are_read_however_it_is_cut_up() -> io::Result<()> {
        let mut packed = Vec::new();
        for part in [r#"{"up":"#, "", "true}"] {
            packed.extend(gzip(part)?);
        }
        let cut_off = packed[..packed.len() - 1].to_vec();
        let goes_on = [&packed[..], b"more"].concat();
        // Zeros fill it up, and nothing after them is read.
        let filled_up = [&packed[..], b"\0\0more"].concat();
        for size in 1..=filled_up.len() {
            for whole in [&packed, &filled_up] {
                let read = unpacked(whole, size, 1);
                assert_eq!(read, Ok(br#"{"up":true}"#.to_vec()), "{size}");
            }
            for broken in [&cut_off, &goes_on] {
                let read = unpacked(broken, size, 1);
                assert_eq!(read, Err(GzipBodyError::CorruptGzip), "{size}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_body_of_too_many_gzip_streams_is_too_large() -> io::Result<()> {
        let two = [gzip("[1,")?, gzip("2]")?].concat();
        let limit = RequestBodyLimit::ordinary().bytes;
        for (first, expected) in [
            (MAX_GZIP_STREAMS - 1, Ok(b"[1,2]".to_vec())),
            (MAX_GZIP_STREAMS, Err(GzipBodyError::TooLarge { limit })),
        ] {
            assert_eq!(unpacked(&two, two.len(), first), expected);
        }
        Ok(())
    }

    /// serde_json reads the text under this key as JSON of its own, whose values nobody counted.
    #[tokio::test]
    async fn json_whose_values_cannot_be_counted_is_refused_however_it_comes() -> io::Result<()> {
        const KEY: &str = "$serde_json::private::RawValue";
        let limit = RequestBodyLimit::ordinary();
        let is_counted = |json: &str, size: usize| {
            let mut tally = JsonElementTally::new(limit);
            json.as_bytes().chunks(size).all(|chunk| tally.add(chunk))
        };
        let escaped = |character: char| format!("\\u{:04x}", u32::from(character));
        for key in [
            KEY.to_string(),
            KEY.replace('$', &escaped('$')),
            KEY.replace('V', r"\u0056"),
            KEY.chars().map(escaped).collect(),
        ] {
            for json in [
                format!(r#"{{"{key}":"[1,2]"}}"#),
                format!("[{{\"a\\\\\":1, \"{key}\" \n: \"[1,2]\"}}]"),
            ] {
                for size in 1..=json.len() {
                    assert!(!is_counted(&json, size), "{json} in chunks of {size}");
                }
                assert!(count_json_values(json.as_bytes(), limit).is_err(), "{json}");
                let packed = gzip(&json)?;
                let guard = GzipRequestBody::new(limit);
                assert!(guard.inflate_bytes(&packed, true).is_err(), "{json}");
                let refusal = guard.read_body(Body::from(json), false).await.err();
                let refusal = refusal.ok_or_else(|| io::Error::other("it is read"))?;
                assert_eq!(refusal.status(), StatusCode::PAYLOAD_TOO_LARGE);
                let said = refusal.into_body().collect().await;
                let said = said.map_err(io::Error::other)?.to_bytes();
                assert!(String::from_utf8_lossy(&said).contains(KEY), "{said:?}");
            }
            // The same words in a value, or in a longer key.
            for json in [
                format!(r#"{{"a":"{key}","b":["{key}" , 1],"c":"\"{key}\":1"}}"#),
                format!(r#"{{"{key}s":1,"_{key}":2,"{}":3}}"#, &key[..key.len() - 6]),
            ] {
                for size in 1..=json.len() {
                    assert!(is_counted(&json, size), "{json} in chunks of {size}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn the_inflating_writer_keeps_what_it_was_given_when_flushed() {
        let mut writer = LimitedDecompressWriter::new(RequestBodyLimit::ordinary(), false);
        assert_eq!(writer.write(b"abc").ok(), Some(3));
        assert!(writer.flush().is_ok());
        assert_eq!(writer.buf, b"abc");
    }

    #[test]
    fn a_probes_registration_is_as_short_as_an_ordinary_request() {
        for path in ["/probe-ingest/register", "/ingestor/register/", "/register"] {
            assert_eq!(
                request_body_limit_for_path(path, RequestBodyLimit::large()),
                RequestBodyLimit::ordinary(),
                "{path}"
            );
        }
    }

    #[test]
    fn host_ai_agent_ingest_routes_receive_large_body_limit() {
        let ordinary = RequestBodyLimit::ordinary();
        for path in [
            "/host-ai-agent-ingest",
            "/host-ai-agent-ingest/",
            "/host-ai-agent-ingest/job/HostJob_5/heartbeat",
            "/HOST-AI-AGENT-INGEST/job/HostJob_3/result",
        ] {
            assert_eq!(
                request_body_limit_for_path(path, ordinary),
                RequestBodyLimit::large(),
                "{path}"
            );
        }
        assert_eq!(
            request_body_limit_for_path("/host-ai-agent-ingest-other", ordinary),
            ordinary
        );
    }
}
