//! What a public note posted now on an incident or an episode does (`PublicNoteReachBuilder`):
//! whether it tells a status page's subscribers, or why it tells nobody. It is worked out from
//! what the note's own job reads, so the composer says beforehand what the job will do.

use super::event_payload::{load_episode_member_reaches, load_event_payload};
use super::pages::{database, pages_of_incidents};
use super::SubscriberNotificationJobKind;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

/// Why a public note posted now tells nobody (`PublicNoteNothingSentReason`). With
/// `NotificationsOff` status pages show it all the same; with the others none does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PublicNoteNothingSentReason {
    NoMonitors,
    HiddenFromStatusPages,
    NoStatusPages,
    NotificationsOff,
}

/// What a public note is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicNoteOn {
    Incident(Uuid),
    IncidentEpisode(Uuid),
}

impl PublicNoteOn {
    async fn has_monitors(self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        match self {
            Self::Incident(id) => {
                sqlx::query_scalar(
                    r#"SELECT EXISTS (SELECT 1 FROM "IncidentMonitor" WHERE "incidentId" = $1)"#,
                )
                .bind(id)
                .fetch_one(pool)
                .await
            }
            Self::IncidentEpisode(id) => {
                Ok(load_episode_member_reaches(pool, id).await?.has_monitors)
            }
        }
    }
}

/// Why a public note posted at `now` on a record of the project tells nobody, or `None` when it
/// tells a status page's subscribers.
///
/// # Errors
///
/// When what decides it cannot be read.
pub async fn why_a_public_note_tells_nobody(
    pool: &PgPool,
    project_id: Uuid,
    record: PublicNoteOn,
    now: DateTime<Utc>,
) -> Result<Option<PublicNoteNothingSentReason>, DbError> {
    // A note's job reads the note's record as the job of the record itself does.
    let (kind, id) = match record {
        PublicNoteOn::Incident(id) => (SubscriberNotificationJobKind::IncidentCreated, id),
        PublicNoteOn::IncidentEpisode(id) => (SubscriberNotificationJobKind::EpisodeCreated, id),
    };
    let payload = load_event_payload(pool, kind, id, project_id, now).await;
    let Some(payload) = payload.map_err(database)? else {
        let has_monitors = record.has_monitors(pool).await.map_err(database)?;
        return Ok(Some(if has_monitors {
            PublicNoteNothingSentReason::HiddenFromStatusPages
        } else {
            PublicNoteNothingSentReason::NoMonitors
        }));
    };

    let reaches = payload.incident_reaches.unwrap_or_default();
    let shown_by = kind.meta().visibility_col;
    // The addresses of the pages are of no interest here.
    let reached = pages_of_incidents(pool, "", project_id, &reaches, shown_by).await?;
    let mut showing = reached
        .pages
        .iter()
        .map(|(page, _)| page)
        .filter(|page| page.shows_event)
        .peekable();
    Ok(if showing.peek().is_none() {
        Some(PublicNoteNothingSentReason::NoStatusPages)
    } else if showing.any(|page| page.send_subscriber_notifications) {
        None
    } else {
        Some(PublicNoteNothingSentReason::NotificationsOff)
    })
}
