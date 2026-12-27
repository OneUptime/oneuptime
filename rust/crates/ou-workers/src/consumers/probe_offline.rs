//! Consumer for the `"probe-offline-report"` queue (`#14142`, Node's
//! `ProbeOfflineReport` + `ProbeOffline.hbs`).
//!
//! When a self-hosted probe starts and cannot reach websites or port 80 on the
//! internet, `ou-ingest` enqueues `{"probeId": "<uuid>", "statusReport": {...}}`
//! onto `"probe-offline-report"` in PostgreSQL `ou_jobs`. This consumer:
//! - skips ping-only failures (the probe falls back to TCP port 80 for ping);
//! - skips when `billing_enabled` is `true` (OneUptime Cloud);
//! - writes down what is owed for the rest, which has a job of its own
//!   ([`crate::owed_notices`]).
//!
//! That job sends `ProbeOffline.hbs` to `GlobalConfig.adminNotificationEmail` for global probes,
//! or to `ProjectOwner` members for custom project probes: at most once per 24h per probe, by a
//! claim (`probe-offline-email-{probeId}`) that is given back while nobody could be told, and
//! that a cache which does not answer does not hold up.

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use crate::owed_notices::{self, Notice, Telling};
use async_trait::async_trait;
use chrono::Utc;
use ou_notifications::email_service::EmailSendOptions;
use ou_notifications::email_templates::EmailEnvelope;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::Row;
use std::time::Duration;
use uuid::Uuid;

/// Raw `ou_jobs.queue` name and registered handler name for probe offline reports.
pub const PROBE_OFFLINE_REPORT_QUEUE: &str = "probe-offline-report";

/// The job that sends the email.
pub const PROBE_OFFLINE_NOTICE_JOB_NAME: &str = "Probe:TellThatItCannotReachTheInternet";

/// Cache key namespace for daily per-probe email deduplication.
pub const PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE: &str = "probe-offline-email";

/// Minimum interval between offline emails for the same probe (24 hours).
pub const PROBE_OFFLINE_EMAIL_EVERY_SECONDS: u64 = 24 * 60 * 60;

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Explanation shown in `ProbeOffline.hbs` for global probes.
pub const GLOBAL_PROBE_OFFLINE_EMAIL_REASON: &str =
    "This email is sent to you because you have listed this email as a notification email in the Admin Dashboard. To change this email, please visit Admin Dashboard > Settings > Notifications > Emails.";

/// Explanation shown in `ProbeOffline.hbs` for project-owned custom probes.
pub const PROJECT_PROBE_OFFLINE_EMAIL_REASON: &str =
    "This email is sent to you because you are listed as an owner of the project that this probe is associated with. To change this email, please visit the Project Dashboard > Settings > Teams and Members > Owners.";

/// Connectivity check failure flags parsed from a probe's startup status report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOfflineChecks {
    /// Probe could not reach well-known websites over HTTPS.
    pub is_website_check_offline: bool,
    /// Probe could not send ICMP ping packets.
    pub is_ping_check_offline: bool,
    /// Probe could not connect to well-known servers on TCP port 80.
    pub is_port_check_offline: bool,
}

/// Input parameters for constructing `ProbeOffline.hbs` template variables.
#[derive(Debug, Clone)]
pub struct ProbeOfflineEmailVarsInput<'a> {
    /// Probe display name.
    pub probe_name: Option<&'a str>,
    /// Probe description.
    pub probe_description: Option<&'a str>,
    /// Project ID (`None` for global probes).
    pub project_id: Option<Uuid>,
    /// Probe ID.
    pub probe_id: Uuid,
    /// Optional probe host name reported in `statusReport.hostname`.
    pub hostname: Option<&'a str>,
    /// Why the recipient received this email.
    pub email_reason: &'a str,
    /// Parsed check flags.
    pub checks: ProbeOfflineChecks,
}

/// Pure helpers mirroring Node's `ProbeOfflineReport` (`ProbeOfflineReport.ts`).
#[derive(Debug, Default)]
pub struct ProbeOfflineReport;

impl ProbeOfflineReport {
    /// Reads failure flags from a `statusReport` JSON value. Anything absent or
    /// falsy is treated as working.
    pub fn read_checks(status_report: Option<&Value>) -> ProbeOfflineChecks {
        let Some(obj) = status_report.and_then(Value::as_object) else {
            return ProbeOfflineChecks::default();
        };
        let truthy = |key: &str| -> bool {
            match obj.get(key) {
                Some(Value::Bool(b)) => *b,
                Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
                Some(Value::String(s)) => !s.is_empty(),
                Some(Value::Array(_) | Value::Object(_)) => true,
                Some(Value::Null) | None => false,
            }
        };
        ProbeOfflineChecks {
            is_website_check_offline: truthy("isWebsiteCheckOffline"),
            is_ping_check_offline: truthy("isPingCheckOffline"),
            is_port_check_offline: truthy("isPortCheckOffline"),
        }
    }

    /// Whether the report merits an email: true only when websites or port 80
    /// failed. A probe that only cannot ping falls back to TCP port 80.
    pub const fn needs_email(checks: ProbeOfflineChecks) -> bool {
        checks.is_website_check_offline || checks.is_port_check_offline
    }

    /// Short description of what failed, appended after the probe name.
    pub const fn get_problem(checks: ProbeOfflineChecks) -> &'static str {
        if checks.is_website_check_offline && checks.is_port_check_offline {
            "cannot reach the internet"
        } else if checks.is_website_check_offline {
            "cannot reach websites"
        } else if checks.is_port_check_offline {
            "cannot connect on port 80"
        } else {
            "cannot ping"
        }
    }

    /// Literal email subject naming the probe and its failure mode.
    pub fn get_subject(probe_name: Option<&str>, checks: ProbeOfflineChecks) -> String {
        let trimmed = probe_name.map(str::trim).unwrap_or_default();
        let who = if trimmed.is_empty() {
            "A probe".to_string()
        } else {
            format!("Probe {trimmed}")
        };
        format!("ACTION REQUIRED: {who} {}", Self::get_problem(checks))
    }

    /// Detailed prose explaining which checks failed and what that means for monitors.
    pub fn describe_issue(checks: ProbeOfflineChecks) -> String {
        let mut sentences = Vec::new();
        if checks.is_website_check_offline {
            sentences.push(
                "This probe could not reach well-known websites over HTTPS, so its website and API monitors may report sites offline that are up.",
            );
        }
        if checks.is_port_check_offline {
            sentences.push(
                "This probe could not connect to well-known servers on port 80, so its port monitors may report servers offline that are up.",
            );
        }
        if checks.is_ping_check_offline {
            if Self::needs_email(checks) {
                sentences.push(
                    "It cannot ping either, so its ping monitors may report hosts offline that are up.",
                );
            } else {
                sentences.push(
                    "This probe cannot ping, so it checks ping monitors over TCP port 80 instead.",
                );
            }
        }
        sentences.join(" ")
    }

    /// Builds the exact 8 template variables consumed by `ProbeOffline.hbs`.
    pub fn get_email_vars(input: &ProbeOfflineEmailVarsInput<'_>) -> Map<String, Value> {
        let mut vars = Map::new();
        vars.insert(
            "probeName".to_string(),
            Value::String(input.probe_name.unwrap_or_default().to_string()),
        );
        vars.insert(
            "probeDescription".to_string(),
            Value::String(input.probe_description.unwrap_or_default().to_string()),
        );
        vars.insert(
            "projectId".to_string(),
            Value::String(
                input
                    .project_id
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
            ),
        );
        vars.insert(
            "probeId".to_string(),
            Value::String(input.probe_id.to_string()),
        );
        vars.insert(
            "hostname".to_string(),
            Value::String(input.hostname.unwrap_or_default().to_string()),
        );
        vars.insert(
            "emailReason".to_string(),
            Value::String(input.email_reason.to_string()),
        );
        vars.insert(
            "problem".to_string(),
            Value::String(Self::get_problem(input.checks).to_string()),
        );
        vars.insert(
            "issue".to_string(),
            Value::String(Self::describe_issue(input.checks)),
        );
        vars
    }

    /// Cache key for today's per-probe deduplication entry (`probe-offline-email-{probeId}`).
    pub fn daily_claim_key(probe_id: Uuid) -> String {
        format!("{PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE}-{probe_id}")
    }
}

/// Queue consumer draining `"probe-offline-report"` jobs (`#14142`).
#[derive(Debug, Clone)]
pub struct ProbeOfflineReportConsumer {
    deps: ExecutorDeps,
}

impl ProbeOfflineReportConsumer {
    /// Creates a consumer backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeOfflineReportConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        handle_probe_offline_report(&self.deps, &ctx.payload).await
    }
}

fn unwrap_payload(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

/// Processes a single `"probe-offline-report"` payload end-to-end.
pub async fn handle_probe_offline_report(
    deps: &ExecutorDeps,
    payload: &Value,
) -> Result<(), HandlerError> {
    if deps.billing_enabled {
        return Ok(());
    }

    let data = unwrap_payload(payload);
    let Some(probe_id) = data
        .get("probeId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    else {
        return Ok(());
    };

    let status_report = data.get("statusReport");
    let checks = ProbeOfflineReport::read_checks(status_report);
    if !ProbeOfflineReport::needs_email(checks) {
        return Ok(());
    }

    let hostname = status_report
        .and_then(|report| report.get("hostname"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|hostname| !hostname.is_empty());
    let notice = ProbeWithoutInternet {
        probe_id,
        checks,
        hostname: hostname.map(str::to_string),
    };
    // One that waits says it already.
    let key = format!("probe-without-internet:{probe_id}");
    let owed = notice.owed(format!("{key}:{}", Utc::now().timestamp_millis()));
    let written = owed.unless_owed(key).write_down(&deps.pool).await;
    written.map_err(failed)
}

/// What is owed about a probe that, as it started, could not reach the internet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeWithoutInternet {
    probe_id: Uuid,
    checks: ProbeOfflineChecks,
    hostname: Option<String>,
}

#[async_trait]
impl Notice for ProbeWithoutInternet {
    const JOB: &'static str = PROBE_OFFLINE_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Probe;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let probe = sqlx::query(
            r#"SELECT "name", "description", "projectId",
                      COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
               FROM "Probe"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.probe_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(probe) = probe else {
            return Ok(());
        };
        let text = |column| probe.try_get::<Option<String>, _>(column).map_err(failed);
        let (name, description) = (text("name")?, text("description")?);
        let is_global: bool = probe.try_get("isGlobalProbe").map_err(failed)?;
        let project_id: Option<Uuid> = probe.try_get("projectId").map_err(failed)?;
        let project_id = project_id.filter(|_| !is_global);

        let window = Duration::from_secs(PROBE_OFFLINE_EMAIL_EVERY_SECONDS);
        let claim = ProbeOfflineReport::daily_claim_key(self.probe_id);
        if !telling.claim(&claim, window).await {
            return Ok(());
        }
        let vars = ProbeOfflineReport::get_email_vars(&ProbeOfflineEmailVarsInput {
            probe_name: name.as_deref(),
            probe_description: description.as_deref(),
            project_id,
            probe_id: self.probe_id,
            hostname: self.hostname.as_deref(),
            email_reason: match project_id {
                Some(_) => PROJECT_PROBE_OFFLINE_EMAIL_REASON,
                None => GLOBAL_PROBE_OFFLINE_EMAIL_REASON,
            },
            checks: self.checks,
        });
        let envelope = EmailEnvelope {
            subject: ProbeOfflineReport::get_subject(name.as_deref(), self.checks),
            is_subject_literal: true,
            template_type: Some("ProbeOffline.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        if let Some(project_id) = project_id {
            return telling
                .email_each_project_owner(project_id, &envelope)
                .await;
        }
        let admin: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "adminNotificationEmail"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let admin = admin.flatten().unwrap_or_default();
        if !admin.trim().is_empty() {
            let options = EmailSendOptions::default();
            telling
                .email("admin", admin.trim(), envelope, &options)
                .await;
        }
        Ok(())
    }
}

/// Registers the job that sends the email.
pub fn register_notice(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    owed_notices::register_notice::<ProbeWithoutInternet>(registry, deps);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::test_deps;
    use crate::testing::{run_owed_notices, seed, seed_project};
    use ou_notifications::email_templates::render_email_template;
    use ou_notifications::test_mail::TestMail;
    use serde_json::json;
    use sqlx::PgPool;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn read_checks_and_needs_email_skip_ping_only_reports() {
        let ping_only = ProbeOfflineReport::read_checks(Some(&json!({
            "isWebsiteCheckOffline": false,
            "isPortCheckOffline": false,
            "isPingCheckOffline": true
        })));
        assert!(!ProbeOfflineReport::needs_email(ping_only));
        assert_eq!(ProbeOfflineReport::get_problem(ping_only), "cannot ping");
        assert!(ProbeOfflineReport::describe_issue(ping_only).contains("TCP port 80 instead"));

        let both = ProbeOfflineReport::read_checks(Some(&json!({
            "isWebsiteCheckOffline": true,
            "isPortCheckOffline": true,
            "isPingCheckOffline": true
        })));
        assert!(ProbeOfflineReport::needs_email(both));
        assert_eq!(
            ProbeOfflineReport::get_problem(both),
            "cannot reach the internet"
        );
        assert_eq!(
            ProbeOfflineReport::get_subject(Some("EU-West"), both),
            "ACTION REQUIRED: Probe EU-West cannot reach the internet"
        );
        assert_eq!(
            ProbeOfflineReport::get_subject(Some("  "), both),
            "ACTION REQUIRED: A probe cannot reach the internet"
        );
        assert!(ProbeOfflineReport::describe_issue(both).contains("It cannot ping either"));

        let web_only = ProbeOfflineReport::read_checks(Some(&json!({
            "isWebsiteCheckOffline": true
        })));
        assert_eq!(
            ProbeOfflineReport::get_problem(web_only),
            "cannot reach websites"
        );
        let port_only = ProbeOfflineReport::read_checks(Some(&json!({
            "isPortCheckOffline": true
        })));
        assert_eq!(
            ProbeOfflineReport::get_problem(port_only),
            "cannot connect on port 80"
        );
    }

    #[test]
    fn get_email_vars_renders_probe_offline_template_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let checks = ProbeOfflineChecks {
            is_website_check_offline: true,
            is_ping_check_offline: false,
            is_port_check_offline: true,
        };
        let probe_id = Uuid::new_v4();
        let vars = ProbeOfflineReport::get_email_vars(&ProbeOfflineEmailVarsInput {
            probe_name: Some("US-East-1"),
            probe_description: Some("Primary edge probe"),
            project_id: None,
            probe_id,
            hostname: Some("probe-us-east-1.internal"),
            email_reason: GLOBAL_PROBE_OFFLINE_EMAIL_REASON,
            checks,
        });
        let rendered = render_email_template("ProbeOffline.hbs", &Value::Object(vars))?;
        assert!(rendered.contains("US-East-1"));
        assert!(rendered.contains("cannot reach the internet"));
        assert!(rendered.contains("probe-us-east-1.internal"));
        assert!(rendered.contains("This is a global probe."));
        assert!(rendered.contains(&GLOBAL_PROBE_OFFLINE_EMAIL_REASON.replace('>', "&gt;")));
        Ok(())
    }

    /// The worker, whose emails `mail` takes.
    struct Worker {
        pool: PgPool,
        deps: ExecutorDeps,
        mail: TestMail,
    }

    impl Worker {
        fn new(pool: PgPool) -> Self {
            let mail = TestMail::default();
            let deps = test_deps(pool.clone());
            let deps = deps.clone().with_mail_service(mail.service(deps.service));
            Self { pool, deps, mail }
        }

        /// A probe of `project`, or a global one, as `name`.
        async fn probe(&self, project: Option<Uuid>, name: &str) -> Result<Uuid, String> {
            let probe = json!({
                "projectId": project, "name": name, "description": "An edge", "key": name,
                "probeVersion": "18.8.0", "isGlobalProbe": project.is_none(),
            });
            seed(&self.pool, project.unwrap_or_default(), "Probe", probe).await
        }

        /// The probe's report, as the ingest queues it.
        async fn reports(&self, report: Value) -> Result<(), HandlerError> {
            let queue = QueueName::MonitorIngest;
            let ctx = WorkerJobContext::new(
                PROBE_OFFLINE_REPORT_QUEUE,
                queue,
                report,
                JobDeadline::none(),
            );
            let consumer = ProbeOfflineReportConsumer::new(self.deps.clone());
            consumer.run(ctx).await
        }

        /// What is owed is told: how much of it still is.
        async fn tell(&self) -> Result<usize, String> {
            let mut registry = DomainExecutorRegistry::ported_only();
            register_notice(&mut registry, &self.deps);
            let failed = run_owed_notices(&registry, &self.pool).await?;
            Ok(failed.len())
        }

        async fn is_owed(&self) -> Result<bool, sqlx::Error> {
            sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "ou_jobs")"#)
                .fetch_one(&self.pool)
                .await
        }
    }

    fn told(name: &str, what: &str) -> (String, String) {
        (
            format!("{name}@example.com"),
            format!("ACTION REQUIRED: Probe {what}"),
        )
    }

    #[tokio::test]
    async fn only_a_probe_that_is_there_and_cannot_reach_the_internet_is_told_of() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let worker = Worker::new(pool.clone());
        let offline = json!({ "isWebsiteCheckOffline": true, "isPortCheckOffline": true });
        let probe = worker.probe(None, "Global-EU").await?;

        let cloud = worker.deps.clone().with_billing_enabled(true);
        let report = json!({ "probeId": probe, "statusReport": offline });
        handle_probe_offline_report(&cloud, &report).await?;
        worker.reports(json!({})).await?;
        let no_ping = json!({ "isPingCheckOffline": true });
        let report = json!({ "probeId": probe, "statusReport": no_ping });
        worker.reports(report).await?;
        assert!(!worker.is_owed().await?);

        // One that is gone by then.
        let gone = json!({ "probeId": Uuid::new_v4(), "statusReport": offline });
        let gone = json!({ "jobName": PROBE_OFFLINE_REPORT_QUEUE, "data": gone });
        worker.reports(gone).await?;
        assert!(worker.is_owed().await?);
        assert_eq!(worker.tell().await?, 0);
        assert!(worker.mail.taken().is_empty());

        // The people of a global probe are whoever the server names.
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "adminNotificationEmail")
               VALUES ($1, 1, 'admin@example.com')
               ON CONFLICT ("_id")
               DO UPDATE SET "adminNotificationEmail" = EXCLUDED."adminNotificationEmail""#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;
        worker
            .reports(json!({ "probeId": probe, "statusReport": offline }))
            .await?;
        assert_eq!(worker.tell().await?, 0);
        let global = told("admin", "Global-EU cannot reach the internet");
        assert_eq!(worker.mail.taken(), [global]);
        Ok(())
    }

    /// Its owners are told once a day. A day on which nobody could be told counts as none, and an
    /// owner whose address does not work holds up no other.
    #[tokio::test]
    async fn the_owners_of_a_probe_are_told_by_the_run_that_can_tell_them() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let worker = Worker::new(pool.clone());
        let (project, _) = seed_project(&pool, &["ada", "ben"]).await?;
        let probe = worker.probe(Some(project), "Edge").await?;
        let report = json!({
            "probeId": probe,
            "statusReport": { "isWebsiteCheckOffline": true, "hostname": "edge.example.com" },
        });
        let claim = ProbeOfflineReport::daily_claim_key(probe);
        let claims = worker.deps.effective_claims();

        worker.reports(report.clone()).await?;
        worker.mail.refuse(2);
        assert_eq!(worker.tell().await?, 1);
        assert!(worker.mail.taken().is_empty());
        assert_eq!(claims.take(&claim).await?, None);

        // The probe starts again meanwhile: the notice that waits says so already.
        worker.reports(report.clone()).await?;
        worker.mail.refuse_address("ada@example.com");
        assert_eq!(worker.tell().await?, 1);
        worker.mail.take_every_address();
        assert_eq!(worker.tell().await?, 0);
        let both = ["ben", "ada"].map(|name| told(name, "Edge cannot reach websites"));
        assert_eq!(worker.mail.taken(), both);
        assert!(worker.mail.bodies()[0].contains("edge.example.com"));

        worker.reports(report).await?;
        assert_eq!(worker.tell().await?, 0);
        assert_eq!(worker.mail.taken().len(), 2);
        Ok(())
    }
}
