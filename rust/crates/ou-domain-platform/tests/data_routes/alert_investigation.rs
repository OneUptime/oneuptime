//! What the investigation of an alert about data is told of that data before its first question
//! (#18162), on PostgreSQL and ClickHouse: the runs of the pipelines that write its table, what
//! else writes it and what was changed of that, and what the table is built from; and nothing of
//! what an owner or a label sets apart from somebody who may see the alert.

use crate::common::TestResult;
use crate::support::Platform;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, ClickHouseConfig,
};
use ou_db_pg::read_audience_reader::{for_subject, ReadAudienceOptions, ReadAudienceSubject};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::alert_investigation::{describe, Reads};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// A project with one database, and the moment its alerts are investigated.
struct Warehouse {
    platform: Platform,
    service: PgService,
    now: DateTime<Utc>,
    store: Uuid,
}

/// raw.orders, late, is read into staging.orders; the pipeline dbt_build builds
/// analytics.daily_revenue from that, late too; and marts.revenue is built from it.
struct Orders {
    raw: Uuid,
    staging: Uuid,
    revenue: Uuid,
    marts: Uuid,
    build: Uuid,
}

impl Warehouse {
    async fn open() -> TestResult<Option<Self>> {
        let Some(platform) = Platform::start(None).await? else {
            return Ok(None);
        };
        let executor = SqlxPgExecutor::new(platform.pool.clone(), None);
        let now = Utc.with_ymd_and_hms(2026, 11, 10, 12, 0, 0).single();
        let warehouse = Self {
            service: PgService::new(Arc::new(executor), PgServiceConfig::default()),
            platform,
            now: now.ok_or("there is no such moment")?,
            store: Uuid::new_v4(),
        };
        let store = warehouse.store;
        warehouse
            .run(&format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Warehouse', 'manual:wh', 'PostgreSQL')"#
            ))
            .await?;
        warehouse
            .run(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                    VALUES ('{project}', 1, '{project}', 'Identified', '#ff0000', 1, true, false, false)"##,
            )
            .await?;
        warehouse
            .run(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ('{project}', 1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##,
            )
            .await?;
        Ok(Some(warehouse))
    }

    async fn run(&self, statement: &str) -> TestResult {
        self.platform.run(&[statement]).await
    }

    fn ago(&self, minutes: i64) -> String {
        (self.now - Duration::minutes(minutes)).to_rfc3339()
    }

    /// A table that changes every hour, and last did so this many minutes ago.
    async fn table(&self, key: &str, minutes: i64) -> TestResult<Uuid> {
        let (table, store) = (Uuid::new_v4(), self.store);
        let (schema, name) = key.split_once('.').ok_or("a table without its schema")?;
        let changed = self.ago(minutes);
        self.run(&format!(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                        "schemaName", "name", "updateIntervalInSeconds", "lastChangedAt",
                                        "lastCollectedAt")
               VALUES ('{table}', 1, '{{project}}', '{store}', 'Warehouse', '{key}',
                       '{schema}', '{name}', 3600, '{changed}', '{changed}')"#
        ))
        .await?;
        Ok(table)
    }

    /// A pipeline that runs every hour, for ten minutes.
    async fn pipeline(&self, name: &str) -> TestResult<Uuid> {
        let pipeline = Uuid::new_v4();
        self.run(&format!(
            r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey",
                                           "expectedRunIntervalInSeconds", "typicalRunDurationInSeconds")
               VALUES ('{pipeline}', 1, '{{project}}', 'airflow', '{name}', 'airflow/{name}', 3600, 600)"#
        ))
        .await?;
        Ok(pipeline)
    }

    /// The last run of `pipeline` so far, this many hours ago.
    async fn ran(
        &self,
        pipeline: Uuid,
        hours: i64,
        seconds: i32,
        error: Option<&str>,
    ) -> TestResult {
        let started = self.ago(hours * 60);
        let state = if error.is_some() { "FAIL" } else { "COMPLETE" };
        let error = error.map_or("NULL".to_string(), |error| format!("'{error}'"));
        self.run(&format!(
            r#"INSERT INTO "DataPipelineRun" ("version", "projectId", "dataPipelineId", "runId", "state", "startedAt",
                                              "durationInSeconds", "errorMessage")
               VALUES (1, '{{project}}', '{pipeline}', 'run-{hours}', '{state}', '{started}', {seconds}, {error})"#
        ))
        .await?;
        self.run(&format!(
            r#"UPDATE "DataPipeline" SET "lastRunState" = '{state}', "lastRunStartedAt" = '{started}',
                      "lastErrorMessage" = {error}
               WHERE "_id" = '{pipeline}'"#
        ))
        .await
    }

    /// `to` is built `from` a table or from outside, by a run of `pipeline` or by a query.
    async fn built(&self, from: Option<Uuid>, to: Uuid, pipeline: Option<Uuid>) -> TestResult {
        let id = |id: Option<Uuid>| id.map_or("NULL".to_string(), |id| format!("'{id}'"));
        let source = if pipeline.is_some() {
            "Pipeline"
        } else {
            "Query History"
        };
        let (from, pipeline, seen) = (id(from), id(pipeline), self.ago(60));
        self.run(&format!(
            r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                               "dataPipelineId", "edgeKey", "source", "firstSeenAt", "lastSeenAt")
               VALUES (1, '{{project}}', {from}, '{to}', {pipeline}, '{}', '{source}', '{seen}', '{seen}')"#,
            Uuid::new_v4()
        ))
        .await
    }

    async fn orders(&self) -> TestResult<Orders> {
        let orders = Orders {
            raw: self.table("raw.orders", 24 * 60).await?,
            staging: self.table("staging.orders", 30).await?,
            revenue: self.table("analytics.daily_revenue", 24 * 60).await?,
            marts: self.table("marts.revenue", 30).await?,
            build: self.pipeline("dbt_build").await?,
        };
        self.built(Some(orders.raw), orders.staging, None).await?;
        let build = Some(orders.build);
        self.built(Some(orders.staging), orders.revenue, build)
            .await?;
        self.built(Some(orders.revenue), orders.marts, None).await?;
        self.ran(orders.build, 30, 600, None).await?;
        self.ran(orders.build, 20, 600, None).await?;
        let error = "relation\n staging.orders  does not exist";
        self.ran(orders.build, 5, 90, Some(error)).await?;
        Ok(orders)
    }

    /// A service that was seen writing `table` an hour ago.
    async fn writer(&self, name: &str, table: Uuid, calls: &str, failed: &str) -> TestResult<Uuid> {
        let (service, store, seen) = (Uuid::new_v4(), self.store, self.ago(60));
        self.run(&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{service}', 1, '{{project}}', '{name}', '{name}')"#
        ))
        .await?;
        self.run(&format!(
            r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
                                             "serviceName", "accessKind", "usageKey", "callCount", "errorCount",
                                             "firstSeenAt", "lastSeenAt")
               VALUES (1, '{{project}}', '{table}', '{store}', '{service}', '{name}', 'Write', '{service}:Write',
                       {calls}, {failed}, '{seen}', '{seen}')"#
        ))
        .await?;
        Ok(service)
    }

    /// The alert ALT-`number`, opened this many hours ago, about the record that `about` names in
    /// its column.
    async fn alert(
        &self,
        number: u32,
        title: &str,
        hours: i64,
        about: (&str, Uuid),
        cause: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let (alert, opened, (column, record)) = (Uuid::new_v4(), self.ago(hours * 60), about);
        self.run(&format!(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                    "currentAlertStateId", "alertSeverityId", "createdAt")
               VALUES ('{alert}', 1, '{{project}}', '{title}', 'ALT-{number}', '{{project}}', '{{project}}',
                       '{opened}')"#
        ))
        .await?;
        let cause = cause.map_or("NULL".to_string(), |cause| format!("'{cause}'"));
        self.run(&format!(
            r#"INSERT INTO "DataAlert" ("version", "projectId", "alertId", "{column}", "causeAlertId")
               VALUES (1, '{{project}}', '{alert}', '{record}', {cause})"#
        ))
        .await?;
        Ok(alert)
    }

    /// The team Finance and the label Payroll: what the one owns or carries the other is set apart.
    async fn finance(&self) -> TestResult<(Uuid, Uuid)> {
        let (team, label) = (Uuid::new_v4(), Uuid::new_v4());
        for statement in [
            format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team}', 1, '{{project}}', 'Finance', 'finance')"#
            ),
            format!(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                    VALUES ('{label}', 1, '{{project}}', 'Payroll', 'payroll', '#000000')"##
            ),
        ] {
            self.run(&statement).await?;
        }
        Ok((team, label))
    }

    /// `team` owns the `record` of the kind that `owned` names: `DataAsset`, `Service`.
    async fn owns(&self, team: Uuid, owned: &str, record: Uuid) -> TestResult {
        let mut column = owned.to_string();
        column[..1].make_ascii_lowercase();
        self.run(&format!(
            r#"INSERT INTO "{owned}OwnerTeam" ("version", "projectId", "teamId", "{column}Id")
               VALUES (1, '{{project}}', '{team}', '{record}')"#
        ))
        .await
    }

    /// From now on `team` has `permission` for the records that carry `label` alone; without one,
    /// for those that it owns.
    async fn may(&self, team: Uuid, permission: &str, label: Option<Uuid>) -> TestResult {
        let grant = Uuid::new_v4();
        let scope = if label.is_some() { "All" } else { "Owned" };
        self.run(&format!(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope",
                                             "isBlockPermission")
               VALUES ('{grant}', 1, '{{project}}', '{team}', '{permission}', '{scope}', false)"#
        ))
        .await?;
        let Some(label) = label else {
            return Ok(());
        };
        self.run(&format!(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{grant}', '{label}')"#
        ))
        .await
    }

    async fn make_private(&self, alert: Uuid) -> TestResult {
        let private = r#"UPDATE "Alert" SET "isPrivate" = true WHERE "_id" = "#;
        self.run(&format!("{private}'{alert}'")).await
    }

    /// What the investigation of `alert` is told, for everyone who may see the alert now.
    async fn told(&self, alert: Uuid, clickhouse: &ClickHouseClient) -> TestResult<String> {
        let subject = ReadAudienceSubject {
            project_id: Uuid::parse_str(self.platform.project)?,
            alert_id: Some(alert),
            ..ReadAudienceSubject::default()
        };
        let pool = &self.platform.pool;
        let audience = for_subject(pool, &subject, ReadAudienceOptions::default()).await?;
        let reads = Reads {
            service: &self.service,
            pool,
            clickhouse,
        };
        Ok(describe(reads, &audience, alert, self.now).await?)
    }
}

/// Telemetry that cannot be read.
fn away() -> TestResult<ClickHouseClient> {
    let config = ClickHouseConfig::new("http://127.0.0.1:1");
    Ok(ClickHouseClient::new(config)?)
}

/// A line of `text` begins with each of `lines`, in their order.
fn assert_tells(text: &str, lines: &[&str]) {
    let mut rest = text.lines();
    for line in lines {
        assert!(
            rest.any(|told| told.starts_with(line)),
            "{line}\nis not in its place in:\n{text}"
        );
    }
}

fn assert_does_not_name(text: &str, names: &[&str]) {
    for name in names {
        assert!(!text.contains(name), "{name} is in:\n{text}");
    }
}

#[tokio::test]
async fn a_late_table_is_investigated_from_its_failed_run_its_writers_and_the_late_table_upstream(
) -> TestResult {
    let (_telemetry, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let warehouse = ou_testkit::or_skip!(Warehouse::open().await?);
    let orders = warehouse.orders().await?;
    let writer = warehouse
        .writer("orders-api", orders.revenue, "120", "3")
        .await?;
    let elsewhere = warehouse
        .writer("billing-api", orders.staging, "40", "0")
        .await?;
    // The deploy before the alert is told; what came long after it, and another service's, is not.
    let mut changes = String::new();
    for (title, of, minutes) in [
        ("orders-api v1.4.2", writer, 180),
        ("orders-api v1.5.0", writer, 30),
        ("billing-api v7", elsewhere, 180),
    ] {
        let at = warehouse.now - Duration::minutes(minutes);
        let change = json!({
            "_id": Uuid::new_v4(), "projectId": warehouse.platform.project,
            "primaryEntityId": of, "primaryEntityType": "Service",
            "time": format_clickhouse_datetime64(at), "eventType": "deployment", "title": title,
            "description": null, "attributes": {}, "attributeKeys": [],
            "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
            "createdAt": format_clickhouse_datetime(at),
        });
        changes.push_str(&format!("{change}\n"));
    }
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", changes.as_bytes())
        .await?;
    for (minutes, said) in [
        (240, "Column **customer_id** was removed."),
        (40 * 60, "Column **note** was removed."),
    ] {
        let (table, at) = (orders.revenue, warehouse.ago(minutes));
        warehouse
            .run(&format!(
                r##"INSERT INTO "DataAssetFeed" ("version", "projectId", "dataAssetId", "feedInfoInMarkdown",
                                                 "dataAssetFeedEventType", "displayColor", "postedAt")
                    VALUES (1, '{{project}}', '{table}', '{said}', 'ColumnRemoved', '#3b82f6', '{at}')"##
            ))
            .await?;
    }
    let cause = warehouse
        .alert(
            1,
            "raw.orders is late",
            6,
            ("dataAssetId", orders.raw),
            None,
        )
        .await?;
    let about = ("dataAssetId", orders.revenue);
    let alert = warehouse
        .alert(2, "daily_revenue is late", 2, about, Some(cause))
        .await?;

    let told = warehouse.told(alert, &clickhouse).await?;
    assert_tells(
        &told,
        &[
            "## Data Observability: this is a data alert",
            "A data alert is most often explained by what is next to it: ",
            "- The tables, pipelines and services named below are the ones everyone who may see this alert may read: ",
            "- This alert is a consequence of ALT-1 \"raw.orders is late\" (Identified), opened 6 hours ago (2026-11-10T06:00:00.000Z), on what this table is built from: investigate that one first.",
            "- The table: analytics.daily_revenue (Warehouse) is late by 22 hours: it last changed 24 hours ago; it usually changes every hour. Open alerts: ALT-2 daily_revenue is late (Identified).",
            "- Services seen writing this table, from their database spans in the last hour they were read:",
            "  - orders-api: 120 writes, 3 of them failed; last seen 1 hour ago (2026-11-10T11:00:00.000Z).",
            "- Deploys and other changes of those services from the day before the alert to the hour after, newest first:",
            "  - deployment of orders-api: \"orders-api v1.4.2\", 3 hours ago (2026-11-10T09:00:00.000Z).",
            "- Its lineage (the tables it is built from, and the tables built from it), 3 steps each way:",
            "  Upstream, what it is built from: 2 tables, 1 with a problem.",
            "  - raw.orders, 2 steps up, through staging.orders: late by 22 hours; 1 open alert.",
            "  The rest, nearest first: staging.orders (1 step up, fresh).",
            "  Downstream, what is built from it: 1 table, none with a problem.",
            "- The alert this one is a consequence of is on raw.orders, 2 steps up, through staging.orders: start there.",
            "- Its columns changed 4 hours ago (2026-11-10T08:00:00.000Z): Column **customer_id** was removed.",
            "- The pipeline airflow/dbt_build writes this table (it usually runs every 1 hour, and a run usually takes 10 minutes). Its runs since the day before the alert, newest first:",
            "  - FAIL, started 5 hours ago (2026-11-10T07:00:00.000Z), took 2 minutes, error: relation staging.orders does not exist",
            "  - COMPLETE, started 20 hours ago (2026-11-09T16:00:00.000Z), took 10 minutes",
        ],
    );
    assert_does_not_name(&told, &["billing-api", "v1.5.0", "**note**"]);
    assert_eq!(told.matches("  - COMPLETE, ").count(), 1, "{told}");

    // The pipeline has not come for two days, and what writes the table was not changed.
    let quiet = warehouse
        .writer("importer", orders.revenue, "NULL", "NULL")
        .await?;
    let (build, last) = (orders.build, warehouse.ago(40 * 60));
    for statement in [
        format!(r#"DELETE FROM "DataPipelineRun" WHERE "dataPipelineId" = '{build}'"#),
        format!(
            r#"UPDATE "DataPipeline" SET "lastRunStartedAt" = '{last}' WHERE "_id" = '{build}'"#
        ),
        format!(r#"DELETE FROM "DataAssetUsage" WHERE "serviceId" <> '{quiet}'"#),
    ] {
        warehouse.run(&statement).await?;
    }
    assert_tells(
        &warehouse.told(alert, &clickhouse).await?,
        &[
            "  - importer: 0 writes, 0 of them failed; last seen 1 hour ago (2026-11-10T11:00:00.000Z).",
            "- No deploy or other change of those services was recorded from the day before the alert to the hour after.",
            "- The pipeline airflow/dbt_build writes this table; it has not run since the day before the alert (its last run started 40 hours ago (2026-11-08T20:00:00.000Z)), though it usually runs every 1 hour, and a run usually takes 10 minutes. A missing run is a likely cause.",
        ],
    );

    // That the deploys could not be read is said, and the rest is told.
    let told = warehouse.told(alert, &away()?).await?;
    assert_tells(
        &told,
        &[
            "  - importer: 0 writes",
            "- The deploys and other changes of those services could not be read, so whether one changed from the day before the alert to the hour after is not known.",
            "- Its lineage ",
            "- The pipeline airflow/dbt_build writes this table; it has not run",
        ],
    );
    assert_does_not_name(&told, &["No deploy"]);
    Ok(())
}

#[tokio::test]
async fn what_an_owner_or_a_label_sets_apart_from_a_reader_is_neither_named_nor_counted(
) -> TestResult {
    let warehouse = ou_testkit::or_skip!(Warehouse::open().await?);
    let orders = warehouse.orders().await?;
    let salaries = warehouse.table("hr.salaries", 24 * 60).await?;
    let rates = warehouse.table("pay.rates", 24 * 60).await?;
    let extract = warehouse.pipeline("hr_extract").await?;
    let sync = warehouse.pipeline("payroll_sync").await?;
    warehouse
        .built(Some(salaries), orders.revenue, Some(extract))
        .await?;
    warehouse.built(Some(rates), orders.revenue, None).await?;
    warehouse.built(None, orders.revenue, Some(sync)).await?;
    for pipeline in [extract, sync] {
        let error = Some("permission denied for payroll");
        warehouse.ran(pipeline, 4, 60, error).await?;
    }
    warehouse
        .writer("orders-api", orders.revenue, "120", "0")
        .await?;
    let portal = warehouse
        .writer("hr-portal", orders.revenue, "7", "7")
        .await?;
    let payroll = warehouse
        .writer("payroll-api", orders.revenue, "5", "0")
        .await?;
    let cause = warehouse
        .alert(
            1,
            "Secret load is late",
            6,
            ("dataAssetId", orders.raw),
            None,
        )
        .await?;
    let about = ("dataAssetId", orders.revenue);
    let alert = warehouse
        .alert(2, "daily_revenue is late", 2, about, Some(cause))
        .await?;
    let about = ("dataAssetId", orders.marts);
    let caused = warehouse
        .alert(3, "Secret report is late", 1, about, Some(alert))
        .await?;
    let (team, label) = warehouse.finance().await?;
    for (owned, record) in [
        ("DataAsset", salaries),
        ("DataAsset", rates),
        ("DataAsset", orders.revenue),
        ("DataPipeline", sync),
        ("Service", portal),
    ] {
        warehouse.owns(team, owned, record).await?;
    }
    warehouse
        .run(&format!(
            r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{payroll}', '{label}')"#
        ))
        .await?;
    let apart = [
        "hr.salaries",
        "pay.rates",
        "hr_extract",
        "payroll",
        "payroll-api",
        "hr-portal",
    ];
    let secrets = ["Secret load", "Secret report", "ALT-1", "ALT-3"];

    // Every role of the project reads all of it.
    let telemetry = away()?;
    let told = warehouse.told(alert, &telemetry).await?;
    assert_tells(
        &told,
        &["  Upstream, what it is built from: 4 tables, 3 with a problem."],
    );
    for name in apart.iter().chain(&secrets[..1]) {
        assert!(told.contains(name), "{name} is not in:\n{told}");
    }

    // Now a role reads only what its team owns, and another what carries its label; and the alerts
    // around this one are private.
    for alert in [cause, caused] {
        warehouse.make_private(alert).await?;
    }
    warehouse.may(team, "ReadService", Some(label)).await?;
    for permission in ["ReadDataAsset", "ReadDataPipeline", "ReadService"] {
        warehouse.may(team, permission, None).await?;
    }
    let told = warehouse.told(alert, &telemetry).await?;
    assert_does_not_name(&told, &apart);
    assert_does_not_name(&told, &secrets);
    assert_does_not_name(&told, &["start there", "raised as a consequence"]);
    // The alert's own table is set apart too: whoever may see the alert is told of it.
    assert_tells(
        &told,
        &[
            "- This alert is a consequence of a private alert, open on what this table is built from. Only its owners may see it, so it is not named here.",
            "- The table: analytics.daily_revenue (Warehouse) is late by 22 hours",
            "  - orders-api: 120 writes, 0 of them failed",
            "  Upstream, what it is built from: 2 tables, 1 with a problem.",
            "- The pipeline airflow/dbt_build writes this table",
            "  - FAIL, started 5 hours ago",
        ],
    );
    assert_eq!(told.matches("- The pipeline ").count(), 1, "{told}");
    Ok(())
}

/// Whoever may see an alert reads on it which table or pipeline it is about: that one is told
/// whatever sets it apart, and nothing else that is set apart.
#[tokio::test]
async fn an_alert_on_what_is_set_apart_itself_is_told_its_lineage_and_its_runs() -> TestResult {
    let warehouse = ou_testkit::or_skip!(Warehouse::open().await?);
    let telemetry = away()?;
    // hr.salaries is read into analytics.daily_revenue, both in the database Ledger, and
    // payroll_sync builds marts.revenue from it and staging.orders.
    let orders = warehouse.orders().await?;
    let salaries = warehouse.table("hr.salaries", 24 * 60).await?;
    let ledger = Uuid::new_v4();
    let revenue = orders.revenue;
    for statement in [
        format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
               VALUES ('{ledger}', 1, '{{project}}', 'Ledger', 'manual:ledger', 'PostgreSQL')"#
        ),
        format!(
            r#"UPDATE "DataAsset" SET "dataStoreId" = '{ledger}', "dataStoreName" = 'Ledger'
               WHERE "_id" IN ('{salaries}', '{revenue}')"#
        ),
    ] {
        warehouse.run(&statement).await?;
    }
    let sync = warehouse.pipeline("payroll_sync").await?;
    warehouse.ran(sync, 4, 60, None).await?;
    for (from, to, pipeline) in [
        (salaries, revenue, None),
        (salaries, orders.marts, Some(sync)),
        (orders.staging, orders.marts, Some(sync)),
    ] {
        warehouse.built(Some(from), to, pipeline).await?;
    }
    let about = ("dataAssetId", revenue);
    let late = warehouse.alert(1, "Late", 2, about, None).await?;
    let about = ("dataPipelineId", sync);
    let missing = warehouse.alert(2, "Missing", 2, about, None).await?;

    // Every role of the project reads all of it.
    let told = warehouse.told(late, &telemetry).await?;
    let upstream = "  Upstream, what it is built from: 3 tables, 2 with a problem.";
    assert_tells(&told, &[upstream, "  - hr.salaries, 1 step up"]);
    let told = warehouse.told(missing, &telemetry).await?;
    let upstream = "  Upstream, what it reads: 2 tables, 1 with a problem.";
    assert_tells(&told, &[upstream, "  - hr.salaries (Ledger), 1 step up"]);

    // A role reads only what its team owns; or, of the tables, only those of the databases that
    // carry its label: a table's own labels set nothing apart, and a pipeline has none.
    let (team, label) = warehouse.finance().await?;
    let apart_by_label = format!(
        r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{ledger}', '{label}')"#
    );
    for by_label in [false, true] {
        if by_label {
            for table in [
                "TeamPermission",
                "DataAssetOwnerTeam",
                "DataPipelineOwnerTeam",
            ] {
                warehouse.run(&format!(r#"DELETE FROM "{table}""#)).await?;
            }
            warehouse.run(&apart_by_label).await?;
            warehouse.may(team, "ReadDataAsset", Some(label)).await?;
        } else {
            warehouse.owns(team, "DataAsset", salaries).await?;
            warehouse.owns(team, "DataAsset", revenue).await?;
            warehouse.owns(team, "DataPipeline", sync).await?;
            warehouse.may(team, "ReadDataAsset", None).await?;
            warehouse.may(team, "ReadDataPipeline", None).await?;
        }
        let told = warehouse.told(late, &telemetry).await?;
        assert_tells(
            &told,
            &[
                "- The table: analytics.daily_revenue (Ledger) is late by 22 hours",
                "- Its lineage (the tables it is built from, and the tables built from it), ",
                "  Upstream, what it is built from: 2 tables, 1 with a problem.",
                "  - raw.orders (Warehouse), 2 steps up, through staging.orders: late by 22 hours",
                "  Downstream, what is built from it: 1 table, none with a problem.",
                "- The pipeline airflow/dbt_build writes this table",
                "  - FAIL, started 5 hours ago",
            ],
        );
        assert_does_not_name(&told, &["hr.salaries"]);
        let told = warehouse.told(missing, &telemetry).await?;
        assert_tells(
            &told,
            &[
                "- This alert is about the pipeline airflow/payroll_sync ",
                "  - COMPLETE, started 4 hours ago (2026-11-10T08:00:00.000Z), took 1 minute",
                "- The pipeline's lineage (the tables it reads, and the tables it writes and what is built from them), ",
                "  Upstream, what it reads: 1 table, none with a problem.",
                "  Downstream, what it writes and what is built from that: 1 table, none with a problem.",
            ],
        );
        assert_does_not_name(&told, &["hr.salaries", "daily_revenue", "Ledger"]);
    }
    Ok(())
}

#[tokio::test]
async fn an_alert_on_a_pipeline_is_told_its_runs_and_a_check_on_a_column_where_the_column_comes_from(
) -> TestResult {
    let warehouse = ou_testkit::or_skip!(Warehouse::open().await?);
    let telemetry = away()?;
    let orders = warehouse.orders().await?;
    warehouse
        .writer("orders-api", orders.revenue, "120", "3")
        .await?;
    let about = ("dataPipelineId", orders.build);
    let alert = warehouse
        .alert(1, "dbt_build failed", 2, about, None)
        .await?;
    let told = warehouse.told(alert, &telemetry).await?;
    assert_tells(
        &told,
        &[
            "- This alert is about the pipeline airflow/dbt_build (it usually runs every 1 hour, and a run usually takes 10 minutes). Its runs since the day before the alert, newest first:",
            "  - FAIL, started 5 hours ago (2026-11-10T07:00:00.000Z), took 2 minutes, error: relation staging.orders does not exist",
            "- The pipeline's lineage (the tables it reads, and the tables it writes and what is built from them), 1 step each way:",
            "  Upstream, what it reads: 1 table, none with a problem.",
            "  Downstream, what it writes and what is built from that: 1 table, 1 with a problem.",
        ],
    );
    assert_does_not_name(&told, &["- The table: ", "orders-api", "could not be read"]);

    // One that is a consequence of an alert on what the pipeline reads.
    let about = ("dataAssetId", orders.staging);
    let cause = warehouse
        .alert(2, "staging.orders is late", 3, about, None)
        .await?;
    let about = ("dataPipelineId", orders.build);
    let alert = warehouse
        .alert(3, "dbt_build is late", 2, about, Some(cause))
        .await?;
    assert_tells(
        &warehouse.told(alert, &telemetry).await?,
        &["- This alert is a consequence of ALT-2 \"staging.orders is late\" (Identified), opened 3 hours ago (2026-11-10T09:00:00.000Z), on what this pipeline reads: investigate that one first."],
    );

    // An alert from a check on the column customer_id.
    let about = ("dataAssetId", orders.revenue);
    let alert = warehouse
        .alert(4, "customer_id is empty", 2, about, None)
        .await?;
    let columns = |from: &str, to: &str| {
        json!([{ "upstreamColumn": from, "downstreamColumn": to }]).to_string()
    };
    for (from, columns) in [
        (orders.raw, columns("cust_id", "customer_id")),
        (orders.staging, columns("customer_id", "customer_id")),
        (orders.revenue, columns("customer_id", "buyer_id")),
    ] {
        warehouse
            .run(&format!(
                r#"UPDATE "DataAssetLineage" SET "columnMappings" = '{columns}' WHERE "upstreamDataAssetId" = '{from}'"#
            ))
            .await?;
    }
    let table = orders.revenue;
    for statement in [
        r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
            VALUES ('{project}', 1, '{project}', 'Operational', 'operational', '#00ff00', 1)"##
            .to_string(),
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                  "currentMonitorStatusId")
           VALUES ('{project}', 1, '{project}', 'Customers', 'customers', 'Metrics', '{project}')"#
            .to_string(),
        format!(
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataAssetId", "name", "checkType", "columnName",
                                        "monitorId")
               VALUES (1, '{{project}}', '{table}', 'Customers are known', 'dbt Test', 'customer_id', '{{project}}')"#
        ),
        format!(r#"UPDATE "Alert" SET "monitorId" = '{{project}}' WHERE "_id" = '{alert}'"#),
    ] {
        warehouse.run(&statement).await?;
    }
    assert_tells(
        &warehouse.told(alert, &telemetry).await?,
        &[
            "- Its lineage ",
            "- The check behind this alert reads the column customer_id. Followed up and down its lineage, as the lineage's sources name its columns:",
            "  Where it comes from: customer_id of staging.orders, 1 step up; cust_id of raw.orders, 2 steps up.",
            "  Where it goes: buyer_id of marts.revenue, 1 step down.",
            "- The pipeline airflow/dbt_build writes this table",
        ],
    );

    // A whole database has no lineage of its own.
    let about = ("dataStoreId", warehouse.store);
    let alert = warehouse
        .alert(5, "Warehouse cannot be read", 2, about, None)
        .await?;
    let told = warehouse.told(alert, &telemetry).await?;
    assert_tells(&told, &["## Data Observability: this is a data alert"]);
    assert_eq!(
        told.lines().filter(|line| line.starts_with("- ")).count(),
        1
    );
    // An alert about no data.
    warehouse.run(r#"DELETE FROM "DataAlert""#).await?;
    assert_eq!(warehouse.told(alert, &telemetry).await?, "");
    Ok(())
}
