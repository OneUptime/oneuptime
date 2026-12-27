//! OneUptime 18 kept the rows people deleted, marked as deleted. OneUptime Cloud deletes them for
//! good after 30 days, through the hooks of every crate.

use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::executors::retention::{
    purge_soft_deleted_rows, DO_NOT_ALLOW_DELETE, PURGE_TIME_BUDGET, SERVICE_TABLES,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::support::{Services, TestResult, LIMIT};

/// Writes a row that was deleted 100 days ago to each of `tables`: of `project` where a table has
/// projects, and otherwise with no more than a value in each column that needs one.
async fn deleted_rows(pool: &PgPool, tables: &[&str], project: Uuid) -> TestResult {
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "table_name"::text, "column_name"::text, "data_type"::text
           FROM information_schema.columns
           WHERE "table_schema" = 'public' AND "table_name" = ANY($1)
             AND ("column_name" IN ('deletedAt', 'projectId')
                  OR ("is_nullable" = 'NO' AND "column_default" IS NULL))"#,
    )
    .bind(tables)
    .fetch_all(pool)
    .await?;
    let mut rows: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for (table, column, kind) in columns {
        let value = match (column.as_str(), kind.as_str()) {
            ("deletedAt", _) => "now() - interval '100 days'".to_string(),
            ("projectId", _) => format!("'{project}'"),
            (_, "uuid") => "gen_random_uuid()".to_string(),
            (_, "timestamp with time zone") => "now()".to_string(),
            (_, "boolean") => "false".to_string(),
            (_, "jsonb" | "ARRAY") => "'{}'".to_string(),
            _ => "'1'".to_string(),
        };
        let (columns, values) = rows.entry(table).or_default();
        columns.push(format!(r#""{column}""#));
        values.push(value);
    }
    // The records that these name are gone.
    let mut sql = "SET LOCAL session_replication_role = replica;".to_string();
    for (table, (columns, values)) in rows {
        let (columns, values) = (columns.join(", "), values.join(", "));
        sql.push_str(&format!(
            r#"INSERT INTO "{table}" ({columns}) VALUES ({values});"#
        ));
    }
    let mut transaction = pool.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Nothing holds back what is gone for everybody: the hooks of a delete let the row of every
/// table go, whatever else is gone with it.
#[tokio::test]
async fn what_was_deleted_long_ago_goes_from_every_table() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[("BILLING_ENABLED", "true")]);
    let datastores = Datastores::connect(&env, LIMIT).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let pool = &datastores.postgres;
    let project = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#)
        .bind(project)
        .execute(pool)
        .await?;
    let tables: Vec<&str> = SERVICE_TABLES
        .into_iter()
        .filter(|table| !DO_NOT_ALLOW_DELETE.contains(table))
        .collect();
    deleted_rows(pool, &tables, project).await?;

    let service = database.service();
    let deps = ExecutorDeps::new(pool.clone(), service.clone(), datastores.cache_backend())
        .with_billing_enabled(true);
    let report = CronRunReport::new();
    let limit = JobDeadline::none();
    purge_soft_deleted_rows(&deps, &limit, &report, PURGE_TIME_BUDGET).await?;

    let mut kept = Vec::new();
    for name in tables {
        let left = format!(r#"SELECT "_id" FROM "{name}" WHERE "deletedAt" IS NOT NULL"#);
        let left: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(left))
            .fetch_optional(pool)
            .await?;
        if let Some(id) = left {
            let table = find_table(name).ok_or(name)?;
            let query = Map::from_iter([("_id".to_string(), json!(id))]);
            let delete_by = DeleteBy::new(query, InteractionProps::root());
            kept.push((name, service.hard_delete_by(table, delete_by).await));
        }
    }
    assert!(kept.is_empty(), "{kept:#?}");
    assert!(report.into_failure().is_none());
    let projects: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "Project""#)
        .fetch_one(pool)
        .await?;
    assert_eq!(projects, 1);
    Ok(())
}
