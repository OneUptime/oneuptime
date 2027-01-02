//! Who may hand a permission on, and what may be handed on at all.
//!
//! - Which permissions a team, an API key or a custom role may be given
//!   ([`tenant_permission_problem`], Node's `getTenantPermissionProblem`): only those the
//!   permission pickers offer. The rest are OneUptime's own.
//! - A caller's own rows in a project ([`caller_rows`], Node's
//!   `DatabaseCommonInteractionPropsUtil.getUserPermissions`), which every grant ceiling weighs.
//! - The ceiling of what an API key may be given ([`assert_can_grant_api_key_permission`], Node's
//!   `ApiKeyPermissionService.assertCallerCanGrantPermission`): only what the giver holds
//!   themselves, over every label they give it for, and nothing a block of theirs reaches.
//!   Giving a key a custom role is held to it for each permission the key would hold, and
//!   so is taking a key - resetting it, which answers its new value - for each permission it
//!   allows ([`assert_can_take_api_key`], `assertCallerCanTakeKey`).
//! - The ceiling of what a team may be given ([`may_give_team_permission`], Node's
//!   `TeamPermissionService.assertCanGrantPermission`): the giver holds the permission at the
//!   same or a broader scope, and no block of theirs reaches it - for a team's own rows, the
//!   rows a custom role gives every team with it, adding someone to a team
//!   ([`assert_can_grant_team_permissions`]) and taking someone out of one, which lifts its
//!   blocks from them ([`assert_can_lift_team_blocks`]).
//! - For both, a block reaches every permission it takes a part of ([`takes_from`]), not only
//!   the one it names: nobody hands a key or a second account of theirs what they are blocked
//!   from, by a role that has it too, or by a workflow that the role builds. The refusal names
//!   the block. Only a person who owns the project gives a team whatever they are blocked from,
//!   as they may take the block off. An API key takes none off itself, and is held to its own.
//! - The words each refusal says, as Node's `Types/Team/CustomRole` and
//!   `ApiKeyPermissionService` say them. `tests/fixtures/node_tenant_permissions.json` holds
//!   Node's permissions and some of its refusals, which a Jest guard
//!   (`RustTenantPermissionsGuard`) keeps to what the TypeScript answers.

use crate::access_lists::{takes_from, BUILDS_WORKFLOWS};
use crate::metadata::find_table;
use crate::props::{DbError, InteractionProps, PermissionScope, UserPermission};
use crate::service::PgService;
use ou_config::each_once;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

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

/// Assignable permissions that `ProjectAdmin` does NOT cover (`PermissionHelper
/// .isCoveredByProjectAdmin` is false): `ProjectOwner`, the Billing group, deleting/editing the
/// project, and editing/inviting team members (which update `TeamMember` rows that `ProjectAdmin`
/// cannot update). Sorted.
pub const NOT_COVERED_BY_PROJECT_ADMIN: &[&str] = &[
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "CreateBillingPaymentMethod",
    "DeleteBillingPaymentMethod",
    "DeleteProject",
    "EditBillingPaymentMethod",
    "EditInvoices",
    "EditProject",
    "EditProjectTeam",
    "InviteProjectTeamMembers",
    "ManageProjectBilling",
    "ProjectOwner",
    "ReadBillingPaymentMethod",
    "ReadInvoices",
];

/// Whether `permission` is assignable to a team or API key and is already covered everywhere in
/// the schema by `ProjectAdmin` (Node's `PermissionHelper.isCoveredByProjectAdmin`).
pub fn is_covered_by_project_admin(permission: &str) -> bool {
    is_assignable_to_tenant(permission)
        && NOT_COVERED_BY_PROJECT_ADMIN
            .binary_search(&permission)
            .is_err()
}

/// Whether `allows` holds `ProjectAdmin` for the whole project and `blocks` has no block row at
/// all (Node's `holdsProjectAdminWithNothingBlocked`). Any block narrows what the admin can do
/// and holds them back to exact-permission delegation.
pub fn holds_project_admin_with_no_blocks(
    allows: &[UserPermission],
    blocks: &[UserPermission],
) -> bool {
    blocks.is_empty()
        && allows
            .iter()
            .any(|row| row.permission == "ProjectAdmin" && is_unrestricted(row))
}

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

/// A label's id as it is stored, however it is written.
fn label_key(label: &str) -> String {
    Uuid::parse_str(label.trim()).map_or_else(
        |_| label.trim().to_ascii_lowercase(),
        |id| id.hyphenated().to_string(),
    )
}

/// Whether a permission is somebody's to hand on. Where it is not, what a refusal says besides
/// ([`naming_the_block`]): which block of theirs is in the way, or nothing where they do not hold
/// it.
pub type Weighed = Result<(), String>;

/// `refusal`, and after it which block is in the way, if one is ([`Weighed`]): somebody who holds
/// what they hand on finds nothing wrong with it in their own access.
pub fn naming_the_block(refusal: &str, block: &str) -> String {
    if block.is_empty() {
        return refusal.to_string();
    }
    format!("{}. {block}", refusal.trim_end_matches('.'))
}

/// What a Project Owner is told besides, who may take any block off themselves.
const OWNER_TAKES_IT_OFF: &str = "You are a Project Owner, so you can take that block off first.";

/// What a refusal says of a block: of which team it is, for a person's, and `what` it does.
fn said_of(block: &UserPermission, what: &str) -> String {
    let permission = permission_title_for_sentence(&block.permission);
    match block.team_name.as_deref().filter(|name| !name.is_empty()) {
        Some(team) => format!("The \"{team}\" team's block on {permission} {what}."),
        None => format!("A block on {permission} {what}."),
    }
}

/// How a block counts against a grant that it reaches: what it takes of it, as a refusal says
/// that, or `None`.
type Takes = fn(&UserPermission, &UserPermission) -> Option<String>;

/// What `block` takes of `grant`: all of the permission it names, a part of each that lets its
/// holder do the same ([`takes_from`]), and what somebody would get around the block with, by a
/// workflow that acts as Project Admin.
fn taken_by(block: &UserPermission, grant: &UserPermission) -> Option<String> {
    let given = permission_title_for_sentence(&grant.permission);
    let builds_any_workflow =
        grant.is_project_wide() && BUILDS_WORKFLOWS.contains(&grant.permission.as_str());
    let what = if block.permission == grant.permission {
        "takes it away from you".to_string()
    } else if takes_from(block, &grant.permission) {
        format!("takes part of {given} away from you")
    } else if builds_any_workflow && takes_from(block, "ProjectAdmin") {
        format!("keeps you from building or changing a workflow that acts as Project Admin, which {given} allows")
    } else {
        return None;
    };
    Some(said_of(block, &what))
}

/// [`taken_by`], of the permission that `block` names alone.
fn taken_by_name(block: &UserPermission, grant: &UserPermission) -> Option<String> {
    let is_the_same = block.permission == grant.permission;
    is_the_same.then(|| taken_by(block, grant)).flatten()
}

/// Whether `grant` is somebody's to hand on who has the rows `allows` and `blocks`: one of theirs
/// covers it (`is_held`), and no block that `reaches` it `takes` anything of it.
fn weigh(
    grant: &UserPermission,
    is_held: bool,
    (allows, blocks): (&[UserPermission], &[UserPermission]),
    reaches: impl Fn(&UserPermission) -> bool,
    takes: Takes,
) -> Weighed {
    let in_the_way = blocks
        .iter()
        .filter(|block| reaches(block))
        .find_map(|block| takes(block, grant));
    if is_held {
        return in_the_way.map_or(Ok(()), Err);
    }
    // Project Admin hands on all that it includes, but for somebody with a block.
    let is_an_admins = is_covered_by_project_admin(&grant.permission)
        && holds_project_admin_with_no_blocks(allows, &[]);
    let any = blocks.first().filter(|_| is_an_admins).map(|block| {
        in_the_way.unwrap_or_else(|| {
            said_of(block, "keeps you from handing on all that Project Admin includes: with a block, you can only hand on permissions that you were given by name")
        })
    });
    Err(any.unwrap_or_default())
}

/// Whether a caller with `allows` holds `permission` over the whole scope they would give an API
/// key, `requested_labels` (none: the whole project) - Node's
/// `ApiKeyPermissionService.isPermissionWithinCallerAuthority`. A grant limited to labels may
/// be handed on for those labels only, and one limited to what its holder owns not at all, as a
/// key owns nothing.
fn holds_what_a_key_would(
    allows: &[UserPermission],
    permission: &str,
    requested_labels: &[String],
) -> bool {
    let held: Vec<&UserPermission> = allows
        .iter()
        .filter(|row| row.permission == permission && row.scope != Some(PermissionScope::Owned))
        .collect();
    let allowed: HashSet<String> = held
        .iter()
        .flat_map(|row| row.label_ids.iter().map(|id| label_key(id)))
        .collect();
    held.iter().any(|row| is_unrestricted(row))
        || (!requested_labels.is_empty()
            && requested_labels.iter().all(|label| allowed.contains(label)))
}

/// Whether `block` reaches what an API key would hold for `requested_labels`: a grant over the
/// whole project includes every label, those the caller is blocked from too.
fn reaches_what_a_key_would_hold(
    block: &UserPermission,
    requested_labels: &HashSet<&String>,
) -> bool {
    requested_labels.is_empty()
        || is_unrestricted(block)
        || block.scope == Some(PermissionScope::Owned)
        || block
            .label_ids
            .iter()
            .any(|label| requested_labels.contains(&label_key(label)))
}

/// The refusal of an API key permission its giver does not hold
/// (`ApiKeyPermissionService.assertCallerCanGrantPermission`).
pub const API_KEY_GRANT_REFUSED_MESSAGE: &str =
    "You cannot grant an API key permission beyond your own authority";

/// Whether `props` may give an API key of `project_id` `permission` for `labels`, as
/// [`assert_can_grant_api_key_permission`] says, and the block that is in the way.
fn weigh_api_key_permission(
    props: &InteractionProps,
    project_id: &str,
    permission: &str,
    labels: &[String],
) -> Weighed {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let allows = caller_rows(props, project_id, false);
    let blocks = caller_rows(props, project_id, true);
    if is_covered_by_project_admin(permission)
        && holds_project_admin_with_no_blocks(&allows, &blocks)
    {
        return Ok(());
    }
    // A row of an API key has no scope.
    let grant = row_of(permission, None, labels);
    let is_held = holds_unblocked_project_owner(props, project_id)
        || holds_what_a_key_would(&allows, permission, &grant.label_ids);
    let requested_labels = grant.label_ids.iter().collect();
    let reaches = |block: &UserPermission| reaches_what_a_key_would_hold(block, &requested_labels);
    weigh(&grant, is_held, (&allows, &blocks), reaches, taken_by).map_err(|block| {
        if owns_in_person(props, project_id) {
            format!("{block} {OWNER_TAKES_IT_OFF}")
        } else {
            block
        }
    })
}

/// Refuses `props` giving an API key of `project_id` `permission` for `labels` (none: the whole
/// project) where it is not theirs to give - Node's
/// `ApiKeyPermissionService.assertCallerCanGrantPermission`. OneUptime's own writes and a master
/// admin may give anything. Whoever holds Project Owner over the whole project, unblocked, may give
/// anything that no block of theirs takes a part of. Whoever holds Project Admin over the whole
/// project with no block row at all may give any permission covered by
/// [`is_covered_by_project_admin`]. Anyone else holds the exact permission over every label they
/// give it for, and no block that takes a part of it reaches one.
pub fn assert_can_grant_api_key_permission(
    props: &InteractionProps,
    project_id: &str,
    permission: &str,
    labels: &[String],
) -> Result<(), DbError> {
    weigh_api_key_permission(props, project_id, permission, labels).map_err(|block| {
        DbError::NotAuthorized(naming_the_block(API_KEY_GRANT_REFUSED_MESSAGE, &block))
    })
}

/// Refuses `props` taking the API key `key_id` of `project_id`, called `key_name`, unless they
/// could give it every permission it allows at its labels (Node's
/// `ApiKeyPermissionService.assertCallerCanTakeKey`): taking a key - resetting it, which answers
/// its new value - hands the taker everything the key may do, its own permissions and its custom
/// roles' copies alike. `allows` are the key's allow rows of `project_id`, each a permission and
/// its labels; a block of the key only takes away, and asks nothing. OneUptime's own writes, a
/// master admin and the key itself, which does all of it already, are not held to it.
pub fn assert_can_take_api_key(
    props: &InteractionProps,
    project_id: &str,
    key_id: &str,
    key_name: &str,
    allows: &[(String, Vec<String>)],
) -> Result<(), DbError> {
    let own = props.api_key_id.as_deref();
    if own.is_some_and(|own| own.eq_ignore_ascii_case(key_id)) {
        return Ok(());
    }
    let named = allows
        .iter()
        .filter(|(permission, _)| !permission.is_empty());
    for (permission, labels) in named {
        weigh_api_key_permission(props, project_id, permission, labels).map_err(|block| {
            // An owner is not sent to ask one: only a block is in their way, which they take off.
            let refusal = if owns_in_person(props, project_id) {
                what_a_reset_would_give(key_name, permission)
            } else {
                api_key_take_refused_message(key_name, permission)
            };
            DbError::NotAuthorized(naming_the_block(&refusal, &block))
        })?;
    }
    Ok(())
}

/// Why someone may not reset an API key (Node's `getApiKeyTakeRefusedMessage`): the key's new
/// value would give them `permission`, which they could not give it themselves.
pub fn api_key_take_refused_message(api_key_name: &str, permission: &str) -> String {
    format!(
        "{}, so ask someone who has all of its permissions, such as a Project Owner, to reset it.",
        what_a_reset_would_give(api_key_name, permission)
    )
}

/// [`api_key_take_refused_message`], without whom to ask.
fn what_a_reset_would_give(api_key_name: &str, permission: &str) -> String {
    let key = if api_key_name.is_empty() {
        "this API key".to_string()
    } else {
        format!("the API key \"{api_key_name}\"")
    };
    format!(
        "You can't reset {key}: it has {}, and your own access doesn't include that permission at the same or a broader scope. Resetting a key hands you everything it can do",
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

/// Why a workflow may not give a team a custom role that contains an `Owned`-scoped permission
/// (`#14380`): workflows own nothing, so they do not inherit `"Only resources they own"`
/// permissions even when running as that custom role.
pub fn custom_role_owned_grant_refused_message_for_workflow(
    role_name: &str,
    permission: &str,
) -> String {
    let permission = permission_title_for_sentence(permission);
    format!(
        "This workflow can't give {role_name}: it has {permission} scoped to “Only resources they own”, and workflows don't inherit “Only resources they own” permissions (a workflow owns nothing). Run the workflow as Project Owner, or as a custom role that holds {permission} for all resources."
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

/// Whether a caller's row covers handing on a row of its permission at `scope` with `labels`
/// (Node's `TeamPermissionService.permissionCoversGrant`): a row neither its owners nor its
/// labels narrow covers every grant; one limited to labels covers a grant limited to some of
/// them; one limited to what its holder owns covers none, as ownership is not handed on.
pub fn covers_grant(
    caller: &UserPermission,
    scope: Option<PermissionScope>,
    labels: &[String],
) -> bool {
    if caller.scope != Some(PermissionScope::Owned) && !caller.is_limited_to_labels() {
        return true;
    }
    let target = UserPermission {
        label_ids: labels.iter().map(|id| label_key(id)).collect(),
        scope,
        ..UserPermission::allow(caller.permission.clone())
    };
    if !target.is_limited_to_labels() || caller.scope == Some(PermissionScope::Owned) {
        return false;
    }
    let held: HashSet<String> = caller.label_ids.iter().map(|id| label_key(id)).collect();
    target.label_ids.iter().all(|label| held.contains(label))
}

/// A row of the team someone is added to, held by the caller through that same team (Node's
/// `isRowOfJoinedTeam`): the very row the newcomer is handed - an allow of that team with the
/// same permission, scope and labels. An absent scope is Labels, the legacy default.
fn is_row_of_joined_team(
    caller: &UserPermission,
    joined_team: Option<&str>,
    scope: Option<PermissionScope>,
    labels: &[String],
) -> bool {
    let (Some(team), Some(caller_team)) = (joined_team, caller.team_id.as_deref()) else {
        return false;
    };
    if caller.is_block_permission || !caller_team.trim().eq_ignore_ascii_case(team.trim()) {
        return false;
    }
    if caller.scope.unwrap_or(PermissionScope::Labels) != scope.unwrap_or(PermissionScope::Labels) {
        return false;
    }
    let key = |ids: &[String]| {
        let mut ids: Vec<String> = ids.iter().map(|id| label_key(id)).collect();
        ids.sort();
        ids
    };
    key(&caller.label_ids) == key(labels)
}

/// Whether `props` holds Project Owner over the whole of `project_id` with no block of it
/// (Node's `holdsUnblockedProjectOwner`): the one grant that hands on any permission.
pub fn holds_unblocked_project_owner(props: &InteractionProps, project_id: &str) -> bool {
    caller_rows(props, project_id, false).iter().any(|row| {
        row.permission == "ProjectOwner" && covers_grant(row, Some(PermissionScope::All), &[])
    }) && !caller_rows(props, project_id, true)
        .iter()
        .any(|row| row.permission == "ProjectOwner")
}

/// Whether `props` is a person who holds Project Owner ([`holds_unblocked_project_owner`]), and
/// so may take any other block off themselves. An API key can't: it changes nothing of its own.
fn owns_in_person(props: &InteractionProps, project_id: &str) -> bool {
    props.api_key_id.is_none() && holds_unblocked_project_owner(props, project_id)
}

/// Whether `props` may hand on any permission at all in the project it acts in, so no grant
/// of theirs needs weighing row by row (Node's `canGrantEveryPermission`): OneUptime, a master
/// admin, a person holding Project Owner over the whole project, unblocked, or an API key that
/// holds it so and has no block at all.
pub fn can_grant_every_permission(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    props
        .normalized_tenant_id()
        .is_some_and(|project| can_grant_every_permission_in(props, &project))
}

/// [`can_grant_every_permission`] in `project_id`, named rather than read from the project
/// `props` acts in: for a reader that weighs one project's teams (the tool import's invite
/// teams).
pub fn can_grant_every_permission_in(props: &InteractionProps, project_id: &str) -> bool {
    props.is_root
        || props.is_master_admin
        || owns_in_person(props, project_id)
        || (holds_unblocked_project_owner(props, project_id)
            && caller_rows(props, project_id, true).is_empty())
}

/// Whether `props` may give a team of the project it acts in `permission` at `scope` with
/// `labels` (Node's `TeamPermissionService.assertCanGrantPermission`): they hold it at the same
/// or a broader scope, and no block that takes a part of it reaches the row. A person who holds
/// Project Owner, unblocked, hands on anything, as they may take any block off themselves, and an
/// API key that does so anything no block of its own takes a part of; Project Admin, held for the
/// whole project with no block row at all, hands on any permission covered by
/// [`is_covered_by_project_admin`]. `joined_team` is the team whose row it is when it is handed
/// on by adding someone to that team: the caller's own copy of the row, held through the same
/// team, covers it.
pub fn may_give_team_permission(
    props: &InteractionProps,
    permission: &str,
    scope: Option<PermissionScope>,
    labels: &[String],
    joined_team: Option<&str>,
) -> bool {
    weigh_team_permission(props, permission, scope, labels, joined_team).is_ok()
}

/// [`may_give_team_permission`], and the block that is in the way.
pub fn weigh_team_permission(
    props: &InteractionProps,
    permission: &str,
    scope: Option<PermissionScope>,
    labels: &[String],
    joined_team: Option<&str>,
) -> Weighed {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let project = props.normalized_tenant_id().ok_or_else(String::new)?;
    let grant = row_of(permission, scope, labels);
    weigh_team_row(props, &project, &grant, joined_team, taken_by)
}

/// Whether `props` holds `permission` at `scope` with `labels` as whoever gave it to something
/// that goes on acting with it, such as a workflow, has to hold it for that to go on:
/// [`may_give_team_permission`], but that a block counts for the permission it names alone. What
/// was given before a block counted for all that it takes does not stop for that.
pub fn still_holds_what_they_gave(
    props: &InteractionProps,
    permission: &str,
    scope: Option<PermissionScope>,
    labels: &[String],
) -> bool {
    let grant = row_of(permission, scope, labels);
    props
        .normalized_tenant_id()
        .is_some_and(|project| weigh_team_row(props, &project, &grant, None, taken_by_name).is_ok())
}

/// [`may_give_team_permission`] for a team of `project_id`, named rather than read from the
/// project `props` acts in: one ceiling for every reader that weighs a team's rows, the tool
/// import's invite teams among them.
pub fn may_give_team_permission_in(
    props: &InteractionProps,
    project_id: &str,
    permission: &str,
    scope: Option<PermissionScope>,
    labels: &[String],
    joined_team: Option<&str>,
) -> bool {
    let grant = row_of(permission, scope, labels);
    weigh_team_row(props, project_id, &grant, joined_team, taken_by).is_ok()
}

/// A row that gives `permission` at `scope` with `labels`.
fn row_of(permission: &str, scope: Option<PermissionScope>, labels: &[String]) -> UserPermission {
    UserPermission {
        label_ids: labels.iter().map(|id| label_key(id)).collect(),
        scope,
        ..UserPermission::allow(permission)
    }
}

/// Whether `props` may give a team of `project_id` the row `grant`
/// ([`may_give_team_permission`]), where a block counts as `takes` says.
fn weigh_team_row(
    props: &InteractionProps,
    project_id: &str,
    grant: &UserPermission,
    joined_team: Option<&str>,
    takes: Takes,
) -> Weighed {
    if can_grant_every_permission_in(props, project_id) {
        return Ok(());
    }
    let project = project_id.trim().to_ascii_lowercase();
    let allows = caller_rows(props, &project, false);
    let blocks = caller_rows(props, &project, true);
    if is_covered_by_project_admin(&grant.permission)
        && holds_project_admin_with_no_blocks(&allows, &blocks)
    {
        return Ok(());
    }
    let (scope, labels) = (grant.scope, grant.label_ids.as_slice());
    let is_held = holds_unblocked_project_owner(props, &project)
        || allows
            .iter()
            .filter(|held| held.permission == grant.permission)
            .any(|held| {
                covers_grant(held, scope, labels)
                    || is_row_of_joined_team(held, joined_team, scope, labels)
            });
    // The row reaches only the records its labels name, as the server reads it.
    let has_label_scope = grant.is_limited_to_labels();
    let named: HashSet<&String> = labels.iter().collect();
    let reaches = |block: &UserPermission| {
        // A grant over everything, or over what is owned, may reach what the caller is
        // blocked from; ownership is not handed on between holders either.
        !has_label_scope
            || matches!(
                block.scope,
                Some(PermissionScope::All | PermissionScope::Owned)
            )
            || block.label_ids.is_empty()
            || block
                .label_ids
                .iter()
                .any(|label| named.contains(&label_key(label)))
    };
    weigh(grant, is_held, (&allows, &blocks), reaches, takes)
}

/// Why a permission is not handed on (Node's `getPermissionGrantRefusedMessage`): said of a
/// person's access, or of the permissions a workflow runs with.
pub fn permission_grant_refused_message(permission: &str, is_workflow: bool) -> String {
    let permission = permission_title_for_sentence(permission);
    if is_workflow {
        return format!(
            "This workflow cannot grant {permission} because the permissions it runs with do not include that permission at an equal or broader scope."
        );
    }
    format!(
        "You cannot grant {permission} because your own access does not include that permission at an equal or broader scope."
    )
}

/// Why a workflow may not directly grant a team an `Owned`-scoped permission (`#14380`):
/// workflows own nothing, so they do not inherit `"Only resources they own"` permissions.
pub fn permission_owned_grant_refused_message_for_workflow(permission: &str) -> String {
    let permission = permission_title_for_sentence(permission);
    format!(
        "This workflow cannot grant {permission} scoped to “Only resources they own” because workflows don't inherit “Only resources they own” permissions (a workflow owns nothing). Run the workflow as Project Owner, or as a custom role that holds {permission} for all resources."
    )
}

/// Why a team's copy of a role's permission is not changed or removed on its own: it is the
/// role's (Node's `getRoleCopyChangeRefusedMessage`).
pub fn team_role_copy_change_refused_message(role_name: Option<&str>, permission: &str) -> String {
    let title = permission_title_for_sentence(permission);
    match role_name.filter(|name| !name.is_empty()) {
        Some(role) => format!(
            "{title} comes with the custom role {role}. Change the role, or take the role away from the team."
        ),
        None => format!(
            "{title} comes with a custom role. Change the role, or take the role away from the team."
        ),
    }
}

/// A second row of `permission` in a role (Node's `getCustomRoleDuplicatePermissionMessage`).
pub fn custom_role_duplicate_permission_message(role_name: &str, permission: &str) -> String {
    format!(
        "{role_name} already has {}.",
        permission_title_for_sentence(permission)
    )
}

/// A second give of the same role to the same team (Node's `TEAM_ALREADY_HAS_ROLE_MESSAGE`).
pub const TEAM_ALREADY_HAS_ROLE_MESSAGE: &str = "This team already has this role.";

/// A team whose permissions can't be changed is given no role (Node's
/// `TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE`).
pub const TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE: &str = "This team's permissions can't be changed, so it can't be given a custom role. Create a team of your own and give the role to it.";

/// The refusal of a team permission changed outside the request's project (Node's
/// `TeamPermissionService.assertProjectMatchesTenant`).
pub const TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE: &str =
    "Team permissions can only be managed inside the current project.";

/// Refuses `props` acting on `project_id` outside the project of the request, but for
/// OneUptime and a master admin (Node's `assertProjectMatchesTenant`), with `message`.
pub fn assert_project_is_tenant(
    project_id: &str,
    props: &InteractionProps,
    message: &str,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props
        .normalized_tenant_id()
        .is_some_and(|tenant| tenant.eq_ignore_ascii_case(project_id.trim()))
    {
        return Ok(());
    }
    Err(DbError::NotAuthorized(message.to_string()))
}

/// Refuses `props` giving a team `permission` at `scope` with `labels`, in Node's words.
pub fn assert_can_grant_team_permission(
    props: &InteractionProps,
    permission: &str,
    scope: Option<PermissionScope>,
    labels: &[String],
    joined_team: Option<&str>,
) -> Result<(), DbError> {
    let Err(block) = weigh_team_permission(props, permission, scope, labels, joined_team) else {
        return Ok(());
    };
    let is_workflow = props.user_type == crate::props::UserType::Workflow;
    let message = if is_workflow && scope == Some(PermissionScope::Owned) {
        permission_owned_grant_refused_message_for_workflow(permission)
    } else {
        permission_grant_refused_message(permission, is_workflow)
    };
    Err(DbError::NotAuthorized(naming_the_block(&message, &block)))
}

/// A scope as a row stores it: `All`, `Owned`, `Labels`, or none.
pub fn scope_of(value: Option<&Value>) -> Option<PermissionScope> {
    scope_named(value.and_then(Value::as_str))
}

/// A scope by its name: `All`, `Owned`, `Labels`, or none. A name that is no scope, such as an
/// empty text, is All, the column's default: that is what the members of a team with such a row
/// hold.
pub fn scope_named(name: Option<&str>) -> Option<PermissionScope> {
    name.map(|name| match name {
        "Owned" => PermissionScope::Owned,
        "Labels" => PermissionScope::Labels,
        _ => PermissionScope::All,
    })
}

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
/// or `None` when the permission gives a key nothing: one limited to what its holder owns, as a
/// key owns nothing, and one limited to labels that are all deleted.
pub fn api_key_copy_labels(row: &RolePermissionRow) -> Option<Vec<String>> {
    match row.scope.as_deref() {
        Some("Owned") => None,
        Some("Labels") => {
            let mut labels: Vec<String> = row.label_ids.iter().map(|id| label_key(id)).collect();
            labels.sort();
            labels.dedup();
            (!labels.is_empty()).then_some(labels)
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
/// would hold, at its labels ([`assert_can_grant_api_key_permission`]) - one limited to what its holder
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
        let weighed = weigh_api_key_permission(props, project_id, &row.permission, &labels);
        if let Err(block) = weighed {
            let name = if role_name.is_empty() {
                "this role"
            } else {
                role_name.as_str()
            };
            let refusal = custom_role_grant_refused_message(name, &row.permission, false);
            return Err(DbError::NotAuthorized(naming_the_block(&refusal, &block)));
        }
    }
    Ok(())
}

/// A permission row of a team (`TeamPermission`), as a grant ceiling weighs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRow {
    /// The team.
    pub team_id: String,
    /// Its name, for a refusal's words.
    pub team_name: Option<String>,
    /// The permission.
    pub permission: String,
    /// Its scope as stored.
    pub scope: Option<PermissionScope>,
    /// Its labels, lower-cased.
    pub label_ids: Vec<String>,
}

/// Every row of `team_ids` in `project_id` - or only their blocks - read as OneUptime, page
/// by page, so a row past one read's limit still counts (Node's `findRowsHandedOnWithTeams`).
pub async fn team_rows(
    service: &PgService,
    team_ids: &[String],
    project_id: &str,
    blocks_only: bool,
) -> Result<Vec<TeamRow>, DbError> {
    if team_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = object(json!({
        "teamId": { "_type": "Includes", "value": team_ids },
        "projectId": project_id,
    }));
    if blocks_only {
        query.insert("isBlockPermission".to_string(), Value::Bool(true));
    }
    let select = object(json!({
        "_id": true, "teamId": true, "permission": true, "scope": true,
        "labels": { "_id": true }, "team": { "name": true },
    }));
    let mut rows = Vec::new();
    let mut skip = 0_u64;
    loop {
        let page = service
            .find_by(
                table("TeamPermission")?,
                query.clone(),
                Some(&select),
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
            Some(TeamRow {
                team_id: row.get("teamId").and_then(crate::relation_id::read)?,
                team_name: row
                    .get("team")
                    .and_then(|team| team.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                permission: row.get("permission").and_then(Value::as_str)?.to_string(),
                scope: scope_of(row.get("scope")),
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

/// Refuses `props` adding someone to the team `team_id` of `project_id` unless they could
/// grant every allow and block row of it (Node's
/// `TeamPermissionService.assertCanGrantTeamPermissions`): joining a team hands a person every
/// row the team holds, so an inviter could otherwise join - or invite an accomplice to - a more
/// privileged team. A row the caller holds through the same team covers itself.
pub async fn assert_can_grant_team_permissions(
    service: &PgService,
    team_id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    assert_project_is_tenant(project_id, props, TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE)?;
    // A project owner may hand on every row: nothing to read.
    if can_grant_every_permission(props) {
        return Ok(());
    }
    let team = [team_id.to_string()];
    for row in team_rows(service, &team, project_id, false).await? {
        assert_can_grant_team_permission(
            props,
            &row.permission,
            row.scope,
            &row.label_ids,
            Some(team_id),
        )?;
    }
    Ok(())
}

/// Refuses `props` taking someone out of `team_ids` of `project_id` unless they could grant
/// every block row of those teams (Node's `TeamPermissionService.assertCanLiftTeamBlocks`): a
/// block on one team wins over an allow on another, so once a person is out of a team that
/// blocks a permission, what their other teams allow reaches what the block took away - lifting
/// it is granting it. `leaves` says the person goes of their own accord, for the words.
pub async fn assert_can_lift_team_blocks(
    service: &PgService,
    team_ids: &[String],
    project_id: &str,
    props: &InteractionProps,
    leaves: bool,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || team_ids.is_empty() {
        return Ok(());
    }
    assert_project_is_tenant(project_id, props, TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE)?;
    if can_grant_every_permission(props) {
        return Ok(());
    }
    for block in team_rows(service, team_ids, project_id, true).await? {
        let Err(in_the_way) = weigh_team_permission(
            props,
            &block.permission,
            block.scope,
            &block.label_ids,
            None,
        ) else {
            continue;
        };
        let team = block
            .team_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or_else(
                || "this team".to_string(),
                |name| format!("the {name} team"),
            );
        let permission = permission_title_for_sentence(&block.permission);
        return Err(DbError::NotAuthorized(if leaves {
            format!(
                "You cannot leave {team}: it blocks {permission} for its members, and lifting that block needs {permission} at an equal or broader scope in your own access. Ask a Project Owner to remove you from the team."
            )
        } else {
            let refusal = format!(
                "You cannot remove this member from {team}: it blocks {permission} for them, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block."
            );
            naming_the_block(&refusal, &in_the_way)
        }));
    }
    Ok(())
}

/// Refuses `props` deleting `team_ids` of `project_id` unless they could grant every block
/// permission row of those teams: deleting a team drops its memberships and cascades its block
/// rows, so without this guard deleting a blocking team would lift blocks the caller cannot lift
/// through `TeamMember` or `TeamPermission` deletion.
pub async fn assert_can_delete_teams_with_blocks(
    service: &PgService,
    team_ids: &[String],
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || team_ids.is_empty() {
        return Ok(());
    }
    if can_grant_every_permission_in(props, project_id) {
        return Ok(());
    }
    for block in team_rows(service, team_ids, project_id, true).await? {
        let lifted = row_of(&block.permission, block.scope, &block.label_ids);
        let Err(in_the_way) = weigh_team_row(props, project_id, &lifted, None, taken_by) else {
            continue;
        };
        let team = block
            .team_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map_or_else(
                || "this team".to_string(),
                |name| format!("the {name} team"),
            );
        let permission = permission_title_for_sentence(&block.permission);
        let refusal = format!(
            "You cannot delete {team}: it blocks {permission} for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block."
        );
        return Err(DbError::NotAuthorized(naming_the_block(
            &refusal,
            &in_the_way,
        )));
    }
    Ok(())
}

/// Refuses `props` giving a team of `project_id` the custom role `role_id` unless they could
/// give the team each permission of the role directly, at its scope and labels (Node's
/// `TeamCustomRoleService.assertCanGiveRole`), naming the role and the first permission they
/// lack. Nothing is refused to whoever may hand on every permission.
pub async fn assert_can_give_role_to_team(
    service: &PgService,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if can_grant_every_permission(props) {
        return Ok(());
    }
    let found = service
        .find_by(
            table("CustomRole")?,
            object(json!({ "_id": role_id, "projectId": project_id })),
            Some(&object(json!({ "_id": true, "name": true }))),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let role = found
        .rows
        .first()
        .ok_or_else(|| DbError::BadData("Invalid Custom Role ID".to_string()))?;
    let role_name = role
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("this role")
        .to_string();
    for row in role_permissions(service, role_id, project_id).await? {
        let scope = scope_named(row.scope.as_deref());
        let weighed = weigh_team_permission(props, &row.permission, scope, &row.label_ids, None);
        if let Err(block) = weighed {
            let is_workflow = props.user_type == crate::props::UserType::Workflow;
            let message = if is_workflow && scope == Some(PermissionScope::Owned) {
                custom_role_owned_grant_refused_message_for_workflow(&role_name, &row.permission)
            } else {
                custom_role_grant_refused_message(&role_name, &row.permission, is_workflow)
            };
            return Err(DbError::NotAuthorized(naming_the_block(&message, &block)));
        }
    }
    Ok(())
}

/// Never part of a custom role (Node's `PERMISSIONS_NEVER_IN_A_CUSTOM_ROLE`).
pub const PERMISSIONS_NEVER_IN_A_CUSTOM_ROLE: &[&str] = &["ProjectOwner"];

/// Node's `PROJECT_OWNER_NOT_IN_A_CUSTOM_ROLE_MESSAGE`.
pub const PROJECT_OWNER_NOT_IN_A_CUSTOM_ROLE_MESSAGE: &str = "Project Owner can't be part of a custom role. Add people to the Owners team to make them Project Owners.";

/// Node's `LABELS_NEED_THE_LABELS_SCOPE_MESSAGE`.
pub const LABELS_NEED_THE_LABELS_SCOPE_MESSAGE: &str = "Labels limit a permission only with the scope Labels. Pick the scope Labels, or leave the labels out.";

/// Node's `LABELS_SCOPE_NEEDS_A_LABEL_MESSAGE`.
pub const LABELS_SCOPE_NEEDS_A_LABEL_MESSAGE: &str =
    "Pick at least one label for the scope Labels, or pick All.";

/// Node's `UNKNOWN_SCOPE_MESSAGE`.
pub const UNKNOWN_SCOPE_MESSAGE: &str = "The scope of a permission is All, Owned or Labels.";

/// Why a permission may not be part of a role as it is written, in the words the server
/// refuses it with - or `None` when it may (Node's `getCustomRolePermissionProblem`): what a
/// team may be given but Project Owner; a scope of All, Owned or Labels, and only All for a
/// permission that reaches the whole project; labels only with, and at least one for, Labels.
pub fn custom_role_permission_problem(
    permission: &Value,
    scope: &Value,
    label_count: usize,
) -> Option<String> {
    let Some(permission) = permission.as_str().filter(|text| !text.trim().is_empty()) else {
        return Some("Pick a permission.".to_string());
    };
    if PERMISSIONS_NEVER_IN_A_CUSTOM_ROLE.contains(&permission) {
        return Some(PROJECT_OWNER_NOT_IN_A_CUSTOM_ROLE_MESSAGE.to_string());
    }
    if !is_assignable_to_tenant(permission) {
        return Some(format!(
            "{} can't be given to a team, so it can't be part of a custom role.",
            permission_title_for_sentence(permission)
        ));
    }
    // None, as JavaScript reads "none", is All.
    let scope = match scope {
        Value::Null | Value::Bool(false) => "All",
        Value::Number(number) if number.as_f64() == Some(0.0) => "All",
        Value::String(text) if text.is_empty() => "All",
        Value::String(text) => text.as_str(),
        _ => return Some(UNKNOWN_SCOPE_MESSAGE.to_string()),
    };
    if !matches!(scope, "All" | "Owned" | "Labels") {
        return Some(UNKNOWN_SCOPE_MESSAGE.to_string());
    }
    if scope != "All" && crate::metadata::is_scope_exempt_permission(permission) {
        return Some(format!(
            "{} reaches the whole project and can't be limited. Pick the scope All.",
            permission_title_for_sentence(permission)
        ));
    }
    if scope != "Labels" && label_count > 0 {
        return Some(LABELS_NEED_THE_LABELS_SCOPE_MESSAGE.to_string());
    }
    if scope == "Labels" && label_count == 0 {
        return Some(LABELS_SCOPE_NEEDS_A_LABEL_MESSAGE.to_string());
    }
    None
}

/// Which of `team_ids` of `project_id` `props` could not add someone to (Node's
/// `TeamPermissionService.findTeamsCallerCannotGrant`): the ceiling of
/// [`assert_can_grant_team_permissions`] over every row of those teams, for several teams at
/// once and without stopping at the first refusal, so a save that hands several teams on can
/// name every team it refuses. Nothing is refused to OneUptime or a master admin.
pub async fn teams_caller_cannot_grant(
    service: &PgService,
    team_ids: &[String],
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(Vec::new());
    }
    assert_project_is_tenant(project_id, props, TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE)?;
    if team_ids.is_empty() || can_grant_every_permission(props) {
        return Ok(Vec::new());
    }
    let mut refused: Vec<String> = Vec::new();
    for row in team_rows(service, team_ids, project_id, false).await? {
        if refused
            .iter()
            .any(|team| team.eq_ignore_ascii_case(&row.team_id))
        {
            continue;
        }
        if !may_give_team_permission(props, &row.permission, row.scope, &row.label_ids, None) {
            refused.push(row.team_id.to_ascii_lowercase());
        }
    }
    Ok(team_ids
        .iter()
        .filter(|team| refused.iter().any(|known| known.eq_ignore_ascii_case(team)))
        .cloned()
        .collect())
}

/// What hands the people arriving through it to teams: a project's SAML or OIDC provider, or a
/// SCIM connection (Node's `SsoProviderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoProviderKind {
    /// A project's SAML provider (`ProjectSSO`).
    Saml,
    /// A project's OIDC provider (`ProjectOIDC`).
    Oidc,
    /// A project's SCIM connection (`ProjectSCIM`).
    Scim,
}

impl SsoProviderKind {
    /// How a refusal names the provider (Node's `PROVIDER_NAMES`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Saml => "SSO provider",
            Self::Oidc => "OIDC provider",
            Self::Scim => "SCIM connection",
        }
    }
}

/// A refusal names this many teams, then says how many more there are.
pub const MAX_REFUSED_TEAM_NAMES: usize = 5;

/// Node's `TEAMS_NOT_IN_PROJECT_MESSAGE`.
pub const TEAMS_NOT_IN_PROJECT_MESSAGE: &str =
    "One or more of the teams you picked are not in this project.";

/// Node's `TEAMS_NOT_REFERENCES_MESSAGE`.
pub const TEAMS_NOT_REFERENCES_MESSAGE: &str = "Teams must be given by their IDs.";

/// Node's `TEAMS_WITHOUT_PROJECT_MESSAGE`.
pub const TEAMS_WITHOUT_PROJECT_MESSAGE: &str =
    "Teams can only be picked for a provider that belongs to a project.";

/// Node's `SCIM_SAVE_REFUSAL_MESSAGE`.
pub const SCIM_SAVE_REFUSAL_MESSAGE: &str = "You can't save this SCIM connection, because your identity provider can add people to any team in this project through SCIM, including Owners. Ask a Project Owner to save it.";

/// "Owners", "Owners and Members", "Owners, Members and Admin", capped (Node's
/// `joinTeamNames`).
pub fn join_team_names(names: &[String]) -> String {
    let listed: Vec<&str> = names
        .iter()
        .take(MAX_REFUSED_TEAM_NAMES)
        .map(String::as_str)
        .collect();
    let more = names.len().saturating_sub(listed.len());
    if more > 0 {
        return format!("{} and {more} more", listed.join(", "));
    }
    match listed.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// What the person saving a SAML or OIDC provider is told when its teams are beyond their
/// access (Node's `getProviderTeamsRefusalMessage`).
pub fn provider_teams_refusal_message(kind: SsoProviderKind, team_names: &[String]) -> String {
    let names = join_team_names(team_names);
    let gives = if team_names.len() == 1 {
        format!("{names} gives")
    } else {
        "those teams give".to_string()
    };
    format!(
        "You can't save this {} while it adds people to {names}, because {gives} more access than you have. Choose teams you could invite someone to, or ask a Project Owner to save it.",
        kind.name()
    )
}

/// Node's `getProviderOutsideProjectMessage`.
pub fn provider_outside_project_message(kind: SsoProviderKind) -> String {
    format!(
        "This {} can only be saved inside its own project.",
        kind.name()
    )
}

/// The team ids a provider's `teams` names (Node's `SsoProviderTeamGrant.getTeamIds`): none
/// for none; an element that names no team id is refused rather than skipped.
pub fn provider_team_ids(teams: &Value) -> Result<Vec<String>, DbError> {
    let items: Vec<&Value> = match teams {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let ids = items.into_iter().map(|item| {
        crate::relation_id::read(item)
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            .ok_or_else(|| DbError::BadData(TEAMS_NOT_REFERENCES_MESSAGE.to_string()))
    });
    Ok(each_once(ids.collect::<Result<Vec<String>, DbError>>()?))
}

/// The teams `team_ids` name, oldest first, each an id and a name, refused unless every one of
/// them is a team of `project_id` (Node's `findProjectTeams`). Asked of every caller.
async fn provider_project_teams(
    service: &PgService,
    project_id: Option<&str>,
    team_ids: &[String],
) -> Result<Vec<(String, String)>, DbError> {
    if team_ids.is_empty() {
        return Ok(Vec::new());
    }
    let project_id =
        project_id.ok_or_else(|| DbError::BadData(TEAMS_WITHOUT_PROJECT_MESSAGE.to_string()))?;
    let found = service
        .find_by(
            table("Team")?,
            object(json!({
                "_id": { "_type": "Includes", "value": team_ids },
                "projectId": project_id,
            })),
            Some(&object(
                json!({ "_id": true, "name": true, "createdAt": true }),
            )),
            Some(&object(json!({ "createdAt": "ASC" }))),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if found.rows.len() != team_ids.len() {
        return Err(DbError::BadData(TEAMS_NOT_IN_PROJECT_MESSAGE.to_string()));
    }
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(crate::relation_id::read)?;
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .map_or_else(|| id.clone(), str::to_string);
            Some((id, name))
        })
        .collect())
}

/// Refuses a save of a provider of `kind` in `project_id` unless `props` could add someone to
/// every team it reaches with `teams` - its teams after the save - and unless those teams are
/// the project's own (Node's `SsoProviderTeamGrant.assertCanSaveTeams`): someone signing in
/// with the provider, or provisioned by the connection, joins them. A SCIM connection reaches
/// every team, so only someone who may hand on every permission saves one.
pub async fn assert_can_save_provider_teams(
    service: &PgService,
    kind: SsoProviderKind,
    project_id: Option<&str>,
    teams: &Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let team_ids = provider_team_ids(teams)?;
    if props.is_root || props.is_master_admin {
        provider_project_teams(service, project_id, &team_ids).await?;
        return Ok(());
    }
    let tenant = props.normalized_tenant_id();
    let (Some(project), Some(tenant)) = (project_id, tenant.as_deref()) else {
        return Err(DbError::NotAuthorized(provider_outside_project_message(
            kind,
        )));
    };
    if !project.trim().eq_ignore_ascii_case(tenant) {
        return Err(DbError::NotAuthorized(provider_outside_project_message(
            kind,
        )));
    }
    let can_grant_every_team = can_grant_every_permission(props);
    if kind == SsoProviderKind::Scim && !can_grant_every_team {
        return Err(DbError::NotAuthorized(
            SCIM_SAVE_REFUSAL_MESSAGE.to_string(),
        ));
    }
    let teams = provider_project_teams(service, Some(project), &team_ids).await?;
    if can_grant_every_team {
        return Ok(());
    }
    let ids: Vec<String> = teams.iter().map(|(id, _)| id.clone()).collect();
    let refused = teams_caller_cannot_grant(service, &ids, tenant, props).await?;
    if refused.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = teams
        .iter()
        .filter(|(id, _)| refused.iter().any(|team| team.eq_ignore_ascii_case(id)))
        .map(|(_, name)| name.clone())
        .collect();
    Err(DbError::NotAuthorized(provider_teams_refusal_message(
        kind, &names,
    )))
}

/// A column's value as text, to tell whether an update changes it (Node's `asText`): nothing
/// as empty; line endings and the space around the text do not count; `None` for a value whose
/// text does not say what it holds, which never compares equal.
fn as_text(value: Option<&Value>) -> Option<String> {
    let text = match value {
        None | Some(Value::Null) => return Some(String::new()),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(_) | Value::Object(_)) => return None,
    };
    Some(
        text.replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .to_string(),
    )
}

/// The ids a relation's value names.
fn relation_ids(value: Option<&Value>) -> Option<BTreeSet<String>> {
    let items: Vec<&Value> = match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    };
    let ids = items.into_iter().map(crate::relation_id::read);
    ids.map(|id| Some(id?.to_ascii_lowercase())).collect()
}

/// Whether an update only switches a provider off (Node's `isOnlySwitchingOff`): it writes
/// `isEnabled` false, and every other column it writes already holds what it writes - anything
/// that cannot be compared counts as a change. `relations` are the columns that are relations,
/// compared by the ids they name; `row` is the provider as stored, with every written column.
pub fn is_only_switching_off(
    row: &crate::service::PgRow,
    update: &Map<String, Value>,
    relations: &[&str],
) -> bool {
    if update.get("isEnabled") != Some(&Value::Bool(false)) {
        return false;
    }
    update
        .iter()
        .filter(|(column, _)| column.as_str() != "isEnabled")
        .all(|(column, written)| {
            if !row.contains_key(column) {
                return false;
            }
            if relations.contains(&column.as_str()) {
                return relation_ids(row.get(column)).is_some_and(|stored| {
                    relation_ids(Some(written)).is_some_and(|written| written == stored)
                });
            }
            match (as_text(row.get(column)), as_text(Some(written))) {
                (Some(stored), Some(written)) => stored == written,
                _ => false,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::UserTenantAccessPermission;
    use serde_json::json;

    const PROJECT: &str = "b1000000-0000-4000-8000-000000000001";
    const L1: &str = "c1000000-0000-4000-8000-000000000001";
    const L2: &str = "c1000000-0000-4000-8000-000000000002";
    const KEY: &str = "d1000000-0000-4000-8000-000000000001";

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
        let not_scoped = text_list(&answers["scopeNotApplicable"]);
        for permission in &permissions {
            assert_eq!(
                crate::metadata::is_scope_exempt_permission(permission),
                not_scoped.contains(permission),
                "{permission}"
            );
        }
        for asked in answers["customRolePermissionProblems"]
            .as_array()
            .ok_or("no customRolePermissionProblems")?
        {
            let labels = asked["labelCount"].as_u64().unwrap_or_default();
            assert_eq!(
                custom_role_permission_problem(
                    &asked["permission"],
                    &asked["scope"],
                    usize::try_from(labels).unwrap_or_default()
                )
                .as_deref(),
                asked["problem"].as_str(),
                "{asked}"
            );
        }
        for asked in answers["permissionGrantRefused"]
            .as_array()
            .ok_or("no permissionGrantRefused")?
        {
            assert_eq!(
                Some(permission_grant_refused_message(
                    asked["permission"].as_str().unwrap_or_default(),
                    asked["isWorkflow"].as_bool() == Some(true),
                ))
                .as_deref(),
                asked["message"].as_str(),
                "{asked}"
            );
        }
        for asked in answers["teamRoleCopyChangeRefused"]
            .as_array()
            .ok_or("no teamRoleCopyChangeRefused")?
        {
            assert_eq!(
                Some(team_role_copy_change_refused_message(
                    asked["roleName"].as_str(),
                    asked["permission"].as_str().unwrap_or_default(),
                ))
                .as_deref(),
                asked["message"].as_str(),
                "{asked}"
            );
        }
        for asked in answers["customRoleDuplicatePermission"]
            .as_array()
            .ok_or("no customRoleDuplicatePermission")?
        {
            assert_eq!(
                Some(custom_role_duplicate_permission_message(
                    asked["roleName"].as_str().unwrap_or_default(),
                    asked["permission"].as_str().unwrap_or_default(),
                ))
                .as_deref(),
                asked["message"].as_str(),
                "{asked}"
            );
        }
        assert_eq!(
            answers["teamAlreadyHasRole"].as_str(),
            Some(TEAM_ALREADY_HAS_ROLE_MESSAGE)
        );
        assert_eq!(
            answers["teamNotEditableForRoles"].as_str(),
            Some(TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE)
        );
        Ok(())
    }

    /// A member of `team` in `PROJECT` holding `rows` through it.
    fn member_of(team: &str, rows: Vec<UserPermission>) -> InteractionProps {
        person_holding(
            rows.into_iter()
                .map(|row| UserPermission {
                    team_id: Some(team.to_string()),
                    ..row
                })
                .collect(),
        )
    }

    #[test]
    fn a_team_is_given_only_what_its_giver_holds_at_the_same_or_a_broader_scope() {
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        // Project Admin is no grant of Project Owner, nor of what it does not name.
        assert!(!may_give_team_permission(
            &admin,
            "ProjectOwner",
            None,
            &[],
            None
        ));
        assert!(!may_give_team_permission(
            &admin,
            "DeleteProject",
            None,
            &[],
            None
        ));
        assert!(may_give_team_permission(
            &admin,
            "ProjectAdmin",
            Some(PermissionScope::All),
            &[],
            None
        ));
        assert!(!can_grant_every_permission(&admin));
        let owner = person_holding(vec![UserPermission::allow("ProjectOwner")]);
        assert!(can_grant_every_permission(&owner));
        assert!(may_give_team_permission(
            &owner,
            "DeleteProject",
            None,
            &[],
            None
        ));
        // A label-scoped grant covers a grant of fewer of its labels, scoped to them.
        let viewer = person_holding(vec![scoped(
            "MonitorViewer",
            PermissionScope::Labels,
            &[L1],
        )]);
        let on = |labels: &[&str]| labels.iter().map(|l| (*l).to_string()).collect::<Vec<_>>();
        assert!(may_give_team_permission(
            &viewer,
            "MonitorViewer",
            Some(PermissionScope::Labels),
            &on(&[L1]),
            None
        ));
        assert!(!may_give_team_permission(
            &viewer,
            "MonitorViewer",
            Some(PermissionScope::Labels),
            &on(&[L1, L2]),
            None
        ));
        assert!(!may_give_team_permission(
            &viewer,
            "MonitorViewer",
            Some(PermissionScope::All),
            &[],
            None
        ));
        assert!(!may_give_team_permission(
            &viewer,
            "MonitorViewer",
            Some(PermissionScope::Owned),
            &[],
            None
        ));
        // Owned covers nothing handed on, but the same row of the team being joined.
        let owned = member_of(
            L2,
            vec![scoped("MonitorViewer", PermissionScope::Owned, &[])],
        );
        assert!(!may_give_team_permission(
            &owned,
            "MonitorViewer",
            Some(PermissionScope::Owned),
            &[],
            None
        ));
        assert!(may_give_team_permission(
            &owned,
            "MonitorViewer",
            Some(PermissionScope::Owned),
            &[],
            Some(L2)
        ));
        assert!(!may_give_team_permission(
            &owned,
            "MonitorViewer",
            Some(PermissionScope::Owned),
            &[],
            Some(L1)
        ));
        // A block reaches a grant over the whole project, and a labelled grant of its labels.
        let blocked = person_holding(vec![
            UserPermission::allow("MonitorViewer"),
            UserPermission::block("MonitorViewer").with_labels([L2]),
        ]);
        assert!(!may_give_team_permission(
            &blocked,
            "MonitorViewer",
            Some(PermissionScope::All),
            &[],
            None
        ));
        assert!(!may_give_team_permission(
            &blocked,
            "MonitorViewer",
            Some(PermissionScope::Labels),
            &on(&[L2]),
            None
        ));
        assert!(may_give_team_permission(
            &blocked,
            "MonitorViewer",
            Some(PermissionScope::Labels),
            &on(&[L1]),
            None
        ));
        // OneUptime and a master admin hand on anything.
        assert!(may_give_team_permission(
            &InteractionProps::root(),
            "ProjectOwner",
            None,
            &[],
            None
        ));
        assert!(can_grant_every_permission(&InteractionProps::master_admin(
            None::<String>
        )));
        assert_eq!(
            assert_can_grant_team_permission(&admin, "ProjectOwner", None, &[], None),
            Err(DbError::NotAuthorized(
                "You cannot grant Project Owner because your own access does not include that permission at an equal or broader scope.".to_string()
            ))
        );
        // A workflow refused an Owned-scoped permission gets the clear "Only resources they own" explanation (#14380).
        let mut workflow = person_holding(vec![]);
        workflow.user_type = crate::props::UserType::Workflow;
        assert_eq!(
            assert_can_grant_team_permission(
                &workflow,
                "IncidentMember",
                Some(PermissionScope::Owned),
                &[],
                None,
            ),
            Err(DbError::NotAuthorized(
                permission_owned_grant_refused_message_for_workflow("IncidentMember")
            ))
        );
        assert!(
            custom_role_owned_grant_refused_message_for_workflow("Role A", "IncidentMember")
                .contains("Only resources they own")
        );
        // Non-Owned refusal for a workflow keeps the existing wording.
        assert_eq!(
            assert_can_grant_team_permission(
                &workflow,
                "IncidentMember",
                Some(PermissionScope::All),
                &[],
                None,
            ),
            Err(DbError::NotAuthorized(permission_grant_refused_message(
                "IncidentMember",
                true
            )))
        );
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
        let take = |props: &InteractionProps, allows: &[(String, Vec<String>)]| {
            assert_can_take_api_key(props, PROJECT, KEY, "Deploys", allows)
        };
        let refused = |permission: &str| {
            let refusal = api_key_take_refused_message("Deploys", permission);
            Err(DbError::NotAuthorized(refusal))
        };
        assert_eq!(take(&holder, &allows), Ok(()));
        // Holds the monitors on another label only: the first it lacks is named.
        let narrower = person_holding(vec![
            scoped("MonitorViewer", PermissionScope::Labels, &[L2]),
            UserPermission::allow("ReadProjectIncident"),
        ]);
        assert_eq!(take(&narrower, &allows), refused("MonitorViewer"));
        // A Project Admin holds no Project Owner: a key that allows it is not theirs to take.
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        let owner_key = vec![("ProjectOwner".to_string(), Vec::new())];
        assert_eq!(take(&admin, &owner_key), refused("ProjectOwner"));
        // OneUptime, a master admin and the key itself take any key; a key of nothing is anyone's.
        let itself = InteractionProps {
            api_key_id: Some(KEY.to_string()),
            ..admin.clone()
        };
        for exempt in [
            InteractionProps::root(),
            InteractionProps::master_admin(None::<String>),
            itself,
        ] {
            assert_eq!(take(&exempt, &owner_key), Ok(()));
        }
        assert_eq!(take(&admin, &[]), Ok(()));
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

    fn may_give_api_key_permission(
        props: &InteractionProps,
        project_id: &str,
        permission: &str,
        labels: &[String],
    ) -> bool {
        assert_can_grant_api_key_permission(props, project_id, permission, labels).is_ok()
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
    fn a_project_admin_hands_on_what_project_admin_covers_when_unblocked() {
        let admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        for covered in [
            "ProjectAdmin",
            "ProjectMember",
            "Viewer",
            "ReadProjectIncident",
            "IncidentMember",
            "MonitorViewer",
        ] {
            assert!(
                may_give_api_key_permission(&admin, PROJECT, covered, &[]),
                "API key grant should allow {covered}"
            );
            assert!(
                may_give_team_permission(&admin, covered, Some(PermissionScope::All), &[], None),
                "team grant should allow {covered}"
            );
            assert!(
                may_give_team_permission(&admin, covered, Some(PermissionScope::Owned), &[], None),
                "owned team grant should allow {covered}"
            );
        }
        // Owner-only, billing, and team-membership-editing permissions are still refused.
        for excluded in NOT_COVERED_BY_PROJECT_ADMIN {
            assert!(
                !may_give_api_key_permission(&admin, PROJECT, excluded, &[]),
                "API key grant must refuse {excluded}"
            );
            assert!(
                !may_give_team_permission(&admin, excluded, Some(PermissionScope::All), &[], None),
                "team grant must refuse {excluded}"
            );
        }
        // Any block row holds a Project Admin back to exact-permission delegation, and nobody
        // hands on what a block takes a part of from them.
        let blocked_admin = person_holding(vec![
            UserPermission::allow("ProjectAdmin"),
            UserPermission::block("ReadProjectIncident"),
        ]);
        assert!(!may_give_api_key_permission(
            &blocked_admin,
            PROJECT,
            "ProjectAdmin",
            &[]
        ));
        assert!(!may_give_api_key_permission(
            &blocked_admin,
            PROJECT,
            "ProjectMember",
            &[]
        ));
        assert!(!may_give_team_permission(
            &blocked_admin,
            "ProjectMember",
            Some(PermissionScope::All),
            &[],
            None
        ));
        // A label-scoped Project Admin cannot delegate arbitrary covered permissions either.
        let labelled_admin =
            person_holding(vec![scoped("ProjectAdmin", PermissionScope::Labels, &[L1])]);
        assert!(!may_give_team_permission(
            &labelled_admin,
            "ProjectMember",
            Some(PermissionScope::All),
            &[],
            None
        ));
        // Held in another project only is not held here.
        assert!(!may_give_api_key_permission(
            &admin,
            "b1000000-0000-4000-8000-000000000002",
            "ProjectAdmin",
            &[]
        ));
        assert!(!may_give_api_key_permission(
            &admin,
            "b1000000-0000-4000-8000-000000000002",
            "ProjectMember",
            &[]
        ));
    }

    /// Guard: `NOT_COVERED_BY_PROJECT_ADMIN` is sorted, and every permission
    /// `is_covered_by_project_admin` returns `true` for is accompanied by `ProjectAdmin` in every
    /// table, column, and relation access-control list in the schema SSoT.
    #[test]
    fn every_permission_covered_by_project_admin_is_accompanied_by_project_admin_in_schema() {
        let mut sorted = NOT_COVERED_BY_PROJECT_ADMIN.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, NOT_COVERED_BY_PROJECT_ADMIN);
        for excluded in NOT_COVERED_BY_PROJECT_ADMIN {
            assert!(is_assignable_to_tenant(excluded), "{excluded}");
            assert!(!is_covered_by_project_admin(excluded), "{excluded}");
        }

        let mut uncovered = Vec::new();
        let mut check_list = |place: String, perms: &[&str]| {
            if perms.contains(&"ProjectAdmin") {
                return;
            }
            for perm in perms {
                if is_covered_by_project_admin(perm) {
                    uncovered.push(format!("{place}: {perm}"));
                }
            }
        };
        for table in ou_schema_ir::pg_tables() {
            check_list(
                format!("pg:{}.create", table.table_name),
                table.create_permissions(),
            );
            check_list(
                format!("pg:{}.read", table.table_name),
                table.read_permissions(),
            );
            check_list(
                format!("pg:{}.update", table.table_name),
                table.update_permissions(),
            );
            check_list(
                format!("pg:{}.delete", table.table_name),
                table.delete_permissions(),
            );
            for col in table.columns() {
                check_list(
                    format!("pg:{}.{}.create", table.table_name, col.name),
                    col.create_permissions(),
                );
                check_list(
                    format!("pg:{}.{}.read", table.table_name, col.name),
                    col.read_permissions(),
                );
                check_list(
                    format!("pg:{}.{}.update", table.table_name, col.name),
                    col.update_permissions(),
                );
            }
            for rel in table.relations() {
                check_list(
                    format!("pg:{}.rel.{}.create", table.table_name, rel.property_name),
                    rel.create_permissions(),
                );
                check_list(
                    format!("pg:{}.rel.{}.read", table.table_name, rel.property_name),
                    rel.read_permissions(),
                );
                check_list(
                    format!("pg:{}.rel.{}.update", table.table_name, rel.property_name),
                    rel.update_permissions(),
                );
            }
        }
        for table in ou_schema_ir::ch_tables() {
            check_list(
                format!("ch:{}.create", table.table_name),
                table.create_permissions(),
            );
            check_list(
                format!("ch:{}.read", table.table_name),
                table.read_permissions(),
            );
            check_list(
                format!("ch:{}.update", table.table_name),
                table.update_permissions(),
            );
            check_list(
                format!("ch:{}.delete", table.table_name),
                table.delete_permissions(),
            );
            for col in table.columns() {
                check_list(
                    format!("ch:{}.{}.create", table.table_name, col.key),
                    col.create_permissions(),
                );
                check_list(
                    format!("ch:{}.{}.read", table.table_name, col.key),
                    col.read_permissions(),
                );
                check_list(
                    format!("ch:{}.{}.update", table.table_name, col.key),
                    col.update_permissions(),
                );
            }
        }
        assert!(
            uncovered.is_empty(),
            "permissions covered by ProjectAdmin but listed without ProjectAdmin: {uncovered:?}"
        );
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

    /// Whether `props` may give `permission` for `label_ids` (none: for the whole project) to a
    /// key, and to a team.
    fn may_give_a_key_and_a_team(
        props: &InteractionProps,
        permission: &str,
        label_ids: &[&str],
    ) -> (bool, bool) {
        let label_ids = labels(label_ids);
        let scope = if label_ids.is_empty() {
            PermissionScope::All
        } else {
            PermissionScope::Labels
        };
        (
            may_give_api_key_permission(props, PROJECT, permission, &label_ids),
            may_give_team_permission(props, permission, Some(scope), &label_ids, None),
        )
    }

    /// A block is set on one permission, and keeps its holder from what any other permission of
    /// theirs would let them do there: a role that reads incidents is not handed on whole by
    /// somebody who may not read them.
    #[test]
    fn a_block_refuses_every_permission_it_takes_a_part_of() {
        let member = |block: UserPermission| {
            person_holding(
                [
                    "ProjectMember",
                    "IncidentMember",
                    "MonitorViewer",
                    "ReadAllOperationalResources",
                ]
                .into_iter()
                .map(UserPermission::allow)
                .chain([block])
                .collect(),
            )
        };
        let block = UserPermission::block;
        let everywhere: &[&str] = &[];
        for (held, blocked, permission, label_ids, may_give) in [
            // Without labels, a block reaches every record.
            (
                None,
                "ReadProjectIncident",
                "ProjectMember",
                everywhere,
                false,
            ),
            (None, "ReadProjectIncident", "ProjectMember", &[L1], false),
            (
                None,
                "ReadProjectIncident",
                "IncidentMember",
                everywhere,
                false,
            ),
            (
                None,
                "ReadProjectIncident",
                "MonitorViewer",
                everywhere,
                true,
            ),
            (None, "DeleteProject", "ProjectMember", everywhere, true),
            // A block on one role is a block for the holders of every other that does the same.
            (None, "IncidentViewer", "ProjectMember", everywhere, false),
            (None, "IncidentViewer", "MonitorViewer", everywhere, true),
            // With labels, it reaches the records that carry one of them.
            (
                Some(L1),
                "ReadProjectIncident",
                "ProjectMember",
                everywhere,
                false,
            ),
            (
                Some(L1),
                "ReadProjectIncident",
                "ProjectMember",
                &[L1, L2],
                false,
            ),
            (
                Some(L1),
                "ReadProjectIncident",
                "ProjectMember",
                &[L2],
                true,
            ),
            (
                Some(L1),
                "ReadProjectIncident",
                "MonitorViewer",
                &[L1],
                true,
            ),
            // What a wildcard grants is cut by the blocks of each list it counts in; a block on
            // the wildcard takes what the wildcard grants, and with labels those records whatever
            // grants them. Who may read a probe is the one list that names it.
            (
                None,
                "ReadProjectIncident",
                "ReadAllOperationalResources",
                everywhere,
                false,
            ),
            (
                Some(L1),
                "ReadProjectIncident",
                "ReadAllOperationalResources",
                &[L2],
                true,
            ),
            (
                None,
                "ReadAllOperationalResources",
                "ReadAllOperationalResources",
                everywhere,
                false,
            ),
            (
                None,
                "ReadAllOperationalResources",
                "IncidentMember",
                everywhere,
                true,
            ),
            (
                None,
                "ReadAllOperationalResources",
                "MonitorViewer",
                everywhere,
                false,
            ),
            (
                Some(L1),
                "ReadAllOperationalResources",
                "ProjectMember",
                everywhere,
                false,
            ),
            (
                Some(L1),
                "ReadAllOperationalResources",
                "ProjectMember",
                &[L1],
                false,
            ),
            (
                Some(L1),
                "ReadAllOperationalResources",
                "ProjectMember",
                &[L2],
                true,
            ),
        ] {
            let row = match held {
                Some(label) => scoped_block(blocked, label),
                None => block(blocked),
            };
            assert_eq!(
                may_give_a_key_and_a_team(&member(row), permission, label_ids),
                (may_give, may_give),
                "{permission} for {label_ids:?}, blocked from {blocked} on {held:?}"
            );
        }
    }

    /// A block a team of the Dashboard sets for one label.
    fn scoped_block(permission: &str, label: &str) -> UserPermission {
        UserPermission {
            scope: Some(PermissionScope::Labels),
            ..UserPermission::block(permission).with_labels([label])
        }
    }

    /// Project Owner gives anything but what a block keeps from its holder, and Project Admin
    /// with a block only what it holds by name and may use. A Project Owner may take any block
    /// off themselves, so what they give a team is not held to one; no key needs them to.
    #[test]
    fn an_owner_or_admin_gives_a_key_nothing_they_are_blocked_from() {
        let blocked = |role: &str| {
            person_holding(vec![
                UserPermission::allow(role),
                UserPermission::block("ReadProjectIncident"),
            ])
        };
        let owner = blocked("ProjectOwner");
        for reaches_incidents in [
            "ProjectOwner",
            "ProjectAdmin",
            "ProjectMember",
            "Viewer",
            "ReadProjectIncident",
            "ReadAllOperationalResources",
        ] {
            assert_eq!(
                may_give_a_key_and_a_team(&owner, reaches_incidents, &[]),
                (false, true),
                "{reaches_incidents}"
            );
        }
        for reaches_none in ["MonitorViewer", "DeleteProject", "EditProjectMonitor"] {
            assert_eq!(
                may_give_a_key_and_a_team(&owner, reaches_none, &[]),
                (true, true),
                "{reaches_none}"
            );
        }
        let admin = blocked("ProjectAdmin");
        for refused in ["ProjectAdmin", "ProjectMember", "MonitorViewer"] {
            assert_eq!(
                may_give_a_key_and_a_team(&admin, refused, &[]),
                (false, false),
                "{refused}"
            );
        }
    }

    /// The API key `KEY` of `PROJECT`, holding `rows`.
    fn key_holding(rows: Vec<UserPermission>) -> InteractionProps {
        InteractionProps {
            user_id: None,
            api_key_id: Some(KEY.to_string()),
            user_type: crate::props::UserType::Api,
            ..person_holding(rows)
        }
    }

    /// A Project Owner may take any block off themselves, and an API key none of its own. So a key
    /// with Project Owner gives nobody what a block takes from it, a team neither.
    #[test]
    fn a_key_with_project_owner_is_held_to_its_blocks_whoever_it_gives_to() {
        let holding = |block: Option<UserPermission>| {
            let owner = UserPermission::allow("ProjectOwner");
            key_holding([owner].into_iter().chain(block).collect())
        };
        let blocked = holding(Some(UserPermission::block("ReadProjectIncident")));
        assert!(!can_grant_every_permission(&blocked));
        for (permission, may_give) in [
            ("ProjectOwner", false),
            ("ProjectMember", false),
            ("ReadProjectIncident", false),
            ("MonitorViewer", true),
            ("DeleteProject", true),
        ] {
            assert_eq!(
                may_give_a_key_and_a_team(&blocked, permission, &[]),
                (may_give, may_give),
                "{permission}"
            );
        }
        let for_a_label = holding(Some(scoped_block("ReadProjectIncident", L1)));
        for (label, may_give) in [(L1, false), (L2, true)] {
            assert_eq!(
                may_give_a_key_and_a_team(&for_a_label, "ProjectMember", &[label]),
                (may_give, may_give),
                "{label}"
            );
        }
        let unblocked = holding(None);
        assert!(can_grant_every_permission(&unblocked));
        assert_eq!(
            may_give_a_key_and_a_team(&unblocked, "ProjectOwner", &[]),
            (true, true)
        );
    }

    /// Nobody with a block builds a workflow that runs with the default permissions: it acts as
    /// Project Admin. So a block that takes a part of that one keeps its holder from giving what
    /// builds them, too. For some labels alone, nothing builds one.
    #[test]
    fn a_block_refuses_what_builds_a_workflow_that_gets_around_it() {
        let holds = [
            "ProjectMember",
            "WorkflowAdmin",
            "EditWorkflow",
            "EditWorkflowVariable",
            "WorkflowViewer",
        ];
        let blocked = |permission: &str| {
            let rows = holds.into_iter().map(UserPermission::allow);
            person_holding(rows.chain([UserPermission::block(permission)]).collect())
        };
        for (block, permission, labels, may_give) in [
            ("ReadProjectIncident", "WorkflowAdmin", &[][..], false),
            ("ReadProjectIncident", "EditWorkflow", &[], false),
            ("ReadProjectIncident", "EditWorkflowVariable", &[], false),
            ("ReadProjectIncident", "WorkflowAdmin", &[L1], true),
            ("ReadProjectIncident", "WorkflowViewer", &[], true),
            // Project Member edits no team, and builds the workflow that does.
            ("EditProjectTeam", "ProjectMember", &[], false),
            ("EditProjectTeam", "ProjectMember", &[L1], true),
            // No workflow deletes the project.
            ("DeleteProject", "WorkflowAdmin", &[], true),
            ("DeleteProject", "ProjectMember", &[], true),
        ] {
            assert_eq!(
                may_give_a_key_and_a_team(&blocked(block), permission, labels),
                (may_give, may_give),
                "{permission} for {labels:?}, blocked from {block}"
            );
        }
        // A grant of what its holder owns builds none either.
        assert!(may_give_team_permission(
            &key_holding(vec![
                UserPermission::allow("WorkflowAdmin"),
                UserPermission::block("ReadProjectIncident"),
            ]),
            "WorkflowAdmin",
            Some(PermissionScope::Owned),
            &[],
            None
        ));
    }

    /// Somebody who holds what they hand on finds nothing wrong in their own access, so a refusal
    /// for a block says which it is and which team has it, and tells an owner what to do.
    #[test]
    fn a_refusal_names_the_block_and_the_team_that_has_it() {
        let holding = |role: &str, blocked: &str| {
            person_holding(vec![
                UserPermission::allow(role),
                UserPermission::block(blocked).with_team(L2, Some("Support")),
            ])
        };
        let to_a_team = |props: &InteractionProps, permission: &str| {
            let scope = Some(PermissionScope::All);
            assert_can_grant_team_permission(props, permission, scope, &[], None)
        };
        let to_a_key = |props: &InteractionProps, permission: &str| {
            assert_can_grant_api_key_permission(props, PROJECT, permission, &[])
        };
        let refused = |words: &str| Err(DbError::NotAuthorized(words.to_string()));
        let owner = holding("ProjectOwner", "ReadProjectIncident");
        assert_eq!(to_a_team(&owner, "ProjectMember"), Ok(()));
        assert_eq!(
            to_a_key(&owner, "ProjectMember"),
            refused("You cannot grant an API key permission beyond your own authority. The \"Support\" team's block on Read Incident takes part of Project Member away from you. You are a Project Owner, so you can take that block off first.")
        );
        let member = holding("ProjectMember", "ReadProjectIncident");
        assert_eq!(
            to_a_team(&member, "ProjectMember"),
            refused("You cannot grant Project Member because your own access does not include that permission at an equal or broader scope. The \"Support\" team's block on Read Incident takes part of Project Member away from you.")
        );
        let same = holding("ReadAlert", "ReadAlert");
        assert_eq!(
            to_a_team(&same, "ReadAlert"),
            refused("You cannot grant Read Alert because your own access does not include that permission at an equal or broader scope. The \"Support\" team's block on Read Alert takes it away from you.")
        );
        let admin = holding("ProjectAdmin", "DeleteProject");
        let why = "The \"Support\" team's block on Delete Project keeps you from handing on all that Project Admin includes: with a block, you can only hand on permissions that you were given by name.";
        assert_eq!(
            to_a_key(&admin, "MonitorMember"),
            refused(&format!(
                "You cannot grant an API key permission beyond your own authority. {why}"
            ))
        );
        // What Project Admin does not include, it is no block that keeps back.
        assert_eq!(
            to_a_key(&admin, "ProjectOwner"),
            refused("You cannot grant an API key permission beyond your own authority")
        );
        // A key's own rows are of no team, and it takes none of them off.
        let key = key_holding(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ReadProjectIncident"),
        ]);
        assert_eq!(
            to_a_team(&key, "ProjectMember"),
            refused("You cannot grant Project Member because your own access does not include that permission at an equal or broader scope. A block on Read Incident takes part of Project Member away from you.")
        );
    }

    /// The labels of a grant and of a row are the same labels however their ids are written.
    #[test]
    fn a_label_is_the_same_label_however_its_id_is_written() {
        let blocked = person_holding(vec![
            UserPermission::allow("MonitorViewer"),
            scoped_block("MonitorViewer", L1),
        ]);
        let limited = person_holding(vec![scoped(
            "MonitorViewer",
            PermissionScope::Labels,
            &[L1],
        )]);
        for written in ou_testkit::spellings_of_an_id(L1) {
            assert_eq!(
                may_give_a_key_and_a_team(&blocked, "MonitorViewer", &[&written]),
                (false, false),
                "{written}"
            );
            assert_eq!(
                may_give_a_key_and_a_team(&limited, "MonitorViewer", &[&written]),
                (true, true),
                "{written}"
            );
        }
    }

    /// A reader that names the project it weighs (the tool import's invite teams) is held to
    /// the same ceiling as a write in the project the caller acts in: their rows of that
    /// project, whatever project their session names.
    #[test]
    fn a_named_project_is_weighed_with_the_callers_rows_of_that_project() {
        let other = "b1000000-0000-4000-8000-000000000002";
        let mut admin = person_holding(vec![UserPermission::allow("ProjectAdmin")]);
        admin.tenant_id = Some(other.to_string());
        assert!(!can_grant_every_permission_in(&admin, PROJECT));
        assert!(!may_give_team_permission_in(
            &admin,
            PROJECT,
            "ProjectOwner",
            Some(PermissionScope::All),
            &[],
            None
        ));
        assert!(may_give_team_permission_in(
            &admin,
            &PROJECT.to_ascii_uppercase(),
            "ProjectAdmin",
            Some(PermissionScope::All),
            &[],
            None
        ));
        // Nothing is held in a project the caller has no rows of.
        assert!(!may_give_team_permission_in(
            &admin,
            other,
            "ProjectAdmin",
            Some(PermissionScope::All),
            &[],
            None
        ));
        let mut owner = person_holding(vec![UserPermission::allow("ProjectOwner")]);
        owner.tenant_id = Some(other.to_string());
        assert!(can_grant_every_permission_in(&owner, PROJECT));
        assert!(!can_grant_every_permission_in(&owner, other));
        assert!(may_give_team_permission_in(
            &owner,
            PROJECT,
            "DeleteProject",
            None,
            &[],
            None
        ));
        assert!(can_grant_every_permission_in(
            &InteractionProps::root(),
            other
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

    fn in_memory_service() -> PgService {
        PgService::new(
            std::sync::Arc::new(crate::service::InMemoryPgExecutor::new()),
            crate::service::PgServiceConfig::default(),
        )
    }

    async fn seed(service: &PgService, table_name: &str, row: Value) -> Result<String, String> {
        let tbl = find_table(table_name).ok_or_else(|| format!("missing table {table_name}"))?;
        let created = service
            .create(tbl, object(row), &InteractionProps::root(), Vec::new())
            .await
            .map_err(|e| format!("seed {table_name}: {e}"))?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("missing _id on {table_name}"))
    }

    #[test]
    fn scope_parsing_assertions_custom_role_problems_and_switching_off() {
        assert_eq!(scope_of(Some(&json!("All"))), Some(PermissionScope::All));
        assert_eq!(
            scope_of(Some(&json!("Owned"))),
            Some(PermissionScope::Owned)
        );
        assert_eq!(
            scope_of(Some(&json!("Labels"))),
            Some(PermissionScope::Labels)
        );
        // What the cached permissions of a team's members say of such a row.
        for no_scope in ["", "Unknown"] {
            assert_eq!(scope_of(Some(&json!(no_scope))), Some(PermissionScope::All));
        }
        assert_eq!(scope_of(None), None);
        assert_eq!(object(json!("not-an-object")), Map::new());
        assert!(table("NonExistentTableForCeilingTest").is_err());

        // assert_project_is_tenant
        assert!(assert_project_is_tenant(PROJECT, &InteractionProps::root(), "no").is_ok());
        let master = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        assert!(assert_project_is_tenant(PROJECT, &master, "no").is_ok());
        let member = person_holding(vec![UserPermission::allow("ReadIncident")]);
        assert!(assert_project_is_tenant(PROJECT, &member, "outside").is_ok());
        let other = "b2000000-0000-4000-8000-000000000002";
        assert!(matches!(
            assert_project_is_tenant(other, &member, "outside"),
            Err(DbError::NotAuthorized(msg)) if msg == "outside"
        ));
        let no_tenant = InteractionProps::default();
        assert!(!may_give_team_permission(
            &no_tenant,
            "ReadIncident",
            None,
            &[],
            None
        ));

        // assert_can_grant_team_permission
        assert!(assert_can_grant_team_permission(
            &member,
            "ReadIncident",
            Some(PermissionScope::All),
            &[],
            None
        )
        .is_ok());
        assert!(matches!(
            assert_can_grant_team_permission(
                &member,
                "DeleteIncident",
                Some(PermissionScope::All),
                &[],
                None
            ),
            Err(DbError::NotAuthorized(msg)) if msg.contains("You cannot grant")
        ));
        let mut wf = person_holding(vec![UserPermission {
            scope: Some(PermissionScope::Owned),
            ..UserPermission::allow("ReadIncident")
        }]);
        wf.user_type = crate::props::UserType::Workflow;
        assert!(matches!(
            assert_can_grant_team_permission(
                &wf,
                "DeleteIncident",
                Some(PermissionScope::All),
                &[],
                None
            ),
            Err(DbError::NotAuthorized(msg)) if msg.contains("This workflow cannot grant")
        ));
        assert!(matches!(
            assert_can_grant_team_permission(
                &wf,
                "ReadIncident",
                Some(PermissionScope::Owned),
                &[],
                None
            ),
            Err(DbError::NotAuthorized(msg)) if msg.contains("Only resources they own")
        ));

        // api_key_copy_labels
        let owned_row = RolePermissionRow {
            permission: "ReadIncident".to_string(),
            scope: Some("Owned".to_string()),
            label_ids: vec![L1.to_string()],
        };
        assert_eq!(api_key_copy_labels(&owned_row), None);
        let label_row = RolePermissionRow {
            permission: "ReadIncident".to_string(),
            scope: Some("Labels".to_string()),
            label_ids: vec![L2.to_uppercase(), L1.to_string(), L2.to_string()],
        };
        assert_eq!(
            api_key_copy_labels(&label_row),
            Some(vec![L1.to_string(), L2.to_string()])
        );
        let of_deleted_labels = RolePermissionRow {
            label_ids: Vec::new(),
            ..label_row
        };
        assert_eq!(api_key_copy_labels(&of_deleted_labels), None);
        let all_row = RolePermissionRow {
            permission: "ReadIncident".to_string(),
            scope: Some("All".to_string()),
            label_ids: vec![L1.to_string()],
        };
        assert_eq!(api_key_copy_labels(&all_row), Some(Vec::new()));

        // custom_role_permission_problem
        assert_eq!(
            custom_role_permission_problem(&json!(""), &json!("All"), 0),
            Some("Pick a permission.".to_string())
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ProjectOwner"), &json!("All"), 0),
            Some(PROJECT_OWNER_NOT_IN_A_CUSTOM_ROLE_MESSAGE.to_string())
        );
        assert!(
            custom_role_permission_problem(&json!("Public"), &json!("All"), 0)
                .is_some_and(|m| m.contains("can't be given to a team"))
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!(true), 0),
            Some(UNKNOWN_SCOPE_MESSAGE.to_string())
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!("Bogus"), 0),
            Some(UNKNOWN_SCOPE_MESSAGE.to_string())
        );
        assert!(
            custom_role_permission_problem(&json!("ProjectAdmin"), &json!("Owned"), 0)
                .is_some_and(|m| m.contains("reaches the whole project"))
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!("All"), 1),
            Some(LABELS_NEED_THE_LABELS_SCOPE_MESSAGE.to_string())
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!("Labels"), 0),
            Some(LABELS_SCOPE_NEEDS_A_LABEL_MESSAGE.to_string())
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!(null), 0),
            None
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!(false), 0),
            None
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!(0), 0),
            None
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!(""), 0),
            None
        );
        assert_eq!(
            custom_role_permission_problem(&json!("ReadProjectIncident"), &json!("Labels"), 2),
            None
        );

        // Provider naming, join_team_names, provider_team_ids
        assert_eq!(SsoProviderKind::Saml.name(), "SSO provider");
        assert_eq!(SsoProviderKind::Oidc.name(), "OIDC provider");
        assert_eq!(SsoProviderKind::Scim.name(), "SCIM connection");
        assert_eq!(join_team_names(&[]), "");
        assert_eq!(join_team_names(&["Owners".to_string()]), "Owners");
        assert_eq!(
            join_team_names(&["Owners".to_string(), "Members".to_string()]),
            "Owners and Members"
        );
        assert_eq!(
            join_team_names(&[
                "A".to_string(),
                "B".to_string(),
                "C".to_string(),
                "D".to_string(),
                "E".to_string(),
                "F".to_string(),
            ]),
            "A, B, C, D, E and 1 more"
        );
        assert!(
            provider_teams_refusal_message(SsoProviderKind::Saml, &["Owners".to_string()])
                .contains("Owners gives")
        );
        assert!(provider_teams_refusal_message(
            SsoProviderKind::Oidc,
            &["Owners".to_string(), "Admin".to_string()]
        )
        .contains("those teams give"));
        assert!(provider_outside_project_message(SsoProviderKind::Scim).contains("SCIM connection"));

        assert_eq!(provider_team_ids(&Value::Null).ok(), Some(Vec::new()));
        assert_eq!(
            provider_team_ids(&json!(L1.to_uppercase())).ok(),
            Some(vec![L1.to_string()])
        );
        assert_eq!(
            provider_team_ids(&json!([L1, { "_id": L1 }, L2])).ok(),
            Some(vec![L1.to_string(), L2.to_string()])
        );
        assert!(provider_team_ids(&json!(["not-a-uuid"])).is_err());

        // is_only_switching_off
        let row = object(json!({
            "isEnabled": true,
            "name": "Okta\r\n ",
            "count": 3,
            "flag": true,
            "note": null,
            "teams": [{ "_id": L2 }, { "_id": L1 }]
        }));
        assert!(!is_only_switching_off(
            &row,
            &object(json!({ "isEnabled": true })),
            &["teams"]
        ));
        assert!(is_only_switching_off(
            &row,
            &object(json!({
                "isEnabled": false,
                "name": " Okta\r",
                "count": 3,
                "flag": true,
                "note": null,
                "teams": [L1.to_uppercase(), L2, L1]
            })),
            &["teams"]
        ));
        assert!(!is_only_switching_off(
            &row,
            &object(json!({ "isEnabled": false, "missingCol": "x" })),
            &["teams"]
        ));
        assert!(!is_only_switching_off(
            &row,
            &object(json!({ "isEnabled": false, "name": { "obj": 1 } })),
            &["teams"]
        ));
        assert!(!is_only_switching_off(
            &row,
            &object(json!({ "isEnabled": false, "teams": null })),
            &["teams"]
        ));
        let single_rel_row = object(json!({ "teams": L1 }));
        assert!(is_only_switching_off(
            &single_rel_row,
            &object(json!({ "isEnabled": false, "teams": L1 })),
            &["teams"]
        ));

        // Blocked ProjectOwner does not satisfy holds_unblocked_project_owner.
        let blocked_owner = person_holding(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ]);
        assert!(!holds_unblocked_project_owner(&blocked_owner, PROJECT));
    }

    #[tokio::test]
    async fn custom_role_api_key_team_and_provider_ceilings_enforce_all_paths() -> Result<(), String>
    {
        let service = in_memory_service();
        let other_project = "b2000000-0000-4000-8000-000000000002";

        let _ = seed(
            &service,
            "Label",
            json!({ "_id": L1, "projectId": PROJECT, "name": "Prod" }),
        )
        .await?;
        let role_id = seed(
            &service,
            "CustomRole",
            json!({ "projectId": PROJECT, "name": "Responder" }),
        )
        .await?;
        let unnamed_role_id = seed(
            &service,
            "CustomRole",
            json!({ "projectId": PROJECT, "name": "" }),
        )
        .await?;
        let _ = seed(
            &service,
            "CustomRolePermission",
            json!({
                "projectId": PROJECT,
                "customRoleId": role_id,
                "permission": "ReadIncident",
                "scope": "Labels",
                "labels": [{ "_id": L1 }]
            }),
        )
        .await?;
        let _ = seed(
            &service,
            "CustomRolePermission",
            json!({
                "projectId": PROJECT,
                "customRoleId": role_id,
                "permission": "EditIncident",
                "scope": "Owned"
            }),
        )
        .await?;
        let _ = seed(
            &service,
            "CustomRolePermission",
            json!({
                "projectId": PROJECT,
                "customRoleId": unnamed_role_id,
                "permission": "DeleteIncident",
                "scope": "All"
            }),
        )
        .await?;

        // read_role_as_giver: root, missing role, caller without ReadCustomRole, caller with ReadCustomRole
        assert_eq!(
            read_role_as_giver(&service, &role_id, PROJECT, &InteractionProps::root())
                .await
                .map_err(|e| e.to_string())?,
            "Responder"
        );
        assert!(matches!(
            read_role_as_giver(
                &service,
                "99999999-9999-4999-8999-999999999999",
                PROJECT,
                &InteractionProps::root()
            )
            .await,
            Err(DbError::BadData(msg)) if msg == "Invalid Custom Role ID"
        ));
        let blind = person_holding(vec![UserPermission::allow("ReadIncident")]);
        assert!(matches!(
            read_role_as_giver(&service, &role_id, PROJECT, &blind).await,
            Err(DbError::NotAuthorized(msg)) if msg == CUSTOM_ROLE_NOT_READABLE_MESSAGE
        ));

        let reader_l1 = person_holding(vec![
            UserPermission::allow("ReadProjectTeam"),
            scoped("ReadIncident", PermissionScope::Labels, &[L1]),
        ]);
        assert!(
            assert_can_give_role_to_api_key(&service, &role_id, PROJECT, &reader_l1)
                .await
                .is_ok()
        );
        assert!(assert_can_give_role_to_api_key(
            &service,
            &role_id,
            PROJECT,
            &InteractionProps::root()
        )
        .await
        .is_ok());
        let reader_only_role = person_holding(vec![UserPermission::allow("ReadProjectTeam")]);
        assert!(matches!(
            assert_can_give_role_to_api_key(&service, &role_id, PROJECT, &reader_only_role).await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("Responder")
        ));
        assert!(matches!(
            assert_can_give_role_to_api_key(&service, &unnamed_role_id, PROJECT, &reader_only_role)
                .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("this role")
        ));

        // assert_can_give_role_to_team: owner bypass, missing role, workflow Owned refusal, user refusal, allowed
        let owner = person_holding(vec![UserPermission::allow("ProjectOwner")]);
        assert!(
            assert_can_give_role_to_team(&service, &role_id, PROJECT, &owner)
                .await
                .is_ok()
        );
        assert!(matches!(
            assert_can_give_role_to_team(
                &service,
                "99999999-9999-4999-8999-999999999999",
                PROJECT,
                &reader_l1
            )
            .await,
            Err(DbError::BadData(msg)) if msg == "Invalid Custom Role ID"
        ));
        let mut wf_l1 = reader_l1.clone();
        wf_l1.user_type = crate::props::UserType::Workflow;
        assert!(matches!(
            assert_can_give_role_to_team(&service, &role_id, PROJECT, &wf_l1).await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("Only resources they own")
        ));
        assert!(matches!(
            assert_can_give_role_to_team(&service, &unnamed_role_id, PROJECT, &reader_l1).await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("this role")
        ));
        let full_edit = person_holding(vec![
            UserPermission::allow("ReadIncident"),
            UserPermission::allow("EditIncident"),
        ]);
        assert!(
            assert_can_give_role_to_team(&service, &role_id, PROJECT, &full_edit)
                .await
                .is_ok()
        );

        // Teams, team_rows, assert_can_grant_team_permissions, assert_can_lift_team_blocks
        let team_a = seed(
            &service,
            "Team",
            json!({ "projectId": PROJECT, "name": "Ops" }),
        )
        .await?;
        let team_b = seed(
            &service,
            "Team",
            json!({ "projectId": PROJECT, "name": "" }),
        )
        .await?;
        let _ = seed(
            &service,
            "TeamPermission",
            json!({
                "projectId": PROJECT,
                "teamId": team_a,
                "permission": "ReadIncident",
                "scope": "Labels",
                "isBlockPermission": false,
                "labels": [{ "_id": L1 }]
            }),
        )
        .await?;
        let _ = seed(
            &service,
            "TeamPermission",
            json!({
                "projectId": PROJECT,
                "teamId": team_a,
                "permission": "DeleteIncident",
                "scope": "All",
                "isBlockPermission": true
            }),
        )
        .await?;
        let _ = seed(
            &service,
            "TeamPermission",
            json!({
                "projectId": PROJECT,
                "teamId": team_b,
                "permission": "EditAlert",
                "scope": "All",
                "isBlockPermission": true
            }),
        )
        .await?;
        assert!(team_rows(&service, &[], PROJECT, false)
            .await
            .map_err(|e| e.to_string())?
            .is_empty());

        // Grant team permissions: root, owner, member with joined-team copy + DeleteIncident, refused member
        assert!(assert_can_grant_team_permissions(
            &service,
            &team_a,
            PROJECT,
            &InteractionProps::root()
        )
        .await
        .is_ok());
        assert!(
            assert_can_grant_team_permissions(&service, &team_a, PROJECT, &owner)
                .await
                .is_ok()
        );
        let same_team_member = person_holding(vec![
            UserPermission {
                team_id: Some(team_a.clone()),
                scope: Some(PermissionScope::Labels),
                ..UserPermission::allow("ReadIncident").with_labels([L1])
            },
            UserPermission::allow("DeleteIncident"),
        ]);
        assert!(
            assert_can_grant_team_permissions(&service, &team_a, PROJECT, &same_team_member)
                .await
                .is_ok()
        );
        // Mismatched scope on joined team does not cover
        let wrong_scope_member = person_holding(vec![
            UserPermission {
                team_id: Some(team_a.clone()),
                scope: Some(PermissionScope::Owned),
                ..UserPermission::allow("ReadIncident")
            },
            UserPermission::allow("DeleteIncident"),
        ]);
        assert!(
            assert_can_grant_team_permissions(&service, &team_a, PROJECT, &wrong_scope_member)
                .await
                .is_err()
        );

        // Lift team blocks: root/empty, owner, holder of blocked permission, refused (leaves = true/false, named/unnamed)
        assert!(
            assert_can_lift_team_blocks(&service, &[], PROJECT, &reader_l1, true)
                .await
                .is_ok()
        );
        assert!(assert_can_lift_team_blocks(
            &service,
            std::slice::from_ref(&team_a),
            PROJECT,
            &owner,
            false
        )
        .await
        .is_ok());
        assert!(assert_can_lift_team_blocks(
            &service,
            std::slice::from_ref(&team_a),
            PROJECT,
            &same_team_member,
            false
        )
        .await
        .is_ok());
        assert!(matches!(
            assert_can_lift_team_blocks(
                &service,
                std::slice::from_ref(&team_a),
                PROJECT,
                &reader_l1,
                true
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("You cannot leave the Ops team")
        ));
        assert!(matches!(
            assert_can_lift_team_blocks(
                &service,
                std::slice::from_ref(&team_b),
                PROJECT,
                &reader_l1,
                false
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("You cannot remove this member from this team")
        ));

        // teams_caller_cannot_grant & assert_can_save_provider_teams
        let both_teams = vec![team_a.clone(), team_b.clone()];
        assert!(teams_caller_cannot_grant(
            &service,
            &both_teams,
            PROJECT,
            &InteractionProps::root()
        )
        .await
        .map_err(|e| e.to_string())?
        .is_empty());
        assert!(
            teams_caller_cannot_grant(&service, &both_teams, PROJECT, &owner)
                .await
                .map_err(|e| e.to_string())?
                .is_empty()
        );
        let refused = teams_caller_cannot_grant(&service, &both_teams, PROJECT, &reader_l1)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(refused, both_teams);

        // assert_can_save_provider_teams: root valid/missing/no-project, non-root outside project, SCIM refused/allowed, SAML refused/allowed
        assert!(assert_can_save_provider_teams(
            &service,
            SsoProviderKind::Saml,
            Some(PROJECT),
            &json!([team_a]),
            &InteractionProps::root()
        )
        .await
        .is_ok());
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Saml,
                None,
                &json!([team_a]),
                &InteractionProps::root()
            )
            .await,
            Err(DbError::BadData(msg)) if msg == TEAMS_WITHOUT_PROJECT_MESSAGE
        ));
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Saml,
                Some(other_project),
                &json!([team_a]),
                &InteractionProps::root()
            )
            .await,
            Err(DbError::BadData(msg)) if msg == TEAMS_NOT_IN_PROJECT_MESSAGE
        ));
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Oidc,
                None,
                &json!([]),
                &reader_l1
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("OIDC provider")
        ));
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Oidc,
                Some(other_project),
                &json!([]),
                &reader_l1
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("OIDC provider")
        ));
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Scim,
                Some(PROJECT),
                &json!([]),
                &reader_l1
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg == SCIM_SAVE_REFUSAL_MESSAGE
        ));
        assert!(assert_can_save_provider_teams(
            &service,
            SsoProviderKind::Scim,
            Some(PROJECT),
            &json!([team_a]),
            &owner
        )
        .await
        .is_ok());
        assert!(assert_can_save_provider_teams(
            &service,
            SsoProviderKind::Saml,
            Some(PROJECT),
            &json!([team_a]),
            &same_team_member
        )
        .await
        .is_ok());
        assert!(matches!(
            assert_can_save_provider_teams(
                &service,
                SsoProviderKind::Saml,
                Some(PROJECT),
                &json!([team_a]),
                &reader_l1
            )
            .await,
            Err(DbError::NotAuthorized(msg)) if msg.contains("Ops")
        ));
        Ok(())
    }

    #[test]
    fn many_teams_of_a_provider_are_read_in_a_time_in_line_with_their_number(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ids = ou_testkit::very_many_ids();
        let teams = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        assert_eq!(provider_team_ids(&teams)?, ids);
        let held = relation_ids(Some(&teams)).ok_or("no ids")?;
        assert_eq!(held.len(), ids.len());
        Ok(())
    }
}
