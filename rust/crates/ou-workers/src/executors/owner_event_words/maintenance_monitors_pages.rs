//! Scheduled maintenance, monitor, status page, and announcement owner wording.

use super::incidents_and_alerts::*;
use super::*;
use crate::executors::owner_added::{number, number_label, put, put_colors, text};
use crate::executors::owner_events::{Naming, Notice, Says, Sentence, Words};
use crate::executors::owner_notifications::{
    load_user_locale_prefs, resolve_project_owner_user_ids, resolve_resource_owners,
    UserLocalePrefs,
};
use crate::executors::support::ExecutorDeps;
use crate::monitor_destination::monitor_destination_info;
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::owner_words::{
    call, push_monitor_created, push_monitor_status_changed, uppercase_first, OwnerPush, RecordNoun,
};
use crate::user_notifications::{
    NotificationAbout, EVENT_MONITOR_CREATED, EVENT_MONITOR_STATUS_CHANGED,
    EVENT_SCHEDULED_MAINTENANCE_CREATED, EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
    EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED, EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
    EVENT_STATUS_PAGE_CREATED,
};
use chrono::{DateTime, Utc};
use ou_model_hooks::feed::{BLUE_500, SCHEDULED_MAINTENANCE_FEED, YELLOW_500};
use ou_notifications::email_preheader;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Scheduled maintenance
// ============================================================================

pub(super) struct Maintenance {
    pub(super) id: Uuid,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) number: Option<i32>,
    pub(super) with_prefix: Option<String>,
    pub(super) project_name: String,
    pub(super) state_name: String,
    pub(super) state_color: Option<String>,
}

impl Maintenance {
    pub(super) fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    pub(super) fn identifier(&self) -> String {
        numbered_identifier(&self.number_str(), self.number, &self.title)
    }

    /// `numberWithPrefix || number?.toString() ?? "N/A"`.
    pub(super) fn whatsapp_number(&self) -> String {
        prefixed_or_raw(self.with_prefix.as_deref(), self.number, "N/A")
    }

    /// The variables every maintenance email starts with, in `state`.
    pub(super) fn vars(&self, state_name: &str, state_color: Option<&str>) -> Map<String, Value> {
        let mut vars = Map::new();
        put(&mut vars, "scheduledMaintenanceTitle", self.title.as_str());
        put(&mut vars, "scheduledMaintenanceNumber", self.number_str());
        put(&mut vars, "projectName", self.project_name.as_str());
        put(&mut vars, "currentState", state_name);
        put_colors(&mut vars, "currentState", state_color);
        vars
    }
}

pub(super) async fn read_maintenance(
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

pub(super) const MAINTENANCE_PATH: &str = "scheduled-maintenance-events";

pub(super) fn maintenance_about(id: Uuid) -> NotificationAbout {
    NotificationAbout {
        scheduled_maintenance_id: Some(id),
        ..NotificationAbout::default()
    }
}

/// `ScheduledMaintenanceOwners/SendCreatedResourceNotification`.
pub(super) async fn maintenance_created(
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

pub(super) const MAINTENANCE_TIMELINE: Timeline = Timeline {
    table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    state_table: "ScheduledMaintenanceState",
    state_column: "scheduledMaintenanceStateId",
};

/// `ScheduledMaintenanceOwners/SendStateChangeNotification`.
pub(super) async fn maintenance_state_changed(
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
pub(super) async fn maintenance_note(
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

pub(super) struct Monitor {
    pub(super) id: Uuid,
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) monitor_type: Option<String>,
    pub(super) steps: Option<Value>,
    pub(super) project_name: String,
    pub(super) status_name: String,
    pub(super) status_color: Option<String>,
}

pub(super) async fn read_monitor(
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
pub(super) fn put_destination(vars: &mut Map<String, Value>, monitor: &Monitor) {
    let destination =
        monitor_destination_info(monitor.monitor_type.as_deref(), monitor.steps.as_ref());
    put(vars, "monitorDestination", destination.monitor_destination);
    put(vars, "requestType", destination.request_type);
    put(vars, "monitorType", destination.monitor_type);
}

pub(super) fn monitor_about(id: Uuid) -> NotificationAbout {
    NotificationAbout {
        monitor_id: Some(id),
        ..NotificationAbout::default()
    }
}

/// `MonitorOwners/SendCreatedResourceNotification`.
pub(super) async fn monitor_created(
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
        push: push_monitor_created(&name, &link, &monitor.id.to_string()),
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

pub(super) const MONITOR_TIMELINE: Timeline = Timeline {
    table: "MonitorStatusTimeline",
    record_column: "monitorId",
    state_table: "MonitorStatus",
    state_column: "monitorStatusId",
};

/// `MonitorOwners/SendStatusChangeNotification`.
pub(super) async fn monitor_status_changed(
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
pub(super) async fn status_page_created(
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
pub(super) async fn announcement_pages(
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

/// Formats a scheduled time for plain-text channels (SMS, call, push) in the reader's time zone,
/// or in UTC when they have not chosen one.
fn plain_date_for(at: DateTime<Utc>, prefs: &UserLocalePrefs) -> String {
    let zone = prefs.timezone.as_deref().unwrap_or("UTC");
    dates_in_timezones(
        at,
        &[zone],
        prefers_twelve_hour(prefs.clock_format.as_deref()),
    )
    .into_iter()
    .next()
    .unwrap_or_default()
}

/// What an announcement tells an owner of `page` (`notifyOwnersOfAnnouncement`). When
/// `scheduled_for` is `Some((at, label))`, the announcement is not shown yet and every channel
/// says it is scheduled and from when it shows.
#[allow(clippy::too_many_arguments)]
pub(super) fn announcement_words(
    deps: &ExecutorDeps,
    project_id: Uuid,
    announcement_id: Uuid,
    title: &str,
    description: Option<&str>,
    page: &(Uuid, String),
    scheduled_for: Option<(DateTime<Utc>, String)>,
    is_owner: Option<bool>,
) -> Words {
    let (_page_id, page_name) = page;
    let announcement_link = link(
        deps,
        project_id,
        "status-pages/announcements",
        announcement_id,
    );
    let mut vars = Map::new();
    put(&mut vars, "statusPageName", page_name.as_str());
    put(&mut vars, "announcementTitle", title);
    put(&mut vars, "announcementDescription", html(description));
    put(
        &mut vars,
        "announcementViewLink",
        announcement_link.as_str(),
    );
    let (subject, sms_sentence, call_message, push_title, push_body, dates) = match scheduled_for {
        Some((at, when)) => (
            format!("[Scheduled Announcement] {title}"),
            format!("New announcement scheduled on Status Page {page_name} - {title}. Shows from {when}."),
            format!(
                "This is a message from OneUptime.  New announcement scheduled on Status Page {page_name}, {title}, starting {when}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
            ),
            "Status Page Announcement Scheduled",
            format!(
                "New announcement scheduled on status page {page_name}: {title} (shows from {when}). Click to view details."
            ),
            vec![("showAnnouncementAt", at)],
        ),
        None => (
            format!("[Announcement] {title}"),
            format!("New announcement posted on Status Page {page_name} - {title}."),
            format!(
                "This is a message from OneUptime.  New announcement posted on Status Page {page_name}, {title}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
            ),
            "Status Page Announcement Posted",
            format!(
                "New announcement posted on status page {page_name}: {title}. Click to view details."
            ),
            Vec::new(),
        ),
    };
    let told = Told {
        event_type: EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
        subject,
        template: "StatusPageOwnerAnnouncementPosted.hbs",
        sms_sentence,
        call: call_message,
        push: OwnerPush::generic(push_title, push_body, Some(&announcement_link))
            .with_tag("status-page-announcement-created"),
        whatsapp: whatsapp(
            WhatsAppTemplateId::StatusPageAnnouncementCreatedOwnerNotification,
            &[
                ("status_page_name", page_name.clone()),
                ("announcement_title", title.to_string()),
                ("status_page_link", announcement_link),
            ],
        ),
        about: NotificationAbout {
            status_page_announcement_id: Some(announcement_id),
            ..NotificationAbout::default()
        },
    };
    let mut words = words(told, vars, dates);
    words.is_owner = is_owner;
    words
}

/// `StatusPageOwners/SendAnnouncementCreatedNotification`, its recipients read again.
pub(super) async fn announcement(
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
        r#"SELECT "title", "description", "showAnnouncementAt" FROM "StatusPageAnnouncement"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        &[notice.resource_id, notice.project_id],
    )
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let title = text(&row, "title").unwrap_or_default();
    let description = text(&row, "description");
    let show_at: Option<DateTime<Utc>> = row.try_get("showAnnouncementAt").ok().flatten();
    let scheduled_at = show_at.filter(|at| *at > Utc::now());
    let mut owners = HashMap::with_capacity(recipients.len());
    for recipient in recipients {
        let scheduled_for = match scheduled_at {
            Some(at) => {
                let prefs = load_user_locale_prefs(&deps.pool, recipient.user_id).await;
                Some((at, plain_date_for(at, &prefs)))
            }
            None => None,
        };
        owners.insert(
            recipient.user_id,
            announcement_words(
                deps,
                notice.project_id,
                notice.resource_id,
                &title,
                description.as_deref(),
                &recipient.page,
                scheduled_for,
                Some(recipient.is_owner),
            ),
        );
    }
    let otherwise = announcement_pages(&deps.pool, notice.resource_id)
        .await?
        .first()
        .map(|page| {
            let scheduled_for =
                scheduled_at.map(|at| (at, plain_date_for(at, &UserLocalePrefs::default())));
            Box::new(announcement_words(
                deps,
                notice.project_id,
                notice.resource_id,
                &title,
                description.as_deref(),
                page,
                scheduled_for,
                None,
            ))
        });
    Ok(Some(Prepared {
        says: Says::ByOwner { owners, otherwise },
        feed: None,
    }))
}
