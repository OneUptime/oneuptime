//! What an insight is about, as its row keeps it (#18911): the resource, its kind, and the data
//! store a table is in.
//!
//! Whoever may read that reads the insight, by the owners and the labels that hold for it
//! ([`ou_db_pg::owned_scope::SaysKind`]). A finding names the resource by its id alone, so its
//! kind is read here, where the resource is kept. What nobody can tell, such as a resource that
//! is gone, is left empty: that insight is for those who read the whole project.

use std::collections::{BTreeSet, HashMap};

use ou_db_pg::owned_scope::{owned_through, ABOUT_THE_PROJECT};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

/// A table, which is read by the labels of the data store it is in.
const TABLE: &str = "DataAsset";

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
    let rows = sqlx::query(AssertSqlSafe(resources_sql()))
        .bind(project_id)
        .bind(&named)
        .fetch_all(pool)
        .await?;
    for row in rows {
        let about = About {
            resource_id: row.try_get("resource")?,
            kind: row.try_get("kind")?,
            data_store_id: row.try_get("store")?,
        };
        found.insert(row.try_get("named")?, about);
    }
    Ok(found)
}

/// Every place where what an insight may be about is kept, read by its id. A resource that is
/// deleted has left its kind where an owner or a label had set it apart; of a table that is
/// deleted, nobody knows the data store.
fn resources_sql() -> String {
    let kinds = owned_through("AIInsight")
        .into_iter()
        .flat_map(|insights| insights.kinds());
    let mut reads: Vec<String> = kinds
        .filter(|kind| ![ABOUT_THE_PROJECT, TABLE].contains(kind))
        .map(|kind| {
            format!(
                r#"SELECT r."_id" AS "named", '{kind}' AS "kind", r."_id" AS "resource", NULL::uuid AS "store"
                     FROM "{kind}" r WHERE r."projectId" = $1 AND r."_id" = ANY($2)"#
            )
        })
        .collect();
    reads.push(format!(
        r#"SELECT t."_id", '{TABLE}', t."_id", t."dataStoreId"
             FROM "{TABLE}" t WHERE t."projectId" = $1 AND t."_id" = ANY($2)"#
    ));
    reads.push(format!(
        r#"SELECT c."_id", '{TABLE}', t."_id", t."dataStoreId"
             FROM "DataCheck" c JOIN "{TABLE}" t ON t."_id" = c."dataAssetId"
            WHERE c."projectId" = $1 AND c."_id" = ANY($2)"#
    ));
    reads.push(format!(
        r#"SELECT d."resource_id", d."kind", d."resource_id", NULL::uuid
             FROM "ou_deleted_resources" d
            WHERE d."project_id" = $1 AND d."resource_id" = ANY($2) AND d."kind" <> '{TABLE}'"#
    ));
    reads.join(" UNION ALL ")
}

#[cfg(test)]
mod tests {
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
