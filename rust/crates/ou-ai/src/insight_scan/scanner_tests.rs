use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubScanLlm;

#[async_trait]
impl ProjectLlm for StubScanLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("stub".to_string()))
    }
}

#[tokio::test]
async fn insight_scanner_covers_route_single_insight_cursor_and_project_scan_with_llm_and_code(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let products = ServerProducts::new(Arc::clone(&db), "", false);
    let cache = Arc::new(LocalCacheBackend::new(128));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let code = Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-scan")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));

    let scanner = InsightScanner::new(pool.clone(), None, products, Some(cache))
        .with_project_llm(Arc::new(StubScanLlm))
        .with_code_fixes(code);
    assert!(format!("{scanner:?}").contains("InsightScanner"));

    let project_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "enableAi", "enableAiInsights"
           ) VALUES ($1, 1, 'ScannerProj', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("sc-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed 3 Detected insights: DeployRegression, TraceLatencyRegression, and duplicate-suppressed episode
    let i_deploy = Uuid::new_v4();
    let i_latency = Uuid::new_v4();
    let i_suppressed = Uuid::new_v4();
    for (id, kind, fp, ev) in [
        (
            i_deploy,
            DEPLOY_REGRESSION,
            "fp-dep",
            json!({"episodeKey": "ep-1"}),
        ),
        (
            i_latency,
            "TraceLatencyRegression",
            "fp-lat",
            json!({"episodeKey": "ep-2"}),
        ),
        (
            i_suppressed,
            "TraceLatencyRegression",
            "fp-sup",
            json!({"episodeKey": "ep-2", "correlation": {"suppressDuplicateFix": true}}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "insightType", "fingerprint", "severity", "status", "title",
                   "detailMarkdown", "evidence", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'High', 'Detected', 'T', 'D', $6, $2, $2)"#,
        )
        .bind(id)
        .bind(now)
        .bind(project_id)
        .bind(kind)
        .bind(fp)
        .bind(ev)
        .execute(&pool)
        .await?;
    }

    let mut dispatched = HashSet::new();
    let mut summary = ProjectScanSummary::default();

    // Missing insight id -> returns cleanly
    scanner
        .route_single_insight(
            project_id,
            Uuid::new_v4(),
            (true, true),
            now,
            &mut dispatched,
            &mut summary,
        )
        .await;

    // Route all 3 seeded insights
    for id in [i_deploy, i_latency, i_suppressed] {
        scanner
            .route_single_insight(
                project_id,
                id,
                (true, true),
                now,
                &mut dispatched,
                &mut summary,
            )
            .await;
    }

    // Full scan_all_projects exercises scan_project_in_run with project_llm + code + cursor save
    let scan_summary = scanner.scan_all_projects(&|| false).await;
    assert!(scan_summary.projects_scanned >= 1);

    // Immediate deadline stop
    let stopped = scanner.scan_all_projects(&|| true).await;
    assert_eq!(stopped.projects_scanned, 0);

    // Extra route_new_insight branches: DeployRegression & TraceLatencyRegression & suppressed duplicate fix & dropped table error
    let dep_ins = Uuid::new_v4();
    let lat_ins = Uuid::new_v4();
    let sup_ins = Uuid::new_v4();
    for (iid, itype, fp, ev) in [
        (dep_ins, DEPLOY_REGRESSION, "fp-route-dep", json!({})),
        (
            lat_ins,
            TRACE_LATENCY_REGRESSION,
            "fp-route-lat",
            json!({"correlation": {"episodeKey": "ep-1"}}),
        ),
        (
            sup_ins,
            TRACE_LATENCY_REGRESSION,
            "fp-route-sup",
            json!({"correlation": {"episodeKey": "ep-1", "suppressDuplicateFixDispatch": true}}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "insightType", "status", "severity", "fingerprint", "title",
                   "detailMarkdown", "evidence", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, $2, $2, 1, $3, $4, 'Detected', 'High', $5, 'T', 'D', $6, $2, $2)"#,
        )
        .bind(iid)
        .bind(now)
        .bind(project_id)
        .bind(itype)
        .bind(fp)
        .bind(ev)
        .execute(&pool)
        .await?;
    }
    let mut ep_set = HashSet::new();
    let mut route_sum = ProjectScanSummary::default();
    for iid in [dep_ins, lat_ins, sup_ins, Uuid::new_v4()] {
        scanner
            .route_single_insight(
                project_id,
                iid,
                (true, true),
                now,
                &mut ep_set,
                &mut route_sum,
            )
            .await;
    }
    assert!(route_sum.routed >= 2);

    // Dropped AIInsight exercises route_single_insight DB error branch cleanly
    sqlx::query(r#"DROP TABLE "AIInsight" CASCADE"#)
        .execute(&pool)
        .await?;
    scanner
        .route_single_insight(
            project_id,
            Uuid::new_v4(),
            (true, true),
            now,
            &mut ep_set,
            &mut route_sum,
        )
        .await;

    Ok(())
}
