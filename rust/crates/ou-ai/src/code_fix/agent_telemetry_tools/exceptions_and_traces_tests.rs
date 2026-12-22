use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::{
    run_find_production_exceptions, run_query_traces, tool_error_for_service, TelemetryToolStores,
};
use crate::toolbox::ClickHouseQueryClient;
use ou_code_host::task_type::CodeFixTaskType;

#[derive(Debug)]
struct StubTraceCh(Vec<Value>);

#[async_trait]
impl ClickHouseQueryClient for StubTraceCh {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(self.0.clone())
    }
}

#[tokio::test]
async fn query_traces_validation_and_find_production_exceptions_pg_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service_pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch: Arc<dyn ClickHouseQueryClient> = Arc::new(StubTraceCh(vec![json!({
        "grp": "POST /pay",
        "cnt": 120,
        "errCnt": 5,
        "avgMs": 45.2,
        "p95Ms": 180.5
    })]));
    let stores = TelemetryToolStores {
        pool: Some(pool.clone()),
        db: Some(service_pg),
        clickhouse: Some(ch),
    };

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Agent Tel Exc', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("ate-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'payments', 'payments')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "stackTrace", "fingerprint", "occuranceCount",
               "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease"
           ) VALUES ($1, $2, $2, 1, $3, $4, 'NullPointerException', 'card missing',
                     '    at chargeCard (src/pay.ts:42:5)', 'fp-exc-1', 15, $2, $2, '1.0.0', '1.1.0')"#,
    )
    .bind(exc_id)
    .bind(now)
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    let scoped = ScopedService {
        id: svc_id,
        name: "payments".to_string(),
        method: "name-match",
        evidence: "matched".to_string(),
        path_in_repository: None,
    };

    // tool_error_for_service formatting
    let tool_err = tool_error_for_service("query_traces", &scoped, "Invalid metric: foo");
    assert!(tool_err.text.contains("Tool error: Invalid metric: foo"));
    assert_eq!(tool_err.row_count, 0);

    // run_query_traces invalid metric, invalid groupBy, and valid query
    let mut bad_m = Map::new();
    bad_m.insert("metric".to_string(), json!("unknownMetric"));
    let out_m = run_query_traces(&stores, project_id, &scoped, &bad_m).await?;
    assert!(out_m.text.contains("Invalid metric: unknownMetric"));

    let mut bad_g = Map::new();
    bad_g.insert("groupBy".to_string(), json!("badGroup"));
    let out_g = run_query_traces(&stores, project_id, &scoped, &bad_g).await?;
    assert!(out_g.text.contains("Invalid groupBy: badGroup"));

    let mut bad_time = Map::new();
    bad_time.insert("startTime".to_string(), json!("not-a-timestamp"));
    let out_time = run_query_traces(&stores, project_id, &scoped, &bad_time).await?;
    assert!(out_time.text.contains("Tool error:"));

    for metric in [
        "count",
        "errorCount",
        "avgDuration",
        "minDuration",
        "maxDuration",
        "p50Duration",
        "p90Duration",
        "p95Duration",
        "p99Duration",
    ] {
        let mut ok_args = Map::new();
        ok_args.insert("metric".to_string(), json!(metric));
        ok_args.insert("groupBy".to_string(), json!("name"));
        ok_args.insert("nameSearchText".to_string(), json!("pay"));
        ok_args.insert("hasException".to_string(), json!(true));
        ok_args.insert("rootOnly".to_string(), json!(true));
        let out_ok = run_query_traces(&stores, project_id, &scoped, &ok_args).await?;
        assert!(out_ok.text.contains("POST /pay"), "metric={metric}");
    }

    // Seed a TelemetrySourceMap row so run_find_production_exceptions exercises paths + mapped_services!
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
               "serviceVersion", "bundlePath", "content", "sizeInBytes")
           VALUES ($1, 1, $2, $3, '1.1.0', 'dist/pay.js', '{}', 2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // run_find_production_exceptions: empty terms + function-only term + paths + source-map enrichment
    let scope = CodeAgentScope {
        project_id,
        ai_run_id: Uuid::new_v4(),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: Uuid::new_v4(),
        repository_full_name: "acme/payments".to_string(),
        services: vec![scoped.clone()],
        read_audience: None,
    };
    let res_empty = run_find_production_exceptions(
        &stores,
        &scope,
        std::slice::from_ref(&scoped),
        &[],
        None,
        7,
        10,
    )
    .await?;
    assert!(res_empty.text.contains("NullPointerException"));

    let res_fn = run_find_production_exceptions(
        &stores,
        &scope,
        std::slice::from_ref(&scoped),
        &[],
        Some("chargeCard"),
        7,
        10,
    )
    .await?;
    assert!(res_fn.text.contains("NullPointerException"));

    let paths = vec!["src/pay.ts".to_string(), "src/pay.ts".to_string()];
    let res_paths = run_find_production_exceptions(
        &stores,
        &scope,
        std::slice::from_ref(&scoped),
        &paths,
        None,
        7,
        10,
    )
    .await?;
    assert!(res_paths.text.contains("NullPointerException"));
    Ok(())
}
