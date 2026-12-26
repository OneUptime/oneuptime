use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::Value;
use uuid::Uuid;

use super::super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::{run_find_production_exceptions, TelemetryToolStores};
use crate::toolbox::ClickHouseQueryClient;
use ou_code_host::task_type::CodeFixTaskType;

/// A store that no occurrence was written to.
#[derive(Debug)]
struct NoOccurrences;

#[async_trait]
impl ClickHouseQueryClient for NoOccurrences {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn find_production_exceptions_pg_paths() -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service_pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let stores = TelemetryToolStores {
        pool: Some(pool.clone()),
        db: Some(service_pg),
        clickhouse: Some(Arc::new(NoOccurrences)),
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
