use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::Map;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubDataSecurityVerifier {
    linked: Result<Vec<FollowedFix>, String>,
    leak_hits: AtomicUsize,
    store_hits: AtomicUsize,
    watch_hits: AtomicUsize,
    announce_hits: AtomicUsize,
}

#[async_trait]
impl DataSecurityFixVerifier for StubDataSecurityVerifier {
    async fn read_linked_fixes_to_verify(&self) -> Result<Vec<FollowedFix>, AiError> {
        self.linked.clone().map_err(|msg| AiError::Internal(msg))
    }

    async fn verify_telemetry_leak(
        &self,
        _verifier: &FixProductionVerifier,
        _fix: &mut FollowedFix,
        _run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        self.leak_hits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn verify_store_configuration(
        &self,
        _verifier: &FixProductionVerifier,
        _fix: &mut FollowedFix,
        _run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        self.store_hits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn watch_verified_telemetry_leaks(
        &self,
        _verifier: &FixProductionVerifier,
        _run: &mut VerifierRun,
        _started: std::time::Instant,
        _out_of_time: &(dyn Fn() -> bool + Sync),
    ) {
        self.watch_hits.fetch_add(1, Ordering::SeqCst);
    }

    async fn announce_linked_fix(&self, _fix: &FollowedFix) {
        self.announce_hits.fetch_add(1, Ordering::SeqCst);
    }
}

fn stub_followed(project_id: Uuid, check: Option<&str>) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: None,
        data_security_issue_id: Some(Uuid::new_v4()),
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(Utc::now()),
        merge_commit_sha: None,
        merged_at: Some(Utc::now()),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(Utc::now()),
        production_summary: None,
        production_check: check.map(str::to_string),
        production_baseline: Map::new(),
        pull_request_number: Some(1),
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
async fn verify_all_and_verify_one_dispatch_data_security_and_handle_errors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;

    let project_id = Uuid::new_v4();
    let ds = Arc::new(StubDataSecurityVerifier {
        linked: Ok(vec![
            stub_followed(project_id, Some("TelemetryLeak")),
            stub_followed(project_id, Some("StoreConfiguration")),
            stub_followed(project_id, Some("UnknownFutureCheck")),
        ]),
        leak_hits: AtomicUsize::new(0),
        store_hits: AtomicUsize::new(0),
        watch_hits: AtomicUsize::new(0),
        announce_hits: AtomicUsize::new(0),
    });

    let verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&db), ch.clone())
        .with_data_security(ds.clone())
        .with_cache(Arc::new(LocalCacheBackend::new(64)));
    assert!(!verifier.pool().is_closed());
    let _ = verifier.db();

    let report = verifier.verify_all(&|| false).await?;
    assert_eq!(report.checked, 2);
    assert_eq!(report.not_checked_here, 1);
    assert_eq!(ds.leak_hits.load(Ordering::SeqCst), 1);
    assert_eq!(ds.store_hits.load(Ordering::SeqCst), 1);

    let deadline_report = verifier.verify_all(&|| true).await?;
    assert!(deadline_report.stopped_at_deadline);

    // Direct verify_one with StoreConfiguration and without DataSecurity verifier attached
    let mut one_fix = stub_followed(project_id, Some("StoreConfiguration"));
    let mut run = VerifierRun::new(Utc::now());
    verifier.verify_one(&mut one_fix, &mut run).await?;
    assert_eq!(ds.store_hits.load(Ordering::SeqCst), 2);

    let plain_verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&db), ch.clone());
    let mut leak_fix = stub_followed(project_id, Some("TelemetryLeak"));
    let mut store_fix = stub_followed(project_id, Some("StoreConfiguration"));
    plain_verifier.verify_one(&mut leak_fix, &mut run).await?;
    plain_verifier.verify_one(&mut store_fix, &mut run).await?;

    // Error reading linked Data Security fixes is logged and does not abort verify_all
    let ds_err = Arc::new(StubDataSecurityVerifier {
        linked: Err("simulated linked read err".to_string()),
        leak_hits: AtomicUsize::new(0),
        store_hits: AtomicUsize::new(0),
        watch_hits: AtomicUsize::new(0),
        announce_hits: AtomicUsize::new(0),
    });
    let err_verifier = FixProductionVerifier::new(pool, db, ch).with_data_security(ds_err);
    let err_report = err_verifier.verify_all(&|| false).await?;
    assert_eq!(err_report.checked, 0);

    Ok(())
}
