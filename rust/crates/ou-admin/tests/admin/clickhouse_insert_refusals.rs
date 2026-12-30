//! The inserts ClickHouse refuses (#14998, the `clickhouse-health` row of
//! table 2; the Node release's `clickhouse-inserts-refused`, #12765): a real
//! ClickHouse refuses inserts into a replicated table that lost its metadata
//! in Keeper, the client keeps the refusal in a real Valkey, and OneUptime
//! Health says it with the fix of a read-only table, until an insert into
//! the table goes through. In a database and under a Valkey key of this
//! test's own, taken out after.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, Uri};
use axum::Router;
use chrono::Utc;
use ou_admin::clickhouse_insert_refusals::{install_with_key, read_insert_refusals};
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_db_ch::insert_refusals::refusal_code;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, InsertCompression};
use parking_lot::Mutex;
use tokio::net::TcpListener;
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

/// A ClickHouse whose disk is full until it is said to have room again.
struct FillingDisk {
    url: String,
    is_full: Arc<AtomicBool>,
    /// The rows it took.
    taken: Arc<Mutex<Vec<String>>>,
}

async fn clickhouse_with_a_full_disk() -> std::io::Result<FillingDisk> {
    let is_full = Arc::new(AtomicBool::new(true));
    let taken: Arc<Mutex<Vec<String>>> = Arc::default();
    let answer = {
        let (is_full, taken) = (Arc::clone(&is_full), Arc::clone(&taken));
        move |uri: Uri, rows: String| async move {
            if uri.path() == "/ping" {
                return (StatusCode::OK, "Ok.\n");
            }
            if is_full.load(Ordering::SeqCst) {
                let refused = "Code: 243. DB::Exception: Cannot reserve 1.00 MiB, not enough space. (NOT_ENOUGH_SPACE)";
                return (StatusCode::INTERNAL_SERVER_ERROR, refused);
            }
            taken.lock().extend(rows.lines().map(str::to_string));
            (StatusCode::OK, "")
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(answer)).await;
    });
    Ok(FillingDisk {
        url,
        is_full,
        taken,
    })
}

/// The refused inserts Health names: each one's id and sentence.
type Said = Vec<(String, String)>;

fn names(said: &Said, id: &str) -> bool {
    said.iter().any(|(named, _)| named == id)
}

/// What Health says of refused inserts, read again and again until `is_done` holds of it: every
/// reading.
async fn said_until(
    health: &PgInstallationHealthFindings,
    is_done: impl Fn(&Said) -> bool,
) -> Result<Vec<Said>, String> {
    let mut readings: Vec<Said> = Vec::new();
    for _ in 0..100 {
        let found = health.evaluate_detailed().await.findings.into_iter();
        let said: Said = found
            .filter(|finding| finding.id.starts_with("clickhouse-inserts-refused"))
            .map(|finding| (finding.id, finding.sentence))
            .collect();
        let is_done = is_done(&said);
        readings.push(said);
        if is_done {
            return Ok(readings);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("still said: {:?}", readings.last()))
}

/// #17334: while ClickHouse refuses them, the rows the server keeps are said to be kept, and
/// since when. Only rows there is no more room for are said not to be saved, and nothing is said
/// once ClickHouse has taken the others.
#[tokio::test]
async fn rows_that_are_kept_while_clickhouse_refuses_them_are_never_said_to_be_lost() -> TestResult
{
    const LOST: &str = "clickhouse-inserts-refused-243";
    const KEPT: &str = "clickhouse-inserts-refused-243-kept";
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    // The one Health reads the rest of its ClickHouse checks from.
    let Some(readable) = client_on("default")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let key = format!(
        "ou-admin-test:{}:clickhouse-insert-refusals",
        Uuid::new_v4()
    );
    install_with_key(Arc::clone(&valkey), &key);
    let health = PgInstallationHealthFindings::new(pool)
        .with_install_kind(InstallKind::Kubernetes)
        .with_clickhouse(Arc::new(readable))
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_insert_refusals_key(&key);
    let clickhouse = clickhouse_with_a_full_disk().await?;
    let mut config = ClickHouseConfig::new(clickhouse.url.clone());
    config.insert_compression = InsertCompression::None;
    let client = ClickHouseClient::new(config)?.writing_behind();
    let began = Utc::now();
    client
        .insert_behind("MonitorLogV4", b"{\"check\":1}\n".to_vec())
        .await?;
    let readings = said_until(&health, |said| names(said, KEPT)).await?;
    assert!(
        !readings.iter().any(|said| names(said, LOST)),
        "{readings:?}"
    );
    let kept = read_insert_refusals(&valkey, &key, Utc::now()).await?;
    let since = kept.first().and_then(|refusal| refusal.kept_since);
    assert!(since.is_some_and(|since| since >= began), "{kept:?}");
    let said = readings.last().and_then(|said| said.first());
    let (_, sentence) = said.ok_or("a finding")?;
    assert!(
        sentence.starts_with("ClickHouse refused inserts into Monitor Log: NOT_ENOUGH_SPACE,")
            && sentence.contains("OneUptime has kept that telemetry since "),
        "{sentence}"
    );

    // More than there is room for: these rows are lost, and the others still wait.
    let too_many = vec![b'1'; 64 * 1024 * 1024];
    client.insert_behind("MonitorLogV4", too_many).await?;
    let readings = said_until(&health, |said| names(said, LOST)).await?;
    let said = readings.last().ok_or("a reading")?;
    assert!(names(said, KEPT), "{said:?}");

    // The disk has room again: what waited is written, and nothing is said.
    clickhouse.is_full.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(20), client.finish_behind()).await?;
    said_until(&health, Vec::is_empty).await?;
    assert_eq!(*clickhouse.taken.lock(), ["{\"check\":1}"]);
    valkey.delete(&key).await?;
    Ok(())
}
