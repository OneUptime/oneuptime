//! Refuse-while-in-use delete guards, MonitorGroupDeleteHooks, and PublicIconHooks.

use super::*;

// ============================================================================
// Finding 3 ("Refuse While In Use" Delete Hooks), MonitorGroup Cleanup, and
// Probe / AIAgent Public Icon Hooks (`#14406` Findings 1 & 3, `#14421` Finding 7)
// ============================================================================

/// Exact refusal when deleting the last covering incoming request secret of a
/// project with `requireIncomingRequestSecret = true`.
pub const LAST_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This is the project's last incoming request secret that covers a monitor, and the project requires one on every incoming request, so deleting it would refuse every request to its Incoming Request monitors. Create another secret first, or turn off \"Require a secret on every request\".";

/// Exact refusal when updating incoming request secrets leaves a requiring
/// project with no covering secret.
pub const LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This change would leave the project with no incoming request secret that covers a monitor, and the project requires one on every incoming request, so every request to its Incoming Request monitors would be refused. Keep a secret for all monitors or for some, or turn off \"Require a secret on every request\" first.";

/// Exact refusal when a non-root caller attempts to create, update, or delete
/// a `BackupRun` directly (`BackupRunService.ts`).
pub const BACKUP_RUN_WRITE_REFUSED_MESSAGE: &str = "Backups are started, restored, cancelled and deleted from Settings > Backups in the Admin Dashboard.";

/// Exact refusal when a non-root caller attempts to delete a `DataCheck` that
/// belongs to a `DataReconciliation` (`DataCheckService.ts`).
pub const RECONCILIATION_CHECK_DELETE_REFUSAL: &str = "This check reads one side of a reconciliation, which keeps it: change or delete it from the reconciliation, under Reconciliations.";

pub(super) async fn count_table_rows_matching(
    service: &ou_db_pg::PgService,
    table_name: &str,
    project_id: &str,
    fk_column: &str,
    fk_value: &str,
) -> Result<u64, DbError> {
    let Some(table) = find_table(table_name) else {
        return Ok(0);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    q.insert(fk_column.to_string(), Value::String(fk_value.to_string()));
    Ok(service
        .count_by(table, q, None, &InteractionProps::root_no_hooks(), false)
        .await?
        .count)
}

/// Refuses deleting a `NetworkSnmpCredentialProfile` while devices or sites
/// reference it (`NetworkSnmpCredentialProfileService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct NetworkSnmpCredentialProfileDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSnmpCredentialProfileDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let profiles = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for profile in &profiles {
            let Some(id) = profile.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = profile
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            let device_count = count_table_rows_matching(
                ctx.service,
                "NetworkDevice",
                &project_id,
                "snmpCredentialProfileId",
                &id,
            )
            .await?;
            let site_count = count_table_rows_matching(
                ctx.service,
                "NetworkSite",
                &project_id,
                "snmpCredentialProfileId",
                &id,
            )
            .await?;
            if device_count > 0 || site_count > 0 {
                return Err(DbError::BadData(format!(
                    "This SNMP Credential Profile is used by {device_count} devices and {site_count} sites. Remove it from them first, or point them at another profile."
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses deleting a `NetworkDeviceOidTemplate` while devices or auto-import
/// rules still reference it (`NetworkDeviceOidTemplateService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct NetworkDeviceOidTemplateDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceOidTemplateDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let templates = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for template in &templates {
            let Some(id) = template.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = template
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            let label = read_text_field(template, "name")
                .unwrap_or_else(|| "This OID Collection Template".to_string());
            let device_count = count_table_rows_matching(
                ctx.service,
                "NetworkDevice",
                &project_id,
                "oidTemplateId",
                &id,
            )
            .await?;
            if device_count > 0 {
                return Err(DbError::BadData(format!(
                    "{label} is still used by {device_count} network device(s). Move those devices to another template, or clear their template first."
                )));
            }
            let rule_count = count_table_rows_matching(
                ctx.service,
                "NetworkDeviceAutoImportRule",
                &project_id,
                "oidTemplateId",
                &id,
            )
            .await?;
            if rule_count > 0 {
                return Err(DbError::BadData(format!(
                    "{label} is still used by {rule_count} auto-import rule(s). Clear it from those rules before deleting it, or devices they import will collect nothing."
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

pub(super) fn secret_covers_some_monitor(
    monitor_access: Option<&str>,
    monitor_count: usize,
    label_count: usize,
) -> bool {
    match monitor_access.unwrap_or("AllMonitors") {
        "AllMonitors" => true,
        "SelectedMonitors" => monitor_count > 0,
        "MonitorsWithLabels" => label_count > 0,
        _ => true,
    }
}

pub(super) async fn project_requires_incoming_request_secret(
    service: &ou_db_pg::PgService,
    project_id: &str,
) -> Result<bool, DbError> {
    let Some(project_table) = find_table("Project") else {
        return Ok(false);
    };
    let mut q = Map::new();
    q.insert("_id".to_string(), Value::String(project_id.to_string()));
    let sel = Map::from_iter([(
        "requireIncomingRequestSecret".to_string(),
        Value::Bool(true),
    )]);
    let found = service
        .find_by(
            project_table,
            q,
            Some(&sel),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|r| r.get("requireIncomingRequestSecret"))
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

pub(super) async fn count_covering_secrets_excluding(
    service: &ou_db_pg::PgService,
    project_id: &str,
    excluded_ids: &HashSet<String>,
) -> Result<usize, DbError> {
    let Some(secret_table) = find_table("IncomingRequestSecret") else {
        return Ok(0);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let sel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("monitorAccess".to_string(), Value::Bool(true)),
        ("monitors".to_string(), json!({ "_id": true })),
        ("labels".to_string(), json!({ "_id": true })),
    ]);
    let found = service
        .find_by(
            secret_table,
            q,
            Some(&sel),
            None,
            0,
            10_000,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let mut covering = 0usize;
    for row in &found.rows {
        let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        if excluded_ids.contains(&id.to_ascii_lowercase()) {
            continue;
        }
        let access = row.get("monitorAccess").and_then(Value::as_str);
        let mon_cnt = row
            .get("monitors")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let lbl_cnt = row
            .get("labels")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if secret_covers_some_monitor(access, mon_cnt, lbl_cnt) {
            covering += 1;
        }
    }
    Ok(covering)
}

/// Refuses deleting or narrowing `IncomingRequestSecret` rows when doing so
/// leaves a project with `requireIncomingRequestSecret = true` with zero
/// covering secrets (`IncomingRequestSecretService`).
#[derive(Debug, Default)]
pub(super) struct IncomingRequestSecretGuardHooks;

#[async_trait]
impl ModelHooks for IncomingRequestSecretGuardHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let secrets = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let mut by_project: HashMap<String, HashSet<String>> = HashMap::new();
        for row in &secrets {
            if let (Some(id), Some(pid)) = (
                row.get("_id").and_then(ou_db_pg::relation_id::read),
                row.get("projectId").and_then(ou_db_pg::relation_id::read),
            ) {
                by_project
                    .entry(pid)
                    .or_default()
                    .insert(id.to_ascii_lowercase());
            }
        }
        for (project_id, deleted_ids) in &by_project {
            if !project_requires_incoming_request_secret(ctx.service, project_id).await? {
                continue;
            }
            if count_covering_secrets_excluding(ctx.service, project_id, deleted_ids).await? == 0 {
                return Err(DbError::BadData(
                    LAST_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_coverage = update_by.data.contains_key("monitorAccess")
            || update_by.data.contains_key("monitors")
            || update_by.data.contains_key("labels");
        if !touches_coverage {
            return Ok(OnUpdate::new(update_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("monitorAccess".to_string(), Value::Bool(true)),
            ("monitors".to_string(), json!({ "_id": true })),
            ("labels".to_string(), json!({ "_id": true })),
        ]);
        let secrets = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        let mut by_project: HashMap<String, Vec<&PgRow>> = HashMap::new();
        for row in &secrets {
            if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                by_project.entry(pid).or_default().push(row);
            }
        }
        for (project_id, proj_secrets) in by_project {
            if !project_requires_incoming_request_secret(ctx.service, &project_id).await? {
                continue;
            }
            let mut updated_ids: HashSet<String> = HashSet::new();
            let mut updated_covering = 0usize;
            for row in proj_secrets {
                let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                    continue;
                };
                updated_ids.insert(id.to_ascii_lowercase());
                let next_access = update_by
                    .data
                    .get("monitorAccess")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("monitorAccess").and_then(Value::as_str));
                let next_monitors = update_by
                    .data
                    .get("monitors")
                    .or_else(|| row.get("monitors"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let next_labels = update_by
                    .data
                    .get("labels")
                    .or_else(|| row.get("labels"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                if secret_covers_some_monitor(next_access, next_monitors, next_labels) {
                    updated_covering += 1;
                }
            }
            if updated_covering == 0
                && count_covering_secrets_excluding(ctx.service, &project_id, &updated_ids).await?
                    == 0
            {
                return Err(DbError::BadData(
                    LAST_COVERING_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Refuses deleting a `NetworkSiteType` while child types or network sites use
/// it (`NetworkSiteTypeService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct NetworkSiteTypeDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSiteTypeDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let types = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let deleting_ids: HashSet<String> = types
            .iter()
            .filter_map(|r| r.get("_id").and_then(ou_db_pg::relation_id::read))
            .map(|id| id.to_ascii_lowercase())
            .collect();
        if deleting_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let deleting_uuids: Vec<Uuid> = deleting_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();

        let surviving_children: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSiteType"
               WHERE "parentNetworkSiteTypeId" = ANY($1::uuid[])
                 AND NOT ("_id" = ANY($1::uuid[]))"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if surviving_children > 0 {
            return Err(DbError::BadData(
                "A Network Site Type cannot be deleted while child types use it as their parent."
                    .to_string(),
            ));
        }

        let used_by_sites: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSite"
               WHERE "networkSiteTypeId" = ANY($1::uuid[])"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if used_by_sites > 0 {
            return Err(DbError::BadData(
                "A Network Site Type cannot be deleted while Network Sites use it.".to_string(),
            ));
        }

        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses deleting a `NetworkSite` that still has surviving child sites
/// (`NetworkSiteService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct NetworkSiteDeleteHooks;

#[async_trait]
impl ModelHooks for NetworkSiteDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let sites = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let deleting_uuids: Vec<Uuid> = sites
            .iter()
            .filter_map(|r| r.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        if deleting_uuids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let surviving_children: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "NetworkSite"
               WHERE "parentSiteId" = ANY($1::uuid[])
                 AND NOT ("_id" = ANY($1::uuid[]))"#,
        )
        .bind(&deleting_uuids)
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if surviving_children > 0 {
            return Err(DbError::BadData(
                "A network site with child sites cannot be deleted. Move or delete its child sites first."
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root deletion of a primary `DatabaseServerEndpoint`
/// (`DatabaseServerEndpointService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct DatabaseServerEndpointDeleteHooks;

#[async_trait]
impl ModelHooks for DatabaseServerEndpointDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("endpoint".to_string(), Value::Bool(true)),
            ("isPrimary".to_string(), Value::Bool(true)),
        ]);
        let matched = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if let Some(primary) = matched
            .iter()
            .find(|r| r.get("isPrimary").and_then(Value::as_bool) == Some(true))
        {
            let ep = read_text_field(primary, "endpoint")
                .unwrap_or_else(|| "The primary endpoint".to_string());
            return Err(DbError::BadData(format!(
                "{ep} is the primary endpoint of this database and cannot be removed. Add another endpoint as an alias instead, or delete the database."
            )));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// `CloudConnectionService.refuseWhileEnforcingBlocklist`: a connection that enforces the project's
/// blocklist in a cloud WAF keeps its WAF blocklist setting and stays until each WAF is removed under
/// Cloud WAFs on the Blocklist page, which takes OneUptime's rule out of it; what a person tried
/// (`doing`, "delete this connection") is refused while one does, in Node's words. `provider`, the
/// connection's cloud, says what its WAFs are called: an AWS WAF web ACL when it names none.
pub(crate) async fn refuse_while_enforcing_blocklist(
    service: &ou_db_pg::PgService,
    project_id: &str,
    connection_id: &str,
    provider: Option<&str>,
    doing: &str,
) -> Result<(), DbError> {
    let count = count_table_rows_matching(
        service,
        "SecurityBlockCloudWaf",
        project_id,
        "cloudConnectionId",
        connection_id,
    )
    .await?;
    if count == 0 {
        return Ok(());
    }
    let (one, many, rule) = match provider {
        Some("azure") => ("a WAF policy", "WAF policies", "its rules"),
        Some("gcp") => ("a security policy", "security policies", "its rules"),
        _ => ("a web ACL", "web ACLs", "its rule"),
    };
    Err(DbError::BadData(if count > 1 {
        format!(
            "This connection enforces your blocklist in {count} {many}. Remove them under Cloud WAFs on the Blocklist page first, so OneUptime takes {rule} out of each, then {doing}."
        )
    } else if matches!(provider, Some("azure" | "gcp")) {
        format!(
            "This connection enforces your blocklist in {one}. Remove it under Cloud WAFs on the Blocklist page first, so OneUptime takes {rule} out of it, then {doing}."
        )
    } else {
        format!(
            "This connection enforces your blocklist in a web ACL. Remove the web ACL under Cloud WAFs on the Blocklist page first, so OneUptime takes its rule out of it, then {doing}."
        )
    }))
}

/// Refuses deleting a `CloudConnection` while it enforces the project's
/// blocklist in any `SecurityBlockCloudWaf` (`CloudConnectionService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct CloudConnectionDeleteHooks;

#[async_trait]
impl ModelHooks for CloudConnectionDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("provider".to_string(), Value::Bool(true)),
        ]);
        let connections = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        for conn in &connections {
            let Some(id) = conn.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let Some(project_id) = conn.get("projectId").and_then(ou_db_pg::relation_id::read)
            else {
                continue;
            };
            refuse_while_enforcing_blocklist(
                ctx.service,
                &project_id,
                &id,
                conn.get("provider").and_then(Value::as_str),
                "delete this connection",
            )
            .await?;
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root creates, updates, and deletes on `BackupRun`
/// (`BackupRunService.assertWrittenByOneUptime`).
#[derive(Debug, Default)]
pub(super) struct BackupRunWriteHooks;

#[async_trait]
impl ModelHooks for BackupRunWriteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::BadData(
                BACKUP_RUN_WRITE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Refuses non-root deletion of a `DataCheck` belonging to a reconciliation
/// (`DataCheckService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct DataCheckDeleteHooks;

#[async_trait]
impl ModelHooks for DataCheckDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("dataReconciliationId".to_string(), Value::Bool(true)),
        ]);
        let checks = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if checks.iter().any(|r| {
            r.get("dataReconciliationId")
                .and_then(ou_db_pg::relation_id::read)
                .is_some()
        }) {
            return Err(DbError::BadData(
                RECONCILIATION_CHECK_DELETE_REFUSAL.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

pub(super) struct DeletedReconciliationSnapshot {
    pub(super) id: String,
    pub(super) project_id: Option<String>,
    pub(super) source_check_id: Option<String>,
    pub(super) target_check_id: Option<String>,
    pub(super) monitor_id: Option<String>,
}

pub(super) struct DeletedReconciliationsCarry(Vec<DeletedReconciliationSnapshot>);

/// Cleans up a deleted `DataReconciliation`'s owned checks and monitor
/// (`DataReconciliationService.onBeforeDelete` / `onDeleteSuccess`).
#[derive(Debug, Default)]
pub(super) struct DataReconciliationDeleteHooks;

#[async_trait]
impl ModelHooks for DataReconciliationDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("sourceDataCheckId".to_string(), Value::Bool(true)),
            ("targetDataCheckId".to_string(), Value::Bool(true)),
            ("monitorId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let snapshots: Vec<DeletedReconciliationSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                Some(DeletedReconciliationSnapshot {
                    id: row.get("_id").and_then(ou_db_pg::relation_id::read)?,
                    project_id: row.get("projectId").and_then(ou_db_pg::relation_id::read),
                    source_check_id: row
                        .get("sourceDataCheckId")
                        .and_then(ou_db_pg::relation_id::read),
                    target_check_id: row
                        .get("targetDataCheckId")
                        .and_then(ou_db_pg::relation_id::read),
                    monitor_id: row.get("monitorId").and_then(ou_db_pg::relation_id::read),
                })
            })
            .collect();
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedReconciliationsCarry(snapshots)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(DeletedReconciliationsCarry(snapshots)) = on_delete
            .carry_forward
            .take::<DeletedReconciliationsCarry>()
        else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        for rec in snapshots {
            if !deleted_set.is_empty() && !deleted_set.contains(&rec.id.to_ascii_lowercase()) {
                continue;
            }
            let Some(project_id) = rec.project_id else {
                continue;
            };
            if let Some(check_table) = find_table("DataCheck") {
                for check_id in [rec.source_check_id, rec.target_check_id]
                    .into_iter()
                    .flatten()
                {
                    let mut q = Map::new();
                    q.insert("_id".to_string(), Value::String(check_id.clone()));
                    q.insert("projectId".to_string(), Value::String(project_id.clone()));
                    let mut del = DeleteBy::new(q, InteractionProps::root());
                    del.limit = 1;
                    if let Err(err) = ctx.service.delete_by(check_table, del).await {
                        tracing::warn!(
                            reconciliation_id = %rec.id,
                            check_id = %check_id,
                            project_id = %project_id,
                            error = %err,
                            "DataReconciliationDeleteHooks: failed to cascade-delete DataCheck"
                        );
                    }
                }
            }
            if let (Some(mon_id), Some(mon_table)) = (rec.monitor_id, find_table("Monitor")) {
                let mut q = Map::new();
                q.insert("_id".to_string(), Value::String(mon_id.clone()));
                q.insert("projectId".to_string(), Value::String(project_id.clone()));
                let mut del = DeleteBy::new(q, InteractionProps::root());
                del.limit = 1;
                if let Err(err) = ctx.service.delete_by(mon_table, del).await {
                    tracing::warn!(
                        reconciliation_id = %rec.id,
                        monitor_id = %mon_id,
                        project_id = %project_id,
                        error = %err,
                        "DataReconciliationDeleteHooks: failed to cascade-delete Monitor"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Cleans up `StatusPageResource` rows referencing a deleted `MonitorGroup`
/// (`#14406` Finding 1, `MonitorGroupService.onBeforeDelete`).
#[derive(Debug, Default)]
pub(super) struct MonitorGroupDeleteHooks;

#[async_trait]
impl ModelHooks for MonitorGroupDeleteHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let groups = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        if let Some(spr_table) = find_table("StatusPageResource") {
            for group in &groups {
                let Some(group_id) = group.get("_id").and_then(ou_db_pg::relation_id::read) else {
                    continue;
                };
                let mut q = Map::new();
                q.insert("monitorGroupId".to_string(), Value::String(group_id));
                let mut del = DeleteBy::new(q, InteractionProps::root());
                del.limit = 10_000;
                ctx.service.delete_by(spr_table, del).await?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Marks `iconFileId` public (`File.isPublic = true`) whenever a `Probe` or
/// `AIAgent` is created or updated with an icon (`#14421` Finding 7,
/// `FileService.makeStoredIconsPublic`).
#[derive(Debug, Clone, Copy)]
pub(super) struct PublicIconHooks {
    pub(super) table_name: &'static str,
}

pub(super) async fn mark_icon_files_public(
    service: &ou_db_pg::PgService,
    table_name: &str,
    record_ids: &[Uuid],
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    if record_ids.is_empty() {
        return;
    }
    let sql = format!(
        r#"UPDATE "File"
           SET "isPublic" = true, "updatedAt" = now()
           WHERE "_id" IN (
               SELECT "iconFileId" FROM "{table_name}"
               WHERE "_id" = ANY($1::uuid[])
                 AND "iconFileId" IS NOT NULL
                 AND "deletedAt" IS NULL
           )
             AND "isPublic" IS DISTINCT FROM true
             AND "deletedAt" IS NULL"#
    );
    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_ids)
        .execute(pool)
        .await
    {
        warn!(
            table = %table_name,
            error = %err,
            "failed to mark stored icon files public (best-effort)"
        );
    }
}

#[async_trait]
impl ModelHooks for PublicIconHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_item: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = created_item
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            mark_icon_files_public(ctx.service, self.table_name, &[id]).await;
        }
        Ok(created_item)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let touches_icon = on_update.update_by.data.contains_key("iconFileId")
            || on_update.update_by.data.contains_key("iconFile");
        if touches_icon && !updated_ids.is_empty() {
            mark_icon_files_public(ctx.service, self.table_name, updated_ids).await;
        }
        Ok(())
    }
}
