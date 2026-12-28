//! The upgrade report, written once the new release has settled (#12894;
//! Node's `Workers/Jobs/InstanceHealth/RecordUpgradeReports.ts`).
//!
//! After each check of OneUptime Health (`InstanceHealth:RecordFindings`),
//! under its lease: each version change of the last
//! [`UPGRADE_REPORT_LOOKBACK_DAYS`] that has run for
//! [`ou_admin::upgrade_report::UPGRADE_REPORT_SETTLE_MINUTES`] and has no
//! report yet gets one - an Upgrade entry in Instance Logs, with what
//! [`ou_admin::upgrade_report`] says - and every master admin an email of it.
//! Partial when something to fix came with it.
//!
//! Read from what the server keeps anyway: the changes
//! (`InstanceChangeEvent`), the record of findings
//! (`InstanceHealthFindingPeriod`), the runs of the migrations
//! (`MigrationRun`) and the backups taken before upgrades (`BackupRun`). A
//! read that fails leaves its part out; a report that cannot be written is
//! tried again at the next check. An email that cannot be sent is logged:
//! the entry is the report.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use ou_admin::health_history::{self, HistoryPeriod, MAX_PERIODS};
use ou_admin::upgrade_report::{
    has_new_fix, is_upgrade_report_due, upgrade_report, upgrade_report_message,
    upgrade_report_subject, ReportedChange, UpgradeReport, UpgradeReportStart,
    UpgradeReportStartedBy, UPGRADE_REPORT_LOOKBACK_DAYS, UPGRADE_REPORT_STARTED_WITHIN_HOURS,
};
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::executors::finding_alerts::for_how_long;
use crate::executors::instance_capacity::load_master_admins;
use crate::executors::support::ExecutorDeps;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};

/// The page of the Admin Dashboard that keeps the reports (`UPGRADE_REPORT_HEALTH_ROUTE`).
pub const UPGRADE_REPORT_HEALTH_ROUTE: &str = "/health/instance-logs";

/// The most runs of migrations and backups one read takes: a few each upgrade
/// (`STARTS_READ`).
const STARTS_READ: i64 = 500;

const MIGRATION_RUN_STARTS_QUERY: &str = r#"SELECT "appVersion", "startedAt"
  FROM "MigrationRun"
 WHERE "startedAt" >= $1 AND "startedAt" <= $2
 ORDER BY "startedAt" ASC
 LIMIT $3"#;

const BACKUP_STARTS_QUERY: &str = r#"SELECT "createdAt", "runnerState" -> 'beforeUpgrade' ->> 'toVersion' AS "toVersion"
  FROM "BackupRun"
 WHERE "kind" = 'backup' AND "trigger" = 'before-upgrade'
   AND "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" <= $2
 ORDER BY "createdAt" ASC
 LIMIT $3"#;

const REPORTED_QUERY: &str = r#"SELECT "metadata" ->> 'versionChangeId' AS "versionChangeId"
  FROM "InstanceHealthLog"
 WHERE "eventType" = 'Upgrade'
   AND "deletedAt" IS NULL AND "createdAt" >= $1"#;

/// Where upgrades began: their runs of migrations, and the backups taken
/// before them (`readUpgradeStarts`). A read that fails - before its table
/// is there - leaves its part out, and says so.
pub async fn read_upgrade_starts(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<UpgradeReportStart> {
    let mut starts = Vec::new();
    match sqlx::query(MIGRATION_RUN_STARTS_QUERY)
        .bind(from)
        .bind(to)
        .bind(STARTS_READ)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => starts.extend(rows.iter().filter_map(|row| {
            Some(UpgradeReportStart {
                to_version: row.try_get::<Option<String>, _>("appVersion").ok()??,
                at: row
                    .try_get::<Option<DateTime<Utc>>, _>("startedAt")
                    .ok()??,
                started_by: UpgradeReportStartedBy::Migrations,
            })
        })),
        Err(err) => {
            tracing::warn!(error = %err, "OneUptime Health could not read the runs of the migrations for an upgrade report.");
        }
    }
    match sqlx::query(BACKUP_STARTS_QUERY)
        .bind(from)
        .bind(to)
        .bind(STARTS_READ)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => starts.extend(rows.iter().filter_map(|row| {
            Some(UpgradeReportStart {
                to_version: row.try_get::<Option<String>, _>("toVersion").ok()??,
                at: row
                    .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()??,
                started_by: UpgradeReportStartedBy::Backup,
            })
        })),
        Err(err) => {
            tracing::warn!(error = %err, "OneUptime Health could not read the backups taken before upgrades for an upgrade report.");
        }
    }
    starts
}

/// The version changes already reported since `from`.
async fn read_reported(pool: &PgPool, from: DateTime<Utc>) -> BTreeSet<String> {
    match sqlx::query_scalar::<_, Option<String>>(REPORTED_QUERY)
        .bind(from)
        .fetch_all(pool)
        .await
    {
        Ok(ids) => ids
            .into_iter()
            .flatten()
            .filter(|id| !id.is_empty())
            .collect(),
        Err(err) => {
            tracing::warn!(error = %err, "OneUptime Health could not read the upgrade reports written for an upgrade report.");
            BTreeSet::new()
        }
    }
}

/// The body of the email: the report in sentences, then the page that keeps
/// it (`getUpgradeReportEmailHtml`).
pub fn upgrade_report_email_html(message: &str, link: &str) -> String {
    let text = safe_html_escape(message);
    if link.is_empty() {
        return text;
    }
    let link = safe_html_escape(link);
    format!("{text} <br/> <br/> <a href=\"{link}\">{link}</a>")
}

/// The Admin Dashboard's page at `route` (`getAdminDashboardHealthLink`):
/// none while the server has no `HOST`.
fn admin_dashboard_link(deps: &ExecutorDeps, route: &str) -> String {
    if deps.env.get_non_empty("HOST").is_none() {
        return String::new();
    }
    format!(
        "{}/admin{route}",
        deps.public_base_url().trim_end_matches('/')
    )
}

/// One email of the report to each master admin with an address, through
/// the server's own email (`sendResolvedEmailToMasterAdmins`): how many took it.
async fn email_master_admins(deps: &ExecutorDeps, subject: &str, html: &str) -> usize {
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert("message".to_string(), json!(html));
    let mut took = 0;
    for (user_id, email, _language) in load_master_admins(&deps.pool).await {
        let envelope = EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars: vars.clone(),
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        if dispatcher
            .send_email(&email, envelope, &about, None)
            .await
            .sent
        {
            took += 1;
        } else {
            tracing::error!("OneUptime Health could not email a master admin the upgrade report.");
        }
    }
    took
}

/// Adds the report's Upgrade entry to Instance Logs (`createInstanceHealthLog`).
async fn write_entry(
    pool: &PgPool,
    report: &UpgradeReport,
    message: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let metadata = serde_json::to_value(report).unwrap_or(Value::Null);
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
            "metadata", "completedAt", "createdByActorType")
           VALUES ($1, NOW(), NOW(), 1, 'Upgrade', $2, $3, $4, $5, 'System')"#,
    )
    .bind(Uuid::now_v7())
    .bind(if has_new_fix(report) {
        "Partial"
    } else {
        "Succeeded"
    })
    .bind(message)
    .bind(metadata)
    .bind(now)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Writes the report of each version change that is due and has none
/// (`recordUpgradeReports`): how many it wrote. An entry that cannot be
/// written fails the rest, which the next check tries again.
pub async fn record_upgrade_reports(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    let pool = &deps.pool;
    let from = now
        - Duration::days(UPGRADE_REPORT_LOOKBACK_DAYS)
        - Duration::hours(UPGRADE_REPORT_STARTED_WITHIN_HOURS);
    let changes: Vec<ReportedChange> = health_history::read_changes(pool, from, now, false)
        .await
        .iter()
        .filter_map(ReportedChange::read)
        .collect();
    if !changes
        .iter()
        .any(|change| is_upgrade_report_due(change, now))
    {
        return Ok(0);
    }
    let reported = read_reported(pool, from).await;
    // The oldest first, as they happened.
    let to_report: Vec<&ReportedChange> = changes
        .iter()
        .filter(|change| is_upgrade_report_due(change, now) && !reported.contains(&change.id))
        .rev()
        .collect();
    if to_report.is_empty() {
        return Ok(0);
    }
    let starts = read_upgrade_starts(pool, from, now).await;
    let periods: Vec<HistoryPeriod> = health_history::read_periods(pool, from, MAX_PERIODS)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(error = %err, "OneUptime Health could not read its record of findings for an upgrade report.");
            Vec::new()
        });
    let link = admin_dashboard_link(deps, UPGRADE_REPORT_HEALTH_ROUTE);
    let mut written = 0;
    for change in to_report {
        let report = upgrade_report(change, &changes, &starts, &periods, now);
        let message = upgrade_report_message(&report, for_how_long);
        write_entry(pool, &report, &message, now).await?;
        written += 1;
        tracing::info!("OneUptime Health: {message}");
        email_master_admins(
            deps,
            &upgrade_report_subject(&report),
            &upgrade_report_email_html(&message, &link),
        )
        .await;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{capture_mail_service, seed_row, test_deps};
    use ou_config::EnvSource;

    #[tokio::test]
    async fn live_pg_upgrade_reports_covers_starts_email_links_and_db_error_fallbacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let upgrade_at = now - Duration::hours(2);

        // 1. upgrade_report_email_html & admin_dashboard_link with and without HOST
        assert_eq!(
            upgrade_report_email_html("Hi <admin>", ""),
            "Hi &lt;admin&gt;"
        );
        assert!(upgrade_report_email_html("Hi", "https://ou.test/admin")
            .contains("<a href=\"https://ou.test/admin\">"));
        let deps_no_host = test_deps(pool.clone());
        assert_eq!(
            admin_dashboard_link(&deps_no_host, UPGRADE_REPORT_HEALTH_ROUTE),
            ""
        );
        let mut env_host = EnvSource::new();
        env_host.set("HOST", "ou.test");
        env_host.set("HTTP_PROTOCOL", "https");
        let (fail_mail, _) = capture_mail_service(&pool, true);
        let deps = test_deps(pool.clone())
            .with_env(env_host)
            .with_mail_service(fail_mail);
        assert_eq!(
            admin_dashboard_link(&deps, UPGRADE_REPORT_HEALTH_ROUTE),
            "https://ou.test/admin/health/instance-logs"
        );

        // 2. Seed a master admin + MigrationRun + BackupRun + settled version change event
        seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "admin-upg@example.com", "name": "Admin", "isMasterAdmin": true }),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "MigrationRun" ("_id", "version", "appVersion", "runner", "status", "startedAt", "heartbeatAt")
               VALUES ($1, 1, '14.0.99', 'test', 'completed', $2, $2)"#,
        )
        .bind(Uuid::new_v4())
        .bind(upgrade_at - Duration::minutes(10))
        .execute(&pool)
        .await?;
        seed_row(
            &pool,
            "",
            "BackupRun",
            json!({
                "kind": "backup",
                "trigger": "before-upgrade",
                "status": "completed",
                "createdAt": (upgrade_at - Duration::minutes(15)).to_rfc3339(),
                "runnerState": { "beforeUpgrade": { "toVersion": "14.0.99" } }
            }),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "InstanceChangeEvent"
               ("_id", "occurredAt", "kind", "appVersion", "summary", "metadata", "version")
               VALUES ($1, $2, 'version-changed', '14.0.99', 'Upgraded to 14.0.99',
                       '{"fromVersion":"14.0.98","toVersion":"14.0.99"}'::jsonb, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(upgrade_at)
        .execute(&pool)
        .await?;

        // First run writes the upgrade report & attempts email (failure logged cleanly); second run skips as already reported!
        assert_eq!(record_upgrade_reports(&deps, now).await?, 1);
        assert_eq!(record_upgrade_reports(&deps, now).await?, 0);

        // 3. Unreachable pool exercises read_upgrade_starts & read_reported graceful warning fallbacks!
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        assert!(
            read_upgrade_starts(&bad_pool, upgrade_at - Duration::hours(1), now)
                .await
                .is_empty()
        );
        assert!(read_reported(&bad_pool, upgrade_at - Duration::hours(1))
            .await
            .is_empty());
        Ok(())
    }
}
