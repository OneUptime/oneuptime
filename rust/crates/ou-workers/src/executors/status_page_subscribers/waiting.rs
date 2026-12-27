//! Which notifications wait to be sent, and which of them has its turn next.
//!
//! A subscriber hears about one incident, episode, maintenance event or announcement in the order
//! in which it happened (#20880): a notification waits while an older one about the same record is
//! on its way. Those about other records go out beside it.

use super::sending::{asks_for_everybody, Notification, Place, Progress};
use super::{JobMetadata, SubscriberNotificationJobKind as Kind};
use ou_notifications::subscriber_messages::is_over_condition;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::Row;

/// A notification that waits for its turn.
pub(super) struct Waiting {
    pub(super) of: Notification,
    pub(super) version: i32,
    /// It waits to be sent, for the first time or by Retry. Else it is under way.
    pub(super) is_queued: bool,
    /// How it stands with the notification this one tells an update of.
    pub(super) original: Option<String>,
    /// How far it has come.
    pub(super) progress: Progress,
    /// It is to be sent to everybody again.
    pub(super) starts_over: bool,
}

/// What a run finds when it looks for a notification to send.
pub(super) enum Found {
    Next(Box<Waiting>),
    /// All that wait do so for older ones about the same records.
    WaitForOlder,
    Nothing,
}

impl Waiting {
    /// What [`waiting_query`] read.
    pub(super) fn of_row(meta: JobMetadata, row: &PgRow) -> Result<Self, sqlx::Error> {
        let status: String = row.try_get("status")?;
        let is_queued = status == "Pending";
        let progress: Option<Json<Progress>> = row.try_get("progress")?;
        let progress = progress.map(|Json(progress)| progress).unwrap_or_default();
        let message: Option<String> = row.try_get("message")?;
        // An incident names the pages that were told. Emptied, it asks for all of them again.
        let has_no_told_page: Option<bool> = row.try_get("hasNoToldPage")?;
        let is_emptied = has_no_told_page == Some(true) && progress.values().any(Place::is_told);
        let starts_over = is_queued && (is_emptied || asks_for_everybody(message.as_deref()));
        Ok(Self {
            of: Notification {
                meta,
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
            },
            version: row.try_get("version")?,
            is_queued,
            original: row.try_get("originalStatus")?,
            progress: if starts_over {
                Progress::default()
            } else {
                progress
            },
            starts_over,
        })
    }
}

/// Reads the notification of `kind` that has waited longest: one that is queued, or one that is
/// under way and that no turn has. One that waits for an older one is read only when there is no
/// other, and says so. Not those of the records `$3`, nor any of the projects `$4`.
pub(super) fn waiting_query(kind: Kind) -> String {
    let meta = kind.meta();
    let original = meta
        .create_status_col_for_update
        .map_or("NULL::text".to_owned(), |column| {
            format!(r#"it."{column}""#)
        });
    let has_no_told_page = if kind == Kind::IncidentCreated {
        r#"it."statusPagesNotifiedOnCreation" = '[]'::jsonb"#
    } else {
        "NULL::boolean"
    };
    format!(
        r#"SELECT it."_id", it."projectId", it."version", it."{status}" AS "status",
                  it."{message}" AS "message", {original} AS "originalStatus",
                  {has_no_told_page} AS "hasNoToldPage", kept."progress",
                  {waits_for_older} AS "waitsForOlder"
           FROM "{table}" it
           LEFT JOIN public."ou_subscriber_sendings" kept
             ON kept."record_table" = $1 AND kept."status_column" = $2
            AND kept."record_id" = it."_id"
           WHERE {is_on_its_way}
             AND (it."{status}" = 'Pending'
                  OR (kept."id" IS NOT NULL AND kept."ended_at" IS NULL))
             AND (kept."id" IS NULL OR kept."free_at" <= now())
             AND NOT (it."_id" = ANY($3::uuid[]))
             AND NOT (it."projectId" = ANY($4::uuid[]))
           ORDER BY "waitsForOlder", COALESCE(kept."free_at", it."createdAt"), it."_id"
           LIMIT 1"#,
        table = meta.table,
        status = meta.status_col,
        message = meta.msg_col,
        waits_for_older = waits_for_older(kind),
        is_on_its_way = is_on_its_way(kind, "it", "$5"),
    )
}

/// Whether the notification of `kind` of the row `row` is queued or under way. Not one that is due
/// after `now`, nor one that is turned off or of a note that is no more than a draft.
fn is_on_its_way(kind: Kind, row: &str, now: &str) -> String {
    let meta = kind.meta();
    let status = meta.status_col;
    let is_wanted = meta
        .should_notify_col
        .map(|column| format!(r#"AND COALESCE({row}."{column}", FALSE)"#))
        .unwrap_or_default();
    let is_published = if meta.requires_published {
        format!(r#"AND {row}."isPublished""#)
    } else {
        String::new()
    };
    let is_due = is_due(kind, row, now).unwrap_or_default();
    format!(
        r#"{row}."deletedAt" IS NULL
             AND ({row}."{status}" = 'InProgress' OR ({row}."{status}" = 'Pending' {is_wanted}))
             {is_published} {is_due}"#
    )
}

/// Whether an older notification about the same record as `it`, of whichever kind, is on its way.
fn waits_for_older(kind: Kind) -> String {
    if kind.is_of_new_record() {
        return "FALSE".to_owned();
    }
    let meta = kind.meta();
    let record = kind.record_column();
    let place = place_in_order(kind, "it");
    let older = Kind::ALL
        .into_iter()
        .filter(|other| other.subject() == kind.subject())
        .map(|other| {
            let its = other.meta();
            // An update of what nobody was told yet is not sent: it does not wait for that.
            let but_its_original = if meta.create_status_col_for_update == Some(its.status_col) {
                format!(
                    r#"AND NOT (older."_id" = it."_id" AND it."{}" = 'Pending'
                                AND older."{}" = 'Pending')"#,
                    meta.status_col, its.status_col,
                )
            } else {
                String::new()
            };
            format!(
                r#"EXISTS (SELECT 1 FROM "{table}" older
                     WHERE older."{its_record}" = it."{record}" AND {is_on_its_way}
                       AND {its_place} < {place} {but_its_original})"#,
                table = its.table,
                its_record = other.record_column(),
                is_on_its_way = is_on_its_way(other, "older", "now()"),
                its_place = place_in_order(other, "older"),
            )
        });
    let older: Vec<String> = older.collect();
    format!("({})", older.join(" OR "))
}

/// Whether the notification of `kind` that there is the record `row` has to say that it is over,
/// as its state, the row `state`, does. Not while another one is on its way that tells of a state:
/// what follows would read as if the record were open again.
pub(super) fn says_it_is_over(kind: Kind, row: &str, state: &str) -> String {
    if !matches!(kind, Kind::IncidentCreated | Kind::EpisodeCreated) {
        return "FALSE".to_owned();
    }
    let of_a_state = Kind::ALL.into_iter().filter_map(|other| {
        let column = other.state_column()?;
        (other.subject() == kind.subject()).then(|| {
            format!(
                r#"AND NOT EXISTS (SELECT 1 FROM "{table}" later
                     WHERE later."{record}" = {row}."_id" AND later."{column}" IS NOT NULL
                       AND {is_on_its_way})"#,
                table = other.meta().table,
                record = other.record_column(),
                is_on_its_way = is_on_its_way(other, "later", "now()"),
            )
        })
    });
    let none_is_on_its_way: String = of_a_state.collect();
    format!("({} {none_is_on_its_way})", is_over_condition(state))
}

/// The place of a notification among those about its record: that of the new record is the first,
/// then the one that is under way, then the others in the order in which what they tell happened.
fn place_in_order(kind: Kind, row: &str) -> String {
    let happened_at = match kind {
        Kind::IncidentCreated
        | Kind::EpisodeCreated
        | Kind::ScheduledMaintenanceCreated
        | Kind::AnnouncementCreated => {
            return format!(r#"ROW(0, '-infinity'::timestamptz, 0, {row}."_id")"#);
        }
        Kind::IncidentStateChanged
        | Kind::EpisodeStateChanged
        | Kind::ScheduledMaintenanceStateChanged => {
            format!(r#"COALESCE({row}."startsAt", {row}."createdAt")"#)
        }
        Kind::IncidentNoteCreated
        | Kind::EpisodeNoteCreated
        | Kind::ScheduledMaintenanceNoteCreated => {
            format!(r#"COALESCE({row}."postedAt", {row}."createdAt")"#)
        }
        // What was edited is told as it stands now.
        Kind::IncidentNoteUpdated
        | Kind::EpisodeNoteUpdated
        | Kind::ScheduledMaintenanceNoteUpdated
        | Kind::AnnouncementUpdated => format!(r#"{row}."updatedAt""#),
        // Written about what is over: it comes last when nobody said when it was posted.
        Kind::IncidentPostmortemPublished => {
            format!(r#"COALESCE({row}."postmortemPostedAt", 'infinity'::timestamptz)"#)
        }
    };
    let status = kind.meta().status_col;
    // Of two that happened at the same time, always the same one goes first.
    let of_its_kind = Kind::ALL
        .iter()
        .position(|other| *other == kind)
        .unwrap_or(0);
    format!(
        r#"ROW(CASE {row}."{status}" WHEN 'InProgress' THEN 1 ELSE 2 END, {happened_at},
                 {of_its_kind}, {row}."_id")"#
    )
}

/// The condition that the time of the row `row` of `kind` has come at `now`: an announcement waits
/// until it is shown, a maintenance event until its status pages show it. No other row waits for
/// a time.
pub(super) fn is_due(kind: Kind, row: &str, now: &str) -> Option<String> {
    let column = match kind {
        Kind::AnnouncementCreated => "showAnnouncementAt",
        Kind::ScheduledMaintenanceCreated => "publishOnStatusPageAt",
        _ => return None,
    };
    Some(format!(
        r#"AND ({row}."{column}" IS NULL OR {row}."{column}" <= {now})"#
    ))
}
