//! Why a notification that waits is not sent to the subscribers, and how it is skipped.

use super::event_payload::load_episode_member_reaches;
use super::{JobMetadata, SubscriberNotificationJobKind as Kind};
use chrono::{DateTime, Utc};
use ou_db_pg::announce_update;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_model_hooks::record_follow_up::are_privacy_rules_unread;
use ou_model_hooks::resource_defaults::{
    INCIDENT_HIDDEN_FROM_STATUS_PAGES_MESSAGE, POSTMORTEM_HIDDEN_INCIDENT_MESSAGE,
    POSTMORTEM_NOT_SHOWN_MESSAGE, POSTMORTEM_NO_NOTE_MESSAGE,
};
use sqlx::PgPool;
use uuid::Uuid;

const NO_MONITORS_ON_INCIDENT: &str =
    "No monitors are attached to this incident. Skipping notifications to subscribers.";

/// Whether the row `id` of a state timeline has the state its record begins in: the message about
/// the new record is the one about that state.
pub(super) async fn is_in_first_state(
    pool: &PgPool,
    kind: Kind,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let first_state = match kind {
        Kind::IncidentStateChanged => {
            r#"SELECT s."isCreatedState" FROM "IncidentStateTimeline" t
               JOIN "IncidentState" s ON s."_id" = t."incidentStateId"
               WHERE t."_id" = $1"#
        }
        Kind::EpisodeStateChanged => {
            r#"SELECT s."isCreatedState" FROM "IncidentEpisodeStateTimeline" t
               JOIN "IncidentState" s ON s."_id" = t."incidentStateId"
               WHERE t."_id" = $1"#
        }
        Kind::ScheduledMaintenanceStateChanged => {
            r#"SELECT s."isScheduledState" FROM "ScheduledMaintenanceStateTimeline" t
               JOIN "ScheduledMaintenanceState" s ON s."_id" = t."scheduledMaintenanceStateId"
               WHERE t."_id" = $1"#
        }
        _ => return Ok(false),
    };
    let is_first: Option<Option<bool>> = sqlx::query_scalar(first_state)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(is_first.flatten().unwrap_or(false))
}

/// Why nothing is sent about a record that has nothing to send now. `None` when its time has not
/// come yet: it stays pending.
pub(super) async fn reason_to_skip(
    pool: &PgPool,
    kind: Kind,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<&'static str>, sqlx::Error> {
    let is_first_state = is_in_first_state(pool, kind, id).await?;
    let reason = match kind {
        Kind::IncidentCreated => return about_incident(pool, Some(id), true).await,
        Kind::IncidentPostmortemPublished => about_postmortem(pool, id).await?,
        Kind::IncidentStateChanged if is_first_state => {
            "Notification already sent when the incident was created. So, incident state change notification is skipped."
        }
        Kind::IncidentNoteCreated | Kind::IncidentNoteUpdated | Kind::IncidentStateChanged => {
            let incident = record_of(pool, kind, "incidentId", id).await?;
            return about_incident(pool, incident, false).await;
        }
        Kind::EpisodeCreated => return about_episode(pool, Some(id)).await,
        Kind::EpisodeStateChanged if is_first_state => {
            "Notification already sent when the episode was created. So, episode state change notification is skipped."
        }
        Kind::EpisodeNoteCreated | Kind::EpisodeNoteUpdated | Kind::EpisodeStateChanged => {
            let episode = record_of(pool, kind, "incidentEpisodeId", id).await?;
            return about_episode(pool, episode).await;
        }
        Kind::ScheduledMaintenanceCreated => return about_event(pool, Some(id), now).await,
        Kind::ScheduledMaintenanceStateChanged if is_first_state => {
            "Notification already sent when the scheduled maintenance was created. So, maintenance event state change notification is skipped."
        }
        Kind::ScheduledMaintenanceNoteCreated
        | Kind::ScheduledMaintenanceNoteUpdated
        | Kind::ScheduledMaintenanceStateChanged => {
            let event = record_of(pool, kind, "scheduledMaintenanceId", id).await?;
            // Its subscribers hear of the event once it is published, and find the rest there.
            about_event(pool, event, now).await?.unwrap_or(
                "Notifications skipped as scheduled maintenance is not published on status pages yet.",
            )
        }
        Kind::AnnouncementCreated => return about_announcement(pool, kind, id, now).await,
        // Its subscribers read of it as it is then, once it is shown.
        Kind::AnnouncementUpdated => about_announcement(pool, kind, id, now).await?.unwrap_or(
            "This announcement is not shown on status pages yet, so subscribers were not notified about this update.",
        ),
    };
    Ok(Some(reason))
}

/// The record that the note or the state `id` is about. `None` when either is gone.
async fn record_of(
    pool: &PgPool,
    kind: Kind,
    column: &str,
    id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let table = kind.meta().table;
    let sql = format!(r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#);
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Whether a new record is private only until its project's privacy rules can be read.
async fn waits_for_privacy_rules(
    pool: &PgPool,
    kind: WorkspaceEventType,
    id: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    match id {
        Some(id) => {
            are_privacy_rules_unread(pool, &WorkspaceRecord::new("", kind, id.to_string())).await
        }
        None => Ok(false),
    }
}

/// `None` while the incident waits for its privacy rules. `is_new`: the message is the one that
/// tells of the incident, not one about its note or state.
async fn about_incident(
    pool: &PgPool,
    id: Option<Uuid>,
    is_new: bool,
) -> Result<Option<&'static str>, sqlx::Error> {
    if waits_for_privacy_rules(pool, WorkspaceEventType::Incident, id).await? {
        return Ok(None);
    }
    let has_monitors: Option<bool> = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = i."_id")
           FROM "Incident" i WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(Some(match (has_monitors, is_new) {
        (None, _) => "Related incident not found. Skipping notifications.",
        (Some(false), true) => NO_MONITORS_ON_INCIDENT,
        (Some(false), false) => {
            "No monitors are attached to the related incident. Skipping notifications."
        }
        (Some(true), true) => INCIDENT_HIDDEN_FROM_STATUS_PAGES_MESSAGE,
        (Some(true), false) => "Incident is not visible on status page. Skipping notifications.",
    }))
}

/// `None` while the episode waits for its privacy rules.
async fn about_episode(
    pool: &PgPool,
    id: Option<Uuid>,
) -> Result<Option<&'static str>, sqlx::Error> {
    if waits_for_privacy_rules(pool, WorkspaceEventType::IncidentEpisode, id).await? {
        return Ok(None);
    }
    let episode: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(episode) = episode else {
        return Ok(Some("Related episode not found. Skipping notifications."));
    };
    let members = load_episode_member_reaches(pool, episode).await?;
    Ok(Some(if members.has_monitors {
        "Episode is not visible on status page. Skipping notifications."
    } else {
        "No monitors are attached to the incidents in this episode. Skipping notifications."
    }))
}

/// Whether an event is shown on its status pages, and from when.
type EventOnPages = (Option<bool>, Option<DateTime<Utc>>);

async fn event_on_pages(
    pool: &PgPool,
    id: Option<Uuid>,
) -> Result<Option<EventOnPages>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "isVisibleOnStatusPage", "publishOnStatusPageAt" FROM "ScheduledMaintenance"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Why nobody is reminded of the event `id`, about which there is nothing to send now.
pub(super) async fn reason_not_to_remind(
    pool: &PgPool,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<&'static str, sqlx::Error> {
    Ok(match event_on_pages(pool, Some(id)).await? {
        Some((Some(true), Some(publish_at))) if publish_at > now => {
            "This scheduled maintenance is not published on its status pages yet, so their subscribers were not reminded."
        }
        Some((Some(true), _)) => {
            "This scheduled maintenance is on no status page, so no subscribers were reminded."
        }
        _ => {
            "This scheduled maintenance is hidden from its status pages, so their subscribers were not reminded."
        }
    })
}

/// `None` when the event is not published on its status pages yet.
async fn about_event(
    pool: &PgPool,
    id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Option<&'static str>, sqlx::Error> {
    Ok(match event_on_pages(pool, id).await? {
        None => Some("Related scheduled maintenance not found. Skipping notifications."),
        Some((Some(true), Some(publish_at))) if publish_at > now => None,
        Some((Some(true), _)) => Some(
            "No status pages are configured for this scheduled maintenance. Skipping notifications.",
        ),
        Some(_) => {
            Some("Notifications skipped as scheduled maintenance is not visible on status page.")
        }
    })
}

/// Whether the notification `kind` of an announcement that ends at `ends_at` comes too late. An
/// update never does: an announcement that has ended is still read at its own link.
pub(super) fn is_over(kind: Kind, ends_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    kind == Kind::AnnouncementCreated && ends_at.is_some_and(|at| at <= now)
}

/// When an announcement begins to be shown, and when it ends.
type ShownBetween = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// `None` when the announcement is not shown yet.
async fn about_announcement(
    pool: &PgPool,
    kind: Kind,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<&'static str>, sqlx::Error> {
    let times: Option<ShownBetween> = sqlx::query_as(
        r#"SELECT "showAnnouncementAt", "endAnnouncementAt" FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let (show_at, ends_at) = times.unwrap_or_default();
    if show_at.is_some_and(|at| at > now) {
        return Ok(None);
    }
    Ok(Some(if is_over(kind, ends_at, now) {
        "This announcement has already ended, so its subscribers were not notified."
    } else {
        "No status pages attached to this announcement. Skipping notifications."
    }))
}

/// Why the postmortem of an incident is not sent (Node's `IncidentPostmortemPublication`). Only
/// one that waits for its incident is sent later: by the update that shows the incident, which
/// knows it by these words.
async fn about_postmortem(pool: &PgPool, id: Uuid) -> Result<&'static str, sqlx::Error> {
    let incident: Option<(Option<bool>, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT i."showPostmortemOnStatusPage", i."postmortemNote",
                  EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = i."_id")
           FROM "Incident" i WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((Some(true), note, has_monitors)) = incident else {
        return Ok(POSTMORTEM_NOT_SHOWN_MESSAGE);
    };
    Ok(if note.is_none_or(|note| note.trim().is_empty()) {
        POSTMORTEM_NO_NOTE_MESSAGE
    } else if has_monitors {
        POSTMORTEM_HIDDEN_INCIDENT_MESSAGE
    } else {
        NO_MONITORS_ON_INCIDENT
    })
}

/// Skips the notification of the row that was read at `version`. One that was changed since stays
/// pending, to be read again. Whether it was skipped.
pub(super) async fn skip_pending_row(
    pool: &PgPool,
    meta: JobMetadata,
    id: Uuid,
    version: i32,
    reason: &str,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{status}" = 'Skipped', "{message}" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "version" = $2
             AND "{status}" = 'Pending'
             AND "deletedAt" IS NULL"#,
        table = meta.table,
        status = meta.status_col,
        message = meta.msg_col,
    );
    let skipped = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(version)
        .bind(reason)
        .execute(pool)
        .await?;
    if skipped.rows_affected() == 0 {
        return Ok(false);
    }
    announce_update(meta.table, &[id], &[meta.status_col, meta.msg_col]).await;
    Ok(true)
}
