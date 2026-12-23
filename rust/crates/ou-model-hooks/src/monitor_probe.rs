//! Hooks for `MonitorProbe` (Node's `MonitorProbeService`).
//!
//! Composes cleanly on top of `service_references`'s `register_base("MonitorProbe", ...)`.
//! - On create: requires `monitorId` and `probeId`, verifies the monitor is a probeable
//!   `MonitorType` (matching `MonitorTypeHelper.isProbableMonitor`), rejects duplicate
//!   `(monitorId, probeId)`, and defaults `nextPingAt`/`lastPingAt` to now.
//! - On update: rejects clearing `probeId`, rejects duplicate `(monitorId, probeId)` when
//!   switching probes, resets `lastMonitoringLog`/`lastCheckTimes`/`lastPingAt`/`nextPingAt`
//!   when `probeId` changed, and sets `nextPingAt = now` when re-enabled (`isEnabled = true`).
//! - On find success: redacts response/request bodies and headers inside `lastMonitoringLog` for
//!   non-root callers when the monitor's `keepResponseContent` is `false`.
//! - On create/update success: records a probe pending-work hint in Valkey (`deps.cache`).

use crate::deps::HookCache;
use crate::js;
use crate::probe_pending_work;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Key prefix and TTL for probe pending-work hints (`ProbePendingWorkHints.ts`).
pub use crate::probe_pending_work::{PROBE_PENDING_WORK_KEY_PREFIX, PROBE_PENDING_WORK_TTL};

/// Probeable monitor types matching `MonitorTypeHelper.isProbableMonitor` in
/// `packages/Common/Types/Monitor/MonitorType.ts`.
pub const PROBEABLE_MONITOR_TYPES: &[&str] = &[
    "API",
    "Website",
    "IP",
    "Ping",
    "Port",
    "SSL Certificate",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "SQL Query",
    "Database",
    "External Status Page",
];

const REDACTED_MONITOR_LOG_FIELDS: &[&str] = &[
    "responseBody",
    "requestBody",
    "responseHeaders",
    "requestHeaders",
];

/// Returns `true` if `monitor_type` is probeable (`MonitorTypeHelper.isProbableMonitor`).
pub fn is_probable_monitor(monitor_type: &str) -> bool {
    PROBEABLE_MONITOR_TYPES.contains(&monitor_type)
}

/// Model hooks for `MonitorProbe`.
#[derive(Clone, Default)]
pub struct MonitorProbeHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for MonitorProbeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorProbeHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl MonitorProbeHooks {
    /// Creates `MonitorProbeHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn mark_probes_pending(&self, probe_ids: impl IntoIterator<Item = String>) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let unique: BTreeSet<String> = probe_ids
            .into_iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        for probe_id in unique {
            probe_pending_work::mark_pending(
                cache,
                &probe_id,
                probe_pending_work::feature::MONITORS,
            )
            .await;
        }
    }
}

#[derive(Debug, Clone)]
struct MonitorProbeUpdateCarry {
    probe_changed_row_ids: Vec<String>,
    probe_changed_monitor_ids: Vec<(Uuid, Uuid)>,
    enabled_touched_monitor_ids: Vec<(Uuid, Uuid)>,
    affected_probe_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct MonitorProbeDeleteCarry {
    /// `(monitor_probe_id, monitor_id)` captured before deletion.
    entries: Vec<(Uuid, Uuid)>,
}

#[derive(Debug, Clone)]
struct MonitorProbeFindCarry {
    added_monitor_id: bool,
}

const PROBE_CONNECTION_STATUS_DISCONNECTED: &str = "disconnected";

/// Recomputes `Monitor.isNoProbeEnabledOnThisMonitor` and
/// `Monitor.isAllProbesDisconnectedFromThisMonitor` for `monitor_ids` (`A5-T2-10`, matching
/// `MonitorService.syncMonitorProbeFlags`). Best-effort: logs errors without failing the write.
pub async fn refresh_monitor_probe_flags_for_monitors(
    pool: &PgPool,
    monitor_ids: &[Uuid],
    billing_enabled: bool,
) {
    let mut deduped: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for &id in monitor_ids {
        if seen.insert(id) {
            deduped.push(id);
        }
    }
    if deduped.is_empty() {
        return;
    }
    let probable_types: Vec<&str> = PROBEABLE_MONITOR_TYPES.to_vec();
    let update_res = sqlx::query(
        r#"WITH target AS (
             SELECT m."_id" AS "monitorId",
                    COALESCE(m."isNoProbeEnabledOnThisMonitor", false) AS "oldNoProbe",
                    COALESCE(m."isAllProbesDisconnectedFromThisMonitor", false) AS "oldAllDisconnected",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                    ) AS "hasEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      INNER JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND p."isGlobalProbe" = true
                    ) AS "hasGlobalEnabled",
                    EXISTS (
                      SELECT 1
                      FROM "MonitorProbe" mp
                      LEFT JOIN "Probe" p
                        ON p."_id" = mp."probeId"
                       AND p."deletedAt" IS NULL
                      WHERE mp."monitorId" = m."_id"
                        AND mp."deletedAt" IS NULL
                        AND mp."isEnabled" = true
                        AND LOWER(COALESCE(p."connectionStatus", '')) <> $4
                    ) AS "hasNonDisconnectedEnabled"
             FROM "Monitor" m
             WHERE m."_id" = ANY($1::uuid[])
               AND m."deletedAt" IS NULL
               AND m."monitorType" = ANY($2::text[])
           ),
           calc AS (
             SELECT "monitorId",
                    "oldNoProbe",
                    NOT "hasEnabled" AS "newNoProbe",
                    "oldAllDisconnected",
                    CASE
                      WHEN NOT "hasEnabled" THEN false
                      WHEN $3::boolean AND "hasGlobalEnabled" THEN "oldAllDisconnected"
                      ELSE NOT "hasNonDisconnectedEnabled"
                    END AS "newAllDisconnected"
             FROM target
           )
           UPDATE "Monitor" AS m
           SET "isNoProbeEnabledOnThisMonitor" = calc."newNoProbe",
               "isAllProbesDisconnectedFromThisMonitor" = calc."newAllDisconnected",
               "updatedAt" = CURRENT_TIMESTAMP
           FROM calc
           WHERE m."_id" = calc."monitorId"
             AND (
               calc."oldNoProbe" IS DISTINCT FROM calc."newNoProbe"
               OR calc."oldAllDisconnected" IS DISTINCT FROM calc."newAllDisconnected"
             )"#,
    )
    .bind(&deduped)
    .bind(&probable_types)
    .bind(billing_enabled)
    .bind(PROBE_CONNECTION_STATUS_DISCONNECTED)
    .execute(pool)
    .await;

    if let Err(err) = update_res {
        tracing::warn!(
            error = %err,
            "MonitorProbeHooks: failed refreshing monitor probe status flags"
        );
    }
}

fn redact_log_entry(map: &mut Map<String, Value>) {
    let mut removed_any = false;
    for field in REDACTED_MONITOR_LOG_FIELDS {
        if map.remove(*field).is_some() {
            removed_any = true;
        }
    }
    if removed_any {
        map.insert("isResponseContentOmitted".to_string(), Value::Bool(true));
    }
}

/// Redacts request/response bodies and headers inside `lastMonitoringLog` (which is keyed by
/// monitor step ID, or may carry fields directly) and marks `isResponseContentOmitted = true`.
fn redact_monitoring_log(value: &mut Value) {
    let Some(outer) = value.as_object_mut() else {
        return;
    };

    let has_top_level_sensitive = REDACTED_MONITOR_LOG_FIELDS
        .iter()
        .any(|f| outer.contains_key(*f));
    if has_top_level_sensitive {
        redact_log_entry(outer);
    }

    for entry in outer.values_mut() {
        if let Some(step_obj) = entry.as_object_mut() {
            redact_log_entry(step_obj);
        }
    }
}

#[async_trait]
impl ModelHooks for MonitorProbeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let monitor_id = read_consistent(&create_by.data, &["monitorId", "monitor"], "Monitor")?;
        let probe_id = read_consistent(&create_by.data, &["probeId", "probe"], "Probe")?;

        if let Some(ref mid) = monitor_id {
            let Some(monitor_table) = find_pg_table("Monitor") else {
                return Err(DbError::Database(
                    "Monitor table metadata missing.".to_string(),
                ));
            };
            let mut monitor_query = Map::new();
            monitor_query.insert("_id".to_string(), Value::String(mid.clone()));
            let monitor_select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("monitorType".to_string(), Value::Bool(true)),
            ]);
            let found_monitors = ctx
                .service
                .find_by(
                    monitor_table,
                    monitor_query,
                    Some(&monitor_select),
                    None,
                    0,
                    1,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?;
            let Some(monitor) = found_monitors.rows.first() else {
                return Err(DbError::BadData("Monitor not found.".to_string()));
            };
            let monitor_type = monitor
                .get("monitorType")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !is_probable_monitor(monitor_type) {
                return Err(DbError::BadData(
                    "This monitor cannot be monitored by a probe.".to_string(),
                ));
            }
        }

        if let (Some(mid), Some(pid)) = (monitor_id, probe_id) {
            let mut dup_query = Map::new();
            dup_query.insert("monitorId".to_string(), Value::String(mid));
            dup_query.insert("probeId".to_string(), Value::String(pid));
            let existing_count = ctx
                .service
                .count_by(
                    ctx.table,
                    dup_query,
                    None,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .count;
            if existing_count > 0 {
                return Err(DbError::BadData(
                    "Probe is already added to this monitor.".to_string(),
                ));
            }
        }

        let now = Value::String(Utc::now().to_rfc3339());
        if !create_by.data.contains_key("nextPingAt")
            || create_by.data.get("nextPingAt").is_some_and(Value::is_null)
        {
            create_by.data.insert("nextPingAt".to_string(), now.clone());
        }
        if !create_by.data.contains_key("lastPingAt")
            || create_by.data.get("lastPingAt").is_some_and(Value::is_null)
        {
            create_by.data.insert("lastPingAt".to_string(), now);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if read_consistent(
            &on_create.create_by.data,
            &["monitorId", "monitor"],
            "Monitor",
        )?
        .is_none()
        {
            return Err(DbError::BadData("Monitor ID is required.".to_string()));
        }
        if read_consistent(&on_create.create_by.data, &["probeId", "probe"], "Probe")?.is_none() {
            return Err(DbError::BadData("Probe ID is required.".to_string()));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(monitor_id) = created
            .get("monitorId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            if let Some(pool) = ctx.service.primary_pool() {
                refresh_monitor_probe_flags_for_monitors(
                    pool,
                    &[monitor_id],
                    ctx.service.rbac().is_billing_enabled,
                )
                .await;
            }
        }
        if let Some(probe_id) = created.get("probeId").and_then(Value::as_str) {
            self.mark_probes_pending([probe_id.to_string()]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_probe =
            update_by.data.contains_key("probeId") || update_by.data.contains_key("probe");
        let touches_enabled = update_by.data.contains_key("isEnabled");
        let new_probe_id = if touches_probe {
            let parsed = read_consistent(&update_by.data, &["probeId", "probe"], "Probe")?;
            let Some(pid) = parsed else {
                return Err(DbError::BadData("Probe is required.".to_string()));
            };
            Some(pid)
        } else {
            None
        };

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("monitorId".to_string(), Value::Bool(true)),
            ("probeId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let mut probe_changed_row_ids = Vec::new();
        let mut probe_changed_monitor_ids = Vec::new();
        let mut enabled_touched_monitor_ids = Vec::new();
        let mut affected_probe_ids = BTreeSet::new();

        for row in &rows {
            let Some(row_id) = row.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let row_uuid = Uuid::parse_str(row_id.trim()).ok();
            let monitor_uuid = row
                .get("monitorId")
                .and_then(relation_id::read)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            if touches_enabled {
                if let (Some(rid), Some(mid)) = (row_uuid, monitor_uuid) {
                    enabled_touched_monitor_ids.push((rid, mid));
                }
            }
            let old_probe_id = row.get("probeId").and_then(Value::as_str).unwrap_or("");
            if !old_probe_id.is_empty() {
                affected_probe_ids.insert(old_probe_id.to_string());
            }

            if let Some(ref target_probe_id) = new_probe_id {
                affected_probe_ids.insert(target_probe_id.clone());
                if !old_probe_id.eq_ignore_ascii_case(target_probe_id) {
                    if let Some(monitor_id) = row.get("monitorId").and_then(Value::as_str) {
                        let mut dup_query = Map::new();
                        dup_query.insert(
                            "monitorId".to_string(),
                            Value::String(monitor_id.to_string()),
                        );
                        dup_query.insert(
                            "probeId".to_string(),
                            Value::String(target_probe_id.clone()),
                        );
                        dup_query.insert(
                            "_id".to_string(),
                            json!({ "_type": "NotEqual", "value": row_id }),
                        );
                        let dup_count = ctx
                            .service
                            .count_by(
                                ctx.table,
                                dup_query,
                                None,
                                &InteractionProps::root_no_hooks(),
                                false,
                            )
                            .await?
                            .count;
                        if dup_count > 0 {
                            return Err(DbError::BadData(
                                "Probe is already added to this monitor.".to_string(),
                            ));
                        }
                    }
                    probe_changed_row_ids.push(row_id.to_string());
                    if let (Some(rid), Some(mid)) = (row_uuid, monitor_uuid) {
                        probe_changed_monitor_ids.push((rid, mid));
                    }
                }
            }
        }

        if update_by.data.get("isEnabled") == Some(&Value::Bool(true)) {
            update_by.server_set_columns.insert(
                "nextPingAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(MonitorProbeUpdateCarry {
                probe_changed_row_ids,
                probe_changed_monitor_ids,
                enabled_touched_monitor_ids,
                affected_probe_ids: affected_probe_ids.into_iter().collect(),
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update
            .carry_forward
            .get::<MonitorProbeUpdateCarry>()
            .cloned()
        else {
            return Ok(());
        };

        let updated_set: HashSet<Uuid> = updated_ids.iter().copied().collect();
        let actually_changed_row_ids: Vec<String> = if updated_set.is_empty() {
            carry.probe_changed_row_ids
        } else {
            carry
                .probe_changed_row_ids
                .into_iter()
                .filter(|id| {
                    Uuid::parse_str(id.trim())
                        .ok()
                        .is_some_and(|u| updated_set.contains(&u))
                })
                .collect()
        };

        if !actually_changed_row_ids.is_empty() {
            let now = Value::String(Utc::now().to_rfc3339());
            let mut reset_query = Map::new();
            reset_query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": actually_changed_row_ids }),
            );
            let mut reset_data = PgRow::new();
            reset_data.insert("lastMonitoringLog".to_string(), Value::Object(Map::new()));
            reset_data.insert("lastCheckTimes".to_string(), Value::Object(Map::new()));
            reset_data.insert("lastPingAt".to_string(), now.clone());
            reset_data.insert("nextPingAt".to_string(), now);

            ctx.service
                .update_by(
                    ctx.table,
                    UpdateBy::new(reset_query, reset_data, InteractionProps::root_no_hooks()),
                )
                .await?;
        }

        let mut monitors_to_refresh: Vec<Uuid> = Vec::new();
        for (rid, mid) in carry
            .probe_changed_monitor_ids
            .into_iter()
            .chain(carry.enabled_touched_monitor_ids)
        {
            if updated_set.is_empty() || updated_set.contains(&rid) {
                monitors_to_refresh.push(mid);
            }
        }
        if !monitors_to_refresh.is_empty() {
            if let Some(pool) = ctx.service.primary_pool() {
                refresh_monitor_probe_flags_for_monitors(
                    pool,
                    &monitors_to_refresh,
                    ctx.service.rbac().is_billing_enabled,
                )
                .await;
            }
        }

        if !carry.affected_probe_ids.is_empty() {
            self.mark_probes_pending(carry.affected_probe_ids).await;
        }

        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("monitorId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let entries: Vec<(Uuid, Uuid)> = rows
            .into_iter()
            .filter_map(|row| {
                let rid = row
                    .get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
                let mid = row
                    .get("monitorId")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
                Some((rid, mid))
            })
            .collect();
        if entries.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(MonitorProbeDeleteCarry { entries }),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<MonitorProbeDeleteCarry>() else {
            return Ok(());
        };
        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let monitor_ids: Vec<Uuid> = carry
            .entries
            .into_iter()
            .filter(|(rid, _)| deleted_set.is_empty() || deleted_set.contains(rid))
            .map(|(_, mid)| mid)
            .collect();
        if !monitor_ids.is_empty() {
            if let Some(pool) = ctx.service.primary_pool() {
                refresh_monitor_probe_flags_for_monitors(
                    pool,
                    &monitor_ids,
                    ctx.service.rbac().is_billing_enabled,
                )
                .await;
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

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if find_by.props.is_root {
            return Ok(OnFind::new(find_by));
        }

        let mut added_monitor_id = false;
        if let Some(select) = find_by.select.as_mut() {
            let asks_for_log = select
                .get("lastMonitoringLog")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
            if asks_for_log && !select.contains_key("monitorId") {
                select.insert("monitorId".to_string(), Value::Bool(true));
                added_monitor_id = true;
            }
        }

        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(MonitorProbeFindCarry { added_monitor_id }),
        ))
    }

    async fn on_find_success(
        &self,
        ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if on_find.find_by.props.is_root {
            return Ok(rows);
        }

        let added_monitor_id = on_find
            .carry_forward
            .get::<MonitorProbeFindCarry>()
            .is_some_and(|c| c.added_monitor_id);

        let monitor_ids: BTreeSet<String> = rows
            .iter()
            .filter(|row| row.get("lastMonitoringLog").is_some_and(|v| !v.is_null()))
            .filter_map(|row| {
                row.get("monitorId")
                    .and_then(Value::as_str)
                    .map(js::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase())
            })
            .collect();

        if !monitor_ids.is_empty() {
            if let Some(monitor_table) = find_pg_table("Monitor") {
                let ids_vec: Vec<String> = monitor_ids.into_iter().collect();
                let mut query = Map::new();
                query.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": ids_vec }),
                );
                let select = Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    ("keepResponseContent".to_string(), Value::Bool(true)),
                ]);
                let found = ctx
                    .service
                    .find_by(
                        monitor_table,
                        query,
                        Some(&select),
                        None,
                        0,
                        ou_wire::LIMIT_MAX,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?;

                let mut keep_by_monitor: HashMap<String, bool> = HashMap::new();
                for m in &found.rows {
                    if let Some(id) = m.get("_id").and_then(Value::as_str) {
                        let keep = m
                            .get("keepResponseContent")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        keep_by_monitor.insert(id.to_ascii_lowercase(), keep);
                    }
                }

                for row in &mut rows {
                    let monitor_id = row
                        .get("monitorId")
                        .and_then(Value::as_str)
                        .map(|s| s.to_ascii_lowercase());
                    let should_redact = monitor_id
                        .as_deref()
                        .and_then(|id| keep_by_monitor.get(id))
                        .is_some_and(|keep| !*keep);
                    if should_redact {
                        if let Some(log_val) = row.get_mut("lastMonitoringLog") {
                            redact_monitoring_log(log_val);
                        }
                    }
                }
            }
        }

        if added_monitor_id {
            for row in &mut rows {
                row.remove("monitorId");
            }
        }

        Ok(rows)
    }
}
