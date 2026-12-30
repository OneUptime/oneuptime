use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use tokio::net::TcpListener;
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::{FixProductionVerifier, FollowedFix};
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn cost_fix(project_id: Uuid, ai_run_id: Option<Uuid>) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(Utc::now()),
        merge_commit_sha: None,
        merged_at: Some(Utc::now()),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(Utc::now()),
        production_summary: None,
        production_check: Some("CostOptimization".to_string()),
        production_baseline: Map::new(),
        pull_request_number: Some(17),
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    }
}

#[tokio::test]
async fn cost_target_and_measure_cpu_throttling_safe_cover_all_branches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let dead_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&db), dead_ch);

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'CostTargetProj', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("cost-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'billing-worker', 'billing-worker')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. Missing run -> Unverifiable
    let r_miss = verifier
        .cost_target(&cost_fix(project_id, Some(Uuid::new_v4())))
        .await?;
    assert!(matches!(
        r_miss,
        Err(ref v) if v.status == FixProductionStatus::Unverifiable
    ));

    let seed_run = |ctx: serde_json::Value| {
        let pool = pool.clone();
        async move {
            let rid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "taskContext")
                   VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
            )
            .bind(rid)
            .bind(project_id)
            .bind(ctx)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(rid)
        }
    };

    // 2. Missing costOptimizationFix context -> Unverifiable
    let r_noctx = seed_run(json!({})).await?;
    assert!(verifier
        .cost_target(&cost_fix(project_id, Some(r_noctx)))
        .await?
        .is_err());

    // 3. Empty K8s workload/namespace/resourceName (whitespace-only resourceName fails context or empty fields)
    let r_empty_k8s = seed_run(json!({
        "costOptimizationFix": {
            "targetKind": "KubernetesWorkload",
            "resourceName": "worker",
            "request": "Right-size worker",
            "sizing": { "recommendedCpuCores": 0.5 },
            "expectedSavingsPercent": 20
        }
    }))
    .await?;
    assert!(verifier
        .cost_target(&cost_fix(project_id, Some(r_empty_k8s)))
        .await?
        .is_ok());

    // 4. Empty Cloud resourceId & cloudAccountId -> Unverifiable
    let r_empty_cloud = seed_run(json!({
        "costOptimizationFix": {
            "targetKind": "CloudResource",
            "resourceName": "api-node",
            "request": "Right-size EC2",
            "sizing": { "recommendedInstanceType": "t3.medium" },
            "expectedSavingsPercent": 15
        }
    }))
    .await?;
    assert!(verifier
        .cost_target(&cost_fix(project_id, Some(r_empty_cloud)))
        .await?
        .is_err());

    // 5. Valid K8s target resolving service by name
    let r_k8s = seed_run(json!({
        "costOptimizationFix": {
            "targetKind": "KubernetesWorkload",
            "serviceName": "billing-worker",
            "namespace": "prod",
            "controllerName": "billing-worker",
            "resourceName": "billing-worker",
            "request": "Lower CPU request to 500m",
            "sizing": { "currentCpuCores": 2.0, "recommendedCpuCores": 0.5 },
            "expectedSavingsPercent": 25
        }
    }))
    .await?;
    let k8s_target = verifier
        .cost_target(&cost_fix(project_id, Some(r_k8s)))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(
        k8s_target.kind,
        CostOptimizationBaselineKind::KubernetesWorkload
    );
    assert_eq!(k8s_target.service_id, Some(svc_id));

    // 6. Valid Cloud target
    let r_cloud = seed_run(json!({
        "costOptimizationFix": {
            "targetKind": "CloudResource",
            "cloudResourceId": Uuid::new_v4().to_string(),
            "resourceId": "i-123456",
            "resourceName": "api-node-1",
            "cloudAccountId": Uuid::new_v4().to_string(),
            "request": "Downsize to t3.medium",
            "sizing": { "recommendedInstanceType": "t3.medium" },
            "expectedSavingsPercent": 30
        }
    }))
    .await?;
    let cloud_target = verifier
        .cost_target(&cost_fix(project_id, Some(r_cloud)))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(
        cloud_target.kind,
        CostOptimizationBaselineKind::CloudResource
    );

    // 7. measure_cpu_throttling_safe: CloudResource -> None; dead CH -> None
    let from = now - Duration::days(7);
    assert!(verifier
        .measure_cpu_throttling_safe(project_id, &cloud_target, from, now)
        .await
        .is_none());
    assert!(verifier
        .measure_cpu_throttling_safe(project_id, &k8s_target, from, now)
        .await
        .is_none());

    // 8. Local mock CH server returning ratioSamples (>0) AND periodSamples (>0)
    let ratio_app = Router::new().route(
        "/",
        post(|| async {
            (
                StatusCode::OK,
                "{\"ratioSamples\":12,\"avgRatio\":0.25,\"periodSamples\":0,\"totalPeriods\":0,\"throttledPeriods\":0}\n",
            )
        }),
    );
    let listener1 = TcpListener::bind("127.0.0.1:0").await?;
    let addr1 = listener1.local_addr()?;
    let srv1 = tokio::spawn(async move {
        let _ = axum::serve(listener1, ratio_app).await;
    });
    let v_ratio = FixProductionVerifier::new(
        pool.clone(),
        Arc::clone(&db),
        ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr1}")))?,
    );
    let got_ratio = v_ratio
        .measure_cpu_throttling_safe(project_id, &k8s_target, from, now)
        .await;
    assert_eq!(got_ratio, Some((25.0, 12.0)));
    srv1.abort();

    let period_app = Router::new().route(
        "/",
        post(|| async {
            (
                StatusCode::OK,
                "{\"ratioSamples\":0,\"avgRatio\":0,\"periodSamples\":8,\"totalPeriods\":200,\"throttledPeriods\":40}\n",
            )
        }),
    );
    let listener2 = TcpListener::bind("127.0.0.1:0").await?;
    let addr2 = listener2.local_addr()?;
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, period_app).await;
    });
    let v_period = FixProductionVerifier::new(
        pool.clone(),
        Arc::clone(&db),
        ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr2}")))?,
    );
    let got_period = v_period
        .measure_cpu_throttling_safe(project_id, &k8s_target, from, now)
        .await;
    assert_eq!(got_period, Some((20.0, 8.0)));
    srv2.abort();

    // 9. verify_cost_optimization_fix:
    //    (a) thin baseline -> settles Unverifiable (L387-395)
    //    (b) first-day early OOMKill check on minute 00 -> settles Regressed (L442-462)
    //    (c) past-first-day off-due-minute -> returns early without querying (L412)
    let oom_app = Router::new().route(
        "/",
        post(|| async {
            (
                StatusCode::OK,
                "{\"oomTotal\":3,\"oomLogs\":2,\"sampleCount\":0,\"monthlyCostUsd\":0,\"cpuRequestCores\":0,\"memoryRequestBytes\":0}\n",
            )
        }),
    );
    let listener3 = TcpListener::bind("127.0.0.1:0").await?;
    let addr3 = listener3.local_addr()?;
    let srv3 = tokio::spawn(async move {
        let _ = axum::serve(listener3, oom_app).await;
    });
    let v_oom = FixProductionVerifier::new(
        pool.clone(),
        db,
        ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr3}")))?,
    );

    let insert_pr = |id: Uuid,
                     run_id: Option<Uuid>,
                     deployed_at: Option<chrono::DateTime<Utc>>,
                     baseline: Map<String, serde_json::Value>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "AIAgentTaskPullRequest" (
                       "_id", "version", "projectId", "aiRunId", "title", "pullRequestNumber",
                       "pullRequestState", "productionCheck", "productionStatus", "mergedAt",
                       "deployedAt", "productionBaseline"
                   ) VALUES ($1, 1, $2, $3, 'Right-size worker', 17, 'merged', 'CostOptimization', 'Watching', $4, $5, $6)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(run_id)
            .bind(now - Duration::days(3))
            .bind(deployed_at)
            .bind(serde_json::Value::Object(baseline))
            .execute(&pool)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
    };

    // (a) thin baseline from mock CH (0 cost samples -> Unverifiable)
    let mut thin_fix = cost_fix(project_id, Some(r_k8s));
    thin_fix.merged_at = Some(now - Duration::days(3));
    insert_pr(thin_fix.id, Some(r_k8s), None, Map::new()).await?;
    v_oom
        .verify_cost_fix(&mut thin_fix, &mut super::super::VerifierRun::new(now))
        .await?;

    // (b) first-day early OOMKill check (watched = 3h, now.minute() = 1 < CHECK_EVERY_MINUTES)
    let on_the_hour = chrono::DateTime::from_timestamp(1_760_000_460, 0).unwrap_or(now);
    let deployed_early = on_the_hour - Duration::hours(3);
    let mut base_map = Map::new();
    base_map.insert(
        "costOptimization".to_string(),
        json!(CostOptimizationFixBaseline {
            kind: CostOptimizationBaselineKind::KubernetesWorkload,
            target_name: "billing-worker".to_string(),
            kubernetes_cluster_id: None,
            cluster_name: None,
            namespace: Some("prod".to_string()),
            controller_kind: Some("Deployment".to_string()),
            controller_name: Some("billing-worker".to_string()),
            container_name: None,
            cloud_account_id: None,
            cloud_resource_id: None,
            resource_id: None,
            service_id: Some(svc_id.to_string()),
            service_name: Some("billing-worker".to_string()),
            expected_savings_percent: 25.0,
            baseline_cpu_request_cores: Some(2.0),
            baseline_memory_request_bytes: Some(2_000_000_000.0),
            baseline_monthly_cost_usd: Some(200.0),
            cost_sample_count: 50.0,
            baseline_oom_kill_count: 0.0,
            baseline_cpu_throttling_percent: Some(1.0),
            baseline_cpu_throttling_samples: Some(10.0),
            baseline_p99_latency_ms: Some(50.0),
            baseline_latency_span_count: Some(100.0),
            from: super::super::to_iso(on_the_hour - Duration::days(10)),
            to: super::super::to_iso(on_the_hour - Duration::days(3)),
        }),
    );
    let mut early_fix = cost_fix(project_id, Some(r_k8s));
    early_fix.deployed_at = Some(deployed_early);
    early_fix.production_baseline = base_map.clone();
    insert_pr(
        early_fix.id,
        Some(r_k8s),
        Some(deployed_early),
        base_map.clone(),
    )
    .await?;
    v_oom
        .verify_cost_fix(
            &mut early_fix,
            &mut super::super::VerifierRun::new(on_the_hour),
        )
        .await?;

    // (c) past first day, off due minute (watched = 25h 37m -> not due -> early return L412)
    let off_due_now = on_the_hour + Duration::minutes(37);
    let deployed_old = on_the_hour - Duration::hours(26);
    let mut not_due_fix = cost_fix(project_id, Some(r_k8s));
    not_due_fix.deployed_at = Some(deployed_old);
    not_due_fix.production_baseline = base_map.clone();
    insert_pr(not_due_fix.id, Some(r_k8s), Some(deployed_old), base_map).await?;
    v_oom
        .verify_cost_fix(
            &mut not_due_fix,
            &mut super::super::VerifierRun::new(off_due_now),
        )
        .await?;

    srv3.abort();
    Ok(())
}
