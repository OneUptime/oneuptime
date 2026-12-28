//! A scrub rule, a drop filter, a pipeline or a price works from the next batch on, on every
//! server, whoever writes it: the app's database layer on real datastores, what one server
//! writes read by the ingest of that server and of another, through Valkey and its Pub/Sub, or
//! in the one process of an install without Valkey.

use std::sync::Arc;
use std::time::Duration;

use ou_app::database::AppDatabase;
use ou_app::Datastores;
use ou_cache::generations::connect_pubsub_subscriber;
use ou_config::EnvSource;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, UpdateBy};
use ou_telemetry::auth::BudgetSignal;
use ou_telemetry::otlp_http::PipelineConfigProvider;
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::ScrubRuleStore;
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::telemetry_config::TelemetryConfigKind;
use ou_telemetry::{CacheClock, SystemClock};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{Services, TestResult};

/// How long another server may take to hear of a change: far less than the thirty seconds a
/// server goes by what it heard, and the ten minutes it keeps what it read.
const HEARD_WITHIN: Duration = Duration::from_secs(5);

/// A server: its database layer, and what its ingest reads of a project.
struct Server {
    database: AppDatabase,
    scrub_rules: PgScrubRuleStore,
    config: PgPipelineConfigProvider,
}

impl Server {
    async fn start(env: &EnvSource) -> TestResult<Self> {
        let datastores = Datastores::connect(env, Duration::from_secs(5)).await?;
        let database = AppDatabase::new(env, &datastores)?;
        let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
        let pool = datastores.postgres.clone();
        connect_pubsub_subscriber(datastores.pubsub_backend()).await?;
        Ok(Self {
            scrub_rules: PgScrubRuleStore::new(
                pool.clone(),
                database.telemetry_config(),
                Arc::clone(&clock),
            ),
            config: PgPipelineConfigProvider::new(pool, database.telemetry_config(), clock),
            database,
        })
    }

    /// What a batch of `project` that comes now goes by of `table`.
    async fn goes_by(&self, project: &str, table: &str) -> TestResult<String> {
        let signal = match table {
            "LogScrubRule" => {
                let rules = self.scrub_rules.load_log_scrub_rules(project).await?;
                return Ok(format!("{rules:?}"));
            }
            "TraceScrubRule" => {
                let rules = self.scrub_rules.load_trace_scrub_rules(project).await?;
                return Ok(format!("{rules:?}"));
            }
            "LogDropFilter" | "LogPipeline" | "LogPipelineProcessor" => BudgetSignal::Logs,
            "MetricPipelineRule" => BudgetSignal::Metrics,
            _ => BudgetSignal::Traces,
        };
        let config = self.config.get_project_config(project, signal).await?;
        Ok(format!(
            "{:?}",
            (
                (config.log_drop_filters, config.trace_drop_filters),
                (config.log_pipelines, config.trace_pipelines),
                (config.metric_rules, config.llm_price_overrides),
            )
        ))
    }

    /// Whether what it goes by of `table` says `text` within [`HEARD_WITHIN`], or no longer does.
    async fn hears(&self, project: &str, table: &str, text: &str, says: bool) -> TestResult<bool> {
        let started = tokio::time::Instant::now();
        while started.elapsed() < HEARD_WITHIN {
            if self.goes_by(project, table).await?.contains(text) == says {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(false)
    }
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// OneUptime's own write in `project`, one that skips the hooks where `ignore` says so.
fn props(project: &str, ignore: bool) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.to_string());
    props.ignore_hooks = ignore;
    props
}

async fn add_project(database: &AppDatabase, slug: &str) -> TestResult<String> {
    let project = Uuid::new_v4().to_string();
    let service = database.service();
    let pool = service.primary_pool().ok_or("no pool")?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $2, $2)"#,
    )
    .bind(&project)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(project)
}

async fn create(service: &PgService, project: &str, name: &str, value: Value) -> TestResult<Uuid> {
    let mut data = row(value);
    data.insert("projectId".to_string(), json!(project));
    data.insert("isEnabled".to_string(), json!(true));
    let table = find_table(name).ok_or("no table")?;
    let made = service
        .create(table, data, &props(project, false), Vec::new())
        .await
        .map_err(|error| format!("{name}: {error}"))?;
    let id = made.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no _id")?)?)
}

/// A row of `table` whose configuration says `text` where ingest reads it. A processor is one
/// of `pipelines`: a log pipeline and a trace pipeline.
fn row_saying(table: &str, text: &str, pipelines: (Uuid, Uuid)) -> Value {
    match table {
        "LogScrubRule" => json!({
            "name": text, "patternType": "email", "scrubAction": "redact", "fieldsToScrub": "both"
        }),
        "TraceScrubRule" => json!({
            "name": text, "patternType": "email", "scrubAction": "redact", "fieldsToScrub": "all"
        }),
        "LogDropFilter" => json!({
            "name": text, "filterQuery": "severityText = 'DEBUG'", "action": "drop"
        }),
        "TraceDropFilter" => json!({
            "name": text, "filterQuery": "name = 'health'", "action": "drop"
        }),
        "LogPipeline" => json!({ "name": text, "filterQuery": "severityText = 'ERROR'" }),
        "TracePipeline" => json!({ "name": text, "filterQuery": "name = 'checkout'" }),
        "LogPipelineProcessor" => json!({
            "name": "copy", "processorType": "AttributeRemapper",
            "configuration": { "sourceKey": "a", "targetKey": text },
            "logPipelineId": pipelines.0.to_string()
        }),
        "TracePipelineProcessor" => json!({
            "name": "copy", "processorType": "AttributeRemapper",
            "configuration": { "sourceKey": "a", "targetKey": text },
            "tracePipelineId": pipelines.1.to_string()
        }),
        "MetricPipelineRule" => json!({
            "name": "drop", "ruleType": "Drop", "filterCondition": "All",
            "filters": [{ "checkOn": "Metric Name", "conditionType": "Equal To", "value": text }]
        }),
        _ => json!({
            "modelPrefix": text,
            "inputPricePerMillionTokensInUSD": 1,
            "outputPricePerMillionTokensInUSD": 2
        }),
    }
}

/// Every kind of row ingest goes by, made, changed, turned off and on again, and deleted on
/// `here`: the next batch goes by it, `here` and on `there`.
async fn every_table_is_gone_by_at_once(here: &Server, there: &Server) -> TestResult {
    let project = add_project(&here.database, "acme").await?;
    let service = here.database.service();
    let pipelines = (
        create(
            &service,
            &project,
            "LogPipeline",
            json!({ "name": "logs", "filterQuery": "" }),
        )
        .await?,
        create(
            &service,
            &project,
            "TracePipeline",
            json!({ "name": "traces", "filterQuery": "" }),
        )
        .await?,
    );
    for name in TelemetryConfigKind::ALL
        .into_iter()
        .flat_map(TelemetryConfigKind::tables)
    {
        let table = find_table(name).ok_or("no table")?;
        // Read, and kept, by both.
        for server in [here, there] {
            assert!(!server.goes_by(&project, name).await?.contains("made-1"));
        }
        let says = |text: &'static str, says: bool| {
            let project = project.clone();
            async move {
                assert_eq!(
                    here.goes_by(&project, name).await?.contains(text),
                    says,
                    "{name}: the server that wrote it goes by {text}: {says}"
                );
                assert!(
                    there.hears(&project, name, text, says).await?,
                    "{name}: another server goes by {text}: {says}"
                );
                TestResult::Ok(())
            }
        };
        let id = create(
            &service,
            &project,
            name,
            row_saying(name, "made-1", pipelines),
        )
        .await?;
        says("made-1", true).await?;

        // Changed by a write that skips the hooks, as OneUptime's own often do.
        let changed = row(row_saying(name, "changed-2", pipelines));
        service
            .update_one_by_id(table, id, changed, None, &props(&project, true))
            .await?;
        says("changed-2", true).await?;
        says("made-1", false).await?;

        for is_enabled in [false, true] {
            let turned = row(json!({ "isEnabled": is_enabled }));
            service
                .update_one_by_id(table, id, turned, None, &props(&project, false))
                .await?;
            says("changed-2", is_enabled).await?;
        }
        service
            .delete_one_by_id(table, id, false, &props(&project, false))
            .await?;
        says("changed-2", false).await?;
    }

    // Two rows changed in one write.
    let mut ids = Vec::new();
    for text in ["one-1", "two-2"] {
        let rule = row_saying("LogScrubRule", text, pipelines);
        ids.push(create(&service, &project, "LogScrubRule", rule).await?);
    }
    assert!(there.hears(&project, "LogScrubRule", "two-2", true).await?);
    let both = json!({ "_id": { "_type": "Includes", "value": ids } });
    let off = row(json!({ "isEnabled": false }));
    let update = UpdateBy::new(row(both), off, props(&project, false));
    let table = find_table("LogScrubRule").ok_or("no table")?;
    assert_eq!(service.update_by(table, update).await?, 2);
    assert_eq!(here.goes_by(&project, "LogScrubRule").await?, "[]");
    assert!(there.hears(&project, "LogScrubRule", "-", false).await?);
    Ok(())
}

#[tokio::test]
async fn what_one_server_writes_every_servers_next_batch_goes_by() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let (here, there) = (Server::start(&env).await?, Server::start(&env).await?);
    every_table_is_gone_by_at_once(&here, &there).await
}

#[tokio::test]
async fn without_valkey_the_one_server_goes_by_its_own_writes_at_once() -> TestResult {
    let Some(mut services) = Services::start().await? else {
        return Ok(());
    };
    services
        .pairs
        .retain(|(name, _)| !name.starts_with("VALKEY_"));
    let server = Server::start(&services.env(&[])).await?;
    every_table_is_gone_by_at_once(&server, &server).await
}
