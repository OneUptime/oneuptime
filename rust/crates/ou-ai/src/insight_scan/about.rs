//! What an insight is about, as its row keeps it (#18911): the resource, its kind, and the data
//! store a table is in.
//!
//! Whoever may read that reads the insight, by the owners and the labels that hold for it
//! ([`ou_db_pg::owned_scope::SaysKind`]). A finding names the resource by its id alone, so its
//! kind is read here, where the resource is kept. What nobody can tell, such as a resource that
//! is gone, is left empty: that insight is for those who read the whole project.
//!
//! A detector reads the resource's name here too ([`places`]), so that an insight says it the way
//! the lists and pages of that resource do.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use ou_db_pg::find_table;
use ou_db_pg::owned_scope::{owned_through, ABOUT_THE_PROJECT};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

/// A table, which is read by the labels of the data store it is in.
const TABLE: &str = "DataAsset";

/// The kind of a service.
pub(crate) const SERVICE: &str = "Service";

/// What an insight is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// The resource, or the project itself by its own id.
    pub resource_id: Uuid,
    /// Its kind, by the table it is kept in.
    pub kind: String,
    /// The data store it is in, for a table.
    pub data_store_id: Option<Uuid>,
}

impl About {
    /// What an owner or a label can set it apart by: itself, and the data store it is in.
    pub fn ids(&self) -> Vec<String> {
        let ids = std::iter::once(self.resource_id).chain(self.data_store_id);
        ids.map(|id| id.to_string()).collect()
    }
}

/// What telemetry came from: a service, a host, a cluster or another resource, with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The resource.
    pub id: Uuid,
    /// Its kind, by the table it is kept in.
    pub kind: String,
    /// What its lists and pages call it.
    pub name: String,
    /// Since when OneUptime knows it: most resources are made by their first telemetry.
    pub known_since: DateTime<Utc>,
}

impl Place {
    /// The service it is, if it is one: a cluster that is called like a service is none.
    pub fn service_id(&self) -> Option<Uuid> {
        (self.kind == SERVICE).then_some(self.id)
    }

    /// Its kind as a person reads it, such as `Proxmox Cluster`.
    pub fn kind_in_words(&self) -> &str {
        kind_in_words(&self.kind)
    }
}

/// A kind of resource as a person reads it, such as `Proxmox Cluster`. Of a cloud's resources
/// it is the environments that send telemetry.
pub(crate) fn kind_in_words(kind: &str) -> &str {
    if kind == "CloudResource" {
        return "Cloud Environment";
    }
    find_table(kind).map_or(kind, |table| table.singular_name)
}

/// The resources of `project_id` with the ids `named`, each with its name. One without a name is
/// left out, and so are all when they cannot be read: a finding is filed without it.
pub async fn places(pool: &PgPool, project_id: Uuid, named: &[Uuid]) -> HashMap<Uuid, Place> {
    if named.is_empty() {
        return HashMap::new();
    }
    let rows = match read_rows(pool, project_id, named).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%project_id, "AI Insights: could not read the names of what findings are about: {error}");
            return HashMap::new();
        }
    };
    rows.iter()
        .filter_map(|row| {
            let place = Place {
                id: row.try_get("resource").ok()?,
                kind: row.try_get("kind").ok()?,
                name: row.try_get::<Option<String>, _>("name").ok()??,
                known_since: row.try_get("since").ok()?,
            };
            (!place.name.is_empty()).then_some((place.id, place))
        })
        .collect()
}

/// What each of `named` is in `project_id`, by the id it is named by: a resource, a data check for
/// its table, or the project itself. What nobody can tell is left out.
///
/// # Errors
///
/// When it cannot be read.
pub async fn read(
    pool: &PgPool,
    project_id: Uuid,
    named: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, About>, sqlx::Error> {
    let mut found = HashMap::new();
    let mut named: BTreeSet<Uuid> = named.into_iter().collect();
    if named.remove(&project_id) {
        let project = About {
            resource_id: project_id,
            kind: ABOUT_THE_PROJECT.to_string(),
            data_store_id: None,
        };
        found.insert(project_id, project);
    }
    if named.is_empty() {
        return Ok(found);
    }
    let named: Vec<Uuid> = named.into_iter().collect();
    for row in read_rows(pool, project_id, &named).await? {
        let about = About {
            resource_id: row.try_get("resource")?,
            kind: row.try_get("kind")?,
            data_store_id: row.try_get("store")?,
        };
        found.insert(row.try_get("named")?, about);
    }
    Ok(found)
}

/// What is known of `named` in `project_id`, a row for each that is found.
async fn read_rows(
    pool: &PgPool,
    project_id: Uuid,
    named: &[Uuid],
) -> Result<Vec<PgRow>, sqlx::Error> {
    sqlx::query(AssertSqlSafe(resources_sql()))
        .bind(project_id)
        .bind(named)
        .fetch_all(pool)
        .await
}

/// The column with what a resource of `kind` is called.
fn name_column(kind: &str) -> &'static str {
    match kind {
        "DataPipeline" => "jobName",
        _ => "name",
    }
}

/// Every place where what an insight may be about is kept, read by its id. A resource that is
/// deleted has left its kind where an owner or a label had set it apart, and no name; of a table
/// that is deleted, nobody knows the data store.
fn resources_sql() -> String {
    let kinds = owned_through("AIInsight")
        .into_iter()
        .flat_map(|insights| insights.kinds());
    let mut reads: Vec<String> = kinds
        .filter(|kind| ![ABOUT_THE_PROJECT, TABLE].contains(kind))
        .map(|kind| {
            let name = name_column(kind);
            format!(
                r#"SELECT r."_id" AS "named", '{kind}' AS "kind", r."_id" AS "resource", NULL::uuid AS "store",
                          CASE WHEN r."deletedAt" IS NULL THEN r."{name}"::text END AS "name",
                          r."createdAt" AS "since"
                     FROM "{kind}" r WHERE r."projectId" = $1 AND r."_id" = ANY($2)"#
            )
        })
        .collect();
    reads.push(format!(
        r#"SELECT t."_id", '{TABLE}', t."_id", t."dataStoreId", t."name"::text, t."createdAt"
             FROM "{TABLE}" t WHERE t."projectId" = $1 AND t."_id" = ANY($2)"#
    ));
    reads.push(format!(
        r#"SELECT c."_id", '{TABLE}', t."_id", t."dataStoreId", t."name"::text, t."createdAt"
             FROM "DataCheck" c JOIN "{TABLE}" t ON t."_id" = c."dataAssetId"
            WHERE c."projectId" = $1 AND c."_id" = ANY($2)"#
    ));
    reads.push(format!(
        r#"SELECT d."resource_id", d."kind", d."resource_id", NULL::uuid, NULL::text, NULL::timestamptz
             FROM "ou_deleted_resources" d
            WHERE d."project_id" = $1 AND d."resource_id" = ANY($2) AND d."kind" <> '{TABLE}'"#
    ));
    reads.join(" UNION ALL ")
}

#[cfg(test)]
mod tests {
    use ou_db_pg::find_column;

    use super::*;

    #[test]
    fn every_kind_the_rule_knows_is_looked_up_once() {
        let sql = resources_sql();
        let insights = owned_through("AIInsight");
        let kinds: Vec<&str> = insights.into_iter().flat_map(|it| it.kinds()).collect();
        assert!(kinds.len() > 20, "{kinds:?}");
        for kind in kinds.iter().filter(|kind| **kind != ABOUT_THE_PROJECT) {
            let from = format!(r#"FROM "{kind}" "#);
            assert_eq!(sql.matches(&from).count(), 1, "{kind}");
        }
        assert!(!sql.contains(r#"FROM "Project""#));
        // A data check stands for its table, and a deleted resource for itself.
        assert_eq!(sql.matches("UNION ALL").count(), kinds.len());
    }

    #[test]
    fn every_kind_the_rule_knows_is_read_with_its_name() {
        let insights = owned_through("AIInsight");
        let kinds = insights.into_iter().flat_map(|it| it.kinds());
        for kind in kinds.filter(|kind| *kind != ABOUT_THE_PROJECT) {
            let column = find_table(kind).and_then(|table| find_column(table, name_column(kind)));
            assert!(column.is_some(), "{kind}");
        }
    }

    #[test]
    fn a_cluster_that_is_called_like_a_service_is_none() {
        let place = |kind: &str| Place {
            id: Uuid::from_u128(1),
            kind: kind.to_string(),
            name: "checkout".to_string(),
            known_since: DateTime::UNIX_EPOCH,
        };
        let (service, cluster) = (place("Service"), place("ProxmoxCluster"));
        assert_eq!(service.service_id(), Some(Uuid::from_u128(1)));
        assert_eq!(service.kind_in_words(), "Service");
        assert_eq!(cluster.service_id(), None);
        assert_eq!(cluster.kind_in_words(), "Proxmox Cluster");
        assert_eq!(place("CloudResource").kind_in_words(), "Cloud Environment");
    }

    #[test]
    fn a_table_is_set_apart_by_itself_and_by_its_data_store() {
        let (table, store) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut about = About {
            resource_id: table,
            kind: TABLE.to_string(),
            data_store_id: Some(store),
        };
        assert_eq!(about.ids(), [table.to_string(), store.to_string()]);
        about.data_store_id = None;
        assert_eq!(about.ids(), [table.to_string()]);
    }
}
