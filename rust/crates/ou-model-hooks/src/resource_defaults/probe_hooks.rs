//! `Probe` lifecycle hooks (`ProbeService`, `#16550`):
//! - `on_before_create`: defaults `key` to a fresh UUID and `probeVersion` to `"1.0.0"`.
//! - `on_before_update`: snapshots previous keys (for `ProbeKeyRefusals.rememberKeyReset`)
//!   and detects `connectionStatus` transitions.
//! - `on_update_success`: revokes `probe-auth-key-hash-<probeId>` with the `"revoked"`
//!   sentinel (120s TTL) whenever `key`, `isGlobalProbe`, `projectId`, `project`, or
//!   `deletedAt` changes; records `probe-key-reset-<probeId>` (7d TTL) on key rotation;
//!   bumps `snmp-trap-receiver-users-generation` (`probe:<probeId>`) on probe scope
//!   changes; and refreshes `Monitor.{isNoProbeEnabledOnThisMonitor,
//!   isAllProbesDisconnectedFromThisMonitor}` on `connectionStatus` flips.
//! - `on_delete_success` / `on_hard_delete_success`: revokes `probe-auth-key-hash-<probeId>`
//!   and bumps `snmp-trap-receiver-users-generation` so deleted probes stop authenticating
//!   immediately.

use super::*;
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

const REFRESH_PROBE_STATUS_BATCH_SIZE: i64 = 1_000;
const PROBE_CONNECTION_STATUS_DISCONNECTED: &str = "Disconnected";

const PROBED_MONITOR_TYPES: &[&str] = &[
    "Website",
    "API",
    "Ping",
    "IP",
    "Port",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
];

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
        let probable_types: Vec<&str> = PROBED_MONITOR_TYPES.to_vec();
        let mut cursor: Option<Uuid> = None;

        loop {
            let batch_res: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
                r#"SELECT mp."monitorId"
                   FROM "MonitorProbe" mp
                   WHERE mp."probeId" = $1::uuid
                     AND mp."deletedAt" IS NULL
                     AND mp."monitorId" IS NOT NULL
                     AND ($2::uuid IS NULL OR mp."monitorId" > $2::uuid)
                   GROUP BY mp."monitorId"
                   ORDER BY mp."monitorId" ASC
                   LIMIT $3"#,
            )
            .bind(probe_id)
            .bind(cursor)
            .bind(REFRESH_PROBE_STATUS_BATCH_SIZE)
            .fetch_all(pool)
            .await;

            let batch = match batch_res {
                Ok(ids) => ids,
                Err(err) => {
                    tracing::warn!(probe_id = %probe_id, error = %err, "failed listing monitors for probe status refresh");
                    return;
                }
            };
            let Some(&last_id) = batch.last() else {
                break;
            };
            cursor = Some(last_id);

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
                                AND COALESCE(p."connectionStatus", '') <> $4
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
            .bind(&batch)
            .bind(&probable_types)
            .bind(self.billing_enabled)
            .bind(PROBE_CONNECTION_STATUS_DISCONNECTED)
            .execute(pool)
            .await;

            if let Err(err) = update_res {
                tracing::warn!(probe_id = %probe_id, error = %err, "failed refreshing monitor probe status flags");
                return;
            }
        }
    }
}

#[async_trait]
impl ModelHooks for ProbeHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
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

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut carry = ProbeUpdateCarry::default();

        if update_by.data.contains_key("key") {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("key".to_string(), Value::Bool(true)),
            ]);
            match ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await
            {
                Ok(rows) => {
                    for row in rows {
                        if let (Some(id), Some(prev_key)) = (
                            row.get("_id").and_then(relation_id::read),
                            extract_str(row.get("key")).filter(|s| !s.is_empty()),
                        ) {
                            carry.previous_keys.push((id, prev_key));
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "could not snapshot probe keys before reset");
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

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.revoke_auth_cache(deleted_ids).await;
        self.bump_snmp_trap_users_for_probes(deleted_ids).await;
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
