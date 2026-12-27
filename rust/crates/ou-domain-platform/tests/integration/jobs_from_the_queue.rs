//! The one-off jobs this crate carries out, each run by the server's worker from what the queue
//! holds of it. An executor that looks for its work in the wrong place does nothing and fails
//! nothing, so nobody hears of it (#17444); nor does anybody of a job asked for while the same
//! job runs, when the queue drops it (#17632).

use crate::common::stored_jobs::{Ended, StoredJobs};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_cache::{AtomicCacheBackend as _, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::live_clients::{connection_read_job, CLOUD_CONNECTION_READ_QUEUE};
use ou_domain_platform::data_observability::collection::{collect_store_job, DueStoreCollection};
use ou_domain_platform::data_observability::owed_metrics::{OwedBy, OwedMetrics};
use ou_domain_platform::data_observability::set_up_on_save::{
    set_up_saved_records_job, RecordKind,
};
use ou_domain_platform::data_observability::table_usage_jobs;
use ou_domain_platform::data_security::{ai, jobs};
use ou_domain_platform::register_executors;
use ou_domain_platform::security_case_notifications::case_reached_priority_job;
use ou_domain_platform::security_cloud_waf::service::blocklist_mutex_key;
use ou_domain_platform::security_connections::source_alerts::case_closed_job;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_data_hooks::common::worker_job;
use ou_domain_platform::security_data_hooks::data_security_jobs::queue_data_security_scan_tuning;
use ou_domain_platform::security_data_hooks::security_blocklist_jobs::SECURITY_BLOCKLIST_RECONCILE_JOB;
use ou_domain_platform::security_data_hooks::security_case_step_checks::request_check;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_hunts::hunt::SecurityHuntRunWindow;
use ou_domain_platform::security_hunts::notifications::HuntFound;
use ou_domain_platform::security_playbook_blocklist::SecurityPlaybookBlocklistExecutor;
use ou_domain_platform::tool_import::runs::{self, RunSettings};
use ou_jobs::{ClaimedJob, PgJobQueue};
use ou_security_connectors::testing::{answer, json_of, path_of, FakeApi};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpRequest, HttpResponse, TransportError,
};
use ou_security_rules::real_time::{enqueue_handover, TimeRange};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::catalog::{core_job_catalog, DomainExecutorRegistry, JobKind};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::fmt;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "jobs-from-the-queue-test-encryption-secret-0123456789";

// What the jobs of `queue_one_of_each` are about.
const STORE: Uuid = Uuid::from_u128(1);
const ISSUE: Uuid = Uuid::from_u128(2);
const CASE: Uuid = Uuid::from_u128(3);
const CONNECTION: Uuid = Uuid::from_u128(4);
const CHECK: Uuid = Uuid::from_u128(5);

/// A server with one project and one person, whose records queue their jobs as they are written.
struct Server {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    deps: ExecutorDeps,
    project: Uuid,
    person: Uuid,
    /// When the issues opened of which their store's owners are told.
    opened_at: DateTime<Utc>,
    _postgres: TestPgDatabase,
    _clickhouse: TestClickHouseDatabase,
}

async fn server() -> TestResult<Option<Server>> {
    let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let found: Option<(TestClickHouseDatabase, ClickHouseClient)> =
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "ChangeEventV1",
            "SecurityEventItemV1",
            "SpanItemV3",
        ])
        .await?;
    let Some((clickhouse, ch)) = found else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, person) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{project}', 'Jobs', 'jobs', 1, 'System', now(), now());
           INSERT INTO "User" ("_id", "version", "email", "slug", "createdAt", "updatedAt")
           VALUES ('{person}', 1, 'ada@example.com', 'ada', now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), Some(cache.clone())),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
        .with_clickhouse(ch)
        .with_env(EnvSource::from_pairs([("ENCRYPTION_SECRET", SECRET)]));
    Ok(Some(Server {
        pool,
        cache,
        deps,
        project,
        person,
        opened_at: Utc::now(),
        _postgres: postgres,
        _clickhouse: clickhouse,
    }))
}

impl Server {
    /// Saves a record of `table` as the server saves it: its id.
    async fn save(&self, table: &str, data: Value) -> TestResult<Uuid> {
        let mut record = data.as_object().cloned().ok_or("not an object")?;
        record.insert("projectId".to_string(), json!(self.project));
        let created = self
            .deps
            .service
            .create(
                ou_db_pg::metadata::find_table(table).ok_or("no such table")?,
                record,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("a record without an id")?)?)
    }

    /// Connects the security product `provider`.
    async fn connect(&self, provider: &str, config: Value, secrets: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "isEnabled", "pollIntervalInMinutes", "caseMinimumSeverity",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Production', $3, $4, $5, true, 5, 'High', 'System',
                       NOW() - INTERVAL '1 hour', NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The names of the one-off jobs `executors` carry out.
    fn one_off_jobs(executors: &DomainExecutorRegistry) -> Vec<&'static str> {
        let mut names: Vec<&str> = core_job_catalog()
            .iter()
            .filter(|spec| spec.kind == JobKind::OneOff && executors.runs(spec))
            .map(|spec| spec.name)
            .collect();
        names.sort_unstable();
        names
    }

    /// Queues one of each one-off job of the crate, as the server queues it, for the `time`th
    /// time. What they are about is gone, so each has little to do.
    async fn queue_one_of_each(&self, time: u8) -> TestResult {
        let (pool, project) = (&self.pool, self.project);
        let (project_id, case_id) = (project.to_string(), CASE.to_string());
        let now = Utc::now();

        // Security: a connection of settings no product takes, a block, a case, a rule, a hunt.
        self.connect("okta", json!({}), json!({})).await?;
        SecurityConnections::new(self.deps.clone())
            .enqueue_due_connections()
            .await?;
        self.save(
            "SecurityBlock",
            json!({ "value": format!("203.0.113.{time}") }),
        )
        .await?;
        self.save(
            "SecurityEntityCriticality",
            json!({ "value": format!("db-{time}.corp"), "criticality": "Extreme" }),
        )
        .await?;
        request_check(Some(pool), &project_id, &case_id).await;
        let window = SecurityHuntRunWindow {
            start_time: now - Duration::hours(1),
            end_time: now,
        };
        let found = HuntFound {
            project_id: project,
            hunt_id: Uuid::new_v4(),
            event_count: NonZeroU64::new(3).ok_or("no count")?,
            window,
        };
        found.of_the_run().write_down(pool).await?;
        let arrivals = TimeRange {
            start_time: now - Duration::minutes(5),
            end_time: now,
        };
        enqueue_handover(pool, project, Uuid::new_v4(), arrivals).await?;

        // Data Security, its AI work, and Data Observability.
        jobs::queue_discovery(pool, project).await;
        jobs::queue_store_scan(pool, project, STORE).await;
        jobs::queue_evaluation(pool, project).await;
        jobs::queue_connection_read(pool, project, CONNECTION, None).await;
        jobs::queue_telemetry_scan(pool, project).await;
        jobs::queue_store_changes(pool, project).await;
        jobs::queue_issue_grouping(pool, project).await;
        jobs::queue_exposure_assessment(pool, project, CASE, ISSUE).await;
        jobs::queue_ai_evaluation(pool, project, ISSUE).await;
        ai::jobs::queue_store_owner_proposals(pool, project, None).await;
        ai::jobs::queue_owner_rule_proposals(pool, project).await;
        ai::jobs::queue_record_drafting(pool, project).await;
        ai::jobs::queue_data_type_discovery(pool, project).await;
        ai::jobs::queue_field_suggestions(pool, project, STORE).await;
        ai::jobs::queue_finding_verdicts(pool, project, STORE).await;
        queue_data_security_scan_tuning(Some(pool), &project_id).await;
        ai::jobs::queue_telemetry_fixes(pool, project).await;

        case_closed_job(&project_id, &case_id)
            .queue_on(&mut *pool.acquire().await?)
            .await?;
        let queue = PgJobQueue::new(pool.clone());
        for job in [
            case_reached_priority_job(&project_id, &case_id, None),
            collect_store_job(&DueStoreCollection {
                project_id: project,
                data_store_id: STORE,
            }),
            // As a server of an earlier version queues it.
            worker_job(
                jobs::NOTIFY_OWNERS_JOB,
                json!({
                    "projectId": project_id,
                    "dataStoreId": STORE,
                    "issueIds": ISSUE.to_string(),
                    "openedAt": self.opened_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                }),
                StdDuration::ZERO,
                Some(format!("data-security-owner-notice-{STORE}-1")),
            ),
            worker_job(
                table_usage_jobs::DISCOVER_JOB,
                json!({ "projectId": project_id }),
                StdDuration::ZERO,
                None,
            ),
            set_up_saved_records_job(
                RecordKind::Check,
                vec![(project, CHECK)],
                InteractionProps::for_user(self.person.to_string(), Some(&project_id)),
            ),
            connection_read_job(
                CLOUD_CONNECTION_READ_QUEUE,
                "cloudConnectionId",
                &CONNECTION.to_string(),
                &project_id,
            ),
        ] {
            queue.enqueue(&job).await?;
        }
        let owed = OwedMetrics {
            project_id: project,
            owed_by: OwedBy::Check,
            owed_since: now,
            rows: Vec::new(),
            check: None,
        };
        let mut connection = pool.acquire().await?;
        owed.job().queue_on(&mut connection).await?;

        // An import that was called off before the worker came to it.
        let settings = RunSettings {
            encryption_secret: SECRET.to_string(),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            free_plan_active_monitor_limit: 0,
            blocks_private_addresses: true,
            pays_as_it_goes: None,
        };
        let tool = json!({ "source": "OpsGenie", "region": "US", "apiKey": "a-made-up-key" });
        let person = self.person.to_string();
        let run = runs::start_read(pool, &settings, &project_id, &person, &tool, now).await?;
        runs::cancel(pool, &project_id, &person, &run, now).await?;
        Ok(())
    }
}

/// A model nobody may use.
#[derive(Debug)]
struct NoAi;

#[async_trait]
impl ProjectLlm for NoAi {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Err(DbError::BadData("AI is off.".into()))
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("AI is off.".into()))
    }
}

/// A job that fails, or ends the same with what the queue holds of it and without, did not read
/// it. A new one-off job of the crate is missing in `queue_one_of_each`, and fails this test,
/// until it is queued there.
#[tokio::test]
async fn every_job_does_its_work_from_what_the_queue_holds_of_it() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, &server.deps);
    ai::executor::register_executors(&mut executors, &server.deps, Arc::new(NoAi));
    let carried_out = Server::one_off_jobs(&executors);
    let worker = StoredJobs::with(executors, &server.deps).await?;

    server.queue_one_of_each(1).await?;
    let entries: Vec<Value> =
        sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "payload"->>'jobName'"#)
            .fetch_all(&server.pool)
            .await?;
    let mut queued: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["jobName"].as_str())
        .collect();
    queued.sort_unstable();
    assert_eq!(queued, carried_out);

    let mut idle = Vec::new();
    for entry in &entries {
        let with = worker.run_alone(entry).await?;
        let mut emptied = entry.clone();
        emptied["data"] = json!({});
        let without = worker.run_alone(&emptied).await?;
        let did_its_work = |end: &Ended| end.is_ok() && !without.contains(end);
        if with.is_empty() || !with.iter().all(did_its_work) {
            idle.push((entry, with));
        }
    }
    assert!(
        idle.is_empty(),
        "these did not do what the queue holds of them: {idle:#?}"
    );
    Ok(())
}

/// The names of `jobs`, sorted.
fn names_of(jobs: &[ClaimedJob]) -> Vec<String> {
    let name = |job: &ClaimedJob| {
        job.payload["jobName"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let mut names: Vec<String> = jobs.iter().map(name).collect();
    names.sort_unstable();
    names
}

/// A job that runs has read already how things were when somebody changes them and asks for it, so
/// one more follows it. A new one-off job of the crate that is queued another way fails this test
/// until it is named among those that may be.
#[tokio::test]
async fn a_job_asked_for_while_it_runs_runs_once_more_after_it() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let queue = PgJobQueue::new(server.pool.clone());
    let named = async |condition: &str| -> TestResult<Vec<String>> {
        let sql = format!(
            r#"SELECT "payload"->>'jobName' FROM "ou_jobs" WHERE {condition}
               ORDER BY "payload"->>'jobName' COLLATE "C""#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&server.pool)
            .await?)
    };
    let take_all = async || -> TestResult<Vec<ClaimedJob>> {
        // Some of them wait for a while first.
        sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW()"#)
            .execute(&server.pool)
            .await?;
        let mut taken = Vec::new();
        while let Some(job) = queue
            .claim_next("Worker", "a-worker", StdDuration::from_secs(600))
            .await?
        {
            taken.push(job);
        }
        Ok(taken)
    };

    server.queue_one_of_each(1).await?;
    // These tell somebody something, or do what is asked for once: one run of a connection, one
    // step of an import, one moment's events. Accounts are read, and databases looked through, by
    // a schedule that comes again.
    assert_eq!(
        named(r#""waiting_dedup_key" IS NULL"#).await?,
        [
            "CloudConnection:Read",
            "DataObservability:DiscoverTableUsage",
            "DataObservability:SetUpSavedRecords",
            "DataObservability:WriteOwedMetrics",
            "DetectionRules:EvaluateRealTime",
            "SecurityCases:CloseSourceAlerts",
            "SecurityCases:SendNotification",
            "SecurityEvents:RunSecurityEventConnection",
            "SecurityHunts:SendNotification",
            "ToolImport:RunToolImport",
        ]
    );
    let repeated = r#""waiting_dedup_key" IS NOT NULL AND "status" = 'queued'"#;
    let asked_for = named(repeated).await?;

    // Asked for twice while none of them runs, each waits once.
    server.queue_one_of_each(2).await?;
    assert_eq!(named(repeated).await?, asked_for);

    // Asked for while they run, one more of each waits until the one that runs has ended.
    let running = take_all().await?;
    server.queue_one_of_each(3).await?;
    server.queue_one_of_each(4).await?;
    assert_eq!(named(repeated).await?, asked_for);
    let beside = names_of(&take_all().await?);
    assert!(
        beside.iter().all(|name| !asked_for.contains(name)),
        "{beside:?}"
    );
    for job in &running {
        assert!(queue.ack(job.id, "a-worker").await?);
    }
    assert_eq!(names_of(&take_all().await?), asked_for);
    Ok(())
}

/// A CrowdSec that holds the decisions it is given until they are taken away.
fn crowdsec(held: Arc<Mutex<Vec<Value>>>) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let path = path_of(request);
        let mut held = held.lock();
        let body = match (request.method.as_str(), path.as_str()) {
            ("POST", "/v1/watchers/login") => json!({ "code": 200, "token": "a-token" }),
            ("GET", "/v1/alerts") => json!(*held),
            ("POST", "/v1/alerts") => {
                for mut alert in json_of(request).as_array().cloned().unwrap_or_default() {
                    alert["decisions"][0]["id"] = json!(held.len() + 1);
                    held.push(alert);
                }
                json!([])
            }
            ("DELETE", path) => {
                let id = path
                    .trim_start_matches("/v1/decisions/")
                    .parse::<u64>()
                    .ok();
                held.retain(|alert| alert["decisions"][0]["id"].as_u64() != id);
                json!({ "nbDeleted": "1" })
            }
            _ => json!([]),
        };
        Ok(answer(200, &body))
    })
}

/// The addresses a CrowdSec holds, and what each is held for.
fn decided(held: &Mutex<Vec<Value>>) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let held = held.lock();
    held.iter()
        .map(|alert| {
            let decision = &alert["decisions"][0];
            (text(&decision["value"]), text(&decision["type"]))
        })
        .collect()
}

impl Server {
    /// Connects a CrowdSec that answers as `api` does: its connection, and the worker that tells it
    /// of the project's blocks.
    async fn blocks_at(&self, api: Arc<dyn ConnectorTransport>) -> TestResult<(Uuid, StoredJobs)> {
        let connection = self
            .connect(
                "crowdsec",
                json!({
                    "blockIndicators": true,
                    "lapiUrl": "https://crowdsec.example.com",
                    "machineId": "oneuptime",
                }),
                json!({ "password": "a-made-up-password" }),
            )
            .await?;
        let mut executors = DomainExecutorRegistry::ported_only();
        executors.register_job(
            SECURITY_BLOCKLIST_RECONCILE_JOB,
            Arc::new(
                SecurityPlaybookBlocklistExecutor::new(self.deps.clone())
                    .with_transport(api)
                    .with_lock_cache(self.cache.clone()),
            ),
        );
        Ok((connection, StoredJobs::with(executors, &self.deps).await?))
    }
}

#[tokio::test]
async fn a_block_reaches_its_destination_and_leaves_it_when_it_is_lifted() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let held = Arc::new(Mutex::new(Vec::new()));
    let (_, worker) = server.blocks_at(crowdsec(Arc::clone(&held))).await?;
    let enforced = async |block: Uuid| -> TestResult<Vec<(String, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "state", "error" FROM "SecurityBlockEnforcement" WHERE "securityBlockId" = $1"#,
        )
        .bind(block)
        .fetch_all(&server.pool)
        .await?)
    };

    let block = server
        .save("SecurityBlock", json!({ "value": "203.0.113.7" }))
        .await?;
    let ends = worker.run(SECURITY_BLOCKLIST_RECONCILE_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_)]), "{ends:?}");
    assert_eq!(
        decided(&held),
        [("203.0.113.7".to_string(), "ban".to_string())],
        "{ends:?}"
    );
    assert_eq!(enforced(block).await?, [("Applied".to_string(), None)]);

    server
        .deps
        .service
        .update_one_by_id(
            ou_db_pg::metadata::find_table("SecurityBlock").ok_or("no such table")?,
            block,
            serde_json::Map::from_iter([("state".to_string(), json!("Lifted"))]),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let ends = worker.run(SECURITY_BLOCKLIST_RECONCILE_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_)]), "{ends:?}");
    assert!(decided(&held).is_empty(), "{ends:?}");
    assert_eq!(enforced(block).await?, [("Removed".to_string(), None)]);
    Ok(())
}

/// A CrowdSec somebody blocks one more address at while it is told of a block.
struct OneMoreMeanwhile {
    crowdsec: Arc<FakeApi>,
    server: Arc<Server>,
    address: Mutex<Option<&'static str>>,
}

impl fmt::Debug for OneMoreMeanwhile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OneMoreMeanwhile")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl ConnectorTransport for OneMoreMeanwhile {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let is_block = request.method == "POST" && path_of(&request) == "/v1/alerts";
        let address = is_block.then(|| self.address.lock().take()).flatten();
        if let Some(address) = address {
            self.server
                .save("SecurityBlock", json!({ "value": address }))
                .await
                .map_err(|error| TransportError::new(error.to_string()))?;
        }
        self.crowdsec.send(request).await
    }
}

#[tokio::test]
async fn a_block_made_while_a_pass_runs_reaches_its_destination_right_after_it() -> TestResult {
    let server = Arc::new(ou_testkit::or_skip!(server().await?));
    let held = Arc::new(Mutex::new(Vec::new()));
    let (_, worker) = server
        .blocks_at(Arc::new(OneMoreMeanwhile {
            crowdsec: crowdsec(Arc::clone(&held)),
            server: Arc::clone(&server),
            address: Mutex::new(Some("203.0.113.8")),
        }))
        .await?;
    server
        .save("SecurityBlock", json!({ "value": "203.0.113.7" }))
        .await?;
    let ends = worker.run(SECURITY_BLOCKLIST_RECONCILE_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_), Ok(_)]), "{ends:?}");
    let banned = ["203.0.113.7", "203.0.113.8"].map(|a| (a.to_string(), "ban".to_string()));
    assert_eq!(decided(&held), banned, "{ends:?}");
    Ok(())
}

#[tokio::test]
async fn a_destination_in_use_is_told_of_a_block_a_minute_later() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let held = Arc::new(Mutex::new(Vec::new()));
    let (connection, worker) = server.blocks_at(crowdsec(Arc::clone(&held))).await?;
    // Somebody else, such as a playbook, writes there.
    let in_use = blocklist_mutex_key(&format!("CrowdSec:{connection}"));
    let holder = "another-writer";
    let is_held = server
        .cache
        .set_if_absent(&in_use, holder.to_string(), StdDuration::from_secs(600))
        .await?;
    assert!(is_held);

    server
        .save("SecurityBlock", json!({ "value": "203.0.113.7" }))
        .await?;
    let end = worker.run_next(SECURITY_BLOCKLIST_RECONCILE_JOB).await?;
    assert!(matches!(end, Some(Ok(_))), "{end:?}");
    assert!(decided(&held).is_empty(), "{end:?}");
    let due_in: Vec<f64> = sqlx::query_scalar(
        r#"SELECT EXTRACT(EPOCH FROM "available_at" - NOW())::float8 FROM "ou_jobs"
           WHERE "payload"->>'jobName' = $1 AND "status" = 'queued'"#,
    )
    .bind(SECURITY_BLOCKLIST_RECONCILE_JOB)
    .fetch_all(&server.pool)
    .await?;
    assert!(
        matches!(due_in.as_slice(), [seconds] if (30.0..=60.0).contains(seconds)),
        "{due_in:?}"
    );

    assert!(server.cache.delete_if_value(&in_use, holder).await?);
    let ends = worker.run(SECURITY_BLOCKLIST_RECONCILE_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_)]), "{ends:?}");
    assert_eq!(
        decided(&held),
        [("203.0.113.7".to_string(), "ban".to_string())]
    );
    Ok(())
}
