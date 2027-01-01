//! TeamPermissionHooks and MonitorTemplateHooks.

use super::*;
use ou_db_pg::{unwrap_typed_wire_scalar, weighed_permissions, PermissionScope};
use ou_model_hooks::monitor_steps;
use ou_model_hooks::saved_monitor_steps::{
    complete_steps_of_new_template, complete_steps_of_templates,
};
use ou_wire::LIMIT_MAX;

/// Advisory-locked transactional uniqueness check for `(teamId, permission)` on
/// `TeamPermission` (#21704).
#[derive(Debug)]
struct UniqueTeamPermissionLimit {
    team_id: Uuid,
    project_id: Uuid,
    permission: String,
    is_block: bool,
    has_labels: bool,
    lock_key: String,
}

impl UniqueTeamPermissionLimit {
    fn new(
        team_id: Uuid,
        project_id: Uuid,
        permission: String,
        is_block: bool,
        has_labels: bool,
    ) -> Self {
        let lock_key = format!("team-permission:{team_id}:{permission}");
        Self {
            team_id,
            project_id,
            permission,
            is_block,
            has_labels,
            lock_key,
        }
    }
}

#[async_trait]
impl ou_db_pg::hooks::create_limit::CreateLimit for UniqueTeamPermissionLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut sqlx::PgConnection) -> Result<(), DbError> {
        let same: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "TeamPermission"
               WHERE "teamId" = $1
                 AND "projectId" = $2
                 AND "permission" = $3
                 AND COALESCE("isBlockPermission", false) = $4
                 AND "teamCustomRoleId" IS NULL
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(self.team_id)
        .bind(self.project_id)
        .bind(&self.permission)
        .bind(self.is_block)
        .fetch_optional(&mut *connection)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if same.is_some() {
            return Err(DbError::BadData(
                "This permission is already assigned to this team.".to_string(),
            ));
        }
        if self.has_labels {
            let other_has_labels: Option<i32> = sqlx::query_scalar(
                r#"SELECT 1 FROM "TeamPermission" tp
                   WHERE tp."teamId" = $1
                     AND tp."projectId" = $2
                     AND tp."permission" = $3
                     AND COALESCE(tp."isBlockPermission", false) = $4
                     AND tp."teamCustomRoleId" IS NULL
                     AND tp."deletedAt" IS NULL
                     AND EXISTS (
                         SELECT 1 FROM "TeamPermissionLabel" tpl
                         WHERE tpl."teamPermissionId" = tp."_id"
                     )
                   LIMIT 1"#,
            )
            .bind(self.team_id)
            .bind(self.project_id)
            .bind(&self.permission)
            .bind(!self.is_block)
            .fetch_optional(connection)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if other_has_labels.is_some() {
                let kind = if !self.is_block { "block" } else { "allow" };
                return Err(DbError::BadData(format!(
                    "Restriction labels are already assigned to this permission in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} permission"
                )));
            }
        }
        Ok(())
    }
}

/// `TeamPermission`'s hooks: enforces `Team.isPermissionsEditable` and invalidates cached
/// project permission snapshots for members of any affected team whenever team permissions
/// are added, updated, or deleted (`TeamPermissionService`).
#[derive(Debug, Clone, Default)]
pub struct TeamPermissionHooks {
    pub(super) permissions: PermissionRefreshRelay,
}

impl TeamPermissionHooks {
    /// Builds `TeamPermissionHooks` wired to `permissions`.
    pub fn new(permissions: PermissionRefreshRelay) -> Self {
        Self { permissions }
    }

    pub(super) async fn invalidate_team_members(
        &self,
        ctx: HookContext<'_>,
        project_teams: &[(String, String)],
    ) {
        let Some(tm_table) = find_table("TeamMember") else {
            return;
        };
        let mut owned_pairs: Vec<(String, String)> = Vec::new();
        let mut seen_teams: HashSet<(String, String)> = HashSet::new();
        for (project_id, team_id) in project_teams {
            let key = (
                project_id.to_ascii_lowercase(),
                team_id.to_ascii_lowercase(),
            );
            if !seen_teams.insert(key) {
                continue;
            }
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(project_id.clone()));
            q.insert("teamId".to_string(), Value::String(team_id.clone()));
            let mut select = Map::new();
            select.insert("userId".to_string(), Value::Bool(true));
            let members = ctx
                .service
                .find_by(
                    tm_table,
                    q,
                    Some(&select),
                    None,
                    0,
                    10_000,
                    &InteractionProps::root(),
                    false,
                )
                .await;
            match members {
                Ok(found) => {
                    for row in found.rows {
                        if let Some(uid) = row.get("userId").and_then(ou_db_pg::relation_id::read) {
                            owned_pairs.push((uid, project_id.clone()));
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, project_id, team_id, "Who is on a team could not be read after its permissions changed; what everybody in the project may do is read again.");
                    self.permissions
                        .forget_permissions_of_everyone_in(project_id)
                        .await;
                }
            }
        }
        if !owned_pairs.is_empty() {
            let refs: Vec<(&str, &str)> = owned_pairs
                .iter()
                .map(|(uid, pid)| (uid.as_str(), pid.as_str()))
                .collect();
            self.permissions.forget_permissions_in_projects(&refs).await;
        }
    }
}

/// The ids of the labels a write sends, lower-cased.
pub(super) fn labels_written(labels: Option<&Value>) -> Vec<String> {
    labels
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// The labels of a stored row, as a relation read returns them.
pub(super) fn stored_labels(row: &PgRow) -> Vec<String> {
    labels_written(row.get("labels"))
}

/// The scope a row holds once a write of `scope` is stored: what it says, plain or as a typed
/// value, and All, the column's default, for nothing. `unnamed` is the one of a row whose write
/// does not name a scope.
fn scope_written(
    scope: Option<&Value>,
    unnamed: Option<PermissionScope>,
) -> Result<Option<PermissionScope>, DbError> {
    let Some(scope) = scope else {
        return Ok(unnamed);
    };
    let scope = unwrap_typed_wire_scalar(scope)?;
    Ok(grant_ceiling::scope_of(Some(&scope)).or(Some(PermissionScope::All)))
}

pub(super) fn is_block_row(row: &PgRow) -> bool {
    row.get("isBlockPermission").and_then(Value::as_bool) == Some(true)
}

/// The team `team_id` of `project_id`, read as OneUptime: none when the id names a team of
/// another project, or none.
pub(super) async fn team_of_project(
    ctx: &HookContext<'_>,
    team_id: &str,
    project_id: &str,
) -> Result<Option<PgRow>, DbError> {
    let teams = find_table("Team")
        .ok_or_else(|| DbError::Database("The Team table is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(team_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    select.insert("isPermissionsEditable".to_string(), Value::Bool(true));
    Ok(ctx
        .service
        .find_by(
            teams,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows
        .into_iter()
        .next())
}

/// The team's own rows - not its custom roles' copies - of `permission`, of one kind.
pub(super) async fn own_team_rows(
    ctx: &HookContext<'_>,
    team_id: &str,
    project_id: &str,
    permission: &str,
    is_block: bool,
) -> Result<Vec<PgRow>, DbError> {
    let permissions = find_table("TeamPermission").ok_or_else(|| {
        DbError::Database("The TeamPermission table is not in the schema.".to_string())
    })?;
    let query = json!({
        "teamId": team_id, "projectId": project_id, "permission": permission,
        "isBlockPermission": is_block, "teamCustomRoleId": { "_type": "IsNull" },
    });
    let select = json!({ "_id": true, "isBlockPermission": true, "labels": { "_id": true } });
    Ok(ctx
        .service
        .find_by(
            permissions,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows)
}

/// A team's copy of a custom role's permission is the role's (Node's `assertNoRoleCopies`):
/// changed and removed through the role, or by taking the role from the team, never on its
/// own. Only OneUptime's own writes touch one.
pub(super) fn assert_no_team_role_copies(
    rows: &[PgRow],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let copy = rows.iter().find(|row| {
        row.get("teamCustomRoleId")
            .and_then(relation_id::read)
            .is_some()
            || row
                .get("customRoleId")
                .and_then(relation_id::read)
                .is_some()
    });
    match copy {
        Some(copy) => Err(DbError::BadData(
            grant_ceiling::team_role_copy_change_refused_message(
                copy.get("customRole")
                    .and_then(|role| role.get("name"))
                    .and_then(Value::as_str),
                copy.get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
        )),
        None => Ok(()),
    }
}

pub(super) struct TeamPermissionTeamsCarry(Vec<(String, String)>);

#[async_trait]
impl ModelHooks for TeamPermissionHooks {
    /// Node's `TeamPermissionService.onBeforeCreate`: the team, the project and the permission
    /// are given; the permission is one the team's picker offers; the team is the request's
    /// project's, its permissions can be changed, and the giver could give the row themselves
    /// (the grant ceiling); a permission once per team and kind, and labels on one kind only.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = create_by.props.clone();
        let team_id = relation_id::read_consistent(&create_by.data, &["teamId", "team"], "Team")?
            .ok_or_else(|| {
            DbError::BadData("Team Id is required to create permission".to_string())
        })?;
        let project_id =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?
                .or_else(|| props.normalized_tenant_id())
                .ok_or_else(|| {
                    DbError::BadData("Project Id is required to create permission".to_string())
                })?;
        let permission = create_by
            .data
            .get("permission")
            .cloned()
            .unwrap_or(Value::Null);
        let permission_text = match &permission {
            Value::String(text) if !text.is_empty() => text.clone(),
            Value::Null | Value::Bool(false) | Value::String(_) => {
                return Err(DbError::BadData(
                    "Permission is required to create permission".to_string(),
                ))
            }
            _ => String::new(),
        };
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &props,
            grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
        )?;
        // Refused before anything is read: whatever the team, it may not hold it.
        if !props.is_root {
            if let Some(problem) =
                grant_ceiling::tenant_permission_problem(&permission, PermissionHolder::Team)
            {
                return Err(DbError::BadData(problem));
            }
        }
        relation_id::stamp(&mut create_by.data, &["teamId", "team"], Some(&team_id));
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );

        // The team and the project together: a team id of another project attaches nothing.
        let team = team_of_project(&ctx, &team_id, &project_id)
            .await?
            .ok_or_else(|| DbError::BadData("Invalid Team ID".to_string()))?;
        if !props.is_root
            && team.get("isPermissionsEditable").and_then(Value::as_bool) == Some(false)
        {
            return Err(DbError::BadData(
                "You cannot create new permissions for this team because this team is not editable"
                    .to_string(),
            ));
        }
        let labels = labels_written(create_by.data.get("labels"));
        grant_ceiling::assert_can_grant_team_permission(
            &props,
            &permission_text,
            scope_written(create_by.data.get("scope"), Some(PermissionScope::All))?,
            &labels,
            None,
        )?;

        let is_block = create_by
            .data
            .get("isBlockPermission")
            .and_then(Value::as_bool)
            == Some(true);
        // Only the team's own rows count: a copy of a custom role's permission is the role's.
        if !own_team_rows(&ctx, &team_id, &project_id, &permission_text, is_block)
            .await?
            .is_empty()
        {
            return Err(DbError::BadData(
                "This permission is already assigned to this team.".to_string(),
            ));
        }
        if !labels.is_empty() {
            if let Some(other) =
                own_team_rows(&ctx, &team_id, &project_id, &permission_text, !is_block)
                    .await?
                    .first()
            {
                if !stored_labels(other).is_empty() {
                    let kind = if is_block_row(other) {
                        "block"
                    } else {
                        "allow"
                    };
                    return Err(DbError::BadData(format!(
                        "Restriction labels are already assigned to this permission in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} permission"
                    )));
                }
            }
        }
        if let (Ok(team_uuid), Ok(project_uuid)) = (
            Uuid::parse_str(team_id.trim()),
            Uuid::parse_str(project_id.trim()),
        ) {
            create_by
                .limits
                .push(Arc::new(UniqueTeamPermissionLimit::new(
                    team_uuid,
                    project_uuid,
                    permission_text,
                    is_block,
                    !labels.is_empty(),
                )));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pid), Some(tid)) = (
            created
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read),
            created.get("teamId").and_then(ou_db_pg::relation_id::read),
        ) {
            self.invalidate_team_members(ctx, &[(pid, tid)]).await;
        }
        Ok(created)
    }

    /// Node's `TeamPermissionService.onBeforeUpdate`: the rows the update writes, held to them,
    /// read with their labels, scope and team; a custom role's copy is changed only through the
    /// role; each row is the request's project's and its team's permissions can be changed; what
    /// the row holds once written is one the picker offers and the giver could give - and a
    /// block's old scope too, as changing a block can restore what it took away.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        for column in [
            "_id",
            "projectId",
            "teamId",
            "permission",
            "isBlockPermission",
            "scope",
            "teamCustomRoleId",
            "customRoleId",
        ] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), json!({ "_id": true }));
        select.insert("team".to_string(), json!({ "isPermissionsEditable": true }));
        select.insert("customRole".to_string(), json!({ "name": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let props = update_by.props.clone();
        assert_no_team_role_copies(&rows, &props)?;
        let data = update_by.data.clone();
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
            )?;
            if !props.is_root
                && row
                    .get("team")
                    .and_then(|team| team.get("isPermissionsEditable"))
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(DbError::BadData(
                    "Permissions for this team is not updateable. You can create a new team and add permissions to that team instead.".to_string(),
                ));
            }
            // What the row holds once the change is written, whatever it changes.
            let requested = data
                .get("permission")
                .cloned()
                .unwrap_or_else(|| row.get("permission").cloned().unwrap_or(Value::Null));
            if !props.is_root {
                if let Some(problem) =
                    grant_ceiling::tenant_permission_problem(&requested, PermissionHolder::Team)
                {
                    return Err(DbError::BadData(problem));
                }
            }
            let stored_permission = row
                .get("permission")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let requested_permission = requested.as_str().unwrap_or(stored_permission);
            let requested_labels = match data.get("labels") {
                Some(Value::Null) => Vec::new(),
                Some(labels @ Value::Array(_)) => labels_written(Some(labels)),
                _ => stored_labels(row),
            };
            let stored_scope = grant_ceiling::scope_of(row.get("scope"));
            let requested_scope = scope_written(data.get("scope"), stored_scope)?;
            // Retargeting or narrowing a block also removes its original restriction.
            if is_block_row(row) {
                grant_ceiling::assert_can_grant_team_permission(
                    &props,
                    stored_permission,
                    stored_scope,
                    &stored_labels(row),
                    None,
                )?;
            }
            grant_ceiling::assert_can_grant_team_permission(
                &props,
                requested_permission,
                requested_scope,
                &requested_labels,
                None,
            )?;
        }
        if data
            .get("labels")
            .and_then(Value::as_array)
            .is_some_and(|labels| !labels.is_empty())
        {
            for row in &rows {
                let (Some(team_id), Some(project_id)) = (
                    row.get("teamId").and_then(relation_id::read),
                    row.get("projectId").and_then(relation_id::read),
                ) else {
                    continue;
                };
                let stored_permission = row
                    .get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(other) = own_team_rows(
                    &ctx,
                    &team_id,
                    &project_id,
                    stored_permission,
                    !is_block_row(row),
                )
                .await?
                .first()
                {
                    if !stored_labels(other).is_empty() {
                        let kind = if is_block_row(other) {
                            "block"
                        } else {
                            "allow"
                        };
                        return Err(DbError::BadData(format!(
                            "Restriction labels are already assigned to {stored_permission} in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} list."
                        )));
                    }
                }
            }
        }
        weighed_permissions::hold_update(ctx.table, &rows, &mut update_by);
        let teams: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(relation_id::read)?;
                let tid = row.get("teamId").and_then(relation_id::read)?;
                Some((pid, tid))
            })
            .collect();
        if !teams.is_empty() {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(TeamPermissionTeamsCarry(teams)),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamPermissionTeamsCarry(teams)) =
            on_update.carry_forward.take::<TeamPermissionTeamsCarry>()
        {
            self.invalidate_team_members(ctx, &teams).await;
        }
        Ok(())
    }

    /// Node's `TeamPermissionService.onBeforeDelete`: the rows the delete removes, held to them;
    /// a custom role's copy goes only through the role; each row is the request's project's and
    /// its team's permissions can be changed; and deleting a block is giving what it blocked.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for column in [
            "_id",
            "projectId",
            "teamId",
            "permission",
            "isBlockPermission",
            "scope",
            "teamCustomRoleId",
            "customRoleId",
        ] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), json!({ "_id": true }));
        select.insert("team".to_string(), json!({ "isPermissionsEditable": true }));
        select.insert("customRole".to_string(), json!({ "name": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let props = delete_by.props.clone();
        assert_no_team_role_copies(&rows, &props)?;
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE,
            )?;
            if !props.is_root
                && row
                    .get("team")
                    .and_then(|team| team.get("isPermissionsEditable"))
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(DbError::BadData(
                    "Permissions for this team is not deleteable. You can create a new team and add permissions to that team instead.".to_string(),
                ));
            }
            if is_block_row(row) {
                grant_ceiling::assert_can_grant_team_permission(
                    &props,
                    row.get("permission")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    grant_ceiling::scope_of(row.get("scope")),
                    &stored_labels(row),
                    None,
                )?;
            }
        }
        weighed_permissions::hold_delete(ctx.table, &rows, &mut delete_by);
        let teams: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(relation_id::read)?;
                let tid = row.get("teamId").and_then(relation_id::read)?;
                Some((pid, tid))
            })
            .collect();
        if teams.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(TeamPermissionTeamsCarry(teams)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(TeamPermissionTeamsCarry(teams)) =
            on_delete.carry_forward.take::<TeamPermissionTeamsCarry>()
        {
            self.invalidate_team_members(ctx, &teams).await;
        }
        Ok(())
    }
}

/// `MonitorTemplate` hooks: a template's steps are judged and completed as a monitor's are, since
/// every monitor made or synced from it takes them, and so are the fields it does not sync
/// (`MonitorTemplateService.onBeforeCreate`, `onBeforeUpdate`).
#[derive(Debug, Clone, Default)]
pub struct MonitorTemplateHooks;

#[async_trait]
impl ModelHooks for MonitorTemplateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let monitor_type = create_by.data.get("monitorType").and_then(Value::as_str);
        let monitor_steps = create_by.data.get("monitorSteps");
        validate_monitor_steps_sync_fields(monitor_steps, monitor_type)
            .map_err(|err| DbError::BadData(err.to_string()))?;
        monitor_steps::check_create(ctx.service, &mut create_by).await?;
        complete_steps_of_new_template(ctx.service, &mut create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let updates_steps = update_by.data.contains_key("monitorSteps");
        let updates_type = update_by.data.contains_key("monitorType");
        if !updates_steps && !updates_type {
            return Ok(OnUpdate::new(update_by));
        }

        monitor_steps::read_written_steps(&mut update_by.data)?;
        let select: Map<String, Value> = monitor_steps::JUDGED_COLUMNS
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let templates = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let updated_steps = update_by.data.get("monitorSteps");
        let updated_type = update_by.data.get("monitorType").and_then(Value::as_str);
        for row in &templates {
            let effective_steps = if updates_steps {
                updated_steps
            } else {
                row.get("monitorSteps")
            };
            let effective_type =
                updated_type.or_else(|| row.get("monitorType").and_then(Value::as_str));
            validate_monitor_steps_sync_fields(effective_steps, effective_type)
                .map_err(|err| DbError::BadData(err.to_string()))?;
        }
        monitor_steps::check_update(ctx.service, &update_by, &templates).await?;
        complete_steps_of_templates(ctx.service, &mut update_by, &templates).await?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> = [
            ("_id".to_string(), Value::Bool(true)),
            ("templateName".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]
        .into_iter()
        .collect();
        let templates = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        for template in &templates {
            assert_nothing_provisions_from_monitor_template(&ctx, template).await?;
        }

        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses deleting a `MonitorTemplate` while any `NetworkAlertPolicy` or
/// `NetworkDeviceAutoImportRule` references it (`MonitorTemplateService.assertNothingProvisionsFrom`).
async fn assert_nothing_provisions_from_monitor_template(
    ctx: &HookContext<'_>,
    template: &PgRow,
) -> Result<(), DbError> {
    let Some(template_id) = template.get("_id").and_then(relation_id::read) else {
        return Ok(());
    };
    let Some(project_id) = template.get("projectId").and_then(relation_id::read) else {
        return Ok(());
    };
    let template_name = template
        .get("templateName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("This monitor template");

    let ref_select: Map<String, Value> = [
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
    ]
    .into_iter()
    .collect();
    let root = InteractionProps::root_no_hooks();

    if let Some(policy_table) = find_table("NetworkAlertPolicy") {
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id.clone()));
        query.insert(
            "monitorTemplateId".to_string(),
            Value::String(template_id.clone()),
        );
        let policies = ctx
            .service
            .find_by(
                policy_table,
                query,
                Some(&ref_select),
                None,
                0,
                LIMIT_MAX,
                &root,
                false,
            )
            .await?
            .rows;
        if !policies.is_empty() {
            let count = policies.len();
            let noun = if count == 1 { "policy" } else { "policies" };
            let pronoun = if count == 1 { "it" } else { "them" };
            let names = describe_provisioning_names(&policies);
            return Err(DbError::BadData(format!(
                "{template_name} is used by {count} network alert {noun} ({names}). Point {pronoun} at another template, or delete {pronoun}, before deleting this template."
            )));
        }
    }

    if let Some(rule_table) = find_table("NetworkDeviceAutoImportRule") {
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id));
        query.insert("monitorTemplateId".to_string(), Value::String(template_id));
        let rules = ctx
            .service
            .find_by(
                rule_table,
                query,
                Some(&ref_select),
                None,
                0,
                LIMIT_MAX,
                &root,
                false,
            )
            .await?
            .rows;
        if !rules.is_empty() {
            let count = rules.len();
            let noun = if count == 1 { "rule" } else { "rules" };
            let target = if count == 1 {
                "that rule"
            } else {
                "those rules"
            };
            let names = describe_provisioning_names(&rules);
            return Err(DbError::BadData(format!(
                "{template_name} is used by {count} network device auto-import {noun} ({names}). Clear it from {target} before deleting this template, or devices they import will have no monitor."
            )));
        }
    }

    Ok(())
}

/// Formats up to 3 referencing policy/rule names matching `MonitorTemplateService.describeNames`.
fn describe_provisioning_names(rows: &[PgRow]) -> String {
    const MAX_NAMED: usize = 3;
    let names: Vec<String> = rows
        .iter()
        .map(|row| {
            row.get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| row.get("_id").and_then(relation_id::read))
                .unwrap_or_else(|| "unnamed".to_string())
        })
        .collect();
    if names.len() <= MAX_NAMED {
        if let [only] = names.as_slice() {
            return only.clone();
        }
        if let Some((last, head)) = names.split_last() {
            return format!("{} and {last}", head.join(", "));
        }
        return String::new();
    }
    format!(
        "{} and {} more",
        names[..MAX_NAMED].join(", "),
        names.len() - MAX_NAMED
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_provisioning_names_formats_counts_and_fallbacks() {
        assert_eq!(describe_provisioning_names(&[]), "");
        let one = [PgRow::from_iter([("name".into(), json!("Core Switch"))])];
        assert_eq!(describe_provisioning_names(&one), "Core Switch");

        let two = [
            PgRow::from_iter([("name".into(), json!("Edge"))]),
            PgRow::from_iter([("_id".into(), json!("row-2"))]),
        ];
        assert_eq!(describe_provisioning_names(&two), "Edge and row-2");

        let three = [
            PgRow::from_iter([("name".into(), json!("A"))]),
            PgRow::from_iter([("name".into(), json!("B"))]),
            PgRow::from_iter([("name".into(), json!(""))]),
        ];
        assert_eq!(describe_provisioning_names(&three), "A, B and unnamed");

        let five = [
            PgRow::from_iter([("name".into(), json!("A"))]),
            PgRow::from_iter([("name".into(), json!("B"))]),
            PgRow::from_iter([("name".into(), json!("C"))]),
            PgRow::from_iter([("name".into(), json!("D"))]),
            PgRow::from_iter([("name".into(), json!("E"))]),
        ];
        assert_eq!(describe_provisioning_names(&five), "A, B, C and 2 more");
    }
}
