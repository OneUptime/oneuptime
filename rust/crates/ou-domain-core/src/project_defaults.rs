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

use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PermissionRefreshRelay, PermissionRefresher, PgService,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use tracing::warn;

const LIMIT_MAX: u32 = 10_000;

// Brand colors matching `packages/Common/Types/BrandColors.ts`.
const COLOR_BLACK: &str = "#000000";
const COLOR_RED: &str = "#fd625e";
const COLOR_YELLOW: &str = "#ffbf53";
const COLOR_GREEN: &str = "#2ab57d";
const COLOR_PURPLE_500: &str = "#a855f7";
const COLOR_MAROON_500: &str = "#b70400";
const COLOR_YELLOW_500: &str = "#ffbf53";
const COLOR_GRAY_500: &str = "#6b7280";
const COLOR_VERY_LIGHT_GRAY: &str = "#c2c2c2";
const COLOR_ORANGE: &str = "#f1734f";
const COLOR_BLUE: &str = "#3686be";
const COLOR_DARK_GRAY: &str = "#4A4A4A";

fn root_props() -> InteractionProps {
    InteractionProps::root()
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

async fn existing_names(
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

async fn create_row(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: InteractionProps,
) -> Result<Option<String>, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(None);
    };
    let Some(map) = data.as_object().cloned() else {
        return Ok(None);
    };
    let created = service
        .create_with(table, CreateBy::new(map, props))
        .await?
        .record;
    Ok(created.get("_id").and_then(ou_db_pg::relation_id::read))
}

async fn seed_monitor_statuses(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_incident_states(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_incident_severities(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_alert_states(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_alert_severities(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_scheduled_maintenance_states(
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

async fn seed_postmortem_statuses(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_incident_roles(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_security_case_priorities(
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

async fn seed_security_case_statuses(service: &PgService, project_id: &str) -> Result<(), DbError> {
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

async fn seed_default_teams(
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
                create_row(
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

/// Seeds all default project lookup rows, teams, permissions, and creator
/// membership after a `Project` row is inserted (`ProjectService.onCreateSuccess`).
pub async fn seed_project_defaults(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    permissions: &PermissionRefreshRelay,
) -> Result<(), DbError> {
    // Run independent table seeders concurrently just like Node's `Promise.all`.
    let (r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11) = tokio::join!(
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
    Ok(())
}
