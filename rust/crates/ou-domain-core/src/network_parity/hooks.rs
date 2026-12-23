use super::*;

// ============================================================================
// #14429 — ModelHooks for NetworkSite, NetworkDevice, NetworkAlertPolicy, Scan
// ============================================================================

/// Registers all Wave 4 `#14429` network lifecycle `ModelHooks`:
/// - `NetworkSiteHooks` (materializedPath, depth, cycle/self-parent/cross-project/type validation, subtree move)
/// - `NetworkDeviceHooks` (MAC normalization, site default probe, OID limits, monitor-backed guard, policy sync/cleanup)
/// - `NetworkAlertPolicyHooks` (scope normalization, reconcile on create/update/pause, cleanup on delete)
/// - `NetworkDiscoveryScanHooks` (reset `status = 'Pending'` on target change).
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::network_parity::register_network_hooks(registry)?;`
pub fn register_network_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_network_hooks_with_plans(registry, Arc::new(MonitorPlanCheck::off()))
}

/// [`register_network_hooks`], the alert policies' monitors held to the plans `plans` checks.
pub fn register_network_hooks_with_plans(
    registry: &mut PgHookRegistry,
    plans: Arc<MonitorPlanCheck>,
) -> Result<(), HookRegistryError> {
    registry.register("NetworkSite", Arc::new(NetworkSiteHooks))?;
    registry.register(
        "NetworkDevice",
        Arc::new(NetworkDeviceHooks::new(Arc::clone(&plans))),
    )?;
    registry.register(
        "NetworkAlertPolicy",
        Arc::new(NetworkAlertPolicyHooks::new(plans)),
    )?;
    registry.register_additional(
        "NetworkDeviceDiscoveryScan",
        Arc::new(NetworkDiscoveryScanHooks::default()),
    )?;
    Ok(())
}

pub(super) fn json_uuid_field(row: &PgRow, key: &str) -> Option<Uuid> {
    let val = row.get(key)?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .or_else(|| val.get("_id").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

pub(super) fn query_single_uuid(query: &Map<String, Value>) -> Option<Uuid> {
    let val = query.get("_id").or_else(|| query.get("id"))?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// `ModelHooks` for `"NetworkSite"` enforcing hierarchy invariants (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkSiteHooks;

pub(super) struct NetworkSiteMoveCarry {
    pub(super) site_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) old_path: Option<String>,
    pub(super) new_path: String,
    pub(super) depth_delta: i32,
    pub(super) old_parent_id: Option<Uuid>,
    pub(super) new_parent_id: Option<Uuid>,
}

#[async_trait]
impl ModelHooks for NetworkSiteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let site_id = json_uuid_field(&create_by.data, "_id").unwrap_or_else(Uuid::new_v4);
        create_by
            .data
            .insert("_id".to_string(), json!(site_id.to_string()));
        let project_id = json_uuid_field(&create_by.data, "projectId");
        let parent_id = json_uuid_field(&create_by.data, "parentSiteId");
        let site_type_id = json_uuid_field(&create_by.data, "networkSiteTypeId");

        if let Some(pid) = parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            if let Some(pool) = ctx.service.primary_pool() {
                let parent_row = sqlx::query(
                    r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;

                let Some(pr) = parent_row else {
                    return Err(DbError::BadData(
                        "Parent site was not found in this project.".to_string(),
                    ));
                };
                let parent_project: Uuid = pr
                    .try_get("projectId")
                    .map_err(|e| DbError::Database(e.to_string()))?;
                if project_id.is_some_and(|p| p != parent_project) {
                    return Err(DbError::BadData(
                        "Parent site must belong to the same project.".to_string(),
                    ));
                }
                let parent_depth: i32 = pr
                    .try_get::<Option<i32>, _>("depth")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                let new_depth = parent_depth + 1;
                if new_depth > MAX_NETWORK_SITE_DEPTH {
                    return Err(DbError::BadData(format!(
                        "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                    )));
                }
                let parent_type: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
                validate_site_type_pairing(
                    pool,
                    project_id.unwrap_or(parent_project),
                    site_type_id,
                    parent_type,
                )
                .await?;
                let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
                let parent_mp_effective =
                    parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
                let mp = format_site_materialized_path(Some(&parent_mp_effective), site_id);
                create_by
                    .data
                    .insert("materializedPath".to_string(), json!(mp));
                create_by.data.insert("depth".to_string(), json!(new_depth));
            }
        } else {
            let mp = format_site_materialized_path(None, site_id);
            create_by
                .data
                .insert("materializedPath".to_string(), json!(mp));
            create_by.data.insert("depth".to_string(), json!(0));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_parent = update_by.data.contains_key("parentSiteId");
        let touches_type = update_by.data.contains_key("networkSiteTypeId");
        if !touches_parent && !touches_type {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let Some(site_id) = query_single_uuid(&update_by.query) else {
            return Ok(OnUpdate::new(update_by));
        };
        let cur_row = sqlx::query(
            r#"SELECT "projectId", "parentSiteId", "materializedPath", "depth", "networkSiteTypeId"
               FROM "NetworkSite"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(site_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(cur) = cur_row else {
            return Ok(OnUpdate::new(update_by));
        };

        let project_id: Uuid = cur
            .try_get("projectId")
            .map_err(|e| DbError::Database(e.to_string()))?;
        let old_parent_id: Option<Uuid> = cur.try_get("parentSiteId").ok().flatten();
        let old_path: Option<String> = cur.try_get("materializedPath").ok().flatten();
        let old_depth: i32 = cur
            .try_get::<Option<i32>, _>("depth")
            .ok()
            .flatten()
            .unwrap_or(0);
        let old_type_id: Option<Uuid> = cur.try_get("networkSiteTypeId").ok().flatten();

        let new_parent_id = if touches_parent {
            json_uuid_field(&update_by.data, "parentSiteId")
        } else {
            old_parent_id
        };
        let new_type_id = if touches_type {
            json_uuid_field(&update_by.data, "networkSiteTypeId")
        } else {
            old_type_id
        };

        let (new_path, new_depth, parent_type_id) = if let Some(pid) = new_parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            let parent_row = sqlx::query(
                r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                   FROM "NetworkSite"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let Some(pr) = parent_row else {
                return Err(DbError::BadData(
                    "Parent site was not found in this project.".to_string(),
                ));
            };
            let parent_project: Uuid = pr
                .try_get("projectId")
                .map_err(|e| DbError::Database(e.to_string()))?;
            if parent_project != project_id {
                return Err(DbError::BadData(
                    "Parent site must belong to the same project.".to_string(),
                ));
            }
            let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
            let self_segment = format!("/{}/", site_id.to_string().to_ascii_lowercase());
            if parent_mp
                .as_deref()
                .is_some_and(|mp| mp.to_ascii_lowercase().contains(&self_segment))
                || is_site_descendant_via_parent_walk(pool, pid, site_id).await
            {
                return Err(DbError::BadData(
                    "Moving a site under one of its own descendants would create a cycle."
                        .to_string(),
                ));
            }
            let parent_depth: i32 = pr
                .try_get::<Option<i32>, _>("depth")
                .ok()
                .flatten()
                .unwrap_or(0);
            let nd = parent_depth + 1;
            if nd > MAX_NETWORK_SITE_DEPTH {
                return Err(DbError::BadData(format!(
                    "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                )));
            }
            let parent_mp_effective =
                parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
            let np = format_site_materialized_path(Some(&parent_mp_effective), site_id);
            let pt: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
            (np, nd, pt)
        } else {
            (format_site_materialized_path(None, site_id), 0, None)
        };

        validate_site_type_pairing(pool, project_id, new_type_id, parent_type_id).await?;

        update_by
            .server_set_columns
            .insert("materializedPath".to_string(), json!(new_path.clone()));
        update_by
            .server_set_columns
            .insert("depth".to_string(), json!(new_depth));

        let carry = NetworkSiteMoveCarry {
            site_id,
            project_id,
            old_path,
            new_path,
            depth_delta: new_depth - old_depth,
            old_parent_id,
            new_parent_id,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkSiteMoveCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };

        if let Some(old_prefix) = carry.old_path.as_deref().filter(|p| *p != carry.new_path) {
            let like_pat = format!("{old_prefix}%");
            let _ = sqlx::query(
                r#"UPDATE "NetworkSite"
                   SET "materializedPath" = $3 || substring("materializedPath" FROM length($2) + 1),
                       "depth" = COALESCE("depth", 0) + $4,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "_id" <> $5
                     AND "materializedPath" LIKE $6
                     AND "deletedAt" IS NULL"#,
            )
            .bind(carry.project_id)
            .bind(old_prefix)
            .bind(&carry.new_path)
            .bind(carry.depth_delta)
            .bind(carry.site_id)
            .bind(&like_pat)
            .execute(pool)
            .await;
        }

        if let Some(old_p) = carry.old_parent_id {
            request_network_site_rollup(pool, carry.project_id, old_p).await;
        }
        if let Some(new_p) = carry.new_parent_id {
            request_network_site_rollup(pool, carry.project_id, new_p).await;
        }
        Ok(())
    }
}

pub(super) async fn is_site_descendant_via_parent_walk(
    pool: &PgPool,
    candidate: Uuid,
    ancestor: Uuid,
) -> bool {
    let mut cur = Some(candidate);
    for _ in 0..=(MAX_NETWORK_SITE_DEPTH + 4) {
        let Some(id) = cur else {
            return false;
        };
        if id == ancestor {
            return true;
        }
        cur = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "parentSiteId" FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten();
    }
    false
}

pub(super) async fn validate_site_type_pairing(
    pool: &PgPool,
    project_id: Uuid,
    child_type_id: Option<Uuid>,
    parent_type_id: Option<Uuid>,
) -> Result<(), DbError> {
    let Some(ctid) = child_type_id else {
        return Ok(());
    };
    let required_parent_type: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "parentNetworkSiteTypeId"
           FROM "NetworkSiteType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ctid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(req_parent_opt) = required_parent_type else {
        return Err(DbError::BadData(
            "Selected site type does not belong to this project.".to_string(),
        ));
    };
    if let Some(req_parent) = req_parent_opt {
        if parent_type_id != Some(req_parent) {
            return Err(DbError::BadData(
                "This site type requires a parent site of its configured parent site type."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// `ModelHooks` for `"NetworkDevice"` enforcing MAC normalization, site default probe
/// inheritance, OID/table limits, monitor-backed rules, immediate poll reschedule,
/// alert policy sync, and policy monitor cleanup on delete (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkDeviceHooks {
    pub(super) plans: Arc<MonitorPlanCheck>,
}

impl NetworkDeviceHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

pub(super) struct NetworkDeviceUpdateCarry {
    pub(super) project_id: Uuid,
    pub(super) old_site_id: Option<Uuid>,
    pub(super) new_site_id: Option<Uuid>,
    /// Whether the write changes what the site rules look at, and none of where the device is.
    pub(super) reapplies_site_rules: bool,
    /// Whether it changes what the manufacturer is worked out of.
    pub(super) changes_manufacturer: bool,
    /// Whether it changes what alert policies cover a device by.
    pub(super) changes_policies: bool,
}

/// What alert policies cover a device by (`isAlertPolicyRelevantWrite`).
pub(super) const ALERT_POLICY_COLUMNS: [&str; 9] = [
    "siteId",
    "site",
    "networkDeviceRoleId",
    "networkDeviceRole",
    "labels",
    "isArchived",
    "monitoringMethod",
    "probeId",
    "probe",
];

/// The devices one write reconciles with the policies at once; more are left to the sweep
/// (`MAX_INLINE_RECONCILE_DEVICES`).
pub(super) const MAX_INLINE_RECONCILE_DEVICES: usize = 5;

/// What the site assignment rules look at of a device (`SITE_RULE_IDENTITY_COLUMNS`).
pub(super) const SITE_RULE_COLUMNS: [&str; 4] = ["hostname", "name", "sysName", "dnsName"];

/// Puts the device where the site rules put it. A failure is logged: the device is written.
pub(super) async fn assign_site_by_rules(service: &PgService, pool: &PgPool, device_id: Uuid) {
    if let Err(err) = assign_site(service, pool, device_id).await {
        tracing::error!("The site rules could not be applied to network device {device_id}: {err}");
    }
}

/// What a create says of the name discovery or a rule gave the device
/// (`recordDiscoveredNameOnCreate`): a rule's name is kept as one only while it is the
/// device's, and the discovered name is the device's unless a rule named it.
pub(super) fn record_discovered_name(data: &mut PgRow) -> Result<(), DbError> {
    let text = |data: &PgRow, column: &str| {
        data.get(column)
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let source = match data.get("discoveredNameSource") {
        None | Some(Value::Null) => None,
        Some(_) => match text(data, "discoveredNameSource") {
            None => None,
            Some(source) => Some(DeviceNameSource::read(Some(&source)).ok_or_else(|| {
                DbError::BadData(
                    "Discovered Name Source must be one of: system-name, netbios-name, dns-name, address."
                        .to_string(),
                )
            })?),
        },
    };
    let name = text(data, "name");
    let is_named_by_rule = name.is_some() && text(data, "ruleAssignedName") == name;
    let discovered_name = if is_named_by_rule {
        text(data, "discoveredName")
    } else {
        name
    };
    if !is_named_by_rule {
        data.remove("ruleAssignedName");
    }
    match (source, discovered_name) {
        (Some(source), Some(discovered_name)) => {
            data.insert("discoveredNameSource".to_string(), json!(source.as_str()));
            data.insert("discoveredName".to_string(), json!(discovered_name));
        }
        _ => {
            data.remove("discoveredNameSource");
            data.remove("discoveredName");
        }
    }
    Ok(())
}

pub(super) struct NetworkDeviceDeleteCarry {
    pub(super) devices: Vec<(Uuid, Uuid, Option<Uuid>)>,
}

#[async_trait]
impl ModelHooks for NetworkDeviceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(raw_mac) = create_by
            .data
            .get("macAddress")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let norm =
                normalize_mac_address(raw_mac).map_err(|e| DbError::BadData(e.to_string()))?;
            create_by.data.insert("macAddress".to_string(), json!(norm));
        }
        enforce_device_oid_limits(&create_by.data)?;
        record_discovered_name(&mut create_by.data)?;
        let manufacturer = ManufacturerInputs::of_row(&create_by.data).manufacturer();
        create_by
            .data
            .insert("manufacturer".to_string(), json!(manufacturer));

        let is_monitor_backed = create_by
            .data
            .get("monitoringMethod")
            .and_then(Value::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("Monitor"));
        if is_monitor_backed {
            create_by
                .data
                .insert("isPollingEnabled".to_string(), Value::Bool(false));
        } else if json_uuid_field(&create_by.data, "probeId").is_none() {
            if let (Some(pool), Some(site_id)) = (
                ctx.service.primary_pool(),
                json_uuid_field(&create_by.data, "siteId"),
            ) {
                if let Ok(Some(row)) = sqlx::query(
                    r#"SELECT "probeId", "snmpCredentialProfileId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(site_id)
                .fetch_optional(pool)
                .await
                {
                    if let Ok(Some(pid)) = row.try_get::<Option<Uuid>, _>("probeId") {
                        create_by
                            .data
                            .insert("probeId".to_string(), json!(pid.to_string()));
                    }
                    if json_uuid_field(&create_by.data, "snmpCredentialProfileId").is_none() {
                        if let Ok(Some(cred_id)) =
                            row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")
                        {
                            create_by.data.insert(
                                "snmpCredentialProfileId".to_string(),
                                json!(cred_id.to_string()),
                            );
                        }
                    }
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(created_row);
        };
        if let Some(project_id) = json_uuid_field(&created_row, "projectId") {
            // Its site first: the alert policies of the site are the device's.
            let device_id = json_uuid_field(&created_row, "_id");
            if let Some(site_id) = json_uuid_field(&created_row, "siteId") {
                request_network_site_rollup(pool, project_id, site_id).await;
            } else if let Some(device_id) = device_id {
                assign_site_by_rules(ctx.service, pool, device_id).await;
            }
            PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_devices(project_id, device_id.as_slice())
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(raw_mac) = update_by
            .data
            .get("macAddress")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let norm =
                normalize_mac_address(raw_mac).map_err(|e| DbError::BadData(e.to_string()))?;
            update_by.data.insert("macAddress".to_string(), json!(norm));
        }
        enforce_device_oid_limits(&update_by.data)?;

        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let Some(device_id) = query_single_uuid(&update_by.query) else {
            return Ok(OnUpdate::new(update_by));
        };
        let cur = sqlx::query(
            r#"SELECT "projectId", "siteId", COALESCE("monitoringMethod", 'Probe') AS "monitoringMethod",
                      "hostname", "name", "sysName", "dnsName"
               FROM "NetworkDevice"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(device_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(cur_row) = cur else {
            return Ok(OnUpdate::new(update_by));
        };

        let project_id: Uuid = cur_row
            .try_get("projectId")
            .map_err(|e| DbError::Database(e.to_string()))?;
        let old_site_id: Option<Uuid> = cur_row.try_get("siteId").ok().flatten();
        let current_method: String = cur_row
            .try_get("monitoringMethod")
            .unwrap_or_else(|_| "Probe".to_string());
        let effective_method = update_by
            .data
            .get("monitoringMethod")
            .and_then(Value::as_str)
            .unwrap_or(&current_method);

        if effective_method.eq_ignore_ascii_case("Monitor")
            && update_by.data.get("isPollingEnabled") == Some(&Value::Bool(true))
        {
            return Err(DbError::BadData(
                "Monitor-backed network devices cannot enable direct probe polling.".to_string(),
            ));
        }

        const POLL_CONFIG_FIELDS: &[&str] = &[
            "hostname",
            "probeId",
            "snmpVersion",
            "snmpCommunityString",
            "snmpPort",
            "snmpV3SecurityLevel",
            "snmpV3Username",
            "snmpV3AuthProtocol",
            "snmpV3AuthKey",
            "snmpV3PrivProtocol",
            "snmpV3PrivKey",
            "snmpCredentialProfileId",
            "snmpOids",
            "snmpTables",
            "oidTemplateId",
            "isPollingEnabled",
            "pollingIntervalInMinutes",
        ];
        if POLL_CONFIG_FIELDS
            .iter()
            .any(|k| update_by.data.contains_key(*k))
        {
            update_by
                .server_set_columns
                .insert("nextPollAt".to_string(), json!(Utc::now().to_rfc3339()));
        }

        let moves = update_by.data.contains_key("siteId");
        let new_site_id = if moves {
            json_uuid_field(&update_by.data, "siteId")
        } else {
            old_site_id
        };
        let identity = |value: Option<&str>| value.unwrap_or_default().trim().to_lowercase();
        let reapplies_site_rules = !moves
            && SITE_RULE_COLUMNS.iter().any(|column| {
                update_by.data.get(*column).is_some_and(|value| {
                    let stored: Option<&str> = cur_row.try_get(*column).ok().flatten();
                    old_site_id.is_none() || identity(value.as_str()) != identity(stored)
                })
            });
        let writes = |columns: &[&str]| {
            columns
                .iter()
                .any(|column| update_by.data.contains_key(*column))
        };
        let changes_manufacturer = writes(&MANUFACTURER_INPUTS);
        let changes_policies = writes(&ALERT_POLICY_COLUMNS);

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NetworkDeviceUpdateCarry {
                project_id,
                old_site_id,
                new_site_id,
                reapplies_site_rules,
                changes_manufacturer,
                changes_policies,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkDeviceUpdateCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        if carry.reapplies_site_rules {
            for device_id in updated_ids {
                assign_site_by_rules(ctx.service, pool, *device_id).await;
            }
        }
        if carry.changes_manufacturer {
            if let Err(err) = refresh_manufacturer(pool, updated_ids).await {
                tracing::error!(
                    "The updated network devices' makers were not worked out again: {err}"
                );
            }
        }
        if carry.changes_policies && updated_ids.len() <= MAX_INLINE_RECONCILE_DEVICES {
            PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_devices(carry.project_id, updated_ids)
                .await;
        }
        if let Some(old_s) = carry.old_site_id {
            request_network_site_rollup(pool, carry.project_id, old_s).await;
        }
        if let Some(new_s) = carry.new_site_id.filter(|s| Some(*s) != carry.old_site_id) {
            request_network_site_rollup(pool, carry.project_id, new_s).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for col in ["_id", "projectId", "siteId"] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let devices: Vec<(Uuid, Uuid, Option<Uuid>)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    json_uuid_field(r, "_id")?,
                    json_uuid_field(r, "projectId")?,
                    json_uuid_field(r, "siteId"),
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(NetworkDeviceDeleteCarry { devices }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<NetworkDeviceDeleteCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        for (device_id, project_id, site_id) in carry.devices {
            // Delete policy-owned monitors belonging to the deleted device.
            let _ = sqlx::query(
                r#"UPDATE "Monitor"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "autoProvisionedNetworkDeviceId" = $2
                     AND "networkAlertPolicyId" IS NOT NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(device_id)
            .execute(pool)
            .await;

            if let Some(sid) = site_id {
                request_network_site_rollup(pool, project_id, sid).await;
            }
        }
        Ok(())
    }
}

pub(super) fn enforce_device_oid_limits(data: &PgRow) -> Result<(), DbError> {
    if let Some(oids) = data.get("snmpOids").and_then(Value::as_array) {
        if oids.len() > MAX_NETWORK_DEVICE_CUSTOM_OIDS {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_OIDS} custom SNMP OIDs."
            )));
        }
    }
    if let Some(tables) = data.get("snmpTables").and_then(Value::as_array) {
        if tables.len() > MAX_NETWORK_DEVICE_CUSTOM_TABLES {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_TABLES} custom SNMP tables."
            )));
        }
    }
    Ok(())
}

/// `ModelHooks` for `"NetworkAlertPolicy"` keeping policy-owned monitors and
/// `coveredDeviceCount` continuously synchronized (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkAlertPolicyHooks {
    pub(super) plans: Arc<MonitorPlanCheck>,
}

impl NetworkAlertPolicyHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

#[async_trait]
impl ModelHooks for NetworkAlertPolicyHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let scope = NormalizedAlertPolicyScope::from_json(create_by.data.get("scope"));
        create_by.data.insert("scope".to_string(), scope.to_json());
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(project_id)) = (
            ctx.service.primary_pool(),
            json_uuid_field(&created_row, "_id"),
            json_uuid_field(&created_row, "projectId"),
        ) {
            let mut run = PolicyRunContext::new(project_id);
            if let Err(err) = PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_policy(pid, &mut run)
                .await
            {
                tracing::warn!(
                    policy_id = %pid,
                    project_id = %project_id,
                    error = %err,
                    "NetworkAlertPolicyHooks: failed to sync alert policy on create"
                );
            }
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("scope") {
            let scope = NormalizedAlertPolicyScope::from_json(update_by.data.get("scope"));
            update_by.data.insert("scope".to_string(), scope.to_json());
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        let mut run = PolicyRunContext::new(Uuid::nil());
        for &pid in updated_ids {
            if let Err(err) = engine.sync_policy(pid, &mut run).await {
                tracing::warn!(
                    policy_id = %pid,
                    error = %err,
                    "NetworkAlertPolicyHooks: failed to sync alert policy on update"
                );
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let policy_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| {
                r.get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
            })
            .collect();
        if policy_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let owned: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "networkAlertPolicyId", "_id", "projectId"
               FROM "Monitor"
               WHERE "networkAlertPolicyId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&policy_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        if owned.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(NetworkAlertPolicyDeleteCarry(owned)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        if let Some(NetworkAlertPolicyDeleteCarry(owned)) = on_delete
            .carry_forward
            .take::<NetworkAlertPolicyDeleteCarry>()
        {
            let deleted_set: std::collections::HashSet<Uuid> =
                deleted_ids.iter().copied().collect();
            let mut by_policy: std::collections::HashMap<Uuid, Vec<(Uuid, Uuid)>> =
                std::collections::HashMap::new();
            for (policy_id, monitor_id, project_id) in owned {
                if deleted_set.is_empty() || deleted_set.contains(&policy_id) {
                    by_policy
                        .entry(policy_id)
                        .or_default()
                        .push((monitor_id, project_id));
                }
            }
            for (pid, monitors) in by_policy {
                engine.delete_monitors_by_ids(pid, &monitors).await;
            }
        } else {
            for &pid in deleted_ids {
                engine.delete_monitors_of_policy(pid).await;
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

struct NetworkAlertPolicyDeleteCarry(Vec<(Uuid, Uuid, Uuid)>);
