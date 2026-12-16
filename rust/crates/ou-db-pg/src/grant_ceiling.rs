//! Who may hand a permission on, and what may be handed on at all.
//!
//! - Which permissions a team, an API key or a custom role may be given
//!   ([`tenant_permission_problem`], Node's `getTenantPermissionProblem`): only those the
//!   permission pickers offer. The rest are OneUptime's own.
//! - A caller's own rows in a project ([`caller_rows`], Node's
//!   `DatabaseCommonInteractionPropsUtil.getUserPermissions`), which every grant ceiling weighs.
//! - The ceiling of what an API key may be given ([`may_give_api_key_permission`], Node's
//!   `ApiKeyPermissionService.assertCallerCanGrantPermission`): only what the giver holds
//!   themselves, over every label they give it for, and nothing a block of theirs reaches.

use crate::props::{InteractionProps, PermissionScope, UserPermission};
use serde_json::Value;
use std::collections::HashSet;

/// Every value of Node's `Permission` enum that no team, API key or custom role may be given
/// (`PermissionHelper.isAssignableToTenant` is false): OneUptime's own - Logged in User, User
/// and Public, which it gives every signed-in person, every key and everyone where they apply,
/// Customer Support, which is OneUptime staff's, and the markers with no row of their own - and
/// the retired permissions, which grant nothing. Sorted. `tests/fixtures/
/// node_tenant_permissions.json` holds Node's list, which a Jest guard keeps current.
pub const NEVER_GIVEN_TO_TEAMS_OR_API_KEYS: &[&str] = &[
    "AddLabelsToProjectResources",
    "AuthenticatedRequest",
    "CreateInvoices",
    "CreateOnCallDutyPolicyScheduleLayerUser",
    "CreateServiceTelemetryService",
    "CurrentUser",
    "CustomerSupport",
    "DeleteInvoices",
    "DeleteOnCallDutyPolicyScheduleLayerUser",
    "DeleteServiceTelemetryService",
    "EditAlertEpisodeFeed",
    "EditAlertFeed",
    "EditCephClusterFeed",
    "EditCloudResourceFeed",
    "EditDatabaseServerFeed",
    "EditDockerHostFeed",
    "EditDockerSwarmClusterFeed",
    "EditHostFeed",
    "EditIncidentEpisodeFeed",
    "EditIncidentFeed",
    "EditKubernetesClusterFeed",
    "EditMonitorFeed",
    "EditOnCallDutyPolicyFeed",
    "EditOnCallDutyPolicyScheduleLayerUser",
    "EditOpenStackCloudFeed",
    "EditPodmanHostFeed",
    "EditProxmoxClusterFeed",
    "EditScheduledMaintenanceFeed",
    "EditServiceFeed",
    "EditServiceLevelObjectiveFeed",
    "EditServiceTelemetryService",
    "EditStorageArrayFeed",
    "EditVMwareVCenterFeed",
    "ProjectApiKey",
    "Public",
    "ReadOnCallDutyPolicyScheduleLayerUser",
    "ReadServiceTelemetryService",
    "UnAuthorizedSsoUser",
    "User",
];

/// Whether `permission` is a value of Node's `Permission` enum: one with a row of
/// `PermissionHelper`'s (its title), or one of OneUptime's own markers.
pub fn is_permission(permission: &str) -> bool {
    ou_schema_ir::permission_title(permission).is_some()
        || NEVER_GIVEN_TO_TEAMS_OR_API_KEYS
            .binary_search(&permission)
            .is_ok()
}

/// Whether a team, an API key or a custom role may be given `permission`
/// (`PermissionHelper.isAssignableToTenant`): every permission the pickers offer.
pub fn is_assignable_to_tenant(permission: &str) -> bool {
    ou_schema_ir::permission_title(permission).is_some()
        && NEVER_GIVEN_TO_TEAMS_OR_API_KEYS
            .binary_search(&permission)
            .is_err()
}

/// What is given a permission of its own (Node's `PermissionHolder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionHolder {
    /// A team (`TeamPermission`).
    Team,
    /// An API key (`ApiKeyPermission`).
    ApiKey,
}

/// Why `holder` may not be given `permission` as it was written, in the words the server
/// refuses it with - or `None` when it may (Node's `getTenantPermissionProblem`).
pub fn tenant_permission_problem(permission: &Value, holder: PermissionHolder) -> Option<String> {
    let text = permission.as_str();
    if text.is_some_and(is_assignable_to_tenant) {
        return None;
    }
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return Some("Pick a permission.".to_string());
    };
    let (pick_one, holder_words) = match holder {
        PermissionHolder::Team => (
            "Pick one of the permissions Add Permission lists on the team's page.",
            "a team",
        ),
        PermissionHolder::ApiKey => (
            "Pick one of the permissions Add Permission lists on the API key's page.",
            "an API key",
        ),
    };
    if !is_permission(text) {
        return Some(format!(
            "OneUptime has no permission called {text}. {pick_one}"
        ));
    }
    Some(format!(
        "{} can't be given to {holder_words}. {pick_one}",
        ou_schema_ir::permission_display_title(text)
    ))
}

/// A caller's rows of one kind in `project_id` (Node's `getUserPermissions` of its props with
/// that project as their tenant): its allow rows, after the global permissions every caller
/// holds (Public, and Logged in User for a person), or its block rows - only the project's own
/// while the project waits on the session's SSO sign-in.
pub fn caller_rows(props: &InteractionProps, project_id: &str, block: bool) -> Vec<UserPermission> {
    let tenant = props.tenant_access(project_id);
    let sso_awaited = tenant.is_some_and(|tenant| tenant.is_sso_sign_in_awaited);
    let mut rows: Vec<UserPermission> = Vec::new();
    if !block && !sso_awaited {
        let mut global: Vec<String> = props
            .user_global_access_permission
            .as_ref()
            .map(|access| access.global_permissions.clone())
            .unwrap_or_default();
        for (permission, held) in [("Public", true), ("CurrentUser", props.user_id.is_some())] {
            if held && !global.iter().any(|row| row == permission) {
                global.push(permission.to_string());
            }
        }
        rows.extend(global.into_iter().map(|permission| UserPermission {
            scope: None,
            ..UserPermission::allow(permission)
        }));
    }
    let own = tenant
        .into_iter()
        .flat_map(|tenant| tenant.permissions.iter());
    rows.extend(own.filter(|row| row.is_block_permission == block).cloned());
    rows
}

/// A row that reaches the whole project: neither its owners nor its labels narrow it
/// (`hasUnrestrictedPermission`, of one row).
fn is_unrestricted(row: &UserPermission) -> bool {
    row.scope != Some(PermissionScope::Owned) && !row.is_limited_to_labels()
}

fn label_key(label: &str) -> String {
    label.trim().to_ascii_lowercase()
}

/// Whether a caller with `allows` and `blocks` holds `permission` over the whole scope they
/// would give an API key, `requested_labels` (none: the whole project) - Node's
/// `ApiKeyPermissionService.isPermissionWithinCallerAuthority`. A grant limited to labels may
/// be handed on for those labels only; one limited to what its holder owns not at all, as a key
/// owns nothing; and any block of the permission that could reach what the key would hold
/// refuses it.
pub fn api_key_grant_within_authority(
    allows: &[UserPermission],
    blocks: &[UserPermission],
    permission: &str,
    requested_labels: &[String],
) -> bool {
    let matching_allows: Vec<&UserPermission> = allows
        .iter()
        .filter(|row| row.permission == permission && row.scope != Some(PermissionScope::Owned))
        .collect();
    let matching_blocks: Vec<&UserPermission> = blocks
        .iter()
        .filter(|row| row.permission == permission)
        .collect();
    let requested: Vec<String> = requested_labels.iter().map(|id| label_key(id)).collect();

    let mut is_allowed = matching_allows.iter().any(|row| is_unrestricted(row));
    if !is_allowed && !requested.is_empty() {
        let allowed: HashSet<String> = matching_allows
            .iter()
            .flat_map(|row| row.label_ids.iter().map(|id| label_key(id)))
            .collect();
        is_allowed = requested.iter().all(|id| allowed.contains(id));
    }
    if !is_allowed {
        return false;
    }
    if matching_blocks.is_empty() {
        return true;
    }
    if matching_blocks
        .iter()
        .any(|row| is_unrestricted(row) || row.scope == Some(PermissionScope::Owned))
    {
        return false;
    }
    // A grant over the whole project includes every label, any the caller is blocked from too.
    if requested.is_empty() {
        return false;
    }
    let blocked: HashSet<String> = matching_blocks
        .iter()
        .flat_map(|row| row.label_ids.iter().map(|id| label_key(id)))
        .collect();
    requested.iter().all(|id| !blocked.contains(id))
}

/// The refusal of an API key permission its giver does not hold
/// (`ApiKeyPermissionService.assertCallerCanGrantPermission`).
pub const API_KEY_GRANT_REFUSED_MESSAGE: &str =
    "You cannot grant an API key permission beyond your own authority";

/// Whether `props` may give an API key of `project_id` `permission` for `labels` (none: the
/// whole project) - Node's `ApiKeyPermissionService.assertCallerCanGrantPermission`, which
/// refuses with [`API_KEY_GRANT_REFUSED_MESSAGE`]. OneUptime's own writes and a master admin
/// may give anything, and so may whoever holds Project Owner over the whole project, unblocked.
/// Anyone else - a Project Admin too: Project Admin implies no other permission - holds the
/// exact permission over every label they give it for.
pub fn may_give_api_key_permission(
    props: &InteractionProps,
    project_id: &str,
    permission: &str,
    labels: &[String],
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let allows = caller_rows(props, project_id, false);
    let blocks = caller_rows(props, project_id, true);
    api_key_grant_within_authority(&allows, &blocks, "ProjectOwner", &[])
        || api_key_grant_within_authority(&allows, &blocks, permission, labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::UserTenantAccessPermission;
    use serde_json::json;

    const PROJECT: &str = "b1000000-0000-4000-8000-000000000001";
    const L1: &str = "c1000000-0000-4000-8000-000000000001";
    const L2: &str = "c1000000-0000-4000-8000-000000000002";

    fn labels(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn person_holding(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user("a1000000-0000-4000-8000-000000000001", Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn scoped(permission: &str, scope: PermissionScope, label_ids: &[&str]) -> UserPermission {
        UserPermission {
            scope: Some(scope),
            ..UserPermission::allow(permission).with_labels(label_ids.iter().copied())
        }
    }

    #[test]
    fn the_list_is_sorted_and_every_entry_is_a_permission_no_picker_offers() {
        let mut sorted = NEVER_GIVEN_TO_TEAMS_OR_API_KEYS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, NEVER_GIVEN_TO_TEAMS_OR_API_KEYS);
        for permission in NEVER_GIVEN_TO_TEAMS_OR_API_KEYS {
            assert!(is_permission(permission), "{permission}");
            assert!(!is_assignable_to_tenant(permission), "{permission}");
        }
        for permission in ["ProjectOwner", "ProjectAdmin", "ReadIncident", "MonitorViewer"] {
            assert!(is_assignable_to_tenant(permission), "{permission}");
        }
    }

    #[test]
    fn a_permission_no_picker_offers_is_refused_in_nodes_words() {
        let key = PermissionHolder::ApiKey;
        assert_eq!(tenant_permission_problem(&json!("ReadIncident"), key), None);
        assert_eq!(
            tenant_permission_problem(&json!("CustomerSupport"), key).as_deref(),
            Some("Customer Support can't be given to an API key. Pick one of the permissions Add Permission lists on the API key's page.")
        );
        assert_eq!(
            tenant_permission_problem(&json!("NoSuchThing"), PermissionHolder::Team).as_deref(),
            Some("OneUptime has no permission called NoSuchThing. Pick one of the permissions Add Permission lists on the team's page.")
        );
        for nothing in [json!("  "), json!(null), json!(3), json!({"read": true})] {
            assert_eq!(
                tenant_permission_problem(&nothing, key).as_deref(),
                Some("Pick a permission."),
                "{nothing}"
            );
        }
    }

    #[test]
    fn a_project_owner_and_oneuptime_may_give_any_permission() {
        let owner = person_holding(vec![UserPermission::allow("ProjectOwner")]);
        assert!(may_give_api_key_permission(&owner, PROJECT, "ReadIncident", &[]));
        assert!(may_give_api_key_permission(
            &InteractionProps::root(),
            PROJECT,
            "ProjectOwner",
            &[]
        ));
        assert!(may_give_api_key_permission(
            &InteractionProps::master_admin(None::<String>),
            PROJECT,
            "ProjectOwner",
            &[]
        ));
        // A block of Project Owner leaves only what the owner holds otherwise.
        let blocked_owner = person_holding(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ]);
        assert!(!may_give_api_key_permission(
            &blocked_owner,
            PROJECT,
            "ReadIncident",
            &[]
        ));
    }

    #[test]
    fn a_project_admin_gives_only_what_they_hold_themselves() {
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(may_give_api_key_permission(&admin, PROJECT, "ProjectAdmin", &[]));
        assert!(!may_give_api_key_permission(&admin, PROJECT, "ProjectOwner", &[]));
        assert!(!may_give_api_key_permission(&admin, PROJECT, "ReadIncident", &[]));
        // Held in another project only is not held here.
        assert!(!may_give_api_key_permission(
            &admin,
            "b1000000-0000-4000-8000-000000000002",
            "ProjectAdmin",
            &[]
        ));
    }

    #[test]
    fn a_grant_limited_to_labels_is_handed_on_for_those_labels_only() {
        let viewer = person_holding(vec![scoped(
            "MonitorViewer",
            PermissionScope::Labels,
            &[L1],
        )]);
        assert!(!may_give_api_key_permission(&viewer, PROJECT, "MonitorViewer", &[]));
        assert!(may_give_api_key_permission(
            &viewer,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1])
        ));
        assert!(may_give_api_key_permission(
            &viewer,
            PROJECT,
            "MonitorViewer",
            &labels(&[&L1.to_ascii_uppercase()])
        ));
        assert!(!may_give_api_key_permission(
            &viewer,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1, L2])
        ));
        // Stored as All with labels: still limited to them.
        let legacy = person_holding(vec![scoped("MonitorViewer", PermissionScope::All, &[L1])]);
        assert!(!may_give_api_key_permission(&legacy, PROJECT, "MonitorViewer", &[]));
    }

    #[test]
    fn a_grant_of_what_its_holder_owns_is_never_handed_on() {
        let owned = person_holding(vec![scoped("MonitorViewer", PermissionScope::Owned, &[])]);
        assert!(!may_give_api_key_permission(&owned, PROJECT, "MonitorViewer", &[]));
        assert!(!may_give_api_key_permission(
            &owned,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1])
        ));
    }

    #[test]
    fn a_block_refuses_every_grant_it_could_reach() {
        let allow = UserPermission::allow("MonitorViewer");
        let whole = person_holding(vec![allow.clone(), UserPermission::block("MonitorViewer")]);
        assert!(!may_give_api_key_permission(
            &whole,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1])
        ));
        let owned_block = person_holding(vec![
            allow.clone(),
            UserPermission {
                scope: Some(PermissionScope::Owned),
                ..UserPermission::block("MonitorViewer")
            },
        ]);
        assert!(!may_give_api_key_permission(
            &owned_block,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1])
        ));
        let labelled_block = person_holding(vec![
            allow,
            UserPermission::block("MonitorViewer").with_labels([L2]),
        ]);
        // The whole project includes the label the caller is blocked from.
        assert!(!may_give_api_key_permission(
            &labelled_block,
            PROJECT,
            "MonitorViewer",
            &[]
        ));
        assert!(!may_give_api_key_permission(
            &labelled_block,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1, L2])
        ));
        assert!(may_give_api_key_permission(
            &labelled_block,
            PROJECT,
            "MonitorViewer",
            &labels(&[L1])
        ));
    }

    #[test]
    fn the_rows_weighed_are_the_projects_and_the_global_ones() {
        let mut props = person_holding(vec![
            UserPermission::allow("ReadIncident"),
            UserPermission::block("ReadAlert"),
        ]);
        let allows: Vec<String> = caller_rows(&props, PROJECT, false)
            .into_iter()
            .map(|row| row.permission)
            .collect();
        assert_eq!(allows, ["Public", "CurrentUser", "ReadIncident"]);
        let blocks: Vec<String> = caller_rows(&props, PROJECT, true)
            .into_iter()
            .map(|row| row.permission)
            .collect();
        assert_eq!(blocks, ["ReadAlert"]);
        // A project waiting on the session's SSO sign-in: its own rows alone.
        if let Some(tenant) = props.user_tenant_access_permission.get_mut(PROJECT) {
            tenant.is_sso_sign_in_awaited = true;
        }
        let allows: Vec<String> = caller_rows(&props, PROJECT, false)
            .into_iter()
            .map(|row| row.permission)
            .collect();
        assert_eq!(allows, ["ReadIncident"]);
    }
}
