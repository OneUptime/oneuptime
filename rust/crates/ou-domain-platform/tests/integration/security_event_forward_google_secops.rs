//! `SecurityEvents:ForwardSecurityEvents` to Google SecOps on the test PostgreSQL and ClickHouse:
//! OAuth2 service-account token exchange, UDM mapping & batching, loop prevention (skipping
//! imported `"Google SecOps"` and `"OneUptime setup test"` events), cursor advancement, and
//! partial-window resumption after a transient failure.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_domain_platform::security_event_forward::{
    forward_security_events, SETUP_TEST_PRODUCT_NAME,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::sync::watch;
use tokio::time::timeout;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const INSTANCE: &str = "projects/acme/locations/us/instances/inst-1";
const IMPORT_URL: &str =
    "https://us-chronicle.googleapis.com/v1alpha/projects/acme/locations/us/instances/inst-1/events:import";

fn service_account_json() -> TestResult<String> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "forwarder@acme.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

#[derive(Debug)]
struct FakeSecOpsTransport {
    fail_imports: Mutex<bool>,
    token_requests: Mutex<usize>,
    imported_batches: Mutex<Vec<Vec<Value>>>,
}

impl FakeSecOpsTransport {
    fn new() -> Self {
        Self {
            fail_imports: Mutex::new(false),
            token_requests: Mutex::new(0),
            imported_batches: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl DestinationTransport for FakeSecOpsTransport {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        if request.url == "https://oauth2.googleapis.com/token" {
            let mut count = self.token_requests.lock();
            *count += 1;
            return Ok(DestinationAnswer {
                status: 200,
                body: json!({
                    "access_token": format!("secops-fwd-tok-{}", *count),
                    "expires_in": 3600,
                })
                .to_string(),
            });
        }
        assert_eq!(request.url, IMPORT_URL);
        if *self.fail_imports.lock() {
            return Ok(DestinationAnswer {
                status: 500,
                body: json!({ "error": { "code": 500, "message": "temporary backend error" } })
                    .to_string(),
            });
        }
        let parsed: Value = serde_json::from_str(&request.body).unwrap_or_default();
        let events: Vec<Value> = parsed["inlineSource"]["events"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|item| item["udm"].clone())
            .collect();
        self.imported_batches.lock().push(events);
        Ok(DestinationAnswer {
            status: 200,
            body: "{}".to_string(),
        })
    }
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Forward SecOps', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("forward-secops-{}", project.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

async fn insert_event(
    ch: &ClickHouseClient,
    project: Uuid,
    id: &str,
    created_at: DateTime<Utc>,
    extra: Value,
) -> TestResult {
    let mut row = json!({
        "_id": id,
        "createdAt": format_clickhouse_datetime(created_at),
        "retentionDate": format_clickhouse_datetime(created_at + Duration::days(15)),
        "projectId": project.to_string(),
        "time": format_clickhouse_datetime64(created_at - Duration::seconds(2)),
        "eventUid": format!("uid-{id}"),
        "categoryUid": 1,
        "categoryName": "System Activity",
        "classUid": 0,
        "className": "Security Event",
        "activityName": "",
        "severityId": 2,
        "severityName": "Low",
        "statusName": "Failure",
        "message": format!("msg-{id}"),
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "ruleId": "",
        "ruleName": "",
        "mitreTactics": [],
        "mitreTechniques": [],
        "principalUser": "",
        "principalHost": "",
        "principalIp": "",
        "principalProcess": "",
        "processName": "",
        "processPath": "",
        "processCommandLine": "",
        "parentProcessName": "",
        "parentProcessPath": "",
        "parentProcessCommandLine": "",
        "targetUser": "",
        "targetHost": "",
        "targetIp": "",
        "targetPort": 0,
        "targetResource": "",
        "observables": [],
        "attributes": {},
    });
    if let (Some(dst), Some(src)) = (row.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let body = format!("{row}\n");
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn forwards_udm_events_skips_imported_and_setup_test_and_advances_cursor() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let project = seed_project(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "forward-secops-test-encryption-secret-01234".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let cursor_start = Utc::now() - Duration::minutes(5);
    let event_time = cursor_start + Duration::minutes(1);
    let key = service_account_json()?;
    let dest_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "SecurityEventDestination"
               ("version", "projectId", "name", "provider", "config", "secrets", "sendScope",
                "isEnabled", "cursor", "createdByActorType")
           VALUES (1, $1, 'Google SecOps', 'google-secops', $2, $3, 'all-events',
                   true, $4, 'System')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({ "region": "us", "instanceResourceName": INSTANCE }))
    .bind(json!({ "serviceAccountJson": key }).to_string())
    .bind(cursor_start.to_rfc3339_opts(SecondsFormat::Millis, true))
    .fetch_one(&pool)
    .await?;

    // 1) SSH login -> USER_LOGIN
    insert_event(
        &ch,
        project,
        "00000000-0000-7000-8000-000000000001",
        event_time,
        json!({
            "classUid": 3002,
            "className": "Authentication",
            "activityName": "Logon",
            "principalUser": "admin",
            "principalIp": "203.0.113.7",
            "targetHost": "web-01",
        }),
    )
    .await?;
    // 2) Sysmon process injection -> PROCESS_INJECTION
    insert_event(
        &ch,
        project,
        "00000000-0000-7000-8000-000000000002",
        event_time + Duration::seconds(1),
        json!({
            "classUid": 1007,
            "className": "Process Activity",
            "activityName": "Inject",
            "vendorName": "Microsoft",
            "productName": "Sysmon",
            "principalHost": "wkstn-01",
            "principalProcess": "loader.exe -q",
            "processName": "lsass.exe",
            "processPath": "C:\\Windows\\System32\\lsass.exe",
        }),
    )
    .await?;
    // 3) Imported from Google SecOps -> MUST NOT loop back
    insert_event(
        &ch,
        project,
        "00000000-0000-7000-8000-000000000003",
        event_time + Duration::seconds(2),
        json!({
            "productName": "Google SecOps",
            "vendorName": "Google",
        }),
    )
    .await?;
    // 4) Setup test event -> MUST NOT be forwarded
    insert_event(
        &ch,
        project,
        "00000000-0000-7000-8000-000000000004",
        event_time + Duration::seconds(3),
        json!({
            "productName": SETUP_TEST_PRODUCT_NAME,
        }),
    )
    .await?;

    let transport = FakeSecOpsTransport::new();
    let summary = forward_security_events(&deps, &transport, StdDuration::from_secs(60)).await?;
    assert_eq!(
        (
            summary.destinations,
            summary.sent,
            summary.rejected,
            summary.failed
        ),
        (1, 2, 0, 0)
    );
    assert_eq!(*transport.token_requests.lock(), 1);

    let batches = transport.imported_batches.lock().clone();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].len(), 2);
    assert_eq!(batches[0][0]["metadata"]["eventType"], json!("USER_LOGIN"));
    assert_eq!(
        batches[0][0]["metadata"]["productLogId"],
        json!("uid-00000000-0000-7000-8000-000000000001")
    );
    assert_eq!(
        batches[0][1]["metadata"]["eventType"],
        json!("PROCESS_INJECTION")
    );
    assert_eq!(
        batches[0][1]["target"]["process"]["file"]["names"],
        json!(["lsass.exe"])
    );

    let row = sqlx::query(
        r#"SELECT "cursor", "lastError", "lastSentAt", "lastSendResult"
           FROM "SecurityEventDestination" WHERE "_id" = $1"#,
    )
    .bind(dest_id)
    .fetch_one(&pool)
    .await?;
    let next_cursor: String = row.try_get("cursor")?;
    assert_ne!(
        next_cursor,
        cursor_start.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastSentAt")?
        .is_some());
    let send_result: Value = row.try_get("lastSendResult")?;
    assert_eq!(send_result["sent"], json!(2));
    assert_eq!(send_result["rejected"], json!(0));
    assert_eq!(send_result["failure"], json!(""));

    // Second run with no new settled events sends nothing.
    let summary2 = forward_security_events(&deps, &transport, StdDuration::from_secs(60)).await?;
    assert_eq!((summary2.sent, summary2.failed), (0, 0));
    assert_eq!(transport.imported_batches.lock().len(), 1);

    // A failure keeps the cursor at the window start and records lastError; recovery delivers it.
    let later_cursor = Utc::now() - Duration::minutes(2);
    sqlx::query(
        r#"UPDATE "SecurityEventDestination" SET "cursor" = $2, "lastSendResult" = NULL WHERE "_id" = $1"#,
    )
    .bind(dest_id)
    .bind(later_cursor.to_rfc3339_opts(SecondsFormat::Millis, true))
    .execute(&pool)
    .await?;
    insert_event(
        &ch,
        project,
        "00000000-0000-7000-8000-000000000005",
        later_cursor + Duration::seconds(30),
        json!({ "message": "after failure" }),
    )
    .await?;
    *transport.fail_imports.lock() = true;
    let failed_summary =
        forward_security_events(&deps, &transport, StdDuration::from_secs(60)).await?;
    assert_eq!((failed_summary.sent, failed_summary.failed), (0, 1));
    let err_row = sqlx::query(
        r#"SELECT "cursor", "lastError", "lastSendResult" FROM "SecurityEventDestination" WHERE "_id" = $1"#,
    )
    .bind(dest_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        err_row.try_get::<String, _>("cursor")?,
        later_cursor.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    let err_send_result: Value = err_row.try_get("lastSendResult")?;
    assert_eq!(err_send_result["partialWindowProcessed"], json!(0));
    assert!(err_row
        .try_get::<Option<String>, _>("lastError")?
        .unwrap_or_default()
        .contains("HTTP 500"));

    // Recover and run again: the unsent event is now delivered.
    *transport.fail_imports.lock() = false;
    let recovered = forward_security_events(&deps, &transport, StdDuration::from_secs(60)).await?;
    assert_eq!((recovered.sent, recovered.failed), (1, 0));
    assert_eq!(transport.imported_batches.lock().len(), 2);
    assert_eq!(
        transport.imported_batches.lock()[1][0]["metadata"]["description"],
        json!("after failure")
    );
    Ok(())
}

/// Takes what it is sent, but answers at the address of project 0 only once 20 events were taken
/// at others.
#[derive(Debug)]
struct OneSiemWaits {
    taken: watch::Sender<usize>,
}

#[async_trait]
impl DestinationTransport for OneSiemWaits {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        if request.url.starts_with("https://siem-0.") {
            let mut taken = self.taken.subscribe();
            let of_the_others = taken.wait_for(|taken| *taken >= 20);
            if timeout(StdDuration::from_secs(20), of_the_others)
                .await
                .is_err()
            {
                return Err("it did not answer".to_string());
            }
        } else {
            self.taken.send_modify(|taken| *taken += 1);
        }
        Ok(DestinationAnswer {
            status: 200,
            body: json!({ "text": "Success", "code": 0 }).to_string(),
        })
    }
}

/// #17337: the SIEM of the project that has waited longest does not answer. The events of the 20
/// others are sent meanwhile.
#[tokio::test]
async fn a_siem_that_does_not_answer_holds_up_only_its_own_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let cursor = Utc::now() - Duration::minutes(5);
    for number in 0..21 {
        let project = seed_project(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "SecurityEventDestination"
                   ("version", "projectId", "name", "provider", "config", "secrets", "sendScope",
                    "isEnabled", "cursor", "lastAttemptAt", "createdByActorType")
               VALUES (1, $1, 'Splunk', 'splunk', $2, '{"hecToken":"made-up"}', 'all-events',
                       true, $3, $4, 'System')"#,
        )
        .bind(project)
        .bind(json!({ "hecUrl": format!("https://siem-{number}.example.com:8088") }))
        .bind(cursor.to_rfc3339_opts(SecondsFormat::Millis, true))
        .bind(cursor + Duration::seconds(number))
        .execute(&pool)
        .await?;
        let id = Uuid::new_v4().to_string();
        insert_event(&ch, project, &id, cursor + Duration::minutes(1), json!({})).await?;
    }
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch);
    let (taken, _) = watch::channel(0);
    let transport = OneSiemWaits { taken };
    let summary = forward_security_events(&deps, &transport, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.destinations, summary.sent, summary.failed),
        (21, 21, 0),
        "{summary:?}"
    );
    Ok(())
}

#[derive(Debug)]
struct TokenFailureTransport {
    status: u16,
    body: String,
}

#[async_trait]
impl DestinationTransport for TokenFailureTransport {
    async fn post(&self, _request: DestinationRequest) -> Result<DestinationAnswer, String> {
        Ok(DestinationAnswer {
            status: self.status,
            body: self.body.clone(),
        })
    }
}

/// Covers every `GoogleSecOps::access_token` failure branch: Google JSON error, non-Google HTTP
/// error, non-JSON 200 body, non-object JSON 200 body, and missing `access_token`.
#[tokio::test]
async fn google_secops_token_exchange_reports_each_error_and_malformed_body_shape() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let key = service_account_json()?;

    let cases = [
        (
            400u16,
            json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature." })
                .to_string(),
            "Google token exchange failed (HTTP 400)",
        ),
        (
            502u16,
            "upstream bad gateway".to_string(),
            "Google token exchange failed (HTTP 502)",
        ),
        (
            200u16,
            "not-json".to_string(),
            "Google token exchange returned a non-JSON body.",
        ),
        (
            200u16,
            "[1,2,3]".to_string(),
            "Google token exchange returned a body that is not a JSON object.",
        ),
        (
            200u16,
            "{}".to_string(),
            "Google token exchange returned no access_token.",
        ),
    ];

    for (index, (status, body, expected_error)) in cases.into_iter().enumerate() {
        let project = seed_project(&pool).await?;
        let cursor_start = Utc::now() - Duration::minutes(5);
        let dest_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "SecurityEventDestination"
                   ("version", "projectId", "name", "provider", "config", "secrets", "sendScope",
                    "isEnabled", "cursor", "createdByActorType")
               VALUES (1, $1, 'Google SecOps', 'google-secops', $2, $3, 'all-events',
                       true, $4, 'System')
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(json!({ "region": "us", "instanceResourceName": INSTANCE }))
        .bind(json!({ "serviceAccountJson": key }).to_string())
        .bind(cursor_start.to_rfc3339_opts(SecondsFormat::Millis, true))
        .fetch_one(&pool)
        .await?;

        insert_event(
            &ch,
            project,
            &format!("00000000-0000-7000-8000-00000000010{index}"),
            cursor_start + Duration::minutes(1),
            json!({ "classUid": 3002, "principalUser": "alice" }),
        )
        .await?;

        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            )),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_clickhouse(ch.clone());
        let transport = TokenFailureTransport { status, body };
        let summary =
            forward_security_events(&deps, &transport, StdDuration::from_secs(60)).await?;
        assert!(summary.failed >= 1, "case {index}: {summary:?}");

        let last_error: Option<String> = sqlx::query_scalar(
            r#"SELECT "lastError" FROM "SecurityEventDestination" WHERE "_id" = $1"#,
        )
        .bind(dest_id)
        .fetch_one(&pool)
        .await?;
        let last_error = last_error.unwrap_or_default();
        assert!(
            last_error.contains(expected_error),
            "case {index}: expected {expected_error:?} in {last_error:?}"
        );
        assert!(
            !last_error.contains("BEGIN PRIVATE KEY"),
            "case {index}: private key leaked in {last_error:?}"
        );
    }
    Ok(())
}
