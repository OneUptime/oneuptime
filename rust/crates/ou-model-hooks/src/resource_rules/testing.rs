//! What the tests of the paths that create resources seed and read to see that a new resource
//! took its project's rules (the `testing` feature): rules written with SQL of their own, as a
//! project's saved rules are found, and the labels and owners a resource has.

use super::ruled_resource;
use ou_db_pg::{find_column, find_relation, find_table, join_table_columns};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::fmt;
use uuid::Uuid;

/// Why seeding or reading failed.
#[derive(Debug)]
pub struct SeedError(String);

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SeedError {}

impl From<sqlx::Error> for SeedError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

/// What [`rules_for_every_new`] seeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeededRules {
    /// The label the label rule adds; none for a kind without label rules.
    pub label: Option<String>,
    /// The member of the project the owner rule adds, told.
    pub owner: String,
}

/// Writes `value` into `table` with SQL of its own - its id, its version and `project` filled
/// when the table keeps them - and answers its id (empty for a join table).
pub async fn seed(
    pool: &PgPool,
    project: &str,
    table: &str,
    value: Value,
) -> Result<String, SeedError> {
    // A join table is no model's.
    let descriptor = find_table(table);
    let has = |column: &str| {
        descriptor.is_some_and(|descriptor| find_column(descriptor, column).is_some())
    };
    let mut row = value.as_object().cloned().unwrap_or_default();
    let mut id = String::new();
    if has("_id") {
        id = row
            .entry("_id")
            .or_insert_with(|| json!(Uuid::new_v4().to_string()))
            .as_str()
            .unwrap_or_default()
            .to_string();
        row.entry("version").or_insert(json!(1));
    }
    if has("projectId") {
        row.entry("projectId").or_insert(json!(project));
    }
    if has("slug") && !row.contains_key("slug") {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("row");
        let slug = format!(
            "{}-{}",
            name.to_lowercase().replace(' ', "-"),
            Uuid::new_v4().simple()
        );
        row.insert("slug".to_string(), json!(slug));
    }
    let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM json_populate_record(NULL::"{table}", $1::json)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(pool)
        .await?;
    Ok(id)
}

/// The join table of the list `list` of `table`, and the columns that name each side.
fn join_of(table: &str, list: &str) -> Result<(String, String, String), SeedError> {
    let descriptor = find_table(table).ok_or_else(|| SeedError(format!("no table {table}")))?;
    let relation =
        find_relation(descriptor, list).ok_or_else(|| SeedError(format!("no {table}.{list}")))?;
    let join = relation
        .join_table
        .ok_or_else(|| SeedError(format!("{table}.{list} is kept in no table")))?;
    let (own, other) = join_table_columns(descriptor, relation);
    Ok((join.to_string(), own.to_string(), other.to_string()))
}

/// Names `item` in the list `list` of the `table` row `id`.
pub async fn link(
    pool: &PgPool,
    (table, id): (&str, &str),
    list: &str,
    item: &str,
) -> Result<(), SeedError> {
    let (join, own, other) = join_of(table, list)?;
    let sql = format!(r#"INSERT INTO "{join}" ("{own}", "{other}") VALUES ($1::uuid, $2::uuid)"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(item)
        .execute(pool)
        .await?;
    Ok(())
}

/// Seeds, in `project`, a person who is a member of it (in a team of their own), a label, and a
/// label rule and an owner rule of the kind kept in `table` that every new one matches: the
/// first adds the label, the second the person, told.
pub async fn rules_for_every_new(
    pool: &PgPool,
    project: &str,
    table: &str,
) -> Result<SeededRules, SeedError> {
    let kind = ruled_resource(table).ok_or_else(|| SeedError(format!("{table} is not ruled")))?;
    let tag = Uuid::new_v4().simple().to_string();
    let owner = seed(
        pool,
        project,
        "User",
        json!({ "name": "Ada Lovelace", "email": format!("ada-{tag}@example.com") }),
    )
    .await?;
    let team = seed(
        pool,
        project,
        "Team",
        json!({ "name": format!("Team {tag}") }),
    )
    .await?;
    let member = json!({ "teamId": team, "userId": owner, "hasAcceptedInvitation": true });
    seed(pool, project, "TeamMember", member).await?;
    let mut label = None;
    if kind.has_label_rules {
        let added = seed(
            pool,
            project,
            "Label",
            json!({ "name": format!("{table} {tag}"), "color": "#000000" }),
        )
        .await?;
        let rules = format!("{table}LabelRule");
        let rule = seed(pool, project, &rules, json!({ "name": "Every new one" })).await?;
        link(pool, (&rules, &rule), "labelsToAdd", &added).await?;
        label = Some(added);
    }
    let rules = format!("{table}OwnerRule");
    let rule = seed(pool, project, &rules, json!({ "name": "Every new one" })).await?;
    link(pool, (&rules, &rule), "ownerUsers", &owner).await?;
    Ok(SeededRules { label, owner })
}

/// What the rules gave the `table` row `id`: its labels, and the people who own it, each with
/// whether they are told already (`isOwnerNotified`).
pub async fn ruled(
    pool: &PgPool,
    table: &str,
    id: &str,
) -> Result<(Vec<String>, Vec<(String, bool)>), SeedError> {
    let kind = ruled_resource(table).ok_or_else(|| SeedError(format!("{table} is not ruled")))?;
    let mut labels = Vec::new();
    if kind.has_label_rules {
        let (join, own, other) = join_of(table, "labels")?;
        let sql = format!(
            r#"SELECT "{other}"::text FROM "{join}" WHERE "{own}" = $1::uuid ORDER BY "{other}""#
        );
        labels = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(pool)
            .await?;
    }
    let sql = format!(
        r#"SELECT "userId"::text, "isOwnerNotified" FROM "{table}OwnerUser"
           WHERE "{}" = $1::uuid AND "deletedAt" IS NULL ORDER BY "userId""#,
        kind.record_column
    );
    let owners = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?;
    Ok((labels, owners))
}

/// What [`ruled`] reads of a resource that took the `seeded` rules.
pub fn took(seeded: &SeededRules) -> (Vec<String>, Vec<(String, bool)>) {
    (
        seeded.label.iter().cloned().collect(),
        vec![(seeded.owner.clone(), false)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{register_model_hooks, ModelHookDeps};
    use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    #[tokio::test]
    async fn seed_link_rules_for_every_new_ruled_and_took_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let err = SeedError("boom".to_string());
        assert_eq!(err.to_string(), "boom");
        assert!(join_of("NoSuchTable", "labels").is_err());
        assert!(join_of("Service", "noSuchRelation").is_err());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4().to_string();
        let _ = seed(
            &pool,
            &project,
            "Project",
            json!({ "_id": project, "name": "TestingHelperCo" }),
        )
        .await?;

        let seeded = rules_for_every_new(&pool, &project, "Service").await?;
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let svc_tbl = find_table("Service").ok_or("Service")?;
        let created = service
            .create(
                svc_tbl,
                json!({ "projectId": project, "name": "Helper API" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                &InteractionProps::root(),
                vec![],
            )
            .await?;
        let svc_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("svc id")?;
        let got = ruled(&pool, "Service", svc_id).await?;
        assert_eq!(got, took(&seeded));
        Ok(())
    }
}
