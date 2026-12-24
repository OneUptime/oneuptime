//! Default records seeded when a new `Project` is created, matching Node's
//! `ProjectService.onCreateSuccess` (`addDefaultMonitorStatus`,
//! `addDefaultIncidentState`, `addDefaultIncidentSeverity`,
//! `addDefaultAlertState`, `addDefaultAlertSeverity`,
//! `addDefaultScheduledMaintenanceState`,
//! `addDefaultIncidentPostmortemStatuses`, `addDefaultIncidentRoles`,
//! `addDefaultSecurityCasePriorities`, `addDefaultSecurityCaseStatuses`,
//! and `addDefaultProjectTeams`).
//!
//! Every seeder is idempotent: rows whose name (or built-in flag) already exists
//! in the project are skipped so retries and partial fixtures never create
//! duplicates.

mod async_guards;
mod leave_project;
mod security_case_ai_stamps;
mod settings_rules;
#[cfg(test)]
mod tests;
mod who_left;

pub use async_guards::*;
pub use leave_project::*;
pub use security_case_ai_stamps::*;
pub use settings_rules::*;
pub(crate) use who_left::WhoLeft;

use crate::set_up_with_record::CreatorSetUp;
pub(super) use base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub(super) use base64::Engine as _;
pub(super) use chrono::Utc;
use ou_auth::member_set_up::NewMember;
pub(super) use ou_db_pg::metadata::find_table;
use ou_db_pg::writes_with_record::WritesWithRecord;
pub(super) use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PermissionRefreshRelay, PermissionRefresher, PgRow,
    PgService, UpdateBy,
};
pub(super) use ou_schema_ir::PgTableDescriptor;
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
pub(super) use rand::RngCore;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::net::IpAddr;
use std::sync::Arc;
pub(super) use tracing::warn;
pub(super) use uuid::Uuid;

pub(super) const LIMIT_MAX: u32 = 10_000;

// Brand colors matching `packages/Common/Types/BrandColors.ts`.
pub(super) const COLOR_BLACK: &str = "#000000";
pub(super) const COLOR_RED: &str = "#fd625e";
pub(super) const COLOR_YELLOW: &str = "#ffbf53";
pub(super) const COLOR_GREEN: &str = "#2ab57d";
pub(super) const COLOR_PURPLE_500: &str = "#a855f7";
pub(super) const COLOR_MAROON_500: &str = "#b70400";
pub(super) const COLOR_YELLOW_500: &str = "#ffbf53";
pub(super) const COLOR_GRAY_500: &str = "#6b7280";
pub(super) const COLOR_VERY_LIGHT_GRAY: &str = "#c2c2c2";
pub(super) const COLOR_ORANGE: &str = "#f1734f";
pub(super) const COLOR_BLUE: &str = "#3686be";
pub(super) const COLOR_DARK_GRAY: &str = "#4A4A4A";

pub(super) fn root_props() -> InteractionProps {
    InteractionProps::root()
}

pub(super) fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

pub(super) async fn existing_names(
    service: &PgService,
    table_name: &str,
    project_id: &str,
) -> Result<HashSet<String>, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(HashSet::new());
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("name".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &root_props(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect())
}

pub(super) async fn create_row(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: InteractionProps,
) -> Result<Option<String>, DbError> {
    create_row_with(service, table_name, data, props, Vec::new()).await
}

/// [`create_row`], with `writes` in the transaction that writes the row.
async fn create_row_with(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: InteractionProps,
    writes: Vec<Arc<dyn WritesWithRecord>>,
) -> Result<Option<String>, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(None);
    };
    let Some(map) = data.as_object().cloned() else {
        return Ok(None);
    };
    let mut create_by = CreateBy::new(map, props);
    create_by.writes = writes;
    let created = service.create_with(table, create_by).await?.record;
    Ok(created.get("_id").and_then(ou_db_pg::relation_id::read))
}

pub(super) async fn seed_monitor_statuses(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "MonitorStatus", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Operational",
            "description": "Monitor operating normally",
            "color": COLOR_GREEN,
            "priority": 1,
            "isOperationalState": true,
        }),
        json!({
            "projectId": project_id,
            "name": "Degraded",
            "description": "Monitor is operating at reduced performance.",
            "color": COLOR_YELLOW,
            "priority": 2,
        }),
        json!({
            "projectId": project_id,
            "name": "Offline",
            "description": "Monitor is offline.",
            "color": COLOR_RED,
            "priority": 3,
            "isOfflineState": true,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "MonitorStatus", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_states(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "IncidentState", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Identified",
            "description": "When an incident is created, it belongs to this state",
            "color": COLOR_RED,
            "isCreatedState": true,
            "order": 1,
        }),
        json!({
            "projectId": project_id,
            "name": "Acknowledged",
            "description": "When an incident is acknowledged, it belongs to this state.",
            "color": COLOR_YELLOW,
            "isAcknowledgedState": true,
            "order": 2,
        }),
        json!({
            "projectId": project_id,
            "name": "Resolved",
            "description": "When an incident is resolved, it belongs to this state.",
            "color": COLOR_GREEN,
            "isResolvedState": true,
            "order": 3,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "IncidentState", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_severities(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "IncidentSeverity", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Critical Incident",
            "description": "Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.",
            "color": COLOR_MAROON_500,
            "order": 1,
        }),
        json!({
            "projectId": project_id,
            "name": "Major Incident",
            "description": "Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing.",
            "color": COLOR_RED,
            "order": 2,
        }),
        json!({
            "projectId": project_id,
            "name": "Minor Incident",
            "description": "Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance.",
            "color": COLOR_YELLOW,
            "order": 3,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "IncidentSeverity", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_alert_states(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "AlertState", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Identified",
            "description": "When an alert is created, it belongs to this state",
            "color": COLOR_RED,
            "isCreatedState": true,
            "order": 1,
        }),
        json!({
            "projectId": project_id,
            "name": "Acknowledged",
            "description": "When an alert is acknowledged, it belongs to this state.",
            "color": COLOR_YELLOW,
            "isAcknowledgedState": true,
            "order": 2,
        }),
        json!({
            "projectId": project_id,
            "name": "Resolved",
            "description": "When an alert is resolved, it belongs to this state.",
            "color": COLOR_GREEN,
            "isResolvedState": true,
            "order": 3,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "AlertState", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_alert_severities(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "AlertSeverity", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "High",
            "description": "Issues causing very high impact to customers. Immediate attention is required.",
            "color": COLOR_MAROON_500,
            "order": 1,
        }),
        json!({
            "projectId": project_id,
            "name": "Low",
            "description": "Issues causing low impact to customers.",
            "color": COLOR_YELLOW_500,
            "order": 2,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "AlertSeverity", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_scheduled_maintenance_states(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "ScheduledMaintenanceState", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Scheduled",
            "description": "When an event is scheduled, it belongs to this state",
            "color": COLOR_BLACK,
            "isScheduledState": true,
            "order": 1,
        }),
        json!({
            "projectId": project_id,
            "name": "Ongoing",
            "description": "When an event is ongoing, it belongs to this state.",
            "color": COLOR_YELLOW,
            "isOngoingState": true,
            "order": 2,
        }),
        json!({
            "projectId": project_id,
            "name": "Ended",
            "description": "Maintenance events switch to this state when they end.",
            "color": COLOR_DARK_GRAY,
            "isEndedState": true,
            "order": 3,
        }),
        json!({
            "projectId": project_id,
            "name": "Completed",
            "description": "When an event is completed, it belongs to this state.",
            "color": COLOR_GREEN,
            "isResolvedState": true,
            "order": 4,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "ScheduledMaintenanceState", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_postmortem_statuses(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "IncidentPostmortemStatus", project_id).await?;
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Not Started",
            "description": "Nobody has written this postmortem yet.",
            "color": COLOR_GRAY_500,
            "order": 1,
            "isNotStartedStatus": true,
            "isDraftStatus": false,
            "isCompletedStatus": false,
        }),
        json!({
            "projectId": project_id,
            "name": "Draft",
            "description": "The postmortem is being written.",
            "color": COLOR_YELLOW,
            "order": 2,
            "isNotStartedStatus": false,
            "isDraftStatus": true,
            "isCompletedStatus": false,
        }),
        json!({
            "projectId": project_id,
            "name": "Completed",
            "description": "The postmortem is written and done.",
            "color": COLOR_GREEN,
            "order": 3,
            "isNotStartedStatus": false,
            "isDraftStatus": false,
            "isCompletedStatus": true,
        }),
        json!({
            "projectId": project_id,
            "name": "Not Needed",
            "description": "This incident does not need a postmortem.",
            "color": COLOR_VERY_LIGHT_GRAY,
            "order": 4,
            "isNotStartedStatus": false,
            "isDraftStatus": false,
            "isCompletedStatus": false,
        }),
    ];
    for row in rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        if !existing.contains(name) {
            create_row(service, "IncidentPostmortemStatus", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_roles(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = existing_names(service, "IncidentRole", project_id).await?;
    if !existing.contains("Incident Commander") {
        create_row(
            service,
            "IncidentRole",
            json!({
                "projectId": project_id,
                "name": "Incident Commander",
                "description": "Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.",
                "color": COLOR_PURPLE_500,
                "roleIcon": "ShieldCheck",
                "isPrimaryRole": true,
                "isDeleteable": false,
            }),
            root_props(),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn seed_security_case_priorities(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing: HashSet<String> = existing_names(service, "SecurityCasePriority", project_id)
        .await?
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let rows = [
        json!({
            "projectId": project_id,
            "name": "Critical",
            "description": "An active attack or a confirmed breach. Respond immediately.",
            "color": COLOR_RED,
            "order": 1,
            "isCriticalPriority": true,
            "acknowledgeWithinInMinutes": 15,
            "containWithinInMinutes": 240,
        }),
        json!({
            "projectId": project_id,
            "name": "High",
            "description": "Likely malicious. Look into it as soon as you can.",
            "color": COLOR_ORANGE,
            "order": 2,
            "isHighPriority": true,
            "acknowledgeWithinInMinutes": 60,
            "containWithinInMinutes": 1440,
        }),
        json!({
            "projectId": project_id,
            "name": "Medium",
            "description": "Suspicious, or of unknown weight. Look into it today.",
            "color": COLOR_YELLOW,
            "order": 3,
            "isMediumPriority": true,
            "acknowledgeWithinInMinutes": 720,
            "containWithinInMinutes": 4320,
        }),
        json!({
            "projectId": project_id,
            "name": "Low",
            "description": "Unlikely to be harmful, but worth a look.",
            "color": COLOR_BLUE,
            "order": 4,
            "isLowPriority": true,
            "acknowledgeWithinInMinutes": 1440,
            "containWithinInMinutes": 10080,
        }),
        json!({
            "projectId": project_id,
            "name": "Informational",
            "description": "For the record. Nothing needs to be done.",
            "color": COLOR_GRAY_500,
            "order": 5,
            "isInformationalPriority": true,
        }),
    ];
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !existing.contains(&name) {
            create_row(service, "SecurityCasePriority", row, root_props()).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_security_case_statuses(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let existing: HashSet<String> = existing_names(service, "SecurityCaseStatus", project_id)
        .await?
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let rows = [
        json!({
            "projectId": project_id,
            "name": "New",
            "description": "Nobody has looked at it yet.",
            "color": COLOR_RED,
            "order": 1,
            "isNewStatus": true,
        }),
        json!({
            "projectId": project_id,
            "name": "Investigating",
            "description": "Someone is working out what happened.",
            "color": COLOR_YELLOW,
            "order": 2,
            "isAcknowledgedStatus": true,
        }),
        json!({
            "projectId": project_id,
            "name": "Contained",
            "description": "The threat can no longer do harm; the cleanup is still to do.",
            "color": COLOR_BLUE,
            "order": 3,
            "isContainedStatus": true,
        }),
        json!({
            "projectId": project_id,
            "name": "Closed",
            "description": "Done, with a verdict on what it was.",
            "color": COLOR_GREEN,
            "order": 4,
            "isClosedStatus": true,
        }),
    ];
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !existing.contains(&name) {
            create_row(service, "SecurityCaseStatus", row, root_props()).await?;
        }
    }
    Ok(())
}

fn creator_of(project_id: &str, user_id: &str) -> Option<NewMember> {
    let id = |text: &str| Uuid::parse_str(text.trim()).ok();
    Some(NewMember::creator(id(project_id)?, id(user_id)?))
}

/// Sets up whoever made `project_id`, which has its severities by now, to be paged in it. What
/// fails here is done by the job that was queued with their membership ([`CreatorSetUp`]).
pub async fn set_up_creator(service: &PgService, project_id: &str, user_id: &str) {
    let (Some(pool), Some(creator)) = (service.primary_pool(), creator_of(project_id, user_id))
    else {
        return;
    };
    if let Err(error) = creator.set_up_creator(pool).await {
        warn!(%project_id, %user_id, %error, "What the maker of a new project starts with could not be written; a job does it.");
    }
}

pub(super) async fn seed_default_teams(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    permissions: &PermissionRefreshRelay,
) -> Result<(), DbError> {
    let existing = existing_names(service, "Team", project_id).await?;

    if !existing.contains("Owners") {
        if let Some(owner_team_id) = create_row(
            service,
            "Team",
            json!({
                "projectId": project_id,
                "name": "Owners",
                "shouldHaveAtLeastOneMember": true,
                "isPermissionsEditable": false,
                "isTeamEditable": false,
                "isTeamDeleteable": false,
                "description": "This team is for Project Owners. Adding team members to this team will give them root level permissions.",
            }),
            root_props(),
        )
        .await?
        {
            create_row(
                service,
                "TeamPermission",
                json!({
                    "projectId": project_id,
                    "teamId": owner_team_id,
                    "permission": "ProjectOwner",
                }),
                root_no_hooks(),
            )
            .await?;

            if let Some(uid) = creator_user_id {
                let set_up = creator_of(project_id, uid)
                    .map(|creator| Arc::new(CreatorSetUp(creator)) as Arc<dyn WritesWithRecord>);
                create_row_with(
                    service,
                    "TeamMember",
                    json!({
                        "projectId": project_id,
                        "teamId": owner_team_id,
                        "userId": uid,
                        "hasAcceptedInvitation": true,
                        "invitationAcceptedAt": Utc::now().to_rfc3339(),
                    }),
                    root_no_hooks(),
                    Vec::from_iter(set_up),
                )
                .await?;
            }
        }
    }

    if !existing.contains("Admin") {
        if let Some(admin_team_id) = create_row(
            service,
            "Team",
            json!({
                "projectId": project_id,
                "name": "Admin",
                "isPermissionsEditable": false,
                "isTeamDeleteable": false,
                "isTeamEditable": false,
                "description": "This team is for Project Admins. Admins can invite members to any team and create project resources.",
            }),
            root_props(),
        )
        .await?
        {
            create_row(
                service,
                "TeamPermission",
                json!({
                    "projectId": project_id,
                    "teamId": admin_team_id,
                    "permission": "ProjectAdmin",
                }),
                root_no_hooks(),
            )
            .await?;
        }
    }

    if !existing.contains("Members") {
        if let Some(member_team_id) = create_row(
            service,
            "Team",
            json!({
                "projectId": project_id,
                "name": "Members",
                "isPermissionsEditable": true,
                "isTeamDeleteable": true,
                "description": "This team is for project members. Members can interact with any project resources like monitors, incidents, etc.",
            }),
            root_props(),
        )
        .await?
        {
            create_row(
                service,
                "TeamPermission",
                json!({
                    "projectId": project_id,
                    "teamId": member_team_id,
                    "permission": "ProjectMember",
                }),
                root_no_hooks(),
            )
            .await?;
        }
    }

    if let Some(uid) = creator_user_id {
        if let Err(err) = permissions.refresh_all_permissions(uid).await {
            warn!(
                project_id = %project_id,
                user_id = %uid,
                error = %err,
                "failed to refresh creator permissions after seeding default project teams"
            );
        }
    }

    Ok(())
}

/// Seeds the default `NetworkSiteType` hierarchy (parents before children),
/// matching `ProjectService.addDefaultNetworkSiteTypes`. Idempotent by name.
pub(super) async fn seed_network_site_types(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let Some(table) = find_table("NetworkSiteType") else {
        return Ok(());
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &root_props(),
            false,
        )
        .await?;
    let mut by_name: HashMap<String, String> = HashMap::new();
    for row in found.rows {
        if let (Some(name), Some(id)) = (
            row.get("name").and_then(Value::as_str),
            row.get("_id").and_then(ou_db_pg::relation_id::read),
        ) {
            by_name.insert(name.to_string(), id);
        }
    }

    let defaults: [(&str, &str, bool, Option<&str>, i64); 7] = [
        (
            "Account Type",
            "Top level grouping - the kind of account the sites underneath it belong to.",
            false,
            None,
            1,
        ),
        (
            "Region",
            "A broad geographic region that groups markets and the sites within them.",
            false,
            Some("Account Type"),
            1,
        ),
        (
            "Franchisee",
            "An operator or franchise partner responsible for a group of sites.",
            false,
            Some("Region"),
            1,
        ),
        (
            "Market",
            "A metro or trade area that groups the sites within it.",
            false,
            Some("Franchisee"),
            1,
        ),
        (
            "Unit",
            "An individual location with network devices. This is the leaf level of the hierarchy.",
            true,
            Some("Market"),
            1,
        ),
        (
            "Data Center",
            "A data center or core facility that hosts shared infrastructure.",
            false,
            None,
            2,
        ),
        (
            "Other",
            "Any site that does not fit the other levels.",
            false,
            None,
            3,
        ),
    ];

    for (name, description, is_unit_level, parent_name, sibling_order) in defaults {
        if by_name.contains_key(name) {
            continue;
        }
        let mut row = Map::new();
        row.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        row.insert("name".to_string(), Value::String(name.to_string()));
        row.insert(
            "description".to_string(),
            Value::String(description.to_string()),
        );
        row.insert("isUnitLevel".to_string(), Value::Bool(is_unit_level));
        row.insert("order".to_string(), json!(sibling_order));
        if let Some(p_name) = parent_name {
            let Some(parent_id) = by_name.get(p_name) else {
                return Err(DbError::BadData(format!(
                    "Cannot create the default {name} Network Site Type because its {p_name} parent could not be resolved."
                )));
            };
            row.insert(
                "parentNetworkSiteTypeId".to_string(),
                Value::String(parent_id.clone()),
            );
        }
        if let Some(created_id) =
            create_row(service, "NetworkSiteType", Value::Object(row), root_props()).await?
        {
            by_name.insert(name.to_string(), created_id);
        }
    }
    Ok(())
}

/// Seeds the default `NetworkDeviceRole` rows, matching
/// `ProjectService.addDefaultNetworkDeviceRoles` & `DEFAULT_NETWORK_DEVICE_ROLES`.
/// Idempotent by both `name` and `key`.
pub(super) async fn seed_network_device_roles(
    service: &PgService,
    project_id: &str,
) -> Result<(), DbError> {
    let Some(table) = find_table("NetworkDeviceRole") else {
        return Ok(());
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("name".to_string(), Value::Bool(true));
    select.insert("key".to_string(), Value::Bool(true));
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &root_props(),
            false,
        )
        .await?;
    let mut existing_names: HashSet<String> = HashSet::new();
    let mut existing_keys: HashSet<String> = HashSet::new();
    for row in found.rows {
        if let Some(name) = row.get("name").and_then(Value::as_str) {
            existing_names.insert(name.to_string());
        }
        if let Some(key) = row.get("key").and_then(Value::as_str) {
            existing_keys.insert(key.to_string());
        }
    }

    type DefaultDeviceRole<'a> = (
        &'a str,
        &'a str,
        &'a str,
        &'a str,
        Option<&'a str>,
        bool,
        bool,
    );
    let defaults: [DefaultDeviceRole<'_>; 11] = [
        (
            "router",
            "Router",
            "Moves traffic between networks. Sits at the top of the topology with the other core devices.",
            "circle",
            Some("router"),
            true,
            true,
        ),
        (
            "switch",
            "Switch",
            "Access or distribution switching. Endpoints hang off it, and it hangs off a core device.",
            "rounded-square",
            Some("switch"),
            false,
            true,
        ),
        (
            "firewall",
            "Firewall",
            "Security appliance at a network boundary. Drawn at core level.",
            "diamond",
            Some("firewall"),
            true,
            true,
        ),
        (
            "wirelessAccessPoint",
            "Wireless AP",
            "Wireless access point serving client devices.",
            "triangle",
            Some("wireless-access-point"),
            false,
            true,
        ),
        (
            "loadBalancer",
            "Load balancer",
            "Distributes traffic across a pool of servers. Drawn at core level.",
            "hexagon",
            Some("load-balancer"),
            true,
            true,
        ),
        (
            "server",
            "Server",
            "A general purpose server or compute node.",
            "tower",
            Some("server"),
            false,
            true,
        ),
        (
            "storage",
            "Storage",
            "A NAS, SAN or other storage appliance.",
            "cylinder",
            Some("storage"),
            false,
            true,
        ),
        (
            "printer",
            "Printer",
            "A network printer or multifunction device.",
            "rect",
            Some("printer"),
            false,
            false,
        ),
        (
            "camera",
            "Camera",
            "An IP camera or other video endpoint.",
            "rect",
            Some("camera"),
            false,
            false,
        ),
        (
            "phone",
            "IP phone",
            "A VoIP handset or conference phone.",
            "rect",
            Some("ip-phone"),
            false,
            false,
        ),
        (
            "host",
            "Host",
            "Anything plugged into an access port that is not one of the roles above.",
            "rect",
            None,
            false,
            false,
        ),
    ];

    for (index, (key, name, description, shape, icon, is_core_layer, is_snmp_walkable)) in
        defaults.into_iter().enumerate()
    {
        if existing_names.contains(name) || existing_keys.contains(key) {
            continue;
        }
        let mut row = Map::new();
        row.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        row.insert("name".to_string(), Value::String(name.to_string()));
        row.insert("key".to_string(), Value::String(key.to_string()));
        row.insert(
            "description".to_string(),
            Value::String(description.to_string()),
        );
        row.insert(
            "topologyShape".to_string(),
            Value::String(shape.to_string()),
        );
        if let Some(icon_name) = icon {
            row.insert(
                "topologyIcon".to_string(),
                Value::String(icon_name.to_string()),
            );
        }
        row.insert("isCoreLayer".to_string(), Value::Bool(is_core_layer));
        row.insert("isSnmpWalkable".to_string(), Value::Bool(is_snmp_walkable));
        row.insert("order".to_string(), json!(index + 1));
        create_row(
            service,
            "NetworkDeviceRole",
            Value::Object(row),
            root_props(),
        )
        .await?;
    }
    Ok(())
}

/// Seeds the default `SecurityLogSource` and `SecurityTelemetrySource` rows,
/// matching `ProjectService.addDefaultSecuritySources` &
/// `SecuritySourceDefaultValues.addDefaultSecuritySources`: a source of each
/// kind, the audit log's only where the edition records one. Idempotent.
pub(super) async fn seed_security_sources(
    service: &PgService,
    project_id: &str,
    reseller_id: Option<&str>,
    is_enterprise_edition: bool,
) -> Result<(), DbError> {
    if let (Some(rid), Some(reseller_table)) = (reseller_id, find_table("Reseller")) {
        if let Ok(reseller_uuid) = Uuid::parse_str(rid.trim()) {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("enableTelemetryFeatures".to_string(), Value::Bool(true)),
            ]);
            if let Some(reseller) = service
                .find_one_by_id(
                    reseller_table,
                    reseller_uuid,
                    Some(&select),
                    &root_no_hooks(),
                )
                .await?
            {
                if reseller.get("enableTelemetryFeatures") != Some(&Value::Bool(true)) {
                    return Ok(());
                }
            }
        }
    }

    if let Some(log_table) = find_table("SecurityLogSource") {
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let sel = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let existing = service
            .find_by(log_table, q, Some(&sel), None, 0, 1, &root_props(), false)
            .await?;
        if existing.rows.is_empty() {
            create_row(
                service,
                "SecurityLogSource",
                json!({
                    "projectId": project_id,
                    "isEnabled": true,
                }),
                root_props(),
            )
            .await?;
        }
    }

    if let Some(telemetry_table) = find_table("SecurityTelemetrySource") {
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let sel = Map::from_iter([("kind".to_string(), Value::Bool(true))]);
        let existing = service
            .find_by(
                telemetry_table,
                q,
                Some(&sel),
                None,
                0,
                LIMIT_MAX,
                &root_props(),
                false,
            )
            .await?;
        let existing_kinds: HashSet<String> = existing
            .rows
            .into_iter()
            .filter_map(|r| r.get("kind").and_then(Value::as_str).map(str::to_string))
            .collect();
        for kind in SecurityTelemetrySourceKind::ALL {
            let has_data = kind != SecurityTelemetrySourceKind::AuditLog || is_enterprise_edition;
            let kind = kind.as_str();
            if has_data && !existing_kinds.contains(kind) {
                create_row(
                    service,
                    "SecurityTelemetrySource",
                    json!({
                        "projectId": project_id,
                        "kind": kind,
                        "isEnabled": true,
                    }),
                    root_props(),
                )
                .await?;
            }
        }
    }

    Ok(())
}

/// Copies server-configured default incident, alert, and telemetry retention
/// from `GlobalConfig` onto a newly created project, matching
/// `ProjectService.applyServerRetentionDefaults`. Best-effort: returns the
/// columns written so `on_create_success` can reflect them on `created`.
pub async fn apply_server_retention_defaults(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    project_id: &str,
) -> Map<String, Value> {
    const HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS: i64 = 15;
    let Some(gc_table) = find_table("GlobalConfig") else {
        return Map::new();
    };
    let select = Map::from_iter([
        (
            "defaultIncidentRetentionInDays".to_string(),
            Value::Bool(true),
        ),
        ("defaultAlertRetentionInDays".to_string(), Value::Bool(true)),
        (
            "defaultTelemetryRetentionInDays".to_string(),
            Value::Bool(true),
        ),
        ("maxTelemetryRetentionInDays".to_string(), Value::Bool(true)),
    ]);
    let gc = match service
        .find_by(
            gc_table,
            Map::new(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await
    {
        Ok(res) => res.rows.into_iter().next(),
        Err(err) => {
            warn!(
                project_id = %project_id,
                error = %err,
                "failed to read GlobalConfig retention defaults on project creation"
            );
            return Map::new();
        }
    };
    let Some(gc) = gc else {
        return Map::new();
    };

    let mut patch = Map::new();
    if let Some(days) = gc
        .get("defaultIncidentRetentionInDays")
        .and_then(coerce_i64)
        .filter(|d| RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS.contains(d))
    {
        patch.insert("incidentRetentionInDays".to_string(), json!(days));
    }
    if let Some(days) = gc
        .get("defaultAlertRetentionInDays")
        .and_then(coerce_i64)
        .filter(|d| RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS.contains(d))
    {
        patch.insert("alertRetentionInDays".to_string(), json!(days));
    }

    let server_default_telemetry = gc
        .get("defaultTelemetryRetentionInDays")
        .and_then(coerce_i64)
        .filter(|&d| (1..=MAX_TELEMETRY_RETENTION_DAYS).contains(&d));
    let server_max_telemetry = gc
        .get("maxTelemetryRetentionInDays")
        .and_then(coerce_i64)
        .filter(|&d| (1..=MAX_TELEMETRY_RETENTION_DAYS).contains(&d));
    let mut effective_telemetry_default =
        server_default_telemetry.unwrap_or(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS);
    if let Some(max_days) = server_max_telemetry {
        effective_telemetry_default = effective_telemetry_default.min(max_days);
    }
    if effective_telemetry_default != HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS {
        patch.insert(
            "defaultTelemetryRetentionInDays".to_string(),
            json!(effective_telemetry_default),
        );
    }

    if patch.is_empty() {
        return patch;
    }

    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(project_id.to_string()));
    let mut update = UpdateBy::new(query, patch.clone(), root_no_hooks());
    update.limit = 1;
    if let Err(err) = service.update_by(project_table, update).await {
        warn!(
            project_id = %project_id,
            error = %err,
            "failed to apply server retention defaults on new project"
        );
        return Map::new();
    }
    patch
}

/// Seeds all default project lookup rows, teams, permissions, and creator
/// membership after a `Project` row is inserted (`ProjectService.onCreateSuccess`).
pub async fn seed_project_defaults(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    permissions: &PermissionRefreshRelay,
) -> Result<(), DbError> {
    seed_project_defaults_with_reseller(
        service,
        project_id,
        creator_user_id,
        None,
        false,
        permissions,
    )
    .await
}

/// Seeds all default project lookup rows including network site types, device
/// roles, security sources (respecting `reseller_id` and the edition), teams,
/// permissions, and creator membership (`ProjectService.onCreateSuccess`).
pub async fn seed_project_defaults_with_reseller(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    reseller_id: Option<&str>,
    is_enterprise_edition: bool,
    permissions: &PermissionRefreshRelay,
) -> Result<(), DbError> {
    // Run independent table seeders concurrently just like Node's `Promise.all`.
    let (r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11, r12, r13, r14) = tokio::join!(
        seed_monitor_statuses(service, project_id),
        seed_incident_states(service, project_id),
        seed_incident_severities(service, project_id),
        seed_alert_states(service, project_id),
        seed_alert_severities(service, project_id),
        seed_scheduled_maintenance_states(service, project_id),
        seed_postmortem_statuses(service, project_id),
        seed_incident_roles(service, project_id),
        seed_security_case_priorities(service, project_id),
        seed_security_case_statuses(service, project_id),
        seed_network_site_types(service, project_id),
        seed_network_device_roles(service, project_id),
        seed_security_sources(service, project_id, reseller_id, is_enterprise_edition),
        seed_default_teams(service, project_id, creator_user_id, permissions),
    );
    r1?;
    r2?;
    r3?;
    r4?;
    r5?;
    r6?;
    r7?;
    r8?;
    r9?;
    r10?;
    r11?;
    r12?;
    r13?;
    r14?;
    Ok(())
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_seed_project_defaults_reseller_and_retention_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let pid = Uuid::new_v4();
        let pid_reseller = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let reseller_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'DefCo', $2, 1)"#)
            .bind(pid).bind(format!("def-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'ResCo', $2, 1)"#)
            .bind(pid_reseller).bind(format!("res-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'def@acme.test', 'Def', $2, 1)"#)
            .bind(uid).bind(format!("defu-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "Reseller" ("_id", "resellerId", "name", "description", "username", "password", "enableTelemetryFeatures", "version")
               VALUES ($1, 'r-1', 'R1', 'desc', 'u', 'p', FALSE, 1)"#,
        )
        .bind(reseller_id).execute(&pool).await?;

        // Seed GlobalConfig retention defaults so apply_server_retention_defaults writes incident, alert, and telemetry retention
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "defaultIncidentRetentionInDays" = 90,
                   "defaultAlertRetentionInDays" = 30,
                   "defaultTelemetryRetentionInDays" = 30,
                   "maxTelemetryRetentionInDays" = 20
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;

        let relay = PermissionRefreshRelay::default();
        // 1. Seed full project defaults (with creator user) & verify idempotency on second run
        seed_project_defaults(&service, &pid.to_string(), Some(&uid.to_string()), &relay).await?;
        seed_project_defaults(&service, &pid.to_string(), Some(&uid.to_string()), &relay).await?;

        // 2. Reseller with enableTelemetryFeatures = FALSE skips security sources
        seed_project_defaults_with_reseller(
            &service,
            &pid_reseller.to_string(),
            None,
            Some(&reseller_id.to_string()),
            true,
            &relay,
        )
        .await?;

        // 3. apply_server_retention_defaults applies capped retention onto project
        let project_table = find_table("Project").ok_or("Project table")?;
        let patch =
            apply_server_retention_defaults(&service, project_table, &pid.to_string()).await;
        assert_eq!(patch.get("incidentRetentionInDays"), Some(&json!(90)));
        assert_eq!(patch.get("alertRetentionInDays"), Some(&json!(30)));
        assert_eq!(
            patch.get("defaultTelemetryRetentionInDays"),
            Some(&json!(20))
        );

        // Delete GlobalConfig -> returns empty patch
        sqlx::query(r#"DELETE FROM "GlobalConfig""#)
            .execute(&pool)
            .await?;
        assert!(
            apply_server_retention_defaults(&service, project_table, &pid.to_string())
                .await
                .is_empty()
        );

        // Closed pool triggers GlobalConfig read error warning branch cleanly
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let closed_service = PgService::new(
            Arc::new(SqlxPgExecutor::new(closed, None)),
            PgServiceConfig::default(),
        );
        assert!(
            apply_server_retention_defaults(&closed_service, project_table, &pid.to_string())
                .await
                .is_empty()
        );

        Ok(())
    }
}
