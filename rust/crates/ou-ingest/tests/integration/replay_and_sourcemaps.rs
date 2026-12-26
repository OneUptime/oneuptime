use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, MemoryIngestBuffer, TelemetryKeyPolicy};
use ou_ingest::replay_policy::{new_application_view, policy_of, RumApplicationRow};
use ou_ingest::replay_valkey::{ChargeError, ReplayCounter, ReplayValkey, ValkeyError};
use ou_ingest::session_replay::{
    self, derive_identified_user_key, scrub_replay_url, session_replay_blob_key,
    trusted_country_code, SessionReplayChunkStorage, SessionReplayEnvelopeError,
    SessionReplayEnvelopeParser, SessionReplaySettings, SessionReplayState, StoredChunkRecord,
    MAX_SESSION_REPLAY_CHUNK_BYTES, MAX_SESSION_REPLAY_CHUNK_OFFSET_MS,
};
use ou_ingest::source_maps::{
    self, clean_source_path, decode_vlq_segment, match_score, normalize_path, parse_stack_trace,
    resolve_frames, symbolicate_stack_trace, validate_source_map_content, MinifiedStackFrame,
    ReplaceSourceMapInput, SourceMapBundle, SourceMapIndex, SourceMapState, SourceMapStoreError,
    SourceMapsStore, StoredSourceMapMeta, StoredSourceMapRecord,
};
use ou_telemetry::pipelines::{
    InMemoryScrubRuleStore, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Exact golden source map fixture from `SourceMapResolver.test.ts` generated with `@jridgewell/gen-mapping`.
fn golden_fixture_map() -> String {
    let source = [
        "export function greet(user) {",
        "  const name = user.name;",
        "  return `Hello, ${name}!`;",
        "}",
        "",
        "export function onSelect(item) {",
        "  return greet(item.owner);",
        "}",
    ]
    .join("\n");
    json!({
        "version": 3,
        "file": "main.abc123.js",
        "names": ["greet", "name", "onSelect"],
        "sources": ["webpack://my-app/./src/greet.ts"],
        "sourcesContent": [source],
        "mappings": "AAAgBA,oBACRC,yBAIQC,eACPF"
    })
    .to_string()
}

pub(crate) fn make_replay_frame(envelope: Value, payload: &[u8]) -> Vec<u8> {
    let mut out = envelope.to_string().into_bytes();
    out.push(b'\n');
    out.extend_from_slice(payload);
    out
}

pub(crate) async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, bytes))
}

/// The replay routes over in-memory policies: the project records replays,
/// and has each `(identifier, enabled, last change)` application.
fn replay_app(
    keys: Arc<InMemoryTelemetryKeyStore>,
    storage: SessionReplayChunkStorage,
    project_id: &str,
    applications: &[(&str, bool, i64)],
) -> axum::Router {
    let (state, policies, _) = SessionReplayState::in_memory(keys, storage);
    policies.put_project(project_id, true);
    for (identifier, enabled, updated_at_ms) in applications {
        let mut view = new_application_view();
        view.insert("isSessionReplayEnabled".to_string(), json!(enabled));
        policies.put_application(
            project_id,
            identifier,
            RumApplicationRow {
                id: format!("{project_id}-{identifier}"),
                updated_at_ms: Some(*updated_at_ms),
                view,
            },
        );
    }
    let state = SessionReplayState {
        settings: Arc::new(SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        }),
        ..state
    };
    session_replay::router(state)
}

#[test]
fn session_replay_envelope_parser_all_rules_and_error_codes() -> TestResult {
    // 1. Valid multi-frame body (identity + gzip)
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(b"[{\"type\":2}]")?;
    let gz_payload = gz.finish()?;

    let mut body = make_replay_frame(
        json!({
            "v": 1,
            "appIdentifier": "Web-App",
            "sessionId": "sess-1",
            "tabId": "tab-1",
            "chunkIndex": 0,
            "payloadEncoding": "gzip",
            "payloadBytes": gz_payload.len(),
            "consentState": "Granted",
            "hasFullSnapshot": true,
            "eventCount": 12
        }),
        &gz_payload,
    );
    let id_payload = b"[{\"type\":3}]";
    body.extend_from_slice(&make_replay_frame(
        json!({
            "v": 1,
            "appIdentifier": "web-app",
            "sessionId": "sess-1",
            "tabId": "tab-1",
            "chunkIndex": 1,
            "payloadEncoding": "identity",
            "payloadBytes": id_payload.len(),
            "consentState": "NotRequired",
            "recorderKind": "rn-view-tree",
            "isFinal": true
        }),
        id_payload,
    ));

    let parsed = SessionReplayEnvelopeParser::parse(&body, "web-app")
        .map_err(|e| format!("parse failed: {}", e.message))?;
    assert_eq!(parsed.frames.len(), 2);
    assert_eq!(parsed.frames[0].envelope.chunk_index, 0);
    assert_eq!(parsed.frames[0].envelope.consent_state, "Granted");
    assert_eq!(parsed.frames[1].envelope.recorder_kind, "rn-view-tree");
    assert!(parsed.frames[1].envelope.is_final);
    assert_eq!(
        parsed.total_payload_bytes,
        gz_payload.len() + id_payload.len()
    );

    // 2. Partial out-of-bounds offset skips only the bad frame; all-refused -> 422
    let mut mixed = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "web-app", "sessionId": "s", "tabId": "t",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 1,
            "chunkStartOffsetMs": MAX_SESSION_REPLAY_CHUNK_OFFSET_MS + 10
        }),
        b"x",
    );
    mixed.extend_from_slice(&make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "web-app", "sessionId": "s", "tabId": "t",
            "chunkIndex": 1, "payloadEncoding": "identity", "payloadBytes": 1
        }),
        b"y",
    ));
    let ok_mixed = SessionReplayEnvelopeParser::parse(&mixed, "web-app").map_err(|e| e.message)?;
    assert_eq!(ok_mixed.frames.len(), 1);
    assert_eq!(ok_mixed.refused_frames.len(), 1);

    let all_oob = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "web-app", "sessionId": "s", "tabId": "t",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 1,
            "chunkEndOffsetMs": MAX_SESSION_REPLAY_CHUNK_OFFSET_MS + 1
        }),
        b"x",
    );
    let err = SessionReplayEnvelopeParser::parse(&all_oob, "web-app")
        .err()
        .ok_or("expected err")?;
    assert_eq!(
        err.error,
        SessionReplayEnvelopeError::ChunkOffsetOutOfBounds
    );
    assert_eq!(err.error.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Exhaustive error codes
    assert_eq!(
        SessionReplayEnvelopeParser::parse(b"", "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::EmptyBody)
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(b"no-newline", "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MissingEnvelope)
    );
    let huge_env = vec![b'a'; 9000];
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&huge_env, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::EnvelopeTooLarge)
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(b"{bad\n", "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MalformedEnvelope)
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(b"[]\n", "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MalformedEnvelope)
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(b"{\"v\":99}\n", "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::UnsupportedWireVersion)
    );
    let big_decl = make_replay_frame(
        json!({"v":1,"payloadBytes": MAX_SESSION_REPLAY_CHUNK_BYTES + 1}),
        b"",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&big_decl, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::SnapshotTooLarge)
    );
    let trunc = make_replay_frame(json!({"v":1,"payloadBytes": 10}), b"short");
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&trunc, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::TruncatedPayload)
    );
    let mismatch = make_replay_frame(
        json!({"v":1,"appIdentifier":"other","sessionId":"s","tabId":"t","chunkIndex":0,"payloadBytes":0}),
        b"",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&mismatch, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::AppIdentifierMismatch)
    );
    let bad_idx = make_replay_frame(
        json!({"v":1,"appIdentifier":"app","sessionId":"s","tabId":"t","chunkIndex":2_000_000,"payloadBytes":0}),
        b"",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&bad_idx, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::ChunkIndexMalformed)
    );

    // Too many frames (> 8)
    let mut nine_frames = Vec::new();
    for i in 0..9u32 {
        nine_frames.extend_from_slice(&make_replay_frame(
            json!({"v":1,"appIdentifier":"app","sessionId":"s","tabId":"t","chunkIndex":i,"payloadEncoding":"identity","payloadBytes":1}),
            b"a",
        ));
    }
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&nine_frames, "app")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::TooManyFrames)
    );

    // Gzip bomb (> 8 MiB decompressed -> SnapshotTooLarge / 422)
    let mut bomb_enc = GzEncoder::new(Vec::new(), Compression::best());
    bomb_enc.write_all(&vec![0u8; 8 * 1024 * 1024 + 1024])?;
    let bomb_gz = bomb_enc.finish()?;
    let bomb_frame = make_replay_frame(
        json!({"v":1,"appIdentifier":"app","sessionId":"s","tabId":"t","chunkIndex":0,"payloadEncoding":"gzip","payloadBytes": bomb_gz.len()}),
        &bomb_gz,
    );
    let bomb_err = SessionReplayEnvelopeParser::parse(&bomb_frame, "app")
        .err()
        .ok_or("expected bomb err")?;
    assert_eq!(bomb_err.error, SessionReplayEnvelopeError::SnapshotTooLarge);
    assert_eq!(bomb_err.error.as_code(), "snapshot-too-large");
    Ok(())
}

#[tokio::test]
async fn session_replay_chunks_offload_to_ou_blob_with_legacy_fallback() -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob_store.clone(), buffer.clone(), false)
        .with_threshold(1024);
    let _ = format!("{storage:?}");

    // A large chunk (> 1024 B) goes to ou-blob at session-replay/{projectId}/{sessionId}/{chunkIndex}.
    let big_payload = json!(["X".repeat(2048)]).to_string().into_bytes();
    let frame_body = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "sess-99", "tabId": "t1",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": big_payload.len(),
            "consentState": "Granted"
        }),
        &big_payload,
    );
    let parsed = SessionReplayEnvelopeParser::parse(&frame_body, "shop").map_err(|e| e.message)?;
    storage.store_frame("proj-1", &parsed.frames[0]).await?;
    let expected_blob_key = session_replay_blob_key("proj-1", "sess-99", "t1", 0);
    assert_eq!(expected_blob_key, "session-replay/proj-1/sess-99/t1/0");
    assert_eq!(
        blob_store.get(&expected_blob_key).await?.as_ref(),
        big_payload.as_slice()
    );

    // Read back from ou-blob.
    let blob_rec = StoredChunkRecord {
        project_id: "proj-1".to_string(),
        session_id: "sess-99".to_string(),
        tab_id: "t1".to_string(),
        chunk_index: 0,
        payload_encoding: "identity".to_string(),
        payload_bytes: big_payload.len(),
        blob_key: Some(expected_blob_key.clone()),
        legacy_payload_base64: None,
    };
    assert_eq!(storage.read_chunk_payload(&blob_rec).await?, big_payload);

    // A small chunk is kept inline, and read from ClickHouse's base64 when
    // its blob is gone.
    let small_payload = br#"["small-inline-chunk"]"#;
    let small_frame = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "sess-99", "tabId": "t1",
            "chunkIndex": 1, "payloadEncoding": "identity", "payloadBytes": small_payload.len(),
            "consentState": "Granted"
        }),
        small_payload,
    );
    let parsed = SessionReplayEnvelopeParser::parse(&small_frame, "shop").map_err(|e| e.message)?;
    storage.store_frame("proj-1", &parsed.frames[0]).await?;
    assert_eq!(buffer.rows_for_table("RumSessionChunkV1").len(), 2);
    let legacy_rec = StoredChunkRecord {
        project_id: "proj-1".to_string(),
        session_id: "sess-99".to_string(),
        tab_id: "t1".to_string(),
        chunk_index: 1,
        payload_encoding: "identity".to_string(),
        payload_bytes: small_payload.len(),
        blob_key: Some("session-replay/proj-1/sess-99/missing-key".to_string()),
        legacy_payload_base64: Some(BASE64_STD.encode(small_payload)),
    };
    assert_eq!(
        storage.read_chunk_payload(&legacy_rec).await?,
        small_payload
    );
    Ok(())
}

#[tokio::test]
async fn source_map_vlq_symbolication_matches_trace_mapping_byte_for_byte_and_blob_upload(
) -> TestResult {
    // 1. Path utilities parity with SourceMapResolver.test.ts
    assert_eq!(
        normalize_path("https://app.example.com/assets/main.js?v=123#top"),
        "assets/main.js"
    );
    assert_eq!(
        normalize_path("build\\static\\js\\main.abc123.js"),
        "build/static/js/main.abc123.js"
    );
    assert_eq!(normalize_path("https://app.example.com"), "");
    assert_eq!(
        match_score(
            "https://app.example.com/assets/main.abc123.js",
            "main.abc123.js"
        ),
        1
    );
    assert_eq!(
        match_score(
            "https://app.example.com/static/js/main.abc123.js",
            "build\\static\\js\\main.abc123.js"
        ),
        3
    );
    assert_eq!(
        match_score("https://app.example.com/not-main.js", "main.js"),
        0
    );
    assert_eq!(
        clean_source_path("webpack://my-app/./src/greet.ts"),
        "src/greet.ts"
    );
    assert_eq!(clean_source_path("../../src/greet.ts"), "src/greet.ts");

    // 2. VLQ decoder edge cases
    assert_eq!(decode_vlq_segment("AAAgBA")?, vec![0, 0, 0, 16, 0]);
    assert!(decode_vlq_segment("!invalid").is_err());
    assert!(decode_vlq_segment("g").is_err()); // truncated continuation bit

    // 3. Exact golden fixture parity with @jridgewell/trace-mapping!
    let fixture_bundle = SourceMapBundle {
        bundle_path: "main.abc123.js".to_string(),
        content: golden_fixture_map(),
    };
    let idx = SourceMapIndex::parse(&fixture_bundle.content)?;
    // 0-based col 45 -> line 6, col 16, name "onSelect"
    let pos45 = idx.resolve_position(1, 45).ok_or("expected pos 45")?;
    assert_eq!(pos45.source, "webpack://my-app/./src/greet.ts");
    assert_eq!(pos45.line, 6);
    assert_eq!(pos45.column, 16);
    assert_eq!(pos45.name.as_deref(), Some("onSelect"));
    let snip = pos45.snippet.ok_or("expected snippet")?;
    assert_eq!(snip.highlight_line, 6);
    assert_eq!(snip.start_line, 3);
    assert_eq!(snip.lines.len(), 6);
    assert_eq!(
        snip.lines[(snip.highlight_line - snip.start_line) as usize],
        "export function onSelect(item) {"
    );

    // Greatest-Lower-Bound bias: 0-based col 30 sits strictly between col 20 (`name`, line 2) and col 45 (`onSelect`, line 6)
    let pos30 = idx.resolve_position(1, 30).ok_or("expected pos 30")?;
    assert_eq!(pos30.line, 2);
    assert_eq!(pos30.name.as_deref(), Some("name"));

    // Multi-browser stack trace parsing & symbolication (Chrome/V8, Firefox, Safari)
    let chrome_stack = "TypeError: boom\n    at e.minified (https://app.example.com/assets/main.abc123.js:1:46)\n    at https://app.example.com/assets/main.abc123.js:1:31\n    at vendor (https://app.example.com/assets/vendor.js:1:10)";
    let resolved_chrome =
        symbolicate_stack_trace(chrome_stack, std::slice::from_ref(&fixture_bundle));
    assert_eq!(resolved_chrome.len(), 3);
    assert!(resolved_chrome[0].resolved);
    assert_eq!(
        resolved_chrome[0].original_file_name.as_deref(),
        Some("src/greet.ts")
    );
    assert_eq!(resolved_chrome[0].original_line_number, Some(6));
    assert_eq!(resolved_chrome[0].original_column_number, Some(17));
    assert_eq!(
        resolved_chrome[0].original_function_name.as_deref(),
        Some("onSelect")
    );
    assert!(resolved_chrome[1].resolved);
    assert_eq!(resolved_chrome[1].original_line_number, Some(2));
    assert!(!resolved_chrome[2].resolved);

    let firefox_safari_stack = "onClick@https://app.example.com/assets/main.abc123.js:1:21\nglobal code@https://app.example.com/assets/main.abc123.js:1:1";
    let parsed_fs = parse_stack_trace(firefox_safari_stack);
    assert_eq!(parsed_fs.len(), 2);
    let resolved_fs = resolve_frames(&parsed_fs, std::slice::from_ref(&fixture_bundle));
    assert_eq!(
        resolved_fs[0].original_function_name.as_deref(),
        Some("name")
    );
    assert_eq!(
        resolved_fs[1].original_function_name.as_deref(),
        Some("greet")
    );

    // Indexed sections map + sourceRoot + node_modules in_app=false + long snippet truncation
    let indexed_map = json!({
        "version": 3,
        "sections": [{
            "offset": { "line": 2, "column": 0 },
            "map": {
                "version": 3,
                "sourceRoot": "https://cdn.test/src",
                "sources": ["node_modules/pkg/index.js"],
                "sourcesContent": [format!("const x = '{}';", "a".repeat(600))],
                "names": ["pkgFn"],
                "mappings": "AAAAA"
            }
        }]
    })
    .to_string();
    let res_indexed = resolve_frames(
        &[MinifiedStackFrame {
            function_name: "f".to_string(),
            file_name: "bundle.js".to_string(),
            line_number: 3, // offset line 2 + 1
            column_number: Some(1),
            in_app: true,
        }],
        &[SourceMapBundle {
            bundle_path: "bundle.js".to_string(),
            content: indexed_map,
        }],
    );
    assert!(res_indexed[0].resolved);
    assert!(!res_indexed[0].in_app);
    assert!(res_indexed[0]
        .source_code_snippet
        .as_ref()
        .is_some_and(|s| s.lines[0].ends_with('…')));

    // Validation failures
    assert!(validate_source_map_content("{bad").is_err());
    assert!(validate_source_map_content("[]").is_err());
    assert!(validate_source_map_content(r#"{"version":2,"mappings":""}"#).is_err());
    assert!(validate_source_map_content(r#"{"version":3}"#).is_err());

    // 4. HTTP upload endpoint + ou-blob storage + legacy DB fallback
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        "k-srv",
        "proj-1",
        "sm-server-key",
    ));
    key_store.upsert_key(TelemetryKeyPolicy::browser(
        "k-br",
        "proj-1",
        "sm-browser-key",
    ));
    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let mut sm_state = SourceMapState::new(key_store, blob_store);
    sm_state.max_maps_per_release = 2;
    let app = source_maps::router(sm_state.clone());

    let mp = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nweb\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"files\"; filename=\"main.abc123.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );

    // Browser key is refused (403) — Server keys only!
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .header("x-oneuptime-token", "sm-browser-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(mp.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Server key via Authorization: Bearer succeeds & persists to ou-blob
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry/source-maps/v1/upload")
            .header("authorization", "Bearer sm-server-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(mp))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let body_json: Value = serde_json::from_slice(&b)?;
    let svc_id = body_json["serviceId"].as_str().ok_or("missing serviceId")?;
    assert_eq!(body_json["serviceName"], "web");
    assert_eq!(body_json["serviceVersion"], "1.0.0");
    assert_eq!(body_json["sourceMaps"][0]["bundlePath"], "main.abc123.js");

    // Insert a legacy DB-backed source map (no blob object) and verify transparent fallback load
    sm_state.insert_legacy_map(StoredSourceMapMeta {
        project_id: "proj-1".to_string(),
        service_id: svc_id.to_string(),
        service_name: "web".to_string(),
        service_version: "1.0.0".to_string(),
        bundle_path: "legacy.js".to_string(),
        blob_key: "source-maps/proj-1/missing-legacy.map".to_string(),
        size_bytes: 10,
        legacy_db_content: Some(golden_fixture_map()),
    });
    let loaded = sm_state
        .load_release_bundles("proj-1", svc_id, "1.0.0")
        .await?;
    assert_eq!(loaded.len(), 2);

    // Over-length serviceName (> 100 chars) -> 400
    let long_svc = "a".repeat(101);
    let mp_long = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\n{long_svc}\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-server-key")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_long))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Release cap exceeded (2 already stored, adding 3rd fails)
    let mp_third = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nweb\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"f\"; filename=\"third.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-server-key")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_third))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    Ok(())
}

#[tokio::test]
async fn session_replay_all_error_codes_caps_and_directives() -> TestResult {
    // 1. All SessionReplayEnvelopeError::as_code & status_code variants
    for err in [
        SessionReplayEnvelopeError::EmptyBody,
        SessionReplayEnvelopeError::MissingEnvelope,
        SessionReplayEnvelopeError::EnvelopeTooLarge,
        SessionReplayEnvelopeError::MalformedEnvelope,
        SessionReplayEnvelopeError::UnsupportedWireVersion,
        SessionReplayEnvelopeError::TruncatedPayload,
        SessionReplayEnvelopeError::TooManyFrames,
        SessionReplayEnvelopeError::SnapshotTooLarge,
        SessionReplayEnvelopeError::AppIdentifierMismatch,
        SessionReplayEnvelopeError::ChunkIndexMalformed,
        SessionReplayEnvelopeError::ChunkOffsetOutOfBounds,
    ] {
        assert!(!err.as_code().is_empty());
        let st = err.status_code();
        assert!(st.is_client_error());
    }

    // 2. Parser field validation edge cases: missing payloadBytes, missing sessionId/tabId,
    //    missing chunkIndex, corrupt gzip payload, explicit eventCount
    let no_pb = make_replay_frame(
        json!({"v": 1, "appIdentifier": "a", "sessionId": "s", "tabId": "t", "chunkIndex": 0}),
        b"[]",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&no_pb, "a")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MalformedEnvelope)
    );
    let no_sid = make_replay_frame(
        json!({"v": 1, "appIdentifier": "a", "sessionId": "", "tabId": "t", "chunkIndex": 0, "payloadBytes": 2}),
        b"[]",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&no_sid, "a")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MalformedEnvelope)
    );
    let no_cidx = make_replay_frame(
        json!({"v": 1, "appIdentifier": "a", "sessionId": "s", "tabId": "t", "payloadBytes": 2}),
        b"[]",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&no_cidx, "a")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::ChunkIndexMalformed)
    );
    let bad_gz = make_replay_frame(
        json!({"v": 1, "appIdentifier": "a", "sessionId": "s", "tabId": "t", "chunkIndex": 0, "payloadBytes": 4, "payloadEncoding": "gzip"}),
        b"xxxx",
    );
    assert_eq!(
        SessionReplayEnvelopeParser::parse(&bad_gz, "a")
            .err()
            .map(|e| e.error),
        Some(SessionReplayEnvelopeError::MalformedEnvelope)
    );
    let with_ev = make_replay_frame(
        json!({"v": 1, "appIdentifier": "a", "sessionId": "s", "tabId": "t", "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2, "eventCount": 7}),
        b"[]",
    );
    let parsed_ev = SessionReplayEnvelopeParser::parse(&with_ev, "a")
        .map_err(|e| format!("unexpected parse err: {}", e.message))?;
    assert_eq!(parsed_ev.frames[0].envelope.event_count, 7);

    // 3. Storage read error paths: invalid legacy base64, missing both blob and legacy
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let buf = Arc::new(MemoryIngestBuffer::new());
    let storage = SessionReplayChunkStorage::new(blob.clone(), buf.clone(), true);
    let bad_b64_rec = StoredChunkRecord {
        project_id: "p1".to_string(),
        session_id: "s1".to_string(),
        tab_id: "t1".to_string(),
        chunk_index: 1,
        payload_encoding: "identity".to_string(),
        blob_key: None,
        legacy_payload_base64: Some("!!!not-base64!!!".to_string()),
        payload_bytes: 0,
    };
    assert!(storage.read_chunk_payload(&bad_b64_rec).await.is_err());
    let missing_rec = StoredChunkRecord {
        project_id: "p1".to_string(),
        session_id: "s1".to_string(),
        tab_id: "t1".to_string(),
        chunk_index: 99,
        payload_encoding: "identity".to_string(),
        blob_key: Some("session-replay/p1/s1/99".to_string()),
        legacy_payload_base64: None,
        payload_bytes: 0,
    };
    assert!(storage.read_chunk_payload(&missing_rec).await.is_err());
    let neither_rec = StoredChunkRecord {
        blob_key: None,
        ..missing_rec
    };
    assert!(storage.read_chunk_payload(&neither_rec).await.is_err());

    Ok(())
}

#[tokio::test]
async fn source_maps_upload_validation_vlq_edge_cases_and_stack_formats() -> TestResult {
    // 1. SourceMapIndex & VLQ edge cases
    assert!(SourceMapIndex::parse("{invalid").is_err());
    assert!(SourceMapIndex::parse(r#"{"version": 2, "mappings": ""}"#).is_err());
    assert!(SourceMapIndex::parse(r#"{"version": 3, "mappings": 123}"#).is_err());
    assert!(SourceMapIndex::parse(
        r#"{"version": 3, "sections": [{"offset": {"line": 0, "column": 0}, "map": {"version": 2, "mappings": ""}}]}"#,
    )
    .is_err());
    // VLQ integer overflow (> 60-bit shift)
    assert!(decode_vlq_segment("gggggggggggggA").is_err());
    // VLQ base64 digits 0-9, +, /
    assert!(decode_vlq_segment("0+/A").is_ok());
    // Missing mappings in section, empty mappings, 2-field VLQ segment, empty lines, single-column unmapped segment
    assert!(SourceMapIndex::parse(r#"{"version": 3}"#).is_err());
    assert!(SourceMapIndex::parse(
        r#"{"version": 3, "sections": [{"offset": {"line": 0, "column": 0}, "map": {"version": 3}}]}"#,
    )?
    .resolve_position(1, 0)
    .is_none());
    let empty_idx = SourceMapIndex::parse(r#"{"version": 3, "mappings": ""}"#)?;
    assert!(empty_idx.resolve_position(1, 0).is_none());
    let sparse_idx = SourceMapIndex::parse(
        r#"{"version": 3, "sources": ["a.ts"], "mappings": ";A;AAAA,CA,C,,;"}"#,
    )?;
    assert!(sparse_idx.resolve_position(0, 0).is_none());
    assert!(sparse_idx.resolve_position(99, 0).is_none());
    assert!(sparse_idx.resolve_position(1, 0).is_none()); // empty first line
    assert!(sparse_idx.resolve_position(2, 0).is_none()); // single-field unmapped segment
    let pos = sparse_idx.resolve_position(3, 0);
    assert_eq!(pos.as_ref().map(|p| p.source.as_str()), Some("a.ts"));
    // Indexed sections with non-zero column offset
    let indexed_col = SourceMapIndex::parse(
        &json!({
            "version": 3,
            "sections": [
                {
                    "offset": { "line": 0, "column": 10 },
                    "map": {
                        "version": 3,
                        "sources": ["sec.ts"],
                        "mappings": "AAAA"
                    }
                }
            ]
        })
        .to_string(),
    )?;
    assert!(indexed_col.resolve_position(1, 5).is_none()); // col before first segment
    assert_eq!(
        indexed_col.resolve_position(1, 10).map(|p| p.source),
        Some("sec.ts".to_string())
    );
    // extract_snippet edge cases: empty sourcesContent + out-of-range original line
    let empty_sc = SourceMapIndex::parse(
        r#"{"version": 3, "sources": ["e.ts"], "sourcesContent": [""], "mappings": "AAAA"}"#,
    )?;
    assert!(empty_sc
        .resolve_position(1, 0)
        .and_then(|p| p.snippet)
        .is_none());
    let oob_sc = SourceMapIndex::parse(
        r#"{"version": 3, "sources": ["o.ts"], "sourcesContent": ["one line"], "mappings": "AAiBA"}"#,
    )?;
    assert!(oob_sc
        .resolve_position(1, 0)
        .and_then(|p| p.snippet)
        .is_none());

    // 2. Path normalization, match_score, clean_source_path, stack trace edge formats
    assert_eq!(
        normalize_path("https://cdn.example.com/a/b.js#frag"),
        "a/b.js"
    );
    assert_eq!(match_score("", "a.js"), 0);
    assert_eq!(clean_source_path("plain/file.ts"), "plain/file.ts");
    assert_eq!(clean_source_path("webpack://app/"), "webpack://app/");
    // Stack trace with blank lines, anon Chrome/V8, Firefox without column, Safari eval
    let frames = parse_stack_trace(
        "\nError: boom\n    at https://app.test/bundle.js:10:5\n    at foo (https://app.test/onlyline.js:42)\n    fn@https://app.test/ff.js:7\n    @:1\n",
    );
    assert!(frames.len() >= 3);
    // resolve_frames with: empty filename, missing bundle, bad source map JSON, unmapped position
    let bad_bundles = vec![SourceMapBundle {
        bundle_path: "broken.js".to_string(),
        content: "{not-json".to_string(),
    }];
    let res = resolve_frames(
        &[
            MinifiedStackFrame {
                function_name: String::new(),
                file_name: String::new(),
                line_number: 1,
                column_number: None,
                in_app: true,
            },
            MinifiedStackFrame {
                function_name: String::new(),
                file_name: "unmatched.js".to_string(),
                line_number: 1,
                column_number: Some(1),
                in_app: true,
            },
            MinifiedStackFrame {
                function_name: "f".to_string(),
                file_name: "broken.js".to_string(),
                line_number: 1,
                column_number: Some(1),
                in_app: true,
            },
        ],
        &bad_bundles,
    );
    assert!(res.iter().all(|f| !f.resolved));
    let good_bundles = vec![SourceMapBundle {
        bundle_path: "main.abc123.js".to_string(),
        content: golden_fixture_map(),
    }];
    let unmapped = resolve_frames(
        &[MinifiedStackFrame {
            function_name: String::new(),
            file_name: "main.abc123.js".to_string(),
            line_number: 99,
            column_number: Some(1),
            in_app: true,
        }],
        &good_bundles,
    );
    assert!(!unmapped[0].resolved);

    // 3. Upload validation error paths
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server(
        "k-sm-edge",
        "proj-sm-edge",
        "sm-edge-srv",
    ));
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let mut sm_state = SourceMapState::new(keys, blob);
    sm_state.max_files_per_request = 1;
    sm_state.max_file_size_bytes = 2048;
    sm_state.max_maps_per_release = 5;
    let app = source_maps::router(sm_state.clone());

    // Bad gzip body -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-encoding", "gzip")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from("not-gz"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Missing boundary -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-type", "multipart/form-data")
                .body(Body::from("x"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Too many files (> max_files_per_request=1) -> 400
    let mp_2files = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"a.js.map\"\r\n\r\n{}\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"b\"; filename=\"b.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map(),
        golden_fixture_map()
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_2files))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Increase max_files_per_request to test multi-file edge cases (explicit bundlePath + duplicate path)
    let mut sm_state2 =
        SourceMapState::new(sm_state.key_store.clone(), sm_state.blob_store.clone());
    sm_state2.max_files_per_request = 5;
    sm_state2.max_file_size_bytes = 1024;
    let app2 = source_maps::router(sm_state2);

    let cases: Vec<(&str, String)> = vec![
        (
            "missing serviceName",
            "--b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n--b1--\r\n".to_string(),
        ),
        (
            "missing serviceVersion",
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n--b1--\r\n".to_string(),
        ),
        (
            "long serviceVersion",
            format!("--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n--b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n{}\r\n--b1--\r\n", "v".repeat(101)),
        ),
        (
            "no files",
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n--b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n--b1--\r\n".to_string(),
        ),
        (
            "explicit bundlePath with 2 files",
            format!(
                "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"bundlePath\"\r\n\r\napp.js\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"a.js.map\"\r\n\r\n{}\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"b\"; filename=\"b.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
                golden_fixture_map(),
                golden_fixture_map()
            ),
        ),
        (
            "empty bundle path (.map)",
            format!(
                "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\".map\"\r\n\r\n{}\r\n--b1--\r\n",
                golden_fixture_map()
            ),
        ),
        (
            "overlong bundlePath",
            format!(
                "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"bundlePath\"\r\n\r\n{}\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"a.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
                "x".repeat(501),
                golden_fixture_map()
            ),
        ),
        (
            "empty file bytes",
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"empty.js.map\"\r\n\r\n\r\n--b1--\r\n".to_string(),
        ),
        (
            "file exceeds max size",
            format!(
                "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"big.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
                "a".repeat(1200)
            ),
        ),
        (
            "invalid source map JSON",
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"bad.js.map\"\r\n\r\n{\"version\":2}\r\n--b1--\r\n".to_string(),
        ),
        (
            "duplicate bundle path",
            format!(
                "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"dup.js.map\"\r\n\r\n{}\r\n\
                 --b1\r\nContent-Disposition: form-data; name=\"b\"; filename=\"dup.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
                golden_fixture_map(),
                golden_fixture_map()
            ),
        ),
    ];

    for (label, body) in cases {
        assert_eq!(
            send(
                &app2,
                Request::builder()
                    .method(Method::POST)
                    .uri("/source-maps/v1/upload")
                    .header("x-oneuptime-token", "sm-edge-srv")
                    .header("content-type", "multipart/form-data; boundary=b1")
                    .body(Body::from(body))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST,
            "expected 400 for case: {label}"
        );
    }

    // Valid upload with explicit bundlePath + non-.map filename suffix
    let mp_explicit = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"bundlePath\"\r\n\r\nassets/custom.js\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"custom.json\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );
    assert_eq!(
        send(
            &app2,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_explicit))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Oversized upload body (> 50 MiB decoded via gzip) -> 413
    let mut gz_51m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_51m.write_all(&vec![b'0'; 50 * 1024 * 1024 + 64])?;
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-encoding", "gzip")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(gz_51m.finish()?))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // Raw invalid UTF-8 bytes <= 1024 that expand via U+FFFD lossy UTF-8 decode past 1024 bytes -> 400
    let mut mp_utf8_expand = Vec::new();
    mp_utf8_expand.extend_from_slice(
        b"--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc\r\n\
          --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
          --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"expand.js.map\"\r\n\r\n",
    );
    mp_utf8_expand.extend_from_slice(&vec![0xffu8; 500]);
    mp_utf8_expand.extend_from_slice(b"\r\n--b1--\r\n");
    assert_eq!(
        send(
            &app2,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_utf8_expand))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Non-matching suffix filename (does not end with .map) uses filename directly as bundlePath
    let mp_nonmap = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nsvc2\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"a\"; filename=\"plain-bundle.js\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );
    assert_eq!(
        send(
            &app2,
            Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-edge-srv")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(mp_nonmap))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Load release bundles where a stored record has missing blob and no legacy content -> skipped gracefully
    sm_state.insert_legacy_map(StoredSourceMapMeta {
        project_id: "proj-sm-edge".to_string(),
        service_id: "svc-missing".to_string(),
        service_name: "missing".to_string(),
        service_version: "1.0".to_string(),
        bundle_path: "ghost.js".to_string(),
        blob_key: "source-maps/proj-sm-edge/nonexistent".to_string(),
        legacy_db_content: None,
        size_bytes: 0,
    });
    assert!(sm_state
        .load_release_bundles("proj-sm-edge", "svc-missing", "1.0")
        .await?
        .is_empty());

    Ok(())
}

#[tokio::test]
async fn a_session_replay_chunk_that_cannot_be_stored_is_throttled_as_node_does() -> TestResult {
    // A blob store whose root has become a file: every write fails.
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("blobs");
    let blob = BlobStore::from_config(&BlobBackendConfig::LocalFs {
        root_dir: root.clone(),
    })?;
    std::fs::remove_dir(&root)?;
    std::fs::write(&root, b"not a directory")?;
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let storage = SessionReplayChunkStorage::new(blob, buffer.clone(), true);
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-t", "proj-t", "replay-t"));
    let app = replay_app(keys, storage, "proj-t", &[("app-t", true, 7)]);

    let frame = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "app-t", "sessionId": "s", "tabId": "t", "chunkIndex": 0,
            "payloadEncoding": "identity", "payloadBytes": 2, "consentState": "Granted"
        }),
        b"[]",
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/session-replay/v1/chunk")
        .header("x-oneuptime-token", "replay-t")
        .header("x-oneuptime-app-identifier", "app-t")
        .body(Body::from(frame))?;
    let (status, headers, body) = send(&app, req).await?;
    // Node's answer to a chunk it could not stage.
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("30")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"directive": "throttle", "configEpoch": 7, "reason": "staging-failed", "retryAfterSeconds": 30})
    );
    assert!(buffer.rows_for_table("RumSessionChunkV1").is_empty());
    Ok(())
}

#[tokio::test]
async fn session_replay_schema_versions_legacy_payloads_and_validated_policies() -> TestResult {
    // The envelope's schemaVersion, 1 when it is not given.
    for (sent, read) in [(json!(2), 2), (Value::Null, 1)] {
        let mut envelope = json!({
            "v": 1, "appIdentifier": "app-v", "sessionId": "s", "tabId": "t", "chunkIndex": 0,
            "payloadEncoding": "identity", "payloadBytes": 1, "consentState": "Granted"
        });
        envelope["schemaVersion"] = sent;
        let parsed =
            SessionReplayEnvelopeParser::parse(&make_replay_frame(envelope, b"a"), "app-v")
                .map_err(|e| e.message)?;
        assert_eq!(parsed.frames[0].envelope.schema_version, read);
    }

    // An empty blob key is no key, as in Node: the inline payload is read.
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob, Arc::new(MemoryIngestBuffer::new()), false);
    let record = StoredChunkRecord {
        project_id: "p".to_string(),
        session_id: "s".to_string(),
        tab_id: "t".to_string(),
        chunk_index: 0,
        payload_encoding: "identity".to_string(),
        blob_key: Some(String::new()),
        legacy_payload_base64: Some(BASE64_STD.encode(b"inline")),
        payload_bytes: 6,
    };
    assert_eq!(storage.read_chunk_payload(&record).await?, b"inline");

    // validate says whether replay is enabled for the application.
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-v", "proj-v", "replay-v"));
    let app = replay_app(keys, storage, "proj-v", &[("Off-App", false, 1)]);
    for (app_id, enabled) in [("off-app", false), ("other-app", true)] {
        let req = Request::builder()
            .uri("/session-replay/v1/validate")
            .header("x-oneuptime-token", "replay-v")
            .header("x-oneuptime-app-identifier", app_id)
            .body(Body::empty())?;
        let (status, _, body) = send(&app, req).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({
                "tokenProvided": true,
                "valid": true,
                "projectId": "proj-v",
                "appIdentifierProvided": true,
                "isSessionReplayEnabled": enabled,
                "sessionReplayDisabledDetail": if enabled { Value::Null } else { json!("application-not-enabled") },
                "isIngestEnabledOnThisInstance": true,
                "keyType": "Server",
                "message": "Ingestion token is valid.",
            })
        );
    }
    Ok(())
}

fn source_map_upload(fields: &[(&str, &str)], files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--sm\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    for (file_name, content) in files {
        body.extend_from_slice(
            format!(
                "--sm\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{file_name}\"\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--sm--\r\n");
    body
}

async fn upload(
    app: &axum::Router,
    body: Vec<u8>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/source-maps/v1/upload")
        .header("x-oneuptime-token", "sm-key")
        .header("content-type", "multipart/form-data; boundary=sm")
        .body(Body::from(body))?;
    let (status, _, answer) = send(app, req).await?;
    Ok((status, serde_json::from_slice(&answer)?))
}

#[tokio::test]
async fn source_map_uploads_are_refused_and_answered_as_node_does() -> TestResult {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-sm", "proj-sm", "sm-key"));
    let mut state = SourceMapState::new(
        keys.clone(),
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
    );
    state.max_file_size_bytes = 2048;
    state.max_maps_per_release = 2;
    state.max_files_per_request = 5;
    let app = source_maps::router(state.clone());
    let map: &[u8] = br#"{"version":3.0,"sources":["a.js"],"names":[],"mappings":"AAAA"}"#;
    let service = [("serviceName", "web"), ("serviceVersion", "1")];
    let big = vec![b' '; 2049];
    let not_utf8 = vec![0xFF_u8; 1000];

    // Node's SourceMapIngestService refusals, in its words.
    let refusals: Vec<(Vec<u8>, String)> = vec![
        (
            source_map_upload(&[("serviceVersion", "1")], &[("a.js.map", map)]),
            "serviceName is required. Send the same value as the service.name OpenTelemetry resource attribute.".to_string(),
        ),
        (
            source_map_upload(&[("serviceName", "web")], &[("a.js.map", map)]),
            "serviceVersion is required. Send the same value as the service.version OpenTelemetry resource attribute.".to_string(),
        ),
        (
            source_map_upload(&service, &[]),
            "No source map files were uploaded. Attach at least one .map file as a multipart file part.".to_string(),
        ),
        (
            source_map_upload(
                &[("serviceName", "web"), ("serviceVersion", "1"), ("bundlePath", "x.js")],
                &[("a.js.map", map), ("b.js.map", map)],
            ),
            "bundlePath can only be used when uploading a single file. For multiple files, name each file after its bundle (for example main.a8f1b2.js.map).".to_string(),
        ),
        (
            source_map_upload(&service, &[(".MAP", map)]),
            "Could not determine the bundle path for an uploaded file. Name the file after its bundle (for example main.a8f1b2.js.map) or pass a bundlePath field.".to_string(),
        ),
        (
            source_map_upload(&service, &[("a.js.map", &big)]),
            "Source map for bundle a.js is too large. The maximum size is 0.001953125 MB.".to_string(),
        ),
        (
            source_map_upload(&service, &[("a.js.map", &not_utf8)]),
            "Source map for bundle a.js is too large after decoding. The maximum size is 0.001953125 MB.".to_string(),
        ),
        (
            // Every file is checked before a repeated bundle is.
            source_map_upload(&service, &[("a.js.map", map), ("a.js.map", map), ("b.js.map", b"{}")]),
            "File for bundle b.js is not a valid source map: Source map must be version 3 (the version field must be the number 3).".to_string(),
        ),
        (
            source_map_upload(&service, &[("a.js.map", map), ("a.js.map", map)]),
            "Bundle a.js appears more than once in this request.".to_string(),
        ),
    ];
    // Past the key check, Node's error handler answers them: `{ error }`.
    for (body, said) in refusals {
        let (status, answer) = upload(&app, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
        assert_eq!(answer, json!({ "error": said }));
    }

    // Stored: the ".map" ending goes in any case, version 3.0 is 3, and the
    // answer is Node's.
    let (status, answer) =
        upload(&app, source_map_upload(&service, &[("APP.JS.MAP", map)])).await?;
    assert_eq!(status, StatusCode::OK);
    let service_id = answer["serviceId"].as_str().ok_or("serviceId")?.to_string();
    assert_eq!(
        answer,
        json!({
            "serviceId": service_id, "serviceName": "web", "serviceVersion": "1",
            "sourceMaps": [{"_id": "", "bundlePath": "APP.JS", "serviceVersion": "1", "sizeInBytes": map.len()}]
        })
    );
    // Uploading a bundle again replaces it.
    let (status, _) = upload(&app, source_map_upload(&service, &[("APP.JS.map", map)])).await?;
    assert_eq!(status, StatusCode::OK);
    let bundles = state
        .load_release_bundles("proj-sm", &service_id, "1")
        .await?;
    assert_eq!(bundles.len(), 1);
    // Past the per-release limit.
    let (status, answer) = upload(
        &app,
        source_map_upload(&service, &[("b.js.map", map), ("c.js.map", map)]),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["error"],
        "This release already has 1 source maps and this upload would take it past the limit of 2 per release. Delete unused maps, use a new serviceVersion, or raise SOURCE_MAP_MAX_MAPS_PER_RELEASE."
    );

    // A blob store that fails: uploads are answered 503, and loading a
    // release's maps fails rather than skipping them.
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("maps");
    let failing = SourceMapState::new(
        keys,
        BlobStore::from_config(&BlobBackendConfig::LocalFs {
            root_dir: root.clone(),
        })?,
    );
    let failing_app = source_maps::router(failing.clone());
    let (status, answer) = upload(
        &failing_app,
        source_map_upload(&service, &[("a.js.map", map)]),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let failing_id = answer["serviceId"].as_str().ok_or("serviceId")?.to_string();
    std::fs::remove_dir_all(&root)?;
    std::fs::write(&root, b"not a directory")?;
    assert!(failing
        .load_release_bundles("proj-sm", &failing_id, "1")
        .await
        .is_err());
    let (status, answer) = upload(
        &failing_app,
        source_map_upload(&service, &[("b.js.map", map)]),
    )
    .await?;
    // The store's own error (a path, here) is not told to the uploader.
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answer,
        json!({ "error": "The server ran into a problem it could not explain, so this did not finish. Try again in a moment." })
    );
    Ok(())
}

#[test]
fn source_paths_are_normalized_and_cleaned_as_node_does() {
    // (path, SourceMapResolver.normalizePath, SourceMapResolver.cleanSourcePath),
    // as Node's own functions answer them.
    let cases: [(&str, &str, &str); 25] = [
        (
            "  https://cdn.example.com/assets/app.js?v=1#x ",
            "assets/app.js",
            "  https://cdn.example.com/assets/app.js?v=1#x ",
        ),
        ("C:\\build\\app.js", "C:/build/app.js", "C:\\build\\app.js"),
        ("1http://x/a.js", "1http://x/a.js", "1http://x/a.js"),
        ("/path://x/a.js", "path://x/a.js", "/path://x/a.js"),
        ("a b://x/y.js", "a b://x/y.js", "a b://x/y.js"),
        ("webpack://app/./src/a.ts", "./src/a.ts", "src/a.ts"),
        ("webpack://", "", "webpack://"),
        ("webpack://noslash", "", "webpack://noslash"),
        ("rollup://x/../../lib/b.js", "../../lib/b.js", "lib/b.js"),
        ("./../c.js", "./../c.js", "c.js"),
        ("../", "../", "../"),
        ("./", "./", "./"),
        ("", "", ""),
        ("file:///home/u/a.js", "home/u/a.js", "home/u/a.js"),
        ("///a.js", "a.js", "///a.js"),
        ("http://host", "", "http://host"),
        ("app:///main.js", "main.js", "main.js"),
        ("-x://h/a.js", "-x://h/a.js", "-x://h/a.js"),
        ("a+b.c-d://h/p/q.js", "p/q.js", "p/q.js"),
        ("x:/y", "x:/y", "x:/y"),
        ("./a/./b.js", "./a/./b.js", "a/./b.js"),
        ("webpack:///src/x.js", "src/x.js", "src/x.js"),
        ("?q", "", "?q"),
        ("#h", "", "#h"),
        ("/a/b?x#y", "a/b", "/a/b?x#y"),
    ];
    for (path, normalized, cleaned) in cases {
        assert_eq!(normalize_path(path), normalized, "{path}");
        assert_eq!(clean_source_path(path), cleaned, "{path}");
    }
}

#[test]
fn frames_resolve_through_sections_and_empty_sources_as_node_resolves_them() -> TestResult {
    // (map, column, what Node's SourceMapResolver.resolveFrames answers:
    // resolved, file, line, column, function), for a frame on line 1.
    let two_sections = json!({"version": 3, "sections": [
        {"offset": {"line": 0, "column": 0}, "map": {"version": 3, "sources": ["a.js"], "names": ["fa"], "mappings": "AAAAA"}},
        {"offset": {"line": 0, "column": 10}, "map": {"version": 3, "sources": ["b.js"], "names": ["fb"], "mappings": "AACAA"}}
    ]});
    let cases = [
        (two_sections, 12, Some(("b.js", 2, 1, Some("fb")))),
        (
            json!({"version": 3, "sources": [null], "names": [], "mappings": "AAAA"}),
            1,
            None,
        ),
        (
            json!({"version": 3, "sources": [""], "names": [], "mappings": "AAAA"}),
            1,
            None,
        ),
        (
            json!({"version": 3, "sourceRoot": "https://x/src/", "sources": [null], "names": [], "mappings": "AAAA"}),
            1,
            Some(("src/", 1, 1, None)),
        ),
        // Node's trace-mapping reads these leniently; Rust refuses the map
        // (SourceMapIndex::parse says so), and the frame stays unresolved.
        (
            json!({"version": 3, "sources": ["a.js"], "names": [1], "mappings": "AAAAA"}),
            1,
            None,
        ),
        (
            json!({"version": 3, "sources": ["a.js"], "names": [], "mappings": "A!AA"}),
            1,
            None,
        ),
    ];
    for (map, column, expected) in cases {
        let frame = MinifiedStackFrame {
            function_name: "f".to_string(),
            file_name: "https://h/app.js".to_string(),
            line_number: 1,
            column_number: Some(column),
            in_app: true,
        };
        let bundle = SourceMapBundle {
            bundle_path: "app.js".to_string(),
            content: map.to_string(),
        };
        let resolved = resolve_frames(&[frame], &[bundle]);
        let read = resolved.first().ok_or("no frame")?;
        let got = read.resolved.then(|| {
            (
                read.original_file_name.clone().unwrap_or_default(),
                read.original_line_number.unwrap_or_default(),
                read.original_column_number.unwrap_or_default(),
                read.original_function_name.clone(),
            )
        });
        let expected = expected.map(|(f, l, c, n)| (f.to_string(), l, c, n.map(str::to_string)));
        assert_eq!(got, expected, "{map}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn a_section_of_a_source_map_is_read_wherever_it_starts() -> TestResult {
    let map_until = |line: u32| {
        let sections = [0, line].map(|line| {
            json!({
                "offset": { "line": line, "column": 0 },
                "map": { "version": 3, "sources": ["pay.ts"], "names": [], "mappings": "AACA" }
            })
        });
        json!({ "version": 3, "sections": sections }).to_string()
    };
    // The code that reads a map is loaded by the first one, and is no memory that the map takes.
    SourceMapIndex::parse(&map_until(1))?;
    let map = map_until(4_000_000);
    let before = ou_testkit::most_memory_kb()?;
    let index = SourceMapIndex::parse(&map)?;
    let took = ou_testkit::most_memory_kb()? - before;
    assert!(took < 8_000, "{took} kB");
    for (line, original) in [
        (1, Some(2)),
        (2, None),
        (4_000_000, None),
        (4_000_001, Some(2)),
    ] {
        let position = index.resolve_position(line, 0).map(|found| found.line);
        assert_eq!(position, original, "{line}");
    }
    Ok(())
}

#[test]
fn stack_lines_without_a_readable_location_are_passed_over() {
    // parse_stack_trace is its own reader, not Node's StackTraceParser (its
    // doc says how they differ); these pin what it does with lines whose
    // location it cannot read.
    let frames = parse_stack_trace(
        "Error: x\n    at fn (nowhere)\n    at fn (a.js:1:2\n    at :1:2\n    at g (b.js:3)\n",
    );
    let read: Vec<(&str, &str, u32, Option<u32>)> = frames
        .iter()
        .map(|f| {
            (
                f.function_name.as_str(),
                f.file_name.as_str(),
                f.line_number,
                f.column_number,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("", "fn (a.js", 1, Some(2)),
            ("", ":1", 2, None),
            ("g", "b.js", 3, None),
        ]
    );
}

#[tokio::test]
async fn session_replay_issue_14441_scrubbing_real_ch_columns_header_retention_and_rate_limit(
) -> TestResult {
    // 1. URL scrubbing strips query/fragment and preserves clean path.
    assert_eq!(
        scrub_replay_url("https://shop.example.com/orders/123?token=secret#frag"),
        "https://shop.example.com/orders/123"
    );

    // 2. Deterministic HMAC-SHA256 identified user key derivation.
    let key1 = derive_identified_user_key("my-secret", "proj-1", "  alice@example.com ");
    let key2 = derive_identified_user_key("my-secret", "proj-1", "alice@example.com");
    let key_other_proj = derive_identified_user_key("my-secret", "proj-2", "alice@example.com");
    assert_eq!(key1.len(), 64);
    assert_eq!(key1, key2);
    assert_ne!(key1, key_other_proj);

    // 3. store_frame_with_policy writes real ClickHouse RumSessionChunkV1 columns AND
    //    provisional RumSessionV1 header with valid future retentionDate (NEVER 1970!)
    //    and scrubs sensitive inputs while remembering form field sensitivity across chunks.
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob_store.clone(), buffer.clone(), false)
        .with_threshold(1024 * 1024)
        .with_max_chunks_per_minute(2);

    let full_snapshot_payload = serde_json::to_vec(&json!([
        {
            "type": 2,
            "timestamp": 1777629600000i64,
            "data": {
                "node": {
                    "id": 1,
                    "type": 2,
                    "tagName": "input",
                    "attributes": {"type": "password", "value": "SuperSecret123!"}
                }
            }
        }
    ]))?;
    let frame0_bytes = make_replay_frame(
        json!({
            "v": 1,
            "appIdentifier": "shop",
            "sessionId": "sess-real-1",
            "tabId": "tab-1",
            "chunkIndex": 0,
            "payloadEncoding": "identity",
            "payloadBytes": full_snapshot_payload.len(),
            "consentState": "Granted",
            "url": "https://shop.example.com/login?secret=abc",
            "routes": ["https://shop.example.com/login?secret=abc"],
            "hasFullSnapshot": true,
            "sessionStartUnixMs": 1777629600000i64,
            "chunkStartOffsetMs": 0,
            "chunkEndOffsetMs": 5000,
            "eventCount": 1,
            "signals": {"errorCount": 1}
        }),
        &full_snapshot_payload,
    );
    let parsed0 =
        SessionReplayEnvelopeParser::parse(&frame0_bytes, "shop").map_err(|e| e.message)?;
    storage.store_frame("proj-1", &parsed0.frames[0]).await?;

    // Subsequent incremental input event on remembered password node id=1 must ALSO be scrubbed!
    let inc_payload = serde_json::to_vec(&json!([
        {
            "type": 3,
            "timestamp": 1777629606000i64,
            "data": {
                "source": 5,
                "id": 1,
                "text": "StillSecret456!"
            }
        }
    ]))?;
    let frame1_bytes = make_replay_frame(
        json!({
            "v": 1,
            "appIdentifier": "shop",
            "sessionId": "sess-real-1",
            "tabId": "tab-1",
            "chunkIndex": 1,
            "payloadEncoding": "identity",
            "payloadBytes": inc_payload.len(),
            "consentState": "Granted",
            "url": "https://shop.example.com/dashboard",
            "routes": ["https://shop.example.com/dashboard"],
            "sessionStartUnixMs": 1777629600000i64,
            "chunkStartOffsetMs": 5000,
            "chunkEndOffsetMs": 10000,
            "eventCount": 1
        }),
        &inc_payload,
    );
    let parsed1 =
        SessionReplayEnvelopeParser::parse(&frame1_bytes, "shop").map_err(|e| e.message)?;
    storage.store_frame("proj-1", &parsed1.frames[0]).await?;

    let chunk_rows = buffer.rows_for_table("RumSessionChunkV1");
    assert_eq!(chunk_rows.len(), 2);
    assert_eq!(chunk_rows[0]["primaryEntityType"], "RealUserMonitor");
    assert_eq!(chunk_rows[0]["primaryEntityId"], "shop");
    assert_eq!(chunk_rows[0]["payloadEncoding"], "identity");
    assert_eq!(chunk_rows[0]["url"], "https://shop.example.com/login");
    let ret0 = chunk_rows[0]["retentionDate"]
        .as_str()
        .ok_or("retentionDate")?;
    assert!(
        !ret0.starts_with("1970"),
        "retentionDate must never be 1970 epoch: {ret0}"
    );
    let stored0 = chunk_rows[0]["payload"].as_str().ok_or("payload0")?;
    assert!(
        !stored0.contains("SuperSecret123!"),
        "password input must be masked: {stored0}"
    );
    let stored1 = chunk_rows[1]["payload"].as_str().ok_or("payload1")?;
    assert!(
        !stored1.contains("StillSecret456!"),
        "remembered password field incremental input must be masked: {stored1}"
    );

    // Provisional RumSessionV1 header rows were emitted with monotonic carry and valid retention.
    let header_rows = buffer.rows_for_table("RumSessionV1");
    assert_eq!(header_rows.len(), 2);
    let latest_hdr = &header_rows[1];
    assert_eq!(latest_hdr["sessionId"], "sess-real-1");
    assert_eq!(latest_hdr["rumApplicationId"], "shop");
    assert_eq!(latest_hdr["primaryEntityType"], "RealUserMonitor");
    assert_eq!(latest_hdr["chunkCount"], 2);
    assert_eq!(latest_hdr["hasError"], true);
    assert_eq!(latest_hdr["isFinalized"], false);
    let hdr_ret = latest_hdr["retentionDate"]
        .as_str()
        .ok_or("header retentionDate")?;
    assert!(
        !hdr_ret.starts_with("1970"),
        "header retentionDate must never be 1970 epoch: {hdr_ret}"
    );

    // 4. End-to-end HTTP per-project per-minute chunk rate limit (cap = 2 -> 3rd returns 429 + Retry-After).
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-rl", "proj-rl", "tok-rl"));
    let rl_storage = SessionReplayChunkStorage::new(blob_store.clone(), buffer.clone(), false)
        .with_max_chunks_per_minute(2);
    let app = replay_app(keys, rl_storage, "proj-rl", &[("shop", true, 1)]);
    for idx in 0..3u32 {
        let body = make_replay_frame(
            json!({
                "v": 1,
                "appIdentifier": "shop",
                "sessionId": "sess-rl",
                "tabId": "t1",
                "chunkIndex": idx,
                "payloadEncoding": "identity",
                "payloadBytes": 2,
                "consentState": "Granted"
            }),
            b"[]",
        );
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/telemetry/session-replay/v1/chunk")
                    .header("x-oneuptime-token", "tok-rl")
                    .header("x-oneuptime-app-identifier", "shop")
                    .header("content-type", "application/octet-stream")
                    .body(Body::from(body))?,
            )
            .await?;
        if idx < 2 {
            assert_eq!(resp.status(), StatusCode::ACCEPTED);
        } else {
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(resp.headers().contains_key("retry-after"));
        }
    }

    Ok(())
}

#[tokio::test]
async fn a_sessions_country_is_the_trusted_proxys_where_its_application_captures_it() -> TestResult
{
    use axum::http::{HeaderMap, HeaderValue};
    // SESSION_REPLAY_TRUSTED_GEO_HEADER names the header, trimmed and lowercased.
    let mut warnings = Vec::new();
    let env =
        ou_config::EnvSource::from_pairs([("SESSION_REPLAY_TRUSTED_GEO_HEADER", " CF-IPCountry ")]);
    let settings = SessionReplaySettings::from_env(&env, "", &mut warnings);
    assert_eq!(settings.trusted_geo_header.as_deref(), Some("cf-ipcountry"));
    let unset = SessionReplaySettings::from_env(&ou_config::EnvSource::new(), "", &mut warnings);
    assert_eq!(unset.trusted_geo_header, None);

    let with = |value: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert("cf-ipcountry", HeaderValue::from_static(value));
        headers
    };
    assert_eq!(
        trusted_country_code(&with(" de "), Some("cf-ipcountry")),
        "DE"
    );
    // Without a header named, or with another one, no country.
    assert_eq!(trusted_country_code(&with("DE"), None), "");
    assert_eq!(
        trusted_country_code(&with("DE"), Some("x-vercel-ip-country")),
        ""
    );
    // Cloudflare's unknown and Tor, and what is no two-letter code, are none.
    for refused in ["XX", "t1", "DEU", "D1", ""] {
        assert_eq!(
            trusted_country_code(&with(refused), Some("cf-ipcountry")),
            "",
            "{refused}"
        );
    }

    // The provisional session row carries it where the application captures geo.
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let storage = SessionReplayChunkStorage::new(
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
        buffer.clone(),
        false,
    );
    let payload = b"[{\"type\":2}]";
    let frame = |session_id: &str| -> Result<_, Box<dyn std::error::Error>> {
        let body = make_replay_frame(
            json!({
                "v": 1, "appIdentifier": "shop", "sessionId": session_id, "tabId": "t1",
                "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": payload.len(),
                "consentState": "Granted"
            }),
            payload,
        );
        let parsed = SessionReplayEnvelopeParser::parse(&body, "shop").map_err(|e| e.message)?;
        parsed
            .frames
            .into_iter()
            .next()
            .ok_or_else(|| "a frame".into())
    };
    let mut view = new_application_view();
    view.insert("sessionReplayCaptureGeo".to_string(), json!(true));
    let app = RumApplicationRow {
        id: "app-1".to_string(),
        updated_at_ms: None,
        view: view.clone(),
    };
    let captures = policy_of("proj-1", &app);
    storage
        .store_frame_with_policy("proj-1", &captures, "secret", "DE", &frame("geo-on")?)
        .await?;
    view.insert("sessionReplayCaptureGeo".to_string(), json!(false));
    let does_not = policy_of("proj-1", &RumApplicationRow { view, ..app });
    storage
        .store_frame_with_policy("proj-1", &does_not, "secret", "DE", &frame("geo-off")?)
        .await?;
    let country_of = |session_id: &str| {
        buffer
            .rows_for_table("RumSessionV1")
            .into_iter()
            .find(|row| row["sessionId"] == json!(session_id))
            .map(|row| row["countryCode"].clone())
    };
    assert_eq!(country_of("geo-on"), Some(json!("DE")));
    assert_eq!(country_of("geo-off"), Some(json!("")));
    Ok(())
}

/// Product Analytics keeps the highest number of all headers a session ever had, so a piece that
/// arrives twice counts once: a recorder sends it again when it had no answer to it.
#[tokio::test]
async fn a_live_header_claims_no_more_than_the_finished_one_will_say() -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob, buffer.clone(), false);
    let started = 1_777_629_600_000_i64;
    let home = "https://shop.example.com/";
    let cart = "https://shop.example.com/cart";
    for (index, (from, to), events, changes, is_final) in [
        (0, (0, 15_000), 9, 1, false),
        // It arrives twice.
        (1, (15_000, 30_000), 9, 3, false),
        (1, (15_000, 30_000), 9, 3, false),
        // The recorder learned forty minutes later that the visitor had gone.
        (2, (2_415_000, 2_415_000), 0, 0, true),
    ] {
        let frame = make_replay_frame(
            json!({
                "v": 1, "appIdentifier": "shop", "sessionId": "left-open", "tabId": "tab-1",
                "chunkIndex": index, "payloadEncoding": "identity", "payloadBytes": 2,
                "consentState": "Granted", "sessionStartUnixMs": started, "isFinal": is_final,
                "chunkStartOffsetMs": from, "chunkEndOffsetMs": to, "eventCount": events,
                "url": home, "routes": [home, cart, home],
                "signals": {
                    "routeCount": changes, "errorCount": changes, "clickCount": changes,
                    "rageClickCount": changes, "customEventCount": changes,
                },
            }),
            b"[]",
        );
        let parsed = SessionReplayEnvelopeParser::parse(&frame, "shop").map_err(|e| e.message)?;
        storage.store_frame("proj-1", &parsed.frames[0]).await?;
    }
    let headers = buffer.rows_for_table("RumSessionV1");
    for (counted, claimed) in [
        ("chunkCount", [1, 2, 2, 3]),
        ("eventCount", [9, 18, 18, 18]),
        ("payloadBytes", [2, 4, 4, 6]),
        ("pageCount", [1, 4, 4, 4]),
        ("errorCount", [1, 4, 4, 4]),
        ("clickCount", [1, 4, 4, 4]),
        ("rageClickCount", [1, 4, 4, 4]),
        ("customEventCount", [1, 4, 4, 4]),
        ("durationMs", [15_000, 30_000, 30_000, 30_000]),
    ] {
        let said: Vec<_> = headers.iter().map(|header| &header[counted]).collect();
        assert_eq!(said, claimed.map(Value::from).each_ref(), "{counted}");
    }
    // Until then it was heard of.
    let last = headers.last().ok_or("a header")?;
    let end = last["endTime"].as_str().ok_or("an end")?;
    let start = last["startTime"].as_str().ok_or("a start")?;
    let time = |text: &str| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f");
    assert_eq!((time(end)? - time(start)?).num_milliseconds(), 2_415_000);
    Ok(())
}

/// The player shows a notice beside a recording that may hold what the visitor typed or read.
#[tokio::test]
async fn an_unknown_masking_mode_counts_as_the_strictest() -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob, buffer.clone(), false);
    let mut stored = Vec::new();
    for mode in [
        json!("None"),
        Value::Null,
        json!("MaskAllText"),
        json!("MaskInputsOnly"),
        json!("MaskSensitiveInputsOnly"),
    ] {
        let frame = make_replay_frame(
            json!({
                "v": 1, "appIdentifier": "shop", "sessionId": "masked", "tabId": "tab-1",
                "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2,
                "consentState": "Granted", "maskingMode": mode,
            }),
            b"[]",
        );
        let parsed = SessionReplayEnvelopeParser::parse(&frame, "shop").map_err(|e| e.message)?;
        storage.store_frame("proj-1", &parsed.frames[0]).await?;
        let headers = buffer.rows_for_table("RumSessionV1");
        stored.push(headers.last().ok_or("a header")?["maskingMode"].clone());
    }
    assert_eq!(
        stored,
        [
            "MaskAllText",
            "MaskAllText",
            "MaskAllText",
            "MaskInputsOnly",
            "MaskSensitiveInputsOnly"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn source_map_uploads_are_held_to_the_source_map_settings() -> TestResult {
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server(
        "k-srv",
        "proj-1",
        "sm-server-key",
    ));
    // Unset: config.example.env's 50 files, 50 MiB and 1000 maps a release.
    let state = SourceMapState::new(
        key_store.clone(),
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
    );
    assert_eq!(
        (
            state.max_files_per_request,
            state.max_file_size_bytes,
            state.max_maps_per_release
        ),
        (50, 50 * 1024 * 1024, 1000)
    );
    let env = ou_config::EnvSource::from_pairs([
        ("SOURCE_MAP_MAX_FILES_PER_REQUEST", "1"),
        ("SOURCE_MAP_MAX_FILE_SIZE_BYTES", "4096"),
        ("SOURCE_MAP_MAX_MAPS_PER_RELEASE", "2"),
    ]);
    let limits = ou_config::SourceMapLimits::from_env(&env, &mut Vec::new());
    let app = source_maps::router(state.with_limits(limits));
    let upload = |files: &[(&str, String)]| -> Result<Request<Body>, axum::http::Error> {
        let mut body = String::from(
            "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nweb\r\n\
             --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n",
        );
        for (name, content) in files {
            body.push_str(&format!(
                "--b1\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\n\r\n{content}\r\n"
            ));
        }
        body.push_str("--b1--\r\n");
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .header("x-oneuptime-token", "sm-server-key")
            .header("content-type", "multipart/form-data; boundary=b1")
            .body(Body::from(body))
    };
    let map = golden_fixture_map();
    let refusal = |bytes: &[u8]| -> Result<String, serde_json::Error> {
        let body: Value = serde_json::from_slice(bytes)?;
        Ok(body["error"].as_str().unwrap_or_default().to_string())
    };

    // Two files in one upload, where one is allowed.
    let two = [("a.js.map", map.clone()), ("b.js.map", map.clone())];
    let (status, _, body) = send(&app, upload(&two)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refusal(&body)?.starts_with("At most 1 source maps can be uploaded in one request"));

    // A map larger than the 4096 bytes allowed.
    let large = json!({ "version": 3, "mappings": "", "sources": [], "names": [], "file": "x".repeat(5_000) })
        .to_string();
    let (status, _, body) = send(&app, upload(&[("big.js.map", large)])?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        refusal(&body)?.contains("is too large"),
        "{}",
        refusal(&body)?
    );

    // Two maps a release, one upload at a time: not a third.
    for name in ["a.js.map", "b.js.map"] {
        let (status, _, _) = send(&app, upload(&[(name, map.clone())])?).await?;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
    let (status, _, body) = send(&app, upload(&[("c.js.map", map)])?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refusal(&body)?.contains("past the limit of 2 per release"));
    Ok(())
}

/// A source map upload is read only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication.readUpload`): with no key, a key nobody holds or a key
/// switched off, the upload - larger than the route takes - is refused in the guard's words
/// unread; with the project's key the route reads it, and refuses it as too large.
#[tokio::test]
async fn a_source_map_upload_is_read_only_once_its_key_is_accepted() -> TestResult {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-open", "proj-1", "open-key"));
    let mut off = TelemetryKeyPolicy::server("k-off", "proj-1", "off-key");
    off.enabled = false;
    keys.upsert_key(off);
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let app = source_maps::router(SourceMapState::new(keys, blob));
    let oversized = bytes::Bytes::from(vec![b'x'; 65 * 1024 * 1024]);
    for path in ["/source-maps/v1/upload", "/telemetry/source-maps/v1/upload"] {
        for (key, status, message) in [
            (
                None,
                StatusCode::UNAUTHORIZED,
                Some(ou_telemetry::auth::MISSING_INGESTION_TOKEN_MESSAGE),
            ),
            (
                Some("nobody-holds-this-key"),
                StatusCode::UNAUTHORIZED,
                Some(ou_telemetry::auth::INVALID_INGESTION_TOKEN_MESSAGE),
            ),
            (
                Some("off-key"),
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(ou_telemetry::auth::DISABLED_INGESTION_KEY_MESSAGE),
            ),
            (Some("open-key"), StatusCode::PAYLOAD_TOO_LARGE, None),
        ] {
            let mut req = Request::builder().method(Method::POST).uri(path);
            if let Some(key) = key {
                req = req.header("authorization", format!("Bearer {key}"));
            }
            let resp = app
                .clone()
                .oneshot(req.body(Body::from(oversized.clone()))?)
                .await?;
            let got = resp.status();
            let body = resp.into_body().collect().await?.to_bytes();
            assert_eq!(
                got,
                status,
                "{path} {key:?}: {}",
                String::from_utf8_lossy(&body)
            );
            if let Some(message) = message {
                let answer: Value = serde_json::from_slice(&body)?;
                assert_eq!(answer["message"], message, "{path} {key:?}");
            }
        }
    }
    Ok(())
}

/// A rule of the project's log scrub rules, as a person saves it.
pub(crate) fn log_scrub_rule(
    id: &str,
    pattern_type: ScrubPatternType,
    service_id: Option<&str>,
    attribute_keys: &[&str],
) -> ScrubRule {
    ScrubRule {
        id: id.to_string(),
        name: id.to_string(),
        pattern_type,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: service_id.map(str::to_string),
        attribute_keys: attribute_keys.iter().map(|key| key.to_string()).collect(),
        sort_order: 0,
    }
}

/// A recording is kept only as the project's log scrub rules leave it (Node's
/// `SessionReplayScrubService`): a text node's email address, a password field's value and what
/// is typed into it - whose key names a secret - and a session tag under a key the rules hide are
/// hidden before anything is written, in the chunk row, in the copy offloaded to the blob store and
/// in the session's header; the tree's plumbing (a class list, a `data:` URI) is never read, and a
/// rule for another service reads nothing of it. A chunk the rules cannot read whole - past the
/// walk's node ceiling, or no event array at all - is dropped, and rules that cannot be read keep
/// every chunk unwritten with a 503 the recorder sends again on.
#[tokio::test]
async fn a_recording_is_kept_only_as_the_projects_scrub_rules_leave_it() -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob.clone(), buffer.clone(), true);
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-s", "proj-s", "replay-s"));
    let rules = Arc::new(InMemoryScrubRuleStore::new());
    rules.set_log_rules(
        "proj-s",
        vec![
            log_scrub_rule("email", ScrubPatternType::Email, None, &[]),
            log_scrub_rule("secret-keys", ScrubPatternType::SensitiveKeys, None, &[]),
            log_scrub_rule("named", ScrubPatternType::NamedKeys, None, &["plan"]),
            // Another service's, hiding every word: a replay is none of it.
            ScrubRule {
                custom_regex: Some(r"\w+".to_string()),
                ..log_scrub_rule("other", ScrubPatternType::Custom, Some("svc-other"), &[])
            },
        ],
    );
    let (state, policies, _) = SessionReplayState::in_memory(keys, storage);
    policies.put_project("proj-s", true);
    let mut view = new_application_view();
    view.insert("isSessionReplayEnabled".to_string(), json!(true));
    policies.put_application(
        "proj-s",
        "app-s",
        RumApplicationRow {
            id: "app-s-id".to_string(),
            updated_at_ms: Some(7),
            view,
        },
    );
    let state = SessionReplayState {
        settings: Arc::new(SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        }),
        ..state
    }
    .with_scrub_rules(rules.clone());
    let app = session_replay::router(state);

    let chunk = |index: u32, payload: &[u8], tags: Value| {
        make_replay_frame(
            json!({
                "v": 1, "appIdentifier": "app-s", "sessionId": "sess-scrub", "tabId": "tab-1",
                "chunkIndex": index, "payloadEncoding": "identity", "payloadBytes": payload.len(),
                "consentState": "Granted", "hasFullSnapshot": index == 0,
                "sessionStartUnixMs": 1777629600000i64, "eventCount": 1,
                "meta": { "tags": tags }
            }),
            payload,
        )
    };
    let post = |frame: Vec<u8>| -> Result<Request<Body>, axum::http::Error> {
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-s")
            .header("x-oneuptime-app-identifier", "app-s")
            .body(Body::from(frame))
    };

    let recording = serde_json::to_vec(&json!([
        {
            "type": 2,
            "timestamp": 1777629600000i64,
            "data": { "node": { "id": 1, "type": 0, "childNodes": [
                { "id": 2, "type": 3, "textContent": "Write to jane.doe@example.com today" },
                { "id": 3, "type": 2, "tagName": "input",
                  "attributes": { "name": "password", "value": "hunter2-correct-horse" } },
                { "id": 4, "type": 2, "tagName": "span",
                  "attributes": { "class": "owner-jane.doe@example.com", "title": "ask jane.doe@example.com" } },
                { "id": 5, "type": 2, "tagName": "img",
                  "attributes": { "src": "data:image/png;base64,amFuZS5kb2VAZXhhbXBsZS5jb20=" } }
            ] } }
        },
        { "type": 3, "timestamp": 1777629601000i64,
          "data": { "source": 5, "id": 3, "text": "typed-the-new-passphrase" } },
        { "type": 5, "timestamp": 1777629602000i64,
          "data": { "tag": "custom", "payload": { "plan": "Enterprise annual", "note": "from bob@example.org" } } }
    ]))?;
    let (status, _, body) = send(
        &app,
        post(chunk(
            0,
            &recording,
            json!({ "auth_token": "tok-123", "team": "billing" }),
        ))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let rows = buffer.rows_for_table("RumSessionChunkV1");
    assert_eq!(rows.len(), 1);
    let kept = rows[0]["payload"].as_str().ok_or("payload")?.to_string();
    for hidden in [
        "jane.doe@example.com today",
        "ask jane.doe@example.com",
        "hunter2-correct-horse",
        "typed-the-new-passphrase",
        "bob@example.org",
    ] {
        assert!(!kept.contains(hidden), "{hidden} was kept: {kept}");
    }
    let events: Value = serde_json::from_str(&kept)?;
    let nodes = &events[0]["data"]["node"]["childNodes"];
    assert_eq!(nodes[0]["textContent"], "Write to [REDACTED] today");
    assert_eq!(nodes[1]["attributes"]["value"], "[REDACTED]");
    assert_eq!(nodes[2]["attributes"]["title"], "ask [REDACTED]");
    // The tree's plumbing is never read: a class list and a data: URI stay as they were.
    assert_eq!(
        nodes[2]["attributes"]["class"],
        "owner-jane.doe@example.com"
    );
    assert_eq!(
        nodes[3]["attributes"]["src"],
        "data:image/png;base64,amFuZS5kb2VAZXhhbXBsZS5jb20="
    );
    assert_eq!(events[1]["data"]["text"], "[REDACTED]");
    // A Named Attributes rule reads no value of a recording.
    assert_eq!(events[2]["data"]["payload"]["plan"], "Enterprise annual");
    assert_eq!(events[2]["data"]["payload"]["note"], "from [REDACTED]");

    // The copy offloaded to the blob store is the one kept, never the payload as it came.
    let offloaded = blob
        .get(&session_replay_blob_key("proj-s", "sess-scrub", "tab-1", 0))
        .await?;
    assert_eq!(String::from_utf8(offloaded.to_vec())?, kept);

    // The session's tags as the rules leave them.
    let headers = buffer.rows_for_table("RumSessionV1");
    let tags = &headers.last().ok_or("header")?["tags"];
    assert_eq!(tags["auth_token"], "[REDACTED]");
    assert_eq!(tags["team"], "billing");

    // Past the walk's node ceiling: dropped, never stored partly read.
    let huge = serde_json::to_vec(&vec![json!(0); 250_001])?;
    let (status, _, _) = send(&app, post(chunk(1, &huge, json!({})))?).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    // No event array: nothing the rules can read, so nothing kept.
    let (status, _, _) = send(&app, post(chunk(2, b"jane.doe@example.com", json!({})))?).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(buffer.rows_for_table("RumSessionChunkV1").len(), 1);

    // Rules that cannot be read keep the chunk unwritten, and the recorder sends it again.
    rules.set_unreadable("proj-s", true);
    let (status, headers, _) = send(&app, post(chunk(3, &recording, json!({})))?).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("30")
    );
    assert_eq!(buffer.rows_for_table("RumSessionChunkV1").len(), 1);
    Ok(())
}

#[tokio::test]
async fn session_replay_chunk_route_returns_413_when_multi_frame_decompressed_exceeds_32_mib(
) -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob, buffer.clone(), false);
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server("k-cap", "proj-cap", "cap-key"));
    let (state, policies, _) = SessionReplayState::in_memory(key_store, storage);
    policies.put_project("proj-cap", true);
    let mut app_view = new_application_view();
    app_view.insert("isSessionReplayEnabled".to_string(), json!(true));
    policies.put_application(
        "proj-cap",
        "cap-app",
        RumApplicationRow {
            id: "app-cap".to_string(),
            updated_at_ms: Some(1),
            view: app_view,
        },
    );
    let state = SessionReplayState {
        settings: Arc::new(SessionReplaySettings {
            enabled_by_default: true,
            ..SessionReplaySettings::default()
        }),
        ..state
    };
    let app = session_replay::router(state);

    // 5 gzipped frames each inflating to 7 MiB -> 35 MiB aggregate (> 32 MiB cap),
    // while each individual frame stays below the 8 MiB per-frame cap.
    let seven_mib = vec![b'z'; 7 * 1024 * 1024];
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut enc, &seven_mib)?;
    let gz_7mib = enc.finish()?;

    let mut body = Vec::new();
    for idx in 0..5u32 {
        let frame = make_replay_frame(
            json!({
                "v": 1,
                "appIdentifier": "cap-app",
                "sessionId": "sess-35mib",
                "tabId": "tab-1",
                "chunkIndex": idx,
                "payloadEncoding": "gzip",
                "payloadBytes": gz_7mib.len(),
                "consentState": "NotRequired"
            }),
            &gz_7mib,
        );
        body.extend_from_slice(&frame);
    }
    let req = Request::builder()
        .method(Method::POST)
        .uri("/session-replay/v1/chunk")
        .header("x-oneuptime-token", "cap-key")
        .header("x-oneuptime-app-identifier", "cap-app")
        .header("content-type", "application/octet-stream")
        .body(Body::from(body))?;
    let (status, _, resp_body) = send(&app, req).await?;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "expected 413 Payload Too Large, got {status}: {}",
        String::from_utf8_lossy(&resp_body)
    );
    let resp_json: Value = serde_json::from_slice(&resp_body)?;
    assert_eq!(resp_json["error"], "payload-too-large");
    assert!(buffer.rows_for_table("RumSessionChunkV1").is_empty());
    Ok(())
}

#[derive(Debug)]
struct ScriptedReplayValkey {
    charge_idx: Option<usize>,
    charge_err: bool,
    fail_set_if_absent: bool,
    erased_result: Result<bool, &'static str>,
    fail_add_members: bool,
}

#[async_trait::async_trait]
impl ReplayValkey for ScriptedReplayValkey {
    async fn get(&self, _key: &str) -> Result<Option<String>, ValkeyError> {
        Ok(None)
    }

    async fn set_if_absent(
        &self,
        _key: &str,
        _value: &str,
        _seconds: u64,
    ) -> Result<bool, ValkeyError> {
        if self.fail_set_if_absent {
            Err(ValkeyError("set_if_absent failed".to_string()))
        } else {
            Ok(true)
        }
    }

    async fn delete(&self, _key: &str) -> Result<u64, ValkeyError> {
        Ok(0)
    }

    async fn is_member(&self, _key: &str, _member: &str) -> Result<bool, ValkeyError> {
        self.erased_result.map_err(|m| ValkeyError(m.to_string()))
    }

    async fn charge(&self, _counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError> {
        if self.charge_err {
            Err(ChargeError {
                place: 0,
                error: "charge unavailable".to_string(),
            })
        } else {
            Ok(self.charge_idx)
        }
    }

    async fn increment(&self, _key: &str, _by: i64, _seconds: u64) -> Result<i64, ValkeyError> {
        Ok(1)
    }

    async fn add_members(
        &self,
        _key: &str,
        members: &[String],
        _seconds: u64,
    ) -> Result<Vec<bool>, ValkeyError> {
        if self.fail_add_members {
            Err(ValkeyError("add_members failed".to_string()))
        } else {
            Ok(vec![true; members.len()])
        }
    }
}

#[tokio::test]
async fn session_replay_routes_cover_budget_seal_hints_erasure_valkey_errors_and_binary_storage(
) -> TestResult {
    let (_logged, _guard) = crate::logged::Logged::start();

    let build_app = |valkey: Arc<dyn ReplayValkey>| -> Result<
        (axum::Router, Arc<MemoryIngestBuffer>),
        Box<dyn std::error::Error>,
    > {
        let buffer = Arc::new(MemoryIngestBuffer::new());
        let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let storage = SessionReplayChunkStorage::new(blob, buffer.clone(), false);
        let keys = Arc::new(InMemoryTelemetryKeyStore::new());
        keys.upsert_key(TelemetryKeyPolicy::server("k-r", "proj-r", "r-key"));
        let (state, policies, _) = SessionReplayState::in_memory(keys, storage);
        policies.put_project("proj-r", true);
        let mut view = new_application_view();
        view.insert("isSessionReplayEnabled".to_string(), json!(true));
        policies.put_application(
            "proj-r",
            "app-r",
            RumApplicationRow {
                id: "app-r-id".to_string(),
                updated_at_ms: Some(1),
                view,
            },
        );
        let state = SessionReplayState {
            valkey: Some(valkey),
            settings: Arc::new(SessionReplaySettings {
                enabled_by_default: true,
                max_bytes_per_project_per_day: 1024,
                ..SessionReplaySettings::default()
            }),
            ..state
        };
        Ok((session_replay::router(state), buffer))
    };

    let make_req = |session_id: &str, payload: &[u8]| -> Result<Request<Body>, axum::http::Error> {
        let frame = make_replay_frame(
            json!({
                "v": 1, "appIdentifier": "app-r", "sessionId": session_id, "tabId": "tab-1",
                "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": payload.len(),
                "consentState": "NotRequired", "hasFullSnapshot": true,
                "signals": { "customSignals": [{ "name": "Checkout", "count": 1 }, { "name": "checkout", "count": 1 }] }
            }),
            payload,
        );
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "r-key")
            .header("x-oneuptime-app-identifier", "app-r")
            .body(Body::from(frame))
    };

    // 1. Project daily byte budget exhausted (counter index 2) with failing set_if_absent -> 204 + warning logged!
    let (app_budget, _) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: Some(2),
        charge_err: false,
        fail_set_if_absent: true,
        erased_result: Ok(false),
        fail_add_members: false,
    }))?;
    let (st_budget, _, _) = send(&app_budget, make_req("sess-budget", b"[]")?).await?;
    assert_eq!(st_budget, StatusCode::NO_CONTENT);

    // 2. Rate limited (counter index 0) -> 429; Valkey charge unavailable -> 503.
    let (app_rl, _) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: Some(0),
        charge_err: false,
        fail_set_if_absent: false,
        erased_result: Ok(false),
        fail_add_members: false,
    }))?;
    assert_eq!(
        send(&app_rl, make_req("sess-rl", b"[]")?).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let (app_unavail, _) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: None,
        charge_err: true,
        fail_set_if_absent: false,
        erased_result: Ok(false),
        fail_add_members: false,
    }))?;
    assert_eq!(
        send(&app_unavail, make_req("sess-unavail", b"[]")?)
            .await?
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // 3. `is_session_erased` returns Err -> fail closed 503; returns Ok(true) -> dropped cleanly (202, 0 rows).
    let (app_er_err, _) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: None,
        charge_err: false,
        fail_set_if_absent: false,
        erased_result: Err("valkey down"),
        fail_add_members: false,
    }))?;
    assert_eq!(
        send(&app_er_err, make_req("sess-err", b"[]")?).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let (app_erased, buf_erased) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: None,
        charge_err: false,
        fail_set_if_absent: false,
        erased_result: Ok(true),
        fail_add_members: false,
    }))?;
    assert_eq!(
        send(&app_erased, make_req("sess-erased", b"[]")?).await?.0,
        StatusCode::ACCEPTED
    );
    assert!(buf_erased.rows_for_table("RumSessionChunkV1").is_empty());

    // 4. `count_signals` Valkey add_members error logs warning without failing chunk storage;
    //    of a chunk that is no list of events nothing is kept.
    let (app_sig_err, buf_sig) = build_app(Arc::new(ScriptedReplayValkey {
        charge_idx: None,
        charge_err: false,
        fail_set_if_absent: false,
        erased_result: Ok(false),
        fail_add_members: true,
    }))?;
    for (session, payload) in [
        ("sess-events", &b"[]"[..]),
        ("sess-obj", &br#"{"not":"array"}"#[..]),
        ("sess-bin", &[0xff, 0xfe, 0x00, 0x80][..]),
    ] {
        assert_eq!(
            send(&app_sig_err, make_req(session, payload)?).await?.0,
            StatusCode::ACCEPTED,
            "{session}"
        );
        let kept = buf_sig.rows_for_table("RumSessionChunkV1");
        assert_eq!(kept.len(), 1, "{session}");
    }

    Ok(())
}

#[derive(Debug)]
struct ScriptedSourceMapsStore {
    fail_service: bool,
    fail_list: bool,
    existing_paths: Vec<String>,
    fail_replace: bool,
}

#[async_trait::async_trait]
impl SourceMapsStore for ScriptedSourceMapsStore {
    async fn resolve_or_create_service(
        &self,
        _project_id: &str,
        _service_name: &str,
    ) -> Result<String, SourceMapStoreError> {
        if self.fail_service {
            Err(SourceMapStoreError::Database("svc down".to_string()))
        } else {
            Ok("svc-1".to_string())
        }
    }

    async fn list_release_bundle_paths(
        &self,
        _project_id: &str,
        _service_id: &str,
        _service_version: &str,
    ) -> Result<Vec<String>, SourceMapStoreError> {
        if self.fail_list {
            Err(SourceMapStoreError::Database("list down".to_string()))
        } else {
            Ok(self.existing_paths.clone())
        }
    }

    async fn replace_source_map(
        &self,
        _input: &ReplaceSourceMapInput<'_>,
    ) -> Result<StoredSourceMapRecord, SourceMapStoreError> {
        if self.fail_replace {
            Err(SourceMapStoreError::Compression("write failed".to_string()))
        } else {
            Err(SourceMapStoreError::Database("unused".to_string()))
        }
    }

    async fn load_release_bundles(
        &self,
        _project_id: &str,
        _service_id: &str,
        _service_version: &str,
    ) -> Result<Vec<SourceMapBundle>, SourceMapStoreError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn source_map_upload_handles_store_errors_and_release_limit() -> TestResult {
    let (_logged, _guard) = crate::logged::Logged::start();
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server("k-sm", "proj-sm", "sm-key"));
    let valid_payload = format!(
        "--b1\r\nContent-Disposition: form-data; name=\"serviceName\"\r\n\r\nweb\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"serviceVersion\"\r\n\r\n1.0.0\r\n\
         --b1\r\nContent-Disposition: form-data; name=\"files\"; filename=\"main.js.map\"\r\n\r\n{}\r\n--b1--\r\n",
        golden_fixture_map()
    );

    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let post_map = |store: Arc<dyn SourceMapsStore>, max_maps: usize| {
        let mut state = SourceMapState::with_store(keys.clone(), blob.clone(), store);
        state.max_maps_per_release = max_maps;
        let app = source_maps::router(state);
        let body = valid_payload.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/source-maps/v1/upload")
                .header("x-oneuptime-token", "sm-key")
                .header("content-type", "multipart/form-data; boundary=b1")
                .body(Body::from(body))?;
            send(&app, req).await
        }
    };

    // 1. resolve_or_create_service error -> 503
    assert_eq!(
        post_map(
            Arc::new(ScriptedSourceMapsStore {
                fail_service: true,
                fail_list: false,
                existing_paths: vec![],
                fail_replace: false,
            }),
            50,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // 2. list_release_bundle_paths error -> 503
    assert_eq!(
        post_map(
            Arc::new(ScriptedSourceMapsStore {
                fail_service: false,
                fail_list: true,
                existing_paths: vec![],
                fail_replace: false,
            }),
            50,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // 3. Per-release map limit exceeded -> 400
    assert_eq!(
        post_map(
            Arc::new(ScriptedSourceMapsStore {
                fail_service: false,
                fail_list: false,
                existing_paths: vec!["a.js".to_string(), "b.js".to_string()],
                fail_replace: false,
            }),
            2,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // 4. replace_source_map error -> 503
    assert_eq!(
        post_map(
            Arc::new(ScriptedSourceMapsStore {
                fail_service: false,
                fail_list: false,
                existing_paths: vec![],
                fail_replace: true,
            }),
            50,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}
