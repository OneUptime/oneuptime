//! What the pages behind a page's links tell of its record: all that somebody whom a text message
//! woke up has to go by, who is not signed in (Node's `OnCallNotificationContext`).

use crate::live_notifications::in_one_line;
use crate::node_dates::date_in_timezone;
use crate::policy_runs::execute_pending::PendingRecordKind;
use chrono::{DateTime, Utc};
use ou_i18n::dates::{Clock, DateShape};
use ou_i18n::DEFAULT_LANGUAGE;
use ou_notifications::email_color;
use ou_workers::affected_resources::{
    self, LinkedAffectedResource, LinkedAffectedResourceType, LINKED_AFFECTED_RESOURCE_RELATIONS,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The most characters of a description the pages show: their buttons are under it.
const LONGEST_DESCRIPTION: usize = 500;

/// One line of what the pages tell: "Severity", "Critical" and the colour the project gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Detail {
    pub(super) label: String,
    pub(super) value: String,
    pub(super) color: Option<String>,
}

/// The lines, in the order the pages show them. One with nothing to say is left out.
#[derive(Debug, Default)]
struct Details(Vec<Detail>);

impl Details {
    fn add(&mut self, label: &str, value: Option<String>, color: Option<String>) {
        let value = value.unwrap_or_default().trim().to_string();
        if value.is_empty() {
            return;
        }
        self.0.push(Detail {
            label: label.to_string(),
            value,
            color: color.as_deref().and_then(email_color::sanitize),
        });
    }

    /// What an incident or an alert is linked to, a line for each kind: "Monitors", "Checkout
    /// API, Login page". An alert is about one monitor.
    fn add_resources(&mut self, kind: PendingRecordKind, resources: &[LinkedAffectedResource]) {
        let mut told: Vec<LinkedAffectedResourceType> = Vec::new();
        for relation in LINKED_AFFECTED_RESOURCE_RELATIONS {
            let resource_type = relation.resource_type;
            if told.contains(&resource_type) {
                continue;
            }
            told.push(resource_type);
            let of_this_kind: Vec<LinkedAffectedResource> = resources
                .iter()
                .filter(|resource| resource.resource_type == resource_type)
                .cloned()
                .collect();
            let names = in_one_line(affected_resources::names(&of_this_kind, None));
            let is_one = kind == PendingRecordKind::Alert
                && resource_type == LinkedAffectedResourceType::Monitor;
            let label = format!("{}{}", relation.label, if is_one { "" } else { "s" });
            self.add(&label, Some(names), None);
        }
    }
}

/// The start of a description that is longer than the pages show.
pub(super) fn shortened(description: &str) -> String {
    let description = description.trim();
    match description.char_indices().nth(LONGEST_DESCRIPTION) {
        Some((end, _)) => format!("{}...", description[..end].trim_end()),
        None => description.to_string(),
    }
}

/// What the pages tell of a record, its times on the clock of `timezone`. Empty for one that is
/// gone.
pub(super) async fn read_details(
    pool: &PgPool,
    project_id: Uuid,
    (kind, record_id): (PendingRecordKind, Uuid),
    timezone: Option<&str>,
) -> Result<Vec<Detail>, sqlx::Error> {
    let (side, table, since) = match kind {
        PendingRecordKind::Incident => ("Incident", "Incident", "Declared At"),
        PendingRecordKind::Alert => ("Alert", "Alert", "Raised At"),
        PendingRecordKind::IncidentEpisode => ("Incident", "IncidentEpisode", "Declared At"),
        PendingRecordKind::AlertEpisode => ("Alert", "AlertEpisode", "Started At"),
    };
    let name = side.to_lowercase();
    let is_episode = table != side;
    let members = if is_episode {
        format!(r#"record."{name}Count" AS "members", record."last{side}AddedAt" AS "lastAt""#)
    } else {
        r#"NULL::int AS "members", NULL::timestamptz AS "lastAt""#.to_string()
    };
    // Whoever declares an incident may say that it happened earlier.
    let since_column = if side == "Incident" {
        r#"COALESCE(record."declaredAt", record."createdAt")"#
    } else {
        r#"record."createdAt""#
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT severity."name" AS "severity", severity."color" AS "severityColor",
                  state."name" AS "state", state."color" AS "stateColor",
                  project."name" AS "project", {since_column} AS "since", {members}
           FROM "{table}" record
           LEFT JOIN "{side}Severity" severity
             ON severity."_id" = record."{name}SeverityId" AND severity."deletedAt" IS NULL
           LEFT JOIN "{side}State" state
             ON state."_id" = record."current{side}StateId" AND state."deletedAt" IS NULL
           LEFT JOIN "Project" project
             ON project."_id" = record."projectId" AND project."deletedAt" IS NULL
           WHERE record."_id" = $1 AND record."projectId" = $2 AND record."deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };

    let text = |column: &str| row.try_get::<Option<String>, _>(column);
    let time = |column: &str| -> Result<Option<String>, sqlx::Error> {
        let at: Option<DateTime<Utc>> = row.try_get(column)?;
        let shape = DateShape::day_and_time(Clock::TwelveHour);
        let zone = timezone.unwrap_or("UTC");
        Ok(at.map(|at| date_in_timezone(at, zone, shape, DEFAULT_LANGUAGE)))
    };
    let resources = match kind {
        PendingRecordKind::Incident => {
            affected_resources::read_for_incident(pool, project_id, record_id).await?
        }
        PendingRecordKind::Alert => {
            affected_resources::read_for_alert(pool, project_id, record_id).await?
        }
        PendingRecordKind::IncidentEpisode | PendingRecordKind::AlertEpisode => Vec::new(),
    };
    let members: Option<i32> = row.try_get("members")?;
    let members = members.map(|members| members.to_string());

    let mut details = Details::default();
    details.add("Severity", text("severity")?, text("severityColor")?);
    details.add("Current State", text("state")?, text("stateColor")?);
    details.add("Project", text("project")?, None);
    details.add_resources(kind, &resources);
    details.add(&format!("{side}s In Episode"), members, None);
    details.add(since, time("since")?, None);
    details.add(&format!("Last {side} At"), time("lastAt")?, None);
    Ok(details.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_description_leaves_room_for_the_buttons() {
        assert_eq!(shortened(" Disk is filling up. \n"), "Disk is filling up.");
        let exact = "ä".repeat(LONGEST_DESCRIPTION);
        assert_eq!(shortened(&exact), exact);
        let long = format!("{} {}", "ä".repeat(LONGEST_DESCRIPTION - 1), "b".repeat(80));
        let shown = format!("{}...", "ä".repeat(LONGEST_DESCRIPTION - 1));
        assert_eq!(shortened(&long), shown);
    }

    #[test]
    fn a_line_with_nothing_to_say_is_left_out() {
        let mut details = Details::default();
        for (label, value, color) in [
            ("Severity", Some(" Critical "), Some("#DC2626")),
            ("Current State", None, Some("#dc2626")),
            ("Project", Some("  "), None),
            ("Monitors", Some("Checkout API"), Some("red; display: none")),
        ] {
            details.add(label, value.map(str::to_string), color.map(str::to_string));
        }
        let detail = |label: &str, value: &str, color: Option<&str>| Detail {
            label: label.to_string(),
            value: value.to_string(),
            color: color.map(str::to_string),
        };
        assert_eq!(
            details.0,
            [
                detail("Severity", "Critical", Some("#dc2626")),
                detail("Monitors", "Checkout API", None),
            ]
        );
    }

    #[test]
    fn what_a_record_is_linked_to_is_told_by_its_kind() {
        let resource = |resource_type, name: &str| LinkedAffectedResource {
            resource_type,
            id: Uuid::nil(),
            name: name.to_string(),
            cloud_resource_kind: None,
        };
        let resources = [
            resource(LinkedAffectedResourceType::Service, "Payments"),
            resource(LinkedAffectedResourceType::Monitor, "Checkout API"),
            resource(LinkedAffectedResourceType::Monitor, "Login page"),
            resource(LinkedAffectedResourceType::DatabaseServer, "orders"),
        ];
        for (kind, monitors) in [
            (PendingRecordKind::Incident, "Monitors"),
            (PendingRecordKind::Alert, "Monitor"),
        ] {
            let mut details = Details::default();
            details.add_resources(kind, &resources);
            let told: Vec<(&str, &str)> = details
                .0
                .iter()
                .map(|detail| (detail.label.as_str(), detail.value.as_str()))
                .collect();
            assert_eq!(
                told,
                [
                    (monitors, "Checkout API, Login page"),
                    ("Databases", "orders"),
                    ("Services", "Payments"),
                ]
            );
        }
    }
}
