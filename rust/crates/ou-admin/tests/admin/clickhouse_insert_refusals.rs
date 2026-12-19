//! The inserts ClickHouse refuses (#14998, the `clickhouse-health` row of
//! table 2; the Node release's `clickhouse-inserts-refused`, #12765): a real
//! ClickHouse refuses inserts into a replicated table that lost its metadata
//! in Keeper, the client keeps the refusal in a real Valkey, and OneUptime
//! Health says it with the fix of a read-only table, until an insert into
//! the table goes through. In a database and under a Valkey key of this
//! test's own, taken out after.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::clickhouse_insert_refusals::{install_with_key, read_insert_refusals};
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_db_ch::insert_refusals::refusal_code;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// A client of the test ClickHouse on `database`; `None` to skip.
fn client_on(
    database: &str,
) -> Result<Option<ClickHouseClient>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(clickhouse) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(None);
    };
    let url = url::Url::parse(&clickhouse)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
    config.database = database.to_string();
    config.username = url.username().to_string();
    config.password = url.password().unwrap_or_default().to_string();
    Ok(Some(ClickHouseClient::new(config)?))
}

/// The refusals kept under `key` once `is_done` holds of them, read again
/// while the client's write to Valkey is on its way.
async fn kept_once(
    valkey: &ValkeyCacheBackend,
    key: &str,
    is_done: impl Fn(&[ou_admin::clickhouse_insert_refusals::InsertRefusal]) -> bool,
) -> Result<Vec<ou_admin::clickhouse_insert_refusals::InsertRefusal>, String> {
    let mut kept = Vec::new();
    for _ in 0..40 {
        kept = read_insert_refusals(valkey, key, Utc::now()).await?;
        if is_done(&kept) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(kept)
}

/// An insert ClickHouse refuses as its table is read-only is said, a
/// finding of its reason, with the fix of a read-only table; once the
/// replica is restored, the insert that goes through clears it.
#[tokio::test]
async fn an_insert_clickhouse_refuses_is_said_with_its_fix_until_one_goes_through() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let Some(admin) = client_on("default")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let key = format!(
        "ou-admin-test:{}:clickhouse-insert-refusals",
        Uuid::new_v4()
    );
    install_with_key(Arc::clone(&valkey), &key);
    let database = format!("ou_refusals_{}", Uuid::new_v4().simple());
    admin
        .execute(&format!("CREATE DATABASE {database}"))
        .await?;
    let client = Arc::new(client_on(&database)?.ok_or("ClickHouse")?);
    let run = async {
        // A replicated table whose metadata Keeper lost: ClickHouse keeps it
        // read-only, and refuses every insert into it.
        let zk_path = format!("/clickhouse/tables/{database}/LogItemV3");
        client
            .execute(&format!(
                "CREATE TABLE LogItemV3 (body String) \
                 ENGINE = ReplicatedMergeTree('{zk_path}', 'r1') ORDER BY tuple()"
            ))
            .await?;
        client.execute("DETACH TABLE LogItemV3").await?;
        admin
            .execute(&format!("SYSTEM DROP REPLICA 'r1' FROM ZKPATH '{zk_path}'"))
            .await?;
        client.execute("ATTACH TABLE LogItemV3").await?;
        let health = || {
            PgInstallationHealthFindings::new(pool.clone())
                .with_install_kind(InstallKind::Kubernetes)
                .with_clickhouse(Arc::clone(&client))
                .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
                .with_insert_refusals_key(&key)
        };

        let refused = client
            .insert_json_each_row_bytes("LogItemV3", b"{\"body\":\"refused\"}\n")
            .await
            .err()
            .ok_or("ClickHouse refuses the insert")?;
        assert_eq!(refusal_code(&refused), Some("242"), "{refused}");
        let kept = kept_once(&valkey, &key, |kept| !kept.is_empty()).await?;
        assert_eq!(
            kept.iter()
                .map(|refusal| (refusal.table.as_str(), refusal.code))
                .collect::<Vec<_>>(),
            vec![("LogItemV3", "242")]
        );

        let report = health().evaluate_detailed().await;
        let found = report
            .findings
            .iter()
            .find(|finding| finding.id == "clickhouse-inserts-refused-242")
            .ok_or_else(|| format!("the refused inserts: {:?}", ids(&report)))?;
        assert_eq!(found.level, InstallationHealthLevel::Fix);
        assert!(
            found.sentence.starts_with(
                "ClickHouse refused inserts into Log: TABLE_IS_READ_ONLY, most recently at "
            ),
            "{}",
            found.sentence
        );
        assert!(
            found
                .fix_sentence
                .as_deref()
                .is_some_and(|fix| fix.starts_with(
                    "Free ClickHouse's disk if it is full, and check that Keeper is running"
                )),
            "{:?}",
            found.fix_sentence
        );
        assert_eq!(
            found.guide_path.as_deref(),
            Some("/docs/self-hosted/clickhouse-disk#when-clickhouse-refuses-telemetry")
        );

        // The replica's metadata restored, ClickHouse takes the table's
        // inserts again: nothing is said.
        client.execute("SYSTEM RESTORE REPLICA LogItemV3").await?;
        client
            .insert_json_each_row_bytes("LogItemV3", b"{\"body\":\"taken\"}\n")
            .await?;
        let kept = kept_once(&valkey, &key, <[_]>::is_empty).await?;
        assert_eq!(kept, Vec::new());
        let report = health().evaluate_detailed().await;
        assert!(
            !ids(&report)
                .iter()
                .any(|id| id.starts_with("clickhouse-inserts-refused")),
            "{:?}",
            ids(&report)
        );
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    };
    let ran = run.await;
    valkey.delete(&key).await?;
    admin
        .execute(&format!("DROP TABLE IF EXISTS {database}.LogItemV3 SYNC"))
        .await?;
    admin.execute(&format!("DROP DATABASE {database}")).await?;
    ran
}

/// An insert ClickHouse refuses because it no longer takes OneUptime's
/// password is said with the install's way to set the password (#15665):
/// ClickHouse 26 answers it over HTTP with 401 and code 194
/// (`REQUIRED_PASSWORD`), which the Node release never read.
#[tokio::test]
async fn an_insert_with_a_password_clickhouse_does_not_take_is_said_with_how_to_set_it(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    // OneUptime's user, with a password ClickHouse does not have.
    let Some(clickhouse) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(());
    };
    let url = url::Url::parse(&clickhouse)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
    config.username = url.username().to_string();
    config.password = format!("not-{}", Uuid::new_v4().simple());
    let refused_client = ClickHouseClient::new(config)?;
    // The client Health reads ClickHouse with: its insert checks run only where it has one.
    let client = Arc::new(client_on("default")?.ok_or("ClickHouse")?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let key = format!(
        "ou-admin-test:{}:clickhouse-insert-refusals",
        Uuid::new_v4()
    );
    install_with_key(Arc::clone(&valkey), &key);
    let run = async {
        let refused = refused_client
            .insert_json_each_row_bytes("LogItemV3", b"{\"body\":\"refused\"}\n")
            .await
            .err()
            .ok_or("ClickHouse refuses the password")?;
        assert!(refused.to_string().contains("Code: 194"), "{refused}");
        assert_eq!(refusal_code(&refused), Some("516"), "{refused}");
        let kept = kept_once(&valkey, &key, |kept| !kept.is_empty()).await?;
        assert_eq!(
            kept.iter()
                .map(|refusal| (refusal.table.as_str(), refusal.code))
                .collect::<Vec<_>>(),
            vec![("LogItemV3", "516")]
        );
        for (kind, fix) in [
            (
                InstallKind::Kubernetes,
                "ClickHouse no longer takes OneUptime's user name and password. Set the ClickHouse user and password in the Helm values to the ones ClickHouse has, and run helm upgrade.",
            ),
            (
                InstallKind::DockerCompose,
                "ClickHouse no longer takes OneUptime's user name and password. Set CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env to the ones ClickHouse has, and run npm start.",
            ),
        ] {
            let report = PgInstallationHealthFindings::new(pool.clone())
                .with_install_kind(kind)
                .with_clickhouse(Arc::clone(&client))
                .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
                .with_insert_refusals_key(&key)
                .evaluate_detailed()
                .await;
            let found = report
                .findings
                .iter()
                .find(|finding| finding.id == "clickhouse-inserts-refused-516")
                .ok_or_else(|| format!("the refused inserts: {:?}", ids(&report)))?;
            assert_eq!(found.level, InstallationHealthLevel::Fix);
            assert!(
                found.sentence.starts_with(
                    "ClickHouse refused inserts into Log: AUTHENTICATION_FAILED, most recently at "
                ),
                "{}",
                found.sentence
            );
            assert_eq!(found.fix_sentence.as_deref(), Some(fix), "{kind:?}");
        }
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    };
    let ran = run.await;
    valkey.delete(&key).await?;
    ran
}
