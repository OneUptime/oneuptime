//! What the owner notifications of a record's events say, in Node's words: each job's subject,
//! email template and variables, SMS, call, push and WhatsApp, and its feed item
//! (`IncidentOwners/SendCreatedResourceNotification` and the jobs beside it, at `9d77202ce4e`).
//! [`super::owner_events`] tells them.
//!
//! What somebody given a role on an incident is told is here too
//! (`IncidentMembers/SendMemberAddedNotification`).
//!
//! An email has a preheader only where Node's job gave it one: a created incident, a created
//! alert, an alert's state change and a monitor's status change.

mod episodes;
mod incidents_and_alerts;
mod maintenance_monitors_pages;
#[cfg(test)]
mod tests;

pub(crate) use episodes::*;
use incidents_and_alerts::*;
pub(crate) use maintenance_monitors_pages::*;

use crate::executors::owner_added::{put, put_colors, text};
use crate::executors::owner_events::{FeedOf, Naming, Notice, Says, Sentence, Words};
use crate::executors::owner_notifications::{
    build_whatsapp_payload, format_open_duration, render_safe_markdown,
};
use crate::executors::support::ExecutorDeps;
use crate::owner_dispatch::OwnerNotificationKind;
use crate::owner_words::{sms, OwnerPush};
use crate::user_notifications::NotificationAbout;
use chrono::{DateTime, Utc};
use ou_markdown::convert_to_plain_text;
use ou_model_hooks::feed::FeedTable;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// How many of a batch's members an email lists, at most (`MAX_INCIDENTS_IN_EMAIL`,
/// `MAX_ALERTS_IN_EMAIL`).
pub(super) const MEMBERS_IN_EMAIL_AT_MOST: usize = 25;

/// How far back an alert's condition is counted for the flapping warning, in hours.
pub(super) const FLAP_WINDOW_HOURS: i64 = 2;

/// How long a preheader Node wrote inline is, at most (`.slice(0, 160)`).
pub(super) const INLINE_PREHEADER_LENGTH: usize = 160;

/// What a notification says, and its feed item when it writes one.
#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    /// What each owner is told.
    pub says: Says,
    /// Its feed item; none for the monitor, status page and incident role notifications, as in
    /// Node.
    pub feed: Option<FeedOf>,
}

impl Prepared {
    pub(super) fn same(words: Words, feed: Option<FeedOf>) -> Option<Self> {
        Some(Self {
            says: Says::Same(Box::new(words)),
            feed,
        })
    }
}

/// Reads what `notice` tells of and words it as Node's job did; none when its record or the
/// event of it is gone.
pub(crate) async fn prepare(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    use OwnerNotificationKind as K;
    match notice.kind {
        K::IncidentCreated => incident_created(deps, notice).await,
        K::AlertCreated => alert_created(deps, notice).await,
        K::IncidentEpisodeCreated => episode_created(deps, notice, Side::Incident).await,
        K::AlertEpisodeCreated => episode_created(deps, notice, Side::Alert).await,
        K::MonitorCreated => monitor_created(deps, notice).await,
        K::ScheduledMaintenanceCreated => maintenance_created(deps, notice).await,
        K::StatusPageCreated => status_page_created(deps, notice).await,
        K::IncidentStateChanged => incident_state_changed(deps, notice).await,
        K::AlertStateChanged => alert_state_changed(deps, notice).await,
        K::IncidentEpisodeStateChanged => episode_state_changed(deps, notice, Side::Incident).await,
        K::AlertEpisodeStateChanged => episode_state_changed(deps, notice, Side::Alert).await,
        K::ScheduledMaintenanceStateChanged => maintenance_state_changed(deps, notice).await,
        K::MonitorStatusChanged => monitor_status_changed(deps, notice).await,
        K::IncidentPublicNotePosted => incident_note(deps, notice, false).await,
        K::IncidentInternalNotePosted => incident_note(deps, notice, true).await,
        K::AlertInternalNotePosted => alert_note(deps, notice).await,
        K::IncidentEpisodePublicNotePosted => {
            episode_note(deps, notice, Side::Incident, false).await
        }
        K::IncidentEpisodeInternalNotePosted => {
            episode_note(deps, notice, Side::Incident, true).await
        }
        K::AlertEpisodeInternalNotePosted => episode_note(deps, notice, Side::Alert, true).await,
        K::ScheduledMaintenancePublicNotePosted => maintenance_note(deps, notice, false).await,
        K::ScheduledMaintenanceInternalNotePosted => maintenance_note(deps, notice, true).await,
        K::IncidentEpisodeIncidentAdded | K::AlertEpisodeAlertAdded => {
            members_added(deps, notice).await
        }
        K::StatusPageAnnouncementCreated => announcement(deps, notice).await,
        K::IncidentMemberAdded => incident_role_given(deps, notice).await,
        _ => Ok(None),
    }
}

// ============================================================================
// Shared readings and wordings
// ============================================================================

/// One row of `sql`, bound to `ids` in order.
pub(super) async fn read_one(
    pool: &PgPool,
    sql: &str,
    ids: &[Uuid],
) -> Result<Option<PgRow>, sqlx::Error> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(*id);
    }
    query.fetch_optional(pool).await
}

pub(super) fn uuid(row: &PgRow, column: &str) -> Option<Uuid> {
    row.try_get::<Option<Uuid>, _>(column).ok().flatten()
}

pub(super) fn moment(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
}

/// `text || fallback`.
pub(super) fn or(value: Option<String>, fallback: &str) -> String {
    value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// `Markdown.convertToHTML(markdown || "", Email)`.
pub(super) fn html(markdown: Option<&str>) -> String {
    render_safe_markdown(markdown.unwrap_or_default())
}

/// `Markdown.convertToPlainText(markdown || "")`.
pub(super) fn plain(markdown: Option<&str>) -> String {
    convert_to_plain_text(markdown.unwrap_or_default())
}

/// A record's page in the dashboard.
pub(super) fn link(deps: &ExecutorDeps, project_id: Uuid, path: &str, record_id: Uuid) -> String {
    format!(
        "{}/dashboard/{project_id}/{path}/{record_id}",
        deps.public_base_url()
    )
}

/// An incident or alert as its notifications name it: "#7 (Payments down)", its number
/// written with the project's prefix when it has one (`incidentNumberWithPrefix || "#" +
/// incidentNumber`); its title alone when it has no number.
pub(super) fn record_identifier(
    with_prefix: Option<&str>,
    number: Option<i32>,
    title: &str,
) -> String {
    match number {
        Some(number) => {
            let label = with_prefix
                .filter(|label| !label.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("#{number}"));
            format!("{label} ({title})")
        }
        None => title.to_string(),
    }
}

/// An episode or a maintenance event as its notifications name it: `"{numberStr} (title)"`,
/// its title alone when it has no number.
pub(super) fn numbered_identifier(number_str: &str, number: Option<i32>, title: &str) -> String {
    match number {
        Some(_) => format!("{number_str} ({title})"),
        None => title.to_string(),
    }
}

/// `"#" + number`, as a push names a record (`PushNotificationUtil`, given the number alone).
pub(super) fn hash_number(number: Option<i32>) -> String {
    number
        .filter(|number| *number != 0)
        .map(|number| format!("#{number}"))
        .unwrap_or_default()
}

/// `number.toString()`, empty for none.
pub(super) fn raw_number(number: Option<i32>) -> String {
    number.map(|number| number.to_string()).unwrap_or_default()
}

/// `withPrefix || (number !== undefined ? number.toString() : fallback)`.
pub(super) fn prefixed_or_raw(
    with_prefix: Option<&str>,
    number: Option<i32>,
    fallback: &str,
) -> String {
    with_prefix
        .filter(|label| !label.is_empty())
        .map(str::to_string)
        .or_else(|| number.map(|number| number.to_string()))
        .unwrap_or_else(|| fallback.to_string())
}

/// `[...].filter(Boolean).join(" · ").slice(0, 160)`: the parts that say something, joined,
/// cut to 160 JavaScript characters.
pub(super) fn inline_preheader(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ");
    let mut used = 0usize;
    let mut end = joined.len();
    for (index, ch) in joined.char_indices() {
        used += ch.len_utf16();
        if used > INLINE_PREHEADER_LENGTH {
            end = index;
            break;
        }
    }
    joined[..end].to_string()
}

/// `` ` from ${previousState.name}` `` when there was a state before.
pub(super) fn from_previous(previous: Option<&Previous>) -> String {
    match previous.and_then(|previous| previous.state.as_ref()) {
        Some((name, _)) => format!(" from {name}"),
        None => String::new(),
    }
}

/// Who declared a record (`declaredBy`): its user as "name (email)" when they have both, else
/// the probe that made it, else OneUptime.
pub(super) async fn declared_by(
    pool: &PgPool,
    user_id: Option<Uuid>,
    probe_id: Option<Uuid>,
) -> String {
    if let Some(user_id) = user_id {
        let user: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name"::text, "email"::text FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if let Some((Some(name), Some(email))) = user {
            if !name.is_empty() && !email.is_empty() {
                return format!("{name} ({email})");
            }
        }
    }
    if let Some(probe_id) = probe_id {
        let name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if let Some(name) = name.flatten().filter(|name| !name.is_empty()) {
            return name;
        }
    }
    "OneUptime".to_string()
}

/// When a record was identified (`getIncidentIdentifiedDate`, `getAlertIdentifiedDate`): the
/// start of its first state, else when it was made.
pub(super) async fn identified_at(
    pool: &PgPool,
    timeline: &str,
    record_column: &str,
    record_id: Uuid,
    created_at: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "startsAt" FROM "{timeline}"
           WHERE "{record_column}" = $1 AND "deletedAt" IS NULL AND "startsAt" IS NOT NULL
           ORDER BY "startsAt" ASC
           LIMIT 1"#
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    first.or(created_at).unwrap_or_else(Utc::now)
}

/// The state a record was in before a state change, and for how long
/// (`PreviousTimelineEntries.of`): its latest entry that started before the change.
#[derive(Debug, Clone, Default)]
pub(super) struct Previous {
    /// The state's name and colour; none when it is gone.
    pub(super) state: Option<(String, Option<String>)>,
    /// How long the record was in it.
    pub(super) duration: String,
}

impl Previous {
    /// `"Was {state} for {duration}"`, empty when either is unknown.
    pub(super) fn duration_text(&self) -> String {
        match &self.state {
            Some((name, _)) if !name.is_empty() && !self.duration.is_empty() => {
                format!("Was {name} for {}", self.duration)
            }
            _ => String::new(),
        }
    }

    pub(super) fn name(&self) -> String {
        self.state
            .as_ref()
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }

    pub(super) fn color(&self) -> Option<&str> {
        self.state.as_ref().and_then(|(_, color)| color.as_deref())
    }
}

/// Where a kind of record's states are kept.
#[derive(Debug, Clone, Copy)]
pub(super) struct Timeline {
    pub(super) table: &'static str,
    pub(super) record_column: &'static str,
    pub(super) state_table: &'static str,
    pub(super) state_column: &'static str,
}

/// The state change before the one that started at `starts_at`; none when it has no start,
/// or the record had no state before it.
pub(super) async fn previous_state(
    pool: &PgPool,
    timeline: Timeline,
    record_id: Uuid,
    starts_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
) -> Option<Previous> {
    let starts_at = starts_at?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT t."{state_column}" AS "stateId", t."startsAt", t."createdAt",
                  s."_id" AS "foundId", s."name" AS "stateName", s."color" AS "stateColor"
           FROM "{table}" t
           LEFT JOIN "{state_table}" s ON s."_id" = t."{state_column}" AND s."deletedAt" IS NULL
           WHERE t."{record_column}" = $1 AND t."deletedAt" IS NULL AND t."startsAt" < $2
           ORDER BY t."startsAt" DESC, t."_id" ASC
           LIMIT 1"#,
        state_column = timeline.state_column,
        table = timeline.table,
        state_table = timeline.state_table,
        record_column = timeline.record_column,
    )))
    .bind(record_id)
    .bind(starts_at)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;
    uuid(&row, "stateId")?;
    let state = uuid(&row, "foundId").map(|_| {
        (
            text(&row, "stateName").unwrap_or_default(),
            text(&row, "stateColor"),
        )
    });
    let previous_start = moment(&row, "startsAt").or_else(|| moment(&row, "createdAt"));
    let current_start = Some(starts_at).or(created_at);
    let duration = match (previous_start, current_start) {
        (Some(previous), Some(current)) => format_open_duration((current - previous).num_seconds()),
        _ => String::new(),
    };
    Some(Previous { state, duration })
}

/// `EmailColorUtil.getTemplateVariables("previousState", color)` and the name beside it.
pub(super) fn put_previous(vars: &mut Map<String, Value>, name: &str, previous: Option<&Previous>) {
    put(vars, name, previous.map(Previous::name).unwrap_or_default());
    put_colors(vars, name, previous.and_then(Previous::color));
}

pub(super) fn whatsapp(
    template: WhatsAppTemplateId,
    pairs: &[(&str, String)],
) -> Option<crate::user_notifications::UserWhatsAppPayload> {
    Some(build_whatsapp_payload(template, pairs))
}

/// The words every notification shares, but its email's variables and when they were.
pub(super) struct Told {
    pub(super) event_type: &'static str,
    pub(super) subject: String,
    pub(super) template: &'static str,
    pub(super) sms_sentence: String,
    pub(super) call: String,
    pub(super) push: OwnerPush,
    pub(super) whatsapp: Option<crate::user_notifications::UserWhatsAppPayload>,
    pub(super) about: NotificationAbout,
}

pub(super) fn words(
    told: Told,
    vars: Map<String, Value>,
    dates: Vec<(&'static str, DateTime<Utc>)>,
) -> Words {
    Words {
        event_type: told.event_type,
        subject: told.subject,
        template: told.template,
        vars,
        dates,
        listed: None,
        is_owner: None,
        sms: sms(&told.sms_sentence),
        call: told.call,
        push: told.push,
        whatsapp: told.whatsapp,
        about: told.about,
    }
}

pub(super) fn feed(
    table: FeedTable,
    color: &'static str,
    sentence: Sentence,
    naming: Naming,
) -> FeedOf {
    FeedOf {
        table,
        color,
        sentence,
        naming,
    }
}
