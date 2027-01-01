//! A project's API key and the server's master API key, found and checked as
//! `ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware` finds them: `ApiKeyService.findApiKey`
//! (keys stored as their hash under `ENCRYPTION_SECRET`, during a rotation under the previous
//! secret too, and keys still stored as written), the project's plan
//! (`PlanCutoffCredentialAccess`), the key's permissions (`ApiKeyPermissionService`, kept per
//! generation of the project's key permissions) and `markUsed`; then the master API key
//! (`ProjectMiddleware.isMasterApiKey`) and the master admin it acts as.

use super::permissions::teamless;
use super::PgAuthResolver;
use crate::auth::ResolvedApiKey;
use crate::signing_key::{database_error, INSTANCE_TOKEN_SIGNING_KEY_ROW_ID as ZERO_ID};
use chrono::{DateTime, Utc};
use ou_cache::generations::changes_here;
use ou_crypto::{legacy_hash_bare, timing_safe_equal};
use ou_db_pg::{DbError, PlanType, UserPermission, UserTenantAccessPermission};
use std::fmt;
use uuid::Uuid;

/// `POSITIVE_TTL_MS`: how long a key found is kept.
const FOUND_TTL_MS: i64 = 60_000;
/// `NEGATIVE_TTL_MS`: how long a key not found is kept.
const NOT_FOUND_TTL_MS: i64 = 10_000;
/// `API_KEY_LAST_USED_THROTTLE_MS`.
const LAST_USED_THROTTLE_MS: i64 = 5 * 60_000;
/// `KEYS_STORED_AS_WRITTEN_CHECK_TTL_MS`.
const KEYS_STORED_AS_WRITTEN_CHECK_TTL_MS: i64 = 60_000;
/// `KEY_STORED_AS_WRITTEN_SQL_PATTERN`.
const KEY_STORED_AS_WRITTEN_SQL_PATTERN: &str =
    "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
/// `PERMISSIONS_TTL_MS`: how long a key's permission rows are kept.
const PERMISSIONS_TTL_MS: i64 = 60_000;
/// `CacheGenerations.SHARED_READ_TTL_MS`: how long the outage marker is kept, and a
/// generation read from Valkey when `CACHE_GENERATIONS_SHARED_READ_TTL_MS` does not say.
const SHARED_READ_TTL_MS: i64 = 1_000;
/// `GENERATION_TTL_SECONDS`, in ms: how long the last generation seen is remembered.
pub(crate) const GENERATION_TTL_MS: i64 = 24 * 60 * 60_000;
/// `API_KEY_PERMISSIONS_GENERATION_NAMESPACE`.
pub(crate) const GENERATION_NAMESPACE: &str = "api-key-permissions-generation";
/// `API_KEY_CACHE_GENERATION_NAMESPACE`: bumped by `ApiKeyHooks` on any `ApiKey` update/delete
/// so rotated, disabled, shortened, or deleted keys stop authenticating immediately.
const API_KEY_GENERATION_NAMESPACE: &str = "api-key-cache-generation";
/// Key under `last_seen_generations` remembering the last observed API key cache generation.
const API_KEY_LAST_SEEN_KEY: &str = "__api_key_cache_all__";
/// `MARKED_FOR_MS`: how long a credential presented is not taken off the rehash list again.
const MARKED_FOR_MS: i64 = 10 * 60_000;
/// `MASTER_API_KEY_CACHE_TTL_MS`.
const MASTER_API_KEY_TTL_MS: i64 = 60_000;
/// `LIMIT_MAX`.
const LIMIT_MAX: i64 = 10_000;

/// A key found (`CachedApiKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundApiKey {
    id: String,
    project_id: String,
    name: Option<String>,
    expires_at: DateTime<Utc>,
}

/// `CachedMasterApiKeyConfig`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MasterKeyConfig {
    is_enabled: bool,
    master_api_key: String,
}

impl fmt::Debug for MasterKeyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasterKeyConfig")
            .field("is_enabled", &self.is_enabled)
            .field("master_api_key", &"[REDACTED]")
            .finish()
    }
}

/// A plan `SUBSCRIPTION_PLAN_*` defines (`SubscriptionPlan`), as far as a project's plan is
/// read from it: `name,monthlyPlanId,yearlyPlanId,monthlyUSD,yearlyUSD,order,trialDays`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionPlan {
    /// Its name: the `PlanType`.
    pub name: String,
    /// The payment provider's id of its monthly price.
    pub monthly_plan_id: String,
    /// The payment provider's id of its yearly price.
    pub yearly_plan_id: String,
}

impl SubscriptionPlan {
    /// The plans the environment `vars` defines, by their order
    /// (`SubscriptionPlan.getSubscriptionPlans`).
    pub fn from_env<I: IntoIterator<Item = (String, String)>>(vars: I) -> Vec<Self> {
        let mut plans: Vec<(i64, Self)> = vars
            .into_iter()
            .filter(|(name, _)| name.starts_with("SUBSCRIPTION_PLAN_"))
            .map(|(_, value)| {
                let parts: Vec<&str> = value.split(',').collect();
                let part = |at: usize| parts.get(at).copied().unwrap_or_default().to_string();
                let order = part(5).trim().parse::<i64>().unwrap_or_default();
                (
                    order,
                    Self {
                        name: part(0),
                        monthly_plan_id: part(1),
                        yearly_plan_id: part(2),
                    },
                )
            })
            .collect();
        plans.sort_by_key(|(order, _)| *order);
        plans.into_iter().map(|(_, plan)| plan).collect()
    }
}

/// `getApiKeysStoppedMessage`.
fn api_keys_stopped_message(plan: PlanType) -> String {
    let plan = plan.as_str();
    format!("API keys need the {plan} plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to {plan} in Project Settings > Billing and Invoices > Billing and they work again.")
}

/// `HashedApiKey.matches`: the key itself, for a master API key still stored as written, or
/// its hash under `secret`.
fn master_key_matches(presented: &str, stored: &str, secret: &str) -> bool {
    let stored = stored.trim();
    if stored.is_empty() {
        return false;
    }
    if crate::session_token::is_uuid_text(stored) {
        return timing_safe_equal(presented, &stored.to_lowercase());
    }
    timing_safe_equal(&legacy_hash_bare(presented, secret), stored)
}

/// What the database answered when asked whether any key is still stored as it was written:
/// a failure to ask is a yes (`mayHoldKeysStoredAsWritten`).
fn keys_may_remain_stored_as_written(answer: Result<Option<i32>, sqlx::Error>) -> bool {
    match answer {
        Ok(row) => row.is_some(),
        Err(error) => {
            tracing::error!(%error, "Could not tell whether an API key is still stored as it was written; keys are looked up as written too until it can.");
            true
        }
    }
}

impl PgAuthResolver {
    /// The key a request presents (`ProjectMiddleware`): a project's key, refused while its
    /// project is blocked (the pipeline answers that) or its plan lacks API keys; else the
    /// server's master API key, acting as its master admin.
    pub(super) async fn resolve_api_key_as_node(
        &self,
        key: Uuid,
    ) -> Result<Option<ResolvedApiKey>, DbError> {
        let presented = key.hyphenated().to_string();
        if let Some(found) = self.find_api_key(&presented).await? {
            return self.resolve_project_key(found).await.map(Some);
        }
        if !self.is_master_api_key(&presented).await? {
            return Ok(None);
        }
        Ok(Some(ResolvedApiKey::Master {
            master_admin_user_id: self.master_admin_user().await?,
        }))
    }

    /// Reads the shared API key cache generation (`api-key-cache-generation-all`) directly from
    /// Valkey when configured so any key reset, disable, expiry change, or delete invalidates
    /// cached entries across all replicas immediately (0s stale window).
    async fn api_key_generation(&self) -> String {
        let Some(cache) = &self.shared_cache else {
            return "0".to_string();
        };
        let now_ms = self.now_ms();
        match cache
            .get(&format!("{API_KEY_GENERATION_NAMESPACE}-all"))
            .await
        {
            Ok(value) => {
                let shared = value
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "0".to_string());
                self.last_seen_generations.lock().set(
                    API_KEY_LAST_SEEN_KEY,
                    shared.clone(),
                    GENERATION_TTL_MS,
                    now_ms,
                );
                shared
            }
            Err(error) => {
                tracing::debug!(%error, "Generations of API keys: Valkey did not answer.");
                let last_seen = self
                    .last_seen_generations
                    .lock()
                    .get(API_KEY_LAST_SEEN_KEY, now_ms);
                last_seen.map_or_else(
                    || "unreachable".to_string(),
                    |seen| format!("unreachable:{seen}"),
                )
            }
        }
    }

    /// `ApiKeyService.findApiKey`.
    async fn find_api_key(&self, presented: &str) -> Result<Option<FoundApiKey>, DbError> {
        let hash = legacy_hash_bare(presented, &self.encryption_secret);
        let generation = self.api_key_generation().await;
        // What this server itself changed counts at once, also while Valkey is away.
        let changes = changes_here(API_KEY_GENERATION_NAMESPACE);
        let cache_key = format!("{hash}|{generation}.{changes}");
        let now_ms = self.now_ms();
        match self.api_keys.get(&cache_key, now_ms) {
            Some(found)
                if found
                    .as_ref()
                    .is_none_or(|key| key.expires_at.timestamp_millis() > now_ms) =>
            {
                return Ok(found);
            }
            Some(_) => self.api_keys.forget(&cache_key),
            None => {}
        }
        let begun = self.api_keys.begin();
        let mut found = self.live_key_stored_as(&hash).await?;
        if let Some(key) = &found {
            self.mark_presented("ApiKey", "apiKey", &key.id).await;
        }
        if let (None, Some(previous)) = (&found, &self.previous_secret) {
            let previous_hash = legacy_hash_bare(presented, previous);
            found = self.live_key_stored_as(&previous_hash).await?;
            if let Some(key) = &found {
                self.replace_hash("ApiKey", "apiKey", &key.id, &previous_hash, &hash)
                    .await;
            }
        }
        if found.is_none() && self.may_hold_keys_stored_as_written().await {
            found = self.live_key_stored_as(presented).await?;
        }
        let ttl = if found.is_some() {
            FOUND_TTL_MS
        } else {
            NOT_FOUND_TTL_MS
        };
        self.api_keys
            .keep(begun, &cache_key, found.clone(), ttl, now_ms);
        Ok(found)
    }

    /// `findLiveKeyStoredAs`: an enabled key, not expired, stored as `stored`.
    async fn live_key_stored_as(&self, stored: &str) -> Result<Option<FoundApiKey>, DbError> {
        let row: Option<(String, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id"::text, "projectId"::text, "name", "expiresAt" FROM "ApiKey"
            WHERE "apiKey" = $1 AND "isEnabled" = true AND "expiresAt" > $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" ASC LIMIT 1"#,
        )
        .bind(stored)
        .bind(self.now())
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(row.map(|(id, project_id, name, expires_at)| FoundApiKey {
            id,
            project_id,
            name: name.filter(|name| !name.is_empty()),
            expires_at,
        }))
    }

    /// The clock's time, for a query.
    pub(super) fn now(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.now_ms()).unwrap_or_default()
    }

    /// `mayHoldKeysStoredAsWritten`: whether any key may still be stored as it was written
    /// (asked once a minute; a failure to ask is a yes).
    async fn may_hold_keys_stored_as_written(&self) -> bool {
        let now_ms = self.now_ms();
        let known = *self.keys_stored_as_written.lock();
        if let Some((may_remain, checked_at)) = known {
            if now_ms - checked_at < KEYS_STORED_AS_WRITTEN_CHECK_TTL_MS {
                return may_remain;
            }
        }
        let query = format!(
            r#"SELECT 1 FROM "ApiKey" WHERE "deletedAt" IS NULL AND "apiKey" ~* '{KEY_STORED_AS_WRITTEN_SQL_PATTERN}' LIMIT 1"#
        );
        let answer = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(query.as_str()))
            .fetch_optional(&self.pool)
            .await;
        let may_remain = keys_may_remain_stored_as_written(answer);
        *self.keys_stored_as_written.lock() = Some((may_remain, now_ms));
        may_remain
    }

    /// `RehashOnUse.markPresented`: during a rotation, a credential presented is taken off the
    /// list of those still to hash again (at most once in ten minutes).
    async fn mark_presented(&self, table: &str, column: &str, id: &str) {
        if self.previous_secret.is_none() {
            return;
        }
        let key = format!("{table}.{column}.{id}");
        let now_ms = self.now_ms();
        if self.presented.lock().get(&key, now_ms).is_some() {
            return;
        }
        let taken_off = sqlx::query(
            r#"DELETE FROM "EncryptionSecretPendingRehash"
            WHERE "credentialTable" = $1 AND "credentialColumn" = $2 AND "credentialId" = $3::uuid"#,
        )
        .bind(table)
        .bind(column)
        .bind(id)
        .execute(&self.pool)
        .await;
        match taken_off {
            Ok(_) => self.presented.lock().set(&key, (), MARKED_FOR_MS, now_ms),
            Err(error) => {
                tracing::warn!(%error, table, column, id, "A credential could not be taken off those still to hash again with ENCRYPTION_SECRET; it is taken off when it is presented again.");
            }
        }
    }

    /// `RehashOnUse.replaceHash`: a credential found under the previous secret is stored as
    /// its hash under the current one.
    async fn replace_hash(
        &self,
        table: &str,
        column: &str,
        id: &str,
        previous: &str,
        current: &str,
    ) {
        let update = format!(
            r#"UPDATE "{table}" SET "{column}" = $1 WHERE "_id" = $2::uuid AND "{column}" = $3"#
        );
        let replaced = sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
            .bind(current)
            .bind(id)
            .bind(previous)
            .execute(&self.pool)
            .await;
        match replaced {
            Ok(_) => self.mark_presented(table, column, id).await,
            Err(error) => {
                tracing::warn!(%error, table, column, id, "A credential could not be hashed again with ENCRYPTION_SECRET; it is hashed again when it is presented again.");
            }
        }
    }

    /// A project's key: refused when its project is missing/deleted or on a plan without API keys,
    /// else returned with its permissions and stamped as used. A blocked project's key is answered
    /// at once so the auth pipeline refuses it with `ProjectBlocked`.
    async fn resolve_project_key(&self, found: FoundApiKey) -> Result<ResolvedApiKey, DbError> {
        let Some(access) = self.project_access(&found.project_id).await? else {
            return Err(DbError::BadData(format!(
                "Project {} is not on this server any more, so nothing was changed or charged.",
                found.project_id
            )));
        };
        let permissions = if access.is_blocked {
            UserTenantAccessPermission::default()
        } else {
            if self.settings.billing_enabled {
                let plan = self.current_plan(&found.project_id).await?;
                self.refuse_if_plan_lacks_api_keys(plan.plan)?;
            }
            let permissions = self.api_key_permission(&found).await?;
            self.mark_used(&found.id).await;
            permissions
        };
        Ok(ResolvedApiKey::Project {
            project_id: found.project_id,
            api_key_id: found.id,
            api_key_name: found.name.unwrap_or_default(),
            permissions,
            is_read_only: false,
        })
    }

    /// `PlanCutoffCredentialAccess.getRefusal` for an API key of a project on `plan`.
    fn refuse_if_plan_lacks_api_keys(&self, plan: PlanType) -> Result<(), DbError> {
        match self.api_key_plan {
            Some(required) if !plan.satisfies(required) => {
                Err(DbError::PaymentRequired(api_keys_stopped_message(required)))
            }
            _ => Ok(()),
        }
    }

    /// `APIKeyAccessPermission.getApiTenantAccessPermission`: the two rows every member holds,
    /// `ProjectApiKey`, then the key's rows.
    async fn api_key_permission(
        &self,
        found: &FoundApiKey,
    ) -> Result<UserTenantAccessPermission, DbError> {
        let generation = self
            .permissions_generation(&found.project_id.to_lowercase())
            .await;
        let changes = changes_here(GENERATION_NAMESPACE);
        let key = format!("{}:{}|{generation}.{changes}", found.project_id, found.id);
        let now_ms = self.now_ms();
        let rows = match self.api_key_permissions.get(&key, now_ms) {
            Some(rows) => rows,
            None => {
                let begun = self.api_key_permissions.begin();
                let rows = self.read_api_key_permissions(found).await?;
                self.api_key_permissions.keep(
                    begun,
                    &key,
                    rows.clone(),
                    PERMISSIONS_TTL_MS,
                    now_ms,
                );
                rows
            }
        };
        let mut permissions = vec![
            teamless("CurrentUser"),
            teamless("UnAuthorizedSsoUser"),
            teamless("ProjectApiKey"),
        ];
        permissions.extend(rows);
        Ok(UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        })
    }

    /// `ApiKeyPermissionService.findPermissionsByApiKeyId`: the key's rows in its project, its
    /// own and the copies of its custom roles' permissions (`CustomRoleSync`). A row whose labels
    /// are all deleted is for nothing that is left, and is not among them.
    async fn read_api_key_permissions(
        &self,
        found: &FoundApiKey,
    ) -> Result<Vec<UserPermission>, DbError> {
        let rows: Vec<(String, bool, Vec<String>)> = sqlx::query_as(
            r#"SELECT p."permission", p."isBlockPermission",
                ARRAY(
                    SELECT pl."labelId"::text FROM "ApiKeyPermissionLabel" pl
                    JOIN "Label" l ON l."_id" = pl."labelId" AND l."deletedAt" IS NULL
                    WHERE pl."apiKeyPermissionId" = p."_id" ORDER BY pl."labelId"
                ) AS "labelIds"
            FROM "ApiKeyPermission" p
            WHERE p."apiKeyId" = $1::uuid AND p."projectId" = $2::uuid AND p."deletedAt" IS NULL
                AND (
                    NOT EXISTS (SELECT 1 FROM "ApiKeyPermissionLabel" pl
                                WHERE pl."apiKeyPermissionId" = p."_id")
                    OR EXISTS (SELECT 1 FROM "ApiKeyPermissionLabel" pl
                               JOIN "Label" l ON l."_id" = pl."labelId" AND l."deletedAt" IS NULL
                               WHERE pl."apiKeyPermissionId" = p."_id")
                )
            ORDER BY p."createdAt" DESC, p."_id" ASC LIMIT $3"#,
        )
        .bind(&found.id)
        .bind(&found.project_id)
        .bind(LIMIT_MAX)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(rows
            .into_iter()
            .map(
                |(permission, is_block_permission, label_ids)| UserPermission {
                    label_ids,
                    is_block_permission,
                    ..teamless(&permission)
                },
            )
            .collect())
    }

    /// `CacheGenerations.get` of the project's key permissions, but for this server's own changes
    /// (`changes_here`): Valkey's, read at most once a second (or as often as
    /// `CACHE_GENERATIONS_SHARED_READ_TTL_MS` says); `"unreachable"` (with the last one seen)
    /// while Valkey does not answer, asked again after a second.
    async fn permissions_generation(&self, project_key: &str) -> String {
        let Some(cache) = &self.shared_cache else {
            return "0".to_string();
        };
        let now_ms = self.now_ms();
        if let Some(shared) = self.generations.get(project_key, now_ms) {
            return shared;
        }
        let begun = self.generations.begin();
        let (shared, kept_for_ms) = match cache
            .get(&format!("{GENERATION_NAMESPACE}-{project_key}"))
            .await
        {
            Ok(value) => {
                let shared = value
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "0".to_string());
                self.last_seen_generations.lock().set(
                    project_key,
                    shared.clone(),
                    GENERATION_TTL_MS,
                    now_ms,
                );
                (shared, self.effective_generation_read_ttl_ms())
            }
            Err(error) => {
                tracing::debug!(%error, "Generations of API key permissions: Valkey did not answer.");
                let last_seen = self.last_seen_generations.lock().get(project_key, now_ms);
                let marker = last_seen.map_or_else(
                    || "unreachable".to_string(),
                    |seen| format!("unreachable:{seen}"),
                );
                (marker, SHARED_READ_TTL_MS)
            }
        };
        self.generations
            .keep(begun, project_key, shared.clone(), kept_for_ms, now_ms);
        shared
    }

    /// `ApiKeyService.markUsed`: at most once in five minutes per key; a failure is logged.
    async fn mark_used(&self, api_key_id: &str) {
        let now_ms = self.now_ms();
        {
            let mut stamped = self.last_used.lock();
            if stamped.get(api_key_id, now_ms).is_some() {
                return;
            }
            stamped.set(api_key_id, (), LAST_USED_THROTTLE_MS, now_ms);
        }
        let stamped =
            sqlx::query(r#"UPDATE "ApiKey" SET "lastUsedAt" = $1 WHERE "_id" = $2::uuid"#)
                .bind(self.now())
                .bind(api_key_id)
                .execute(&self.pool)
                .await;
        if let Err(error) = stamped {
            tracing::warn!(%error, key_id = api_key_id, "Could not stamp lastUsedAt for an API key.");
        }
    }

    /// `ProjectMiddleware.isMasterApiKey`: the master API key is on and this is it; during a
    /// rotation, one stored as its hash under the previous secret is stored again.
    async fn is_master_api_key(&self, presented: &str) -> Result<bool, DbError> {
        let config = self.master_key_config().await?;
        if !config.is_enabled {
            return Ok(false);
        }
        if master_key_matches(presented, &config.master_api_key, &self.encryption_secret) {
            self.mark_presented("GlobalConfig", "masterApiKey", ZERO_ID)
                .await;
            return Ok(true);
        }
        let Some(previous) = self
            .previous_secret
            .as_deref()
            .filter(|_| !config.master_api_key.is_empty())
        else {
            return Ok(false);
        };
        if !timing_safe_equal(
            &legacy_hash_bare(presented, previous),
            &config.master_api_key,
        ) {
            return Ok(false);
        }
        let current = legacy_hash_bare(presented, &self.encryption_secret);
        self.replace_hash(
            "GlobalConfig",
            "masterApiKey",
            ZERO_ID,
            &config.master_api_key,
            &current,
        )
        .await;
        self.master_key.clear();
        Ok(true)
    }

    /// `ProjectMiddleware.getMasterApiKeyConfig`.
    async fn master_key_config(&self) -> Result<MasterKeyConfig, DbError> {
        let pool = self.pool.clone();
        self.master_key
            .get_or_load(
                "master-api-key-config",
                "",
                self.clock_fn(),
                |_| Some(MASTER_API_KEY_TTL_MS),
                async move {
                    let row: Option<(Option<bool>, Option<String>)> = sqlx::query_as(
                        r#"SELECT "isMasterApiKeyEnabled", "masterApiKey" FROM "GlobalConfig"
                        WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
                    )
                    .bind(ZERO_ID)
                    .fetch_optional(&pool)
                    .await
                    .map_err(database_error)?;
                    let (enabled, key) = row.unwrap_or_default();
                    Ok(MasterKeyConfig {
                        is_enabled: enabled == Some(true),
                        master_api_key: key.unwrap_or_default(),
                    })
                },
            )
            .await
    }

    /// `ProjectMiddleware.getMasterAdminUser`: the newest master admin; kept only once there
    /// is one.
    async fn master_admin_user(&self) -> Result<Option<String>, DbError> {
        let pool = self.pool.clone();
        self.master_admin
            .get_or_load(
                "master-admin-user",
                "",
                self.clock_fn(),
                |user: &Option<String>| user.as_ref().map(|_| MASTER_API_KEY_TTL_MS),
                async move {
                    sqlx::query_scalar(
                        r#"SELECT "_id"::text FROM "User"
                        WHERE "isMasterAdmin" = true AND "deletedAt" IS NULL
                        ORDER BY "createdAt" DESC, "_id" ASC LIMIT 1"#,
                    )
                    .fetch_optional(&pool)
                    .await
                    .map_err(database_error)
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{unreachable, ScriptedCache, TestClock};
    use super::super::PgAuthSettings;
    use super::*;
    use ou_cache::generations::CACHE_GENERATIONS_CHANNEL;
    use ou_cache::{CacheBackend as _, LocalCacheBackend, PubSubBackend};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NOW_MS: i64 = 1_796_083_200_000;

    #[test]
    fn a_failure_to_ask_whether_keys_are_stored_as_written_is_a_yes() {
        ou_testkit::trace_everything();
        assert!(keys_may_remain_stored_as_written(Ok(Some(1))));
        assert!(!keys_may_remain_stored_as_written(Ok(None)));
        assert!(keys_may_remain_stored_as_written(Err(
            sqlx::Error::PoolClosed
        )));
    }

    #[tokio::test]
    async fn generations_are_read_from_valkey_and_told_apart_while_it_does_not_answer() -> TestResult
    {
        let clock = TestClock::at(NOW_MS);
        let without_valkey = unreachable(PgAuthSettings::default()).await?;
        assert_eq!(without_valkey.permissions_generation("p").await, "0");
        let valkey = ScriptedCache::holding(&format!("{GENERATION_NAMESPACE}-p"), "3");
        let resolver = unreachable(PgAuthSettings::default())
            .await?
            .with_clock(clock.clone())
            .with_shared_cache(valkey.clone());
        assert_eq!(resolver.permissions_generation("p").await, "3");
        assert_eq!(resolver.permissions_generation("q").await, "0");
        // Read at most once a second: a generation changed since is seen a second on.
        valkey
            .set(
                &format!("{GENERATION_NAMESPACE}-p"),
                "4".to_string(),
                std::time::Duration::from_secs(60),
            )
            .await?;
        assert_eq!(resolver.permissions_generation("p").await, "3");
        valkey.fails_reads.store(true, Ordering::SeqCst);
        clock.set(NOW_MS + SHARED_READ_TTL_MS + 1);
        assert_eq!(resolver.permissions_generation("p").await, "unreachable:3");
        assert_eq!(resolver.permissions_generation("r").await, "unreachable");
        assert!(valkey.has(&format!("{GENERATION_NAMESPACE}-p")));
        Ok(())
    }

    #[tokio::test]
    async fn generations_are_gone_by_as_long_as_cache_generations_shared_read_ttl_ms_says(
    ) -> TestResult {
        let clock = TestClock::at(NOW_MS);
        let key = format!("{GENERATION_NAMESPACE}-p");
        let valkey = ScriptedCache::holding(&key, "3");
        // What the server sets as it starts, from CACHE_GENERATIONS_SHARED_READ_TTL_MS=5000.
        assert_eq!(
            ou_cache::generations::shared_read_ttl(),
            ou_cache::generations::DEFAULT_SHARED_READ_TTL
        );
        let ttl = std::time::Duration::from_secs(5);
        let resolver = unreachable(PgAuthSettings::default())
            .await?
            .with_clock(clock.clone())
            .with_shared_cache(valkey.clone())
            .with_shared_read_ttl(ttl);
        assert_eq!(resolver.permissions_generation("p").await, "3");
        let minute = std::time::Duration::from_secs(60);
        valkey.set(&key, "4".to_string(), minute).await?;
        // A second on, still the generation read: five seconds are not up.
        clock.set(NOW_MS + SHARED_READ_TTL_MS + 1);
        assert_eq!(resolver.permissions_generation("p").await, "3");
        clock.set(NOW_MS + 5_001);
        assert_eq!(resolver.permissions_generation("p").await, "4");
        // While Valkey does not answer, it is asked again a second on, whatever is set.
        valkey.fails_reads.store(true, Ordering::SeqCst);
        clock.set(NOW_MS + 10_002);
        assert_eq!(resolver.permissions_generation("p").await, "unreachable:4");
        valkey.fails_reads.store(false, Ordering::SeqCst);
        clock.set(NOW_MS + 10_002 + SHARED_READ_TTL_MS + 1);
        assert_eq!(resolver.permissions_generation("p").await, "4");
        Ok(())
    }

    #[tokio::test]
    async fn generations_kept_30s_while_subscribed_and_updated_on_bump() -> TestResult {
        let clock = TestClock::at(NOW_MS);
        let key = format!("{GENERATION_NAMESPACE}-p");
        let valkey = ScriptedCache::holding(&key, "3");
        let pubsub = Arc::new(LocalCacheBackend::new(64));

        let resolver = Arc::new(
            unreachable(PgAuthSettings::default())
                .await?
                .with_clock(clock.clone())
                .with_shared_cache(valkey.clone()),
        );
        // Without subscription: 1 s TTL.
        assert!(!resolver.is_generations_pubsub_subscribed());
        assert_eq!(resolver.permissions_generation("p").await, "3");
        valkey
            .set(&key, "4".to_string(), std::time::Duration::from_secs(60))
            .await?;
        clock.set(NOW_MS + 1_500);
        assert_eq!(resolver.permissions_generation("p").await, "4");

        // Subscribe to bumps: TTL stretches to 30 s, and pre-subscription cache is cleared once.
        let handle = resolver
            .listen_for_generation_bumps(pubsub.as_ref())
            .await?;
        assert!(resolver.is_generations_pubsub_subscribed());
        assert_eq!(resolver.permissions_generation("p").await, "4");

        // Mutate Valkey silently without publishing a bump: 15 s later, still kept at "4" (no Valkey read)!
        valkey
            .set(&key, "5".to_string(), std::time::Duration::from_secs(60))
            .await?;
        clock.set(NOW_MS + 16_500);
        assert_eq!(resolver.permissions_generation("p").await, "4");

        // Publish a cross-pod bump: immediately updates to "6" without waiting for 30 s!
        pubsub
            .publish(
                CACHE_GENERATIONS_CHANNEL,
                serde_json::json!([GENERATION_NAMESPACE, "p", "6"]).to_string(),
            )
            .await?;
        for _ in 0..50 {
            if resolver.permissions_generation("p").await == "6" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(resolver.permissions_generation("p").await, "6");

        // Untracked key bump is ignored (no cache pollution).
        assert!(!resolver.apply_generation_bump(
            &serde_json::json!([GENERATION_NAMESPACE, "untracked", "9"]).to_string()
        ));

        handle.abort();
        Ok(())
    }

    #[tokio::test]
    async fn api_key_generation_reflects_valkey_bumps_immediately_without_stale_ttl() -> TestResult
    {
        let clock = TestClock::at(NOW_MS);
        let key = format!("{API_KEY_GENERATION_NAMESPACE}-all");
        let valkey = ScriptedCache::holding(&key, "gen-1");
        let resolver = unreachable(PgAuthSettings::default())
            .await?
            .with_clock(clock.clone())
            .with_shared_cache(valkey.clone());

        assert_eq!(resolver.api_key_generation().await, "gen-1");

        // Bumping the generation in Valkey is observed immediately (0ms later — no 1s/30s TTL).
        valkey
            .set(
                &key,
                "gen-2".to_string(),
                std::time::Duration::from_secs(60),
            )
            .await?;
        assert_eq!(resolver.api_key_generation().await, "gen-2");

        // When Valkey is temporarily unreachable, the last-seen generation is preserved in the marker.
        valkey.fails_reads.store(true, Ordering::SeqCst);
        assert_eq!(resolver.api_key_generation().await, "unreachable:gen-2");
        Ok(())
    }

    #[test]
    fn master_key_config_debug_redacts_master_api_key() {
        let config = MasterKeyConfig {
            is_enabled: true,
            master_api_key: "super-secret-master-key-value".to_string(),
        };
        let debug = format!("{config:?}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
        assert!(
            !debug.contains("super-secret-master-key-value"),
            "Debug must redact MasterKeyConfig.master_api_key: {debug}"
        );
    }
}
