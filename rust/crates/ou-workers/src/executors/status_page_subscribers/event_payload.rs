//! Subscriber notification job orchestration, pending-row claiming, event payload loading, and status page reach resolution.

use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::incident_custom_fields::IncidentCustomFields;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use ou_cache::redis_semaphore::Semaphore;
use ou_markdown::remove_openstack_reach_from_description;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

/// Runs one of the 15 event/update/note/timeline/postmortem/announcement/maintenance
/// status page subscriber notification jobs (`#14049`), delivering notifications across
/// projects concurrently while capping each project to
/// `SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT` (`#14693`).
pub async fn run_subscriber_notification_job(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let meta = kind.meta();
    let now = Utc::now();

    // 1. Mark rows with shouldNotify = FALSE directly as Skipped (unless explicit update job).
    skip_disabled_pending_rows(&deps.pool, kind, meta, now).await;

    // 2. Select pending rows to process.
    let pending_rows = select_pending_subscriber_event_rows(&deps.pool, meta).await?;

    let processed = Arc::new(AtomicU64::new(0));
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let max_per_project = max_concurrent_sends_per_project_from_env(&deps.env);
    let batch_concurrency = max_per_project.saturating_add(2).max(4);
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let job_name = kind.job_name();
    let first_error: Arc<TokioMutex<Option<HandlerError>>> = Arc::new(TokioMutex::new(None));

    stream::iter(pending_rows)
        .for_each_concurrent(batch_concurrency, |row| {
            let processed = Arc::clone(&processed);
            let dispatcher = &dispatcher;
            let semaphore = &semaphore;
            let first_error = Arc::clone(&first_error);
            async move {
                if deadline.has_passed() {
                    return;
                }
                if let Err(err) = process_pending_subscriber_event_row(
                    deps,
                    dispatcher,
                    semaphore,
                    deadline,
                    kind,
                    meta,
                    job_name,
                    max_per_project,
                    now,
                    row,
                    &processed,
                )
                .await
                {
                    let mut slot = first_error.lock().await;
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                }
            }
        })
        .await;

    if let Some(err) = first_error.lock().await.take() {
        return Err(err);
    }

    Ok(processed.load(Ordering::Relaxed))
}

async fn skip_disabled_pending_rows(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    meta: JobMetadata,
    now: DateTime<Utc>,
) {
    let Some(should_col) = meta.should_notify_col else {
        return;
    };
    let published_pred = if meta.requires_published {
        r#"AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let extra_time_pred = match kind {
        SubscriberNotificationJobKind::AnnouncementCreated => {
            r#"AND ("showAnnouncementAt" IS NULL OR "showAnnouncementAt" <= $1)"#
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            r#"AND ("publishOnStatusPageAt" IS NULL OR "publishOnStatusPageAt" <= $1)"#
        }
        _ => "",
    };
    if !extra_time_pred.is_empty() {
        let skip_sql = format!(
            r#"UPDATE "{table}"
               SET "{status}" = 'Skipped',
                   "{msg}" = 'Notifications are disabled for this event.',
                   "updatedAt" = NOW()
               WHERE "_id" IN (
                   SELECT "_id" FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "{status}" = 'Pending'
                     AND COALESCE("{should_col}", FALSE) = FALSE
                     {published_pred}
                     {extra_time_pred}
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
            table = meta.table,
            status = meta.status_col,
            msg = meta.msg_col,
        );
        let _ = sqlx::query(sqlx::AssertSqlSafe(skip_sql.as_str()))
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(pool)
            .await;
    } else {
        let skip_no_time = format!(
            r#"UPDATE "{table}"
               SET "{status}" = 'Skipped',
                   "{msg}" = 'Notifications are disabled for this event.',
                   "updatedAt" = NOW()
               WHERE "_id" IN (
                   SELECT "_id" FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "{status}" = 'Pending'
                     AND COALESCE("{should_col}", FALSE) = FALSE
                     {published_pred}
                   ORDER BY "_id" ASC
                   LIMIT $1
               )"#,
            table = meta.table,
            status = meta.status_col,
            msg = meta.msg_col,
        );
        let _ = sqlx::query(sqlx::AssertSqlSafe(skip_no_time.as_str()))
            .bind(BATCH_LIMIT)
            .execute(pool)
            .await;
    }
}

async fn select_pending_subscriber_event_rows(
    pool: &PgPool,
    meta: JobMetadata,
) -> Result<Vec<sqlx::postgres::PgRow>, HandlerError> {
    let published_pred = if meta.requires_published {
        r#"AND "isPublished" = TRUE"#
    } else {
        ""
    };
    let should_pred = match meta.should_notify_col {
        Some(col) => format!(r#"AND COALESCE("{col}", FALSE) = TRUE"#),
        None => String::new(),
    };
    let create_col_select = match meta.create_status_col_for_update {
        Some(col) => format!(r#", "{col}" AS "createStatus""#),
        None => r#", NULL::text AS "createStatus""#.to_string(),
    };
    let select_sql = format!(
        r#"SELECT "_id", "projectId", "version"{create_col_select}
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "{status}" = 'Pending'
             {should_pred}
             {published_pred}
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $1"#,
        table = meta.table,
        status = meta.status_col,
    );

    sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(BATCH_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(failed)
}

#[allow(clippy::too_many_arguments)]
async fn process_pending_subscriber_event_row(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    semaphore: &Semaphore,
    deadline: &JobDeadline,
    kind: SubscriberNotificationJobKind,
    meta: JobMetadata,
    job_name: &str,
    max_per_project: usize,
    now: DateTime<Utc>,
    row: sqlx::postgres::PgRow,
    processed: &AtomicU64,
) -> Result<(), HandlerError> {
    let id: Uuid = row.try_get("_id").map_err(failed)?;
    let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
    let version: i32 = row.try_get("version").unwrap_or(1);
    let create_status: Option<String> = row.try_get("createStatus").ok().flatten();

    // Update-vs-Create coordination (Jobs #4, #8, #13, #16).
    if let Some(ref c_st) = create_status {
        if c_st == "InProgress" {
            // Leave Pending while original post is still sending.
            return Ok(());
        }
        if c_st == "Pending" {
            let _ = settle_notification_status(
                &deps.pool,
                meta.table,
                id,
                meta.status_col,
                meta.msg_col,
                "Skipped",
                "Subscribers have not been notified about the original post yet.",
            )
            .await;
            processed.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
    }

    // Load event payload and verify publication/visibility gates BEFORE claiming.
    let payload_opt = match load_event_payload(&deps.pool, kind, id, project_id, now).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            // Hidden, private, unpublished postmortem, future announcement, or zero monitors.
            let (should_wait, skip_msg) = check_wait_vs_skip(&deps.pool, kind, id, now).await;
            if should_wait {
                return Ok(());
            }
            let _ = settle_notification_status(
                &deps.pool,
                meta.table,
                id,
                meta.status_col,
                meta.msg_col,
                "Skipped",
                skip_msg,
            )
            .await;
            processed.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        Err(err) => {
            tracing::warn!(job = ?kind, id = %id, "Failed to load subscriber event: {err}");
            return Ok(());
        }
    };

    // Per-project fairness slot (`SubscriberNotificationRunLimit.takeProjectSlot`, #14693):
    // at most SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT notifications
    // of one project are sent at once; excess notifications stay Pending while other
    // projects proceed immediately.
    let permit = match take_project_slot(semaphore, job_name, project_id, max_per_project).await {
        ProjectSlotOutcome::Acquired(permit) => permit,
        ProjectSlotOutcome::Busy => return Ok(()),
    };

    // Atomic hook-free CAS claim: Pending -> InProgress (preserving version).
    let claimed = match claim_pending_row(&deps.pool, meta, id, version, now).await {
        Ok(v) => v,
        Err(err) => {
            release_project_slot(semaphore, permit, job_name, project_id).await;
            return Err(failed(err));
        }
    };
    if !claimed {
        release_project_slot(semaphore, permit, job_name, project_id).await;
        return Ok(());
    }

    let outcome =
        deliver_event_to_subscribers(deps, dispatcher, kind, &payload_opt, deadline, false).await;

    let (final_status, final_msg) = format_delivery_settlement(&outcome);

    let _ = settle_notification_status(
        &deps.pool,
        meta.table,
        id,
        meta.status_col,
        meta.msg_col,
        final_status,
        &final_msg,
    )
    .await;

    // Write feed entry for incidents, episodes, and scheduled maintenance.
    write_subscriber_notification_feed(&deps.pool, &payload_opt, final_status, &final_msg).await;

    release_project_slot(semaphore, permit, job_name, project_id).await;
    processed.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn format_delivery_settlement(outcome: &Result<DeliveryReport, String>) -> (&'static str, String) {
    match outcome {
        Ok(report) => {
            if report.unreached > 0 {
                (
                    "Failed",
                    format!(
                        "Send window ended after sending {} notification(s) ({} failed); {} subscriber(s) were not reached. Retry to finish sending.",
                        report.total_sent, report.total_failed, report.unreached
                    ),
                )
            } else if report.total_failed > 0 {
                (
                    "Failed",
                    format!(
                        "Sent {} notification(s), {} failed across {} status page(s).",
                        report.total_sent, report.total_failed, report.pages_attempted
                    ),
                )
            } else if report.total_sent == 0 {
                (
                    "Skipped",
                    if report.pages_attempted == 0 {
                        "No eligible status pages to notify.".to_string()
                    } else {
                        "No matching confirmed subscribers to notify.".to_string()
                    },
                )
            } else {
                (
                    "Success",
                    format!(
                        "Notified subscribers ({} sent) across {} status page(s).",
                        report.total_sent, report.pages_attempted
                    ),
                )
            }
        }
        Err(err) => ("Failed", format!("Subscriber notification failed: {err}")),
    }
}

async fn check_wait_vs_skip(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    now: DateTime<Utc>,
) -> (bool, &'static str) {
    match kind {
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            let publish_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "publishOnStatusPageAt" FROM "ScheduledMaintenance"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            if publish_at.is_some_and(|dt| dt > now) {
                return (true, "");
            }
            (
                false,
                "Scheduled maintenance is not visible on status page.",
            )
        }
        SubscriberNotificationJobKind::AnnouncementCreated
        | SubscriberNotificationJobKind::AnnouncementUpdated => {
            let show_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "showAnnouncementAt" FROM "StatusPageAnnouncement"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            if show_at.is_some_and(|dt| dt > now) {
                return (true, "");
            }
            let page_count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "AnnouncementStatusPage" WHERE "announcementId" = $1"#,
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if page_count == 0 {
                return (
                    false,
                    "No status pages attached to this announcement. Skipping notifications.",
                );
            }
            (false, "Announcement is not eligible for notification.")
        }
        SubscriberNotificationJobKind::IncidentPostmortemPublished => {
            (false, "Postmortem is not published on status page.")
        }
        _ => (
            false,
            "Event is private, hidden from status pages, or has no affected resources.",
        ),
    }
}

async fn claim_pending_row(
    pool: &PgPool,
    meta: JobMetadata,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let claimed_set = match meta.claimed_at_col {
        Some(col) => format!(r#", "{col}" = $3"#),
        None => String::new(),
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status}" = 'InProgress'{claimed_set},
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "version" = $2
             AND "{status}" = 'Pending'
             AND "deletedAt" IS NULL"#,
        table = meta.table,
        status = meta.status_col,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(version);
    if meta.claimed_at_col.is_some() {
        query = query.bind(now);
    }
    let res = query.execute(pool).await?;
    if res.rows_affected() == 1 {
        if let Some((upd_status_col, upd_msg_col)) = meta.also_skip_update_col {
            let skip_upd = format!(
                r#"UPDATE "{table}"
                   SET "{upd_status_col}" = 'Skipped',
                       "{upd_msg_col}" = 'Covered by original note notification.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "{upd_status_col}" = 'Pending'
                     AND "deletedAt" IS NULL"#,
                table = meta.table,
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(skip_upd.as_str()))
                .bind(id)
                .execute(pool)
                .await;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

async fn settle_notification_status(
    pool: &PgPool,
    table: &str,
    id: Uuid,
    status_col: &str,
    msg_col: &str,
    status: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    let clipped: String = message.chars().take(500).collect();
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status_col}" = $2,
               "{msg_col}" = $3,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(status)
        .bind(&clipped)
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) async fn load_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    match kind {
        SubscriberNotificationJobKind::IncidentCreated
        | SubscriberNotificationJobKind::IncidentPostmortemPublished => {
            load_incident_event_payload(pool, kind, id, project_id).await
        }
        SubscriberNotificationJobKind::IncidentNoteCreated
        | SubscriberNotificationJobKind::IncidentNoteUpdated => {
            load_incident_note_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::IncidentStateChanged => {
            load_incident_state_change_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::EpisodeCreated => {
            load_episode_event_payload(pool, id, project_id).await
        }
        SubscriberNotificationJobKind::EpisodeNoteCreated
        | SubscriberNotificationJobKind::EpisodeNoteUpdated => {
            load_episode_note_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::EpisodeStateChanged => {
            load_episode_state_change_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated => {
            load_scheduled_maintenance_event_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated
        | SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated => {
            load_scheduled_maintenance_note_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged => {
            load_scheduled_maintenance_state_change_payload(pool, id, project_id, now).await
        }
        SubscriberNotificationJobKind::AnnouncementCreated
        | SubscriberNotificationJobKind::AnnouncementUpdated => {
            load_announcement_event_payload(pool, id, project_id, now).await
        }
    }
}

async fn load_incident_event_payload(
    pool: &PgPool,
    kind: SubscriberNotificationJobKind,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                  i."isVisibleOnStatusPage", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                  COALESCE(i."isScopedToStatusPages", FALSE) AS "isScopedToStatusPages",
                  i."statusPagesNotifiedOnCreation",
                  COALESCE(i."showPostmortemOnStatusPage", FALSE) AS "showPostmortemOnStatusPage",
                  i."postmortemNote", i."customFields",
                  s."name" AS "stateName", s."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
    if !visible || is_private {
        return Ok(None);
    }
    let postmortem_note: Option<String> = r.try_get("postmortemNote").ok().flatten();
    if kind == SubscriberNotificationJobKind::IncidentPostmortemPublished {
        let show_pm: bool = r.try_get("showPostmortemOnStatusPage").unwrap_or(false);
        if !show_pm
            || postmortem_note
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Ok(None);
        }
    }
    let monitors: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(id)
            .fetch_all(pool)
            .await?;
    let is_scoped: bool = r.try_get("isScopedToStatusPages").unwrap_or(false);
    let scoped_pages = if is_scoped {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "statusPageId" FROM "IncidentStatusPage" WHERE "incidentId" = $1"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        Some(ids)
    } else {
        None
    };
    if monitors.is_empty() && scoped_pages.as_ref().is_none_or(Vec::is_empty) {
        return Ok(None);
    }
    let incident_labels: Vec<String> = sqlx::query_scalar(
        r#"SELECT l."name"
           FROM "IncidentLabel" il
           JOIN "Label" l ON l."_id" = il."labelId" AND l."deletedAt" IS NULL
           WHERE il."incidentId" = $1
           ORDER BY l."name" ASC"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let raw_custom_fields: Option<Value> = r.try_get("customFields").ok().flatten();
    let incident_custom_fields =
        IncidentCustomFields::load(pool, project_id, raw_custom_fields.as_ref()).await?;
    let title: String = r.try_get("title").unwrap_or_default();
    // What a cloud's failure reaches is for the team alone: see `OPENSTACK_REACH_HEADING`.
    let description: String = remove_openstack_reach_from_description(
        r.try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .as_deref(),
    );
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
    let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
    let num_label: String = r
        .try_get::<Option<String>, _>("incidentNumberWithPrefix")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            r.try_get::<Option<i32>, _>("incidentNumber")
                .ok()
                .flatten()
                .map_or_else(String::new, |n| n.to_string())
        });
    let already_notified: HashSet<String> =
        if kind == SubscriberNotificationJobKind::IncidentCreated {
            r.try_get::<Option<Value>, _>("statusPagesNotifiedOnCreation")
                .ok()
                .flatten()
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
    let summary_md = if kind == SubscriberNotificationJobKind::IncidentPostmortemPublished {
        postmortem_note.clone().unwrap_or_default()
    } else {
        description.clone()
    };

    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description_markdown: description,
        summary_markdown: summary_md,
        details_path: format!("/incidents/{id}"),
        incident_number: num_label,
        severity_name: sev_name,
        severity_color: sev_color,
        state_name,
        state_color,
        note_markdown: None,
        postmortem_markdown: postmortem_note,
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels,
        incident_custom_fields,
        monitor_ids: Vec::new(),
        incident_reaches: Some(vec![IncidentReach {
            monitor_ids: monitors,
            scoped_page_ids: scoped_pages,
        }]),
        explicit_page_ids: None,
        already_notified_pages: already_notified,
        incident_id: Some(id),
        episode_id: None,
        scheduled_maintenance_id: None,
        announcement_id: None,
    }))
}

async fn load_incident_note_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT n."incidentId", n."note", n."postedAt", n."createdAt",
                  ps."name" AS "postedStateName", ps."color" AS "postedStateColor"
           FROM "IncidentPublicNote" n
           LEFT JOIN "IncidentState" ps ON ps."_id" = n."postedWithIncidentStateId" AND ps."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let inc_id: Uuid = r.try_get("incidentId")?;
    let note_md: String = r
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let posted_at: Option<DateTime<Utc>> = r
        .try_get::<Option<DateTime<Utc>>, _>("postedAt")
        .ok()
        .flatten()
        .or_else(|| {
            r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        });
    let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
    let posted_state_color: Option<String> = r.try_get("postedStateColor").ok().flatten();
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::IncidentCreated,
        inc_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.already_notified_pages.clear();
    base.summary_markdown = note_md.clone();
    base.note_markdown = Some(note_md);
    base.posted_at = posted_at;
    if let Some(ps) = posted_state {
        base.state_name = Some(ps);
        base.state_color = posted_state_color;
    }
    Ok(Some(base))
}

async fn load_incident_state_change_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT t."incidentId", s."name" AS "stateName", s."color" AS "stateColor"
           FROM "IncidentStateTimeline" t
           LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
           WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let inc_id: Uuid = r.try_get("incidentId")?;
    let st_name: Option<String> = r.try_get("stateName").ok().flatten();
    let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::IncidentCreated,
        inc_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.already_notified_pages.clear();
    base.state_name = st_name;
    base.state_color = st_color;
    Ok(Some(base))
}

async fn load_episode_event_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT e."title", e."description",
                  e."isVisibleOnStatusPage", COALESCE(e."isPrivate", FALSE) AS "isPrivate",
                  s."name" AS "stateName", s."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentEpisode" e
           LEFT JOIN "IncidentState" s ON s."_id" = e."currentIncidentStateId" AND s."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let is_private: bool = r.try_get("isPrivate").unwrap_or(false);
    if !visible || is_private {
        return Ok(None);
    }
    let members = load_episode_member_reaches(pool, id).await?;
    if !members.has_monitors {
        return Ok(None);
    }
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = remove_openstack_reach_from_description(
        r.try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .as_deref(),
    );
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let sev_name: Option<String> = r.try_get("sevName").ok().flatten();
    let sev_color: Option<String> = r.try_get("sevColor").ok().flatten();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description_markdown: description.clone(),
        summary_markdown: description,
        details_path: format!("/incidents/{id}"),
        incident_number: String::new(),
        severity_name: sev_name,
        severity_color: sev_color,
        state_name,
        state_color,
        note_markdown: None,
        postmortem_markdown: None,
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: Vec::new(),
        incident_reaches: Some(members.reaches),
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: None,
        episode_id: Some(id),
        scheduled_maintenance_id: None,
        announcement_id: None,
    }))
}

async fn load_episode_note_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "incidentEpisodeId", "note", "postedAt", "createdAt"
           FROM "IncidentEpisodePublicNote"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let ep_id: Uuid = r.try_get("incidentEpisodeId")?;
    let note_md: String = r
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let posted_at: Option<DateTime<Utc>> = r
        .try_get::<Option<DateTime<Utc>>, _>("postedAt")
        .ok()
        .flatten()
        .or_else(|| {
            r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        });
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::EpisodeCreated,
        ep_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.summary_markdown = note_md.clone();
    base.note_markdown = Some(note_md);
    base.posted_at = posted_at;
    Ok(Some(base))
}

async fn load_episode_state_change_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT t."incidentEpisodeId", s."name" AS "stateName", s."color" AS "stateColor"
           FROM "IncidentEpisodeStateTimeline" t
           LEFT JOIN "IncidentState" s ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
           WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let ep_id: Uuid = r.try_get("incidentEpisodeId")?;
    let st_name: Option<String> = r.try_get("stateName").ok().flatten();
    let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::EpisodeCreated,
        ep_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.state_name = st_name;
    base.state_color = st_color;
    Ok(Some(base))
}

async fn load_scheduled_maintenance_event_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT m."title", m."description", m."startsAt", m."endsAt",
                  m."isVisibleOnStatusPage", m."publishOnStatusPageAt",
                  s."name" AS "stateName", s."color" AS "stateColor"
           FROM "ScheduledMaintenance" m
           LEFT JOIN "ScheduledMaintenanceState" s
             ON s."_id" = m."currentScheduledMaintenanceStateId" AND s."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let visible: bool = r.try_get("isVisibleOnStatusPage").unwrap_or(false);
    let publish_at: Option<DateTime<Utc>> = r.try_get("publishOnStatusPageAt").ok().flatten();
    if !visible || publish_at.is_some_and(|dt| dt > now) {
        return Ok(None);
    }
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "ScheduledMaintenanceStatusPage"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    // A maintenance event is announced only on the status pages picked on it
    // (`getStatusPagesToSendNotification(event.statusPages)`): with none picked, on none,
    // though its monitors stand on pages.
    if pages.is_empty() {
        return Ok(None);
    }
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = r
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let starts_at: Option<DateTime<Utc>> = r.try_get("startsAt").ok().flatten();
    let ends_at: Option<DateTime<Utc>> = r.try_get("endsAt").ok().flatten();
    let state_name: Option<String> = r.try_get("stateName").ok().flatten();
    let state_color: Option<String> = r.try_get("stateColor").ok().flatten();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description_markdown: description.clone(),
        summary_markdown: description,
        details_path: format!("/scheduled-events/{id}"),
        incident_number: String::new(),
        severity_name: None,
        severity_color: None,
        state_name,
        state_color,
        note_markdown: None,
        postmortem_markdown: None,
        posted_at: None,
        starts_at,
        ends_at,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: monitors,
        incident_reaches: None,
        explicit_page_ids: Some(pages),
        already_notified_pages: HashSet::new(),
        incident_id: None,
        episode_id: None,
        scheduled_maintenance_id: Some(id),
        announcement_id: None,
    }))
}

async fn load_scheduled_maintenance_note_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT n."scheduledMaintenanceId", n."note", n."postedAt", n."createdAt",
                  ps."name" AS "postedStateName", ps."color" AS "postedStateColor"
           FROM "ScheduledMaintenancePublicNote" n
           LEFT JOIN "ScheduledMaintenanceState" ps
             ON ps."_id" = n."postedWithScheduledMaintenanceStateId" AND ps."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let ev_id: Uuid = r.try_get("scheduledMaintenanceId")?;
    let note_md: String = r
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let posted_at: Option<DateTime<Utc>> = r
        .try_get::<Option<DateTime<Utc>>, _>("postedAt")
        .ok()
        .flatten()
        .or_else(|| {
            r.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        });
    let posted_state: Option<String> = r.try_get("postedStateName").ok().flatten();
    let posted_state_color: Option<String> = r.try_get("postedStateColor").ok().flatten();
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        ev_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.summary_markdown = note_md.clone();
    base.note_markdown = Some(note_md);
    base.posted_at = posted_at;
    if let Some(ps) = posted_state {
        base.state_name = Some(ps);
        base.state_color = posted_state_color;
    }
    Ok(Some(base))
}

async fn load_scheduled_maintenance_state_change_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT t."scheduledMaintenanceId", s."name" AS "stateName", s."color" AS "stateColor"
           FROM "ScheduledMaintenanceStateTimeline" t
           LEFT JOIN "ScheduledMaintenanceState" s
             ON s."_id" = t."scheduledMaintenanceStateId" AND s."deletedAt" IS NULL
           WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let ev_id: Uuid = r.try_get("scheduledMaintenanceId")?;
    let st_name: Option<String> = r.try_get("stateName").ok().flatten();
    let st_color: Option<String> = r.try_get("stateColor").ok().flatten();
    let Some(mut base) = Box::pin(load_event_payload(
        pool,
        SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
        ev_id,
        project_id,
        now,
    ))
    .await?
    else {
        return Ok(None);
    };
    base.state_name = st_name;
    base.state_color = st_color;
    Ok(Some(base))
}

async fn load_announcement_event_payload(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<EventNotificationPayload>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "title", "description", "showAnnouncementAt"
           FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let show_at: Option<DateTime<Utc>> = r.try_get("showAnnouncementAt").ok().flatten();
    if show_at.is_some_and(|dt| dt > now) {
        return Ok(None);
    }
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "AnnouncementStatusPage"
           WHERE "announcementId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    if pages.is_empty() {
        // Announcements are always scoped strictly to the status pages picked on them.
        return Ok(None);
    }
    let monitors: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "AnnouncementMonitor"
           WHERE "announcementId" = $1"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let title: String = r.try_get("title").unwrap_or_default();
    let description: String = r
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    Ok(Some(EventNotificationPayload {
        project_id,
        title,
        description_markdown: description.clone(),
        summary_markdown: description,
        details_path: format!("/announcements/{id}"),
        incident_number: String::new(),
        severity_name: None,
        severity_color: None,
        state_name: None,
        state_color: None,
        note_markdown: None,
        postmortem_markdown: None,
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: monitors,
        incident_reaches: None,
        explicit_page_ids: Some(pages),
        already_notified_pages: HashSet::new(),
        incident_id: None,
        episode_id: None,
        scheduled_maintenance_id: None,
        announcement_id: Some(id),
    }))
}

pub(super) async fn resolve_resources_by_page(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<ResourcesByPage, sqlx::Error> {
    if monitor_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT r."statusPageId", r."_id", r."displayName"
           FROM "StatusPageResource" r
           WHERE r."projectId" = $1
             AND r."deletedAt" IS NULL
             AND (
                 r."monitorId" = ANY($2::uuid[])
                 OR r."monitorGroupId" IN (
                     SELECT mgr."monitorGroupId"
                     FROM "MonitorGroupResource" mgr
                     WHERE mgr."monitorId" = ANY($2::uuid[])
                       AND mgr."deletedAt" IS NULL
                 )
             )"#,
    )
    .bind(project_id)
    .bind(monitor_ids)
    .fetch_all(pool)
    .await?;

    let mut by_page: ResourcesByPage = HashMap::new();
    for (page_id, res_id, display_name) in rows {
        by_page.entry(page_id).or_default().push((
            res_id,
            display_name.unwrap_or_else(|| "Resource".to_string()),
        ));
    }
    Ok(by_page)
}

/// Each id once, in the order first seen.
pub(super) fn distinct_ids(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// An episode's incidents, as they decide which status pages it reaches.
#[derive(Debug, Default)]
struct EpisodeMemberReaches {
    /// Whether any of its incidents is on a monitor, private ones included:
    /// an episode on none is not sent (Node's "No monitors are attached to
    /// the incidents in this episode").
    has_monitors: bool,
    /// One reach for each of its incidents that a status page may show: a
    /// private incident reaches no page, and does not make the episode count
    /// as limited to pages either.
    reaches: Vec<IncidentReach>,
}

/// The incidents of an episode, each with its monitors and the pages it is
/// limited to (Node's `IncidentStatusPageScope.getEpisodeMemberIncidents` and
/// `getIncidentScopes`): the episode reaches the union of the pages they
/// reach, each through its own scope.
async fn load_episode_member_reaches(
    pool: &PgPool,
    episode_id: Uuid,
) -> Result<EpisodeMemberReaches, sqlx::Error> {
    let members: Vec<(Uuid, bool, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT i."_id",
                  COALESCE(i."isPrivate", FALSE),
                  i."isScopedToStatusPages"
           FROM "IncidentEpisodeMember" m
           JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           WHERE m."incidentEpisodeId" = $1 AND m."deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .fetch_all(pool)
    .await?;
    if members.is_empty() {
        return Ok(EpisodeMemberReaches::default());
    }
    let incident_ids: Vec<Uuid> = members.iter().map(|(id, _, _)| *id).collect();
    let monitor_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "monitorId" FROM "IncidentMonitor"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;
    let scope_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "incidentId", "statusPageId" FROM "IncidentStatusPage"
           WHERE "incidentId" = ANY($1::uuid[])"#,
    )
    .bind(&incident_ids)
    .fetch_all(pool)
    .await?;

    let mut monitors_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, monitor_id) in monitor_rows {
        monitors_by_incident
            .entry(incident_id)
            .or_default()
            .push(monitor_id);
    }
    let mut pages_by_incident: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (incident_id, page_id) in scope_rows {
        pages_by_incident
            .entry(incident_id)
            .or_default()
            .push(page_id);
    }

    let has_monitors = !monitors_by_incident.is_empty();
    let reaches = members
        .into_iter()
        .filter(|(_, is_private, _)| !is_private)
        .map(|(incident_id, _, is_scoped)| IncidentReach {
            monitor_ids: monitors_by_incident
                .remove(&incident_id)
                .unwrap_or_default(),
            // The flag decides, not the list: a scoped incident whose pages
            // were all deleted reaches nothing.
            scoped_page_ids: is_scoped
                .then(|| pages_by_incident.remove(&incident_id).unwrap_or_default()),
        })
        .collect();
    Ok(EpisodeMemberReaches {
        has_monitors,
        reaches,
    })
}

/// The status pages a set of incidents reaches, with the resources each page
/// lists that they affect (Node's `IncidentStatusPageScope.resolvePagesForReaches`).
/// Several incidents - an episode's members - reach the union of what each one
/// reaches, each through its own scope:
///
/// - an incident not limited to pages reaches every page that lists one of its
///   monitors (directly or through a monitor group), except a page that only
///   shows incidents limited to it (`onlyShowScopedIncidents`);
/// - an incident limited to pages reaches those of them that list one of its
///   monitors: a scope never puts it on a page that does not list them, and a
///   scope with no pages left reaches nothing.
///
/// A page whose flag cannot be read counts as showing only scoped incidents,
/// as Node's `showsOnlyScopedIncidents` fails closed.
/// Standalone advisories may reach explicit pages without monitors; episode members may not.
pub(super) async fn resolve_pages_for_reaches(
    pool: &PgPool,
    project_id: Uuid,
    reaches: &[IncidentReach],
    allow_standalone_advisories: bool,
) -> Result<ReachedStatusPages, sqlx::Error> {
    let is_scoped = reaches.iter().any(|reach| reach.scoped_page_ids.is_some());

    // Unscoped incidents are looked up together; each scoped one on its own,
    // since its resources are kept to its own pages.
    let mut batches: Vec<(ResourcesByPage, Option<&[Uuid]>)> = Vec::new();
    let unscoped_monitors = distinct_ids(
        reaches
            .iter()
            .filter(|reach| reach.scoped_page_ids.is_none())
            .flat_map(|reach| reach.monitor_ids.iter().copied()),
    );
    if !unscoped_monitors.is_empty() {
        batches.push((
            resolve_resources_by_page(pool, project_id, &unscoped_monitors).await?,
            None,
        ));
    }
    for reach in reaches {
        let Some(scope) = reach.scoped_page_ids.as_deref() else {
            continue;
        };
        let monitors = distinct_ids(reach.monitor_ids.iter().copied());
        if scope.is_empty() {
            continue;
        }
        let resources = if monitors.is_empty() {
            if !allow_standalone_advisories {
                continue;
            }
            scope.iter().map(|page| (*page, Vec::new())).collect()
        } else {
            resolve_resources_by_page(pool, project_id, &monitors).await?
        };
        batches.push((resources, Some(scope)));
    }

    let candidate_page_ids = distinct_ids(
        batches
            .iter()
            .flat_map(|(by_page, _)| by_page.keys().copied()),
    );
    if candidate_page_ids.is_empty() {
        return Ok(ReachedStatusPages {
            resources_by_page: HashMap::new(),
            is_scoped,
        });
    }
    let pages_showing_unscoped: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "StatusPage"
           WHERE "_id" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "onlyShowScopedIncidents" = FALSE"#,
    )
    .bind(&candidate_page_ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let mut resources_by_page: ResourcesByPage = HashMap::new();
    for (by_page, scope) in batches {
        for (page_id, resources) in by_page {
            let is_in_scope = match scope {
                None => pages_showing_unscoped.contains(&page_id),
                Some(scope) => scope.contains(&page_id),
            };
            if !is_in_scope {
                continue;
            }
            let reached = resources_by_page.entry(page_id).or_default();
            for (resource_id, name) in resources {
                if !reached.iter().any(|(id, _)| *id == resource_id) {
                    reached.push((resource_id, name));
                }
            }
        }
    }
    Ok(ReachedStatusPages {
        resources_by_page,
        is_scoped,
    })
}

pub(super) async fn load_eligible_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    candidate_ids: &[Uuid],
    visibility_col: &str,
) -> Result<Vec<LoadedStatusPage>, sqlx::Error> {
    let eligibility = format!(
        r#"AND COALESCE("sendSubscriberNotifications", TRUE) = TRUE
             AND COALESCE("{visibility_col}", TRUE) = TRUE"#
    );
    load_status_pages(pool, base_url, project_id, candidate_ids, &eligibility).await
}

/// The pages among `candidate_ids` that send anything at all (Node's
/// `getStatusPagesToSendNotification`): `project_id`'s, of a project that is not blocked, neither
/// archived nor deleted - those of them that also meet `eligibility`, a condition on the page's
/// own columns.
pub(super) async fn load_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    candidate_ids: &[Uuid],
    eligibility: &str,
) -> Result<Vec<LoadedStatusPage>, sqlx::Error> {
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }
    // Check blocked project first.
    let project_blocked: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false);
    if project_blocked {
        return Ok(Vec::new());
    }

    let sql = format!(
        r#"SELECT "_id", "projectId", "name", "pageTitle",
                  COALESCE("isPublicStatusPage", TRUE) AS "isPublicStatusPage",
                  "logoFileId", "smtpConfigId", "callSmsConfigId",
                  COALESCE("sendSubscriberNotifications", TRUE) AS "sendSubscriberNotifications",
                  COALESCE("allowSubscribersToChooseResources", FALSE) AS "allowChooseResources",
                  COALESCE("allowSubscribersToChooseEventTypes", FALSE) AS "allowChooseEvents",
                  COALESCE("allowSubscribersToChooseIncidentCategories", FALSE) AS "allowChooseCategories",
                  COALESCE("limitSubscribersToPrivateUsers", FALSE) AS "limitPrivate",
                  "allowedSubscriberEmailDomains",
                  "subscriberTimezones",
                  COALESCE("onlyShowScopedIncidents", FALSE) AS "onlyShowScopedIncidents",
                  COALESCE("defaultLanguage", 'en') AS "defaultLanguage",
                  COALESCE("enableCustomSubscriberEmailNotificationFooterText", FALSE) AS "customFooterOn",
                  "subscriberEmailNotificationFooterText"
           FROM "StatusPage"
           WHERE "_id" = ANY($1::uuid[])
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
             {eligibility}
           ORDER BY "name" ASC, "_id" ASC"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(candidate_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await?;

    let mut pages = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(page_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let page_title: Option<String> = row.try_get("pageTitle").ok().flatten();
        let raw_name: String = row
            .try_get("name")
            .unwrap_or_else(|_| "Status Page".to_string());
        let name = page_title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(raw_name);
        let is_public: bool = row.try_get("isPublicStatusPage").unwrap_or(true);
        let logo_file_id: Option<Uuid> = row.try_get("logoFileId").ok().flatten();
        let smtp_config_id: Option<Uuid> = row.try_get("smtpConfigId").ok().flatten();
        let call_sms_config_id: Option<Uuid> = row.try_get("callSmsConfigId").ok().flatten();
        let custom_footer_on: bool = row.try_get("customFooterOn").unwrap_or(false);
        let custom_footer_txt: Option<String> = row
            .try_get("subscriberEmailNotificationFooterText")
            .ok()
            .flatten();
        let footer_text = if custom_footer_on {
            custom_footer_txt
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    "You are receiving this email because you subscribed to status updates."
                        .to_string()
                })
        } else {
            "You are receiving this email because you subscribed to status updates.".to_string()
        };
        let url = resolve_status_page_url(pool, base_url, page_id).await;
        let logo_url = if logo_file_id.is_some() {
            format!(
                "{}/status-page-api/logo/{page_id}",
                base_url.trim_end_matches('/')
            )
        } else {
            String::new()
        };
        let allowed_raw: Option<String> =
            row.try_get("allowedSubscriberEmailDomains").ok().flatten();
        let tz_raw: Option<Value> = row.try_get("subscriberTimezones").ok().flatten();

        pages.push(LoadedStatusPage {
            id: page_id,
            project_id,
            name,
            is_public,
            url,
            logo_url,
            footer_text,
            default_language: row
                .try_get::<String, _>("defaultLanguage")
                .unwrap_or_else(|_| "en".to_string()),
            smtp_config_id,
            call_sms_config_id,
            send_subscriber_notifications: row
                .try_get("sendSubscriberNotifications")
                .unwrap_or(true),
            allow_choose_resources: row.try_get("allowChooseResources").unwrap_or(false),
            allow_choose_event_types: row.try_get("allowChooseEvents").unwrap_or(false),
            allow_choose_categories: row.try_get("allowChooseCategories").unwrap_or(false),
            limit_to_private_users: row.try_get("limitPrivate").unwrap_or(false),
            allowed_email_domains: parse_allowed_domains(allowed_raw.as_deref()),
            subscriber_timezones: parse_subscriber_timezones(tz_raw.as_ref()),
            only_show_scoped_incidents: row.try_get("onlyShowScopedIncidents").unwrap_or(false),
        });
    }
    Ok(pages)
}

pub(super) async fn resolve_status_page_url(
    pool: &PgPool,
    base_url: &str,
    page_id: Uuid,
) -> String {
    let domain_row: Option<(String, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "fullDomain",
                  COALESCE("isSslProvisioned", FALSE),
                  COALESCE("isCustomCertificate", FALSE),
                  COALESCE("isCnameVerified", FALSE)
           FROM "StatusPageDomain"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
             AND (COALESCE("isSslProvisioned", FALSE) = TRUE
                  OR COALESCE("isCustomCertificate", FALSE) = TRUE
                  OR COALESCE("isCnameVerified", FALSE) = TRUE)
           ORDER BY (COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)) DESC,
                    "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some((full_domain, ssl, custom_cert, _)) = domain_row {
        let trimmed = full_domain.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            let scheme = if ssl || custom_cert || base_url.starts_with("https://") {
                "https"
            } else {
                "http"
            };
            return format!("{scheme}://{trimmed}");
        }
    }
    format!("{}/status-page/{page_id}", base_url.trim_end_matches('/'))
}
