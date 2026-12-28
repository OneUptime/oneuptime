//! Default records seeded when a new `Project` is created, matching Node's
//! `ProjectService.onCreateSuccess` (`addDefaultMonitorStatus`,
//! `addDefaultIncidentState`, `addDefaultIncidentSeverity`,
//! `addDefaultAlertState`, `addDefaultAlertSeverity`,
//! `addDefaultScheduledMaintenanceState`,
//! `addDefaultIncidentPostmortemStatuses`, `addDefaultIncidentRoles`,
//! `addDefaultSecurityCasePriorities`, `addDefaultSecurityCaseStatuses`,
//! and `addDefaultProjectTeams`).
//!
//! A new project is written together with them, in one transaction
//! (`default_records_of_new_project`), so that it is never there without some of
//! them. [`seed_project_defaults`] adds to a project that is there the ones it has
//! none of the name (or kind) of.

mod after_leaving;
mod async_guards;
mod audit_log_license;
mod leave_project;
mod security_case_ai_stamps;
mod settings_rules;
#[cfg(test)]
mod tests;
mod who_left;

pub(crate) use after_leaving::register_executors;
pub use after_leaving::LeftProject;
pub use async_guards::*;
pub(crate) use audit_log_license::*;
pub use leave_project::*;
pub use security_case_ai_stamps::*;
pub use settings_rules::*;
pub(crate) use who_left::WhoLeft;

use crate::set_up_with_record::CreatorSetUp;
pub(super) use base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub(super) use base64::Engine as _;
use chrono::SecondsFormat;
pub(super) use chrono::Utc;
use futures::{stream, StreamExt};
use ou_auth::member_set_up::NewMember;
pub(super) use ou_db_pg::metadata::find_table;
use ou_db_pg::record_rows::RowWithRecord;
use ou_db_pg::writes_with_record::WritesWithRecord;
pub(super) use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PermissionRefreshRelay, PermissionRefresher, PgRow,
    PgService, UpdateBy,
};
pub(super) use ou_schema_ir::PgTableDescriptor;
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
use parking_lot::Mutex;
pub(super) use rand::RngCore;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{HashMap, HashSet};
use std::sync::Arc;
pub(super) use tracing::warn;
pub(super) use uuid::Uuid;

pub(super) const LIMIT_MAX: u32 = 10_000;

/// How many of a new project's records are told of at once.
const ANNOUNCED_AT_ONCE: usize = 8;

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

/// Whose write a default record is: OneUptime's. The hooks of its table run for it, but not for
/// what a new team may do and who made the project, which take nothing from anybody.
fn props_of_default(table_name: &str) -> InteractionProps {
    match table_name {
        "TeamPermission" | "TeamMember" => root_no_hooks(),
        _ => root_props(),
    }
}

/// What is written with a new project, in the transaction that writes it.
#[derive(Default)]
pub(crate) struct WrittenWithProject {
    pub(crate) rows: Vec<RowWithRecord>,
    pub(crate) writes: Vec<Arc<dyn WritesWithRecord>>,
}

/// Where the default records of a project go.
pub(super) struct DefaultRecords<'a> {
    service: &'a PgService,
    /// Those of a new project. `None` for a project that is there: it is given the ones it has
    /// none of the name of.
    with_project: Option<Mutex<WrittenWithProject>>,
}

impl DefaultRecords<'_> {
    /// The `columns` of what the project has in `table_name`: of a new one, nothing.
    async fn existing(
        &self,
        table_name: &str,
        project_id: &str,
        columns: &[&str],
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(table) = find_table(table_name).filter(|_| self.with_project.is_none()) else {
            return Ok(Vec::new());
        };
        let query = Map::from_iter([("projectId".to_string(), json!(project_id))]);
        let select: Map<String, Value> = columns
            .iter()
            .map(|name| ((*name).to_string(), Value::Bool(true)))
            .collect();
        let props = root_props();
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    async fn existing_names(
        &self,
        table_name: &str,
        project_id: &str,
    ) -> Result<HashSet<String>, DbError> {
        let rows = self.existing(table_name, project_id, &["name"]).await?;
        Ok(texts_in(&rows, "name"))
    }

    /// Makes a record, or has it written with the project, and answers its id.
    async fn create(&self, table_name: &str, data: Value) -> Result<Option<String>, DbError> {
        self.create_with(table_name, data, Vec::new()).await
    }

    /// [`Self::create`], with `writes` in the transaction that writes the record.
    async fn create_with(
        &self,
        table_name: &str,
        data: Value,
        writes: Vec<Arc<dyn WritesWithRecord>>,
    ) -> Result<Option<String>, DbError> {
        let (Some(table), Value::Object(mut data)) = (find_table(table_name), data) else {
            return Ok(None);
        };
        if let Some(with_project) = &self.with_project {
            let id = Uuid::new_v4().to_string();
            data.insert("_id".to_string(), Value::String(id.clone()));
            let mut with_project = with_project.lock();
            with_project.rows.push(RowWithRecord { table, data });
            with_project.writes.extend(writes);
            return Ok(Some(id));
        }
        let mut create_by = CreateBy::new(data, props_of_default(table_name));
        create_by.writes = writes;
        let created = self.service.create_with(table, create_by).await?.record;
        Ok(created.get("_id").and_then(ou_db_pg::relation_id::read))
    }
}

/// The texts that `rows` hold in `column`.
fn texts_in(rows: &[PgRow], column: &str) -> HashSet<String> {
    let texts = rows.iter().filter_map(|row| row.get(column)?.as_str());
    texts.map(str::to_string).collect()
}

pub(super) async fn seed_monitor_statuses(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records.existing_names("MonitorStatus", project_id).await?;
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
            records.create("MonitorStatus", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_states(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records.existing_names("IncidentState", project_id).await?;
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
            records.create("IncidentState", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_severities(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records
        .existing_names("IncidentSeverity", project_id)
        .await?;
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
            records.create("IncidentSeverity", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_alert_states(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records.existing_names("AlertState", project_id).await?;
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
            records.create("AlertState", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_alert_severities(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records.existing_names("AlertSeverity", project_id).await?;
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
            records.create("AlertSeverity", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_scheduled_maintenance_states(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records
        .existing_names("ScheduledMaintenanceState", project_id)
        .await?;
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
            records.create("ScheduledMaintenanceState", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_postmortem_statuses(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records
        .existing_names("IncidentPostmortemStatus", project_id)
        .await?;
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
            records.create("IncidentPostmortemStatus", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_incident_roles(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing = records.existing_names("IncidentRole", project_id).await?;
    if !existing.contains("Incident Commander") {
        let role = json!({
            "projectId": project_id,
            "name": "Incident Commander",
            "description": "Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.",
            "color": COLOR_PURPLE_500,
            "roleIcon": "ShieldCheck",
            "isPrimaryRole": true,
            "isDeleteable": false,
        });
        records.create("IncidentRole", role).await?;
    }
    Ok(())
}

pub(super) async fn seed_security_case_priorities(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing: HashSet<String> = records
        .existing_names("SecurityCasePriority", project_id)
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
            records.create("SecurityCasePriority", row).await?;
        }
    }
    Ok(())
}

pub(super) async fn seed_security_case_statuses(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let existing: HashSet<String> = records
        .existing_names("SecurityCaseStatus", project_id)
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
            records.create("SecurityCaseStatus", row).await?;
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
    records: &DefaultRecords<'_>,
    project_id: &str,
    creator_user_id: Option<&str>,
) -> Result<(), DbError> {
    let existing = records.existing_names("Team", project_id).await?;

    if !existing.contains("Owners") {
        let team = json!({
            "projectId": project_id,
            "name": "Owners",
            "shouldHaveAtLeastOneMember": true,
            "isPermissionsEditable": false,
            "isTeamEditable": false,
            "isTeamDeleteable": false,
            "description": "This team is for Project Owners. Adding team members to this team will give them root level permissions.",
        });
        if let Some(owner_team_id) = records.create("Team", team).await? {
            let permission = json!({
                "projectId": project_id,
                "teamId": owner_team_id,
                "permission": "ProjectOwner",
            });
            records.create("TeamPermission", permission).await?;

            if let Some(uid) = creator_user_id {
                let creator = json!({
                    "projectId": project_id,
                    "teamId": owner_team_id,
                    "userId": uid,
                    "hasAcceptedInvitation": true,
                    "invitationAcceptedAt": Utc::now().to_rfc3339(),
                });
                let set_up = creator_of(project_id, uid)
                    .map(|creator| Arc::new(CreatorSetUp(creator)) as Arc<dyn WritesWithRecord>);
                records
                    .create_with("TeamMember", creator, Vec::from_iter(set_up))
                    .await?;
            }
        }
    }

    if !existing.contains("Admin") {
        let team = json!({
            "projectId": project_id,
            "name": "Admin",
            "isPermissionsEditable": false,
            "isTeamDeleteable": false,
            "isTeamEditable": false,
            "description": "This team is for Project Admins. Admins can invite members to any team and create project resources.",
        });
        if let Some(admin_team_id) = records.create("Team", team).await? {
            let permission = json!({
                "projectId": project_id,
                "teamId": admin_team_id,
                "permission": "ProjectAdmin",
            });
            records.create("TeamPermission", permission).await?;
        }
    }

    if !existing.contains("Members") {
        let team = json!({
            "projectId": project_id,
            "name": "Members",
            "isPermissionsEditable": true,
            "isTeamDeleteable": true,
            "description": "This team is for project members. Members can interact with any project resources like monitors, incidents, etc.",
        });
        if let Some(member_team_id) = records.create("Team", team).await? {
            let permission = json!({
                "projectId": project_id,
                "teamId": member_team_id,
                "permission": "ProjectMember",
            });
            records.create("TeamPermission", permission).await?;
        }
    }

    Ok(())
}

/// Has the creator of a project see it at once: they are an owner of it now.
pub(crate) async fn refresh_creator_permissions(
    permissions: &PermissionRefreshRelay,
    project_id: &str,
    creator_user_id: &str,
) {
    if let Err(err) = permissions.refresh_all_permissions(creator_user_id).await {
        warn!(
            project_id = %project_id,
            user_id = %creator_user_id,
            error = %err,
            "failed to refresh creator permissions after seeding default project teams"
        );
    }
}

/// Seeds the default `NetworkSiteType` hierarchy (parents before children),
/// matching `ProjectService.addDefaultNetworkSiteTypes`. Idempotent by name.
pub(super) async fn seed_network_site_types(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let found = records
        .existing("NetworkSiteType", project_id, &["_id", "name"])
        .await?;
    let mut by_name: HashMap<String, String> = HashMap::new();
    for row in found {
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
        let row = Value::Object(row);
        if let Some(created_id) = records.create("NetworkSiteType", row).await? {
            by_name.insert(name.to_string(), created_id);
        }
    }
    Ok(())
}

/// Seeds the default `NetworkDeviceRole` rows, matching
/// `ProjectService.addDefaultNetworkDeviceRoles` & `DEFAULT_NETWORK_DEVICE_ROLES`.
/// Idempotent by both `name` and `key`.
pub(super) async fn seed_network_device_roles(
    records: &DefaultRecords<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let found = records
        .existing("NetworkDeviceRole", project_id, &["name", "key"])
        .await?;
    let existing_names = texts_in(&found, "name");
    let existing_keys = texts_in(&found, "key");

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
        let row = Value::Object(row);
        records.create("NetworkDeviceRole", row).await?;
    }
    Ok(())
}

/// Seeds the default `SecurityLogSource` and `SecurityTelemetrySource` rows,
/// matching `ProjectService.addDefaultSecuritySources` &
/// `SecuritySourceDefaultValues.addDefaultSecuritySources`: a source of each
/// kind, the audit log's only where the edition records one, read from now on. Idempotent.
pub(super) async fn seed_security_sources(
    records: &DefaultRecords<'_>,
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
            if let Some(reseller) = records
                .service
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

    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let logs = records
        .existing("SecurityLogSource", project_id, &["_id"])
        .await?;
    if logs.is_empty() {
        let source = json!({ "projectId": project_id, "isEnabled": true, "cursor": now });
        records.create("SecurityLogSource", source).await?;
    }

    let telemetry = records
        .existing("SecurityTelemetrySource", project_id, &["kind"])
        .await?;
    let existing_kinds = texts_in(&telemetry, "kind");
    for kind in SecurityTelemetrySourceKind::ALL {
        let has_data = kind != SecurityTelemetrySourceKind::AuditLog || is_enterprise_edition;
        let kind = kind.as_str();
        if has_data && !existing_kinds.contains(kind) {
            let source = json!({
                "projectId": project_id,
                "kind": kind,
                "isEnabled": true,
                "cursor": now,
            });
            records.create("SecurityTelemetrySource", source).await?;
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
        .find_one_by_id(gc_table, Uuid::nil(), Some(&select), &root_no_hooks())
        .await
    {
        Ok(row) => row,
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

/// Gives a project that is there the default records it has none of: lookup rows, teams,
/// permissions, and creator membership (`ProjectService.onCreateSuccess`). Only a project of the
/// Enterprise Edition (`is_enterprise_edition`) has an audit log to watch.
pub async fn seed_project_defaults(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    is_enterprise_edition: bool,
    permissions: &PermissionRefreshRelay,
) -> Result<(), DbError> {
    let missing = DefaultRecords {
        service,
        with_project: None,
    };
    let made = make_default_records(
        &missing,
        project_id,
        creator_user_id,
        None,
        is_enterprise_edition,
    )
    .await;
    if let Some(creator) = creator_user_id {
        refresh_creator_permissions(permissions, project_id, creator).await;
    }
    made
}

/// The default records of a new project, to be written with it: lookup rows including network
/// site types, device roles, security sources (respecting `reseller_id` and the edition), teams,
/// permissions, and creator membership.
pub(crate) async fn default_records_of_new_project(
    service: &PgService,
    project_id: &str,
    creator_user_id: Option<&str>,
    reseller_id: Option<&str>,
    is_enterprise_edition: bool,
) -> Result<WrittenWithProject, DbError> {
    let records = DefaultRecords {
        service,
        with_project: Some(Mutex::default()),
    };
    make_default_records(
        &records,
        project_id,
        creator_user_id,
        reseller_id,
        is_enterprise_edition,
    )
    .await?;
    Ok(records
        .with_project
        .map(Mutex::into_inner)
        .unwrap_or_default())
}

/// Tells of the records that a new project was written with, as a create of each would have. The
/// project has them either way: what goes wrong is logged.
pub(crate) async fn announce_default_records(service: &PgService, records: Vec<RowWithRecord>) {
    stream::iter(records)
        .for_each_concurrent(
            ANNOUNCED_AT_ONCE,
            |RowWithRecord { table, data }| async move {
                let id = data.get("_id").and_then(ou_db_pg::relation_id::read);
                let Some(id) = id.and_then(|id| Uuid::parse_str(&id).ok()) else {
                    return;
                };
                let create_by = CreateBy::new(data, props_of_default(table.table_name));
                if let Err(error) = service.announce_create(table, id, create_by).await {
                    tracing::error!(
                        table = table.table_name,
                        record_id = %id,
                        %error,
                        "What follows a record that a new project starts with could not all be done"
                    );
                }
            },
        )
        .await;
}

async fn make_default_records(
    records: &DefaultRecords<'_>,
    project_id: &str,
    creator_user_id: Option<&str>,
    reseller_id: Option<&str>,
    is_enterprise_edition: bool,
) -> Result<(), DbError> {
    // Run independent table seeders concurrently just like Node's `Promise.all`.
    let (r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11, r12, r13, r14) = tokio::join!(
        seed_monitor_statuses(records, project_id),
        seed_incident_states(records, project_id),
        seed_incident_severities(records, project_id),
        seed_alert_states(records, project_id),
        seed_alert_severities(records, project_id),
        seed_scheduled_maintenance_states(records, project_id),
        seed_postmortem_statuses(records, project_id),
        seed_incident_roles(records, project_id),
        seed_security_case_priorities(records, project_id),
        seed_security_case_statuses(records, project_id),
        seed_network_site_types(records, project_id),
        seed_network_device_roles(records, project_id),
        seed_security_sources(records, project_id, reseller_id, is_enterprise_edition),
        seed_default_teams(records, project_id, creator_user_id),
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
        for _ in 0..2 {
            let (project, user) = (pid.to_string(), uid.to_string());
            seed_project_defaults(&service, &project, Some(&user), false, &relay).await?;
        }

        // 2. Reseller with enableTelemetryFeatures = FALSE skips security sources
        for (reseller, are_there) in [(None, true), (Some(reseller_id.to_string()), false)] {
            let records = default_records_of_new_project(
                &service,
                &pid_reseller.to_string(),
                None,
                reseller.as_deref(),
                true,
            )
            .await?;
            let sources = ["SecurityLogSource", "SecurityTelemetrySource"];
            let is_source = |record: &RowWithRecord| sources.contains(&record.table.table_name);
            let has_sources = records.rows.iter().any(is_source);
            assert_eq!(has_sources, are_there, "{reseller:?}");
        }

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

    #[tokio::test]
    async fn disable_user_project_creation_and_retention_read_singleton_despite_shadow_row(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let uid = Uuid::new_v4();
        let pid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin")
               VALUES ($1, 1, $2, 'Member', $3, false)"#,
        )
        .bind(uid)
        .bind(format!("member-{uid}@example.com"))
        .bind(format!("member-{uid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "disableUserProjectCreation" = true,
                   "defaultIncidentRetentionInDays" = 90,
                   "defaultAlertRetentionInDays" = 60
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        // Insert a newer stray row with opposite values (distinct disableSignup and
        // isMasterApiKeyEnabled values to satisfy the table's unique constraints).
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" (
                   "_id", "version", "createdAt", "updatedAt",
                   "disableSignup",
                   "isMasterApiKeyEnabled",
                   "disableUserProjectCreation",
                   "defaultIncidentRetentionInDays",
                   "defaultAlertRetentionInDays"
               ) VALUES (
                   $1, 1, NOW() + interval '1 hour', NOW() + interval '1 hour',
                   true, true, false, 30, 30
               )"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;

        let project_table = find_table("Project").ok_or("Project table")?;
        let mut data = Map::from_iter([("name".to_string(), json!("Pinned"))]);
        let user_props = InteractionProps::for_user(uid.to_string(), None::<String>);
        let err = apply_creator_checks_and_contact(&service, project_table, &mut data, &user_props)
            .await
            .err()
            .ok_or("singleton disableUserProjectCreation=true must refuse non-admin create")?;
        assert!(
            matches!(err, DbError::NotAuthorized(ref msg) if msg == PROJECT_CREATION_RESTRICTED_MESSAGE),
            "unexpected error: {err:?}"
        );

        let patch =
            apply_server_retention_defaults(&service, project_table, &pid.to_string()).await;
        assert_eq!(patch.get("incidentRetentionInDays"), Some(&json!(90)));
        assert_eq!(patch.get("alertRetentionInDays"), Some(&json!(60)));
        Ok(())
    }

    #[tokio::test]
    async fn project_defaults_readers_handle_nullable_columns_without_panicking() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let reseller_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, 'NullDefCo', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("nulldef-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
               VALUES ($1, $2, NULL, $3, 1)"#,
        )
        .bind(uid)
        .bind(format!("nulldef-{sfx}@acme.test"))
        .bind(format!("nulldefu-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Reseller" (
                   "_id", "resellerId", "name", "description", "username", "password",
                   "enableTelemetryFeatures", "version"
               ) VALUES ($1, $2, 'NullR', 'desc', 'u', 'p', NULL, 1)"#,
        )
        .bind(reseller_id)
        .bind(format!("r-null-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "defaultIncidentRetentionInDays" = NULL,
                   "defaultAlertRetentionInDays" = NULL,
                   "defaultTelemetryRetentionInDays" = NULL,
                   "maxTelemetryRetentionInDays" = NULL
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;

        let project_table = find_table("Project").ok_or("Project table")?;
        let patch =
            apply_server_retention_defaults(&service, project_table, &pid.to_string()).await;
        assert!(patch.is_empty());

        let records = default_records_of_new_project(
            &service,
            &pid.to_string(),
            Some(&uid.to_string()),
            Some(&reseller_id.to_string()),
            true,
        )
        .await?;
        assert!(!records.rows.is_empty());

        let relay = PermissionRefreshRelay::default();
        seed_project_defaults(
            &service,
            &pid.to_string(),
            Some(&uid.to_string()),
            false,
            &relay,
        )
        .await?;

        Ok(())
    }
}
