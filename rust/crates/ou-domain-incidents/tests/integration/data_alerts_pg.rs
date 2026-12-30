//! One issue per cause (#17951), from what the monitors of Data Observability check to the pages
//! that were sent and the ones that were not. When a table is late, the tables built from it are
//! late too: one page goes out for all of them, and each alert says which data it is about, whose
//! that is and what caused it. In doubt an alert pages.

use super::monitor_record_resources_pg::Statuses;
use super::on_call_world::{
    Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, PROJECT,
};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_monitor::evaluator::{Evaluation, PgMonitorEvaluator};
use ou_monitor::grouping::compute_series_fingerprint;
use ou_monitor::records::MonitorRecords;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

const STORE_ID: &str = "oneuptime.data.store.id";
const PIPELINE_ID: &str = "oneuptime.data.pipeline.id";
const CHECK_ID: &str = "oneuptime.data.check.id";
const TABLE_KEY: &str = "oneuptime.data.table.key";

/// What the feed of an alert says of its cause, after the cause's name.
const STARTED_ACKNOWLEDGED: &str = " is open on what this alert's table or pipeline is built from, so this alert started acknowledged: nobody is paged twice for one problem. It recovers on its own once its data does.";
const PAGES_ITSELF: &str = " is open on what this alert's table or pipeline is built from. Nobody was paged for it, so this alert pages as any other does. It recovers on its own once its data does.";

/// Writes a row of the project; its ID.
pub(super) async fn row(pool: &PgPool, table: &str, mut columns: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    for (column, value) in [
        ("_id", json!(id)),
        ("version", json!(1)),
        ("projectId", json!(PROJECT)),
    ] {
        columns[column] = value;
    }
    let names: Vec<String> = columns
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .map(|column| format!(r#""{column}""#))
        .collect();
    let names = names.join(", ");
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({names})
           SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(columns)
    .execute(pool)
    .await
    .map_err(|error| format!("{table}: {error}"))?;
    Ok(id)
}

/// What a monitor reads.
struct Reads {
    metric: &'static str,
    aggregation: &'static str,
    attributes: Value,
    /// Whether it opens an alert for each table.
    is_by_table: bool,
}

/// What is written down of an alert.
#[derive(Debug, Default, PartialEq)]
struct DataOf {
    table: Option<Uuid>,
    pipeline: Option<Uuid>,
    store: Option<Uuid>,
    cause: Option<Uuid>,
    detected_after: Option<i32>,
}

/// A project with a warehouse, and Ada, who is on call for its data.
struct Warehouse {
    w: OnCallWorld,
    store: Uuid,
    policy: Uuid,
    operational: Uuid,
    evaluator: PgMonitorEvaluator,
}

impl Warehouse {
    /// `None` when there is no database to test on.
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let policy = w.policy("Data", &[(&[ADA], 30)]).await?;
        let operational = json!({
            "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1,
            "isOperationalState": true, "isOfflineState": false,
        });
        let operational = row(&w.pool, "MonitorStatus", operational).await?;
        let store = json!({ "name": "Warehouse", "storeKey": "warehouse", "kind": "PostgreSQL" });
        let store = row(&w.pool, "DataStore", store).await?;
        let service = Arc::clone(&w.service);
        let records = MonitorRecords::new(w.pool.clone(), service, &EnvSource::new())
            .with_run_feed(w.run_feed.clone());
        let evaluator = PgMonitorEvaluator::new(
            w.pool.clone(),
            Arc::new(Statuses::default()),
            records,
            Arc::new(LocalCacheBackend::new(1_000)),
        );
        Ok(Some(Self {
            w,
            store,
            policy,
            operational,
            evaluator,
        }))
    }

    /// A table of the warehouse, built from others.
    async fn table(&self, key: &str, built_from: &[Uuid]) -> TestResult<Uuid> {
        let table = json!({ "dataStoreId": self.store, "assetKey": key, "name": key });
        let table = row(&self.w.pool, "DataAsset", table).await?;
        for upstream in built_from {
            self.edge(Some(*upstream), None, table).await?;
        }
        Ok(table)
    }

    /// A pipeline that writes `table` from others.
    async fn pipeline(&self, name: &str, reads: &[Uuid], table: Uuid) -> TestResult<Uuid> {
        let pipeline = json!({ "jobNamespace": "airflow", "jobName": name, "pipelineKey": name });
        let pipeline = row(&self.w.pool, "DataPipeline", pipeline).await?;
        if reads.is_empty() {
            self.edge(None, Some(pipeline), table).await?;
        }
        for upstream in reads {
            self.edge(Some(*upstream), Some(pipeline), table).await?;
        }
        Ok(pipeline)
    }

    async fn edge(
        &self,
        upstream: Option<Uuid>,
        pipeline: Option<Uuid>,
        table: Uuid,
    ) -> TestResult {
        let edge = json!({
            "downstreamDataAssetId": table, "upstreamDataAssetId": upstream,
            "dataPipelineId": pipeline, "edgeKey": Uuid::new_v4(),
            "firstSeenAt": Utc::now(), "lastSeenAt": Utc::now(),
        });
        row(&self.w.pool, "DataAssetLineage", edge).await?;
        Ok(())
    }

    /// `person` owns a table, a pipeline or the warehouse.
    async fn owned_by(&self, person: Uuid, owned: &str, id: Uuid) -> TestResult {
        let column = format!("{}{}Id", owned[..1].to_lowercase(), &owned[1..]);
        let owner = json!({ "userId": person, column: id });
        row(&self.w.pool, &format!("{owned}OwnerUser"), owner).await?;
        Ok(())
    }

    /// How late the tables of the warehouse are.
    fn lateness(&self) -> Reads {
        Reads {
            metric: "oneuptime.data.table.overdue_seconds",
            aggregation: "Min",
            attributes: json!({ STORE_ID: self.store }),
            is_by_table: true,
        }
    }

    /// A monitor that opens an alert where what it reads is over 0. Its alerts start `policies`.
    async fn monitor(&self, reads: Reads, policies: &[Uuid]) -> TestResult<Uuid> {
        let query = json!({
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": {
                "filterData": {
                    "metricName": reads.metric,
                    "attributes": reads.attributes,
                    "aggegationType": reads.aggregation,
                },
                "groupByAttributeKeys": if reads.is_by_table { vec![TABLE_KEY] } else { vec![] },
            },
        });
        let criteria = json!({
            "id": "over", "name": "Over the limit", "filterCondition": "All",
            "filters": [{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 0 }],
            "changeMonitorStatus": false, "createIncidents": false, "createAlerts": true,
            "alerts": [{
                "id": "alert-1", "title": "Data is late", "description": "Look at its last run.",
                "alertSeverityId": Kind::Alert.severity(Severity::Critical),
                "onCallPolicyIds": policies, "autoResolveAlert": true,
            }],
        });
        let step = json!({
            "id": "s1",
            "metricMonitor": {
                "rollingTime": "Past 5 Minutes",
                "metricViewConfig": { "queryConfigs": [query], "formulaConfigs": [] },
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [
                    { "_type": "MonitorCriteriaInstance", "value": criteria },
                ],
            } },
        });
        let steps = json!({ "_type": "MonitorSteps", "value": {
            "defaultMonitorStatusId": self.operational,
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
        } });
        let monitor = json!({
            "name": reads.metric, "slug": Uuid::new_v4(), "monitorType": "Metrics",
            "currentMonitorStatusId": self.operational, "monitorSteps": steps,
        });
        row(&self.w.pool, "Monitor", monitor).await
    }

    /// Judges what a check of `monitor` found, and waits until its pages are sent.
    async fn judge(&self, monitor: Uuid, mut found: Value) -> TestResult<Evaluation> {
        found["monitorId"] = json!(monitor);
        found["metricViewConfig"] = json!({
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": { "filterData": { "metricName": "late" } },
            }],
            "formulaConfigs": [],
        });
        let judged =
            self.evaluator
                .evaluate_telemetry_response(monitor, Some("s1"), &found, Utc::now());
        let evaluation = judged.await?;
        self.w.settle().await;
        Ok(evaluation)
    }

    /// One check of a monitor that judges each table, which found them this late, in this order.
    async fn check(&self, monitor: Uuid, tables: &[(&str, u32)]) -> TestResult<Evaluation> {
        let series: Vec<Value> = tables
            .iter()
            .map(|(table, seconds)| {
                let labels = Map::from_iter([(TABLE_KEY.to_string(), json!(table))]);
                json!({
                    "fingerprint": compute_series_fingerprint(&labels),
                    "labels": labels,
                    "aggregatedResults": [{ "data": [{ "value": seconds }] }],
                })
            })
            .collect();
        let found = json!({ "metricResult": [{ "data": [] }], "seriesBreakdown": series });
        self.judge(monitor, found).await
    }

    /// The alert of a check that finds one table late.
    async fn late(&self, monitor: Uuid, table: &str) -> TestResult<Uuid> {
        the_one(&self.check(monitor, &[(table, 900)]).await?)
    }

    /// The alert of a check of a monitor that judges all it reads as one.
    async fn over(&self, monitor: Uuid) -> TestResult<Uuid> {
        let found = json!({ "metricResult": [{ "data": [{ "value": 95 }] }] });
        the_one(&self.judge(monitor, found).await?)
    }

    /// The tables the alerts are about, by their keys.
    async fn tables_of(&self, alerts: &[Uuid]) -> TestResult<Vec<String>> {
        let mut tables = Vec::new();
        for alert in alerts {
            let table = sqlx::query_scalar(
                r#"SELECT "seriesLabels"->>'oneuptime.data.table.key' FROM "Alert" WHERE "_id" = $1"#,
            );
            tables.push(table.bind(alert).fetch_one(&self.w.pool).await?);
        }
        Ok(tables)
    }

    async fn data_of(&self, alert: Uuid) -> TestResult<DataOf> {
        let (table, pipeline, store, cause, detected_after) = sqlx::query_as(
            r#"SELECT "dataAssetId", "dataPipelineId", "dataStoreId", "causeAlertId",
                      "detectedAfterInSeconds"
               FROM "DataAlert" WHERE "alertId" = $1 AND "projectId" = $2"#,
        )
        .bind(alert)
        .bind(PROJECT)
        .fetch_one(&self.w.pool)
        .await?;
        Ok(DataOf {
            table,
            pipeline,
            store,
            cause,
            detected_after,
        })
    }

    /// Who owns the alert, and whether they are still to be told.
    async fn owners(&self, alert: Uuid) -> TestResult<Vec<(Uuid, bool)>> {
        Ok(sqlx::query_as(
            r#"SELECT "userId", NOT COALESCE("isOwnerNotified", FALSE) FROM "AlertOwnerUser"
               WHERE "alertId" = $1 AND "deletedAt" IS NULL ORDER BY "userId""#,
        )
        .bind(alert)
        .fetch_all(&self.w.pool)
        .await?)
    }

    /// What the feed of the alert says of its cause.
    async fn cause_in_feed(&self, alert: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed"
               WHERE "alertId" = $1 AND "feedInfoInMarkdown" LIKE '**Caused upstream.**%'"#,
        )
        .bind(alert)
        .fetch_all(&self.w.pool)
        .await?)
    }

    async fn is_in(&self, alert: Uuid, state: State) -> TestResult<bool> {
        let current: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
                .bind(alert)
                .fetch_one(&self.w.pool)
                .await?;
        Ok(current == Some(Kind::Alert.state(state)))
    }

    /// The alert opened like any other, and Ada was paged for it.
    async fn assert_pages(&self, alert: Uuid) -> TestResult {
        assert_eq!(
            self.w.wait_for_people(Kind::Alert, alert, 1).await?,
            ["Ada"]
        );
        assert!(self.is_in(alert, State::Created).await?);
        Ok(())
    }

    /// The alert started acknowledged because of `cause`, says so, and nobody is paged for it.
    async fn assert_caused_by(&self, cause: Uuid, alert: Uuid) -> TestResult {
        assert_eq!(self.data_of(alert).await?.cause, Some(cause));
        assert!(self.is_in(alert, State::Acknowledged).await?);
        let said = self.cause_in_feed(alert).await?;
        assert!(
            matches!(&said[..], [once] if once.ends_with(STARTED_ACKNOWLEDGED)),
            "{said:?}"
        );
        self.w.run_job(5).await?;
        self.w.settle().await;
        let runs = self.w.runs(Kind::Alert, alert).await?;
        assert!(runs.is_empty(), "{runs:?}");
        Ok(())
    }
}

/// The one alert an evaluation opened.
fn the_one(evaluation: &Evaluation) -> TestResult<Uuid> {
    match evaluation.alerts_opened[..] {
        [alert] => Ok(alert),
        _ => Err(format!("not one alert: {evaluation:?}").into()),
    }
}

/// Three tables, each built from the one before it, are found late in one check, the last of them
/// first. The alert on the first of them pages. The others start acknowledged, and each says what
/// caused it, and tells the owners of its table.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_page_goes_out_for_a_chain_of_tables_that_are_late_together() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    let clean = d.table("clean.orders", &[raw]).await?;
    let revenue = d.table("reports.revenue", &[clean]).await?;
    d.owned_by(BOB, "DataStore", d.store).await?;
    d.owned_by(CAT, "DataAsset", clean).await?;
    let monitor = d.monitor(d.lateness(), &[d.policy]).await?;

    let late = [
        ("reports.revenue", 300),
        ("clean.orders", 600),
        ("raw.orders", 900),
    ];
    let opened = d.check(monitor, &late).await?.alerts_opened;
    assert_eq!(
        d.tables_of(&opened).await?,
        ["raw.orders", "clean.orders", "reports.revenue"]
    );
    let (first, second, third) = (opened[0], opened[1], opened[2]);
    d.assert_pages(first).await?;
    d.assert_caused_by(first, second).await?;
    d.assert_caused_by(first, third).await?;
    assert_eq!(d.w.mail.people(), ["ada"]);

    for (alert, table, cause, owner) in [
        (first, raw, None, BOB),
        (second, clean, Some(first), CAT),
        (third, revenue, Some(first), BOB),
    ] {
        let data = DataOf {
            table: Some(table),
            store: Some(d.store),
            cause,
            ..DataOf::default()
        };
        assert_eq!(d.data_of(alert).await?, data);
        assert_eq!(d.owners(alert).await?, [(owner, true)]);
    }
    let said = d.cause_in_feed(first).await?;
    assert!(said.is_empty(), "{said:?}");
    for alert in [second, third] {
        let said = d.cause_in_feed(alert).await?;
        assert!(
            said[0].contains("Alert #1 Data is late"),
            "it names its cause: {said:?}"
        );
    }
    Ok(())
}

/// A table that is found late while the alert on what it is built from is open joins the episode
/// of that alert. Both recover on their own, and an alert that is over silences no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_table_found_late_later_joins_the_episode_of_its_cause() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    d.table("clean.orders", &[raw]).await?;
    sqlx::query(
        r#"UPDATE "DataAsset" SET "lateAt" = now() - interval '15 minutes' WHERE "_id" = $1"#,
    )
    .bind(raw)
    .execute(&d.w.pool)
    .await?;
    let monitor = d.monitor(d.lateness(), &[d.policy]).await?;

    let found = [("raw.orders", 900), ("clean.orders", 0)];
    let cause = the_one(&d.check(monitor, &found).await?)?;
    d.assert_pages(cause).await?;
    let detected = d.data_of(cause).await?.detected_after;
    assert!(
        detected.is_some_and(|seconds| (900..1_800).contains(&seconds)),
        "{detected:?}"
    );
    let episode =
        d.w.open(Kind::AlertEpisode, Severity::Critical, &[])
            .await?;
    let member = json!({ "projectId": PROJECT, "alertEpisodeId": episode, "alertId": cause });
    d.w.create_row("AlertEpisodeMember", member).await?;

    let found = [("clean.orders", 300), ("raw.orders", 1_200)];
    let later = the_one(&d.check(monitor, &found).await?)?;
    d.assert_caused_by(cause, later).await?;
    let in_episode: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "alertEpisodeId" = $1 ORDER BY "createdAt""#,
    )
    .bind(episode)
    .fetch_all(&d.w.pool)
    .await?;
    assert_eq!(in_episode, [cause, later]);

    let healthy = [("clean.orders", 0), ("raw.orders", 0)];
    let resolved = d.check(monitor, &healthy).await?.alerts_resolved;
    assert_eq!(resolved.len(), 2);
    for alert in [cause, later] {
        assert!(d.is_in(alert, State::Resolved).await?);
    }
    let again = d.late(monitor, "clean.orders").await?;
    d.assert_pages(again).await?;
    assert_eq!(d.data_of(again).await?.cause, None);
    Ok(())
}

/// A pipeline is built from the tables it reads, and a table from the pipeline that writes it. A
/// check on a table is about that table.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pipelines_and_checks_on_tables_have_their_causes_too() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    let clean = d.table("clean.orders", &[]).await?;
    let rates = d.table("raw.rates", &[]).await?;
    let cleans = d.pipeline("clean_orders", &[raw], clean).await?;
    let imports = d.pipeline("import_rates", &[], rates).await?;
    d.owned_by(CAT, "DataPipeline", imports).await?;
    let failures = |pipeline: Uuid| Reads {
        metric: "oneuptime.data.pipeline.run_failed",
        aggregation: "Sum",
        attributes: json!({ PIPELINE_ID: pipeline }),
        is_by_table: false,
    };
    let lateness = d.monitor(d.lateness(), &[d.policy]).await?;

    // The pipeline that cleans the orders fails for want of them.
    let late = d.late(lateness, "raw.orders").await?;
    d.assert_pages(late).await?;
    let failed = d.monitor(failures(cleans), &[d.policy]).await?;
    let failed = d.over(failed).await?;
    d.assert_caused_by(late, failed).await?;
    assert_eq!(d.data_of(failed).await?.pipeline, Some(cleans));

    // The one that imports the rates fails by itself, and they are late for it.
    let failed = d.monitor(failures(imports), &[d.policy]).await?;
    let failed = d.over(failed).await?;
    d.assert_pages(failed).await?;
    let of_pipeline = DataOf {
        pipeline: Some(imports),
        ..DataOf::default()
    };
    assert_eq!(d.data_of(failed).await?, of_pipeline);
    assert_eq!(d.owners(failed).await?, [(CAT, true)]);
    let late = d.late(lateness, "raw.rates").await?;
    d.assert_caused_by(failed, late).await?;

    let check = json!({
        "dataAssetId": rates, "dataStoreId": d.store, "name": "No empty rates",
        "checkType": "Null Percent",
    });
    let check = row(&d.w.pool, "DataCheck", check).await?;
    let empty = Reads {
        metric: "oneuptime.data.check.value",
        aggregation: "Max",
        attributes: json!({ STORE_ID: d.store, CHECK_ID: check }),
        is_by_table: false,
    };
    let empty = d.monitor(empty, &[d.policy]).await?;
    let empty = d.over(empty).await?;
    d.assert_caused_by(failed, empty).await?;
    let of_check = DataOf {
        table: Some(rates),
        store: Some(d.store),
        cause: Some(failed),
        ..DataOf::default()
    };
    assert_eq!(d.data_of(empty).await?, of_check);
    Ok(())
}

/// An alert on the whole database is the cause of one on a table when it says that the database is
/// not read any more, and not when, say, its tables grew. One that stands for many tables is a
/// cause for what is built from those, and for no other table of the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_database_is_a_cause_only_while_it_is_not_read() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    for (table, built_from) in [
        ("clean.orders", &[raw][..]),
        ("raw.rates", &[]),
        ("raw.stock", &[]),
        ("raw.prices", &[]),
    ] {
        d.table(table, built_from).await?;
    }
    let lateness = d.monitor(d.lateness(), &[d.policy]).await?;
    let whole = |metric: &'static str, aggregation: &'static str| Reads {
        metric,
        aggregation,
        attributes: json!({ STORE_ID: d.store }),
        is_by_table: false,
    };

    let grew = whole("oneuptime.data.table.size_bytes", "Sum");
    let grew = d.over(d.monitor(grew, &[d.policy]).await?).await?;
    d.assert_pages(grew).await?;
    let of_store = DataOf {
        store: Some(d.store),
        ..DataOf::default()
    };
    assert_eq!(d.data_of(grew).await?, of_store);
    let late = d.late(lateness, "raw.rates").await?;
    d.assert_pages(late).await?;
    assert_eq!(d.data_of(late).await?.cause, None);

    // As if it were the one alert that stands for the tables of a check beyond the first fifty.
    let labels = Map::from_iter([(TABLE_KEY.to_string(), json!("raw.orders"))]);
    sqlx::query(r#"UPDATE "Alert" SET "rolledUpSeriesFingerprints" = $2 WHERE "_id" = $1"#)
        .bind(grew)
        .bind(json!([compute_series_fingerprint(&labels)]))
        .execute(&d.w.pool)
        .await?;
    let late = d.late(lateness, "raw.stock").await?;
    d.assert_pages(late).await?;
    let late = d.late(lateness, "clean.orders").await?;
    d.assert_caused_by(grew, late).await?;

    let unread = whole("oneuptime.data.table.schema_changes", "Count");
    let unread = d.over(d.monitor(unread, &[d.policy]).await?).await?;
    d.assert_pages(unread).await?;
    let late = d.late(lateness, "raw.prices").await?;
    d.assert_caused_by(unread, late).await?;
    Ok(())
}

/// Somebody has to hear of it: an alert whose cause paged nobody pages like any other, and says
/// so. After that nobody is paged for the same cause again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_pages_when_nobody_was_paged_for_its_cause() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    let clean = d.table("clean.orders", &[raw]).await?;
    d.table("raw.returns", &[raw]).await?;
    d.table("reports.revenue", &[clean]).await?;
    let quiet = d.monitor(d.lateness(), &[]).await?;
    let loud = d.monitor(d.lateness(), &[d.policy]).await?;

    let cause = d.late(quiet, "raw.orders").await?;
    assert!(d.w.runs(Kind::Alert, cause).await?.is_empty());
    // One that has nobody to page starts acknowledged all the same.
    let found = [("raw.returns", 300), ("raw.orders", 1_200)];
    let silent = the_one(&d.check(quiet, &found).await?)?;
    d.assert_caused_by(cause, silent).await?;

    let paged = d.late(loud, "clean.orders").await?;
    d.assert_pages(paged).await?;
    assert_eq!(d.data_of(paged).await?.cause, Some(cause));
    let said = d.cause_in_feed(paged).await?;
    assert!(
        matches!(&said[..], [once] if once.ends_with(PAGES_ITSELF)),
        "{said:?}"
    );

    let found = [("reports.revenue", 300), ("clean.orders", 1_200)];
    let last = the_one(&d.check(loud, &found).await?)?;
    d.assert_caused_by(cause, last).await?;
    assert_eq!(d.w.mail.people(), ["ada"]);
    Ok(())
}

/// The project's on-call rules page for the first alert, and for none that it caused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_call_rules_page_once_for_one_cause_too() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    d.table("clean.orders", &[raw]).await?;
    let (kind, critical) = (Kind::Alert, Severity::Critical);
    d.w.on_call_rule(kind, "Critical", "Right Away", critical, &[d.policy])
        .await?;
    let monitor = d.monitor(d.lateness(), &[]).await?;
    let late = [("clean.orders", 300), ("raw.orders", 900)];
    let opened = d.check(monitor, &late).await?.alerts_opened;
    assert_eq!(d.tables_of(&opened).await?, ["raw.orders", "clean.orders"]);
    d.assert_pages(opened[0]).await?;
    d.assert_caused_by(opened[0], opened[1]).await?;
    Ok(())
}

/// Whoever may read an alert reads its feed, and not all of them may read a private one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_cause_is_not_named() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.payroll", &[]).await?;
    d.table("clean.orders", &[raw]).await?;
    let monitor = d.monitor(d.lateness(), &[d.policy]).await?;
    let cause = d.late(monitor, "raw.payroll").await?;
    d.w.change("Alert", cause, json!({ "isPrivate": true }))
        .await?;
    let found = [("clean.orders", 300), ("raw.payroll", 1_200)];
    let late = the_one(&d.check(monitor, &found).await?)?;
    d.assert_caused_by(cause, late).await?;
    let said = format!("**Caused upstream.** A private alert{STARTED_ACKNOWLEDGED}");
    assert_eq!(d.cause_in_feed(late).await?, [said]);
    Ok(())
}

/// Whatever cannot be read of its data, an alert opens and pages.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_opens_and_pages_when_its_data_cannot_be_read() -> TestResult {
    let d = ou_testkit::or_skip!(Warehouse::new().await?);
    let raw = d.table("raw.orders", &[]).await?;
    let clean = d.table("clean.orders", &[raw]).await?;
    d.table("raw.returns", &[raw]).await?;
    d.table("reports.revenue", &[clean]).await?;
    d.owned_by(BOB, "DataStore", d.store).await?;
    let monitor = d.monitor(d.lateness(), &[d.policy]).await?;
    let cause = d.late(monitor, "raw.orders").await?;
    d.assert_pages(cause).await?;

    sqlx::query(r#"ALTER TABLE "DataAssetLineage" RENAME TO "DataAssetLineageAway""#)
        .execute(&d.w.pool)
        .await?;
    let late = d.late(monitor, "clean.orders").await?;
    d.assert_pages(late).await?;
    let without_cause = DataOf {
        table: Some(clean),
        store: Some(d.store),
        ..DataOf::default()
    };
    assert_eq!(d.data_of(late).await?, without_cause);
    assert_eq!(d.owners(late).await?, [(BOB, true)]);

    sqlx::query(r#"ALTER TABLE "DataAsset" RENAME TO "DataAssetAway""#)
        .execute(&d.w.pool)
        .await?;
    let late = [("reports.revenue", 300), ("raw.returns", 600)];
    let opened = d.check(monitor, &late).await?.alerts_opened;
    assert_eq!(
        d.tables_of(&opened).await?,
        ["reports.revenue", "raw.returns"]
    );
    for alert in opened {
        d.assert_pages(alert).await?;
    }
    Ok(())
}
