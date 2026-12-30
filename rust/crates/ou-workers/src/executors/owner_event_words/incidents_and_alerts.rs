//! Incident and alert owner notification event wording.

use super::*;
use crate::affected_resources;
use crate::executors::owner_added::{number, number_label, put, put_colors, text};
use crate::executors::owner_events::{Naming, Notice, Sentence};
use crate::executors::support::ExecutorDeps;
use crate::owner_words::{
    call, push_incident_note_posted, push_incident_state_changed, push_record_created,
    uppercase_first, IncidentStateChangedPushInput, OwnerPush, PushRecordKind, RecordNoun,
};
use crate::user_notifications::{
    NotificationAbout, EVENT_ALERT_CREATED_OWNER, EVENT_ALERT_NOTE_POSTED,
    EVENT_ALERT_STATE_CHANGED, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_MEMBER_ADDED,
    EVENT_INCIDENT_NOTE_POSTED, EVENT_INCIDENT_STATE_CHANGED,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_markdown::series_labels::build_inline_summary;
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::feed::{BLUE_500, YELLOW_500};
use ou_model_hooks::incident_feed::INCIDENT_FEED;
use ou_notifications::email_color::color_pair;
use ou_notifications::email_preheader;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

// ============================================================================
// Incidents and alerts
// ============================================================================

/// An incident or an alert, as its notifications read it.
pub(super) struct Record {
    pub(super) id: Uuid,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) root_cause: Option<String>,
    pub(super) remediation: Option<String>,
    pub(super) number: Option<i32>,
    pub(super) with_prefix: Option<String>,
    pub(super) created_at: Option<DateTime<Utc>>,
    pub(super) created_by_user: Option<Uuid>,
    pub(super) created_by_probe: Option<Uuid>,
    pub(super) project_name: String,
    pub(super) state_name: String,
    pub(super) state_color: Option<String>,
    pub(super) severity_name: String,
    pub(super) severity_color: Option<String>,
    // An alert's own.
    pub(super) monitor_id: Option<Uuid>,
    pub(super) monitor_name: Option<String>,
    pub(super) series_labels: Option<Value>,
    pub(super) created_criteria_id: Option<String>,
    pub(super) series_fingerprint: Option<String>,
}

impl Record {
    /// `numberWithPrefix || (number ? "#" + number : "")`.
    pub(super) fn number_str(&self) -> String {
        number_label(self.with_prefix.as_deref(), self.number)
    }

    pub(super) fn identifier(&self) -> String {
        record_identifier(self.with_prefix.as_deref(), self.number, &self.title)
    }

    pub(super) fn from_row(id: Uuid, row: &PgRow) -> Self {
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

pub(super) async fn read_incident(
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

pub(super) async fn read_alert(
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
pub(super) fn series_summary(alert: &Record) -> String {
    build_inline_summary(alert.series_labels.as_ref().and_then(Value::as_object))
}

/// The names of what an alert affects (`LinkedAffectedResources.getNames`), the series in its
/// monitor's place. A read that fails names only the series.
pub(super) async fn alert_resource_names(
    pool: &PgPool,
    project_id: Uuid,
    alert: &Record,
) -> Vec<String> {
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
pub(super) async fn times_fired(pool: &PgPool, alert: &Record) -> i64 {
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
pub(super) async fn incident_created(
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
pub(super) async fn alert_created(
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
pub(super) struct StateChange {
    pub(super) record_id: Uuid,
    pub(super) state_name: String,
    pub(super) state_color: Option<String>,
    pub(super) starts_at: Option<DateTime<Utc>>,
    pub(super) created_at: Option<DateTime<Utc>>,
    pub(super) root_cause: Option<String>,
}

/// The state change `notice` is of, in `table` (`record_column` naming its record, and
/// `state_column` its state in `state_table`).
pub(super) async fn read_state_change(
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

pub(super) const INCIDENT_TIMELINE: Timeline = Timeline {
    table: "IncidentStateTimeline",
    record_column: "incidentId",
    state_table: "IncidentState",
    state_column: "incidentStateId",
};

pub(super) const ALERT_TIMELINE: Timeline = Timeline {
    table: "AlertStateTimeline",
    record_column: "alertId",
    state_table: "AlertState",
    state_column: "alertStateId",
};

/// `IncidentOwners/SendStateChangeNotification`.
pub(super) async fn incident_state_changed(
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
        push: push_incident_state_changed(&IncidentStateChangedPushInput {
            number_label: &hash_number(incident.number),
            title: &incident.title,
            project_name: &incident.project_name,
            new_state: state,
            previous_state: previous
                .as_ref()
                .map(Previous::name)
                .filter(|name| !name.is_empty())
                .as_deref(),
            view_link: &link,
            incident_id: &incident.id.to_string(),
            project_id: &notice.project_id.to_string(),
        }),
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
pub(super) async fn alert_state_changed(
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
pub(super) async fn read_note(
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
pub(super) async fn incident_note(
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
pub(super) async fn incident_role_given(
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
pub(super) async fn alert_note(
    deps: &ExecutorDeps,
    notice: &Notice,
) -> Result<Option<Prepared>, sqlx::Error> {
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
