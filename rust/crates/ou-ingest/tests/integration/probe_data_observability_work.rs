//! What a custom probe is handed of Data Observability (#17693): the work the server's own
//! crate puts together for it, once the probe says that it can collect, and when to ask again
//! when nothing is due.

use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};
use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_ingest::probe_heartbeat::ProbeHeartbeatStores;
use ou_ingest::probe_ingest::{self, ProbeDataObservability};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::ProbePendingWorkHints;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use uuid::Uuid;

/// Answers each probe's question with the next of `answers`, and notes who asked.
#[derive(Default)]
struct Desk {
    answers: Mutex<VecDeque<Result<Vec<Value>, String>>>,
    next_due_at: Option<DateTime<Utc>>,
    asked_by: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl ProbeDataObservability for Desk {
    async fn work(&self, probe_id: Uuid, _now: DateTime<Utc>) -> Result<Vec<Value>, String> {
        self.asked_by.lock().push(probe_id);
        let answer = self.answers.lock().pop_front();
        answer.unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn next_due_at(
        &self,
        _probe_id: Uuid,
        _after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        Ok(self.next_due_at)
    }
}

#[tokio::test]
async fn a_probe_that_can_collect_is_handed_its_databases_and_told_when_the_next_is_due(
) -> TestResult {
    let Some((_db, pool, state, _jobs, _router)) = setup_pg().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let key = format!("collects-{}", Uuid::new_v4());
    let probe = insert_probe(&pool, Some(project), &key, false).await?;
    let store = json!({
        "dataStoreId": Uuid::new_v4().to_string(),
        "engine": "postgresql",
        "probeConnectionVariable": "ORDERS_DATABASE",
        "checks": [{ "checkId": Uuid::new_v4().to_string(), "sql": "SELECT 1" }],
    });
    let desk = Arc::new(Desk {
        answers: Mutex::new(VecDeque::from([
            Ok(vec![store.clone()]),
            Ok(Vec::new()),
            Err("relation \"DataStore\" does not exist".to_string()),
        ])),
        next_due_at: Some(Utc::now() + Duration::minutes(10)),
        ..Desk::default()
    });
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let hints = ProbePendingWorkHints::new(Some(Arc::clone(&cache)));
    let secrets = KeySecrets::new(test_secret(), None);
    let heartbeats =
        ProbeHeartbeatStores::production(pool.clone(), secrets, cache, None, Some(hints));
    let router = probe_ingest::router(
        state
            .with_heartbeat_stores(heartbeats)
            .with_data_observability(Arc::clone(&desk) as Arc<dyn ProbeDataObservability>),
    );
    let ask = |path: &'static str, capabilities: Value| {
        let (router, key) = (router.clone(), key.clone());
        async move {
            let body = json!({
                "probeId": probe.to_string(),
                "probeKey": key,
                "probeCapabilities": capabilities,
            });
            post_json(&router, path, body).await
        }
    };
    let work = "/probe/data-observability/work";

    // A probe that does not say it can collect is handed nothing, and nothing is claimed for it.
    let answer = ask(work, json!(["dataSecurityScan"])).await?;
    assert_eq!(answer, (StatusCode::OK, json!({ "stores": [] })));
    assert!(desk.asked_by.lock().is_empty());

    // One that can is handed its own databases, as the server put their work together.
    let can = json!(["dataSecurityScan", "dataObservabilityCollect"]);
    let answer = ask(work, can.clone()).await?;
    assert_eq!(answer, (StatusCode::OK, json!({ "stores": [store] })));
    assert_eq!(*desk.asked_by.lock(), vec![probe]);
    let (_, waiting) = ask("/probe/pending-work", can.clone()).await?;
    assert_eq!(
        waiting["pendingWork"]["dataObservability"], true,
        "{waiting}"
    );

    // Nothing is due: the probe hears when to ask again.
    let answer = ask(work, can.clone()).await?;
    assert_eq!(answer, (StatusCode::OK, json!({ "stores": [] })));
    let (_, waiting) = ask("/probe/pending-work", can.clone()).await?;
    assert_eq!(
        waiting["pendingWork"]["dataObservability"], false,
        "{waiting}"
    );
    let due_in = waiting["pendingWorkDueInMs"]["dataObservability"].as_i64();
    assert!(
        due_in.is_some_and(|due| (540_000..=600_000).contains(&due)),
        "{waiting}"
    );

    // What could not be read is an error, not "nothing to do", and keeps the cause to itself.
    let (status, body) = ask(work, can).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(!body.to_string().contains("DataStore"), "{body}");
    Ok(())
}
