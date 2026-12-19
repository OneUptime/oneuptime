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

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PermissionRefreshRelay, PermissionRefresher, PgRow,
    PgService, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use tracing::warn;
use uuid::Uuid;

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

/// Seeds the default `NetworkSiteType` hierarchy (parents before children),
/// matching `ProjectService.addDefaultNetworkSiteTypes`. Idempotent by name.
async fn seed_network_site_types(service: &PgService, project_id: &str) -> Result<(), DbError> {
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
async fn seed_network_device_roles(service: &PgService, project_id: &str) -> Result<(), DbError> {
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
/// `SecuritySourceDefaultValues.addDefaultSecuritySources`. Idempotent.
async fn seed_security_sources(
    service: &PgService,
    project_id: &str,
    reseller_id: Option<&str>,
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
        let default_kinds = ["traces", "network-flows", "rum-sessions", "cloud-audit"];
        for kind in default_kinds {
            if !existing_kinds.contains(kind) {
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
    seed_project_defaults_with_reseller(service, project_id, creator_user_id, None, permissions)
        .await
}

/// Seeds all default project lookup rows including network site types, device
/// roles, security sources (respecting `reseller_id`), teams, permissions, and
/// creator membership (`ProjectService.onCreateSuccess`).
pub async fn seed_project_defaults_with_reseller(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    reseller_id: Option<&str>,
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
        seed_security_sources(service, project_id, reseller_id),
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

// ============================================================================
// Project creation defaults & settings validation rules (`ProjectService.ts`)
// ============================================================================

/// The 8 per-feature AI switches a new project starts with ON
/// (`ProjectService.NEW_PROJECT_AI_DEFAULT_COLUMNS`).
pub const NEW_PROJECT_AI_DEFAULT_COLUMNS: &[&str] = &[
    "enableAutomaticIncidentInvestigation",
    "enableAutomaticAlertInvestigation",
    "enableAutomaticSecurityCaseTriage",
    "enableAutomaticSecurityCaseResponse",
    "enableAutomaticDataSecurityAi",
    "enableAutomaticPostmortemDraft",
    "enableAiInsights",
    "autoArchiveNonActionableExceptions",
];

/// Default number prefixes for a newly created project (`NUMBER_PREFIX_COLUMNS`).
pub const NUMBER_PREFIX_COLUMNS: &[(&str, &str, &str)] = &[
    ("incidentNumberPrefix", "Incident Number Prefix", "INC-"),
    (
        "incidentEpisodeNumberPrefix",
        "Incident Episode Number Prefix",
        "IE-",
    ),
    ("alertNumberPrefix", "Alert Number Prefix", "ALT-"),
    (
        "alertEpisodeNumberPrefix",
        "Alert Episode Number Prefix",
        "AE-",
    ),
    (
        "scheduledMaintenanceNumberPrefix",
        "Scheduled Maintenance Number Prefix",
        "SM-",
    ),
    (
        "securityCaseNumberPrefix",
        "Security Case Number Prefix",
        "CASE-",
    ),
];

/// Metadata for each numbered record kind (`NUMBERED_RECORD_KINDS`).
pub const NUMBERED_RECORD_KINDS: &[(&str, &str, &str, &str)] = &[
    (
        "incidentCounter",
        "incidentNumbersStartAt",
        "Incident Numbers Start At",
        "incident",
    ),
    (
        "incidentEpisodeCounter",
        "incidentEpisodeNumbersStartAt",
        "Incident Episode Numbers Start At",
        "incident episode",
    ),
    (
        "alertCounter",
        "alertNumbersStartAt",
        "Alert Numbers Start At",
        "alert",
    ),
    (
        "alertEpisodeCounter",
        "alertEpisodeNumbersStartAt",
        "Alert Episode Numbers Start At",
        "alert episode",
    ),
    (
        "scheduledMaintenanceCounter",
        "scheduledMaintenanceNumbersStartAt",
        "Scheduled Maintenance Numbers Start At",
        "maintenance event",
    ),
    (
        "securityCaseCounter",
        "securityCaseNumbersStartAt",
        "Security Case Numbers Start At",
        "security case",
    ),
];

/// Allowed positive day choices for resolved incident & alert retention
/// (`RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS`). `0` means keep forever.
pub const RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS: &[i64] = &[30, 60, 90, 180, 365, 730, 1095];

/// Allowed positive day choices for discovered device retention
/// (`DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS`). `0` means keep forever.
pub const DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS: &[i64] = &[7, 14, 30, 60, 90, 180, 365];

/// Exact message when a creator already has a project with the same name.
pub const DUPLICATE_PROJECT_NAME_MESSAGE: &str =
    "You already have a project with the same name. Choose another name.";

/// Exact message when `keepIncidentsInPostmortemStatusIds` contains a status
/// that does not belong to the project.
pub const KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE: &str = "One of the postmortem statuses that keep an incident is not one of this project's. Pick them from the project's own postmortem statuses.";

/// Exact message when turning on `requireIncomingRequestSecret` without any secret.
pub const NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE: &str = "This project has no incoming request secret yet, so requiring one would refuse every request to its Incoming Request monitors. Create a secret, send it from your senders, then turn this on.";

/// Exact message when turning on `requireIncomingRequestSecret` without a covering secret.
pub const NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE: &str = "None of this project's incoming request secrets covers a monitor yet, so requiring one would refuse every request to its Incoming Request monitors. Give a secret the monitors or labels it is for, or create one for all monitors, then turn this on.";

/// Exact message when deleting the last covering incoming request secret of a requiring project.
pub const LAST_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This is the project's last incoming request secret that covers a monitor, and the project requires one on every incoming request, so deleting it would refuse every request to its Incoming Request monitors. Create another secret first, or turn off \"Require a secret on every request\".";

/// Exact message when turning on `requireOnCallPolicyWhenDeclaringIncident` without an active policy.
pub const NO_ACTIVE_ON_CALL_POLICY_TO_TURN_ON_MESSAGE: &str = "Create an active on-call policy before requiring one when declaring an incident, otherwise nobody will be able to declare incidents.";

/// Exact message when turning on `requireApprovalForIncidentPublicNotes` without an approver.
pub const NO_INCIDENT_PUBLIC_NOTE_APPROVER_MESSAGE: &str = "Add who approves incident public notes before you turn on approval: nobody could approve a note otherwise.";

/// Exact message when turning on `requireApprovalForScheduledMaintenancePublicNotes` without an approver.
pub const NO_MAINTENANCE_PUBLIC_NOTE_APPROVER_MESSAGE: &str = "Add who approves scheduled maintenance public notes before you turn on approval: nobody could approve a note otherwise.";

/// Exact message when writing `callVoice` on OneUptime Cloud.
pub const PROJECT_CALL_VOICE_NOT_ON_CLOUD_MESSAGE: &str = "On OneUptime Cloud, calls through OneUptime's Twilio account speak with OneUptime's voice. To choose the voice of your project's calls, add a Twilio config of your own in Project Settings > Notifications > Notification Channels, and choose its call voice.";

/// Exact message when writing `callVoice` while `letProjectsChooseCallVoice` is off.
pub const PROJECT_CALL_VOICE_NOT_OFFERED_MESSAGE: &str = "This server does not let projects choose the voice of their calls through its Twilio account, so they speak with the server's voice. A master admin can let projects choose in Admin Dashboard > Settings > Call and SMS. A Twilio config of the project's own has a voice of its own.";

/// Offered Twilio call voices (`CALL_VOICE_VALUES`).
pub const CALL_VOICE_VALUES: &[&str] = &[
    "Polly.Joanna-Neural",
    "Polly.Matthew-Neural",
    "Polly.Amy-Neural",
    "Polly.Brian-Neural",
    "Google.en-US-Neural2-F",
    "Google.en-US-Neural2-J",
];

const MAX_TELEMETRY_RETENTION_DAYS: i64 = 3650;
const MAX_NUMBER_PREFIX_LENGTH: usize = 20;
const MAX_NEXT_NUMBER: i64 = 1_000_000_000;
const MAX_AI_CONTEXT_CHARACTERS: usize = 20_000;
const MIN_RISK_CASE_THRESHOLD: i64 = 10;
const MAX_RISK_CASE_THRESHOLD: i64 = 10_000;
const MIN_AUTO_RESPONSE_BLOCKS_PER_HOUR: i64 = 1;
const MAX_AUTO_RESPONSE_BLOCKS_PER_HOUR: i64 = 500;
const MIN_SECURITY_CASE_AI_HOLD_MINUTES: i64 = 1;
const MAX_SECURITY_CASE_AI_HOLD_MINUTES: i64 = 30;
const AUDIT_LOG_MIN_RETENTION_DAYS: i64 = 7;
const AUDIT_LOG_MAX_RETENTION_DAYS: i64 = 180;
const CALL_MESSAGE_TEMPLATE_MAX_LENGTH: usize = 500;
const MAX_TRUSTED_PROXIES: usize = 500;
const MAX_TRUSTED_PROXIES_TEXT_LENGTH: usize = 64 * 1024;
const MAX_ACCESS_LOG_FORMAT_LENGTH: usize = 2_000;
const MAX_DEFAULT_TABLE_COLUMNS_TABLES: usize = 500;
const MAX_TABLE_KEY_LENGTH: usize = 200;
const MAX_TABLE_LAYOUT_COLUMN_IDS: usize = 300;
const MAX_TABLE_COLUMN_ID_LENGTH: usize = 300;
const MAX_PAGING_LADDER_DEFAULT_STEPS: usize = 20;
const MAX_PAGING_LADDER_WAIT_IN_MINUTES: i64 = 1440;
const MAX_KEPT_POSTMORTEM_STATUSES: usize = 50;
const MAX_DATA_RESIDENCY_LENGTH: usize = 100;
const MAX_TELEMETRY_BUDGET_VALUE: f64 = 1_000_000.0;

const NETWORK_TOPOLOGY_LAYOUTS: &[&str] = &["force", "tiered", "radial", "star", "parentChild"];

const CALL_MESSAGE_VARIABLES: &[&str] = &[
    "title",
    "severity",
    "resourcesAffected",
    "state",
    "number",
    "description",
];

const PAGING_LADDER_DEFAULT_CHANNELS: &[&str] = &[
    "Push",
    "Email",
    "SMS",
    "Call",
    "WhatsApp",
    "Telegram",
    "Slack",
    "Microsoft Teams",
    "Mattermost",
    "Webhook",
];

const REPEAT_EVERY_MINUTES_OPTIONS: &[i64] = &[1, 2, 3, 5, 10, 15, 30];

const TELEMETRY_BUDGET_OVERRIDE_COLUMNS: &[&str] = &[
    "logsDailyIngestionBudgetInGB",
    "tracesDailyIngestionBudgetInGB",
    "metricsDailyIngestionBudgetInGB",
    "profilesDailyIngestionBudgetInGB",
    "securityEventsDailyIngestionBudgetInGB",
    "logsIngestionRateLimitInMBPerSecond",
    "tracesIngestionRateLimitInMBPerSecond",
    "metricsIngestionRateLimitInMBPerSecond",
    "profilesIngestionRateLimitInMBPerSecond",
    "securityEventsIngestionRateLimitInMBPerSecond",
    "totalDailyIngestionBudgetInGB",
    "totalIngestionRateLimitInMBPerSecond",
];

const TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS: &[&str] = &[
    "projectLogsDailyIngestionBudgetInGB",
    "projectTracesDailyIngestionBudgetInGB",
    "projectMetricsDailyIngestionBudgetInGB",
    "projectProfilesDailyIngestionBudgetInGB",
    "projectSecurityEventsDailyIngestionBudgetInGB",
];

const UTM_AND_ATTRIBUTION_COLUMNS: &[&str] = &[
    "utmCampaign",
    "utmSource",
    "utmMedium",
    "utmTerm",
    "utmContent",
    "utmId",
    "utmSourcePlatform",
    "utmCreativeFormat",
    "utmMarketingTactic",
    "gadSource",
    "gadCampaignId",
    "utmUrl",
    "clickIds",
    "firstTouchAttribution",
];

fn coerce_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            (f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64)
                .then_some(f as i64)
        }),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let bytes = trimmed.as_bytes();
            let rest = if bytes.first() == Some(&b'-') {
                &trimmed[1..]
            } else {
                trimmed
            };
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            trimmed.parse::<i64>().ok()
        }
        _ => None,
    }
}

fn coerce_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

fn format_commas(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if neg {
        format!("-{formatted}")
    } else {
        formatted
    }
}

/// Applies all Node `ProjectService.onBeforeCreate` new-project defaults
/// (prefixes, 8 AI switches ON, `enableSecurityRiskCases = true`,
/// `securityTrustPrivateAddresses = false`, `requireUniqueNames = true`)
/// without overriding values explicitly set by the create request.
pub fn apply_new_project_defaults(data: &mut PgRow) {
    for &(column, _, default_prefix) in NUMBER_PREFIX_COLUMNS {
        let missing_or_empty = match data.get(column) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        };
        if missing_or_empty {
            data.insert(
                column.to_string(),
                Value::String(default_prefix.to_string()),
            );
        }
    }

    for &column in NEW_PROJECT_AI_DEFAULT_COLUMNS {
        if data.get(column).is_none_or(Value::is_null) {
            data.insert(column.to_string(), Value::Bool(true));
        }
    }

    if data
        .get("enableSecurityRiskCases")
        .is_none_or(Value::is_null)
    {
        data.insert("enableSecurityRiskCases".to_string(), Value::Bool(true));
    }
    if data
        .get("securityTrustPrivateAddresses")
        .is_none_or(Value::is_null)
    {
        data.insert(
            "securityTrustPrivateAddresses".to_string(),
            Value::Bool(false),
        );
    }
    if data.get("requireUniqueNames").is_none_or(Value::is_null) {
        data.insert("requireUniqueNames".to_string(), Value::Bool(true));
    }
}

/// Validates and normalizes all synchronous project settings on create and
/// update, matching Node's `ProjectService.onBeforeCreate` / `onBeforeUpdate`.
pub fn validate_project_settings(
    data: &mut PgRow,
    billing_enabled: bool,
    is_create: bool,
) -> Result<(), DbError> {
    apply_data_residency_rules(data, billing_enabled)?;
    apply_number_prefix_rules(data)?;
    apply_next_number_rules(data)?;
    apply_ai_daily_limit_rules(data, billing_enabled)?;
    apply_ai_run_limit_rules(data)?;
    apply_telemetry_ingestion_budget_rules(data)?;
    apply_project_max_telemetry_retention_rule(data)?;
    apply_ai_context_rules(data)?;
    apply_security_risk_rules(data)?;
    apply_security_automatic_response_limit_rules(data)?;
    apply_security_case_ai_hold_rules(data, is_create)?;
    apply_security_trusted_proxy_rules(data)?;
    apply_security_access_log_format_rules(data)?;
    apply_default_network_topology_layout_rules(data)?;
    apply_discovered_device_retention_rules(data)?;
    apply_resolved_record_retention_rules(data)?;
    apply_default_table_columns_rules(data)?;
    apply_default_paging_ladder_rules(data)?;
    apply_audit_log_retention_rules(data)?;
    apply_call_message_template_rules(data)?;
    Ok(())
}

fn apply_data_residency_rules(data: &mut PgRow, billing_enabled: bool) -> Result<(), DbError> {
    let Some(raw) = data.get("dataResidency").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(s) = raw.as_str() else {
        return Err(DbError::BadData("Data residency must be text.".to_string()));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        data.insert("dataResidency".to_string(), Value::Null);
        return Ok(());
    }
    if trimmed.chars().count() > MAX_DATA_RESIDENCY_LENGTH {
        return Err(DbError::BadData(format!(
            "Data residency cannot be more than {MAX_DATA_RESIDENCY_LENGTH} characters."
        )));
    }
    if !billing_enabled {
        return Err(DbError::BadData(
            "Data residency can only be set when billing is enabled.".to_string(),
        ));
    }
    data.insert(
        "dataResidency".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

fn is_allowed_prefix_char(c: char) -> bool {
    c.is_alphabetic()
        || c.is_numeric()
        || matches!(c, '_' | '.' | ':' | '#' | '/' | '-')
        || matches!(
            c as u32,
            0x0300..=0x036F | 0x0900..=0x097F | 0x0980..=0x09FF
        )
}

fn apply_number_prefix_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &(column, title, _) in NUMBER_PREFIX_COLUMNS {
        let Some(raw) = data.get(column).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let Some(s) = raw.as_str() else {
            return Err(DbError::BadData(format!(
                "{title}: Use only letters, numbers and - _ . / : # (no spaces)."
            )));
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            data.insert(column.to_string(), Value::Null);
            continue;
        }
        if trimmed.chars().count() > MAX_NUMBER_PREFIX_LENGTH {
            return Err(DbError::BadData(format!(
                "{title}: Use 20 characters or fewer."
            )));
        }
        if !trimmed.chars().all(is_allowed_prefix_char) {
            return Err(DbError::BadData(format!(
                "{title}: Use only letters, numbers and - _ . / : # (no spaces)."
            )));
        }
        if trimmed.chars().last().is_some_and(|c| c.is_numeric()) {
            return Err(DbError::BadData(format!(
                "{title}: End with a letter or a symbol such as -. A digit at the end runs into the number: SEV1 would make SEV142."
            )));
        }
        data.insert(column.to_string(), Value::String(trimmed.to_string()));
    }
    Ok(())
}

fn apply_next_number_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &(_, starts_at_col, title, _) in NUMBERED_RECORD_KINDS {
        let Some(raw) = data.get(starts_at_col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(starts_at_col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(format!(
                "{title}: Use a whole number, like 1000."
            )));
        };
        if num < 1 {
            return Err(DbError::BadData(format!(
                "{title}: Use a number of 1 or more."
            )));
        }
        if num > MAX_NEXT_NUMBER {
            return Err(DbError::BadData(format!(
                "{title}: Use a number no higher than 1,000,000,000."
            )));
        }
        data.insert(starts_at_col.to_string(), json!(num));
    }
    Ok(())
}

fn apply_ai_daily_limit_rules(data: &mut PgRow, billing_enabled: bool) -> Result<(), DbError> {
    const TOKEN_LIMIT_ERROR: &str = "The daily AI token limit must be a whole number from 1 to 2,000,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";
    const SPEND_LIMIT_ERROR: &str = "The daily AI spend limit must be a whole number of US dollars from 1 to 1,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";
    let specs: [(&str, &str, i64, i64); 2] = [
        ("aiDailyTokenLimit", TOKEN_LIMIT_ERROR, 1, 2_000_000_000),
        ("aiDailySpendLimitInUSD", SPEND_LIMIT_ERROR, 1, 1_000_000),
    ];
    for (col, err_msg, min, max) in specs {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(err_msg.to_string()));
        };
        if num < min || num > max {
            return Err(DbError::BadData(err_msg.to_string()));
        }
        if col == "aiDailySpendLimitInUSD" && !billing_enabled {
            return Err(DbError::BadData(
                "The daily AI spend limit counts AI credits, which this server does not bill, so it can only be set where billing is enabled. Use the daily AI token limit instead.".to_string(),
            ));
        }
        data.insert(col.to_string(), json!(num));
    }
    Ok(())
}

fn apply_ai_run_limit_rules(data: &mut PgRow) -> Result<(), DbError> {
    let specs: [(&str, &str, i64, i64, bool); 5] = [
        (
            "aiRunMaxModelCalls",
            "The limit of model calls per run",
            1,
            100_000,
            false,
        ),
        (
            "aiRunMaxToolCalls",
            "The limit of tool calls per run",
            1,
            100_000,
            false,
        ),
        (
            "aiRunMaxTokens",
            "The limit of tokens per run",
            1_000,
            2_000_000_000,
            false,
        ),
        (
            "aiRunTimeLimitInMinutes",
            "The time limit per run",
            1,
            1440,
            true,
        ),
        (
            "aiRunCommandTimeLimitInMinutes",
            "The time limit per command",
            1,
            120,
            true,
        ),
    ];
    for (col, label, min, max, is_time) in specs {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let empty = if is_time {
            "Leave it empty for the default."
        } else {
            "Leave it empty for no limit."
        };
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(format!(
                "{label} must be a whole number from {} to {}. {empty}",
                format_commas(min),
                format_commas(max)
            )));
        };
        if num < min || num > max {
            return Err(DbError::BadData(format!(
                "{label} must be a whole number from {} to {}. {empty}",
                format_commas(min),
                format_commas(max)
            )));
        }
        data.insert(col.to_string(), json!(num));
    }
    Ok(())
}

fn apply_telemetry_ingestion_budget_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &col in TELEMETRY_BUDGET_OVERRIDE_COLUMNS {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(val) = coerce_f64(&raw) else {
            return Err(DbError::BadData(format!(
                "{col} must be a non-negative number up to 1,000,000."
            )));
        };
        if !(0.0..=MAX_TELEMETRY_BUDGET_VALUE).contains(&val) {
            return Err(DbError::BadData(format!(
                "{col} must be a non-negative number up to 1,000,000."
            )));
        }
        data.insert(col.to_string(), json!(val));
    }
    for &col in TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(val) = coerce_f64(&raw) else {
            return Err(DbError::BadData(format!(
                "{col} must be a positive number up to 1,000,000."
            )));
        };
        if val <= 0.0 || val > MAX_TELEMETRY_BUDGET_VALUE {
            return Err(DbError::BadData(format!(
                "{col} must be a positive number up to 1,000,000."
            )));
        }
        data.insert(col.to_string(), json!(val));
    }
    Ok(())
}

fn apply_project_max_telemetry_retention_rule(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("maxTelemetryRetentionInDays").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    if let Some(s) = raw.as_str() {
        if s.trim().is_empty() {
            data.insert("maxTelemetryRetentionInDays".to_string(), Value::Null);
            return Ok(());
        }
    }
    let Some(days) = coerce_i64(&raw) else {
        return Err(DbError::BadData(format!(
            "maxTelemetryRetentionInDays must be a whole number between 1 and {MAX_TELEMETRY_RETENTION_DAYS}."
        )));
    };
    if !(1..=MAX_TELEMETRY_RETENTION_DAYS).contains(&days) {
        return Err(DbError::BadData(format!(
            "maxTelemetryRetentionInDays must be a whole number between 1 and {MAX_TELEMETRY_RETENTION_DAYS}."
        )));
    }
    data.insert("maxTelemetryRetentionInDays".to_string(), json!(days));
    Ok(())
}

fn apply_ai_context_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("aiContext").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData("AI context must be text.".to_string()));
    };
    if text.trim().is_empty() {
        data.insert("aiContext".to_string(), Value::Null);
        return Ok(());
    }
    if text.chars().count() > MAX_AI_CONTEXT_CHARACTERS {
        return Err(DbError::BadData(format!(
            "Project AI context cannot be more than {} characters.",
            format_commas(MAX_AI_CONTEXT_CHARACTERS as i64)
        )));
    }
    Ok(())
}

fn apply_security_risk_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityRiskCaseThreshold").cloned() else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(format!(
            "Risk case threshold must be a whole number from {MIN_RISK_CASE_THRESHOLD} to {MAX_RISK_CASE_THRESHOLD}."
        )));
    };
    if !(MIN_RISK_CASE_THRESHOLD..=MAX_RISK_CASE_THRESHOLD).contains(&val) {
        return Err(DbError::BadData(format!(
            "Risk case threshold must be a whole number from {MIN_RISK_CASE_THRESHOLD} to {MAX_RISK_CASE_THRESHOLD}."
        )));
    }
    data.insert("securityRiskCaseThreshold".to_string(), json!(val));
    Ok(())
}

fn apply_security_automatic_response_limit_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data
        .get("securityAutomaticResponseMaxBlocksPerHour")
        .cloned()
    else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(
            "Set the hourly limit to a whole number of blocks from 1 to 500.".to_string(),
        ));
    };
    if !(MIN_AUTO_RESPONSE_BLOCKS_PER_HOUR..=MAX_AUTO_RESPONSE_BLOCKS_PER_HOUR).contains(&val) {
        return Err(DbError::BadData(
            "Set the hourly limit to a whole number of blocks from 1 to 500.".to_string(),
        ));
    }
    data.insert(
        "securityAutomaticResponseMaxBlocksPerHour".to_string(),
        json!(val),
    );
    Ok(())
}

fn apply_security_case_ai_hold_rules(data: &mut PgRow, is_create: bool) -> Result<(), DbError> {
    if is_create
        && data
            .get("securityCaseAiHoldBelowPriorityId")
            .is_some_and(|v| !v.is_null())
    {
        return Err(DbError::BadData(
            "Pick the priority OneUptime AI responds first below once the project has its case priorities.".to_string(),
        ));
    }
    let Some(raw) = data.get("securityCaseAiHoldMinutes").cloned() else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(format!(
            "OneUptime AI holds a case's alerts for a whole number of minutes from {MIN_SECURITY_CASE_AI_HOLD_MINUTES} to {MAX_SECURITY_CASE_AI_HOLD_MINUTES}."
        )));
    };
    if !(MIN_SECURITY_CASE_AI_HOLD_MINUTES..=MAX_SECURITY_CASE_AI_HOLD_MINUTES).contains(&val) {
        return Err(DbError::BadData(format!(
            "OneUptime AI holds a case's alerts for a whole number of minutes from {MIN_SECURITY_CASE_AI_HOLD_MINUTES} to {MAX_SECURITY_CASE_AI_HOLD_MINUTES}."
        )));
    }
    data.insert("securityCaseAiHoldMinutes".to_string(), json!(val));
    Ok(())
}

fn parse_trusted_proxy_entry(raw: &str) -> Result<(String, bool), ()> {
    let trimmed = raw.trim();
    if let Some((addr_str, prefix_str)) = trimmed.split_once('/') {
        let ip: IpAddr = addr_str.trim().parse().map_err(|_| ())?;
        let prefix: u8 = prefix_str.trim().parse().map_err(|_| ())?;
        match ip {
            IpAddr::V4(v4) => {
                if prefix > 32 {
                    return Err(());
                }
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                let net = std::net::Ipv4Addr::from(u32::from(v4) & mask);
                let too_broad = prefix < 8;
                Ok((format!("{net}/{prefix}"), too_broad))
            }
            IpAddr::V6(v6) => {
                if prefix > 128 {
                    return Err(());
                }
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                let net = std::net::Ipv6Addr::from(u128::from(v6) & mask);
                let too_broad = prefix < 16;
                Ok((format!("{net}/{prefix}"), too_broad))
            }
        }
    } else {
        let ip: IpAddr = trimmed.parse().map_err(|_| ())?;
        Ok((ip.to_string(), false))
    }
}

fn apply_security_trusted_proxy_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityTrustedProxies").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "Trusted Proxies must be text: one IP address or range a line.".to_string(),
        ));
    };
    if text.len() > MAX_TRUSTED_PROXIES_TEXT_LENGTH {
        return Err(DbError::BadData(
            "Trusted Proxies is too long. Use ranges, such as 203.0.113.0/24, for a block of addresses.".to_string(),
        ));
    }

    let mut normalized: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in text.lines() {
        let without_comment = line.split('#').next().unwrap_or(line);
        for part in without_comment.split(',') {
            let entry = part.trim();
            if entry.is_empty() {
                continue;
            }
            match parse_trusted_proxy_entry(entry) {
                Err(()) => {
                    let quoted: String = if entry.chars().count() > 60 {
                        let prefix: String = entry.chars().take(59).collect();
                        format!("{prefix}…")
                    } else {
                        entry.to_string()
                    };
                    return Err(DbError::BadData(format!(
                        "\"{quoted}\" is not an IP address or a range. Write an address, such as 203.0.113.7, or a range, such as 203.0.113.0/24."
                    )));
                }
                Ok((canon, true)) => {
                    return Err(DbError::BadData(format!(
                        "{canon} covers too much of the internet to be a proxy. List your proxy's own addresses or ranges, such as 203.0.113.0/24."
                    )));
                }
                Ok((canon, false)) => {
                    if seen.insert(canon.clone()) {
                        normalized.push(canon);
                    }
                }
            }
        }
    }

    if normalized.len() > MAX_TRUSTED_PROXIES {
        return Err(DbError::BadData(format!(
            "Trusted Proxies can hold {MAX_TRUSTED_PROXIES} addresses and ranges. Use ranges, such as 203.0.113.0/24, for a block of addresses."
        )));
    }

    if normalized.is_empty() {
        data.insert("securityTrustedProxies".to_string(), Value::Null);
    } else {
        data.insert(
            "securityTrustedProxies".to_string(),
            Value::String(normalized.join("\n")),
        );
    }
    Ok(())
}

fn apply_security_access_log_format_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityAccessLogFormat").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "Your access log format must be text: an nginx log_format.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("securityAccessLogFormat".to_string(), Value::Null);
        return Ok(());
    }
    if trimmed.chars().count() > MAX_ACCESS_LOG_FORMAT_LENGTH {
        return Err(DbError::BadData(format!(
            "Your log format is too long. OneUptime reads one of up to {MAX_ACCESS_LOG_FORMAT_LENGTH} characters."
        )));
    }
    let haproxy_words = [
        "log-format ",
        "option httplog",
        "option httpslog",
        "%ci",
        "%[src",
        "%{+Q}r",
        "%ST",
        "%tsc",
    ];
    if !trimmed.contains('$') && haproxy_words.iter().any(|w| trimmed.contains(w)) {
        return Err(DbError::BadData(
            "This is an HAProxy log format. OneUptime reads HAProxy's httplog and httpslog lines as they are, so leave this empty.".to_string(),
        ));
    }

    // Check unclosed quotes matching nginx directive quoting.
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(DbError::BadData(
                    "A quote in your log format never closes. Paste it as your nginx.conf writes it.".to_string(),
                ));
            }
            continue;
        }
        i += 1;
    }

    // Extract $variable names.
    let mut vars: Vec<String> = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'$' {
            let start = pos + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                vars.push(trimmed[start..end].to_string());
                pos = end;
                continue;
            }
        }
        pos += 1;
    }

    if vars.is_empty() {
        return Err(DbError::BadData(
            "This is no nginx log format: it names no field, such as $remote_addr.".to_string(),
        ));
    }
    if !vars
        .iter()
        .any(|v| v == "remote_addr" || v == "realip_remote_addr")
    {
        return Err(DbError::BadData(
            "Your log format must log the address that connected, $remote_addr, so OneUptime can tell whether it was a proxy you trust.".to_string(),
        ));
    }

    data.insert(
        "securityAccessLogFormat".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

fn apply_default_network_topology_layout_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultNetworkTopologyLayout").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "The default network topology layout must be text.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("defaultNetworkTopologyLayout".to_string(), Value::Null);
        return Ok(());
    }
    if !NETWORK_TOPOLOGY_LAYOUTS.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "The default network topology layout must be one of {}.",
            NETWORK_TOPOLOGY_LAYOUTS.join(", ")
        )));
    }
    data.insert(
        "defaultNetworkTopologyLayout".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

fn apply_discovered_device_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("discoveredDeviceRetentionInDays").cloned() else {
        return Ok(());
    };
    let refusal = "Pick how long a discovered device stays once it is no longer seen: 7, 14, 30, 60, 90, 180 or 365 days, or 0 to keep every device.";
    let Some(days) = coerce_i64(&raw) else {
        return Err(DbError::BadData(refusal.to_string()));
    };
    if days != 0 && !DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS.contains(&days) {
        return Err(DbError::BadData(refusal.to_string()));
    }
    data.insert("discoveredDeviceRetentionInDays".to_string(), json!(days));
    Ok(())
}

fn apply_resolved_record_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(raw) = data.get("keepIncidentsInPostmortemStatusIds").cloned() {
        if !raw.is_null() {
            let Some(arr) = raw.as_array() else {
                return Err(DbError::BadData(
                    "Pick the postmortem statuses that keep an incident as a list of their ids, or leave it empty for the Completed status.".to_string(),
                ));
            };
            if arr.is_empty() {
                return Err(DbError::BadData(
                    "Pick at least one postmortem status that keeps an incident, or turn off keeping incidents with a completed postmortem.".to_string(),
                ));
            }
            if arr.len() > MAX_KEPT_POSTMORTEM_STATUSES {
                return Err(DbError::BadData(format!(
                    "Pick at most {MAX_KEPT_POSTMORTEM_STATUSES} postmortem statuses that keep an incident."
                )));
            }
            let mut normalized: Vec<Value> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(DbError::BadData(
                        "Each postmortem status that keeps an incident is named by its id."
                            .to_string(),
                    ));
                };
                let parsed = Uuid::parse_str(s.trim()).map_err(|_| {
                    DbError::BadData(
                        "Each postmortem status that keeps an incident is named by its id."
                            .to_string(),
                    )
                })?;
                let lower = parsed.to_string();
                if seen.insert(lower.clone()) {
                    normalized.push(Value::String(lower));
                }
            }
            data.insert(
                "keepIncidentsInPostmortemStatusIds".to_string(),
                Value::Array(normalized),
            );
        }
    }

    for (column, noun) in [
        ("incidentRetentionInDays", "incident"),
        ("alertRetentionInDays", "alert"),
    ] {
        let Some(raw) = data.get(column).cloned() else {
            continue;
        };
        let refusal = format!(
            "Pick how long a resolved {noun} is kept: 30, 60, 90, 180, 365, 730 or 1095 days, or 0 to keep every {noun}."
        );
        let Some(days) = coerce_i64(&raw) else {
            return Err(DbError::BadData(refusal));
        };
        if days != 0 && !RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS.contains(&days) {
            return Err(DbError::BadData(refusal));
        }
        data.insert(column.to_string(), json!(days));
    }
    Ok(())
}

fn apply_default_table_columns_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultTableColumns").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(obj) = raw.as_object() else {
        return Err(DbError::BadData(
            "Default table columns must be an object of lists to their columns.".to_string(),
        ));
    };
    if obj.len() > MAX_DEFAULT_TABLE_COLUMNS_TABLES {
        return Err(DbError::BadData(format!(
            "Default table columns can be kept for at most {MAX_DEFAULT_TABLE_COLUMNS_TABLES} lists."
        )));
    }
    let mut cleaned = Map::new();
    for (key, layout_val) in obj {
        if key.trim().is_empty() || key.len() > MAX_TABLE_KEY_LENGTH {
            return Err(DbError::BadData(format!(
                "A list's key must be 1 to {MAX_TABLE_KEY_LENGTH} characters long."
            )));
        }
        let Some(layout_obj) = layout_val.as_object() else {
            return Err(DbError::BadData(format!(
                "The default columns of {key} must be an object with order and hidden."
            )));
        };
        let mut order_out: Vec<Value> = Vec::new();
        let mut hidden_out: Vec<Value> = Vec::new();
        for (list_name, target) in [("order", &mut order_out), ("hidden", &mut hidden_out)] {
            if let Some(ids_val) = layout_obj.get(list_name) {
                let Some(ids) = ids_val.as_array() else {
                    return Err(DbError::BadData(format!(
                        "The {list_name} of {key}'s default columns must be a list of column ids."
                    )));
                };
                if ids.len() > MAX_TABLE_LAYOUT_COLUMN_IDS {
                    return Err(DbError::BadData(format!(
                        "The {list_name} of {key}'s default columns can name at most {MAX_TABLE_LAYOUT_COLUMN_IDS} columns."
                    )));
                }
                let mut seen: HashSet<String> = HashSet::new();
                for id_val in ids {
                    let Some(id_str) = id_val.as_str() else {
                        return Err(DbError::BadData(format!(
                            "Each column id in {key}'s default columns must be text of 1 to {MAX_TABLE_COLUMN_ID_LENGTH} characters."
                        )));
                    };
                    if id_str.is_empty() || id_str.len() > MAX_TABLE_COLUMN_ID_LENGTH {
                        return Err(DbError::BadData(format!(
                            "Each column id in {key}'s default columns must be text of 1 to {MAX_TABLE_COLUMN_ID_LENGTH} characters."
                        )));
                    }
                    if seen.insert(id_str.to_string()) {
                        target.push(Value::String(id_str.to_string()));
                    }
                }
            }
        }
        if !order_out.is_empty() || !hidden_out.is_empty() {
            cleaned.insert(
                key.clone(),
                json!({ "order": order_out, "hidden": hidden_out }),
            );
        }
    }
    if cleaned.is_empty() {
        data.insert("defaultTableColumns".to_string(), Value::Null);
    } else {
        data.insert("defaultTableColumns".to_string(), Value::Object(cleaned));
    }
    Ok(())
}

fn apply_default_paging_ladder_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultPagingLadder").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(arr) = raw.as_array() else {
        return Err(DbError::BadData(
            "The default ladder was not sent in a way OneUptime can read. Reload the page, then save again.".to_string(),
        ));
    };
    if arr.len() > MAX_PAGING_LADDER_DEFAULT_STEPS {
        return Err(DbError::BadData(format!(
            "A default ladder has at most {MAX_PAGING_LADDER_DEFAULT_STEPS} steps. Remove some, then save."
        )));
    }
    let mut normalized: Vec<(i64, usize, Map<String, Value>)> = Vec::new();
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    for entry in arr {
        let Some(step) = entry.as_object() else {
            return Err(DbError::BadData(
                "Each step of the default ladder needs a way to reach people and a wait. Choose both, then save.".to_string(),
            ));
        };
        let Some(channel) = step
            .get("channel")
            .and_then(Value::as_str)
            .filter(|c| PAGING_LADDER_DEFAULT_CHANNELS.contains(c))
        else {
            return Err(DbError::BadData(
                "A step of the default ladder names a way to reach people that a default cannot use. Choose push, email, SMS, a phone call or another listed way, then save.".to_string(),
            ));
        };
        let Some(wait) = step.get("notifyAfterMinutes").and_then(|v| {
            let n = v.as_i64()?;
            (0..=MAX_PAGING_LADDER_WAIT_IN_MINUTES)
                .contains(&n)
                .then_some(n)
        }) else {
            return Err(DbError::BadData(
                "A step's wait must be a whole number of minutes from 0 to 1440 (a day). Choose another wait, then save.".to_string(),
            ));
        };
        let level = match step.get("pushNotificationLevel") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if matches!(s.as_str(), "Critical" | "Standard") => {
                Some(s.clone())
            }
            _ => {
                return Err(DbError::BadData(
                    "A push step must sound as a Critical alert or a Standard notification. Choose one, then save.".to_string(),
                ));
            }
        };
        let repeat = match step.get("repeatEveryMinutes") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let Some(n) = v.as_i64() else {
                    return Err(DbError::BadData(
                        "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save.".to_string(),
                    ));
                };
                if n != 0 && !REPEAT_EVERY_MINUTES_OPTIONS.contains(&n) {
                    return Err(DbError::BadData(
                        "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save.".to_string(),
                    ));
                }
                if channel != "Push" && n != 0 {
                    return Err(DbError::BadData(
                        "Only a push step can repeat until acknowledged. Turn repeating off for the other steps, then save.".to_string(),
                    ));
                }
                Some(n)
            }
        };

        if !seen.insert((channel.to_string(), wait)) {
            continue;
        }
        let mut clean_step = Map::new();
        clean_step.insert("channel".to_string(), Value::String(channel.to_string()));
        clean_step.insert("notifyAfterMinutes".to_string(), json!(wait));
        if channel == "Push" {
            if let Some(lv) = level {
                clean_step.insert("pushNotificationLevel".to_string(), Value::String(lv));
            }
            if let Some(rep) = repeat.filter(|&r| r > 0) {
                clean_step.insert("repeatEveryMinutes".to_string(), json!(rep));
            }
        }
        let ch_order = PAGING_LADDER_DEFAULT_CHANNELS
            .iter()
            .position(|&c| c == channel)
            .unwrap_or(usize::MAX);
        normalized.push((wait, ch_order, clean_step));
    }

    if normalized.is_empty() {
        data.insert("defaultPagingLadder".to_string(), Value::Null);
    } else {
        normalized.sort_by_key(|(wait, ch_order, _)| (*wait, *ch_order));
        let steps: Vec<Value> = normalized
            .into_iter()
            .map(|(_, _, step)| Value::Object(step))
            .collect();
        data.insert("defaultPagingLadder".to_string(), Value::Array(steps));
    }
    Ok(())
}

fn apply_audit_log_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("auditLogsRetentionInDays").cloned() else {
        return Ok(());
    };
    let refusal = format!(
        "Audit log retention must be a whole number of days from {AUDIT_LOG_MIN_RETENTION_DAYS} to {AUDIT_LOG_MAX_RETENTION_DAYS}."
    );
    let Some(days) = coerce_i64(&raw) else {
        return Err(DbError::BadData(refusal));
    };
    if !(AUDIT_LOG_MIN_RETENTION_DAYS..=AUDIT_LOG_MAX_RETENTION_DAYS).contains(&days) {
        return Err(DbError::BadData(refusal));
    }
    data.insert("auditLogsRetentionInDays".to_string(), json!(days));
    Ok(())
}

fn apply_call_message_template_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("callMessageTemplate").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "A call message is text. Write it as text, or leave it empty.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("callMessageTemplate".to_string(), Value::Null);
        return Ok(());
    }
    if trimmed.chars().count() > CALL_MESSAGE_TEMPLATE_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "A call message holds up to {CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters. Make it shorter."
        )));
    }
    let mut rest = trimmed;
    while let Some(open) = rest.find("{{") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            break;
        };
        let var_name = after_open[..close].trim();
        if !var_name.is_empty() && !CALL_MESSAGE_VARIABLES.contains(&var_name) {
            let allowed: Vec<String> = CALL_MESSAGE_VARIABLES
                .iter()
                .map(|v| format!("{{{{{v}}}}}"))
                .collect();
            return Err(DbError::BadData(format!(
                "{{{{{var_name}}}}} is not something a call can say. A call message can say {}.",
                allowed.join(", ")
            )));
        }
        rest = &after_open[close + 2..];
    }
    data.insert(
        "callMessageTemplate".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

/// Validates and normalizes `Project.callVoice` (including the server's
/// `letProjectsChooseCallVoice` switch and Cloud restriction).
pub async fn apply_call_voice_rules(
    service: &PgService,
    data: &mut PgRow,
    props: &InteractionProps,
    billing_enabled: bool,
) -> Result<(), DbError> {
    let Some(raw) = data.get("callVoice").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        let display: String = raw.to_string().chars().take(100).collect();
        return Err(DbError::BadData(format!(
            "The call voice \"{display}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
            CALL_VOICE_VALUES.join(", ")
        )));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("callVoice".to_string(), Value::Null);
        return Ok(());
    }
    if !CALL_VOICE_VALUES.contains(&trimmed) {
        let display: String = trimmed.chars().take(100).collect();
        return Err(DbError::BadData(format!(
            "The call voice \"{display}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
            CALL_VOICE_VALUES.join(", ")
        )));
    }
    if !props.is_root {
        if billing_enabled {
            return Err(DbError::BadData(
                PROJECT_CALL_VOICE_NOT_ON_CLOUD_MESSAGE.to_string(),
            ));
        }
        let mut can_choose = false;
        if let Some(gc_table) = find_table("GlobalConfig") {
            let sel =
                Map::from_iter([("letProjectsChooseCallVoice".to_string(), Value::Bool(true))]);
            if let Ok(found) = service
                .find_by(
                    gc_table,
                    Map::new(),
                    Some(&sel),
                    None,
                    0,
                    1,
                    &root_no_hooks(),
                    false,
                )
                .await
            {
                can_choose = found
                    .rows
                    .first()
                    .and_then(|r| r.get("letProjectsChooseCallVoice"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
        }
        if !can_choose {
            return Err(DbError::BadData(
                PROJECT_CALL_VOICE_NOT_OFFERED_MESSAGE.to_string(),
            ));
        }
    }
    data.insert("callVoice".to_string(), Value::String(trimmed.to_string()));
    Ok(())
}

/// What somebody who is not a master admin is told when the server lets only its admins create
/// projects (`ProjectService.onBeforeCreate`, `disableUserProjectCreation`).
pub const PROJECT_CREATION_RESTRICTED_MESSAGE: &str = "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.";

/// Checks creator existence, `GlobalConfig.disableUserProjectCreation`,
/// duplicate project name for the creator, and copies creator contact &
/// attribution fields onto `data` (`ProjectService.onBeforeCreate`).
pub async fn apply_creator_checks_and_contact(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    data: &mut PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let raw_name = data
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let Some(project_name) = raw_name else {
        return Err(DbError::BadData("Give the project a name.".to_string()));
    };

    let creator_id = if !props.is_root {
        let uid = props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::NotAuthorized("You must be signed in to create a project.".to_string())
            })?
            .to_string();
        data.insert("createdByUserId".to_string(), Value::String(uid.clone()));
        Some(uid)
    } else {
        props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                data.get("createdByUserId")
                    .and_then(ou_db_pg::relation_id::read)
            })
    };

    let Some(creator_id) = creator_id else {
        return Ok(());
    };

    if let (Some(user_table), Ok(creator_uuid)) =
        (find_table("User"), Uuid::parse_str(creator_id.trim()))
    {
        let mut uselect = Map::from_iter([
            ("name".to_string(), Value::Bool(true)),
            ("email".to_string(), Value::Bool(true)),
            ("isMasterAdmin".to_string(), Value::Bool(true)),
            ("companyPhoneNumber".to_string(), Value::Bool(true)),
            ("companyName".to_string(), Value::Bool(true)),
        ]);
        for &col in UTM_AND_ATTRIBUTION_COLUMNS {
            uselect.insert(col.to_string(), Value::Bool(true));
        }
        let user_row = service
            .find_one_by_id(user_table, creator_uuid, Some(&uselect), &root_no_hooks())
            .await?;

        if user_row.is_none() && !props.is_root {
            return Err(DbError::BadData("User not found.".to_string()));
        }

        if let Some(user) = user_row {
            let is_master_admin = user
                .get("isMasterAdmin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !props.is_root && !is_master_admin {
                if let Some(gc_table) = find_table("GlobalConfig") {
                    let sel = Map::from_iter([(
                        "disableUserProjectCreation".to_string(),
                        Value::Bool(true),
                    )]);
                    // A setting that cannot be read refuses the create, as Node's read did: a
                    // server closed to new projects never opens because its database stalled.
                    // No settings row at all is the default, which lets people create projects.
                    let found = service
                        .find_by(
                            gc_table,
                            Map::new(),
                            Some(&sel),
                            None,
                            0,
                            1,
                            &root_no_hooks(),
                            false,
                        )
                        .await?;
                    if found
                        .rows
                        .first()
                        .and_then(|r| r.get("disableUserProjectCreation"))
                        .and_then(Value::as_bool)
                        == Some(true)
                    {
                        return Err(DbError::NotAuthorized(
                            PROJECT_CREATION_RESTRICTED_MESSAGE.to_string(),
                        ));
                    }
                }
            }

            // Copy creator contact fields when not already set on the create payload.
            for (project_col, user_col) in [
                ("createdOwnerName", "name"),
                ("createdOwnerEmail", "email"),
                ("createdOwnerPhone", "companyPhoneNumber"),
                ("createdOwnerCompanyName", "companyName"),
            ] {
                if data.get(project_col).is_none_or(Value::is_null) {
                    if let Some(val) = user.get(user_col).filter(|v| !v.is_null()) {
                        data.insert(project_col.to_string(), val.clone());
                    }
                }
            }
            for &col in UTM_AND_ATTRIBUTION_COLUMNS {
                if data.get(col).is_none_or(Value::is_null) {
                    if let Some(val) = user.get(col).filter(|v| !v.is_null()) {
                        data.insert(col.to_string(), val.clone());
                    }
                }
            }
        }
    }

    // Check duplicate project name among the creator's projects (case-insensitive trimmed).
    if !props.ignore_hooks {
        let mut candidate_project_ids: HashSet<String> = HashSet::new();
        if let Some(global) = props.user_global_access_permission.as_ref() {
            for pid in &global.project_ids {
                candidate_project_ids.insert(pid.trim().to_ascii_lowercase());
            }
        }
        if let Some(tm_table) = find_table("TeamMember") {
            let mut tmq = Map::new();
            tmq.insert("userId".to_string(), Value::String(creator_id.clone()));
            let tmsel = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
            if let Ok(found) = service
                .find_by(
                    tm_table,
                    tmq,
                    Some(&tmsel),
                    None,
                    0,
                    LIMIT_MAX,
                    &root_no_hooks(),
                    false,
                )
                .await
            {
                for row in found.rows {
                    if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                        candidate_project_ids.insert(pid.to_ascii_lowercase());
                    }
                }
            }
        }

        if !candidate_project_ids.is_empty() {
            let ids_vec: Vec<Value> = candidate_project_ids
                .into_iter()
                .map(Value::String)
                .collect();
            let mut pq = Map::new();
            pq.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids_vec }),
            );
            let psel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
            ]);
            let existing = service
                .find_by(
                    project_table,
                    pq,
                    Some(&psel),
                    None,
                    0,
                    LIMIT_MAX,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let wanted_lower = project_name.to_ascii_lowercase();
            let duplicate = existing.iter().find(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().to_ascii_lowercase() == wanted_lower)
            });
            if let Some(duplicate) = duplicate {
                // The project that has the name, where the caller may read it (`NameTakenBy`).
                let holder = duplicate.get("_id").and_then(ou_db_pg::relation_id::read);
                let taken_by = service
                    .taken_by(project_table, holder.as_deref(), false, props)
                    .await;
                return Err(DbError::NameTaken {
                    message: DUPLICATE_PROJECT_NAME_MESSAGE.to_string(),
                    key_columns: vec!["name".to_string()],
                    constraint: None,
                    taken_by: Some(Box::new(taken_by)),
                });
            }
        }
    }

    Ok(())
}

/// Refuses turning on `requireApprovalForIncidentPublicNotes` or
/// `requireApprovalForScheduledMaintenancePublicNotes` when no approval step
/// names at least one approver user or team (`PublicNoteApprovalPolicy.assertCanTurnOn`).
pub async fn assert_public_note_approval_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let turning_incident =
        update_by.data.get("requireApprovalForIncidentPublicNotes") == Some(&Value::Bool(true));
    let turning_maintenance = update_by
        .data
        .get("requireApprovalForScheduledMaintenancePublicNotes")
        == Some(&Value::Bool(true));
    if !turning_incident && !turning_maintenance {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    let mut checks: Vec<(&str, &str)> = Vec::new();
    if turning_incident {
        checks.push(("Incident", NO_INCIDENT_PUBLIC_NOTE_APPROVER_MESSAGE));
    }
    if turning_maintenance {
        checks.push((
            "ScheduledMaintenance",
            NO_MAINTENANCE_PUBLIC_NOTE_APPROVER_MESSAGE,
        ));
    }

    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            continue;
        };
        for &(event_type, message) in &checks {
            let has_approver = if let Some(pool) = service.primary_pool() {
                sqlx::query_scalar::<_, bool>(
                    r#"SELECT EXISTS (
                           SELECT 1 FROM "PublicNoteApprovalStep" s
                           WHERE s."projectId" = $1
                             AND s."eventType" = $2
                             AND s."deletedAt" IS NULL
                             AND (
                               EXISTS (SELECT 1 FROM "PublicNoteApprovalStepUser" u WHERE u."publicNoteApprovalStepId" = s."_id")
                               OR EXISTS (SELECT 1 FROM "PublicNoteApprovalStepTeam" t WHERE t."publicNoteApprovalStepId" = s."_id")
                             )
                       )"#,
                )
                .bind(project_uuid)
                .bind(event_type)
                .fetch_one(pool)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?
            } else if let Some(step_table) = find_table("PublicNoteApprovalStep") {
                let mut sq = Map::new();
                sq.insert("projectId".to_string(), Value::String(project_id.clone()));
                sq.insert(
                    "eventType".to_string(),
                    Value::String(event_type.to_string()),
                );
                let ssel = Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    ("approverUsers".to_string(), json!({ "_id": true })),
                    ("approverTeams".to_string(), json!({ "_id": true })),
                ]);
                let steps = service
                    .find_by(
                        step_table,
                        sq,
                        Some(&ssel),
                        None,
                        0,
                        LIMIT_MAX,
                        &root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                steps.iter().any(|s| {
                    s.get("approverUsers")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                        || s.get("approverTeams")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                })
            } else {
                false
            };

            if !has_approver {
                return Err(DbError::BadData(message.to_string()));
            }
        }
    }
    Ok(())
}

/// Refuses turning on `requireOnCallPolicyWhenDeclaringIncident` when a project
/// has no active (unarchived) `OnCallDutyPolicy`
/// (`IncidentOnCallPolicyRequirementReader.assertCanTurnOn`).
pub async fn assert_require_on_call_policy_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by
        .data
        .get("requireOnCallPolicyWhenDeclaringIncident")
        != Some(&Value::Bool(true))
    {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    let Some(policy_table) = find_table("OnCallDutyPolicy") else {
        return Ok(());
    };
    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let active_count = if let Some(pool) = service.primary_pool() {
            if let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) {
                sqlx::query_scalar::<_, i64>(
                    r#"SELECT COUNT(*) FROM "OnCallDutyPolicy"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", false) = false"#,
                )
                .bind(project_uuid)
                .fetch_one(pool)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?
            } else {
                0
            }
        } else {
            let mut pq = Map::new();
            pq.insert("projectId".to_string(), Value::String(project_id));
            pq.insert("isArchived".to_string(), Value::Bool(false));
            i64::try_from(
                service
                    .count_by(policy_table, pq, None, &root_no_hooks(), false)
                    .await?
                    .count,
            )
            .unwrap_or(i64::MAX)
        };
        if active_count == 0 {
            return Err(DbError::BadData(
                NO_ACTIVE_ON_CALL_POLICY_TO_TURN_ON_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Counts `(total_secrets, covering_secrets)` for `project_id`, excluding any
/// secret IDs in `excluded_ids` (`IncomingRequestSecretService.getCoverageOfProject`).
pub async fn count_incoming_request_secrets(
    service: &PgService,
    project_id: &str,
    excluded_ids: &HashSet<String>,
) -> Result<(usize, usize), DbError> {
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok((0, 0));
    };
    if let Some(pool) = service.primary_pool() {
        let rows: Vec<(Uuid, Option<String>, bool, bool)> = sqlx::query_as(
            r#"SELECT s."_id",
                      s."monitorAccess",
                      EXISTS (SELECT 1 FROM "IncomingRequestSecretMonitor" m WHERE m."incomingRequestSecretId" = s."_id") AS has_monitors,
                      EXISTS (SELECT 1 FROM "IncomingRequestSecretLabel" l WHERE l."incomingRequestSecretId" = s."_id") AS has_labels
               FROM "IncomingRequestSecret" s
               WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;

        let mut total = 0usize;
        let mut covering = 0usize;
        for (sid, access, has_monitors, has_labels) in rows {
            if excluded_ids.contains(&sid.to_string().to_ascii_lowercase()) {
                continue;
            }
            total += 1;
            let mode = access.as_deref().unwrap_or("All Monitors");
            let covers = match mode {
                "All Monitors" => true,
                "Specific Monitors" => has_monitors,
                "Monitors With Labels" => has_labels,
                _ => false,
            };
            if covers {
                covering += 1;
            }
        }
        return Ok((total, covering));
    }

    let Some(secret_table) = find_table("IncomingRequestSecret") else {
        return Ok((0, 0));
    };
    let mut sq = Map::new();
    sq.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let ssel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("monitorAccess".to_string(), Value::Bool(true)),
        ("monitors".to_string(), json!({ "_id": true })),
        ("labels".to_string(), json!({ "_id": true })),
    ]);
    let rows = service
        .find_by(
            secret_table,
            sq,
            Some(&ssel),
            None,
            0,
            LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;

    let mut total = 0usize;
    let mut covering = 0usize;
    for row in rows {
        let Some(sid) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        if excluded_ids.contains(&sid.to_ascii_lowercase()) {
            continue;
        }
        total += 1;
        let mode = row
            .get("monitorAccess")
            .and_then(Value::as_str)
            .unwrap_or("All Monitors");
        let covers = match mode {
            "All Monitors" => true,
            "Specific Monitors" => row
                .get("monitors")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()),
            "Monitors With Labels" => row
                .get("labels")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()),
            _ => false,
        };
        if covers {
            covering += 1;
        }
    }
    Ok((total, covering))
}

/// Refuses turning on `requireIncomingRequestSecret` when a project has no
/// secret or no secret covering at least one monitor
/// (`ProjectService.assertIncomingRequestSecretCanTurnOn`).
pub async fn assert_incoming_request_secret_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.data.get("requireIncomingRequestSecret") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;
    let empty = HashSet::new();
    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let (total, covering) =
            count_incoming_request_secrets(service, &project_id, &empty).await?;
        if total < 1 {
            return Err(DbError::BadData(
                NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE.to_string(),
            ));
        }
        if covering < 1 {
            return Err(DbError::BadData(
                NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Verifies every ID in `keepIncidentsInPostmortemStatusIds` belongs to the
/// project being updated (`ProjectService.assertKeptPostmortemStatusesAreTheProjects`).
pub async fn assert_kept_postmortem_statuses_are_the_projects(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(status_ids) = update_by
        .data
        .get("keepIncidentsInPostmortemStatusIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    let Some(status_table) = find_table("IncidentPostmortemStatus") else {
        return Ok(());
    };
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    let id_values: Vec<Value> = status_ids.iter().cloned().map(Value::String).collect();
    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let mut q = Map::new();
        q.insert("projectId".to_string(), Value::String(project_id));
        q.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": id_values }),
        );
        let found = service
            .count_by(status_table, q, None, &root_no_hooks(), false)
            .await?
            .count;
        if found as usize != status_ids.len() {
            return Err(DbError::BadData(
                KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Verifies any changed `*NumbersStartAt` is strictly above the project's
/// current counter (`ProjectService.checkNumbersStartAboveHighest`).
pub async fn check_numbers_start_above_highest(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let changing: Vec<(&str, &str, &str, &str)> = NUMBERED_RECORD_KINDS
        .iter()
        .copied()
        .filter(|&(_, starts_at, _, _)| update_by.data.get(starts_at).is_some_and(|v| !v.is_null()))
        .collect();
    if changing.is_empty() {
        return Ok(());
    }

    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    for &(counter_col, starts_at_col, _, _) in &changing {
        select.insert(counter_col.to_string(), Value::Bool(true));
        select.insert(starts_at_col.to_string(), Value::Bool(true));
    }
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    for row in &projects {
        for &(counter_col, starts_at_col, title, record_name) in &changing {
            let Some(new_start) = update_by.data.get(starts_at_col).and_then(coerce_i64) else {
                continue;
            };
            let existing_start = row.get(starts_at_col).and_then(coerce_i64);
            if existing_start == Some(new_start) {
                continue;
            }
            let highest = row.get(counter_col).and_then(coerce_i64).unwrap_or(0);
            if new_start <= highest {
                return Err(DbError::BadData(format!(
                    "{title} must be higher than {highest}, the highest {record_name} number used so far. A number is never used twice."
                )));
            }
        }
    }
    Ok(())
}

/// Verifies `securityCaseAiHoldBelowPriorityId` references a live, unarchived
/// `SecurityCasePriority` of the project (`ProjectService.checkSecurityCaseAiHoldPriority`).
pub async fn check_security_case_ai_hold_priority(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(picked_val) = update_by
        .data
        .get("securityCaseAiHoldBelowPriorityId")
        .filter(|v| !v.is_null())
        .cloned()
    else {
        return Ok(());
    };
    let Some(picked_id) = ou_db_pg::relation_id::read(&picked_val)
        .and_then(|s| Uuid::parse_str(s.trim()).ok().map(|u| u.to_string()))
    else {
        return Err(DbError::BadData(
            "Pick one of this project's case priorities for OneUptime AI to respond first below."
                .to_string(),
        ));
    };
    let Some(priority_table) = find_table("SecurityCasePriority") else {
        return Ok(());
    };
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let mut pq = Map::new();
        pq.insert("projectId".to_string(), Value::String(project_id));
        pq.insert("_id".to_string(), Value::String(picked_id.clone()));
        let psel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("isArchived".to_string(), Value::Bool(true)),
        ]);
        let found = service
            .find_by(
                priority_table,
                pq,
                Some(&psel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?;
        let Some(priority) = found.rows.first() else {
            return Err(DbError::BadData(
                "Pick one of this project's case priorities for OneUptime AI to respond first below.".to_string(),
            ));
        };
        if priority.get("isArchived") == Some(&Value::Bool(true)) {
            let name = priority
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("This priority");
            return Err(DbError::BadData(format!(
                "{name} is archived. Pick a priority your cases still use for OneUptime AI to respond first below."
            )));
        }
    }
    Ok(())
}

/// Checks `defaultTelemetryRetentionInDays` and `telemetryRetentionConfig`
/// against the effective telemetry retention maximum (`Project.maxTelemetryRetentionInDays`
/// or `GlobalConfig.maxTelemetryRetentionInDays`) for non-root callers.
pub async fn assert_project_telemetry_retention_within_limit(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    patch: &PgRow,
    update_by: Option<&mut UpdateBy>,
    is_root: bool,
) -> Result<(), DbError> {
    if is_root {
        return Ok(());
    }
    let touches_default = patch.contains_key("defaultTelemetryRetentionInDays");
    let touches_config = patch.contains_key("telemetryRetentionConfig");
    if !touches_default && !touches_config {
        return Ok(());
    }

    let mut server_max: Option<i64> = None;
    if let Some(gc_table) = find_table("GlobalConfig") {
        let sel = Map::from_iter([("maxTelemetryRetentionInDays".to_string(), Value::Bool(true))]);
        if let Ok(found) = service
            .find_by(
                gc_table,
                Map::new(),
                Some(&sel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await
        {
            server_max = found
                .rows
                .first()
                .and_then(|r| r.get("maxTelemetryRetentionInDays"))
                .and_then(coerce_i64)
                .filter(|&d| d > 0);
        }
    }

    let check_against_max = |effective_max: i64| -> Result<(), DbError> {
        if let Some(days) = patch
            .get("defaultTelemetryRetentionInDays")
            .and_then(coerce_i64)
        {
            if days > effective_max {
                return Err(DbError::BadData(format!(
                    "Default telemetry retention ({days} days) cannot exceed the maximum allowed retention of {effective_max} days."
                )));
            }
        }
        if let Some(cfg) = patch
            .get("telemetryRetentionConfig")
            .and_then(Value::as_object)
        {
            for (signal, val) in cfg {
                if let Some(days) = coerce_i64(val) {
                    if days > effective_max {
                        return Err(DbError::BadData(format!(
                            "Telemetry retention for {signal} ({days} days) cannot exceed the maximum allowed retention of {effective_max} days."
                        )));
                    }
                }
            }
        }
        Ok(())
    };

    let patch_max = patch
        .get("maxTelemetryRetentionInDays")
        .and_then(coerce_i64)
        .filter(|&d| d > 0);

    if let Some(upd) = update_by {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("maxTelemetryRetentionInDays".to_string(), Value::Bool(true)),
        ]);
        let projects = service
            .find_rows_and_hold_update_to_them(project_table, upd, &sel)
            .await?;
        for row in &projects {
            let effective_max = patch_max
                .or_else(|| {
                    row.get("maxTelemetryRetentionInDays")
                        .and_then(coerce_i64)
                        .filter(|&d| d > 0)
                })
                .or(server_max);
            if let Some(max_days) = effective_max {
                check_against_max(max_days)?;
            }
        }
    } else if let Some(max_days) = patch_max.or(server_max) {
        check_against_max(max_days)?;
    }
    Ok(())
}

// ============================================================================
// Leave-project cleanup (`#14486` Finding 5, Node `TeamMemberService` +
// `ProjectLeaveAccessCleanup` + `ProjectLeaveResourceCleanup` +
// `ProjectLeaveNotificationCleanup`)
// ============================================================================

/// Non-lifecycle `<Resource>OwnerUser` tables whose rows for a departed user
/// are deleted unconditionally (`ProjectLeaveResourceCleanup.getOwnerUserTables`).
const UNCONDITIONAL_OWNER_USER_TABLES: &[&str] = &[
    "AIAgentOwnerUser",
    "CephClusterOwnerUser",
    "CloudResourceOwnerUser",
    "DashboardOwnerUser",
    "DataAssetOwnerUser",
    "DataPipelineOwnerUser",
    "DataStoreOwnerUser",
    "DatabaseServerOwnerUser",
    "DockerHostOwnerUser",
    "DockerSwarmClusterOwnerUser",
    "HostOwnerUser",
    "IncidentTemplateOwnerUser",
    "IncomingCallPolicyOwnerUser",
    "IoTFleetOwnerUser",
    "KubernetesClusterOwnerUser",
    "MessageQueueOwnerUser",
    "MonitorGroupOwnerUser",
    "MonitorOwnerUser",
    "NetworkDeviceOwnerUser",
    "NetworkSiteOwnerUser",
    "OnCallDutyPolicyOwnerUser",
    "OnCallDutyPolicyScheduleOwnerUser",
    "OpenStackCloudOwnerUser",
    "PodmanHostOwnerUser",
    "ProbeOwnerUser",
    "ProxmoxClusterOwnerUser",
    "RumApplicationOwnerUser",
    "RunbookOwnerUser",
    "RunnerOwnerUser",
    "ScheduledMaintenanceTemplateOwnerUser",
    "ServerlessFunctionOwnerUser",
    "ServiceLevelObjectiveOwnerUser",
    "ServiceOwnerUser",
    "StatusPageOwnerUser",
    "StorageArrayOwnerUser",
    "TeamOwnerUser",
    "VMwareVCenterOwnerUser",
    "WorkflowOwnerUser",
    "XcpNgPoolOwnerUser",
];

/// Personal per-project access tables deleted first when a user leaves a
/// project (`ProjectLeaveAccessCleanup.getPersonalAccessTables`).
const PERSONAL_ACCESS_TABLES: &[&str] = &[
    "McpOAuthGrant",
    "UserProjectSsoConsent",
    "UserProjectSsoIdentity",
];

/// Personal per-project notification tables deleted in order when a user leaves
/// a project (`ProjectLeaveNotificationCleanup.getPersonalNotificationTables`).
/// `UserNotificationEmailRollupItem` is handled separately with `"sentAt" IS NULL`.
const PERSONAL_NOTIFICATION_TABLES: &[&str] = &[
    "UserNotificationRule",
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserPush",
    "UserWebhook",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserNotificationSetting",
    "UserNotificationEmailRollupSetting",
    "UserIncomingCallNumber",
    "UserOnCallShiftReminder",
];

/// Summary of rows cleaned up by [`leave_project`], returned for logging and
/// integration tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LeaveProjectReport {
    /// Whether the user had no remaining accepted memberships in the project
    /// and leave-project cleanup ran.
    pub ran: bool,
    pub ended_time_logs: u64,
    pub removed_access_rows: u64,
    pub removed_layer_users: u64,
    pub removed_escalation_rule_users: u64,
    pub removed_user_overrides: u64,
    pub personal_feed_disabled: bool,
    pub rotated_shared_feeds: u64,
    pub removed_open_incident_episode_roles: u64,
    pub removed_open_incident_roles: u64,
    pub removed_owner_user_rows: u64,
    pub removed_workspace_tokens: u64,
    pub removed_notification_rows: u64,
}

/// Ends open on-call time logs for `(project_id, user_id, team_id)` when a
/// member leaves a team (`TeamMemberService.endOnCallTimeLogsOfRemovedMembers`).
pub async fn end_on_call_time_logs_for_team(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    team_id: &str,
) -> u64 {
    let (Ok(pid), Ok(uid), Ok(tid)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(user_id.trim()),
        Uuid::parse_str(team_id.trim()),
    ) else {
        return 0;
    };
    match sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2 AND "teamId" = $3
             AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .bind(tid)
    .execute(pool)
    .await
    {
        Ok(res) => res.rows_affected(),
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                team_id = %team_id,
                error = %err,
                "failed to end on-call time logs for removed team member (best-effort)"
            );
            0
        }
    }
}

fn mint_calendar_feed_token() -> (String, String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let token_hash = hex::encode(hasher.finalize());
    let token_hint: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (token, token_hash, token_hint)
}

async fn open_incident_state_ids(pool: &PgPool, project_id: Uuid) -> Vec<Uuid> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "order", "isResolvedState" FROM "IncidentState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let resolved_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    rows.iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_resolved = r
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            if is_resolved {
                return None;
            }
            if let Some(res_ord) = resolved_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= res_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect()
}

async fn open_alert_state_ids(pool: &PgPool, project_id: Uuid) -> Vec<Uuid> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "order", "isResolvedState" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let resolved_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    rows.iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_resolved = r
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            if is_resolved {
                return None;
            }
            if let Some(res_ord) = resolved_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= res_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect()
}

async fn open_scheduled_maintenance_state_ids(pool: &PgPool, project_id: Uuid) -> Vec<Uuid> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "order", "isEndedState", "isResolvedState" FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let ended_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isEndedState").ok().flatten() == Some(true)
                || r.try_get::<Option<bool>, _>("isResolvedState")
                    .ok()
                    .flatten()
                    == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    rows.iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_over = r
                .try_get::<Option<bool>, _>("isEndedState")
                .ok()
                .flatten()
                .unwrap_or(false)
                || r.try_get::<Option<bool>, _>("isResolvedState")
                    .ok()
                    .flatten()
                    .unwrap_or(false);
            if is_over {
                return None;
            }
            if let Some(end_ord) = ended_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= end_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect()
}

/// Cleans up everything attached to `(user_id, project_id)` once the user no
/// longer holds ANY accepted membership in `project_id` (`#14486` Finding 5,
/// matching Node's `TeamMemberService.onDeleteSuccess` leave cleanups).
///
/// Each step is isolated and best-effort so a single table error never leaves
/// standing access or notification channels behind.
pub async fn leave_project(
    pool: &PgPool,
    user_id: &str,
    project_id: &str,
    had_accepted_membership: bool,
) -> LeaveProjectReport {
    let mut report = LeaveProjectReport::default();
    let (Ok(uid), Ok(pid)) = (
        Uuid::parse_str(user_id.trim()),
        Uuid::parse_str(project_id.trim()),
    ) else {
        return report;
    };

    // Only run once the user holds zero accepted memberships in the project.
    let remaining: i64 = match sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_one(pool)
    .await
    {
        Ok(n) => n,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "failed to check remaining memberships in leave_project"
            );
            return report;
        }
    };
    if remaining > 0 {
        return report;
    }
    report.ran = true;

    // 0. End any open on-call time logs for this user in the project.
    if let Ok(res) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2
             AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.ended_time_logs = res.rows_affected();
    }

    // 1. Personal project access (MCP grants, SSO consent, SSO identity).
    for table in PERSONAL_ACCESS_TABLES {
        let sql = format!(
            r#"DELETE FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_access_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove personal access rows (best-effort)"
            ),
        }
    }

    // 2. On-call schedule layers, resequence layer order, clear schedule roster pointer.
    if let Ok(layer_rows) = sqlx::query(
        r#"SELECT DISTINCT "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId"
           FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_all(pool)
    .await
    {
        let layer_ids: Vec<Uuid> = layer_rows
            .iter()
            .filter_map(|r| {
                r.try_get::<Option<Uuid>, _>("onCallDutyPolicyScheduleLayerId")
                    .ok()
                    .flatten()
            })
            .collect();
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .execute(pool)
        .await
        {
            report.removed_layer_users = res.rows_affected();
        }
        for layer_id in layer_ids {
            let _ = sqlx::query(
                r#"WITH ranked AS (
                     SELECT "_id", ROW_NUMBER() OVER (ORDER BY "order" ASC NULLS LAST, "createdAt" ASC, "_id" ASC) AS rn
                     FROM "OnCallDutyPolicyScheduleLayerUser"
                     WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "deletedAt" IS NULL
                   )
                   UPDATE "OnCallDutyPolicyScheduleLayerUser" AS t
                   SET "order" = ranked.rn::int, "updatedAt" = now()
                   FROM ranked
                   WHERE t."_id" = ranked."_id" AND t."order" IS DISTINCT FROM ranked.rn::int"#,
            )
            .bind(layer_id)
            .execute(pool)
            .await;
        }
        let _ = sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = CASE WHEN "currentUserIdOnRoster" = $2 THEN NULL ELSE "currentUserIdOnRoster" END,
                   "nextUserIdOnRoster" = CASE WHEN "nextUserIdOnRoster" = $2 THEN NULL ELSE "nextUserIdOnRoster" END,
                   "updatedAt" = now()
               WHERE "projectId" = $1
                 AND ("currentUserIdOnRoster" = $2 OR "nextUserIdOnRoster" = $2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .execute(pool)
        .await;
    }

    // 3. On-call escalation-rule user rows.
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_escalation_rule_users = res.rows_affected();
    }

    // 4. Non-ended on-call user overrides naming the user on either side.
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1
             AND ("overrideUserId" = $2 OR "routeAlertsToUserId" = $2)
             AND "endsAt" > now()
             AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_user_overrides = res.rows_affected();
    }

    // 5. Personal calendar feed: disable (do not delete).
    if let Ok(res) = sqlx::query(
        r#"UPDATE "UserOnCallCalendarFeed"
           SET "isEnabled" = false, "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2
             AND "isEnabled" = true AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.personal_feed_disabled = res.rows_affected() > 0;
    }

    // 6. Rotate opted-in shared calendar feeds when an accepted membership ended.
    if had_accepted_membership {
        for feed_table in [
            "OnCallDutyPolicyScheduleCalendarFeed",
            "ProjectOnCallCalendarFeed",
        ] {
            let select_sql = format!(
                r#"SELECT "_id" FROM "{feed_table}"
                   WHERE "projectId" = $1 AND "isEnabled" = true
                     AND "rotateWhenMemberLeaves" = true AND "deletedAt" IS NULL"#
            );
            if let Ok(feed_ids) = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(select_sql))
                .bind(pid)
                .fetch_all(pool)
                .await
            {
                for feed_id in feed_ids {
                    let (token, token_hash, token_hint) = mint_calendar_feed_token();
                    let update_sql = format!(
                        r#"UPDATE "{feed_table}"
                           SET "previousTokenHash" = "tokenHash",
                               "previousTokenExpiresAt" = CASE WHEN "tokenHash" IS NOT NULL THEN now() + interval '30 days' ELSE NULL END,
                               "token" = $2,
                               "tokenHash" = $3,
                               "tokenHint" = $4,
                               "rotatedAt" = now(),
                               "updatedAt" = now(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                    );
                    if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(update_sql))
                        .bind(feed_id)
                        .bind(token)
                        .bind(token_hash)
                        .bind(token_hint)
                        .execute(pool)
                        .await
                    {
                        report.rotated_shared_feeds += res.rows_affected();
                    }
                }
            }
        }
    }

    // 7. Resource assignments: open incident episode roles, open incident roles,
    //    open lifecycle owner rows, and all non-lifecycle owner rows.
    let open_inc_states = open_incident_state_ids(pool, pid).await;
    if !open_inc_states.is_empty() {
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "IncidentEpisodeRoleMember" m
               USING "IncidentEpisode" ep
               WHERE m."incidentEpisodeId" = ep."_id"
                 AND m."projectId" = $1 AND m."userId" = $2
                 AND ep."projectId" = $1
                 AND ep."currentIncidentStateId" = ANY($3::uuid[])
                 AND m."deletedAt" IS NULL AND ep."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_inc_states)
        .execute(pool)
        .await
        {
            report.removed_open_incident_episode_roles = res.rows_affected();
        }

        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "IncidentMember" m
               USING "Incident" inc
               WHERE m."incidentId" = inc."_id"
                 AND m."projectId" = $1 AND m."userId" = $2
                 AND inc."projectId" = $1
                 AND inc."currentIncidentStateId" = ANY($3::uuid[])
                 AND m."deletedAt" IS NULL AND inc."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_inc_states)
        .execute(pool)
        .await
        {
            report.removed_open_incident_roles = res.rows_affected();
        }

        for (owner_table, fk_col, parent_table) in [
            ("IncidentOwnerUser", "incidentId", "Incident"),
            (
                "IncidentEpisodeOwnerUser",
                "incidentEpisodeId",
                "IncidentEpisode",
            ),
        ] {
            let sql = format!(
                r#"DELETE FROM "{owner_table}" o
                   USING "{parent_table}" p
                   WHERE o."{fk_col}" = p."_id"
                     AND o."projectId" = $1 AND o."userId" = $2
                     AND p."projectId" = $1
                     AND p."currentIncidentStateId" = ANY($3::uuid[])
                     AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#
            );
            if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(uid)
                .bind(&open_inc_states)
                .execute(pool)
                .await
            {
                report.removed_owner_user_rows += res.rows_affected();
            }
        }
    }

    let open_alert_states = open_alert_state_ids(pool, pid).await;
    if !open_alert_states.is_empty() {
        for (owner_table, fk_col, parent_table) in [
            ("AlertOwnerUser", "alertId", "Alert"),
            ("AlertEpisodeOwnerUser", "alertEpisodeId", "AlertEpisode"),
        ] {
            let sql = format!(
                r#"DELETE FROM "{owner_table}" o
                   USING "{parent_table}" p
                   WHERE o."{fk_col}" = p."_id"
                     AND o."projectId" = $1 AND o."userId" = $2
                     AND p."projectId" = $1
                     AND p."currentAlertStateId" = ANY($3::uuid[])
                     AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#
            );
            if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(uid)
                .bind(&open_alert_states)
                .execute(pool)
                .await
            {
                report.removed_owner_user_rows += res.rows_affected();
            }
        }
    }

    let open_sm_states = open_scheduled_maintenance_state_ids(pool, pid).await;
    if !open_sm_states.is_empty() {
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "ScheduledMaintenanceOwnerUser" o
               USING "ScheduledMaintenance" p
               WHERE o."scheduledMaintenanceId" = p."_id"
                 AND o."projectId" = $1 AND o."userId" = $2
                 AND p."projectId" = $1
                 AND p."currentScheduledMaintenanceStateId" = ANY($3::uuid[])
                 AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_sm_states)
        .execute(pool)
        .await
        {
            report.removed_owner_user_rows += res.rows_affected();
        }
    }

    for owner_table in UNCONDITIONAL_OWNER_USER_TABLES {
        let sql = format!(
            r#"DELETE FROM "{owner_table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_owner_user_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %owner_table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove owner rows (best-effort)"
            ),
        }
    }

    // 8. Workspace account links (Slack / Microsoft Teams).
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_workspace_tokens = res.rows_affected();
    }

    // 9. Personal notification rules, methods, settings, rollups, shift reminders.
    for table in PERSONAL_NOTIFICATION_TABLES {
        let sql = format!(
            r#"DELETE FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_notification_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove personal notification rows (best-effort)"
            ),
        }
    }
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "sentAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_notification_rows += res.rows_affected();
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_daily_limits_refuse_zero_with_enable_ai_guidance() {
        let mut row = PgRow::new();
        row.insert("aiDailyTokenLimit".to_string(), json!(0));
        let err = apply_ai_daily_limit_rules(&mut row, false);
        assert_eq!(
            err,
            Err(DbError::BadData(
                "The daily AI token limit must be a whole number from 1 to 2,000,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.".to_string()
            ))
        );

        let mut spend = PgRow::new();
        spend.insert("aiDailySpendLimitInUSD".to_string(), json!(0));
        let spend_err = apply_ai_daily_limit_rules(&mut spend, true);
        assert_eq!(
            spend_err,
            Err(DbError::BadData(
                "The daily AI spend limit must be a whole number of US dollars from 1 to 1,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.".to_string()
            ))
        );

        let mut bad_str = PgRow::new();
        bad_str.insert("aiDailyTokenLimit".to_string(), json!("abc"));
        assert!(
            apply_ai_daily_limit_rules(&mut bad_str, false).is_err_and(|e| e
                .to_string()
                .contains("To turn OneUptime AI off, use Enable AI."))
        );

        let mut valid = PgRow::new();
        valid.insert("aiDailyTokenLimit".to_string(), json!(100_000));
        valid.insert("aiDailySpendLimitInUSD".to_string(), json!(50));
        assert!(apply_ai_daily_limit_rules(&mut valid, true).is_ok());
    }
}
