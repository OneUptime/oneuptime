//! The ClickHouse page of OneUptime Health and the support bundle on a real
//! ClickHouse, in a database of a test's own.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use ou_admin::build_admin_router;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::support_bundle_probes::clickhouse_diagnostics;
use ou_db_ch::testing::client_for;
use ou_db_ch::ClickHouseClient;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};

use crate::audit_coverage::{
    master_auth, req_json, state_with_pg, AllEnterpriseFeatures, StubSessionConfirmation,
};
use crate::support::{seed_master_admin, TestResult};

type Fixture = (TestClickHouseDatabase, Arc<ClickHouseClient>);

/// A database of the test's own with one row, `body`, in a table of
/// telemetry; `None` to skip.
async fn one_event(
    body: &str,
) -> Result<Option<Fixture>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(database) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = client_for(&database)?;
    client
        .execute_on_server(&format!("CREATE DATABASE {}", database.database()))
        .await?;
    client
        .execute("CREATE TABLE EventLocal (id UInt64, body String) ENGINE = MergeTree ORDER BY id")
        .await?;
    client
        .execute(&format!("INSERT INTO EventLocal VALUES (1, '{body}')"))
        .await?;
    Ok(Some((database, Arc::new(client))))
}

/// What `answer` lists of the test's own database.
fn of_the_test(listed: &Value, database: &TestClickHouseDatabase) -> Option<Value> {
    let mut found = listed.as_array().into_iter().flatten();
    found
        .find(|mutation| mutation["database"] == database.database())
        .cloned()
}

/// A mutation that keeps failing is on the page and in the support bundle:
/// since when and when it last failed, as moments a browser reads the same
/// in every zone, and ClickHouse's own reason, with its secrets hidden and
/// not longer than 500 letters. The fix kills that one, once, and Instance
/// Logs say who did.
#[tokio::test]
async fn a_mutation_that_keeps_failing_is_said_and_killed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let body = format!("password=hunter2 {}", "x".repeat(600));
    let Some((database, client)) = one_event(&body).await? else {
        return Ok(());
    };
    let started = Utc::now();
    client
        .execute(
            "ALTER TABLE EventLocal UPDATE body = toString(toUInt64(body)) WHERE id = 1 \
             SETTINGS mutations_sync = 0",
        )
        .await?;

    let master = seed_master_admin(&pool).await?;
    let (auth, authorization) = master_auth(master, Some("sess-clickhouse"))?;
    let headers = [("authorization", authorization.as_str())];
    let confirmed = Arc::new(StubSessionConfirmation {
        allow: AtomicBool::new(true),
    });
    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let router = build_admin_router(
        state_with_pg(pool.clone(), secrets)
            .with_auth_resolver(auth)
            .with_clickhouse(Arc::clone(&client))
            .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
            .with_session_confirmation(confirmed),
    );
    let page = async || {
        let uri = "/api/admin/health/clickhouse-mutations";
        req_json(&router, Method::GET, uri, &headers, None).await
    };

    // ClickHouse tries it on its own, in the background.
    let mut failing = None;
    for _ in 0..600 {
        let (_, answer) = page().await?;
        failing = of_the_test(&answer["mutations"], &database)
            .filter(|mutation| !mutation["failReason"].is_null())
            .map(|mutation| (answer, mutation));
        if failing.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (answer, mutation) = failing.ok_or("the mutation did not fail")?;
    assert_eq!(answer["checked"], true);
    for count in ["unfinished", "failed"] {
        assert!(answer[count].as_u64() >= Some(1), "{count}: {answer}");
    }
    assert_eq!(mutation["table"], "EventLocal");
    assert_eq!(mutation["partsToDo"], 1);
    for moment in ["createdAt", "failedAt"] {
        let said = mutation[moment].as_str().ok_or(moment)?;
        let at = DateTime::parse_from_rfc3339(said)?.with_timezone(&Utc);
        let after = (at - started).num_seconds();
        assert!((-2..=90).contains(&after), "{moment}: {said}, {started}");
    }
    let reason = mutation["failReason"].as_str().ok_or("the reason")?;
    assert!(reason.contains("password = [REDACTED]"), "{reason}");
    assert!(!reason.contains("hunter2"), "{reason}");
    assert_eq!(reason.chars().count(), 500, "{reason}");

    let bundle = clickhouse_diagnostics(Some(client.as_ref()), "oneuptime").await;
    let bundled = of_the_test(&bundle["mutations"]["items"], &database).ok_or("not bundled")?;
    assert_eq!(bundled["mutationId"], mutation["mutationId"]);
    assert_eq!(bundled["createTime"], mutation["createdAt"]);
    assert_eq!(bundled["latestFailReason"], mutation["failReason"]);
    assert_eq!(bundled["isDone"], 0);
    assert!(bundle["mutations"]["total"].as_u64() >= Some(1), "{bundle}");

    let named = json!({
        "database": mutation["database"],
        "table": mutation["table"],
        "mutation": mutation["mutationId"],
    });
    let mutation_named = format!(
        "Mutation {} of {}.EventLocal",
        mutation["mutationId"].as_str().unwrap_or_default(),
        database.database()
    );
    let uri = "/api/admin/health/actions/kill-clickhouse-mutation";
    for (is_done, words) in [
        (true, format!("{mutation_named} killed.")),
        (
            false,
            format!("{mutation_named} is no longer failing: it finished or was killed in the meantime, and nothing was killed."),
        ),
    ] {
        let (status, answer) =
            req_json(&router, Method::POST, uri, &headers, Some(named.clone())).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["isDone"], is_done, "{answer}");
        let template = answer["words"].as_str().unwrap_or_default().to_string();
        let said = ["mutation", "database", "table"].iter().fold(template, |said, name| {
            let value = answer["values"][name].as_str().unwrap_or_default();
            said.replace(&format!("{{{{{name}}}}}"), value)
        });
        assert_eq!(said, words);
    }
    let (_, answer) = page().await?;
    assert_eq!(of_the_test(&answer["mutations"], &database), None);
    let logged: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "status", "metadata" FROM "InstanceHealthLog"
           WHERE "eventType" = 'ClickHouseMutationKilled'"#,
    )
    .fetch_all(&pool)
    .await?;
    let [(status, metadata)] = logged.as_slice() else {
        return Err(format!("one line in Instance Logs: {logged:?}").into());
    };
    assert_eq!(status, "Succeeded");
    assert_eq!(metadata["mutation"], named["mutation"]);
    assert_eq!(metadata["byUserId"], master.to_string());
    Ok(())
}

/// The page says how much each table of telemetry holds, all of it and on
/// each server, and leaves out the databases of others.
#[tokio::test]
async fn the_size_of_each_table_is_said_for_each_server() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_database, client)) = one_event("an event").await? else {
        return Ok(());
    };
    let master = seed_master_admin(&pool).await?;
    let (auth, authorization) = master_auth(master, None)?;
    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let router = build_admin_router(
        state_with_pg(pool, secrets)
            .with_auth_resolver(auth)
            .with_clickhouse(client),
    );
    let uri = "/api/admin/health/clickhouse-capacity";
    let headers = [("authorization", authorization.as_str())];
    let (status, answer) = req_json(&router, Method::GET, uri, &headers, None).await?;
    assert_eq!(status, StatusCode::OK);
    let [table] = answer["topTables"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    else {
        return Err(format!("one table: {answer}").into());
    };
    assert_eq!(table["name"], "EventLocal");
    let size = &table["sizeInBytes"];
    assert!(size.as_u64() > Some(0), "{table}");
    let servers = answer["localTableSizesByShard"]
        .as_array()
        .ok_or("servers")?;
    assert!(!servers.is_empty(), "{answer}");
    for server in servers {
        assert_eq!(server["tableName"], "EventLocal");
        assert_eq!(&server["sizeInBytes"], size);
        assert_eq!(server["rowCount"], 1);
        assert_eq!(server["partCount"], 1);
        assert!(!server["host"].as_str().unwrap_or_default().is_empty());
    }
    Ok(())
}
