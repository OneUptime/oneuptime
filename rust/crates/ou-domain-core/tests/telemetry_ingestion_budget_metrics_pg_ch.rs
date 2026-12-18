//! Every telemetry ingestion budget the gate counted today is published as
//! the `oneuptime.telemetry.budget.*` gauges, and its Project Owners told
//! once a day when it crosses the warning threshold and when it is used up
//! (Node's `TelemetryIngestionBudgetMetrics`), on a live PostgreSQL,
//! ClickHouse and Valkey: the project's own budget, a key's, a team's and
//! the project's total, each with the limit in force for it.

use async_trait::async_trait;
use chrono::{Duration, Utc};
use fred::interfaces::{ClientLike, LuaInterface};
use futures::FutureExt;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::telemetry_ingestion_budget_metrics::{
    metric, stop, PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_telemetry::{budget_active_set_key, budget_day_key, compute_budget_day};
use ou_testkit::{or_skip, TestClickHouseDatabase};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;
/// A zone a quarter hour off UTC's hours, which the budget day is read in.
const TIMEZONE: &str = "Asia/Kathmandu";
const HSET_LUA: &str = "return redis.call('HSET', KEYS[1], unpack(ARGV))";
const HGET_LUA: &str = "return redis.call('HGET', KEYS[1], ARGV[1])";

#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

impl Mailbox {
    fn subjects(&self) -> Vec<String> {
        self.sent
            .lock()
            .map(|sent| sent.iter().map(|message| message.subject.clone()).collect())
            .unwrap_or_default()
    }
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if let Ok(mut sent) = self.0.sent.lock() {
            sent.push(message.clone());
        }
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// The worker's stores, with a mailbox for what the owners are told.
fn deps(pool: &PgPool, mailbox: &Arc<Mailbox>) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(ou_cache::LocalCacheBackend::new(1000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
    ]))
    .with_mail_service(mail)
}

/// The job, as the server runs it: the executor its registry resolves.
async fn run(deps: &ExecutorDeps) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS, false)
        .ok_or("the catalog has the job")?;
    assert!(registry.runs(spec), "the server runs the job");
    let ctx = WorkerJobContext::new(
        PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    Ok(registry.resolve(spec).execute(spec, &ctx).await)
}

/// A ClickHouse database of the test's own with `MetricItemV3` alone.
async fn clickhouse() -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, AnyError> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = ou_db_ch::testing::client_for(&db)?;
    let mut text = String::new();
    for object in ou_db_ch::ClickHouseBaseline::embedded()?.objects() {
        if object.name() == "MetricItemV3" || object.name() == "MetricItemV3Local" {
            text.push_str(&format!(
                "-- ou:statement {}\n{}\n\n",
                object.name(),
                object.statement()
            ));
        }
    }
    let baseline = ou_db_ch::ClickHouseBaseline::parse(&text)?;
    let target =
        ou_db_ch::ClusterTarget::new(db.database(), ou_db_ch::testing::TEST_CLUSTER, None)?;
    ou_db_ch::apply_clickhouse_baseline(&client, &baseline, &target).await?;
    Ok(Some((db, client)))
}

/// Sets a day hash's fields, as the gate's script leaves them.
async fn hset(valkey: &ValkeyCacheBackend, key: &str, fields: &[(&str, String)]) -> TestResult {
    let mut arguments = Vec::new();
    for (field, value) in fields {
        arguments.push((*field).to_string());
        arguments.push(value.clone());
    }
    let _: i64 = valkey
        .client()
        .eval(HSET_LUA, vec![key.to_string()], arguments)
        .await?;
    Ok(())
}

async fn hget(
    valkey: &ValkeyCacheBackend,
    key: &str,
    field: &str,
) -> Result<Option<String>, AnyError> {
    Ok(valkey
        .client()
        .eval(HGET_LUA, vec![key.to_string()], vec![field.to_string()])
        .await?)
}

async fn command(
    valkey: &ValkeyCacheBackend,
    name: &'static str,
    arguments: Vec<String>,
) -> TestResult {
    let _: fred::types::Value = valkey
        .client()
        .custom(
            fred::types::CustomCommand::new_static(name, fred::types::ClusterHash::FirstKey, false),
            arguments,
        )
        .await?;
    Ok(())
}

/// The rows published for `project`, by name and scope.
async fn published(ch: &ClickHouseClient, project: Uuid) -> Result<Vec<Value>, AnyError> {
    Ok(ch
        .query_json_rows(&format!(
            "SELECT name, attributes, toFloat64(value) AS value, toString(primaryEntityId) AS entity, primaryEntityType AS entityType, toString(retentionDate) AS retention FROM {}.MetricItemV3 WHERE projectId = '{project}' ORDER BY name, attributes['scope'], attributes['signal']",
            ch.database()
        ))
        .await?)
}

fn row<'a>(rows: &'a [Value], name: &str, scope: &str, signal: &str) -> Option<&'a Value> {
    rows.iter().find(|row| {
        row["name"] == name
            && row["attributes"]["scope"] == scope
            && row["attributes"]["signal"] == signal
    })
}

#[tokio::test]
async fn every_budget_counted_today_is_published_and_its_owners_told_once_a_day() -> TestResult {
    let (_pg, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let (_chdb, ch) = or_skip!(clickhouse().await?);

    // The budget day resets at a minute this run picks, 3 to 21 hours from
    // now, so it does not turn over while the test runs, and its id (the
    // minute it started) is this run's own: the job counts every scope in
    // the day's set, and another run's, in the same Valkey, would be counted
    // too (#15092).
    let now = Utc::now();
    let zone: ou_tz::Tz = TIMEZONE.parse()?;
    let ahead = Duration::minutes(180 + i64::try_from(Uuid::new_v4().as_u128() % 1080)?);
    let reset_time = (now + ahead)
        .with_timezone(&zone)
        .format("%H:%M")
        .to_string();
    let day = compute_budget_day(now, Some(&reset_time), Some(TIMEZONE));

    // The instance: 1 GB of logs a day, 10 GB across every signal, warned
    // at 80%, the series kept a week, and email sent by SMTP (the mailbox
    // stands in for it).
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
             "logsDailyIngestionBudgetInGB", "totalDailyIngestionBudgetInGB",
             "telemetryIngestionBudgetWarningPercent", "telemetryIngestionBudgetResetTime",
             "telemetryIngestionBudgetResetTimezone", "monitorMetricRetentionInDays",
             "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ('00000000-0000-0000-0000-000000000000', now(), now(), 1, 1, 10, 80, $1, $2, 7,
             'Custom SMTP', 'smtp.test.local', 587, 'alerts@oneuptime.com', 'OneUptime')"#,
    )
    .bind(&reset_time)
    .bind(TIMEZONE)
    .execute(&pool)
    .await?;

    let (project, key, gone_key, team, owner, owners_team) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;
    // Its owner, by the Project Owner permission of their team.
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name") VALUES ($1, 1, 'owner@example.com', $2, 'Owner')"#)
        .bind(owner)
        .bind(format!("owner-{owner}"))
        .execute(&pool)
        .await?;
    for (id, name) in [(owners_team, "Owners"), (team, "Payments")] {
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("team-{id}"))
            .execute(&pool)
            .await?;
    }
    sqlx::query(r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES (1, $1, $2, $3, true)"#)
        .bind(project)
        .bind(owners_team)
        .bind(owner)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission") VALUES (1, $1, $2, 'ProjectOwner')"#)
        .bind(project)
        .bind(owners_team)
        .execute(&pool)
        .await?;
    // A key with half a GB of logs a day of its own, and one deleted since.
    for (id, name, deleted) in [(key, "edge", false), (gone_key, "gone", true)] {
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "secretKey", "version", "logsDailyIngestionBudgetInGB", "deletedAt")
               VALUES ($1, $2, $3, $4, 1, 0.5, CASE WHEN $5 THEN now() ELSE NULL END)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("secret-{id}"))
        .bind(deleted)
        .execute(&pool)
        .await?;
    }
    // The team's quarter of a GB of logs.
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionTeamLabelBudget" ("_id", "projectId", "teamId", "logsDailyIngestionBudgetInGB", "version")
           VALUES ($1, $2, $3, 0.25, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;

    // The day's counters, as the gate leaves them: the project's logs past
    // the warning and throttled, the key's used up, the total and the team
    // below theirs; a deleted key, a signal nobody knows and a member that
    // is not one are passed over.
    let warned = (now - Duration::minutes(20)).timestamp_millis().to_string();
    let exhausted = (now - Duration::minutes(10)).timestamp_millis().to_string();
    let project_text = project.to_string();
    let scopes = [
        (
            "project",
            project_text.clone(),
            "logs",
            vec![
                ("used", (900 * MIB).to_string()),
                ("throttledRequests", "3".to_string()),
                ("warnedAt", warned.clone()),
            ],
        ),
        (
            "ingestion-key",
            key.to_string(),
            "logs",
            vec![
                ("used", (600 * MIB).to_string()),
                ("dropped", (10 * MIB).to_string()),
                ("droppedRequests", "2".to_string()),
                ("warnedAt", warned.clone()),
                ("exhaustedAt", exhausted.clone()),
            ],
        ),
        (
            "project",
            project_text.clone(),
            "total",
            vec![("used", (3 * GIB / 2).to_string())],
        ),
        (
            "team",
            team.to_string(),
            "logs",
            vec![("used", (100 * MIB).to_string())],
        ),
        (
            "ingestion-key",
            gone_key.to_string(),
            "logs",
            vec![("used", MIB.to_string())],
        ),
        (
            "project",
            project_text.clone(),
            "carrier-pigeons",
            vec![("used", MIB.to_string())],
        ),
    ];
    let active = budget_active_set_key(&day.id);
    let mut day_keys = Vec::new();
    let mut members = vec!["not-a-member".to_string()];
    for (scope, scope_id, signal, fields) in &scopes {
        let day_key = budget_day_key(&day.id, scope, scope_id, signal);
        let mut fields = fields.clone();
        fields.push(("createdAt", now.timestamp_millis().to_string()));
        hset(&valkey, &day_key, &fields).await?;
        day_keys.push(day_key);
        members.push(format!("{project}|{scope}|{scope_id}|{signal}"));
    }
    let mut sadd = vec![active.clone()];
    sadd.extend(members.iter().cloned());
    command(&valkey, "SADD", sadd).await?;

    let outcome = AssertUnwindSafe(async {
        let mailbox = Arc::new(Mailbox::default());
        let with_stores = deps(&pool, &mailbox)
            .with_clickhouse(ch.clone())
            .with_valkey(Arc::clone(&valkey));

        let first = run(&with_stores).await??;
        assert_eq!(
            first.summary,
            format!("{PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS}: done, 10 row(s) for 6 scope(s), 2 notice(s).")
        );
        assert_eq!(first.records_processed, 10);

        let rows = published(&ch, project).await?;
        assert_eq!(rows.len(), 10, "{rows:#?}");
        let value = |name: &str, scope: &str, signal: &str| -> Option<f64> {
            row(&rows, name, scope, signal).and_then(|row| row["value"].as_f64())
        };
        // The project's logs: 900 MiB of its 1 GB, and three requests throttled.
        assert_eq!(value(metric::USED_BYTES, "project", "logs"), Some((900 * MIB) as f64));
        assert_eq!(value(metric::USED_PERCENT, "project", "logs"), Some(87.89));
        assert_eq!(value(metric::THROTTLED_REQUESTS, "project", "logs"), Some(3.0));
        assert_eq!(value(metric::DROPPED_BYTES, "project", "logs"), None);
        // The key: 600 MiB of its own half GB, 10 MiB dropped since.
        assert_eq!(value(metric::USED_PERCENT, "ingestion-key", "logs"), Some(117.18));
        assert_eq!(value(metric::DROPPED_BYTES, "ingestion-key", "logs"), Some((10 * MIB) as f64));
        // The total: 1.5 GiB of 10 GB; the team: 100 MiB of a quarter GB.
        assert_eq!(value(metric::USED_PERCENT, "project", "total"), Some(15.0));
        assert_eq!(value(metric::USED_PERCENT, "team", "logs"), Some(39.06));
        let key_row = row(&rows, metric::USED_BYTES, "ingestion-key", "logs").ok_or("the key's row")?;
        assert_eq!(key_row["attributes"]["ingestionKeyId"], key.to_string());
        assert_eq!(key_row["attributes"]["ingestionKeyName"], "edge");
        assert_eq!(key_row["attributes"]["projectId"], project.to_string());
        assert_eq!(key_row["entity"], project.to_string());
        assert_eq!(key_row["entityType"], "Unknown");
        let kept = (now + Duration::days(7)).format("%Y-%m-%d").to_string();
        assert!(key_row["retention"].as_str().is_some_and(|at| at.starts_with(&kept)), "{key_row}");
        let team_row = row(&rows, metric::USED_BYTES, "team", "logs").ok_or("the team's row")?;
        assert_eq!(team_row["attributes"]["teamId"], team.to_string());
        assert_eq!(team_row["attributes"]["teamName"], "Payments");

        // The owners are told of the warning and of the key's budget used
        // up - and nothing else.
        let mut subjects = mailbox.subjects();
        subjects.sort();
        assert_eq!(
            subjects,
            [
                "Logs ingestion budget 87% used in Acme".to_string(),
                "Logs ingestion budget used up for ingestion key \"edge\" in Acme".to_string(),
            ]
        );
        let told = mailbox
            .sent
            .lock()
            .map(|sent| sent.iter().map(|message| format!("{message:?}")).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(told.iter().all(|message| message.contains("owner@example.com")), "{told:?}");
        let link = format!("https://app.example.com/dashboard/{project}/settings/usage-history");
        assert!(told.iter().all(|message| message.contains(&link)), "{told:?}");
        // Each is claimed on its day hash: the key's warning with its
        // exhaustion, so it never follows it.
        for (day_key, fields) in [
            (&day_keys[0], ["warningNoticeAt"].as_slice()),
            (&day_keys[1], ["exhaustedNoticeAt", "warningNoticeAt"].as_slice()),
        ] {
            for field in fields {
                assert!(hget(&valkey, day_key, field).await?.is_some(), "{day_key} {field}");
            }
        }

        // The names are in the project's metric catalog, with their units.
        let units: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "unit" FROM "MetricType" WHERE "projectId" = $1 ORDER BY "name""#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            units,
            [
                (metric::DROPPED_BYTES.to_string(), Some("By".to_string())),
                (metric::THROTTLED_REQUESTS.to_string(), Some("{request}".to_string())),
                (metric::USED_BYTES.to_string(), Some("By".to_string())),
                (metric::USED_PERCENT.to_string(), Some("%".to_string())),
            ]
        );

        // The next tick posts the day's figures again, and tells no one twice.
        let second = run(&with_stores).await??;
        assert_eq!(
            second.summary,
            format!("{PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS}: done, 10 row(s) for 6 scope(s), 0 notice(s).")
        );
        assert_eq!(mailbox.subjects().len(), 2);

        // Without Valkey nothing is known of today, and nothing - never a 0
        // - is posted.
        let without_valkey = run(&deps(&pool, &mailbox).with_clickhouse(ch.clone())).await??;
        assert_eq!(
            without_valkey.summary,
            format!("{PUBLISH_TELEMETRY_INGESTION_BUDGET_METRICS}: {}, 0 row(s) for 0 scope(s), 0 notice(s).", stop::COUNTERS_UNAVAILABLE)
        );
        assert_eq!(published(&ch, project).await?.len(), 20);

        // And without ClickHouse the job fails, saying why.
        let without_clickhouse = run(&deps(&pool, &mailbox).with_valkey(Arc::clone(&valkey))).await?;
        assert!(
            matches!(&without_clickhouse, Err(HandlerError::Failed(why)) if why.contains("needs ClickHouse")),
            "{without_clickhouse:?}"
        );
        Ok::<(), AnyError>(())
    })
    .catch_unwind()
    .await;

    // The test's own keys, gone whatever it found, a failed assertion too.
    let mut del = day_keys.clone();
    del.push(active);
    command(&valkey, "DEL", del).await?;
    match outcome {
        Ok(outcome) => outcome,
        Err(failed) => std::panic::resume_unwind(failed),
    }
}
