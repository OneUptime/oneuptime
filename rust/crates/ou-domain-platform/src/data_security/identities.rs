//! Every identity that reaches the project's data, worked out from its grants (Node's
//! `Server/Utils/DataSecurity/DataSecurityIdentities.ts` and
//! `Types/DataSecurity/DataSecurityIdentity.ts` at `9d77202ce4e`).
//!
//! After a project's stores are evaluated, each principal of their grants is one
//! `DataSecurityIdentity`: the stores it reaches, how sensitive the most sensitive one is now,
//! the most it may do, whether it is outside the connected accounts or anyone at all, when it
//! was last used, and its risk score. Rows are written only when what they hold changed, and an
//! identity that reaches nothing any more is removed.

use super::access::{is_access_unused, level, AccessRow};
use super::kinds::provider;
use super::risk::Sensitivity;
use chrono::{DateTime, Utc};
use ou_database_agent::js::utf16_prefix;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most identities one project keeps: the riskiest are written first.
const MAX_IDENTITIES_PER_PROJECT: usize = 20_000;
/// The most data types one identity lists.
const MAX_IDENTITY_DATA_TYPES: usize = 50;
/// The most records an identity counts: what its column holds.
const MAX_IDENTITY_RECORDS: i64 = 2_000_000_000;

/// What the evaluation knows of one store, after it evaluated it (`IdentityStoreFacts`).
#[derive(Debug, Clone, Default)]
pub struct IdentityStore {
    /// How sensitive it is.
    pub sensitivity: Sensitivity,
    /// What it holds.
    pub data_type_ids: Vec<String>,
    /// About how many records.
    pub estimated_records: Option<i64>,
    /// Where it lives.
    pub provider: Option<String>,
}

/// An identity as this evaluation found it (`IdentityDraft`): its columns, as its row holds
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// What identifies it: its principal.
    pub identity_key: String,
    /// Who or what it is, as its cloud names it.
    pub principal: String,
    /// What people call it.
    pub principal_name: Option<String>,
    /// Its type.
    pub principal_type: Option<String>,
    /// Where it lives.
    pub provider: Option<String>,
    /// Outside the project's accounts.
    pub is_external: bool,
    /// Anyone at all.
    pub is_public: bool,
    /// Not used in 90 days.
    pub is_unused: bool,
    /// Seen in traces.
    pub is_seen_in_traces: bool,
    /// The stores it reaches.
    pub store_count: i32,
    /// The Confidential or Restricted ones.
    pub sensitive_store_count: i32,
    /// The Restricted ones.
    pub restricted_store_count: i32,
    /// How sensitive the most sensitive one is.
    pub highest_sensitivity: String,
    /// The most it may do.
    pub highest_access_level: Option<String>,
    /// Whether it may change sensitive data.
    pub can_change_sensitive_data: bool,
    /// The data types in its sensitive stores.
    pub data_type_ids: Option<Value>,
    /// About how many records those hold.
    pub estimated_records: Option<i32>,
    /// Its risk score.
    pub risk_score: i32,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Identity {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            identity_key: row.try_get("identityKey")?,
            principal: row.try_get("principal")?,
            principal_name: row.try_get("principalName")?,
            principal_type: row.try_get("principalType")?,
            provider: row.try_get("provider")?,
            is_external: row.try_get("isExternal")?,
            is_public: row.try_get("isPublic")?,
            is_unused: row.try_get("isUnused")?,
            is_seen_in_traces: row.try_get("isSeenInTraces")?,
            store_count: row.try_get("storeCount")?,
            sensitive_store_count: row.try_get("sensitiveStoreCount")?,
            restricted_store_count: row.try_get("restrictedStoreCount")?,
            highest_sensitivity: row.try_get("highestSensitivity")?,
            highest_access_level: row.try_get("highestAccessLevel")?,
            can_change_sensitive_data: row.try_get("canChangeSensitiveData")?,
            data_type_ids: row.try_get("dataTypeIds")?,
            estimated_records: row.try_get("estimatedRecords")?,
            risk_score: row.try_get("riskScore")?,
            last_used_at: row.try_get("lastUsedAt")?,
        })
    }
}

fn level_rank(value: Option<&str>) -> u8 {
    match value {
        Some(level::ADMIN) => 3,
        Some(level::WRITE) => 2,
        Some(level::READ) => 1,
        _ => 0,
    }
}

/// `getIdentityRiskScore`: the points each part of an identity's reach is worth.
fn risk_score(
    highest: Sensitivity,
    can_change_sensitive_data: bool,
    (is_public, is_external, is_unused): (bool, bool, bool),
    sensitive_stores: usize,
) -> i32 {
    let sensitivity = match highest {
        Sensitivity::Restricted => 50,
        Sensitivity::Confidential => 30,
        Sensitivity::Internal => 10,
        Sensitivity::Public => 0,
    };
    let change = if can_change_sensitive_data { 15 } else { 0 };
    let outside = match (is_public, is_external) {
        (true, _) => 20,
        (false, true) => 15,
        _ => 0,
    };
    let unused = if is_unused && sensitivity > 0 { 10 } else { 0 };
    let breadth = i32::try_from(sensitive_stores.min(5)).unwrap_or(5);
    (sensitivity + change + outside + unused + breadth).clamp(0, 100)
}

/// `buildIdentityDrafts`: one identity per principal, from every store it reaches that the
/// evaluation read, riskiest first.
pub fn build_identities(
    grants: &[AccessRow],
    stores: &HashMap<Uuid, IdentityStore>,
    now: DateTime<Utc>,
) -> Vec<Identity> {
    let mut by_key: BTreeMap<String, Vec<&AccessRow>> = BTreeMap::new();
    for grant in grants {
        // `getDataSecurityIdentityKey`.
        let key = utf16_prefix(grant.principal.trim(), 500);
        if !key.is_empty() && stores.contains_key(&grant.data_store_id) {
            by_key.entry(key.to_string()).or_default().push(grant);
        }
    }
    let mut identities: Vec<Identity> = by_key
        .into_iter()
        .map(|(key, list)| identity_of(key, &list, stores, now))
        .collect();
    identities.sort_by(|a, b| {
        b.risk_score
            .cmp(&a.risk_score)
            .then_with(|| a.identity_key.cmp(&b.identity_key))
    });
    identities
}

fn identity_of(
    key: String,
    list: &[&AccessRow],
    stores: &HashMap<Uuid, IdentityStore>,
    now: DateTime<Utc>,
) -> Identity {
    let mut reached: BTreeSet<Uuid> = BTreeSet::new();
    let mut sensitive = 0_usize;
    let mut restricted = 0;
    let mut data_types: BTreeSet<&String> = BTreeSet::new();
    let mut highest = Sensitivity::Public;
    let mut highest_level: Option<&str> = None;
    let mut can_change = false;
    let mut last_used_at: Option<DateTime<Utc>> = None;
    let mut records: Option<i64> = None;
    for grant in list {
        let Some(store) = stores.get(&grant.data_store_id) else {
            continue;
        };
        let grant_level = grant.access_level.as_deref();
        if level_rank(grant_level) > level_rank(highest_level) {
            highest_level = grant_level;
        }
        last_used_at = last_used_at.max(grant.last_used_at);
        let is_sensitive = store.sensitivity >= Sensitivity::Confidential;
        can_change |= is_sensitive && level_rank(grant_level) >= 2;
        if !reached.insert(grant.data_store_id) {
            continue;
        }
        highest = highest.max(store.sensitivity);
        if store.sensitivity == Sensitivity::Restricted {
            restricted += 1;
        }
        if is_sensitive {
            sensitive += 1;
            data_types.extend(&store.data_type_ids);
            if let Some(held) = store.estimated_records.filter(|held| *held > 0) {
                records = Some(records.unwrap_or(0).saturating_add(held));
            }
        }
    }
    let used_lately = last_used_at.is_some_and(|at| !is_access_unused(at, now));
    let is_public = list.iter().any(|grant| grant.is_public);
    let is_external = list.iter().any(|grant| grant.is_external);
    let is_unused = !used_lately && list.iter().any(|grant| grant.is_unused);
    let is_seen_in_traces = list.iter().any(|grant| grant.is_seen_in_traces);
    let named = list
        .iter()
        .find(|grant| {
            grant
                .principal_name
                .as_deref()
                .is_some_and(|name| !name.is_empty())
        })
        .or(list.first());
    let data_type_ids: Vec<&String> = data_types
        .into_iter()
        .take(MAX_IDENTITY_DATA_TYPES)
        .collect();
    Identity {
        principal: key.clone(),
        identity_key: key,
        principal_name: named
            .and_then(|grant| grant.principal_name.clone())
            .filter(|name| !name.is_empty()),
        principal_type: named.and_then(|grant| grant.principal_type.clone()),
        provider: if is_seen_in_traces {
            Some(provider::ONEUPTIME.to_string())
        } else {
            list.first()
                .and_then(|grant| stores.get(&grant.data_store_id))
                .and_then(|store| store.provider.clone())
        },
        is_external,
        is_public,
        is_unused,
        is_seen_in_traces,
        store_count: i32::try_from(reached.len()).unwrap_or(i32::MAX),
        sensitive_store_count: i32::try_from(sensitive).unwrap_or(i32::MAX),
        restricted_store_count: restricted,
        highest_sensitivity: highest.as_str().to_string(),
        highest_access_level: highest_level.map(str::to_string),
        can_change_sensitive_data: can_change,
        data_type_ids: Some(json!(data_type_ids)),
        estimated_records: records
            .map(|records| i32::try_from(records.min(MAX_IDENTITY_RECORDS)).unwrap_or(i32::MAX)),
        risk_score: risk_score(
            highest,
            can_change,
            (is_public, is_external, is_unused),
            sensitive,
        ),
        last_used_at,
    }
}

impl Identity {
    /// Whether its row says the same, all but when it was seen.
    fn is_same(&self, stored: &Self) -> bool {
        let millis = |at: Option<DateTime<Utc>>| at.map(|at| at.timestamp_millis());
        let mut stored = stored.clone();
        if millis(stored.last_used_at) == millis(self.last_used_at) {
            stored.last_used_at = self.last_used_at;
        }
        if stored.data_type_ids.is_none() {
            stored.data_type_ids = Some(json!([]));
        }
        *self == stored
    }
}

const IDENTITY_COLUMNS: &str = r#""identityKey", "principal", "principalName", "principalType", "provider", "isExternal", "isPublic", "isUnused", "isSeenInTraces", "storeCount", "sensitiveStoreCount", "restrictedStoreCount", "highestSensitivity", "highestAccessLevel", "canChangeSensitiveData", "dataTypeIds", "estimatedRecords", "riskScore", "lastUsedAt""#;

/// `DataSecurityIdentities.write`: new identities made, changed ones saved, ones that reach
/// nothing any more removed. A write that fails is logged; the next evaluation writes it again.
pub async fn write_identities(
    pool: &PgPool,
    project_id: Uuid,
    identities: &[Identity],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"SELECT {IDENTITY_COLUMNS} FROM "DataSecurityIdentity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT $2"#
    );
    let existing: Vec<Identity> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(i64::try_from(MAX_IDENTITIES_PER_PROJECT).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await?;
    let by_key: HashMap<&str, &Identity> = existing
        .iter()
        .map(|identity| (identity.identity_key.as_str(), identity))
        .collect();
    let kept = &identities[..identities.len().min(MAX_IDENTITIES_PER_PROJECT)];
    for identity in kept {
        if by_key
            .get(identity.identity_key.as_str())
            .is_some_and(|stored| identity.is_same(stored))
        {
            continue;
        }
        if let Err(error) = save(pool, project_id, identity, now).await {
            tracing::error!(
                "DataSecurity: could not write the identity {} of project {project_id}: {error}",
                identity.identity_key
            );
        }
    }
    let wanted: HashSet<&str> = kept
        .iter()
        .map(|identity| identity.identity_key.as_str())
        .collect();
    let gone: Vec<&str> = by_key
        .keys()
        .copied()
        .filter(|key| !wanted.contains(key))
        .collect();
    for chunk in gone.chunks(1000) {
        sqlx::query(
            r#"DELETE FROM "DataSecurityIdentity" WHERE "projectId" = $1 AND "identityKey" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(chunk)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn save(
    pool: &PgPool,
    project_id: Uuid,
    identity: &Identity,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataSecurityIdentity" ("_id", "version", "projectId", "identityKey",
             "principal", "principalName", "principalType", "provider", "isExternal", "isPublic",
             "isUnused", "isSeenInTraces", "storeCount", "sensitiveStoreCount",
             "restrictedStoreCount", "highestSensitivity", "highestAccessLevel",
             "canChangeSensitiveData", "dataTypeIds", "estimatedRecords", "riskScore",
             "lastUsedAt", "firstSeenAt", "lastSeenAt", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   $18, $19, $20, $21, $22, $22, 'System')
           ON CONFLICT ("projectId", "identityKey") DO UPDATE SET
             "principal" = EXCLUDED."principal",
             "principalName" = EXCLUDED."principalName",
             "principalType" = EXCLUDED."principalType",
             "provider" = EXCLUDED."provider",
             "isExternal" = EXCLUDED."isExternal",
             "isPublic" = EXCLUDED."isPublic",
             "isUnused" = EXCLUDED."isUnused",
             "isSeenInTraces" = EXCLUDED."isSeenInTraces",
             "storeCount" = EXCLUDED."storeCount",
             "sensitiveStoreCount" = EXCLUDED."sensitiveStoreCount",
             "restrictedStoreCount" = EXCLUDED."restrictedStoreCount",
             "highestSensitivity" = EXCLUDED."highestSensitivity",
             "highestAccessLevel" = EXCLUDED."highestAccessLevel",
             "canChangeSensitiveData" = EXCLUDED."canChangeSensitiveData",
             "dataTypeIds" = EXCLUDED."dataTypeIds",
             "estimatedRecords" = EXCLUDED."estimatedRecords",
             "riskScore" = EXCLUDED."riskScore",
             "lastUsedAt" = EXCLUDED."lastUsedAt",
             "lastSeenAt" = EXCLUDED."lastSeenAt",
             "deletedAt" = NULL"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&identity.identity_key)
    .bind(&identity.principal)
    .bind(&identity.principal_name)
    .bind(&identity.principal_type)
    .bind(&identity.provider)
    .bind(identity.is_external)
    .bind(identity.is_public)
    .bind(identity.is_unused)
    .bind(identity.is_seen_in_traces)
    .bind(identity.store_count)
    .bind(identity.sensitive_store_count)
    .bind(identity.restricted_store_count)
    .bind(&identity.highest_sensitivity)
    .bind(&identity.highest_access_level)
    .bind(identity.can_change_sensitive_data)
    .bind(&identity.data_type_ids)
    .bind(identity.estimated_records)
    .bind(identity.risk_score)
    .bind(identity.last_used_at)
    .bind(now)
    .execute(pool)
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn grant(store: Uuid, principal: &str, access_level: &str) -> AccessRow {
        AccessRow {
            id: Uuid::new_v4(),
            data_store_id: store,
            access_key: String::new(),
            is_seen_in_traces: false,
            principal: principal.to_string(),
            principal_name: None,
            principal_type: Some("Role".to_string()),
            access_level: Some(access_level.to_string()),
            granted_via: None,
            is_external: false,
            is_public: false,
            last_used_at: None,
            is_unused: false,
            last_seen_at: None,
        }
    }

    #[test]
    fn an_identity_adds_up_what_its_grants_reach() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let (cards, images) = (Uuid::new_v4(), Uuid::new_v4());
        let stores = HashMap::from([
            (
                cards,
                IdentityStore {
                    sensitivity: Sensitivity::Restricted,
                    data_type_ids: vec!["credit-card-number".to_string()],
                    estimated_records: Some(3_000_000_000),
                    provider: Some("aws".to_string()),
                },
            ),
            (images, IdentityStore::default()),
        ]);
        let mut unused = grant(cards, " role/etl ", level::READ);
        unused.is_unused = true;
        unused.last_used_at = Some(now - Duration::days(200));
        let mut outside = grant(cards, "role/etl", level::WRITE);
        outside.is_external = true;
        outside.principal_name = Some("ETL".to_string());
        let rows = [
            grant(images, "role/web", level::READ),
            unused,
            outside,
            grant(images, "role/etl", level::READ),
            grant(Uuid::new_v4(), "role/archived", level::ADMIN),
        ];
        let identities = build_identities(&rows, &stores, now);
        assert_eq!(identities.len(), 2);
        let etl = &identities[0];
        assert_eq!(etl.principal, "role/etl");
        assert_eq!(etl.principal_name.as_deref(), Some("ETL"));
        assert_eq!(
            (
                etl.store_count,
                etl.sensitive_store_count,
                etl.restricted_store_count
            ),
            (2, 1, 1)
        );
        assert_eq!(etl.highest_access_level.as_deref(), Some("Write"));
        assert!(etl.can_change_sensitive_data && etl.is_external && etl.is_unused);
        assert_eq!(etl.estimated_records, Some(2_000_000_000));
        // 50 restricted, 15 changes it, 15 outside, 10 unused, 1 store.
        assert_eq!(etl.risk_score, 91);
        assert_eq!(identities[1].risk_score, 0);
        assert!(etl.is_same(&etl.clone()));
    }

    #[test]
    fn one_recent_use_is_use() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let store = Uuid::new_v4();
        let stores = HashMap::from([(store, IdentityStore::default())]);
        let mut unused = grant(store, "role/a", level::READ);
        unused.is_unused = true;
        let mut used = grant(store, "role/a", level::READ);
        used.is_seen_in_traces = true;
        used.last_used_at = Some(now - Duration::days(1));
        let identities = build_identities(&[unused, used], &stores, now);
        assert!(!identities[0].is_unused);
        assert_eq!(identities[0].provider.as_deref(), Some("oneuptime"));
    }
}
