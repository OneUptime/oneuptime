//! Hooks for `MonitorProbe` (Node's `MonitorProbeService`).
//!
//! Composes cleanly on top of `service_references`'s `register_base("MonitorProbe", ...)`.
//! - On create: requires `monitorId` and `probeId`, verifies the monitor is a probeable
//!   `MonitorType` (matching `MonitorTypeHelper.isProbableMonitor`), rejects duplicate
//!   `(monitorId, probeId)`, and defaults `nextPingAt`/`lastPingAt` to now.
//! - On update: rejects clearing `probeId`, rejects duplicate `(monitorId, probeId)` when
//!   switching probes, resets `lastMonitoringLog`/`lastCheckTimes`/`lastPingAt`/`nextPingAt`
//!   when `probeId` changed, and sets `nextPingAt = now` when re-enabled (`isEnabled = true`).
//! - On find success: everybody but OneUptime itself reads `lastMonitoringLog` as the monitor's
//!   logs would keep it, whichever server stored it. It is stored as the probe sent it, for probe
//!   agreement judges it again.
//! - On create/update success: records a probe pending-work hint in Valkey (`deps.cache`).
//! - On create/update/delete success: the monitor says again whether a probe checks it, and its
//!   owners are told when that changed ([`refresh_probe_flags`]).

use crate::deps::HookCache;
use crate::probe_flags::{self, ProbesNews};
use crate::probe_pending_work;
use crate::service_references::table_named;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::record_rows::RowWithRecord;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_monitor_text::evidence_redaction::redact_last_checks;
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

/// What marks the rows a new monitor is created with, in the `miscDataProps` of OneUptime's own
/// create of them. They are written one by one, and what the first of them says of the monitor is
/// not what they all do: the monitor's own hooks look once they are all there.
pub(crate) const CREATED_WITH_ITS_MONITOR: &str = "createdWithItsMonitor";

/// The answer to a probe a monitor has already.
const PROBE_ALREADY_ADDED: &str = "Probe is already added to this monitor.";

/// The monitor a monitor probe's row belongs to.
fn monitor_of(row: &PgRow) -> Option<Uuid> {
    let id = row.get("monitorId").and_then(relation_id::read)?;
    Uuid::parse_str(id.trim()).ok()
}

/// Returns `true` if `monitor_type` is probeable (`MonitorTypeHelper.isProbableMonitor`).
pub fn is_probable_monitor(monitor_type: &str) -> bool {
    PROBEABLE_MONITOR_TYPES.contains(&monitor_type)
}

/// A probe that a new monitor is given, and whether it checks the monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeOfNewMonitor {
    pub(crate) probe_id: String,
    pub(crate) is_enabled: bool,
}

/// The rows of a new monitor's `probes`, to be written with it: due at once, as one that is added
/// later is.
pub(crate) fn probes_of_new_monitor(
    project_id: &str,
    monitor_id: &str,
    probes: Vec<ProbeOfNewMonitor>,
) -> Result<Vec<RowWithRecord>, DbError> {
    let table = table_named("MonitorProbe")?;
    let now = Utc::now().to_rfc3339();
    let row = |probe: ProbeOfNewMonitor| {
        let columns = [
            ("projectId", json!(project_id)),
            ("monitorId", json!(monitor_id)),
            ("probeId", Value::String(probe.probe_id)),
            ("isEnabled", Value::Bool(probe.is_enabled)),
            ("nextPingAt", json!(now)),
            ("lastPingAt", json!(now)),
        ];
        let columns = columns.map(|(column, value)| (column.to_string(), value));
        RowWithRecord {
            table,
            data: Map::from_iter(columns),
        }
    };
    Ok(probes.into_iter().map(row).collect())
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
    /// The monitors whose probe is another one now, or was switched on or off.
    monitors_to_refresh: Vec<Uuid>,
    affected_probe_ids: Vec<String>,
}

/// The monitors a delete takes probes off, read while their rows are still there.
#[derive(Debug, Clone)]
struct MonitorProbeDeleteCarry(Vec<Uuid>);

#[derive(Debug, Clone)]
struct MonitorProbeFindCarry {
    added_monitor_id: bool,
}

/// `Probe.connectionStatus` of a probe OneUptime stopped hearing from (Node's
/// `ProbeConnectionStatus.Disconnected`).
pub(crate) const PROBE_DISCONNECTED: &str = "disconnected";

/// Has each of `monitor_ids` say again whether a probe checks it: no probe is switched on for it
/// (`isNoProbeEnabledOnThisMonitor`), or every one that is stopped answering
/// (`isAllProbesDisconnectedFromThisMonitor`). Node's `MonitorService.syncMonitorProbeFlags`.
///
/// Only these monitors, never every monitor of the probe: a global probe checks thousands. What
/// changed is written as the monitor's own update, so its open pages and its workflows hear of
/// it, and its owners are told. The probe's row is saved by now, so a failure is logged and is
/// not the request's.
pub(crate) async fn refresh_probe_flags(service: &PgService, monitor_ids: &[Uuid]) {
    let (Some(pool), false) = (service.primary_pool(), monitor_ids.is_empty()) else {
        return;
    };
    if let Err(err) = write_changed_probe_flags(service, pool, monitor_ids).await {
        tracing::error!(error = %err, "could not refresh which monitors no probe checks");
    }
}

async fn write_changed_probe_flags(
    service: &PgService,
    pool: &PgPool,
    monitor_ids: &[Uuid],
) -> Result<(), DbError> {
    let monitors: Vec<(Uuid, bool, bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT m."_id",
                  COALESCE(m."isNoProbeEnabledOnThisMonitor", false),
                  COALESCE(m."isAllProbesDisconnectedFromThisMonitor", false),
                  COUNT(mp."_id") > 0,
                  COALESCE(BOOL_OR(p."isGlobalProbe"), false),
                  COUNT(mp."_id") > COUNT(mp."_id") FILTER (WHERE p."connectionStatus" = $3)
           FROM "Monitor" m
           LEFT JOIN "MonitorProbe" mp
             ON mp."monitorId" = m."_id" AND mp."isEnabled" AND mp."deletedAt" IS NULL
           LEFT JOIN "Probe" p ON p."_id" = mp."probeId" AND p."deletedAt" IS NULL
           WHERE m."_id" = ANY($1) AND m."deletedAt" IS NULL AND m."monitorType" = ANY($2)
           GROUP BY m."_id""#,
    )
    .bind(monitor_ids)
    .bind(PROBEABLE_MONITOR_TYPES)
    .bind(PROBE_DISCONNECTED)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let table = table_named("Monitor")?;
    for (monitor, said_no_probe, said_all_gone, has_probe, has_global, hears_of_one) in monitors {
        let all_gone = if !has_probe {
            // That no probe is on says it already.
            false
        } else if has_global && service.rbac().is_billing_enabled {
            // OneUptime Cloud looks after its global probes itself.
            said_all_gone
        } else {
            !hears_of_one
        };
        let mut changes = PgRow::new();
        if said_no_probe == has_probe {
            changes.insert(
                "isNoProbeEnabledOnThisMonitor".to_string(),
                Value::Bool(!has_probe),
            );
        }
        if said_all_gone != all_gone {
            changes.insert(
                "isAllProbesDisconnectedFromThisMonitor".to_string(),
                Value::Bool(all_gone),
            );
        }
        if !changes.is_empty() {
            let root = InteractionProps::root();
            service
                .update_one_by_id(table, monitor, changes, None, &root)
                .await?;
            let before = (said_no_probe, said_all_gone);
            if let Some(news) = ProbesNews::of(before, (!has_probe, all_gone)) {
                probe_flags::tell_owners(pool, monitor, news).await;
            }
        }
    }
    Ok(())
}

/// What a monitor says of how its last checks are shown.
struct LastChecksMonitor {
    keeps_response_content: bool,
    steps: Value,
}

/// The monitors of `ids`, for [`redact_last_checks`] to go by.
async fn monitors_of_last_checks(
    service: &PgService,
    ids: BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, LastChecksMonitor>, DbError> {
    let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({"_type": "Includes", "value": ids}),
    )]);
    let select = ["_id", "keepResponseContent", "monitorSteps"]
        .map(|column| (column.to_string(), Value::Bool(true)));
    let found = service
        .find_by(
            table_named("Monitor")?,
            query,
            Some(&Map::from_iter(select)),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let monitors = found.rows.into_iter().filter_map(|mut row| {
        let id = Uuid::parse_str(row.get("_id")?.as_str()?).ok()?;
        let monitor = LastChecksMonitor {
            // It does, unless that was switched off.
            keeps_response_content: row.get("keepResponseContent") != Some(&Value::Bool(false)),
            steps: row.remove("monitorSteps").unwrap_or_default(),
        };
        Some((id, monitor))
    });
    Ok(monitors.collect())
}

/// Whether a row holds a check to mask.
fn holds_last_checks(row: &PgRow) -> bool {
    match row.get("lastMonitoringLog") {
        None | Some(Value::Null) => false,
        Some(Value::Object(checks)) => !checks.is_empty(),
        Some(_) => true,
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
                return Err(DbError::BadData(PROBE_ALREADY_ADDED.to_string()));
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
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let CreateBy {
            props,
            misc_data_props,
            ..
        } = &on_create.create_by;
        let is_marked = misc_data_props.get(CREATED_WITH_ITS_MONITOR) == Some(&Value::Bool(true));
        if !(props.is_root && is_marked) {
            refresh_probe_flags(ctx.service, monitor_of(&created).as_slice()).await;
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
        let switches = update_by.data.contains_key("isEnabled");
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
        let mut monitors_to_refresh = Vec::new();
        let mut monitors_given_the_probe = HashSet::new();
        let mut affected_probe_ids = BTreeSet::new();

        for row in &rows {
            let Some(row_id) = row.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let monitor = monitor_of(row);
            if switches {
                monitors_to_refresh.extend(monitor);
            }
            let old_probe_id = row.get("probeId").and_then(Value::as_str).unwrap_or("");
            if !old_probe_id.is_empty() {
                affected_probe_ids.insert(old_probe_id.to_string());
            }

            if let Some(ref target_probe_id) = new_probe_id {
                affected_probe_ids.insert(target_probe_id.clone());
                if !old_probe_id.eq_ignore_ascii_case(target_probe_id) {
                    if let Some(monitor_id) = row.get("monitorId").and_then(Value::as_str) {
                        // Two rows of one monitor cannot both be given it.
                        if !monitors_given_the_probe.insert(monitor_id.to_ascii_lowercase()) {
                            return Err(DbError::BadData(PROBE_ALREADY_ADDED.to_string()));
                        }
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
                            return Err(DbError::BadData(PROBE_ALREADY_ADDED.to_string()));
                        }
                    }
                    probe_changed_row_ids.push(row_id.to_string());
                    monitors_to_refresh.extend(monitor);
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
                monitors_to_refresh,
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

        let reassigned: Vec<String> = carry
            .probe_changed_row_ids
            .into_iter()
            .filter(|id| Uuid::parse_str(id).is_ok_and(|id| updated_ids.contains(&id)))
            .collect();
        if !reassigned.is_empty() {
            let now = Value::String(Utc::now().to_rfc3339());
            let mut reset_query = Map::new();
            reset_query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": reassigned }),
            );
            let mut reset_data = PgRow::new();
            reset_data.insert("lastMonitoringLog".to_string(), Value::Object(Map::new()));
            reset_data.insert("lastCheckTimes".to_string(), Value::Object(Map::new()));
            reset_data.insert("lastPingAt".to_string(), now.clone());
            reset_data.insert("nextPingAt".to_string(), now);

            let reset = UpdateBy::new(reset_query, reset_data, InteractionProps::root_no_hooks());
            // The new probe is saved: this failing does not undo it.
            if let Err(err) = ctx.service.update_by(ctx.table, reset).await {
                tracing::error!(error = %err, "could not clear the last check of another probe");
            }
        }

        refresh_probe_flags(ctx.service, &carry.monitors_to_refresh).await;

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
        let select = Map::from_iter([("monitorId".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let monitors = rows.iter().filter_map(monitor_of).collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(MonitorProbeDeleteCarry(monitors)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(MonitorProbeDeleteCarry(monitors)) = on_delete.carry_forward.take() {
            refresh_probe_flags(ctx.service, &monitors).await;
        }
        Ok(())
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

        let with_checks = || rows.iter().filter(|row| holds_last_checks(row));
        if with_checks().next().is_some() {
            let ids = with_checks().filter_map(monitor_of).collect();
            let monitors = monitors_of_last_checks(ctx.service, ids).await?;
            for row in rows.iter_mut().filter(|row| holds_last_checks(row)) {
                let monitor = monitor_of(row).and_then(|id| monitors.get(&id));
                // Of a monitor that is not there nobody knows the switch: no content is shown.
                let (steps, keeps) = monitor.map_or((&Value::Null, false), |monitor| {
                    (&monitor.steps, monitor.keeps_response_content)
                });
                if let Some(checks) = row.get_mut("lastMonitoringLog") {
                    *checks = redact_last_checks(checks, steps, keeps);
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
