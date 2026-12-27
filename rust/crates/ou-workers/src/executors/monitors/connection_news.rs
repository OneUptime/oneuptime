//! `Probe:TellOwnersItConnectedOrDisconnected`: tells a probe's owners that it disconnected or is
//! connected again, and the owners of the monitors that nothing checks any more since, or that
//! are checked again.
//!
//! The probe's new status, what its monitors say of their probes and the job are written
//! together ([`write_connection`]), so that no failure and no stop of the server leaves a probe
//! disconnected without anybody to be told of it. The job tells each person once, and whom it
//! could not tell by its next try. Only the latest change of a probe is told: one that is
//! connected again before somebody heard that it was not is told of as connected alone.

use super::affected_monitors::{monitors_that_say_so, start_telling_owners_of_monitors};
use super::probe_status::{start_telling_owners_of_probe, ProbeFlipCandidate, ProbeNews};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::owner_notifications::{owners_told, OwnerDeliveryOutcome, Settled};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use crate::user_notifications::UserNotificationService;
use crate::JOB_BACKOFF_DELAY_FIELD;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_model_hooks::probe_flags::{refresh_monitors_of_probe_on, ChangedMonitor};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

pub(super) const TELL_OF_CONNECTION_JOB_NAME: &str = "Probe:TellOwnersItConnectedOrDisconnected";

/// How long the job waits before its second try, and twice as long before each one after: a mail
/// server that is away for ten minutes costs nobody the notice.
pub(super) const TRIED_AGAIN_AFTER_MS: u64 = 60_000;

/// Somebody whom a notice is being sent, or why it is not.
pub(super) type BeingTold = Result<Result<Settled, OwnerDeliveryOutcome>, sqlx::Error>;

/// A probe that disconnected, or is connected again, as the job is told of it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionChange {
    probe_id: Uuid,
    /// Who was told is noted under this id.
    change_id: Uuid,
    /// The probe's new status.
    status: String,
    /// The monitors that nothing checks any more since, or that are checked again.
    monitor_ids: Vec<Uuid>,
}

impl ConnectionChange {
    fn job(&self) -> JobWithRecord {
        let mut payload = json!({ "jobName": TELL_OF_CONNECTION_JOB_NAME, "data": self });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!("probe-connection:{}", self.probe_id),
            payload,
            held_for: Duration::ZERO,
        }
    }
}

/// Writes that `probe` connected or disconnected, what its monitors say of their probes now, and
/// the job that tells people of it: all of it, or nothing. Whether the probe had another status.
pub(super) async fn write_connection(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
) -> Result<bool, sqlx::Error> {
    let mut transaction = deps.pool.begin().await?;
    let written = sqlx::query(
        r#"UPDATE "Probe"
           SET "connectionStatus" = $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "connectionStatus" IS DISTINCT FROM $2"#,
    )
    .bind(probe.id)
    .bind(probe.new_status)
    .execute(&mut *transaction)
    .await?;
    if written.rows_affected() == 0 {
        return Ok(false);
    }
    let changed =
        refresh_monitors_of_probe_on(&mut transaction, probe.id, deps.billing_enabled).await?;
    if probe.is_news() {
        // A monitor whose mark moved for another reason than this probe is not named.
        let is_affected = |monitor: &&ChangedMonitor| {
            monitor.uses_probe && monitor.all_probes_disconnected == Some(probe.is_disconnected())
        };
        let change = ConnectionChange {
            probe_id: probe.id,
            change_id: Uuid::new_v4(),
            status: probe.new_status.to_string(),
            monitor_ids: (changed.iter().filter(is_affected))
                .map(|monitor| monitor.id)
                .collect(),
        };
        change.job().queue_latest_on(&mut transaction).await?;
    }
    transaction.commit().await?;
    Ok(true)
}

/// Runs the job, and answers how many people it told.
pub(super) async fn tell_of_connection(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let change = ConnectionChange::deserialize(data).map_err(failed)?;
    let probe = ProbeFlipCandidate::read(&deps.pool, change.probe_id).await;
    let Some(probe) = probe.map_err(failed)? else {
        return Ok(0);
    };
    if probe.new_status != change.status {
        return Ok(0);
    }
    let service = &UserNotificationService::from_executor_deps(deps);
    let affected = monitors_that_say_so(&deps.pool, &probe, &change.monitor_ids).await;
    let mut being_told = match affected {
        Ok(affected) => {
            start_telling_owners_of_monitors(deps, service, &probe, change.change_id, &affected)
                .await
        }
        Err(error) => vec![Err(error)],
    };
    let news = ProbeNews::Connection(change.change_id);
    being_told.extend(start_telling_owners_of_probe(deps, service, &probe, news).await);
    all_told(&probe, being_told).await
}

/// Waits until everybody of `being_told` is told of `probe`: how many are. Fails when somebody is
/// not, so that the job is tried again.
pub(super) async fn all_told(
    probe: &ProbeFlipCandidate,
    being_told: Vec<BeingTold>,
) -> Result<u64, HandlerError> {
    let (told, not_told) = owners_told(being_told).await;
    if not_told.is_empty() {
        return Ok(told);
    }
    Err(HandlerError::Failed(format!(
        "{} of the notices that probe {} is {} could not be given: {}",
        not_told.len(),
        probe.id,
        probe.new_status,
        not_told.join("; ")
    )))
}

/// The id under which a job about a probe notes whom it told. A job that a server before this one
/// queued names none.
pub(super) fn change_id_of(data: &Value) -> Uuid {
    data.get("changeId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .unwrap_or_else(Uuid::new_v4)
}
