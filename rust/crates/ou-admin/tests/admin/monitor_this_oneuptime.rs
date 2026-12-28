//! Admin Dashboard > Settings > Monitor This OneUptime where a part of it cannot be read, or was
//! never finished. What it makes on a server with all its hooks, `ou-app` tests.

use std::error::Error;
use std::future::Future;

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_admin::build_admin_router;
use ou_admin::certificates::EncryptionSecrets;
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::audit_coverage::{master_auth, req_json, state_with_pg};
use crate::record_service::record_service;
use crate::support::seed_master_admin;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const SECRET: &str = "an encryption secret";

/// The page, as a master admin has it open.
struct Page {
    server: Router,
    authorization: String,
}

impl Page {
    async fn open(pool: &PgPool) -> TestResult<Self> {
        let (auth, authorization) = master_auth(seed_master_admin(pool).await?, None)?;
        let state = state_with_pg(pool.clone(), EncryptionSecrets::new(SECRET, None))
            .with_record_service(record_service(pool, SECRET)?)
            .with_auth_resolver(auth);
        let server = build_admin_router(state);
        Ok(Self {
            server,
            authorization,
        })
    }

    async fn ask(&self, method: Method, sent: Option<Value>) -> TestResult<(StatusCode, Value)> {
        let headers = [("authorization", self.authorization.as_str())];
        let path = "/api/admin/self-monitoring";
        req_json(&self.server, method, path, &headers, sent).await
    }

    /// What it shows once it is turned on.
    async fn turned_on(&self) -> TestResult<Value> {
        let sent = Some(json!({ "enabled": true }));
        let (status, shown) = self.ask(Method::POST, sent).await?;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["enabled"], true);
        Ok(shown)
    }
}

/// What `meanwhile` comes to while `table` cannot be read.
async fn without<T>(
    pool: &PgPool,
    table: &str,
    meanwhile: impl Future<Output = TestResult<T>>,
) -> TestResult<T> {
    let rename = |from: &str, to: &str| {
        sqlx::AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
    };
    sqlx::query(rename(table, "Away")).execute(pool).await?;
    let done = meanwhile.await;
    sqlx::query(rename("Away", table)).execute(pool).await?;
    done
}

/// A record that could not be read is not said to be gone.
#[tokio::test]
async fn the_page_fails_where_a_part_of_it_cannot_be_read() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let page = Page::open(&pool).await?;
    let shown = page.turned_on().await?;
    for table in [
        "Project",
        "Dashboard",
        "Monitor",
        "TelemetryIngestionKey",
        "Service",
    ] {
        let (status, _) = without(&pool, table, page.ask(Method::GET, None)).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{table}");
    }
    let again = page.ask(Method::GET, None).await?;
    assert_eq!(again, (StatusCode::OK, shown));
    Ok(())
}

/// Its monitors are made once, each with the severity of its alerts: none while the severities
/// cannot be read, and none a second time after a setup that stopped before it noted them.
#[tokio::test]
async fn its_monitors_are_made_once_and_whole() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let page = Page::open(&pool).await?;
    // Its project gets its statuses and severities from hooks that do not run here.
    let shown = page.turned_on().await?;
    assert_eq!(shown["monitors"], json!([]));
    let project = shown["project"]["id"].as_str().ok_or("no project")?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color",
               "priority", "isOperationalState", "isOfflineState")
           VALUES (1, $1::uuid, 'Operational', 'operational', '#22c55e', 1, true, false),
                  (1, $1::uuid, 'Offline', 'offline', '#ef4444', 2, false, true)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let severity: String = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1::uuid, 'High', 'high', '#ef4444', 1) RETURNING "_id"::text"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let shown = without(&pool, "AlertSeverity", page.turned_on()).await?;
    assert_eq!(shown["monitors"], json!([]));

    let shown = page.turned_on().await?;
    let made = shown["monitors"].as_array().ok_or("no monitors")?;
    assert_eq!(made.len(), 6, "{shown}");
    let naming_it: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Monitor" WHERE position($1 IN "monitorSteps"::text) > 0"#,
    )
    .bind(&severity)
    .fetch_one(&pool)
    .await?;
    assert_eq!(naming_it, 6);

    let last = made[5]["id"].as_str().ok_or("no id")?;
    sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1::uuid"#)
        .bind(last)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "selfMonitoring" = "selfMonitoring" || '{"monitorIds": []}'"#,
    )
    .execute(&pool)
    .await?;
    let shown = page.turned_on().await?;
    let again = shown["monitors"].as_array().ok_or("no monitors")?;
    assert_eq!(again.len(), 6, "{shown}");
    assert_eq!(again[..5], made[..5]);
    assert_eq!(again[5]["name"], made[5]["name"]);
    let there: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "Monitor""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(there, 6);
    Ok(())
}

/// With a key that this server cannot decrypt nothing is sent: the page says so, and turning it
/// on again makes a key that can be sent with.
#[tokio::test]
async fn a_key_that_cannot_be_decrypted_is_replaced() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let page = Page::open(&pool).await?;
    let first = page.turned_on().await?;
    assert_eq!(first["isIngestionKeyUsable"], true);
    let of_another_server = ou_crypto::encrypt("a key", "another encryption secret");
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "secretKey" = $1"#)
        .bind(of_another_server)
        .execute(&pool)
        .await?;
    let (_, shown) = page.ask(Method::GET, None).await?;
    assert_eq!(shown["isIngestionKeyUsable"], false);
    assert_eq!(shown["ingestionKey"], first["ingestionKey"]);

    let again = page.turned_on().await?;
    assert_eq!(again["isIngestionKeyUsable"], true);
    assert_ne!(again["ingestionKey"]["id"], first["ingestionKey"]["id"]);
    for kept in ["project", "dashboard"] {
        assert_eq!(again[kept], first[kept]);
    }
    Ok(())
}
