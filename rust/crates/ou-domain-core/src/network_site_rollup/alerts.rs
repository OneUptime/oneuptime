//! The alert of a network site that is down, where **Alert When Unhealthy** is on: opened when
//! the site's status moves to one that is not operational, and resolved when the site recovers,
//! when nothing at it reports any more, or when it is deleted.
//!
//! What a change of status owes its alerts ([`OwedAlert`]) is written with the status, in one
//! transaction, as a job that comes again until the alert is opened or resolved, on whichever
//! server takes it. The rollup does it at once and takes the job off its queue
//! ([`settle_now`]): the job is for a step that failed, and for a server that stopped. A delete
//! of a site leaves it to the job alone ([`AlertsOfDeletedSites`]).
//!
//! An alert has its ID from the moment its site goes down, and the site names it from then on
//! (`currentActiveAlertId`): whoever opens it opens the same one, and only once. While the server
//! opens no alerts by itself it stays owed, and is opened later if the site is still down then.

use super::{db, ProjectStatus, SiteForRollup, SiteRollupWriter};
use crate::cloud_budgets::alerts::{is_open, try_resolve_alert};
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::network_device_status::NETWORK_SITE_ROLLUP_JOB;
use ou_runtime::job_failures::one_failed;
use ou_workers::queues::QueueName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

/// How long the job of an owed alert leaves it to the rollup that wrote it.
const LEFT_TO_ITS_ROLLUP_FOR: Duration = Duration::from_secs(30);

/// How long an owed alert that could not be opened or resolved waits for its next try.
pub(crate) const TRIED_AGAIN_IN: Duration = Duration::from_secs(60);

/// What is owed of one alert of a site, until it is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwedAlert {
    project_id: Uuid,
    site_id: Uuid,
    alert_id: Uuid,
    step: Step,
}

/// What is to be done of the alert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Step {
    /// It is opened: its site went down to this status.
    Open { status: String },
    /// It is resolved, for this reason.
    Resolve { because: String },
}

/// What came of doing what is owed of an alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// It is done, or nothing is left to do.
    Done,
    /// It is still owed, as the server opens no alerts by itself now.
    HeldBack,
}

impl fmt::Display for OwedAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let step = match self.step {
            Step::Open { .. } => "opening",
            Step::Resolve { .. } => "resolving",
        };
        write!(
            f,
            "{step} alert {} of network site {}",
            self.alert_id, self.site_id
        )
    }
}

impl OwedAlert {
    /// The alert `alert_id` of a site that is deleted, by `person` where one does it: nothing
    /// checks the site from then on, so the alert is resolved.
    pub(crate) fn of_deleted_site(
        project_id: Uuid,
        (site_id, name): (Uuid, Option<&str>),
        alert_id: Uuid,
        person: &MarkdownText,
    ) -> Self {
        let because = deleted_root_cause(name_or(name, "site"), person);
        Self {
            project_id,
            site_id,
            alert_id,
            step: Step::Resolve { because },
        }
    }

    /// What a job of the rollups is to do of an alert, when that is what it is for.
    pub(crate) fn of_job(payload: &Value) -> Option<Result<Self, serde_json::Error>> {
        payload.get("data")?.get("siteAlert").map(Self::deserialize)
    }

    fn job(&self) -> JobWithRecord {
        let step = match self.step {
            Step::Open { .. } => "open",
            Step::Resolve { .. } => "resolve",
        };
        JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!("network-site-alert:{}:{step}", self.alert_id),
            payload: json!({
                "jobName": NETWORK_SITE_ROLLUP_JOB,
                "data": { "projectId": self.project_id, "siteAlert": self },
            }),
            held_for: LEFT_TO_ITS_ROLLUP_FOR,
        }
    }

    /// Queues the job that does it, in the transaction `conn` is in.
    pub(super) async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), DbError> {
        self.job().queue_on(conn).await.map_err(db)
    }

    /// The same, for a job that begins as soon as that transaction is through.
    pub(crate) async fn queue_at_once_on(&self, conn: &mut PgConnection) -> Result<(), DbError> {
        let job = JobWithRecord {
            held_for: Duration::ZERO,
            ..self.job()
        };
        job.queue_on(conn).await.map_err(db)
    }

    /// Takes its job off the queue, now that it is done. One that stays there finds nothing left
    /// to do.
    async fn take_job_back(&self, pool: &PgPool) {
        let job = self.job();
        let taken = sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
        )
        .bind(job.queue)
        .bind(&job.idempotency_key)
        .execute(pool)
        .await;
        if let Err(err) = taken {
            tracing::debug!("Network site alerting: the job for {self} stays on its queue: {err}");
        }
    }
}

/// What the delete of sites owes the alerts they name: each is resolved, by a job that is queued
/// with the delete.
#[derive(Debug)]
pub(crate) struct AlertsOfDeletedSites {
    /// The sites.
    pub(crate) sites: Vec<Uuid>,
    /// Who deletes them, as a feed names them: nobody when OneUptime does.
    pub(crate) person: MarkdownText,
}

#[async_trait]
impl ReadsWithDelete for AlertsOfDeletedSites {
    /// A rollup that would have one of the sites name another alert waits from here on, and then
    /// finds the site gone.
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let sites: Vec<(Uuid, Uuid, Option<String>, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "projectId", "_id", "name", "currentActiveAlertId" FROM "NetworkSite"
               WHERE "_id" = ANY($1) ORDER BY "_id" FOR UPDATE"#,
        )
        .bind(&self.sites)
        .fetch_all(&mut *connection)
        .await
        .map_err(db)?;
        for (project_id, site_id, name, alert_id) in sites {
            if let Some(alert_id) = alert_id {
                let site = (site_id, name.as_deref());
                OwedAlert::of_deleted_site(project_id, site, alert_id, &self.person)
                    .queue_at_once_on(connection)
                    .await?;
            }
        }
        Ok(())
    }

    async fn after(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }
}

/// What a rollup finds its site to be, for its alert.
#[derive(Debug, Clone, Copy)]
pub(super) enum Found<'a> {
    /// Operational.
    Up(&'a ProjectStatus),
    /// Moved to a status that is not operational, from the one it had, if the project still has
    /// that one.
    WentDown {
        to: &'a ProjectStatus,
        from: Option<&'a ProjectStatus>,
    },
    /// Without a device or a monitor that reports a status.
    Silent,
    /// As it was: the site alerts on a change only.
    AsItWas,
}

/// The alert a site names after a rollup, and what the rollup owes it and the one before it.
#[derive(Debug, Default)]
pub(super) struct NextAlert {
    pub(super) alert_id: Option<Uuid>,
    pub(super) owed: Vec<OwedAlert>,
}

/// Which alert `site` names once it was `found` so.
pub(super) async fn next_alert(
    writer: &SiteRollupWriter<'_>,
    site: &SiteForRollup,
    found: Found<'_>,
) -> Result<NextAlert, DbError> {
    let named = site.current_alert_id;
    let owed = |alert_id: Uuid, step: Step| OwedAlert {
        project_id: site.project_id,
        site_id: site.id,
        alert_id,
        step,
    };
    let name = name_or(site.name.as_deref(), "site");
    let resolved = |because: String| NextAlert {
        alert_id: None,
        owed: Vec::from_iter(named.map(|alert_id| owed(alert_id, Step::Resolve { because }))),
    };
    let as_it_was = NextAlert {
        alert_id: named,
        owed: Vec::new(),
    };
    let (to, from) = match found {
        Found::AsItWas => return Ok(as_it_was),
        Found::Up(status) => return Ok(resolved(recovered_root_cause(name, status))),
        Found::Silent => return Ok(resolved(nothing_reports_root_cause(name))),
        Found::WentDown { to, from } => (to, from),
    };
    let goes_on = match (named, from) {
        (None, _) => false,
        // Between two statuses that are not operational its alert stays as it is.
        (Some(_), Some(from)) => !from.is_operational,
        // Nobody knows what the site was before: an alert that is still open is the one of this
        // outage.
        (Some(alert_id), None) => is_open(writer.pool, site.project_id, alert_id).await?,
    };
    if goes_on {
        return Ok(as_it_was);
    }
    // The alert of an outage that is over, which an earlier version left open, is resolved first.
    let mut next = from.map_or_else(NextAlert::default, |from| {
        resolved(recovered_root_cause(name, from))
    });
    if site.should_alert {
        let alert_id = Uuid::new_v4();
        let status = to.name.clone();
        next.alert_id = Some(alert_id);
        next.owed.push(owed(alert_id, Step::Open { status }));
    }
    Ok(next)
}

/// Does at once what a rollup owes. What fails, or is held back, is left to its job.
pub(super) async fn settle_now(writer: &SiteRollupWriter<'_>, owed: &[OwedAlert]) {
    for owed in owed {
        match settle(writer, owed).await {
            Ok(Settled::Done) => owed.take_job_back(writer.pool).await,
            Ok(Settled::HeldBack) => tracing::debug!(
                "Network site alerting: {owed} waits until this server opens alerts by itself again."
            ),
            Err(err) => { tracing::error!(
                "Network site alerting: {owed} failed, and is tried again within a minute: {err}"
            ); one_failed("network site alerts", &err); }
        }
    }
}

/// Does what is owed of an alert. It may be done already, here or by another server.
pub(crate) async fn settle(
    writer: &SiteRollupWriter<'_>,
    owed: &OwedAlert,
) -> Result<Settled, DbError> {
    match &owed.step {
        Step::Open { status } => open_site_alert(writer, owed, status).await,
        Step::Resolve { because } => {
            resolve_site_alert(writer, owed.project_id, owed.alert_id, because).await?;
            Ok(Settled::Done)
        }
    }
}

/// The site of an alert that is to be opened: its name, whether it alerts still, the severity it
/// asks for, and the name of its status now.
type SiteToAlertOf = (Option<String>, bool, Option<Uuid>, Option<String>);

/// Opens the alert of a site that went down to `status`, with the site's owners, unless it is held
/// back. One that is there already is not opened again, also when somebody deleted it.
async fn open_site_alert(
    writer: &SiteRollupWriter<'_>,
    owed: &OwedAlert,
    status: &str,
) -> Result<Settled, DbError> {
    let pool = writer.pool;
    if !has_been_opened(pool, owed.alert_id).await? {
        // The site may have moved to another status since, if it is long ago.
        let site: Option<SiteToAlertOf> = sqlx::query_as(
            r#"SELECT s."name", s."shouldAlertWhenUnhealthy", s."alertSeverityId", status."name"
               FROM "NetworkSite" s
               LEFT JOIN "MonitorStatus" status ON status."_id" = s."currentMonitorStatusId"
               WHERE s."_id" = $1 AND s."currentActiveAlertId" = $2 AND s."deletedAt" IS NULL"#,
        )
        .bind(owed.site_id)
        .bind(owed.alert_id)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
        // One that recovered or was deleted since has nothing to alert about.
        let Some((name, should_alert, severity, status_now)) = site else {
            return Ok(Settled::Done);
        };
        if !should_alert {
            name_no_alert(pool, owed).await?;
            return Ok(Settled::Done);
        }
        if writer.alerts_disabled {
            return Ok(Settled::HeldBack);
        }
        let Some(severity) = severity_of(pool, owed.project_id, severity).await? else {
            tracing::warn!(
                "Network site alerting: project {} has no alert severity; skipping site alert.",
                owed.project_id
            );
            name_no_alert(pool, owed).await?;
            return Ok(Settled::Done);
        };
        let status = name_or(status_now.as_deref(), status);
        let alert = alert_of(owed, name.as_deref(), status, severity);
        let mut create = CreateBy::new(alert, InteractionProps::root());
        create.misc_data_props = site_owners_misc(pool, owed).await?;
        let table = find_table("Alert").ok_or_else(|| DbError::NotFound("Alert".to_string()))?;
        if let Err(err) = writer.service.create_with(table, create).await {
            // Another server may have opened it meanwhile, and what follows an alert that is
            // written goes on by a job of its own.
            if !has_been_opened(pool, owed.alert_id).await? {
                return Err(err);
            }
        }
    }
    // A site that recovered, or was deleted, while its alert was being opened had none to resolve
    // then.
    let site: Option<(Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "name", "currentActiveAlertId" IS NOT DISTINCT FROM $2 FROM "NetworkSite"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(owed.site_id)
    .bind(owed.alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let because = match &site {
        Some((_, true)) => return Ok(Settled::Done),
        Some((name, false)) => FeedMarkdown::builder()
            .lit("**Recovered:** Network site **")
            .text(name_or(name.as_deref(), "site"))
            .lit("** recovered while this alert was being opened.")
            .build()
            .into_string(),
        None => format!(
            "The network site was deleted while this alert was being opened. {NOTHING_CHECKS_IT}"
        ),
    };
    resolve_site_alert(writer, owed.project_id, owed.alert_id, &because).await?;
    Ok(Settled::Done)
}

/// Resolves the site's alert with `root_cause`, unless it is resolved already or was deleted
/// (`resolveSiteAlert`).
pub(super) async fn resolve_site_alert(
    writer: &SiteRollupWriter<'_>,
    project_id: Uuid,
    alert_id: Uuid,
    root_cause: &str,
) -> Result<(), DbError> {
    if !is_open(writer.pool, project_id, alert_id).await? {
        return Ok(());
    }
    try_resolve_alert(
        writer.service,
        writer.pool,
        project_id,
        alert_id,
        root_cause,
    )
    .await
}

/// Whether the alert was ever written, also when it has been deleted since.
async fn has_been_opened(pool: &PgPool, alert_id: Uuid) -> Result<bool, DbError> {
    sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "Alert" WHERE "_id" = $1)"#)
        .bind(alert_id)
        .fetch_one(pool)
        .await
        .map_err(db)
}

/// Has the site name no alert any more, as none is opened for it.
async fn name_no_alert(pool: &PgPool, owed: &OwedAlert) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "currentActiveAlertId" = NULL, "updatedAt" = now(),
             "version" = "version" + 1
           WHERE "_id" = $1 AND "currentActiveAlertId" = $2"#,
    )
    .bind(owed.site_id)
    .bind(owed.alert_id)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

/// The severity of a site's alert: the site's own, or the project's most severe.
async fn severity_of(
    pool: &PgPool,
    project_id: Uuid,
    asked: Option<Uuid>,
) -> Result<Option<Uuid>, DbError> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("isArchived" = false OR "_id" = $2)
           ORDER BY ("_id" = $2) DESC NULLS LAST, "order" ASC, "createdAt" ASC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(asked)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

/// The site's owners, as an alert's create hands them over (`HandedOverOwners`).
async fn site_owners_misc(pool: &PgPool, owed: &OwedAlert) -> Result<Map<String, Value>, DbError> {
    let mut misc = Map::new();
    for (owners, read) in [
        (
            "ownerUsers",
            r#"SELECT "userId" FROM "NetworkSiteOwnerUser"
               WHERE "networkSiteId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" ASC"#,
        ),
        (
            "ownerTeams",
            r#"SELECT "teamId" FROM "NetworkSiteOwnerTeam"
               WHERE "networkSiteId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" ASC"#,
        ),
    ] {
        let ids: Vec<Uuid> = sqlx::query_scalar(read)
            .bind(owed.site_id)
            .bind(owed.project_id)
            .fetch_all(pool)
            .await
            .map_err(db)?;
        let ids = ids
            .iter()
            .map(|id| json!({ "_type": "ObjectID", "value": id.to_string() }));
        misc.insert(owners.to_string(), Value::Array(ids.collect()));
    }
    let has_owners = misc
        .values()
        .any(|ids| ids.as_array().is_some_and(|ids| !ids.is_empty()));
    if !has_owners {
        return Ok(Map::new());
    }
    misc.insert("notifyOwners".to_string(), Value::Bool(true));
    Ok(misc)
}

/// The alert of a site that went down to `status`.
fn alert_of(owed: &OwedAlert, name: Option<&str>, status: &str, severity: Uuid) -> PgRow {
    let site_id = owed.site_id.to_string();
    let site = name_or(name, &site_id);
    let status = name_or(Some(status), "Unhealthy");
    let description = FeedMarkdown::builder()
        .lit("The health rollup of network site **")
        .text(site)
        .lit("** changed to **")
        .text(status)
        .lit("**, rolled up from the devices and monitors at this site and every site below it. This alert auto-resolves when the site rolls back up to an operational status.")
        .build()
        .into_string();
    let root_cause = FeedMarkdown::builder()
        .lit("Network site **")
        .text(site)
        .lit("** rolled up to **")
        .text(status)
        .lit("**.")
        .build()
        .into_string();
    Map::from_iter(
        [
            ("_id", owed.alert_id.to_string()),
            ("projectId", owed.project_id.to_string()),
            ("title", format!("Network site {site} is {status}")),
            ("description", description),
            ("alertSeverityId", severity.to_string()),
            ("rootCause", root_cause),
        ]
        .map(|(column, value)| (column.to_string(), Value::String(value))),
    )
}

/// The root cause of an alert whose site rolled back up to `status`.
fn recovered_root_cause(site_name: &str, status: &ProjectStatus) -> String {
    FeedMarkdown::builder()
        .lit("**Recovered:** Network site **")
        .text(site_name)
        .lit("** rolled back up to ")
        .text(name_or(Some(&status.name), "an operational status"))
        .lit(".")
        .build()
        .into_string()
}

/// The root cause of an alert resolved because nothing at its site reports any more
/// (`getNothingReportsRootCause`).
fn nothing_reports_root_cause(site_name: &str) -> String {
    FeedMarkdown::builder()
        .lit("Nothing at network site **")
        .text(site_name)
        .lit("** reports a status any more: its devices have their polling turned off or no probe, or its monitors and those behind its devices have their monitoring turned off or are archived, or no device or monitor is left at the site. This alert was set to resolve on its own once the site recovered, and nothing checks the site now, so it was resolved now. If a device or monitor at the site reports a problem again, a new alert is opened.")
        .build()
        .into_string()
}

/// The end of the root cause of an alert whose site is gone.
const NOTHING_CHECKS_IT: &str = "Nothing checks the site any more, so this alert was resolved.";

/// The root cause of an alert whose site was deleted, by `person` where one did it.
fn deleted_root_cause(site_name: &str, person: &MarkdownText) -> String {
    let deleted = if person.is_empty() {
        FeedMarkdown::template(
            &["Network site **", "** was deleted."],
            &[MarkdownArg::Text(site_name)],
        )
    } else {
        FeedMarkdown::template(
            &["", " deleted the network site **", "**."],
            &[MarkdownArg::Markdown(person), MarkdownArg::Text(site_name)],
        )
    };
    format!("{deleted} {NOTHING_CHECKS_IT}")
}

/// `name`, or what to say where there is none.
fn name_or<'a>(name: Option<&'a str>, otherwise: &'a str) -> &'a str {
    name.filter(|name| !name.is_empty()).unwrap_or(otherwise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alert_says_that_its_site_was_deleted_and_by_whom() {
        assert_eq!(
            deleted_root_cause("The *new* store", &MarkdownText::default()),
            r"Network site **The \*new\* store** was deleted. Nothing checks the site any more, so this alert was resolved."
        );
        assert_eq!(
            deleted_root_cause("HQ", &FeedMarkdown::text_in_line("Olive")),
            "Olive deleted the network site **HQ**. Nothing checks the site any more, so this alert was resolved."
        );
    }
}
