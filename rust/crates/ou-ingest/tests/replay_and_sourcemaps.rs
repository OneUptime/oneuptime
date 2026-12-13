use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, MemoryIngestBuffer, TelemetryKeyPolicy};
use ou_ingest::session_replay::{
    self, session_replay_blob_key, SessionReplayAppPolicy, SessionReplayChunkStorage,
    SessionReplayEnvelopeError, SessionReplayEnvelopeParser, SessionReplayState, StoredChunkRecord,
    MAX_SESSION_REPLAY_CHUNK_BYTES, MAX_SESSION_REPLAY_CHUNK_OFFSET_MS,
};
use ou_ingest::source_maps::{
    self, clean_source_path, decode_vlq_segment, match_score, normalize_path, parse_stack_trace,
    resolve_frames, symbolicate_stack_trace, validate_source_map_content, MinifiedStackFrame,
    SourceMapBundle, SourceMapIndex, SourceMapState, StoredSourceMapMeta,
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

fn make_replay_frame(envelope: Value, payload: &[u8]) -> Vec<u8> {
    let mut out = envelope.to_string().into_bytes();
    out.push(b'\n');
    out.extend_from_slice(payload);
    out
}

/// Waits, if need be, until at least five seconds of this wall-clock minute
/// are left: session replay counts chunks per minute.
async fn clear_of_minute_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let into_minute = chrono::Utc::now().timestamp().rem_euclid(60);
    if into_minute >= 55 {
        let wait = u64::try_from(61 - into_minute)?;
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
    Ok(())
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, bytes))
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
async fn session_replay_routes_etag_recorder_and_ou_blob_offload_with_legacy_fallback() -> TestResult
{
    let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
    key_store.upsert_key(TelemetryKeyPolicy::server("k-br", "proj-1", "replay-key"));
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let blob_store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let storage = SessionReplayChunkStorage::new(blob_store.clone(), buffer.clone(), false)
        .with_threshold(1024);
    let _ = format!("{storage:?}");
    let state = SessionReplayState::new(key_store, storage.clone());
    let app = session_replay::router(state.clone());

    // 1. Large chunk (> 1024 B threshold) offloads to ou-blob at session-replay/{projectId}/{sessionId}/{chunkIndex}
    let big_payload = vec![b'X'; 2048];
    let frame_body = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "sess-99", "tabId": "t1",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": big_payload.len(),
            "consentState": "Granted"
        }),
        &big_payload,
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/session-replay/v1/chunk")
        .header("x-oneuptime-token", "replay-key")
        .header("x-oneuptime-app-identifier", "shop")
        .body(Body::from(frame_body))?;
    let (st, _, b) = send(&app, req).await?;
    assert_eq!(st, StatusCode::ACCEPTED);
    let resp_json: Value = serde_json::from_slice(&b)?;
    assert_eq!(resp_json["directive"], "continue");
    assert_eq!(resp_json["reason"], "accepted");

    let expected_blob_key = session_replay_blob_key("proj-1", "sess-99", 0);
    assert_eq!(expected_blob_key, "session-replay/proj-1/sess-99/0");
    assert_eq!(
        blob_store.get(&expected_blob_key).await?.as_ref(),
        big_payload.as_slice()
    );

    // Transparent readback from ou-blob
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

    // Small chunk (<= 1024 B) stored inline base64 + legacy ClickHouse fallback readback
    let small_payload = b"small-inline-chunk";
    let small_frame = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "sess-99", "tabId": "t1",
            "chunkIndex": 1, "payloadEncoding": "identity", "payloadBytes": small_payload.len(),
            "consentState": "Granted"
        }),
        small_payload,
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/session-replay/v1/chunk")
        .header("x-oneuptime-token", "replay-key")
        .header("x-oneuptime-app-identifier", "shop")
        .body(Body::from(small_frame))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);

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

    // 2. Session chunk cap (>= 480): partial -> 202 stop, all >= 480 -> 204 stop
    let cap_all = make_replay_frame(
        json!({"v":1,"appIdentifier":"shop","sessionId":"s","tabId":"t","chunkIndex":480,"payloadEncoding":"identity","payloadBytes":1}),
        b"z",
    );
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "shop")
            .body(Body::from(cap_all))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        hdrs.get("x-oneuptime-replay-directive")
            .and_then(|v| v.to_str().ok()),
        Some("stop")
    );
    assert_eq!(
        hdrs.get("x-oneuptime-replay-reason")
            .and_then(|v| v.to_str().ok()),
        Some("session-chunk-cap")
    );

    // 3. Policy gates: consent-required (204 continue), disabled (204 stop), rate-limit (429 + Retry-After), origin refused (403)
    let mut pol = SessionReplayAppPolicy::enabled("proj-1", "gated-app");
    pol.allowed_origins = vec!["https://allowed.example".to_string()];
    pol.require_consent = true;
    pol.max_requests_per_minute = 2;
    state.upsert_policy(pol.clone());
    clear_of_minute_boundary().await?;

    let consent_frame = make_replay_frame(
        json!({"v":1,"appIdentifier":"gated-app","sessionId":"s","tabId":"t","chunkIndex":0,"payloadEncoding":"identity","payloadBytes":1,"consentState":"Unknown"}),
        b"a",
    );
    // Origin refused -> 403
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "gated-app")
            .header("origin", "https://evil.example")
            .body(Body::from(consent_frame.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Consent unknown -> 204 continue
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "gated-app")
            .header("origin", "https://allowed.example")
            .body(Body::from(consent_frame.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        hdrs.get("x-oneuptime-replay-directive")
            .and_then(|v| v.to_str().ok()),
        Some("continue")
    );
    assert_eq!(
        hdrs.get("x-oneuptime-replay-reason")
            .and_then(|v| v.to_str().ok()),
        Some("consent-required")
    );

    // 2nd request consumes rate limit, 3rd -> 429 + Retry-After
    let _ = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "gated-app")
            .body(Body::from(consent_frame.clone()))?,
    )
    .await?;
    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "gated-app")
            .body(Body::from(consent_frame))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    let retry_after: i64 = hdrs
        .get("retry-after")
        .ok_or("no retry-after")?
        .to_str()?
        .parse()?;
    // Node's SessionReplayRateLimiter: the rest of this wall-clock minute,
    // and 0-14 seconds of jitter.
    let left_in_minute = 60 - chrono::Utc::now().timestamp().rem_euclid(60);
    assert!(
        (left_in_minute..left_in_minute + 15).contains(&retry_after),
        "{retry_after} with {left_in_minute}s left"
    );
    // Node's sendChunkDirective: "throttle", why, and when, also in the body.
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({"directive": "throttle", "configEpoch": 1, "reason": "rate-limited", "retryAfterSeconds": retry_after})
    );

    // 4. GET /session-replay/v1/config ETag + Vary + 304 Not Modified
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .uri("/session-replay/v1/config")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "shop")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let etag = hdrs
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing etag")?
        .to_string();
    assert!(etag.starts_with("W/\""));
    assert!(hdrs.get("vary").is_some());

    let (st304, _, _) = send(
        &app,
        Request::builder()
            .uri("/session-replay/v1/config")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "shop")
            .header("if-none-match", &etag)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st304, StatusCode::NOT_MODIFIED);

    // 5. GET /session-replay/v1/validate + recorder assets (loader, immutable, no-store, 404)
    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/session-replay/v1/validate")
            .header("x-oneuptime-token", "replay-key")
            .header("x-oneuptime-app-identifier", "shop")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["valid"], true);

    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .uri("/session-replay/v1/recorder.js")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.contains("javascript")));

    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .uri(format!(
                "/session-replay/latest/recorder.{}.js",
                state.recorder_hash
            ))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.contains("immutable")));

    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .uri("/session-replay/latest/recorder.js")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/session-replay/latest/recorder.wronghash.js")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // 6. Wire > 2 MiB -> 413; storage backpressure -> 503
    let too_big = vec![b'a'; MAX_SESSION_REPLAY_CHUNK_BYTES + 10];
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "replay-key")
                .header("x-oneuptime-app-identifier", "shop")
                .body(Body::from(too_big))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    buffer.set_backpressure(Some(503));
    let bp_frame = make_replay_frame(
        json!({"v":1,"appIdentifier":"shop","sessionId":"s","tabId":"t","chunkIndex":0,"payloadEncoding":"identity","payloadBytes":1}),
        b"a",
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "replay-key")
                .header("x-oneuptime-app-identifier", "shop")
                .body(Body::from(bp_frame))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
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

    // 4. HTTP error paths on /chunk, /config, /validate
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server(
        "k-br-edge",
        "proj-edge",
        "br-edge",
    ));
    let state = SessionReplayState::new(keys, storage);
    let mut pol_dis = SessionReplayAppPolicy::enabled("proj-edge", "disabled-app");
    pol_dis.enabled = false;
    pol_dis.config_epoch = 10;
    state.upsert_policy(pol_dis);
    let mut pol_bud = SessionReplayAppPolicy::enabled("proj-edge", "budget-app");
    pol_bud.budget_exhausted = true;
    pol_bud.config_epoch = 11;
    state.upsert_policy(pol_bud);
    let mut pol_uns = SessionReplayAppPolicy::enabled("proj-edge", "unsampled-app");
    pol_uns.sample_rate = 0.0;
    pol_uns.config_epoch = 12;
    state.upsert_policy(pol_uns);
    let mut pol_ok = SessionReplayAppPolicy::enabled("proj-edge", "ok-app");
    pol_ok.config_epoch = 13;
    state.upsert_policy(pol_ok);
    let app = session_replay::router(state);

    // Auth failures on /chunk, /config, /validate -> 401
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .body(Body::from("x"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/session-replay/v1/config")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/session-replay/v1/validate")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // Missing app identifier on /chunk, /config, /validate -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "br-edge")
                .body(Body::from("x"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/session-replay/v1/config")
                .header("x-oneuptime-token", "br-edge")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // The validate probe needs no identifier: it says none was sent.
    let (status, _, probe) = send(
        &app,
        Request::builder()
            .uri("/session-replay/v1/validate")
            .header("x-oneuptime-token", "br-edge")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&probe)?["appIdentifierProvided"],
        false
    );

    // Oversized body > 2 MiB -> 413
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "br-edge")
                .header("x-oneuptime-app-identifier", "ok-app")
                .body(Body::from(vec![b'x'; MAX_SESSION_REPLAY_CHUNK_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // Unsupported recorder kind & invalid mobile app identifier -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "br-edge")
                .header("x-oneuptime-app-identifier", "ok-app")
                .header("x-oneuptime-replay-recorder-kind", "canvas-v99")
                .body(Body::from("x"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "br-edge")
                .header("x-oneuptime-app-identifier", "ok-app")
                .header("x-oneuptime-replay-recorder-kind", "rn-view-tree")
                .header("x-oneuptime-mobile-app-identifier", "invalid_no_dot")
                .body(Body::from("x"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Valid rn-view-tree mobile identifier + parse error (400 stop vs 422 continue)
    let bad_frame = make_replay_frame(
        json!({"v": 1, "appIdentifier": "other", "sessionId": "s", "tabId": "t", "chunkIndex": 0, "payloadBytes": 2}),
        b"[]",
    );
    let (st_400, _, b_400) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "br-edge")
            .header("x-oneuptime-app-identifier", "ok-app")
            .header("x-oneuptime-replay-recorder-kind", "rn-view-tree")
            .header("x-oneuptime-mobile-app-identifier", "com.example.app")
            .body(Body::from(bad_frame))?,
    )
    .await?;
    assert_eq!(st_400, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&b_400)?["directive"],
        "stop"
    );

    // Gzipped > 8 MiB decompressed payload triggers SnapshotTooLarge -> 422 with directive="continue"
    let mut gz_big = GzEncoder::new(Vec::new(), Compression::fast());
    gz_big.write_all(&vec![b'0'; 8 * 1024 * 1024 + 16])?;
    let gz_big_bytes = gz_big.finish()?;
    let snap_too_large = make_replay_frame(
        json!({"v": 1, "appIdentifier": "ok-app", "sessionId": "s", "tabId": "t", "chunkIndex": 0, "payloadEncoding": "gzip", "payloadBytes": gz_big_bytes.len()}),
        &gz_big_bytes,
    );
    let (st_422, _, b_422) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "br-edge")
            .header("x-oneuptime-app-identifier", "ok-app")
            .body(Body::from(snap_too_large))?,
    )
    .await?;
    // Node's 422 names the error and says no more: the recorder drops the
    // chunk and goes on.
    assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);
    let b_422 = serde_json::from_slice::<Value>(&b_422)?;
    assert_eq!(b_422["error"], "snapshot-too-large");
    assert_eq!(b_422.get("directive"), None);

    // 204 directives: disabled, budget-exhausted, not-sampled
    for (app_id, expected_reason) in [
        ("disabled-app", "disabled"),
        ("budget-app", "budget-exhausted"),
        ("unsampled-app", "not-sampled"),
    ] {
        let (st, hdrs, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/session-replay/v1/chunk")
                .header("x-oneuptime-token", "br-edge")
                .header("x-oneuptime-app-identifier", app_id)
                .body(Body::from("x"))?,
        )
        .await?;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert_eq!(
            hdrs.get("x-oneuptime-replay-reason")
                .and_then(|v| v.to_str().ok()),
            Some(expected_reason)
        );
    }

    // Partial session chunk cap (frame 0 accepted + frame 480 capped) -> 202 with directive=stop, reason=session-chunk-cap
    let mut cap_batch = make_replay_frame(
        json!({"v": 1, "appIdentifier": "ok-app", "sessionId": "s-cap", "tabId": "t1", "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2}),
        b"[]",
    );
    cap_batch.extend_from_slice(&make_replay_frame(
        json!({"v": 1, "appIdentifier": "ok-app", "sessionId": "s-cap", "tabId": "t1", "chunkIndex": 480, "payloadEncoding": "identity", "payloadBytes": 2}),
        b"[]",
    ));
    let (st_cap, _, b_cap) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/session-replay/v1/chunk")
            .header("x-oneuptime-token", "br-edge")
            .header("x-oneuptime-app-identifier", "ok-app")
            .body(Body::from(cap_batch))?,
    )
    .await?;
    assert_eq!(st_cap, StatusCode::ACCEPTED);
    let cap_json: Value = serde_json::from_slice(&b_cap)?;
    assert_eq!(cap_json["directive"], "stop");
    assert_eq!(cap_json["reason"], "session-chunk-cap");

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
    let state = SessionReplayState::new(keys, storage);
    let mut policy = SessionReplayAppPolicy::enabled("proj-t", "app-t");
    policy.config_epoch = 7;
    state.upsert_policy(policy);
    let app = session_replay::router(state);

    let frame = make_replay_frame(
        json!({
            "v": 1, "appIdentifier": "app-t", "sessionId": "s", "tabId": "t", "chunkIndex": 0,
            "payloadEncoding": "identity", "payloadBytes": 1, "consentState": "Granted"
        }),
        b"a",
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
    let state = SessionReplayState::new(keys, storage);
    let mut off = SessionReplayAppPolicy::enabled("proj-v", "Off-App");
    off.enabled = false;
    state.upsert_policy(off);
    let app = session_replay::router(state);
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
