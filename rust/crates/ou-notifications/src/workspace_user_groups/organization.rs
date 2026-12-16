//! ONEUPTIME INSTALLED FOR A WHOLE SLACK ENTERPRISE ORGANIZATION, as a
//! project's connection stores it (Node's `SlackOrganization.readConnection`
//! and its helpers).
//!
//! Such a connection is stored under the organization's id (`E...`), with
//! `isEnterpriseInstall` set in its `miscData`, which keeps the workspaces
//! OneUptime was added to and a default workspace. Slack wants to be told
//! the workspace (`team_id`) for what is per workspace - user groups among
//! it - so a group says which workspace it is in (`workspaceTeamId`), or is
//! in the default one.
//!
//! The workspaces are read as the connection stores them. This server does
//! not list them again from Slack (`auth.teams.list`), as Node did when they
//! were more than ten minutes old: a workspace OneUptime was added to since
//! they were stored is not offered until they are stored again.

use std::cmp::Ordering;

use serde_json::Value;

use super::{locale_compare, object_of, text_of};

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
    /// The workspaces Slack listed once and lists no more, by the names they
    /// had.
    pub removed_workspaces: Vec<OrganizationWorkspace>,
}

/// Whether a connection's `miscData` is a whole organization's installation
/// (`SlackOrganization.isOrganization`).
pub fn is_organization(misc_data: &Value) -> bool {
    misc_data.get("isEnterpriseInstall") == Some(&Value::Bool(true))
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
        removed_workspaces,
    })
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
fn pick_default_workspace_id(workspaces: &[OrganizationWorkspace], chosen: &str) -> Option<String> {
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
fn order_workspaces(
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
}
