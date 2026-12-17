//! `OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities` gives a severity created later
//! the notification rules Node's job gave it, and never touches another severity (#14513).
//!
//! Severities are created through the API's service, so their create hook runs as it does in
//! production; the job then runs as the worker runs it.

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JOB: &str = "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities";
const SECRET: &str = "severity-rule-backfill-secret";
const INCIDENT: &str = "When incident on-call policy is executed";
const INCIDENT_EPISODE: &str = "When incident episode on-call policy is executed";
const ALERT: &str = "When alert on-call policy is executed";
const ALERT_EPISODE: &str = "When alert episode on-call policy is executed";

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base)?;
    let incidents = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET);
    register_model_hooks(&mut hooks, &incidents)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn run(deps: &ExecutorDeps) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{JOB} runs on the server");
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Creates a severity through the API's service, as the Dashboard does.
async fn create_severity(
    records: &PgService,
    table: &str,
    project: Uuid,
    name: &str,
) -> TestResult<Uuid> {
    let created = records
        .create(
            find_table(table).ok_or("the severity table")?,
            object(json!({"projectId": project, "name": name, "color": "#aa0000"})),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    Ok(Uuid::parse_str(
        created
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the severity's id")?,
    )?)
}

/// A seeded severity, made two days ago: outside the job's hour.
async fn seed_severity(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    order: i16,
    archived: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order",
               "isArchived", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev ' || $3::text, 'sev-' || $1::text, '#ff0000', $3, $4,
                   NOW() - INTERVAL '2 days', NOW() - INTERVAL '2 days')"#
    )))
    .bind(id)
    .bind(project)
    .bind(order)
    .bind(archived)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A person with a verified email in the project, added `added_ago` ago.
async fn seed_member(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    added_ago: ChronoDuration,
) -> TestResult<(Uuid, Uuid)> {
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
    )
    .bind(user)
    .bind(format!("{name}-{user}@example.com"))
    .bind(format!("{name}-{user}"))
    .execute(pool)
    .await?;
    let email = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email",
               "verificationCode", "isVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'code', TRUE, $5, $5)"#,
    )
    .bind(email)
    .bind(project)
    .bind(user)
    .bind(format!("{name}-{user}@example.com"))
    .bind(Utc::now() - added_ago)
    .execute(pool)
    .await?;
    Ok((user, email))
}

/// One of a person's rules, as the Dashboard's On-Call Rules page writes it.
struct SeedRule<'a> {
    user: Uuid,
    rule_type: &'a str,
    severity_column: &'a str,
    severity: Uuid,
    method: Option<(&'a str, Uuid)>,
    wait: i32,
    push: Option<(&'a str, i32)>,
}

async fn seed_rule(pool: &PgPool, project: Uuid, rule: SeedRule<'_>) -> TestResult {
    let (method_column, method_id, opt_out) = match rule.method {
        Some((column, id)) => (format!(r#", "{column}""#), Some(id), false),
        None => (String::new(), None, true),
    };
    let method_value = if method_id.is_some() { ", $10" } else { "" };
    let (level, repeat) = rule.push.unwrap_or(("Critical", 0));
    let query = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType",
               "{severity}", "notifyAfterMinutes", "isOptOut", "pushNotificationLevel",
               "repeatEveryMinutes", "createdAt", "updatedAt"{method_column})
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, NOW() - INTERVAL '1 day',
                   NOW() - INTERVAL '1 day'{method_value})"#,
        severity = rule.severity_column,
    )))
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(rule.user)
    .bind(rule.rule_type)
    .bind(rule.severity)
    .bind(rule.wait)
    .bind(opt_out)
    .bind(level)
    .bind(repeat);
    let query = match method_id {
        Some(id) => query.bind(id),
        None => query,
    };
    query.execute(pool).await?;
    Ok(())
}

/// The rules on a severity: who, which type, which way to be reached (or opt-out), after how
/// long, and a push rule's level and repeat.
async fn rules_on(
    pool: &PgPool,
    column: &str,
    severity: Uuid,
) -> TestResult<BTreeSet<(Uuid, String, String, i32)>> {
    let rows: Vec<(
        Uuid,
        String,
        i32,
        bool,
        String,
        i32,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
    )> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "userId", "ruleType", "notifyAfterMinutes", COALESCE("isOptOut", FALSE),
                      "pushNotificationLevel", "repeatEveryMinutes",
                      "userEmailId", "userCallId", "userPushId"
               FROM "UserNotificationRule"
               WHERE "{column}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(severity)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(user, rule_type, wait, opt_out, level, repeat, email, call, push)| {
                let method = if opt_out {
                    "opt-out".to_string()
                } else if let Some(id) = email {
                    format!("email:{id}")
                } else if let Some(id) = call {
                    format!("call:{id}")
                } else if let Some(id) = push {
                    format!("push:{id}:{level}:{repeat}")
                } else {
                    "none".to_string()
                };
                (user, rule_type, method, wait)
            },
        )
        .collect())
}

fn expect(user: Uuid, rule_type: &str, method: String, wait: i32) -> (Uuid, String, String, i32) {
    (user, rule_type.to_string(), method, wait)
}

#[tokio::test]
async fn a_new_severity_gets_its_responders_rules_and_no_other_severity_is_touched() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_ou_jobs_table(&pool).await?;
    let project = Uuid::new_v4();
    // The default ladder emails at once and after 10 minutes (and texts after 5).
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "defaultPagingLadder", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', 'acme-' || $1::text, $2, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(json!([
        {"channel": "Email", "notifyAfterMinutes": 0},
        {"channel": "SMS", "notifyAfterMinutes": 5},
        {"channel": "Email", "notifyAfterMinutes": 10}
    ]))
    .execute(&pool)
    .await?;

    let sev1 = seed_severity(&pool, "IncidentSeverity", project, 1, false).await?;
    let sev2 = seed_severity(&pool, "IncidentSeverity", project, 2, false).await?;
    let archived = seed_severity(&pool, "IncidentSeverity", project, 3, true).await?;
    let alert_sev = seed_severity(&pool, "AlertSeverity", project, 1, false).await?;

    let two_days = ChronoDuration::days(2);
    let (ana, ana_email) = seed_member(&pool, project, "ana", two_days).await?;
    let (ben, ben_email) = seed_member(&pool, project, "ben", two_days).await?;
    let (cy, cy_email) = seed_member(&pool, project, "cy", two_days).await?;
    let (eve, eve_email) = seed_member(&pool, project, "eve", two_days).await?;
    let (fay, fay_email) = seed_member(&pool, project, "fay", two_days).await?;
    let ana_call = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "version", "projectId", "userId", "phone", "verificationCode", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, '+15555550100', 'code', NOW(), NOW())"#,
    )
    .bind(ana_call)
    .bind(project)
    .bind(ana)
    .execute(&pool)
    .await?;
    let ana_push = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'token', 'iOS', NOW(), NOW())"#,
    )
    .bind(ana_push)
    .bind(project)
    .bind(ana)
    .execute(&pool)
    .await?;

    let incident =
        |user: Uuid, severity: Uuid, method: Option<(&'static str, Uuid)>, wait: i32| SeedRule {
            user,
            rule_type: INCIDENT,
            severity_column: "incidentSeverityId",
            severity,
            method,
            wait,
            push: None,
        };
    // Ana pages by push at once, email at once and a call after 5 minutes on both live
    // severities; her push alerts differ, so the first card's settings win the tie.
    for (severity, push) in [(sev1, ("Standard", 5)), (sev2, ("Critical", 0))] {
        seed_rule(
            &pool,
            project,
            incident(ana, severity, Some(("userEmailId", ana_email)), 0),
        )
        .await?;
        seed_rule(
            &pool,
            project,
            incident(ana, severity, Some(("userCallId", ana_call)), 5),
        )
        .await?;
        seed_rule(
            &pool,
            project,
            SeedRule {
                push: Some(push),
                ..incident(ana, severity, Some(("userPushId", ana_push)), 0)
            },
        )
        .await?;
    }
    // Ben opted out of both; Eve removed her rules on the second; Fay has rules only on an
    // archived severity; Cy has none of the type.
    seed_rule(&pool, project, incident(ben, sev1, None, 0)).await?;
    seed_rule(&pool, project, incident(ben, sev2, None, 0)).await?;
    seed_rule(
        &pool,
        project,
        incident(eve, sev1, Some(("userEmailId", eve_email)), 0),
    )
    .await?;
    seed_rule(
        &pool,
        project,
        incident(fay, archived, Some(("userEmailId", fay_email)), 15),
    )
    .await?;
    // Ana is called at once when an alert of the alert severity pages her.
    seed_rule(
        &pool,
        project,
        SeedRule {
            rule_type: ALERT,
            severity_column: "alertSeverityId",
            ..incident(ana, alert_sev, Some(("userCallId", ana_call)), 0)
        },
    )
    .await?;
    let sev2_before = rules_on(&pool, "incidentSeverityId", sev2).await?;

    let records = service(&pool)?;
    let new_sev = create_severity(&records, "IncidentSeverity", project, "Sev 4").await?;
    let new_alert_sev = create_severity(&records, "AlertSeverity", project, "Alert sev 2").await?;
    // Dee joins after the severities were made: her own defaults cover them.
    let (dee, _) = seed_member(&pool, project, "dee", ChronoDuration::zero()).await?;

    // The create hooks queue the job, and write no rule themselves.
    let queued: Vec<String> = sqlx::query_scalar(
        r#"SELECT "idempotency_key" FROM "ou_jobs"
           WHERE "queue" = 'Worker' AND "payload"->>'jobName' = $1 ORDER BY "id""#,
    )
    .bind(JOB)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        queued,
        vec![format!("{JOB}:{new_sev}"), format!("{JOB}:{new_alert_sev}")]
    );
    assert!(rules_on(&pool, "incidentSeverityId", new_sev)
        .await?
        .is_empty());
    assert_eq!(
        rules_on(&pool, "incidentSeverityId", sev2).await?,
        sev2_before
    );

    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(records), cache);
    let written = run(&deps).await?;

    let email = |id: Uuid| format!("email:{id}");
    let mut expected: BTreeSet<_> = [
        expect(ana, INCIDENT, format!("push:{ana_push}:Standard:5"), 0),
        expect(ana, INCIDENT, email(ana_email), 0),
        expect(ana, INCIDENT, format!("call:{ana_call}"), 5),
        expect(ben, INCIDENT, "opt-out".to_string(), 0),
        expect(cy, INCIDENT, email(cy_email), 0),
        expect(cy, INCIDENT, email(cy_email), 10),
        expect(eve, INCIDENT, email(eve_email), 0),
        expect(fay, INCIDENT, email(fay_email), 15),
    ]
    .into_iter()
    .collect();
    // Nobody has a rule for incident episodes: everyone who was a member before gets the
    // default ladder's email steps.
    for (user, user_email) in [
        (ana, ana_email),
        (ben, ben_email),
        (cy, cy_email),
        (eve, eve_email),
        (fay, fay_email),
    ] {
        expected.insert(expect(user, INCIDENT_EPISODE, email(user_email), 0));
        expected.insert(expect(user, INCIDENT_EPISODE, email(user_email), 10));
    }
    let new_rules = rules_on(&pool, "incidentSeverityId", new_sev).await?;
    assert_eq!(new_rules, expected);
    assert!(
        new_rules.iter().all(|(user, ..)| *user != dee),
        "Dee joined since"
    );
    // The severity Eve emptied stays empty for her, and no other severity changed.
    assert_eq!(
        rules_on(&pool, "incidentSeverityId", sev2).await?,
        sev2_before
    );

    // The alert severity: Ana's call is mirrored; the rest get the default emails.
    let alert_rules = rules_on(&pool, "alertSeverityId", new_alert_sev).await?;
    assert!(alert_rules.contains(&expect(ana, ALERT, format!("call:{ana_call}"), 0)));
    assert!(alert_rules.contains(&expect(cy, ALERT, email(cy_email), 10)));
    assert!(alert_rules.contains(&expect(ana, ALERT_EPISODE, email(ana_email), 0)));
    assert!(!alert_rules.contains(&expect(ana, ALERT, email(ana_email), 0)));
    assert_eq!(
        written,
        u64::try_from(new_rules.len() + alert_rules.len())?,
        "the run counts the rules it wrote"
    );

    // A second run writes nothing twice.
    assert_eq!(run(&deps).await?, 0);
    assert_eq!(
        rules_on(&pool, "incidentSeverityId", new_sev).await?,
        new_rules
    );
    Ok(())
}
