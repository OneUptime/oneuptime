//! Global and team access checks for user overrides (`GlobalUserOverrideAccess`,
//! `UserOverrideTeamAccess`, `add_access`, `end_override_now`).

use super::*;

/// A write of overrides, as the access rules ask about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Write {
    Create,
    Update,
    Delete,
}

impl Write {
    pub(super) fn request_type(self) -> DatabaseRequestType {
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
pub(super) fn may_change_global(props: &InteractionProps, write: Write) -> Result<bool, DbError> {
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
pub(super) fn check_global_override_access(
    props: &InteractionProps,
    write: Write,
) -> Result<(), DbError> {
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
pub(super) fn is_refusal(error: &DbError) -> bool {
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
pub(super) fn props_without(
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OverridePeople {
    /// Its id; none for one being added.
    pub(super) id: Option<String>,
    /// Where it applies.
    pub(super) scope: Scope,
    pub(super) away_user_id: Option<String>,
    /// None for a skip: the rotation covers.
    pub(super) cover_user_id: Option<String>,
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
    pub(super) fn of_row(row: &PgRow) -> Self {
        let id_in = |column: &str| {
            row.get(column)
                .and_then(read_id)
                .map(|id| id.to_lowercase())
        };
        Self {
            id: id_in("_id"),
            scope: Scope::of_row(row),
            away_user_id: id_in("overrideUserId"),
            cover_user_id: id_in("routeAlertsToUserId"),
        }
    }
}

/// The people a write names, under either name of each column (`readOverridePeople`).
pub(super) fn people_of_write(data: &PgRow) -> Result<(Option<String>, Option<String>), DbError> {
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
pub(super) enum Reach<'a> {
    /// An add in `scope`.
    Create { scope: &'a Scope },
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
        Reach::Create { scope } => may_caller_add(ctx, scope, props).await.map(|may| {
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

/// Whether `props` may add an override in `scope` (`mayCallerAdd`): the table's and the columns'
/// create checks, the scope of the caller's grants over the schedule or the policy, and - for a
/// global one - a grant over the whole project.
async fn may_caller_add(
    ctx: HookContext<'_>,
    scope: &Scope,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let now = Utc::now();
    let mut row = Map::new();
    if let Some(project) = props.tenant_id.as_deref() {
        row.insert("projectId".to_string(), json!(project));
    }
    if let Some((column, id)) = scope.columns() {
        row.insert(column.to_string(), json!(id));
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
    Ok(*scope != Scope::Global || may_change_global(props, Write::Create)?)
}

/// Where the caller may add an override (`UserOverrideAddAccess`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AddAccess {
    /// Whether they may add a global one.
    pub(crate) global: bool,
    /// The policies they may add one on, of those asked about.
    pub(crate) policy_ids: Vec<String>,
    /// The schedules they may add one on, of those asked about.
    pub(crate) schedule_ids: Vec<String>,
}

/// Where the caller may add an override, asked without adding one (`getAddAccess`): on each of
/// `policy_ids` and of `schedule_ids`, and globally, by an add's own checks.
pub(crate) async fn add_access(
    service: &PgService,
    policy_ids: &[String],
    schedule_ids: &[String],
    props: &InteractionProps,
) -> Result<AddAccess, DbError> {
    let ctx = HookContext {
        service,
        table: table("OnCallDutyPolicyUserOverride")?,
    };
    let may = |scope: Scope| async move {
        match may_caller_add(ctx, &scope, props).await {
            Err(error) if is_refusal(&error) => Ok(false),
            other => other,
        }
    };
    let mut access = AddAccess {
        global: may(Scope::Global).await?,
        ..AddAccess::default()
    };
    for policy_id in policy_ids {
        if may(Scope::Policy(policy_id.clone())).await? {
            access.policy_ids.push(policy_id.clone());
        }
    }
    let read = schedules_read(service, schedule_ids, props).await?;
    for schedule_id in schedule_ids.iter().filter(|id| read.contains(*id)) {
        if may(Scope::Schedule(schedule_id.clone())).await? {
            access.schedule_ids.push(schedule_id.clone());
        }
    }
    Ok(access)
}

/// Of `schedule_ids`, those the caller reads: nobody adds an override on another.
async fn schedules_read<'a>(
    service: &PgService,
    schedule_ids: &'a [String],
    props: &InteractionProps,
) -> Result<HashSet<&'a String>, DbError> {
    let asked: HashMap<Uuid, &String> = schedule_ids
        .iter()
        .filter_map(|id| Some((Uuid::parse_str(id).ok()?, id)))
        .collect();
    if asked.is_empty() {
        return Ok(HashSet::new());
    }
    let ids: Vec<Uuid> = asked.keys().copied().collect();
    let schedules = table("OnCallDutyPolicySchedule")?;
    match service.readable_ids(schedules, &ids, props).await {
        Err(error) if is_refusal(&error) => Ok(HashSet::new()),
        read => Ok(read?
            .iter()
            .filter_map(|id| asked.get(id).copied())
            .collect()),
    }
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
    let text = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let mut data = Map::new();
    data.insert("endsAt".to_string(), text(ends_at));
    let mut update_by = UpdateBy::by_id(id, data, props.clone());
    update_by
        .misc_data_props
        .insert(END_NOW_PRESSED_AT.to_string(), text(now));
    let ended = service.update_by(table, update_by).await?;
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
    let select = columns(&["_id", "onCallDutyPolicyScheduleId", "onCallDutyPolicyId"]);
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
        .filter(|row| row.scope != Scope::Global || may_change_global)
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
pub(super) async fn check_team_access(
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
    // narrowed to labels or to what is owned those on the schedules and policies its rows reach.
    let mut teams_by_override: HashMap<String, Vec<String>> = limited
        .iter()
        .map(|override_| (override_.key(), Vec::new()))
        .collect();
    for (team_id, is_project_wide) in team_grants(&held, USER_OVERRIDE_TEAM_PERMISSION) {
        let keys: Vec<String> = if is_project_wide {
            limited.iter().map(|override_| override_.key()).collect()
        } else {
            let on_something: Vec<&&OverridePeople> = limited
                .iter()
                .filter(|override_| override_.scope != Scope::Global)
                .collect();
            if on_something.is_empty() {
                Vec::new()
            } else {
                let only_this_team = props_without(props, |row| {
                    row.permission == USER_OVERRIDE_TEAM_PERMISSION
                        && row.team_id.as_deref().map(str::to_lowercase).as_deref()
                            != Some(team_id.as_str())
                });
                let reached = reached(ctx, reach, &only_this_team).await?;
                on_something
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
