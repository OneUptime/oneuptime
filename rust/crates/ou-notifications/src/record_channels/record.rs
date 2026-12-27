//! A record as its channels need it: what a rule's conditions check, the channels it holds, its
//! name for a channel, and whether it is still going on.
//!
//! Node: `WorkspaceNotificationRuleService.getRecordValues`, `WorkspaceRecordChannels` and
//! `WorkspaceRecordOwners`.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::announce_update;
use ou_db_pg::workspace_messaging::{
    WorkspaceChannelNameSource, WorkspaceEventType, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::rule::{conditions_match, ChannelRule, RecordValues};
use crate::rules::ConditionValue;

/// How long a record that holds no list of channels is taken to be still setting up its own
/// (`RECORD_CHANNEL_SETUP_WINDOW_IN_MINUTES`).
const SETUP_WINDOW_IN_MINUTES: i64 = 10;

/// Where a record's monitors are kept.
#[derive(Debug, Clone, Copy)]
enum Monitors {
    /// It has none.
    None,
    /// A join table, by the record's column in it.
    Joined(&'static str),
    /// A column of the record's own.
    Column(&'static str),
    /// It is one.
    Itself,
}

/// Where a kind of record keeps what its channels need.
#[derive(Debug, Clone, Copy)]
struct Kind {
    table: &'static str,
    /// The column other tables name it by.
    key: &'static str,
    title: &'static str,
    has_description: bool,
    /// Its number, which is also the stem of its number with the project's prefix.
    number: Option<&'static str>,
    /// Its state's column, and the states' table.
    state: Option<(&'static str, &'static str)>,
    /// Its severity's column, and the severities' table.
    severity: Option<(&'static str, &'static str)>,
    has_privacy: bool,
    has_channels: bool,
    has_labels: bool,
    monitors: Monitors,
    has_owners: bool,
    /// Its page in the Dashboard.
    page: &'static str,
    /// What it is called: "Incident INC-42".
    display: &'static str,
}

/// How each kind of record is read.
fn kind_of(event_type: WorkspaceEventType) -> Kind {
    const INCIDENT_STATE: (&str, &str) = ("currentIncidentStateId", "IncidentState");
    const ALERT_STATE: (&str, &str) = ("currentAlertStateId", "AlertState");
    let named = Kind {
        table: "Monitor",
        key: "monitorId",
        title: "name",
        has_description: true,
        number: None,
        state: None,
        severity: None,
        has_privacy: false,
        has_channels: true,
        has_labels: true,
        monitors: Monitors::None,
        has_owners: true,
        page: "monitors",
        display: "Monitor",
    };
    let numbered = Kind {
        title: "title",
        has_privacy: true,
        ..named
    };
    match event_type {
        WorkspaceEventType::Incident => Kind {
            table: "Incident",
            key: "incidentId",
            number: Some("incidentNumber"),
            state: Some(INCIDENT_STATE),
            severity: Some(("incidentSeverityId", "IncidentSeverity")),
            monitors: Monitors::Joined("IncidentMonitor"),
            page: "incidents",
            display: "Incident",
            ..numbered
        },
        WorkspaceEventType::Alert => Kind {
            table: "Alert",
            key: "alertId",
            number: Some("alertNumber"),
            state: Some(ALERT_STATE),
            severity: Some(("alertSeverityId", "AlertSeverity")),
            monitors: Monitors::Column("monitorId"),
            page: "alerts",
            display: "Alert",
            ..numbered
        },
        WorkspaceEventType::IncidentEpisode => Kind {
            table: "IncidentEpisode",
            key: "incidentEpisodeId",
            number: Some("episodeNumber"),
            state: Some(INCIDENT_STATE),
            severity: Some(("incidentSeverityId", "IncidentSeverity")),
            page: "incidents/episodes",
            display: "Incident Episode",
            ..numbered
        },
        WorkspaceEventType::AlertEpisode => Kind {
            table: "AlertEpisode",
            key: "alertEpisodeId",
            number: Some("episodeNumber"),
            state: Some(ALERT_STATE),
            severity: Some(("alertSeverityId", "AlertSeverity")),
            page: "alerts/episodes",
            display: "Alert Episode",
            ..numbered
        },
        WorkspaceEventType::ScheduledMaintenance => Kind {
            table: "ScheduledMaintenance",
            key: "scheduledMaintenanceId",
            number: Some("scheduledMaintenanceNumber"),
            state: Some((
                "currentScheduledMaintenanceStateId",
                "ScheduledMaintenanceState",
            )),
            has_privacy: false,
            monitors: Monitors::Joined("ScheduledMaintenanceMonitor"),
            page: "scheduled-maintenance-events",
            display: "Scheduled Maintenance",
            ..numbered
        },
        WorkspaceEventType::Monitor => Kind {
            monitors: Monitors::Itself,
            ..named
        },
        WorkspaceEventType::OnCallDutyPolicy => Kind {
            table: "OnCallDutyPolicy",
            key: "onCallDutyPolicyId",
            page: "on-call-duty/policies",
            display: "On-Call Policy",
            ..named
        },
        WorkspaceEventType::SecurityCase => Kind {
            table: "SecurityCase",
            key: "securityCaseId",
            number: Some("caseNumber"),
            state: Some(("securityCaseStatusId", "SecurityCaseStatus")),
            severity: Some(("securityCasePriorityId", "SecurityCasePriority")),
            has_privacy: false,
            has_channels: false,
            has_owners: false,
            page: "security-events/cases",
            display: "Security Case",
            ..numbered
        },
        WorkspaceEventType::SecurityHunt => Kind {
            table: "SecurityHunt",
            key: "securityHuntId",
            has_description: false,
            has_channels: false,
            has_labels: false,
            has_owners: false,
            page: "security-events/hunts",
            display: "Hunt",
            ..named
        },
        WorkspaceEventType::ServiceLevelObjective => Kind {
            table: "ServiceLevelObjective",
            key: "serviceLevelObjectiveId",
            has_description: false,
            has_channels: false,
            page: "slos",
            display: "SLO",
            ..named
        },
    }
}

/// What a rule calls the condition on who owns a record of this kind
/// (`OWNER_CHECK_ON_BY_EVENT_TYPE`).
fn owner_check_on(event_type: WorkspaceEventType) -> Option<&'static str> {
    Some(match event_type {
        WorkspaceEventType::Incident => "Incident Owner",
        WorkspaceEventType::Alert => "Alert Owner",
        WorkspaceEventType::IncidentEpisode => "Incident Episode Owner",
        WorkspaceEventType::AlertEpisode => "Alert Episode Owner",
        WorkspaceEventType::ScheduledMaintenance => "Scheduled Maintenance Owner",
        WorkspaceEventType::Monitor => "Monitor Owner",
        WorkspaceEventType::OnCallDutyPolicy => "On-Call Policy Owner",
        WorkspaceEventType::ServiceLevelObjective => "SLO Owner",
        WorkspaceEventType::SecurityCase | WorkspaceEventType::SecurityHunt => return None,
    })
}

/// A record, as it is now.
#[derive(Debug, Clone)]
pub(crate) struct RecordFacts {
    pub(crate) event_type: WorkspaceEventType,
    /// Its title, or its name.
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) number: Option<i64>,
    pub(crate) number_with_prefix: Option<String>,
    pub(crate) state_id: Option<String>,
    pub(crate) state_name: Option<String>,
    pub(crate) severity_id: Option<String>,
    pub(crate) severity_name: Option<String>,
    pub(crate) is_private: bool,
    /// Whether it is over: resolved, or completed. A record without states never is.
    pub(crate) is_over: bool,
    /// The channels OneUptime opened for it; none when its setup has not run.
    channels: Option<Vec<WorkspaceRecordChannel>>,
    created_at: Option<DateTime<Utc>>,
    label_ids: Vec<String>,
    monitor_ids: Vec<String>,
    monitor_label_ids: Vec<String>,
    /// A monitor's type and current status, a security case's source.
    monitor_type: Option<String>,
    monitor_status_id: Option<String>,
    source: Option<String>,
}

impl RecordFacts {
    /// The record as it is now; none when it is not found.
    pub(crate) async fn read(
        pool: &PgPool,
        record: &WorkspaceRecord,
    ) -> Result<Option<Self>, sqlx::Error> {
        let (Ok(id), Ok(project_id)) = (
            Uuid::try_parse(&record.id),
            Uuid::try_parse(&record.project_id),
        ) else {
            return Ok(None);
        };
        let row = sqlx::query(AssertSqlSafe(read_sql(record.event_type)))
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
        row.map(|row| Self::of_row(record.event_type, &row))
            .transpose()
    }

    fn of_row(event_type: WorkspaceEventType, row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            event_type,
            title: row
                .try_get::<Option<String>, _>("title")?
                .unwrap_or_default(),
            description: row
                .try_get::<Option<String>, _>("description")?
                .unwrap_or_default(),
            number: row.try_get("number")?,
            number_with_prefix: row
                .try_get::<Option<String>, _>("numberWithPrefix")?
                .filter(|number| !number.is_empty()),
            state_id: row.try_get("stateId")?,
            state_name: row.try_get("stateName")?,
            severity_id: row.try_get("severityId")?,
            severity_name: row.try_get("severityName")?,
            is_private: row.try_get("isPrivate")?,
            is_over: row.try_get("isOver")?,
            channels: channels_of(row.try_get::<Option<Value>, _>("channels")?.as_ref()),
            created_at: row.try_get("createdAt")?,
            label_ids: row.try_get("labelIds")?,
            monitor_ids: row.try_get("monitorIds")?,
            monitor_label_ids: row.try_get("monitorLabelIds")?,
            monitor_type: row.try_get("monitorType")?,
            monitor_status_id: row.try_get("monitorStatusId")?,
            source: row.try_get("source")?,
        })
    }

    /// The channels OneUptime opened for it.
    pub(crate) fn channels(&self) -> &[WorkspaceRecordChannel] {
        self.channels.as_deref().unwrap_or_default()
    }

    /// Has it hold the channels just opened for it.
    pub(super) fn hold(&mut self, channels: Vec<WorkspaceRecordChannel>) {
        self.channels = Some(channels);
    }

    /// The list of channels it holds; none when its setup has not run.
    pub(crate) fn held_channels(&self) -> Option<&[WorkspaceRecordChannel]> {
        self.channels.as_deref()
    }

    /// Whether its own channels were set up: it holds a list of them, an empty one when no rule
    /// asked for any, or it was created long enough ago (`isSetUp`). A rule that starts to match
    /// it may open a channel only then: a record still being created opens its own.
    pub(crate) fn is_set_up(&self, now: DateTime<Utc>) -> bool {
        self.channels.is_some()
            || self
                .created_at
                .is_some_and(|at| now - at >= Duration::minutes(SETUP_WINDOW_IN_MINUTES))
    }

    /// What its channels are named from.
    pub(crate) fn name_source(&self) -> WorkspaceChannelNameSource {
        if kind_of(self.event_type).number.is_some() {
            WorkspaceChannelNameSource::Numbered {
                number: self.number.unwrap_or_default(),
                number_with_prefix: self.number_with_prefix.clone(),
            }
        } else {
            WorkspaceChannelNameSource::Named {
                name: self.title.clone(),
            }
        }
    }

    /// Its number as people read it: `INC-42`, or `#42` without a prefix. Empty for a named record.
    pub(crate) fn number_text(&self) -> String {
        self.number_with_prefix.clone().unwrap_or_else(|| {
            self.number
                .map(|number| format!("#{number}"))
                .unwrap_or_default()
        })
    }

    /// What it is called: "Incident INC-42", "Monitor API Health" (`displayName`).
    pub(crate) fn display_name(&self) -> String {
        let kind = kind_of(self.event_type);
        let name = if kind.number.is_some() {
            self.number_text()
        } else {
            self.title.clone()
        };
        format!("{} {name}", kind.display).trim().to_string()
    }

    /// What a rule's conditions check of it. `owner_ids` when a rule asks who owns it.
    pub(crate) fn values(
        &self,
        record: &WorkspaceRecord,
        owner_ids: Option<Vec<String>>,
    ) -> RecordValues {
        let text = |value: &str| ConditionValue::Text(value.to_owned());
        let id = |value: &Option<String>| text(value.as_deref().unwrap_or_default());
        let mut values = RecordValues::new();
        match self.event_type {
            WorkspaceEventType::Monitor => {
                values.insert("Monitor Name", text(&self.title));
                values.insert("Monitor Status", id(&self.monitor_status_id));
                if let Some(monitor_type) = &self.monitor_type {
                    values.insert("Monitor Type", text(monitor_type));
                }
                values.insert(
                    "Monitor Labels",
                    ConditionValue::List(self.label_ids.clone()),
                );
            }
            WorkspaceEventType::SecurityHunt => {
                values.insert("Security Hunt Name", text(&self.title));
            }
            WorkspaceEventType::ServiceLevelObjective => {
                let changes = &record.slo_changes;
                values.insert("SLO Name", text(&self.title));
                values.insert("SLOs", ConditionValue::List(vec![record.id.clone()]));
                values.insert("SLO Labels", ConditionValue::List(self.label_ids.clone()));
                values.insert(
                    "Error Budget Policy Change",
                    ConditionValue::List(changes.policy_changes.clone()),
                );
                values.insert(
                    "SLO Status Change",
                    ConditionValue::List(changes.status_change.iter().cloned().collect()),
                );
            }
            WorkspaceEventType::OnCallDutyPolicy => {
                values.insert("On Call Duty Policy Name", text(&self.title));
                values.insert("On Call Duty Policy Description", text(&self.description));
                values.insert(
                    "On Call Duty Policy Labels",
                    ConditionValue::List(self.label_ids.clone()),
                );
                values.insert(
                    "On-Call Policy",
                    ConditionValue::List(vec![record.id.clone()]),
                );
            }
            WorkspaceEventType::SecurityCase => {
                values.insert("Security Case Title", text(&self.title));
                values.insert("Security Case Description", text(&self.description));
                values.insert("Security Case Priority", id(&self.severity_id));
                values.insert("Security Case Status", id(&self.state_id));
                values.insert("Security Case Source", id(&self.source));
                values.insert(
                    "Security Case Labels",
                    ConditionValue::List(self.label_ids.clone()),
                );
            }
            WorkspaceEventType::Incident
            | WorkspaceEventType::Alert
            | WorkspaceEventType::IncidentEpisode
            | WorkspaceEventType::AlertEpisode
            | WorkspaceEventType::ScheduledMaintenance => {
                let [title, description, severity, state, labels] =
                    lifecycle_check_ons(self.event_type);
                values.insert(title, text(&self.title));
                values.insert(description, text(&self.description));
                if self.event_type != WorkspaceEventType::ScheduledMaintenance {
                    values.insert(severity, id(&self.severity_id));
                }
                values.insert(state, id(&self.state_id));
                values.insert(labels, ConditionValue::List(self.label_ids.clone()));
            }
        }
        match kind_of(self.event_type).monitors {
            Monitors::None => {}
            Monitors::Itself => {
                values.insert("Monitors", ConditionValue::List(vec![record.id.clone()]));
            }
            Monitors::Joined(_) | Monitors::Column(_) => {
                values.insert(
                    "Monitor Labels",
                    ConditionValue::List(self.monitor_label_ids.clone()),
                );
                // An alert of no monitor is on one with no id, as Node reads it.
                let monitors = if self.event_type == WorkspaceEventType::Alert
                    && self.monitor_ids.is_empty()
                {
                    vec![String::new()]
                } else {
                    self.monitor_ids.clone()
                };
                values.insert("Monitors", ConditionValue::List(monitors));
            }
        }
        if let (Some(check_on), Some(owner_ids)) = (owner_check_on(self.event_type), owner_ids) {
            values.insert(check_on, ConditionValue::List(owner_ids));
        }
        values
    }
}

/// Something the project's rules will post about, before it happens: an incident or alert that a
/// monitor would open, the episode that opens with it (#19183), or the monitor itself with its
/// status changed. What one of its kind does not have stays empty.
#[derive(Debug, Clone, Default)]
pub struct ComingRecord {
    /// Its title; a monitor's name.
    pub title: String,
    pub description: String,
    /// The state it opens in.
    pub state_id: Option<String>,
    pub severity_id: Option<String>,
    pub label_ids: Vec<String>,
    /// The monitor that opens it, or that it is.
    pub monitor_id: String,
    /// The labels of the monitor that opens it.
    pub monitor_label_ids: Vec<String>,
    pub monitor_type: Option<String>,
    /// The status a monitor changes to.
    pub monitor_status_id: Option<String>,
    /// Who will own it: the people, then the teams.
    pub owner_ids: Vec<String>,
}

impl ComingRecord {
    /// Tells of a rule for records of `event_type`, by its `notificationRule`, whether it will post
    /// about this one: its conditions are asked as they are of the record once it is there.
    pub fn rule_matcher(self, event_type: WorkspaceEventType) -> impl Fn(&Value) -> bool {
        let values = self.values(event_type);
        move |rule| conditions_match(event_type, rule, &values)
    }

    /// What the conditions of rules for records of `event_type` check of it.
    fn values(self, event_type: WorkspaceEventType) -> RecordValues {
        let (id, monitor_ids) = if event_type == WorkspaceEventType::Monitor {
            (self.monitor_id, Vec::new())
        } else {
            (String::new(), vec![self.monitor_id])
        };
        let facts = RecordFacts {
            event_type,
            title: self.title,
            description: self.description,
            number: None,
            number_with_prefix: None,
            state_id: self.state_id,
            state_name: None,
            severity_id: self.severity_id,
            severity_name: None,
            is_private: false,
            is_over: false,
            channels: None,
            created_at: None,
            label_ids: self.label_ids,
            monitor_ids,
            monitor_label_ids: self.monitor_label_ids,
            monitor_type: self.monitor_type,
            monitor_status_id: self.monitor_status_id,
            source: None,
        };
        let record = WorkspaceRecord::new(String::new(), event_type, id);
        facts.values(&record, Some(self.owner_ids))
    }
}

/// What rules call the title, description, severity, state and labels of a record that goes
/// through states.
fn lifecycle_check_ons(event_type: WorkspaceEventType) -> [&'static str; 5] {
    match event_type {
        WorkspaceEventType::Alert => [
            "Alert Title",
            "Alert Description",
            "Alert Severity",
            "Alert State",
            "Alert Labels",
        ],
        WorkspaceEventType::IncidentEpisode => [
            "Incident Episode Title",
            "Incident Episode Description",
            "Incident Episode Severity",
            "Incident Episode State",
            "Incident Episode Labels",
        ],
        WorkspaceEventType::AlertEpisode => [
            "Alert Episode Title",
            "Alert Episode Description",
            "Alert Episode Severity",
            "Alert Episode State",
            "Alert Episode Labels",
        ],
        WorkspaceEventType::ScheduledMaintenance => [
            "Scheduled Maintenance Title",
            "Scheduled Maintenance Description",
            "Scheduled Maintenance Severity",
            "Scheduled Maintenance State",
            "Scheduled Maintenance Labels",
        ],
        _ => [
            "Incident Title",
            "Incident Description",
            "Incident Severity",
            "Incident State",
            "Incident Labels",
        ],
    }
}

/// The statement that reads a record of a kind, by its id and its project's.
fn read_sql(event_type: WorkspaceEventType) -> String {
    let kind = kind_of(event_type);
    let Kind { table, key, .. } = kind;
    let title = kind.title;
    let description = if kind.has_description {
        r#"r."description""#
    } else {
        "NULL::text"
    };
    let (number, with_prefix) = kind.number.map_or_else(
        || ("NULL::bigint".to_string(), "NULL::text".to_string()),
        |number| {
            (
                format!(r#"r."{number}"::bigint"#),
                format!(r#"r."{number}WithPrefix"::text"#),
            )
        },
    );
    let joined = |join: Option<(&str, &str)>, alias: &str| {
        join.map_or_else(
            || {
                (
                    "NULL::text".to_string(),
                    "NULL::text".to_string(),
                    String::new(),
                )
            },
            |(column, of)| {
                (
                    format!(r#"r."{column}"::text"#),
                    format!(r#"{alias}."name"::text"#),
                    format!(r#"LEFT JOIN "{of}" {alias} ON {alias}."_id" = r."{column}""#),
                )
            },
        )
    };
    let (state_id, state_name, state_join) = joined(kind.state, "st");
    let (severity_id, severity_name, severity_join) = joined(kind.severity, "sev");
    // At or below the project's first resolved state, or resolved itself (`ResolvedStateUtil`).
    let is_over = match (event_type, kind.state) {
        (WorkspaceEventType::SecurityCase, _) | (_, None) => "FALSE".to_string(),
        (_, Some((_, states))) => format!(
            r#"COALESCE(st."isResolvedState" OR st."order" >= (
                   SELECT MIN(done."order") FROM "{states}" done
                   WHERE done."projectId" = r."projectId" AND done."isResolvedState"
                     AND done."deletedAt" IS NULL), FALSE)"#
        ),
    };
    let is_private = if kind.has_privacy {
        r#"COALESCE(r."isPrivate", FALSE)"#
    } else {
        "FALSE"
    };
    let channels = if kind.has_channels {
        r#"r."postUpdatesToWorkspaceChannels""#
    } else {
        "NULL::jsonb"
    };
    let none = "ARRAY[]::text[]".to_string();
    let labels_of = |table: &str, whose: &str| {
        format!(
            r#"ARRAY(SELECT DISTINCT j."labelId"::text FROM "{table}" j
                JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                WHERE {whose})"#
        )
    };
    let labels = if kind.has_labels {
        labels_of(&format!("{table}Label"), &format!(r#"j."{key}" = r."_id""#))
    } else {
        none.clone()
    };
    let (monitors, monitor_labels) = match kind.monitors {
        Monitors::None | Monitors::Itself => (none.clone(), none),
        Monitors::Joined(join) => (
            format!(
                r#"ARRAY(SELECT j."monitorId"::text FROM "{join}" j
                    JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                    WHERE j."{key}" = r."_id")"#
            ),
            labels_of(
                "MonitorLabel",
                &format!(
                    r#"j."monitorId" IN (SELECT i."monitorId" FROM "{join}" i
                        JOIN "Monitor" m ON m."_id" = i."monitorId" AND m."deletedAt" IS NULL
                        WHERE i."{key}" = r."_id")"#
                ),
            ),
        ),
        Monitors::Column(column) => (
            format!(r#"ARRAY_REMOVE(ARRAY[r."{column}"::text], NULL)"#),
            labels_of("MonitorLabel", &format!(r#"j."monitorId" = r."{column}""#)),
        ),
    };
    let (monitor_type, monitor_status) = if event_type == WorkspaceEventType::Monitor {
        (
            r#"r."monitorType"::text"#,
            r#"r."currentMonitorStatusId"::text"#,
        )
    } else {
        ("NULL::text", "NULL::text")
    };
    let source = if event_type == WorkspaceEventType::SecurityCase {
        r#"r."source"::text"#
    } else {
        "NULL::text"
    };
    format!(
        r#"SELECT r."{title}"::text AS "title", {description} AS "description",
                  {number} AS "number", {with_prefix} AS "numberWithPrefix",
                  {state_id} AS "stateId", {state_name} AS "stateName",
                  {severity_id} AS "severityId", {severity_name} AS "severityName",
                  {is_private} AS "isPrivate", {is_over} AS "isOver",
                  {channels} AS "channels", r."createdAt",
                  {labels} AS "labelIds", {monitors} AS "monitorIds",
                  {monitor_labels} AS "monitorLabelIds",
                  {monitor_type} AS "monitorType", {monitor_status} AS "monitorStatusId",
                  {source} AS "source"
           FROM "{table}" r
           {state_join}
           {severity_join}
           WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
    )
}

/// Where a kind of record keeps its state: its table, the column, and the states' table. None for a
/// kind whose Created card shows none.
pub(crate) fn state_columns(
    event_type: WorkspaceEventType,
) -> Option<(&'static str, &'static str, &'static str)> {
    let kind = kind_of(event_type);
    let (column, states) = kind.state.filter(|_| kind.has_channels)?;
    Some((kind.table, column, states))
}

/// Where a kind of record keeps its owners: the people's table, the teams', and the column both name
/// the record by. None for a kind without owners.
pub(crate) fn owner_tables(
    event_type: WorkspaceEventType,
) -> Option<(String, String, &'static str)> {
    let kind = kind_of(event_type);
    kind.has_owners.then(|| {
        (
            format!("{}OwnerUser", kind.table),
            format!("{}OwnerTeam", kind.table),
            kind.key,
        )
    })
}

/// The ids of the people, then the teams, that own a record (`WorkspaceRecordOwners.getOwnerIds`),
/// when one of `rules` asks who owns it.
pub(crate) async fn owner_ids_for(
    pool: &PgPool,
    record: &WorkspaceRecord,
    rules: &[ChannelRule],
) -> Result<Option<Vec<String>>, sqlx::Error> {
    let (Some(check_on), Some((users, teams, key))) = (
        owner_check_on(record.event_type),
        owner_tables(record.event_type),
    ) else {
        return Ok(None);
    };
    if !rules.iter().any(|rule| rule.checks(check_on)) {
        return Ok(None);
    }
    let Ok(id) = Uuid::try_parse(&record.id) else {
        return Ok(None);
    };
    let sql = format!(
        r#"SELECT o."id" FROM (
               SELECT "userId"::text AS "id", 0 AS "place", "createdAt"
               FROM "{users}" WHERE "{key}" = $1 AND "deletedAt" IS NULL
               UNION ALL
               SELECT "teamId"::text, 1, "createdAt"
               FROM "{teams}" WHERE "{key}" = $1 AND "deletedAt" IS NULL
           ) o ORDER BY o."place", o."createdAt""#
    );
    let ids: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?;
    Ok(Some(ids))
}

/// Keeps a record's channels on it (`WorkspaceRecordChannels.store`).
pub(crate) async fn store_channels(
    pool: &PgPool,
    record: &WorkspaceRecord,
    channels: &[WorkspaceRecordChannel],
) -> Result<(), sqlx::Error> {
    let kind = kind_of(record.event_type);
    let Ok(id) = Uuid::try_parse(&record.id) else {
        return Ok(());
    };
    if !kind.has_channels {
        return Ok(());
    }
    let table = kind.table;
    let written: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "postUpdatesToWorkspaceChannels" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "postUpdatesToWorkspaceChannels" IS DISTINCT FROM $2
           RETURNING "_id""#
    )))
    .bind(id)
    .bind(Value::Array(channels.iter().map(channel_json).collect()))
    .fetch_optional(pool)
    .await?;
    let written: Vec<Uuid> = written.into_iter().collect();
    announce_update(table, &written, &["postUpdatesToWorkspaceChannels"]).await;
    Ok(())
}

/// A channel as a record keeps it (`NotificationRuleWorkspaceChannel`).
fn channel_json(channel: &WorkspaceRecordChannel) -> Value {
    let mut json = Map::new();
    json.insert("id".to_owned(), json!(channel.id));
    json.insert("name".to_owned(), json!(channel.name));
    json.insert(
        "workspaceType".to_owned(),
        json!(channel.workspace_type.as_str()),
    );
    if let Some(team_id) = &channel.team_id {
        json.insert("teamId".to_owned(), json!(team_id));
    }
    // The first rule that asked for it under its own name too: a reader from before several rules
    // could share a channel knows only that one.
    if let Some(first) = channel.notification_rule_ids.first() {
        json.insert("notificationRuleId".to_owned(), json!(first));
        json.insert(
            "notificationRuleIds".to_owned(),
            json!(channel.notification_rule_ids),
        );
    }
    Value::Object(json)
}

/// The channels a record holds; none when nothing was ever stored, or what was is not a list.
pub(crate) fn channels_of(value: Option<&Value>) -> Option<Vec<WorkspaceRecordChannel>> {
    let text = |entry: &Value, key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let entries = value?.as_array()?;
    Some(
        entries
            .iter()
            .filter_map(|entry| {
                let workspace = text(entry, "workspaceType")
                    .and_then(|workspace| WorkspaceType::from_value(&workspace))?;
                let mut channel = WorkspaceRecordChannel::new(
                    workspace,
                    text(entry, "id")?,
                    text(entry, "name").unwrap_or_default(),
                );
                channel.team_id = text(entry, "teamId");
                let rules = text(entry, "notificationRuleId").into_iter().chain(
                    entry
                        .get("notificationRuleIds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
                for rule in rules {
                    if !channel
                        .notification_rule_ids
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(&rule))
                    {
                        channel.notification_rule_ids.push(rule);
                    }
                }
                Some(channel)
            })
            .collect(),
    )
}

/// A record's page in the Dashboard (`get*LinkInDashboard`).
pub(crate) fn dashboard_link(base_url: &str, record: &WorkspaceRecord) -> String {
    format!(
        "{}/dashboard/{}/{}/{}",
        base_url.trim_end_matches('/'),
        record.project_id,
        kind_of(record.event_type).page,
        record.id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::workspace_conditions::field_names;
    use std::collections::BTreeSet;

    /// The conditions of a rule are checked by these names as it is saved.
    #[test]
    fn a_record_has_the_fields_that_conditions_of_its_kind_may_check() {
        for kind in WorkspaceEventType::ALL {
            let record = ComingRecord {
                monitor_type: Some("Website".to_string()),
                ..ComingRecord::default()
            };
            let has: BTreeSet<&str> = record.values(kind).into_keys().collect();
            let may_check: BTreeSet<&str> = field_names(kind).collect();
            assert_eq!(has, may_check, "{kind:?}");
        }
    }

    #[test]
    fn a_record_s_channels_are_read_back_as_they_were_kept() {
        let mut channel = WorkspaceRecordChannel::new(WorkspaceType::MicrosoftTeams, "19:x", "inc");
        channel.team_id = Some("team".to_string());
        channel.notification_rule_ids = vec!["r1".to_string(), "r2".to_string()];
        let kept = json!([channel_json(&channel)]);
        assert_eq!(
            kept,
            json!([{
                "id": "19:x",
                "name": "inc",
                "workspaceType": "MicrosoftTeams",
                "teamId": "team",
                "notificationRuleId": "r1",
                "notificationRuleIds": ["r1", "r2"],
            }])
        );
        assert_eq!(channels_of(Some(&kept)), Some(vec![channel]));
        // One kept before a channel named several rules names its only one.
        let old = json!([
            { "id": "C1", "name": "ops", "workspaceType": "Slack", "notificationRuleId": "r1" },
            { "id": "C2", "workspaceType": "Discord" },
            { "name": "no id", "workspaceType": "Slack" },
        ]);
        let channels = channels_of(Some(&old)).unwrap_or_default();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].notification_rule_ids, ["r1"]);
        // An empty list says the record was set up; nothing, or anything else, that it was not.
        assert_eq!(channels_of(Some(&json!([]))), Some(Vec::new()));
        assert_eq!(channels_of(None), None);
        assert_eq!(channels_of(Some(&json!({}))), None);
    }

    #[test]
    fn a_record_s_page_is_the_dashboard_s() {
        for (kind, page) in [
            (WorkspaceEventType::Incident, "incidents"),
            (WorkspaceEventType::Alert, "alerts"),
            (WorkspaceEventType::IncidentEpisode, "incidents/episodes"),
            (WorkspaceEventType::AlertEpisode, "alerts/episodes"),
            (
                WorkspaceEventType::ScheduledMaintenance,
                "scheduled-maintenance-events",
            ),
            (WorkspaceEventType::Monitor, "monitors"),
            (
                WorkspaceEventType::OnCallDutyPolicy,
                "on-call-duty/policies",
            ),
        ] {
            assert_eq!(
                dashboard_link("https://ou.test/", &WorkspaceRecord::new("p", kind, "r")),
                format!("https://ou.test/dashboard/p/{page}/r")
            );
        }
    }
}
