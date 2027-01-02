//! The databases: listed, suggested, connected, changed, removed and deleted.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_domain_platform::state::PlatformConfig;
use ou_monitor::probe_extras::{pending_work_feature, ProbePendingWork, ProbePendingWorkHints};
use serde_json::{json, Value};
use uuid::Uuid;

const CONNECTION: &str = "postgres://reader:secret@orders.example.com:5432/app";
/// What somebody is asked for who names a variable that no probe reads.
const NAME_ONE_THE_PROBE_READS: &str = "Name the probe's environment variable that holds the connection string: upper-case letters, digits and underscores, not a setting such as PATH, and not starting with AWS_, AZURE_, GCP_, GOOGLE_, KUBERNETES_, NODE_, ONEUPTIME_ or PROBE_.";

fn ids(stores: &Value) -> Vec<&str> {
    stores["stores"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|store| store["dataStoreId"].as_str())
        .collect()
}

#[tokio::test]
async fn a_database_is_connected_read_changed_and_taken_out_again() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (ada, ada_id) = platform.member_with(&[("TelemetryAdmin", &[][..])]).await?;

    // Connected with a connection string: a store Data Security lists as found here, its content
    // scans off, its collection queued.
    let connected = platform
        .ask(
            &ada,
            "/stores/connect",
            json!({ "name": " Orders ", "kind": "PostgreSQL", "connectionString": CONNECTION }),
        )
        .await?;
    let store = connected["dataStoreId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(platform.take_collections().await?, vec![store.clone()]);
    let kept = platform
        .read(
            r#"SELECT "name", "provider", "discoveredFrom", "isContentScanEnabled",
                      "isTableHealthEnabled", "connectionString" LIKE '%secret%' AS "isPlain"
               FROM "DataStore" WHERE "projectId" = '{project}'"#,
        )
        .await?;
    assert_eq!(
        kept,
        vec![json!({
            "name": "Orders", "provider": "self-managed", "discoveredFrom": "Data Observability",
            "isContentScanEnabled": false, "isTableHealthEnabled": true, "isPlain": false
        })]
    );

    // Listed, with how its collections go; never its connection string.
    platform
        .run(&[
            &format!(
                r#"UPDATE "DataStore" SET "tableHealthStatus" = 'Collected',
                     "tableHealthCollectedAt" = '2026-12-17T10:00:00Z',
                     "tableHealthAttemptedAt" = '2026-12-17T10:00:05Z', "tableHealthAssetCount" = 2
                   WHERE "_id" = '{store}'"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name", "lateAt")
                   VALUES (1, '{{project}}', '{store}', 'public.orders', 'orders', now() - interval '1 hour'),
                          (1, '{{project}}', '{store}', 'public.refunds', 'refunds', now() + interval '1 hour')"#
            ),
        ])
        .await?;
    let listed = platform.ask(&ada, "/stores", json!({})).await?;
    assert_eq!(
        listed,
        json!({ "stores": [{
            "dataStoreId": store, "name": "Orders", "kind": "PostgreSQL",
            "isTableHealthEnabled": true, "collector": "OneUptime", "probeName": null,
            "status": "Collected", "message": null, "collectedAt": "2026-12-17T10:00:00.000Z",
            "attemptedAt": "2026-12-17T10:00:05.000Z", "assetCount": 2, "lateAssetCount": 1,
            "alertMonitorCount": 0, "skippedTables": []
        }] })
    );

    // Its settings say how it is reached and what else uses it.
    let settings = platform
        .ask(&ada, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(settings["connection"]["collector"], "OneUptime");
    assert_eq!(settings["connection"]["hasConnectionString"], true);
    assert_eq!(settings["uses"]["tableCount"], 2);
    assert_eq!(settings["uses"]["foundFrom"], "Data Observability");
    assert_eq!(settings["isDataSecurityRelyingOnIt"], false);
    assert_eq!(settings["canEdit"], true);
    assert_eq!(settings["deleteRefusal"], Value::Null);
    assert!(!settings.to_string().contains("secret"), "{settings}");

    // Not watched, then watched again and due at once.
    platform
        .ask(
            &ada,
            &format!("/stores/{store}/watch"),
            json!({ "isWatched": false }),
        )
        .await?;
    let due = format!(
        r#"SELECT "isTableHealthEnabled" AS "on", "nextTableHealthCollectionAt" <= now() AS "due"
           FROM "DataStore" WHERE "_id" = '{store}'"#
    );
    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "nextTableHealthCollectionAt" = now() + interval '1 day',
                 "tableHealthSkippedTables" = '{{"tables": []}}' WHERE "_id" = '{store}'"#
        )])
        .await?;
    assert_eq!(
        platform.read(&due).await?,
        vec![json!({ "on": false, "due": false })]
    );
    platform
        .ask(
            &ada,
            &format!("/stores/{store}/watch"),
            json!({ "isWatched": true }),
        )
        .await?;
    assert_eq!(
        platform.read(&due).await?,
        vec![json!({ "on": true, "due": true })]
    );

    // Collect Now queues its collection, and forgets what the database refused.
    let asked = platform
        .ask(&ada, &format!("/stores/{store}/collect-now"), json!({}))
        .await?;
    assert!(asked["requestedAt"].is_string(), "{asked}");
    assert_eq!(platform.take_collections().await?, vec![store.clone()]);
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "tableHealthSkippedTables" AS "skipped" FROM "DataStore" WHERE "_id" = '{store}'"#
            ))
            .await?,
        vec![json!({ "skipped": null })]
    );

    // Renamed in both products.
    platform
        .ask(
            &ada,
            &format!("/stores/{store}/update"),
            json!({ "name": "Orders, EU" }),
        )
        .await?;
    // Removed: its tables go, and the store and its connection stay Data Security's.
    platform
        .ask(&ada, &format!("/stores/{store}/remove"), json!({}))
        .await?;
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT s."name", s."isTableHealthEnabled", s."tableHealthStatus",
                          s."tableHealthRemovedAt" IS NOT NULL AS "isRemoved",
                          s."connectionString" IS NOT NULL AS "isReachable",
                          (SELECT COUNT(*) FROM "DataAsset" a WHERE a."dataStoreId" = s."_id") AS "tables"
                   FROM "DataStore" s WHERE s."_id" = '{store}'"#
            ))
            .await?,
        vec![json!({
            "name": "Orders, EU", "isTableHealthEnabled": false, "tableHealthStatus": null,
            "isRemoved": true, "isReachable": true, "tables": 0
        })]
    );
    assert!(ids(&platform.ask(&ada, "/stores", json!({})).await?).is_empty());
    let (status, gone) = platform
        .post(&ada, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(
        (status, gone),
        (StatusCode::BAD_REQUEST, refused("Database not found."))
    );

    // Offered again, with the connection string Data Security kept.
    let suggested = platform.ask(&ada, "/stores/suggestions", json!({})).await?;
    assert_eq!(
        suggested["suggestions"],
        json!([{
            "id": store, "dataStoreId": store, "name": "Orders, EU", "kind": "PostgreSQL",
            "origin": "Removed", "hasSavedConnection": true, "databaseServerId": null,
            "connectionExample": null
        }])
    );
    // Connected again without giving it: it is back.
    let again = platform
        .ask(
            &ada,
            "/stores/connect",
            json!({ "name": "Orders", "kind": "PostgreSQL", "dataStoreId": store }),
        )
        .await?;
    assert_eq!(again, json!({ "dataStoreId": store }));
    assert_eq!(
        ids(&platform.ask(&ada, "/stores", json!({})).await?),
        vec![store.as_str()]
    );

    // Data Security holds nothing of it, so Data Observability deletes it.
    platform
        .ask(&ada, &format!("/stores/{store}/delete"), json!({}))
        .await?;
    assert!(platform
        .read(r#"SELECT 1 AS "one" FROM "DataStore" WHERE "projectId" = '{project}'"#)
        .await?
        .is_empty());

    // The audit log says who did each, and what changed: whether it is watched, its name, and that
    // it was removed. Connected again, the store is changed as OneUptime.
    let told = platform.changes_told("DataStore");
    let by_ada: Vec<Value> = told
        .iter()
        .filter(|update| update.event.user_id.as_deref() == Some(ada_id))
        .map(|update| {
            assert_eq!(update.event.record_id, store);
            assert_eq!(update.event.tenant_id.as_deref(), Some(platform.project));
            // Moments of the test's own.
            let mut change = json!({ "from": update.before, "to": update.after });
            for moment in ["nextTableHealthCollectionAt", "tableHealthRemovedAt"] {
                for side in ["from", "to"] {
                    if let Some(at) = change[side].get_mut(moment) {
                        *at = json!(at.is_string());
                    }
                }
            }
            change
        })
        .collect();
    assert_eq!(
        by_ada,
        [
            json!({ "from": { "isTableHealthEnabled": true }, "to": { "isTableHealthEnabled": false } }),
            json!({
                "from": { "isTableHealthEnabled": false, "nextTableHealthCollectionAt": true },
                "to": { "isTableHealthEnabled": true, "nextTableHealthCollectionAt": true },
            }),
            json!({ "from": { "name": "Orders" }, "to": { "name": "Orders, EU" } }),
            json!({
                "from": { "isTableHealthEnabled": true, "tableHealthRemovedAt": false },
                "to": { "isTableHealthEnabled": false, "tableHealthRemovedAt": true },
            }),
        ]
    );
    let deleted = platform.audit.deletes();
    let (event, held) = deleted
        .iter()
        .find(|(event, _)| event.user_id.as_deref() == Some(ada_id))
        .ok_or("no entry of the delete")?;
    assert_eq!(
        (&event.table_name[..], &event.record_id),
        ("DataStore", &store)
    );
    assert_eq!(held["name"], "Orders, EU");
    Ok(())
}

/// A connection string is kept as it was given, one that looks encrypted too: no database is read
/// with what it is the ciphertext of.
#[tokio::test]
async fn a_connection_that_looks_encrypted_is_kept_as_it_was_given() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let telemetry = platform.member("TelemetryAdmin").await?;
    let key = PlatformConfig::default().encryption_secret;
    let seen = ou_crypto::encrypt(CONNECTION, &key);
    let store = json!({ "name": "Mine", "kind": "PostgreSQL", "connectionString": seen });
    let connected = platform.ask(&telemetry, "/stores/connect", store).await?;
    let store = connected["dataStoreId"].as_str().unwrap_or_default();
    let again = json!({ "connection": { "collector": "OneUptime", "connectionString": seen } });
    for changed in [None, Some(again)] {
        if let Some(changed) = changed {
            let route = format!("/stores/{store}/update");
            platform.ask(&telemetry, &route, changed).await?;
        }
        let stored = platform
            .read(r#"SELECT "connectionString" AS "it" FROM "DataStore" WHERE "projectId" = '{project}'"#)
            .await?;
        let kept = stored[0]["it"]
            .as_str()
            .and_then(|stored| ou_crypto::read_stored_value(stored, &key, None));
        assert_eq!(kept.as_ref(), Some(&seen));
    }
    Ok(())
}

#[tokio::test]
async fn data_security_keeps_what_it_relies_on() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let telemetry = platform.member("TelemetryAdmin").await?;
    let owner = platform.member("ProjectOwner").await?;
    let store = Uuid::new_v4();
    // Found by Data Security, which samples its content with the connection.
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                        "discoveredFrom", "connectionString", "isContentScanEnabled")
               VALUES ('{store}', 1, '{{project}}', 'Orders', 'traced:postgresql:db:app',
                       'PostgreSQL', 'Service map', 'kept', true)"#
        )])
        .await?;
    let settings = platform
        .ask(&telemetry, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(settings["isDataSecurityRelyingOnIt"], true);
    assert_eq!(settings["uses"]["isContentScanned"], true);
    assert_eq!(settings["connectionRefusal"], "DataSecuritySamplesIt");
    assert_eq!(settings["deleteRefusal"], "DataSecurityReliesOnIt");

    let change =
        json!({ "connection": { "collector": "OneUptime", "connectionString": CONNECTION } });
    let (status, answer) = platform
        .post(
            &telemetry,
            &format!("/stores/{store}/update"),
            change.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Data Security samples this database's content"),
        "{answer}"
    );
    let (status, answer) = platform
        .post(&telemetry, &format!("/stores/{store}/delete"), json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Data Security relies on this database"),
        "{answer}"
    );
    let kept = format!(
        r#"SELECT "connectionString" = 'kept' AS "isKept" FROM "DataStore" WHERE "_id" = '{store}'"#
    );
    assert_eq!(platform.read(&kept).await?, vec![json!({ "isKept": true })]);

    // Whoever may edit Data Security's stores changes it, and may delete it.
    platform
        .ask(&owner, &format!("/stores/{store}/update"), change)
        .await?;
    assert_eq!(
        platform.read(&kept).await?,
        vec![json!({ "isKept": false })]
    );
    assert_eq!(platform.take_collections().await?, vec![store.to_string()]);
    platform
        .ask(&owner, &format!("/stores/{store}/delete"), json!({}))
        .await?;
    assert!(platform.read(&kept).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_database_is_read_through_the_agent_of_its_server_or_a_probe() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let (server, probe, global) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem")
                   VALUES ('{server}', 1, '{{project}}', 'orders-db', 'orders-db', 'orders-db', 'postgresql')"#
            ),
            &format!(
                r#"INSERT INTO "ResourceAiAgent" ("version", "projectId", "resourceType", "resourceId",
                                                  "agentVersion", "connectionStatus", "lastAliveAt", "posture")
                   VALUES (1, '{{project}}', 'DatabaseServer', '{server}', '18.8.0', 'connected', now(),
                           '{{"dataObservability": {{"isOn": true, "workVersion": 2, "engine": "postgresql", "runsChecks": true, "runsCustomSql": true}}}}')"#
            ),
            &format!(
                r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
                   VALUES ('{probe}', 1, '{{project}}', 'Office', 'office', 'k1', '1.0.0', false),
                          ('{global}', 1, NULL, 'Everywhere', 'everywhere', 'k2', '1.0.0', true)"#
            ),
        ])
        .await?;
    assert_eq!(
        platform.ask(&ada, "/database-agents", json!({})).await?,
        json!({ "agents": [{
            "databaseServerId": server.to_string(), "name": "orders-db", "engine": "postgresql",
            "kind": "PostgreSQL", "state": "Ready", "agentVersion": "18.8.0", "runsCustomSql": true
        }] })
    );

    for (body, why) in [
        (
            json!({ "name": "Orders", "kind": "PostgreSQL" }),
            "Give a connection string, choose a probe",
        ),
        (
            json!({ "name": " ", "kind": "PostgreSQL" }),
            "Give the database a name.",
        ),
        (
            json!({ "name": "Cache", "kind": "Redis" }),
            "Choose one of: PostgreSQL, MySQL",
        ),
        (
            json!({ "name": "Orders", "kind": "PostgreSQL", "databaseServerId": server }),
            "Name the database on that server the agent reads",
        ),
        (
            json!({ "name": "Orders", "kind": "MySQL", "databaseServerId": server, "databaseName": "app" }),
            "That Database Agent reads another engine",
        ),
        (
            json!({ "name": "Orders", "kind": "Snowflake", "databaseServerId": server }),
            "A Database Agent reads PostgreSQL and MySQL databases",
        ),
        (
            json!({ "name": "Orders", "kind": "PostgreSQL", "probeId": global, "probeConnectionVariable": "ORDERS_DB" }),
            "Choose one of this project's own probes",
        ),
        (
            json!({ "name": "Orders", "kind": "PostgreSQL", "probeId": probe, "probeConnectionVariable": "PROBE_KEY" }),
            "Name the probe's environment variable",
        ),
        (
            json!({ "name": "Orders", "kind": "PostgreSQL", "probeId": probe, "probeConnectionVariable": "AZURE_ORDERS_DB" }),
            NAME_ONE_THE_PROBE_READS,
        ),
    ] {
        let (status, answer) = platform.post(&ada, "/stores/connect", body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            answer["error"]
                .as_str()
                .unwrap_or_default()
                .starts_with(why),
            "{body}: {answer}"
        );
    }

    let through_agent = platform
        .ask(
            &ada,
            "/stores/connect",
            json!({ "name": "Orders", "kind": "PostgreSQL", "databaseServerId": server, "databaseName": " app " }),
        )
        .await?;
    let store = through_agent["dataStoreId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    // The agent picks it up at its next poll: no worker is asked.
    assert!(platform.take_collections().await?.is_empty());
    let listed = platform.ask(&ada, "/stores", json!({})).await?;
    assert_eq!(listed["stores"][0]["collector"], "DatabaseAgent");
    assert_eq!(listed["stores"][0]["databaseServerName"], "orders-db");
    assert_eq!(listed["stores"][0]["agentState"], "Ready");

    // A probe reads it instead, from a variable that it reads.
    let (status, answer) = platform
        .post(
            &ada,
            &format!("/stores/{store}/update"),
            json!({ "connection": { "collector": "Probe", "probeId": probe, "probeConnectionVariable": "AWS_ORDERS_DB" } }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused(NAME_ONE_THE_PROBE_READS))
    );
    platform
        .ask(
            &ada,
            &format!("/stores/{store}/update"),
            json!({ "connection": { "collector": "Probe", "probeId": probe, "probeConnectionVariable": " ORDERS_DB " } }),
        )
        .await?;
    let settings = platform
        .ask(&ada, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(
        settings["connection"],
        json!({
            "collector": "Probe", "hasConnectionString": false,
            "probe": { "id": probe.to_string(), "name": "Office" },
            "probeConnectionVariable": "ORDERS_DB", "databaseServer": null, "databaseName": null,
            "agentState": null
        })
    );
    Ok(())
}

/// The names of what `list` of `answer` holds, in order.
fn names<'a>(answer: &'a Value, list: &str) -> Vec<&'a str> {
    let stores = answer[list].as_array().into_iter().flatten();
    let mut names: Vec<&str> = stores.filter_map(|store| store["name"].as_str()).collect();
    names.sort_unstable();
    names
}

/// A database is in the lists once something reads it, and the ones that nothing reads take no
/// place of it there, however many the project knows of.
#[tokio::test]
async fn every_database_that_something_reads_is_listed() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let (server, probe, cloud) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem")
                   VALUES ('{server}', 1, '{{project}}', 'orders-db', 'orders-db', 'orders-db', 'postgresql')"#
            ),
            &format!(
                r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
                   VALUES ('{probe}', 1, '{{project}}', 'Office', 'office', 'k1', '1.0.0', false)"#
            ),
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
                   VALUES ('{cloud}', 1, '{{project}}', 'acme', 'gcp', '{{}}'::jsonb, '', true)"#
            ),
            // Each way a store is read, and what comes close to one.
            &format!(
                r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "connectionString",
                                            "scanProbeId", "tableHealthDatabaseServerId", "cloudConnectionId",
                                            "watchedPaths", "databaseServerId")
                   SELECT 1, '{{project}}', way."name", way."name", way."kind", way."connection",
                          way."probe"::uuid, way."agent"::uuid, way."cloud"::uuid, way."paths", way."server"::uuid
                   FROM (VALUES
                       ('found', 'PostgreSQL', '', NULL, NULL, '{cloud}', NULL, '{server}'),
                       ('by-probe', 'PostgreSQL', NULL, '{probe}', NULL, NULL, NULL, NULL),
                       ('by-agent', 'MySQL', NULL, NULL, '{server}', NULL, NULL, '{server}'),
                       ('dataset', 'Google BigQuery Dataset', NULL, NULL, NULL, '{cloud}', NULL, NULL),
                       ('bucket', 'AWS S3 Bucket', NULL, NULL, NULL, '{cloud}', NULL, NULL),
                       ('bucket-watched', 'AWS S3 Bucket', NULL, NULL, NULL, '{cloud}', 'daily/', NULL)
                   ) way ("name", "kind", "connection", "probe", "agent", "cloud", "paths", "server")"#
            ),
            // Many of either: the first by name are read by nothing.
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "connectionString")
               SELECT 1, '{project}', named."name", named."name", 'PostgreSQL', named."connection"
               FROM (
                   SELECT 'a-found-' || n::text AS "name", NULL AS "connection" FROM generate_series(1, 600) n
                   UNION ALL
                   SELECT 'orders-' || n::text, 'kept' FROM generate_series(1, 600) n
               ) named"#,
        ])
        .await?;

    let listed = platform.ask(&ada, "/stores", json!({})).await?;
    let (of_orders, others): (Vec<&str>, Vec<&str>) = names(&listed, "stores")
        .into_iter()
        .partition(|name| name.starts_with("orders-"));
    assert_eq!(of_orders.len(), 600);
    assert_eq!(
        others,
        ["bucket-watched", "by-agent", "by-probe", "dataset"]
    );
    let overview = platform.ask(&ada, "/overview", json!({})).await?;
    assert_eq!(overview["storeCount"], 604);

    let of_server = json!({ "databaseServerId": server });
    let listed = platform
        .ask(&ada, "/stores/of-database-server", of_server)
        .await?;
    assert_eq!(names(&listed, "stores"), ["by-agent"]);
    Ok(())
}

/// A database is said to have as many alerts as monitors that watch it: none that is turned off,
/// archived or deleted.
#[tokio::test]
async fn a_database_has_the_alerts_that_watch_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let (watched, left) = (Uuid::new_v4(), Uuid::new_v4());
    let steps = |store: Uuid| {
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep", "value": { "metricMonitor": { "metricViewConfig": { "queryConfigs": [{
                "metricQueryData": { "filterData": {
                    "metricName": "oneuptime.data.table.hours.since.update",
                    "attributes": { "oneuptime.data.store.id": store.to_string() }
                } }
            }] } } }
        }] } })
    };
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "connectionString")
                   VALUES ('{watched}', 1, '{{project}}', 'orders', 'orders', 'PostgreSQL', 'kept'),
                          ('{left}', 1, '{{project}}', 'refunds', 'refunds', 'PostgreSQL', 'kept')"#
            ),
            r##"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority")
               VALUES (1, '{project}', 'Up', 'up', '#22c55e', 1)"##,
            &format!(
                r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                                          "monitorSteps", "disableActiveMonitoring", "isArchived", "deletedAt")
                   SELECT 1, '{{project}}', made."name", made."name", 'Metrics', status."_id", made."steps"::jsonb,
                          made."isOff", made."isArchived", made."deletedAt"::timestamptz
                   FROM "MonitorStatus" status, (VALUES
                       ('on', '{of_watched}', false, false, NULL),
                       ('off', '{of_left}', true, false, NULL),
                       ('archived', '{of_left}', false, true, NULL),
                       ('deleted', '{of_left}', false, false, '2026-12-17T10:00:00Z')
                   ) made ("name", "steps", "isOff", "isArchived", "deletedAt")
                   WHERE status."projectId" = '{{project}}'"#,
                of_watched = steps(watched),
                of_left = steps(left),
            ),
        ])
        .await?;
    let listed = platform.ask(&ada, "/stores", json!({})).await?;
    let alerts: Vec<(&str, u64)> = listed["stores"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|store| {
            Some((
                store["name"].as_str()?,
                store["alertMonitorCount"].as_u64()?,
            ))
        })
        .collect();
    assert_eq!(alerts, [("orders", 1), ("refunds", 0)]);
    Ok(())
}

/// The databases a cloud has are suggested, however many buckets it has besides.
#[tokio::test]
async fn a_database_is_suggested_among_thousands_of_buckets() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    platform
        .run(&[
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "discoveredFrom", "connectionString")
               SELECT 1, '{project}', found."name", found."name", found."kind", 'Cloud inventory', found."connection"
               FROM (
                   SELECT 'bucket-' || n::text AS "name", 'AWS S3 Bucket' AS "kind", NULL AS "connection"
                   FROM generate_series(1, 5500) n
                   UNION ALL VALUES
                       ('orders', 'AWS RDS Instance', NULL),
                       ('ledger', 'PostgreSQL', NULL),
                       ('payments', 'PostgreSQL', 'kept')
               ) found"#,
        ])
        .await?;
    let suggested = platform.ask(&ada, "/stores/suggestions", json!({})).await?;
    assert_eq!(names(&suggested, "suggestions"), ["ledger", "orders"]);
    Ok(())
}

#[tokio::test]
async fn who_may_read_and_who_may_connect() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let viewer = platform.member("TelemetryViewer").await?;
    let nobody = platform.member("ReadSecurityCase").await?;
    let store = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "connectionString")
               VALUES ('{store}', 1, '{{project}}', 'Orders', 'manual:1', 'PostgreSQL', 'kept')"#
        )])
        .await?;
    assert_eq!(
        ids(&platform.ask(&viewer, "/stores", json!({})).await?),
        vec![store.to_string().as_str()]
    );
    let settings = platform
        .ask(&viewer, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(settings["canEdit"], false);
    assert_eq!(settings["deleteRefusal"], "NotPermitted");
    for (caller, path) in [
        (&viewer, "/stores/connect".to_string()),
        (&viewer, format!("/stores/{store}/update")),
        (&viewer, format!("/stores/{store}/remove")),
        (&viewer, format!("/stores/{store}/delete")),
        (&viewer, format!("/stores/{store}/watch")),
        (&viewer, format!("/stores/{store}/collect-now")),
        (&nobody, "/stores".to_string()),
        (&nobody, "/stores/suggestions".to_string()),
        (&nobody, "/database-agents".to_string()),
    ] {
        let (status, answer) = platform.post(caller, &path, json!({})).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                refused("You do not have permission to do this in Data Observability.")
            ),
            "{path}"
        );
    }
    // Another project's store is not found.
    let other = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{other}', 1, 'Other', 'other')"#
            ),
            &format!(r#"UPDATE "DataStore" SET "projectId" = '{other}' WHERE "_id" = '{store}'"#),
        ])
        .await?;
    let (status, answer) = platform
        .post(&viewer, &format!("/stores/{store}/settings"), json!({}))
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Database not found."))
    );
    Ok(())
}

#[tokio::test]
async fn a_bucket_is_watched_by_the_paths_named_of_it() -> TestResult {
    let Some((_clickhouse, client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(client)).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let bucket = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isTableHealthEnabled")
                   VALUES ('{bucket}', 1, '{{project}}', 'exports', 'cloud:aws:exports', 'AWS S3 Bucket', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES (1, '{{project}}', '{bucket}', 'daily/', 'daily/')"#
            ),
        ])
        .await?;
    let saved = platform
        .ask(
            &ada,
            &format!("/storage-paths/{bucket}"),
            json!({ "watchedPaths": "/daily/\n\ndaily/\nraw" }),
        )
        .await?;
    assert_eq!(saved, json!({ "watchedPaths": "daily/\nraw" }));
    assert_eq!(
        platform.ask(&ada, "/storage-paths", json!({})).await?,
        json!({ "stores": [{
            "dataStoreId": bucket.to_string(), "name": "exports", "kind": "AWS S3 Bucket",
            "watchedPaths": "daily/\nraw", "status": null, "message": null, "collectedAt": null
        }], "count": 1 })
    );
    // With no paths left its tables are called dropped, not left to go late.
    let saved = platform
        .ask(
            &ada,
            &format!("/storage-paths/{bucket}"),
            json!({ "watchedPaths": " " }),
        )
        .await?;
    assert_eq!(saved, json!({ "watchedPaths": null }));
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "isDropped" FROM "DataAsset" WHERE "dataStoreId" = '{bucket}'"#
            ))
            .await?,
        vec![json!({ "isDropped": true })]
    );
    let (status, answer) = platform
        .post(
            &ada,
            &format!("/storage-paths/{}", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Bucket not found."))
    );
    Ok(())
}

/// Of 621 buckets, more than one answer holds, each is on a page and found by its name.
#[tokio::test]
async fn every_bucket_is_on_a_page_and_found_by_its_name() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    platform
        .run(&[
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "isArchived")
               SELECT 1, '{project}', named."name", named."name", named."kind", named."isArchived"
               FROM (
                   SELECT 'bucket-' || lpad(n::text, 4, '0') AS "name", 'AWS S3 Bucket' AS "kind",
                          false AS "isArchived"
                   FROM generate_series(1, 620) n
                   UNION ALL VALUES
                       ('web_Exports%2026', 'Google Cloud Storage Bucket', false),
                       ('web-exports-of-before', 'AWS S3 Bucket', true),
                       ('web-exports', 'PostgreSQL', false)
               ) named"#,
        ])
        .await?;
    // The first and the last bucket of each page, how many it holds, and how many there are.
    for (body, expected) in [
        (json!({}), json!(["bucket-0001", "bucket-0500", 500, 621])),
        (
            json!({ "skip": 25, "limit": 25 }),
            json!(["bucket-0026", "bucket-0050", 25, 621]),
        ),
        (
            json!({ "skip": 600, "limit": 9_000 }),
            json!(["bucket-0601", "web_Exports%2026", 21, 621]),
        ),
        (json!({ "skip": 700 }), json!([null, null, 0, 621])),
        (
            json!({ "search": " EXPORTS " }),
            json!(["web_Exports%2026", "web_Exports%2026", 1, 1]),
        ),
        (
            json!({ "search": "s%2" }),
            json!(["web_Exports%2026", "web_Exports%2026", 1, 1]),
        ),
        (
            json!({ "search": "bucket-06", "limit": 5 }),
            json!(["bucket-0600", "bucket-0604", 5, 21]),
        ),
        (json!({ "search": "bucket_" }), json!([null, null, 0, 0])),
        (
            json!({ "search": " " }),
            json!(["bucket-0001", "bucket-0500", 500, 621]),
        ),
    ] {
        let page = platform.ask(&ada, "/storage-paths", body.clone()).await?;
        let stores = page["stores"].as_array().ok_or("no stores")?;
        let name = |store: Option<&Value>| store.map(|store| store["name"].clone());
        let told = json!([
            name(stores.first()),
            name(stores.last()),
            stores.len(),
            page["count"]
        ]);
        assert_eq!(told, expected, "{body}");
    }
    let (status, answer) = platform
        .post(&ada, "/storage-paths", json!({ "search": 7 }))
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Give the search as a text.")
        )
    );
    Ok(())
}

/// A project's way to pay, as the test says it is.
#[derive(Debug)]
struct CannotPay;

#[async_trait::async_trait]
impl ou_domain_platform::data_observability::watched_tables::PaysAsItGoes for CannotPay {
    async fn can_use_pay_as_you_go(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(false)
    }
}

#[tokio::test]
async fn the_watched_tables_page_reads_what_the_project_s_tables_cost() -> TestResult {
    use ou_domain_platform::data_observability::watched_tables::{
        WatchedTableBilling, WatchedTablePricing,
    };
    let billing = WatchedTableBilling {
        billing_enabled: true,
        has_price: true,
        pricing: WatchedTablePricing {
            included_tables: 1.0,
            ..WatchedTablePricing::default()
        },
        pays_as_it_goes: Some(std::sync::Arc::new(CannotPay)),
    };
    let Some(platform) = Platform::start_with_watched_table_billing(billing).await? else {
        return Ok(());
    };
    let viewer = platform.member("DataObservabilityViewer").await?;
    let store = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "isTableHealthEnabled")
                   VALUES ('{store}', 1, '{{project}}', 'Shop database', 'a', 'PostgreSQL', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name", "assetKind")
                   VALUES (1, '{{project}}', '{store}', 'public.orders', 'orders', 'Table'),
                          (1, '{{project}}', '{store}', 'public.refunds', 'refunds', 'Table'),
                          (1, '{{project}}', '{store}', 'public.revenue', 'revenue', 'View')"#
            ),
        ])
        .await?;
    let answer = platform.ask(&viewer, "/watched-tables", json!({})).await?;
    assert_eq!(
        answer,
        json!({
            "isBilled": true,
            "isCharging": true,
            "tableCount": 2,
            "monthlyCostInUSD": 1,
            "pricing": {
                "includedTables": 1,
                "pricePerTableInUSD": 1,
                "volumeThresholdInTables": 1000,
                "volumePricePerTableInUSD": 0.25,
            },
            "canAddTables": false,
        })
    );
    // Someone outside Data Observability's readers is refused as Node refused them.
    let outsider = platform.member("ReadIncident").await?;
    let (status, _) = platform
        .post(&outsider, "/watched-tables", json!({}))
        .await?;
    assert_ne!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn collect_now_and_run_check_now_notify_custom_probe_immediately() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("DataObservabilityAdmin").await?;
    let probe_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let asset_id = Uuid::new_v4();
    let check_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
                   VALUES ('{probe_id}', 1, '{{project}}', 'Office probe', 'office-probe', 'probe-key', '18.8.0')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "isTableHealthEnabled", "scanProbeId",
                                            "probeConnectionVariable")
                   VALUES ('{store_id}', 1, '{{project}}', 'Office PG', 'manual:{store_id}',
                           'PostgreSQL', 'self-managed', true, '{probe_id}', 'OFFICE_PG_URL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId",
                                            "assetKey", "schemaName", "name")
                   VALUES ('{asset_id}', 1, '{{project}}', '{store_id}', 'public.orders', 'public', 'orders')"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId",
                                            "name", "checkType")
                   VALUES ('{check_id}', 1, '{{project}}', '{store_id}', '{asset_id}', 'Row count', 'Row Count')"#
            ),
        ])
        .await?;

    let hints =
        ProbePendingWorkHints::new(Some(std::sync::Arc::clone(&platform.state.workspace_cache)));
    let probe_key = probe_id.to_string();
    let is_data_obs_pending = |work: Option<ProbePendingWork>| {
        work.is_some_and(|w| {
            w.flags
                .get(pending_work_feature::DATA_OBSERVABILITY)
                .copied()
                .unwrap_or(false)
        })
    };
    assert!(
        !is_data_obs_pending(hints.get_hints_fresh(&probe_key).await),
        "probe should start without pending dataObservability work"
    );

    // 1. Collect Now notifies the custom probe immediately.
    let asked = platform
        .ask(&ada, &format!("/stores/{store_id}/collect-now"), json!({}))
        .await?;
    assert!(asked["requestedAt"].is_string(), "{asked}");
    assert!(
        is_data_obs_pending(hints.get_hints_fresh(&probe_key).await),
        "collect-now must mark dataObservability pending on the store's probe"
    );

    // Clear the hint as if the probe polled and found nothing left, then verify Run Check Now also
    // wakes the probe immediately.
    hints
        .record_poll_outcome(
            &probe_key,
            pending_work_feature::DATA_OBSERVABILITY,
            false,
            Some(chrono::Utc::now() + chrono::Duration::seconds(10)),
            None,
        )
        .await;
    assert!(
        !is_data_obs_pending(hints.get_hints_fresh(&probe_key).await),
        "hint should be cleared before run-now"
    );

    platform
        .ask(&ada, &format!("/checks/{check_id}/run-now"), json!({}))
        .await?;
    assert!(
        is_data_obs_pending(hints.get_hints_fresh(&probe_key).await),
        "run-now must mark dataObservability pending on the check's store's probe"
    );
    Ok(())
}
