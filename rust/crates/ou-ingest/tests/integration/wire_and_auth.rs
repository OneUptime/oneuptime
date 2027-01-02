use axum::http::{HeaderMap, HeaderValue, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use ou_config::limits::MAX_GZIP_STREAMS;
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_ingest::auth::MemoryIngestBuffer;
use ou_ingest::auth::{
    authenticate_http, authenticate_telemetry_token, check_signal_shed_429, CloudStreamConnection,
    GcpOidcVerifier, IngestSignal, IoTDeviceCredential, JobEnqueuer, KeyType, OidcClaims,
    PgJobEnqueuer, SheddingController, TelemetryIngestSurface, TelemetryKeyPolicy,
    TelemetryKeyStore, TelemetryState,
};
use ou_ingest::wire::{
    ct_eq_bytes, decode_body_http, decode_http_body, extract_basic_credentials,
    extract_bearer_token, extract_multipart_boundary, extract_splunk_token, gunzip_bounded,
    hmac_sha1_hex, hmac_sha256_hex, inflate_bounded, is_gzip_magic, json_error_with_retry_after,
    map_wire_codec_error, parse_multipart_form, sha256_hex, snappy_compress_block,
    snappy_decompress, verify_hmac_sha1_hex, verify_hmac_sha256_hex, write_ch_rows,
    write_rows_http, ProtoReader, ProtoWriter, WireCodecError,
};
use ou_jobs::EnqueueJob;
use ou_telemetry::auth::{
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE,
};
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn snappy_roundtrip_copies_and_error_bounds() -> TestResult {
    // Empty round-trip
    let empty_comp = snappy_compress_block(b"");
    assert_eq!(snappy_decompress(&empty_comp, 1024)?, b"");

    // Multi-size literal encoding (<60, 60..=255, >255)
    for size in [12usize, 120, 400] {
        let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let compressed = snappy_compress_block(&data);
        let decoded = snappy_decompress(&compressed, size + 64)?;
        assert_eq!(decoded, data);
    }

    // Hand-crafted Snappy block exercising copy-1, copy-2, copy-4, and overlapping run copy
    // Uncompressed length = 20:
    // literal "ABCD" (4 bytes: tag=(3<<2)=0x0c)
    // copy-1 offset=4 len=4 -> "ABCD" (tag=((4-4)<<2)|1 = 0x01, lo=4)
    // copy-2 offset=1 len=4 -> "DDDD" overlapping run (tag=(3<<2)|2 = 0x0e, offset=1u16 LE)
    // copy-4 offset=8 len=8 -> "ABCDDDDD" (tag=(7<<2)|3 = 0x1f, offset=8u32 LE)
    let mut block = vec![20u8]; // varint len 20
    block.extend_from_slice(&[0x0c, b'A', b'B', b'C', b'D']);
    block.extend_from_slice(&[0x01, 4]);
    block.extend_from_slice(&[0x0e, 1, 0]);
    block.extend_from_slice(&[0x1f, 8, 0, 0, 0]);
    assert_eq!(snappy_decompress(&block, 64)?, b"ABCDABCDDDDDABCDDDDD");

    // Error cases
    assert!(matches!(
        snappy_decompress(&[], 64),
        Err(WireCodecError::InvalidSnappy(_))
    ));
    assert!(matches!(
        snappy_decompress(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01], 64),
        Err(WireCodecError::InvalidSnappy(_))
    ));
    assert!(matches!(
        snappy_decompress(&[0xff, 0xff, 0xff, 0xff, 0x10], 1024),
        Err(WireCodecError::InvalidSnappy(_))
    ));
    assert!(matches!(
        snappy_decompress(&[100, 0x00, b'a'], 10),
        Err(WireCodecError::TooLarge { max_bytes: 10 })
    ));
    // Claims huge output from 1 literal byte -> expansion bound check
    assert!(matches!(
        snappy_decompress(&[0x80, 0x08, 0x00, b'a'], 100_000),
        Err(WireCodecError::InvalidSnappy(_))
    ));
    // Truncated literal length, literal past end, literal > declared
    assert!(snappy_decompress(&[10, 60 << 2], 64).is_err());
    assert!(snappy_decompress(&[10, 0x10, b'a'], 64).is_err());
    assert!(snappy_decompress(&[2, 0x0c, b'a', b'b', b'c', b'd'], 64).is_err());
    // Truncated copy offsets & bad copy offset (0 / past start / past declared)
    assert!(snappy_decompress(&[5, 0x00, b'a', 0x01], 64).is_err());
    assert!(snappy_decompress(&[5, 0x00, b'a', 0x02, 1], 64).is_err());
    assert!(snappy_decompress(&[5, 0x00, b'a', 0x03, 1, 0], 64).is_err());
    assert!(snappy_decompress(&[5, 0x00, b'a', 0x01, 0], 64).is_err());
    assert!(snappy_decompress(&[5, 0x00, b'a', 0x01, 5], 64).is_err());
    assert!(snappy_decompress(&[3, 0x00, b'a', 0x01, 1], 64).is_err());
    // Output shorter than declared
    assert!(snappy_decompress(&[5, 0x00, b'a'], 64).is_err());
    Ok(())
}

#[test]
fn protobuf_reader_writer_and_depth_guard() -> TestResult {
    let mut inner = ProtoWriter::new();
    inner.write_string_field(1, "nested");
    inner.write_varint_field(2, 300);

    let mut w = ProtoWriter::new();
    w.write_varint_field(1, 42);
    w.write_f64_field(2, 3.25);
    w.write_bytes_field(3, &inner.into_bytes());
    // sint64 = -7 -> zigzag = 13
    w.write_varint_field(4, 13);
    // fixed32 field 5
    w.write_tag(5, 5);
    let mut raw = w.into_bytes();
    raw.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    // unknown fields to exercise skip_field(0/1/2/5)
    let mut extra = ProtoWriter::new();
    extra.write_varint_field(90, 7);
    extra.write_f64_field(91, 1.5);
    extra.write_string_field(92, "skip-me");
    extra.write_tag(93, 5);
    raw.extend_from_slice(&extra.into_bytes());
    raw.extend_from_slice(&99u32.to_le_bytes());

    let mut r = ProtoReader::new(&raw);
    assert_eq!(r.read_tag()?, (1, 0));
    assert_eq!(r.read_varint()?, 42);
    assert_eq!(r.read_tag()?, (2, 1));
    assert!((r.read_f64()? - 3.25).abs() < f64::EPSILON);
    assert_eq!(r.read_tag()?, (3, 2));
    let mut sub = r.read_submessage()?;
    assert_eq!(sub.read_tag()?, (1, 2));
    assert_eq!(sub.read_string()?, "nested");
    assert_eq!(sub.read_tag()?, (2, 0));
    assert_eq!(sub.read_varint()?, 300);
    assert!(!sub.has_remaining());

    assert_eq!(r.read_tag()?, (4, 0));
    assert_eq!(r.read_sint64()?, -7);
    assert_eq!(r.read_tag()?, (5, 5));
    r.skip_field(5)?;

    while r.has_remaining() {
        let (_, wt) = r.read_tag()?;
        r.skip_field(wt)?;
    }

    // fixed64 directly
    let mut f64_w = ProtoWriter::new();
    f64_w.write_f64_field(1, 0.0);
    let f64_bytes = f64_w.into_bytes();
    let mut f64_r = ProtoReader::new(&f64_bytes);
    assert_eq!(f64_r.read_tag()?, (1, 1));
    assert_eq!(f64_r.read_fixed64()?, 0);

    // Error paths: field 0, unsupported wire type, truncated varint, overlong varint
    assert!(ProtoReader::new(&[0x00]).read_tag().is_err());
    assert!(ProtoReader::new(&[0x80]).read_varint().is_err());
    assert!(ProtoReader::new(&[0x80; 11]).read_varint().is_err());
    assert!(ProtoReader::new(&[0x0b]).skip_field(3).is_err());
    assert!(ProtoReader::new(&[0x0a, 0x05, 1, 2]).read_bytes().is_err());
    let mut bad_utf8 = ProtoWriter::new();
    bad_utf8.write_bytes_field(1, &[0xff, 0xfe]);
    let bad_utf8_bytes = bad_utf8.into_bytes();
    let mut bu = ProtoReader::new(&bad_utf8_bytes);
    let _ = bu.read_tag()?;
    // Bytes that are no UTF-8 are replaced, as Node's decoder replaced them.
    assert_eq!(bu.read_string()?, "\u{fffd}\u{fffd}");

    // Nesting depth limit > MAX_PROTO_DEPTH
    let mut nested_bytes = Vec::new();
    for _ in 0..70 {
        let mut wrap = ProtoWriter::new();
        wrap.write_bytes_field(1, &nested_bytes);
        nested_bytes = wrap.into_bytes();
    }
    let mut cur = ProtoReader::new(&nested_bytes);
    let mut depth_err = false;
    for _ in 0..70 {
        let _ = cur.read_tag()?;
        match cur.read_submessage() {
            Ok(next) => cur = next,
            Err(_) => {
                depth_err = true;
                break;
            }
        }
    }
    assert!(depth_err);
    Ok(())
}

/// Files packed one by one and sent as one body, and programs that pack while they write, make a
/// gzip stream of several.
#[test]
fn a_gzip_body_of_several_streams_is_read_whole_and_held_to_one_limit() -> TestResult {
    let packed = |text: &str| {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(text.as_bytes())?;
        gz.finish()
    };
    let (first, second) = (packed("first\n")?, packed("second\n")?);
    let both = [first.as_slice(), &second].concat();
    let filled_up = [both.as_slice(), &[0; 10]].concat();
    for body in [&both, &filled_up] {
        assert_eq!(gunzip_bounded(body, 13)?, b"first\nsecond\n");
        assert!(matches!(
            gunzip_bounded(body, 12),
            Err(WireCodecError::TooLarge { max_bytes: 12 })
        ));
    }
    for (after, what) in [
        (&second[..second.len() - 4], "a stream that breaks off"),
        (b"no gzip at all", "anything else"),
    ] {
        let body = [first.as_slice(), after].concat();
        let read = gunzip_bounded(&body, 1024);
        let is_refused = matches!(read, Err(WireCodecError::Decompression(_)));
        assert!(is_refused, "{what}");
    }
    // It may come in as many as on the other routes.
    let more = packed("")?.repeat(MAX_GZIP_STREAMS + 1);
    assert!(matches!(
        gunzip_bounded(&more, 1024),
        Err(WireCodecError::TooLarge { max_bytes: 1024 })
    ));
    Ok(())
}

#[test]
fn compression_multipart_crypto_and_header_helpers() -> TestResult {
    // Gzip + deflate + snappy decode_http_body
    let payload = b"hello oneuptime ingest compression test";
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(payload)?;
    let gz_bytes = gz.finish()?;
    assert!(is_gzip_magic(&gz_bytes));
    assert!(!is_gzip_magic(b"no"));
    assert_eq!(gunzip_bounded(&gz_bytes, 1024)?, payload);
    assert!(matches!(
        gunzip_bounded(&gz_bytes, 5),
        Err(WireCodecError::TooLarge { max_bytes: 5 })
    ));

    let mut zl = ZlibEncoder::new(Vec::new(), Compression::fast());
    zl.write_all(payload)?;
    let zl_bytes = zl.finish()?;
    assert_eq!(inflate_bounded(&zl_bytes, 1024)?, payload);

    let mut hdrs = HeaderMap::new();
    hdrs.insert("content-encoding", HeaderValue::from_static("gzip"));
    assert_eq!(
        decode_http_body(&hdrs, &gz_bytes, 1024, 1024, false)?,
        payload
    );
    assert!(matches!(
        decode_http_body(&hdrs, &gz_bytes, 4, 1024, false),
        Err(WireCodecError::TooLarge { max_bytes: 4 })
    ));

    hdrs.insert("content-encoding", HeaderValue::from_static("deflate"));
    assert_eq!(
        decode_http_body(&hdrs, &zl_bytes, 1024, 1024, false)?,
        payload
    );

    let sn_bytes = snappy_compress_block(payload);
    hdrs.insert("content-encoding", HeaderValue::from_static("snappy"));
    assert_eq!(
        decode_http_body(&hdrs, &sn_bytes, 1024, 1024, true)?,
        payload
    );
    assert!(matches!(
        decode_http_body(&hdrs, &sn_bytes, 1024, 1024, false),
        Err(WireCodecError::UnsupportedEncoding(_))
    ));

    hdrs.insert("content-encoding", HeaderValue::from_static("identity"));
    assert!(matches!(
        decode_http_body(&hdrs, payload, 1024, 4, false),
        Err(WireCodecError::TooLarge { max_bytes: 4 })
    ));

    // Multipart form-data (both CRLF & LF, boundary quoted, max_files error, malformed errors)
    let ct = "multipart/form-data; boundary=\"----ouBound\"";
    assert_eq!(
        extract_multipart_boundary(ct).as_deref(),
        Some("----ouBound")
    );
    assert_eq!(extract_multipart_boundary("application/json"), None);

    let mp_body = concat!(
        "------ouBound\r\n",
        "Content-Disposition: form-data; name=\"serviceName\"\r\n\r\n",
        "web-app\r\n",
        "------ouBound\r\n",
        "Content-Disposition: form-data; name=\"file\"; filename=\"main.js.map\"\r\n",
        "Content-Type: application/json\r\n\r\n",
        "{\"version\":3}\r\n",
        "------ouBound--\r\n"
    );
    let parsed = parse_multipart_form(ct, mp_body.as_bytes(), 5)?;
    assert_eq!(parsed.field("serviceName"), Some("web-app"));
    assert_eq!(parsed.files.len(), 1);
    assert_eq!(parsed.files[0].file_name, "main.js.map");
    assert_eq!(parsed.files[0].bytes, b"{\"version\":3}");

    // Exceeds max_files
    assert!(matches!(
        parse_multipart_form(ct, mp_body.as_bytes(), 0),
        Err(WireCodecError::TooManyFiles { max_files: 0 })
    ));
    // Malformed multipart cases
    assert!(parse_multipart_form("text/plain", b"x", 1).is_err());
    assert!(parse_multipart_form(ct, b"no boundary here", 1).is_err());
    assert!(parse_multipart_form(ct, b"------ouBoundXXX", 1).is_err());
    assert!(parse_multipart_form(ct, b"------ouBound\r\nno closing", 1).is_err());
    assert!(parse_multipart_form(ct, b"------ouBound\nno header sep\n------ouBound--", 1).is_err());
    assert!(
        parse_multipart_form(ct, b"------ouBound\nX-Hdr: 1\n\nval\n------ouBound--", 1).is_err()
    );

    // Crypto helpers
    assert!(ct_eq_bytes(b"abc", b"abc"));
    assert!(!ct_eq_bytes(b"abc", b"abd"));
    assert!(!ct_eq_bytes(b"abc", b"ab"));
    assert_eq!(sha256_hex(b"").len(), 64);

    let s1 = hmac_sha1_hex(b"sec", b"msg");
    assert!(verify_hmac_sha1_hex(b"sec", b"msg", &s1));
    assert!(!verify_hmac_sha1_hex(b"wrong", b"msg", &s1));
    assert!(!verify_hmac_sha1_hex(b"sec", b"msg", "not-hex!"));

    let s256 = hmac_sha256_hex(b"sec", b"msg");
    assert!(verify_hmac_sha256_hex(b"sec", b"msg", &s256));
    assert!(verify_hmac_sha256_hex(
        b"sec",
        b"msg",
        &format!("sha256={s256}")
    ));
    assert!(!verify_hmac_sha256_hex(b"wrong", b"msg", &s256));
    assert!(!verify_hmac_sha256_hex(b"sec", b"msg", "bad-hex"));

    // Header auth extraction & UUID validation
    let mut auth_h = HeaderMap::new();
    auth_h.insert("authorization", HeaderValue::from_static("Bearer tok-123"));
    assert_eq!(extract_bearer_token(&auth_h).as_deref(), Some("tok-123"));
    auth_h.insert("authorization", HeaderValue::from_static("Splunk sp-999"));
    assert_eq!(extract_splunk_token(&auth_h).as_deref(), Some("sp-999"));
    let basic_val = format!("Basic {}", BASE64_STD.encode("user:pass"));
    auth_h.insert("authorization", HeaderValue::from_str(&basic_val)?);
    assert_eq!(
        extract_basic_credentials(&auth_h),
        Some(("user".to_string(), "pass".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn auth_store_shedding_job_queue_and_buffer() -> TestResult {
    let (state, store, buffer, jobs, oidc) = TelemetryState::in_memory();
    let _ = format!("{state:?}");
    let _ = format!("{store:?}");

    let mut srv = TelemetryKeyPolicy::server("k-1", "proj-1", "srv-secret");
    srv.allowed_origins = vec!["https://app.example.com".to_string()];
    store.upsert_key(srv);

    let mut pinned = TelemetryKeyPolicy::server("k-pin", "proj-1", "pin-secret");
    pinned.pinned_service_name = Some("checkout".to_string());
    store.upsert_key(pinned);

    let mut disabled = TelemetryKeyPolicy::server("k-dis", "proj-1", "dis-secret");
    disabled.enabled = false;
    store.upsert_key(disabled);

    let mut expired = TelemetryKeyPolicy::server("k-exp", "proj-1", "exp-secret");
    expired.expired = true;
    store.upsert_key(expired);

    let mut browser = TelemetryKeyPolicy::browser("k-br", "proj-1", "br-secret");
    browser.allowed_origins = vec!["https://shop.example".to_string()];
    store.upsert_key(browser);
    let mut mob = TelemetryKeyPolicy::server("k-mob", "proj-1", "mob-secret");
    mob.key_type = KeyType::Mobile;
    store.upsert_key(mob);

    // Token auth checks, in Node's order and words.
    let none = HeaderMap::new();
    let mut from_shop = HeaderMap::new();
    from_shop.insert("origin", HeaderValue::from_static("https://shop.example"));
    let mut from_app = HeaderMap::new();
    from_app.insert(
        "origin",
        HeaderValue::from_static("https://app.example.com"),
    );
    let refusal = |headers: &HeaderMap, token: Option<&'static str>, surface| {
        let store = store.clone();
        let headers = headers.clone();
        async move {
            authenticate_telemetry_token(store.as_ref(), &headers, token, surface)
                .await
                .err()
                .map(|r| (r.status, r.message))
        }
    };
    assert_eq!(
        refusal(&none, None, TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE.to_string()
        ))
    );
    // A key handed on as a route read it is looked up as it is, as Node
    // looks it up: spaces are no key of anyone's (a header comes trimmed).
    assert_eq!(
        refusal(&none, Some(""), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE.to_string()
        ))
    );
    assert_eq!(
        refusal(&none, Some("  "), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNAUTHORIZED,
            INVALID_INGESTION_TOKEN_MESSAGE.to_string()
        ))
    );
    assert_eq!(
        refusal(&none, Some("unknown"), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNAUTHORIZED,
            INVALID_INGESTION_TOKEN_MESSAGE.to_string()
        ))
    );
    assert_eq!(
        refusal(&none, Some("exp-secret"), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNAUTHORIZED,
            EXPIRED_INGESTION_KEY_MESSAGE.to_string()
        ))
    );
    assert_eq!(
        refusal(&none, Some("dis-secret"), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNPROCESSABLE_ENTITY,
            DISABLED_INGESTION_KEY_MESSAGE.to_string()
        ))
    );
    // A key both switched off and out of date is refused as switched off,
    // so switching a leaked key off stops it whatever else is true of it.
    let mut both = TelemetryKeyPolicy::browser("k-both", "proj-1", "both-secret");
    both.enabled = false;
    both.expired = true;
    store.upsert_key(both);
    assert_eq!(
        refusal(&none, Some("both-secret"), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNPROCESSABLE_ENTITY,
            DISABLED_INGESTION_KEY_MESSAGE.to_string()
        ))
    );
    // A browser key is refused naming the route it was sent to.
    assert_eq!(
        refusal(&from_shop, Some("br-secret"), TelemetryIngestSurface::Fluent).await,
        Some((
            StatusCode::UNPROCESSABLE_ENTITY,
            "A browser ingestion key cannot be used for Fluentd / Fluent Bit ingest. Use a server ingestion key."
                .to_string()
        ))
    );
    assert_eq!(
        refusal(
            &from_shop,
            Some("br-secret"),
            TelemetryIngestSurface::OtelTraces
        )
        .await,
        None
    );
    assert_eq!(
        refusal(
            &none,
            Some("mob-secret"),
            TelemetryIngestSurface::OtelTraces
        )
        .await,
        None
    );
    // A pinned key passes the key check; the routes that cannot take one
    // refuse it themselves.
    assert_eq!(
        refusal(
            &none,
            Some("pin-secret"),
            TelemetryIngestSurface::HostCollectorManagement
        )
        .await,
        None
    );
    // A server key's allowed origins hold no request back.
    for headers in [&none, &from_shop, &from_app] {
        assert_eq!(
            refusal(headers, Some("srv-secret"), TelemetryIngestSurface::Fluent).await,
            None
        );
    }

    // IoT device, CloudStream, OIDC
    let cred = IoTDeviceCredential::new("c1", "proj-1", "fleet-a", "dev-1", "dev-secret");
    store.upsert_iot_device(cred);
    assert!(store.find_iot_device("C1").await?.is_some());

    store.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", "proj-1", "fh-key"));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "gcp-1",
        "proj-1",
        "gcp-aud",
        "sa@proj.iam.gserviceaccount.com",
    ));
    assert!(store.find_cloud_stream("aws", "fh-key").await?.is_some());
    assert!(store.find_cloud_stream("gcp", "gcp-aud").await?.is_some());

    oidc.register_token(
        "valid-jwt",
        OidcClaims {
            audience: "gcp-aud".to_string(),
            email: "sa@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    assert!(oidc.verify("valid-jwt").await.is_ok());
    assert!(oidc.verify("bad-jwt").await.is_err());

    // SheddingController
    let shed = SheddingController::default();
    shed.set_ingestion_disabled(true);
    assert!(shed.is_ingestion_disabled());
    shed.set_shed(IngestSignal::Logs, Some(15));
    assert_eq!(shed.shed_retry_after(IngestSignal::Logs), Some(15));
    shed.set_shed(IngestSignal::Logs, None);
    assert_eq!(shed.shed_retry_after(IngestSignal::Logs), None);
    shed.set_writer_limits(1, 100);
    let g = shed.try_acquire_writer(50);
    assert!(g.is_some());
    assert!(shed.try_acquire_writer(10).is_none());
    drop(g);
    assert!(shed.try_acquire_writer(10).is_some());
    // The byte cap holds the posts together; one larger than it is let in alone.
    shed.set_writer_limits(10, 100);
    let large = shed.try_acquire_writer(500);
    assert!(large.is_some());
    assert!(shed.try_acquire_writer(1).is_none());
    drop(large);
    let first = shed.try_acquire_writer(60);
    assert!(shed.try_acquire_writer(60).is_none());
    assert!(shed.try_acquire_writer(40).is_some());
    drop(first);

    // MemoryJobEnqueuer idempotency + failure toggle; only the ingest
    // queues are its backlog.
    let mut job = EnqueueJob::new("MonitorIngest", json!({"x": 1}));
    job.idempotency_key = Some("idem-1".to_string());
    assert_eq!(jobs.enqueue(&job).await?, Some(1));
    assert_eq!(jobs.enqueue(&job).await?, None);
    assert_eq!(
        jobs.enqueue(&EnqueueJob::new("Worker", json!({}))).await?,
        Some(2)
    );
    assert_eq!(jobs.backlog_size().await?, 1);
    assert_eq!(jobs.snapshot().len(), 2);
    jobs.set_fail_enqueue(true);
    assert!(jobs
        .enqueue(&EnqueueJob::new("q1", json!({})))
        .await
        .is_err());
    jobs.clear();
    assert_eq!(jobs.backlog_size().await?, 0);

    // MemoryIngestBuffer + write_ch_rows + backpressure
    write_ch_rows(buffer.as_ref(), "LogItemV3", &[]).await?;
    write_ch_rows(buffer.as_ref(), "LogItemV3", &[json!({"body": "hi"})]).await?;
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);
    assert_eq!(buffer.read_pending().await?.len(), 1);
    assert!(buffer.buffered_bytes() > 0);
    buffer.set_backpressure(Some(503));
    assert!(matches!(
        buffer
            .append(&WalRecord {
                table: "LogItemV3".to_string(),
                payload: b"{}".to_vec(),
            })
            .await,
        Err(ClickHouseError::Backpressure {
            status_code: 503,
            ..
        })
    ));
    buffer.clear();
    assert_eq!(buffer.buffered_bytes(), 0);

    // Extra coverage: wire helpers, PgJobEnqueuer, non-matching table & bad JSON lines
    assert!(inflate_bounded(b"not-valid-zlib", 1024).is_err());

    // Protobuf tag overflow > u32 & length checked_add overflow
    assert!(ProtoReader::new(&[0x80, 0x80, 0x80, 0x80, 0x10])
        .read_tag()
        .is_err());

    let big_len_bytes = [
        0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01,
    ];
    let mut blr = ProtoReader::new(&big_len_bytes);
    let _ = blr.read_tag()?;
    assert!(blr.read_bytes().is_err());

    // Multipart edge cases: missing/empty boundary, non-UTF-8 part headers, empty filename, extra param
    assert!(extract_multipart_boundary("multipart/form-data; foo=bar").is_none());
    assert!(extract_multipart_boundary("multipart/form-data; boundary=\"\"").is_none());
    let bad_utf8_mp =
        b"--b1\r\nContent-Disposition: form-data; name=\"a\"; \xff\xfe\r\n\r\nval\r\n--b1--\r\n";
    let parsed = parse_multipart_form("multipart/form-data; boundary=b1", bad_utf8_mp, 4)?;
    assert_eq!(parsed.field("a"), Some("val"));
    let edge_mp = b"--b2\r\nContent-Disposition: form-data; name=\"f\"; filename=\"\"; extra=\"x\"\r\nX-Custom: 1\r\n\r\nhello\r\n--b2--\r\n";
    let parsed_edge = parse_multipart_form("multipart/form-data; boundary=b2", edge_mp, 4)?;
    assert_eq!(parsed_edge.files.len(), 1);
    assert_eq!(parsed_edge.files[0].bytes, b"hello");

    // Auth header edge cases: empty bearer, wrong scheme for basic, empty splunk
    let mut edge_hdrs = HeaderMap::new();
    edge_hdrs.insert("authorization", HeaderValue::from_static("Bearer   "));
    assert!(extract_bearer_token(&edge_hdrs).is_none());
    assert!(extract_basic_credentials(&edge_hdrs).is_none());
    edge_hdrs.insert("authorization", HeaderValue::from_static("Splunk   "));
    assert!(extract_splunk_token(&edge_hdrs).is_none());

    // map_wire_codec_error + decode_body_http + write_rows_http
    assert_eq!(
        map_wire_codec_error(WireCodecError::TooLarge { max_bytes: 10 }).status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        map_wire_codec_error(WireCodecError::UnsupportedEncoding("zstd".to_string())).status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        map_wire_codec_error(WireCodecError::InvalidMultipart("bad".to_string())).status(),
        StatusCode::BAD_REQUEST
    );
    let mut enc_hdrs = HeaderMap::new();
    enc_hdrs.insert("content-encoding", HeaderValue::from_static("br"));
    assert!(decode_body_http(&enc_hdrs, b"abc", 1024, 1024, false)
        .await
        .is_err());
    buffer.set_backpressure(Some(503));
    assert!(
        write_rows_http(buffer.as_ref(), "LogItemV3", &[json!({"a": 1})])
            .await
            .is_err()
    );
    buffer.set_backpressure(None);
    // Append invalid JSON line + another table so MemoryIngestBuffer::rows_for_table filters both
    buffer
        .append(&WalRecord {
            table: "OtherTable".to_string(),
            payload: b"{\"a\":1}\n".to_vec(),
        })
        .await?;
    buffer
        .append(&WalRecord {
            table: "LogItemV3".to_string(),
            payload: b"not-json\n{\"ok\":true}\n".to_vec(),
        })
        .await?;
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);

    // authenticate_http & check_signal_shed_429
    let empty_hdrs = HeaderMap::new();
    assert!(authenticate_http(
        store.as_ref(),
        &empty_hdrs,
        Some("srv-secret"),
        TelemetryIngestSurface::Fluent
    )
    .await
    .is_ok());
    let refused = authenticate_http(
        store.as_ref(),
        &empty_hdrs,
        None,
        TelemetryIngestSurface::Fluent,
    )
    .await
    .err()
    .ok_or("a request with no key was let in")?;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let body = axum::body::to_bytes(refused.into_body(), 1 << 16).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({ "message": MISSING_INGESTION_TOKEN_MESSAGE })
    );
    shed.set_shed(IngestSignal::Metrics, Some(7));
    assert!(check_signal_shed_429(&shed, IngestSignal::Metrics).is_err());
    shed.set_shed(IngestSignal::Metrics, None);
    assert!(check_signal_shed_429(&shed, IngestSignal::Metrics).is_ok());

    // PgJobEnqueuer wrapper (lazy pool exercises constructor, backlog_size, and JobError -> JobEnqueueError)
    let lazy_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(20))
        .connect_lazy("postgres://user:pass@127.0.0.1:1/test")?;
    let pg_enq = PgJobEnqueuer::new(lazy_pool);
    assert!(pg_enq.backlog_size().await.is_err());
    assert!(pg_enq
        .enqueue(&EnqueueJob::new("q-test", json!({"k": "v"})))
        .await
        .is_err());

    Ok(())
}

#[test]
fn an_empty_multipart_part_is_refused_not_a_panic() -> TestResult {
    // A part with no headers at all: busboy (Node's parser, under multer)
    // refuses the body. This parser once sliced it backwards and panicked.
    let ct = "multipart/form-data; boundary=b";
    for body in [&b"--b\r\n--b--"[..], b"--b\n--b--"] {
        match parse_multipart_form(ct, body, 1) {
            Err(WireCodecError::InvalidMultipart(msg)) => {
                assert_eq!(msg, "part missing header separator");
            }
            other => return Err(format!("expected a refusal, got {other:?}").into()),
        }
    }
    Ok(())
}

#[test]
fn a_boundary_inside_a_line_is_part_of_the_content() -> TestResult {
    // RFC 2046: a boundary follows a line break. busboy reads "--b" in the
    // middle of a line as content; so does this parser, with CRLF and LF.
    let ct = "multipart/form-data; boundary=b";
    let crlf = "--b\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nx--b y\r\n--b--\r\n";
    let parsed = parse_multipart_form(ct, crlf.as_bytes(), 1)?;
    assert_eq!(parsed.field("a"), Some("x--b y"));
    let lf = "--b\nContent-Disposition: form-data; name=\"a\"\n\nx--b\n--b--";
    let parsed = parse_multipart_form(ct, lf.as_bytes(), 1)?;
    assert_eq!(parsed.field("a"), Some("x--b"));
    // With no boundary after a line break, the body has no closing boundary.
    match parse_multipart_form(
        ct,
        b"--b\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nx--b--",
        1,
    ) {
        Err(WireCodecError::InvalidMultipart(msg)) => assert_eq!(msg, "closing boundary not found"),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

#[test]
fn a_form_is_read_in_a_time_that_grows_with_its_length() -> TestResult {
    let long = "-".repeat(64 * 1024);
    let ct = format!("multipart/form-data; boundary={long}b");
    let started = Instant::now();
    let one_line = long.repeat(512);
    let lines = format!("{long}\n").repeat(512);
    for content in [&one_line, &lines] {
        let form = format!(
            "--{long}b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"f\"\r\n\r\n{content}\r\n--{long}b--\r\n"
        );
        let parsed = parse_multipart_form(&ct, form.as_bytes(), 1)?;
        assert!(parsed.files[0].bytes == content.as_bytes());
        match parse_multipart_form(&ct, content.as_bytes(), 1) {
            Err(WireCodecError::InvalidMultipart(msg)) => {
                assert_eq!(msg, "opening boundary not found");
            }
            _ => return Err("it was read".into()),
        }
    }
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

#[test]
fn multipart_headers_are_read_leniently_and_a_body_that_stops_is_refused() -> TestResult {
    let ct = "multipart/form-data; boundary=b";
    // A header line without a colon and a disposition parameter without "="
    // are passed over; the part's name is still read.
    let body = concat!(
        "--b\r\n",
        "X-Junk\r\n",
        "Content-Disposition: form-data; flag; name=\"a\"\r\n\r\n",
        "v\r\n",
        "--b--\r\n"
    );
    let parsed = parse_multipart_form(ct, body.as_bytes(), 1)?;
    assert_eq!(parsed.fields, vec![("a".to_string(), "v".to_string())]);

    // The body ends straight after a boundary line: no closing boundary.
    for body in [&b"--b\r\n"[..], b"--b\n"] {
        match parse_multipart_form(ct, body, 1) {
            Err(WireCodecError::InvalidMultipart(msg)) => {
                assert_eq!(msg, "closing boundary not found");
            }
            other => return Err(format!("expected a refusal, got {other:?}").into()),
        }
    }
    Ok(())
}

/// #20733: a `;` or a quote in a name in quotes is part of it.
#[test]
fn a_name_in_quotes_is_read_whole() -> TestResult {
    let ct = r#"multipart/form-data; charset=utf-8; Boundary = "b""#;
    for (parameters, name, file_name) in [
        (
            r#"name="files"; filename="page;1.js.map""#,
            "files",
            "page;1.js.map",
        ),
        (
            r#"filename="a \"b\"; name=c.map" ; NAME="files""#,
            "files",
            r#"a "b"; name=c.map"#,
        ),
        (
            r#"name="a;b=c"; filename="C:\\maps\\a.map""#,
            "a;b=c",
            r"C:\maps\a.map",
        ),
        (
            r#"name="files"; filename="C:\maps\a.map""#,
            "files",
            r"C:\maps\a.map",
        ),
        (
            "name=files; filename=page 1.js.map; size=7",
            "files",
            "page 1.js.map",
        ),
        (r#"name="files"; filename="cut off"#, "files", "cut off"),
    ] {
        let body =
            format!("--b\r\nContent-Disposition: form-data; {parameters}\r\n\r\n{{}}\r\n--b--\r\n");
        let parsed = parse_multipart_form(ct, body.as_bytes(), 1)?;
        let file = parsed.files.first().ok_or(parameters)?;
        assert_eq!(
            (file.field_name.as_str(), file.file_name.as_str()),
            (name, file_name),
            "{parameters}"
        );
    }
    Ok(())
}

/// #20733: a form holds at most 200 text fields of at most 25 MB each.
#[tokio::test]
async fn a_form_with_too_much_text_is_told_how_much_it_may_hold() -> TestResult {
    let ct = "multipart/form-data; boundary=b";
    let form = |fields: usize, length: usize| {
        let value = "v".repeat(length);
        let field = format!("--b\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n{value}\r\n");
        field.repeat(fields) + "--b--\r\n"
    };
    let most = 25 * 1024 * 1024;
    for (fields, length) in [(200, 1), (1, most)] {
        let parsed = parse_multipart_form(ct, form(fields, length).as_bytes(), 0)?;
        assert_eq!(parsed.fields.len(), fields);
    }
    for (fields, length) in [(201, 1), (1, most + 1)] {
        let refusal = parse_multipart_form(ct, form(fields, length).as_bytes(), 0)
            .err()
            .ok_or("it was taken")?;
        let answer = map_wire_codec_error(refusal);
        assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let said = axum::body::to_bytes(answer.into_body(), 1 << 16).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&said)?,
            json!({ "error": "A form can hold at most 200 text fields of at most 25 MB each." })
        );
    }
    Ok(())
}

#[test]
fn signatures_tokens_and_retry_after_read_as_their_senders_write_them() -> TestResult {
    // HMAC-SHA1 and HMAC-SHA256 of RFC 2202 / RFC 4231 test case 2.
    let sha1 = hmac_sha1_hex(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(sha1, "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79");
    let sha256 = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(
        sha256,
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // Any key length, the empty key included.
    assert_eq!(hmac_sha1_hex(b"", b"").len(), 40);
    assert_eq!(hmac_sha256_hex(&[7u8; 200], b"x").len(), 64);

    let msg = b"what do ya want for nothing?";
    assert!(verify_hmac_sha1_hex(
        b"Jefe",
        msg,
        &format!(" {} ", sha1.to_uppercase())
    ));
    assert!(!verify_hmac_sha1_hex(b"Jefe", msg, &sha1[..20]));
    assert!(!verify_hmac_sha1_hex(b"Jefe", msg, ""));
    assert!(verify_hmac_sha256_hex(
        b"Jefe",
        msg,
        &format!("SHA256={sha256}")
    ));
    assert!(!verify_hmac_sha256_hex(
        b"Jefe",
        msg,
        &format!("sha256={}", &sha256[..62])
    ));
    assert!(!verify_hmac_sha256_hex(
        b"Jefe",
        b"what do ya want for something?",
        &sha256
    ));

    // Authorization schemes are matched without regard to case; the token
    // is what follows the scheme, trimmed.
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        HeaderValue::from_static("bEaReR    tok-1  "),
    );
    assert_eq!(extract_bearer_token(&headers).as_deref(), Some("tok-1"));
    assert_eq!(extract_splunk_token(&headers), None);
    headers.insert("authorization", HeaderValue::from_static("SPLUNK tok-2"));
    assert_eq!(extract_splunk_token(&headers).as_deref(), Some("tok-2"));
    assert_eq!(extract_bearer_token(&headers), None);
    for bare in ["Bearer", "Bearer   ", "Splunk", "Bear"] {
        headers.insert("authorization", HeaderValue::from_str(bare)?);
        assert_eq!(extract_bearer_token(&headers), None, "{bare:?}");
        assert_eq!(extract_splunk_token(&headers), None, "{bare:?}");
    }
    assert_eq!(extract_bearer_token(&HeaderMap::new()), None);

    // Retry-After is whole seconds, never 0.
    for (seconds, header) in [(0u64, "1"), (1, "1"), (30, "30")] {
        let resp = json_error_with_retry_after(StatusCode::TOO_MANY_REQUESTS, "busy", seconds);
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
            Some(header)
        );
    }
    Ok(())
}

#[tokio::test]
async fn rows_are_written_one_compact_json_object_a_line() -> TestResult {
    let buffer = MemoryIngestBuffer::new();
    let rows = [
        json!({"projectId": "p", "body": "line \"quoted\"\nnext", "n": 1.5}),
        json!({"projectId": "p", "attributes": {"k": ["a", null]}}),
    ];
    write_ch_rows(&buffer, "LogItemV3", &rows).await?;
    let pending = buffer.read_pending().await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].table, "LogItemV3");
    let expected = format!(
        "{}\n{}\n",
        serde_json::to_string(&rows[0])?,
        serde_json::to_string(&rows[1])?
    );
    assert_eq!(String::from_utf8(pending[0].payload.clone())?, expected);
    assert_eq!(buffer.rows_for_table("LogItemV3"), rows.to_vec());
    Ok(())
}

#[tokio::test]
async fn the_memory_buffer_reads_back_only_the_json_rows_of_a_table() -> TestResult {
    let buffer = MemoryIngestBuffer::new();
    for payload in [
        vec![0xff, 0xfe, b'\n'],
        b"{\"a\":1}\n\n  \n{\"a\":2}".to_vec(),
    ] {
        buffer
            .append(&WalRecord {
                table: "LogItemV3".to_string(),
                payload,
            })
            .await?;
    }
    assert_eq!(
        buffer.rows_for_table("LogItemV3"),
        vec![json!({"a": 1}), json!({"a": 2})]
    );
    assert!(buffer.rows_for_table("SpanItemV3").is_empty());
    Ok(())
}

#[tokio::test]
async fn browser_and_mobile_keys_are_held_to_where_node_lets_them_write() -> TestResult {
    let (_state, store, _buffer, _jobs, _oidc) = TelemetryState::in_memory();
    let mut browser = TelemetryKeyPolicy::browser("k-br", "proj-1", "br-secret");
    browser.allowed_origins = vec![
        "https://shop.example".to_string(),
        "https://*.shop.example".to_string(),
    ];
    store.upsert_key(browser);
    let mut open = TelemetryKeyPolicy::browser("k-open", "proj-1", "open-secret");
    open.allowed_origins = vec!["*".to_string()];
    store.upsert_key(open);
    store.upsert_key(TelemetryKeyPolicy::browser(
        "k-none",
        "proj-1",
        "none-secret",
    ));
    let mut mobile = TelemetryKeyPolicy::server("k-mob", "proj-1", "mob-secret");
    mobile.key_type = KeyType::Mobile;
    store.upsert_key(mobile);

    let refusal =
        |token: &'static str, surface: TelemetryIngestSurface, origin: Option<&'static str>| {
            let store = store.clone();
            async move {
                let mut headers = HeaderMap::new();
                if let Some(origin) = origin {
                    headers.insert("origin", HeaderValue::from_static(origin));
                }
                authenticate_telemetry_token(store.as_ref(), &headers, Some(token), surface)
                    .await
                    .err()
                    .map(|r| (r.status.as_u16(), r.message))
            }
        };

    // A browser key: from a page its allow list names, and only there.
    for origin in ["https://shop.example", "https://eu.shop.example"] {
        assert_eq!(
            refusal("br-secret", TelemetryIngestSurface::Sentry, Some(origin)).await,
            None
        );
    }
    assert_eq!(
        refusal("br-secret", TelemetryIngestSurface::OtelLogs, None).await,
        Some((422, "This request did not send an Origin header, so it cannot be checked against the allowed origins of this browser ingestion key. Use a mobile ingestion key in a mobile app, and a server ingestion key on a server.".to_string()))
    );
    assert_eq!(
        refusal(
            "br-secret",
            TelemetryIngestSurface::Sentry,
            Some("https://evil.example")
        )
        .await,
        Some((
            422,
            "Origin https://evil.example is not allowed for this browser ingestion key."
                .to_string()
        ))
    );
    // No allow list, or a bare "*", admits no page.
    for token in ["none-secret", "open-secret"] {
        assert_eq!(
            refusal(
                token,
                TelemetryIngestSurface::Sentry,
                Some("https://shop.example")
            )
            .await
            .map(|(status, _)| status),
            Some(422)
        );
    }
    assert_eq!(
        refusal("br-secret", TelemetryIngestSurface::Datadog, Some("https://shop.example")).await,
        Some((422, "A browser ingestion key cannot be used for Datadog intake. Use a server ingestion key.".to_string()))
    );

    // A mobile key: its app's OTLP and session replays, never Sentry, never
    // from a page.
    assert_eq!(
        refusal("mob-secret", TelemetryIngestSurface::OtelMetrics, None).await,
        None
    );
    assert_eq!(
        refusal("mob-secret", TelemetryIngestSurface::Sentry, None).await,
        Some((422, "A mobile ingestion key cannot be used for Sentry ingest: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here.".to_string()))
    );
    assert_eq!(
        refusal("mob-secret", TelemetryIngestSurface::OtelMetrics, Some("https://shop.example")).await,
        Some((422, "A mobile ingestion key cannot be used from a web page: this request sent an Origin header, which only a browser sends. Use a browser ingestion key in a web page.".to_string()))
    );
    Ok(())
}

#[test]
fn keys_and_the_key_store_print_no_secret() {
    let store = ou_ingest::auth::InMemoryTelemetryKeyStore::new();
    let mut key =
        TelemetryKeyPolicy::server("k-1", "proj-1", concat!("ingest", "-secret-", "value"));
    key.vercel_webhook_secret = Some(concat!("vercel", "-secret-", "value").to_string());
    let printed_key = format!("{key:?}");
    store.upsert_key(key);
    store.set_cluster_key(concat!("cluster", "-secret-", "value"));
    let printed_store = format!("{store:?}");
    for printed in [&printed_key, &printed_store] {
        assert!(!printed.contains("-secret-"), "{printed}");
    }
    assert!(printed_key.contains("[redacted]"), "{printed_key}");
    assert!(printed_store.contains("keys: 1"), "{printed_store}");
    let unsigned = TelemetryKeyPolicy::server("k-2", "proj-1", "x");
    assert!(format!("{unsigned:?}").contains("vercel_webhook_secret: None"));
}
