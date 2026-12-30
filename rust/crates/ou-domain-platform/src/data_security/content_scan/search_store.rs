//! Self-managed Elasticsearch and OpenSearch content sampler and endpoint exposure check for
//! server workers (shared with custom probes in [`ou_data_source_reader::search_cluster`]).
//!
//! Strictly HTTP GET only. Every request is held to [`DatabaseHostGuard`] and dials only the
//! DNS-approved socket addresses.

use super::findings::password_fields_of;
use super::sampler::ContentScanResult;
use super::setup::ScanSetup;
use crate::data_observability::collection::DatabaseHostGuard;
use crate::data_security::search_connection::{
    read_search_connection, ClusterTls, SearchConnection,
};
use chrono::Utc;
use ou_data_classifier::ner_model::ScanPlaces;
use ou_data_source_reader::search_cluster::{
    sample_search_cluster, search_connection_secrets, SearchScanConfig, SearchScanLimits,
    STATEMENT_TIMEOUT,
};
use ou_data_source_reader::secrets::sanitize_error_message;
use ou_http_kit::{trusting_only, trusting_process_roots};
use reqwest::{Certificate, Client};
use serde_json::{Map, Value};
use std::net::SocketAddr;
use url::Url;

async fn build_search_http_client(
    connection: &SearchConnection,
    guard: &dyn DatabaseHostGuard,
    secrets: &[String],
) -> Result<Client, String> {
    let clean = |err: &str| sanitize_error_message(err, secrets);
    let parsed_url = Url::parse(&connection.base_url)
        .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
    let host = parsed_url
        .host_str()
        .ok_or_else(|| "Could not read the connection: missing host.".to_string())?;
    let approved = guard
        .approved_addresses(host)
        .await
        .map_err(|r| clean(&r))?;
    if approved.is_empty() {
        return Err(format!(
            "Could not connect to the cluster: Database host {host} could not be reached."
        ));
    }
    let is_https = connection.is_https();

    let builder = match &connection.tls {
        // Its own CA alone, as Node's client given one.
        ClusterTls::Ca(pem) if is_https => {
            Certificate::from_pem(pem.as_bytes())
                .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
            trusting_only(Client::builder(), pem.as_bytes())
        }
        _ => trusting_process_roots(Client::builder()),
    };
    let mut builder = builder
        .redirect(reqwest::redirect::Policy::none())
        .timeout(STATEMENT_TIMEOUT);
    let bare_host = host.trim_matches(['[', ']']);
    if bare_host.parse::<std::net::IpAddr>().is_err() {
        let port = parsed_url.port_or_known_default().unwrap_or(9200);
        let addrs: Vec<SocketAddr> = approved
            .iter()
            .map(|ip| SocketAddr::new(*ip, port))
            .collect();
        builder = builder.resolve_to_addrs(host, &addrs);
    }
    if is_https && matches!(connection.tls, ClusterTls::Unverified) {
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder.build().map_err(|e| {
        format!(
            "Could not connect to the cluster: {}",
            clean(&e.to_string())
        )
    })
}

/// Samples a self-managed Elasticsearch or OpenSearch cluster (`sampleSearchStore`).
pub async fn sample_search_store(
    kind: &str,
    connection_string: &str,
    guard: &dyn DatabaseHostGuard,
    read_from: &str,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> Result<ContentScanResult, String> {
    let connection = read_search_connection(connection_string)
        .map_err(|err| format!("Could not read the connection: {err}"))?;
    let secrets = search_connection_secrets(connection_string);

    let mut result = ContentScanResult::before_reading(previous_state);
    if Utc::now() >= setup.limits.deadline {
        result.is_complete = false;
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        return Ok(result);
    }

    // Hold the target host to the egress guard and pin its approved addresses.
    let http = build_search_http_client(&connection, guard, &secrets).await?;

    let known_password_fields = password_fields_of(previous_state);
    let config = SearchScanConfig {
        kind,
        connection: &connection,
        secrets: &secrets,
        read_from,
        exclusions,
        scanner: &setup.scanner,
        shadow_detectors: &setup.shadow_detectors,
        fingerprint_key: &setup.fingerprint_key,
        limits: SearchScanLimits {
            max_rows_per_table: setup.limits.max_rows_per_table,
            max_tables: setup.limits.max_tables,
            max_bytes_total: setup.limits.max_bytes_total,
            deadline: setup.limits.deadline,
        },
        places: ScanPlaces::read(previous_state),
        known_password_fields: &known_password_fields,
        model: setup.model.as_ref(),
    };
    let output = sample_search_cluster(&http, &config).await?;

    let mut state = previous_state.cloned().unwrap_or_default();
    output.next_places.write_to(&mut state);
    result.next_state = Some(state);
    result.posture = output.posture.map(|p| p.to_json_map());
    result.locations = output.locations;
    result.read_log = output.read_log;
    result.objects_read = output.objects_read;
    result.rows_read = output.rows_read;
    result.bytes_read = output.bytes_read;
    result.warnings = output.warnings;
    result.fingerprints = output.fingerprints;
    result.plaintext_password_fields = output.plaintext_password_fields;
    result.sensitive_records = output
        .sensitive_records
        .into_iter()
        .map(|(k, v)| (k, i64::try_from(v).unwrap_or(i64::MAX)))
        .collect();
    result.is_complete = output.is_complete;
    result.unplaced_fields = output.unplaced_fields;
    if !setup.shadow_detectors.is_empty() {
        result.shadow_counts = output.shadow_counts;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::findings::PASSWORD_FIELDS_KEY;
    use crate::data_security::content_scan::setup::{finder_of, ScanLimits};
    use async_trait::async_trait;
    use axum::extract::{Path, Query, State};
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use chrono::Duration as ChronoDuration;
    use ou_data_classifier::custom_data_type_detector::{
        CustomDataTypeDefinition, CustomDataTypeValidator,
    };
    use ou_data_classifier::ner_model::{
        EntityRecognizer, ModelBudget, ModelScanContext, ModelStoreBudget,
    };
    use ou_data_classifier::recognized_entity::{RecognizedDataType, RecognizedEntity};
    use ou_data_classifier::shadow_count::{compile_shadow_detectors, ShadowDraft};
    use ou_data_classifier::{Scanner, ScannerOptions};
    use ou_tls::testing::{Certificate as SignedBy, Server, Speaks, TestError, Wanted};
    use serde_json::json;
    use std::collections::{HashMap, HashSet};
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const TEST_MAX_SEARCH_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
    const TEST_SEARCH_PAGE_SIZE: usize = 200;

    #[derive(Debug)]
    struct EmptyApprovedGuard;

    #[async_trait]
    impl DatabaseHostGuard for EmptyApprovedGuard {
        async fn refusal(&self, _host: &str) -> Option<String> {
            None
        }

        async fn approved_addresses(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(Vec::new())
        }
    }

    #[derive(Debug)]
    struct LocalhostGuard;

    #[async_trait]
    impl DatabaseHostGuard for LocalhostGuard {
        async fn refusal(&self, _host: &str) -> Option<String> {
            None
        }

        async fn approved_addresses(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
        }
    }

    #[derive(Debug)]
    struct FakeRecognizer;

    impl EntityRecognizer for FakeRecognizer {
        fn recognize(
            &self,
            texts: &[String],
            _budget: &ModelStoreBudget,
        ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
            let mut out = HashMap::new();
            for t in texts {
                let entities = if let Some(pos) = t.find("Alice Example") {
                    vec![RecognizedEntity {
                        data_type: RecognizedDataType::PersonName,
                        start: pos,
                        end: pos + "Alice Example".len(),
                        score: 0.99,
                    }]
                } else {
                    Vec::new()
                };
                out.insert(t.clone(), entities);
            }
            Ok(out)
        }
    }

    fn make_setup(
        max_tables: usize,
        max_rows_per_table: usize,
        max_bytes_total: u64,
        deadline: chrono::DateTime<Utc>,
        with_model: bool,
        with_shadow: bool,
    ) -> ScanSetup {
        let model = with_model.then(|| ModelScanContext {
            recognizer: Arc::new(FakeRecognizer),
            budget: ModelBudget::new(10_000.0, 10_000.0),
        });
        let shadow_detectors = if with_shadow {
            let def = CustomDataTypeDefinition {
                data_type_id: "shadow-badge".to_string(),
                pattern: Some(r"EMP-[0-9]{6}".to_string()),
                ignore_case: false,
                keywords: Vec::new(),
                requires_keyword: false,
                name_hints: Vec::new(),
                validator: CustomDataTypeValidator::None,
            };
            compile_shadow_detectors(
                &[ShadowDraft {
                    key: "prop-1".to_string(),
                    definition: def,
                }],
                &HashSet::new(),
                finder_of,
            )
        } else {
            Vec::new()
        };
        ScanSetup {
            scanner: Scanner::new(ScannerOptions::default()),
            limits: ScanLimits {
                max_objects: 100,
                max_bytes_per_object: 65_536,
                max_bytes_total,
                max_rows_per_table,
                max_tables,
                deadline,
            },
            fingerprint_key: "test-fp-key".to_string(),
            custom_types: HashMap::new(),
            keeps_masked_samples: true,
            interval_in_hours: 24,
            wants_model: with_model,
            wants_telemetry_model: false,
            model,
            is_telemetry_scan_enabled: true,
            telemetry_sample_size: 100,
            custom_detectors: Vec::new(),
            disabled_data_type_ids: HashSet::new(),
            allowed_values: HashSet::new(),
            extra_hints: Vec::new(),
            shadow_detectors,
        }
    }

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

    /// A JSON list of small records, `megabytes` MB long.
    fn small_records(megabytes: usize) -> String {
        format!("[{}0]", r#"{"a":1},"#.repeat(megabytes * 1024 * 1024 / 8))
    }

    #[tokio::test]
    async fn build_search_http_client_fails_closed_when_approved_addresses_are_empty() {
        let conn = SearchConnection {
            base_url: "https://search.example.com:9200".to_string(),
            authorization: None,
            tls: ClusterTls::Default,
        };
        let err = build_search_http_client(&conn, &EmptyApprovedGuard, &[])
            .await
            .err()
            .unwrap_or_default();
        assert_eq!(
            err,
            "Could not connect to the cluster: Database host search.example.com could not be reached."
        );
    }

    #[tokio::test]
    async fn build_search_http_client_handles_tls_modes_and_invalid_inputs() -> TestResult {
        let bad_url = SearchConnection {
            base_url: "not a url".to_string(),
            authorization: None,
            tls: ClusterTls::Default,
        };
        assert!(build_search_http_client(&bad_url, &LocalhostGuard, &[])
            .await
            .is_err());

        let unverified = SearchConnection {
            base_url: "https://search.example.com:9200".to_string(),
            authorization: None,
            tls: ClusterTls::Unverified,
        };
        assert!(build_search_http_client(&unverified, &LocalhostGuard, &[])
            .await
            .is_ok());

        let bad_ca = SearchConnection {
            base_url: "https://search.example.com:9200".to_string(),
            authorization: None,
            tls: ClusterTls::Ca(
                "-----BEGIN CERTIFICATE-----\n!!!not-base64!!!\n-----END CERTIFICATE-----\n"
                    .to_string(),
            ),
        };
        assert!(build_search_http_client(&bad_ca, &LocalhostGuard, &[])
            .await
            .is_err());

        let cert = rcgen::generate_simple_self_signed(vec!["search.example.com".to_string()])?;
        let good_ca = SearchConnection {
            base_url: "https://search.example.com:9200".to_string(),
            authorization: None,
            tls: ClusterTls::Ca(cert.cert.pem()),
        };
        assert!(build_search_http_client(&good_ca, &LocalhostGuard, &[])
            .await
            .is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn every_ca_of_a_cluster_s_connection_is_trusted() -> Result<(), TestError> {
        let ca = |name| SignedBy::self_signed(Wanted::authority(name));
        let (first, second, other) = (ca("First CA")?, ca("Second CA")?, ca("Other CA")?);
        let bundle = format!("{}{}", first.pem()?, second.pem()?);
        let good = Wanted {
            names: &["localhost"],
            ..Wanted::default()
        };
        for (signer, is_taken) in [(first, true), (second, true), (other, false)] {
            let context = Speaks::Tls13.server(&signer.sign(good)?, None)?;
            let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
            let server = Server::answering(context, answer).await?;
            let connection = SearchConnection {
                base_url: format!("https://localhost:{}", server.port()),
                authorization: None,
                tls: ClusterTls::Ca(bundle.clone()),
            };
            let client = build_search_http_client(&connection, &LocalhostGuard, &[]).await?;
            let read = client.get(&connection.base_url).send().await;
            assert_eq!(read.is_ok(), is_taken, "{read:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn server_scan_honors_rows_per_table_up_to_10000_concrete_pattern_and_sensitive_count(
    ) -> TestResult {
        let app = Router::new()
            .route("/", get(|| async { r#"{"version":{"number":"8.14.0"}}"# }))
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, "{}") }),
            )
            .route(
                "/_cat/indices",
                get(|| async {
                    json!([
                        {
                            "index": "logs-2026.11.27",
                            "status": "open",
                            "docs.count": "120",
                            "creation.date": "1732700000000"
                        },
                        {
                            "index": "logs-2026.11.26",
                            "status": "open",
                            "docs.count": "80",
                            "creation.date": "1732600000000"
                        }
                    ])
                    .to_string()
                }),
            )
            .route("/_data_stream", get(|| async { r#"{"data_streams":[]}"# }))
            .route(
                "/{index}/_mapping",
                get(|Path(index): Path<String>| async move {
                    json!({
                        index: {
                            "mappings": {
                                "properties": {
                                    "@timestamp": { "type": "date" },
                                    "email": { "type": "keyword" },
                                    "note": { "type": "text" },
                                    "region": { "type": "keyword" },
                                    "service": { "type": "keyword" }
                                }
                            }
                        }
                    })
                    .to_string()
                }),
            )
            .route(
                "/{index}/_search",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let from: usize = q.get("from").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let size: usize = q.get("size").and_then(|s| s.parse().ok()).unwrap_or(10);
                    let end = (from + size).min(12_000);
                    let hits: Vec<Value> = (from..end)
                        .map(|i| {
                            let mut doc = Map::new();
                            doc.insert("note".to_string(), json!(format!("doc-{i}")));
                            if i >= 1_500 {
                                doc.insert("email".to_string(), json!(format!("user{i}@acme.io")));
                            }
                            json!({ "_source": Value::Object(doc) })
                        })
                        .collect();
                    json!({ "hits": { "hits": hits } }).to_string()
                }),
            );
        let (addr, server) = spawn_router(app).await?;
        let url = format!("http://{addr}");
        let deadline = Utc::now() + ChronoDuration::minutes(5);

        // Rows Per Table = 2,500 (> old 1,000 cap): reads 2,500 docs, finds email starting at
        // doc 1,500, logs "logs-* (logs-2026.11.27)", and uses max(cluster_docs = 200, 2,500).
        let setup_2500 = make_setup(10, 2_500, 100 * 1024 * 1024, deadline, false, false);
        let res_2500 = sample_search_store(
            "Elasticsearch",
            &url,
            &LocalhostGuard,
            "Internet",
            &[],
            None,
            &setup_2500,
        )
        .await?;
        assert!(res_2500.is_complete);
        assert_eq!(res_2500.rows_read, 2_500);
        assert_eq!(res_2500.read_log, ["logs-* (logs-2026.11.27)"]);
        assert!(res_2500
            .locations
            .iter()
            .any(|loc| loc.location == "logs-* › email"));
        assert_eq!(res_2500.sensitive_records.get("logs-*"), Some(&2_500));

        // Rows Per Table = 15,000 (> 10,000 cluster window): caps cleanly at 10,000 documents.
        let setup_15000 = make_setup(10, 15_000, 100 * 1024 * 1024, deadline, false, false);
        let res_15000 = sample_search_store(
            "Elasticsearch",
            &url,
            &LocalhostGuard,
            "Internet",
            &[],
            None,
            &setup_15000,
        )
        .await?;
        assert!(res_15000.is_complete);
        assert_eq!(res_15000.rows_read, 10_000);
        assert_eq!(res_15000.read_log, ["logs-* (logs-2026.11.27)"]);
        assert_eq!(res_15000.sensitive_records.get("logs-*"), Some(&10_000));
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn sample_search_store_covers_connect_errors_pagination_fallback_model_and_caps(
    ) -> TestResult {
        // 1. Invalid connection string & expired deadline
        let setup_ok = make_setup(
            10,
            10,
            10_000_000,
            Utc::now() + ChronoDuration::minutes(5),
            false,
            false,
        );
        assert!(sample_search_store(
            "Elasticsearch",
            "not-valid",
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok
        )
        .await
        .is_err());

        let setup_expired = make_setup(
            10,
            10,
            10_000_000,
            Utc::now() - ChronoDuration::seconds(5),
            false,
            false,
        );
        let expired_res = sample_search_store(
            "Elasticsearch",
            "http://127.0.0.1:9200",
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_expired,
        )
        .await?;
        assert!(!expired_res.is_complete);
        assert!(expired_res.warnings[0].contains("time limit"));

        // 2. Root connection errors (401, 500, TooLarge, _cat/indices 403)
        let root_mode = Arc::new(AtomicUsize::new(0));
        let root_app = Router::new()
            .route(
                "/",
                get(|State(m): State<Arc<AtomicUsize>>| async move {
                    match m.load(Ordering::SeqCst) {
                        0 => (StatusCode::UNAUTHORIZED, r#"{"error":"bad secretpw"}"#)
                            .into_response(),
                        1 => (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":"boom"}"#)
                            .into_response(),
                        2 => (
                            StatusCode::OK,
                            "x".repeat(TEST_MAX_SEARCH_RESPONSE_BYTES + 10),
                        )
                            .into_response(),
                        _ => (
                            StatusCode::OK,
                            r#"{"version":{"distribution":"opensearch"}}"#,
                        )
                            .into_response(),
                    }
                }),
            )
            .route(
                "/_cat/indices",
                get(|| async { (StatusCode::FORBIDDEN, r#"{"error":"cat_denied"}"#) }),
            )
            .route(
                "/_plugins/_security/authinfo",
                get(|| async { (StatusCode::UNAUTHORIZED, "{}") }),
            )
            .with_state(Arc::clone(&root_mode));
        let (root_addr, root_srv) = spawn_router(root_app).await?;
        let conn_str = format!("http://elastic:secretpw@{root_addr}");

        let err401 = sample_search_store(
            "Elasticsearch",
            &conn_str,
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok,
        )
        .await
        .err()
        .unwrap_or_default();
        assert!(err401.contains("refused the user or API key"));
        assert!(!err401.contains("secretpw"));

        root_mode.store(1, Ordering::SeqCst);
        let err500 = sample_search_store(
            "Elasticsearch",
            &conn_str,
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok,
        )
        .await
        .err()
        .unwrap_or_default();
        assert!(err500.contains("HTTP 500"));

        root_mode.store(2, Ordering::SeqCst);
        let err_big = sample_search_store(
            "Elasticsearch",
            &conn_str,
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok,
        )
        .await
        .err()
        .unwrap_or_default();
        assert!(err_big.contains("response too large"));

        root_mode.store(3, Ordering::SeqCst);
        let cat_err = sample_search_store(
            "Elasticsearch",
            &conn_str,
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok,
        )
        .await?;
        assert!(!cat_err.is_complete);
        assert!(cat_err
            .warnings
            .iter()
            .any(|w| w.contains("Could not list the indices")));
        root_srv.abort();

        // 3. Full sampling: data stream + regular indices + exclusion + zero-doc + max_tables cap
        //    + 400 sort fallback + TooLarge page halving + model turn + shadow + password field
        let page_hits = Arc::new(AtomicUsize::new(0));
        let full_app = Router::new()
            .route(
                "/",
                get(|| async { (StatusCode::OK, r#"{"version":{"number":"8.14.0"}}"#) }),
            )
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, "{}") }),
            )
            .route(
                "/_cat/indices",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!([
                            {"index": ".ds-app-logs-000001", "status": "open", "docs.count": 5, "creation.date": 1000},
                            {"index": "customers-2026.01", "status": "open", "docs.count": 10, "creation.date": 1000},
                            {"index": "fallback-idx", "status": "open", "docs.count": 4, "creation.date": 1000},
                            {"index": "halving-idx", "status": "open", "docs.count": 4, "creation.date": 1000},
                            {"index": "empty-idx", "status": "open", "docs.count": 0, "creation.date": 1000},
                            {"index": "excluded-idx", "status": "open", "docs.count": 5, "creation.date": 1000},
                            {"index": "extra-cap-idx", "status": "open", "docs.count": 2, "creation.date": 1000}
                        ])
                        .to_string(),
                    )
                }),
            )
            .route(
                "/_data_stream",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!({
                            "data_streams": [{
                                "name": "app-logs",
                                "indices": [{"index_name": ".ds-app-logs-000001"}],
                                "timestamp_field": {"name": "@timestamp"}
                            }]
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                "/{index}/_mapping",
                get(|Path(index): Path<String>| async move {
                    if index == "customers-2026.01" || index == "fallback-idx" {
                        (
                            StatusCode::OK,
                            json!({
                                index: {
                                    "mappings": {
                                        "properties": {
                                            "@timestamp": {"type": "date"},
                                            "embedding": {"type": "dense_vector"},
                                            "email": {"type": "keyword"}
                                        }
                                    }
                                }
                            })
                            .to_string(),
                        )
                    } else {
                        (StatusCode::OK, "{}".to_string())
                    }
                }),
            )
            .route(
                "/{index}/_search",
                get(
                    |Path(index): Path<String>,
                     Query(q): Query<HashMap<String, String>>,
                     State(counter): State<Arc<AtomicUsize>>| async move {
                        let sort = q.get("sort").cloned().unwrap_or_default();
                        let size: usize = q.get("size").and_then(|s| s.parse().ok()).unwrap_or(10);
                        if index == "fallback-idx" {
                            if sort.contains("@timestamp") {
                                return (StatusCode::BAD_REQUEST, r#"{"error":"bad sort"}"#)
                                    .into_response();
                            }
                            return (
                                StatusCode::OK,
                                json!({"hits":{"hits":[{"_source":{"note":"plain fallback"}}]}}).to_string(),
                            )
                                .into_response();
                        }
                        if index == "halving-idx" {
                            if size > 1 {
                                return (
                                    StatusCode::OK,
                                    [(
                                        header::CONTENT_LENGTH,
                                        (TEST_MAX_SEARCH_RESPONSE_BYTES + 1).to_string(),
                                    )],
                                    "",
                                )
                                    .into_response();
                            }
                            return (
                                StatusCode::OK,
                                json!({"hits":{"hits":[]}}).to_string(),
                            )
                                .into_response();
                        }
                        if index == "customers-2026.01" {
                            let n = counter.fetch_add(1, Ordering::SeqCst);
                            let hits = if n == 0 {
                                json!([
                                    {"_source": {
                                        "email": "alice@example.com",
                                        "skip_me": "bob@example.com",
                                        "password": "SuperSecretPassword123!",
                                        "badge": "EMP-123456",
                                        "bio": "Contact Alice Example about account",
                                        "mystery_val": "some unplaced text"
                                    }},
                                    {"_source": {
                                        "email": "carol@acme.io",
                                        "password": "AnotherPlainPassword99!",
                                        "badge": "EMP-654321"
                                    }}
                                ])
                            } else {
                                json!([
                                    {"_source": {"email": "dave@example.com"}}
                                ])
                            };
                            return (StatusCode::OK, json!({"hits":{"hits": hits}}).to_string())
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            json!({"hits":{"hits":[{"_source":{"email":"stream@example.com"}}]}}).to_string(),
                        )
                            .into_response()
                    },
                ),
            )
            .with_state(Arc::clone(&page_hits));
        let (full_addr, full_srv) = spawn_router(full_app).await?;

        let setup_full = make_setup(
            5, // excludes 1 eligible index to test max_tables cap
            3,
            10_000_000,
            Utc::now() + ChronoDuration::minutes(5),
            true,
            true,
        );
        let mut prev_state = Map::new();
        prev_state.insert("model".to_string(), json!({ "resumeAt": "customers-*" }));
        let res = sample_search_store(
            "Elasticsearch",
            &format!("http://{full_addr}"),
            &LocalhostGuard,
            "Private",
            &["excluded-*".to_string(), "customers-*.skip_me".to_string()],
            Some(&prev_state),
            &setup_full,
        )
        .await?;
        assert!(!res.is_complete, "max_tables cap should mark incomplete");
        assert!(res.warnings.iter().any(|w| w.contains("not sampled")));
        assert!(res.objects_read >= 4);
        assert!(res
            .read_log
            .iter()
            .any(|entry| entry == "customers-* (customers-2026.01)"));
        assert!(res.sensitive_records.values().any(|records| *records > 0));
        assert!(res.next_state.is_some());
        assert!(res
            .locations
            .iter()
            .any(|l| l.location.contains("customers-*") && l.location.contains("email")));
        assert!(!res.locations.iter().any(|l| l.location.contains("skip_me")));
        assert!(!res.shadow_counts.is_empty());
        assert!(!res.plaintext_password_fields.is_empty());
        full_srv.abort();

        // 4. Consecutive failure cutoff + max_bytes_total cutoff
        let fail_app = Router::new()
            .route("/", get(|| async { (StatusCode::OK, "{}") }))
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, "{}") }),
            )
            .route(
                "/_cat/indices",
                get(|| async {
                    let list: Vec<Value> = (0..7)
                        .map(|i| json!({"index": format!("fail-{i}"), "status": "open", "docs.count": 5, "creation.date": 1000}))
                        .collect();
                    (StatusCode::OK, Value::Array(list).to_string())
                }),
            )
            .route("/_data_stream", get(|| async { (StatusCode::NOT_FOUND, "{}") }))
            .route("/{index}/_mapping", get(|| async { (StatusCode::OK, "{}") }))
            .route(
                "/{index}/_search",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":"shard_failed"}"#) }),
            );
        let (fail_addr, fail_srv) = spawn_router(fail_app).await?;
        let res_fail = sample_search_store(
            "Elasticsearch",
            &format!("http://{fail_addr}"),
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_ok,
        )
        .await?;
        assert!(!res_fail.is_complete);
        assert!(res_fail
            .warnings
            .iter()
            .any(|w| w.contains("5 indices in a row")));
        fail_srv.abort();

        // max_bytes_total cutoff
        let bytes_app = Router::new()
            .route("/", get(|| async { (StatusCode::OK, "{}") }))
            .route(
                "/_security/_authenticate",
                get(|| async { (StatusCode::UNAUTHORIZED, "{}") }),
            )
            .route(
                "/_cat/indices",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!([
                            {"index": "b1", "status": "open", "docs.count": 5, "creation.date": 1000},
                            {"index": "b2", "status": "open", "docs.count": 5, "creation.date": 1000}
                        ])
                        .to_string(),
                    )
                }),
            )
            .route("/_data_stream", get(|| async { (StatusCode::NOT_FOUND, "{}") }))
            .route("/{index}/_mapping", get(|| async { (StatusCode::OK, "{}") }))
            .route(
                "/{index}/_search",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!({"hits":{"hits":[{"_source":{"msg":"0123456789abcdef"}}]}}).to_string(),
                    )
                }),
            );
        let (bytes_addr, bytes_srv) = spawn_router(bytes_app).await?;
        let setup_tiny_bytes = make_setup(
            10,
            10,
            10, // smaller than first search response
            Utc::now() + ChronoDuration::minutes(5),
            false,
            false,
        );
        let bytes_url = format!("http://{bytes_addr}");
        let res_bytes = sample_search_store(
            "Elasticsearch",
            &bytes_url,
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &setup_tiny_bytes,
        )
        .await?;
        assert!(!res_bytes.is_complete);
        let reached = "The scan read its 10 bytes after 1 of 2 indices.";
        assert!(res_bytes.warnings.iter().any(|w| w == reached));
        assert_eq!(res_bytes.read_log, ["b1"]);
        // The next one goes on with the index that this one left.
        let res_next = sample_search_store(
            "Elasticsearch",
            &bytes_url,
            &LocalhostGuard,
            "Private",
            &[],
            res_bytes.next_state.as_ref(),
            &setup_tiny_bytes,
        )
        .await?;
        assert_eq!(res_next.read_log, ["b2"]);
        bytes_srv.abort();

        // The Dashboard knows each of these sentences, and shows it in the language of its reader.
        let known = ou_testkit::ScanWarnings::read()?;
        for sampled in [&expired_res, &cat_err, &res, &res_fail, &res_bytes] {
            let said = &sampled.warnings;
            assert!(known.unknown(said).is_empty(), "{said:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_documents_of_an_index_are_read_while_there_is_room_for_their_values() -> TestResult
    {
        let app = Router::new()
            .route("/", get(|| async { "{}" }))
            .route(
                "/_cat/indices",
                get(|| async {
                    r#"[{"index": "events", "status": "open", "docs.count": "1000"}]"#
                }),
            )
            // A page of two hundred documents whose values take about 100 MB.
            .route(
                "/{index}/_search",
                get(|| async {
                    let document = format!(r#"{{"_source":{{"a":{}}}}}"#, small_records(1));
                    let empty = r#",{"_source":{}}"#.repeat(TEST_SEARCH_PAGE_SIZE - 1);
                    format!(r#"{{"hits":{{"hits":[{document}{empty}]}}}}"#)
                }),
            );
        let (addr, server) = spawn_router(app).await?;
        let deadline = Utc::now() + ChronoDuration::minutes(5);
        let result = sample_search_store(
            "Elasticsearch",
            &format!("http://{addr}"),
            &LocalhostGuard,
            "Private",
            &[],
            None,
            &make_setup(10, 1_000, 50_000_000, deadline, false, false),
        )
        .await?;
        server.abort();
        assert_eq!(result.rows_read, 400);
        assert!(!result.is_complete);
        assert_eq!(
            result.warnings,
            ["Read only 400 documents of events: the values of more of them would take over 256 MB of memory."]
        );
        let known = ou_testkit::ScanWarnings::read()?;
        let warning = &result.warnings[0];
        assert_eq!(known.key_of(warning), Some("searchDocumentsOutOfMemory"));
        Ok(())
    }

    /// A password as it should be kept.
    const HASHED: &str = "0123456789abcdef0123456789abcdef";

    /// A cluster, and how a scan of it goes.
    #[derive(Clone)]
    struct Cluster {
        /// The name and the status of an index, and the password in its one document. The cluster
        /// fails to read an index without it.
        indices: Vec<(&'static str, &'static str, Option<&'static str>)>,
        /// How it answers when it is asked for its data streams.
        streams: StatusCode,
        exclusions: &'static str,
        max_tables: usize,
        max_bytes: u64,
    }

    impl Cluster {
        /// One more scan: the fields that are known to hold passwords after it.
        async fn scan(&self, state: &mut Map<String, Value>) -> Result<Vec<String>, String> {
            let listed: Vec<Value> = self
                .indices
                .iter()
                .map(|(name, status, _)| {
                    let documents = (*status == "open").then_some(1);
                    json!({ "index": name, "status": status, "docs.count": documents })
                })
                .collect();
            let listed = Value::Array(listed).to_string();
            let (streams, indices) = (self.streams, self.indices.clone());
            let read = move |Path(index): Path<String>| {
                let held = indices.iter().find(|(name, ..)| *name == index);
                let password = held.and_then(|(_, _, password)| *password);
                let hit = json!({ "_source": { "password": password } });
                let answer = match password {
                    Some(_) => (StatusCode::OK, json!({ "hits": { "hits": [hit] } })),
                    None => (StatusCode::BAD_GATEWAY, json!({ "error": "no shard" })),
                };
                async move { (answer.0, answer.1.to_string()) }
            };
            let app = Router::new()
                .route("/", get(|| async { "{}" }))
                .route("/_cat/indices", get(move || async move { listed }))
                .route("/_data_stream", get(move || async move { streams }))
                .route("/{index}/_search", get(read));
            let (addr, server) = spawn_router(app).await?;
            let soon = Utc::now() + ChronoDuration::minutes(5);
            let scan = sample_search_store(
                "Elasticsearch",
                &format!("http://{addr}"),
                &LocalhostGuard,
                "Private",
                &[self.exclusions.to_string()],
                Some(state),
                &make_setup(self.max_tables, 10, self.max_bytes, soon, false, false),
            )
            .await?;
            server.abort();
            *state = scan.next_state.unwrap_or_default();
            let mut fields = scan.plaintext_password_fields;
            state.insert(PASSWORD_FIELDS_KEY.to_string(), json!(fields));
            fields.sort_unstable();
            Ok(fields)
        }
    }

    #[tokio::test]
    async fn passwords_count_until_their_index_is_read_without_them() -> Result<(), String> {
        let mut cluster = Cluster {
            indices: vec![
                ("accounts", "open", Some("sunflower 7")),
                ("billing", "open", Some(HASHED)),
                ("customers", "open", Some("tulip 8")),
            ],
            streams: StatusCode::NOT_FOUND,
            exclusions: "",
            max_tables: 10,
            max_bytes: 10,
        };
        let mut state = Map::new();
        for known in [
            &["accounts › password"][..],
            // The index with them is left to a later scan.
            &["accounts › password"][..],
            &["accounts › password", "customers › password"][..],
        ] {
            assert_eq!(cluster.scan(&mut state).await?, known);
        }

        // They are hashed, and the scan that comes to their index sees it.
        cluster.indices[0].2 = Some(HASHED);
        let left = ["customers › password"];
        assert_eq!(cluster.scan(&mut state).await?, left);

        // No room, a limit on the indices, and one that cannot be read or was closed.
        cluster.max_bytes = 100_000;
        let changed = |change: fn(&mut Cluster)| {
            let mut changed = cluster.clone();
            change(&mut changed);
            changed
        };
        for cluster in [
            changed(|cluster| cluster.max_bytes = 0),
            changed(|cluster| cluster.max_tables = 1),
            changed(|cluster| cluster.indices[2].2 = None),
            changed(|cluster| cluster.indices[2].1 = "close"),
        ] {
            assert_eq!(cluster.scan(&mut state).await?, left);
        }

        // It is read without them, is gone, or is left out by the exclusions.
        for cluster in [
            changed(|cluster| cluster.indices[2].2 = Some(HASHED)),
            changed(|cluster| cluster.indices.truncate(2)),
            changed(|cluster| cluster.exclusions = "cust*"),
            changed(|cluster| {
                cluster.exclusions = "customers.password";
                cluster.max_bytes = 0;
            }),
        ] {
            let known = cluster.scan(&mut state.clone()).await?;
            assert!(known.is_empty(), "{known:?}");
        }

        // A data stream is there while the cluster cannot say which it has.
        let stream = json!(["app-logs › password"]);
        let mut state = Map::from_iter([(PASSWORD_FIELDS_KEY.to_string(), stream)]);
        let busy = changed(|cluster| cluster.streams = StatusCode::SERVICE_UNAVAILABLE);
        let known = ["app-logs › password", "customers › password"];
        assert_eq!(busy.scan(&mut state).await?, known);
        assert_eq!(cluster.scan(&mut state).await?, left);
        Ok(())
    }
}
