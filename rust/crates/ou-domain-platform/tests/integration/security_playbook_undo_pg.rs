//! Real PostgreSQL + mock product HTTP integration tests for external containment
//! undo via `POST /api/security-playbook-run/:runId/undo`:
//!
//! - Releases contained targets in Okta, CrowdStrike Falcon, Microsoft Defender,
//!   NeuVector (closing the controller session), Microsoft Entra ID, and Google Workspace
//!   (real RSA-SHA256 service account JWT).
//! - Marks the target `Undone` with the product's detail, writes Node's exact
//!   `targetUndoneMarkdown` timeline line on `SecurityCaseFeed`, and queues
//!   `SecurityCases:CheckResponseStepsNow`.
//! - Refuses non-reversible actions (`End Okta Sessions`), missing connections,
//!   already-undone targets, and external product errors without mutating the run.
use crate::common;
use crate::common::{send_json, TestResult};
use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::server_products::SERVER_PRODUCTS_ENV_VAR;
use ou_db_pg::{ModelEventEmitters, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_playbook_containment::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_jobs::PgJobQueue;
use ou_security::InMemoryRateLimitStore;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

const TEST_SECRET: &str = "playbook-undo-test-secret";
const STEP_CHECK_JOB: &str = "SecurityCases:CheckResponseStepsNow";

type Handler = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

struct ScriptedTransport {
    calls: Mutex<Vec<(String, String, String)>>,
    handler: Handler,
}

impl fmt::Debug for ScriptedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptedTransport").finish_non_exhaustive()
    }
}

impl ScriptedTransport {
    fn new(handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        })
    }

    fn recorded(&self) -> Vec<(String, String, String)> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ConnectorTransport for ScriptedTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let body = match &request.body {
            None => String::new(),
            Some(HttpBody::Text(s)) => s.clone(),
            Some(HttpBody::Form(pairs)) => pairs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
        };
        self.calls
            .lock()
            .push((request.method.to_string(), request.url.clone(), body));
        Ok((self.handler)(&request))
    }
}

fn ok_json(value: Value) -> HttpResponse {
    HttpResponse::new(200, value.to_string(), BTreeMap::new())
}

fn status_json(status: u16, value: Value) -> HttpResponse {
    HttpResponse::new(status, value.to_string(), BTreeMap::new())
}

fn test_google_service_account_json() -> TestResult<String> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)
        .map_err(|e| format!("generate RSA key: {e:?}"))?;
    let der = key
        .as_der()
        .map_err(|e| format!("encode PKCS8 DER: {e:?}"))?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "client_email": "oneuptime@acme.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string())
}

async fn seed_connection(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    provider: &str,
    config: Value,
    secrets: Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let encrypted = encrypt(&secrets.to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection"
           ("_id", "version", "projectId", "name", "provider", "config", "secrets", "alertingOnly", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, $5, $6, false, true)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(provider)
    .bind(config)
    .bind(encrypted)
    .execute(pool)
    .await?;
    Ok(id)
}

struct SeedRun<'a> {
    project: Uuid,
    case_id: Uuid,
    playbook_name: &'a str,
    action: &'a str,
    connection_id: Uuid,
    entity_type: &'a str,
    target_value: &'a str,
}

async fn seed_run(pool: &PgPool, spec: SeedRun<'_>) -> TestResult<Uuid> {
    let run_id = Uuid::new_v4();
    let steps = json!([{
        "id": "step-1",
        "action": spec.action,
        "config": { "connectionId": spec.connection_id.to_string() },
    }]);
    let step_results = json!([{
        "stepId": "step-1",
        "action": spec.action,
        "status": "Succeeded",
        "targets": [{
            "type": spec.entity_type,
            "value": spec.target_value,
            "reason": "Grouped On",
            "state": "Done",
            "detail": "contained",
        }],
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun"
           ("_id", "version", "projectId", "securityCaseId", "playbookName", "trigger",
            "status", "currentStepIndex", "steps", "stepResults")
           VALUES ($1, 1, $2, $3, $4, 'Manual', 'Succeeded', 1, $5, $6)"#,
    )
    .bind(run_id)
    .bind(spec.project)
    .bind(spec.case_id)
    .bind(spec.playbook_name)
    .bind(steps)
    .bind(step_results)
    .execute(pool)
    .await?;
    Ok(run_id)
}

#[tokio::test]
async fn undo_releases_contained_targets_across_all_six_products_and_refuses_invalid_cases(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Undo Lab', $2)"#,
    )
    .bind(project)
    .bind(format!("undo-{}", project.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, 'ops@acme.com', 'Ops', $2)"#,
    )
    .bind(user)
    .bind(format!("u-{}", user.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
           VALUES ($1, 1, $2, 'Open', 'open', '#6366f1', 1, true)"#,
    )
    .bind(status_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"#,
    )
    .bind(priority_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
           ("_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix", "title", "source", "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 7, 'SEC-7', 'Undo case', 'Detection', $3, $4)"#,
    )
    .bind(case_id)
    .bind(project)
    .bind(status_id)
    .bind(priority_id)
    .execute(&pool)
    .await?;

    let fail_okta = Arc::new(Mutex::new(false));
    let fail_okta_clone = Arc::clone(&fail_okta);
    let transport = ScriptedTransport::new(move |req| {
        if *fail_okta_clone.lock() && req.url.contains("okta.com") {
            return status_json(500, json!({ "errorSummary": "Okta temporary outage" }));
        }
        if req.url.contains("okta.com") && req.method == Method::GET {
            ok_json(
                json!({ "id": "00u-1", "status": "SUSPENDED", "profile": { "login": "alice@acme.com" } }),
            )
        } else if req.url.ends_with("/oauth2/token")
            || req.url.contains("/oauth2/v2.0/token")
            || req.url == "https://oauth2.googleapis.com/token"
        {
            ok_json(json!({ "access_token": "tok-1" }))
        } else if req.url.contains("/devices/queries/devices/v1") {
            ok_json(json!({ "resources": ["aid-1"] }))
        } else if req.url.contains("/api/machines?") {
            ok_json(json!({ "value": [{ "id": "m-1", "computerDnsName": "web-01" }] }))
        } else if req.method == Method::POST && req.url.ends_with("/v1/auth") {
            ok_json(json!({ "token": { "token": "nv-tok" } }))
        } else if req.method == Method::GET && req.url.contains("/v1/workload?") {
            ok_json(
                json!({ "workloads": [{ "id": "pod-1", "name": "api", "domain": "prod", "state": "quarantined" }] }),
            )
        } else if req.url.contains("graph.microsoft.com") && req.method == Method::GET {
            ok_json(
                json!({ "id": "eid-1", "userPrincipalName": "alice@acme.com", "accountEnabled": false }),
            )
        } else if req.url.contains("admin.googleapis.com") && req.method == Method::GET {
            ok_json(json!({ "id": "gw-1", "primaryEmail": "alice@acme.com", "suspended": true }))
        } else {
            ok_json(json!({}))
        }
    });

    let env = EnvSource::from_pairs([(SERVER_PRODUCTS_ENV_VAR, r#"{"securityEvents":true}"#)]);
    let config = PlatformConfig {
        encryption_secret: TEST_SECRET.to_owned(),
        token_signing_key: TEST_SECRET.to_owned(),
        ..PlatformConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(256)),
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let cache = Arc::new(LocalCacheBackend::new(256));
    let state = Arc::new(
        PlatformDomainState::for_server(
            config,
            store,
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::clone(&cache),
            ModelEventEmitters::recording(),
            &env,
        )
        .with_hooked_service(Arc::clone(&service))
        .with_security_connections(
            SecurityConnections::new(deps).with_transport(transport.clone()),
        ),
    );
    let app = common::router(Arc::clone(&state));

    let project_str = project.to_string();
    let user_str = user.to_string();
    let headers = common::member_headers(&user_str, &project_str, "SecurityAdmin");

    let okta_conn = seed_connection(
        &pool,
        project,
        "Acme Okta",
        "okta",
        json!({ "orgUrl": "https://acme.okta.com" }),
        json!({ "apiToken": "okta-sec" }),
    )
    .await?;
    let cs_conn = seed_connection(
        &pool,
        project,
        "Falcon",
        "crowdstrike-falcon",
        json!({ "cloud": "us-1" }),
        json!({ "clientId": "c", "clientSecret": "s" }),
    )
    .await?;
    let def_conn = seed_connection(
        &pool,
        project,
        "Defender",
        "microsoft-defender-xdr",
        json!({ "tenantId": "t", "clientId": "c", "cloud": "public" }),
        json!({ "clientSecret": "s" }),
    )
    .await?;
    let nv_conn = seed_connection(
        &pool,
        project,
        "neuvector",
        "neuvector",
        json!({ "controllerUrl": "https://nv.internal:10443", "username": "admin" }),
        json!({ "password": "nv-sec" }),
    )
    .await?;
    let entra_conn = seed_connection(
        &pool,
        project,
        "Entra",
        "microsoft-entra-id",
        json!({ "tenantId": "t", "clientId": "c", "cloud": "public" }),
        json!({ "clientSecret": "s" }),
    )
    .await?;
    let gw_conn = seed_connection(
        &pool,
        project,
        "Workspace",
        "google-workspace",
        json!({ "adminEmail": "admin@acme.com" }),
        json!({ "serviceAccountJson": test_google_service_account_json()? }),
    )
    .await?;

    // Exercise all 6 external product undo flows.
    let cases = [
        (
            "Suspend Okta User",
            okta_conn,
            "User",
            "alice@acme.com",
            "unsuspended",
        ),
        (
            "Contain CrowdStrike Host",
            cs_conn,
            "Host",
            "web-01",
            "containment lifted",
        ),
        (
            "Isolate Defender Device",
            def_conn,
            "Host",
            "web-01",
            "released from isolation",
        ),
        (
            "Quarantine NeuVector Workload",
            nv_conn,
            "Container",
            "prod/api",
            "released from quarantine",
        ),
        (
            "Disable Entra ID User",
            entra_conn,
            "User",
            "alice@acme.com",
            "enabled",
        ),
        (
            "Suspend Google Workspace User",
            gw_conn,
            "User",
            "alice@acme.com",
            "unsuspended",
        ),
    ];

    let mut okta_run = Uuid::nil();
    for (action, conn, kind, value, expected_detail) in cases {
        let run_id = seed_run(
            &pool,
            SeedRun {
                project,
                case_id,
                playbook_name: "Account containment",
                action,
                connection_id: conn,
                entity_type: kind,
                target_value: value,
            },
        )
        .await?;
        if action == "Suspend Okta User" {
            okta_run = run_id;
        }
        let resp = send_json(
            &app,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/undo"),
            &headers,
            &json!({ "stepId": "step-1", "value": value }),
        )
        .await?;
        assert_eq!(
            resp.status,
            StatusCode::OK,
            "action={action} body={:?}",
            resp.json()
        );
        let body = resp.json()?;
        assert_eq!(body["state"], "Undone");
        assert_eq!(body["detail"], expected_detail);
    }

    // Verify exact Node targetUndoneMarkdown timeline entry & step-check job queued.
    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ResponseAction'
           ORDER BY "createdAt" ASC"#,
    )
    .bind(case_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(feeds.len(), 6);
    assert_eq!(
        feeds[0],
        "↩️ Unsuspend the user in Okta: `alice@acme.com` unsuspended, undoing step 1 (Suspend the user in Okta) of playbook **Account containment**."
    );
    let checks: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(STEP_CHECK_JOB)
    .fetch_one(&pool)
    .await?;
    assert!(checks >= 1);

    // Verify all 6 external release HTTP calls actually went out (including NeuVector session close).
    let calls = transport.recorded();
    assert!(calls
        .iter()
        .any(|(m, u, _)| m == "POST" && u.ends_with("/users/00u-1/lifecycle/unsuspend")));
    assert!(calls
        .iter()
        .any(|(m, u, _)| m == "POST" && u.contains("action_name=lift_containment")));
    assert!(calls.iter().any(|(m, u, b)| m == "POST"
        && u.ends_with("/api/machines/m-1/unisolate")
        && b.contains("SEC-7")));
    assert!(calls.iter().any(|(m, u, b)| m == "PATCH"
        && u.ends_with("/v1/workload/pod-1")
        && b.contains("\"quarantine\":false")));
    assert!(calls
        .iter()
        .any(|(m, u, _)| m == "DELETE" && u.ends_with("/v1/auth")));
    assert!(calls.iter().any(|(m, u, b)| m == "PATCH"
        && u.ends_with("/v1.0/users/eid-1")
        && b.contains("\"accountEnabled\":true")));
    assert!(calls.iter().any(|(m, u, b)| m == "PUT"
        && u.ends_with("/users/gw-1")
        && b.contains("\"suspended\":false")));

    // Already undone target refuses with 400.
    let again = send_json(
        &app,
        Method::POST,
        &format!("/api/security-playbook-run/{okta_run}/undo"),
        &headers,
        &json!({ "stepId": "step-1", "value": "alice@acme.com" }),
    )
    .await?;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        again.json()?["message"],
        "alice@acme.com was already released: undone."
    );

    // Non-reversible action (`End Okta Sessions`) refuses cleanly.
    let non_rev_run = seed_run(
        &pool,
        SeedRun {
            project,
            case_id,
            playbook_name: "Sessions",
            action: "End Okta Sessions",
            connection_id: okta_conn,
            entity_type: "User",
            target_value: "alice@acme.com",
        },
    )
    .await?;
    let non_rev = send_json(
        &app,
        Method::POST,
        &format!("/api/security-playbook-run/{non_rev_run}/undo"),
        &headers,
        &json!({ "stepId": "step-1", "value": "alice@acme.com" }),
    )
    .await?;
    assert_eq!(non_rev.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        non_rev.json()?["message"],
        "Nothing undoes \"End the user's Okta sessions\": what it did cannot be taken back."
    );

    // Missing connection refuses in Node's exact words.
    let missing_conn_run = seed_run(
        &pool,
        SeedRun {
            project,
            case_id,
            playbook_name: "Missing conn",
            action: "Suspend Okta User",
            connection_id: Uuid::new_v4(),
            entity_type: "User",
            target_value: "alice@acme.com",
        },
    )
    .await?;
    let missing_resp = send_json(
        &app,
        Method::POST,
        &format!("/api/security-playbook-run/{missing_conn_run}/undo"),
        &headers,
        &json!({ "stepId": "step-1", "value": "alice@acme.com" }),
    )
    .await?;
    assert_eq!(missing_resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_resp.json()?["message"],
        "The connection this step acted through no longer exists. Release it in the product itself."
    );

    // Product 500 refuses and keeps target state `Done`.
    *fail_okta.lock() = true;
    let err_run = seed_run(
        &pool,
        SeedRun {
            project,
            case_id,
            playbook_name: "Outage",
            action: "Suspend Okta User",
            connection_id: okta_conn,
            entity_type: "User",
            target_value: "alice@acme.com",
        },
    )
    .await?;
    let err_resp = send_json(
        &app,
        Method::POST,
        &format!("/api/security-playbook-run/{err_run}/undo"),
        &headers,
        &json!({ "stepId": "step-1", "value": "alice@acme.com" }),
    )
    .await?;
    assert_eq!(err_resp.status, StatusCode::BAD_REQUEST);
    let err_msg = err_resp.json()?["message"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(
        err_msg.starts_with("Unsuspend the user in Okta did not work for alice@acme.com:")
            && err_msg.contains("Okta temporary outage"),
        "err_msg={err_msg}"
    );
    let step_results: Value =
        sqlx::query_scalar(r#"SELECT "stepResults" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(err_run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(step_results[0]["targets"][0]["state"], "Done");

    Ok(())
}
