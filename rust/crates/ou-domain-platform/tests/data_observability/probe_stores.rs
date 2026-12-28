//! A database only a customer's probe reaches (#17693): what its probe is handed of it, and what
//! becomes of the report the probe sends - the same as of a Database Agent's.

use crate::support::{database, project, run, RecordingWriter, TestResult};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_database_agent::work::{DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::database_agents::{
    accept_result, AgentCollectContext, AuthenticatedDatabaseAgent, DATABASE_SERVER_RESOURCE_TYPE,
    NOT_A_SNAPSHOT, NO_DATABASE_NAMED, STORE_NOT_FOUND,
};
use ou_domain_platform::data_observability::probe_collections::{
    accept_probe_result, hand_out_work_to_probe, next_collection_due_at,
};
use ou_domain_platform::data_observability::table_health::query_history_lookback_in_seconds;
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A project with a custom probe and a database server whose Database Agent reads it.
struct Shop {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    cache: LocalCacheBackend,
    writer: RecordingWriter,
    project: Uuid,
    probe: Uuid,
    server: Uuid,
}

impl Shop {
    async fn open() -> TestResult<Option<Self>> {
        let Some((database, pool)) = database().await? else {
            return Ok(None);
        };
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let shop = Self {
            _database: database,
            pool,
            service: Arc::new(service),
            cache: LocalCacheBackend::new(16),
            writer: RecordingWriter::default(),
            project: Uuid::new_v4(),
            probe: Uuid::new_v4(),
            server: Uuid::new_v4(),
        };
        project(&shop.pool, shop.project).await?;
        shop.probe_named(shop.probe, "Office", shop.project).await?;
        shop.run(&format!(
            r#"INSERT INTO "DatabaseServer" (_id, version, "projectId", name, slug, "databaseIdentifier", "dbSystem")
               VALUES ('{}', 1, '{}', 'pg-1', 'pg-1', 'pg-1', 'postgresql')"#,
            shop.server, shop.project
        ))
        .await?;
        Ok(Some(shop))
    }

    async fn probe_named(&self, id: Uuid, name: &str, project: Uuid) -> TestResult {
        self.run(&format!(
            r#"INSERT INTO "Probe" (_id, version, "projectId", name, slug, key, "probeVersion")
               VALUES ('{id}', 1, '{project}', '{name}', '{id}', 'key-{id}', '18.8.0')"#
        ))
        .await
    }

    async fn run(&self, sql: &str) -> TestResult {
        Ok(run(&self.pool, sql).await?)
    }

    fn context(&self) -> AgentCollectContext<'_> {
        AgentCollectContext {
            pool: &self.pool,
            service: &self.service,
            cache: &self.cache,
            writer: &self.writer,
            watched_tables: &NoWatchedTableLimit,
        }
    }

    /// A database of `kind` that the project's probe reads.
    async fn store(&self, kind: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.run(&format!(
            r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind, provider,
                                        "scanProbeId", "probeConnectionVariable")
               VALUES ('{id}', 1, '{}', 'Orders', 'manual:{id}', '{kind}', 'self-managed',
                       '{}', 'ORDERS_DATABASE')"#,
            self.project, self.probe
        ))
        .await?;
        Ok(id)
    }

    async fn table(&self, store: Uuid, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.run(&format!(
            r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey", "schemaName", name)
               VALUES ('{id}', 1, '{}', '{store}', 'public.{name}', 'public', '{name}')"#,
            self.project
        ))
        .await?;
        Ok(id)
    }

    /// An hourly row count of `table`, due now.
    async fn check(&self, store: Uuid, table: Uuid, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.run(&format!(
            r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataStoreId", "dataAssetId", name, "checkType")
               VALUES ('{id}', 1, '{}', '{store}', '{table}', '{name}', 'Row Count')"#,
            self.project
        ))
        .await?;
        Ok(id)
    }

    async fn handed_out(&self) -> TestResult<Vec<Value>> {
        Ok(hand_out_work_to_probe(&self.context(), self.probe, Utc::now()).await?)
    }

    async fn read<T>(&self, sql: &str) -> TestResult<T>
    where
        T: Send + Unpin + sqlx::Type<sqlx::Postgres> + for<'r> sqlx::Decode<'r, sqlx::Postgres>,
    {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await?)
    }

    /// What is known of `store` now: its page, its tables, their timelines, what feeds what and
    /// its checks, without the ids and times of the records.
    async fn known(&self, store: Uuid) -> TestResult<Value> {
        self.read(&format!(
            r#"SELECT jsonb_build_object(
                 'page', (SELECT jsonb_build_array("tableHealthStatus", "tableHealthMessage",
                                                   "tableHealthAssetCount", "tableHealthTarget")
                          FROM "DataStore" WHERE _id = '{store}'),
                 'tables', (SELECT jsonb_agg(jsonb_build_array("assetKey", "assetKind", "rowCount",
                                                               "sizeInBytes", "isDropped", columns)
                                             ORDER BY "assetKey")
                            FROM "DataAsset" WHERE "dataStoreId" = '{store}'),
                 'timeline', (SELECT jsonb_agg(jsonb_build_array(a."assetKey", f."dataAssetFeedEventType",
                                                                 f."feedInfoInMarkdown")
                                               ORDER BY a."assetKey", f."postedAt", f."feedInfoInMarkdown")
                              FROM "DataAssetFeed" f JOIN "DataAsset" a ON a._id = f."dataAssetId"
                              WHERE a."dataStoreId" = '{store}'),
                 'lineage', (SELECT jsonb_agg(jsonb_build_array(u."assetKey", d."assetKey", l.source))
                             FROM "DataAssetLineage" l
                             JOIN "DataAsset" u ON u._id = l."upstreamDataAssetId"
                             JOIN "DataAsset" d ON d._id = l."downstreamDataAssetId"
                             WHERE d."dataStoreId" = '{store}'),
                 'checks', (SELECT jsonb_agg(jsonb_build_array(name, "lastRunStatus", "lastRunMessage",
                                                               "lastValue")
                                             ORDER BY name)
                            FROM "DataCheck" WHERE "dataStoreId" = '{store}'))"#
        ))
        .await
    }

    /// The values written of `store`'s tables and checks that no clock changes.
    fn measured(&self, store: Uuid) -> Vec<String> {
        let store = store.to_string();
        self.writer
            .rows()
            .iter()
            .filter(|row| row["primaryEntityId"] == store.as_str())
            .filter(|row| {
                row["name"]
                    .as_str()
                    .is_some_and(|name| !name.contains("seconds"))
            })
            .map(|row| {
                format!(
                    "{} {} = {}",
                    row["attributes"]["oneuptime.data.table.key"]
                        .as_str()
                        .unwrap_or_default(),
                    row["name"].as_str().unwrap_or_default(),
                    row["value"]
                )
            })
            .collect()
    }
}

#[tokio::test]
async fn a_probe_is_handed_its_due_databases_with_all_a_collection_goes_by() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let store = shop.store("PostgreSQL").await?;
    let collected_at = (Utc::now() - Duration::hours(2)).trunc_subsecs(3);
    shop.run(&format!(
        r#"UPDATE "DataStore" SET "scanExclusions" = '["tmp.*"]',
             "tableHealthCollectedAt" = '{}', "nextTableHealthCollectionAt" = now() - interval '1 minute'
           WHERE _id = '{store}'"#,
        collected_at.to_rfc3339()
    ))
    .await?;
    shop.run(&format!(
        r#"INSERT INTO "DataObservabilitySetting" (version, "projectId", "waitWhenDatabaseIsBusy")
           VALUES (1, '{}', true)"#,
        shop.project
    ))
    .await?;
    let orders = shop.table(store, "orders").await?;
    let gone = shop.table(store, "gone").await?;
    shop.run(&format!(
        r#"UPDATE "DataAsset" SET "freshnessColumn" = 'updated_at' WHERE _id = '{orders}'"#
    ))
    .await?;
    shop.run(&format!(
        r#"UPDATE "DataAsset" SET "isDropped" = true WHERE _id = '{gone}'"#
    ))
    .await?;
    let rows = shop.check(store, orders, "Orders").await?;
    let impossible = shop.check(store, gone, "Gone").await?;

    let before = Utc::now();
    let work = shop.handed_out().await?;
    assert_eq!(work.len(), 1, "{work:?}");
    let item = &work[0];
    assert_eq!(item["dataStoreId"], store.to_string());
    assert_eq!(item["engine"], "postgresql");
    assert_eq!(item["probeConnectionVariable"], "ORDERS_DATABASE");
    assert_eq!(item["exclusions"], json!(["tmp.*"]));
    assert_eq!(item["waitWhenBusy"], true);
    let lookback = query_history_lookback_in_seconds(Some(collected_at), before);
    assert!(
        item["queryHistoryLookbackInSeconds"]
            .as_i64()
            .is_some_and(|seconds| (lookback..lookback + 60).contains(&seconds)),
        "{item}"
    );

    // Its due check and the column its change time comes from, as statements.
    let checks = item["checks"].as_array().ok_or("no checks")?;
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0]["checkId"], rows.to_string());
    let is_of_orders = |sql: &Value| sql.as_str().is_some_and(|sql| sql.contains("\"orders\""));
    assert!(is_of_orders(&checks[0]["sql"]), "{checks:?}");
    let reads = item["freshnessReads"].as_array().ok_or("no reads")?;
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert_eq!(reads[0]["tableKey"], "public.orders");
    assert!(is_of_orders(&reads[0]["sql"]), "{reads:?}");

    // The check of a table that is gone cannot run, and says why.
    let refused: Value = shop
        .read(&format!(
            r#"SELECT jsonb_build_array("lastRunStatus", "lastRunMessage") FROM "DataCheck" WHERE _id = '{impossible}'"#
        ))
        .await?;
    assert_eq!(refused[0], "Failed", "{refused}");
    assert!(
        refused[1].as_str().is_some_and(|why| !why.is_empty()),
        "{refused}"
    );

    // Claimed: nobody else is handed it until the claim runs out, which is when it is due next.
    assert!(shop.handed_out().await?.is_empty());
    let next: Option<DateTime<Utc>> =
        next_collection_due_at(&shop.pool, shop.probe, before).await?;
    let claimed_for = next.ok_or("no next collection")? - before;
    assert!(
        claimed_for > Duration::minutes(14) && claimed_for < Duration::minutes(16),
        "{claimed_for}"
    );
    Ok(())
}

#[tokio::test]
async fn a_probe_is_handed_no_database_that_is_not_its_own_to_read_now() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let another = Uuid::new_v4();
    shop.probe_named(another, "Warehouse", shop.project).await?;
    let unread = [
        r#""isTableHealthEnabled" = false"#.to_string(),
        r#""isArchived" = true"#.to_string(),
        r#""deletedAt" = now()"#.to_string(),
        r#""nextTableHealthCollectionAt" = now() + interval '1 hour'"#.to_string(),
        r#""probeConnectionVariable" = NULL"#.to_string(),
        r#"kind = 'Redis'"#.to_string(),
        format!(r#""scanProbeId" = '{another}'"#),
        // A Database Agent reads it.
        format!(r#""tableHealthDatabaseServerId" = '{}'"#, shop.server),
    ];
    for change in &unread {
        let store = shop.store("PostgreSQL").await?;
        shop.run(&format!(
            r#"UPDATE "DataStore" SET {change} WHERE _id = '{store}'"#
        ))
        .await?;
        let work = shop.handed_out().await?;
        assert!(work.is_empty(), "{change}: {work:?}");
    }

    // Nor one of a project that is not served, or whose probe serves every project.
    let store = shop.store("PostgreSQL").await?;
    for (table, id, change, undone) in [
        (
            "Project",
            shop.project,
            r#""isBlocked" = true"#,
            r#""isBlocked" = false"#,
        ),
        (
            "Project",
            shop.project,
            r#""paymentProviderSubscriptionStatus" = 'unpaid'"#,
            r#""paymentProviderSubscriptionStatus" = NULL"#,
        ),
        (
            "Probe",
            shop.probe,
            r#""isGlobalProbe" = true"#,
            r#""isGlobalProbe" = false"#,
        ),
    ] {
        shop.run(&format!(
            r#"UPDATE "{table}" SET {change} WHERE _id = '{id}'"#
        ))
        .await?;
        let work = shop.handed_out().await?;
        assert!(work.is_empty(), "{change}: {work:?}");
        shop.run(&format!(
            r#"UPDATE "{table}" SET {undone} WHERE _id = '{id}'"#
        ))
        .await?;
    }

    // A variable no probe reads is told on the store's page, which is not handed out.
    // Raw SQL unblocking above bypassed `ProjectsServedAgain`, so make the store due again.
    shop.run(&format!(
        r#"UPDATE "DataStore" SET "probeConnectionVariable" = 'PROBE_KEY',
             "nextTableHealthCollectionAt" = NULL WHERE _id = '{store}'"#
    ))
    .await?;
    assert!(shop.handed_out().await?.is_empty());
    let known = shop.known(store).await?;
    assert_eq!(known["page"][0], "Failed", "{known}");
    assert!(
        known["page"][1]
            .as_str()
            .is_some_and(|why| why.contains("\"PROBE_KEY\"")),
        "{known}"
    );

    // With nothing in the way it is, and so is one connected before this release whose variable
    // only a probe from then reads.
    for variable in ["ORDERS_DATABASE", "AZURE_ORDERS_DATABASE"] {
        shop.run(&format!(
            r#"UPDATE "DataStore" SET "probeConnectionVariable" = '{variable}',
                 "nextTableHealthCollectionAt" = NULL WHERE _id = '{store}'"#
        ))
        .await?;
        let work = shop.handed_out().await?;
        assert_eq!(work.len(), 1, "{variable}: {work:?}");
        assert_eq!(work[0]["probeConnectionVariable"], variable);
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_hears_which_dataverse_tables_to_watch_and_which_to_leave_alone() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let store = shop.store("Microsoft Dataverse").await?;
    let next_try = (Utc::now() + Duration::hours(3)).to_rfc3339();
    let skipped = json!({
        "fingerprint": "f1",
        "tables": [{
            "table": "contact", "read": "Columns", "reason": "Access is denied.",
            "since": Utc::now().to_rfc3339(), "refusals": 2, "nextTryAt": next_try,
        }]
    });
    shop.run(&format!(
        r#"UPDATE "DataStore" SET "watchedTables" = '["account", "msdyn_workorder"]',
             "tableHealthSkippedTables" = '{skipped}' WHERE _id = '{store}'"#
    ))
    .await?;
    let work = shop.handed_out().await?;
    assert_eq!(work.len(), 1, "{work:?}");
    assert_eq!(work[0]["engine"], "dataverse");
    assert_eq!(
        work[0]["watchedTables"],
        json!(["account", "msdyn_workorder"])
    );
    assert_eq!(work[0]["skippedTables"]["fingerprint"], "f1");
    assert_eq!(work[0]["skippedTables"]["tables"][0]["table"], "contact");
    Ok(())
}

/// What the Rust probe writes of a Dataverse environment.
fn dataverse_report(store: Uuid, tables: &[Value], skipped: &Value, unwatched: &Value) -> Value {
    json!({
        "dataStoreId": store.to_string(),
        "startedAt": "2026-12-24T09:59:58.000Z",
        "snapshot": {
            "engine": "dataverse",
            "collectedAt": "2026-12-24T10:00:00.000Z",
            "tables": tables,
            "isComplete": true,
            "warnings": [],
            "target": {
                "databaseName": "contoso", "host": "contoso.crm.dynamics.com", "port": 443,
            },
            "secondsSinceStatsReset": null,
            "skippedTables": skipped,
            "unwatchedTables": unwatched,
        }
    })
}

/// A table of a Dataverse environment, without `columns` when they were left for later.
fn dataverse_table(name: &str, columns: Option<&Value>) -> Value {
    let mut table = json!({
        "schema": "dbo", "name": name, "kind": "Table", "estimatedRows": 5, "sizeInBytes": null,
        "writeCount": null, "secondsSinceChange": 60, "readCount": null, "secondsSinceRead": null,
        "columns": columns, "isChangeTimeFromData": true, "entitySetName": format!("{name}s"),
    });
    if columns.is_none() {
        table["columnsNotRead"] = json!(true);
    }
    table
}

#[tokio::test]
async fn what_a_probe_says_of_dataverse_is_kept_for_its_next_collection() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let store = shop.store("Microsoft Dataverse").await?;
    let ctx = shop.context();
    let columns =
        json!([{ "name": "name", "dataType": "string", "isNullable": true, "position": 1 }]);
    let now = Utc::now();
    let skipped = json!({
        "fingerprint": "f1",
        "tables": [{
            "table": "msdyn_workorder", "read": "RowCount", "reason": "Access is denied.",
            "since": now.to_rfc3339(), "refusals": 1,
            "nextTryAt": (now + Duration::hours(1)).to_rfc3339(),
        }]
    });
    let due = format!(
        r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = now() - interval '1 minute'
           WHERE _id = '{store}'"#
    );

    let tables = ["account", "msdyn_workorder"].map(|name| dataverse_table(name, Some(&columns)));
    let first = dataverse_report(store, &tables, &skipped, &json!([]));
    let answer = accept_probe_result(&ctx, shop.probe, &first).await?;
    assert_eq!(answer.map(|answer| answer["tables"].clone()), Ok(json!(2)));
    shop.run(&due).await?;
    let work = shop.handed_out().await?;
    assert_eq!(work.len(), 1, "{work:?}");
    assert_eq!(work[0]["skippedTables"]["fingerprint"], "f1");
    let left_alone = &work[0]["skippedTables"]["tables"][0];
    assert_eq!(left_alone["table"], "msdyn_workorder", "{work:?}");
    assert_eq!(left_alone["read"], "RowCount");

    // Nothing is refused any more, the work orders are no longer chosen, and the columns were
    // left for a later collection.
    let tables = [dataverse_table("account", None)];
    let unwatched = json!([{ "schema": "dbo", "name": "msdyn_workorder" }]);
    let second = dataverse_report(store, &tables, &Value::Null, &unwatched);
    let answer = accept_probe_result(&ctx, shop.probe, &second).await?;
    assert_eq!(
        answer.map(|answer| answer["schemaChanges"].clone()),
        Ok(json!(0))
    );
    let known: Value = shop
        .read(&format!(
            r#"SELECT jsonb_agg(jsonb_build_array(name, "entitySetName", columns -> 0 ->> 'name',
                                                  "isDropped", "deletedAt" IS NOT NULL)
                                ORDER BY name)
               FROM "DataAsset" WHERE "dataStoreId" = '{store}'"#
        ))
        .await?;
    assert_eq!(
        known,
        json!([
            ["account", "accounts", "name", false, false],
            ["msdyn_workorder", "msdyn_workorders", "name", false, true],
        ])
    );
    shop.run(&due).await?;
    let work = shop.handed_out().await?;
    assert_eq!(work.len(), 1, "{work:?}");
    assert_eq!(work[0].get("skippedTables"), None, "{work:?}");
    Ok(())
}

/// What the Rust probe and a Database Agent write of a collection: `orders` of `rows` rows with
/// `columns`, a view over it, and `more` tables.
fn report(store: Uuid, rows: u64, columns: &[&str], more: &[&str], checks: Value) -> Value {
    let columns: Vec<Value> = columns
        .iter()
        .zip(1..)
        .map(|(name, position)| {
            json!({ "name": name, "dataType": "text", "isNullable": true, "position": position })
        })
        .collect();
    let table = |name: &str, kind: &str, rows: Option<u64>, columns: &[Value]| {
        json!({
            "schema": "public", "name": name, "kind": kind, "estimatedRows": rows,
            "sizeInBytes": rows.map(|rows| rows * 100), "writeCount": rows,
            "secondsSinceChange": null, "readCount": null, "secondsSinceRead": null,
            "columns": columns,
        })
    };
    let mut tables = vec![
        table("orders", "Table", Some(rows), &columns),
        table("large_orders", "View", None, &columns[..1]),
    ];
    tables.extend(
        more.iter()
            .map(|name| table(name, "Table", Some(1), &columns[..1])),
    );
    json!({
        "dataStoreId": store.to_string(),
        "startedAt": "2026-12-24T09:59:58.000Z",
        "snapshot": {
            "engine": "postgresql",
            "collectedAt": "2026-12-24T10:00:00.000Z",
            "tables": tables,
            "isComplete": true,
            "warnings": ["A few statistics are old."],
            "target": { "databaseName": "shop", "host": "db.internal", "port": 5432 },
            "secondsSinceStatsReset": null,
            "checkResults": checks,
            "lineage": [{
                "source": "View Definition", "upstreamDatabase": null, "upstreamSchema": "public",
                "upstreamTable": "orders", "downstreamSchema": "public",
                "downstreamTable": "large_orders", "secondsSinceSeen": null, "seenBy": null,
            }],
            "isViewLineageComplete": true,
        }
    })
}

#[tokio::test]
async fn a_probes_collections_leave_what_a_database_agents_leave() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let by_probe = shop.store("PostgreSQL").await?;
    let by_agent = shop.store("PostgreSQL").await?;
    shop.run(&format!(
        r#"UPDATE "DataStore" SET "scanProbeId" = NULL, "probeConnectionVariable" = NULL,
             "tableHealthDatabaseServerId" = '{}', "tableHealthDatabaseName" = 'shop'
           WHERE _id = '{by_agent}'"#,
        shop.server
    ))
    .await?;
    let agent = AuthenticatedDatabaseAgent {
        id: Uuid::new_v4(),
        project_id: shop.project,
        resource_id: Some(shop.server),
        resource_type: DATABASE_SERVER_RESOURCE_TYPE.to_string(),
        posture: Some(DatabaseAgentDataObservabilityPosture {
            is_on: true,
            setting: None,
            off_reason: None,
            engine: Some(DatabaseAgentEngine::Postgresql),
            runs_checks: true,
            runs_custom_sql: true,
            work_version: 2,
        }),
    };
    let ctx = shop.context();
    let first = |store| report(store, 10, &["id", "total"], &["old_orders"], Value::Null);
    let answer = accept_probe_result(&ctx, shop.probe, &first(by_probe)).await?;
    assert_eq!(
        answer.as_ref().map(|answer| &answer["tables"]),
        Ok(&json!(3))
    );
    assert_eq!(accept_result(&ctx, &agent, &first(by_agent)).await?, answer);

    // The next collection: more rows, a column more, a table gone, one check that read three
    // rows and one that could not run.
    for store in [by_probe, by_agent] {
        let orders: Uuid = shop
            .read(&format!(
                r#"SELECT _id FROM "DataAsset" WHERE "dataStoreId" = '{store}' AND name = 'orders'"#
            ))
            .await?;
        let read = shop.check(store, orders, "Counted").await?;
        let failed = shop.check(store, orders, "Refused").await?;
        let checks = json!([
            { "checkId": read.to_string(), "values": [{ "segment": null, "value": 3.0 }], "error": null },
            { "checkId": failed.to_string(), "values": [], "error": "permission denied for table orders" },
        ]);
        let second = report(store, 30, &["id", "total", "email"], &[], checks);
        let answer = if store == by_probe {
            accept_probe_result(&ctx, shop.probe, &second).await?
        } else {
            accept_result(&ctx, &agent, &second).await?
        };
        assert!(answer.is_ok(), "{answer:?}");
    }

    let known = shop.known(by_probe).await?;
    assert_eq!(known, shop.known(by_agent).await?);
    assert_eq!(known["page"][0], "Collected", "{known}");
    assert_eq!(known["page"][3]["host"], "db.internal", "{known}");
    let tables = known["tables"].as_array().ok_or("no tables")?;
    let names: Vec<&Value> = tables.iter().map(|table| &table[0]).collect();
    assert_eq!(
        names,
        ["public.large_orders", "public.old_orders", "public.orders"]
    );
    assert_eq!(tables[1][4], true, "old_orders is gone: {known}");
    assert_eq!(tables[2][2], 30, "{known}");
    assert_eq!(tables[2][5].as_array().map(Vec::len), Some(3), "{known}");
    let timeline = known["timeline"].to_string();
    assert!(timeline.contains("email"), "{timeline}");
    assert_eq!(
        known["lineage"],
        json!([["public.orders", "public.large_orders", "View Definition"]])
    );
    assert_eq!(
        known["checks"],
        json!([
            ["Counted", "Ran", null, 3],
            [
                "Refused",
                "Failed",
                "permission denied for table orders",
                null
            ]
        ])
    );
    let measured = shop.measured(by_probe);
    assert_eq!(measured, shop.measured(by_agent));
    for value in [
        "public.orders oneuptime.data.table.row_count = 30",
        "public.orders oneuptime.data.check.value = 3",
    ] {
        assert!(
            measured.iter().any(|row| row.starts_with(value)),
            "{value}: {measured:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_reports_only_of_its_own_databases_and_says_why_one_was_not_read() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let store = shop.store("PostgreSQL").await?;
    let another = Uuid::new_v4();
    shop.probe_named(another, "Warehouse", shop.project).await?;
    let ctx = shop.context();
    let collection = report(store, 10, &["id"], &[], Value::Null);

    let answer = accept_probe_result(&ctx, another, &collection).await?;
    assert_eq!(answer, Err(STORE_NOT_FOUND.to_string()));
    let answer = accept_probe_result(&ctx, shop.probe, &json!({ "snapshot": {} })).await?;
    assert_eq!(answer, Err(NO_DATABASE_NAMED.to_string()));
    let empty = json!({ "dataStoreId": store.to_string() });
    let answer = accept_probe_result(&ctx, shop.probe, &empty).await?;
    assert_eq!(answer, Err(NOT_A_SNAPSHOT.to_string()));
    let known = shop.known(store).await?;
    assert_eq!(known["page"][0], Value::Null, "{known}");
    assert_eq!(known["tables"], Value::Null, "{known}");

    let refused = json!({
        "dataStoreId": store.to_string(),
        "error": "The login \"reader\" was refused.",
    });
    let answer = accept_probe_result(&ctx, shop.probe, &refused).await?;
    assert_eq!(answer, Ok(json!({ "accepted": true })));
    let known = shop.known(store).await?;
    assert_eq!(known["page"][0], "Failed", "{known}");
    assert_eq!(known["page"][1], "The login \"reader\" was refused.");
    Ok(())
}

/// Some databases have texts with a zero character, which PostgreSQL has in none. The run of a
/// check that found such a text is recorded, with the rest of it.
#[tokio::test]
async fn a_run_is_recorded_whatever_the_values_it_found_hold() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    shop.run(&format!(
        r#"INSERT INTO "DataObservabilitySetting" (version, "projectId", "keepFailingRows")
           VALUES (1, '{}', true)"#,
        shop.project
    ))
    .await?;
    let store = shop.store("PostgreSQL").await?;
    let orders = shop.table(store, "orders").await?;
    let found = shop.check(store, orders, "Found").await?;
    let failed = shop.check(store, orders, "Failed").await?;
    let checks = json!([
        {
            "checkId": found.to_string(),
            "values": [{ "segment": "north\u{0}", "value": 2 }],
            "error": null,
            "failingRows": [{ "id": "7", "no\u{0}te": "cut\u{0}off" }],
        },
        { "checkId": failed.to_string(), "values": [], "error": "No column 'a\u{0}b'." },
    ]);
    let report = report(store, 3, &["id"], &[], checks);
    let answer = accept_probe_result(&shop.context(), shop.probe, &report).await?;
    assert!(answer.is_ok(), "{answer:?}");

    let runs: Value = shop
        .read(&format!(
            r#"SELECT jsonb_object_agg(name, jsonb_build_array("lastRunStatus", "lastRunMessage",
                                                               "lastValue", "failingRowsSample"))
               FROM "DataCheck" WHERE "dataStoreId" = '{store}'"#
        ))
        .await?;
    assert_eq!(
        runs,
        json!({
            "Found": ["Ran", null, 2, [{ "id": "7", "no\u{FFFD}te": "cut\u{FFFD}off" }]],
            "Failed": ["Failed", "No column 'a\u{FFFD}b'.", null, null],
        })
    );
    let is_named =
        |row: &Value| row["attributes"]["oneuptime.data.check.segment"] == "north\u{FFFD}";
    assert!(shop.writer.rows().iter().any(is_named));
    Ok(())
}

#[tokio::test]
async fn unclaimable_due_stores_are_set_aside_and_unscheduled_stores_are_made_due() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    // Six claimable due stores (batch limit is 5 so the newest stays due), one unclaimable due
    // store, one locked unclaimable due store, and one unscheduled store.
    let now = Utc::now();
    let mut claimable = Vec::new();
    for minutes_ago in (1..=6).rev() {
        let id = shop.store("PostgreSQL").await?;
        let due = now - Duration::minutes(minutes_ago + 10);
        sqlx::query(r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = $2 WHERE _id = $1"#)
            .bind(id)
            .bind(due)
            .execute(&shop.pool)
            .await?;
        claimable.push(id);
    }
    let unclaimable_due = shop.store("PostgreSQL").await?;
    let locked_unclaimable = shop.store("PostgreSQL").await?;
    let unscheduled = shop.store("PostgreSQL").await?;
    let old_due = now - Duration::minutes(30);
    for id in [unclaimable_due, locked_unclaimable] {
        sqlx::query(
            r#"UPDATE "DataStore"
               SET "isTableHealthEnabled" = false, "nextTableHealthCollectionAt" = $2
               WHERE _id = $1"#,
        )
        .bind(id)
        .bind(old_due)
        .execute(&shop.pool)
        .await?;
    }
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "isTableHealthEnabled" = false, "nextTableHealthCollectionAt" = NULL
           WHERE _id = $1"#,
    )
    .bind(unscheduled)
    .execute(&shop.pool)
    .await?;

    let mut lock_tx = shop.pool.begin().await?;
    sqlx::query(r#"SELECT _id FROM "DataStore" WHERE _id = $1 FOR NO KEY UPDATE"#)
        .bind(locked_unclaimable)
        .fetch_one(&mut *lock_tx)
        .await?;

    let work = hand_out_work_to_probe(&shop.context(), shop.probe, now).await?;
    assert_eq!(work.len(), 5, "{work:?}");
    lock_tx.rollback().await?;

    let due_of = |id: Uuid| {
        let pool = shop.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
                r#"SELECT "nextTableHealthCollectionAt" FROM "DataStore" WHERE _id = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };

    // Unclaimable due row is pushed forward 15-20 minutes.
    let pushed = due_of(unclaimable_due)
        .await?
        .ok_or("unclaimable store due time missing")?;
    let ahead = pushed - now;
    assert!(
        ahead >= Duration::minutes(15) && ahead <= Duration::minutes(20),
        "expected 15..=20m ahead, got {ahead}"
    );
    // Sixth claimable store behind the limit was never set aside.
    let overflow_due = due_of(claimable[5])
        .await?
        .ok_or("overflow store due time missing")?;
    assert!(
        overflow_due <= now,
        "claimable store was set aside: {overflow_due}"
    );
    // Unscheduled store was stamped due now.
    let stamped = due_of(unscheduled)
        .await?
        .ok_or("unscheduled store was not made due")?;
    assert!(
        (stamped - now).abs() <= Duration::seconds(1),
        "expected stamped at now, got {stamped}"
    );
    // Locked row was skipped via SKIP LOCKED.
    let still_old = due_of(locked_unclaimable)
        .await?
        .ok_or("locked store due time missing")?;
    assert!(
        (still_old - old_due).abs() <= Duration::seconds(1),
        "locked store should not have moved: {still_old}"
    );
    Ok(())
}

#[tokio::test]
async fn a_custom_probe_is_handed_bigquery_redshift_and_athena_stores() -> TestResult {
    let Some(shop) = Shop::open().await? else {
        return Ok(());
    };
    let cases = [
        ("Google BigQuery Dataset", "gcp", "bigquery", "BQ_CONN"),
        ("AWS Redshift Cluster", "aws", "redshift", "REDSHIFT_CONN"),
        ("Amazon Athena", "aws", "athena", "ATHENA_CONN"),
        ("PostgreSQL", "self-managed", "postgresql", "PG_CONN"),
    ];
    let mut store_ids = Vec::new();
    for (kind, provider, _engine, var_name) in cases {
        let id = Uuid::new_v4();
        shop.run(&format!(
            r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind, provider,
                                        "scanProbeId", "probeConnectionVariable",
                                        "nextTableHealthCollectionAt")
               VALUES ('{id}', 1, '{}', '{kind}', 'manual:{id}', '{kind}', '{provider}',
                       '{}', '{var_name}', now() - interval '1 minute')"#,
            shop.project, shop.probe
        ))
        .await?;
        store_ids.push(id);
    }

    let work = shop.handed_out().await?;
    assert_eq!(work.len(), 4, "all four stores must be claimed: {work:?}");
    let mut by_id = std::collections::HashMap::new();
    for item in &work {
        let id = item["dataStoreId"]
            .as_str()
            .ok_or("missing dataStoreId")?
            .to_string();
        let engine = item["engine"].as_str().ok_or("missing engine")?.to_string();
        by_id.insert(id, engine);
    }
    for ((kind, _provider, expected_engine, _var), id) in cases.iter().zip(&store_ids) {
        assert_eq!(
            by_id.get(&id.to_string()).map(String::as_str),
            Some(*expected_engine),
            "{kind} should be handed to probe as {expected_engine}"
        );
    }

    // Future-due cloud-provider stores are also seen by `next_collection_due_at`.
    let future_due = Utc::now() + Duration::minutes(4);
    shop.run(&format!(
        r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = '{}' WHERE _id = '{}'"#,
        future_due.to_rfc3339(),
        store_ids[0]
    ))
    .await?;
    let next = next_collection_due_at(&shop.pool, shop.probe, Utc::now()).await?;
    let next = next.ok_or("expected next_collection_due_at to see BigQuery store")?;
    assert!(
        (next - future_due).abs() <= Duration::seconds(1),
        "expected {future_due}, got {next}"
    );
    Ok(())
}
