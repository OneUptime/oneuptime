//! End-to-end PostgreSQL + mock product/cloud HTTP integration tests for
//! external containment/undo playbook steps and cloud data store response steps
//! (`SecurityPlaybooks:RunPlaybook`, #14511):
//!
//! - Okta (`Suspend Okta User`, `Unsuspend Okta User`, `End Okta Sessions`)
//!   with approval gate, target narrowing, protected-entity withholding,
//!   `AlreadyDone`, `NotFound` failure, and `SecurityCases:CheckResponseStepsNow`.
//! - CrowdStrike Falcon (`Contain CrowdStrike Host`, `Lift CrowdStrike Containment`)
//!   and Microsoft Defender (`Isolate Defender Device` full & selective, `Release Defender Device`).
//! - NeuVector (`Quarantine NeuVector Workload`, `Unquarantine NeuVector Workload`,
//!   `share_ns_with` pod resolution, bare-name ambiguity failure, session close),
//!   Microsoft Entra ID (`Disable`, `Sign Out`, `Enable` with mail fallback),
//!   and Google Workspace (`Suspend`, `Sign Out`, `Unsuspend` with RSA JWT signing).
//! - Cloud Data Store response (`Block Data Store Public Access` and
//!   `Revoke Data Store Sharing`) against a local mock AWS S3 + RDS HTTP server,
//!   including `isPublicByDesign` skipping, unsupported store filtering, and empty-case skipping.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_playbook_containment::{
    AwsKeys, Clouds, ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use ou_domain_platform::security_playbook_decision::{decide_step, StepDecision};
use ou_domain_security::executors::SecurityResponseExecutor;
use ou_domain_security::playbook::engine::{execute_run_with, RUN_PLAYBOOK_JOB};
use ou_jobs::PgJobQueue;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Handler = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

const SECRET: &str = "playbook-containment-test-secret";
const STEP_CHECK_JOB: &str = "SecurityCases:CheckResponseStepsNow";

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

struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    project: Uuid,
    ben: Uuid,
    ana_props: InteractionProps,
    open_status: Uuid,
    high_priority: Uuid,
}

async fn setup_world(pool: &PgPool) -> TestResult<World> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let messaging = Arc::new(NotPortedWorkspaceMessaging);
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), messaging.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let mut deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(256)),
    );
    deps.workspace_messaging = Arc::new(NotPortedWorkspaceMessaging);
    deps.env = Arc::new(EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", SECRET),
        ("HOST", "oneuptime.test"),
    ]));

    let [project, ana, ben, team_admin, team_member, open_status, high_priority] =
        [(); 7].map(|()| Uuid::new_v4());

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Containment Lab', $2)"#,
    )
    .bind(project)
    .bind(format!("containment-{}", project.simple()))
    .execute(pool)
    .await?;

    for (id, name, email, team, perm) in [
        (
            ana,
            "Ana Admin",
            "ana@acme.com",
            team_admin,
            "SecurityAdmin",
        ),
        (
            ben,
            "Ben Approver",
            "ben@acme.com",
            team_member,
            "SecurityMember",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(email)
        .bind(name)
        .bind(format!("u-{}", id.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(team)
        .bind(project)
        .bind(perm)
        .bind(format!("t-{}", team.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, false, 'All')"#,
        )
        .bind(project)
        .bind(team)
        .bind(perm)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES (gen_random_uuid(), $1, $2, $3, TRUE, 1)"#,
        )
        .bind(project)
        .bind(team)
        .bind(id)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
           VALUES ($1, 1, $2, 'Open', 'open', '#6366f1', 1, true)"#,
    )
    .bind(open_status)
    .bind(project)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"#,
    )
    .bind(high_priority)
    .bind(project)
    .execute(pool)
    .await?;

    let ana_props =
        props_of_person_in_project(pool, &ana.to_string(), &project.to_string()).await?;

    Ok(World {
        pool: pool.clone(),
        deps,
        project,
        ben,
        ana_props,
        open_status,
        high_priority,
    })
}

impl World {
    async fn create_case(
        &self,
        number: &str,
        title: &str,
        grouping_key: &str,
        entities: Value,
    ) -> TestResult<Uuid> {
        let case_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCase"
               ("_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix", "title",
                "source", "groupingKey", "entities", "securityCaseStatusId", "securityCasePriorityId")
               VALUES ($1, 1, $2, 1, $3, $4, 'Detection', $5, $6, $7, $8)"#,
        )
        .bind(case_id)
        .bind(self.project)
        .bind(number)
        .bind(title)
        .bind(grouping_key)
        .bind(entities)
        .bind(self.open_status)
        .bind(self.high_priority)
        .execute(&self.pool)
        .await?;
        Ok(case_id)
    }

    async fn add_detection(
        &self,
        case_id: Uuid,
        group_value: &str,
        entities: Value,
    ) -> TestResult<()> {
        sqlx::query(
            r#"INSERT INTO "SecurityDetection"
               ("_id", "version", "projectId", "securityCaseId", "title", "ruleName", "severity",
                "source", "fingerprint", "groupValue", "entities", "firstSeenAt", "lastSeenAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'Test detection', 'Test rule', 'High',
                       'Rule', $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(self.project)
        .bind(case_id)
        .bind(format!("fp-{}", Uuid::new_v4().simple()))
        .bind(group_value)
        .bind(entities)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn create_connection(
        &self,
        name: &str,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> TestResult<Uuid> {
        let tbl = find_table("SecurityEventConnection").ok_or("SecurityEventConnection table")?;
        let data = Map::from_iter([
            ("projectId".to_owned(), json!(self.project.to_string())),
            ("name".to_owned(), json!(name)),
            ("provider".to_owned(), json!(provider)),
            ("config".to_owned(), config),
            ("secrets".to_owned(), json!(secrets.to_string())),
            ("alertingOnly".to_owned(), json!(false)),
            ("isEnabled".to_owned(), json!(true)),
        ]);
        let row = self
            .deps
            .service
            .create(tbl, data, &InteractionProps::root(), Vec::new())
            .await?;
        let id = row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("connection _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn create_playbook(&self, name: &str, steps: Value) -> TestResult<Uuid> {
        let tbl = find_table("SecurityPlaybook").ok_or("SecurityPlaybook table")?;
        let data = Map::from_iter([
            ("projectId".to_owned(), json!(self.project.to_string())),
            ("name".to_owned(), json!(name)),
            ("trigger".to_owned(), json!("Manual")),
            ("isEnabled".to_owned(), json!(true)),
            ("steps".to_owned(), steps),
        ]);
        let row = self
            .deps
            .service
            .create(tbl, data, &self.ana_props, Vec::new())
            .await?;
        let id = row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("playbook _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn start_run(&self, case_id: Uuid, playbook_id: Uuid) -> TestResult<Uuid> {
        let tbl = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun table")?;
        let data = Map::from_iter([
            ("projectId".to_owned(), json!(self.project.to_string())),
            ("securityCaseId".to_owned(), json!(case_id.to_string())),
            (
                "securityPlaybookId".to_owned(),
                json!(playbook_id.to_string()),
            ),
        ]);
        let row = self
            .deps
            .service
            .create(tbl, data, &self.ana_props, Vec::new())
            .await?;
        let id = row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("run _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn run_row(&self, run_id: Uuid) -> TestResult<(String, i64, Vec<Value>, Option<String>)> {
        let row: (String, i32, Option<Value>, Option<String>) = sqlx::query_as(
            r#"SELECT "status", "currentStepIndex", "stepResults", "errorMessage"
               FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?;
        let results = row
            .2
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        Ok((row.0, i64::from(row.1), results, row.3))
    }

    async fn feed_lines(
        &self,
        case_id: Uuid,
        event_type: &str,
    ) -> TestResult<Vec<(String, Option<String>)>> {
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown"
               FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = $2
               ORDER BY "createdAt" ASC"#,
        )
        .bind(case_id)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    async fn queued_jobs(&self, job_name: &str) -> TestResult<i64> {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1"#,
        )
        .bind(job_name)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }
}

fn step_json(id: &str, action: &str, config: Value, requires_approval: Option<bool>) -> Value {
    let mut obj = Map::from_iter([
        ("id".to_owned(), json!(id)),
        ("action".to_owned(), json!(action)),
        ("config".to_owned(), config),
    ]);
    if let Some(req) = requires_approval {
        obj.insert("requiresApproval".to_owned(), json!(req));
        if !req {
            obj.insert(
                "approvalTurnedOff".to_owned(),
                json!({
                    "byUserId": "0b1c7c1e-93a1-4ad9-9d52-0f2f0d1e4a11",
                    "at": "2026-10-10T00:00:00.000Z"
                }),
            );
        }
    }
    Value::Object(obj)
}

#[tokio::test]
async fn okta_suspend_approval_narrowing_protected_already_done_end_sessions_and_unsuspend(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool).await?;

    let case_id = w
        .create_case(
            "SEC-101",
            "Suspicious Okta sign-ins",
            "entity:alice@acme.com",
            json!([
                { "type": "User", "value": "alice@acme.com" },
                { "type": "User", "value": "bob@acme.com" },
                { "type": "User", "value": "ceo@acme.com" },
            ]),
        )
        .await?;
    w.add_detection(
        case_id,
        "bob@acme.com",
        json!([{ "type": "User", "value": "bob@acme.com" }]),
    )
    .await?;
    w.add_detection(
        case_id,
        "ceo@acme.com",
        json!([{ "type": "User", "value": "ceo@acme.com" }]),
    )
    .await?;

    // Protect ceo@acme.com so it is withheld before approval and never sent to Okta.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity"
           ("_id", "version", "projectId", "entityType", "value", "description")
           VALUES (gen_random_uuid(), 1, $1, 'User', 'ceo@acme.com', 'Executive account')"#,
    )
    .bind(w.project)
    .execute(&pool)
    .await?;

    let okta_conn = w
        .create_connection(
            "Acme Okta",
            "okta",
            json!({ "orgUrl": "https://acme.okta.com" }),
            json!({ "apiToken": "okta-api-tok" }),
        )
        .await?;

    let transport = ScriptedTransport::new(|req| {
        if req.method == Method::GET && req.url.ends_with("/users/alice%40acme.com") {
            ok_json(
                json!({ "id": "00u-alice", "status": "ACTIVE", "profile": { "login": "alice@acme.com" } }),
            )
        } else if req.method == Method::GET && req.url.ends_with("/users/bob%40acme.com") {
            ok_json(
                json!({ "id": "00u-bob", "status": "ACTIVE", "profile": { "login": "bob@acme.com" } }),
            )
        } else {
            ok_json(json!({}))
        }
    });

    let playbook = w
        .create_playbook(
            "Okta Account Containment",
            json!([
                step_json(
                    "suspend",
                    "Suspend Okta User",
                    json!({ "connectionId": okta_conn.to_string() }),
                    None, // containment steps require approval by default
                ),
                step_json(
                    "sessions",
                    "End Okta Sessions",
                    json!({ "connectionId": okta_conn.to_string() }),
                    Some(false),
                ),
                step_json(
                    "unsuspend",
                    "Unsuspend Okta User",
                    json!({ "connectionId": okta_conn.to_string() }),
                    Some(false),
                ),
            ]),
        )
        .await?;

    let run_id = w.start_run(case_id, playbook).await?;
    // First pass: pauses at step 1 waiting for approval with proposed targets & ceo Protected.
    execute_run_with(&w.deps, run_id, Some(transport.clone()), None).await?;
    let (status, index, results, _) = w.run_row(run_id).await?;
    assert_eq!(status, "Waiting for Approval");
    assert_eq!(index, 0);
    assert!(
        transport.recorded().is_empty(),
        "must not call Okta before approval"
    );
    let proposed: Vec<&str> = results[0]["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["state"] == "Proposed")
        .filter_map(|t| t["value"].as_str())
        .collect();
    assert_eq!(proposed, vec!["alice@acme.com", "bob@acme.com"]);
    let protected: Vec<&str> = results[0]["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["state"] == "Protected")
        .filter_map(|t| t["value"].as_str())
        .collect();
    assert_eq!(protected, vec!["ceo@acme.com"]);

    // Ben approves ONLY alice@acme.com, leaving bob@acme.com out.
    let kept = vec!["alice@acme.com".to_owned()];
    let ben = props_of_person_in_project(&pool, &w.ben.to_string(), &w.project.to_string()).await?;
    decide_step(
        &pool,
        None,
        &StepDecision {
            project_id: w.project,
            run_id,
            user_id: w.ben,
            approved: true,
            comment: "Contain alice only",
            targets: Some(&kept),
            expected: None,
            from: None,
            audit: Some((w.deps.service.as_ref(), &ben)),
        },
    )
    .await?;

    // Second pass via SecurityResponseExecutor (exercising the real worker job handler too).
    let executor =
        SecurityResponseExecutor::new(w.deps.clone()).with_containment_transport(transport.clone());
    let spec = find_job_spec(RUN_PLAYBOOK_JOB, false).ok_or("RunPlaybook spec")?;
    let ctx = WorkerJobContext::new(
        RUN_PLAYBOOK_JOB,
        spec.queue,
        json!({ "data": { "runId": run_id.to_string() } }),
        JobDeadline::with_timeout(Duration::from_secs(60)),
    );
    executor.execute(spec, &ctx).await?;

    let (status, index, results, err) = w.run_row(run_id).await?;
    assert_eq!(status, "Succeeded", "err={err:?}");
    assert_eq!(index, 3);

    // Step 1: alice Done ("suspended"), bob Left Out, ceo Protected.
    let s1_targets = results[0]["targets"].as_array().ok_or("s1 targets")?;
    let target_by_value = |val: &str| {
        s1_targets
            .iter()
            .find(|t| t["value"] == val)
            .cloned()
            .unwrap_or(Value::Null)
    };
    let alice_t = target_by_value("alice@acme.com");
    let bob_t = target_by_value("bob@acme.com");
    let ceo_t = target_by_value("ceo@acme.com");
    assert_eq!(alice_t["state"], "Done");
    assert_eq!(alice_t["detail"], "suspended");
    assert_eq!(bob_t["state"], "Left Out");
    assert_eq!(ceo_t["state"], "Protected");

    // Step 2: End Okta Sessions ran DELETE .../sessions for alice (and bob since step 2 wasn't narrowed).
    let calls = transport.recorded();
    assert!(calls
        .iter()
        .any(|(m, u, _)| m == "POST" && u.ends_with("/users/00u-alice/lifecycle/suspend")));
    assert!(
        calls
            .iter()
            .any(|(m, u, _)| m == "DELETE"
                && u.contains("/users/00u-alice/sessions?oauthTokens=true"))
    );
    // Step 3: Unsuspend saw ACTIVE (from our mock GET) -> AlreadyDone ("not suspended")!
    assert_eq!(results[2]["status"], "Succeeded");
    assert_eq!(results[2]["targets"][0]["state"], "Already Done");
    assert_eq!(results[2]["targets"][0]["detail"], "not suspended");

    // Never sent ceo@acme.com to Okta.
    assert!(!calls.iter().any(|(_, u, _)| u.contains("ceo")));

    // Timeline recorded ResponseAction lines with bulleted target details, and queued step check.
    let feed = w.feed_lines(case_id, "ResponseAction").await?;
    assert!(feed.len() >= 3, "feed={feed:?}");
    assert!(feed[0]
        .0
        .contains("Suspend the user in Okta: done for `alice@acme.com`."));
    let details = feed[0].1.as_deref().unwrap_or("");
    assert!(
        details.contains("`alice@acme.com`: suspended"),
        "details={details}"
    );
    assert!(
        details.contains("`bob@acme.com`: left out by the approver"),
        "details={details}"
    );
    assert!(
        details.contains("`ceo@acme.com`: protected"),
        "details={details}"
    );
    assert!(w.queued_jobs(STEP_CHECK_JOB).await? >= 1);

    Ok(())
}

#[tokio::test]
async fn crowdstrike_and_defender_contain_isolate_selective_and_release_hosts() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool).await?;

    let case_id = w
        .create_case(
            "SEC-202",
            "Lateral movement on web-01",
            "entity:web-01.corp",
            json!([{ "type": "Host", "value": "web-01.corp" }]),
        )
        .await?;

    let cs_conn = w
        .create_connection(
            "Falcon Prod",
            "crowdstrike-falcon",
            json!({ "cloud": "us-1", "clientId": "falcon-client-01" }),
            json!({ "clientSecret": "cs-secret" }),
        )
        .await?;
    let def_conn = w
        .create_connection(
            "Defender Prod",
            "microsoft-defender-xdr",
            json!({
                "tenantId": "11111111-1111-4111-8111-111111111111",
                "clientId": "22222222-2222-4222-8222-222222222222",
                "cloud": "public"
            }),
            json!({ "clientSecret": "def-secret" }),
        )
        .await?;

    let transport = ScriptedTransport::new(|req| {
        if req.url.ends_with("/oauth2/token") || req.url.contains("/oauth2/v2.0/token") {
            ok_json(json!({ "access_token": "tok-1" }))
        } else if req.url.contains("/devices/queries/devices/v1") {
            ok_json(json!({ "resources": ["aid-web-1"] }))
        } else if req.url.contains("/devices/entities/devices-actions/v2") {
            ok_json(json!({ "resources": [] }))
        } else if req.url.contains("/api/machines?") {
            ok_json(json!({ "value": [{ "id": "m-web-1", "computerDnsName": "web-01.corp" }] }))
        } else {
            ok_json(json!({ "id": "act-1" }))
        }
    });

    let playbook = w
        .create_playbook(
            "Host Containment",
            json!([
                step_json(
                    "cs-contain",
                    "Contain CrowdStrike Host",
                    json!({ "connectionId": cs_conn.to_string() }),
                    Some(false),
                ),
                step_json(
                    "def-isolate",
                    "Isolate Defender Device",
                    json!({ "connectionId": def_conn.to_string(), "isolationType": "Selective" }),
                    Some(false),
                ),
                step_json(
                    "cs-lift",
                    "Lift CrowdStrike Containment",
                    json!({ "connectionId": cs_conn.to_string() }),
                    Some(false),
                ),
                step_json(
                    "def-release",
                    "Release Defender Device",
                    json!({ "connectionId": def_conn.to_string() }),
                    Some(false),
                ),
            ]),
        )
        .await?;

    let run_id = w.start_run(case_id, playbook).await?;
    execute_run_with(&w.deps, run_id, Some(transport.clone()), None).await?;

    let (status, index, results, err) = w.run_row(run_id).await?;
    assert_eq!(status, "Succeeded", "err={err:?}");
    assert_eq!(index, 4);
    assert_eq!(results[0]["targets"][0]["detail"], "contained");
    assert_eq!(results[1]["targets"][0]["detail"], "isolated (selective)");
    assert_eq!(results[2]["targets"][0]["detail"], "containment lifted");
    assert_eq!(
        results[3]["targets"][0]["detail"],
        "released from isolation"
    );

    let calls = transport.recorded();
    assert!(calls.iter().any(|(m, u, b)| m == "POST"
        && u.contains("action_name=contain")
        && b.contains("aid-web-1")));
    assert!(calls.iter().any(|(m, u, b)| m == "POST"
        && u.ends_with("/api/machines/m-web-1/isolate")
        && b.contains("\"IsolationType\":\"Selective\"")
        && b.contains("SEC-202")));
    assert!(calls
        .iter()
        .any(|(m, u, _)| m == "POST" && u.contains("action_name=lift_containment")));
    assert!(calls.iter().any(|(m, u, b)| m == "POST"
        && u.ends_with("/api/machines/m-web-1/unisolate")
        && b.contains("SEC-202")));

    Ok(())
}

#[tokio::test]
async fn neuvector_entra_id_google_workspace_and_failure_stops_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool).await?;

    // 1. NeuVector container ID -> parent pod resolution + session close + unquarantine.
    let nv_case = w
        .create_case(
            "SEC-301",
            "Cryptominer in container",
            "entity:abcdef123456",
            json!([{ "type": "Container", "value": "abcdef123456" }]),
        )
        .await?;
    let nv_conn = w
        .create_connection(
            "NeuVector Prod",
            "neuvector",
            json!({ "controllerUrl": "https://198.51.100.10:10443", "username": "admin" }),
            json!({ "password": "nv-secret" }),
        )
        .await?;

    let nv_transport = ScriptedTransport::new(|req| {
        if req.method == Method::POST && req.url.ends_with("/v1/auth") {
            ok_json(json!({ "token": { "token": "nv-sess-1" } }))
        } else if req.method == Method::GET && req.url.ends_with("/v1/workload/abcdef123456") {
            ok_json(
                json!({ "workload": { "id": "abcdef123456", "name": "app", "domain": "prod", "state": "discover", "share_ns_with": "pod-uid-9" } }),
            )
        } else if req.method == Method::GET && req.url.ends_with("/v1/workload/pod-uid-9") {
            ok_json(
                json!({ "workload": { "id": "pod-uid-9", "name": "api-pod", "domain": "prod", "state": "discover" } }),
            )
        } else {
            ok_json(json!({}))
        }
    });

    let nv_pb = w
        .create_playbook(
            "NeuVector Quarantine",
            json!([
                step_json(
                    "nv-q",
                    "Quarantine NeuVector Workload",
                    json!({ "connectionId": nv_conn.to_string() }),
                    Some(false),
                ),
                step_json(
                    "nv-u",
                    "Unquarantine NeuVector Workload",
                    json!({ "connectionId": nv_conn.to_string() }),
                    Some(false),
                ),
            ]),
        )
        .await?;
    let nv_run = w.start_run(nv_case, nv_pb).await?;
    execute_run_with(&w.deps, nv_run, Some(nv_transport.clone()), None).await?;
    let (status, _, results, err) = w.run_row(nv_run).await?;
    assert_eq!(status, "Succeeded", "err={err:?}");
    assert_eq!(results[0]["targets"][0]["detail"], "quarantined");
    assert_eq!(results[1]["targets"][0]["state"], "Already Done");
    assert_eq!(results[1]["targets"][0]["detail"], "not quarantined");
    let nv_calls = nv_transport.recorded();
    assert!(nv_calls.iter().any(|(m, u, b)| m == "PATCH"
        && u.ends_with("/v1/workload/pod-uid-9")
        && b.contains("\"quarantine\":true")));
    assert!(nv_calls
        .iter()
        .any(|(m, u, _)| m == "DELETE" && u.ends_with("/v1/auth")));

    // 2. NeuVector ambiguous bare pod name -> fails step and stops run before subsequent note.
    let ambig_case = w
        .create_case(
            "SEC-302",
            "Ambiguous pod",
            "entity:api",
            json!([{ "type": "Container", "value": "api" }]),
        )
        .await?;
    let ambig_transport = ScriptedTransport::new(|req| {
        if req.method == Method::POST && req.url.ends_with("/v1/auth") {
            ok_json(json!({ "token": { "token": "nv-sess-2" } }))
        } else if req.method == Method::GET && req.url.contains("/v1/workload?") {
            ok_json(json!({
                "workloads": [
                    { "id": "p1", "name": "api", "domain": "prod", "state": "discover" },
                    { "id": "p2", "name": "api", "domain": "staging", "state": "discover" },
                ]
            }))
        } else {
            ok_json(json!({}))
        }
    });
    let ambig_pb = w
        .create_playbook(
            "Ambiguous Quarantine",
            json!([
                step_json(
                    "nv-q",
                    "Quarantine NeuVector Workload",
                    json!({ "connectionId": nv_conn.to_string() }),
                    Some(false),
                ),
                step_json(
                    "after",
                    "Add Case Note",
                    json!({ "note": "Should not run" }),
                    None
                ),
            ]),
        )
        .await?;
    let ambig_run = w.start_run(ambig_case, ambig_pb).await?;
    execute_run_with(&w.deps, ambig_run, Some(ambig_transport.clone()), None).await?;
    let (status, _, results, err) = w.run_row(ambig_run).await?;
    assert_eq!(status, "Failed");
    assert!(err
        .unwrap_or_default()
        .contains("matches 2 pods (prod, staging)"));
    assert_eq!(results[1]["status"], "Pending");

    // 3. Microsoft Entra ID (mail fallback) + Google Workspace (when openssl generates test RSA key).
    let user_case = w
        .create_case(
            "SEC-303",
            "Compromised SaaS user",
            "entity:dana@acme.com",
            json!([{ "type": "User", "value": "dana@acme.com" }]),
        )
        .await?;
    let entra_conn = w
        .create_connection(
            "Entra Prod",
            "microsoft-entra-id",
            json!({
                "tenantId": "11111111-1111-4111-8111-111111111111",
                "clientId": "33333333-3333-4333-8333-333333333333",
                "cloud": "public"
            }),
            json!({ "clientSecret": "entra-sec" }),
        )
        .await?;
    let entra_transport = ScriptedTransport::new(|req| {
        if req.url.contains("/oauth2/v2.0/token") {
            ok_json(json!({ "access_token": "e-tok" }))
        } else if req.method == Method::GET && req.url.contains("/users/dana%40acme.com") {
            status_json(
                404,
                json!({ "error": { "code": "Request_ResourceNotFound" } }),
            )
        } else if req.method == Method::GET && req.url.contains("filter=mail") {
            ok_json(
                json!({ "value": [{ "id": "eid-dana", "userPrincipalName": "dana_ext@acme.onmicrosoft.com", "accountEnabled": true }] }),
            )
        } else {
            ok_json(json!({}))
        }
    });
    let entra_pb = w
        .create_playbook(
            "Entra Containment",
            json!([
                step_json(
                    "e-dis",
                    "Disable Entra ID User",
                    json!({ "connectionId": entra_conn.to_string() }),
                    Some(false)
                ),
                step_json(
                    "e-out",
                    "Sign Out Entra ID User",
                    json!({ "connectionId": entra_conn.to_string() }),
                    Some(false)
                ),
                step_json(
                    "e-en",
                    "Enable Entra ID User",
                    json!({ "connectionId": entra_conn.to_string() }),
                    Some(false)
                ),
            ]),
        )
        .await?;
    let entra_run = w.start_run(user_case, entra_pb).await?;
    execute_run_with(&w.deps, entra_run, Some(entra_transport.clone()), None).await?;
    let (status, _, results, err) = w.run_row(entra_run).await?;
    assert_eq!(status, "Succeeded", "err={err:?}");
    assert_eq!(results[0]["targets"][0]["detail"], "disabled");
    assert_eq!(results[1]["targets"][0]["detail"], "signed out everywhere");
    assert_eq!(results[2]["targets"][0]["state"], "Already Done");
    assert!(entra_transport
        .recorded()
        .iter()
        .any(|(m, u, _)| m == "POST" && u.ends_with("/v1.0/users/eid-dana/revokeSignInSessions")));

    // 4. Google Workspace end-to-end when openssl is available to mint an ephemeral test RSA key.
    if let Ok(output) = Command::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
        ])
        .output()
    {
        if output.status.success() {
            let pem = String::from_utf8_lossy(&output.stdout).into_owned();
            let sa_json = json!({
                "type": "service_account",
                "client_email": "oneuptime@acme.iam.gserviceaccount.com",
                "private_key": pem,
                "token_uri": "https://oauth2.googleapis.com/token"
            })
            .to_string();
            let gw_conn = w
                .create_connection(
                    "Workspace Prod",
                    "google-workspace",
                    json!({ "adminEmail": "admin@acme.com" }),
                    json!({ "serviceAccountJson": sa_json }),
                )
                .await?;
            let gw_transport = ScriptedTransport::new(|req| {
                if req.url == "https://oauth2.googleapis.com/token" {
                    ok_json(json!({ "access_token": "gw-tok" }))
                } else if req.method == Method::GET && req.url.contains("/users/dana%40acme.com") {
                    ok_json(
                        json!({ "id": "gw-1", "primaryEmail": "dana@acme.com", "suspended": false }),
                    )
                } else {
                    ok_json(json!({}))
                }
            });
            let gw_pb = w
                .create_playbook(
                    "Workspace Containment",
                    json!([
                        step_json(
                            "g-sus",
                            "Suspend Google Workspace User",
                            json!({ "connectionId": gw_conn.to_string() }),
                            Some(false)
                        ),
                        step_json(
                            "g-out",
                            "Sign Out Google Workspace User",
                            json!({ "connectionId": gw_conn.to_string() }),
                            Some(false)
                        ),
                        step_json(
                            "g-un",
                            "Unsuspend Google Workspace User",
                            json!({ "connectionId": gw_conn.to_string() }),
                            Some(false)
                        ),
                    ]),
                )
                .await?;
            let gw_run = w.start_run(user_case, gw_pb).await?;
            execute_run_with(&w.deps, gw_run, Some(gw_transport.clone()), None).await?;
            let (status, _, results, err) = w.run_row(gw_run).await?;
            assert_eq!(status, "Succeeded", "err={err:?}");
            assert_eq!(results[0]["targets"][0]["detail"], "suspended");
            assert_eq!(results[1]["targets"][0]["detail"], "signed out everywhere");
            assert_eq!(results[2]["targets"][0]["state"], "Already Done");
            assert!(gw_transport
                .recorded()
                .iter()
                .any(|(m, u, _)| m == "POST" && u.ends_with("/users/gw-1/signOut")));
        }
    }

    // 5. Connection deleted after playbook was saved fails cleanly and stops the run before subsequent steps.
    let doomed_conn = w
        .create_connection(
            "Doomed Okta",
            "okta",
            json!({ "orgUrl": "https://doomed.okta.com" }),
            json!({ "apiToken": "tok" }),
        )
        .await?;
    let missing_pb = w
        .create_playbook(
            "Missing Connection",
            json!([
                step_json(
                    "missing",
                    "Suspend Okta User",
                    json!({ "connectionId": doomed_conn.to_string() }),
                    Some(false),
                ),
                step_json("after", "Add Case Note", json!({ "note": "Nope" }), None),
            ]),
        )
        .await?;
    sqlx::query(r#"UPDATE "SecurityEventConnection" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(doomed_conn)
        .execute(&pool)
        .await?;
    let missing_run = w.start_run(user_case, missing_pb).await?;
    execute_run_with(&w.deps, missing_run, Some(entra_transport), None).await?;
    let (status, _, results, err) = w.run_row(missing_run).await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        results[0]["error"],
        json!("The connection this step acts through no longer exists.")
    );
    assert_eq!(results[1]["status"], "Pending");
    assert!(err.unwrap_or_default().contains("no longer exists"));

    Ok(())
}

#[derive(Default)]
struct MockAwsState {
    pab_enabled: bool,
    snapshot_restore: Vec<String>,
    calls: Vec<(String, String)>,
}

async fn mock_aws_handler(
    State(state): State<Arc<Mutex<MockAwsState>>>,
    method: Method,
    Path((service, region, rest)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> impl IntoResponse {
    let body_text = String::from_utf8_lossy(&body).into_owned();
    let mut guard = state.lock();
    guard
        .calls
        .push((method.to_string(), format!("{service}/{region}/{rest}")));

    if service == "s3" && query.contains_key("publicAccessBlock") {
        if method == Method::GET {
            if guard.pab_enabled {
                return (
                    StatusCode::OK,
                    "<PublicAccessBlockConfiguration>\
                     <BlockPublicAcls>true</BlockPublicAcls>\
                     <IgnorePublicAcls>true</IgnorePublicAcls>\
                     <BlockPublicPolicy>true</BlockPublicPolicy>\
                     <RestrictPublicBuckets>true</RestrictPublicBuckets>\
                     </PublicAccessBlockConfiguration>",
                )
                    .into_response();
            }
            return (
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>Not found</Message></Error>",
            )
                .into_response();
        }
        if method == Method::PUT {
            guard.pab_enabled = true;
            return (StatusCode::OK, "").into_response();
        }
    }

    if service == "rds" {
        if body_text.contains("Action=DescribeDBSnapshotAttributes") {
            let vals: String = guard
                .snapshot_restore
                .iter()
                .map(|v| format!("<AttributeValue>{v}</AttributeValue>"))
                .collect();
            return (
                StatusCode::OK,
                format!(
                    "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult>\
                     <DBSnapshotAttributesResult><DBSnapshotAttributes>\
                     <DBSnapshotAttribute><AttributeName>restore</AttributeName>\
                     <AttributeValues>{vals}</AttributeValues></DBSnapshotAttribute>\
                     </DBSnapshotAttributes></DBSnapshotAttributesResult>\
                     </DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>"
                ),
            )
                .into_response();
        }
        if body_text.contains("Action=ModifyDBSnapshotAttribute") {
            let mut to_remove: Vec<String> = Vec::new();
            for pair in body_text.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k.starts_with("ValuesToRemove.AttributeValue.") {
                        to_remove.push(v.to_owned());
                    }
                }
            }
            guard.snapshot_restore.retain(|v| !to_remove.contains(v));
            return (StatusCode::OK, "<ModifyDBSnapshotAttributeResponse/>").into_response();
        }
    }

    (StatusCode::NOT_FOUND, "unhandled").into_response()
}

#[tokio::test]
async fn data_store_response_blocks_public_access_revokes_sharing_and_skips_public_by_design(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool).await?;

    let aws_state = Arc::new(Mutex::new(MockAwsState {
        pab_enabled: false,
        snapshot_restore: vec![
            "all".to_owned(),
            "222233334444".to_owned(),
            "999988887777".to_owned(),
        ],
        calls: Vec::new(),
    }));
    let app = Router::new()
        .route("/aws/{service}/{region}/{*rest}", any(mock_aws_handler))
        .route(
            "/aws/{service}/{region}/",
            any(
                |st: State<Arc<Mutex<MockAwsState>>>,
                 m: Method,
                 Path((s, r)): Path<(String, String)>,
                 q: Query<HashMap<String, String>>,
                 b: Bytes| async move {
                    mock_aws_handler(st, m, Path((s, r, String::new())), q, b).await
                },
            ),
        )
        .with_state(Arc::clone(&aws_state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let clouds = Arc::new(Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "SERVERKEY".to_owned(),
            secret_access_key: "SERVERSECRET".to_owned(),
            session_token: None,
        },
    )?);

    // Create CloudConnection through PgService so secrets are encrypted with SECRET.
    let cc_tbl = find_table("CloudConnection").ok_or("CloudConnection table")?;
    let cc_row = w
        .deps
        .service
        .create(
            cc_tbl,
            Map::from_iter([
                ("projectId".to_owned(), json!(w.project.to_string())),
                ("name".to_owned(), json!("aws-prod")),
                ("provider".to_owned(), json!("aws")),
                (
                    "config".to_owned(),
                    json!({
                        "authMethod": "aws-access-key",
                        "dataSecurity": "configuration",
                        "dataSecurityResponse": "block"
                    }),
                ),
                (
                    "secrets".to_owned(),
                    json!(json!({
                        "accessKeyId": "AKIA_TEST",
                        "secretAccessKey": "SECRET_TEST"
                    })
                    .to_string()),
                ),
                ("isEnabled".to_owned(), json!(true)),
            ]),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let conn_id = Uuid::parse_str(
        cc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("cloudConnection _id")?,
    )?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId")
           VALUES (gen_random_uuid(), 1, $1, 'prod', 'aws', '111122223333', $2),
                  (gen_random_uuid(), 1, $1, 'staging', 'aws', '222233334444', $2)"#,
    )
    .bind(w.project)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let [bucket_id, pub_design_id, rds_id, ddb_id] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "DataStore"
           ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
            "providerResourceId", "cloudAccountNumber", "region", "cloudConnectionId",
            "posture", "isPublicByDesign")
           VALUES
             ($1, 1, $5, 'customer-exports', 'aws:s3:b1', 'AWS S3 Bucket', 'aws',
              'arn:aws:s3:::customer-exports', '111122223333', 'us-east-1', $6, '{}'::jsonb, false),
             ($2, 1, $5, 'public-assets', 'aws:s3:b2', 'AWS S3 Bucket', 'aws',
              'arn:aws:s3:::public-assets', '111122223333', 'us-east-1', $6, '{}'::jsonb, true),
             ($3, 1, $5, 'orders-db', 'aws:rds:r1', 'AWS RDS Instance', 'aws',
              'arn:aws:rds:us-east-1:111122223333:db:orders-db', '111122223333', 'us-east-1', $6,
              '{"sharedSnapshotIds":["snap-orders-1"]}'::jsonb, false),
             ($4, 1, $5, 'sessions', 'aws:ddb:t1', 'AWS DynamoDB Table', 'aws',
              'arn:aws:dynamodb:us-east-1:111122223333:table/sessions', '111122223333', 'us-east-1', $6,
              '{}'::jsonb, false)"#,
    )
    .bind(bucket_id)
    .bind(pub_design_id)
    .bind(rds_id)
    .bind(ddb_id)
    .bind(w.project)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    // Case 1: S3 bucket + public-by-design bucket + RDS + DynamoDB.
    let case1 = w
        .create_case(
            "SEC-401",
            "Exposed cloud data stores",
            "entity:data-store:aws:s3:b1",
            json!([
                { "type": "Data Store", "value": "data-store:aws:s3:b1" },
                { "type": "Data Store", "value": "data-store:aws:s3:b2" },
                { "type": "Data Store", "value": "data-store:aws:rds:r1" },
                { "type": "Data Store", "value": "data-store:aws:ddb:t1" },
            ]),
        )
        .await?;
    let pb1 = w
        .create_playbook(
            "Close Data Stores",
            json!([
                step_json(
                    "block-pub",
                    "Block Data Store Public Access",
                    json!({}),
                    Some(false)
                ),
                step_json(
                    "revoke-share",
                    "Revoke Data Store Sharing",
                    json!({}),
                    Some(false)
                ),
            ]),
        )
        .await?;
    let run1 = w.start_run(case1, pb1).await?;
    execute_run_with(&w.deps, run1, None, Some(Arc::clone(&clouds))).await?;

    let (status, index, results, err) = w.run_row(run1).await?;
    assert_eq!(status, "Succeeded", "err={err:?}");
    assert_eq!(index, 2);
    assert_eq!(
        results[0]["message"],
        json!("Block public access: done for **customer-exports**.")
    );
    assert_eq!(
        results[1]["message"],
        json!("Revoke sharing: done for **orders-db**.")
    );

    // Verify real cloud effects: S3 PAB enabled, RDS snapshot keeps only connected account 222233334444.
    {
        let guard = aws_state.lock();
        assert!(guard.pab_enabled);
        assert_eq!(guard.snapshot_restore, vec!["222233334444".to_owned()]);
    }

    let feed = w.feed_lines(case1, "ResponseAction").await?;
    assert_eq!(feed.len(), 2, "feed={feed:?}");
    let block_details = feed[0].1.as_deref().unwrap_or("");
    assert!(
        block_details.contains("**public-assets**: left alone, it is marked public by design."),
        "details={block_details}"
    );

    // Case 2: Only public-by-design store -> Skipped with exact Node wording.
    let case2 = w
        .create_case(
            "SEC-402",
            "Public website bucket",
            "entity:data-store:aws:s3:b2",
            json!([{ "type": "Data Store", "value": "data-store:aws:s3:b2" }]),
        )
        .await?;
    let pb2 = w
        .create_playbook(
            "Block Public Only",
            json!([step_json(
                "block-pub",
                "Block Data Store Public Access",
                json!({}),
                Some(false)
            )]),
        )
        .await?;
    let run2 = w.start_run(case2, pb2).await?;
    execute_run_with(&w.deps, run2, None, Some(Arc::clone(&clouds))).await?;
    let (status, _, results, _) = w.run_row(run2).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["status"], "Skipped");
    assert_eq!(
        results[0]["message"],
        json!("Block public access: every data store of the case it fits is marked public by design, and was left alone.")
    );

    // Case 3: No data store entities -> Skipped.
    let case3 = w
        .create_case(
            "SEC-403",
            "No stores here",
            "entity:alice@acme.com",
            json!([{ "type": "User", "value": "alice@acme.com" }]),
        )
        .await?;
    let run3 = w.start_run(case3, pb2).await?;
    execute_run_with(&w.deps, run3, None, Some(clouds)).await?;
    let (status, _, results, _) = w.run_row(run3).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["status"], "Skipped");
    assert_eq!(
        results[0]["message"],
        json!("The case names no data store.")
    );

    server_handle.abort();
    Ok(())
}
