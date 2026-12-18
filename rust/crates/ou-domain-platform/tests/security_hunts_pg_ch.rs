//! Scheduled hunts on the test PostgreSQL and ClickHouse (#14511): hunts saved through their
//! hooks as people save them, security events stored as ingest stores them, the server's
//! registry running `SecurityHunts:RunScheduledHunts`, and the effects read back - each run's
//! row in the hunt's history and what the hunt says of its runs. Node's `SecurityHuntService`
//! and `SecurityHuntScheduler` are the reference.
//!
//! The project: Maya and Noor are Security Admins; Pat reads security events of the services
//! labelled Payments only; Cy is a member whose role reads no security events. A schedule's
//! hour passing is the hunt's window moved back an hour, or a run made an hour on.

// A security event row has more columns than `json!` expands by default.
#![recursion_limit = "256"]

use chrono::{DateTime, Duration, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_hunts::hunt::{messages, run_errors};
use ou_domain_platform::security_hunts::scheduler::{
    due_hunts, run_due_hunts, run_hunt, RUN_SCHEDULED_HUNTS_JOB,
};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-hunts-test-encryption-secret-0123456789";
const SEARCH: &str = "processname:powershell.exe commandline:-enc";

struct World {
    // Kept for as long as the test runs: dropping one drops its database.
    _postgres: TestPgDatabase,
    _clickhouse: TestClickHouseDatabase,
    pool: PgPool,
    ch: ClickHouseClient,
    service: Arc<PgService>,
    deps: ExecutorDeps,
    project: Uuid,
    other_project: Uuid,
    maya: Uuid,
    noor: Uuid,
    pat: Uuid,
    cy: Uuid,
    payments: Uuid,
    billing: Uuid,
}

async fn team(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    permission: &str,
    labels: &[Uuid],
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(pool)
    .await?;
    let grant = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(grant)
    .bind(project)
    .bind(id)
    .bind(permission)
    .execute(pool)
    .await?;
    for label in labels {
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(grant)
        .bind(label)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

async fn person(pool: &PgPool, project: Uuid, team: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("{}@acme.example.com", name.to_lowercase()))
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

async fn world() -> TestResult<Option<World>> {
    let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((clickhouse, ch)) = fresh_clickhouse_tables(&["SecurityEventItemV1"]).await? else {
        return Ok(None);
    };
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    for (id, name) in [(project, "Acme"), (other_project, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
        .execute(&pool)
        .await?;
    }
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Payments', $3, '#000000')"#,
    )
    .bind(label)
    .bind(project)
    .bind(format!("payments-{}", label.simple()))
    .execute(&pool)
    .await?;
    let (payments, billing) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [(payments, "payments-api"), (billing, "billing-api")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(payments)
        .bind(label)
        .execute(&pool)
        .await?;
    let security = team(&pool, project, "Security", "SecurityAdmin", &[]).await?;
    let payments_team = team(&pool, project, "Payments", "SecurityViewer", &[label]).await?;
    let cases = team(&pool, project, "Cases", "ReadSecurityCase", &[]).await?;
    let maya = person(&pool, project, security, "Maya").await?;
    let noor = person(&pool, project, security, "Noor").await?;
    let pat = person(&pool, project, payments_team, "Pat").await?;
    let cy = person(&pool, project, cases, "Cy").await?;
    let service = hooked_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    Ok(Some(World {
        _postgres: postgres,
        _clickhouse: clickhouse,
        pool,
        ch,
        service,
        deps,
        project,
        other_project,
        maya,
        noor,
        pat,
        cy,
        payments,
        billing,
    }))
}

/// A security event about a process, stored as ingest stores one: it happened at `time` and
/// arrived at `arrived`, in `project`, from the source `source`.
#[allow(clippy::too_many_arguments)]
fn process_event(
    project: Uuid,
    source: Uuid,
    user: &str,
    process: &str,
    command_line: &str,
    status: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
        "projectId": project.to_string(),
        "primaryEntityId": source.to_string(),
        "primaryEntityType": "Service",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 1,
        "categoryName": "System Activity",
        "classUid": 1007,
        "className": "Process Activity",
        "activityName": "Launch",
        "severityId": 3,
        "severityName": "Medium",
        "statusName": status,
        "message": format!("{process} {command_line}"),
        "vendorName": "Microsoft",
        "productName": "Sysmon",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user, "principalHost": "ws-07", "principalIp": "10.0.0.7", "principalProcess": "",
        "processName": process, "processPath": format!("C:\\Windows\\System32\\{process}"),
        "processCommandLine": format!("{process} {command_line}"),
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 0, "targetResource": "",
        "observables": [user],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": { "oneuptime.log.format": "sysmon" },
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(30)),
    })
}

impl World {
    async fn props(&self, user: Uuid) -> TestResult<InteractionProps> {
        Ok(
            props_of_person_in_project(&self.pool, &user.to_string(), &self.project.to_string())
                .await?,
        )
    }

    async fn store(&self, rows: &[Value]) -> TestResult {
        let mut body = String::new();
        for row in rows {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        self.ch
            .insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
            .await?;
        Ok(())
    }

    /// Saves a hunt as `by` through its hooks: what the Dashboard sends.
    async fn save_hunt(&self, by: Uuid, data: Value) -> Result<Uuid, DbError> {
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project.to_string()));
        if let Value::Object(fields) = data {
            record.extend(fields);
        }
        let props = self
            .props(by)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let created = self
            .service
            .create(
                find_table("SecurityHunt").ok_or_else(|| DbError::Database("no table".into()))?,
                record,
                &props,
                Vec::new(),
            )
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the hunt has no id".into()))
    }

    /// Changes a hunt as `by` through its hooks.
    async fn change_hunt(&self, by: Uuid, hunt: Uuid, data: Value) -> TestResult {
        let Value::Object(fields) = data else {
            return Err("an object".into());
        };
        self.service
            .update_one_by_id(
                find_table("SecurityHunt").ok_or("SecurityHunt")?,
                hunt,
                fields,
                None,
                &self.props(by).await?,
            )
            .await?;
        Ok(())
    }

    /// How many hunts the project keeps.
    async fn hunt_count(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT count(*) FROM "SecurityHunt" WHERE "projectId" = $1"#)
                .bind(self.project)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The hunt's columns, as JSON.
    async fn hunt(&self, hunt: Uuid) -> TestResult<Value> {
        let row =
            sqlx::query(r#"SELECT to_jsonb(h) AS hunt FROM "SecurityHunt" h WHERE "_id" = $1"#)
                .bind(hunt)
                .fetch_one(&self.pool)
                .await?;
        Ok(row.try_get("hunt")?)
    }

    async fn moment(&self, hunt: Uuid, column: &str) -> TestResult<Option<DateTime<Utc>>> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}" AS at FROM "SecurityHunt" WHERE "_id" = $1"#
        )))
        .bind(hunt)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get("at")?)
    }

    /// The hunt's run history, oldest first: each run's window, count and error.
    async fn runs(
        &self,
        hunt: Uuid,
    ) -> TestResult<Vec<(DateTime<Utc>, DateTime<Utc>, Option<i32>, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "windowStartAt", "windowEndAt", "eventCount", "error"
               FROM "SecurityHuntRun" WHERE "securityHuntId" = $1 ORDER BY "createdAt", "windowStartAt""#,
        )
        .bind(hunt)
        .fetch_all(&self.pool)
        .await?)
    }

    /// An hour of the hunt's schedule gone by: its window and its next run, `minutes` back.
    async fn pass_time(&self, hunt: Uuid, minutes: i64) -> TestResult {
        sqlx::query(
            r#"UPDATE "SecurityHunt"
               SET "searchedUpToAt" = "searchedUpToAt" - make_interval(mins => $2),
                   "nextRunAt" = "nextRunAt" - make_interval(mins => $2)
               WHERE "_id" = $1"#,
        )
        .bind(hunt)
        .bind(i32::try_from(minutes)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Runs the job as the server's registry resolves it.
    async fn run_job(&self) -> TestResult<String> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        let spec =
            find_job_spec(RUN_SCHEDULED_HUNTS_JOB, false).ok_or("the job is in the catalog")?;
        assert!(registry.runs(spec), "the job runs on the server");
        let ctx = WorkerJobContext::new(
            RUN_SCHEDULED_HUNTS_JOB,
            spec.queue,
            json!({}),
            JobDeadline::none(),
        );
        Ok(registry.resolve(spec).execute(spec, &ctx).await?.summary)
    }
}

fn whole_second(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}

#[tokio::test]
async fn a_due_hunt_counts_what_its_search_finds_among_what_arrived_in_its_window_once(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let saved_at = Utc::now();
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "filters": { "!statusName": ["Failure"] },
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    // Its hooks start the schedule now, as Maya: from two minutes ago, first due in an hour.
    let saved = w.hunt(hunt).await?;
    assert_eq!(
        saved["scheduledByUserId"],
        json!(w.maya.to_string()),
        "{saved}"
    );
    let searched_up_to = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let next_run = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    assert!(
        (searched_up_to - (saved_at - Duration::minutes(2)))
            .num_seconds()
            .abs()
            < 5
    );
    assert_eq!((next_run - searched_up_to).num_seconds(), 62 * 60);

    // An hour goes by.
    w.pass_time(hunt, 61).await?;
    let start = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let due_at = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(30);
    let (p, s) = (w.project, w.payments);
    w.store(&[
        // Found: happened half an hour before it arrived...
        process_event(
            p,
            s,
            "alice",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived - Duration::minutes(30),
            arrived,
        ),
        // ...and from a source whose clock runs half an hour ahead.
        process_event(
            p,
            s,
            "bob",
            "powershell.exe",
            "-EncodedCommand -enc QQBC",
            "Success",
            arrived + Duration::minutes(30),
            arrived,
        ),
        // Left out by the chip, and by the search.
        process_event(
            p,
            s,
            "carol",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Failure",
            arrived,
            arrived,
        ),
        process_event(
            p, s, "dave", "cmd.exe", "/c -enc", "Success", arrived, arrived,
        ),
        // Happened more than a day before it arrived: stored, but no run counts it.
        process_event(
            p,
            s,
            "erin",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived - Duration::hours(25),
            arrived,
        ),
        // Another project's.
        process_event(
            w.other_project,
            s,
            "frank",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived,
            arrived,
        ),
        // Arrived before the window: the run before counted it.
        process_event(
            p,
            s,
            "gina",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            start - Duration::minutes(5),
            start - Duration::minutes(5),
        ),
        // Arrived after the window: the next run counts it.
        process_event(
            p,
            s,
            "hugo",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            now - Duration::seconds(30),
            now - Duration::seconds(30),
        ),
    ])
    .await?;

    let summary = w.run_job().await?;
    assert!(summary.contains("1 found events"), "{summary}");
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let (window_start, window_end, count, error) = runs[0].clone();
    assert_eq!(count, Some(2), "{runs:?}");
    assert_eq!(error, None);
    assert_eq!(window_start, whole_second(start));
    assert!(window_end <= whole_second(Utc::now() - Duration::minutes(2)));
    assert!(window_end >= whole_second(now - Duration::minutes(3)));
    let ran = w.hunt(hunt).await?;
    assert_eq!(ran["lastRunEventCount"], json!(2), "{ran}");
    assert_eq!(ran["lastFoundEventCount"], json!(2), "{ran}");
    assert_eq!(ran["lastRunError"], Value::Null, "{ran}");
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_end));
    assert_eq!(w.moment(hunt, "lastFoundAt").await?, Some(window_end));
    assert_eq!(
        w.moment(hunt, "lastFoundSinceAt").await?,
        Some(window_start)
    );
    // Due a minute ago, every hour: an hour after it was due.
    assert_eq!(
        w.moment(hunt, "nextRunAt").await?,
        Some(due_at + Duration::hours(1))
    );

    // Not due again yet: nothing runs.
    w.run_job().await?;
    assert_eq!(w.runs(hunt).await?.len(), 1);

    // An hour on, the next run counts what arrived since, never the same window twice.
    let later = due_at + Duration::hours(1) + Duration::minutes(1);
    let due = due_hunts(&w.pool, w.project, later).await?;
    assert_eq!(due.len(), 1);
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(outcome.event_count, Some(1), "{outcome:?}");
    assert!(outcome.is_recorded && outcome.is_kept_in_history);
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].0, window_end);
    // A second worker that read the hunt before that run records nothing.
    let stale = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert!(!stale.is_recorded && !stale.is_kept_in_history, "{stale:?}");
    assert_eq!(w.runs(hunt).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_run_whose_author_left_says_why_keeps_its_window_and_runs_again_once_a_teammate_saves_it(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "schedule": "Every Day",
                "notifyUsers": [{ "_id": w.noor.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 24 * 60 + 1).await?;
    let window_start = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let now = Utc::now();
    w.store(&[process_event(
        w.project,
        w.payments,
        "alice",
        "powershell.exe",
        "-enc SQBFAFgA",
        "Success",
        now - Duration::hours(3),
        now - Duration::hours(3),
    )])
    .await?;
    // Maya leaves the project.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
        .bind(w.maya)
        .execute(&w.pool)
        .await?;

    let pass = run_due_hunts(&w.deps, now, StdDuration::from_secs(120)).await?;
    assert_eq!((pass.ran, pass.failed, pass.found), (1, 1, 0), "{pass:?}");
    let failed = w.hunt(hunt).await?;
    assert_eq!(
        failed["lastRunError"],
        json!(run_errors::SCHEDULER_CANNOT_READ),
        "{failed}"
    );
    assert_eq!(failed["lastRunEventCount"], Value::Null, "{failed}");
    // Its window stays where it was; a daily hunt that failed is tried again within the hour.
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_start));
    let retry = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    assert_eq!(
        retry,
        DateTime::from_timestamp_micros((now + Duration::hours(1)).timestamp_micros())
            .ok_or("time")?
    );
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].2, None);
    assert_eq!(
        runs[0].3.as_deref(),
        Some(run_errors::SCHEDULER_CANNOT_READ)
    );

    // Noor saves its schedule as it is: its runs are hers from where they had got to.
    w.change_hunt(w.noor, hunt, json!({ "schedule": "Every Day" }))
        .await?;
    let taken = w.hunt(hunt).await?;
    assert_eq!(
        taken["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{taken}"
    );
    assert_eq!(taken["lastRunError"], Value::Null, "{taken}");
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_start));

    let later = retry + Duration::minutes(1);
    let due = due_hunts(&w.pool, w.project, later).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );
    assert_eq!(w.runs(hunt).await?[1].0, whole_second(window_start));
    Ok(())
}

#[tokio::test]
async fn a_run_reads_only_what_its_author_may_read_as_they_may_read_it_now() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Root's processes",
                "searchQuery": "user:root",
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(10);
    w.store(&[
        process_event(
            w.project, w.payments, "root", "bash", "-c id", "Success", arrived, arrived,
        ),
        process_event(
            w.project, w.billing, "root", "bash", "-c id", "Success", arrived, arrived,
        ),
    ])
    .await?;
    // Read as Maya, a Security Admin: both services' events.
    let due = due_hunts(&w.pool, w.project, now).await?;
    assert_eq!(
        run_hunt(&w.deps, &w.ch, &due[0], now).await.event_count,
        Some(2)
    );

    // Run as Pat, who reads the Payments services' security events only: one.
    sqlx::query(r#"UPDATE "SecurityHunt" SET "scheduledByUserId" = $2, "nextRunAt" = $3, "searchedUpToAt" = $4 WHERE "_id" = $1"#)
        .bind(hunt)
        .bind(w.pat)
        .bind(now - Duration::minutes(1))
        .bind(now - Duration::minutes(62))
        .execute(&w.pool)
        .await?;
    let due = due_hunts(&w.pool, w.project, now).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], now).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );

    // Run as Cy, whose role reads no security events: nothing is read, and the hunt says why.
    sqlx::query(
        r#"UPDATE "SecurityHunt" SET "scheduledByUserId" = $2, "nextRunAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(hunt)
    .bind(w.cy)
    .bind(now - Duration::minutes(1))
    .execute(&w.pool)
    .await?;
    let due = due_hunts(&w.pool, w.project, now + Duration::hours(1)).await?;
    let refused = run_hunt(&w.deps, &w.ch, &due[0], now + Duration::hours(1)).await;
    assert_eq!(refused.event_count, None);
    assert_eq!(refused.error, Some(run_errors::SCHEDULER_CANNOT_READ));
    Ok(())
}

#[tokio::test]
async fn a_run_reads_its_watchlists_now_and_says_so_when_one_is_gone() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let list = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'vip_users', 'User', 'Values', NOW(), NOW())"#,
    )
    .bind(list)
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alice', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(list)
    .execute(&w.pool)
    .await?;
    // A search reading a list the project does not have is refused when it is saved.
    let refused = w
        .save_hunt(
            w.maya,
            json!({ "name": "Nope", "searchQuery": "user:%nope%" }),
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(message)) if message.contains("There is no watchlist named nope")),
        "{refused:?}"
    );
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "VIPs launching PowerShell",
                "searchQuery": "user:%VIP_Users% processname:powershell.exe",
                "schedule": "Every Hour",
                "notifyTeams": [],
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(10);
    w.store(&[
        process_event(
            w.project,
            w.payments,
            "alice",
            "powershell.exe",
            "-nop",
            "Success",
            arrived,
            arrived,
        ),
        process_event(
            w.project,
            w.payments,
            "bob",
            "powershell.exe",
            "-nop",
            "Success",
            arrived,
            arrived,
        ),
    ])
    .await?;
    let due = due_hunts(&w.pool, w.project, now).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], now).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );

    // The list is deleted: the next run says so, and keeps its window.
    sqlx::query(r#"UPDATE "SecurityWatchlist" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(list)
        .execute(&w.pool)
        .await?;
    let later = now + Duration::hours(1);
    let searched_up_to = w.moment(hunt, "searchedUpToAt").await?;
    let due = due_hunts(&w.pool, w.project, later).await?;
    let missing = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(
        missing.error,
        Some(run_errors::WATCHLIST_MISSING),
        "{missing:?}"
    );
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, searched_up_to);
    Ok(())
}

#[tokio::test]
async fn a_hunt_is_saved_as_node_checks_it_and_its_schedule_is_oneuptime_s_to_keep() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let refusal = |result: Result<Uuid, DbError>| match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused: {other:?}"),
    };
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": " ", "searchQuery": "x" }))
                .await
        ),
        messages::ENTER_NAME
    );
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": "All", "searchQuery": "  " }))
                .await
        ),
        messages::ENTER_SEARCH
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "schedule": "Daily" })
            )
            .await
        ),
        messages::UNKNOWN_SCHEDULE
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "timeRange": "Last 24 Hours" })
            )
            .await
        ),
        messages::UNKNOWN_TIME_RANGE
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "schedule": "Every Hour" })
            )
            .await
        ),
        messages::CHOOSE_RECIPIENTS
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "filters": { "projectId": ["x"] } })
            )
            .await
        ),
        messages::UNKNOWN_FILTER
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "libraryHuntId": "nope" })
            )
            .await
        ),
        messages::UNKNOWN_LIBRARY_HUNT
    );

    // A refused save writes nothing.
    assert_eq!(w.hunt_count().await?, 0);

    // Whose access its runs read with is OneUptime's to write: a create that names somebody is
    // saved without it, and runs as the person who saved it.
    let chosen = w
        .save_hunt(
            w.noor,
            json!({
                "name": "As Maya",
                "searchQuery": "x",
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.noor.to_string() }],
                "scheduledByUserId": w.maya.to_string(),
            }),
        )
        .await?;
    let saved_as = w.hunt(chosen).await?;
    assert_eq!(
        saved_as["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{saved_as}"
    );
    sqlx::query(r#"DELETE FROM "SecurityHunt" WHERE "_id" = $1"#)
        .bind(chosen)
        .execute(&w.pool)
        .await?;

    // Opened by hand only, over the past week, by default; added from the library, its starter kept.
    let hunt = w
        .save_hunt(
            w.maya,
            json!({ "name": " Encoded PowerShell ", "searchQuery": SEARCH, "libraryHuntId": "encoded-powershell" }),
        )
        .await?;
    let saved = w.hunt(hunt).await?;
    assert_eq!(saved["name"], json!("Encoded PowerShell"), "{saved}");
    assert_eq!(saved["schedule"], json!("Not Scheduled"), "{saved}");
    assert_eq!(saved["timeRange"], json!("Past 1 Week"), "{saved}");
    assert_eq!(
        saved["libraryHuntId"],
        json!("encoded-powershell"),
        "{saved}"
    );
    for column in ["scheduledByUserId", "nextRunAt", "searchedUpToAt"] {
        assert_eq!(saved[column], Value::Null, "{column}: {saved}");
    }

    // Given a schedule, it runs as the person who gave it, from now on.
    w.change_hunt(
        w.noor,
        hunt,
        json!({ "schedule": "Every 6 Hours", "notifyUsers": [{ "_id": w.noor.to_string() }] }),
    )
    .await?;
    let scheduled = w.hunt(hunt).await?;
    assert_eq!(
        scheduled["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{scheduled}"
    );
    let next = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    let from = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    assert_eq!((next - from).num_seconds(), 6 * 3600 + 120);

    // Nor may a change name whom it runs as, or its window; one its rules refuse writes nothing.
    for sent in [
        json!({ "scheduledByUserId": w.maya.to_string() }),
        json!({ "searchedUpToAt": "2020-01-01T00:00:00.000Z" }),
        json!({ "nextRunAt": "2020-01-01T00:00:00.000Z" }),
        json!({ "searchQuery": " ", "filters": {} }),
    ] {
        let refused = w.change_hunt(w.noor, hunt, sent.clone()).await;
        assert!(refused.is_err(), "{sent}: {refused:?}");
    }
    let unchanged = w.hunt(hunt).await?;
    assert_eq!(
        unchanged["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{unchanged}"
    );
    assert_eq!(unchanged["searchQuery"], json!(SEARCH), "{unchanged}");
    assert_eq!(w.moment(hunt, "nextRunAt").await?, Some(next));
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(from));

    // What its runs found stays when it is taken off its schedule; it runs no more, as nobody.
    sqlx::query(r#"UPDATE "SecurityHunt" SET "lastFoundEventCount" = 4 WHERE "_id" = $1"#)
        .bind(hunt)
        .execute(&w.pool)
        .await?;
    w.change_hunt(w.maya, hunt, json!({ "schedule": "Not Scheduled" }))
        .await?;
    let stopped = w.hunt(hunt).await?;
    for column in ["scheduledByUserId", "nextRunAt", "searchedUpToAt"] {
        assert_eq!(stopped[column], Value::Null, "{column}: {stopped}");
    }
    assert_eq!(stopped["lastFoundEventCount"], json!(4), "{stopped}");

    // A project keeps at most 200 hunts.
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, 'Hunt ' || n, 'x', NOW(), NOW() FROM generate_series(1, 199) AS n"#,
    )
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": "One more", "searchQuery": "x" }))
                .await
        ),
        messages::TOO_MANY_HUNTS
    );
    Ok(())
}
