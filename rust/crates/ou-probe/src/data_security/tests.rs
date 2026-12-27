use super::search_sampler::*;
use super::*;
use crate::test_support::serve;
use axum::{
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::IntoResponse,
    routing::any,
    Json, Router,
};
use ou_data_classifier::ner_model::{
    build_synthetic_test_model_files, load_name_address_recognizer_unverified, EntityRecognizer,
    ModelBudget, ModelStoreBudget, CONFIG_FILE_NAME, MODEL_FILE_NAME, VOCABULARY_FILE_NAME,
};
use ou_data_classifier::recognized_entity::RecognizedEntity;
use parking_lot::Mutex;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const STORE_ID: &str = "66666666-6666-4666-8666-666666666666";

#[test]
fn validates_env_var_names_and_normalizes_allowed_values() {
    assert!(is_valid_probe_connection_variable("CUSTOMERS_DB_URL"));
    assert!(is_valid_probe_connection_variable(&"A".repeat(64)));
    assert!(!is_valid_probe_connection_variable(&"A".repeat(65)));
    assert!(!is_valid_probe_connection_variable("customers_db_url"));
    assert!(!is_valid_probe_connection_variable("1_CUSTOMERS_DB"));
    assert!(!is_valid_probe_connection_variable("PROBE_KEY"));
    assert!(!is_valid_probe_connection_variable("REGISTER_PROBE_KEY"));
    assert!(!is_valid_probe_connection_variable("ONEUPTIME_SECRET"));
    assert!(!is_valid_probe_connection_variable("ALL_PROXY"));
    assert!(!is_valid_probe_connection_variable("NO_PROXY"));
    assert!(!is_valid_probe_connection_variable("SSL_CERT_FILE"));
    assert!(!is_valid_probe_connection_variable("SSL_CERT_DIR"));
    assert!(!is_valid_probe_connection_variable("RUST_LOG"));
    assert!(!is_valid_probe_connection_variable("AWS_SECRET_ACCESS_KEY"));
    assert!(!is_valid_probe_connection_variable("AWS_SESSION_TOKEN"));
    assert!(!is_valid_probe_connection_variable("AZURE_CLIENT_SECRET"));
    assert!(!is_valid_probe_connection_variable("GCP_PROJECT"));
    assert!(!is_valid_probe_connection_variable(
        "GOOGLE_APPLICATION_CREDENTIALS"
    ));
    assert!(!is_valid_probe_connection_variable(
        "KUBERNETES_SERVICE_HOST"
    ));
    assert!(!is_valid_probe_connection_variable("LD_PRELOAD"));
    assert!(!is_valid_probe_connection_variable("PATH"));
    assert!(!is_valid_probe_connection_variable("1DB"));
    assert!(!is_valid_probe_connection_variable("DB-URL"));

    let mut normalized: Vec<String> =
        normalize_allowed_values(&["4111 1111 1111 1111".to_string()])
            .into_iter()
            .collect();
    normalized.sort();
    assert_eq!(normalized, vec!["4111 1111 1111 1111", "4111111111111111"]);
}

#[test]
fn scrubs_database_and_search_api_key_secrets_from_errors() {
    let db_conn = "postgresql://reader:Probe0nly-Secret@db.internal:5432/app";
    let db_secrets = connection_secrets(db_conn);
    let msg = sanitize_error_message(
        &format!("Could not connect to the database: connect ECONNREFUSED using {db_conn}"),
        &db_secrets,
    );
    assert!(msg.contains("ECONNREFUSED"));
    assert!(!msg.contains("Probe0nly-Secret"));

    let api_key_url = "https://search.internal:9200?api_key=Key1d-Probe0nly:Key-Probe0nly-Value";
    let encoded =
        base64::engine::general_purpose::STANDARD.encode("Key1d-Probe0nly:Key-Probe0nly-Value");
    let search_secrets = search_connection_secrets(api_key_url);
    let search_msg = sanitize_error_message(
        &format!("The cluster refused ApiKey {encoded} from {api_key_url}"),
        &search_secrets,
    );
    assert!(search_msg.contains("The cluster refused"));
    assert!(!search_msg.contains("Probe0nly"));
    assert!(!search_msg.contains(&encoded));
}

#[test]
fn parses_search_connections_and_index_patterns_and_globs() -> TestResult {
    let url_conn = read_search_connection(
        "https://reader:pw%21@search.internal:9200/es/?verify_certificate=false",
    )?;
    assert_eq!(url_conn.base_url, "https://search.internal:9200/es");
    assert!(url_conn.is_https);
    assert!(url_conn.danger_accept_invalid_certs);
    assert!(url_conn
        .authorization
        .as_deref()
        .is_some_and(|a| a.starts_with("Basic ")));

    let json_conn = read_search_connection(
        r#"{"url":"https://search.internal:9200","apiKey":"id1:secret1","verifyCertificate":false}"#,
    )?;
    assert_eq!(json_conn.base_url, "https://search.internal:9200");
    assert!(json_conn
        .authorization
        .as_deref()
        .is_some_and(|a| a.starts_with("ApiKey ")));

    assert_eq!(to_index_pattern("logstash-2026.11.27"), "logstash-*");
    assert_eq!(to_index_pattern("orders"), "orders");
    assert!(matches_glob("audit-2026-11", "audit-*"));
    assert!(matches_glob("customers", "CUSTOMERS"));
    assert!(!matches_glob("orders", "audit-*"));
    Ok(())
}

#[tokio::test]
async fn reports_missing_and_reserved_variables_without_connecting() -> TestResult {
    let cas = TrustedCas::default();

    let missing = scan_store(
        &json!({
            "dataStoreId": STORE_ID,
            "kind": "PostgreSQL",
            "engine": "postgresql",
            "probeConnectionVariable": "MISSING_DB_URL",
        }),
        &|_| None,
        &cas,
    )
    .await
    .ok_or("expected report")?;
    assert!(missing.result.is_none());
    assert_eq!(
        missing.error.as_deref(),
        Some("The probe has no environment variable MISSING_DB_URL.")
    );

    for bad_var in [
        "customers_db_url",
        "PROBE_KEY",
        "REGISTER_PROBE_KEY",
        "ONEUPTIME_SECRET",
        "AZURE_CUSTOMERS_DB",
        "1DB",
        "DB-URL",
    ] {
        let report = scan_store(
            &json!({
                "dataStoreId": STORE_ID,
                "kind": "PostgreSQL",
                "engine": "postgresql",
                "probeConnectionVariable": bad_var,
            }),
            &|_| Some("postgres://u:secret@localhost/db".to_string()),
            &cas,
        )
        .await
        .ok_or("expected report")?;
        assert!(report.result.is_none());
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("The probe does not read the environment variable"),
            "expected refusal for {bad_var}, got {:?}",
            report.error
        );
    }
    Ok(())
}

#[tokio::test]
async fn scans_mock_elasticsearch_with_get_only_posture_and_classification() -> TestResult {
    #[derive(Clone, Default)]
    struct MockEs {
        methods: Arc<Mutex<Vec<(String, String)>>>,
    }
    let state = MockEs::default();
    let expected_auth = to_basic_authorization("reader", "EsSecretPassword!");
    let expected_auth_c = expected_auth.clone();

    let app = Router::new()
        .fallback(any(
            move |State(s): State<MockEs>,
                  method: Method,
                  headers: HeaderMap,
                  uri: axum::http::Uri| {
                let expected_auth = expected_auth_c.clone();
                async move {
                    assert_eq!(method, Method::GET, "search scanner must ONLY send GET");
                    let path = uri.path().to_string();
                    s.methods.lock().push((method.to_string(), path.clone()));

                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok());

                    // Unauthenticated exposure probe endpoints
                    if path == "/_security/_authenticate" {
                        return if auth == Some(expected_auth.as_str()) {
                            Json(json!({ "username": "reader" })).into_response()
                        } else {
                            (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" })))
                                .into_response()
                        };
                    }

                    if auth != Some(expected_auth.as_str()) {
                        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                    }

                    if path == "/" {
                        return Json(json!({
                            "version": { "number": "8.14.0" }
                        }))
                        .into_response();
                    }
                    if path == "/_cat/indices" {
                        return Json(json!([
                            { "index": "customers-2026.11.27", "status": "open", "docs.count": "10", "creation.date": "1732700000000" },
                            { "index": "audit-2026.11.27", "status": "open", "docs.count": "5", "creation.date": "1732700000000" },
                            { "index": ".kibana", "status": "open", "docs.count": "50", "creation.date": "1732700000000" }
                        ]))
                        .into_response();
                    }
                    if path == "/_data_stream" {
                        return Json(json!({ "data_streams": [] })).into_response();
                    }
                    if path.ends_with("/_mapping") {
                        return Json(json!({
                            "customers-2026.11.27": {
                                "mappings": {
                                    "properties": {
                                        "customer": {
                                            "properties": {
                                                "email": { "type": "keyword" },
                                                "emp_code": { "type": "keyword" }
                                            }
                                        },
                                        "password": { "type": "keyword" }
                                    }
                                }
                            }
                        }))
                        .into_response();
                    }
                    if path.ends_with("/_search") {
                        return Json(json!({
                            "hits": {
                                "hits": [
                                    { "_source": { "customer": { "email": "alice@acme.io", "emp_code": "EMP-123456" }, "password": "plain-password-1" } },
                                    { "_source": { "customer": { "email": "bob@acme.io", "emp_code": "EMP-654321" }, "password": "plain-password-2" } }
                                ]
                            }
                        }))
                        .into_response();
                    }
                    (StatusCode::NOT_FOUND, "not found").into_response()
                }
            },
        ))
        .with_state(state.clone());

    let addr = serve(app).await?;
    let search_url = format!("http://reader:EsSecretPassword!@{addr}");

    let work = json!({
        "dataStoreId": STORE_ID,
        "kind": "Elasticsearch",
        "engine": "search",
        "probeConnectionVariable": "SEARCH_URL",
        "exclusions": ["audit-*"],
        "customDataTypes": [{
            "dataTypeId": "custom:emp-id",
            "pattern": "EMP-[0-9]{6}",
            "keywords": ["employee"],
            "nameHints": ["emp code"]
        }],
        "fingerprintKey": "project-fp-key",
        "findNamesAndAddresses": false
    });

    let report = scan_store_with_policy(
        &work,
        &|k| (k == "SEARCH_URL").then(|| search_url.clone()),
        &TrustedCas::default(),
        &loopback_search_ssrf_policy(),
    )
    .await
    .ok_or("expected report")?;

    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let res = report.result.as_ref().ok_or("expected result")?;
    assert!(res.is_complete);
    assert_eq!(res.objects_read, 1);
    assert_eq!(res.rows_read, 2);
    // audit-* excluded, .kibana skipped, customers-2026.11.27 grouped as customers-*.
    assert_eq!(res.read_log, vec!["customers-* (customers-2026.11.27)"]);
    // Posture verified from Network with anonymousRead=false & encryptionInTransitEnforced=false (plain HTTP).
    let posture = res.posture.as_ref().ok_or("expected posture")?;
    assert_eq!(posture.read_from, "Network");
    assert_eq!(posture.anonymous_read, Some(Some(false)));
    assert_eq!(posture.encryption_in_transit_enforced, Some(Some(false)));
    // Email + custom employee ID found; plaintext password detected.
    assert!(res.locations.iter().any(|l| {
        l.location == format!("customers-*{LOCATION_SEPARATOR}customer.email")
            && l.location_kind == DataStoreLocationKind::Field
            && l.classifications
                .iter()
                .any(|c| c.found.data_type_id == "email-address")
    }));
    assert!(res.locations.iter().any(|l| {
        l.location == format!("customers-*{LOCATION_SEPARATOR}customer.emp_code")
            && l.classifications
                .iter()
                .any(|c| c.found.data_type_id == "custom:emp-id")
    }));
    assert_eq!(
        res.plaintext_password_fields,
        vec![format!("customers-*{LOCATION_SEPARATOR}password")]
    );
    // Raw values & credentials must NEVER appear in the serialized report!
    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains("EsSecretPassword"));
    assert!(!serialized.contains("alice@acme.io"));
    assert!(!serialized.contains("EMP-123456"));
    assert!(!serialized.contains("plain-password-1"));
    Ok(())
}

#[tokio::test]
async fn scans_real_postgres_classifies_pii_custom_shadow_and_never_leaks_raw_values() -> TestResult
{
    let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
        }
        return Ok(());
    };

    let schema = format!("ou_probe_ds_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&pg_url).await?;
    admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE SCHEMA \"{schema}\";
             CREATE TABLE \"{schema}\".\"customers\" (
                 id integer NOT NULL,
                 email text NOT NULL,
                 badge_code text NOT NULL,
                 password text NOT NULL,
                 notes text NOT NULL
             );
             CREATE TABLE \"{schema}\".\"excluded_logs\" (email text);
             INSERT INTO \"{schema}\".\"customers\" VALUES
                 (1, 'alice@acme.io', 'EMP-100001', 'sunflower-77', 'The customer asked about delivery for their order and was told it would arrive tomorrow morning.'),
                 (2, 'bob@acme.io', 'EMP-100002', 'tulip-88', 'Called back about the damaged parcel and confirmed a replacement shipment was sent via express.'),
                 (3, 'carol@acme.io', 'EMP-100003', 'daisy-99', 'Follow up note from support regarding order history and updated shipping instructions for next week.');
             INSERT INTO \"{schema}\".\"excluded_logs\" VALUES ('ignored@acme.io');"
        ))))
        .await?;

    let work = json!({
        "dataStoreId": STORE_ID,
        "kind": "PostgreSQL",
        "engine": "postgresql",
        "probeConnectionVariable": "LIVE_PG_DS_URL",
        "limits": {
            "maxRowsPerTable": 100,
            "maxTables": 500,
            "maxBytesTotal": 5_000_000,
            "timeLimitInSeconds": 120
        },
        "exclusions": [format!("{schema}.excluded_logs")],
        "customDataTypes": [{
            "dataTypeId": "custom:badge",
            "pattern": "EMP-[0-9]{6}",
            "keywords": ["badge"],
            "nameHints": ["badge code"]
        }],
        "disabledDataTypeIds": [],
        "allowedValues": [],
        "fingerprintKey": "pg-test-fingerprint-key",
        "findNamesAndAddresses": true,
        "shadowDataTypes": [{
            "key": "draft:badge",
            "definition": {
                "pattern": "EMP-[0-9]{6}",
                "nameHints": ["badge code"]
            }
        }]
    });

    let report_opt = scan_store(
        &work,
        &|k| (k == "LIVE_PG_DS_URL").then(|| pg_url.clone()),
        &TrustedCas::default(),
    )
    .await;

    let _ = admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
        ))))
        .await;
    let _ = admin.close().await;

    let report = report_opt.ok_or("expected report")?;
    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let res = report.result.as_ref().ok_or("expected result")?;
    assert!(res.is_complete);
    assert!(res.objects_read >= 1);
    assert!(res.rows_read >= 3);
    assert!(!res
        .read_log
        .iter()
        .any(|t| t == &format!("{schema}.excluded_logs")));

    let email_loc = format!("{schema}.customers.email");
    assert!(
        res.locations.iter().any(|l| {
            l.location == email_loc
                && l.location_kind == DataStoreLocationKind::Column
                && l.classifications
                    .iter()
                    .any(|c| c.found.data_type_id == "email-address")
        }),
        "expected email-address finding at {email_loc} in {:?}",
        res.locations
    );

    let badge_loc = format!("{schema}.customers.badge_code");
    assert!(
        res.locations.iter().any(|l| {
            l.location == badge_loc
                && l.classifications
                    .iter()
                    .any(|c| c.found.data_type_id == "custom:badge")
        }),
        "expected custom:badge finding at {badge_loc}"
    );

    assert!(res
        .plaintext_password_fields
        .contains(&format!("{schema}.customers.password")));
    assert!(res.fingerprints.contains_key("email-address"));
    assert!(res
        .shadow_counts
        .as_ref()
        .and_then(|m| m.get("draft:badge"))
        .is_some_and(|c| c.matched >= 3));
    assert!(
        res.warnings
            .iter()
            .any(|w| w
                == "Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this probe."),
        "expected exact model warning in {:?}",
        res.warnings
    );

    // Raw PII values and the DB connection URL must NEVER leave the probe!
    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains(&pg_url));
    assert!(!serialized.contains("alice@acme.io"));
    assert!(!serialized.contains("EMP-100001"));
    assert!(!serialized.contains("sunflower-77"));
    Ok(())
}

#[tokio::test]
async fn search_sampler_refuses_http_redirects_without_following() -> TestResult {
    let sentinel_hits = Arc::new(AtomicUsize::new(0));
    let sentinel_hits_bg = Arc::clone(&sentinel_hits);
    let sentinel_app = Router::new().route(
        "/secret",
        axum::routing::get(move || {
            let hits = Arc::clone(&sentinel_hits_bg);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, r#"{"cluster_name":"secret"}"#)
            }
        }),
    );
    let sentinel_addr = serve(sentinel_app).await?;
    let redirect_target = format!("http://{sentinel_addr}/secret");

    let redirect_app = Router::new().fallback(move || {
        let loc = redirect_target.clone();
        async move { (StatusCode::FOUND, [(axum::http::header::LOCATION, loc)], "") }
    });
    let redirect_addr = serve(redirect_app).await?;

    let es_url = format!("http://elastic:SearchSecretPw1@{redirect_addr}");
    let report = scan_store_with_policy(
        &json!({
            "dataStoreId": STORE_ID,
            "kind": "Elasticsearch",
            "engine": "search",
            "probeConnectionVariable": "ES_REDIRECT_URL",
            "fingerprintKey": "project-fp-key",
            "findNamesAndAddresses": false
        }),
        &|k| (k == "ES_REDIRECT_URL").then(|| es_url.clone()),
        &TrustedCas::default(),
        &loopback_search_ssrf_policy(),
    )
    .await
    .ok_or("expected scan report")?;

    let err = report
        .error
        .as_deref()
        .ok_or("expected redirect failure from elasticsearch sampler")?;
    assert!(
        err.contains("302") || err.contains("redirect"),
        "expected redirect error, got: {err}"
    );
    assert!(!err.contains("SearchSecretPw1"), "password leaked: {err}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        sentinel_hits.load(Ordering::SeqCst),
        0,
        "redirect target must never be contacted"
    );
    Ok(())
}

fn build_synthetic_probe_model_context() -> Result<ModelScanContext, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let vocab = [
        "[PAD]",
        "[UNK]",
        "[CLS]",
        "[SEP]",
        "[MASK]",
        "Ticket",
        "for",
        "Maria",
        "Gonzalez",
        "at",
        "14",
        "Calle",
        "Mayor",
        ",",
        "order",
        "delivered",
        "Alice",
        "Vance",
        "22",
        "Avenida",
        "Prado",
    ];
    let (config, onnx, vocab_txt) = build_synthetic_test_model_files(
        &vocab,
        &["Maria", "Alice"],
        &["Gonzalez", "Vance"],
        &["14", "22"],
        &["Calle", "Mayor", "Avenida", "Prado"],
    );
    std::fs::write(dir.path().join(CONFIG_FILE_NAME), config)?;
    std::fs::write(dir.path().join(MODEL_FILE_NAME), onnx)?;
    std::fs::write(dir.path().join(VOCABULARY_FILE_NAME), vocab_txt)?;
    let recognizer = load_name_address_recognizer_unverified(dir.path(), None)
        .map_err(|err| format!("failed to load synthetic ONNX model: {err}"))?;
    Ok(ModelScanContext {
        recognizer,
        budget: ModelBudget::new(60_000.0, 60_000.0),
    })
}

/// A model with an error in its code.
struct PanickingModel;

impl EntityRecognizer for PanickingModel {
    fn recognize(
        &self,
        _: &[String],
        _: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    }
}

#[tokio::test]
async fn a_scan_does_without_a_model_that_an_error_in_its_code_ended() {
    let model = ModelScanContext {
        recognizer: Arc::new(PanickingModel),
        budget: ModelBudget::new(60_000.0, 60_000.0),
    };
    let notes = FieldValue::Text("Ticket for Maria Gonzalez at 14 Calle Mayor".into());
    let fields = vec![("notes".to_string(), vec![notes], true)];
    let found = recognize_fields_probe_async(Some(&model), fields).await;
    assert!(found.is_none());
    assert_eq!(
        get_model_warnings(Some(&model), CONTENT_STORE_KEY),
        [
            "Names and street addresses in free text were not looked for: the model stopped \
             part-way through this scan."
        ]
    );
}

#[tokio::test]
async fn search_sampler_runs_synthetic_onnx_model_for_free_text_names_and_addresses() -> TestResult
{
    let app = Router::new().fallback(any(move |req: axum::extract::Request| async move {
        let path = req.uri().path().to_string();
        if path == "/" {
            return Json(json!({ "version": { "number": "8.14.0" } })).into_response();
        }
        if path == "/_cat/indices" {
            return Json(json!([
                { "index": "tickets-2026.11.27", "status": "open", "docs.count": "2", "creation.date": "1732700000000" }
            ]))
            .into_response();
        }
        if path == "/_data_stream" {
            return Json(json!({ "data_streams": [] })).into_response();
        }
        if path.ends_with("/_mapping") {
            return Json(json!({
                "tickets-2026.11.27": {
                    "mappings": {
                        "properties": {
                            "notes": { "type": "text" },
                            "status": { "type": "keyword" }
                        }
                    }
                }
            }))
            .into_response();
        }
        if path.ends_with("/_search") {
            return Json(json!({
                "hits": {
                    "hits": [
                        { "_source": { "notes": "Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered", "status": "closed" } },
                        { "_source": { "notes": "Ticket for Alice Vance at 22 Avenida Prado, order delivered", "status": "open" } }
                    ]
                }
            }))
            .into_response();
        }
        (StatusCode::NOT_FOUND, "not found").into_response()
    }));

    let addr = serve(app).await?;
    let search_url = format!("http://{addr}");
    let raw_work = json!({
        "dataStoreId": STORE_ID,
        "kind": "Elasticsearch",
        "engine": "search",
        "probeConnectionVariable": "SEARCH_NER_URL",
        "fingerprintKey": "project-fp-key",
        "findNamesAndAddresses": true
    });
    let work = read_probe_store_work(&raw_work).ok_or("expected parsed work")?;
    let model = build_synthetic_probe_model_context()?;

    let report = scan_parsed_store_with_model_and_policy(
        &work,
        &|k| (k == "SEARCH_NER_URL").then(|| search_url.clone()),
        &TrustedCas::default(),
        Some(model),
        &loopback_search_ssrf_policy(),
    )
    .await;

    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let res = report.result.as_ref().ok_or("expected result")?;
    assert!(res.warnings.is_empty(), "warnings: {:?}", res.warnings);

    let notes_loc = format!("tickets-*{LOCATION_SEPARATOR}notes");
    let loc = res
        .locations
        .iter()
        .find(|l| l.location == notes_loc)
        .ok_or_else(|| format!("expected findings at {notes_loc} in {:?}", res.locations))?;
    assert!(loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "person-name" && c.found_by_model));
    assert!(loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "postal-address" && c.found_by_model));
    assert!(!res.fingerprints.contains_key("person-name"));
    assert!(!res.fingerprints.contains_key("postal-address"));

    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains("Maria Gonzalez"));
    assert!(!serialized.contains("14 Calle Mayor"));
    assert!(!serialized.contains("Alice Vance"));
    assert!(!serialized.contains("22 Avenida Prado"));
    Ok(())
}

#[tokio::test]
async fn sql_sampler_runs_synthetic_onnx_model_on_real_postgres() -> TestResult {
    let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
        }
        return Ok(());
    };

    let schema = format!("ou_probe_ds_ner_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&pg_url).await?;
    admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE SCHEMA \"{schema}\";
             CREATE TABLE \"{schema}\".\"support_notes\" (
                 id integer NOT NULL,
                 notes text NOT NULL,
                 status text NOT NULL
             );
             INSERT INTO \"{schema}\".\"support_notes\" VALUES
                 (1, 'Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered', 'closed'),
                 (2, 'Ticket for Alice Vance at 22 Avenida Prado, order delivered', 'open');"
        ))))
        .await?;

    let raw_work = json!({
        "dataStoreId": STORE_ID,
        "kind": "PostgreSQL",
        "engine": "postgresql",
        "probeConnectionVariable": "PG_NER_URL",
        "fingerprintKey": "pg-ner-fp-key",
        "findNamesAndAddresses": true
    });
    let work = read_probe_store_work(&raw_work).ok_or("expected parsed work")?;
    let model = build_synthetic_probe_model_context()?;

    let report = scan_parsed_store_with_model_and_policy(
        &work,
        &|k| (k == "PG_NER_URL").then(|| pg_url.clone()),
        &TrustedCas::default(),
        Some(model),
        &probe_search_ssrf_policy(),
    )
    .await;

    let _ = admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
        ))))
        .await;
    let _ = admin.close().await;

    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let res = report.result.as_ref().ok_or("expected result")?;
    assert!(res.warnings.is_empty(), "warnings: {:?}", res.warnings);

    let notes_loc = format!("{schema}.support_notes.notes");
    let loc = res
        .locations
        .iter()
        .find(|l| l.location == notes_loc)
        .ok_or_else(|| format!("expected findings at {notes_loc} in {:?}", res.locations))?;
    assert!(loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "person-name" && c.found_by_model));
    assert!(loc
        .classifications
        .iter()
        .any(|c| c.found.data_type_id == "postal-address" && c.found_by_model));

    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains(&pg_url));
    assert!(!serialized.contains("Maria Gonzalez"));
    assert!(!serialized.contains("14 Calle Mayor"));
    assert!(!serialized.contains("Alice Vance"));
    assert!(!serialized.contains("22 Avenida Prado"));
    Ok(())
}

#[tokio::test]
async fn search_sampler_blocks_loopback_metadata_and_forbidden_targets_while_allowing_private_lan(
) -> TestResult {
    let sentinel_hits = Arc::new(AtomicUsize::new(0));
    let sentinel_hits_bg = Arc::clone(&sentinel_hits);
    let sentinel_app = Router::new().fallback(move || {
        let hits = Arc::clone(&sentinel_hits_bg);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, "{}")
        }
    });
    let sentinel_addr = serve(sentinel_app).await?;
    let loopback_url = format!("http://{sentinel_addr}");

    // Production `scan_store` must refuse loopback targets before sending any request.
    let report = scan_store(
        &json!({
            "dataStoreId": STORE_ID,
            "kind": "Elasticsearch",
            "engine": "search",
            "probeConnectionVariable": "SEARCH_SSRF_URL",
            "fingerprintKey": "project-fp-key",
            "findNamesAndAddresses": false
        }),
        &|k| (k == "SEARCH_SSRF_URL").then(|| loopback_url.clone()),
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected scan report")?;
    let err = report.error.as_deref().ok_or("expected SSRF refusal")?;
    assert!(
        err.contains("SSRF policy") || err.contains("disallowed"),
        "unexpected error: {err}"
    );
    assert_eq!(
        sentinel_hits.load(Ordering::SeqCst),
        0,
        "loopback search target must never be contacted"
    );

    let policy = probe_search_ssrf_policy();
    for forbidden in [
        "http://127.0.0.1:9200",
        "http://[::1]:9200",
        "http://localhost:9200",
        "http://localhost..:9200",
        "http://169.254.169.254:80",
        "http://168.63.129.16:80",
        "http://192.0.0.192:80",
        "http://100.100.100.200:80",
        "http://[fd00:ec2::254]:80",
        "http://[fd00:ec2::253]:80",
        "http://[fd20:ce::254]:80",
        "http://[::ffff:169.254.169.254]:80",
        "http://[64:ff9b::169.254.169.254]:80",
        "http://[2002:a9fe:a9fe::1]:80",
        "http://metadata.google.internal:80",
        "http://custom.google.internal:80",
        "http://0.0.0.0:9200",
    ] {
        let parsed = Url::parse(forbidden)?;
        assert!(
            resolve_and_pin_search_host(&parsed, &policy).await.is_err(),
            "expected SSRF refusal for {forbidden}"
        );
    }

    // Customer-network private LAN search clusters remain allowed on probes.
    for allowed in [
        "https://10.20.30.40:9200",
        "https://172.16.5.9:9200",
        "https://192.168.1.50:9200",
        "https://[fd12:3456::10]:9200",
    ] {
        let parsed = Url::parse(allowed)?;
        let ips = resolve_and_pin_search_host(&parsed, &policy).await?;
        assert_eq!(ips.len(), 1, "expected pinned IP for {allowed}");
    }
    Ok(())
}
