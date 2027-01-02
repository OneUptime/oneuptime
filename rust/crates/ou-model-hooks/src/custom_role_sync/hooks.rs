use super::*;
use ou_db_pg::grant_ceiling::RolePermissionRow;
use ou_db_pg::weighed_permissions;

/// Hook for `CustomRolePermission` (`CustomRolePermissionService`): syncs copies on create,
/// update, and delete.
#[derive(Debug, Clone, Default)]
pub struct CustomRolePermissionHooks {
    pub(super) deps: CustomRoleSyncDeps,
}

pub(super) struct RolePairsCarry(Vec<(Uuid, Uuid)>);

/// What a delete of a role's permissions, or of roles, carries to after it: the roles to sync
/// again, and who held the copies the delete takes with it.
pub(super) struct RoleDeleteCarry {
    pub(super) pairs: Vec<(Uuid, Uuid)>,
    pub(super) holders: CopyHolders,
}

#[async_trait]
impl ModelHooks for CustomRolePermissionHooks {
    /// Node's `CustomRolePermissionService.onBeforeCreate`: the role is the request's project's,
    /// changed with a grant over the whole project; the permission is one a role may hold, at a
    /// scope it takes; once per role; and only someone who could give it to a team directly
    /// may put it into a role - a role is given to teams and API keys, so this is giving it.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = create_by.props.clone();
        assert_not_limited_to_owned_teams(&ctx, &props, ou_db_pg::DatabaseRequestType::Create)?;
        let is_oneuptime = props.is_root || props.is_master_admin;
        let tenant = props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant)
        } else {
            tenant.or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData(
                "Project ID is required to add a permission to a custom role.".to_string(),
            )
        })?;
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &props,
            "Custom roles can only be changed inside the current project.",
        )?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to add a permission to a custom role.".to_string(),
            )
        })?;
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );
        let labels = written_label_ids(create_by.data.get("labels"));
        let permission = create_by
            .data
            .get("permission")
            .cloned()
            .unwrap_or(Value::Null);
        let scope = create_by.data.get("scope").cloned().unwrap_or(Value::Null);
        assert_permission_can_be_in_role(&permission, &scope, labels.len())?;
        let permission = permission.as_str().unwrap_or_default().to_string();
        let role_name = role_name_of(&ctx, &role_id, &project_id).await?;
        assert_not_in_role_already(&ctx, &role_id, &role_name, &project_id, &permission, None)
            .await?;
        // Putting a permission into a role gives it to every team with the role, now and
        // later: only someone who could give it to a team directly may.
        grant_ceiling::assert_can_grant_team_permission(
            &props,
            &permission,
            grant_ceiling::scope_of(Some(&scope)),
            &labels,
            None,
        )?;
        let given = RolePermissionRow {
            permission,
            scope: scope.as_str().map(str::to_string),
            label_ids: labels,
        };
        assert_can_give_keys_with_role(&ctx, &role_id, &project_id, &props, &given).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await?;
        }
        Ok(created)
    }

    /// Node's `CustomRolePermissionService.onBeforeUpdate`: what each row will give every team
    /// with the role is checked as giving it to a team directly is, whatever the change is;
    /// a role holds each permission once.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let props = update_by.props.clone();
        assert_not_limited_to_owned_teams(&ctx, &props, ou_db_pg::DatabaseRequestType::Update)?;
        let mut select = Map::new();
        for column in ["_id", "projectId", "customRoleId", "permission", "scope"] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), serde_json::json!({ "_id": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let data = update_by.data.clone();
        if data.get("scope") == Some(&Value::Null) {
            return Err(DbError::BadData(
                grant_ceiling::UNKNOWN_SCOPE_MESSAGE.to_string(),
            ));
        }
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                "Custom roles can only be changed inside the current project.",
            )?;
            let stored_permission = row.get("permission").cloned().unwrap_or(Value::Null);
            let requested_permission = match data.get("permission") {
                None => stored_permission.clone(),
                Some(Value::String(text)) => Value::String(text.clone()),
                Some(_) => Value::Null,
            };
            let requested_labels = match data.get("labels") {
                Some(Value::Null) => Vec::new(),
                Some(labels @ Value::Array(_)) => written_label_ids(Some(labels)),
                _ => written_label_ids(row.get("labels")),
            };
            // A scope that is not text is none, as Node reads it: All.
            let requested_scope = match data.get("scope") {
                None => row.get("scope").cloned().unwrap_or(Value::Null),
                Some(Value::String(text)) => Value::String(text.clone()),
                Some(_) => Value::Null,
            };
            assert_permission_can_be_in_role(
                &requested_permission,
                &requested_scope,
                requested_labels.len(),
            )?;
            let permission = requested_permission.as_str().unwrap_or_default();
            let role_id = row
                .get("customRoleId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            if requested_permission != stored_permission {
                let role_name = role_name_of(&ctx, &role_id, &project_id).await?;
                let except = row.get("_id").and_then(relation_id::read);
                assert_not_in_role_already(
                    &ctx,
                    &role_id,
                    &role_name,
                    &project_id,
                    permission,
                    except.as_deref(),
                )
                .await?;
            }
            grant_ceiling::assert_can_grant_team_permission(
                &props,
                permission,
                grant_ceiling::scope_of(Some(&requested_scope)),
                &requested_labels,
                None,
            )?;
            let given = RolePermissionRow {
                permission: permission.to_string(),
                scope: requested_scope.as_str().map(str::to_string),
                label_ids: requested_labels,
            };
            assert_can_give_keys_with_role(&ctx, &role_id, &project_id, &props, &given).await?;
        }
        if data.get("permission").is_some_and(Value::is_string) && rows.len() > 1 {
            let roles: BTreeSet<String> = rows
                .iter()
                .filter_map(|row| row.get("customRoleId").and_then(relation_id::read))
                .map(|id| id.to_ascii_lowercase())
                .collect();
            if roles.len() < rows.len() {
                // Two rows of one role made the same permission would be one permission twice.
                return Err(DbError::BadData(
                    "Change the permission of one row of a role at a time: a role holds each permission once.".to_string(),
                ));
            }
        }
        weighed_permissions::hold_update(ctx.table, &rows, &mut update_by);
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RolePairsCarry(pairs)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RolePairsCarry(pairs)) = on_update.carry_forward.take::<RolePairsCarry>() {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            for (pid, rid) in unique {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &delete_by.props,
            ou_db_pg::DatabaseRequestType::Delete,
        )?;
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        // The copies of these permissions go with them (`customRolePermissionId` cascades):
        // whose they were is read now.
        let mut by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for row in &rows {
            if let (Some(pid), Some(id)) = (
                read_uuid_field(row, "projectId"),
                read_uuid_field(row, "_id"),
            ) {
                by_project.entry(pid).or_default().push(id);
            }
        }
        let mut holders = CopyHolders::default();
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            for (pid, ids) in by_project {
                holders
                    .add(pool, pid, "customRolePermissionId", &ids)
                    .await?;
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RoleDeleteCarry { pairs, holders }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RoleDeleteCarry { pairs, holders }) =
            on_delete.carry_forward.take::<RoleDeleteCarry>()
        {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            for (pid, rid) in unique {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            holders
                .refresh(pool, self.deps.cache.as_ref(), &self.deps.permissions)
                .await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Hook for `TeamCustomRole` (`TeamCustomRoleService`): validates assignment and syncs copies on
/// create & delete, refreshing affected team members immediately.
#[derive(Debug, Clone, Default)]
pub struct TeamCustomRoleHooks {
    pub(super) deps: CustomRoleSyncDeps,
}

pub(super) struct TeamRoleDeleteCarry(Vec<(Uuid, Uuid, Uuid)>);

#[async_trait]
impl ModelHooks for TeamCustomRoleHooks {
    /// Node's `TeamCustomRoleService.onBeforeCreate`: the team and the role are the request's
    /// project's, read with it; the team's permissions can be changed; and the giver could give
    /// the team each permission of the role directly (`assertCanGiveRole`); then the same role
    /// is given to a team once.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        let tenant = create_by.props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant)
        } else {
            tenant.or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData("Project ID is required to give a custom role to a team.".to_string())
        })?;
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &create_by.props,
            "Custom roles can only be given to teams inside the current project.",
        )?;
        let team_id = relation_id::read_consistent(&create_by.data, &["teamId", "team"], "Team")?
            .ok_or_else(|| {
            DbError::BadData("Team ID is required to give a custom role to a team.".to_string())
        })?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to give a custom role to a team.".to_string(),
            )
        })?;
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(&mut create_by.data, &["teamId", "team"], Some(&team_id));
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );
        let (Ok(project_uuid), Ok(team_uuid), Ok(role_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(team_id.trim()),
            Uuid::parse_str(role_id.trim()),
        ) else {
            return Err(DbError::BadData("Invalid Team ID".to_string()));
        };

        // The team is read together with the project: an id from another project is never
        // enough to give anything.
        let teams = ou_db_pg::find_table("Team")
            .ok_or_else(|| DbError::Database("The Team table is not in the schema.".to_string()))?;
        let mut in_project = Map::new();
        in_project.insert("_id".to_string(), Value::String(team_uuid.to_string()));
        in_project.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("isPermissionsEditable".to_string(), Value::Bool(true));
        let team = ctx
            .service
            .find_by(
                teams,
                in_project,
                Some(&select),
                None,
                0,
                1,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DbError::BadData("Invalid Team ID".to_string()))?;
        if team.get("isPermissionsEditable").and_then(Value::as_bool) != Some(true) {
            return Err(DbError::BadData(
                grant_ceiling::TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE.to_string(),
            ));
        }
        grant_ceiling::assert_can_give_role_to_team(
            ctx.service,
            &role_uuid.to_string(),
            &project_uuid.to_string(),
            &create_by.props,
        )
        .await?;

        // The same role is given to a team once (`@UniqueColumnsTogether`), in its words.
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            let exists: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "TeamCustomRole"
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "customRoleId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_uuid)
            .bind(team_uuid)
            .bind(role_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if exists > 0 {
                return Err(DbError::ValueTaken {
                    message: grant_ceiling::TEAM_ALREADY_HAS_ROLE_MESSAGE.to_string(),
                    key_columns: vec![
                        "teamId".to_string(),
                        "customRoleId".to_string(),
                        "projectId".to_string(),
                    ],
                    constraint: None,
                    field: None,
                    taken_by: None,
                });
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// Node's `TeamCustomRoleService.onCreateSuccess`: the team's copies of the role's
    /// permissions are made, and its members' cached permissions rebuilt; when the copies
    /// cannot be made, the role is taken from the team again and the give refused.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            if let Err(err) = sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await
            {
                warn!(error = %err, project_id = %pid, "the team could not be given the custom role's permissions; the role is taken from it again");
                if let Some(given) = read_uuid_field(&created, "_id") {
                    sqlx::query(
                        r#"DELETE FROM "TeamCustomRole" WHERE _id = $1 AND "projectId" = $2"#,
                    )
                    .bind(given)
                    .bind(pid)
                    .execute(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                    ctx.service
                        .announce_delete("TeamCustomRole", &[given], pid)
                        .await;
                }
                if let Some(team) = read_uuid_field(&created, "teamId") {
                    refresh_team_members(pool, &self.deps.permissions, pid, &[team]).await;
                }
                return Err(err);
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let tuples: Vec<(Uuid, Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "teamId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(TeamRoleDeleteCarry(tuples)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(TeamRoleDeleteCarry(tuples)) =
            on_delete.carry_forward.take::<TeamRoleDeleteCarry>()
        {
            let mut roles = BTreeSet::new();
            let mut teams_by_project: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
            for (pid, tid, rid) in tuples {
                roles.insert((pid, rid));
                teams_by_project.entry(pid).or_default().insert(tid);
            }
            for (pid, rid) in roles {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            for (pid, tids) in teams_by_project {
                let ids: Vec<Uuid> = tids.into_iter().collect();
                refresh_team_members(pool, &self.deps.permissions, pid, &ids).await;
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Hook for `ApiKeyCustomRole` (`ApiKeyCustomRoleService`): validates assignment and syncs copies
/// on create & delete, bumping the project's API key permission generation.
#[derive(Debug, Clone, Default)]
pub struct ApiKeyCustomRoleHooks {
    pub(super) deps: CustomRoleSyncDeps,
}

#[async_trait]
impl ModelHooks for ApiKeyCustomRoleHooks {
    /// Node's `ApiKeyCustomRoleService.onBeforeCreate`: the key and the role are the request's
    /// project's, read with the project, and the giver could give the key each permission of
    /// the role it would hold (`assertCanGiveRole`); then the same role is given to a key once.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        let tenant = create_by.props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant.clone())
        } else {
            tenant.clone().or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData(
                "Project ID is required to give a custom role to an API key.".to_string(),
            )
        })?;
        if !is_oneuptime
            && !tenant
                .as_deref()
                .is_some_and(|tenant| tenant.eq_ignore_ascii_case(project_id.trim()))
        {
            return Err(DbError::NotAuthorized(
                "Custom roles can only be given to API keys inside the current project."
                    .to_string(),
            ));
        }
        let api_key_id =
            relation_id::read_consistent(&create_by.data, &["apiKeyId", "apiKey"], "API Key")?
                .ok_or_else(|| {
                    DbError::BadData(
                        "API Key ID is required to give a custom role to an API key.".to_string(),
                    )
                })?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to give a custom role to an API key.".to_string(),
            )
        })?;
        // The validated ids are the ones written.
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["apiKeyId", "apiKey"],
            Some(&api_key_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );

        // The key is read together with the project: an id from another project is never
        // enough to give anything.
        let (Ok(project_uuid), Ok(key_uuid), Ok(role_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(api_key_id.trim()),
            Uuid::parse_str(role_id.trim()),
        ) else {
            return Err(DbError::BadData(
                "Invalid API Key ID for this project".to_string(),
            ));
        };
        let keys = ou_db_pg::find_table("ApiKey").ok_or_else(|| {
            DbError::Database("The ApiKey table is not in the schema.".to_string())
        })?;
        let mut in_project = Map::new();
        in_project.insert("_id".to_string(), Value::String(key_uuid.to_string()));
        in_project.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let key = ctx
            .service
            .find_by(
                keys,
                in_project,
                Some(&select),
                None,
                0,
                1,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await?;
        if key.rows.is_empty() {
            return Err(DbError::BadData(
                "Invalid API Key ID for this project".to_string(),
            ));
        }
        grant_ceiling::assert_can_give_role_to_api_key(
            ctx.service,
            &role_uuid.to_string(),
            &project_uuid.to_string(),
            &create_by.props,
        )
        .await?;

        // The same role is given to a key once (`@UniqueColumnsTogether`), in its words.
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            let exists: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "ApiKeyCustomRole"
                   WHERE "projectId" = $1 AND "apiKeyId" = $2 AND "customRoleId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_uuid)
            .bind(key_uuid)
            .bind(role_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if exists > 0 {
                return Err(DbError::ValueTaken {
                    message: grant_ceiling::API_KEY_ALREADY_HAS_ROLE_MESSAGE.to_string(),
                    key_columns: vec![
                        "apiKeyId".to_string(),
                        "customRoleId".to_string(),
                        "projectId".to_string(),
                    ],
                    constraint: None,
                    field: None,
                    taken_by: None,
                });
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// Node's `ApiKeyCustomRoleService.onCreateSuccess`: the key's copies of the role's
    /// permissions are made; when they cannot be, the role is taken from the key again, every
    /// server forgets the key's permissions, and the give is refused - so a role the key was
    /// refused never reaches it through a later sync.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            if let Err(err) = sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await
            {
                warn!(error = %err, project_id = %pid, "the API key could not be given the custom role's permissions; the role is taken from it again");
                if let Some(given) = read_uuid_field(&created, "_id") {
                    sqlx::query(
                        r#"DELETE FROM "ApiKeyCustomRole" WHERE _id = $1 AND "projectId" = $2"#,
                    )
                    .bind(given)
                    .bind(pid)
                    .execute(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                    ctx.service
                        .announce_delete("ApiKeyCustomRole", &[given], pid)
                        .await;
                }
                bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
                return Err(err);
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RolePairsCarry(pairs)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RolePairsCarry(pairs)) = on_delete.carry_forward.take::<RolePairsCarry>() {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            let mut projects = BTreeSet::new();
            for (pid, rid) in unique {
                projects.insert(pid);
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            for pid in projects {
                bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Longest name a custom role may have (`CUSTOM_ROLE_NAME_MAX_LENGTH`): what the column holds.
pub(super) const CUSTOM_ROLE_NAME_MAX_LENGTH: usize = 100;

/// Built-in role permissions (`PermissionHelper.getRolePermissionProps()`): no custom role may
/// take the title of a built-in role, whatever its case or spacing (`getBuiltInRoleNamed`).
pub(super) const BUILT_IN_ROLE_PERMISSIONS: [&str; 40] = [
    "ProjectOwner",
    "ProjectMember",
    "ProjectAdmin",
    "IncidentAdmin",
    "IncidentMember",
    "IncidentViewer",
    "AlertAdmin",
    "AlertMember",
    "AlertViewer",
    "MonitorAdmin",
    "MonitorMember",
    "MonitorViewer",
    "StatusPageAdmin",
    "StatusPageMember",
    "StatusPageViewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ScheduledMaintenanceAdmin",
    "ScheduledMaintenanceMember",
    "ScheduledMaintenanceViewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "Viewer",
    "WorkflowAdmin",
    "WorkflowMember",
    "WorkflowViewer",
    "RunbookAdmin",
    "RunbookMember",
    "RunbookViewer",
];

/// Why `name` may not be a custom role's name, other roles of the project aside - or `None` when
/// it may (Node's `getCustomRoleNameProblem`).
pub(super) fn custom_role_name_problem(name: Option<&str>) -> Option<String> {
    let normalized = normalize_name(name.unwrap_or_default());
    if normalized.is_empty() {
        return Some("Give the role a name.".to_string());
    }
    if normalized.encode_utf16().count() > CUSTOM_ROLE_NAME_MAX_LENGTH {
        return Some(format!(
            "A role's name can be at most {CUSTOM_ROLE_NAME_MAX_LENGTH} characters long."
        ));
    }
    let key = name_key(&normalized);
    for permission in BUILT_IN_ROLE_PERMISSIONS {
        if let Some(title) = ou_schema_ir::permission_title(permission) {
            if name_key(title) == key {
                return Some(format!(
                    "{title} is a built-in role. Pick another name for your role."
                ));
            }
        }
    }
    None
}

/// Refuses a name that may not be a custom role's: none at all, a built-in role's, or another
/// role's in `project_id` (`except_role_id` aside), naming the role that has it where the caller
/// may read it (Node's `CustomRoleService.assertNameCanBeUsed`, `#15810`).
pub(super) async fn assert_custom_role_name_can_be_used(
    ctx: &HookContext<'_>,
    project_id: &str,
    name: Option<&str>,
    except_role_id: Option<&str>,
    props: &InteractionProps,
) -> Result<String, DbError> {
    if let Some(problem) = custom_role_name_problem(name) {
        return Err(DbError::BadData(problem));
    }
    let normalized = normalize_name(name.unwrap_or_default());
    if let Some(clash) = find_namesake(ctx, project_id, &normalized, except_role_id, false).await? {
        let taken_by = holder_of(ctx, &clash, props).await;
        return Err(DbError::NameTaken {
            message: format!(
                "There is already a role called {normalized} in this project. Pick another name."
            ),
            key_columns: vec!["projectId".to_string(), "name".to_string()],
            constraint: None,
            taken_by: Some(Box::new(taken_by)),
        });
    }
    Ok(normalized)
}

/// A role is renamed only inside the request's project (Node's
/// `CustomRoleService.assertRoleInRequestProject`).
pub(super) fn assert_custom_role_in_request_project(
    role_project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let matches_tenant = props
        .normalized_tenant_id()
        .is_some_and(|tenant| tenant.eq_ignore_ascii_case(role_project_id));
    if !matches_tenant {
        return Err(DbError::NotAuthorized(
            "Custom roles can only be changed inside the current project.".to_string(),
        ));
    }
    Ok(())
}

/// Additional `CustomRole` lifecycle hook enforcing `CustomRoleService` ownership, name
/// uniqueness (with holder), and permission-copy cleanup on soft/hard deletion.
#[derive(Debug, Clone, Default)]
pub struct CustomRoleSyncCleanupHooks {
    pub(super) deps: CustomRoleSyncDeps,
}

#[async_trait]
impl ModelHooks for CustomRoleSyncCleanupHooks {
    /// Node's `CustomRoleService.onBeforeCreate`: requires project-wide Edit Team Permissions,
    /// validates & normalizes the role's name, and refuses a clash in the project with its holder.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &create_by.props,
            ou_db_pg::DatabaseRequestType::Create,
        )?;
        let project_id = if create_by.props.is_root || create_by.props.is_master_admin {
            create_by
                .data
                .get("projectId")
                .and_then(relation_id::read)
                .or_else(|| create_by.props.normalized_tenant_id())
        } else {
            create_by
                .props
                .normalized_tenant_id()
                .or_else(|| create_by.data.get("projectId").and_then(relation_id::read))
        };
        let Some(project_id) = project_id else {
            return Err(DbError::BadData(
                "Project ID is required to create a custom role.".to_string(),
            ));
        };
        let raw_name = create_by.data.get("name").and_then(Value::as_str);
        let normalized = assert_custom_role_name_can_be_used(
            &ctx,
            &project_id,
            raw_name,
            None,
            &create_by.props,
        )
        .await?;
        create_by
            .data
            .insert("name".to_string(), Value::String(normalized));
        Ok(OnCreate::new(create_by))
    }

    /// A new role holds no permissions yet: its count is OneUptime's to keep
    /// (`CustomRoleService.onCreatePermitted`), whatever a create sends.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create
            .create_by
            .data
            .insert("permissionCount".to_string(), Value::Number(0.into()));
        Ok(())
    }

    /// Node's `CustomRoleService.onBeforeUpdate`: requires project-wide Edit Team Permissions,
    /// refuses renaming multiple roles to one name, validates & normalizes the new name, and
    /// refuses a clash in the project with its holder.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &update_by.props,
            ou_db_pg::DatabaseRequestType::Update,
        )?;
        let Some(raw_name_value) = update_by.data.get("name").cloned() else {
            return Ok(OnUpdate::new(update_by));
        };
        let raw_name: Option<&str> = match &raw_name_value {
            Value::Null => None,
            Value::String(text) => Some(text.as_str()),
            _ => {
                return Err(DbError::BadData("A role's name is text.".to_string()));
            }
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let roles = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if roles.len() > 1 {
            return Err(DbError::BadData(
                "Rename one role at a time: two roles can't have the same name.".to_string(),
            ));
        }
        for role in &roles {
            let role_project_id = role
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            assert_custom_role_in_request_project(&role_project_id, &update_by.props)?;
            let role_id = role.get("_id").and_then(Value::as_str);
            assert_custom_role_name_can_be_used(
                &ctx,
                &role_project_id,
                raw_name,
                role_id,
                &update_by.props,
            )
            .await?;
        }
        update_by.data.insert(
            "name".to_string(),
            Value::String(normalize_name(raw_name.unwrap_or_default())),
        );
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &delete_by.props,
            ou_db_pg::DatabaseRequestType::Delete,
        )?;
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| Some((read_uuid_field(r, "projectId")?, read_uuid_field(r, "_id")?)))
            .collect();
        // The copies of these roles go with them (`customRoleId` cascades): whose they were is
        // read now.
        let mut holders = CopyHolders::default();
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            for (pid, rid) in &pairs {
                holders.add(pool, *pid, "customRoleId", &[*rid]).await?;
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RoleDeleteCarry { pairs, holders }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RoleDeleteCarry { pairs, holders }) =
            on_delete.carry_forward.take::<RoleDeleteCarry>()
        {
            holders
                .refresh(pool, self.deps.cache.as_ref(), &self.deps.permissions)
                .await;
            let db_err = |e: sqlx::Error| DbError::Database(e.to_string());
            for (pid, rid) in pairs {
                let team_ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT DISTINCT "teamId" FROM "TeamPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2 AND "teamId" IS NOT NULL"#,
                )
                .bind(pid)
                .bind(rid)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;

                sqlx::query(
                    r#"DELETE FROM "TeamPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2"#,
                )
                .bind(pid)
                .bind(rid)
                .execute(pool)
                .await
                .map_err(db_err)?;

                let key_del = sqlx::query(
                    r#"DELETE FROM "ApiKeyPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2"#,
                )
                .bind(pid)
                .bind(rid)
                .execute(pool)
                .await
                .map_err(db_err)?;

                if !team_ids.is_empty() {
                    refresh_team_members(pool, &self.deps.permissions, pid, &team_ids).await;
                }
                if key_del.rows_affected() > 0 {
                    bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
                }
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Registers hooks for `CustomRole`, `CustomRolePermission`, `TeamCustomRole`, and
/// `ApiKeyCustomRole` into `registry` using `register_additional`.
pub fn register_custom_role_sync_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let sync_deps = CustomRoleSyncDeps {
        pool: deps.postgres.clone(),
        cache: deps.cache.clone(),
        permissions: deps.permissions.clone(),
    };
    registry.register_additional(
        "CustomRole",
        Arc::new(CustomRoleSyncCleanupHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "CustomRolePermission",
        Arc::new(CustomRolePermissionHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "TeamCustomRole",
        Arc::new(TeamCustomRoleHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "ApiKeyCustomRole",
        Arc::new(ApiKeyCustomRoleHooks { deps: sync_deps }),
    )?;
    Ok(())
}
