//! Edges of the guards, limiters and middlewares the broad suite in
//! `security_suite.rs` does not reach.

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request, StatusCode, Uri};
use axum::middleware::from_fn;
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use ou_security::*;
use sha2::{Digest as _, Sha256};
use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn gzip(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(input)?;
    encoder.finish()
}

/// The first half of `input` and the second, each as a gzip stream of its own.
fn in_two_streams(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let (first, second) = input.split_at(input.len() / 2);
    Ok([gzip(first)?, gzip(second)?].concat())
}

fn deflate(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(input)?;
    encoder.finish()
}

fn limit(bytes: usize) -> RequestBodyLimit {
    RequestBodyLimit {
        bytes,
        ..RequestBodyLimit::ordinary()
    }
}

#[test]
fn an_unparseable_entry_holds_its_place_in_x_forwarded_for() -> TestResult {
    let mut headers = HeaderMap::new();
    headers.append("x-forwarded-for", HeaderValue::from_bytes(b"\xff")?);
    headers.append("x-forwarded-for", HeaderValue::from_static("203.0.113.5"));
    assert_eq!(
        resolve_client_ip(&headers, None, 1).as_deref(),
        Some("203.0.113.5")
    );
    // The entry the second proxy wrote cannot be read, so there is no client.
    assert_eq!(resolve_client_ip(&headers, None, 2), None);
    Ok(())
}

#[test]
fn a_single_zero_group_is_written_out_not_compressed() {
    // RFC 5952 4.2.2: "::" never stands for one 16-bit 0 field.
    assert_eq!(
        canonicalize_ip("2001:DB8:0:1:1:1:1:1"),
        "2001:db8:0:1:1:1:1:1"
    );
    assert_eq!(canonicalize_ip("2001:db8:0:0:1:0:0:1"), "2001:db8::1:0:0:1");
}

#[test]
fn a_presented_key_that_is_not_url_encoded_text_is_not_a_shipped_one() {
    assert!(!ClusterKeyAuthorization::is_shipped_presented_key("%FF%FE"));
    assert!(ClusterKeyAuthorization::is_shipped_presented_key(
        "%73ecret"
    ));
    assert!(ClusterKeyAuthorization::is_shipped_presented_key("secret"));
}

/// `hmac_sha256` as RFC 2104 defines it, for tokens signed by hand.
fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let inner = Sha256::new()
        .chain_update(block.map(|b| b ^ 0x36))
        .chain_update(data)
        .finalize();
    Sha256::new()
        .chain_update(block.map(|b| b ^ 0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

#[test]
fn a_delegation_token_of_another_version_is_refused() -> TestResult {
    let now_ms: i64 = 1_800_000_000_000;
    let token_for = |version: u8| {
        let payload = serde_json::json!({
            "v": version,
            "c": {
                "u": "550e8400-e29b-41d4-a716-446655440000",
                "e": "someone@example.com",
                "n": "Someone",
                "p": "6ba7b810-9dad-11d1-80b4-00c04fd430c8",
                "g": "6ba7b811-9dad-11d1-80b4-00c04fd430c8",
                "ci": "client-1",
                "cn": "Client",
                "w": true
            },
            "i": now_ms,
            "x": now_ms + 60_000
        });
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload.to_string());
        let key = ou_crypto::derive_purpose_key("signing-key", MCP_DELEGATION_KEY_LABEL);
        let signature = hmac_sha256(&key, format!("v1.{payload_b64}").as_bytes());
        format!("v1.{payload_b64}.{}", URL_SAFE_NO_PAD.encode(signature))
    };
    let claims = verify_mcp_delegation_token(&token_for(1), "signing-key", now_ms)
        .ok_or("a version 1 token signed by hand did not verify")?;
    assert!(claims.can_write);
    assert_eq!(
        verify_mcp_delegation_token(&token_for(2), "signing-key", now_ms),
        None
    );
    Ok(())
}

#[tokio::test]
async fn an_inflated_body_reaches_the_route_with_its_own_length() -> TestResult {
    let guard = GzipRequestBody::new(limit(1024));
    let app = Router::new()
        .route(
            "/ingest",
            post(|headers: HeaderMap, body: Bytes| async move {
                let length = headers
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("none")
                    .to_string();
                let encoding = headers.contains_key(header::CONTENT_ENCODING);
                format!("{length} {encoding} {}", String::from_utf8_lossy(&body))
            }),
        )
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    let json = b"{\"ok\":true}";
    for packed in [gzip(json)?, in_two_streams(json)?] {
        let request = Request::post("/ingest")
            .header(header::CONTENT_ENCODING, "gzip")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(packed))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_eq!(&body[..], b"11 false {\"ok\":true}");
    }
    Ok(())
}

/// What `app` answers, over a real connection, a request whose body comes in chunks with no
/// length - `sent` of it, and never the chunk that ends it: an answer that comes was given with
/// the rest of the body unread. `None` when none came, the server still waiting for more of it.
async fn answer_with_the_rest_unsent(
    app: Router,
    head: &str,
    sent: &[u8],
) -> Result<Option<(u16, String)>, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let (mut reading, mut writing) = TcpStream::connect(address).await?.into_split();
    let mut request = head.as_bytes().to_vec();
    for chunk in sent.chunks(16 * 1024) {
        request.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        request.extend_from_slice(chunk);
        request.extend_from_slice(b"\r\n");
    }
    // Written beside the read, and held open after: the body never ends.
    let writer = tokio::spawn(async move {
        let _ = writing.write_all(&request).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(writing);
    });
    let mut answer: Vec<u8> = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        let mut buffer = [0u8; 8192];
        while complete_answer_length(&answer).is_none_or(|length| answer.len() < length) {
            match reading.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => answer.extend_from_slice(&buffer[..read]),
            }
        }
    })
    .await;
    writer.abort();
    server.abort();
    let text = String::from_utf8_lossy(&answer).into_owned();
    let Some(status) = text
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
    else {
        return Ok(None);
    };
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    Ok(Some((status, body)))
}

/// What a body takes once it is read is known while it still is as it was sent, so that a request
/// can wait for that much memory.
#[tokio::test]
async fn what_a_body_takes_is_known_before_it_is_unpacked() -> TestResult {
    let guard = GzipRequestBody::new(RequestBodyLimit {
        bytes: 1024,
        values: 10,
        objects_arrays_and_strings: 10,
    });
    let request = |packing: &'static str, body: &[u8]| {
        Request::post("/")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_ENCODING, packing)
            .body(Body::from(body.to_vec()))
    };
    // Four objects, lists and texts, and a number.
    let json = br#"["a",{"b":1}]"#;
    let takes = 4 * 256 + 64 + 2 * json.len();
    let the_most = 10 * 256 + 2 * 1024;
    for (packing, sent, expected) in [
        ("", json.to_vec(), takes),
        ("identity", json.to_vec(), takes),
        ("gzip", gzip(json)?, takes),
        ("gzip", in_two_streams(json)?, takes),
        ("deflate", deflate(json)?, takes),
        // Its route may unpack it.
        ("br", b"packed".to_vec(), the_most),
        ("br", Vec::new(), 0),
        ("gzip", Vec::new(), 0),
        // It says that it is JSON: each word counts as a value.
        ("", b"a text".to_vec(), 2 * 64 + 2 * 6),
    ] {
        let received = guard.receive(request(packing, &sent)?).await;
        let (received, memory) = received.map_err(|refused| refused.status().to_string())?;
        assert_eq!(memory, expected, "{packing}");
        assert_eq!(received.headers()[header::CONTENT_ENCODING], packing);
        assert_eq!(to_bytes(received.into_body(), 1024).await?, sent);
    }
    for (packing, sent, expected) in [
        ("", arrays(10).into_bytes(), 413),
        ("gzip", gzip(arrays(10).as_bytes())?, 413),
        ("gzip", in_two_streams(arrays(10).as_bytes())?, 413),
        ("gzip", gzip(&[b' '; 1025])?, 413),
        ("gzip", in_two_streams(&[b' '; 1025])?, 413),
        ("", vec![b' '; 1025], 413),
        ("gzip", json.to_vec(), 400),
        ("deflate", json.to_vec(), 400),
    ] {
        let refused = guard.receive(request(packing, &sent)?).await;
        let status = refused.err().map(|refused| refused.status().as_u16());
        assert_eq!(status, Some(expected), "{packing}");
    }
    Ok(())
}

/// How long an answer is - its head and the body its Content-Length gives - once its head is in.
fn complete_answer_length(answer: &[u8]) -> Option<usize> {
    let head_end = answer.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&answer[..head_end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    Some(head_end + length)
}

/// A body sent with no length is read no further than its route's limit, as Node's body parsers
/// read every body before routing: Slack's signature check, which reads whatever body it is
/// handed, stops at the ordinary route's 1 MiB, and the request is refused as too large while
/// the rest of the body has not even been sent - it is not read on to the 50 MiB the check
/// itself would take before it looks at the signature.
#[tokio::test]
async fn a_body_sent_with_no_length_is_read_no_further_than_its_routes_limit() -> TestResult {
    let guard = GzipRequestBody::new(RequestBodyLimit::ordinary());
    let slack = Arc::new(SlackAuthorization::new(
        Some("slack-signing-secret".to_string()),
        Arc::new(InMemoryRateLimitStore::new()),
    ));
    let app = Router::new()
        .route("/api/slack/events", post(|| async { StatusCode::OK }))
        .layer(from_fn(move |req, next| {
            Arc::clone(&slack).authorize_request(req, next)
        }))
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let head = format!(
        "POST /api/slack/events HTTP/1.1\r\nHost: oneuptime.test\r\nTransfer-Encoding: chunked\r\nx-slack-request-timestamp: {now}\r\nx-slack-signature: v0={}\r\n\r\n",
        "0".repeat(64)
    );
    let sent = vec![b'x'; DEFAULT_REQUEST_BODY_BYTES + 16 * 1024];

    let (status, body) = answer_with_the_rest_unsent(app, &head, &sent)
        .await?
        .ok_or("the server waited for more of the body than its route takes")?;

    assert_eq!(status, 413, "{body}");
    Ok(())
}

/// A JSON array of `inner` empty arrays: `inner + 1` JSON values, every one an array.
fn arrays(inner: usize) -> String {
    format!("[{}]", vec!["[]"; inner].join(","))
}

/// A JSON body that is not compressed is counted before its route reads it, as Node's JSON
/// parser counted every body it read before routing: one holding more values than the route
/// reads is refused with 413 in Node's words and the route never runs; one within the count
/// reaches the route as it was sent. A body that is not JSON is held to the route's bytes
/// alone, as Node's JSON parser never read it.
#[tokio::test]
async fn an_uncompressed_json_body_is_counted_before_its_route_reads_it() -> TestResult {
    let guard = GzipRequestBody::new(RequestBodyLimit {
        bytes: 64 * 1024,
        values: 1_000,
        objects_arrays_and_strings: 1_000,
    });
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    let app = Router::new()
        .route(
            "/api/monitor",
            post(move |body: Bytes| {
                let counted = Arc::clone(&counted);
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    body
                }
            }),
        )
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    let send = |content_type: &'static str, body: String| {
        app.clone().oneshot(
            Request::post("/api/monitor")
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .unwrap_or_default(),
        )
    };

    // A thousand values, the most the route reads: read, and handed on as sent.
    let within = send("application/json", arrays(999)).await?;
    assert_eq!(within.status(), StatusCode::OK);
    assert_eq!(to_bytes(within.into_body(), 64 * 1024).await?, arrays(999));
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    // One more, and the route never sees it.
    for content_type in [
        "application/json",
        "application/json; charset=utf-8",
        "application/scim+json",
    ] {
        let refused = send(content_type, arrays(1_000)).await?;
        assert_eq!(
            refused.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "{content_type}"
        );
        assert_eq!(
            refused.headers().get(header::CONNECTION),
            Some(&HeaderValue::from_static("close"))
        );
        let answer: serde_json::Value =
            serde_json::from_slice(&to_bytes(refused.into_body(), 64 * 1024).await?)?;
        assert_eq!(
            answer["error"],
            "The request body holds more than 1,000 JSON values (objects, arrays, strings and numbers), the most OneUptime reads in one request to this address, so this did not finish. Send less in each request."
        );
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    // Past the route's bytes, refused for its size, unread by the route.
    let too_large = send(
        "application/json",
        format!("[\"{}\"]", "x".repeat(64 * 1024)),
    )
    .await?;
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    // Text is not counted: the route reads it.
    let text = send(
        "text/plain",
        "[12:00:01] 3 of 4 nodes answered\n".repeat(1_000),
    )
    .await?;
    assert_eq!(text.status(), StatusCode::OK);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    Ok(())
}

/// The values of a body are counted whatever kind its request names, or if it names none.
#[tokio::test]
async fn json_that_names_another_kind_is_counted_before_its_route_reads_it() -> TestResult {
    let guard = GzipRequestBody::new(RequestBodyLimit {
        bytes: 64 * 1024,
        values: 1_000,
        objects_arrays_and_strings: 1_000,
    });
    let app = Router::new()
        .route("/api/monitor", post(|body: Bytes| async move { body }))
        .layer(from_fn(move |req, next| guard.handle(req, next)));
    let numbers = format!("{{\"a\": [{}]}}", vec!["-1"; 1_000].join(", "));
    let marked = format!("\u{feff}\u{a0}\n{}", arrays(1_000));
    let within = arrays(999);
    let log = "[12:00:01] 3 of 4 nodes answered\n".repeat(1_000);
    let form = "a[]=1&".repeat(1_000);
    let read = StatusCode::OK;
    let refused = StatusCode::PAYLOAD_TOO_LARGE;

    for content_type in [
        None,
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
        Some("application/octet-stream"),
    ] {
        for (body, expected) in [
            (&arrays(1_000), refused),
            (&numbers, refused),
            (&marked, refused),
            (&within, read),
            (&log, read),
            (&form, read),
        ] {
            for is_gzip in [false, true] {
                let mut request = Request::post("/api/monitor");
                if let Some(content_type) = content_type {
                    request = request.header(header::CONTENT_TYPE, content_type);
                }
                let sent = if is_gzip {
                    request = request.header(header::CONTENT_ENCODING, "gzip");
                    gzip(body.as_bytes())?
                } else {
                    body.clone().into_bytes()
                };
                let answer = app.clone().oneshot(request.body(Body::from(sent))?).await?;
                let start: String = body.chars().take(20).collect();
                let named = format!("{content_type:?} gzip={is_gzip} {start}");
                assert_eq!(answer.status(), expected, "{named}");
                if expected == read {
                    let as_read = to_bytes(answer.into_body(), 64 * 1024).await?;
                    assert_eq!(as_read, body.as_bytes(), "{named}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn an_origin_on_a_custom_domain_is_compared_by_its_host() {
    let with_origin = |origin: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert("origin", HeaderValue::from_static(origin));
        headers
    };
    let host = Some("status.example.com");
    assert!(!SameOriginRequest::is_foreign_page_request_to_host(
        &with_origin("https://STATUS.example.com:8443"),
        host
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &with_origin("https://other.example.com"),
        host
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &with_origin("ftp://status.example.com"),
        host
    ));
    assert!(SameOriginRequest::is_foreign_page_request_to_host(
        &with_origin("https://status.example.com"),
        None
    ));
}

#[tokio::test]
async fn every_path_of_the_dual_tier_counter_under_one_scope_type() -> TestResult {
    let store = InMemoryRateLimitStore::new();
    let fixed = |key: &str, limit: u64| FixedCounterSpec {
        scope: "fixed",
        key: key.to_string(),
        limit,
    };
    let client = |limit: u64, network: Option<u64>| ClientCounterSpec {
        scope: "client",
        limit,
        ipv6_network_limit: network,
        key_prefix: "edge:rl:".to_string(),
        window_index: 7,
    };

    // IPv4: the fixed counter refuses first, and says it is the first refusal.
    let fixed_specs = [fixed("edge:fixed:7", 1)];
    let client_specs = [client(5, None)];
    assert_eq!(
        count_client_request(&store, "198.51.100.1", 60, &fixed_specs, &client_specs).await?,
        None
    );
    assert_eq!(
        count_client_request(&store, "198.51.100.1", 60, &fixed_specs, &client_specs).await?,
        Some(CounterRefusal {
            scope: "fixed",
            ipv6_network_64: None,
            is_first_refusal_in_window: true,
        })
    );
    assert_eq!(
        count_client_request(&store, "198.51.100.1", 60, &fixed_specs, &client_specs).await?,
        Some(CounterRefusal {
            scope: "fixed",
            ipv6_network_64: None,
            is_first_refusal_in_window: false,
        })
    );
    // With no fixed counter, the address counter refuses the third request.
    let per_address_of_two = [client(2, None)];
    for _ in 0..2 {
        assert_eq!(
            count_client_request(&store, "198.51.100.2", 60, &[], &per_address_of_two).await?,
            None
        );
    }
    assert_eq!(
        count_client_request(&store, "198.51.100.2", 60, &[], &per_address_of_two).await?,
        Some(CounterRefusal {
            scope: "client",
            ipv6_network_64: None,
            is_first_refusal_in_window: true,
        })
    );

    // IPv6: each address is within its limit; the /64 (default 10 x 1) refuses the 11th.
    let per_address = [client(1, None)];
    for host in 1..=10 {
        assert_eq!(
            count_client_request(
                &store,
                &format!("2001:db8:1:2::{host:x}"),
                60,
                &[],
                &per_address
            )
            .await?,
            None
        );
    }
    let network_refusal = Some(CounterRefusal {
        scope: "client",
        ipv6_network_64: Some("2001:db8:1:2::/64".to_string()),
        is_first_refusal_in_window: true,
    });
    assert_eq!(
        count_client_request(&store, "2001:db8:1:2::b", 60, &[], &per_address).await?,
        network_refusal
    );
    // From then on the /64 is refused before any address is counted.
    assert_eq!(
        count_client_request(&store, "2001:db8:1:2::c", 60, &[], &per_address).await?,
        Some(CounterRefusal {
            scope: "client",
            ipv6_network_64: Some("2001:db8:1:2::/64".to_string()),
            is_first_refusal_in_window: false,
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_distinct_set_whose_window_ended_starts_again() -> TestResult {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let store = InMemoryRateLimitStore::with_clock(clock.clone());
    let add = |value: &'static str| {
        store.check_and_add_distinct("edge:set", None, Some(value), 1, 10, 60)
    };
    assert_eq!(add("a").await?, DistinctRefusal::Allowed);
    assert_eq!(
        add("b").await?,
        DistinctRefusal::Address {
            first_in_window: true
        }
    );
    clock.advance_ms(61_000);
    assert_eq!(add("c").await?, DistinctRefusal::Allowed);
    Ok(())
}

/// A request whose body stops before its declared Content-Length arrives is refused 400 with
/// `Connection: close` and Node's cut-off message (`body_cut_off_response`).
#[tokio::test]
async fn a_cut_off_request_body_returns_400_with_connection_close() -> TestResult {
    let guard = GzipRequestBody::new(RequestBodyLimit::ordinary());
    let app = Router::new()
        .route("/ingest", post(|_body: Bytes| async { "ok" }))
        .layer(from_fn(move |req, next| guard.handle(req, next)));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });

    let (mut reading, mut writing) = TcpStream::connect(address).await?.into_split();
    writing
        .write_all(
            b"POST /ingest HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"partial\":",
        )
        .await?;
    writing.shutdown().await?;

    let mut response_bytes = Vec::new();
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        reading.read_to_end(&mut response_bytes),
    )
    .await;
    server.abort();

    let text = String::from_utf8_lossy(&response_bytes);
    assert!(
        text.starts_with("HTTP/1.1 400 "),
        "expected 400 cut-off response, got: {text}"
    );
    assert!(
        text.to_ascii_lowercase().contains("connection: close"),
        "expected Connection: close header, got: {text}"
    );
    assert!(
        text.contains("The request body did not arrive in full, so this did not finish."),
        "expected cut-off message, got: {text}"
    );
    Ok(())
}

/// What a person once answered a proxy's password prompt with is added to every later request by
/// their browser, whoever's page sends it. It is no credential that the request brings by itself,
/// as an API key and a session's token are.
#[test]
fn what_a_browser_signs_in_with_by_itself_is_no_credential_of_the_requests_own() -> TestResult {
    for (authorization, is_its_own) in [
        ("Bearer a.session.token", true),
        ("bearer a-key", true),
        ("ApiKey a-key", true),
        ("a-key", true),
        ("Basic dXNlcjpwYXNzd29yZA==", false),
        ("basic dXNlcjpwYXNzd29yZA==", false),
        ("Digest username=\"user\", realm=\"proxy\"", false),
        ("Negotiate YIIJvwYGKwYBBQUC", false),
        ("NTLM TlRMTVNTUAABAAAA", false),
        ("  ", false),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("user-token=a.session.token"),
        );
        assert!(SameOriginRequest::is_cookie_authenticated_browser_request(
            &headers
        ));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_str(authorization)?);
        assert_eq!(
            !SameOriginRequest::is_cookie_authenticated_browser_request(&headers),
            is_its_own,
            "{authorization}"
        );
        // A key beside it is the request's own all the same.
        headers.insert("apikey", HeaderValue::from_static("a-key"));
        assert!(
            SameOriginRequest::has_explicit_non_cookie_auth(&headers),
            "{authorization}"
        );
    }
    Ok(())
}

/// What is asked, the headers it arrives with, and whether it was sent for another site.
type Asked<'a> = (&'a str, &'a [(&'a str, &'a str)], bool);

/// A page of OneUptime works behind every proxy that people put in front of it, and a page of
/// another site never does with the cookies of whoever is signed in.
#[test]
fn a_page_of_another_site_is_told_from_our_own_behind_every_kind_of_proxy() -> TestResult {
    // The installation is set up with HOST=oneuptime.example.com.
    let cases: [Asked; 23] = [
        (
            "over HTTPS, straight or behind a proxy that keeps Host",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "https://oneuptime.example.com"),
                ("sec-fetch-site", "same-origin"),
                ("x-forwarded-proto", "https"),
            ],
            false,
        ),
        (
            "over HTTPS, behind a proxy that writes its own Host, as Nginx and Apache do by default",
            &[
                ("host", "localhost"),
                ("origin", "https://oneuptime.example.com"),
                ("sec-fetch-site", "same-origin"),
            ],
            false,
        ),
        (
            "over HTTPS, at another name than HOST, behind a proxy that writes the server's",
            &[
                ("host", "backend.internal:8080"),
                ("origin", "https://monitoring.example.org"),
                ("sec-fetch-site", "same-origin"),
            ],
            false,
        ),
        (
            "a form on a page that hides where it is, with Referrer-Policy: no-referrer",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "null"),
                ("sec-fetch-site", "same-origin"),
            ],
            false,
        ),
        (
            "what a person asked for, from a bookmark or an extension",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "chrome-extension://abcdefghijklmnop"),
                ("sec-fetch-site", "none"),
            ],
            false,
        ),
        (
            "over plain HTTP, where browsers send no Sec-Fetch-Site",
            &[
                ("host", "oneuptime.example.com:8080"),
                ("origin", "http://oneuptime.example.com:8080"),
            ],
            false,
        ),
        (
            "over plain HTTP, by the server's address",
            &[("host", "10.0.0.7"), ("origin", "http://10.0.0.7")],
            false,
        ),
        (
            "over plain HTTP, by its IPv6 address",
            &[
                ("host", "[2001:db8::7]:8080"),
                ("origin", "http://[2001:db8::7]:8080"),
            ],
            false,
        ),
        (
            "over plain HTTP, behind a proxy that writes its own Host",
            &[
                ("host", "localhost:8080"),
                ("origin", "http://oneuptime.example.com"),
            ],
            false,
        ),
        (
            "over plain HTTP, at a name HOST does not say, behind a proxy that writes its own Host",
            &[
                ("host", "127.0.0.1:8080"),
                ("origin", "http://monitoring.lan"),
            ],
            false,
        ),
        (
            "over plain HTTP, behind a proxy that writes the name of a container",
            &[("host", "ingress:7849"), ("origin", "http://monitoring.lan")],
            false,
        ),
        (
            "over plain HTTP, behind a proxy that hands the name on",
            &[
                ("host", "backend.internal"),
                ("x-forwarded-host", "monitoring.lan, ingress"),
                ("origin", "http://monitoring.lan"),
            ],
            false,
        ),
        (
            "over plain HTTP, at HOST, behind a proxy that writes the server's name",
            &[
                ("host", "backend.internal"),
                ("origin", "http://oneuptime.example.com"),
            ],
            false,
        ),
        (
            "not a browser",
            &[("host", "oneuptime.example.com")],
            false,
        ),
        (
            "a sibling site, as the browser says",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "https://status.example.com"),
                ("sec-fetch-site", "same-site"),
            ],
            true,
        ),
        (
            "any other site, as the browser says",
            &[
                ("host", "localhost"),
                ("origin", "https://attacker.test"),
                ("sec-fetch-site", "cross-site"),
            ],
            true,
        ),
        (
            "a sibling site, in a browser that does not say",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "https://status.example.com"),
            ],
            true,
        ),
        (
            "a sibling site, behind a proxy that hands the name on",
            &[
                ("host", "localhost"),
                ("x-forwarded-host", "oneuptime.example.com"),
                ("origin", "http://status.example.com"),
            ],
            true,
        ),
        (
            "a sandboxed frame, in a browser that does not say",
            &[("host", "oneuptime.example.com"), ("origin", "null")],
            true,
        ),
        (
            "our own page over plain HTTP, which somebody on the way may have written",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "http://oneuptime.example.com"),
                ("x-forwarded-proto", "https, http"),
            ],
            true,
        ),
        (
            "two headers, one of them ours",
            &[
                ("host", "oneuptime.example.com"),
                ("sec-fetch-site", "same-origin"),
                ("sec-fetch-site", "cross-site"),
            ],
            true,
        ),
        (
            "a name that only begins with ours",
            &[
                ("host", "oneuptime.example.com"),
                ("origin", "https://oneuptime.example.com.attacker.test"),
            ],
            true,
        ),
        (
            "a Host that is none",
            &[("host", "a b"), ("origin", "https://status.example.com")],
            true,
        ),
    ];

    let uri = Uri::from_static("/api/incident");
    for (what, sent, is_for_another_site) in cases {
        let mut headers = HeaderMap::new();
        for (name, value) in sent {
            headers.append(HeaderName::from_bytes(name.as_bytes())?, value.parse()?);
        }
        assert_eq!(
            SameOriginRequest::is_sent_for_another_site(
                &headers,
                &uri,
                Some("oneuptime.example.com")
            ),
            is_for_another_site,
            "{what}"
        );
    }
    Ok(())
}
