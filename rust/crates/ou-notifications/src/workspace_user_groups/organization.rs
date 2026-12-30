//! ONEUPTIME INSTALLED FOR A WHOLE SLACK ENTERPRISE ORGANIZATION, as a
//! project's connection stores and refreshes it (Node's `SlackOrganization`
//! and `WorkspaceProjectAuthTokenService.updateSlackOrganization`).
//!
//! Such a connection is stored under the organization's id (`E...`), with
//! `isEnterpriseInstall` set in its `miscData`, which keeps the workspaces
//! OneUptime was added to, when Slack last listed them (`workspacesReadAt`),
//! the workspaces Slack no longer lists (`removedWorkspaces`), and a default
//! workspace (`defaultWorkspaceId`). Slack wants to be told the workspace
//! (`team_id`) for what is per workspace - channels, people and user groups
//! among them.
//!
//! Workspaces listed more than ten minutes ago - or when `refresh` is asked
//! for, or Slack sends `team_access_granted` / `team_access_revoked` - are
//! listed again from Slack (`auth.teams.list`) and written back to the
//! connection. If Slack cannot answer, the stored workspaces stay in use.

use std::cmp::Ordering;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{extract_uuid, find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{locale_compare, object_of, text_of};
use crate::slack::SlackClient;

/// How long a listed set of workspaces is used before Slack is asked again
/// (`SlackOrganization.WORKSPACES_FRESH_FOR_SECONDS`): 10 minutes.
pub const WORKSPACES_FRESH_FOR_SECONDS: i64 = 10 * 60;

/// The most removed workspaces remembered by name
/// (`SlackOrganization.MAX_REMOVED_WORKSPACES`).
pub const MAX_REMOVED_WORKSPACES: usize = 50;

/// A workspace of a Slack Enterprise organization (`SlackOrganizationWorkspace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationWorkspace {
    /// Slack's team id: `T...`.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// A project's connection to a whole organization, as it is used
/// (`SlackOrganizationConnection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationConnection {
    /// The organization (`E...`).
    pub enterprise_id: String,
    /// Its name.
    pub enterprise_name: String,
    /// The workspaces OneUptime is added to: the default first, then by name.
    pub workspaces: Vec<OrganizationWorkspace>,
    /// None while OneUptime is added to no workspace.
    pub default_workspace_id: Option<String>,
    /// When Slack last listed `workspaces`, if ever.
    pub workspaces_read_at: Option<DateTime<Utc>>,
    /// The workspaces Slack listed once and lists no more, by the names they
    /// had.
    pub removed_workspaces: Vec<OrganizationWorkspace>,
}

/// Fields to update on a Slack connection's `miscData`
/// (`WorkspaceProjectAuthTokenService.updateSlackOrganization`).
#[derive(Debug, Clone, Default)]
pub struct SlackOrganizationUpdate {
    /// Listed workspaces (`auth.teams.list`); also stamps `workspacesReadAt`.
    pub workspaces: Option<Vec<OrganizationWorkspace>>,
    /// Timestamp to store in `workspacesReadAt` when `workspaces` is set (defaults to now).
    pub workspaces_read_at: Option<DateTime<Utc>>,
    /// Workspaces no longer listed (`get_removed_workspaces`).
    pub removed_workspaces: Option<Vec<OrganizationWorkspace>>,
    /// New default workspace id (empty string clears it); drops other workspaces' channelCache entries when changed.
    pub default_workspace_id: Option<String>,
    /// Enterprise id discovered via `auth.test` for a single-workspace connection.
    pub enterprise_id: Option<String>,
}

/// Whether a connection's `miscData` is a whole organization's installation
/// (`SlackOrganization.isOrganization`).
pub fn is_organization(misc_data: &Value) -> bool {
    misc_data.get("isEnterpriseInstall") == Some(&Value::Bool(true))
}

/// Parses `workspacesReadAt` from `miscData`.
fn read_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value.and_then(Value::as_str).map(str::trim)?;
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// What a project's connection says of the organization it is installed for
/// (`SlackOrganization.readConnection`); none for a connection to one
/// workspace.
pub fn read_connection(
    misc_data: &Value,
    workspace_project_id: &str,
) -> Option<OrganizationConnection> {
    if !is_organization(misc_data) {
        return None;
    }
    let workspaces = read_workspaces(misc_data.get("workspaces"));
    let default_workspace_id =
        pick_default_workspace_id(&workspaces, &text_of(misc_data.get("defaultWorkspaceId")));
    let removed_workspaces = read_workspaces(misc_data.get("removedWorkspaces"))
        .into_iter()
        .filter(|removed| {
            !workspaces
                .iter()
                .any(|workspace| workspace.id == removed.id)
        })
        .collect();
    let first_text = |values: [String; 3]| {
        values
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    Some(OrganizationConnection {
        enterprise_id: first_text([
            text_of(misc_data.get("enterpriseId")),
            workspace_project_id.trim().to_string(),
            text_of(misc_data.get("teamId")),
        ]),
        enterprise_name: first_text([
            text_of(misc_data.get("enterpriseName")),
            text_of(misc_data.get("teamName")),
            String::new(),
        ]),
        workspaces: order_workspaces(workspaces, default_workspace_id.as_deref()),
        default_workspace_id,
        workspaces_read_at: read_timestamp(misc_data.get("workspacesReadAt")),
        removed_workspaces,
    })
}

/// Whether the workspaces stored on `organization` are still fresh
/// (`SlackOrganization.isFresh`): read within the last 10 minutes.
pub fn is_fresh(organization: &OrganizationConnection, now: DateTime<Utc>) -> bool {
    let Some(read_at) = organization.workspaces_read_at else {
        return false;
    };
    let age_seconds = (now - read_at).num_seconds();
    (0..WORKSPACES_FRESH_FOR_SECONDS).contains(&age_seconds)
}

/// Whether `team_id` is currently listed on `organization` - or Slack has
/// not listed workspaces yet (`SlackOrganization.isWorkspaceAdded`).
pub fn is_workspace_added(organization: &OrganizationConnection, team_id: &str) -> bool {
    let team_id = team_id.trim();
    if team_id.is_empty() {
        return false;
    }
    if organization.workspaces_read_at.is_none() {
        return true;
    }
    organization
        .workspaces
        .iter()
        .any(|workspace| workspace.id == team_id)
}

/// The workspaces Slack no longer lists, keeping the names they had
/// (`SlackOrganization.getRemovedWorkspaces`), capped at
/// [`MAX_REMOVED_WORKSPACES`].
pub fn get_removed_workspaces(
    listed_before: &[OrganizationWorkspace],
    removed_before: &[OrganizationWorkspace],
    listed_now: &[OrganizationWorkspace],
) -> Vec<OrganizationWorkspace> {
    let mut removed: Vec<OrganizationWorkspace> = Vec::new();
    for workspace in listed_before.iter().chain(removed_before.iter()) {
        let still_listed = listed_now.iter().any(|listed| listed.id == workspace.id);
        let already_kept = removed.iter().any(|kept| kept.id == workspace.id);
        if !still_listed && !already_kept {
            removed.push(workspace.clone());
            if removed.len() >= MAX_REMOVED_WORKSPACES {
                break;
            }
        }
    }
    removed
}

/// The workspaces to look in for a channel or people, in order
/// (`SlackOrganization.getWorkspaceIdsToSearch`): `team_id` first when named,
/// else the default workspace first and then the others.
pub fn workspace_ids_to_search(
    organization: &OrganizationConnection,
    team_id: Option<&str>,
) -> Vec<String> {
    let team_id = team_id.map(str::trim).unwrap_or_default();
    let mut ids: Vec<String> = organization
        .workspaces
        .iter()
        .map(|workspace| workspace.id.clone())
        .collect();
    if let Some(default_id) = organization
        .default_workspace_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        if !ids.iter().any(|id| id == default_id) {
            ids.insert(0, default_id.to_owned());
        }
    }
    if team_id.is_empty() {
        return ids;
    }
    let mut ordered = vec![team_id.to_owned()];
    for id in ids {
        if id != team_id {
            ordered.push(id);
        }
    }
    ordered
}

/// The workspace a per-workspace Slack call - user groups - is made in, for
/// a project's connection (`SlackOrganization.getWorkspaceIdForCalls`): its
/// own workspace; for a whole organization's installation, the default one -
/// empty while OneUptime is added to none.
pub fn workspace_id_for_calls(misc_data: &Value, workspace_project_id: &str) -> String {
    match read_connection(misc_data, workspace_project_id) {
        Some(organization) => organization.default_workspace_id.unwrap_or_default(),
        None => workspace_project_id.trim().to_string(),
    }
}

/// A workspace's name, by its id (`SlackOrganization.getWorkspaceName`): as
/// listed, else as it was named when OneUptime was removed from it - the id
/// when it is neither.
pub fn workspace_name(organization: &OrganizationConnection, team_id: &str) -> String {
    organization
        .workspaces
        .iter()
        .chain(organization.removed_workspaces.iter())
        .find(|workspace| workspace.id == team_id)
        .map_or_else(|| team_id.to_string(), |workspace| workspace.name.clone())
}

/// The default workspace (`SlackOrganization.pickDefaultWorkspaceId`): the
/// one chosen, while OneUptime is still added to it - or before Slack has
/// listed any - else the first by name.
pub fn pick_default_workspace_id(
    workspaces: &[OrganizationWorkspace],
    chosen: &str,
) -> Option<String> {
    let chosen = chosen.trim();
    if !chosen.is_empty()
        && (workspaces.is_empty() || workspaces.iter().any(|workspace| workspace.id == chosen))
    {
        return Some(chosen.to_string());
    }
    order_workspaces(workspaces.to_vec(), None)
        .into_iter()
        .next()
        .map(|workspace| workspace.id)
}

/// The default first, then the others by name
/// (`SlackOrganization.orderWorkspaces`).
pub fn order_workspaces(
    mut workspaces: Vec<OrganizationWorkspace>,
    default_workspace_id: Option<&str>,
) -> Vec<OrganizationWorkspace> {
    workspaces.sort_by(|a, b| {
        if Some(a.id.as_str()) == default_workspace_id {
            return Ordering::Less;
        }
        if Some(b.id.as_str()) == default_workspace_id {
            return Ordering::Greater;
        }
        locale_compare(&a.name, &b.name).then_with(|| locale_compare(&a.id, &b.id))
    });
    workspaces
}

/// Writes refreshed organization fields (`workspaces`, `workspacesReadAt`,
/// `removedWorkspaces`, `defaultWorkspaceId`, `enterpriseId`) onto the
/// project's Slack connection while it is still stored under
/// `workspace_project_id` (`WorkspaceProjectAuthTokenService.updateSlackOrganization`).
/// When `default_workspace_id` changes, any `channelCache` entry scoped to a
/// different `teamId` is dropped so rules without an explicit workspace look
/// up channels in the new default first.
pub async fn update_slack_organization(
    pool: &PgPool,
    project_id: Uuid,
    workspace_project_id: &str,
    update: &SlackOrganizationUpdate,
) -> Result<(), sqlx::Error> {
    let workspace_project_id = workspace_project_id.trim();
    if workspace_project_id.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = 'Slack'
             AND "workspaceProjectId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1
           FOR UPDATE"#,
    )
    .bind(project_id)
    .bind(workspace_project_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let row_id: Uuid = row.try_get("_id")?;
    let mut misc_data = match row.try_get::<Option<Value>, _>("miscData")? {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Some(workspaces) = &update.workspaces {
        let serialized: Vec<Value> = workspaces
            .iter()
            .map(|w| json!({ "id": w.id, "name": w.name }))
            .collect();
        misc_data.insert("workspaces".into(), Value::Array(serialized));
        let read_at = update.workspaces_read_at.unwrap_or_else(Utc::now);
        misc_data.insert(
            "workspacesReadAt".into(),
            Value::String(read_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
    }
    if let Some(removed) = &update.removed_workspaces {
        let serialized: Vec<Value> = removed
            .iter()
            .map(|w| json!({ "id": w.id, "name": w.name }))
            .collect();
        misc_data.insert("removedWorkspaces".into(), Value::Array(serialized));
    }
    if let Some(default_id) = &update.default_workspace_id {
        let prev_default = misc_data
            .get("defaultWorkspaceId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if prev_default != default_id.as_str() {
            if let Some(cache) = misc_data.get("channelCache").and_then(Value::as_object) {
                let kept: Map<String, Value> = cache
                    .iter()
                    .filter(|(_, entry)| {
                        let team = entry
                            .get("teamId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        team.is_empty() || team == default_id.as_str()
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                misc_data.insert("channelCache".into(), Value::Object(kept));
            }
        }
        misc_data.insert(
            "defaultWorkspaceId".into(),
            Value::String(default_id.clone()),
        );
    }
    if let Some(enterprise_id) = &update.enterprise_id {
        misc_data.insert("enterpriseId".into(), Value::String(enterprise_id.clone()));
    }
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = $2, "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "workspaceProjectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(row_id)
    .bind(Value::Object(misc_data))
    .bind(workspace_project_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Reads the organization connection, refreshing its workspaces from Slack
/// (`auth.teams.list`) when `refresh` is true or the stored list is older
/// than 10 minutes (`SlackOrganization.getOfConnection`). Never fails the
/// caller: if Slack cannot answer, returns the stored workspaces as they are.
pub async fn get_of_connection(
    pool: &PgPool,
    slack: &SlackClient,
    project_id: Uuid,
    workspace_project_id: &str,
    auth_token: &str,
    misc_data: &Value,
    refresh: bool,
) -> Option<OrganizationConnection> {
    let organization = read_connection(misc_data, workspace_project_id)?;
    let now = Utc::now();
    if !refresh && is_fresh(&organization, now) {
        return Some(organization);
    }
    if auth_token.trim().is_empty() {
        return Some(organization);
    }
    let listed = match slack.auth_teams_list(auth_token).await {
        Ok(pairs) => pairs
            .into_iter()
            .map(|(id, name)| OrganizationWorkspace { id, name })
            .collect::<Vec<_>>(),
        Err(error) => {
            tracing::debug!(
                %project_id,
                error = %error,
                "Slack did not list the workspaces of an Enterprise organization connection; keeping stored workspaces."
            );
            return Some(organization);
        }
    };
    let removed_workspaces = get_removed_workspaces(
        &organization.workspaces,
        &organization.removed_workspaces,
        &listed,
    );
    let default_workspace_id = pick_default_workspace_id(
        &listed,
        organization
            .default_workspace_id
            .as_deref()
            .unwrap_or_default(),
    );
    let stored_default_id = text_of(misc_data.get("defaultWorkspaceId"));
    let next_default_str = default_workspace_id.clone().unwrap_or_default();
    let default_changed = next_default_str != stored_default_id;
    let update = SlackOrganizationUpdate {
        workspaces: Some(listed.clone()),
        workspaces_read_at: Some(now),
        removed_workspaces: Some(removed_workspaces.clone()),
        default_workspace_id: default_changed.then_some(next_default_str),
        enterprise_id: None,
    };
    if let Err(error) =
        update_slack_organization(pool, project_id, workspace_project_id, &update).await
    {
        tracing::warn!(
            %project_id,
            error = %error,
            "Could not persist refreshed Slack organization workspaces."
        );
    }
    Some(OrganizationConnection {
        enterprise_id: organization.enterprise_id,
        enterprise_name: organization.enterprise_name,
        workspaces: order_workspaces(listed, default_workspace_id.as_deref()),
        default_workspace_id,
        workspaces_read_at: Some(now),
        removed_workspaces,
    })
}

/// Refreshes every project connected to `enterprise_id` as a whole-organization
/// installation (`SlackOrganization.refreshOrganization`), called when Slack
/// delivers `team_access_granted` or `team_access_revoked`.
pub async fn refresh_organization(
    pool: &PgPool,
    service: &PgService,
    slack: &SlackClient,
    enterprise_id: &str,
) {
    let enterprise_id = enterprise_id.trim();
    if enterprise_id.is_empty() {
        return;
    }
    let Some(table) = find_table("WorkspaceProjectAuthToken") else {
        return;
    };
    let mut query = Map::new();
    query.insert("workspaceType".into(), json!("Slack"));
    query.insert("workspaceProjectId".into(), json!(enterprise_id));
    let select: Map<String, Value> = [
        "_id",
        "projectId",
        "workspaceProjectId",
        "authToken",
        "miscData",
    ]
    .into_iter()
    .map(|col| (col.to_owned(), Value::Bool(true)))
    .collect();
    let rows = match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1_000,
            &InteractionProps::root(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            tracing::warn!(
                %enterprise_id,
                error = %error,
                "Could not load Slack organization connections to refresh workspaces."
            );
            return;
        }
    };
    for row in rows {
        let Some(project_id) = row.get("projectId").and_then(|v| extract_uuid(v).ok()) else {
            continue;
        };
        let auth_token = row
            .get("authToken")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let misc_data = row.get("miscData").unwrap_or(&Value::Null);
        if auth_token.trim().is_empty() || !is_organization(misc_data) {
            continue;
        }
        let workspace_project_id = row
            .get("workspaceProjectId")
            .and_then(Value::as_str)
            .unwrap_or(enterprise_id);
        let _ = get_of_connection(
            pool,
            slack,
            project_id,
            workspace_project_id,
            auth_token,
            misc_data,
            true,
        )
        .await;
    }
}

/// The workspaces as stored, each with an id, each once
/// (`SlackOrganization.readWorkspaces`).
fn read_workspaces(value: Option<&Value>) -> Vec<OrganizationWorkspace> {
    let mut workspaces: Vec<OrganizationWorkspace> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let fields = object_of(Some(item));
        let id = text_of(fields.and_then(|fields| fields.get("id")));
        if id.is_empty() || workspaces.iter().any(|workspace| workspace.id == id) {
            continue;
        }
        let name = text_of(fields.and_then(|fields| fields.get("name")));
        workspaces.push(OrganizationWorkspace {
            name: if name.is_empty() { id.clone() } else { name },
            id,
        });
    }
    workspaces
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    #[test]
    fn a_workspace_connection_calls_in_its_own_workspace() {
        assert_eq!(
            workspace_id_for_calls(&json!({ "teamId": "T1" }), " T1 "),
            "T1"
        );
        assert_eq!(read_connection(&json!({}), "T1"), None);
    }

    #[test]
    fn an_organization_calls_in_its_default_workspace() -> Result<(), &'static str> {
        let misc = json!({
            "isEnterpriseInstall": true,
            "enterpriseName": "Acme",
            "workspaces": [
                { "id": "T2", "name": "Support" },
                { "id": "T1", "name": "Engineering" },
                { "id": "T1", "name": "again" },
                { "name": "no id" },
            ],
            "defaultWorkspaceId": "T2",
            "removedWorkspaces": [{ "id": "T9", "name": "Old" }, { "id": "T1", "name": "x" }],
        });
        let organization = read_connection(&misc, "E1").ok_or("the organization was not read")?;
        assert_eq!(organization.enterprise_id, "E1");
        assert_eq!(organization.enterprise_name, "Acme");
        assert_eq!(organization.default_workspace_id.as_deref(), Some("T2"));
        let ids: Vec<&str> = organization
            .workspaces
            .iter()
            .map(|w| w.id.as_str())
            .collect();
        assert_eq!(ids, ["T2", "T1"]);
        assert_eq!(organization.removed_workspaces.len(), 1);
        assert_eq!(workspace_name(&organization, "T9"), "Old");
        assert_eq!(workspace_name(&organization, "T7"), "T7");
        assert_eq!(workspace_id_for_calls(&misc, "E1"), "T2");
        Ok(())
    }

    #[test]
    fn a_default_oneuptime_was_removed_from_moves_to_the_first_by_name() {
        let misc = json!({
            "isEnterpriseInstall": true,
            "workspaces": [{ "id": "T2", "name": "Support" }, { "id": "T1", "name": "Engineering" }],
            "defaultWorkspaceId": "T9",
        });
        assert_eq!(workspace_id_for_calls(&misc, "E1"), "T1");
        let none = json!({ "isEnterpriseInstall": true });
        assert_eq!(workspace_id_for_calls(&none, "E1"), "");
    }

    #[test]
    fn freshness_expires_after_ten_minutes() -> Result<(), &'static str> {
        let now = Utc::now();
        let fresh_misc = json!({
            "isEnterpriseInstall": true,
            "workspaces": [{ "id": "T1", "name": "Eng" }],
            "workspacesReadAt": (now - Duration::seconds(599)).to_rfc3339(),
        });
        let fresh = read_connection(&fresh_misc, "E1").ok_or("no org")?;
        assert!(is_fresh(&fresh, now));

        let stale_misc = json!({
            "isEnterpriseInstall": true,
            "workspaces": [{ "id": "T1", "name": "Eng" }],
            "workspacesReadAt": (now - Duration::seconds(600)).to_rfc3339(),
        });
        let stale = read_connection(&stale_misc, "E1").ok_or("no org")?;
        assert!(!is_fresh(&stale, now));

        let unread =
            read_connection(&json!({ "isEnterpriseInstall": true }), "E1").ok_or("no org")?;
        assert!(!is_fresh(&unread, now));
        Ok(())
    }

    #[test]
    fn removed_workspaces_remember_names_and_drop_readded_ones() {
        let ws = |id: &str, name: &str| OrganizationWorkspace {
            id: id.into(),
            name: name.into(),
        };
        let removed = get_removed_workspaces(
            &[ws("T1", "Eng"), ws("T2", "Support")],
            &[ws("T9", "Legacy"), ws("T3", "Readded")],
            &[ws("T1", "Eng"), ws("T3", "Readded")],
        );
        assert_eq!(removed, vec![ws("T2", "Support"), ws("T9", "Legacy")]);
    }

    #[test]
    fn workspace_ids_to_search_prefers_requested_then_default() -> Result<(), &'static str> {
        let misc = json!({
            "isEnterpriseInstall": true,
            "workspaces": [
                { "id": "T2", "name": "West" },
                { "id": "T1", "name": "East" },
            ],
            "defaultWorkspaceId": "T2",
        });
        let org = read_connection(&misc, "E1").ok_or("no org")?;
        assert_eq!(workspace_ids_to_search(&org, None), vec!["T2", "T1"]);
        assert_eq!(workspace_ids_to_search(&org, Some("T1")), vec!["T1", "T2"]);
        Ok(())
    }
}
