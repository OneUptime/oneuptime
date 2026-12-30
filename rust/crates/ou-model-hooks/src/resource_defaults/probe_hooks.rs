//! `Probe` lifecycle hooks (`ProbeService`, `#16550`):
//! - `on_before_create`: defaults `key` to a fresh UUID and `probeVersion` to `"1.0.0"`.
//! - `on_before_update`: refuses a name or a description for a probe whose own environment sets
//!   it, snapshots previous keys (for `ProbeKeyRefusals.rememberKeyReset`) and detects
//!   `connectionStatus` transitions.
//! - `on_update_success`: revokes `probe-auth-key-hash-<probeId>` with the `"revoked"`
//!   sentinel (120s TTL) whenever `key`, `isGlobalProbe`, `projectId`, `project`, or
//!   `deletedAt` changes; records `probe-key-reset-<probeId>` (7d TTL) on key rotation;
//!   bumps `snmp-trap-receiver-users-generation` (`probe:<probeId>`) on probe scope
//!   changes; and refreshes `Monitor.{isNoProbeEnabledOnThisMonitor,
//!   isAllProbesDisconnectedFromThisMonitor}` on `connectionStatus` flips, and has the owners of
//!   the monitors that changed told: a global probe that was gone is written as connected when it
//!   registers again, so the job that looks at every probe each minute finds no change to tell of.
//! - `on_delete_success` / `on_hard_delete_success`: revokes `probe-auth-key-hash-<probeId>`
//!   and bumps `snmp-trap-receiver-users-generation` so deleted probes stop authenticating
//!   immediately. The monitors that a deleted probe checked say again whether one checks them,
//!   and their owners hear when none does. The network devices that it polled, which nobody polls
//!   now, are neither up nor down any more.

use super::*;
use crate::column_writers::{column_permissions, column_write_refusal, holds_column_permission};
use crate::js;
use crate::monitor_probe::refresh_probe_flags;
use crate::network_device_status::forget_polls_nobody_renews;
use crate::probe_flags::{refresh_monitors_of_probe, tell_owners_of_given_monitors};
use crate::set_by_environment::{is_held_to_the_environment, SetRecords};
use ou_db_pg::DatabaseRequestType;
use sha2::{Digest, Sha256};
use std::time::Duration;

/// Valkey namespace for probe auth key-hash caching (`ProbeAuthCache`, `ProbeService.ts`).
pub const PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE: &str = "probe-auth-key-hash";

/// Revocation sentinel preventing stale in-flight auth checks from re-caching an old key.
pub const PROBE_AUTH_KEY_REVOKED_SENTINEL: &str = "revoked";

/// Auth cache TTL matching `PROBE_AUTH_KEY_HASH_CACHE_TTL_IN_SECONDS` (120s).
pub const PROBE_AUTH_KEY_HASH_CACHE_TTL: Duration = Duration::from_secs(120);

/// Valkey namespace for probe key-reset records (`ProbeKeyRefusals.ts`).
pub const PROBE_KEY_RESET_CACHE_NAMESPACE: &str = "probe-key-reset";

/// TTL for probe key-reset records (`PROBE_KEY_RESET_TTL_SECONDS`, 7 days).
pub const PROBE_KEY_RESET_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Valkey namespace for SNMP trap receiver users generations
/// (`SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE`).
pub const SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE: &str =
    "snmp-trap-receiver-users-generation";

/// Bounded cache timeout matching `PROBE_CACHE_OPERATION_TIMEOUT_IN_MS` (2s).
const PROBE_CACHE_OP_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Probe columns affecting which devices/sites hand SNMPv3 users to a probe
/// (`TRAP_USER_PROBE_COLUMNS`).
const TRAP_USER_PROBE_COLUMNS: &[&str] = &["isGlobalProbe", "projectId", "project"];

/// Probe columns whose mutation invalidates cached probe authentication
/// (`ProbeService.onUpdateSuccess` & `ProbeUpdateEffects`).
const AUTH_INVALIDATING_PROBE_COLUMNS: &[&str] =
    &["key", "isGlobalProbe", "projectId", "project", "deletedAt"];

/// Formats the Valkey key for `ProbeAuthCache` (`probe-auth-key-hash-<lowercaseProbeId>`).
pub fn probe_auth_cache_key(probe_id: &str) -> String {
    format!(
        "{PROBE_AUTH_KEY_HASH_CACHE_NAMESPACE}-{}",
        probe_id.trim().to_ascii_lowercase()
    )
}

/// Formats the Valkey key for `ProbeKeyRefusals` (`probe-key-reset-<lowercaseProbeId>`).
pub fn probe_key_reset_cache_key(probe_id: &str) -> String {
    format!(
        "{PROBE_KEY_RESET_CACHE_NAMESPACE}-{}",
        probe_id.trim().to_ascii_lowercase()
    )
}

#[derive(Debug, Default)]
struct ProbeUpdateCarry {
    previous_keys: Vec<(String, String)>,
    status_changed_probe_ids: Vec<Uuid>,
}

/// `Probe` model hooks (`ProbeService`).
#[derive(Clone, Default)]
pub struct ProbeHooks {
    cache: Option<Arc<dyn HookCache>>,
    postgres: Option<PgPool>,
    billing_enabled: bool,
}

/// The monitors that the probes of a delete check.
#[derive(Debug, Clone)]
struct MonitorsOfProbes(Vec<Uuid>);

impl std::fmt::Debug for ProbeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeHooks")
            .field("has_cache", &self.cache.is_some())
            .field("has_postgres", &self.postgres.is_some())
            .field("billing_enabled", &self.billing_enabled)
            .finish()
    }
}

impl ProbeHooks {
    /// Creates `ProbeHooks` wired with shared cache (for auth revocation, key-reset tracking,
    /// and SNMP trap receiver generation bumps) and optional Postgres pool (for set-based
    /// `refreshProbeStatus` on `connectionStatus` transitions).
    pub fn new(
        cache: Option<Arc<dyn HookCache>>,
        postgres: Option<PgPool>,
        billing_enabled: bool,
    ) -> Self {
        Self {
            cache,
            postgres,
            billing_enabled,
        }
    }

    async fn revoke_auth_cache(&self, probe_ids: &[Uuid]) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        for id in probe_ids {
            let key = probe_auth_cache_key(&id.to_string());
            match tokio::time::timeout(
                PROBE_CACHE_OP_TIMEOUT,
                cache.set(
                    &key,
                    PROBE_AUTH_KEY_REVOKED_SENTINEL.to_string(),
                    PROBE_AUTH_KEY_HASH_CACHE_TTL,
                ),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(probe_id = %id, error = %err, "failed to revoke probe auth cache entry");
                }
                Err(_) => {
                    tracing::warn!(probe_id = %id, "timed out revoking probe auth cache entry");
                }
            }
        }
    }

    async fn remember_key_reset(&self, probe_id: &str, previous_key: &str) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        if previous_key.is_empty() {
            return;
        }
        let digest = hex::encode(Sha256::digest(previous_key.as_bytes()));
        let payload = json!({
            "previousKeyHash": digest,
            "resetAt": Utc::now().to_rfc3339(),
        })
        .to_string();
        let key = probe_key_reset_cache_key(probe_id);
        match tokio::time::timeout(
            PROBE_CACHE_OP_TIMEOUT,
            cache.set(&key, payload, PROBE_KEY_RESET_TTL),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::debug!(probe_id, error = %err, "could not remember probe key reset");
            }
            Err(_) => {
                tracing::debug!(probe_id, "timed out remembering probe key reset");
            }
        }
    }

    async fn bump_snmp_trap_users_for_probes(&self, probe_ids: &[Uuid]) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        if probe_ids.is_empty() {
            return;
        }
        let keys: Vec<String> = probe_ids
            .iter()
            .map(|id| format!("probe:{}", id.to_string().to_ascii_lowercase()))
            .collect();
        bump_cache_generations(
            cache.as_ref(),
            SNMP_TRAP_RECEIVER_USERS_GENERATION_NAMESPACE,
            keys,
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }

    async fn refresh_probe_status_for_monitors(&self, probe_id: Uuid) {
        let Some(pool) = self.postgres.as_ref() else {
            return;
        };
        match refresh_monitors_of_probe(pool, probe_id, self.billing_enabled).await {
            Ok(changed) => tell_owners_of_given_monitors(pool, probe_id, &changed).await,
            Err(err) => {
                tracing::warn!(probe_id = %probe_id, error = %err, "failed refreshing monitor probe status flags");
            }
        }
    }
}

/// Whether the caller may read a Probe's key (`ProjectOwner` / `ProjectAdmin`).
/// OneUptime's own creates and master admins may.
pub fn may_read_probe_key(props: &InteractionProps, project_id: Option<&str>) -> bool {
    holds_column_permission(props, project_id, "Probe", "key", DatabaseRequestType::Read)
}

/// Choosing a probe's authentication key on create is equivalent to knowing it and allows
/// authenticating as that probe to claim monitor/collection jobs and their write-only secrets.
/// Only callers permitted to read `Probe.key` may supply a key; everyone else gets a
/// server-generated key that is omitted from the create response.
fn assert_may_choose_probe_key(
    key: Option<&Value>,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    let chosen = match key {
        Some(Value::String(text)) => !js::trim(text).is_empty(),
        None | Some(Value::Null) => false,
        Some(_) => true,
    };
    if !chosen || may_read_probe_key(props, project_id) {
        return Ok(());
    }
    Err(DbError::BadData(column_write_refusal(
        DatabaseRequestType::Create,
        "Probe",
        "key",
        &column_permissions("Probe", "key", DatabaseRequestType::Read),
    )))
}

#[async_trait]
impl ModelHooks for ProbeHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.data.get("project").and_then(relation_id::read))
            .or_else(|| create_by.props.normalized_tenant_id());
        assert_may_choose_probe_key(
            create_by.data.get("key"),
            &create_by.props,
            project_id.as_deref(),
        )?;
        if is_missing_str(create_by.data.get("key")) {
            create_by
                .data
                .insert("key".to_string(), Value::String(Uuid::new_v4().to_string()));
        }
        if is_missing_str(create_by.data.get("probeVersion")) {
            create_by.data.insert(
                "probeVersion".to_string(),
                Value::String("1.0.0".to_string()),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id());
        if !may_read_probe_key(&on_create.create_by.props, project_id.as_deref()) {
            created.remove("key");
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let is_held = is_held_to_the_environment(&update_by.props);
        if let Some(pool) = ctx.service.primary_pool().filter(|_| is_held) {
            let probes = SetRecords::global_probes(pool).await?;
            probes.refuse_update(ctx, &mut update_by).await?;
        }
        let mut carry = ProbeUpdateCarry::default();

        if update_by.data.contains_key("key") {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("key".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in rows {
                if let (Some(id), Some(prev_key)) = (
                    row.get("_id").and_then(relation_id::read),
                    extract_str(row.get("key")).filter(|s| !s.is_empty()),
                ) {
                    carry.previous_keys.push((id, prev_key));
                }
            }
        }

        if let Some(next_status) =
            extract_str(update_by.data.get("connectionStatus")).filter(|s| !s.is_empty())
        {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("connectionStatus".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for row in rows {
                let prev_status =
                    extract_str(row.get("connectionStatus")).filter(|s| !s.is_empty());
                if prev_status
                    .as_deref()
                    .is_some_and(|prev| prev != next_status)
                {
                    if let Some(id) = row
                        .get("_id")
                        .and_then(relation_id::read)
                        .and_then(|s| Uuid::parse_str(&s).ok())
                    {
                        carry.status_changed_probe_ids.push(id);
                    }
                }
            }
        }

        if carry.previous_keys.is_empty() && carry.status_changed_probe_ids.is_empty() {
            Ok(OnUpdate::new(update_by))
        } else {
            Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(carry),
            ))
        }
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let carry = on_update
            .carry_forward
            .take::<ProbeUpdateCarry>()
            .unwrap_or_default();

        if AUTH_INVALIDATING_PROBE_COLUMNS
            .iter()
            .any(|col| data.contains_key(*col))
        {
            self.revoke_auth_cache(updated_ids).await;
        }

        if data.contains_key("key") {
            let new_key = extract_str(data.get("key")).unwrap_or_default();
            for (probe_id, previous_key) in &carry.previous_keys {
                if previous_key != &new_key {
                    self.remember_key_reset(probe_id, previous_key).await;
                }
            }
        }

        if TRAP_USER_PROBE_COLUMNS
            .iter()
            .any(|col| data.contains_key(*col))
        {
            self.bump_snmp_trap_users_for_probes(updated_ids).await;
        }

        for probe_id in carry.status_changed_probe_ids {
            self.refresh_probe_status_for_monitors(probe_id).await;
        }

        Ok(())
    }

    /// The monitors that the probes check: once a probe is gone, its rows of them are too.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let probes = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let probes: Vec<Uuid> = probes
            .iter()
            .filter_map(|probe| Uuid::parse_str(&relation_id::read(probe.get("_id")?)?).ok())
            .collect();
        let monitors: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "monitorId" FROM "MonitorProbe"
               WHERE "probeId" = ANY($1) AND "monitorId" IS NOT NULL AND "deletedAt" IS NULL"#,
        )
        .bind(&probes)
        .fetch_all(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(MonitorsOfProbes(monitors)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.revoke_auth_cache(deleted_ids).await;
        self.bump_snmp_trap_users_for_probes(deleted_ids).await;
        if let Some(MonitorsOfProbes(monitors)) = on_delete.carry_forward.take() {
            refresh_probe_flags(ctx.service, &monitors).await;
        }
        if let Some(pool) = ctx.service.primary_pool() {
            if let Err(err) = forget_polls_nobody_renews(pool, None).await {
                tracing::error!("The network devices of deleted probes {deleted_ids:?} still show what their last polls found: {err}");
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.revoke_auth_cache(deleted_ids).await;
        self.bump_snmp_trap_users_for_probes(deleted_ids).await;
        Ok(())
    }
}
