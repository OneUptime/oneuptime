//! The stores that Data Security finds sensitive, on Entity Criticality: the project's list of
//! how much a user, a host, an address or a data store matters, by which what is found about it
//! counts for more or for less. A store of Confidential data is listed as High and one of
//! Restricted data as Extreme, each for as long as it is.
//!
//! An entry that a person, an API key or a workflow made or changed is theirs: it stays as it
//! is, and Data Security keeps none of its own for the same store.

use super::ai::input::effective_sensitivity_of;
use super::kinds::{data_store_entity_value, is_declared_kind};
use super::risk::Sensitivity;
use super::store::MAX_STORES_PER_EVALUATION;
use crate::security_data_hooks::common::{id_of, object, table, text_of, truthy_text_of};
use crate::security_data_hooks::security_entity_criticality::{
    queue_risk_recompute, VALUE_MAX_LENGTH,
};
use crate::security_protected_entities::normalize_value;
use crate::security_signals::entities::ENTITY_DATA_STORE;
use ou_db_pg::{DbError, DeleteBy, InteractionProps, PgRow, RecordActorType};
use ou_model_hooks::js;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::json;
use sqlx::{PgPool, Row as _};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// Which entries are as Data Security left them: OneUptime made them, and nobody changed them.
pub(super) const AS_DATA_SECURITY_LEFT_IT: &str = r#"("entityType" = 'Data Store' AND "createdByActorType" = 'System' AND "createdByUserId" IS NULL AND "lastModifiedByActorType" IS NULL)"#;

/// Whether an entry that was read with these columns is as Data Security left it
/// ([`AS_DATA_SECURITY_LEFT_IT`]): its type, who made it and who changed it last.
pub(crate) fn is_as_data_security_left_it(entry: &PgRow) -> bool {
    text_of(entry, "entityType") == Some(ENTITY_DATA_STORE)
        && text_of(entry, "createdByActorType") == Some(RecordActorType::System.as_str())
        && id_of(entry, "createdByUserId").is_none()
        && truthy_text_of(entry, "lastModifiedByActorType").is_none()
}

/// The stores that may be sensitive, as an evaluation reads its stores: those that count are
/// chosen by [`effective_sensitivity_of`].
const SENSITIVE_STORES: &str = r#"SELECT "storeKey", "kind", "sensitivity", "sensitivityOverride" FROM "DataStore"
    WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
      AND ("sensitivity" = ANY($2) OR "sensitivityOverride" = ANY($2))
    ORDER BY "createdAt" DESC, "_id" LIMIT $3"#;

/// How long after the first change the scores are worked out again, so that one time is enough
/// for all of them.
const RECOMPUTE_AFTER: Duration = Duration::from_secs(60);

/// The sensitivities whose stores are listed.
const SENSITIVE: [Sensitivity; 2] = [Sensitivity::Confidential, Sensitivity::Restricted];

/// How much a store of `sensitivity` matters; nothing for one that is not listed.
fn criticality_of(sensitivity: Sensitivity) -> Option<&'static str> {
    match sensitivity {
        Sensitivity::Restricted => Some("Extreme"),
        Sensitivity::Confidential => Some("High"),
        Sensitivity::Internal | Sensitivity::Public => None,
    }
}

/// A store as it is to be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listing {
    /// What its cases name it.
    value: String,
    criticality: &'static str,
    description: String,
}

/// An entry that names a data store.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: Uuid,
    version: i32,
    value: String,
    criticality: String,
    description: Option<String>,
    is_as_data_security_left_it: bool,
}

/// What makes the list right.
#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    gone: Vec<Entry>,
    changed: Vec<(Entry, Listing)>,
    added: Vec<Listing>,
}

impl Changes {
    /// What `entries` need for `stores` to be listed, by what the list tells them apart by.
    fn between(entries: Vec<Entry>, mut stores: BTreeMap<String, Listing>) -> Self {
        let mut changes = Self::default();
        let (own, others): (Vec<Entry>, Vec<Entry>) = entries
            .into_iter()
            .partition(|entry| entry.is_as_data_security_left_it);
        for entry in others {
            stores.remove(&entry.value.to_lowercase());
        }
        for entry in own {
            match stores.remove(&entry.value.to_lowercase()) {
                None => changes.gone.push(entry),
                Some(store) => {
                    if entry.criticality != store.criticality
                        || entry.description.as_deref() != Some(store.description.as_str())
                    {
                        changes.changed.push((entry, store));
                    }
                }
            }
        }
        changes.added = stores.into_values().collect();
        changes
    }

    fn is_empty(&self) -> bool {
        self.gone.is_empty() && self.changed.is_empty() && self.added.is_empty()
    }
}

/// How the stores with these keys are to be listed, by their value in lowercase, which is what
/// the list tells its entries apart by: of two stores that differ in nothing else, the more
/// sensitive one counts. A key with a `*` is left out, for it would be read as a pattern and name
/// other stores too; so is one that is too long for the list.
fn listings(stores: impl IntoIterator<Item = (String, Sensitivity)>) -> BTreeMap<String, Listing> {
    let mut most: BTreeMap<String, (String, Sensitivity)> = BTreeMap::new();
    for (key, sensitivity) in stores {
        let value = normalize_value(&data_store_entity_value(&key));
        if key.trim().is_empty() || value.contains('*') || js::length(&value) > VALUE_MAX_LENGTH {
            continue;
        }
        let (_, known) = most
            .entry(value.to_lowercase())
            .or_insert((value, sensitivity));
        *known = sensitivity.max(*known);
    }
    most.into_iter()
        .filter_map(|(name, (value, sensitivity))| {
            let listing = Listing {
                value,
                criticality: criticality_of(sensitivity)?,
                description: format!(
                    "Added by Data Security: the store's sensitivity is {}.",
                    sensitivity.as_str()
                ),
            };
            Some((name, listing))
        })
        .collect()
}

async fn read_sensitive_stores(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<(String, Sensitivity)>, sqlx::Error> {
    let rows = sqlx::query(SENSITIVE_STORES)
        .bind(project_id)
        .bind(SENSITIVE.map(Sensitivity::as_str).to_vec())
        .bind(MAX_STORES_PER_EVALUATION)
        .fetch_all(pool)
        .await?;
    let mut stores = Vec::with_capacity(rows.len());
    for row in rows {
        // What OneUptime declares is known by design, and never evaluated.
        if is_declared_kind(row.try_get("kind")?) {
            continue;
        }
        let held = effective_sensitivity_of(
            row.try_get("sensitivity")?,
            row.try_get("sensitivityOverride")?,
        );
        stores.push((
            row.try_get("storeKey")?,
            Sensitivity::parse(&held).unwrap_or_default(),
        ));
    }
    Ok(stores)
}

/// The entries for a data store, or for any kind of entity, that are named as one is.
async fn read_entries(pool: &PgPool, project_id: Uuid) -> Result<Vec<Entry>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id", "version", "value", "criticality", "description",
                  COALESCE({AS_DATA_SECURITY_LEFT_IT}, false) AS "isAsDataSecurityLeftIt"
           FROM "SecurityEntityCriticality"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "value" ILIKE $2
             AND COALESCE("entityType", '') IN ('', $3)
           ORDER BY "createdAt", "_id""#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(data_store_entity_value("%"))
        .bind(ENTITY_DATA_STORE)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| {
            Ok(Entry {
                id: row.try_get("_id")?,
                version: row.try_get("version")?,
                value: row.try_get("value")?,
                criticality: row.try_get("criticality")?,
                description: row.try_get("description")?,
                is_as_data_security_left_it: row.try_get("isAsDataSecurityLeftIt")?,
            })
        })
        .collect()
}

/// Writes `changes`, each on its own: one that fails is logged, and the next evaluation finds it
/// again. A row is written as it was read or not at all, so what a person changes meanwhile is
/// kept.
async fn write(deps: &ExecutorDeps, project_id: Uuid, changes: Changes) -> Result<(), DbError> {
    let list = table("SecurityEntityCriticality")?;
    let as_oneuptime = InteractionProps::root();
    let as_read =
        |entry: &Entry| object([("_id", json!(entry.id)), ("version", json!(entry.version))]);
    let log = |value: &str, error: DbError| {
        tracing::error!(
            "DataSecurity: could not write the entry of {value} on Entity Criticality of project {project_id}: {error}"
        );
    };
    for entry in changes.gone {
        let delete = DeleteBy::new(as_read(&entry), as_oneuptime.clone());
        if let Err(error) = deps.service.delete_by(list, delete).await {
            log(&entry.value, error);
        }
    }
    for (entry, store) in changes.changed {
        let data = object([
            ("criticality", json!(store.criticality)),
            ("description", json!(store.description)),
        ]);
        let updated = deps
            .service
            .update_one_by(list, as_read(&entry), data, &as_oneuptime)
            .await;
        if let Err(error) = updated {
            log(&entry.value, error);
        }
    }
    for store in changes.added {
        let data = object([
            ("projectId", json!(project_id)),
            ("value", json!(store.value)),
            ("entityType", json!(ENTITY_DATA_STORE)),
            ("criticality", json!(store.criticality)),
            ("description", json!(store.description)),
        ]);
        let created = deps
            .service
            .create(list, data, &as_oneuptime, Vec::new())
            .await;
        if let Err(error) = created {
            log(&store.value, error);
        }
    }
    Ok(())
}

async fn bring_up_to_date(deps: &ExecutorDeps, project_id: Uuid) -> Result<(), String> {
    let stores = read_sensitive_stores(&deps.pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let entries = read_entries(&deps.pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let changes = Changes::between(entries, listings(stores));
    if changes.is_empty() {
        return Ok(());
    }
    // Asked for first: what each write asks for adds nothing while this one waits.
    queue_risk_recompute(Some(&deps.pool), &project_id.to_string(), RECOMPUTE_AFTER).await;
    write(deps, project_id, changes)
        .await
        .map_err(|error| error.to_string())
}

/// Lists the project's sensitive stores as they are held to be now, and no others. An evaluation
/// never fails for it: the next one tries again.
pub(super) async fn list_sensitive_stores(deps: &ExecutorDeps, project_id: Uuid) {
    if let Err(error) = bring_up_to_date(deps, project_id).await {
        tracing::error!(
            "DataSecurity: could not list the sensitive stores of project {project_id} on Entity Criticality: {error}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(value: &str, criticality: &str, is_as_data_security_left_it: bool) -> Entry {
        let sensitivity = if criticality == "Extreme" {
            "Restricted"
        } else {
            "Confidential"
        };
        Entry {
            id: Uuid::from_u128(value.len() as u128),
            version: 1,
            value: value.to_string(),
            criticality: criticality.to_string(),
            description: Some(format!(
                "Added by Data Security: the store's sensitivity is {sensitivity}."
            )),
            is_as_data_security_left_it,
        }
    }

    fn stores(of: &[(&str, Sensitivity)]) -> BTreeMap<String, Listing> {
        listings(of.iter().map(|(key, held)| ((*key).to_string(), *held)))
    }

    #[test]
    fn a_store_is_listed_under_a_name_that_means_it_alone() {
        let long = "k".repeat(500);
        let listed = stores(&[
            ("cloud:aws:Invoices", Sensitivity::Confidential),
            ("cloud:aws:invoices", Sensitivity::Restricted),
            ("cloud:aws:logs", Sensitivity::Internal),
            ("cloud:aws:assets", Sensitivity::Public),
            ("manual:orders*", Sensitivity::Restricted),
            (" ", Sensitivity::Restricted),
            (long.as_str(), Sensitivity::Restricted),
        ]);
        let listed: Vec<(&str, &str)> = listed
            .values()
            .map(|store| (store.value.as_str(), store.criticality))
            .collect();
        assert_eq!(listed, [("data-store:cloud:aws:Invoices", "Extreme")]);
    }

    #[test]
    fn the_list_changes_by_what_is_different_alone() {
        let wanted = || {
            stores(&[
                ("a", Sensitivity::Confidential),
                ("bb", Sensitivity::Restricted),
                ("ccc", Sensitivity::Restricted),
                ("dddd", Sensitivity::Confidential),
            ])
        };
        let gone = entry("data-store:eeeee", "High", true);
        let twice = entry("data-store:a", "High", true);
        let changes = Changes::between(
            vec![
                // As it is to be; and once more, which is once too many.
                entry("data-store:a", "High", true),
                twice.clone(),
                // Its data is more sensitive than it was.
                entry("data-store:bb", "High", true),
                // A person's own, in their own letters.
                entry("Data-Store:CCC", "Low", false),
                gone.clone(),
            ],
            wanted(),
        );
        assert_eq!(changes.gone, [twice, gone]);
        let changed: Vec<(&str, &str)> = changes
            .changed
            .iter()
            .map(|(entry, store)| (entry.value.as_str(), store.criticality))
            .collect();
        assert_eq!(changed, [("data-store:bb", "Extreme")]);
        let added: Vec<&str> = changes.added.iter().map(|it| it.value.as_str()).collect();
        assert_eq!(added, ["data-store:dddd"]);
        assert!(Changes::between(
            vec![
                entry("data-store:a", "High", true),
                entry("data-store:bb", "Extreme", true),
                entry("data-store:ccc", "Extreme", true),
                entry("data-store:dddd", "High", true),
            ],
            wanted(),
        )
        .is_empty());
    }
}
