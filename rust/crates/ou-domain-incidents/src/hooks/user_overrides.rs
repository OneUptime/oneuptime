//! The hooks of user overrides (`OnCallDutyPolicyUserOverride`, Node's
//! `OnCallDutyPolicyUserOverrideService`): while somebody is away, an override sends the pages
//! that would reach them to the person who covers - or, with nobody named, skips them in their
//! schedules' rotations - for a set time, on one policy or (global) on every policy.
//!
//! An add, an edit and a delete through the records' service are held to what Node held them
//! to:
//!
//! - an override has a person who is away, a start and an end in that order, and a cover who
//!   is not the person away;
//! - a global override takes a grant over the whole project (`GlobalUserOverrideAccess`);
//! - Manage On-Call Policy User Overrides for Own Team reaches the people of the teams that
//!   give it only, unless another grant reaches everyone (`UserOverrideTeamAccess`, #9733);
//! - one person's overrides in one scope - a policy, or global - may not overlap
//!   (`UserOverrideOverlap`, #7630): adds, and edits that move a time, are decided one after
//!   another in a project, so two that overlap cannot both be saved;
//! - an override that has ended stays as it was, a start that has passed stays, and no time
//!   is moved to the past (`UserOverrideEdit`, #7631); a time sent back as it is stays as it
//!   was saved.
//!
//! Each add, edit and delete is told in the policy's feed and channels. The rosters of the
//! schedules the person away is in are then worked out again at once, and whoever comes on
//! call, or is no longer, is told as at a hand-off ([`ScheduleChangeTellerRelay`]).

use super::lifecycle::TimelineStateLock;
use super::{columns, id_of, moment_of, refuse, table, IncidentsHookDeps};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::pg::PgOnCallStore;
use crate::policy_runs::chat_people::PolicyLine;
use crate::policy_runs::chat_text::{self, MomentText, OverrideLine};
use crate::policy_runs::schedule_roster::{OverriddenPeople, ScheduleChangeTellerRelay};
use crate::state::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_db_pg::rbac::{HeldPermissions, RbacEngine};
use ou_db_pg::relation_id::{read as read_id, read_consistent};
use ou_db_pg::workspace_messaging::WorkspaceUpdateKind;
use ou_db_pg::{
    CarryForward, CreateBy, DatabaseRequestType, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService,
    UpdateBy, UserPermission,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, text_markdown, user_markdown, FeedItem, FEED_NOBODY_NAMED, GRAY_500,
    ON_CALL_DUTY_POLICY_FEED,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Manage On-Call Policy User Overrides for Own Team (`USER_OVERRIDE_TEAM_PERMISSION`).
pub const USER_OVERRIDE_TEAM_PERMISSION: &str = "ManageTeamOnCallDutyPolicyUserOverride";

/// Adding an override for somebody outside the teams (`USER_OVERRIDE_TEAM_AWAY_REFUSAL`).
pub const USER_OVERRIDE_TEAM_AWAY_REFUSAL: &str = "The person who is away is not in a team that lets you manage their user overrides. Pick someone from your team.";
/// Adding or editing an override so that somebody outside the teams covers.
pub const USER_OVERRIDE_TEAM_COVER_REFUSAL: &str = "The person who covers is not in a team that lets you manage their user overrides. Pick someone from your team, or leave it to the next person in the rotation.";
/// Editing an override that names somebody outside the teams.
pub const USER_OVERRIDE_TEAM_EDIT_REFUSAL: &str = "This user override names someone who is not in a team that lets you manage their user overrides, so you can't change it. Ask someone who can manage every user override.";
/// Deleting one.
pub const USER_OVERRIDE_TEAM_DELETE_REFUSAL: &str = "This user override names someone who is not in a team that lets you manage their user overrides, so you can't delete it. Ask someone who can manage every user override.";
/// Holding the team permission through no team: an API key, a workflow.
pub const USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL: &str = "Your permission to manage user overrides covers only the people in the teams it is given to, and no team gives it to you. An API key is in no team: give it Create, Edit and Delete On-Call Policy User Override instead.";

/// A global override added by a grant narrower than the project (`GLOBAL_USER_OVERRIDE_ADD_REFUSAL`).
pub const GLOBAL_USER_OVERRIDE_ADD_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to add user overrides covers only some of them. Add the override on the policy's own User Overrides page instead.";
/// Deleted by one.
pub const GLOBAL_USER_OVERRIDE_DELETE_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to delete user overrides covers only some of them. Someone whose permission covers every policy can delete it.";
/// Edited by one.
pub const GLOBAL_USER_OVERRIDE_EDIT_REFUSAL: &str = "A global user override applies to every on-call policy in the project, and your permission to edit user overrides covers only some of them. Someone whose permission covers every policy can edit it.";

/// An override that has ended is not changed (`USER_OVERRIDE_ENDED_REFUSAL`).
pub const USER_OVERRIDE_ENDED_REFUSAL: &str =
    "This override has already ended, so it can't be changed. Add a new override instead.";
/// Nor is the start of one that has started.
pub const USER_OVERRIDE_STARTED_REFUSAL: &str = "This override has already started, so when it starts can't be changed. You can still change when it ends, or who covers.";
/// Nor is a start moved to the past.
pub const USER_OVERRIDE_START_IN_PAST_REFUSAL: &str =
    "An override can't be moved to start in the past. Pick a start from now on.";
/// Nor an end.
pub const USER_OVERRIDE_END_IN_PAST_REFUSAL: &str =
    "An override can't be moved to end in the past. To end it now, pick the current time.";
/// What to do about an overlap (`USER_OVERRIDE_CONFLICT_WHAT_TO_DO`).
pub const USER_OVERRIDE_CONFLICT_WHAT_TO_DO: &str = "Change the times, or edit that override.";

/// An override the caller may not read, or that is gone, has no end to change.
pub(crate) const USER_OVERRIDE_NOT_FOUND_MESSAGE: &str =
    "This user override was not found. It may have been deleted: read the overrides again.";

/// An override the caller may read and not change is not theirs to end.
pub(crate) const END_OVERRIDE_REFUSAL: &str = "You do not have permission to end this override.";

const TIMES_REQUIRED: &str = "Start time and end time are required";
const START_BEFORE_END: &str = "Start time must be before end time";
const AWAY_REQUIRED: &str = "Override user is required";
const AWAY_IS_COVER: &str = "Override user and route alerts to user cannot be the same";
const TIME_TAKEN_AWAY: &str = "An override always has a start time and an end time, so neither can be removed. Pick another time instead.";
const END_AFTER_START: &str =
    "An override has to end after it starts. Pick an end time later than its start time.";
const COVERS_THEMSELVES: &str = "The person who is away cannot cover for themselves. Pick someone else to cover, or nobody, to skip them in the rotation.";

/// What an override being added is asked about under (`NEW_OVERRIDE_KEY`).
const NEW_OVERRIDE_KEY: &str = "new";

/// How many of the same person's overrides in the way the overlap check reads.
const OVERLAP_CONFLICTS_READ: i64 = 50;

/// Registers the hooks of user overrides.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register(
        "OnCallDutyPolicyUserOverride",
        Arc::new(UserOverrideHooks {
            pool: deps.postgres.clone(),
            dashboard_url: deps.dashboard_url.clone(),
            encryption_secret: deps.encryption_secret.clone(),
            previous_encryption_secret: deps.previous_encryption_secret.clone(),
            teller: deps.schedule_change_teller.clone(),
        }),
    )
}

/// A write of overrides, as the access rules ask about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Write {
    Create,
    Update,
    Delete,
}

impl Write {
    fn request_type(self) -> DatabaseRequestType {
        match self {
            Self::Create => DatabaseRequestType::Create,
            Self::Update => DatabaseRequestType::Update,
            Self::Delete => DatabaseRequestType::Delete,
        }
    }

    /// The table's permissions for the write (its create, update or delete list).
    fn permissions(self) -> Result<&'static [&'static str], DbError> {
        Ok(RbacEngine::table_permissions(
            table("OnCallDutyPolicyUserOverride")?,
            self.request_type(),
        ))
    }
}

/// The caller's permission rows and global permissions in their project.
fn held_of(props: &InteractionProps) -> HeldPermissions {
    RbacEngine::held_permissions_for(props, props.tenant_id.as_deref())
}

/// Whether `held` grants one of `accepted` (`isGrantedAny`): over the whole project only, when
/// `project_wide_only`.
fn is_granted_any(held: &HeldPermissions, accepted: &[&str], project_wide_only: bool) -> bool {
    let grants = if project_wide_only {
        &held.allowed_project_wide
    } else {
        &held.allowed
    };
    accepted
        .iter()
        .any(|permission| grants.contains(*permission))
}

/// Whether `held` holds one of `accepted` and no block takes it away (`holdsAnyOf`).
fn holds_any_of(
    held: &HeldPermissions,
    accepted: &[&str],
    project_wide_only: bool,
    labelled_blocks_refuse: bool,
) -> bool {
    let blocked = accepted.iter().any(|permission| {
        held.blocked.contains(*permission)
            || (labelled_blocks_refuse && held.blocked_for_some_labels.contains(*permission))
    });
    !blocked && is_granted_any(held, accepted, project_wide_only)
}

/// The permissions of a write's list that reach every person: all but the team one.
fn everyone_permissions(permissions: &[&'static str]) -> Vec<&'static str> {
    permissions
        .iter()
        .copied()
        .filter(|permission| *permission != USER_OVERRIDE_TEAM_PERMISSION)
        .collect()
}

/// Whether the caller may change a global override with the write's permissions: a grant over
/// the whole project, and no block of any of them, labelled or not
/// (`GlobalUserOverrideAccess.mayChange`).
fn may_change_global(props: &InteractionProps, write: Write) -> Result<bool, DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(true);
    }
    Ok(holds_any_of(
        &held_of(props),
        write.permissions()?,
        true,
        true,
    ))
}

/// A global override takes a grant over the whole project (`checkGlobalOverrideAccess`).
fn check_global_override_access(props: &InteractionProps, write: Write) -> Result<(), DbError> {
    if may_change_global(props, write)? {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        match write {
            Write::Create => GLOBAL_USER_OVERRIDE_ADD_REFUSAL,
            Write::Update => GLOBAL_USER_OVERRIDE_EDIT_REFUSAL,
            Write::Delete => GLOBAL_USER_OVERRIDE_DELETE_REFUSAL,
        }
        .to_string(),
    ))
}

/// Whether an error is a check's refusal, rather than something that went wrong (`isRefusal`).
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::BadData(_)
            | DbError::PaymentRequired(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
    )
}

/// `props` without the permission rows `left_out` names, in the caller's project
/// (`PropsHoldingOnly.buildWithout`).
fn props_without(
    props: &InteractionProps,
    left_out: impl Fn(&UserPermission) -> bool,
) -> InteractionProps {
    let mut narrowed = props.clone();
    if let Some(project) = props.tenant_id.as_deref() {
        for (tenant, access) in narrowed.user_tenant_access_permission.iter_mut() {
            if tenant.eq_ignore_ascii_case(project) {
                access.permissions.retain(|row| !left_out(row));
            }
        }
    }
    narrowed
}

/// An override a write adds, edits or deletes, as the team rule weighs it
/// (`OverrideNamingPeople`): ids in lower case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OverridePeople {
    /// Its id; none for one being added.
    id: Option<String>,
    /// Its policy; none for a global override.
    policy_id: Option<String>,
    away_user_id: Option<String>,
    /// None for a skip: the rotation covers.
    cover_user_id: Option<String>,
}

impl OverridePeople {
    /// What the team rule calls it (`getTeamCheckKey`).
    fn key(&self) -> String {
        self.id
            .clone()
            .unwrap_or_else(|| NEW_OVERRIDE_KEY.to_string())
            .to_lowercase()
    }

    /// An override as a row of the table holds it.
    fn of_row(row: &PgRow) -> Self {
        let id_in = |column: &str| {
            row.get(column)
                .and_then(read_id)
                .map(|id| id.to_lowercase())
        };
        Self {
            id: id_in("_id"),
            policy_id: id_in("onCallDutyPolicyId"),
            away_user_id: id_in("overrideUserId"),
            cover_user_id: id_in("routeAlertsToUserId"),
        }
    }
}

/// The people a write names, under either name of each column (`readOverridePeople`).
fn people_of_write(data: &PgRow) -> Result<(Option<String>, Option<String>), DbError> {
    let away = read_consistent(data, &["overrideUserId", "overrideUser"], "Override User")?;
    let cover = read_consistent(
        data,
        &["routeAlertsToUserId", "routeAlertsToUser"],
        "Route Alerts To User",
    )?;
    Ok((
        away.map(|id| id.to_lowercase()),
        cover.map(|id| id.to_lowercase()),
    ))
}

/// What the team rule asks of the caller's other grants: which of the overrides a caller
/// holding fewer of their rows may write (`getReached`).
enum Reach<'a> {
    /// An add on `policy_id` (none: global).
    Create { policy_id: Option<&'a str> },
    /// An edit or a delete of the rows `ids`, writing `data`.
    Rows {
        write: Write,
        ids: &'a [Uuid],
        data: Option<&'a PgRow>,
    },
}

/// The keys of the overrides `props` may write, by the write's own checks (`mayCallerAdd`,
/// `getRowsReach`): none when the checks refuse them all.
async fn reached(
    ctx: HookContext<'_>,
    reach: &Reach<'_>,
    props: &InteractionProps,
) -> Result<HashSet<String>, DbError> {
    let outcome = match reach {
        Reach::Create { policy_id } => may_caller_add(ctx, *policy_id, props).await.map(|may| {
            if may {
                HashSet::from([NEW_OVERRIDE_KEY.to_string()])
            } else {
                HashSet::new()
            }
        }),
        Reach::Rows { write, ids, data } => rows_reached(ctx, *write, ids, *data, props).await,
    };
    match outcome {
        Err(error) if is_refusal(&error) => Ok(HashSet::new()),
        other => other,
    }
}

/// Whether `props` may add an override on `policy_id` (`mayCallerAdd`): the table's and the
/// columns' create checks, the scope of the caller's grants over the policy, and - for a global
/// one - a grant over the whole project.
async fn may_caller_add(
    ctx: HookContext<'_>,
    policy_id: Option<&str>,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let now = Utc::now();
    let mut row = Map::new();
    if let Some(project) = props.tenant_id.as_deref() {
        row.insert("projectId".to_string(), json!(project));
    }
    if let Some(policy_id) = policy_id {
        row.insert("onCallDutyPolicyId".to_string(), json!(policy_id));
    }
    row.insert("startsAt".to_string(), json!(now.to_rfc3339()));
    row.insert(
        "endsAt".to_string(),
        json!((now + Duration::hours(1)).to_rfc3339()),
    );
    ctx.service
        .rbac()
        .check_create_permission(ctx.table, &row, props, Vec::new())?;
    ctx.service
        .check_create_scope_of(ctx.table, &row, props, None)
        .await?;
    Ok(policy_id.is_some() || may_change_global(props, Write::Create)?)
}

/// Where the caller may add an override (`UserOverrideAddAccess`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AddAccess {
    /// Whether they may add a global one.
    pub(crate) global: bool,
    /// The policies they may add one on, of those asked about.
    pub(crate) policy_ids: Vec<String>,
}

/// Where the caller may add an override, asked without adding one (`getAddAccess`): on each of
/// `policy_ids`, and globally, by an add's own checks.
pub(crate) async fn add_access(
    service: &PgService,
    policy_ids: &[String],
    props: &InteractionProps,
) -> Result<AddAccess, DbError> {
    let ctx = HookContext {
        service,
        table: table("OnCallDutyPolicyUserOverride")?,
    };
    let may = |policy_id: Option<String>| async move {
        match may_caller_add(ctx, policy_id.as_deref(), props).await {
            Err(error) if is_refusal(&error) => Ok(false),
            other => other,
        }
    };
    let mut access = AddAccess {
        global: may(None).await?,
        policy_ids: Vec::new(),
    };
    for policy_id in policy_ids {
        if may(Some(policy_id.clone())).await? {
            access.policy_ids.push(policy_id.clone());
        }
    }
    Ok(access)
}

/// Ends override `id`, under way, at the server's `now`, for the caller (`endNow`): read as
/// they read it, so one they may not read is not found, then written as an edit of its end by
/// them. Returns when it ends now.
pub(crate) async fn end_override_now(
    service: &PgService,
    id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, DomainError> {
    let table = table("OnCallDutyPolicyUserOverride")?;
    let times = service
        .find_one_by_id(
            table,
            id,
            Some(&columns(&["_id", "startsAt", "endsAt"])),
            props,
        )
        .await?
        .and_then(|row| {
            Some((
                row.get("startsAt").and_then(moment_of)?,
                row.get("endsAt").and_then(moment_of)?,
            ))
        });
    let Some((starts_at, ends_at)) = times else {
        return Err(DomainError::NotFound(
            USER_OVERRIDE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let ends_at = crate::oncall_api::end_now(starts_at, ends_at, now)?;
    let mut data = Map::new();
    data.insert(
        "endsAt".to_string(),
        json!(ends_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    let ended = service
        .update_one_by_id(table, id, data, None, props)
        .await?;
    // One they may read and not change: their edit wrote nothing.
    if ended == 0 {
        return Err(DomainError::NotAuthorized(END_OVERRIDE_REFUSAL.to_string()));
    }
    Ok(ends_at)
}

/// The rows of `ids` an edit (with `data`) or a delete by `props` may write, by the write's own
/// checks, less the global ones its grants do not reach over the whole project
/// (`getRowsReach`).
async fn rows_reached(
    ctx: HookContext<'_>,
    write: Write,
    ids: &[Uuid],
    data: Option<&PgRow>,
    props: &InteractionProps,
) -> Result<HashSet<String>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let ids_text: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let query: Map<String, Value> = [(
        "_id".to_string(),
        json!({"_type": "Includes", "value": ids_text}),
    )]
    .into_iter()
    .collect();
    let select = columns(&["_id", "onCallDutyPolicyId"]);
    let rows = match write {
        Write::Delete => {
            let mut delete_by = DeleteBy::new(query, props.clone());
            ctx.service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?
        }
        _ => {
            let mut update_by =
                UpdateBy::new(query, data.cloned().unwrap_or_default(), props.clone());
            ctx.service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?
        }
    };
    let may_change_global = may_change_global(props, write)?;
    Ok(rows
        .iter()
        .map(OverridePeople::of_row)
        .filter(|row| row.policy_id.is_some() || may_change_global)
        .map(|row| row.key())
        .collect())
}

/// The teams that give `permission` in the caller's rows, each once with whether one of its
/// rows reaches the whole project (`getTeamGrants`).
fn team_grants(held: &HeldPermissions, permission: &str) -> Vec<(String, bool)> {
    let mut grants: Vec<(String, bool)> = Vec::new();
    for row in &held.rows {
        if row.permission != permission || row.is_block_permission {
            continue;
        }
        let Some(team_id) = row
            .team_id
            .as_deref()
            .map(str::trim)
            .filter(|team| !team.is_empty())
            .map(str::to_lowercase)
        else {
            continue;
        };
        let wide = row.is_project_wide();
        match grants.iter_mut().find(|(team, _)| *team == team_id) {
            Some((_, known)) => *known = *known || wide,
            None => grants.push((team_id, wide)),
        }
    }
    grants
}

/// Of `user_ids`, the teams among `team_ids` each is an accepted member of in `project_id`
/// (`getTeamsOfPeople`): a pending invitation is no membership.
async fn teams_of_people(
    ctx: HookContext<'_>,
    project_id: &str,
    team_ids: &[String],
    user_ids: &[String],
) -> Result<HashMap<String, HashSet<String>>, DbError> {
    let mut teams_of: HashMap<String, HashSet<String>> = HashMap::new();
    if team_ids.is_empty() || user_ids.is_empty() {
        return Ok(teams_of);
    }
    let query: Map<String, Value> = [
        ("projectId".to_string(), json!(project_id)),
        (
            "teamId".to_string(),
            json!({"_type": "Includes", "value": team_ids}),
        ),
        (
            "userId".to_string(),
            json!({"_type": "Includes", "value": user_ids}),
        ),
        ("hasAcceptedInvitation".to_string(), json!(true)),
    ]
    .into_iter()
    .collect();
    let members = ctx
        .service
        .find_by(
            table("TeamMember")?,
            query,
            Some(&columns(&["userId", "teamId"])),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    for member in &members.rows {
        let (Some(user), Some(team)) = (
            member.get("userId").and_then(read_id),
            member.get("teamId").and_then(read_id),
        ) else {
            continue;
        };
        let team = team.to_lowercase();
        if team_ids.contains(&team) {
            teams_of
                .entry(user.to_lowercase())
                .or_default()
                .insert(team);
        }
    }
    Ok(teams_of)
}

/// Holds a write of `overrides` by a caller who manages the user overrides of their own team
/// only to the people of the teams that give them it (`checkTeamAccess`). `sent_away` and
/// `sent_cover` are the people an edit names instead.
async fn check_team_access(
    ctx: HookContext<'_>,
    write: Write,
    props: &InteractionProps,
    overrides: &[OverridePeople],
    (sent_away, sent_cover): (Option<&str>, Option<&str>),
    reach: &Reach<'_>,
) -> Result<(), DbError> {
    let Some(project_id) = props.tenant_id.clone() else {
        return Ok(());
    };
    if props.is_root || props.is_master_admin || overrides.is_empty() {
        return Ok(());
    }
    let held = held_of(props);
    let permissions = write.permissions()?;
    let everyone = everyone_permissions(permissions);
    if !holds_any_of(&held, &[USER_OVERRIDE_TEAM_PERMISSION], false, false)
        || holds_any_of(&held, &everyone, true, false)
    {
        return Ok(());
    }
    // What the caller's other permissions reach on their own: as before the team permission.
    let reached_without_teams = if is_granted_any(&held, &everyone, false) {
        let without = props_without(props, |row| row.permission == USER_OVERRIDE_TEAM_PERMISSION);
        reached(ctx, reach, &without).await?
    } else {
        HashSet::new()
    };
    let limited: Vec<&OverridePeople> = overrides
        .iter()
        .filter(|override_| !reached_without_teams.contains(&override_.key()))
        .collect();
    if limited.is_empty() {
        return Ok(());
    }
    // The teams whose grant reaches each override: one over the whole project every one, one
    // narrowed to labels or owned policies those on the policies its rows reach.
    let mut teams_by_override: HashMap<String, Vec<String>> = limited
        .iter()
        .map(|override_| (override_.key(), Vec::new()))
        .collect();
    for (team_id, is_project_wide) in team_grants(&held, USER_OVERRIDE_TEAM_PERMISSION) {
        let keys: Vec<String> = if is_project_wide {
            limited.iter().map(|override_| override_.key()).collect()
        } else {
            let on_policies: Vec<&&OverridePeople> = limited
                .iter()
                .filter(|override_| override_.policy_id.is_some())
                .collect();
            if on_policies.is_empty() {
                Vec::new()
            } else {
                let only_this_team = props_without(props, |row| {
                    row.permission == USER_OVERRIDE_TEAM_PERMISSION
                        && row.team_id.as_deref().map(str::to_lowercase).as_deref()
                            != Some(team_id.as_str())
                });
                let reached = reached(ctx, reach, &only_this_team).await?;
                on_policies
                    .iter()
                    .map(|override_| override_.key())
                    .filter(|key| reached.contains(key))
                    .collect()
            }
        };
        for key in keys {
            if let Some(teams) = teams_by_override.get_mut(&key) {
                teams.push(team_id.clone());
            }
        }
    }
    let mut people: Vec<String> = Vec::new();
    for user in limited
        .iter()
        .flat_map(|override_| {
            [
                override_.away_user_id.clone(),
                override_.cover_user_id.clone(),
            ]
        })
        .chain([
            sent_away.map(str::to_string),
            sent_cover.map(str::to_string),
        ])
        .flatten()
    {
        let user = user.to_lowercase();
        if !people.contains(&user) {
            people.push(user);
        }
    }
    let team_ids: Vec<String> = teams_by_override
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let teams_of = teams_of_people(ctx, &project_id, &team_ids, &people).await?;
    let refusal = |message: &str| Err(DbError::NotAuthorized(message.to_string()));
    for override_ in limited {
        let teams = teams_by_override
            .get(&override_.key())
            .cloned()
            .unwrap_or_default();
        if teams.is_empty() {
            return refusal(USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL);
        }
        // Nobody named (a skip's cover) is no one outside.
        let is_in_teams = |user: Option<&str>| {
            user.is_none_or(|user| {
                teams_of
                    .get(&user.to_lowercase())
                    .is_some_and(|of| teams.iter().any(|team| of.contains(team)))
            })
        };
        if write == Write::Create {
            if !is_in_teams(override_.away_user_id.as_deref()) {
                return refusal(USER_OVERRIDE_TEAM_AWAY_REFUSAL);
            }
            if !is_in_teams(override_.cover_user_id.as_deref()) {
                return refusal(USER_OVERRIDE_TEAM_COVER_REFUSAL);
            }
            continue;
        }
        if !is_in_teams(override_.away_user_id.as_deref())
            || !is_in_teams(override_.cover_user_id.as_deref())
        {
            return refusal(if write == Write::Update {
                USER_OVERRIDE_TEAM_EDIT_REFUSAL
            } else {
                USER_OVERRIDE_TEAM_DELETE_REFUSAL
            });
        }
        if !is_in_teams(sent_away) {
            return refusal(USER_OVERRIDE_TEAM_AWAY_REFUSAL);
        }
        if !is_in_teams(sent_cover) {
            return refusal(USER_OVERRIDE_TEAM_COVER_REFUSAL);
        }
    }
    Ok(())
}

/// The start of the minute `at` is in.
fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    at.with_second(0)
        .and_then(|at| at.with_nanosecond(0))
        .unwrap_or(at)
}

/// Whether two moments are in the same minute (`UserOverrideEdit.isSameMinute`).
fn is_same_minute(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    start_of_minute(a) == start_of_minute(b)
}

/// The times an edit sends, as moments; a time it leaves out stays (`readTimesChange`).
#[derive(Debug, Clone, Copy, Default)]
struct TimesChange {
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
}

impl TimesChange {
    fn of(data: &PgRow) -> Self {
        let at = |column: &str| {
            data.get(column)
                .filter(|value| !ou_model_hooks::js::is_falsy(Some(value)))
                .and_then(moment_of)
        };
        Self {
            starts_at: at("startsAt"),
            ends_at: at("endsAt"),
        }
    }
}

/// Why an edit of an override saved as `starts_at`..`ends_at` may not change its times at `now`
/// (`UserOverrideEdit.getRefusal`): an override over stays, a start that has passed stays, and
/// no time is moved to the past; a time sent within its saved minute is no move.
fn edit_refusal(
    (starts_at, ends_at): (DateTime<Utc>, DateTime<Utc>),
    change: TimesChange,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    if ends_at <= now {
        return Some(USER_OVERRIDE_ENDED_REFUSAL);
    }
    let earliest = start_of_minute(now);
    if let Some(start) = change
        .starts_at
        .filter(|at| !is_same_minute(*at, starts_at))
    {
        if starts_at <= now {
            return Some(USER_OVERRIDE_STARTED_REFUSAL);
        }
        if start < earliest {
            return Some(USER_OVERRIDE_START_IN_PAST_REFUSAL);
        }
    }
    if change
        .ends_at
        .filter(|at| !is_same_minute(*at, ends_at))
        .is_some_and(|end| end < earliest)
    {
        return Some(USER_OVERRIDE_END_IN_PAST_REFUSAL);
    }
    None
}

/// Whether new times hold any time the saved ones did not (`UserOverrideOverlap.addsTime`).
fn adds_time(
    (saved_start, saved_end): (DateTime<Utc>, DateTime<Utc>),
    (next_start, next_end): (DateTime<Utc>, DateTime<Utc>),
) -> bool {
    if next_end <= next_start {
        return false;
    }
    if next_end <= saved_start || next_start >= saved_end {
        return true;
    }
    next_start < saved_start || next_end > saved_end
}

/// An override the overlap check weighs (`UserOverrideTimes`).
#[derive(Debug, Clone)]
struct OverrideTimes {
    id: Option<Uuid>,
    project_id: String,
    away_user_id: String,
    policy_id: Option<String>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

/// A conflicting override, as the overlap check reads it.
#[derive(Debug, Clone)]
struct Conflict {
    id: Uuid,
    away_user_id: Uuid,
    cover_user_id: Option<Uuid>,
    policy_id: Option<Uuid>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    created_at: Option<DateTime<Utc>>,
}

/// A row of the overlap check's read.
type ConflictRow = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

impl Conflict {
    /// Which of two overlapping overrides is used first (`UserOverrideUtil.getPrecedence`):
    /// a policy's own before a global one, one that names who covers before a skip.
    fn precedence(&self) -> u8 {
        (if self.policy_id.is_some() { 0 } else { 2 }) + u8::from(self.cover_user_id.is_none())
    }
}

/// The override of the same person, in the same scope, that `candidate` overlaps - the one used
/// first where they overlap (`refuseOverlap`, `UserOverrideOverlap.compareUse`) - or none.
async fn overlap_of(pool: &PgPool, candidate: &OverrideTimes) -> Result<Option<Conflict>, DbError> {
    let (Ok(project), Ok(away)) = (
        Uuid::parse_str(&candidate.project_id),
        Uuid::parse_str(&candidate.away_user_id),
    ) else {
        return Ok(None);
    };
    let policy = candidate
        .policy_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let rows: Vec<ConflictRow> = sqlx::query_as(
        r#"SELECT "_id", "overrideUserId", "routeAlertsToUserId", "onCallDutyPolicyId",
               "startsAt", "endsAt", "createdAt"
           FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1 AND "overrideUserId" = $2
             AND "onCallDutyPolicyId" IS NOT DISTINCT FROM $3
             AND "startsAt" < $4 AND "endsAt" > $5
             AND ($6::uuid IS NULL OR "_id" <> $6)
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC, "createdAt" ASC
           LIMIT $7"#,
    )
    .bind(project)
    .bind(away)
    .bind(policy)
    .bind(candidate.ends_at)
    .bind(candidate.starts_at)
    .bind(candidate.id)
    .bind(OVERLAP_CONFLICTS_READ)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let mut conflicts: Vec<Conflict> = rows
        .into_iter()
        .map(
            |(id, away_user_id, cover_user_id, policy_id, starts_at, ends_at, created_at)| {
                Conflict {
                    id,
                    away_user_id,
                    cover_user_id,
                    policy_id,
                    starts_at,
                    ends_at,
                    created_at,
                }
            },
        )
        .collect();
    conflicts.sort_by(|a, b| {
        a.precedence()
            .cmp(&b.precedence())
            .then(a.starts_at.cmp(&b.starts_at))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.to_string().cmp(&b.id.to_string()))
    });
    Ok(conflicts.into_iter().next())
}

/// A person as `name_in_project` reads them: their name and address, whether they are a member
/// of the project, and the name and address their oldest open invitation was sent to.
type PersonInProject = (
    Option<String>,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
);

/// A person, as an overlap refusal names them (`PendingInviteeProfiles.getNameInProject`):
/// someone only invited by the name typed for them, else their address; a member by their name,
/// else their address; "Someone else" for nobody.
async fn name_in_project(pool: &PgPool, project_id: Uuid, user_id: Uuid) -> String {
    let row: Option<PersonInProject> =
        sqlx::query_as(
            r#"SELECT u."name", u."email",
                   EXISTS (SELECT 1 FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL),
                   (SELECT m."inviteeName" FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND COALESCE(m."hasAcceptedInvitation", false) = false AND m."deletedAt" IS NULL
                       ORDER BY m."createdAt" ASC LIMIT 1),
                   (SELECT m."inviteeEmail" FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND COALESCE(m."hasAcceptedInvitation", false) = false AND m."deletedAt" IS NULL
                       ORDER BY m."createdAt" ASC LIMIT 1)
               FROM "User" u WHERE u."_id" = $2"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    let Some((name, email, is_member, invitee_name, invitee_email)) = row else {
        return "Someone else".to_string();
    };
    let trim = |value: Option<String>| {
        value
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let email = trim(email);
    let named = if !is_member && (invitee_name.is_some() || invitee_email.is_some()) {
        trim(invitee_name).or(trim(invitee_email)).or(email)
    } else {
        trim(name).or(email)
    };
    named.unwrap_or_else(|| "Someone else".to_string())
}

/// The refusal of an override that overlaps `conflict` (`getOverlapRefusal`): who is away, who
/// covers them in it, and when - in the caller's own time zone and clock, or in UTC - then what
/// to do about it.
async fn overlap_refusal(pool: &PgPool, conflict: &Conflict, props: &InteractionProps) -> String {
    let project = props
        .tenant_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .unwrap_or_default();
    let away = name_in_project(pool, project, conflict.away_user_id).await;
    let cover = match conflict.cover_user_id {
        Some(cover) => Some(name_in_project(pool, project, cover).await),
        None => None,
    };
    let caller: Option<(Option<String>, Option<String>)> = match props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        Some(user) => {
            sqlx::query_as(r#"SELECT "timezone", "clockFormat" FROM "User" WHERE "_id" = $1"#)
                .bind(user)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
        }
        None => None,
    };
    let (timezone, clock) = caller.unwrap_or_default();
    let timezone = timezone
        .filter(|zone| !zone.trim().is_empty())
        .unwrap_or_else(|| "UTC".to_string());
    let twelve_hour = props.user_id.is_none() || prefers_twelve_hour(clock.as_deref());
    let when = |at: DateTime<Utc>| {
        dates_in_timezones(at, &[timezone.as_str()], twelve_hour)
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let (from, until) = (when(conflict.starts_at), when(conflict.ends_at));
    let sentence = match (conflict.policy_id.is_some(), cover) {
        (true, Some(cover)) => {
            format!("{away} is already covered by {cover} on this policy from {from} to {until}.")
        }
        (true, None) => format!("{away} is already away on this policy from {from} to {until}, with the next person in the rotation covering."),
        (false, Some(cover)) => {
            format!("{away} is already covered by {cover} on every policy from {from} to {until}.")
        }
        (false, None) => format!("{away} is already away on every policy from {from} to {until}, with the next person in the rotation covering."),
    };
    format!("{sentence} {USER_OVERRIDE_CONFLICT_WHAT_TO_DO}")
}

/// Refuses `candidate` when another override of the same person in the same scope overlaps it.
async fn refuse_overlap(
    pool: &PgPool,
    candidate: &OverrideTimes,
    props: &InteractionProps,
) -> Result<(), DbError> {
    match overlap_of(pool, candidate).await? {
        Some(conflict) => Err(DbError::BadData(
            overlap_refusal(pool, &conflict, props).await,
        )),
        None => Ok(()),
    }
}

/// What the hooks of user overrides read and write with.
#[derive(Debug)]
struct UserOverrideHooks {
    pool: Option<PgPool>,
    dashboard_url: DashboardUrl,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    teller: ScheduleChangeTellerRelay,
}

/// An override as a write left it or found it, before the write (`OverrideBeforeEdit`).
#[derive(Debug, Clone)]
struct OverrideBefore {
    id: Uuid,
    project_id: String,
    policy_id: Option<String>,
    away_user_id: String,
    cover_user_id: Option<String>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

/// What `on_before_update` and `on_before_delete` hand on: the overrides as they were, and the
/// locks their times were decided under, held until they are saved.
#[derive(Debug, Default)]
struct OverridesBefore {
    rows: Vec<OverrideBefore>,
    times: TimesHeld,
}

/// The locks the writes of override times take in their projects (Node's `ProjectLimitLock`,
/// `USER_OVERRIDE_TIMES_LIMIT_NAME`): while one is held, no other add, and no edit that moves
/// a time, is decided there.
#[derive(Debug, Default)]
struct TimesHeld(Vec<TimelineStateLock>);

impl TimesHeld {
    /// Takes the lock of each of `projects`, always in one order.
    async fn take(
        pool: Option<&PgPool>,
        projects: impl IntoIterator<Item = String>,
    ) -> Result<Self, DbError> {
        let projects: BTreeSet<String> = projects
            .into_iter()
            .map(|project| project.to_lowercase())
            .collect();
        let mut held = Vec::with_capacity(projects.len());
        for project in projects {
            held.push(TimelineStateLock::acquire(pool, OVERRIDE_TIMES_LOCK, &project).await?);
        }
        Ok(Self(held))
    }

    /// Lets go of them, once what they decided is saved.
    async fn release(self) {
        for lock in self.0 {
            lock.release().await;
        }
    }
}

/// What the lock on a project's override times is held under.
const OVERRIDE_TIMES_LOCK: &str = "OnCallDutyPolicyUserOverride.times";

impl OverrideBefore {
    /// The person away and the one who covers, if anybody does.
    fn people(&self) -> Vec<&str> {
        std::iter::once(self.away_user_id.as_str())
            .chain(self.cover_user_id.as_deref())
            .collect()
    }
}

/// A row of the table, as a write read it.
fn before_of(row: &PgRow) -> Option<OverrideBefore> {
    let text = |column: &str| {
        row.get(column)
            .and_then(read_id)
            .map(|id| id.to_lowercase())
    };
    Some(OverrideBefore {
        id: Uuid::parse_str(&id_of(row, "_id")).ok()?,
        project_id: text("projectId")?,
        policy_id: text("onCallDutyPolicyId"),
        away_user_id: text("overrideUserId")?,
        cover_user_id: text("routeAlertsToUserId"),
        starts_at: row.get("startsAt").and_then(moment_of)?,
        ends_at: row.get("endsAt").and_then(moment_of)?,
    })
}

/// The columns an edit and a delete read of each override.
const BEFORE_COLUMNS: [&str; 7] = [
    "_id",
    "projectId",
    "onCallDutyPolicyId",
    "overrideUserId",
    "routeAlertsToUserId",
    "startsAt",
    "endsAt",
];

impl UserOverrideHooks {
    /// Works out again at once who is on call in the schedules of everybody `overrides` cover,
    /// and tells whoever it changes, then has the reminders look again at all of them
    /// (`refreshRostersForOverrideUser`, `propagateShiftChangeForOverrides`). Without a teller,
    /// the schedules' next hand-off tells it.
    async fn tell_who_is_on_call<'a>(&self, overrides: impl Iterator<Item = &'a OverrideBefore>) {
        let (Some(teller), Some(pool)) = (self.teller.get(), &self.pool) else {
            return;
        };
        let id = |text: &str| Uuid::parse_str(text).ok();
        let mut by_project: BTreeMap<Uuid, OverriddenPeople> = BTreeMap::new();
        for entry in overrides {
            let (Some(project), Some(away)) = (id(&entry.project_id), id(&entry.away_user_id))
            else {
                continue;
            };
            let people = by_project.entry(project).or_default();
            if !people.overridden.contains(&away) {
                people.overridden.push(away);
            }
            if let Some(cover) = entry.cover_user_id.as_deref().and_then(id) {
                if !people.covers.contains(&cover) {
                    people.covers.push(cover);
                }
            }
        }
        let store = PgOnCallStore::new(
            pool.clone(),
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
        );
        let host = self
            .dashboard_url
            .as_str()
            .trim_end_matches("/dashboard")
            .to_string();
        for (project, people) in &by_project {
            teller
                .tell_overrides(&store, &host, *project, people, Utc::now())
                .await;
        }
    }

    /// Posts an override's line to its policy's channels, opened by `author`: `say` is handed
    /// the line as each workspace names its people.
    async fn post_line(
        &self,
        entry: &OverrideBefore,
        author: Option<&str>,
        say: impl Fn(&OverrideLine<'_>, MomentText<'_>) -> MarkdownText + Send + Sync,
    ) {
        let (Some(teller), Some(pool)) = (self.teller.get(), &self.pool) else {
            return;
        };
        let id = |text: &str| Uuid::parse_str(text).ok();
        let (Some(project_id), Some(policy_id), Some(away)) = (
            id(&entry.project_id),
            entry.policy_id.as_deref().and_then(id),
            id(&entry.away_user_id),
        ) else {
            return;
        };
        let people: Vec<Uuid> = std::iter::once(away)
            .chain(entry.cover_user_id.as_deref().and_then(id))
            .collect();
        let (name, link) = self
            .policy_of(&entry.project_id, &policy_id.to_string())
            .await;
        let policy = chat_text::policy(&name, &link, None);
        let cover_not_joined = match &entry.cover_user_id {
            Some(cover) => self.cover_not_joined(&entry.project_id, cover).await,
            None => None,
        };
        teller
            .channels()
            .post_line(
                pool,
                PolicyLine {
                    project_id,
                    policy_id,
                    kind: WorkspaceUpdateKind::Overrides,
                    people: &people,
                    author: author.and_then(id),
                },
                Utc::now(),
                |names, moment| {
                    let Some(person) = names.first() else {
                        return MarkdownText::default();
                    };
                    let line = OverrideLine {
                        policy: &policy,
                        person,
                        cover: names.get(1),
                        cover_not_joined,
                        from: entry.starts_at,
                        until: entry.ends_at,
                    };
                    say(&line, moment)
                },
            )
            .await;
    }

    /// A person, as the policy's feed names them.
    async fn person(&self, service: &PgService, user_id: &str, project_id: &str) -> MarkdownText {
        user_markdown(service, &self.dashboard_url, user_id, Some(project_id))
            .await
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| text_markdown(FEED_NOBODY_NAMED))
    }

    /// The policy's name and its page in the Dashboard.
    async fn policy_of(&self, project_id: &str, policy_id: &str) -> (String, String) {
        let name: Option<String> = match (&self.pool, Uuid::parse_str(policy_id)) {
            (Some(pool), Ok(id)) => {
                sqlx::query_scalar(r#"SELECT "name" FROM "OnCallDutyPolicy" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        let link = self
            .dashboard_url
            .add_route(&format!("/{project_id}/on-call-duty/policies/{policy_id}"));
        (name.unwrap_or_default(), link)
    }

    /// The time zones of `user_ids`, as the policy's feed writes a moment in them.
    async fn timezones_of(&self, user_ids: &[&str]) -> Vec<String> {
        let Some(pool) = &self.pool else {
            return Vec::new();
        };
        let mut zones = Vec::new();
        for user in user_ids {
            let Ok(id) = Uuid::parse_str(user) else {
                continue;
            };
            let zone: Option<Option<String>> =
                sqlx::query_scalar(r#"SELECT "timezone" FROM "User" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten();
            if let Some(zone) = zone.flatten().filter(|zone| !zone.trim().is_empty()) {
                zones.push(zone);
            }
        }
        zones
    }

    /// `at` in each of `zones`, one line each (`getDateAsFormattedStringInMultipleTimezones`).
    fn in_zones(at: DateTime<Utc>, zones: &[String]) -> String {
        let zones: Vec<&str> = zones.iter().map(String::as_str).collect();
        dates_in_timezones(at, &zones, true).join("\n")
    }

    /// Whether `user_id` has only been invited to the project: the cover is paged by nothing
    /// until they join, and whether the invitation names them (`getCoverNotJoined`).
    async fn cover_not_joined(&self, project_id: &str, user_id: &str) -> Option<bool> {
        let pool = self.pool.as_ref()?;
        let (project, user) = (
            Uuid::parse_str(project_id).ok()?,
            Uuid::parse_str(user_id).ok()?,
        );
        let (members, invited_name): (i64, Option<String>) = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                       AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL),
                   (SELECT "inviteeName" FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                       AND COALESCE("hasAcceptedInvitation", false) = false AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC LIMIT 1)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(pool)
        .await
        .ok()?;
        let pending: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                   AND COALESCE("hasAcceptedInvitation", false) = false AND "deletedAt" IS NULL)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(pool)
        .await
        .ok()?;
        (members == 0 && pending).then(|| {
            invited_name
                .map(|name| ou_model_hooks::feed::display_name(Some(&name)))
                .is_some_and(|name| !name.is_empty())
        })
    }

    /// What an override does from when to when, as the policy's feed says it: whom the pages go
    /// to, or - with nobody named to cover - what becomes of the person's turns.
    async fn what_it_does(
        &self,
        project_id: &str,
        away: &MarkdownText,
        cover: Option<(&str, &MarkdownText)>,
        (from, until): (&str, &str),
        spaced: bool,
    ) -> MarkdownText {
        let Some((cover_id, cover)) = cover else {
            return md(
                &[
                    "Nobody is named to cover, so from **",
                    "** to **",
                    "** each of their turns goes to the next person in the rotation, and they are not paged.",
                ],
                &[t(from), t(until)],
            );
        };
        let not_joined = match self.cover_not_joined(project_id, cover_id).await {
            Some(true) => md(
                &[
                    "**",
                    "** hasn't joined the project yet, so nobody is paged in place of **",
                    "** until they do.",
                ],
                &[m(cover), m(away)],
            ),
            Some(false) => md(
                &[
                    "Nobody is paged in place of **",
                    "** until they join the project.",
                ],
                &[m(away)],
            ),
            None => MarkdownText::default(),
        };
        if spaced {
            // The add's words: two spaces before "to", and the sentence on after a space.
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "**  to **",
                    "**. ",
                    "",
                ],
                &[m(cover), t(from), t(until), m(&not_joined)],
            )
        } else if not_joined.is_empty() {
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "** to **",
                    "**.",
                ],
                &[m(cover), t(from), t(until)],
            )
        } else {
            md(
                &[
                    "All alerts will be routed to **",
                    "** from **",
                    "** to **",
                    "**. ",
                    "",
                ],
                &[m(cover), t(from), t(until), m(&not_joined)],
            )
        }
    }

    /// One entry in the policy's feed, from `user_id` when one made the change.
    async fn write_feed(
        &self,
        service: &PgService,
        (project_id, policy_id): (&str, &str),
        event_type: &str,
        markdown: MarkdownText,
        user_id: Option<&str>,
    ) {
        let item = FeedItem {
            record_id: policy_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown.into_string(),
            more_information_in_markdown: None,
            display_color: Some(GRAY_500.to_string()),
            user_id: user_id.map(str::to_string),
            posted_at: None,
            extra: Default::default(),
        };
        let _ = create_feed_item(service, ON_CALL_DUTY_POLICY_FEED, item).await;
    }

    /// The policy's feed and channels hear of an override added (`onCreateSuccess`).
    async fn tell_added(&self, service: &PgService, added: &OverrideBefore, author: Option<&str>) {
        let Some(policy_id) = added.policy_id.as_deref() else {
            return;
        };
        let project_id = added.project_id.as_str();
        let (policy_name, policy_link) = self.policy_of(project_id, policy_id).await;
        let zones = self.timezones_of(&added.people()).await;
        let (from, until) = (
            Self::in_zones(added.starts_at, &zones),
            Self::in_zones(added.ends_at, &zones),
        );
        let away = self.person(service, &added.away_user_id, project_id).await;
        let cover = match &added.cover_user_id {
            Some(cover) => Some(self.person(service, cover, project_id).await),
            None => None,
        };
        let what = self
            .what_it_does(
                project_id,
                &away,
                added.cover_user_id.as_deref().zip(cover.as_ref()),
                (&from, &until),
                true,
            )
            .await;
        let markdown = policy_sentence(
            "🔁 Added a User Override Rule for user **",
            &away,
            (&policy_name, &policy_link),
            what,
        );
        self.write_feed(
            service,
            (project_id, policy_id),
            "UserOverrideAdded",
            markdown,
            author,
        )
        .await;
        self.post_line(added, author, chat_text::override_added)
            .await;
    }
}

/// `mdText`.
fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn m(text: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(text)
}

fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

#[async_trait]
impl ModelHooks for UserOverrideHooks {
    /// An add names who is away, a start before an end, and a cover who is not the person away;
    /// a global one takes a grant over the whole project.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let policy = read_consistent(
            data,
            &["onCallDutyPolicyId", "onCallDutyPolicy"],
            "On-Call Policy",
        )?;
        if policy.is_none() {
            check_global_override_access(&create_by.props, Write::Create)?;
        }
        let at = |column: &str| {
            data.get(column)
                .filter(|value| !ou_model_hooks::js::is_falsy(Some(value)))
        };
        let (Some(starts), Some(ends)) = (at("startsAt"), at("endsAt")) else {
            return refuse(TIMES_REQUIRED);
        };
        match (moment_of(starts), moment_of(ends)) {
            (Some(starts), Some(ends)) if starts < ends => {}
            _ => return refuse(START_BEFORE_END),
        }
        let (away, cover) = people_of_write(data)?;
        let Some(away) = away else {
            return refuse(AWAY_REQUIRED);
        };
        if cover.as_deref() == Some(away.as_str()) {
            return refuse(AWAY_IS_COVER);
        }
        Ok(OnCreate::new(create_by))
    }

    /// Once every permission check has let it through: held to the team rule, and to no overlap
    /// with another override of the same person in the same scope.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &on_create.create_by.data;
        let props = &on_create.create_by.props;
        let policy = read_consistent(
            data,
            &["onCallDutyPolicyId", "onCallDutyPolicy"],
            "On-Call Policy",
        )?
        .map(|id| id.to_lowercase());
        let (away, cover) = people_of_write(data)?;
        let candidate = OverridePeople {
            id: None,
            policy_id: policy.clone(),
            away_user_id: away.clone(),
            cover_user_id: cover.clone(),
        };
        check_team_access(
            ctx,
            Write::Create,
            props,
            &[candidate],
            (None, None),
            &Reach::Create {
                policy_id: policy.as_deref(),
            },
        )
        .await?;
        let project = data
            .get("projectId")
            .and_then(read_id)
            .or_else(|| props.tenant_id.clone());
        if let (Some(pool), Some(project), Some(away), Some(starts), Some(ends)) = (
            &self.pool,
            project,
            away,
            data.get("startsAt").and_then(moment_of),
            data.get("endsAt").and_then(moment_of),
        ) {
            let times = TimesHeld::take(Some(pool), [project.clone()]).await?;
            refuse_overlap(
                pool,
                &OverrideTimes {
                    id: None,
                    project_id: project,
                    away_user_id: away,
                    policy_id: policy,
                    starts_at: starts,
                    ends_at: ends,
                },
                props,
            )
            .await?;
            on_create.carry_forward = CarryForward::new(times);
        }
        Ok(())
    }

    /// An override added: told in its policy's feed and channels, and who is on call worked out
    /// again at once.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(times) = on_create.carry_forward.take::<TimesHeld>() {
            times.release().await;
        }
        if let Some(added) = before_of(&created) {
            let author = created.get("createdByUserId").and_then(read_id);
            self.tell_added(ctx.service, &added, author.as_deref())
                .await;
            self.tell_who_is_on_call(std::iter::once(&added)).await;
        }
        Ok(created)
    }

    /// An edit is held to the overrides it writes as they are now: a global one takes a grant
    /// over the whole project, the team rule, what may change of an override and when, and no
    /// overlap from the time it adds.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let read = columns(&BEFORE_COLUMNS);
        let mut rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &read)
            .await?;
        // A time is moved with the project's override times held, read again under the hold.
        let moves = TimesChange::of(&update_by.data);
        let mut times = TimesHeld::default();
        if moves.starts_at.is_some() || moves.ends_at.is_some() {
            let projects: Vec<String> = rows
                .iter()
                .filter_map(|row| row.get("projectId").and_then(read_id))
                .collect();
            times = TimesHeld::take(self.pool.as_ref(), projects).await?;
            rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &read)
                .await?;
        }
        if rows
            .iter()
            .any(|row| row.get("onCallDutyPolicyId").and_then(read_id).is_none())
        {
            check_global_override_access(&update_by.props, Write::Update)?;
        }
        let (sent_away, sent_cover) = people_of_write(&update_by.data)?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(&id_of(row, "_id")).ok())
            .collect();
        let overrides: Vec<OverridePeople> = rows.iter().map(OverridePeople::of_row).collect();
        check_team_access(
            ctx,
            Write::Update,
            &update_by.props,
            &overrides,
            (sent_away.as_deref(), sent_cover.as_deref()),
            &Reach::Rows {
                write: Write::Update,
                ids: &ids,
                data: Some(&update_by.data),
            },
        )
        .await?;
        let before: Vec<OverrideBefore> = rows.iter().filter_map(before_of).collect();
        self.check_edit(&mut update_by, &before, sent_cover.as_deref())
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(OverridesBefore {
                rows: before,
                times,
            }),
        ))
    }

    /// An override edited: told in its policy's feed and channels, and who is on call worked out
    /// again at once - in the schedules of whoever was away before it too.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let before = on_update
            .carry_forward
            .take::<OverridesBefore>()
            .unwrap_or_default();
        before.times.release().await;
        let author = on_update.update_by.props.user_id.clone();
        let read = columns(&BEFORE_COLUMNS);
        let mut named = before.rows.clone();
        for id in updated_ids {
            let Some(after) = ctx
                .service
                .find_one_by_id(ctx.table, *id, Some(&read), &InteractionProps::root())
                .await?
                .as_ref()
                .and_then(before_of)
            else {
                continue;
            };
            if let Some(was) = before.rows.iter().find(|entry| entry.id == *id) {
                self.tell_changed(ctx.service, was, &after, author.as_deref())
                    .await;
            }
            named.push(after);
        }
        self.tell_who_is_on_call(named.iter()).await;
        Ok(())
    }

    /// A delete is held to the overrides it removes as they are now: a global one takes a grant
    /// over the whole project, and the team rule.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&BEFORE_COLUMNS))
            .await?;
        if rows
            .iter()
            .any(|row| row.get("onCallDutyPolicyId").and_then(read_id).is_none())
        {
            check_global_override_access(&delete_by.props, Write::Delete)?;
        }
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(&id_of(row, "_id")).ok())
            .collect();
        let overrides: Vec<OverridePeople> = rows.iter().map(OverridePeople::of_row).collect();
        check_team_access(
            ctx,
            Write::Delete,
            &delete_by.props,
            &overrides,
            (None, None),
            &Reach::Rows {
                write: Write::Delete,
                ids: &ids,
                data: None,
            },
        )
        .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(OverridesBefore {
                rows: rows.iter().filter_map(before_of).collect(),
                times: TimesHeld::default(),
            }),
        ))
    }

    /// The overrides removed: each told in its policy's feed and channels, and who is on call
    /// worked out again at once.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut removed = on_delete
            .carry_forward
            .take::<OverridesBefore>()
            .unwrap_or_default()
            .rows;
        removed.retain(|entry| deleted_ids.contains(&entry.id));
        let author = on_delete.delete_by.props.user_id.clone();
        for entry in &removed {
            self.tell_removed(ctx.service, entry, author.as_deref())
                .await;
        }
        self.tell_who_is_on_call(removed.iter()).await;
        Ok(())
    }
}

impl UserOverrideHooks {
    /// Holds an edit of `rows` to what may change, at the minute it is made (`checkEdit`): a
    /// time is moved, never taken away; nothing of one that has ended; no start that has
    /// passed; no time to the past; an end after the start; a cover who is not the person away;
    /// and no overlap from the time it adds. A time sent back as it is - to the minute, for
    /// every override the edit changes - is left as it was saved.
    async fn check_edit(
        &self,
        update_by: &mut UpdateBy,
        rows: &[OverrideBefore],
        cover: Option<&str>,
    ) -> Result<(), DbError> {
        for key in ["startsAt", "endsAt"] {
            if update_by
                .data
                .get(key)
                .is_some_and(|value| ou_model_hooks::js::is_falsy(Some(value)))
            {
                return refuse(TIME_TAKEN_AWAY);
            }
        }
        let change = TimesChange::of(&update_by.data);
        let now = Utc::now();
        for row in rows {
            if let Some(refusal) = edit_refusal((row.starts_at, row.ends_at), change, now) {
                return refuse(refusal);
            }
            let next = (
                change.starts_at.unwrap_or(row.starts_at),
                change.ends_at.unwrap_or(row.ends_at),
            );
            if next.0 >= next.1 {
                return refuse(END_AFTER_START);
            }
            if cover.is_some_and(|cover| cover.eq_ignore_ascii_case(&row.away_user_id)) {
                return refuse(COVERS_THEMSELVES);
            }
            if let (Some(pool), true) = (&self.pool, adds_time((row.starts_at, row.ends_at), next))
            {
                refuse_overlap(
                    pool,
                    &OverrideTimes {
                        id: Some(row.id),
                        project_id: row.project_id.clone(),
                        away_user_id: row.away_user_id.clone(),
                        policy_id: row.policy_id.clone(),
                        starts_at: next.0,
                        ends_at: next.1,
                    },
                    &update_by.props,
                )
                .await?;
            }
        }
        for (key, sent) in [("startsAt", change.starts_at), ("endsAt", change.ends_at)] {
            let Some(sent) = sent else {
                continue;
            };
            let unchanged = !rows.is_empty()
                && rows.iter().all(|row| {
                    let saved = if key == "startsAt" {
                        row.starts_at
                    } else {
                        row.ends_at
                    };
                    is_same_minute(sent, saved)
                });
            if unchanged {
                update_by.data.remove(key);
            }
        }
        Ok(())
    }

    /// The policy's feed and channels hear what an edit changed of an override
    /// (`addChangedFeedItem`).
    async fn tell_changed(
        &self,
        service: &PgService,
        before: &OverrideBefore,
        after: &OverrideBefore,
        author: Option<&str>,
    ) {
        let Some(policy_id) = before.policy_id.as_deref() else {
            return;
        };
        let cover_changed = before.cover_user_id != after.cover_user_id;
        let start_changed = before.starts_at != after.starts_at;
        let end_changed = before.ends_at != after.ends_at;
        if !cover_changed && !start_changed && !end_changed {
            return;
        }
        let project_id = before.project_id.as_str();
        let (policy_name, policy_link) = self.policy_of(project_id, policy_id).await;
        let zones = self
            .timezones_of(
                &std::iter::once(before.away_user_id.as_str())
                    .chain(after.cover_user_id.as_deref())
                    .collect::<Vec<_>>(),
            )
            .await;
        let (from, until) = (
            Self::in_zones(after.starts_at, &zones),
            Self::in_zones(after.ends_at, &zones),
        );
        let away = self.person(service, &before.away_user_id, project_id).await;
        let cover = match &after.cover_user_id {
            Some(cover) => Some(self.person(service, cover, project_id).await),
            None => None,
        };
        let what = self
            .what_it_does(
                project_id,
                &away,
                after.cover_user_id.as_deref().zip(cover.as_ref()),
                (&from, &until),
                false,
            )
            .await;
        let mut changes: Vec<MarkdownText> = Vec::new();
        if cover_changed {
            changes.push(match &before.cover_user_id {
                Some(was) => {
                    let was = self.person(service, was, project_id).await;
                    md(&["who covers (it was **", "**)"], &[m(&was)])
                }
                None => md(
                    &["who covers (it was the next person in the rotation)"],
                    &[],
                ),
            });
        }
        if start_changed {
            let was = Self::in_zones(before.starts_at, &zones);
            changes.push(md(&["when it starts (it was **", "**)"], &[t(&was)]));
        }
        if end_changed {
            let was = Self::in_zones(before.ends_at, &zones);
            changes.push(md(&["when it ends (it was **", "**)"], &[t(&was)]));
        }
        let change_args: Vec<MarkdownArg<'_>> = changes.iter().map(MarkdownArg::Markdown).collect();
        let changed = FeedMarkdown::join(&change_args, "; ");
        let markdown = policy_sentence(
            "✏️ Changed a User Override Rule for user **",
            &away,
            (&policy_name, &policy_link),
            md(&["", " Changed: ", "."], &[m(&what), m(&changed)]),
        );
        self.write_feed(
            service,
            (project_id, policy_id),
            "UserOverrideChanged",
            markdown,
            author,
        )
        .await;
        // The channels hear the override as it is now; what it was stays in the feed.
        self.post_line(after, author, chat_text::override_changed)
            .await;
    }

    /// The policy's feed and channels hear of an override removed.
    async fn tell_removed(
        &self,
        service: &PgService,
        before: &OverrideBefore,
        author: Option<&str>,
    ) {
        let Some(policy_id) = before.policy_id.as_deref() else {
            return;
        };
        let project_id = before.project_id.as_str();
        let (policy_name, policy_link) = self.policy_of(project_id, policy_id).await;
        let away = self.person(service, &before.away_user_id, project_id).await;
        let markdown = policy_sentence(
            "❌ Removed a User Override Rule for user **",
            &away,
            (&policy_name, &policy_link),
            md(&["All alerts will be routed back to **", "**"], &[m(&away)]),
        );
        self.write_feed(
            service,
            (project_id, policy_id),
            "UserOverrideRemoved",
            markdown,
            author,
        )
        .await;
        self.post_line(before, author, |line, _| {
            chat_text::override_removed(line.policy, line.person)
        })
        .await;
    }
}

/// "<lead><person>** for the [On-Call Policy <name>](<link>). <rest>", as the policy's feed
/// writes each entry about an override.
fn policy_sentence(
    lead: &str,
    person: &MarkdownText,
    (policy_name, policy_link): (&str, &str),
    rest: MarkdownText,
) -> MarkdownText {
    md(
        &[lead, "** for the [On-Call Policy ", "](", "). ", ""],
        &[m(person), t(policy_name), t(policy_link), m(&rest)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, hour, minute, second)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn an_edit_moves_no_time_of_an_override_over_nor_a_start_that_passed_nor_to_the_past() {
        let now = at(12, 0, 30);
        let under_way = (at(11, 0, 0), at(13, 0, 0));
        let later = (at(14, 0, 0), at(15, 0, 0));
        let over = (at(9, 0, 0), at(10, 0, 0));
        let change = |starts_at: Option<DateTime<Utc>>, ends_at: Option<DateTime<Utc>>| {
            TimesChange { starts_at, ends_at }
        };
        assert_eq!(
            edit_refusal(over, change(None, Some(at(16, 0, 0))), now),
            Some(USER_OVERRIDE_ENDED_REFUSAL)
        );
        assert_eq!(
            edit_refusal(under_way, change(Some(at(12, 30, 0)), None), now),
            Some(USER_OVERRIDE_STARTED_REFUSAL)
        );
        // The start sent back within its minute is no move.
        assert_eq!(
            edit_refusal(under_way, change(Some(at(11, 0, 40)), None), now),
            None
        );
        assert_eq!(
            edit_refusal(later, change(Some(at(11, 59, 0)), None), now),
            Some(USER_OVERRIDE_START_IN_PAST_REFUSAL)
        );
        assert_eq!(
            edit_refusal(later, change(Some(at(12, 0, 0)), None), now),
            None
        );
        assert_eq!(
            edit_refusal(under_way, change(None, Some(at(11, 30, 0))), now),
            Some(USER_OVERRIDE_END_IN_PAST_REFUSAL)
        );
        assert_eq!(
            edit_refusal(under_way, change(None, Some(at(12, 0, 0))), now),
            None
        );
    }

    #[test]
    fn only_new_time_can_make_an_overlap() {
        let saved = (at(10, 0, 0), at(12, 0, 0));
        assert!(!adds_time(saved, (at(10, 30, 0), at(11, 0, 0))));
        assert!(!adds_time(saved, saved));
        assert!(adds_time(saved, (at(9, 0, 0), at(12, 0, 0))));
        assert!(adds_time(saved, (at(10, 0, 0), at(13, 0, 0))));
        assert!(adds_time(saved, (at(13, 0, 0), at(14, 0, 0))));
        assert!(!adds_time(saved, (at(14, 0, 0), at(13, 0, 0))));
    }

    #[test]
    fn a_global_override_takes_a_grant_over_the_whole_project() -> Result<(), DbError> {
        let project = "11111111-1111-4111-8111-111111111111";
        let props_with = |rows: Vec<UserPermission>| {
            let mut props =
                InteractionProps::for_user("22222222-2222-4222-8222-222222222222", Some(project));
            props.user_tenant_access_permission.insert(
                project.to_string(),
                ou_db_pg::UserTenantAccessPermission {
                    permissions: rows,
                    is_sso_sign_in_awaited: false,
                },
            );
            props
        };
        let wide = props_with(vec![UserPermission::allow(
            "CreateOnCallDutyPolicyUserOverride",
        )]);
        assert!(may_change_global(&wide, Write::Create)?);
        let mut labelled = UserPermission::allow("CreateOnCallDutyPolicyUserOverride");
        labelled.label_ids = vec!["33333333-3333-4333-8333-333333333333".to_string()];
        let narrow = props_with(vec![labelled]);
        assert!(!may_change_global(&narrow, Write::Create)?);
        assert_eq!(
            check_global_override_access(&narrow, Write::Delete),
            Err(DbError::NotAuthorized(
                GLOBAL_USER_OVERRIDE_DELETE_REFUSAL.to_string()
            ))
        );
        Ok(())
    }
}
