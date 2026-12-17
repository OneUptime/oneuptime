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
//!   Giving a key a custom role is held to it for each permission the key would hold, and
//!   so is taking a key - resetting it, which answers its new value - for each permission it
//!   allows ([`first_api_key_permission_not_givable`], `assertCallerCanTakeKey`).
//! - The words each refusal says, as Node's `Types/Team/CustomRole` and
//!   `ApiKeyPermissionService` say them. `tests/fixtures/node_tenant_permissions.json` holds
//!   Node's permissions and some of its refusals, which a Jest guard
//!   (`RustTenantPermissionsGuard`) keeps to what the TypeScript answers.

use crate::metadata::find_table;
use crate::props::{DbError, InteractionProps, PermissionScope, UserPermission};
use crate::service::PgService;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// Every value of Node's `Permission` enum that no team, API key or custom role may be given
/// (`PermissionHelper.isAssignableToTenant` is false): OneUptime's own - Logged in User, User
/// and Public, which it gives every signed-in person, every key and everyone where they apply,
/// Customer Support, which is OneUptime staff's, and the markers with no row of their own - and
/// the retired permissions, which grant nothing. Sorted. `tests/fixtures/
/// node_tenant_permissions.json` holds Node's permissions and the ones a team or key may be
/// given, which a Jest guard keeps current.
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
        permission_title_for_sentence(text)
    ))
}

/// A permission's title for a sentence (`getPermissionTitleForSentence`): "Incident Member"
/// for `IncidentMember`, or the value as it was sent when it names no permission.
pub fn permission_title_for_sentence(permission: &str) -> &str {
    ou_schema_ir::permission_display_title(permission)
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

/// The first permission an API key allows that `props` could not give it at its labels, if
/// one (Node's `ApiKeyPermissionService.assertCallerCanTakeKey`): taking a key - resetting it,
/// which answers its new value - hands the taker everything the key may do, its own
/// permissions and its custom roles' copies alike. `allows` are the key's allow rows of
/// `project_id`, each a permission and its labels; a block only takes away, and asks nothing.
/// None for OneUptime's own writes and a master admin, and for a key resetting itself, which
/// holds all of its own.
pub fn first_api_key_permission_not_givable<'a>(
    props: &InteractionProps,
    project_id: &str,
    allows: &'a [(String, Vec<String>)],
) -> Option<&'a str> {
    allows
        .iter()
        .filter(|(permission, _)| !permission.is_empty())
        .find(|(permission, labels)| {
            !may_give_api_key_permission(props, project_id, permission, labels)
        })
        .map(|(permission, _)| permission.as_str())
}

/// Why someone may not reset an API key (Node's `getApiKeyTakeRefusedMessage`): the key's new
/// value would give them `permission`, which they could not give it themselves.
pub fn api_key_take_refused_message(api_key_name: &str, permission: &str) -> String {
    let key = if api_key_name.is_empty() {
        "this API key".to_string()
    } else {
        format!("the API key \"{api_key_name}\"")
    };
    format!(
        "You can't reset {key}: it has {}, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do, so ask someone who has all of its permissions, such as a Project Owner, to reset it.",
        permission_title_for_sentence(permission)
    )
}

/// Why a role may not be given by someone: one of its permissions is not theirs to give
/// (Node's `getCustomRoleGrantRefusedMessage`), said of the permissions a workflow runs with
/// when a workflow's step is refused.
pub fn custom_role_grant_refused_message(
    role_name: &str,
    permission: &str,
    is_workflow: bool,
) -> String {
    let permission = permission_title_for_sentence(permission);
    if is_workflow {
        return format!(
            "This workflow can't give {role_name}: it has {permission}, and the permissions this workflow runs with don't include that permission at the same or a broader scope."
        );
    }
    format!(
        "You can't give {role_name}: it has {permission}, and your own access doesn't include that permission at the same or a broader scope."
    )
}

/// Why an API key's copy of a role's permission is not changed or removed on its own: it is
/// the role's (Node's `getApiKeyRoleCopyChangeRefusedMessage`).
pub fn api_key_role_copy_change_refused_message(
    role_name: Option<&str>,
    permission: &str,
) -> String {
    let title = permission_title_for_sentence(permission);
    match role_name.filter(|name| !name.is_empty()) {
        Some(role) => format!(
            "{title} comes with the custom role {role}. Change the role, or take the role away from the API key."
        ),
        None => format!(
            "{title} comes with a custom role. Change the role, or take the role away from the API key."
        ),
    }
}

/// Why someone may not give a role to an API key: they may change what a key can do, but not
/// read the project's custom roles (Node's `CUSTOM_ROLE_NOT_READABLE_MESSAGE`).
pub const CUSTOM_ROLE_NOT_READABLE_MESSAGE: &str = "You can't give a custom role you can't see. Ask someone who can read the project's custom roles, such as a Project Admin.";

/// A second give of the same role to the same key (Node's `API_KEY_ALREADY_HAS_ROLE_MESSAGE`,
/// the `@UniqueColumnsTogether` of `ApiKeyCustomRole`).
pub const API_KEY_ALREADY_HAS_ROLE_MESSAGE: &str = "This API key already has this role.";

/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// One permission of a custom role (`CustomRolePermission`): what it gives, at which scope,
/// and its labels, lower-cased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolePermissionRow {
    /// The permission.
    pub permission: String,
    /// Its scope as stored: `All`, `Owned` or `Labels`; none is `All`.
    pub scope: Option<String>,
    /// Its labels.
    pub label_ids: Vec<String>,
}

/// The labels an API key's copy of a role's permission is written with (Node's
/// `getApiKeyCopyLabels`): none for the whole project, or the role's for the scope Labels -
/// or `None` when the permission is limited to what its holder owns, which gives a key, who
/// owns nothing, nothing.
pub fn api_key_copy_labels(row: &RolePermissionRow) -> Option<Vec<String>> {
    match row.scope.as_deref() {
        Some("Owned") => None,
        Some("Labels") => {
            let mut labels: Vec<String> = row.label_ids.iter().map(|id| label_key(id)).collect();
            labels.sort();
            labels.dedup();
            Some(labels)
        }
        _ => Some(Vec::new()),
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// A table the ceiling reads; failing closed, never skipping the check, were it not there.
fn table(name: &'static str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name)
        .ok_or_else(|| DbError::Database(format!("The {name} table is not in the schema.")))
}

/// A custom role of `project_id`, read as `props` may read it (Node's
/// `ApiKeyCustomRoleService.readRoleAsGiver`): its name, or the refusal of a giver who may
/// not read the project's custom roles ([`CUSTOM_ROLE_NOT_READABLE_MESSAGE`]), or of a role
/// that is not the project's ("Invalid Custom Role ID"). OneUptime and a master admin read it
/// as OneUptime.
pub async fn read_role_as_giver(
    service: &PgService,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let reader = if props.is_root || props.is_master_admin {
        InteractionProps::root()
    } else {
        props.pinned_to_tenant(project_id)
    };
    let found = service
        .find_by(
            table("CustomRole")?,
            object(json!({ "_id": role_id, "projectId": project_id })),
            Some(&object(json!({ "_id": true, "name": true }))),
            None,
            0,
            1,
            &reader,
            false,
        )
        .await
        .map_err(|err| match err {
            DbError::NotAuthorized(_) => {
                DbError::NotAuthorized(CUSTOM_ROLE_NOT_READABLE_MESSAGE.to_string())
            }
            other => other,
        })?;
    let role = found
        .rows
        .first()
        .ok_or_else(|| DbError::BadData("Invalid Custom Role ID".to_string()))?;
    Ok(role
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// Every permission of a custom role of `project_id` (Node's
/// `CustomRolePermissionService.findPermissionsOfRole`), read as OneUptime.
pub async fn role_permissions(
    service: &PgService,
    role_id: &str,
    project_id: &str,
) -> Result<Vec<RolePermissionRow>, DbError> {
    let mut rows = Vec::new();
    let mut skip = 0_u64;
    loop {
        let page = service
            .find_by(
                table("CustomRolePermission")?,
                object(json!({ "customRoleId": role_id, "projectId": project_id })),
                Some(&object(json!({
                    "_id": true, "permission": true, "scope": true, "labels": { "_id": true }
                }))),
                Some(&object(json!({ "_id": "ASC" }))),
                skip,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let read = page.len();
        rows.extend(page.iter().filter_map(|row| {
            let permission = row.get("permission").and_then(Value::as_str)?;
            Some(RolePermissionRow {
                permission: permission.to_string(),
                scope: row.get("scope").and_then(Value::as_str).map(str::to_string),
                label_ids: row
                    .get("labels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(crate::relation_id::read)
                    .map(|id| label_key(&id))
                    .collect(),
            })
        }));
        if read < LIMIT_MAX as usize {
            return Ok(rows);
        }
        skip += u64::from(LIMIT_MAX);
    }
}

/// Refuses `props` giving an API key of `project_id` the custom role `role_id` (Node's
/// `ApiKeyCustomRoleService.assertCanGiveRole`): the role is read as the giver may read it
/// ([`read_role_as_giver`]), and the giver could give the key each permission of the role it
/// would hold, at its labels ([`may_give_api_key_permission`]) - one limited to what its holder
/// owns gives a key nothing, and is not weighed. Nothing is refused to OneUptime or a master
/// admin, as on a key's own permissions.
pub async fn assert_can_give_role_to_api_key(
    service: &PgService,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let role_name = read_role_as_giver(service, role_id, project_id, props).await?;
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    for row in role_permissions(service, role_id, project_id).await? {
        let Some(labels) = api_key_copy_labels(&row) else {
            continue;
        };
        if !may_give_api_key_permission(props, project_id, &row.permission, &labels) {
            let name = if role_name.is_empty() {
                "this role"
            } else {
                role_name.as_str()
            };
            return Err(DbError::NotAuthorized(custom_role_grant_refused_message(
                name,
                &row.permission,
                false,
            )));
        }
    }
    Ok(())
}

/// The allow rows of an API key of `project_id` - its own and its custom roles' copies alike -
/// each a permission and its labels, read as OneUptime (what `assertCallerCanTakeKey` weighs).
pub async fn api_key_allow_rows(
    service: &PgService,
    api_key_id: &str,
    project_id: &str,
) -> Result<Vec<(String, Vec<String>)>, DbError> {
    let found = service
        .find_by(
            table("ApiKeyPermission")?,
            object(json!({
                "apiKeyId": api_key_id, "projectId": project_id, "isBlockPermission": false
            })),
            Some(&object(
                json!({ "permission": true, "labels": { "_id": true } }),
            )),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let permission = row.get("permission").and_then(Value::as_str)?;
            let labels = row
                .get("labels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(crate::relation_id::read)
                .map(|id| label_key(&id))
                .collect();
            Some((permission.to_string(), labels))
        })
        .collect())
}

/// Refuses `props` taking the API key `api_key_id` of `project_id`, named `api_key_name` -
/// resetting it, which answers them its new value - unless they could give it every
/// permission it allows (Node's `ApiKeyPermissionService.assertCallerCanTakeKey`), naming the
/// key and the first permission they lack.
pub async fn assert_caller_can_take_key(
    service: &PgService,
    api_key_id: &str,
    api_key_name: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let allows = api_key_allow_rows(service, api_key_id, project_id).await?;
    match first_api_key_permission_not_givable(props, project_id, &allows) {
        Some(permission) => Err(DbError::NotAuthorized(api_key_take_refused_message(
            api_key_name,
            permission,
        ))),
        None => Ok(()),
    }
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
        let mut props =
            InteractionProps::for_user("a1000000-0000-4000-8000-000000000001", Some(PROJECT));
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

    /// Node's permissions and refusals, as `RustTenantPermissionsGuard` keeps them.
    fn node_answers() -> Result<Value, serde_json::Error> {
        serde_json::from_str(include_str!(
            "../tests/fixtures/node_tenant_permissions.json"
        ))
    }

    fn text_list(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect()
    }

    #[test]
    fn what_a_team_or_key_may_be_given_and_the_refusals_are_nodes() -> Result<(), String> {
        let answers = node_answers().map_err(|err| err.to_string())?;
        let never = text_list(&answers["neverGivenToTeamsOrApiKeys"]);
        assert_eq!(NEVER_GIVEN_TO_TEAMS_OR_API_KEYS, never.as_slice());
        let permissions = text_list(&answers["permissions"]);
        assert!(
            permissions.len() > 1_800,
            "{} permissions",
            permissions.len()
        );
        for permission in &permissions {
            assert!(is_permission(permission), "{permission}");
            assert_eq!(
                is_assignable_to_tenant(permission),
                !never.contains(permission),
                "{permission}"
            );
        }
        for asked in answers["tenantPermissionProblems"]
            .as_array()
            .ok_or("no tenantPermissionProblems")?
        {
            let holder = match asked["holder"].as_str() {
                Some("Team") => PermissionHolder::Team,
                Some("ApiKey") => PermissionHolder::ApiKey,
                other => return Err(format!("holder {other:?}")),
            };
            assert_eq!(
                tenant_permission_problem(&asked["permission"], holder).as_deref(),
                asked["problem"].as_str(),
                "{asked}"
            );
        }
        for asked in answers["customRoleGrantRefused"]
            .as_array()
            .ok_or("no customRoleGrantRefused")?
        {
            assert_eq!(
                Some(custom_role_grant_refused_message(
                    asked["roleName"].as_str().unwrap_or_default(),
                    asked["permission"].as_str().unwrap_or_default(),
                    asked["isWorkflow"].as_bool() == Some(true),
                ))
                .as_deref(),
                asked["message"].as_str(),
                "{asked}"
            );
        }
        for asked in answers["apiKeyRoleCopyChangeRefused"]
            .as_array()
            .ok_or("no apiKeyRoleCopyChangeRefused")?
        {
            assert_eq!(
                Some(api_key_role_copy_change_refused_message(
                    asked["roleName"].as_str(),
                    asked["permission"].as_str().unwrap_or_default(),
                ))
                .as_deref(),
                asked["message"].as_str(),
                "{asked}"
            );
        }
        assert_eq!(
            answers["customRoleNotReadable"].as_str(),
            Some(CUSTOM_ROLE_NOT_READABLE_MESSAGE)
        );
        assert_eq!(
            answers["apiKeyAlreadyHasRole"].as_str(),
            Some(API_KEY_ALREADY_HAS_ROLE_MESSAGE)
        );
        Ok(())
    }

    #[test]
    fn a_key_is_taken_only_by_who_could_give_it_every_permission_it_allows() {
        let allows = vec![
            ("MonitorViewer".to_string(), labels(&[L1])),
            ("ReadProjectIncident".to_string(), Vec::new()),
        ];
        // Holds both, at the key's labels or wider: takes it.
        let holder = person_holding(vec![
            UserPermission::allow("MonitorViewer"),
            UserPermission::allow("ReadProjectIncident"),
        ]);
        assert_eq!(
            first_api_key_permission_not_givable(&holder, PROJECT, &allows),
            None
        );
        // Holds the monitors on another label only: the first it lacks is named.
        let narrower = person_holding(vec![
            scoped("MonitorViewer", PermissionScope::Labels, &[L2]),
            UserPermission::allow("ReadProjectIncident"),
        ]);
        assert_eq!(
            first_api_key_permission_not_givable(&narrower, PROJECT, &allows),
            Some("MonitorViewer")
        );
        // A Project Admin holds no Project Owner: a key that allows it is not theirs to take.
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        let owner_key = vec![("ProjectOwner".to_string(), Vec::new())];
        assert_eq!(
            first_api_key_permission_not_givable(&admin, PROJECT, &owner_key),
            Some("ProjectOwner")
        );
        // OneUptime and a master admin take any key; a key of nothing is anyone's.
        for oneuptime in [
            InteractionProps::root(),
            InteractionProps::master_admin(None::<String>),
        ] {
            assert_eq!(
                first_api_key_permission_not_givable(&oneuptime, PROJECT, &owner_key),
                None
            );
        }
        assert_eq!(
            first_api_key_permission_not_givable(&admin, PROJECT, &[]),
            None
        );
        assert_eq!(
            api_key_take_refused_message("Deploys", "ProjectOwner"),
            "You can't reset the API key \"Deploys\": it has Project Owner, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do, so ask someone who has all of its permissions, such as a Project Owner, to reset it."
        );
        assert!(api_key_take_refused_message("", "ProjectOwner")
            .starts_with("You can't reset this API key: it has Project Owner,"));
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
        for permission in [
            "ProjectOwner",
            "ProjectAdmin",
            "ReadProjectIncident",
            "MonitorViewer",
        ] {
            assert!(is_assignable_to_tenant(permission), "{permission}");
        }
    }

    #[test]
    fn a_permission_no_picker_offers_is_refused_in_nodes_words() {
        let key = PermissionHolder::ApiKey;
        assert_eq!(
            tenant_permission_problem(&json!("ReadProjectIncident"), key),
            None
        );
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
        assert!(may_give_api_key_permission(
            &owner,
            PROJECT,
            "ReadProjectIncident",
            &[]
        ));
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
            "ReadProjectIncident",
            &[]
        ));
    }

    #[test]
    fn a_project_admin_gives_only_what_they_hold_themselves() {
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(may_give_api_key_permission(
            &admin,
            PROJECT,
            "ProjectAdmin",
            &[]
        ));
        assert!(!may_give_api_key_permission(
            &admin,
            PROJECT,
            "ProjectOwner",
            &[]
        ));
        assert!(!may_give_api_key_permission(
            &admin,
            PROJECT,
            "ReadProjectIncident",
            &[]
        ));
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
        assert!(!may_give_api_key_permission(
            &viewer,
            PROJECT,
            "MonitorViewer",
            &[]
        ));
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
        assert!(!may_give_api_key_permission(
            &legacy,
            PROJECT,
            "MonitorViewer",
            &[]
        ));
    }

    #[test]
    fn a_grant_of_what_its_holder_owns_is_never_handed_on() {
        let owned = person_holding(vec![scoped("MonitorViewer", PermissionScope::Owned, &[])]);
        assert!(!may_give_api_key_permission(
            &owned,
            PROJECT,
            "MonitorViewer",
            &[]
        ));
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
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::block("ReadAlert"),
        ]);
        let allows: Vec<String> = caller_rows(&props, PROJECT, false)
            .into_iter()
            .map(|row| row.permission)
            .collect();
        assert_eq!(allows, ["Public", "CurrentUser", "ReadProjectIncident"]);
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
        assert_eq!(allows, ["ReadProjectIncident"]);
    }
}
