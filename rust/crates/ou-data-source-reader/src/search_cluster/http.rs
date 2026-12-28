//! Bounded GET-only HTTP transport and unauthenticated endpoint exposure check
//! (`SearchEndpointCheck.ts`) for Elasticsearch and OpenSearch clusters.

use super::connection::SearchConnection;
use super::indices::plaintext_url_of;
use chrono::{SecondsFormat, Utc};
use ou_http_kit::{read_answer, PinnedRequestError};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Duration;

/// Connect timeout for root and posture requests (`CONNECT_TIMEOUT_IN_MS`).
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default HTTP client timeout for search cluster requests (`STATEMENT_TIMEOUT_IN_MS`).
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum bytes accepted for a single search HTTP response before halving page size (10 MiB).
pub(super) const MAX_SEARCH_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// What the values of the documents read of one index may take in memory, in MB.
pub(super) const MAX_VALUES_MB: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchAccessControl {
    CredentialsRequired,
    AnonymousAllowed,
    None,
    Unknown,
}

fn read_access_control(status: Option<u16>, body_text: &str) -> SearchAccessControl {
    let Some(code) = status else {
        return SearchAccessControl::Unknown;
    };
    if code == 401 || code == 403 {
        return SearchAccessControl::CredentialsRequired;
    }
    if (200..300).contains(&code) {
        return SearchAccessControl::AnonymousAllowed;
    }
    if matches!(code, 400 | 404 | 405) {
        return SearchAccessControl::None;
    }
    let lower = body_text.to_ascii_lowercase();
    if code == 500
        && (lower.contains("security must be explicitly enabled")
            || lower.contains("security is not enabled")
            || lower.contains("no handler found"))
    {
        return SearchAccessControl::None;
    }
    SearchAccessControl::Unknown
}

fn read_total_hits(body: Option<&Value>) -> Option<u64> {
    let total = body?.pointer("/hits/total")?;
    total
        .as_u64()
        .or_else(|| total.get("value").and_then(Value::as_u64))
}

pub(super) enum SearchGetError {
    Timeout(String),
    TooLarge,
    Transport(String),
}

/// Strictly GET-only HTTP request with redirect refusal and bounded JSON body reading.
pub(super) async fn search_get(
    http: &Client,
    url: &str,
    authorization: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), SearchGetError> {
    let mut req = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(timeout);
    if let Some(auth) = authorization {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    let resp = req.send().await.map_err(|err| {
        if err.is_timeout() {
            SearchGetError::Timeout(err.to_string())
        } else {
            SearchGetError::Transport(err.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    if (300..400).contains(&status) {
        return Err(SearchGetError::Transport(format!(
            "HTTP {status} redirect is not followed"
        )));
    }
    let body = read_answer(resp, MAX_SEARCH_RESPONSE_BYTES)
        .await
        .map_err(|error| match error {
            PinnedRequestError::TooLarge { .. }
            | PinnedRequestError::TooManyValues { .. }
            | PinnedRequestError::NoMemory { .. } => SearchGetError::TooLarge,
            error => SearchGetError::Transport(error.to_string()),
        })?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// Endpoint exposure posture facts reported by a search-cluster scan (`DataStorePostureFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEndpointPosture {
    /// ISO-8601 timestamp when checked.
    pub read_at: String,
    /// Vantage point where the check ran (`"Internet"`, `"Network"`, etc.).
    pub read_from: String,
    /// Whether unauthenticated reads succeed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anonymous_read: Option<Option<bool>>,
    /// Whether unauthenticated writes succeed (`Some(None)` = unknowable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anonymous_write: Option<Option<bool>>,
    /// Public internet read (`Some(None)` unless `anonymousRead == false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_read: Option<Option<bool>>,
    /// Public internet write.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_write: Option<Option<bool>>,
    /// Public network access (`Some(Some(true))` from `"Internet"`, `Some(None)` otherwise).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_network_access: Option<Option<bool>>,
    /// Firewall open to all addresses (`Some(None)`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_to_all_addresses: Option<Option<bool>>,
    /// Whether TLS is enforced (plaintext refused).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encryption_in_transit_enforced: Option<Option<bool>>,
    /// Minimum TLS version (`Some(None)` for HTTPS endpoints, omitted for HTTP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_tls_version: Option<Option<String>>,
    /// Fact names that could not be determined from the scanner's vantage point.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowable_facts: Vec<String>,
}

impl SearchEndpointPosture {
    /// Converts the posture facts into a JSON map ready for `DataStore.posture`.
    pub fn to_json_map(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }
}

/// Checks unauthenticated cluster exposure (`checkSearchEndpoint`).
pub(super) async fn check_search_endpoint(
    http: &Client,
    connection: &SearchConnection,
    engine: &str,
    read_from: &str,
    documents_readable_with_credentials: Option<u64>,
) -> SearchEndpointPosture {
    let mut unknowable: Vec<String> = Vec::new();
    let mut facts = SearchEndpointPosture {
        read_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        read_from: read_from.to_string(),
        ..SearchEndpointPosture::default()
    };

    let who_am_i = if engine == "opensearch" {
        "/_plugins/_security/authinfo"
    } else {
        "/_security/_authenticate"
    };
    let access = match search_get(
        http,
        &format!("{}{who_am_i}", connection.base_url),
        None,
        CONNECT_TIMEOUT,
    )
    .await
    {
        Ok((status, body)) => read_access_control(Some(status), &body),
        Err(_) => SearchAccessControl::Unknown,
    };

    match access {
        SearchAccessControl::CredentialsRequired => {
            facts.anonymous_read = Some(Some(false));
            facts.anonymous_write = Some(Some(false));
        }
        SearchAccessControl::Unknown => {
            facts.anonymous_read = Some(None);
            facts.anonymous_write = Some(None);
        }
        SearchAccessControl::None | SearchAccessControl::AnonymousAllowed => {
            let search_url = format!("{}/_search?size=0&track_total_hits=1", connection.base_url);
            let (status, body_text) =
                match search_get(http, &search_url, None, CONNECT_TIMEOUT).await {
                    Ok((s, b)) => (Some(s), b),
                    Err(_) => (None, String::new()),
                };
            let is_served = status.is_some_and(|s| (200..300).contains(&s));
            let is_refused = matches!(status, Some(401 | 403));
            if access == SearchAccessControl::None {
                facts.anonymous_read = Some(if is_served {
                    Some(true)
                } else if is_refused {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(is_served.then_some(true));
            } else {
                let parsed = serde_json::from_str::<Value>(&body_text).ok();
                let total = if is_served {
                    read_total_hits(parsed.as_ref())
                } else {
                    None
                };
                facts.anonymous_read = Some(if is_refused {
                    Some(false)
                } else if total.is_some_and(|t| t > 0) {
                    Some(true)
                } else if total == Some(0) && documents_readable_with_credentials.unwrap_or(0) > 0 {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(None);
                unknowable.push("anonymousWrite".to_string());
            }
        }
    }

    let anon_read = facts.anonymous_read.flatten();
    let anon_write = facts.anonymous_write.flatten();
    facts.public_read = Some((anon_read == Some(false)).then_some(false));
    facts.public_write = Some((anon_write == Some(false)).then_some(false));
    if facts.public_read == Some(None) && anon_read.is_some() {
        unknowable.push("publicRead".to_string());
    }
    if facts.public_write == Some(None) && anon_write.is_some() {
        unknowable.push("publicWrite".to_string());
    }

    if read_from == "Internet" {
        facts.public_network_access = Some(Some(true));
    } else {
        facts.public_network_access = Some(None);
        unknowable.push("publicNetworkAccess".to_string());
    }
    facts.open_to_all_addresses = Some(None);
    unknowable.push("openToAllAddresses".to_string());

    if !connection.is_https() {
        facts.encryption_in_transit_enforced = Some(Some(false));
    } else {
        let served = match plaintext_url_of(&connection.base_url) {
            Some(plain_base) => {
                match search_get(http, &format!("{plain_base}/"), None, CONNECT_TIMEOUT).await {
                    Ok((code, _)) => Some((200..300).contains(&code) || code == 401 || code == 403),
                    Err(SearchGetError::Timeout(_)) => None,
                    Err(_) => Some(false),
                }
            }
            None => None,
        };
        facts.encryption_in_transit_enforced = Some(served.map(|s| !s));
        facts.minimum_tls_version = Some(None);
        unknowable.push("minimumTlsVersion".to_string());
    }

    facts.unknowable_facts = unknowable;
    facts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_cluster::connection::ClusterTls;
    use axum::extract::State;
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    async fn spawn_router(
        app: Router,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((addr, handle))
    }

    fn small_records(megabytes: usize) -> String {
        format!("[{}0]", r#"{"a":1},"#.repeat(megabytes * 1024 * 1024 / 8))
    }

    #[test]
    fn access_control_and_total_hits_helpers() {
        assert_eq!(read_access_control(None, ""), SearchAccessControl::Unknown);
        assert_eq!(
            read_access_control(Some(401), ""),
            SearchAccessControl::CredentialsRequired
        );
        assert_eq!(
            read_access_control(Some(403), ""),
            SearchAccessControl::CredentialsRequired
        );
        assert_eq!(
            read_access_control(Some(200), "{}"),
            SearchAccessControl::AnonymousAllowed
        );
        assert_eq!(
            read_access_control(Some(404), ""),
            SearchAccessControl::None
        );
        assert_eq!(
            read_access_control(Some(500), "Security is not enabled"),
            SearchAccessControl::None
        );
        assert_eq!(
            read_access_control(Some(500), "Security must be explicitly enabled"),
            SearchAccessControl::None
        );
        assert_eq!(
            read_access_control(Some(500), "unexpected crash"),
            SearchAccessControl::Unknown
        );

        assert_eq!(
            read_total_hits(Some(&json!({"hits": {"total": 7}}))),
            Some(7)
        );
        assert_eq!(
            read_total_hits(Some(&json!({"hits": {"total": {"value": 12}}}))),
            Some(12)
        );
        assert_eq!(read_total_hits(None), None);
    }

    #[tokio::test]
    async fn search_get_covers_caps_redirects_timeouts_auth_and_chunked_abort() -> TestResult {
        let app = Router::new()
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    (StatusCode::OK, "{}")
                }),
            )
            .route("/crowded", get(|| async { small_records(3) }))
            .route(
                "/redirect",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/other")], "") }),
            )
            .route(
                "/echo-auth",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    (StatusCode::OK, auth)
                }),
            );
        let (addr, server) = spawn_router(app).await?;
        let client = ou_http_kit::trusting_process_roots(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        // Content-Length header exceeding MAX_SEARCH_RESPONSE_BYTES
        let hdr_listener = TcpListener::bind("127.0.0.1:0").await?;
        let hdr_addr = hdr_listener.local_addr()?;
        let hdr_server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = hdr_listener.accept().await {
                let mut req = [0u8; 512];
                let _ = sock.read(&mut req).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    MAX_SEARCH_RESPONSE_BYTES + 1
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        assert!(matches!(
            search_get(
                &client,
                &format!("http://{hdr_addr}/too-big"),
                None,
                Duration::from_secs(5)
            )
            .await,
            Err(SearchGetError::TooLarge)
        ));
        hdr_server.abort();

        assert!(matches!(
            search_get(
                &client,
                &format!("http://{addr}/slow"),
                None,
                Duration::from_millis(40)
            )
            .await,
            Err(SearchGetError::Timeout(_))
        ));
        assert!(matches!(
            search_get(
                &client,
                &format!("http://{addr}/crowded"),
                None,
                Duration::from_secs(30)
            )
            .await,
            Err(SearchGetError::TooLarge)
        ));
        assert!(matches!(
            search_get(
                &client,
                &format!("http://{addr}/redirect"),
                None,
                Duration::from_secs(5)
            )
            .await,
            Err(SearchGetError::Transport(ref msg)) if msg.contains("redirect")
        ));

        let (status, body) = search_get(
            &client,
            &format!("http://{addr}/echo-auth"),
            Some("Bearer tok123"),
            Duration::from_secs(5),
        )
        .await
        .map_err(|_| "echo-auth failed")?;
        assert_eq!(status, 200);
        assert_eq!(body, "Bearer tok123");
        server.abort();

        // Transport error against a closed listener port
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_addr = closed.local_addr()?;
        drop(closed);
        assert!(matches!(
            search_get(
                &client,
                &format!("http://{closed_addr}/"),
                None,
                Duration::from_secs(2)
            )
            .await,
            Err(SearchGetError::Transport(_))
        ));

        // Streaming body stops reading well before all parts are sent
        let sent = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&sent);
        let stream_app = Router::new().fallback(move || {
            let counted = Arc::clone(&counted);
            async move {
                let part = move |number| {
                    counted.store(number, Ordering::Relaxed);
                    Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(&[b' '; 65_536]))
                };
                axum::body::Body::from_stream(futures::stream::iter((1..=1_600).map(part)))
            }
        });
        let (stream_addr, stream_srv) = spawn_router(stream_app).await?;
        let answer = search_get(
            &client,
            &format!("http://{stream_addr}/_search"),
            None,
            Duration::from_secs(30),
        )
        .await;
        assert!(matches!(answer, Err(SearchGetError::TooLarge)));
        assert!(sent.load(Ordering::Relaxed) < 800);
        stream_srv.abort();
        Ok(())
    }

    #[tokio::test]
    async fn check_search_endpoint_covers_all_access_control_and_tls_modes() -> TestResult {
        #[derive(Clone)]
        struct EndpointState {
            auth_status: StatusCode,
            auth_body: String,
            search_status: StatusCode,
            search_body: String,
        }

        let state = Arc::new(Mutex::new(EndpointState {
            auth_status: StatusCode::UNAUTHORIZED,
            auth_body: "{}".to_string(),
            search_status: StatusCode::OK,
            search_body: r#"{"hits":{"total":{"value":5}}}"#.to_string(),
        }));
        let app = Router::new()
            .route(
                "/_security/_authenticate",
                get(|State(s): State<Arc<Mutex<EndpointState>>>| async move {
                    let g = s.lock().map(|g| (g.auth_status, g.auth_body.clone()));
                    g.unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, String::new()))
                }),
            )
            .route(
                "/_plugins/_security/authinfo",
                get(|State(s): State<Arc<Mutex<EndpointState>>>| async move {
                    let g = s.lock().map(|g| (g.auth_status, g.auth_body.clone()));
                    g.unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, String::new()))
                }),
            )
            .route(
                "/_search",
                get(|State(s): State<Arc<Mutex<EndpointState>>>| async move {
                    let g = s.lock().map(|g| (g.search_status, g.search_body.clone()));
                    g.unwrap_or((StatusCode::INTERNAL_SERVER_ERROR, String::new()))
                }),
            )
            .with_state(Arc::clone(&state));
        let (addr, server) = spawn_router(app).await?;
        let client = ou_http_kit::trusting_process_roots(Client::builder()).build()?;
        let conn = SearchConnection {
            base_url: format!("http://{addr}"),
            authorization: None,
            tls: ClusterTls::Default,
        };

        // 1. CredentialsRequired on OpenSearch + Internet
        let p = check_search_endpoint(&client, &conn, "opensearch", "Internet", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(false)));
        assert_eq!(p.get("publicRead"), Some(&json!(false)));
        assert_eq!(p.get("publicNetworkAccess"), Some(&json!(true)));
        assert_eq!(p.get("encryptionInTransitEnforced"), Some(&json!(false)));
        assert!(!p.contains_key("minimumTlsVersion"));

        // 2. AccessControl::None + _search 200 (served) + Private
        if let Ok(mut g) = state.lock() {
            g.auth_status = StatusCode::NOT_FOUND;
            g.search_status = StatusCode::OK;
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Private", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(true)));
        assert_eq!(p.get("anonymousWrite"), Some(&json!(true)));
        assert_eq!(p.get("publicRead"), Some(&Value::Null));
        assert_eq!(p.get("publicNetworkAccess"), Some(&Value::Null));

        // 3. AccessControl::None + _search 401 (refused)
        if let Ok(mut g) = state.lock() {
            g.search_status = StatusCode::UNAUTHORIZED;
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(false)));
        assert_eq!(p.get("anonymousWrite"), Some(&Value::Null));

        // 4. AccessControl::None + _search 500
        if let Ok(mut g) = state.lock() {
            g.search_status = StatusCode::INTERNAL_SERVER_ERROR;
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&Value::Null));

        // 5. AnonymousAllowed + hits > 0
        if let Ok(mut g) = state.lock() {
            g.auth_status = StatusCode::OK;
            g.search_status = StatusCode::OK;
            g.search_body = r#"{"hits":{"total":{"value":4}}}"#.to_string();
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(true)));
        assert_eq!(p.get("anonymousWrite"), Some(&Value::Null));

        // 6. AnonymousAllowed + hits == 0 with docs > 0 -> false
        if let Ok(mut g) = state.lock() {
            g.search_body = r#"{"hits":{"total":{"value":0}}}"#.to_string();
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(10))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(false)));

        // 7. AnonymousAllowed + hits == 0 with docs == 0 -> null
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(0))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&Value::Null));

        // 8. AnonymousAllowed + _search 403 -> false
        if let Ok(mut g) = state.lock() {
            g.search_status = StatusCode::FORBIDDEN;
        }
        let p = check_search_endpoint(&client, &conn, "elasticsearch", "Network", Some(0))
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&json!(false)));

        // 9. Unknown (503) + HTTPS plaintext probe
        if let Ok(mut g) = state.lock() {
            g.auth_status = StatusCode::SERVICE_UNAVAILABLE;
        }
        let https_conn = SearchConnection {
            base_url: format!("https://{addr}"),
            authorization: None,
            tls: ClusterTls::Unverified,
        };
        let p = check_search_endpoint(&client, &https_conn, "elasticsearch", "Network", None)
            .await
            .to_json_map();
        assert_eq!(p.get("anonymousRead"), Some(&Value::Null));
        assert_eq!(p.get("encryptionInTransitEnforced"), Some(&json!(true)));
        assert_eq!(p.get("minimumTlsVersion"), Some(&Value::Null));
        server.abort();

        // HTTPS plaintext check when server answers 200 on plain HTTP `/`
        let plain_ok_app = Router::new().route("/", get(|| async { (StatusCode::OK, "{}") }));
        let (plain_addr, plain_server) = spawn_router(plain_ok_app).await?;
        let https_plain = SearchConnection {
            base_url: format!("https://{plain_addr}"),
            authorization: None,
            tls: ClusterTls::Unverified,
        };
        let p = check_search_endpoint(&client, &https_plain, "elasticsearch", "Network", None)
            .await
            .to_json_map();
        assert_eq!(p.get("encryptionInTransitEnforced"), Some(&json!(false)));
        plain_server.abort();
        Ok(())
    }
}
