//! Unit and live PostgreSQL + ClickHouse + Valkey integration tests for Wave 4 Turn 2:
//! - Handoff #14129: validated `HEADER_REQUEST_ID` echoed as `"reference"` on unexplained 500s
//! - Handoff #14332: trace histogram & health numeric + string status codes
//! - Issue #14130: `GET /telemetry/profiles/:profileId/pprof` gzipped protobuf + HTTP 400 missing
//! - Issue #14250: `/telemetry/rum/session-replay/{views,for-exception,target}` and
//!   `/telemetry/{logs,traces,exceptions}/hashed-address-search`
//! - Issue #14251: `ResourceEntityFilter`, `HashedAddressSearch` query binding,
//!   `SecurityWatchlistQueryBinder`, `ProfileSampleItemV3` stacktrace hydration, and
//!   `POST /telemetry/exceptions/resolve-stack-trace` Source Map v3 VLQ resolution.
use crate::common::{
    ndjson, owner_headers, send_json, HeaderCallers, MockClickHouse, TEST_TENANT_ID,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::hashed_address::{
    extract_matched_addresses, hashed_form_of, scrub_hash_token_of_ip,
};
use ou_analytics_api::pprof::{encode_and_compress_pprof, PprofProfile, PprofSample};
use ou_analytics_api::read_scope::{
    AiConnection, LabelledTable, PgResourceScopeStore, ResourceScopeStore,
};
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::session_replay::{
    build_identified_user_keys, build_replay_target_key, encode_replay_chunk_frames,
    has_session_recording_ended, has_tab_recording_ended, normalize_seconds_watched, TabEnd,
};
use ou_analytics_api::source_maps::{
    normalize_path, parse_source_map, resolve_frames_with_maps, score_bundle_match,
    MinifiedStackFrame,
};
use ou_analytics_api::telemetry_api::parse_trace_status_code;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_ch::{
    compute_entity_key, gzip_decompress_bounded, key_for_host, ClickHouseClient, ClickHouseConfig,
    BOUND_WATCHLIST_OP_TYPE,
};
use ou_db_pg::OwnerTableEntry;
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_model_hooks::telemetry_source_map::compress_source_map_brotli;
use ou_schema_ir::find_ch_table;
use ou_wire::{to_error_reference, HEADER_REQUEST_ID};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_ENCRYPTION_SECRET: &str = "wave4-turn2-test-encryption-secret";

const LABEL_A: &str = "aaaaaaaa-1111-4000-8000-000000000001";
const LABEL_B: &str = "aaaaaaaa-1111-4000-8000-000000000002";

const SVC_1: &str = "bbbbbbbb-1111-4000-8000-000000000001";
const SVC_BLOCKED: &str = "bbbbbbbb-1111-4000-8000-000000000002";

const HOST_1: &str = "cccccccc-1111-4000-8000-000000000001";
const DB_SERVER_1: &str = "cccccccc-1111-4000-8000-000000000010";
const DB_ENDPOINT_1: &str = "cccccccc-1111-4000-8000-000000000011";

const RUM_APP_A: &str = "dddddddd-1111-4000-8000-000000000001";
const RUM_APP_B: &str = "dddddddd-1111-4000-8000-000000000002";

const USER_VIEWER: &str = "eeeeeeee-1111-4000-8000-000000000001";
const VIEW_1: &str = "eeeeeeee-1111-4000-8000-000000000010";
const VIEW_2: &str = "eeeeeeee-1111-4000-8000-000000000011";

const EXC_PRIMARY: &str = "ffffffff-1111-4000-8000-000000000001";
const EXC_MERGED: &str = "ffffffff-1111-4000-8000-000000000002";

const SCRUB_RULE_LOG: &str = "11111111-2222-4000-8000-000000000001";
const WATCHLIST_1: &str = "22222222-2222-4000-8000-000000000001";

const SM_INLINE: &str = "33333333-2222-4000-8000-000000000001";
const SM_COMPRESSED: &str = "33333333-2222-4000-8000-000000000002";
const SM_CONTENT_1: &str = "33333333-2222-4000-8000-000000000003";

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: if label_ids.is_empty() {
            None
        } else {
            Some(PermissionScope::Labels)
        },
        team_id: None,
        team_name: None,
    }
}

fn resolver_for_tenant(project_id: &str) -> Arc<InMemoryAuthResolver> {
    let resolver = InMemoryAuthResolver::new(concat!("wave4-turn2", "-jwt-", "signing"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    Arc::new(resolver)
}

fn session_bearer(
    resolver: &InMemoryAuthResolver,
    project_id: &str,
    rows: Vec<UserPermission>,
    is_master_admin: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let user_id = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        &user_id,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        &user_id,
        project_id,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id,
        session_id: None,
        is_master_admin,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&b)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, hdrs, bytes))
}

fn ch_path(table_name: &str) -> Result<&'static str, Box<dyn std::error::Error>> {
    find_ch_table(table_name)
        .and_then(|t| t.crud_api_path)
        .ok_or_else(|| format!("{table_name} crud_api_path missing").into())
}

// ============================================================================
// 1. Handoff #14129: Unexplained 500s echo validated HEADER_REQUEST_ID reference
// ============================================================================

#[tokio::test]
async fn unexplained_500_echoes_validated_request_id_reference_across_routers() -> TestResult {
    let mock =
        MockClickHouse::start(|_| (500, "Code: 999. Internal secret stack trace".into())).await?;
    let router = mock.router()?;

    let valid_req_id = "deadbeef-wave4-14129-trace";
    let expected_ref =
        to_error_reference(valid_req_id).ok_or("valid request id must produce a reference")?;
    assert_eq!(expected_ref.len(), 8);

    let mut hdrs_with_id = owner_headers().to_vec();
    hdrs_with_id.push((HEADER_REQUEST_ID, valid_req_id));

    let mut hdrs_invalid_id = owner_headers().to_vec();
    hdrs_invalid_id.push((HEADER_REQUEST_ID, "req-not-hex-prefix"));

    let mut hdrs_duplicate_id = owner_headers().to_vec();
    hdrs_duplicate_id.push((HEADER_REQUEST_ID, valid_req_id));
    hdrs_duplicate_id.push((HEADER_REQUEST_ID, "cafebabe-second-duplicate"));

    // Cover all three router families: BaseAnalyticsAPI, TelemetryAPI, and PromQL/LogQL
    let cases = [
        (Method::POST, "/logs/get-list", Some(json!({ "query": {} }))),
        (
            Method::POST,
            "/telemetry/logs/histogram",
            Some(json!({
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z"
            })),
        ),
        (
            Method::GET,
            "/prometheus/api/v1/query?query=http_requests_total",
            None,
        ),
        (
            Method::GET,
            "/loki/loki/api/v1/query_range?query=%7Bservice%3D%22api%22%7D",
            None,
        ),
    ];

    for (method, path, payload) in &cases {
        // Valid x-request-id -> 500 JSON contains `"reference"` and embeds it in error text,
        // without leaking the raw ClickHouse failure string.
        let (status, body) = send_json(
            &router,
            method.clone(),
            path,
            &hdrs_with_id,
            payload.clone(),
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {body}");
        let parsed: Value = serde_json::from_str(&body)?;
        assert_eq!(
            parsed["reference"].as_str(),
            Some(expected_ref.as_str()),
            "{path} must echo reference: {parsed}"
        );
        let msg = parsed["error"].as_str().unwrap_or("");
        assert!(
            msg.contains(&expected_ref),
            "{path} error message should cite reference: {msg}"
        );
        assert!(
            !msg.contains("Internal secret stack trace"),
            "{path} leaked raw internal error: {msg}"
        );

        // Missing, malformed, or duplicate x-request-id -> 500 JSON omits `"reference"`.
        for bad_hdrs in [
            &owner_headers()[..],
            &hdrs_invalid_id[..],
            &hdrs_duplicate_id[..],
        ] {
            let (st_no_ref, body_no_ref) =
                send_json(&router, method.clone(), path, bad_hdrs, payload.clone()).await?;
            assert_eq!(st_no_ref, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
            let parsed_no_ref: Value = serde_json::from_str(&body_no_ref)?;
            assert!(
                parsed_no_ref.get("reference").is_none(),
                "{path} must omit reference without single valid request id: {parsed_no_ref}"
            );
        }
    }

    Ok(())
}

// ============================================================================
// 2. Unit tests for #14332, #14130 (pprof protobuf), #14250 (IP hashing), #14251 (VLQ)
// ============================================================================

#[test]
fn trace_status_code_parser_matches_node_numeric_and_string_codes() {
    for (input, expected) in [
        (json!(0), Some(0)),
        (json!(1), Some(1)),
        (json!(2), Some(2)),
        (json!("0"), Some(0)),
        (json!("1"), Some(1)),
        (json!("2"), Some(2)),
        (json!("UNSET"), Some(0)),
        (json!("ok"), Some(1)),
        (json!("Error"), Some(2)),
        (json!("STATUS_CODE_UNSET"), Some(0)),
        (json!("status_code_ok"), Some(1)),
        (json!("STATUS_CODE_ERROR"), Some(2)),
        (json!("  ERROR  "), Some(2)),
        (json!(3), None),
        (json!(-1), None),
        (json!("UNKNOWN"), None),
        (json!(""), None),
        (json!(null), None),
    ] {
        assert_eq!(parse_trace_status_code(&input), expected, "input {input:?}");
    }
}

/// Minimal protobuf wire parser to verify `encode_and_compress_pprof` emits valid
/// `perftools.profiles.Profile` wire bytes (string table, sample types, samples,
/// locations in leaf-first order, functions, timestamps, period).
fn decode_varint(buf: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() {
        let byte = buf[*pos];
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err("varint overflow".into());
        }
    }
    Err("truncated varint".into())
}

#[test]
fn pprof_encoder_produces_valid_gzipped_protobuf_with_leaf_first_locations() -> TestResult {
    let mut labels = serde_json::Map::new();
    labels.insert("service".to_string(), Value::String("checkout".to_string()));

    let profile = PprofProfile {
        profile_id: "prof-unit-1".to_string(),
        profile_type: "cpu".to_string(),
        unit: "nanoseconds".to_string(),
        period_type: "cpu".to_string(),
        period: 10_000_000,
        start_time_nanos: 1_778_752_800_000_000_000,
        end_time_nanos: 1_778_752_801_000_000_000,
        duration_nanos: 1_000_000_000,
        samples: vec![PprofSample {
            // Leaf-first input as stored in ProfileSampleItemV3.stacktrace
            stacktrace: vec![
                "leafFn".to_string(),
                "handleRequest@handler.rs:42".to_string(),
                "main@main.rs:10".to_string(),
            ],
            value: 500_000,
            labels,
        }],
    };

    let gz = encode_and_compress_pprof(&profile)?;
    // Gzip magic bytes 0x1f 0x8b
    assert_eq!(&gz[..2], &[0x1f, 0x8b]);
    let raw = gzip_decompress_bounded(&gz, 1024 * 1024)?;

    let mut string_table: Vec<String> = Vec::new();
    let mut sample_count = 0usize;
    let mut location_count = 0usize;
    let mut function_count = 0usize;
    let mut time_nanos = 0u64;
    let mut duration_nanos = 0u64;
    let mut period = 0u64;
    let mut first_sample_loc_ids: Vec<u64> = Vec::new();

    let mut pos = 0usize;
    while pos < raw.len() {
        let tag = decode_varint(&raw, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x7;
        match wire_type {
            0 => {
                let val = decode_varint(&raw, &mut pos)?;
                match field_num {
                    9 => time_nanos = val,
                    10 => duration_nanos = val,
                    12 => period = val,
                    _ => {}
                }
            }
            2 => {
                let len = decode_varint(&raw, &mut pos)? as usize;
                let end = pos + len;
                let slice = &raw[pos..end];
                pos = end;
                match field_num {
                    2 => {
                        sample_count += 1;
                        // Parse packed location_id (field 1) from Sample message
                        let mut sp = 0usize;
                        while sp < slice.len() {
                            let stag = decode_varint(slice, &mut sp)?;
                            let sf = stag >> 3;
                            let sw = stag & 0x7;
                            if sw == 2 {
                                let slen = decode_varint(slice, &mut sp)? as usize;
                                let sslice = &slice[sp..sp + slen];
                                sp += slen;
                                if sf == 1 {
                                    let mut lp = 0usize;
                                    while lp < sslice.len() {
                                        first_sample_loc_ids.push(decode_varint(sslice, &mut lp)?);
                                    }
                                }
                            } else if sw == 0 {
                                let _ = decode_varint(slice, &mut sp)?;
                            }
                        }
                    }
                    4 => location_count += 1,
                    5 => function_count += 1,
                    6 => string_table.push(String::from_utf8(slice.to_vec())?),
                    _ => {}
                }
            }
            other => return Err(format!("unexpected wire type {other}").into()),
        }
    }

    assert_eq!(string_table.first().map(String::as_str), Some(""));
    assert!(string_table.iter().any(|s| s == "cpu"));
    assert!(string_table.iter().any(|s| s == "nanoseconds"));
    assert!(string_table.iter().any(|s| s == "main"));
    assert!(string_table.iter().any(|s| s == "main.rs"));
    assert!(string_table.iter().any(|s| s == "handleRequest"));
    assert!(string_table.iter().any(|s| s == "handler.rs"));
    assert!(string_table.iter().any(|s| s == "leafFn"));
    assert!(string_table.iter().any(|s| s == "checkout"));
    assert_eq!(sample_count, 1);
    assert_eq!(location_count, 3);
    assert_eq!(function_count, 3);
    assert_eq!(first_sample_loc_ids.len(), 3);
    // Leaf-first means location IDs were allocated leaf->root (1, 2, 3) with leaf first
    assert_eq!(first_sample_loc_ids, vec![1, 2, 3]);
    assert_eq!(time_nanos, 1_778_752_800_000_000_000);
    assert_eq!(duration_nanos, 1_000_000_000);
    assert_eq!(period, 10_000_000);

    Ok(())
}

#[test]
fn hashed_address_ip_classification_canonicalization_and_token_format() {
    let is_hashed =
        |address: &str| hashed_form_of(TEST_ENCRYPTION_SECRET, TEST_TENANT_ID, address).is_some();

    // Public & documentation IPv4s are scrubbed; private/loopback/link-local are NOT
    assert!(is_hashed("203.0.113.5"));
    assert!(is_hashed("8.8.8.8"));
    assert!(!is_hashed("10.0.0.1"));
    assert!(!is_hashed("127.0.0.1"));
    assert!(!is_hashed("169.254.169.254"));
    assert!(!is_hashed("192.168.1.50"));
    assert!(!is_hashed("172.16.0.1"));
    assert!(!is_hashed("100.64.0.1"));

    // Public/doc IPv6 scrubbed; loopback/ULA/link-local NOT scrubbed
    assert!(is_hashed("2001:db8::1"));
    assert!(is_hashed("2001:0db8:0000:0000:0000:0000:0000:0001"));
    assert!(!is_hashed("::1"));
    assert!(!is_hashed("fe80::1"));
    assert!(!is_hashed("fc00::1"));

    // Expanded & compressed IPv6 canonicalize to the same token!
    let t1 = scrub_hash_token_of_ip(TEST_ENCRYPTION_SECRET, TEST_TENANT_ID, "2001:db8::1");
    let t2 = scrub_hash_token_of_ip(
        TEST_ENCRYPTION_SECRET,
        TEST_TENANT_ID,
        "2001:0db8:0000:0000:0000:0000:0000:0001",
    );
    assert_eq!(t1, t2);
    assert!(t1.starts_with("[HASHED:") && t1.ends_with(']'));
    assert_eq!(t1.len(), "[HASHED:]".len() + 16);

    // Deduplicates equivalent IPv6 spellings and omits private IPs
    let matched = extract_matched_addresses(
        TEST_ENCRYPTION_SECRET,
        TEST_TENANT_ID,
        &[
            "from 203.0.113.5 and 10.1.2.3 and 2001:db8::1".to_string(),
            "again 2001:0db8:0000:0000:0000:0000:0000:0001".to_string(),
        ],
    );
    assert_eq!(matched, vec!["203.0.113.5", "2001:db8::1"]);
}

#[test]
fn source_map_v3_plain_and_indexed_sections_resolve_with_snippet() -> TestResult {
    assert_eq!(
        normalize_path("https://cdn.example.com/static/js/app.min.js?v=123#top"),
        "static/js/app.min.js"
    );
    assert!(
        score_bundle_match(
            "static/js/app.min.js",
            "https://cdn.example.com/static/js/app.min.js"
        ) > 0
    );

    let orig_src = (1..=12)
        .map(|i| format!("const line{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n");

    // Plain Source Map v3: "UAEIA" -> genCol=10 (0-based; a stack frame says 11), src=0,
    // origLine=2 (1-based: 3), origCol=4 (1-based: 5), name=0
    let plain_json = json!({
        "version": 3,
        "sourceRoot": "src/",
        "sources": ["checkout.ts"],
        "sourcesContent": [orig_src],
        "names": ["submitOrder"],
        "mappings": "UAEIA"
    })
    .to_string();

    let plain_map = parse_source_map("static/js/app.min.js", &plain_json)
        .ok_or("plain source map should parse")?;

    // Indexed sections map: offset { line: 10, column: 0 } -> generated line 11, col 10
    let indexed_json = json!({
        "version": 3,
        "sections": [
            {
                "offset": { "line": 10, "column": 0 },
                "map": {
                    "version": 3,
                    "sources": ["src/worker.ts"],
                    "sourcesContent": [orig_src],
                    "names": ["runWorker"],
                    "mappings": "UAEIA"
                }
            }
        ]
    })
    .to_string();

    let indexed_map = parse_source_map("static/js/worker.min.js", &indexed_json)
        .ok_or("indexed source map should parse")?;

    let frames = vec![
        MinifiedStackFrame {
            function_name: "t".to_string(),
            file_name: "https://cdn.example.com/static/js/app.min.js".to_string(),
            line_number: 1,
            column_number: Some(11),
            in_app: true,
        },
        MinifiedStackFrame {
            function_name: "w".to_string(),
            file_name: "webpack:///static/js/worker.min.js".to_string(),
            line_number: 11,
            column_number: Some(11),
            in_app: true,
        },
    ];

    let resolved = resolve_frames_with_maps(&frames, &[plain_map, indexed_map]);
    assert_eq!(resolved.len(), 2);

    assert!(resolved[0].resolved);
    assert_eq!(
        resolved[0].original_file_name.as_deref(),
        Some("src/checkout.ts")
    );
    assert_eq!(resolved[0].original_line_number, Some(3));
    assert_eq!(resolved[0].original_column_number, Some(5));
    assert_eq!(
        resolved[0].original_function_name.as_deref(),
        Some("submitOrder")
    );
    let snippet = resolved[0]
        .source_code_snippet
        .as_ref()
        .ok_or("expected source snippet")?;
    assert_eq!(snippet.start_line, 1);
    assert_eq!(snippet.highlight_line, 3);
    assert_eq!(snippet.lines.len(), 6); // lines 1..=6 (3-3 is 0, so 1; 3+3=6)

    assert!(resolved[1].resolved);
    assert_eq!(
        resolved[1].original_file_name.as_deref(),
        Some("src/worker.ts")
    );
    assert_eq!(resolved[1].original_line_number, Some(3));
    assert_eq!(
        resolved[1].original_function_name.as_deref(),
        Some("runWorker")
    );

    Ok(())
}

// ============================================================================
// 3. Full live PostgreSQL + live ClickHouse + live Valkey integration tests
//    covering #14332, #14130, #14250, and #14251 end-to-end
// ============================================================================

async fn seed_live_pg_and_ch() -> Result<
    Option<(
        ou_testkit::TestPgDatabase,
        PgPool,
        ou_testkit::TestClickHouseDatabase,
        ClickHouseClient,
    )>,
    Box<dyn std::error::Error>,
> {
    let Some((pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(None);
    };

    let p = TEST_TENANT_ID;
    let host_ident = "web-01.internal";
    let db_ep = "pg-primary.internal:5432";
    let hashed_ip_token = scrub_hash_token_of_ip(TEST_ENCRYPTION_SECRET, p, "203.0.113.42");

    // Build a valid Source Map v3 and compress it for TelemetrySourceMapContent
    let orig_src = (1..=12)
        .map(|i| format!("export const step{i} = () => {i};"))
        .collect::<Vec<_>>()
        .join("\n");
    let map_json = json!({
        "version": 3,
        "sourceRoot": "src/",
        "sources": ["checkout.ts"],
        "sourcesContent": [orig_src],
        "names": ["chargeCard"],
        "mappings": "UAEIA"
    })
    .to_string();
    let compressed_map = compress_source_map_brotli(&map_json)?;
    let map_len = map_json.len() as i32;

    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;

    // Labels, Services, Host, DatabaseServer + Endpoint, RUM Applications, Users, Replay Views
    for stmt in [
        format!(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES
               ('{LABEL_A}', 1, '{p}', 'Label A', 'label-a', '#00ff00'),
               ('{LABEL_B}', 1, '{p}', 'Label B', 'label-b', '#ff0000')"#
        ),
        format!(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug) VALUES
               ('{SVC_1}', 1, '{p}', 'Checkout API', 'checkout-api'),
               ('{SVC_BLOCKED}', 1, '{p}', 'Restricted API', 'restricted-api')"#
        ),
        format!(
            r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES
               ('{SVC_1}', '{LABEL_A}'),
               ('{SVC_BLOCKED}', '{LABEL_B}')"#
        ),
        format!(
            r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier") VALUES
               ('{HOST_1}', 1, '{p}', 'Web 01', 'web-01', '{host_ident}')"#
        ),
        format!(
            r#"INSERT INTO "DatabaseServer" (_id, version, "projectId", name, slug, "databaseIdentifier", "dbSystem") VALUES
               ('{DB_SERVER_1}', 1, '{p}', 'Orders PG', 'orders-pg', 'orders-pg', 'postgresql')"#
        ),
        format!(
            r#"INSERT INTO "DatabaseServerEndpoint" (_id, version, "projectId", "databaseServerId", endpoint, "isPrimary") VALUES
               ('{DB_ENDPOINT_1}', 1, '{p}', '{DB_SERVER_1}', '{db_ep}', true)"#
        ),
        format!(
            r#"INSERT INTO "RumApplication" (_id, version, "projectId", name, slug, "appIdentifier") VALUES
               ('{RUM_APP_A}', 1, '{p}', 'Web Store', 'web-store', 'Web-Store.Prod'),
               ('{RUM_APP_B}', 1, '{p}', 'Admin Portal', 'admin-portal', 'Admin-Portal.Prod')"#
        ),
        format!(
            r#"INSERT INTO "RumApplicationLabel" ("rumApplicationId", "labelId") VALUES
               ('{RUM_APP_A}', '{LABEL_A}'),
               ('{RUM_APP_B}', '{LABEL_B}')"#
        ),
        format!(
            r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES
               ('{USER_VIEWER}', 1, 'Alice Reviewer', 'alice@example.com', 'alice-reviewer')"#
        ),
        format!(
            r#"INSERT INTO "RumSessionReplayView"
               (_id, version, "projectId", "rumApplicationId", "sessionId", "viewedByUserId", "viewedAt", "secondsWatched", "accessReason")
               VALUES
               ('{VIEW_1}', 1, '{p}', '{RUM_APP_A}', 'sess-a1', '{USER_VIEWER}', '2026-05-14T10:05:00Z', 42, 'Investigating checkout bug'),
               ('{VIEW_2}', 1, '{p}', '{RUM_APP_A}', 'sess-a1', '{USER_VIEWER}', '2026-05-14T10:15:00Z', 95, 'Follow-up verification')"#
        ),
        format!(
            r#"INSERT INTO "TelemetryException"
               (_id, version, "projectId", "primaryEntityId", fingerprint, "mergedIntoTelemetryExceptionId")
               VALUES
               ('{EXC_PRIMARY}', 1, '{p}', '{RUM_APP_A}', 'fp-primary', NULL),
               ('{EXC_MERGED}', 1, '{p}', '{RUM_APP_A}', 'fp-merged', '{EXC_PRIMARY}')"#
        ),
        format!(
            r#"INSERT INTO "LogScrubRule"
               (_id, version, "projectId", name, "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
               VALUES
               ('{SCRUB_RULE_LOG}', 1, '{p}', 'Hash client IPs', 'ipAddress', 'hash', 'both', true, 1)"#
        ),
        format!(
            r#"INSERT INTO "SecurityWatchlist"
               (_id, version, "projectId", name, "entityType", source, "valueCount")
               VALUES
               ('{WATCHLIST_1}', 1, '{p}', 'Blocked IPs', 'IPAddress', 'Values', 4)"#
        ),
        format!(
            r#"INSERT INTO "SecurityWatchlistItem"
               (_id, version, "projectId", "securityWatchlistId", value, "expiresAt")
               VALUES
               ('22222222-2222-4000-8000-000000000011', 1, '{p}', '{WATCHLIST_1}', '203.0.113.99', NULL),
               ('22222222-2222-4000-8000-000000000012', 1, '{p}', '{WATCHLIST_1}', '198.51.100.0/24', '2099-01-01T00:00:00Z'),
               ('22222222-2222-4000-8000-000000000013', 1, '{p}', '{WATCHLIST_1}', '*.evil.example', NULL),
               ('22222222-2222-4000-8000-000000000014', 1, '{p}', '{WATCHLIST_1}', '192.0.2.55', '2020-01-01T00:00:00Z')"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.as_str()))
            .execute(&mut *tx)
            .await?;
    }

    // TelemetrySourceMapContent + two TelemetrySourceMap rows (one compressed, one inline)
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMapContent"
           (_id, version, "projectId", "serviceId", "contentHash", "sizeInBytes", "compressedContent")
           VALUES ($1, 1, $2, $3, 'sha256-checkout-v1', $4, $5)"#,
    )
    .bind(Uuid::parse_str(SM_CONTENT_1)?)
    .bind(Uuid::parse_str(p)?)
    .bind(Uuid::parse_str(SVC_1)?)
    .bind(map_len)
    .bind(&compressed_map)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap"
           (_id, version, "projectId", "serviceId", "serviceVersion", "bundlePath", content, "sizeInBytes", "contentHash", "createdAt")
           VALUES
           ($1, 1, $2, $3, '1.2.3', 'static/js/app.min.js', NULL, $4, 'sha256-checkout-v1', '2026-05-14T10:00:00Z'),
           ($5, 1, $2, $3, '1.2.3', 'static/js/extra.min.js', $6, $4, NULL, '2026-05-14T09:00:00Z')"#,
    )
    .bind(Uuid::parse_str(SM_COMPRESSED)?)
    .bind(Uuid::parse_str(p)?)
    .bind(Uuid::parse_str(SVC_1)?)
    .bind(map_len)
    .bind(Uuid::parse_str(SM_INLINE)?)
    .bind(&map_json)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    // Compute canonical entity keys matching ingest
    let host_ek = key_for_host(p, host_ident);
    // `keyForDatabaseEndpoint` of the stored endpoint as Node parsed it: the key ingest
    // stamps on a client span that calls `pg-primary.internal` (PostgreSQL's port 5432).
    let mut db_ep_attrs = BTreeMap::new();
    db_ep_attrs.insert("server.address", "pg-primary.internal");
    db_ep_attrs.insert("server.port", "5432");
    let db_ep_ek = compute_entity_key(p, "database.server", &db_ep_attrs);

    // Seed ClickHouse: SpanItemV3 (#14332 status codes + #14251 resourceFilters)
    let spans = [
        json!({
            "_id": "sp-unset",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "startTime": "2026-05-14 10:00:00.000000000",
            "endTime": "2026-05-14 10:00:01.000000000",
            "startTimeUnixNano": 1778752800000000000u64,
            "endTimeUnixNano": 1778752801000000000u64,
            "durationUnixNano": 1000000000u64,
            "traceId": "tr-1",
            "spanId": "sn-1",
            "statusCode": 0,
            "name": "GET /health",
            "entityKeys": [host_ek],
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "sp-ok",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "startTime": "2026-05-14 10:05:00.000000000",
            "endTime": "2026-05-14 10:05:01.000000000",
            "startTimeUnixNano": 1778753100000000000u64,
            "endTimeUnixNano": 1778753101000000000u64,
            "durationUnixNano": 2000000000u64,
            "traceId": "tr-2",
            "spanId": "sn-2",
            "statusCode": 1,
            "name": "POST /pay",
            "entityKeys": [db_ep_ek],
            "attributes": {"resource.host.name": host_ident},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:05:00"
        }),
        json!({
            "_id": "sp-err",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "startTime": "2026-05-14 10:10:00.000000000",
            "endTime": "2026-05-14 10:10:01.000000000",
            "startTimeUnixNano": 1778753400000000000u64,
            "endTimeUnixNano": 1778753401000000000u64,
            "durationUnixNano": 3000000000u64,
            "traceId": "tr-3",
            "spanId": "sn-3",
            "statusCode": 2,
            "name": "POST /checkout",
            "entityKeys": [],
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:10:00"
        }),
    ];
    let span_ndjson = spans
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("SpanItemV3Local", span_ndjson.as_bytes())
        .await?;

    // Seed ClickHouse: LogItemV3 (#14251 resourceFilters + HashedAddressSearch query bind)
    let logs = [
        json!({
            "_id": "log-host-ek",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:00:00.000000000",
            "timeUnixNano": 1778752800000000000u64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": format!("client {hashed_ip_token} signed in"),
            "attributes": {"client.ip": hashed_ip_token},
            "entityKeys": [host_ek],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "log-host-attr",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:02:00.000000000",
            "timeUnixNano": 1778752920000000000u64,
            "severityText": "WARN",
            "severityNumber": 13,
            "body": "legacy pre-entityKeys log",
            "attributes": {"resource.host.name": host_ident},
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:02:00"
        }),
        json!({
            "_id": "log-db-ep",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "time": "2026-05-14 10:04:00.000000000",
            "timeUnixNano": 1778753040000000000u64,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": "slow pg query",
            "attributes": {},
            "entityKeys": [db_ep_ek],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:04:00"
        }),
    ];
    let log_ndjson = logs
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("LogItemV3Local", log_ndjson.as_bytes())
        .await?;

    // Seed ClickHouse: ExceptionItemV3 (#14250 for-exception + #14251 hashed address bind)
    let exceptions = [
        json!({
            "_id": "ex-1",
            "projectId": p,
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor",
            "time": "2026-05-14 10:10:00.000000000",
            "timeUnixNano": 1778753400000000000u64,
            "exceptionType": "TypeError",
            "message": format!("rejected request from {hashed_ip_token}"),
            "fingerprint": "fp-primary",
            "sessionId": "sess-a1",
            "duplicateOf": "",
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:10:00"
        }),
        json!({
            "_id": "ex-merged",
            "projectId": p,
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor",
            "time": "2026-05-14 10:12:00.000000000",
            "timeUnixNano": 1778753520000000000u64,
            "exceptionType": "TypeError",
            "message": "merged crash",
            "fingerprint": "fp-merged",
            "sessionId": "sess-a-merged",
            "duplicateOf": "",
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:12:00"
        }),
    ];
    let exc_ndjson = exceptions
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("ExceptionItemV3Local", exc_ndjson.as_bytes())
        .await?;

    // Seed ClickHouse: RumSessionV1 (#14250 views + for-exception)
    let rum_sessions = [
        json!({
            "_id": "rs-a1",
            "projectId": p,
            "rumApplicationId": RUM_APP_A,
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor",
            "startTime": "2026-05-14 10:00:00.000000000",
            "endTime": "2026-05-14 10:15:00.000000000",
            "sessionId": "sess-a1",
            "version": 1,
            "isFinalized": true,
            "durationMs": 900000,
            "hasError": true,
            "errorCount": 1,
            "exceptionFingerprints": ["fp-primary"],
            "entryUrl": "https://shop.example.com/checkout",
            "browserName": "Chrome",
            "osName": "macOS",
            "deviceType": "desktop",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "rs-a-merged",
            "projectId": p,
            "rumApplicationId": RUM_APP_A,
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor",
            "startTime": "2026-05-14 10:05:00.000000000",
            "endTime": "2026-05-14 10:14:00.000000000",
            "sessionId": "sess-a-merged",
            "version": 1,
            "isFinalized": true,
            "durationMs": 540000,
            "hasError": true,
            "errorCount": 1,
            "exceptionFingerprints": ["fp-merged"],
            "entryUrl": "https://shop.example.com/cart",
            "browserName": "Firefox",
            "osName": "Linux",
            "deviceType": "desktop",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:05:00"
        }),
        // Session on Label-B RUM app with the SAME fingerprint (must be hidden from Label-A caller!)
        json!({
            "_id": "rs-b1",
            "projectId": p,
            "rumApplicationId": RUM_APP_B,
            "primaryEntityId": RUM_APP_B,
            "primaryEntityType": "RealUserMonitor",
            "startTime": "2026-05-14 10:06:00.000000000",
            "endTime": "2026-05-14 10:11:00.000000000",
            "sessionId": "sess-b1",
            "version": 1,
            "isFinalized": true,
            "durationMs": 300000,
            "hasError": true,
            "errorCount": 1,
            "exceptionFingerprints": ["fp-primary"],
            "entryUrl": "https://admin.example.com/",
            "browserName": "Safari",
            "osName": "macOS",
            "deviceType": "desktop",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:06:00"
        }),
        // Session outside the 4h5m errorTimeUnixMs lookback window
        json!({
            "_id": "rs-a-old",
            "projectId": p,
            "rumApplicationId": RUM_APP_A,
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor",
            "startTime": "2026-05-14 01:00:00.000000000",
            "endTime": "2026-05-14 01:10:00.000000000",
            "sessionId": "sess-a-old",
            "version": 1,
            "isFinalized": true,
            "durationMs": 600000,
            "hasError": true,
            "errorCount": 1,
            "exceptionFingerprints": ["fp-primary"],
            "entryUrl": "https://shop.example.com/old",
            "browserName": "Chrome",
            "osName": "Windows",
            "deviceType": "desktop",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 01:00:00"
        }),
    ];
    let rum_ndjson = rum_sessions
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("RumSessionV1Local", rum_ndjson.as_bytes())
        .await?;

    // Seed ClickHouse: SecurityEventItemV1 (#14251 SecurityWatchlistQueryBinder)
    let sec_events = [
        json!({
            "_id": "sec-exact",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "time": "2026-05-14 10:00:00.000000000",
            "principalIp": "203.0.113.99",
            "principalHost": "ok.example",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "sec-cidr",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "time": "2026-05-14 10:01:00.000000000",
            "principalIp": "198.51.100.77",
            "principalHost": "ok.example",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:01:00"
        }),
        json!({
            "_id": "sec-wild",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "time": "2026-05-14 10:02:00.000000000",
            "principalIp": "192.0.2.1",
            "principalHost": "c2.evil.example",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:02:00"
        }),
        json!({
            "_id": "sec-expired",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "time": "2026-05-14 10:03:00.000000000",
            "principalIp": "192.0.2.55",
            "principalHost": "expired.example",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:03:00"
        }),
    ];
    let sec_ndjson = sec_events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("SecurityEventItemV1Local", sec_ndjson.as_bytes())
        .await?;

    // Seed ClickHouse: ProfileItemV3, ProfileSampleItemV3, ProfileStackV1 (#14130 & #14251)
    let profile_row = json!({
        "_id": "row-id-different-from-profile-id",
        "projectId": p,
        "primaryEntityId": SVC_1,
        "primaryEntityType": "Service",
        "profileId": "prof-ext-99",
        "startTime": "2026-05-14 10:00:00.000000000",
        "endTime": "2026-05-14 10:00:01.000000000",
        "startTimeUnixNano": 1778752800000000000u64,
        "endTimeUnixNano": 1778752801000000000u64,
        "durationNano": 1000000000u64,
        "profileType": "cpu",
        "unit": "nanoseconds",
        "periodType": "cpu",
        "period": 10000000u64,
        "sampleCount": 2,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": "2026-05-14 10:00:00"
    });
    let profile_bytes = format!("{profile_row}\n");
    ch_client
        .insert_json_each_row_bytes("ProfileItemV3Local", profile_bytes.as_bytes())
        .await?;

    let stack_row = json!({
        "projectId": p,
        "stacktraceHash": "stack-hash-hydrated",
        "stacktrace": ["rootMain@main.rs:1", "hydratedLeaf@worker.rs:88"],
        "retentionDate": "2099-01-01 00:00:00"
    });
    let stack_bytes = format!("{stack_row}\n");
    ch_client
        .insert_json_each_row_bytes("ProfileStackV1Local", stack_bytes.as_bytes())
        .await?;

    let sample_rows = [
        json!({
            "_id": "ps-inline",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "profileId": "prof-ext-99",
            "time": "2026-05-14 10:00:00.000000000",
            "timeUnixNano": 1778752800000000000u64,
            "stacktrace": ["inlineRoot@app.rs:5", "inlineLeaf@app.rs:12"],
            "stacktraceHash": "",
            "frameTypes": ["native", "native"],
            "value": 300000u64,
            "profileType": "cpu",
            "labels": {"env": "prod"},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
        json!({
            "_id": "ps-hydrated",
            "projectId": p,
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service",
            "profileId": "prof-ext-99",
            "time": "2026-05-14 10:00:00.500000000",
            "timeUnixNano": 1778752800500000000u64,
            "stacktrace": [],
            "stacktraceHash": "stack-hash-hydrated",
            "frameTypes": ["native", "native"],
            "value": 700000u64,
            "profileType": "cpu",
            "labels": {"env": "prod"},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00"
        }),
    ];
    let sample_ndjson = sample_rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("ProfileSampleItemV3Local", sample_ndjson.as_bytes())
        .await?;

    Ok(Some((pg_db, pool, ch_db, ch_client)))
}

#[tokio::test]
async fn live_turn2_pprof_trace_histogram_replay_rewrites_and_source_maps() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed_live_pg_and_ch().await? else {
        return Ok(());
    };

    let auth = resolver_for_tenant(TEST_TENANT_ID);
    let callers = Arc::new(AuthenticatedCallers::new(
        Arc::clone(&auth) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));

    // Attach real Valkey backend when OU_TEST_VALKEY_URL is configured (as in CI & local dev).
    let valkey_url = std::env::var("OU_TEST_VALKEY_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let valkey_backend: Option<Arc<ValkeyCacheBackend>> = match valkey_url.as_deref() {
        Some(url) => Some(Arc::new(ValkeyCacheBackend::connect(url).await?)),
        None => None,
    };
    let cache = match valkey_backend.as_ref() {
        Some(vk) => SnappedWindowCache::new(Arc::clone(vk) as Arc<dyn CacheBackend>),
        None => SnappedWindowCache::default(),
    };

    let state = Arc::new(
        AnalyticsApiState::new(ch_client.clone(), callers.clone())
            .with_cache(cache.clone())
            .with_pg_pool(pool.clone())
            .with_encryption_secret(TEST_ENCRYPTION_SECRET),
    );
    let router = analytics_router(Arc::clone(&state));

    let owner_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ProjectOwner", &[])],
        false,
    )?;
    let owner_hdrs = [
        ("tenantid", TEST_TENANT_ID),
        ("authorization", owner_tok.as_str()),
    ];

    // ------------------------------------------------------------------------
    // A. Handoff #14332: Trace histogram & health with numeric + string status codes
    // ------------------------------------------------------------------------
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/histogram",
        &owner_hdrs,
        Some(json!({
            "startTime": "2026-05-14T09:55:00Z",
            "endTime": "2026-05-14T10:20:00Z",
            "statusCodes": ["ERROR"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let hist_err: Value = serde_json::from_str(&body)?;
    let buckets = hist_err["buckets"].as_array().ok_or("buckets array")?;
    assert_eq!(buckets.len(), 1, "{hist_err}");
    assert_eq!(buckets[0]["series"], "error");

    // Mix of numeric and string status codes ("OK", "2")
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/histogram",
        &owner_hdrs,
        Some(json!({
            "startTime": "2026-05-14T09:55:00Z",
            "endTime": "2026-05-14T10:20:00Z",
            "statusCodes": ["OK", "2"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let hist_mix: Value = serde_json::from_str(&body)?;
    let series_set: Vec<&str> = hist_mix["buckets"]
        .as_array()
        .ok_or("buckets")?
        .iter()
        .filter_map(|b| b["series"].as_str())
        .collect();
    assert!(
        series_set.contains(&"ok") && series_set.contains(&"error"),
        "{series_set:?}"
    );
    assert!(!series_set.contains(&"unset"), "{series_set:?}");

    // Excluded status codes (string + numeric): exclude "UNSET" and 1 -> only "error" remains
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/histogram",
        &owner_hdrs,
        Some(json!({
            "startTime": "2026-05-14T09:55:00Z",
            "endTime": "2026-05-14T10:20:00Z",
            "excludedStatusCodes": ["STATUS_CODE_UNSET", 1]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let hist_exc: Value = serde_json::from_str(&body)?;
    let exc_series: Vec<&str> = hist_exc["buckets"]
        .as_array()
        .ok_or("buckets")?
        .iter()
        .filter_map(|b| b["series"].as_str())
        .collect();
    assert_eq!(exc_series, vec!["error"]);

    // ------------------------------------------------------------------------
    // B. Issue #14130: GET /telemetry/profiles/:profileId/pprof
    // ------------------------------------------------------------------------
    // Missing profile -> HTTP 400 "Profile not found" (NOT 404!)
    let (st_missing, body_missing) = send_json(
        &router,
        Method::GET,
        "/telemetry/profiles/does-not-exist/pprof",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_missing, StatusCode::BAD_REQUEST, "{body_missing}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_missing)?["message"],
        "Profile not found"
    );

    // Existing profile looked up by `profileId` (differs from `_id`) -> gzipped protobuf
    // containing BOTH inline sample frames AND ProfileStackV1-hydrated frames!
    let (st_pprof, pprof_hdrs, pprof_bytes) = send_raw(
        &router,
        Method::GET,
        "/telemetry/profiles/prof-ext-99/pprof",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_pprof, StatusCode::OK);
    assert_eq!(
        pprof_hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/x-protobuf")
    );
    assert_eq!(
        pprof_hdrs
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=profile-prof-ext-99.pb.gz")
    );
    let pprof_raw = gzip_decompress_bounded(&pprof_bytes, 1024 * 1024)?;
    let pprof_lossy = String::from_utf8_lossy(&pprof_raw);
    assert!(
        pprof_lossy.contains("inlineLeaf"),
        "expected inline sample function in pprof protobuf"
    );
    assert!(
        pprof_lossy.contains("hydratedLeaf"),
        "expected ProfileStackV1-hydrated sample function in pprof protobuf"
    );

    // ------------------------------------------------------------------------
    // C. Issue #14250: Replay views, for-exception, target (live Valkey), hashed-address-search
    // ------------------------------------------------------------------------
    // C1. POST /telemetry/rum/session-replay/views
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &owner_hdrs,
        Some(json!({ "sessionId": "sess-a1", "rumApplicationId": RUM_APP_A })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let views_resp: Value = serde_json::from_str(&body)?;
    let views = views_resp["views"].as_array().ok_or("views array")?;
    assert_eq!(views.len(), 2, "{views_resp}");
    // Ordered by viewedAt DESC -> VIEW_2 first
    assert_eq!(views[0]["id"], VIEW_2);
    assert_eq!(views[0]["viewedByUser"]["email"], "alice@example.com");
    assert_eq!(views[0]["secondsWatched"], 95);
    assert_eq!(views[1]["id"], VIEW_1);

    // List-only RUM reader (lacks ReadRumSessionReplayPayload) gets 422
    let list_only_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ReadRumSessionReplay", &[])],
        false,
    )?;
    let (st_denied, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &[
            ("tenantid", TEST_TENANT_ID),
            ("authorization", list_only_tok.as_str()),
        ],
        Some(json!({ "sessionId": "sess-a1" })),
    )
    .await?;
    assert_eq!(st_denied, StatusCode::UNPROCESSABLE_ENTITY);

    // Missing session -> 404
    let (st_not_found, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &owner_hdrs,
        Some(json!({ "sessionId": "nonexistent-session" })),
    )
    .await?;
    assert_eq!(st_not_found, StatusCode::NOT_FOUND);

    // C2. POST /telemetry/rum/session-replay/for-exception
    // Label-A scoped caller sees Label-A primary + merged sessions, NEVER Label-B (`sess-b1`),
    // and `errorTimeUnixMs` excludes `sess-a-old` outside `[t - 4h5m, t + 5m]`!
    let label_a_rum_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ReadRumSessionReplay", &[LABEL_A])],
        false,
    )?;
    let label_a_hdrs = [
        ("tenantid", TEST_TENANT_ID),
        ("authorization", label_a_rum_tok.as_str()),
    ];
    let error_time_ms: i64 =
        chrono::DateTime::parse_from_rfc3339("2026-05-14T10:15:00Z")?.timestamp_millis();
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/for-exception",
        &label_a_hdrs,
        Some(json!({
            "fingerprint": "fp-primary",
            "errorTimeUnixMs": error_time_ms
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let for_exc: Value = serde_json::from_str(&body)?;
    let session_ids: Vec<&str> = for_exc["sessions"]
        .as_array()
        .ok_or("sessions")?
        .iter()
        .filter_map(|s| s["sessionId"].as_str())
        .collect();
    assert!(session_ids.contains(&"sess-a1"), "{session_ids:?}");
    assert!(
        session_ids.contains(&"sess-a-merged"),
        "merged exception group fingerprint must be included: {session_ids:?}"
    );
    assert!(
        !session_ids.contains(&"sess-b1"),
        "Label-B RUM app session must be excluded for Label-A caller: {session_ids:?}"
    );
    assert!(
        !session_ids.contains(&"sess-a-old"),
        "session outside errorTimeUnixMs window must be excluded: {session_ids:?}"
    );

    // Invalid window (startTime > endTime) -> 400
    let (st_bad_win, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/for-exception",
        &owner_hdrs,
        Some(json!({
            "fingerprint": "fp-primary",
            "startTime": "2026-05-14T12:00:00Z",
            "endTime": "2026-05-14T10:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st_bad_win, StatusCode::BAD_REQUEST);

    // C3. POST /telemetry/rum/session-replay/target (against LIVE VALKEY when configured!)
    let unique_user_ref = format!("w4-test-user-{}", Uuid::new_v4());
    let expected_valkey_key = build_replay_target_key(
        TEST_ENCRYPTION_SECRET,
        TEST_TENANT_ID,
        "Web-Store.Prod",
        &unique_user_ref,
    );

    // Always clean up key from shared Valkey at the end of this sub-test!
    let target_test_res: TestResult = async {
        // Initial status -> isPending: false
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &owner_hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "userRef": unique_user_ref,
                "action": "status"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({ "isPending": false })
        );

        // Set -> isPending: true, and verify exact key directly in Valkey!
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &owner_hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "userRef": unique_user_ref,
                "action": "set"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({ "isPending": true })
        );

        if let Some(ref vk) = valkey_backend {
            let direct = vk.get(&expected_valkey_key).await?;
            assert_eq!(
                direct.as_deref(),
                Some("1"),
                "Valkey key {expected_valkey_key} must hold '1' matching ou-ingest"
            );
        }

        // Status -> isPending: true
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &owner_hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "userRef": unique_user_ref,
                "action": "status"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({ "isPending": true })
        );

        // Clear -> isPending: false, and key deleted from Valkey
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &owner_hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "userRef": unique_user_ref,
                "action": "clear"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({ "isPending": false })
        );

        if let Some(ref vk) = valkey_backend {
            let direct = vk.get(&expected_valkey_key).await?;
            assert_eq!(direct, None, "Valkey key must be removed on clear");
        }

        // Viewer without EditRumApplication gets 422
        let (st_ro, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &label_a_hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "userRef": unique_user_ref,
                "action": "set"
            })),
        )
        .await?;
        assert_eq!(st_ro, StatusCode::UNPROCESSABLE_ENTITY);

        // An application that is not there is refused as one out of reach is
        let (st_no_app, body_no_app) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &owner_hdrs,
            Some(json!({
                "rumApplicationId": Uuid::new_v4().to_string(),
                "userRef": unique_user_ref,
                "action": "status"
            })),
        )
        .await?;
        assert_eq!(st_no_app, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            body_no_app.contains("You do not have access to session replays for this application."),
            "{body_no_app}"
        );
        Ok(())
    }
    .await;
    if let Some(ref vk) = valkey_backend {
        let _ = vk.delete(&expected_valkey_key).await;
    }
    target_test_res?;

    // C4. POST /telemetry/{logs,traces,exceptions}/hashed-address-search
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/hashed-address-search",
        &owner_hdrs,
        Some(json!({ "texts": ["hit from 203.0.113.42 and 10.0.0.1"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let log_hash_resp: Value = serde_json::from_str(&body)?;
    assert_eq!(log_hash_resp, json!({ "addresses": ["203.0.113.42"] }));

    // Traces has NO TraceScrubRule -> empty array
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/hashed-address-search",
        &owner_hdrs,
        Some(json!({ "texts": ["203.0.113.42"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body)?,
        json!({ "addresses": [] })
    );

    // Exceptions checks LogScrubRule OR TraceScrubRule -> returns the matched address
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/hashed-address-search",
        &owner_hdrs,
        Some(json!({ "texts": ["203.0.113.42"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body)?["addresses"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // Caller reaching 0 log resources gets empty `addresses: []`
    let empty_label_id = Uuid::new_v4().to_string();
    let zero_log_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ReadTelemetryServiceLog", &[empty_label_id.as_str()])],
        false,
    )?;
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/hashed-address-search",
        &[
            ("tenantid", TEST_TENANT_ID),
            ("authorization", zero_log_tok.as_str()),
        ],
        Some(json!({ "texts": ["203.0.113.42"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body)?,
        json!({ "addresses": [] })
    );

    // ------------------------------------------------------------------------
    // D. Issue #14251: ResourceEntityFilter, HashedAddressSearch bind,
    //    SecurityWatchlistQueryBinder, ProfileSampleItemV3 hydration, ResolveStackTrace
    // ------------------------------------------------------------------------
    let log_path = ch_path("LogItemV3")?;
    let span_path = ch_path("SpanItemV3")?;
    let exc_path = ch_path("ExceptionItemV3")?;
    let sec_path = ch_path("SecurityEventItemV1")?;
    let prof_sample_path = ch_path("ProfileSampleItemV3")?;

    // D1. ResourceEntityFilter on LogItemV3 (hostId matches BOTH entityKeys & resource.host.name!)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{log_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "resourceFilters": { "hostId": [HOST_1] } },
            "select": { "_id": true },
            "sort": { "_id": "ASC" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let log_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(log_ids, vec!["log-host-attr", "log-host-ek"]);

    // excludedResourceFilters on LogItemV3 -> only log-db-ep survives
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{log_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "excludedResourceFilters": { "hostId": [HOST_1] } },
            "select": { "_id": true }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let exc_log_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(exc_log_ids, vec!["log-db-ep"]);

    // databaseServerId facet resolves DatabaseServer + DatabaseServerEndpoint entity key on LogItemV3 & SpanItemV3
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{span_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "resourceFilters": { "databaseServerId": [DB_SERVER_1] } },
            "select": { "_id": true }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let db_span_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(db_span_ids, vec!["sp-ok"]);

    // TelemetryAPI `/telemetry/logs/histogram` honors `resourceFilters` too!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/histogram",
        &owner_hdrs,
        Some(json!({
            "startTime": "2026-05-14T09:55:00Z",
            "endTime": "2026-05-14T10:20:00Z",
            "resourceFilters": { "databaseServerId": [DB_SERVER_1] }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let hist_db: Value = serde_json::from_str(&body)?;
    let total_db_logs: u64 = hist_db["buckets"]
        .as_array()
        .ok_or("buckets")?
        .iter()
        .filter_map(|b| {
            b["count"]
                .as_u64()
                .or_else(|| b["count"].as_str().and_then(|s| s.parse().ok()))
        })
        .sum();
    assert_eq!(total_db_logs, 1, "{hist_db}");

    // D2. HashedAddressSearch query binding on LogItemV3 & ExceptionItemV3 (body Search, attributes exact, count)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{log_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": {
                "body": { "_type": "Search", "value": "203.0.113.42" },
                "attributes": { "client.ip": "203.0.113.42" }
            },
            "select": { "_id": true }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let hashed_log_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(hashed_log_ids, vec!["log-host-ek"]);

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{exc_path}/count"),
        &owner_hdrs,
        Some(json!({
            "query": { "message": { "_type": "Search", "value": "203.0.113.42" } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?["count"], 1);

    // D3. SecurityWatchlistQueryBinder on SecurityEventItemV1 (get-list, count, aggregate, RBAC, errors)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "principalIp": { "_type": "OnWatchlist", "value": "Blocked IPs" } },
            "select": { "_id": true },
            "sort": { "_id": "ASC" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let wl_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    // Matches exact (`sec-exact`) + CIDR (`sec-cidr`), skips expired (`sec-expired`)!
    assert_eq!(wl_ids, vec!["sec-cidr", "sec-exact"]);

    // Wildcard match on principalHost (`*.evil.example`)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/count"),
        &owner_hdrs,
        Some(json!({
            "query": { "principalHost": { "_type": "OnWatchlist", "value": "Blocked IPs" } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?["count"], 1);

    // Aggregate with OnWatchlist on SecurityEventItemV1 (`aggregate` path)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/aggregate"),
        &owner_hdrs,
        Some(json!({
            "aggregateBy": {
                "query": { "principalIp": { "_type": "OnWatchlist", "value": "Blocked IPs" } },
                "aggregationType": "Count",
                "aggregateColumnName": "severityId",
                "aggregationTimestampColumnName": "time",
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T09:00:00.000Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T11:00:00.000Z" },
                "aggregationInterval": "Hour"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let agg_total: u64 = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("aggregate data")?
        .iter()
        .filter_map(|row| {
            row["value"]
                .as_u64()
                .or_else(|| row["value"].as_f64().map(|f| f as u64))
        })
        .sum();
    assert_eq!(
        agg_total, 2,
        "aggregate with OnWatchlist must count exact + CIDR (2): {body}"
    );

    // NotOnWatchlist on principalIp -> sec-expired and sec-wild
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "principalIp": { "_type": "NotOnWatchlist", "value": "Blocked IPs" } },
            "select": { "_id": true },
            "sort": { "_id": "ASC" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let not_wl_ids: Vec<String> = serde_json::from_str::<Value>(&body)?["data"]
        .as_array()
        .ok_or("data")?
        .iter()
        .filter_map(|r| {
            r["_id"]["value"]
                .as_str()
                .or_else(|| r["_id"].as_str())
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(not_wl_ids, vec!["sec-expired", "sec-wild"]);

    // Missing watchlist -> 400 with exact Node error wording
    let (st_missing_wl, body_missing_wl) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/count"),
        &owner_hdrs,
        Some(json!({
            "query": { "principalIp": { "_type": "OnWatchlist", "value": "NoSuchList" } }
        })),
    )
    .await?;
    assert_eq!(st_missing_wl, StatusCode::BAD_REQUEST, "{body_missing_wl}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_missing_wl)?["error"],
        r#"Watchlist "NoSuchList" was not found in this project."#
    );

    // Caller with SecurityEvent read but WITHOUT SecurityWatchlist read gets 422!
    let sec_no_wl_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ReadSecurityEvent", &[])],
        false,
    )?;
    let (st_wl_denied, _) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/count"),
        &[
            ("tenantid", TEST_TENANT_ID),
            ("authorization", sec_no_wl_tok.as_str()),
        ],
        Some(json!({
            "query": { "principalIp": { "_type": "OnWatchlist", "value": "Blocked IPs" } }
        })),
    )
    .await?;
    assert_eq!(st_wl_denied, StatusCode::UNPROCESSABLE_ENTITY);

    // Client-injected `__BoundWatchlist` is ALWAYS rejected (400)
    let (st_inj, _) = send_json(
        &router,
        Method::POST,
        &format!("{sec_path}/count"),
        &owner_hdrs,
        Some(json!({
            "query": {
                "principalIp": {
                    "_type": BOUND_WATCHLIST_OP_TYPE,
                    "negated": false,
                    "exactValues": ["203.0.113.99"],
                    "patterns": [],
                    "ranges": []
                }
            }
        })),
    )
    .await?;
    assert_eq!(st_inj, StatusCode::BAD_REQUEST);

    // OnWatchlist on non-SecurityEvent table (LogItemV3) is rejected with Node's exact words
    let (st_wrong_tbl, body_wrong_tbl) = send_json(
        &router,
        Method::POST,
        &format!("{log_path}/count"),
        &owner_hdrs,
        Some(json!({
            "query": { "body": { "_type": "OnWatchlist", "value": "Blocked IPs" } }
        })),
    )
    .await?;
    assert_eq!(st_wrong_tbl, StatusCode::BAD_REQUEST, "{body_wrong_tbl}");
    assert!(
        body_wrong_tbl.contains("A watchlist is matched only in a search of security events."),
        "{body_wrong_tbl}"
    );

    // D4. ProfileSampleItemV3 stacktrace hydration on get-list & get-item (strips injected stacktraceHash)
    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{prof_sample_path}/get-list"),
        &owner_hdrs,
        Some(json!({
            "query": { "profileId": "prof-ext-99" },
            "select": { "_id": true, "stacktrace": true },
            "sort": { "_id": "ASC" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ps_list: Value = serde_json::from_str(&body)?;
    let ps_rows = ps_list["data"].as_array().ok_or("data")?;
    assert_eq!(ps_rows.len(), 2, "{ps_list}");
    assert_eq!(
        ps_rows[0]["_id"],
        json!({"_type": "ObjectID", "value": "ps-hydrated"})
    );
    assert_eq!(
        ps_rows[0]["stacktrace"],
        json!(["rootMain@main.rs:1", "hydratedLeaf@worker.rs:88"])
    );
    assert!(
        ps_rows[0].get("stacktraceHash").is_none(),
        "internally injected stacktraceHash must be stripped: {}",
        ps_rows[0]
    );
    assert_eq!(
        ps_rows[1]["_id"],
        json!({"_type": "ObjectID", "value": "ps-inline"})
    );
    assert_eq!(
        ps_rows[1]["stacktrace"],
        json!(["inlineRoot@app.rs:5", "inlineLeaf@app.rs:12"])
    );

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("{prof_sample_path}/ps-hydrated/get-item"),
        &owner_hdrs,
        Some(json!({ "select": { "stacktrace": true } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ps_item: Value = serde_json::from_str(&body)?;
    assert_eq!(
        ps_item["stacktrace"],
        json!(["rootMain@main.rs:1", "hydratedLeaf@worker.rs:88"])
    );
    assert!(ps_item.get("stacktraceHash").is_none());

    // D5. POST /telemetry/exceptions/resolve-stack-trace (live PG TelemetrySourceMapContent,
    //     byte budget skipping, and unreadable service scope hiding map existence)
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/resolve-stack-trace",
        &owner_hdrs,
        Some(json!({
            "serviceId": SVC_1,
            "serviceVersion": "1.2.3",
            "frames": [
                {
                    "functionName": "a",
                    "fileName": "https://cdn.example.com/static/js/app.min.js",
                    "lineNumber": 1,
                    "columnNumber": 11,
                    "inApp": true
                }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let sym: Value = serde_json::from_str(&body)?;
    assert_eq!(sym["resolvedCount"], 1, "{sym}");
    assert_eq!(sym["sourceMapCount"], 2, "{sym}");
    assert_eq!(sym["sourceMapsSkippedForSize"], 0, "{sym}");
    assert_eq!(sym["frames"][0]["resolved"], true);
    assert_eq!(sym["frames"][0]["originalFileName"], "src/checkout.ts");
    assert_eq!(sym["frames"][0]["originalLineNumber"], 3);
    assert_eq!(sym["frames"][0]["originalColumnNumber"], 5);
    assert_eq!(sym["frames"][0]["originalFunctionName"], "chargeCard");
    assert_eq!(sym["frames"][0]["sourceCodeSnippet"]["highlightLine"], 3);

    // Byte budget enforcement (`sourceMapsSkippedForSize` increments when 2nd matched map overflows budget)
    let tiny_budget_state = Arc::new(
        AnalyticsApiState::new(ch_client, callers)
            .with_cache(cache)
            .with_pg_pool(pool)
            .with_encryption_secret(TEST_ENCRYPTION_SECRET)
            .with_source_map_max_bytes(10),
    );
    let tiny_router = analytics_router(tiny_budget_state);
    let (st_budget, body_budget) = send_json(
        &tiny_router,
        Method::POST,
        "/telemetry/exceptions/resolve-stack-trace",
        &owner_hdrs,
        Some(json!({
            "serviceId": SVC_1,
            "serviceVersion": "1.2.3",
            "frames": [
                {
                    "functionName": "a",
                    "fileName": "static/js/app.min.js",
                    "lineNumber": 1,
                    "columnNumber": 11
                },
                {
                    "functionName": "b",
                    "fileName": "static/js/extra.min.js",
                    "lineNumber": 1,
                    "columnNumber": 11
                }
            ]
        })),
    )
    .await?;
    assert_eq!(st_budget, StatusCode::OK, "{body_budget}");
    let budget_resp: Value = serde_json::from_str(&body_budget)?;
    assert_eq!(
        budget_resp["sourceMapsSkippedForSize"], 1,
        "second map must be skipped when byte budget is exceeded: {budget_resp}"
    );
    assert_eq!(
        budget_resp["resolvedCount"], 1,
        "best-matching map is still attempted even over budget: {budget_resp}"
    );

    // Caller whose ExceptionItemV3 scope only reaches Label-B cannot resolve maps of Label-A's SVC_1
    let label_b_exc_tok = session_bearer(
        &auth,
        TEST_TENANT_ID,
        vec![grant("ReadTelemetryException", &[LABEL_B])],
        false,
    )?;
    let (st_hidden, body_hidden) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/resolve-stack-trace",
        &[
            ("tenantid", TEST_TENANT_ID),
            ("authorization", label_b_exc_tok.as_str()),
        ],
        Some(json!({
            "serviceId": SVC_1,
            "serviceVersion": "1.2.3",
            "frames": [
                {
                    "functionName": "a",
                    "fileName": "static/js/app.min.js",
                    "lineNumber": 1,
                    "columnNumber": 11
                }
            ]
        })),
    )
    .await?;
    assert_eq!(st_hidden, StatusCode::OK, "{body_hidden}");
    let hidden_resp: Value = serde_json::from_str(&body_hidden)?;
    assert_eq!(hidden_resp["resolvedCount"], 0);
    assert_eq!(hidden_resp["sourceMapCount"], 0);
    assert_eq!(hidden_resp["frames"][0]["resolved"], false);

    Ok(())
}

#[tokio::test]
async fn session_replay_validation_cursors_manifest_flow_and_target_edge_branches() -> TestResult {
    // 1. Pure helper edge cases in session_replay/mod.rs.
    assert!(
        build_identified_user_keys("sec-new", Some("sec-old"), TEST_TENANT_ID, "   ").is_empty()
    );
    let rotated = build_identified_user_keys(
        "sec-new",
        Some("sec-old"),
        TEST_TENANT_ID,
        "alice@example.com",
    );
    assert_eq!(rotated.len(), 2);
    assert_eq!(
        build_identified_user_keys(
            "sec-same",
            Some("sec-same"),
            TEST_TENANT_ID,
            "alice@example.com"
        )
        .len(),
        1
    );
    let closed = TabEnd {
        closed_at_ms: Some(40_000),
        last_start_ms: 30_000,
        max_chunk_index: 2,
    };
    let open = TabEnd {
        closed_at_ms: None,
        ..closed
    };
    let full = TabEnd {
        max_chunk_index: 479,
        ..open
    };
    for (tab, has_ended) in [(closed, true), (open, false), (full, true)] {
        assert_eq!(has_tab_recording_ended(&tab), has_ended, "{tab:?}");
        let session = has_session_recording_ended(false, &[closed, tab], 1_000, 120_000);
        assert_eq!(session, has_ended, "{tab:?}");
    }
    // Another piece may have begun up to a flush interval and ten seconds after the last one.
    for (last_start_ms, has_ended) in [(65_000, true), (65_001, false), (400_000, false)] {
        let tab = TabEnd {
            last_start_ms,
            ..closed
        };
        assert_eq!(has_tab_recording_ended(&tab), has_ended, "{tab:?}");
    }
    assert!(!has_session_recording_ended(
        true,
        &[closed],
        1_000,
        120_000
    ));
    assert!(!has_session_recording_ended(false, &[], 1_000, 120_000));
    // Its newest piece came less than a minute ago.
    assert!(!has_session_recording_ended(
        false,
        &[closed],
        60_001,
        120_000
    ));
    assert_eq!(normalize_seconds_watched(f64::NAN), 0);
    assert_eq!(normalize_seconds_watched(-5.0), 0);
    assert_eq!(normalize_seconds_watched(44.9), 30);
    assert_eq!(normalize_seconds_watched(999_999.0), 86_400);
    let (encoded, omitted) =
        encode_replay_chunk_frames(&[(0, "aaaa"), (1, "bbbb"), (2, "cccc")], 16);
    assert!(!encoded.is_empty());
    assert_eq!(omitted, vec![1, 2]);

    // 2. MockClickHouse HTTP router covering replay list, manifest, chunks, user-flow,
    //    ingest-status, for-exception, views, target, and hashed-address-search error paths.
    let mock = MockClickHouse::start(|raw| {
        if raw.contains("RumSessionV1") && raw.contains("expiredAtMs") {
            return (
                200,
                ndjson(&[json!({
                    "sessionApp": RUM_APP_A,
                    "startedAtMs": 1764583200000_i64,
                    "expiredAtMs": 1765188000000_i64
                })]),
            );
        }
        if raw.contains("RumSessionV1") && raw.contains("sessionsLast24h") {
            return (
                200,
                ndjson(&[json!({
                    "sessionsLast24h": 4,
                    "playableSessionsLast24h": 3,
                    "lastSessionStartedAt": "2026-12-01T10:00:00.000Z",
                    "latestCapabilities": "dom,canvas,network"
                })]),
            );
        }
        if raw.contains("RumSessionChunkV1") && raw.contains("latestChunkAt") {
            return (
                200,
                ndjson(&[json!({ "latestChunkAt": "2026-12-01T10:05:00.000Z" })]),
            );
        }
        if raw.contains("RumSessionV1") && raw.contains("sSortValue") {
            return (
                200,
                ndjson(&[
                    json!({
                        "sessionId": "sess-1",
                        "sRumApplicationId": RUM_APP_A,
                        "sStartTime": "2026-12-01T10:00:00.000Z",
                        "sEndTime": "2026-12-01T10:02:00.000Z",
                        "sDurationMs": 120000,
                        "sErrorCount": 2,
                        "sRageClickCount": 1,
                        "sDeadClickCount": 0,
                        "sErrorClickCount": 0,
                        "sRefreshRageCount": 0,
                        "sCustomSignalFrustrationCount": 0,
                        "sIsFinalized": true,
                        "sChunkCount": 2,
                        "sSealedReason": "",
                        "sSortValue": 120000.0
                    }),
                    json!({
                        "sessionId": "sess-2",
                        "sRumApplicationId": RUM_APP_A,
                        "sStartTime": "2026-12-01T09:00:00.000Z",
                        "sEndTime": "2026-12-01T09:01:00.000Z",
                        "sDurationMs": 60000,
                        "sErrorCount": 0,
                        "sIsFinalized": true,
                        "sChunkCount": 1,
                        "sSealedReason": "",
                        "sSortValue": 60000.0
                    }),
                ]),
            );
        }
        if raw.contains("RumSessionV1") && raw.contains("flowStartUnixMs") {
            return (
                200,
                ndjson(&[json!({
                    "sessionId": "sess-flow",
                    "flowStartUnixMs": 1764583200000_i64,
                    "flowDurationMs": 5000,
                    "flowErrorCount": 1,
                    "flowFrustrationCount": 1,
                    "flowIsFinalized": true,
                    "flowChunkCount": 1,
                    "flowSealedReason": "",
                    "flowEntryUrl": "/home",
                    "flowHeaderRoutes": ["/home", "/checkout"],
                    "flowIdentifiedUserKey": "uk-1",
                    "flowIdentifiedUserLabel": "alice@example.com",
                    "flowVisitorId": "vis-1"
                })]),
            );
        }
        if raw.contains("RumSessionV1") && raw.contains("sessionStartTime") {
            return (
                200,
                ndjson(&[json!({
                    "sessionId": "sess-exc-1",
                    "rumApplicationId": RUM_APP_A,
                    "sessionStartTime": "2026-12-01T10:00:00.000Z",
                    "sessionEndTime": "2026-12-01T10:01:00.000Z",
                    "maxDurationMs": "60000",
                    "sessionHasError": "1",
                    "maxErrorCount": 2,
                    "maxRageClickCount": 1,
                    "maxDeadClickCount": 0,
                    "maxErrorClickCount": 0,
                    "maxRefreshRageCount": 0,
                    "sessionMaskingMode": "strict",
                    "sessionTriggerReason": "error",
                    "sessionEntryUrl": "/pay",
                    "sessionBrowserName": "Chrome",
                    "sessionOsName": "Linux",
                    "sessionDeviceType": "desktop",
                    "sessionIsFinalized": true
                })]),
            );
        }
        if raw.contains("ExceptionItemV3") && raw.contains("DISTINCT sessionId") {
            return (200, ndjson(&[json!({ "sessionId": "sess-exc-1" })]));
        }
        (200, String::new())
    })
    .await?;

    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let state = Arc::new(
        AnalyticsApiState::new(client, Arc::new(HeaderCallers))
            .with_encryption_secret("primary-secret")
            .with_previous_encryption_secret(Some("previous-secret".to_string())),
    );
    let router = analytics_router(state);
    let hdrs = owner_headers();

    // /session-replay/list: startTime > endTime, bad sortBy, bad cursor, search > max, window > max
    for (payload, expected) in [
        (
            json!({ "startTime": "2026-12-02T00:00:00Z", "endTime": "2026-12-01T00:00:00Z" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "sortBy": "bogus" }), StatusCode::BAD_REQUEST),
        (json!({ "cursor": "not-object" }), StatusCode::BAD_REQUEST),
        (
            json!({ "sortBy": "durationMs", "cursor": { "sortBy": "errorCount", "sortValue": 1, "sessionId": "s1" } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "sortBy": "durationMs", "cursor": { "startTimeUnixMs": 123, "sessionId": "s1" } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "filters": { "identifiedUserRef": "x".repeat(600) } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "filters": { "search": "x".repeat(300) } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({
                "startTime": "2026-01-01T00:00:00Z",
                "endTime": "2026-12-01T00:00:00Z",
                "filters": { "search": "checkout" }
            }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut payload = payload;
        payload["rumApplicationId"] = json!(RUM_APP_A);
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, expected, "{body}");
    }

    // /session-replay/list happy path with all filter branches + sortBy + pagination nextCursor
    for (sort_by, cursor, bool_flag) in [
        (
            "durationMs",
            json!({ "sortBy": "durationMs", "sortValue": 999999.0, "sessionId": "sess-9" }),
            true,
        ),
        (
            "errorCount",
            json!({ "sortBy": "errorCount", "sortValue": 10.0, "sessionId": "sess-9" }),
            false,
        ),
        ("frustration", Value::Null, true),
        (
            "startTime",
            json!({ "startTimeUnixMs": 1900000000000_i64, "sessionId": "sess-9" }),
            false,
        ),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(json!({
                "rumApplicationId": RUM_APP_A,
                "limit": 1,
                "sortBy": sort_by,
                "cursor": cursor,
                "filters": {
                    "hasError": bool_flag,
                    "hasFrustration": bool_flag,
                    "isFinalized": bool_flag,
                    "hasIdentifiedUser": bool_flag,
                    "hasTraces": bool_flag,
                    "isPlayable": bool_flag,
                    "triggerReasons": ["error"],
                    "browserNames": ["Chrome"],
                    "osNames": ["Linux"],
                    "deviceTypes": ["desktop"],
                    "countryCodes": ["US"],
                    "identifiedUserRef": "alice@example.com",
                    "identifiedUserKey": "custom-uk-key",
                    "search": "checkout"
                }
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "sortBy={sort_by}: {body}");
        let resp: Value = serde_json::from_str(&body)?;
        assert!(
            resp["nextCursor"].is_object(),
            "expected nextCursor: {resp}"
        );
    }

    // /session-replay/manifest: expired -> 404 "expired:", ambiguous multi-app -> 400
    let (st_exp, body_exp) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({ "sessionId": "expired-sess" })),
    )
    .await?;
    assert_eq!(st_exp, StatusCode::NOT_FOUND, "{body_exp}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_exp)?["message"],
        "expired: This recording expired on 2025-12-08T10:00:00.000Z under the application's 7-day retention. Its session signals may still be available from logs, traces and exceptions."
    );

    // /session-replay/user-flow across session/visitor/user scopes + /ingest-status
    for flow_payload in [
        json!({ "sessionId": "sess-flow" }),
        json!({ "visitorId": "0123456789abcdef0123456789abcdef" }),
        json!({ "identifiedUserKey": "ab".repeat(32) }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/user-flow",
            &hdrs,
            Some(json!({ "rumApplicationId": RUM_APP_A, "filters": flow_payload })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
    }
    let (st_ing, body_ing) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &hdrs,
        Some(json!({ "rumApplicationId": RUM_APP_A })),
    )
    .await?;
    assert_eq!(st_ing, StatusCode::OK, "{body_ing}");
    let ing_json: Value = serde_json::from_str(&body_ing)?;
    assert_eq!(ing_json["sessionsLast24h"], 4);

    // /session-replay/manifest: ambiguous across 2 apps -> 400, not-found -> 404
    mock.set_responder(|raw| {
        if raw.contains("RumSessionV1") && raw.contains("LIMIT 2") {
            return (
                200,
                ndjson(&[
                    json!({ "sessionApp": RUM_APP_A }),
                    json!({ "sessionApp": RUM_APP_B }),
                ]),
            );
        }
        (200, String::new())
    });
    let (st_amb, body_amb) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({ "sessionId": "dup-sess" })),
    )
    .await?;
    assert_eq!(st_amb, StatusCode::BAD_REQUEST, "{body_amb}");
    mock.set_responder(|_| (200, String::new()));
    let (st_mnf, body_mnf) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({ "sessionId": "truly-missing" })),
    )
    .await?;
    assert_eq!(st_mnf, StatusCode::NOT_FOUND, "{body_mnf}");
    assert!(body_mnf.contains("not-found:"), "{body_mnf}");

    Ok(())
}

#[tokio::test]
async fn session_replay_for_exception_views_target_and_hashed_address_edge_branches() -> TestResult
{
    let mock = MockClickHouse::start(|raw| {
        if raw.contains("RumSessionV1") && raw.contains("sessionStartTime") {
            return (
                200,
                ndjson(&[json!({
                    "sessionId": "sess-exc-1",
                    "rumApplicationId": RUM_APP_A,
                    "sessionStartTime": "2026-12-01T10:00:00.000Z",
                    "sessionEndTime": "2026-12-01T10:01:00.000Z",
                    "maxDurationMs": "60000",
                    "sessionHasError": "1",
                    "maxErrorCount": 2,
                    "maxRageClickCount": 1,
                    "maxDeadClickCount": 0,
                    "maxErrorClickCount": 0,
                    "maxRefreshRageCount": 0,
                    "sessionMaskingMode": "strict",
                    "sessionTriggerReason": "error",
                    "sessionEntryUrl": "/pay",
                    "sessionBrowserName": "Chrome",
                    "sessionOsName": "Linux",
                    "sessionDeviceType": "desktop",
                    "sessionIsFinalized": true
                })]),
            );
        }
        if raw.contains("ExceptionItemV3") && raw.contains("DISTINCT sessionId") {
            return (200, ndjson(&[json!({ "sessionId": "sess-exc-1" })]));
        }
        (200, String::new())
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // /session-replay/for-exception: validation errors + errorTimeUnixMs + OpenTelemetry & RealUserMonitor scopes
    for (payload, expected) in [
        (json!({}), StatusCode::BAD_REQUEST),
        (
            json!({ "fingerprint": "fp1", "primaryEntityType": "NotAType" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "fingerprint": "fp1", "primaryEntityType": 123 }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "fingerprint": "fp1", "primaryEntityType": "RealUserMonitor" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({
                "fingerprint": "fp1",
                "startTime": "2026-12-02T00:00:00Z",
                "endTime": "2026-12-01T00:00:00Z"
            }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/for-exception",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, expected, "{body}");
    }
    for payload in [
        json!({
            "fingerprint": "fp1",
            "errorTimeUnixMs": 1764583200000_i64,
            "sessionId": "sess-exc-1",
            "primaryEntityId": RUM_APP_A,
            "primaryEntityType": "RealUserMonitor"
        }),
        json!({
            "fingerprint": "fp1",
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service"
        }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/for-exception",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["sessions"].as_array().map(Vec::len), Some(1));
    }

    // Service scope with empty side-index short-circuits to empty sessions
    mock.set_responder(|_| (200, String::new()));
    let (st_empty, body_empty) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/for-exception",
        &hdrs,
        Some(json!({
            "fingerprint": "fp-none",
            "primaryEntityId": SVC_1,
            "primaryEntityType": "Service"
        })),
    )
    .await?;
    assert_eq!(st_empty, StatusCode::OK, "{body_empty}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_empty)?["sessions"],
        json!([])
    );

    // /session-replay/target: anonymous 401, bad action 400, oversized userRef 400, missing PG 500
    let (st_anon, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/target",
        &[],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_anon, StatusCode::UNAUTHORIZED);
    for (payload, expected) in [
        (
            json!({ "rumApplicationId": RUM_APP_A, "action": "bogus", "userRef": "u1" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "rumApplicationId": RUM_APP_A, "action": "set", "userRef": "x".repeat(600) }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "rumApplicationId": RUM_APP_A, "action": "set", "userRef": "u1" }),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/target",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, expected, "{body}");
    }

    // /telemetry/logs/hashed-address-search validation errors
    for payload in [
        json!({ "texts": "not-an-array" }),
        json!({ "texts": (0..101).map(|i| format!("10.0.0.{i}")).collect::<Vec<_>>() }),
        json!({ "texts": ["a".repeat(2001)] }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/logs/hashed-address-search",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    }

    // /session-replay/views: missing sessionId -> 400, not found -> 404
    let (st_vs, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_vs, StatusCode::BAD_REQUEST);
    let (st_vnf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/views",
        &hdrs,
        Some(json!({ "sessionId": "missing-sess" })),
    )
    .await?;
    assert_eq!(st_vnf, StatusCode::NOT_FOUND);

    Ok(())
}

struct EmptyScopeStore;

#[async_trait]
impl ResourceScopeStore for EmptyScopeStore {
    async fn owned_ids(
        &self,
        _owner: &OwnerTableEntry,
        _project_id: &str,
        _user_id: Option<&str>,
        _team_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    async fn labelled_ids(
        &self,
        _kind: &LabelledTable,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    async fn ai_connections(&self, _project_id: &str) -> Result<Vec<AiConnection>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn product_analytics_plan_gate_validation_and_segment_filter_branches() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;

    let build_pa_router = |plan: Option<PlanType>,
                           unpaid: bool|
     -> Result<(Router, String), Box<dyn std::error::Error>> {
        let resolver = InMemoryAuthResolver::new(concat!("pa-plan-", "jwt-", "signing"));
        resolver.add_project(ProjectAuthState {
            project_id: TEST_TENANT_ID.to_string(),
            is_blocked: false,
            current_plan: plan,
            is_subscription_unpaid: unpaid,
            requires_sso: false,
        });
        let tok = session_bearer(
            &resolver,
            TEST_TENANT_ID,
            vec![grant("ProjectOwner", &[])],
            false,
        )?;
        let callers = Arc::new(AuthenticatedCallers::new(
            Arc::new(resolver),
            Arc::new(EmptyScopeStore),
        ));
        let st =
            Arc::new(AnalyticsApiState::new(client.clone(), callers).with_billing_enabled(true));
        Ok((analytics_router(st), tok))
    };

    // Unpaid subscription -> 402, Free plan -> 402, Unknown plan -> 422, Growth plan -> 200.
    for (plan, unpaid, expected) in [
        (Some(PlanType::Growth), true, StatusCode::PAYMENT_REQUIRED),
        (Some(PlanType::Free), false, StatusCode::PAYMENT_REQUIRED),
        (None, false, StatusCode::UNPROCESSABLE_ENTITY),
        (Some(PlanType::Growth), false, StatusCode::OK),
    ] {
        let (r, tok) = build_pa_router(plan, unpaid)?;
        let (st, body) = send_json(
            &r,
            Method::POST,
            "/telemetry/rum/product-analytics/summary",
            &[
                ("tenantid", TEST_TENANT_ID),
                ("authorization", tok.as_str()),
            ],
            Some(json!({ "rumApplicationId": RUM_APP_A })),
        )
        .await?;
        assert_eq!(st, expected, "plan={plan:?} unpaid={unpaid}: {body}");
    }

    // Validation & all segment field_ref_column_expr branches on Growth plan.
    let (router, tok) = build_pa_router(Some(PlanType::Growth), false)?;
    let hdrs = [
        ("tenantid", TEST_TENANT_ID),
        ("authorization", tok.as_str()),
    ];
    for payload in [
        json!({}),
        json!({ "rumApplicationId": "not-a-uuid" }),
        json!({ "rumApplicationId": RUM_APP_A, "startTime": "not-a-date" }),
        json!({
            "rumApplicationId": RUM_APP_A,
            "startTime": "2026-12-02T00:00:00Z",
            "endTime": "2026-12-01T00:00:00Z"
        }),
        json!({
            "rumApplicationId": RUM_APP_A,
            "startTime": "2024-01-01T00:00:00Z",
            "endTime": "2026-12-01T00:00:00Z"
        }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/summary",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    }

    // Segment filters exercising every supported field_ref_column_expr variant + unsupported -> 400.
    let (st_seg, body_seg) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-trend",
        &hdrs,
        Some(json!({
            "rumApplicationId": RUM_APP_A,
            "event": { "kind": "custom", "name": "purchase" },
            "filters": [
                { "field": "deviceType", "value": "desktop" },
                { "field": "browser", "value": "Chrome" },
                { "field": "operatingSystem", "value": "Linux" },
                { "field": "country", "value": "US" },
                { "field": "appVersion", "value": "1.0.0" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_seg, StatusCode::OK, "{body_seg}");

    let (st_seg2, body_seg2) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-breakdown",
        &hdrs,
        Some(json!({
            "rumApplicationId": RUM_APP_A,
            "event": { "kind": "custom", "name": "purchase" },
            "field": "page",
            "filters": [
                { "field": "page", "value": "/home" },
                { "field": "entryPage", "value": "/" },
                { "field": "property", "key": "plan", "value": "pro" },
                { "field": "userProperty", "key": "tier", "value": "gold" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_seg2, StatusCode::OK, "{body_seg2}");

    let (st_bad_field, body_bad_field) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-trend",
        &hdrs,
        Some(json!({
            "rumApplicationId": RUM_APP_A,
            "filters": [{ "field": "nonexistentField", "value": "x" }]
        })),
    )
    .await?;
    assert_eq!(st_bad_field, StatusCode::BAD_REQUEST, "{body_bad_field}");

    // Funnel (empty steps -> 400), People (search too long -> 400), Person (missing personKey -> 400),
    // Event breakdown (unsupported field -> 400).
    for (path, payload) in [
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({ "rumApplicationId": RUM_APP_A, "steps": [] }),
        ),
        (
            "/telemetry/rum/product-analytics/people",
            json!({ "rumApplicationId": RUM_APP_A, "search": "x".repeat(201) }),
        ),
        (
            "/telemetry/rum/product-analytics/person",
            json!({ "rumApplicationId": RUM_APP_A }),
        ),
        (
            "/telemetry/rum/product-analytics/event-breakdown",
            json!({ "rumApplicationId": RUM_APP_A, "breakdown": { "field": "bogusField" } }),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{path}: {body}");
    }

    Ok(())
}

#[tokio::test]
async fn session_replay_chunks_heartbeat_summaries_and_resolve_edge_branches() -> TestResult {
    let mock = MockClickHouse::start(|raw| {
        if raw.contains("RumSessionV1") && raw.contains("GROUP BY rumApplicationId LIMIT 2") {
            if raw.contains("ambig-sess") {
                return (
                    200,
                    ndjson(&[
                        json!({ "sessionApp": RUM_APP_A }),
                        json!({ "sessionApp": RUM_APP_B }),
                    ]),
                );
            }
            if raw.contains("ok-sess") {
                return (200, ndjson(&[json!({ "sessionApp": RUM_APP_A })]));
            }
        }
        if raw.contains("RumSessionChunkV1") && raw.contains("SELECT chunkIndex, payload") {
            return (
                200,
                ndjson(&[
                    json!({ "chunkIndex": 0, "payload": r#"[{"type":2}]"# }),
                    json!({ "chunkIndex": 1, "payload": r#"[{"type":3}]"# }),
                ]),
            );
        }
        (200, String::new())
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // /session-replay/chunks validation & error branches
    for (payload, expected) in [
        (json!({ "sessionId": "ok-sess" }), StatusCode::BAD_REQUEST),
        (
            json!({ "sessionId": "ok-sess", "tabId": "t1", "chunkIndexes": [] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "sessionId": "ok-sess", "tabId": "t1", "chunkIndexes": [-1] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "sessionId": "ok-sess", "tabId": "t1", "chunkIndexes": (0..100).collect::<Vec<u32>>() }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "sessionId": "ambig-sess", "tabId": "t1", "chunkIndexes": [0] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "sessionId": "missing-sess", "tabId": "t1", "chunkIndexes": [0] }),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/chunks",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, expected, "{body}");
    }
    let (st_ok, resp_hdrs, raw_bytes) = send_raw(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/chunks",
        &hdrs,
        Some(json!({ "sessionId": "ok-sess", "tabId": "t1", "chunkIndexes": [1, 0, 1] })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(
        resp_hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    assert!(!raw_bytes.is_empty());

    // /session-replay/heartbeat: missing viewId -> 400, bad secondsWatched -> 400, no such view -> 422
    for payload in [
        json!({}),
        json!({ "viewId": Uuid::new_v4().to_string(), "secondsWatched": "bad" }),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/heartbeat",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st_hb, body_hb) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &hdrs,
        Some(json!({ "viewId": Uuid::new_v4().to_string(), "secondsWatched": 44.0 })),
    )
    .await?;
    assert_eq!(st_hb, StatusCode::UNPROCESSABLE_ENTITY, "{body_hb}");

    // /session-replay/summaries, /resolve, /users validation errors
    for (path, payload, expected) in [
        (
            "/telemetry/rum/session-replay/summaries",
            json!({ "rumApplicationId": RUM_APP_A, "sessionIds": [] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/summaries",
            json!({ "rumApplicationId": RUM_APP_A, "sessionIds": (0..250).map(|i| format!("s-{i}")).collect::<Vec<_>>() }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/resolve",
            json!({ "userRef": "   " }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/users",
            json!({ "rumApplicationId": RUM_APP_A, "startTime": "2026-12-02T00:00:00Z", "endTime": "2026-12-01T00:00:00Z" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/user-flow",
            json!({ "rumApplicationId": RUM_APP_A, "startTime": "2026-12-02T00:00:00Z", "endTime": "2026-12-01T00:00:00Z" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, expected, "{path}: {body}");
    }

    Ok(())
}
