//! A Probe Status monitor says which of its probes are connected as soon as it is created, and
//! again as soon as others are picked for it: the save has a worker judge it. It waited for the
//! round that judges every one of them each minute.

use crate::anomalies::Project;
use crate::complete_monitoring::{records_on, seed_probe_row, worker_of};
use chrono::{DateTime, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::{CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::MonitorSweepEvaluationJob;
use ou_monitor::ingest_jobs::{register, IngestJob, QUEUE};
use ou_monitor::telemetry_monitor::ProbeStatusMonitorEvaluator;
use ou_workers::{JobProcessOutcome, WorkerRuntime};
use serde_json::{json, Map, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// A server that saves monitors and judges them, and a project with a probe that is connected and
/// one that is not.
struct Server {
    project: Project,
    /// What the API writes through.
    service: PgService,
    worker: WorkerRuntime,
    up: Uuid,
    down: Uuid,
}

impl Server {
    async fn start() -> Result<Option<Self>, TestError> {
        let Some(project) = Project::with_tables(&["MonitorLogV4"]).await? else {
            return Ok(None);
        };
        let pool = &project.pool;
        let worker = worker_of(Arc::new(project.telemetry.clone())).await?;
        let domain = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new(concat!(
                "probe-", "status-", "test"
            ))),
            Arc::new(PgCoreStore::new(pool.clone())),
        );
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(CoreStatusWriter::new(Arc::new(domain))),
            records_on(pool)?,
            Arc::new(LocalCacheBackend::new(100)),
        )
        .with_clickhouse(project.clickhouse.clone());
        let on_probes = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator.clone());
        let job = MonitorSweepEvaluationJob::new(evaluator).with_probe_status(Arc::new(on_probes));
        let job: Arc<dyn IngestJob> = Arc::new(job);
        register(&worker, &[job]);

        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &deps)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(pool.clone(), None);
        let project_id = project.seeded.project_id;
        Ok(Some(Self {
            service: PgService::new(Arc::new(executor), config),
            worker,
            up: seed_probe_row(pool, project_id, "Up", "connected", false).await?,
            down: seed_probe_row(pool, project_id, "Down", "disconnected", false).await?,
            project,
        }))
    }

    /// Steps that take a monitor offline while one of `probes` is disconnected.
    fn watching(&self, probes: &[Uuid]) -> Value {
        let gone = json!({
            "name": "A probe is gone",
            "filterCondition": "Any",
            "filters": [{
                "checkOn": "Disconnected Probes", "filterType": "Greater Than", "value": 0,
            }],
            "changeMonitorStatus": true,
            "monitorStatusId": self.project.seeded.offline_status_id,
        });
        let step = json!({
            "probeStatusMonitor": { "probeIds": probes },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [
                    { "_type": "MonitorCriteriaInstance", "value": gone },
                ],
            } },
        });
        json!({ "_type": "MonitorSteps", "value": {
            "defaultMonitorStatusId": self.project.seeded.online_status_id,
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
        } })
    }

    async fn create(&self, probes: &[Uuid]) -> Result<Uuid, TestError> {
        let monitor = Map::from_iter([
            (
                "projectId".to_string(),
                json!(self.project.seeded.project_id),
            ),
            ("name".to_string(), json!("Probes")),
            ("monitorType".to_string(), json!(monitor_type::PROBE_STATUS)),
            ("monitorSteps".to_string(), self.watching(probes)),
        ]);
        let table = find_table("Monitor").ok_or("no monitors")?;
        let root = InteractionProps::root();
        let created = self
            .service
            .create(table, monitor, &root, Vec::new())
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("the monitor has no id")?)?)
    }

    async fn change(&self, monitor: Uuid, column: &str, value: Value) -> TestResult {
        let change = Map::from_iter([(column.to_string(), value)]);
        let table = find_table("Monitor").ok_or("no monitors")?;
        let root = InteractionProps::root();
        self.service
            .update_one_by_id(table, monitor, change, None, &root)
            .await?;
        Ok(())
    }

    /// Whether a worker finds a check of a monitor that waits, which it then judges.
    async fn judges_one(&self) -> Result<bool, TestError> {
        match self.worker.process_next_job(QUEUE).await? {
            None => Ok(false),
            Some(JobProcessOutcome::OneOff {
                succeeded: true, ..
            }) => Ok(true),
            Some(other) => Err(format!("the check was not judged: {other:?}").into()),
        }
    }

    /// The monitor's status, and what its overview shows of its probes since a time: the name of
    /// each, and whether it is connected.
    async fn shows(
        &self,
        monitor: Uuid,
        since: DateTime<Utc>,
    ) -> Result<(Uuid, Vec<(String, bool)>), TestError> {
        let status = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        );
        let status = status.bind(monitor).fetch_one(&self.project.pool).await?;
        let check = self.project.log_of_check(monitor, since).await?;
        let probes = check["probes"].as_array().ok_or("no probes in the log")?;
        let probes = probes.iter().map(|probe| {
            let name = probe["probeName"].as_str().unwrap_or_default();
            (name.to_string(), probe["isConnected"] == true)
        });
        Ok((status, probes.collect()))
    }
}

/// The page that a new monitor opens on lists its probes, and one that is disconnected takes the
/// monitor offline then.
#[tokio::test]
async fn a_new_probe_status_monitor_is_judged_at_once() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let monitor = server.create(&[server.up, server.down]).await?;
    assert!(server.judges_one().await?);
    let (status, probes) = server.shows(monitor, server.project.now).await?;
    assert_eq!(status, server.project.seeded.offline_status_id);
    let listed = [("Up".to_string(), true), ("Down".to_string(), false)];
    assert_eq!(probes, listed);
    assert!(!server.judges_one().await?, "judged once");
    Ok(())
}

/// A monitor whose probes were changed is judged on those it has now.
#[tokio::test]
async fn a_probe_status_monitor_is_judged_again_when_its_probes_change() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let monitor = server.create(&[server.down]).await?;
    assert!(server.judges_one().await?);
    let (status, _) = server.shows(monitor, server.project.now).await?;
    assert_eq!(status, server.project.seeded.offline_status_id);

    let changed_at = Utc::now();
    let steps = server.watching(&[server.up]);
    server.change(monitor, "monitorSteps", steps).await?;
    assert!(server.judges_one().await?);
    let (status, probes) = server.shows(monitor, changed_at).await?;
    assert_eq!(status, server.project.seeded.online_status_id);
    assert_eq!(probes, [("Up".to_string(), true)]);

    // A new name changes nothing of what it is judged on.
    server.change(monitor, "name", json!("Our probes")).await?;
    assert!(!server.judges_one().await?);
    Ok(())
}
