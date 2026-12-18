//! Live OpenStack background jobs overriding the destructive stubs in
//! `ou-workers/src/executors/domain_jobs.rs` (`#14467` Finding 5):
//! - `OpenStack:RefreshCapacity`: Node's capacity refresh, in [`super::openstack_capacity`].
//! - `OpenStack:RefreshUsage`: Node's usage refresh and budget alerts, in
//!   [`super::openstack_usage`] and [`super::openstack_budgets`].
//! - `OpenStack:SendProjectNotices`: closes resolved/ended incident & maintenance deliveries,
//!   times out stuck `Sending` rows (>15m), claims due `Pending` deliveries atomically,
//!   verifies armed notices, and delivers emails / SSRF-checked webhooks with retry backoff.

use super::openstack_capacity::{run_openstack_refresh_capacity, CapacityStores};
use super::openstack_usage::{now_to_the_millisecond, run_openstack_refresh_usage};
use crate::cloud_parity::validate_outbound_http_url;
use crate::openstack_notices::{is_notice_armed, NoticeAddress};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::webhook_address::mask_webhook_address_in;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Catalog job names overridden by this module.
pub use super::openstack_capacity::OPENSTACK_REFRESH_CAPACITY_JOB;
pub use super::openstack_usage::OPENSTACK_REFRESH_USAGE_JOB;
/// Catalog job name for OpenStack project notice delivery.
pub const OPENSTACK_SEND_NOTICES_JOB: &str = "OpenStack:SendProjectNotices";

const MAX_DELIVERY_BATCH: i64 = 200;
const MAX_DELIVERY_ATTEMPTS: i32 = 3;

fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Runs `OpenStack:SendProjectNotices`:
/// 1. Closes open deliveries whose linked Incident resolved or ScheduledMaintenance ended
///    and queues closing deliveries (`IncidentResolved` / `MaintenanceEnded`).
/// 2. Marks stuck `Sending` deliveries (>15m old) as `Failed`.
/// 3. Atomically claims due `Pending` deliveries, verifies the notice is still armed, and
///    dispatches real emails or SSRF-safe webhooks (retrying up to 3 attempts with 5m backoff).
pub async fn run_openstack_send_project_notices(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let pool = &deps.pool;

    // 1. Close deliveries for incidents that resolved or maintenances that ended.
    let open_deliveries = sqlx::query(
        r#"SELECT d."_id", d."projectId", d."openStackCloudId", d."openStackProjectNoticeId",
                  d."openStackProjectId", d."event", d."partKey", d."incidentId",
                  d."scheduledMaintenanceId", d."facts",
                  i."deletedAt" AS "inc_deleted",
                  ist."isResolvedState" AS "inc_resolved",
                  m."deletedAt" AS "mnt_deleted",
                  mst."isEndedState" AS "mnt_ended"
           FROM "OpenStackProjectNoticeDelivery" d
           LEFT JOIN "Incident" i ON i."_id" = d."incidentId"
           LEFT JOIN "IncidentState" ist ON ist."_id" = i."currentIncidentStateId"
           LEFT JOIN "ScheduledMaintenance" m ON m."_id" = d."scheduledMaintenanceId"
           LEFT JOIN "ScheduledMaintenanceState" mst ON mst."_id" = m."currentScheduledMaintenanceStateId"
           WHERE d."deletedAt" IS NULL
             AND d."closedAt" IS NULL
             AND d."event" IN ('IncidentOpened', 'MaintenancePlanned')
           LIMIT 200"#,
    )
    .fetch_all(pool)
    .await?;

    for row in open_deliveries {
        let id: Uuid = row.try_get("_id")?;
        let event: String = row.try_get("event").unwrap_or_default();
        let is_over = if event == "IncidentOpened" {
            let inc_id: Option<Uuid> = row.try_get("incidentId").unwrap_or(None);
            let inc_del: Option<DateTime<Utc>> = row.try_get("inc_deleted").unwrap_or(None);
            let inc_res: Option<bool> = row.try_get("inc_resolved").unwrap_or(None);
            inc_id.is_none() || inc_del.is_some() || inc_res == Some(true)
        } else {
            let mnt_id: Option<Uuid> = row.try_get("scheduledMaintenanceId").unwrap_or(None);
            let mnt_del: Option<DateTime<Utc>> = row.try_get("mnt_deleted").unwrap_or(None);
            let mnt_end: Option<bool> = row.try_get("mnt_ended").unwrap_or(None);
            mnt_id.is_none() || mnt_del.is_some() || mnt_end == Some(true)
        };
        if !is_over {
            continue;
        }
        sqlx::query(
            r#"UPDATE "OpenStackProjectNoticeDelivery"
               SET "closedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "closedAt" IS NULL"#,
        )
        .bind(id)
        .bind(now)
        .execute(pool)
        .await?;

        let notice_id: Uuid = row.try_get("openStackProjectNoticeId")?;
        let part_key: String = row.try_get("partKey").unwrap_or_default();
        let still_open: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackProjectNoticeDelivery"
               WHERE "openStackProjectNoticeId" = $1
                 AND "partKey" = $2
                 AND "closedAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_id)
        .bind(&part_key)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        if still_open == 0 {
            let closing_event = if event == "IncidentOpened" {
                "IncidentResolved"
            } else {
                "MaintenanceEnded"
            };
            let dedupe_key = format!("close:{id}");
            let project_id: Uuid = row.try_get("projectId")?;
            let cloud_id: Uuid = row.try_get("openStackCloudId")?;
            let os_proj_id: String = row.try_get("openStackProjectId").unwrap_or_default();
            let incident_id: Option<Uuid> = row.try_get("incidentId").unwrap_or(None);
            let maint_id: Option<Uuid> = row.try_get("scheduledMaintenanceId").unwrap_or(None);
            let facts: Value = row.try_get("facts").unwrap_or_else(|_| json!({}));

            let _ = sqlx::query(
                r#"INSERT INTO "OpenStackProjectNoticeDelivery"
                   ("_id", "version", "projectId", "openStackCloudId", "openStackProjectNoticeId",
                    "openStackProjectId", "event", "dedupeKey", "partKey",
                    "incidentId", "scheduledMaintenanceId", "facts", "status", "attempts",
                    "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'Pending', 0, $12, $12)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cloud_id)
            .bind(notice_id)
            .bind(&os_proj_id)
            .bind(closing_event)
            .bind(&dedupe_key)
            .bind(&part_key)
            .bind(incident_id)
            .bind(maint_id)
            .bind(facts)
            .bind(now)
            .execute(pool)
            .await;
        }
    }

    // 2. Give up on deliveries stuck in Sending for >15 minutes.
    let stale_cutoff = now - ChronoDuration::minutes(15);
    sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "status" = 'Failed',
               "statusMessage" = 'Timed out while sending.',
               "updatedAt" = $2
           WHERE "deletedAt" IS NULL
             AND "status" = 'Sending'
             AND "updatedAt" < $1"#,
    )
    .bind(stale_cutoff)
    .bind(now)
    .execute(pool)
    .await?;

    // 3. Claim and dispatch due Pending deliveries.
    let pending_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "OpenStackProjectNoticeDelivery"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Pending'
             AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)
           ORDER BY "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(MAX_DELIVERY_BATCH)
    .fetch_all(pool)
    .await?;

    let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok();
    let mail_service = deps.effective_mail_service();
    let read_stored = |stored: &str| deps.read_stored_value(stored);

    let mut processed = 0u64;
    for delivery_id in pending_ids {
        let claimed = sqlx::query(
            r#"UPDATE "OpenStackProjectNoticeDelivery"
               SET "status" = 'Sending',
                   "attempts" = "attempts" + 1,
                   "updatedAt" = $2
               WHERE "_id" = $1
                 AND "status" = 'Pending'
                 AND "deletedAt" IS NULL
               RETURNING "projectId", "openStackCloudId", "openStackProjectNoticeId",
                         "openStackProjectId", "event", "partKey", "facts", "attempts""#,
        )
        .bind(delivery_id)
        .bind(now)
        .fetch_optional(pool)
        .await?;

        let Some(del) = claimed else {
            continue;
        };

        let project_id: Uuid = del.try_get("projectId")?;
        let cloud_id: Uuid = del.try_get("openStackCloudId")?;
        let notice_id: Uuid = del.try_get("openStackProjectNoticeId")?;
        let os_proj_id: String = del.try_get("openStackProjectId").unwrap_or_default();
        let event: String = del.try_get("event").unwrap_or_default();
        let part_key: String = del.try_get("partKey").unwrap_or_default();
        let facts: Value = del.try_get("facts").unwrap_or_else(|_| json!({}));
        let attempts: i32 = del.try_get("attempts").unwrap_or(1);

        let notice = sqlx::query(
            r#"SELECT "isEnabled", "email", "webhookUrl", "statusPageId", "previewSeenAt",
                      "previewedRecipient"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_id)
        .fetch_optional(pool)
        .await?;

        let Some(notice) = notice else {
            sqlx::query(
                r#"UPDATE "OpenStackProjectNoticeDelivery"
                   SET "status" = 'Skipped', "statusMessage" = 'Notice was deleted.', "updatedAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(pool)
            .await?;
            processed += 1;
            continue;
        };

        // Its address and who it was previewed for are kept encrypted at rest.
        let tells = NoticeAddress::of_row(&notice, &read_stored)?;
        let armed = is_notice_armed(&notice, &read_stored)?;

        if !armed {
            sqlx::query(
                r#"UPDATE "OpenStackProjectNoticeDelivery"
                   SET "status" = 'Skipped',
                       "statusMessage" = 'Notice is turned off or awaiting preview confirmation.',
                       "updatedAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(pool)
            .await?;
            processed += 1;
            continue;
        }

        let subject = match event.as_str() {
            "IncidentOpened" => format!("OpenStack incident affecting project {os_proj_id}"),
            "IncidentResolved" => format!("OpenStack incident resolved for project {os_proj_id}"),
            "MaintenancePlanned" => {
                format!("OpenStack maintenance planned for project {os_proj_id}")
            }
            "MaintenanceEnded" => format!("OpenStack maintenance ended for project {os_proj_id}"),
            _ => format!("OpenStack project notice ({event}) for {os_proj_id}"),
        };
        let body_text = facts
            .get("summary")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{subject} (affected part: {part_key})."));

        let send_outcome: Result<(), (bool, String)> = if let Some(addr) = &tells.email {
            let msg = OutgoingEmail {
                to_email: addr.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    body: Some(format!("<p>{}</p>", body_text)),
                    ..Default::default()
                },
                ..Default::default()
            };
            let opts = EmailSendOptions {
                project_id: Some(project_id.to_string()),
                ..Default::default()
            };
            mail_service
                .send(&msg, &opts)
                .await
                .map(|_| ())
                .map_err(|e| (true, format!("Email delivery failed: {e}")))
        } else if let Some(url) = &tells.webhook_url {
            match validate_outbound_http_url(url, "webhookUrl", true) {
                Err(e) => Err((false, e.to_string())),
                Ok(valid_url) => match http.as_ref() {
                    None => Err((true, "HTTP client unavailable.".to_string())),
                    Some(client) => {
                        let webhook_body = json!({
                            "deliveryId": delivery_id.to_string(),
                            "event": event,
                            "openStackCloudId": cloud_id.to_string(),
                            "openStackProjectId": os_proj_id,
                            "partKey": part_key,
                            "subject": subject,
                            "summary": body_text,
                            "facts": facts,
                            "sentAt": iso(now),
                        });
                        match client
                            .post(&valid_url)
                            .header("X-OneUptime-Delivery-Id", delivery_id.to_string())
                            .json(&webhook_body)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => Ok(()),
                            Ok(r) => {
                                let code = r.status().as_u16();
                                let retryable = code == 429 || code >= 500;
                                Err((retryable, format!("Webhook returned HTTP {code}.")))
                            }
                            // The project's people read why, and an address is its credential.
                            Err(e) => Err((
                                true,
                                mask_webhook_address_in(
                                    &format!("Webhook request failed: {e}"),
                                    url,
                                ),
                            )),
                        }
                    }
                },
            }
        } else {
            Ok(())
        };

        match send_outcome {
            Ok(()) => {
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Sent',
                           "sentAt" = $2,
                           "statusMessage" = NULL,
                           "updatedAt" = $2
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(now)
                .execute(pool)
                .await?;
            }
            Err((retryable, msg)) if retryable && attempts < MAX_DELIVERY_ATTEMPTS => {
                let next_at = now + ChronoDuration::minutes(5);
                let truncated: String = msg.chars().take(480).collect();
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Pending',
                           "nextAttemptAt" = $2,
                           "statusMessage" = $3,
                           "updatedAt" = $4
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(next_at)
                .bind(truncated)
                .bind(now)
                .execute(pool)
                .await?;
            }
            Err((_, msg)) => {
                let truncated: String = msg.chars().take(480).collect();
                sqlx::query(
                    r#"UPDATE "OpenStackProjectNoticeDelivery"
                       SET "status" = 'Failed',
                           "statusMessage" = $2,
                           "updatedAt" = $3
                       WHERE "_id" = $1"#,
                )
                .bind(delivery_id)
                .bind(truncated)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        processed += 1;
    }

    Ok(processed)
}

#[derive(Debug)]
struct OpenStackJobsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for OpenStackJobsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        match spec.name {
            OPENSTACK_REFRESH_CAPACITY_JOB => {
                let stores = CapacityStores {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    importer: self.deps.telemetry_importer.as_deref(),
                    cache: self.deps.cache.as_ref(),
                };
                let run = run_openstack_refresh_capacity(stores, &ctx.deadline, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.refreshed,
                    summary: run.summary(),
                })
            }
            OPENSTACK_REFRESH_USAGE_JOB => {
                let run =
                    run_openstack_refresh_usage(&self.deps, &ctx.deadline, now_to_the_millisecond)
                        .await
                        .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.refreshed,
                    summary: run.summary(),
                })
            }
            OPENSTACK_SEND_NOTICES_JOB => {
                let n = run_openstack_send_project_notices(&self.deps, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Processed {n} OpenStack project notice delivery/deliveries."),
                })
            }
            other => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("Unhandled OpenStack job: {other}"),
            }),
        }
    }
}

/// Registers all three OpenStack background job overrides onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(OpenStackJobsExecutor { deps: deps.clone() });
    for job_name in [
        OPENSTACK_REFRESH_CAPACITY_JOB,
        OPENSTACK_REFRESH_USAGE_JOB,
        OPENSTACK_SEND_NOTICES_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&exec));
    }
}
