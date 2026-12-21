//! Consumer for the `"probe-offline-report"` queue (`#14142`, Node's
//! `ProbeOfflineReport` + `ProbeOffline.hbs`).
//!
//! When a self-hosted probe starts and cannot reach websites or port 80 on the
//! internet, `ou-ingest` enqueues `{"probeId": "<uuid>", "statusReport": {...}}`
//! onto `"probe-offline-report"` in PostgreSQL `ou_jobs`. This consumer:
//! - skips ping-only failures (the probe falls back to TCP port 80 for ping);
//! - skips when `billing_enabled` is `true` (OneUptime Cloud);
//! - deduplicates emails to at most once per 24h per probe via atomic
//!   `set_if_absent` (`probe-offline-email-{probeId}`), failing open on cache
//!   errors so a real outage is never silently dropped;
//! - sends `ProbeOffline.hbs` via `MailService` to `GlobalConfig.adminNotificationEmail`
//!   for global probes, or to `ProjectOwner` members for custom project probes.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::owner_notifications::resolve_project_owner_user_ids;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::AtomicCacheBackend;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{Map, Value};
use sqlx::Row;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// Raw `ou_jobs.queue` name and registered handler name for probe offline reports.
pub const PROBE_OFFLINE_REPORT_QUEUE: &str = "probe-offline-report";

/// Cache key namespace for daily per-probe email deduplication.
pub const PROBE_OFFLINE_EMAIL_CACHE_NAMESPACE: &str = "probe-offline-email";

/// Minimum interval between offline emails for the same probe (24 hours).
pub const PROBE_OFFLINE_EMAIL_EVERY_SECONDS: u64 = 24 * 60 * 60;

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Explanation shown in `ProbeOffline.hbs` for global probes.
pub const GLOBAL_PROBE_OFFLINE_EMAIL_REASON: &str =
    "This email is sent to you because you have listed this email as a notification email in the Admin Dashboard. To change this email, please visit the Admin Dashboard > Settings > Email.";

/// Explanation shown in `ProbeOffline.hbs` for project-owned custom probes.
pub const PROJECT_PROBE_OFFLINE_EMAIL_REASON: &str =
    "This email is sent to you because you are listed as an owner of the project that this probe is associated with. To change this email, please visit the Project Dashboard > Settings > Teams and Members > Owners.";

/// Connectivity check failure flags parsed from a probe's startup status report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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

    /// Atomically claims today's offline email slot for `probe_id`.
    ///
    /// Uses `AtomicCacheBackend::set_if_absent` on Valkey when available (or
    /// `CacheBackend` get/set in single-node mode). Fails open (`true`) on
    /// cache errors so a broken cache never suppresses a real outage email.
    pub async fn claim_todays_email(deps: &ExecutorDeps, probe_id: Uuid) -> bool {
        let key = Self::daily_claim_key(probe_id);
        let ttl = Duration::from_secs(PROBE_OFFLINE_EMAIL_EVERY_SECONDS);
        let now_str = Utc::now().to_rfc3339();

        if let Some(valkey) = deps.valkey.as_ref() {
            match valkey.set_if_absent(&key, now_str, ttl).await {
                Ok(claimed) => return claimed,
                Err(err) => {
                    tracing::error!(
                        probe_id = %probe_id,
                        "Could not read whether the owners of probe {probe_id} were emailed about it today, so they are emailed now: {err}"
                    );
                    return true;
                }
            }
        }

        match deps.cache.get(&key).await {
            Ok(Some(_)) => false,
            Ok(None) => {
                if let Err(err) = deps.cache.set(&key, now_str, ttl).await {
                    tracing::warn!(
                        probe_id = %probe_id,
                        "Could not record daily offline email claim for probe {probe_id}: {err}"
                    );
                }
                true
            }
            Err(err) => {
                tracing::error!(
                    probe_id = %probe_id,
                    "Could not read whether the owners of probe {probe_id} were emailed about it today, so they are emailed now: {err}"
                );
                true
            }
        }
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

    let probe_row = sqlx::query(
        r#"SELECT "_id", "name", "description", "projectId", "isGlobalProbe"
           FROM "Probe"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(probe_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let Some(probe) = probe_row else {
        return Ok(());
    };

    let probe_name: Option<String> = probe.try_get("name").ok().flatten();
    let probe_description: Option<String> = probe.try_get("description").ok().flatten();
    let project_id: Option<Uuid> = probe.try_get("projectId").ok().flatten();
    let is_global_probe: bool = probe.try_get("isGlobalProbe").unwrap_or(false);

    let (recipients, email_reason, mail_project_id) = if is_global_probe || project_id.is_none() {
        let admin_email: Option<String> = sqlx::query_scalar(
            r#"SELECT "adminNotificationEmail"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?
        .flatten();
        let list = admin_email
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .into_iter()
            .collect::<Vec<_>>();
        (list, GLOBAL_PROBE_OFFLINE_EMAIL_REASON, None)
    } else if let Some(pid) = project_id {
        let owner_ids = resolve_project_owner_user_ids(&deps.pool, pid)
            .await
            .map_err(failed)?;
        let emails: Vec<String> = if owner_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar(
                r#"SELECT DISTINCT "email"
                   FROM "User"
                   WHERE "_id" = ANY($1::uuid[])
                     AND "deletedAt" IS NULL
                     AND "email" IS NOT NULL
                     AND BTRIM("email") <> ''"#,
            )
            .bind(&owner_ids)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?
        };
        (emails, PROJECT_PROBE_OFFLINE_EMAIL_REASON, Some(pid))
    } else {
        (Vec::new(), GLOBAL_PROBE_OFFLINE_EMAIL_REASON, None)
    };

    let mut unique_recipients = Vec::new();
    let mut seen = HashSet::new();
    for raw in recipients {
        let trimmed = raw.trim().to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            unique_recipients.push(trimmed);
        }
    }
    if unique_recipients.is_empty() {
        return Ok(());
    }

    if !ProbeOfflineReport::claim_todays_email(deps, probe_id).await {
        return Ok(());
    }

    let hostname = status_report
        .and_then(|v| v.get("hostname"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let subject = ProbeOfflineReport::get_subject(probe_name.as_deref(), checks);
    let vars = ProbeOfflineReport::get_email_vars(&ProbeOfflineEmailVarsInput {
        probe_name: probe_name.as_deref(),
        probe_description: probe_description.as_deref(),
        project_id: mail_project_id,
        probe_id,
        hostname,
        email_reason,
        checks,
    });

    let mail = deps.effective_mail_service();
    for to_email in unique_recipients {
        let outgoing = OutgoingEmail {
            to_email: to_email.clone(),
            envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("ProbeOffline.hbs".to_string()),
                vars: vars.clone(),
                body: None,
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: mail_project_id.map(|id| id.to_string()),
            ..EmailSendOptions::default()
        };
        if let Err(err) = mail.send(&outgoing, &options).await {
            tracing::warn!(
                probe_id = %probe_id,
                to_email = %to_email,
                "Failed to send ProbeOffline.hbs email: {err}"
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::{capture_mail_service, seed_row};
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_notifications::email_templates::render_email_template;
    use serde_json::json;
    use std::sync::Arc;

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
        assert!(rendered.contains(GLOBAL_PROBE_OFFLINE_EMAIL_REASON));
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_probe_offline_consumer_notifies_global_admin_and_project_owners(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (mail_svc, sent) = capture_mail_service(&pool, false);
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(32)) as Arc<dyn CacheBackend>,
        )
        .with_mail_service(mail_svc);

        let consumer = ProbeOfflineReportConsumer::new(deps.clone());
        let mk_ctx = |payload: Value| {
            WorkerJobContext::new(
                "probe-offline-report",
                QueueName::MonitorIngest,
                payload,
                JobDeadline::none(),
            )
        };

        // 1. Billing enabled skips; missing probeId skips; healthy report skips; missing probe row skips.
        let mut cloud_deps = deps.clone();
        cloud_deps.billing_enabled = true;
        handle_probe_offline_report(&cloud_deps, &json!({})).await?;
        consumer.run(mk_ctx(json!({}))).await?;
        consumer
            .run(mk_ctx(json!({
                "probeId": Uuid::new_v4(),
                "statusReport": { "isWebsiteCheckOffline": false, "isPortCheckOffline": false, "isPingCheckOffline": true }
            })))
            .await?;
        consumer
            .run(mk_ctx(json!({
                "jobName": "probe-offline-report",
                "data": {
                    "probeId": Uuid::new_v4(),
                    "statusReport": { "isWebsiteCheckOffline": true, "isPortCheckOffline": true }
                }
            })))
            .await?;
        assert!(sent.lock().await.is_empty());

        // 2. Global probe notifies GlobalConfig.adminNotificationEmail.
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "adminNotificationEmail" = 'admin@example.com'
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;
        let global_probe = Uuid::new_v4();
        seed_row(
            &pool,
            "",
            "Probe",
            json!({
                "_id": global_probe,
                "projectId": null,
                "name": "Global-EU",
                "description": "EU edge",
                "key": "k-gl",
                "probeVersion": "18.8.0",
                "isGlobalProbe": true
            }),
        )
        .await?;
        consumer
            .run(mk_ctx(json!({
                "probeId": global_probe,
                "hostname": "eu-probe.internal",
                "statusReport": { "isWebsiteCheckOffline": true, "isPortCheckOffline": true }
            })))
            .await?;
        assert_eq!(sent.lock().await.len(), 1);

        // 3. Project probe notifies project owners.
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "P", "slug": "p" }),
        )
        .await?;
        let owner_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "User",
            json!({ "_id": owner_id, "email": "owner@example.com", "name": "Owner" }),
        )
        .await?;
        let team_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Team",
            json!({ "_id": team_id, "name": "Owners", "slug": "owners" }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamPermission",
            json!({ "teamId": team_id, "permission": "ProjectOwner", "isBlockPermission": false }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": team_id, "userId": owner_id, "hasAcceptedInvitation": true }),
        )
        .await?;
        let proj_probe = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Probe",
            json!({
                "_id": proj_probe,
                "name": "Priv-1",
                "key": "k-pr",
                "probeVersion": "18.8.0",
                "isGlobalProbe": false
            }),
        )
        .await?;
        consumer
            .run(mk_ctx(json!({
                "probeId": proj_probe,
                "statusReport": { "isWebsiteCheckOffline": true, "isPortCheckOffline": false }
            })))
            .await?;
        assert_eq!(sent.lock().await.len(), 2);
        Ok(())
    }
}
