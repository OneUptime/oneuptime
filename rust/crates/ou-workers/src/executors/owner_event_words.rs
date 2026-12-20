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

use crate::affected_resources;
use crate::executors::owner_added::{number, number_label, put, put_colors, text};
use crate::executors::owner_events::{FeedOf, Listed, Naming, Notice, Says, Sentence, Words};
use crate::executors::owner_notifications::{
    build_whatsapp_payload, format_open_duration, render_safe_markdown,
    resolve_project_owner_user_ids, resolve_resource_owners,
};
use crate::executors::support::ExecutorDeps;
use crate::monitor_destination::monitor_destination_info;
use crate::owner_dispatch::OwnerNotificationKind;
use crate::owner_words::{
    call, push_incident_note_posted, push_incident_state_changed, push_monitor_created,
    push_monitor_status_changed, push_record_created, sms, uppercase_first, OwnerPush,
    PushRecordKind, RecordNoun,
};
use crate::user_notifications::{
    NotificationAbout, EVENT_ALERT_ADDED_TO_EPISODE, EVENT_ALERT_CREATED_OWNER,
    EVENT_ALERT_EPISODE_CREATED, EVENT_ALERT_EPISODE_NOTE_POSTED,
    EVENT_ALERT_EPISODE_STATE_CHANGED, EVENT_ALERT_NOTE_POSTED, EVENT_ALERT_STATE_CHANGED,
    EVENT_INCIDENT_ADDED_TO_EPISODE, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_EPISODE_CREATED,
    EVENT_INCIDENT_EPISODE_NOTE_POSTED, EVENT_INCIDENT_EPISODE_STATE_CHANGED,
    EVENT_INCIDENT_MEMBER_ADDED, EVENT_INCIDENT_NOTE_POSTED, EVENT_INCIDENT_STATE_CHANGED,
    EVENT_MONITOR_CREATED, EVENT_MONITOR_STATUS_CHANGED, EVENT_SCHEDULED_MAINTENANCE_CREATED,
    EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED, EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
    EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED, EVENT_STATUS_PAGE_CREATED,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_markdown::convert_to_plain_text;
use ou_markdown::series_labels::build_inline_summary;
use ou_model_hooks::alert_episode_feed::ALERT_EPISODE_FEED;
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::feed::{FeedTable, BLUE_500, SCHEDULED_MAINTENANCE_FEED, YELLOW_500};
use ou_model_hooks::incident_episode_feed::INCIDENT_EPISODE_FEED;
use ou_model_hooks::incident_feed::INCIDENT_FEED;
use ou_notifications::email_color::color_pair;
use ou_notifications::email_preheader;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many of a batch's members an email lists, at most (`MAX_INCIDENTS_IN_EMAIL`,
/// `MAX_ALERTS_IN_EMAIL`).
const MEMBERS_IN_EMAIL_AT_MOST: usize = 25;

/// How far back an alert's condition is counted for the flapping warning, in hours.
const FLAP_WINDOW_HOURS: i64 = 2;

/// How long a preheader Node wrote inline is, at most (`.slice(0, 160)`).
const INLINE_PREHEADER_LENGTH: usize = 160;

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
    fn same(words: Words, feed: Option<FeedOf>) -> Option<Self> {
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
async fn read_one(pool: &PgPool, sql: &str, ids: &[Uuid]) -> Result<Option<PgRow>, sqlx::Error> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(*id);
    }
    query.fetch_optional(pool).await
}

fn uuid(row: &PgRow, column: &str) -> Option<Uuid> {
    row.try_get::<Option<Uuid>, _>(column).ok().flatten()
}

fn moment(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
}

/// `text || fallback`.
fn or(value: Option<String>, fallback: &str) -> String {
    value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// `Markdown.convertToHTML(markdown || "", Email)`.
fn html(markdown: Option<&str>) -> String {
    render_safe_markdown(markdown.unwrap_or_default())
}

/// `Markdown.convertToPlainText(markdown || "")`.
fn plain(markdown: Option<&str>) -> String {
    convert_to_plain_text(markdown.unwrap_or_default())
}

/// A record's page in the dashboard.
fn link(deps: &ExecutorDeps, project_id: Uuid, path: &str, record_id: Uuid) -> String {
    format!(
        "{}/dashboard/{project_id}/{path}/{record_id}",
        deps.public_base_url()
    )
}

/// An incident or alert as its notifications name it: "#7 (Payments down)", its number
/// written with the project's prefix when it has one (`incidentNumberWithPrefix || "#" +
/// incidentNumber`); its title alone when it has no number.
fn record_identifier(with_prefix: Option<&str>, number: Option<i32>, title: &str) -> String {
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
fn numbered_identifier(number_str: &str, number: Option<i32>, title: &str) -> String {
    match number {
        Some(_) => format!("{number_str} ({title})"),
        None => title.to_string(),
    }
}

/// `"#" + number`, as a push names a record (`PushNotificationUtil`, given the number alone).
fn hash_number(number: Option<i32>) -> String {
    number
        .filter(|number| *number != 0)
        .map(|number| format!("#{number}"))
        .unwrap_or_default()
}

/// `number.toString()`, empty for none.
fn raw_number(number: Option<i32>) -> String {
    number.map(|number| number.to_string()).unwrap_or_default()
}

/// `withPrefix || (number !== undefined ? number.toString() : fallback)`.
fn prefixed_or_raw(with_prefix: Option<&str>, number: Option<i32>, fallback: &str) -> String {
    with_prefix
        .filter(|label| !label.is_empty())
        .map(str::to_string)
        .or_else(|| number.map(|number| number.to_string()))
        .unwrap_or_else(|| fallback.to_string())
}

/// `[...].filter(Boolean).join(" · ").slice(0, 160)`: the parts that say something, joined,
/// cut to 160 JavaScript characters.
fn inline_preheader(parts: &[&str]) -> String {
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
fn from_previous(previous: Option<&Previous>) -> String {
    match previous.and_then(|previous| previous.state.as_ref()) {
        Some((name, _)) => format!(" from {name}"),
        None => String::new(),
    }
}

/// Who declared a record (`declaredBy`): its user as "name (email)" when they have both, else
/// the probe that made it, else OneUptime.
async fn declared_by(pool: &PgPool, user_id: Option<Uuid>, probe_id: Option<Uuid>) -> String {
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
async fn identified_at(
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
struct Previous {
    /// The state's name and colour; none when it is gone.
    state: Option<(String, Option<String>)>,
    /// How long the record was in it.
    duration: String,
}

impl Previous {
    /// `"Was {state} for {duration}"`, empty when either is unknown.
    fn duration_text(&self) -> String {
        match &self.state {
            Some((name, _)) if !name.is_empty() && !self.duration.is_empty() => {
                format!("Was {name} for {}", self.duration)
            }
            _ => String::new(),
        }
    }

    fn name(&self) -> String {
        self.state
            .as_ref()
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }

    fn color(&self) -> Option<&str> {
        self.state.as_ref().and_then(|(_, color)| color.as_deref())
    }
}

/// Where a kind of record's states are kept.
#[derive(Debug, Clone, Copy)]
struct Timeline {
    table: &'static str,
    record_column: &'static str,
    state_table: &'static str,
    state_column: &'static str,
}

/// The state change before the one that started at `starts_at`; none when it has no start,
/// or the record had no state before it.
async fn previous_state(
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
fn put_previous(vars: &mut Map<String, Value>, name: &str, previous: Option<&Previous>) {
    put(vars, name, previous.map(Previous::name).unwrap_or_default());
    put_colors(vars, name, previous.and_then(Previous::color));
}

fn whatsapp(
    template: WhatsAppTemplateId,
    pairs: &[(&str, String)],
) -> Option<crate::user_notifications::UserWhatsAppPayload> {
    Some(build_whatsapp_payload(template, pairs))
}

/// The words every notification shares, but its email's variables and when they were.
struct Told {
    event_type: &'static str,
    subject: String,
    template: &'static str,
    sms_sentence: String,
    call: String,
    push: OwnerPush,
    whatsapp: Option<crate::user_notifications::UserWhatsAppPayload>,
    about: NotificationAbout,
}

fn words(told: Told, vars: Map<String, Value>, dates: Vec<(&'static str, DateTime<Utc>)>) -> Words {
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

fn feed(table: FeedTable, color: &'static str, sentence: Sentence, naming: Naming) -> FeedOf {
    FeedOf {
        table,
        color,
        sentence,
        naming,
    }
}

// ============================================================================
// Incidents and alerts
// ============================================================================

/// An incident or an alert, as its notifications read it.
struct Record {
    id: Uuid,
    title: String,
    description: Option<String>,
    root_cause: Option<String>,
    remediation: Option<String>,
    number: Option<i32>,
    with_prefix: Option<String>,
    created_at: Option<DateTime<Utc>>,
    created_by_user: Option<Uuid>,
    created_by_probe: Option<Uuid>,
    project_name: String,
    state_name: String,
    state_color: Option<String>,
    severity_name: String,
    severity_color: Option<String>,
    // An alert's own.
    monitor_id: Option<Uuid>,
    monitor_name: Option<String>,
    series_labels: Option<Value>,
    created_criteria_id: Option<String>,
    series_fingerprint: Option<String>,
}

impl Record {
    /// `numberWithPrefix || (number ? "#" + number : "")`.
    fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    fn identifier(&self) -> String {
        record_identifier(self.with_prefix.as_deref(), self.number, &self.title)
    }

    fn from_row(id: Uuid, row: &PgRow) -> Self {
        Self {
            id,
            title: text(row, "title").unwrap_or_default(),
            description: text(row, "description"),
            root_cause: text(row, "rootCause"),
            remediation: text(row, "remediationNotes"),
            number: number(row, "number"),
            with_prefix: text(row, "numberWithPrefix"),
            created_at: moment(row, "createdAt"),
            created_by_user: uuid(row, "createdByUserId"),
            created_by_probe: uuid(row, "createdByProbeId"),
            project_name: text(row, "projectName").unwrap_or_default(),
            state_name: text(row, "stateName").unwrap_or_default(),
            state_color: text(row, "stateColor"),
            severity_name: text(row, "sevName").unwrap_or_default(),
            severity_color: text(row, "sevColor"),
            monitor_id: uuid(row, "monitorId"),
            monitor_name: text(row, "monitorName"),
            series_labels: row
                .try_get::<Option<Value>, _>("seriesLabels")
                .ok()
                .flatten(),
            created_criteria_id: text(row, "createdCriteriaId"),
            series_fingerprint: text(row, "seriesFingerprint"),
        }
    }
}

async fn read_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<Record>, sqlx::Error> {
    let row = read_one(
        pool,
        r#"SELECT i."title", i."description", i."rootCause", i."remediationNotes",
                  i."incidentNumber" AS "number", i."incidentNumberWithPrefix" AS "numberWithPrefix",
                  i."createdAt", i."createdByUserId", i."createdByProbeId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  NULL::uuid AS "monitorId", NULL::text AS "monitorName", NULL::jsonb AS "seriesLabels",
                  NULL::text AS "createdCriteriaId", NULL::text AS "seriesFingerprint"
           FROM "Incident" i
           LEFT JOIN "Project" p ON p."_id" = i."projectId"
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
        &[incident_id, project_id],
    )
    .await?;
    Ok(row.map(|row| Record::from_row(incident_id, &row)))
}

async fn read_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Option<Record>, sqlx::Error> {
    let row = read_one(
        pool,
        r#"SELECT a."title", a."description", a."rootCause", a."remediationNotes",
                  a."alertNumber" AS "number", a."alertNumberWithPrefix" AS "numberWithPrefix",
                  a."createdAt", a."createdByUserId", a."createdByProbeId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  a."monitorId", m."name" AS "monitorName", a."seriesLabels",
                  a."createdCriteriaId"::text AS "createdCriteriaId",
                  a."seriesFingerprint"::text AS "seriesFingerprint"
           FROM "Alert" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId"
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
        &[alert_id, project_id],
    )
    .await?;
    Ok(row.map(|row| Record::from_row(alert_id, &row)))
}

/// An alert's breaching series' labels, as its title says them (`buildInlineSummary`).
fn series_summary(alert: &Record) -> String {
    build_inline_summary(alert.series_labels.as_ref().and_then(Value::as_object))
}

/// The names of what an alert affects (`LinkedAffectedResources.getNames`), the series in its
/// monitor's place. A read that fails names only the series.
async fn alert_resource_names(pool: &PgPool, project_id: Uuid, alert: &Record) -> Vec<String> {
    let summary = series_summary(alert);
    match affected_resources::read_for_alert(pool, project_id, alert.id).await {
        Ok(resources) => affected_resources::names(&resources, Some(&summary)),
        Err(error) => {
            tracing::warn!(
                alert_id = %alert.id,
                error = %error,
                "the resources an alert affects could not be read; the notification names none"
            );
            affected_resources::names(&[], Some(&summary))
        }
    }
}

/// How many times the alert's condition fired in the last two hours, itself included: one when
/// it has no condition of its own, or the count fails.
async fn times_fired(pool: &PgPool, alert: &Record) -> i64 {
    let Some(monitor_id) = alert.monitor_id else {
        return 1;
    };
    let criteria = alert
        .created_criteria_id
        .as_deref()
        .filter(|criteria| !criteria.is_empty());
    let fingerprint = alert
        .series_fingerprint
        .as_deref()
        .filter(|fingerprint| !fingerprint.is_empty());
    if criteria.is_none() && fingerprint.is_none() {
        return 1;
    }
    let count: Result<i64, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Alert"
           WHERE "monitorId" = $1 AND "createdAt" > $2 AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "createdCriteriaId" = $3)
             AND ($4::text IS NULL OR "seriesFingerprint" = $4)"#,
    )
    .bind(monitor_id)
    .bind(Utc::now() - ChronoDuration::hours(FLAP_WINDOW_HOURS))
    .bind(criteria)
    .bind(fingerprint)
    .fetch_one(pool)
    .await;
    match count {
        Ok(count) if count > 0 => count,
        Ok(_) => 1,
        Err(error) => {
            tracing::error!(
                alert_id = %alert.id,
                error = %error,
                "how often an alert's condition fired could not be counted"
            );
            1
        }
    }
}

/// `IncidentOwners/SendCreatedResourceNotification`.
async fn incident_created(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(incident) = read_incident(pool, notice.project_id, notice.resource_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "incidents", incident.id);
    let identified = identified_at(
        pool,
        "IncidentStateTimeline",
        "incidentId",
        incident.id,
        incident.created_at,
    )
    .await;
    let resources =
        affected_resources::text_for_incident(pool, notice.project_id, incident.id, "None").await;
    let preheader = email_preheader::build([
        Some(incident.severity_name.as_str()),
        Some(incident.state_name.as_str()),
        Some(resources.as_str()),
        Some(plain(incident.root_cause.as_deref()).as_str()),
        Some(incident.project_name.as_str()),
    ]);
    let number_str = incident.number_str();
    let mut vars = Map::new();
    put(&mut vars, "incidentTitle", incident.title.as_str());
    put(&mut vars, "incidentNumber", number_str.as_str());
    put(&mut vars, "projectName", incident.project_name.as_str());
    put(&mut vars, "preheader", preheader);
    put(&mut vars, "currentState", incident.state_name.as_str());
    put_colors(&mut vars, "currentState", incident.state_color.as_deref());
    put(
        &mut vars,
        "incidentDescription",
        html(incident.description.as_deref()),
    );
    put(&mut vars, "resourcesAffected", resources);
    put(
        &mut vars,
        "incidentSeverity",
        incident.severity_name.as_str(),
    );
    put_colors(
        &mut vars,
        "incidentSeverity",
        incident.severity_color.as_deref(),
    );
    put(
        &mut vars,
        "declaredBy",
        declared_by(pool, incident.created_by_user, incident.created_by_probe).await,
    );
    put(
        &mut vars,
        "remediationNotes",
        html(incident.remediation.as_deref()),
    );
    put(
        &mut vars,
        "rootCause",
        html(Some(
            incident
                .root_cause
                .as_deref()
                .filter(|cause| !cause.is_empty())
                .unwrap_or("No root cause identified for this incident"),
        )),
    );
    put(&mut vars, "incidentViewLink", link.as_str());
    let identifier = incident.identifier();
    let told = Told {
        event_type: EVENT_INCIDENT_CREATED_OWNER,
        subject: format!("[New Incident {number_str}] - {}", incident.title),
        template: "IncidentOwnerResourceCreated.hbs",
        sms_sentence: format!("New incident created: {identifier}."),
        call: call(&format!("New incident created: {identifier}.")),
        push: push_record_created(
            PushRecordKind::Incident,
            &hash_number(incident.number),
            &incident.title,
            &incident.project_name,
            &link,
            &incident.id.to_string(),
            &notice.project_id.to_string(),
        ),
        whatsapp: whatsapp(
            WhatsAppTemplateId::IncidentCreatedOwnerNotification,
            &[
                ("incident_title", incident.title.clone()),
                ("project_name", incident.project_name.clone()),
                ("incident_link", link.clone()),
                ("incident_number", raw_number(incident.number)),
            ],
        ),
        about: NotificationAbout {
            incident_id: Some(incident.id),
            ..NotificationAbout::default()
        },
    };
    Ok(Prepared::same(
        words(told, vars, vec![("declaredAt", identified)]),
        Some(feed(
            INCIDENT_FEED,
            YELLOW_500,
            Sentence::Created(RecordNoun::Incident),
            Naming::Person,
        )),
    ))
}

/// `AlertOwners/SendCreatedResourceNotification`.
async fn alert_created(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(alert) = read_alert(pool, notice.project_id, notice.resource_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "alerts", alert.id);
    let identified = identified_at(
        pool,
        "AlertStateTimeline",
        "alertId",
        alert.id,
        alert.created_at,
    )
    .await;
    let names = alert_resource_names(pool, notice.project_id, &alert).await;
    let resources = Some(names.join(", "))
        .filter(|joined| !joined.is_empty())
        .unwrap_or_else(|| "None".to_string());
    let fired = times_fired(pool, &alert).await;
    let flap_warning = if fired > 2 {
        format!(
            "This condition has fired {fired} times in the last 2 hours. The monitor may be flapping — review the criteria thresholds before treating this as a new event."
        )
    } else {
        String::new()
    };
    let severity = alert
        .severity_color
        .as_deref()
        .and_then(color_pair)
        .map(|pair| (pair.color, pair.text_color))
        .unwrap_or_else(|| ("#64748b".to_string(), "#64748b".to_string()));
    // Named apart from what it affects, but where that names the monitor already.
    let monitor_name = alert.monitor_name.clone().unwrap_or_default();
    let monitor_name = if names.contains(&monitor_name.trim().to_string()) {
        String::new()
    } else {
        monitor_name
    };
    let firings = if flap_warning.is_empty() {
        String::new()
    } else {
        format!("{fired} firings in 2h")
    };
    let root_cause_plain = plain(alert.root_cause.as_deref());
    let preheader = inline_preheader(&[&root_cause_plain, &resources, &firings]);
    let number_str = alert.number_str();
    let mut vars = Map::new();
    put(&mut vars, "alertTitle", alert.title.as_str());
    put(&mut vars, "alertNumber", number_str.as_str());
    put(&mut vars, "projectName", alert.project_name.as_str());
    put(&mut vars, "currentState", alert.state_name.as_str());
    put_colors(&mut vars, "currentState", alert.state_color.as_deref());
    put(
        &mut vars,
        "alertDescription",
        html(alert.description.as_deref()),
    );
    put(&mut vars, "resourcesAffected", resources);
    put(&mut vars, "alertSeverity", alert.severity_name.as_str());
    put_colors(&mut vars, "alertSeverity", alert.severity_color.as_deref());
    put(
        &mut vars,
        "declaredBy",
        declared_by(pool, alert.created_by_user, alert.created_by_probe).await,
    );
    put(
        &mut vars,
        "remediationNotes",
        html(alert.remediation.as_deref()),
    );
    put(
        &mut vars,
        "rootCause",
        html(Some(
            alert
                .root_cause
                .as_deref()
                .filter(|cause| !cause.is_empty())
                .unwrap_or("No root cause identified for this alert"),
        )),
    );
    put(&mut vars, "alertViewLink", link.as_str());
    put(&mut vars, "flapWarning", flap_warning);
    put(&mut vars, "monitorName", monitor_name);
    put(&mut vars, "severityBadgeText", alert.severity_name.as_str());
    put(&mut vars, "severityColor", severity.0);
    put(&mut vars, "severityTextColor", severity.1);
    put(&mut vars, "preheader", preheader);
    let identifier = alert.identifier();
    let told = Told {
        event_type: EVENT_ALERT_CREATED_OWNER,
        subject: format!("[New Alert {number_str}] - {}", alert.title),
        template: "AlertOwnerResourceCreated.hbs",
        sms_sentence: format!("New alert created: {identifier}."),
        call: call(&format!("New alert created: {identifier}.")),
        push: push_record_created(
            PushRecordKind::Alert,
            &hash_number(alert.number),
            &alert.title,
            &alert.project_name,
            &link,
            &alert.id.to_string(),
            &notice.project_id.to_string(),
        ),
        whatsapp: whatsapp(
            WhatsAppTemplateId::AlertCreatedOwnerNotification,
            &[
                ("alert_title", alert.title.clone()),
                ("project_name", alert.project_name.clone()),
                ("alert_link", link.clone()),
                ("alert_number", raw_number(alert.number)),
            ],
        ),
        about: NotificationAbout {
            alert_id: Some(alert.id),
            ..NotificationAbout::default()
        },
    };
    Ok(Prepared::same(
        words(told, vars, vec![("declaredAt", identified)]),
        Some(feed(
            ALERT_FEED,
            YELLOW_500,
            Sentence::Created(RecordNoun::Alert),
            Naming::Person,
        )),
    ))
}

/// A state change of an incident or alert: its new state, its start, and when it was made.
struct StateChange {
    record_id: Uuid,
    state_name: String,
    state_color: Option<String>,
    starts_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
    root_cause: Option<String>,
}

/// The state change `notice` is of, in `table` (`record_column` naming its record, and
/// `state_column` its state in `state_table`).
async fn read_state_change(
    pool: &PgPool,
    notice: &Notice,
    timeline: Timeline,
    has_root_cause: bool,
) -> Result<Option<StateChange>, sqlx::Error> {
    let root_cause = if has_root_cause {
        r#"t."rootCause""#
    } else {
        "NULL::text"
    };
    let row = read_one(
        pool,
        &format!(
            r#"SELECT t."{record}" AS "recordId", t."startsAt", t."createdAt",
                      {root_cause} AS "rootCause",
                      s."name" AS "stateName", s."color" AS "stateColor"
               FROM "{table}" t
               LEFT JOIN "{state_table}" s ON s."_id" = t."{state}" AND s."deletedAt" IS NULL
               WHERE t."_id" = $1 AND t."projectId" = $2 AND t."deletedAt" IS NULL"#,
            record = timeline.record_column,
            table = timeline.table,
            state_table = timeline.state_table,
            state = timeline.state_column,
        ),
        &[notice.event_id, notice.project_id],
    )
    .await?;
    Ok(row.and_then(|row| {
        Some(StateChange {
            record_id: uuid(&row, "recordId")?,
            state_name: text(&row, "stateName").unwrap_or_default(),
            state_color: text(&row, "stateColor"),
            starts_at: moment(&row, "startsAt"),
            created_at: moment(&row, "createdAt"),
            root_cause: text(&row, "rootCause"),
        })
    }))
}

const INCIDENT_TIMELINE: Timeline = Timeline {
    table: "IncidentStateTimeline",
    record_column: "incidentId",
    state_table: "IncidentState",
    state_column: "incidentStateId",
};

const ALERT_TIMELINE: Timeline = Timeline {
    table: "AlertStateTimeline",
    record_column: "alertId",
    state_table: "AlertState",
    state_column: "alertStateId",
};

/// `IncidentOwners/SendStateChangeNotification`.
async fn incident_state_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(change) = read_state_change(pool, notice, INCIDENT_TIMELINE, true).await? else {
        return Ok(None);
    };
    let Some(incident) = read_incident(pool, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        INCIDENT_TIMELINE,
        incident.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, "incidents", incident.id);
    let number_str = incident.number_str();
    let mut vars = Map::new();
    put(&mut vars, "incidentTitle", incident.title.as_str());
    put(&mut vars, "incidentNumber", number_str.as_str());
    put(&mut vars, "projectName", incident.project_name.as_str());
    put(&mut vars, "currentState", change.state_name.as_str());
    put_colors(&mut vars, "currentState", change.state_color.as_deref());
    put_previous(&mut vars, "previousState", previous.as_ref());
    put(
        &mut vars,
        "previousStateDurationText",
        previous
            .as_ref()
            .map(Previous::duration_text)
            .unwrap_or_default(),
    );
    put(
        &mut vars,
        "incidentDescription",
        html(incident.description.as_deref()),
    );
    put(
        &mut vars,
        "resourcesAffected",
        affected_resources::text_for_incident(pool, notice.project_id, incident.id, "None").await,
    );
    put(
        &mut vars,
        "incidentSeverity",
        incident.severity_name.as_str(),
    );
    put_colors(
        &mut vars,
        "incidentSeverity",
        incident.severity_color.as_deref(),
    );
    put(&mut vars, "incidentViewLink", link.as_str());
    let identifier = incident.identifier();
    let from = from_previous(previous.as_ref());
    let state = &change.state_name;
    let told = Told {
        event_type: EVENT_INCIDENT_STATE_CHANGED,
        subject: format!(
            "[{} Incident {number_str}] - {}",
            uppercase_first(state),
            incident.title
        ),
        template: "IncidentOwnerStateChanged.hbs",
        sms_sentence: format!("Incident {identifier} - state changed{from} to {state}."),
        call: call(&format!(
            "Incident {identifier} state changed{from} to {state}."
        )),
        push: push_incident_state_changed(
            &hash_number(incident.number),
            &incident.title,
            &incident.project_name,
            state,
            previous
                .as_ref()
                .map(Previous::name)
                .filter(|name| !name.is_empty())
                .as_deref(),
            &link,
            &incident.id.to_string(),
            &notice.project_id.to_string(),
        ),
        whatsapp: whatsapp(
            WhatsAppTemplateId::IncidentStateChangedOwnerNotification,
            &[
                ("incident_title", incident.title.clone()),
                ("incident_state", state.clone()),
                ("incident_number", raw_number(incident.number)),
                ("incident_link", link.clone()),
            ],
        ),
        about: NotificationAbout {
            incident_id: Some(incident.id),
            ..NotificationAbout::default()
        },
    };
    let changed_at = change.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("stateChangedAt", changed_at)]),
        Some(feed(
            INCIDENT_FEED,
            BLUE_500,
            Sentence::StateChanged(RecordNoun::Incident, change.state_name.clone()),
            Naming::Linked,
        )),
    ))
}

/// `AlertOwners/SendStateChangeNotification`.
async fn alert_state_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(change) = read_state_change(pool, notice, ALERT_TIMELINE, true).await? else {
        return Ok(None);
    };
    let Some(alert) = read_alert(pool, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        ALERT_TIMELINE,
        alert.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, "alerts", alert.id);
    let resources = alert_resource_names(pool, notice.project_id, &alert)
        .await
        .join(", ");
    let duration_text = previous
        .as_ref()
        .map(Previous::duration_text)
        .unwrap_or_default();
    let state = &change.state_name;
    let preheader = inline_preheader(&[state, &resources, &duration_text]);
    let number_str = alert.number_str();
    let mut vars = Map::new();
    put(&mut vars, "alertTitle", alert.title.as_str());
    put(&mut vars, "alertNumber", number_str.as_str());
    put(&mut vars, "projectName", alert.project_name.as_str());
    put(&mut vars, "currentState", state.as_str());
    put_colors(&mut vars, "currentState", change.state_color.as_deref());
    put_previous(&mut vars, "previousState", previous.as_ref());
    put(&mut vars, "previousStateDurationText", duration_text);
    put(
        &mut vars,
        "alertDescription",
        html(alert.description.as_deref()),
    );
    put(&mut vars, "resourcesAffected", resources);
    put(
        &mut vars,
        "stateChangeRootCause",
        match change
            .root_cause
            .as_deref()
            .filter(|cause| !cause.is_empty())
        {
            Some(cause) => html(Some(cause)),
            None => String::new(),
        },
    );
    put(&mut vars, "preheader", preheader);
    put(&mut vars, "alertSeverity", alert.severity_name.as_str());
    put_colors(&mut vars, "alertSeverity", alert.severity_color.as_deref());
    put(&mut vars, "alertViewLink", link.as_str());
    let identifier = numbered_identifier(&number_str, alert.number, &alert.title);
    let from = from_previous(previous.as_ref());
    let told = Told {
        event_type: EVENT_ALERT_STATE_CHANGED,
        subject: format!(
            "[{} Alert {number_str}] - {}",
            uppercase_first(state),
            alert.title
        ),
        template: "AlertOwnerStateChanged.hbs",
        sms_sentence: format!("Alert {identifier} - state changed{from} to {state}."),
        call: call(&format!(
            "Alert {identifier} state changed{from} to {state}."
        )),
        push: OwnerPush::generic(
            format!("Alert {number_str} State Changed: {}", alert.title),
            format!(
                "Alert {number_str} state changed{from} to {state} in {}. Click to view details.",
                alert.project_name
            ),
            Some(&link),
        )
        .with_tag("alert-state-changed")
        .with_require_interaction(true),
        whatsapp: whatsapp(
            WhatsAppTemplateId::AlertStateChangedOwnerNotification,
            &[
                ("alert_title", alert.title.clone()),
                ("alert_state", state.clone()),
                ("alert_link", link.clone()),
                ("alert_number", raw_number(alert.number)),
            ],
        ),
        about: NotificationAbout {
            alert_id: Some(alert.id),
            ..NotificationAbout::default()
        },
    };
    let changed_at = change.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("stateChangedAt", changed_at)]),
        Some(feed(
            ALERT_FEED,
            BLUE_500,
            Sentence::StateChanged(RecordNoun::Alert, change.state_name.clone()),
            Naming::Linked,
        )),
    ))
}

/// A note posted on a record: what it says. A public note is read only while it is published.
async fn read_note(
    pool: &PgPool,
    notice: &Notice,
    table: &str,
    record_column: &str,
    is_public: bool,
) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
    let published = if is_public {
        r#" AND n."isPublished" = TRUE"#
    } else {
        ""
    };
    let row = read_one(
        pool,
        &format!(
            r#"SELECT n."{record_column}" AS "recordId", n."note"
               FROM "{table}" n
               WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL{published}"#
        ),
        &[notice.event_id, notice.project_id],
    )
    .await?;
    Ok(row.and_then(|row| Some((uuid(&row, "recordId")?, text(&row, "note")))))
}

/// `IncidentOwners/SendNotePostedNotification`.
async fn incident_note(
    deps: &ExecutorDeps,
    notice: &Notice,
    is_private: bool,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let table = if is_private {
        "IncidentInternalNote"
    } else {
        "IncidentPublicNote"
    };
    let Some((incident_id, note)) =
        read_note(pool, notice, table, "incidentId", !is_private).await?
    else {
        return Ok(None);
    };
    let Some(incident) = read_incident(pool, notice.project_id, incident_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "incidents", incident.id);
    let number_str = incident.number_str();
    let mut vars = Map::new();
    put(&mut vars, "incidentTitle", incident.title.as_str());
    put(&mut vars, "incidentNumber", number_str.as_str());
    put(&mut vars, "projectName", incident.project_name.as_str());
    put(&mut vars, "currentState", incident.state_name.as_str());
    put_colors(&mut vars, "currentState", incident.state_color.as_deref());
    put(&mut vars, "note", html(note.as_deref()));
    put(
        &mut vars,
        "resourcesAffected",
        affected_resources::text_for_incident(pool, notice.project_id, incident.id, "None").await,
    );
    put(
        &mut vars,
        "incidentSeverity",
        incident.severity_name.as_str(),
    );
    put_colors(
        &mut vars,
        "incidentSeverity",
        incident.severity_color.as_deref(),
    );
    put(&mut vars, "incidentViewLink", link.as_str());
    if is_private {
        put(&mut vars, "isPrivateNote", "true");
    }
    let identifier = incident.identifier();
    let told = Told {
        event_type: EVENT_INCIDENT_NOTE_POSTED,
        subject: format!("[Update Incident {number_str}] - {}", incident.title),
        template: "IncidentOwnerNotePosted.hbs",
        sms_sentence: format!("New note posted on incident {identifier}."),
        call: call(&format!(
            "New note posted on incident {identifier}. To see the note, go to OneUptime Dashboard."
        )),
        // Node's job gave the push neither the incident's id nor its project's.
        push: push_incident_note_posted(
            &hash_number(incident.number),
            &incident.title,
            &incident.project_name,
            is_private,
            &link,
            "",
            "",
        ),
        whatsapp: whatsapp(
            WhatsAppTemplateId::IncidentNotePostedOwnerNotification,
            &[
                ("incident_title", incident.title.clone()),
                ("incident_number", raw_number(incident.number)),
                ("incident_link", link.clone()),
            ],
        ),
        about: NotificationAbout {
            incident_id: Some(incident.id),
            ..NotificationAbout::default()
        },
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            INCIDENT_FEED,
            BLUE_500,
            Sentence::NotePosted(RecordNoun::Incident, is_private),
            Naming::Person,
        )),
    ))
}

/// `IncidentMembers/SendMemberAddedNotification`: the role a person was given on an incident,
/// told to them.
async fn incident_role_given(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let row = read_one(
        pool,
        r#"SELECT m."incidentId", r."name" AS "roleName"
           FROM "IncidentMember" m
           LEFT JOIN "IncidentRole" r ON r."_id" = m."incidentRoleId" AND r."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
        &[notice.event_id, notice.project_id],
    )
    .await?;
    let Some((incident_id, role)) = row.and_then(|row| {
        let role = or(text(&row, "roleName"), "Member");
        Some((uuid(&row, "incidentId")?, role))
    }) else {
        return Ok(None);
    };
    let Some(incident) = read_incident(pool, notice.project_id, incident_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "incidents", incident.id);
    let number_str = incident.number_str();
    let mut vars = Map::new();
    put(&mut vars, "incidentTitle", incident.title.as_str());
    put(&mut vars, "incidentNumber", number_str.as_str());
    put(&mut vars, "projectName", incident.project_name.as_str());
    put(&mut vars, "currentState", incident.state_name.as_str());
    put_colors(&mut vars, "currentState", incident.state_color.as_deref());
    put(&mut vars, "incidentRole", role.as_str());
    put(
        &mut vars,
        "incidentDescription",
        html(incident.description.as_deref()),
    );
    put(
        &mut vars,
        "resourcesAffected",
        affected_resources::text_for_incident(pool, notice.project_id, incident.id, "None").await,
    );
    put(
        &mut vars,
        "incidentSeverity",
        incident.severity_name.as_str(),
    );
    put_colors(
        &mut vars,
        "incidentSeverity",
        incident.severity_color.as_deref(),
    );
    put(&mut vars, "incidentViewLink", link.as_str());
    let sentence = format!(
        "You have been assigned as {role} to the incident {}.",
        incident.identifier()
    );
    let told = Told {
        event_type: EVENT_INCIDENT_MEMBER_ADDED,
        subject: format!(
            "You have been assigned as {role} to Incident {number_str} - {}",
            incident.title
        ),
        template: "IncidentMemberAdded.hbs",
        call: call(&sentence),
        push: OwnerPush::generic(
            format!("Assigned as {role} to Incident {number_str}"),
            format!("{sentence} Click to view details."),
            Some(&link),
        )
        .with_tag("incident-member-added"),
        sms_sentence: sentence,
        whatsapp: whatsapp(
            WhatsAppTemplateId::IncidentMemberAddedNotification,
            &[
                ("incident_title", incident.title.clone()),
                ("incident_number", raw_number(incident.number)),
                ("incident_role", role),
                ("incident_link", link.clone()),
            ],
        ),
        about: NotificationAbout {
            incident_id: Some(incident.id),
            ..NotificationAbout::default()
        },
    };
    let mut words = words(told, vars, Vec::new());
    // They are told of their role, not as one of the incident's owners.
    words.is_owner = Some(false);
    Ok(Prepared::same(words, None))
}

/// `AlertOwners/SendNotePostedNotification`: an alert's notes are all private.
async fn alert_note(deps: &ExecutorDeps, notice: &Notice) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some((alert_id, note)) =
        read_note(pool, notice, "AlertInternalNote", "alertId", false).await?
    else {
        return Ok(None);
    };
    let Some(alert) = read_alert(pool, notice.project_id, alert_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "alerts", alert.id);
    let number_str = alert.number_str();
    let resources = alert_resource_names(pool, notice.project_id, &alert)
        .await
        .join(", ");
    let mut vars = Map::new();
    put(&mut vars, "alertTitle", alert.title.as_str());
    put(&mut vars, "alertNumber", number_str.as_str());
    put(&mut vars, "projectName", alert.project_name.as_str());
    put(&mut vars, "currentState", alert.state_name.as_str());
    put_colors(&mut vars, "currentState", alert.state_color.as_deref());
    put(&mut vars, "note", html(note.as_deref()));
    put(
        &mut vars,
        "resourcesAffected",
        Some(resources)
            .filter(|resources| !resources.is_empty())
            .unwrap_or_else(|| "None".to_string()),
    );
    put(&mut vars, "alertSeverity", alert.severity_name.as_str());
    put_colors(&mut vars, "alertSeverity", alert.severity_color.as_deref());
    put(&mut vars, "alertViewLink", link.as_str());
    put(&mut vars, "isPrivateNote", "true");
    let identifier = alert.identifier();
    let told = Told {
        event_type: EVENT_ALERT_NOTE_POSTED,
        subject: format!("[Update Alert {number_str}] - {}", alert.title),
        template: "AlertOwnerNotePosted.hbs",
        sms_sentence: format!("New note posted on alert {identifier}."),
        call: call(&format!(
            "New note posted on alert {identifier}. To see the note, go to OneUptime Dashboard."
        )),
        push: OwnerPush::generic(
            format!("Alert {number_str} Note Posted: {}", alert.title),
            format!(
                "A new note has been posted on alert {number_str} in {}. Click to view details.",
                alert.project_name
            ),
            Some(&link),
        )
        .with_tag("alert-note-posted")
        .with_require_interaction(true),
        whatsapp: whatsapp(
            WhatsAppTemplateId::AlertNotePostedOwnerNotification,
            &[
                ("alert_title", alert.title.clone()),
                ("alert_link", link.clone()),
                ("alert_number", raw_number(alert.number)),
            ],
        ),
        about: NotificationAbout {
            alert_id: Some(alert.id),
            ..NotificationAbout::default()
        },
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            ALERT_FEED,
            BLUE_500,
            Sentence::NotePosted(RecordNoun::Alert, true),
            Naming::Person,
        )),
    ))
}

// ============================================================================
// Episodes
// ============================================================================

/// Which kind of episode: of incidents, or of alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Incident,
    Alert,
}

impl Side {
    fn episode_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentEpisode",
            Self::Alert => "AlertEpisode",
        }
    }

    fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    fn timeline(self) -> Timeline {
        match self {
            Self::Incident => Timeline {
                table: "IncidentEpisodeStateTimeline",
                record_column: "incidentEpisodeId",
                state_table: "IncidentState",
                state_column: "incidentStateId",
            },
            Self::Alert => Timeline {
                table: "AlertEpisodeStateTimeline",
                record_column: "alertEpisodeId",
                state_table: "AlertState",
                state_column: "alertStateId",
            },
        }
    }

    /// "Incident Episode".
    fn title(self) -> &'static str {
        match self {
            Self::Incident => "Incident Episode",
            Self::Alert => "Alert Episode",
        }
    }

    /// "incident episode".
    fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident episode",
            Self::Alert => "alert episode",
        }
    }

    /// "incident": what the episode groups.
    fn member(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Incident => "incidents/episodes",
            Self::Alert => "alerts/episodes",
        }
    }

    fn record_noun(self) -> RecordNoun {
        match self {
            Self::Incident => RecordNoun::IncidentEpisode,
            Self::Alert => RecordNoun::AlertEpisode,
        }
    }

    fn feed(self) -> FeedTable {
        match self {
            Self::Incident => INCIDENT_EPISODE_FEED,
            Self::Alert => ALERT_EPISODE_FEED,
        }
    }

    fn about(self, episode_id: Uuid) -> NotificationAbout {
        match self {
            Self::Incident => NotificationAbout {
                incident_episode_id: Some(episode_id),
                ..NotificationAbout::default()
            },
            Self::Alert => NotificationAbout {
                alert_episode_id: Some(episode_id),
                ..NotificationAbout::default()
            },
        }
    }
}

/// An episode, as its notifications read it.
struct Episode {
    id: Uuid,
    title: String,
    description: Option<String>,
    number: Option<i32>,
    with_prefix: Option<String>,
    created_at: Option<DateTime<Utc>>,
    created_by_user: Option<Uuid>,
    project_name: String,
    state_name: Option<String>,
    state_color: Option<String>,
    severity_name: Option<String>,
    severity_color: Option<String>,
}

impl Episode {
    fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    fn identifier(&self) -> String {
        numbered_identifier(&self.number_str(), self.number, &self.title)
    }

    /// `episodeNumberWithPrefix || "#" + episodeNumber`.
    fn display_number(&self) -> String {
        self.with_prefix
            .clone()
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| format!("#{}", raw_number(self.number)))
    }
}

async fn read_episode(
    pool: &PgPool,
    side: Side,
    project_id: Uuid,
    episode_id: Uuid,
) -> Result<Option<Episode>, sqlx::Error> {
    let (state_column, severity_table, severity_column) = match side {
        Side::Incident => (
            "currentIncidentStateId",
            "IncidentSeverity",
            "incidentSeverityId",
        ),
        Side::Alert => ("currentAlertStateId", "AlertSeverity", "alertSeverityId"),
    };
    let row = read_one(
        pool,
        &format!(
            r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                      e."createdAt", e."createdByUserId", p."name" AS "projectName",
                      st."name" AS "stateName", st."color" AS "stateColor",
                      sev."name" AS "sevName", sev."color" AS "sevColor"
               FROM "{table}" e
               LEFT JOIN "Project" p ON p."_id" = e."projectId"
               LEFT JOIN "{state_table}" st ON st."_id" = e."{state_column}" AND st."deletedAt" IS NULL
               LEFT JOIN "{severity_table}" sev ON sev."_id" = e."{severity_column}" AND sev."deletedAt" IS NULL
               WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
            table = side.episode_table(),
            state_table = side.state_table(),
        ),
        &[episode_id, project_id],
    )
    .await?;
    Ok(row.map(|row| Episode {
        id: episode_id,
        title: text(&row, "title").unwrap_or_default(),
        description: text(&row, "description"),
        number: number(&row, "episodeNumber"),
        with_prefix: text(&row, "episodeNumberWithPrefix"),
        created_at: moment(&row, "createdAt"),
        created_by_user: uuid(&row, "createdByUserId"),
        project_name: text(&row, "projectName").unwrap_or_default(),
        state_name: text(&row, "stateName"),
        state_color: text(&row, "stateColor"),
        severity_name: text(&row, "sevName"),
        severity_color: text(&row, "sevColor"),
    }))
}

/// The variables every episode email starts with.
fn episode_vars(
    episode: &Episode,
    link: &str,
    state_name: &str,
    state_color: Option<&str>,
) -> Map<String, Value> {
    let mut vars = Map::new();
    put(&mut vars, "episodeTitle", episode.title.as_str());
    put(&mut vars, "episodeNumber", episode.number_str());
    put(&mut vars, "projectName", episode.project_name.as_str());
    put(&mut vars, "currentState", state_name);
    put_colors(&mut vars, "currentState", state_color);
    put(
        &mut vars,
        "episodeSeverity",
        or(episode.severity_name.clone(), "Not Set"),
    );
    put_colors(
        &mut vars,
        "episodeSeverity",
        episode.severity_color.as_deref(),
    );
    put(&mut vars, "episodeViewLink", link);
    vars
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendCreatedResourceNotification`.
async fn episode_created(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(episode) = read_episode(pool, side, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        episode.state_name.as_deref().unwrap_or_default(),
        episode.state_color.as_deref(),
    );
    put(
        &mut vars,
        "episodeDescription",
        html(episode.description.as_deref()),
    );
    put(
        &mut vars,
        "declaredBy",
        declared_by(pool, episode.created_by_user, None).await,
    );
    let identifier = episode.identifier();
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_CREATED,
            "IncidentEpisodeOwnerResourceCreated.hbs",
            WhatsAppTemplateId::IncidentEpisodeCreatedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_CREATED,
            "AlertEpisodeOwnerResourceCreated.hbs",
            WhatsAppTemplateId::AlertEpisodeCreatedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[New {} {number_str}] - {}", side.title(), episode.title),
        template,
        sms_sentence: format!("New {} created: {identifier}.", side.noun()),
        call: call(&format!("New {} created: {identifier}.", side.noun())),
        push: OwnerPush::generic(
            format!("{} {number_str} Created: {}", side.title(), episode.title),
            format!(
                "A new {} {number_str} has been created in {}. Click to view details.",
                side.noun(),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-created",
            Side::Alert => "alert-episode-created",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("project_name", episode.project_name.clone()),
                ("episode_link", link.clone()),
                ("episode_number", episode.display_number()),
            ],
        ),
        about: side.about(episode.id),
    };
    let created_at = episode.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("declaredAt", created_at)]),
        Some(feed(
            side.feed(),
            YELLOW_500,
            Sentence::Created(side.record_noun()),
            Naming::Person,
        )),
    ))
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendStateChangeNotification`.
async fn episode_state_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let timeline = side.timeline();
    let Some(change) = read_state_change(pool, notice, timeline, true).await? else {
        return Ok(None);
    };
    let Some(episode) = read_episode(pool, side, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        timeline,
        episode.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let state = &change.state_name;
    let mut vars = episode_vars(&episode, &link, state, change.state_color.as_deref());
    put_previous(&mut vars, "previousState", previous.as_ref());
    put(
        &mut vars,
        "previousStateDurationText",
        previous
            .as_ref()
            .map(Previous::duration_text)
            .unwrap_or_default(),
    );
    put(
        &mut vars,
        "episodeDescription",
        html(episode.description.as_deref()),
    );
    let identifier = episode.identifier();
    let from = from_previous(previous.as_ref());
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_STATE_CHANGED,
            "IncidentEpisodeOwnerStateChanged.hbs",
            WhatsAppTemplateId::IncidentEpisodeStateChangedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_STATE_CHANGED,
            "AlertEpisodeOwnerStateChanged.hbs",
            WhatsAppTemplateId::AlertEpisodeStateChangedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!(
            "[{} {} {number_str}] - {}",
            uppercase_first(state),
            side.title(),
            episode.title
        ),
        template,
        sms_sentence: format!(
            "{} {identifier} - state changed{from} to {state}.",
            side.title()
        ),
        call: call(&format!(
            "{} {identifier} state changed{from} to {state}.",
            side.title()
        )),
        push: OwnerPush::generic(
            format!(
                "{} {number_str} State Changed: {}",
                side.title(),
                episode.title
            ),
            format!(
                "{} {number_str} state changed{from} to {state} in {}. Click to view details.",
                uppercase_first(side.noun()),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-state-changed",
            Side::Alert => "alert-episode-state-changed",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_state", state.clone()),
                ("episode_link", link.clone()),
                (
                    "episode_number",
                    prefixed_or_raw(episode.with_prefix.as_deref(), episode.number, ""),
                ),
            ],
        ),
        about: side.about(episode.id),
    };
    let changed_at = change.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("stateChangedAt", changed_at)]),
        Some(feed(
            side.feed(),
            BLUE_500,
            Sentence::StateChanged(side.record_noun(), change.state_name.clone()),
            Naming::Linked,
        )),
    ))
}

/// `IncidentEpisodeOwners/` and `AlertEpisodeOwners/SendNotePostedNotification`: an alert
/// episode's notes are all private.
async fn episode_note(
    deps: &ExecutorDeps,
    notice: &Notice,
    side: Side,
    is_private: bool,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let (table, record_column) = match (side, is_private) {
        (Side::Incident, false) => ("IncidentEpisodePublicNote", "incidentEpisodeId"),
        (Side::Incident, true) => ("IncidentEpisodeInternalNote", "incidentEpisodeId"),
        (Side::Alert, _) => ("AlertEpisodeInternalNote", "alertEpisodeId"),
    };
    let Some((episode_id, note)) =
        read_note(pool, notice, table, record_column, !is_private).await?
    else {
        return Ok(None);
    };
    let Some(episode) = read_episode(pool, side, notice.project_id, episode_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        episode.state_name.as_deref().unwrap_or_default(),
        episode.state_color.as_deref(),
    );
    put(&mut vars, "note", html(note.as_deref()));
    if is_private {
        put(&mut vars, "isPrivateNote", "true");
    }
    let identifier = episode.identifier();
    let (event_type, template, whatsapp_id) = match side {
        Side::Incident => (
            EVENT_INCIDENT_EPISODE_NOTE_POSTED,
            "IncidentEpisodeOwnerNotePosted.hbs",
            WhatsAppTemplateId::IncidentEpisodeNotePostedOwnerNotification,
        ),
        Side::Alert => (
            EVENT_ALERT_EPISODE_NOTE_POSTED,
            "AlertEpisodeOwnerNotePosted.hbs",
            WhatsAppTemplateId::AlertEpisodeNotePostedOwnerNotification,
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[Update {} {number_str}] - {}", side.title(), episode.title),
        template,
        sms_sentence: format!("New note posted on {} {identifier}.", side.noun()),
        call: call(&format!(
            "New note posted on {} {identifier}. To see the note, go to OneUptime Dashboard.",
            side.noun()
        )),
        push: OwnerPush::generic(
            format!(
                "{} {number_str} Note Posted: {}",
                side.title(),
                episode.title
            ),
            format!(
                "A new note has been posted on {} {number_str} in {}. Click to view details.",
                side.noun(),
                episode.project_name
            ),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-episode-note-posted",
            Side::Alert => "alert-episode-note-posted",
        })
        .with_require_interaction(true),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_link", link.clone()),
                (
                    "episode_number",
                    prefixed_or_raw(episode.with_prefix.as_deref(), episode.number, ""),
                ),
            ],
        ),
        about: side.about(episode.id),
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            side.feed(),
            BLUE_500,
            Sentence::NotePosted(side.record_noun(), is_private),
            Naming::Person,
        )),
    ))
}

/// One member of an episode's batch: the record added, and when.
#[derive(Debug, Clone)]
pub(crate) struct BatchMember {
    /// The member row.
    pub id: Uuid,
    /// The incident or alert added.
    pub record_id: Uuid,
    /// When it was added (`addedAt || createdAt`).
    pub added_at: Option<DateTime<Utc>>,
    /// When its row was made, which orders the batch.
    pub created_at: Option<DateTime<Utc>>,
}

/// The table of an episode's members, the column naming the episode, the one naming the
/// record added, and the column saying its owners were told.
pub(crate) fn member_columns(
    kind: OwnerNotificationKind,
) -> (&'static str, &'static str, &'static str, &'static str) {
    if kind == OwnerNotificationKind::AlertEpisodeAlertAdded {
        (
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            "isOwnerNotifiedOfAlertAdded",
        )
    } else {
        (
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            "isOwnerNotifiedOfIncidentAdded",
        )
    }
}

/// Members in the order a batch keeps them (`inBatchOrder`): by when their row was made, then
/// by id.
pub(crate) fn in_batch_order(members: &mut [BatchMember]) {
    members.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });
}

/// The batch a notification is of, read again (`readBatch`): `size` of the episode's told
/// members, from its first on.
async fn read_batch(pool: &PgPool, notice: &Notice) -> Result<Vec<BatchMember>, sqlx::Error> {
    let (table, episode_column, record_column, told_column) = member_columns(notice.kind);
    let first: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "createdAt" FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(notice.event_id)
    .fetch_optional(pool)
    .await?;
    let Some(Some(first_at)) = first else {
        return Ok(Vec::new());
    };
    let size = usize::try_from(notice.occurrence.max(0)).unwrap_or(0);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "{record_column}" AS "recordId", COALESCE("addedAt", "createdAt") AS "addedAt",
                  "createdAt"
           FROM "{table}"
           WHERE "{episode_column}" = $1 AND "{told_column}" = TRUE AND "createdAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $3"#
    )))
    .bind(notice.resource_id)
    .bind(first_at)
    .bind(i64::try_from(size.saturating_mul(2).saturating_add(10)).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let mut members: Vec<BatchMember> = rows
        .iter()
        .filter_map(|row| {
            Some(BatchMember {
                id: uuid(row, "_id")?,
                record_id: uuid(row, "recordId")?,
                added_at: moment(row, "addedAt"),
                created_at: moment(row, "createdAt"),
            })
        })
        .collect();
    in_batch_order(&mut members);
    let Some(from) = members
        .iter()
        .position(|member| member.id == notice.event_id)
    else {
        return Ok(Vec::new());
    };
    Ok(members.into_iter().skip(from).take(size).collect())
}

/// What a batch's notification says, read from its members (`notifyOwnersOfIncidentsAdded`,
/// `notifyOwnersOfAlertsAdded`); none when the episode or every record added is gone.
pub(crate) async fn prepare_batch(
    deps: &ExecutorDeps,
    notice: &Notice,
    members: &[BatchMember],
) -> Result<Option<Prepared>, sqlx::Error> {
    let side = if notice.kind == OwnerNotificationKind::AlertEpisodeAlertAdded {
        Side::Alert
    } else {
        Side::Incident
    };
    let pool = &deps.pool;
    if members.is_empty() {
        return Ok(None);
    }
    let Some(episode) = read_episode(pool, side, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let (record_table, number_column, prefix_column, severity_table, severity_column, path) =
        match side {
            Side::Incident => (
                "Incident",
                "incidentNumber",
                "incidentNumberWithPrefix",
                "IncidentSeverity",
                "incidentSeverityId",
                "incidents",
            ),
            Side::Alert => (
                "Alert",
                "alertNumber",
                "alertNumberWithPrefix",
                "AlertSeverity",
                "alertSeverityId",
                "alerts",
            ),
        };
    let ids: Vec<Uuid> = members.iter().map(|member| member.record_id).collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."_id", r."title", COALESCE(r."isPrivate", FALSE) AS "isPrivate",
                  r."{number_column}" AS "number", r."{prefix_column}" AS "numberWithPrefix",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "{record_table}" r
           LEFT JOIN "{severity_table}" sev ON sev."_id" = r."{severity_column}" AND sev."deletedAt" IS NULL
           WHERE r."_id" = ANY($1) AND r."deletedAt" IS NULL"#
    )))
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let added_at: HashMap<Uuid, Option<DateTime<Utc>>> = members
        .iter()
        .map(|member| (member.record_id, member.added_at))
        .collect();
    // Oldest first, so the newest is at the bottom.
    let mut records: Vec<&PgRow> = rows.iter().collect();
    records.sort_by_key(|row| {
        uuid(row, "_id")
            .and_then(|id| added_at.get(&id).copied().flatten())
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    });
    let count = records.len();
    let member = side.member();
    let (title_key, number_key, severity_key, link_key, list_key) = match side {
        Side::Incident => (
            "incidentTitle",
            "incidentNumber",
            "incidentSeverity",
            "incidentViewLink",
            "incidents",
        ),
        Side::Alert => (
            "alertTitle",
            "alertNumber",
            "alertSeverity",
            "alertViewLink",
            "alerts",
        ),
    };
    let mut items = Vec::new();
    for row in records.iter().take(MEMBERS_IN_EMAIL_AT_MOST) {
        let Some(id) = uuid(row, "_id") else {
            continue;
        };
        let mut item = Map::new();
        put(
            &mut item,
            number_key,
            number_label(
                text(row, "numberWithPrefix").as_deref(),
                number(row, "number"),
            ),
        );
        put(&mut item, severity_key, or(text(row, "sevName"), "Not Set"));
        put_colors(&mut item, severity_key, text(row, "sevColor").as_deref());
        put(&mut item, link_key, link(deps, notice.project_id, path, id));
        // A private record's title never goes into the email, whoever reads it.
        if row.try_get::<bool, _>("isPrivate").unwrap_or(false) {
            put(&mut item, "isPrivate", "true");
        } else {
            put(&mut item, title_key, text(row, "title").unwrap_or_default());
        }
        let when = added_at
            .get(&id)
            .copied()
            .flatten()
            .unwrap_or_else(Utc::now);
        items.push((item, when));
    }
    let remaining = count.saturating_sub(MEMBERS_IN_EMAIL_AT_MOST);
    let link = link(deps, notice.project_id, side.path(), episode.id);
    let number_str = episode.number_str();
    let mut vars = episode_vars(
        &episode,
        &link,
        &or(episode.state_name.clone(), "Not Set"),
        episode.state_color.as_deref(),
    );
    let (count_key, label_key) = match side {
        Side::Incident => ("incidentCount", "incidentCountLabel"),
        Side::Alert => ("alertCount", "alertCountLabel"),
    };
    put(&mut vars, count_key, count.to_string());
    put(
        &mut vars,
        label_key,
        if count == 1 {
            member.to_string()
        } else {
            format!("{member}s")
        },
    );
    put(&mut vars, "remainingCount", remaining.to_string());
    put(
        &mut vars,
        "hasMore",
        if remaining > 0 { "true" } else { "false" },
    );
    let label = if count == 1 {
        format!("1 new {member}")
    } else {
        format!("{count} new {member}s")
    };
    let summary = if count == 1 {
        format!(
            "1 new {member} was added to {} {number_str} ({}).",
            side.noun(),
            episode.title
        )
    } else {
        format!(
            "{count} new {member}s were added to {} {number_str} ({}).",
            side.noun(),
            episode.title
        )
    };
    let (event_type, template, whatsapp_id, count_param) = match side {
        Side::Incident => (
            EVENT_INCIDENT_ADDED_TO_EPISODE,
            "IncidentEpisodeOwnerIncidentAdded.hbs",
            WhatsAppTemplateId::IncidentAddedToEpisodeOwnerNotification,
            "incident_count",
        ),
        Side::Alert => (
            EVENT_ALERT_ADDED_TO_EPISODE,
            "AlertEpisodeOwnerAlertAdded.hbs",
            WhatsAppTemplateId::AlertAddedToEpisodeOwnerNotification,
            "alert_count",
        ),
    };
    let told = Told {
        event_type,
        subject: format!("[Episode {number_str}] {label} added - {}", episode.title),
        template,
        sms_sentence: summary.clone(),
        call: call(&summary),
        push: OwnerPush::generic(
            format!("{label} added to Episode {number_str}"),
            format!("{summary} Click to view the episode."),
            Some(&link),
        )
        .with_tag(match side {
            Side::Incident => "incident-added-to-episode",
            Side::Alert => "alert-added-to-episode",
        }),
        whatsapp: whatsapp(
            whatsapp_id,
            &[
                ("episode_title", episode.title.clone()),
                ("episode_number", episode.display_number()),
                ("episode_link", link.clone()),
                (count_param, count.to_string()),
            ],
        ),
        about: side.about(episode.id),
    };
    let mut words = words(told, vars, Vec::new());
    words.listed = Some(Listed {
        key: list_key,
        items,
    });
    let told_of = if count == 1 {
        format!("1 {member}")
    } else {
        format!("{count} {member}s")
    };
    Ok(Prepared::same(
        words,
        Some(feed(
            side.feed(),
            YELLOW_500,
            Sentence::MembersAdded(member, u64::try_from(count).unwrap_or(0)),
            Naming::ToldOf(told_of),
        )),
    ))
}

/// `IncidentEpisodeOwners/SendIncidentAddedNotification`, `AlertEpisodeOwners/
/// SendAlertAddedNotification`, read again from the batch's first member and its size.
async fn members_added(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let members = read_batch(&deps.pool, notice).await?;
    prepare_batch(deps, notice, &members).await
}

// ============================================================================
// Scheduled maintenance
// ============================================================================

struct Maintenance {
    id: Uuid,
    title: String,
    description: Option<String>,
    number: Option<i32>,
    with_prefix: Option<String>,
    project_name: String,
    state_name: String,
    state_color: Option<String>,
}

impl Maintenance {
    fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    fn identifier(&self) -> String {
        numbered_identifier(&self.number_str(), self.number, &self.title)
    }

    /// `numberWithPrefix || number?.toString() ?? "N/A"`.
    fn whatsapp_number(&self) -> String {
        prefixed_or_raw(self.with_prefix.as_deref(), self.number, "N/A")
    }

    /// The variables every maintenance email starts with, in `state`.
    fn vars(&self, state_name: &str, state_color: Option<&str>) -> Map<String, Value> {
        let mut vars = Map::new();
        put(&mut vars, "scheduledMaintenanceTitle", self.title.as_str());
        put(&mut vars, "scheduledMaintenanceNumber", self.number_str());
        put(&mut vars, "projectName", self.project_name.as_str());
        put(&mut vars, "currentState", state_name);
        put_colors(&mut vars, "currentState", state_color);
        vars
    }
}

async fn read_maintenance(
    pool: &PgPool,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Maintenance>, sqlx::Error> {
    let row = read_one(
        pool,
        r#"SELECT sm."title", sm."description", sm."scheduledMaintenanceNumber",
                  sm."scheduledMaintenanceNumberWithPrefix", p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor"
           FROM "ScheduledMaintenance" sm
           LEFT JOIN "Project" p ON p."_id" = sm."projectId"
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        &[id, project_id],
    )
    .await?;
    Ok(row.map(|row| Maintenance {
        id,
        title: text(&row, "title").unwrap_or_default(),
        description: text(&row, "description"),
        number: number(&row, "scheduledMaintenanceNumber"),
        with_prefix: text(&row, "scheduledMaintenanceNumberWithPrefix"),
        project_name: text(&row, "projectName").unwrap_or_default(),
        state_name: text(&row, "stateName").unwrap_or_default(),
        state_color: text(&row, "stateColor"),
    }))
}

const MAINTENANCE_PATH: &str = "scheduled-maintenance-events";

fn maintenance_about(id: Uuid) -> NotificationAbout {
    NotificationAbout {
        scheduled_maintenance_id: Some(id),
        ..NotificationAbout::default()
    }
}

/// `ScheduledMaintenanceOwners/SendCreatedResourceNotification`.
async fn maintenance_created(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let Some(event) = read_maintenance(&deps.pool, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, MAINTENANCE_PATH, event.id);
    let mut vars = event.vars(&event.state_name, event.state_color.as_deref());
    put(
        &mut vars,
        "scheduledMaintenanceDescription",
        html(event.description.as_deref()),
    );
    put(&mut vars, "scheduledMaintenanceViewLink", link.as_str());
    let number_str = event.number_str();
    let identifier = event.identifier();
    let told = Told {
        event_type: EVENT_SCHEDULED_MAINTENANCE_CREATED,
        subject: format!(
            "[Created Scheduled Maintenance {number_str}] - {}",
            event.title
        ),
        template: "ScheduledMaintenanceOwnerResourceCreated.hbs",
        sms_sentence: format!("New maintenance event created - {identifier}."),
        call: call(&format!(
            "New maintenance event created {identifier}. To view this event, go to OneUptime Dashboard."
        )),
        push: OwnerPush::generic(
            format!("Scheduled Maintenance {number_str} Created"),
            format!("New maintenance event created: {identifier}. Click to view details."),
            Some(&link),
        )
        .with_tag("scheduled-maintenance-created"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::ScheduledMaintenanceCreatedOwnerNotification,
            &[
                ("event_title", event.title.clone()),
                ("maintenance_link", link.clone()),
                ("event_number", event.whatsapp_number()),
            ],
        ),
        about: maintenance_about(event.id),
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            SCHEDULED_MAINTENANCE_FEED,
            YELLOW_500,
            Sentence::Created(RecordNoun::MaintenanceEvent),
            Naming::Person,
        )),
    ))
}

const MAINTENANCE_TIMELINE: Timeline = Timeline {
    table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    state_table: "ScheduledMaintenanceState",
    state_column: "scheduledMaintenanceStateId",
};

/// `ScheduledMaintenanceOwners/SendStateChangeNotification`.
async fn maintenance_state_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(change) = read_state_change(pool, notice, MAINTENANCE_TIMELINE, false).await? else {
        return Ok(None);
    };
    let Some(event) = read_maintenance(pool, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        MAINTENANCE_TIMELINE,
        event.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, MAINTENANCE_PATH, event.id);
    let state = &change.state_name;
    let mut vars = event.vars(state, change.state_color.as_deref());
    put_previous(&mut vars, "previousState", previous.as_ref());
    put(
        &mut vars,
        "previousStateDurationText",
        previous
            .as_ref()
            .map(Previous::duration_text)
            .unwrap_or_default(),
    );
    put(
        &mut vars,
        "scheduledMaintenanceDescription",
        html(event.description.as_deref()),
    );
    put(&mut vars, "scheduledMaintenanceViewLink", link.as_str());
    let number_str = event.number_str();
    let identifier = event.identifier();
    let from = from_previous(previous.as_ref());
    let told = Told {
        event_type: EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
        subject: format!(
            "[{} Scheduled Maintenance {number_str}] - {}",
            uppercase_first(state),
            event.title
        ),
        template: "ScheduledMaintenanceOwnerStateChanged.hbs",
        sms_sentence: format!(
            "Maintenance event - {identifier}, state changed{from} to {state}."
        ),
        call: call(&format!(
            "Maintenance event {identifier} state changed{from} to {state}. To view this event, go to OneUptime Dashboard."
        )),
        push: OwnerPush::generic(
            format!("Scheduled Maintenance {number_str} State Changed"),
            format!(
                "Maintenance event {identifier} state changed{from} to {state}. Click to view details."
            ),
            Some(&link),
        )
        .with_tag("scheduled-maintenance-state-changed"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::ScheduledMaintenanceStateChangedOwnerNotification,
            &[
                ("event_title", event.title.clone()),
                ("event_state", state.clone()),
                ("maintenance_link", link.clone()),
                ("event_number", event.whatsapp_number()),
            ],
        ),
        about: maintenance_about(event.id),
    };
    // A maintenance event's state changes say when the state started.
    let changed_at = change
        .starts_at
        .or(change.created_at)
        .unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("stateChangedAt", changed_at)]),
        Some(feed(
            SCHEDULED_MAINTENANCE_FEED,
            BLUE_500,
            Sentence::StateChanged(RecordNoun::MaintenanceEvent, change.state_name.clone()),
            Naming::Linked,
        )),
    ))
}

/// `ScheduledMaintenanceOwners/SendNotePostedNotification`.
async fn maintenance_note(
    deps: &ExecutorDeps,
    notice: &Notice,
    is_private: bool,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let table = if is_private {
        "ScheduledMaintenanceInternalNote"
    } else {
        "ScheduledMaintenancePublicNote"
    };
    let Some((event_id, note)) =
        read_note(pool, notice, table, "scheduledMaintenanceId", !is_private).await?
    else {
        return Ok(None);
    };
    let Some(event) = read_maintenance(pool, notice.project_id, event_id).await? else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, MAINTENANCE_PATH, event.id);
    let mut vars = event.vars(&event.state_name, event.state_color.as_deref());
    put(&mut vars, "note", html(note.as_deref()));
    put(&mut vars, "scheduledMaintenanceViewLink", link.as_str());
    if is_private {
        put(&mut vars, "isPrivateNote", "true");
    }
    let number_str = event.number_str();
    let identifier = event.identifier();
    let told = Told {
        event_type: EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
        subject: format!(
            "[Update Scheduled Maintenance {number_str}] - {}",
            event.title
        ),
        template: "ScheduledMaintenanceOwnerNotePosted.hbs",
        sms_sentence: format!("New note posted on maintenance event - {identifier}."),
        call: call(&format!(
            "New note posted on maintenance event {identifier}. To view this note, go to OneUptime Dashboard."
        )),
        push: OwnerPush::generic(
            format!("Scheduled Maintenance {number_str} Note Posted"),
            format!("New note posted on maintenance event: {identifier}. Click to view details."),
            Some(&link),
        )
        .with_tag("scheduled-maintenance-note-posted"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::ScheduledMaintenanceNotePostedOwnerNotification,
            &[
                ("event_title", event.title.clone()),
                ("maintenance_link", link.clone()),
                ("event_number", event.whatsapp_number()),
            ],
        ),
        about: maintenance_about(event.id),
    };
    Ok(Prepared::same(
        words(told, vars, Vec::new()),
        Some(feed(
            SCHEDULED_MAINTENANCE_FEED,
            BLUE_500,
            Sentence::NotePosted(RecordNoun::MaintenanceEvent, is_private),
            Naming::Person,
        )),
    ))
}

// ============================================================================
// Monitors and status pages: no feed item (Node's `writesFeedItem: false`)
// ============================================================================

struct Monitor {
    id: Uuid,
    name: Option<String>,
    description: Option<String>,
    monitor_type: Option<String>,
    steps: Option<Value>,
    project_name: String,
    status_name: String,
    status_color: Option<String>,
}

async fn read_monitor(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
) -> Result<Option<Monitor>, sqlx::Error> {
    let row = read_one(
        pool,
        r#"SELECT m."name", m."description", m."monitorType", m."monitorSteps",
                  p."name" AS "projectName",
                  ms."name" AS "statusName", ms."color" AS "statusColor"
           FROM "Monitor" m
           LEFT JOIN "Project" p ON p."_id" = m."projectId"
           LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
        &[monitor_id, project_id],
    )
    .await?;
    Ok(row.map(|row| Monitor {
        id: monitor_id,
        name: text(&row, "name"),
        description: text(&row, "description"),
        monitor_type: text(&row, "monitorType"),
        steps: row
            .try_get::<Option<Value>, _>("monitorSteps")
            .ok()
            .flatten(),
        project_name: text(&row, "projectName").unwrap_or_default(),
        status_name: text(&row, "statusName").unwrap_or_default(),
        status_color: text(&row, "statusColor"),
    }))
}

/// `getMonitorDestinationInfo`'s three variables.
fn put_destination(vars: &mut Map<String, Value>, monitor: &Monitor) {
    let destination =
        monitor_destination_info(monitor.monitor_type.as_deref(), monitor.steps.as_ref());
    put(vars, "monitorDestination", destination.monitor_destination);
    put(vars, "requestType", destination.request_type);
    put(vars, "monitorType", destination.monitor_type);
}

fn monitor_about(id: Uuid) -> NotificationAbout {
    NotificationAbout {
        monitor_id: Some(id),
        ..NotificationAbout::default()
    }
}

/// `MonitorOwners/SendCreatedResourceNotification`.
async fn monitor_created(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let Some(monitor) = read_monitor(&deps.pool, notice.project_id, notice.resource_id).await?
    else {
        return Ok(None);
    };
    let link = link(deps, notice.project_id, "monitors", monitor.id);
    let name = monitor.name.clone().unwrap_or_default();
    let mut vars = Map::new();
    put(&mut vars, "monitorName", name.as_str());
    put(&mut vars, "projectName", monitor.project_name.as_str());
    put(&mut vars, "currentStatus", monitor.status_name.as_str());
    put_colors(&mut vars, "currentStatus", monitor.status_color.as_deref());
    put(
        &mut vars,
        "monitorDescription",
        html(monitor.description.as_deref()),
    );
    put(&mut vars, "monitorViewLink", link.as_str());
    put_destination(&mut vars, &monitor);
    let told = Told {
        event_type: EVENT_MONITOR_CREATED,
        subject: format!("[Created Monitor] {name}"),
        template: "MonitorOwnerResourceCreated.hbs",
        sms_sentence: format!("New monitor created - {name}."),
        call: call(&format!("New monitor was created {name}.")),
        push: push_monitor_created(&name, &monitor.id.to_string()),
        whatsapp: whatsapp(
            WhatsAppTemplateId::MonitorCreatedOwnerNotification,
            &[
                ("monitor_name", name.clone()),
                ("monitor_link", link.clone()),
            ],
        ),
        about: monitor_about(monitor.id),
    };
    Ok(Prepared::same(words(told, vars, Vec::new()), None))
}

const MONITOR_TIMELINE: Timeline = Timeline {
    table: "MonitorStatusTimeline",
    record_column: "monitorId",
    state_table: "MonitorStatus",
    state_column: "monitorStatusId",
};

/// `MonitorOwners/SendStatusChangeNotification`.
async fn monitor_status_changed(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let pool = &deps.pool;
    let Some(change) = read_state_change(pool, notice, MONITOR_TIMELINE, true).await? else {
        return Ok(None);
    };
    let Some(monitor) = read_monitor(pool, notice.project_id, change.record_id).await? else {
        return Ok(None);
    };
    let previous = previous_state(
        pool,
        MONITOR_TIMELINE,
        monitor.id,
        change.starts_at,
        change.created_at,
    )
    .await;
    let link = link(deps, notice.project_id, "monitors", monitor.id);
    let name = monitor
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Monitor".to_string());
    let status = &change.state_name;
    let previous_name = previous.as_ref().map(Previous::name).unwrap_or_default();
    let duration_text = previous
        .as_ref()
        .map(Previous::duration_text)
        .unwrap_or_default();
    let change_line = if previous_name.is_empty() {
        status.clone()
    } else {
        format!("{previous_name} → {status}")
    };
    let root_cause = plain(change.root_cause.as_deref());
    let preheader = email_preheader::build([
        Some(change_line.as_str()),
        Some(duration_text.as_str()),
        Some(root_cause.as_str()),
        Some(monitor.project_name.as_str()),
    ]);
    let mut vars = Map::new();
    put(
        &mut vars,
        "monitorName",
        monitor.name.clone().unwrap_or_default(),
    );
    put(&mut vars, "projectName", monitor.project_name.as_str());
    put(&mut vars, "preheader", preheader);
    put(&mut vars, "currentStatus", status.as_str());
    put_colors(&mut vars, "currentStatus", change.state_color.as_deref());
    put_previous(&mut vars, "previousStatus", previous.as_ref());
    put(&mut vars, "previousStatusDurationText", duration_text);
    put(
        &mut vars,
        "monitorDescription",
        html(monitor.description.as_deref()),
    );
    put(&mut vars, "monitorViewLink", link.as_str());
    put(&mut vars, "rootCause", html(change.root_cause.as_deref()));
    put_destination(&mut vars, &monitor);
    let from = from_previous(previous.as_ref());
    let told = Told {
        event_type: EVENT_MONITOR_STATUS_CHANGED,
        subject: format!("[{status} Monitor] {name}"),
        template: "MonitorOwnerStatusChanged.hbs",
        sms_sentence: format!("{name} status changed{from} to {status}."),
        // Node's says it with two spaces before "To unsubscribe".
        call: format!(
            "This is a message from OneUptime. {name} status changed{from} to {status}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push: push_monitor_status_changed(
            &name,
            &monitor.project_name,
            status,
            Some(previous_name.as_str()).filter(|name| !name.is_empty()),
            &link,
            &monitor.id.to_string(),
            &notice.project_id.to_string(),
        ),
        whatsapp: whatsapp(
            WhatsAppTemplateId::MonitorStatusChangedOwnerNotification,
            &[
                ("monitor_name", name.clone()),
                ("monitor_status", status.clone()),
                ("monitor_link", link.clone()),
            ],
        ),
        about: monitor_about(monitor.id),
    };
    let changed_at = change.created_at.unwrap_or_else(Utc::now);
    Ok(Prepared::same(
        words(told, vars, vec![("statusChangedAt", changed_at)]),
        None,
    ))
}

/// `StatusPageOwners/SendCreatedResourceNotification`.
async fn status_page_created(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let row = read_one(
        &deps.pool,
        r#"SELECT sp."name", sp."description", p."name" AS "projectName"
           FROM "StatusPage" sp
           LEFT JOIN "Project" p ON p."_id" = sp."projectId"
           WHERE sp."_id" = $1 AND sp."projectId" = $2 AND sp."deletedAt" IS NULL"#,
        &[notice.resource_id, notice.project_id],
    )
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let page_id = notice.resource_id;
    let name = text(&row, "name").unwrap_or_default();
    let link = link(deps, notice.project_id, "status-pages", page_id);
    let mut vars = Map::new();
    put(&mut vars, "statusPageName", name.as_str());
    put(
        &mut vars,
        "projectName",
        text(&row, "projectName").unwrap_or_default(),
    );
    put(
        &mut vars,
        "statusPageDescription",
        html(text(&row, "description").as_deref()),
    );
    put(&mut vars, "statusPageViewLink", link.as_str());
    let told = Told {
        event_type: EVENT_STATUS_PAGE_CREATED,
        subject: format!("[Created Status Page] {name}"),
        template: "StatusPageOwnerResourceCreated.hbs",
        sms_sentence: format!("New status page created - {name}."),
        // Node's says it with two spaces after each sentence.
        call: format!(
            "This is a message from OneUptime.  New status page created {name}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push: OwnerPush::generic(
            "Status Page Created",
            format!("New status page created: {name}. Click to view details."),
            Some(&link),
        )
        .with_tag("status-page-created"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::StatusPageCreatedOwnerNotification,
            &[
                ("status_page_name", name.clone()),
                ("status_page_link", link.clone()),
            ],
        ),
        about: NotificationAbout {
            status_page_id: Some(page_id),
            ..NotificationAbout::default()
        },
    };
    Ok(Prepared::same(words(told, vars, Vec::new()), None))
}

/// Whom an announcement tells (`readRecipients`): each owner of each of its status pages - or
/// the project's owners for a page that has none - with the first of its pages they own, and
/// whether they are told as one of its owners.
#[derive(Debug, Clone)]
pub(crate) struct Recipient {
    /// The owner.
    pub user_id: Uuid,
    /// The status page they are told of: its id and name.
    pub page: (Uuid, String),
    /// Whether they own it, rather than the project.
    pub is_owner: bool,
}

/// An announcement's status pages, in order.
async fn announcement_pages(
    pool: &PgPool,
    announcement_id: Uuid,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT sp."_id", COALESCE(sp."name", '')
           FROM "AnnouncementStatusPage" asp
           INNER JOIN "StatusPage" sp ON sp."_id" = asp."statusPageId" AND sp."deletedAt" IS NULL
           WHERE asp."announcementId" = $1
           ORDER BY sp."name" ASC, sp."_id" ASC"#,
    )
    .bind(announcement_id)
    .fetch_all(pool)
    .await
}

/// `readRecipients`.
pub(crate) async fn announcement_recipients(
    pool: &PgPool,
    project_id: Uuid,
    announcement_id: Uuid,
) -> Result<Vec<Recipient>, sqlx::Error> {
    let mut recipients: Vec<Recipient> = Vec::new();
    let mut seen = HashSet::new();
    let mut project_owners: Option<Vec<Uuid>> = None;
    for page in announcement_pages(pool, announcement_id).await? {
        let (owners, _) = resolve_resource_owners(
            pool,
            project_id,
            "StatusPageOwnerUser",
            "StatusPageOwnerTeam",
            "statusPageId",
            page.0,
            false,
        )
        .await?;
        let (owners, is_owner) = if owners.is_empty() {
            let owners = match &project_owners {
                Some(owners) => owners.clone(),
                None => {
                    let owners = resolve_project_owner_user_ids(pool, project_id).await?;
                    project_owners = Some(owners.clone());
                    owners
                }
            };
            (owners, false)
        } else {
            (owners, true)
        };
        for user_id in owners {
            if seen.insert(user_id) {
                recipients.push(Recipient {
                    user_id,
                    page: page.clone(),
                    is_owner,
                });
            }
        }
    }
    Ok(recipients)
}

/// What an announcement tells an owner of `page` (`notifyOwnersOfAnnouncement`).
fn announcement_words(
    deps: &ExecutorDeps,
    project_id: Uuid,
    announcement_id: Uuid,
    title: &str,
    description: Option<&str>,
    page: &(Uuid, String),
    is_owner: Option<bool>,
) -> Words {
    let (page_id, page_name) = page;
    let link = link(deps, project_id, "status-pages", *page_id);
    let mut vars = Map::new();
    put(&mut vars, "statusPageName", page_name.as_str());
    put(&mut vars, "announcementTitle", title);
    put(&mut vars, "announcementDescription", html(description));
    let told = Told {
        event_type: EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
        subject: format!("[Announcement] {title}"),
        template: "StatusPageOwnerAnnouncementPosted.hbs",
        sms_sentence: format!("New announcement posted on Status Page {page_name} - {title}."),
        // Node's says it with two spaces after each sentence.
        call: format!(
            "This is a message from OneUptime.  New announcement posted on Status Page {page_name}, {title}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        ),
        push: OwnerPush::generic(
            "Status Page Announcement Created",
            format!(
                "New announcement posted on status page {page_name}: {title}. Click to view details."
            ),
            Some(&link),
        )
        .with_tag("status-page-announcement-created"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::StatusPageAnnouncementCreatedOwnerNotification,
            &[
                ("status_page_name", page_name.clone()),
                ("announcement_title", title.to_string()),
                ("status_page_link", link.clone()),
            ],
        ),
        about: NotificationAbout {
            status_page_announcement_id: Some(announcement_id),
            ..NotificationAbout::default()
        },
    };
    let mut words = words(told, vars, Vec::new());
    words.is_owner = is_owner;
    words
}

/// `StatusPageOwners/SendAnnouncementCreatedNotification`, its recipients read again.
async fn announcement(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
    let recipients =
        announcement_recipients(&deps.pool, notice.project_id, notice.resource_id).await?;
    prepare_announcement(deps, notice, &recipients).await
}

/// What an announcement tells each of `recipients`, and anyone else of its first page; none
/// when it is gone.
pub(crate) async fn prepare_announcement(
    deps: &ExecutorDeps,
    notice: &Notice,
    recipients: &[Recipient],
) -> Result<Option<Prepared>, sqlx::Error> {
    let row = read_one(
        &deps.pool,
        r#"SELECT "title", "description" FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        &[notice.resource_id, notice.project_id],
    )
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let title = text(&row, "title").unwrap_or_default();
    let description = text(&row, "description");
    let owners = recipients
        .iter()
        .map(|recipient| {
            (
                recipient.user_id,
                announcement_words(
                    deps,
                    notice.project_id,
                    notice.resource_id,
                    &title,
                    description.as_deref(),
                    &recipient.page,
                    Some(recipient.is_owner),
                ),
            )
        })
        .collect();
    let otherwise = announcement_pages(&deps.pool, notice.resource_id)
        .await?
        .first()
        .map(|page| {
            Box::new(announcement_words(
                deps,
                notice.project_id,
                notice.resource_id,
                &title,
                description.as_deref(),
                page,
                None,
            ))
        });
    Ok(Some(Prepared {
        says: Says::ByOwner { owners, otherwise },
        feed: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_named_as_node_names_them() {
        assert_eq!(
            record_identifier(Some("INC-7"), Some(7), "DB"),
            "INC-7 (DB)"
        );
        assert_eq!(record_identifier(None, Some(7), "DB"), "#7 (DB)");
        assert_eq!(record_identifier(None, None, "DB"), "DB");
        assert_eq!(
            numbered_identifier("#3", Some(3), "Upgrade"),
            "#3 (Upgrade)"
        );
        assert_eq!(numbered_identifier("", None, "Upgrade"), "Upgrade");
        assert_eq!(hash_number(Some(7)), "#7");
        assert_eq!(hash_number(None), "");
        assert_eq!(prefixed_or_raw(Some("SM-3"), Some(3), "N/A"), "SM-3");
        assert_eq!(prefixed_or_raw(None, Some(3), "N/A"), "3");
        assert_eq!(prefixed_or_raw(None, None, "N/A"), "N/A");
    }

    #[test]
    fn an_inline_preheader_keeps_the_parts_that_say_something_cut_to_160() {
        assert_eq!(
            inline_preheader(&["Resolved", "", "Was Firing for 3\u{a0}minutes"]),
            "Resolved · Was Firing for 3\u{a0}minutes"
        );
        let long = "a".repeat(200);
        assert_eq!(inline_preheader(&[&long]).len(), 160);
        assert_eq!(inline_preheader(&["", ""]), "");
    }

    #[test]
    fn a_previous_state_says_how_long_it_lasted() {
        let previous = Previous {
            state: Some(("Firing".to_string(), Some("#ef4444".to_string()))),
            duration: "3\u{a0}minutes".to_string(),
        };
        assert_eq!(previous.duration_text(), "Was Firing for 3\u{a0}minutes");
        assert_eq!(from_previous(Some(&previous)), " from Firing");
        assert_eq!(from_previous(None), "");
        let gone = Previous {
            state: None,
            duration: "3\u{a0}minutes".to_string(),
        };
        assert_eq!(gone.duration_text(), "");
        assert_eq!(from_previous(Some(&gone)), "");
    }

    #[test]
    fn a_batch_is_ordered_by_when_its_rows_were_made_then_by_id() {
        let at = Utc::now();
        let (a, b) = (Uuid::from_u128(2), Uuid::from_u128(1));
        let mut members = vec![
            BatchMember {
                id: a,
                record_id: a,
                added_at: None,
                created_at: Some(at),
            },
            BatchMember {
                id: b,
                record_id: b,
                added_at: None,
                created_at: Some(at),
            },
        ];
        in_batch_order(&mut members);
        assert_eq!(members[0].id, b);
    }
}
