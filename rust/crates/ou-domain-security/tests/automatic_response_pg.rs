//! Automatic response decisions on a test PostgreSQL and ClickHouse, as the server makes them
//! (#14511): a detection is recorded through the case ingest as the detection rules record it,
//! which queues `SecurityAutomaticResponse:Decide`; the server's registry runs the job; and each
//! test looks at what was done - the policy's records, the case's timeline, the block's run and
//! the page at the hourly limit - never at what a job reported.
//!
//! The project: Ana is its Security Admin. Its case is about 35.205.11.131, an address that
//! guessed passwords (ATT&CK T1110).

use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_automatic_response::decide::{DecideJob, DECIDE_JOB};
use ou_domain_platform::security_case_ingest::{record_detections, SecurityDetectionSignal};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_security::playbook::engine::RUN_PLAYBOOK_JOB;
use ou_jobs::PgJobQueue;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-automatic-response-test-secret";
const ATTACKER: &str = "35.205.11.131";

/// What a policy recorded of one decision.
#[derive(Debug, Clone, PartialEq)]
struct Action {
    value: String,
    outcome: String,
    is_trial_run: bool,
    duration: Option<String>,
    prior_block_count: Option<i32>,
    detail: Option<String>,
    paged: bool,
    run: Option<Uuid>,
}

struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    project: Uuid,
    case: Uuid,
    ana: Uuid,
    ch: ClickHouseClient,
}

async fn world(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<World> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    for (name, flag, order) in [("High", "isHighPriority", 1i16), ("Low", "isLowPriority", 2)] {
        let sql = format!(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', TRUE, $5, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(order)
            .execute(pool)
            .await?;
    }
    for (name, flag, order) in [
        ("New", "isNewStatus", 1i16),
        ("Investigating", "isAcknowledgedStatus", 2),
        ("Closed", "isClosedStatus", 3),
    ] {
        let sql = format!(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', TRUE, $5, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(order)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Created', '#ef4444', 1, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Security', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'SecurityAdmin', 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .execute(pool)
    .await?;
    let ana = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Ana Lee', $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(ana)
    .bind(format!("ana-{}@acme.example.com", ana.simple()))
    .bind(format!("usr-{}", ana.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(ana)
    .execute(pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    ou_domain_security::register_model_hooks(
        &mut hooks,
        Some(pool.clone()),
        Arc::new(NotPortedWorkspaceMessaging),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_clickhouse(ch.clone());

    // The case, opened by OneUptime through its hooks.
    let mut record: PgRow = Map::new();
    record.insert("projectId".to_string(), json!(project));
    record.insert("title".to_string(), json!("Password guessing from 35.205.11.131"));
    record.insert("source".to_string(), json!("Manual"));
    let created = service
        .create(
            find_table("SecurityCase").ok_or("SecurityCase")?,
            record,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let case = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or("the case has an id")?;
    let world = World {
        pool: pool.clone(),
        deps,
        project,
        case,
        ana,
        ch: ch.clone(),
    };
    world.queued("").await?;
    Ok(world)
}

impl World {
    /// A policy of the project, `kind` in `mode`; an On policy turned on by Ana a day ago.
    async fn policy(&self, kind: &str, mode: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let (name, action, duration, conditions) = match kind {
            "Scanners" => ("Scanners", "Challenge", "OneHour", json!({ "mitreTechniques": ["T1595", "T1190"], "requiresEveryRequestTurnedAway": true })),
            "KnownBadAddresses" => ("Known-Bad Addresses", "Block", "OneDay", json!({ "requiresThreatIntel": true })),
            _ => ("Password Guessing", "Block", "OneHour", json!({ "mitreTechniques": ["T1110"] })),
        };
        let on = mode == "On";
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "kind",
                   "name", "mode", "blockAction", "duration", "matchConditions", "turnedOnAt",
                   "turnedOnByUserId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(kind)
        .bind(name)
        .bind(mode)
        .bind(action)
        .bind(duration)
        .bind(conditions)
        .bind(on.then(|| Utc::now() - ChronoDuration::days(1)))
        .bind(on.then_some(self.ana))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A detection of the case about `address`, with ATT&CK `techniques`, that kept `events`.
    async fn detection(&self, address: &str, techniques: &[&str], events: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" ("_id", "version", "projectId", "securityCaseId",
                   "title", "source", "fingerprint", "groupValue", "mitreTechniques",
                   "matchedEvents", "firstSeenAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Password guessing', 'Detection Rule', $4, $5, $6, $7,
                       NOW() - INTERVAL '2 minutes', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.case)
        .bind(format!("rule:{id}"))
        .bind(address)
        .bind(json!(techniques))
        .bind(json!({ "events": events, "outcomes": { "Rejected": 30 } }))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The jobs named `name` (every job for `""`) queued since the last look: their whole
    /// payload, as the worker hands it to a job. The queue is emptied.
    async fn queued(&self, name: &str) -> TestResult<Vec<Value>> {
        let rows: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&self.pool)
                .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|payload| name.is_empty() || payload["jobName"] == name)
            .collect())
    }

    /// Runs `job` with `payload` as the server's registry resolves it.
    async fn run(&self, job: &str, payload: Value) -> Result<JobExecutionResult, HandlerError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        ou_domain_security::register_executors(&mut registry, &self.deps);
        let spec = find_job_spec(job, false)
            .ok_or_else(|| HandlerError::Failed(format!("{job} is in the catalog")))?;
        assert!(registry.runs(spec), "{job} runs on the server");
        let ctx = WorkerJobContext::new(job, spec.queue, payload, JobDeadline::none());
        registry.resolve(spec).execute(spec, &ctx).await
    }

    /// The policy decides about `address` of `detection`, as the job the screen queued asks.
    async fn decide(&self, policy: Uuid, detection: Uuid, address: &str) -> TestResult<JobExecutionResult> {
        let job = DecideJob {
            project_id: self.project,
            policy_id: policy,
            security_case_id: self.case,
            security_detection_id: detection,
            address: address.to_string(),
        };
        Ok(self
            .run(DECIDE_JOB, json!({ "jobName": DECIDE_JOB, "data": job.to_json() }))
            .await?)
    }

    /// What `policy` recorded, the oldest first.
    async fn actions(&self, policy: Uuid) -> TestResult<Vec<Action>> {
        let rows: Vec<(String, String, bool, Option<String>, Option<i32>, Option<String>, Option<chrono::DateTime<Utc>>, Option<Uuid>)> =
            sqlx::query_as(
                r#"SELECT "value", "outcome", "isTrialRun", "duration", "priorBlockCount", "detail",
                          "pagedAt", "securityPlaybookRunId"
                   FROM "SecurityAutomaticResponseAction"
                   WHERE "securityAutomaticResponsePolicyId" = $1 ORDER BY "createdAt", "_id""#,
            )
            .bind(policy)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(value, outcome, is_trial_run, duration, prior_block_count, detail, paged_at, run)| Action {
                value,
                outcome,
                is_trial_run,
                duration,
                prior_block_count,
                detail,
                paged: paged_at.is_some(),
                run,
            })
            .collect())
    }

    /// What the case's timeline says of its responses, the oldest first.
    async fn lines(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ResponseAction'
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The playbook runs on the case: who started them, for which policy, and their steps.
    async fn runs(&self) -> TestResult<Vec<(Uuid, String, Option<Uuid>, String, Value)>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "trigger", "securityAutomaticResponsePolicyId", "playbookName", "steps"
               FROM "SecurityPlaybookRun" WHERE "securityCaseId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// A server span of the project's app, `hours_ago`, from `address`, naming `user`.
    async fn request(&self, address: &str, user: &str, hours_ago: i64) -> TestResult {
        let time = Utc::now() - ChronoDuration::hours(hours_ago);
        let row = json!({
            "projectId": self.project.to_string(),
            "primaryEntityId": self.project.to_string(),
            "startTime": format_clickhouse_datetime64(time),
            "endTime": format_clickhouse_datetime64(time),
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
            "name": "POST /login",
            "kind": "SPAN_KIND_SERVER",
            "attributes": { "client.address": address, "enduser.id": user },
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(time),
            "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(30)),
        });
        self.ch
            .insert_json_each_row_bytes("SpanItemV3", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }
}

/// An event the detection kept: a request from `address`, read from the connection itself.
fn kept_from(address: &str) -> Value {
    json!([{
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": address,
        "attributes": { "oneuptime.request.client_address_trust": "peer" },
    }])
}

const TABLES: [&str; 4] = ["SecurityEventItemV1", "SpanItemV3", "LogItemV3", "ThreatIntelIndicatorItemV1"];

/// A policy in its trial run records what it would have done - a block for the ladder's first
/// length - says so on the case, and does nothing else: no run, no block. The same address is not
/// decided about again while that block would hold.
#[tokio::test]
async fn a_trial_run_records_what_it_would_have_done_and_blocks_nothing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    let detection = w.detection(ATTACKER, &["T1110.003"], kept_from(ATTACKER)).await?;
    w.decide(policy, detection, ATTACKER).await?;
    let actions = w.actions(policy).await?;
    assert_eq!(
        actions,
        [Action {
            value: ATTACKER.to_string(),
            outcome: "Blocked".to_string(),
            is_trial_run: true,
            duration: Some("OneHour".to_string()),
            prior_block_count: Some(0),
            detail: None,
            paged: false,
            run: None,
        }]
    );
    assert_eq!(
        w.lines().await?,
        ["🧪 Trial run: the Password Guessing policy would have blocked `35.205.11.131` for 1 hour. It only records what it would do until it is turned on, so nothing was blocked."]
    );
    assert!(w.runs().await?.is_empty());
    let blocks: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityBlock" WHERE "projectId" = $1"#)
        .bind(w.project)
        .fetch_one(&w.pool)
        .await?;
    assert_eq!(blocks, 0);

    // Decided lately: the next detection of the address in the hour adds nothing.
    let again = w.detection(ATTACKER, &["T1110"], kept_from(ATTACKER)).await?;
    w.decide(policy, again, ATTACKER).await?;
    assert_eq!(w.actions(policy).await?.len(), 1);
    Ok(())
}

/// A policy that is on blocks through the playbook engine: a one-step run of Block the address
/// for the policy, with nobody's approval to wait for - the step says Ana turned it on - queued
/// to run; its record names the run.
#[tokio::test]
async fn a_policy_that_is_on_starts_its_block_as_a_one_step_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let detection = w.detection(ATTACKER, &["T1110"], kept_from(ATTACKER)).await?;
    w.decide(policy, detection, ATTACKER).await?;
    let actions = w.actions(policy).await?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, "Blocked");
    assert!(!actions[0].is_trial_run);
    let runs = w.runs().await?;
    assert_eq!(runs.len(), 1);
    let (run, trigger, run_policy, name, steps) = &runs[0];
    assert_eq!(actions[0].run, Some(*run));
    assert_eq!(trigger, "Automatic Response");
    assert_eq!(*run_policy, Some(policy));
    assert_eq!(name, "Password Guessing");
    assert_eq!(steps[0]["action"], "Block Address");
    assert_eq!(steps[0]["config"]["blockAction"], "Block");
    assert_eq!(steps[0]["config"]["duration"], "OneHour");
    assert_eq!(steps[0]["approvalTurnedOff"]["byUserId"], w.ana.to_string());
    let queued = w.queued(RUN_PLAYBOOK_JOB).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    Ok(())
}

/// The guardrails, each said on the policy's record and the case: never one of the project's own
/// addresses (without naming the host that holds it); never an address a signed-in user used
/// lately; never an address a private proxy nothing vouches for forwarded; never while a scrub
/// rule hides the addresses a signed-in user would be seen from.
#[tokio::test]
async fn the_guardrails_spare_an_address_and_say_why() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;

    // One of the project's own: a host holds it.
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7')"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let own = w.detection("203.0.113.7", &["T1110"], kept_from("203.0.113.7")).await?;
    w.decide(policy, own, "203.0.113.7").await?;

    // A signed-in user's: Jane signed in from it yesterday.
    w.request("198.51.100.23", "jane@example.com", 24).await?;
    let jane = w.detection("198.51.100.23", &["T1110"], kept_from("198.51.100.23")).await?;
    w.decide(policy, jane, "198.51.100.23").await?;

    // Forwarded by a private proxy the project never listed.
    let forwarded = json!([{
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": "198.51.100.40",
        "attributes": {
            "oneuptime.request.client_address_trust": "trusted-proxy",
            "oneuptime.request.forwarded_by": "10.0.0.9",
        },
    }]);
    let proxied = w.detection("198.51.100.40", &["T1110"], forwarded).await?;
    w.decide(policy, proxied, "198.51.100.40").await?;

    // A detection that kept no event cannot say how its address was read.
    let unread = w.detection("198.51.100.41", &["T1110"], json!([])).await?;
    w.decide(policy, unread, "198.51.100.41").await?;

    // A scrub rule redacts client addresses in logs: who signed in cannot be told.
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType",
               "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Hide addresses', 'ipAddress', 'redact', 'both', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let hidden = w.detection("198.51.100.50", &["T1110"], kept_from("198.51.100.50")).await?;
    w.decide(policy, hidden, "198.51.100.50").await?;

    let actions = w.actions(policy).await?;
    let outcomes: Vec<(&str, &str)> = actions
        .iter()
        .map(|action| (action.value.as_str(), action.outcome.as_str()))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("203.0.113.7", "SparedProtected"),
            ("198.51.100.23", "SparedSignedIn"),
            ("198.51.100.40", "SparedUnvouchedProxy"),
            ("198.51.100.41", "SparedUnvouchedProxy"),
            ("198.51.100.50", "SparedCannotTell"),
        ]
    );
    let detail = |index: usize| actions[index].detail.clone().unwrap_or_default();
    assert_eq!(detail(0), "203.0.113.7 is one of your project's own addresses.");
    assert!(detail(1).starts_with("A signed-in user used 198.51.100.23 in the last 30 days: jane@example.com on your app's requests."), "{}", detail(1));
    assert!(detail(2).starts_with("198.51.100.40 came through 10.0.0.9, a private address you haven't listed as a proxy."), "{}", detail(2));
    assert!(detail(3).starts_with("198.51.100.41 came through proxies OneUptime can't name"), "{}", detail(3));
    assert_eq!(
        detail(4),
        "Your scrub rule Hide addresses hides client addresses in your logs, so OneUptime cannot tell whether a signed-in user used 198.51.100.50. It is left for a person: hash addresses instead to let OneUptime check."
    );
    // Nothing was blocked, and the case says why each address was left alone.
    assert!(w.runs().await?.is_empty());
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 5);
    assert!(lines[0].starts_with("🛡️ The Password Guessing policy left `203.0.113.7` alone."), "{}", lines[0]);
    assert!(!lines.concat().contains("web-3"));
    Ok(())
}

/// The repeat-offender ladder lengthens the block of an address blocked before - an expired block
/// counts, a lifted one does not - and the project's hourly limit stops the policies, paging Ana
/// once: an alert, and her page through her own rules.
#[tokio::test]
async fn the_ladder_lengthens_a_block_and_the_hourly_limit_stops_and_pages() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    for (state, days) in [("Expired", 3), ("Lifted", 2)] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
                   "action", "state", "source", "reach", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', $4, 'Person', 'Edge',
                       NOW() - make_interval(days => $5), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project)
        .bind(ATTACKER)
        .bind(state)
        .bind(days)
        .execute(&w.pool)
        .await?;
    }
    let detection = w.detection(ATTACKER, &["T1110"], kept_from(ATTACKER)).await?;
    w.decide(policy, detection, ATTACKER).await?;
    let first = w.actions(policy).await?;
    assert_eq!(first[0].duration.as_deref(), Some("OneDay"));
    assert_eq!(first[0].prior_block_count, Some(1));
    assert!(w.lines().await?[0].contains("For that long because it was blocked once before in the last 30 days."));

    // The project allows one automatic block an hour, and an On policy made it already.
    sqlx::query(r#"UPDATE "Project" SET "securityAutomaticResponseMaxBlocksPerHour" = 1 WHERE "_id" = $1"#)
        .bind(w.project)
        .execute(&w.pool)
        .await?;
    let on = w.policy("PasswordGuessing", "On").await?;
    let made = w.detection("198.51.100.60", &["T1110"], kept_from("198.51.100.60")).await?;
    w.decide(on, made, "198.51.100.60").await?;
    let stopped = w.detection("198.51.100.61", &["T1110"], kept_from("198.51.100.61")).await?;
    w.decide(on, stopped, "198.51.100.61").await?;
    let again = w.detection("198.51.100.62", &["T1110"], kept_from("198.51.100.62")).await?;
    w.decide(on, again, "198.51.100.62").await?;
    let actions = w.actions(on).await?;
    let outcomes: Vec<(&str, bool)> = actions
        .iter()
        .map(|action| (action.outcome.as_str(), action.paged))
        .collect();
    assert_eq!(
        outcomes,
        [("Blocked", false), ("StoppedAtLimit", true), ("StoppedAtLimit", false)]
    );
    assert_eq!(
        actions[1].detail.as_deref(),
        Some("The project's policies reached its limit of 1 automatic block an hour.")
    );
    // Ana was paged once: an alert of the project, and her page.
    let alerts: Vec<String> = sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#)
        .bind(w.project)
        .fetch_all(&w.pool)
        .await?;
    assert_eq!(alerts, ["Automatic response stopped at its limit of 1 automatic block an hour"]);
    let pages: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "userId", "status" FROM "UserOnCallLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(pages, [(w.ana, "Executing".to_string())]);
    let lines = w.lines().await?;
    let limited: Vec<&String> = lines.iter().filter(|line| line.starts_with("⚠️")).collect();
    assert_eq!(limited.len(), 2);
    assert!(limited.iter().all(|line| line.ends_with("Your security owners were paged: an attack this large needs a person.")));
    Ok(())
}

/// A detection recorded through the case ingest is screened by the project's policies at once:
/// a decision is queued for each policy in its trial run or on that may act on it, and none for a
/// policy that is off.
#[tokio::test]
async fn a_recorded_detection_is_screened_and_its_decision_queued() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let trial = w.policy("PasswordGuessing", "TrialRun").await?;
    w.policy("Scanners", "Off").await?;
    let signal = SecurityDetectionSignal {
        project_id: w.project,
        source: "Detection Rule".to_string(),
        fingerprint: format!("rule:guessing:{ATTACKER}"),
        title: "Password guessing".to_string(),
        severity: "High".to_string(),
        event_count: 30,
        group_value: Some(ATTACKER.to_string()),
        mitre_techniques: vec!["T1110.001".to_string()],
        seen_at: Utc::now(),
        ..SecurityDetectionSignal::default()
    };
    let recorded = record_detections(&w.deps, vec![signal]).await;
    assert_eq!(recorded.cases_opened, 1);
    let decisions = w.queued(DECIDE_JOB).await?;
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let job = DecideJob::read(&decisions[0]["data"]).ok_or("a decision")?;
    assert_eq!(job.policy_id, trial);
    assert_eq!(job.address, ATTACKER);
    let detection: Uuid = sqlx::query_scalar(
        r#"SELECT "securityCaseId" FROM "SecurityDetection" WHERE "_id" = $1"#,
    )
    .bind(job.security_detection_id)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(detection, job.security_case_id);
    Ok(())
}
