//! `IncomingEmailMonitor:CheckOnlineStatus` (Node's job of the same name): every enabled
//! Incoming Email monitor of an active project is judged on its latest email as of now,
//! so a mailbox gone silent changes its status.

use crate::criteria_types::extra_check_on;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Monitors read a page at a time.
const MONITOR_SWEEP_BATCH: i64 = 500;
/// How often a monitor's status check time is written down, at most.
const INCOMING_EMAIL_STALE_CHECK_STAMP_SECS: i64 = 300;

/// The `IncomingEmailMonitor:CheckOnlineStatus` sweep, judging through [`PgMonitorEvaluator`].
#[derive(Clone)]
pub struct IncomingEmailOnlineStatusExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl IncomingEmailOnlineStatusExecutor {
    /// Reads `pool`'s monitors and judges them with `evaluator`.
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        Self { pool, evaluator }
    }
}

impl std::fmt::Debug for IncomingEmailOnlineStatusExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncomingEmailOnlineStatusExecutor")
            .finish_non_exhaustive()
    }
}

/// A date as an incoming email request keeps it: ISO text, or `{ "_type": "DateTime", "value" }`.
fn request_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// `IncomingEmailMonitor:CheckOnlineStatus`, every 30 seconds (Node's job): every enabled
/// Incoming Email monitor of an active project, a page at a time, has its status check
/// time written down (at most every five minutes) and, when one of its criteria asks
/// when an email was last received, is judged on its latest email as of now, so a mailbox
/// gone silent changes its status. A monitor that never received one is judged from when
/// it was made.
///
/// Node skips a monitor whose latest email was judged and whose shortest heartbeat window
/// has not passed since (`MonitorHeartbeatState.canSkipEvaluationBatch`), which needs what
/// Node keeps in Valkey; as `IncomingRequestMonitor:CheckHeartbeat` here, each monitor is
/// judged on each tick, as Node judges them when it cannot read that.
#[async_trait]
impl DomainJobExecutor for IncomingEmailOnlineStatusExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let mut evaluated = 0_u64;
        let mut failed = 0_u64;
        let mut first_error: Option<String> = None;
        let mut stamps_failed = 0_u64;
        let mut stamps_written = 0_u64;
        let mut after: Option<Uuid> = None;
        loop {
            if ctx.deadline.has_passed() {
                break;
            }
            let now = Utc::now();
            let rows = sqlx::query(
                r#"SELECT m."_id", m."projectId", m."monitorSteps",
                          m."incomingEmailMonitorRequest",
                          m."incomingEmailMonitorLastEmailReceivedAt",
                          m."incomingEmailMonitorHeartbeatCheckedAt",
                          m."createdAt"
                   FROM "Monitor" m
                   JOIN "Project" p ON p."_id" = m."projectId"
                   WHERE m."deletedAt" IS NULL
                     AND m."monitorType" = 'Incoming Email'
                     AND m."isArchived" = FALSE
                     AND COALESCE(m."disableActiveMonitoring", FALSE) = FALSE
                     AND COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
                     AND COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE
                     AND p."deletedAt" IS NULL
                     AND COALESCE(p."isBlocked", FALSE) = FALSE
                     AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                     AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))
                     AND ($2::uuid IS NULL OR m."_id" > $2::uuid)
                   ORDER BY m."_id" ASC
                   LIMIT $1"#,
            )
            .bind(MONITOR_SWEEP_BATCH)
            .bind(after)
            .bind(
                ACTIVE_SUBSCRIPTION_STATUSES
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&self.pool)
            .await
            .map_err(|e| HandlerError::Failed(e.to_string()))?;
            let is_last_page = rows.len() < MONITOR_SWEEP_BATCH as usize;

            for row in &rows {
                if ctx.deadline.has_passed() {
                    break;
                }
                let monitor_id: Uuid = row
                    .try_get("_id")
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                after = Some(monitor_id);
                let project_id: Uuid = row
                    .try_get("projectId")
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                let steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();
                if steps.is_none() {
                    continue;
                }
                let last_checked: Option<DateTime<Utc>> = row
                    .try_get("incomingEmailMonitorHeartbeatCheckedAt")
                    .ok()
                    .flatten();

                // "Monitor Status Check At", as the Dashboard shows it, at most every five
                // minutes; a monitor whose time could not be written is not judged now.
                let should_stamp = last_checked.is_none_or(|ts| {
                    (now - ts).num_seconds() >= INCOMING_EMAIL_STALE_CHECK_STAMP_SECS
                });
                if should_stamp {
                    let stamped = sqlx::query(
                        r#"UPDATE "Monitor"
                           SET "incomingEmailMonitorHeartbeatCheckedAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(monitor_id)
                    .bind(now)
                    .execute(&self.pool)
                    .await;
                    if let Err(err) = stamped {
                        tracing::error!(%monitor_id, error = %err, "Error while processing incoming email monitor");
                        stamps_failed += 1;
                        continue;
                    }
                    stamps_written += 1;
                }

                // Only a monitor whose criteria ask when an email was last received is
                // judged here; the others are judged as each email arrives.
                if !steps_check_on(steps.as_ref(), extra_check_on::EMAIL_RECEIVED_AT) {
                    continue;
                }

                let stored_req: Option<Value> =
                    row.try_get("incomingEmailMonitorRequest").ok().flatten();
                let last_email_at: Option<DateTime<Utc>> = row
                    .try_get("incomingEmailMonitorLastEmailReceivedAt")
                    .ok()
                    .flatten();
                let created_at: DateTime<Utc> = row.try_get("createdAt").unwrap_or(now);
                let received_at = request_date(
                    stored_req
                        .as_ref()
                        .and_then(|request| request.get("emailReceivedAt")),
                )
                .or(last_email_at)
                .unwrap_or(created_at);

                let mut request = stored_req
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                if let Some(obj) = request.as_object_mut() {
                    obj.insert("monitorId".to_string(), json!(monitor_id.to_string()));
                    obj.insert("projectId".to_string(), json!(project_id.to_string()));
                    obj.insert(
                        "emailReceivedAt".to_string(),
                        json!(received_at.to_rfc3339()),
                    );
                    obj.insert("checkedAt".to_string(), json!(now.to_rfc3339()));
                    obj.insert(
                        "onlyCheckForIncomingEmailReceivedAt".to_string(),
                        json!(true),
                    );
                    for field in ["emailFrom", "emailTo", "emailSubject", "emailBody"] {
                        if !obj.get(field).is_some_and(Value::is_string) {
                            obj.insert(field.to_string(), json!(""));
                        }
                    }
                }
                match self
                    .evaluator
                    .evaluate_incoming_email(&request, None, now)
                    .await
                {
                    Ok(_) => evaluated = evaluated.saturating_add(1),
                    // Stopped being monitored while it was checked: not a failure.
                    Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                    Err(err) => {
                        tracing::warn!(%monitor_id, error = %err, "IncomingEmailMonitor:CheckOnlineStatus evaluation failed");
                        failed += 1;
                        first_error.get_or_insert_with(|| err.to_string());
                    }
                }
            }
            if is_last_page || rows.is_empty() {
                break;
            }
        }

        // A monitor whose time could not be written, or whose evaluation failed, fails the
        // run once the others were judged (#13052).
        ctx.report.partial(
            "status check time writes",
            stamps_failed,
            stamps_written,
            None,
        );
        ctx.report
            .partial("monitors", failed, evaluated, first_error);
        Ok(JobExecutionResult {
            records_processed: evaluated,
            summary: format!(
                "{}: evaluated {evaluated} incoming email monitor(s)",
                spec.name
            ),
        })
    }
}

fn monitor_step_list(steps: Option<&Value>) -> Vec<&Value> {
    let Some(root) = steps else {
        return Vec::new();
    };
    let arr = root
        .get("value")
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| root.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    arr.map(|a| a.iter().collect()).unwrap_or_default()
}

fn steps_check_on(steps: Option<&Value>, target_check_on: &str) -> bool {
    for step in monitor_step_list(steps) {
        let step_val = step.get("value").unwrap_or(step);
        let criteria = step_val
            .get("monitorCriteria")
            .and_then(|c| c.get("value").or(Some(c)))
            .and_then(|c| c.get("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array);
        let Some(criteria_list) = criteria else {
            continue;
        };
        for inst in criteria_list {
            let inst_val = inst.get("value").unwrap_or(inst);
            if let Some(filters) = inst_val.get("filters").and_then(Value::as_array) {
                for filter in filters {
                    if filter.get("checkOn").and_then(Value::as_str) == Some(target_check_on) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
