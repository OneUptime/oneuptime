//! Writes what OneUptime itself changed as change events (Node's `OwnChangeRecorder`): every
//! runbook it ran, when the run ends, and every command OneUptime AI ran that was no read, when
//! its agent tells how it went. The next investigation has to know of them as of a deploy: a pod
//! OneUptime AI restarted ten minutes before an incident is a change too. Everybody who reads the
//! project's telemetry reads them, so what was done for a private incident or alert is written
//! without what was run, as `own_change_entries` words it.
//!
//! Best effort: whoever ends a run or takes a job's result tells of it and goes on, and what
//! could not be written is logged.

use super::own_change_entries::{AiCommand, EndedRun, RunEnd};
use crate::inventory::openstack::events::fixes::{Approval, Fix};
use crate::metric_rows::{insert_json_rows, InsertJsonRowsOptions};
use crate::otlp_codec::TABLE_CHANGE_EVENT_V1;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheError};
use ou_db_ch::change_events::{
    build_change_event_db_row, ParsedChangeEventEntry, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_model_hooks::feed::names_in_lines;
use ou_resource_policy::core::tokenize_resource_command;
use ou_resource_policy::openstack::parse_openstack_command;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// `OWN_CHANGE_RECORDED_NAMESPACE`: what each run and fix is remembered under as recorded.
const RECORDED: &str = "own-change-recorded";
/// `RECORDED_RUNBOOK_TTL_IN_DAYS`.
const RECORDED_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Why a change could not be written.
#[derive(Debug, thiserror::Error)]
enum OwnChangeError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    ClickHouse(#[from] ClickHouseError),
}

/// Writes what OneUptime itself changed.
#[derive(Clone)]
pub struct OwnChanges {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    claims: Arc<dyn AtomicCacheBackend>,
}

impl fmt::Debug for OwnChanges {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnChanges").finish_non_exhaustive()
    }
}

impl OwnChanges {
    /// Reads runs and jobs in `pool` and writes to `clickhouse`. `claims`, which every server
    /// shares, has each written once.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        claims: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            claims,
        }
    }

    /// Records the runbook's run `run_id`, which ended, while the caller goes on.
    pub fn runbook_run_ended(&self, run_id: Uuid) {
        let changes = self.clone();
        ou_runtime::requests::spawn(async move {
            if let Err(err) = changes.record_runbook_run(run_id).await {
                tracing::warn!("Could not record the change of runbook execution {run_id}: {err}");
            }
        });
    }

    /// Records the command of the job `job_id`, whose result was stored, while the caller goes on.
    pub fn ai_command_ended(&self, job_id: Uuid) {
        let changes = self.clone();
        ou_runtime::requests::spawn(async move {
            if let Err(err) = changes.record_ai_command(job_id).await {
                tracing::warn!("Could not record the change of AI command job {job_id}: {err}");
            }
        });
    }

    /// `recordRunbookExecution`.
    async fn record_runbook_run(&self, run_id: Uuid) -> Result<(), OwnChangeError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "runbookId", "runbookNameSnapshot", "status", "startedAt",
                      "completedAt", "failureReason", "incidentId", "alertId"
               FROM "RunbookExecution" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let end = match row.try_get::<String, _>("status")?.as_str() {
            "Completed" => RunEnd::Completed,
            "Failed" => RunEnd::Failed,
            "Cancelled" => RunEnd::Cancelled,
            _ => return Ok(()),
        };
        let began_at: Option<DateTime<Utc>> = row.try_get("startedAt")?;
        // A runbook cancelled before it started changed nothing.
        if end == RunEnd::Cancelled && began_at.is_none() {
            return Ok(());
        }
        let incident_id: Option<Uuid> = row.try_get("incidentId")?;
        let alert_id: Option<Uuid> = row.try_get("alertId")?;
        let is_private = self.is_one_private(&[incident_id], &[alert_id]).await?;
        // Once, however often it is told of.
        let about = format!("runbook-execution:{run_id}");
        if !self.is_first(&about).await? {
            return Ok(());
        }
        let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt")?;
        let run = EndedRun {
            id: run_id,
            runbook_id: row.try_get("runbookId")?,
            name: row.try_get("runbookNameSnapshot")?,
            end,
            at: began_at.or(completed_at).unwrap_or_else(Utc::now),
            failure: row.try_get("failureReason")?,
            incident_id,
            alert_id,
            is_private,
        };
        self.write(row.try_get("projectId")?, &[run.entry()], &about)
            .await
    }

    /// `recordAiCommand`.
    async fn record_ai_command(&self, job_id: Uuid) -> Result<(), OwnChangeError> {
        let row = sqlx::query(
            r#"SELECT job."projectId", job."stepType", job."stepId", job."status", job."payload",
                      job."script", job."kubernetesClusterId", job."resourceType",
                      job."resourceId", job."autoRemediationSuggestionId", job."aiRunId",
                      job."exitCode", job."errorMessage",
                      CASE WHEN job."resourceType" = 'OpenStackCloud' THEN job."output" END
                          AS "output",
                      COALESCE(job."startedAt", job."claimedAt", job."completedAt", now()) AS "at",
                      CASE WHEN run."deletedAt" IS NULL THEN run."triggeredByIncidentId" END
                          AS "incidentId",
                      CASE WHEN run."deletedAt" IS NULL THEN run."triggeredByAlertId" END
                          AS "alertId",
                      ARRAY[run."triggeredByIncidentId", fix."incidentId"] AS "incidents",
                      ARRAY[run."triggeredByAlertId", fix."alertId"] AS "alerts",
                      job."aiRunId" IS DISTINCT FROM run."_id"
                          OR job."autoRemediationSuggestionId" IS DISTINCT FROM fix."_id"
                          AS "isOfWorkThatIsGone"
               FROM "RunnerJob" job
               LEFT JOIN "AIRun" run ON run."_id" = job."aiRunId"
               LEFT JOIN "AutoRemediationSuggestion" fix
                 ON fix."_id" = job."autoRemediationSuggestionId"
               WHERE job."_id" = $1 AND job."origin" = 'AiRemediation'
                 AND job."status" IN ('Succeeded', 'Failed') AND job."deletedAt" IS NULL"#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let payload: Value = row
            .try_get::<Option<Value>, _>("payload")?
            .unwrap_or_default();
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        // A read changes nothing. Only kubectl's and a resource's commands say what they are.
        if text("tier") == Some("Read") {
            return Ok(());
        }
        let script: String = row.try_get("script")?;
        let step_type: String = row.try_get("stepType")?;
        let resource_type: Option<String> = row.try_get("resourceType")?;
        let resource_id: Option<Uuid> = row.try_get("resourceId")?;
        // The run and the fix name what they are for while they are there, deleted or not. Once
        // one is gone, nothing says that it was for nothing private.
        let incidents: Vec<Option<Uuid>> = row.try_get("incidents")?;
        let alerts: Vec<Option<Uuid>> = row.try_get("alerts")?;
        let is_private =
            row.try_get("isOfWorkThatIsGone")? || self.is_one_private(&incidents, &alerts).await?;
        let command = AiCommand {
            job_id,
            project_id: row.try_get("projectId")?,
            command: text("displayCommand")
                .or(text("command"))
                .unwrap_or(&script)
                .to_string(),
            has_succeeded: row.try_get::<String, _>("status")? == "Succeeded",
            at: row.try_get("at")?,
            kubectl_args: match payload.get("args").and_then(Value::as_array) {
                Some(args) if step_type == "Kubectl" => args.clone(),
                _ => Vec::new(),
            },
            cluster_id: row.try_get("kubernetesClusterId")?,
            resource: resource_type
                .filter(|kind| !kind.is_empty())
                .zip(resource_id),
            suggestion_id: row.try_get("autoRemediationSuggestionId")?,
            ai_run_id: row.try_get("aiRunId")?,
            incident_id: row.try_get("incidentId")?,
            alert_id: row.try_get("alertId")?,
            is_private,
        };
        let about = format!("job:{job_id}");
        // A change to an OpenStack cloud is one of each part it touched, and says who approved it.
        if matches!(&command.resource, Some((kind, _)) if kind == "OpenStackCloud") {
            let words = tokenize_resource_command(&command.command).unwrap_or_default();
            let request = parse_openstack_command(&words).ok();
            if let Some(change) = request.as_ref().and_then(|request| request.change.as_ref()) {
                let output: Option<String> = row.try_get("output")?;
                let step: String = row.try_get("stepId")?;
                let (cloud_name, approval) = self.cloud_and_approval(&command).await?;
                let fix = Fix {
                    command: &command,
                    cloud_name: &cloud_name,
                    change,
                    region: request
                        .as_ref()
                        .and_then(|request| request.region_name.as_deref()),
                    output: output.as_deref().unwrap_or_default(),
                    exit_code: row.try_get("exitCode")?,
                    failure: row.try_get("errorMessage")?,
                    approval,
                    is_rollback: step.starts_with("ai-rollback-"),
                };
                return self.record_openstack_fix(&fix, &about).await;
            }
        }
        self.write(command.project_id, &[command.entry()], &about)
            .await
    }

    /// Whether one of `incidents` and `alerts` is private, deleted or not, or is gone, when
    /// nothing says any more that it was not.
    async fn is_one_private(
        &self,
        incidents: &[Option<Uuid>],
        alerts: &[Option<Uuid>],
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS named("id")
                              LEFT JOIN "Incident" record ON record."_id" = named."id"
                              WHERE named."id" IS NOT NULL
                                AND (record."_id" IS NULL OR record."isPrivate"))
                   OR EXISTS (SELECT 1 FROM unnest($2::uuid[]) AS named("id")
                              LEFT JOIN "Alert" record ON record."_id" = named."id"
                              WHERE named."id" IS NOT NULL
                                AND (record."_id" IS NULL OR record."isPrivate"))"#,
        )
        .bind(incidents)
        .bind(alerts)
        .fetch_one(&self.pool)
        .await
    }

    /// The name of the cloud `command` changed, and who said yes to it: nobody, when it was run
    /// unattended (`getOpenStackFixApproval`).
    async fn cloud_and_approval(
        &self,
        command: &AiCommand,
    ) -> Result<(String, Option<Approval>), OwnChangeError> {
        let row = sqlx::query(
            r#"SELECT (SELECT "name" FROM "OpenStackCloud"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL) AS "cloud",
                      fix."approvedByUserId", fix."approvedFrom"
               FROM (SELECT $2::uuid AS "id") asked
               LEFT JOIN "AutoRemediationSuggestion" fix
                 ON fix."_id" = asked."id" AND fix."deletedAt" IS NULL"#,
        )
        .bind(command.resource.as_ref().map(|(_, id)| *id))
        .bind(command.suggestion_id)
        .fetch_one(&self.pool)
        .await?;
        let approved_by: Option<Uuid> = row.try_get("approvedByUserId")?;
        let approval = match approved_by {
            Some(user_id) => Some(Approval {
                user_id,
                name: names_in_lines(&self.pool, command.project_id, &[user_id])
                    .await?
                    .remove(&user_id),
                from: row.try_get("approvedFrom")?,
            }),
            None => None,
        };
        let cloud: Option<String> = row.try_get("cloud")?;
        Ok((cloud.unwrap_or_default(), approval))
    }

    /// `recordOpenStackFix`: the changes of a fix on an OpenStack cloud, and its line on the
    /// cloud's feed.
    async fn record_openstack_fix(&self, fix: &Fix<'_>, about: &str) -> Result<(), OwnChangeError> {
        self.write(fix.command.project_id, &fix.entries(), about)
            .await?;
        // A feed has no token that drops a second line: a result that arrives twice is said once.
        let job_id = fix.command.job_id;
        if self
            .is_first(&format!("openstack-fix-feed:{job_id}"))
            .await?
        {
            fix.write_feed_line(&self.pool).await;
        }
        Ok(())
    }

    /// Whether `about` was not recorded within the last week, by any server.
    async fn is_first(&self, about: &str) -> Result<bool, CacheError> {
        self.claims
            .set_if_absent(
                &format!("{RECORDED}-{about}"),
                "1".to_string(),
                RECORDED_TTL,
            )
            .await
    }

    /// Writes `entries` as changes of the project, `about` naming what made them. Of the project
    /// alone: a command names a cluster or a host, not a service, and an investigation finds them
    /// by what they say of themselves.
    async fn write(
        &self,
        project_id: Uuid,
        entries: &[ParsedChangeEventEntry],
        about: &str,
    ) -> Result<(), OwnChangeError> {
        let now = Utc::now();
        let project_id = project_id.to_string();
        let rows: Vec<Value> = entries
            .iter()
            .map(|entry| {
                build_change_event_db_row(
                    entry,
                    &project_id,
                    None,
                    DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
                    None,
                    now,
                )
            })
            .collect();
        let options = InsertJsonRowsOptions {
            dedup_token: Some(format!("own-change:{about}")),
            ..InsertJsonRowsOptions::default()
        };
        insert_json_rows(&self.clickhouse, TABLE_CHANGE_EVENT_V1, &rows, &options).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
