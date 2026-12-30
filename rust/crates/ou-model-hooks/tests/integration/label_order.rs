//! Labels are read in the order people read names in, over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b1111111-1111-4111-8111-111111111111";

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn labels_are_listed_in_natural_order() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    let labels = find_pg_table("Label").ok_or("no Label")?;
    for name in ["zeta", "env 10", "beta", "env 2", "Env 1", "Älpha"] {
        let label = row(json!({ "projectId": PROJECT, "name": name, "color": "#ff0000" }));
        service.create(labels, label, &root, vec![]).await?;
    }

    let ascending = ["Älpha", "beta", "Env 1", "env 2", "env 10", "zeta"];
    let descending: Vec<&str> = ascending.iter().rev().copied().collect();
    let select = row(json!({ "name": true }));
    for (sort, expected) in [
        (None, ascending.to_vec()),
        (Some(json!({})), ascending.to_vec()),
        (Some(json!({ "name": "ASC" })), ascending.to_vec()),
        (Some(json!({ "name": "DESC" })), descending),
        // Another order stays what it is.
        (
            Some(json!({ "createdAt": "ASC" })),
            vec!["zeta", "env 10", "beta", "env 2", "Env 1", "Älpha"],
        ),
    ] {
        let sort = sort.map(row);
        let query = row(json!({ "projectId": PROJECT }));
        let read = service
            .find_by(
                labels,
                query,
                Some(&select),
                sort.as_ref(),
                0,
                10,
                &root,
                false,
            )
            .await?;
        let names: Vec<&str> = read
            .rows
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect();
        assert_eq!(names, expected, "{sort:?}");
        // A page is a part of the same list.
        let query = row(json!({ "projectId": PROJECT }));
        let page = service
            .find_by(
                labels,
                query,
                Some(&select),
                sort.as_ref(),
                2,
                2,
                &root,
                false,
            )
            .await?;
        let names: Vec<&str> = page
            .rows
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect();
        assert_eq!(names, expected[2..4], "{sort:?}");
    }
    Ok(())
}
