//! Which status pages were told that an incident was created, and those that are added to it while
//! the others are told.

use super::event_payload::load_event_payload;
use super::pages::{pages_of_incidents, passed_over, PreparedSend};
use super::{EventNotificationPayload, SubscriberNotificationJobKind};
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// What stands on the notification until the added pages are told.
const ADDED_WHILE_SENDING_MESSAGE: &str = "Status pages were added to this incident while its subscribers were being sent the notification that it was created. The added pages will be sent it next.";

/// Writes the pages that were told in full, beside what each of them left when it was told: one
/// that is missing would be told again. An empty record says that nobody was told; an incident
/// without any counts as one of a release that kept none, whose added pages are sent nothing.
pub(super) async fn record_told_pages(pool: &PgPool, incident_id: Uuid, told_pages: &[String]) {
    let recorded = sqlx::query(
        r#"UPDATE "Incident" SET "statusPagesNotifiedOnCreation" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(json!(told_pages))
    .execute(pool)
    .await;
    if let Err(error) = recorded {
        tracing::error!(
            %incident_id,
            %error,
            "Which status pages were told of an incident could not be recorded"
        );
    }
}

/// Queues the notification of a new incident once more when a page that tells its subscribers of
/// it was added while this run sent it (`requeueForStatusPagesAddedWhileSending`). The next run
/// tells that page: the others are on the record of those that were told.
///
/// To be called when the notification has ended as `status`. Who adds a page after that finds it
/// so, and queues it himself.
pub(super) async fn queue_again_for_added_pages(
    deps: &ExecutorDeps,
    payload: &EventNotificationPayload,
    sent: &PreparedSend,
    status: &str,
) {
    let Some(incident_id) = payload.incident_id else {
        return;
    };
    let queued = match has_added_page(deps, payload.project_id, incident_id, sent).await {
        Ok(false) => return,
        Ok(true) => sqlx::query(
            r#"UPDATE "Incident"
               SET "subscriberNotificationStatusOnIncidentCreated" = 'Pending',
                   "subscriberNotificationStatusMessage" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "subscriberNotificationStatusOnIncidentCreated" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(status)
        .bind(ADDED_WHILE_SENDING_MESSAGE)
        .execute(&deps.pool)
        .await
        .map_err(failed),
        Err(error) => Err(error),
    };
    match queued {
        Ok(queued) if queued.rows_affected() == 0 => {}
        Ok(_) => {
            let columns = [
                "subscriberNotificationStatusOnIncidentCreated",
                "subscriberNotificationStatusMessage",
            ];
            deps.service
                .announce_update("Incident", &[incident_id], &columns)
                .await;
        }
        Err(error) => tracing::error!(
            %incident_id,
            %error,
            "Status pages that were added to an incident while its subscribers were told of it may not be told"
        ),
    }
}

/// Whether the incident is now on a page that would tell its subscribers of it, and that was not
/// among those of `sent`.
async fn has_added_page(
    deps: &ExecutorDeps,
    project_id: Uuid,
    incident_id: Uuid,
    sent: &PreparedSend,
) -> Result<bool, HandlerError> {
    let kind = SubscriberNotificationJobKind::IncidentCreated;
    let pool = &deps.pool;
    let current = load_event_payload(pool, kind, incident_id, project_id, Utc::now()).await;
    // Hidden or made private in the meantime: no page shows it.
    let Some(current) = current.map_err(failed)? else {
        return Ok(false);
    };
    let reaches = current.incident_reaches.as_deref().unwrap_or_default();
    let shown_by = kind.meta().visibility_col;
    let base_url = deps.public_base_url();
    let reached = pages_of_incidents(pool, &base_url, project_id, reaches, shown_by).await;
    Ok(reached.map_err(failed)?.pages.iter().any(|(page, _)| {
        let was_read = sent.pages.iter().any(|known| known.page.id == page.id);
        !was_read && passed_over(kind, &current, page).is_none()
    }))
}
