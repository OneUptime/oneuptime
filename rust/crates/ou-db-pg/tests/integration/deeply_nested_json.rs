//! A row whose JSON nests deeper than serde_json reads is read as any other, and so is the rest
//! of its list (#16911), over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`). Node stored JSON
//! of any depth: what a workflow's step returned, a body a monitor was sent.

use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const WORKFLOW: &str = "22222222-2222-4222-8222-222222222222";
const DEEP_RUN: &str = "33333333-3333-4333-8333-333333333333";

fn runs() -> Result<&'static PgTableDescriptor, &'static str> {
    find_pg_table("WorkflowLog").ok_or("no table WorkflowLog")
}

#[tokio::test]
async fn a_row_nested_deeper_than_serde_json_reads_is_listed_with_the_others() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let step_trace = (0..204).fold(json!("the end"), |inner, _| json!({ "a": inner }));
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Workflow\" (_id, version, \"projectId\", name, slug) VALUES ('{WORKFLOW}', 1, '{PROJECT}', 'Deploy', 'deploy')"),
        format!("INSERT INTO \"WorkflowLog\" (_id, version, \"projectId\", \"workflowId\", logs, \"workflowStatus\", \"stepTrace\") VALUES ('{DEEP_RUN}', 1, '{PROJECT}', '{WORKFLOW}', 'deep', 'Success', '{step_trace}')"),
        format!("INSERT INTO \"WorkflowLog\" (version, \"projectId\", \"workflowId\", logs, \"workflowStatus\", \"stepTrace\") SELECT 1, '{PROJECT}', '{WORKFLOW}', 'run ' || n, 'Success', '[]' FROM generate_series(1, 10) AS n"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let root = InteractionProps::root();
    let select: Map<String, Value> = [("logs", json!(true)), ("stepTrace", json!(true))]
        .map(|(column, wanted)| (column.to_string(), wanted))
        .into_iter()
        .collect();

    let mut query = PgRow::new();
    query.insert("workflowId".to_string(), json!(WORKFLOW));
    let listed = service
        .find_by(runs()?, query, Some(&select), None, 0, 100, &root, false)
        .await?;
    assert_eq!(listed.rows.len(), 11);
    let deep = listed.rows.iter().find(|run| run["logs"] == json!("deep"));
    assert_eq!(deep.ok_or("the deep run")?["stepTrace"], step_trace);

    let one = service
        .find_one_by_id(runs()?, Uuid::parse_str(DEEP_RUN)?, Some(&select), &root)
        .await?
        .ok_or("the deep run by its id")?;
    assert_eq!(one["stepTrace"], step_trace);
    Ok(())
}
