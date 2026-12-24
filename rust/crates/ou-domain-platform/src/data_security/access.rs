//! Who can reach each store (Node's `Types/DataSecurity/DataStoreAccess.ts`,
//! `Server/Utils/DataSecurity/DataSecurityTracedAccess.ts` and the access half of
//! `DataSecurityDiscovery.ts`, at `9d77202ce4e`).
//!
//! A cloud's access settings say who may reach a store; traces say who does. Each is one entry
//! per principal, level and grant. An entry is compared with its row and only what changed is
//! written: a new one made, a changed one updated, one its source no longer reports removed -
//! a cloud's read never removes the traces' own, nor the traces a cloud's - and one seen again
//! as it is only marked seen, twice a day.

use super::row_changes::is_seen_since;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::utf16_prefix;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// A level of access (`DataStoreAccessLevel`).
pub mod level {
    /// It may read.
    pub const READ: &str = "Read";
    /// It may change data.
    pub const WRITE: &str = "Write";
    /// It may do anything.
    pub const ADMIN: &str = "Admin";
}

/// How often an access entry a read reports again exactly as its row says is marked seen
/// (`ACCESS_SEEN_REFRESH_IN_MS`).
const ACCESS_SEEN_REFRESH: Duration = Duration::hours(12);
/// The most access entries of one store a read records (`MAX_ACCESS_ENTRIES_PER_STORE`).
const MAX_ACCESS_ENTRIES_PER_STORE: usize = 1000;
/// The most stores whose access entries are read and written together
/// (`ACCESS_STORES_PER_BATCH`).
const ACCESS_STORES_PER_BATCH: usize = 100;
/// The most rows one statement writes.
const ROWS_PER_STATEMENT: usize = 500;
/// The most traced entries one project keeps (`MAX_TRACED_ACCESS_ENTRIES`). At the limit new ones
/// are not added; those there are stay.
const MAX_TRACED_ACCESS_ENTRIES: usize = 10_000;
/// How far the service map's last sight of a call must move from its entry's last use before
/// that is written again (`TRACED_USE_REFRESH_IN_MS`).
const TRACED_USE_REFRESH: Duration = Duration::hours(1);
/// What grants a traced entry (`TRACED_ACCESS_VIA`).
const TRACED_ACCESS_VIA: &str = "Seen in traces";
/// The longest text of an entry's columns.
const MAX_TEXT_LENGTH: usize = 500;
/// How long access goes unused before it counts as unused (`UNUSED_ACCESS_DAYS`).
pub const UNUSED_ACCESS_DAYS: i64 = 90;

/// One grant on a store (`DataStoreAccessEntry`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessEntry {
    /// Who or what has access, as its cloud names it.
    pub principal: String,
    /// What people call it.
    pub principal_name: Option<String>,
    /// `DataStorePrincipalType`.
    pub principal_type: String,
    /// `DataStoreAccessLevel`.
    pub access_level: String,
    /// What grants it: "Bucket policy", "ACL".
    pub granted_via: String,
    /// Outside the project's connected accounts.
    pub is_external: bool,
    /// Anyone at all.
    pub is_public: bool,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Not used in [`UNUSED_ACCESS_DAYS`], as far as its cloud can say.
    pub is_unused: bool,
}

impl AccessEntry {
    /// `getDataStoreAccessKey`: what identifies it within its store.
    pub fn key(&self) -> String {
        let key = [
            self.principal.as_str(),
            self.access_level.as_str(),
            self.granted_via.as_str(),
        ]
        .join("|");
        utf16_prefix(&key, MAX_TEXT_LENGTH).to_string()
    }

    /// The entry as its row holds it: its texts as long as their columns.
    fn as_stored(&self) -> Self {
        let cut = |text: &str| utf16_prefix(text, MAX_TEXT_LENGTH).to_string();
        Self {
            principal: cut(&self.principal),
            principal_name: self
                .principal_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(cut),
            granted_via: cut(&self.granted_via),
            ..self.clone()
        }
    }
}

/// `isAccessUnused`: whether an entry last used then counts as unused.
pub fn is_access_unused(last_used_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    last_used_at < now - Duration::days(UNUSED_ACCESS_DAYS)
}

/// `mergeAccessEntries`: one entry per grant - public or external if either says so, unused only
/// if both do, last used when either was last.
pub fn merge_entries(entries: &[AccessEntry]) -> BTreeMap<String, AccessEntry> {
    let mut merged: BTreeMap<String, AccessEntry> = BTreeMap::new();
    for entry in entries {
        match merged.get_mut(&entry.key()) {
            None => {
                merged.insert(entry.key(), entry.clone());
            }
            Some(seen) => {
                if seen
                    .principal_name
                    .as_deref()
                    .unwrap_or_default()
                    .is_empty()
                {
                    seen.principal_name.clone_from(&entry.principal_name);
                }
                seen.is_external |= entry.is_external;
                seen.is_public |= entry.is_public;
                seen.is_unused &= entry.is_unused;
                seen.last_used_at = seen.last_used_at.max(entry.last_used_at);
            }
        }
    }
    merged
}

/// An entry's row.
#[derive(Debug, Clone)]
pub struct AccessRow {
    /// The row.
    pub id: Uuid,
    /// Its store.
    pub data_store_id: Uuid,
    /// Its key.
    pub access_key: String,
    /// Whether the traces saw it.
    pub is_seen_in_traces: bool,
    /// Who has access.
    pub principal: String,
    /// What people call it.
    pub principal_name: Option<String>,
    /// Its type.
    pub principal_type: Option<String>,
    /// Its level.
    pub access_level: Option<String>,
    /// What grants it.
    pub granted_via: Option<String>,
    /// Whether it is outside the connected accounts.
    pub is_external: bool,
    /// Whether it is anyone.
    pub is_public: bool,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Whether it is unused.
    pub is_unused: bool,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for AccessRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            data_store_id: row.try_get("dataStoreId")?,
            access_key: row.try_get("accessKey")?,
            is_seen_in_traces: row.try_get("isSeenInTraces")?,
            principal: row.try_get("principal")?,
            principal_name: row.try_get("principalName")?,
            principal_type: row.try_get("principalType")?,
            access_level: row.try_get("accessLevel")?,
            granted_via: row.try_get("grantedVia")?,
            is_external: row.try_get("isExternal")?,
            is_public: row.try_get("isPublic")?,
            last_used_at: row.try_get("lastUsedAt")?,
            is_unused: row.try_get("isUnused")?,
            last_seen_at: row.try_get("lastSeenAt")?,
        })
    }
}

const ACCESS_COLUMNS: &str = r#""_id", "dataStoreId", "accessKey", "isSeenInTraces", "principal", "principalName", "principalType", "accessLevel", "grantedVia", "isExternal", "isPublic", "lastUsedAt", "isUnused", "lastSeenAt""#;

/// Every access entry of the project's stores, for the evaluation.
pub async fn read_access(
    pool: &PgPool,
    project_id: Uuid,
    limit: i64,
) -> Result<Vec<AccessRow>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {ACCESS_COLUMNS} FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id" LIMIT $2"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(limit)
        .fetch_all(pool)
        .await
}

fn millis(at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|at| at.timestamp_millis())
}

/// Whether the row holds what `entry` says, all but its last use; the name and the last use
/// only when the entry has them, as a write of them leaves the rest alone.
fn says_the_same(row: &AccessRow, entry: &AccessEntry, compares_unused: bool) -> bool {
    row.principal == entry.principal
        && row.principal_type.as_deref() == Some(entry.principal_type.as_str())
        && row.access_level.as_deref() == Some(entry.access_level.as_str())
        && row.granted_via.as_deref() == Some(entry.granted_via.as_str())
        && row.is_external == entry.is_external
        && row.is_public == entry.is_public
        && (!compares_unused || row.is_unused == entry.is_unused)
        && entry
            .principal_name
            .as_ref()
            .is_none_or(|name| row.principal_name.as_ref() == Some(name))
}

/// What a batch of entries needs written (`AccessWrites`, `TracedAccessWrites`).
#[derive(Debug, Default)]
struct Writes {
    updates: Vec<(Uuid, AccessEntry)>,
    used_again: Vec<(Uuid, DateTime<Utc>)>,
    creates: Vec<(Uuid, String, AccessEntry)>,
    seen: Vec<Uuid>,
    removed: Vec<Uuid>,
}

/// `planAccessWrites`: what makes a batch of stores' entries say what a cloud's read found. An
/// entry the traces saw stays: they are its source.
fn plan_read(
    stores: &[(Uuid, Vec<AccessEntry>)],
    current: &[AccessRow],
    not_seen_since: DateTime<Utc>,
) -> Writes {
    let mut writes = Writes::default();
    for (store_id, entries) in stores {
        let rows: HashMap<&str, &AccessRow> = current
            .iter()
            .filter(|row| row.data_store_id == *store_id)
            .map(|row| (row.access_key.as_str(), row))
            .collect();
        let wanted = merge_entries(&entries[..entries.len().min(MAX_ACCESS_ENTRIES_PER_STORE)]);
        for (key, entry) in &wanted {
            let entry = entry.as_stored();
            match rows.get(key.as_str()) {
                None => writes.creates.push((*store_id, key.clone(), entry)),
                Some(row) => {
                    let used_the_same = entry.last_used_at.is_none()
                        || millis(entry.last_used_at) == millis(row.last_used_at);
                    if !says_the_same(row, &entry, true) || !used_the_same {
                        writes.updates.push((row.id, entry));
                    } else if !is_seen_since(row.last_seen_at, not_seen_since) {
                        writes.seen.push(row.id);
                    }
                }
            }
        }
        writes.removed.extend(
            rows.values()
                .filter(|row| !row.is_seen_in_traces && !wanted.contains_key(&row.access_key))
                .map(|row| row.id),
        );
    }
    writes
}

/// A service seen using a store (`TracedUse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracedUse {
    /// The store.
    pub data_store_id: Uuid,
    /// The service, when OneUptime holds a record of it.
    pub service_id: Option<Uuid>,
    /// Its name.
    pub service_name: String,
    /// When the service map last saw the call.
    pub seen_at: DateTime<Utc>,
}

/// `tracedAccessEntry`: the service as an entry - its id is its principal, so a renamed service
/// stays one identity.
pub fn traced_entry(use_: &TracedUse) -> AccessEntry {
    let name = utf16_prefix(use_.service_name.trim(), MAX_TEXT_LENGTH).to_string();
    AccessEntry {
        principal: match use_.service_id {
            Some(id) => id.to_string(),
            None => utf16_prefix(&format!("service:{name}"), MAX_TEXT_LENGTH).to_string(),
        },
        principal_name: (!name.is_empty()).then_some(name),
        principal_type: "Service".to_string(),
        access_level: level::READ.to_string(),
        granted_via: TRACED_ACCESS_VIA.to_string(),
        last_used_at: Some(use_.seen_at),
        ..AccessEntry::default()
    }
}

/// `planTracedAccessWrites`: what makes the project's traced entries say what the service map
/// shows. The map can name one call twice: the sighting it saw last is kept.
fn plan_traced(uses: &[TracedUse], current: &[AccessRow], not_seen_since: DateTime<Utc>) -> Writes {
    let mut wanted: BTreeMap<(Uuid, String), AccessEntry> = BTreeMap::new();
    for use_ in uses {
        let entry = traced_entry(use_);
        let key = (use_.data_store_id, entry.key());
        if wanted
            .get(&key)
            .is_none_or(|kept| entry.last_used_at > kept.last_used_at)
        {
            wanted.insert(key, entry);
        }
    }
    let rows: HashMap<(Uuid, &str), &AccessRow> = current
        .iter()
        .map(|row| ((row.data_store_id, row.access_key.as_str()), row))
        .collect();
    let mut writes = Writes::default();
    for ((store_id, key), entry) in &wanted {
        let Some(row) = rows.get(&(*store_id, key.as_str())) else {
            writes.creates.push((*store_id, key.clone(), entry.clone()));
            continue;
        };
        let moved = match (entry.last_used_at, row.last_used_at) {
            (Some(seen), Some(used)) => (seen - used).abs() >= TRACED_USE_REFRESH,
            (Some(_), None) => true,
            _ => false,
        };
        if !says_the_same(row, entry, false) {
            writes.updates.push((row.id, entry.clone()));
        } else if let (true, Some(seen)) = (moved, entry.last_used_at) {
            writes.used_again.push((row.id, seen));
        } else if !is_seen_since(row.last_seen_at, not_seen_since) {
            writes.seen.push(row.id);
        }
    }
    writes.removed = current
        .iter()
        .filter(|row| !wanted.contains_key(&(row.data_store_id, row.access_key.clone())))
        .map(|row| row.id)
        .collect();
    let kept = current.len() - writes.removed.len();
    writes
        .creates
        .truncate(MAX_TRACED_ACCESS_ENTRIES.saturating_sub(kept));
    writes
}

async fn create(
    pool: &PgPool,
    project_id: Uuid,
    creates: &[(Uuid, String, AccessEntry)],
    seen_in_traces: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    for chunk in creates.chunks(ROWS_PER_STATEMENT) {
        let mut insert = sqlx::QueryBuilder::new(
            r#"INSERT INTO "DataStoreAccess" ("_id", "version", "projectId", "dataStoreId", "accessKey",
                 "principal", "principalName", "principalType", "accessLevel", "grantedVia",
                 "isExternal", "isPublic", "isSeenInTraces", "lastUsedAt", "isUnused",
                 "firstSeenAt", "lastSeenAt", "createdByActorType") "#,
        );
        insert.push_values(chunk, |mut row, (store_id, key, entry)| {
            row.push_bind(Uuid::new_v4())
                .push_bind(1)
                .push_bind(project_id)
                .push_bind(store_id)
                .push_bind(key)
                .push_bind(&entry.principal)
                .push_bind(&entry.principal_name)
                .push_bind(&entry.principal_type)
                .push_bind(&entry.access_level)
                .push_bind(&entry.granted_via)
                .push_bind(entry.is_external)
                .push_bind(entry.is_public)
                .push_bind(seen_in_traces)
                .push_bind(entry.last_used_at)
                .push_bind(entry.is_unused)
                .push_bind(now)
                .push_bind(now)
                .push_bind("System");
        });
        insert.push(" ON CONFLICT DO NOTHING");
        insert.build().execute(pool).await?;
    }
    Ok(())
}

async fn write(
    pool: &PgPool,
    project_id: Uuid,
    writes: &Writes,
    seen_in_traces: bool,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    for (id, entry) in &writes.updates {
        sqlx::query(
            r#"UPDATE "DataStoreAccess"
               SET "principal" = $2, "principalName" = COALESCE($3, "principalName"),
                   "principalType" = $4, "accessLevel" = $5, "grantedVia" = $6,
                   "isExternal" = $7, "isPublic" = $8,
                   "lastUsedAt" = COALESCE($9, "lastUsedAt"),
                   "isUnused" = CASE WHEN $11 THEN "isUnused" ELSE $10 END,
                   "isSeenInTraces" = "isSeenInTraces" OR $11,
                   "lastSeenAt" = $12
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(&entry.principal)
        .bind(&entry.principal_name)
        .bind(&entry.principal_type)
        .bind(&entry.access_level)
        .bind(&entry.granted_via)
        .bind(entry.is_external)
        .bind(entry.is_public)
        .bind(entry.last_used_at)
        .bind(entry.is_unused)
        .bind(seen_in_traces)
        .bind(now)
        .execute(pool)
        .await?;
    }
    create(pool, project_id, &writes.creates, seen_in_traces, now).await?;
    for chunk in writes.used_again.chunks(ROWS_PER_STATEMENT) {
        let (ids, used): (Vec<Uuid>, Vec<DateTime<Utc>>) = chunk.iter().copied().unzip();
        sqlx::query(
            r#"UPDATE "DataStoreAccess" AS access
               SET "lastUsedAt" = used.at, "lastSeenAt" = $4
               FROM UNNEST($2::uuid[], $3::timestamptz[]) AS used(id, at)
               WHERE access."_id" = used.id AND access."projectId" = $1"#,
        )
        .bind(project_id)
        .bind(&ids)
        .bind(&used)
        .bind(now)
        .execute(pool)
        .await?;
    }
    // Grants their source no longer reports are gone.
    for chunk in writes.removed.chunks(ROWS_PER_STATEMENT) {
        sqlx::query(r#"DELETE FROM "DataStoreAccess" WHERE "projectId" = $1 AND "_id" = ANY($2)"#)
            .bind(project_id)
            .bind(chunk)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// `DataStoreAccessService.markSeen`: entries seen again as they are, unless they were marked
/// lately.
async fn mark_seen(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
    now: DateTime<Utc>,
    not_seen_since: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    for chunk in ids.chunks(1000) {
        sqlx::query(
            r#"UPDATE "DataStoreAccess" SET "lastSeenAt" = $3
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                 AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $4)"#,
        )
        .bind(project_id)
        .bind(chunk)
        .bind(now)
        .bind(not_seen_since)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn sync_stores(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[(Uuid, Vec<AccessEntry>)],
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let ids: Vec<Uuid> = stores.iter().map(|(id, _)| *id).collect();
    let sql = format!(
        r#"SELECT {ACCESS_COLUMNS} FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "dataStoreId" = ANY($2) AND "deletedAt" IS NULL"#
    );
    let current: Vec<AccessRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    let writes = plan_read(stores, &current, now - ACCESS_SEEN_REFRESH);
    write(pool, project_id, &writes, false, now).await?;
    Ok(writes.seen)
}

/// `syncAccess`: each read store's access entries, replaced by what the read found, a hundred
/// stores at a time; a batch that fails is tried again a store at a time. How many stores'
/// entries were recorded.
pub async fn sync_read_access(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[(Uuid, Vec<AccessEntry>)],
    now: DateTime<Utc>,
) -> usize {
    let mut seen = Vec::new();
    let mut synced = 0;
    for batch in stores.chunks(ACCESS_STORES_PER_BATCH) {
        match sync_stores(pool, project_id, batch, now).await {
            Ok(ids) => {
                seen.extend(ids);
                synced += batch.len();
            }
            Err(_) => {
                for store in batch {
                    match sync_stores(pool, project_id, std::slice::from_ref(store), now).await {
                        Ok(ids) => {
                            seen.extend(ids);
                            synced += 1;
                        }
                        Err(error) => tracing::error!(
                            "DataSecurity: could not record the access of store {}: {error}",
                            store.0
                        ),
                    }
                }
            }
        }
    }
    if let Err(error) = mark_seen(pool, project_id, &seen, now, now - ACCESS_SEEN_REFRESH).await {
        tracing::error!(
            "DataSecurity: could not mark the access entries of project {project_id} seen: {error}"
        );
    }
    synced
}

/// `DataSecurityTracedAccess.sync`: the services seen using each store, as who can reach it.
/// Only after a read of the whole service map: one whose service no longer calls the store is
/// removed.
pub async fn sync_traced_access(
    pool: &PgPool,
    project_id: Uuid,
    uses: &[TracedUse],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"SELECT {ACCESS_COLUMNS} FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "isSeenInTraces" = true AND "deletedAt" IS NULL"#
    );
    let current: Vec<AccessRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    let not_seen_since = now - ACCESS_SEEN_REFRESH;
    let writes = plan_traced(uses, &current, not_seen_since);
    write(pool, project_id, &writes, true, now).await?;
    mark_seen(pool, project_id, &writes.seen, now, not_seen_since).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hours: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default() + Duration::hours(hours)
    }

    fn entry(principal: &str) -> AccessEntry {
        AccessEntry {
            principal: principal.to_string(),
            principal_type: "Role".to_string(),
            access_level: level::READ.to_string(),
            granted_via: "Bucket policy".to_string(),
            ..AccessEntry::default()
        }
    }

    fn row(store: Uuid, entry: &AccessEntry, last_seen_at: DateTime<Utc>) -> AccessRow {
        AccessRow {
            id: Uuid::new_v4(),
            data_store_id: store,
            access_key: entry.key(),
            is_seen_in_traces: false,
            principal: entry.principal.clone(),
            principal_name: entry.principal_name.clone(),
            principal_type: Some(entry.principal_type.clone()),
            access_level: Some(entry.access_level.clone()),
            granted_via: Some(entry.granted_via.clone()),
            is_external: entry.is_external,
            is_public: entry.is_public,
            last_used_at: entry.last_used_at,
            is_unused: entry.is_unused,
            last_seen_at: Some(last_seen_at),
        }
    }

    #[test]
    fn a_grant_named_twice_is_one_entry() {
        let used = AccessEntry {
            last_used_at: Some(at(1)),
            is_unused: true,
            ..entry("role/a")
        };
        let external = AccessEntry {
            is_external: true,
            principal_name: Some("A".to_string()),
            last_used_at: Some(at(5)),
            ..entry("role/a")
        };
        let merged = merge_entries(&[used, external, entry("role/b")]);
        assert_eq!(merged.len(), 2);
        let a = merged
            .get("role/a|Read|Bucket policy")
            .cloned()
            .unwrap_or_default();
        assert_eq!(a.principal_name.as_deref(), Some("A"));
        assert_eq!(a.last_used_at, Some(at(5)));
        assert!(a.is_external && !a.is_unused);
    }

    #[test]
    fn only_what_a_read_changed_is_written() {
        let store = Uuid::new_v4();
        let same = row(store, &entry("same"), at(-1));
        let stale = row(store, &entry("stale"), at(-13));
        let changed = row(store, &entry("changed"), at(-1));
        let gone = row(store, &entry("gone"), at(-1));
        let traced = AccessRow {
            is_seen_in_traces: true,
            ..row(store, &entry("traced"), at(-1))
        };
        let read = vec![(
            store,
            vec![
                entry("same"),
                entry("stale"),
                AccessEntry {
                    is_external: true,
                    ..entry("changed")
                },
                entry("new"),
            ],
        )];
        let rows = [same, stale.clone(), changed.clone(), gone.clone(), traced];
        let writes = plan_read(&read, &rows, at(-12));
        assert_eq!(writes.seen, vec![stale.id]);
        assert_eq!(writes.updates.len(), 1);
        assert_eq!(writes.updates[0].0, changed.id);
        assert_eq!(writes.creates.len(), 1);
        assert_eq!(writes.creates[0].2.principal, "new");
        assert_eq!(writes.removed, vec![gone.id]);
    }

    #[test]
    fn a_service_seen_using_a_store_is_an_entry_whose_last_use_moves_by_the_hour() {
        let (store, service) = (Uuid::new_v4(), Uuid::new_v4());
        let use_at = |hours: i64| TracedUse {
            data_store_id: store,
            service_id: Some(service),
            service_name: " checkout ".to_string(),
            seen_at: at(hours),
        };
        let known = AccessRow {
            is_seen_in_traces: true,
            ..row(store, &traced_entry(&use_at(0)), at(0))
        };
        assert_eq!(known.principal, service.to_string());
        assert_eq!(known.principal_name.as_deref(), Some("checkout"));
        let rows = std::slice::from_ref(&known);
        let soon = plan_traced(&[use_at(0), use_at(0)], rows, at(-12));
        assert!(soon.updates.is_empty() && soon.used_again.is_empty() && soon.seen.is_empty());
        let later = plan_traced(&[use_at(0), use_at(2)], rows, at(-12));
        assert_eq!(later.used_again, vec![(known.id, at(2))]);
        let stopped = plan_traced(&[], rows, at(-12));
        assert_eq!(stopped.removed, vec![known.id]);
        assert_eq!(plan_traced(&[use_at(0)], &[], at(-12)).creates.len(), 1);
    }

    #[test]
    fn a_project_at_the_limit_keeps_the_entries_of_services_that_still_call() {
        let store = Uuid::new_v4();
        let uses: Vec<TracedUse> = (0..=MAX_TRACED_ACCESS_ENTRIES)
            .map(|number| TracedUse {
                data_store_id: store,
                service_id: None,
                service_name: format!("service {number}"),
                seen_at: at(0),
            })
            .collect();
        let rows: Vec<AccessRow> = uses
            .iter()
            .rev()
            .take(2)
            .map(|use_| AccessRow {
                is_seen_in_traces: true,
                ..row(store, &traced_entry(use_), at(0))
            })
            .collect();
        let writes = plan_traced(&uses, &rows, at(-12));
        assert!(writes.removed.is_empty());
        assert_eq!(writes.creates.len(), MAX_TRACED_ACCESS_ENTRIES - rows.len());
    }
}
