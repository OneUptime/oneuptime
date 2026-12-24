//! What Node's StatusAPI says of the datastores, and `/status/ready`.

use std::time::Duration;

use ou_app::boot::{start, BootPolicy, BootStep};
use ou_app::datastores::{clickhouse_client, Datastores, PostgresTlsInfo};
use ou_app::health::{not_ready_answer, within, Health};
use ou_config::ClickHouseSettings;
use ou_db_pg::migration_lock_wait::LockWaits;
use ou_db_pg::migration_progress::{
    MigrationProgress, DATA_MIGRATION, MIGRATION_HEARTBEAT_INTERVAL,
};
use ou_runtime::app_metrics::health::DEPENDENCY_CHECK_COUNT;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use crate::support::{closed_port, get, unreachable_pool, Services, TestResult, LIMIT};

fn unreachable() -> TestResult<Datastores> {
    Ok(Datastores {
        postgres: unreachable_pool()?,
        postgres_waiters: ou_db_pg::PgPoolWaiters::new(),
        postgres_tls: PostgresTlsInfo::default(),
        read_replica: None,
        clickhouse: clickhouse_client(&ClickHouseSettings {
            url: format!("http://127.0.0.1:{}", closed_port()?),
            username: "default".into(),
            password: String::new(),
            database: "default".into(),
            cluster: String::new(),
            sharding_key: None,
            tls: None,
        })?,
        cache: None,
        blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
        local_cache: std::sync::Arc::new(ou_cache::LocalCacheBackend::new(1024)),
    })
}

#[tokio::test]
async fn a_check_that_does_not_answer_in_time_fails() {
    let slow = within(Duration::from_millis(10), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        Ok::<(), String>(())
    })
    .await;
    assert_eq!(slow, Err("it did not answer in time".to_string()));
}

/// Whoever waits for an upgrade reads which migration it is at, and since when (#18170).
#[tokio::test]
async fn a_server_that_starts_names_the_migration_it_applies() -> TestResult {
    let held = BootStep::new(
        "the migrations",
        std::future::pending::<Result<String, String>>,
    );
    let starting = start(vec![held], BootPolicy::default(), "OneUptime".into());
    let open = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    let (starting, open) = (not_ready_answer(&starting), not_ready_answer(&open));
    assert_eq!(starting(), None);
    let progress = MigrationProgress::start(
        DATA_MIGRATION,
        "Repair:KubernetesCostsCountedOnce",
        2,
        5,
        &LockWaits::unknown(),
        MIGRATION_HEARTBEAT_INTERVAL,
    );
    let said = starting().ok_or("the running migration is not told")?;
    assert_eq!(said["phase"], "migrating");
    assert_eq!(said["migration"], "Repair:KubernetesCostsCountedOnce");
    let sentence = said["error"].as_str().unwrap_or_default();
    let begins = "Applying data migration Repair:KubernetesCostsCountedOnce (2 of 5), ";
    assert!(sentence.starts_with(begins), "{sentence}");
    // A server that has started is not held up by what it does beside its work.
    assert_eq!(open(), None);
    progress.finished();
    assert_eq!(starting(), None);
    Ok(())
}

#[tokio::test]
async fn datastores_that_do_not_answer_are_reported() -> TestResult {
    let health = Health::new(&unreachable()?);
    let open = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    let ready = health.ready_check(&open);
    assert_eq!(
        ready(),
        Err("PostgreSQL is not ready: not checked yet".to_string())
    );
    health.check_now().await;
    assert!(ready().is_err_and(|error| error.starts_with("PostgreSQL is not ready: ")));

    let held = BootStep::new(
        "the migrations",
        std::future::pending::<Result<String, String>>,
    );
    let starting = start(vec![held], BootPolicy::default(), "OneUptime".into());
    let waiting = health.ready_check(&starting);
    assert_eq!(starting.waiting_for().as_deref(), Some("the migrations"));
    assert_eq!(
        waiting(),
        Err("The server is starting: the migrations.".to_string())
    );

    let routes = health.routes();
    let database = get(&routes, "/status/database", &[]).await?;
    assert_eq!(database.status, 500);
    assert_eq!(database.json()?["message"], "Database is not connected");
    let cache = get(&routes, "/api/status/global-cache", &[]).await?;
    assert_eq!(cache.status, 200);
    let analytics = get(&routes, "/status/analytics-database", &[]).await?;
    assert_eq!(
        analytics.json()?["message"],
        "Analytics database is not connected"
    );
    // Each answer is counted by its datastore and how it went, as Node's StatusAPI counted it.
    let counted = |dependency: &str, outcome: &str| {
        DEPENDENCY_CHECK_COUNT.sum_of(&[("dependency", dependency), ("outcome", outcome)])
    };
    assert_eq!(counted("database", "failure"), 1.0);
    assert_eq!(counted("database", "success"), 0.0);
    assert_eq!(counted("global_cache", "success"), 1.0);
    assert_eq!(counted("analytics_database", "failure"), 1.0);
    Ok(())
}

/// Sends `command` to the Valkey at `url` in its own words (RESP), and
/// reads the answer.
async fn valkey_command(url: &str, command: &[&str]) -> TestResult<String> {
    let url = Url::parse(url)?;
    let host = url.host_str().unwrap_or_default().to_string();
    let mut message = Vec::new();
    let mut send = |words: &[&str]| {
        message.extend(format!("*{}\r\n", words.len()).as_bytes());
        for word in words {
            message.extend(format!("${}\r\n{word}\r\n", word.len()).as_bytes());
        }
    };
    if let Some(password) = url.password() {
        send(&["AUTH", password]);
    }
    send(&["SELECT", "13"]);
    send(command);
    // Connecting, sending and reading the answer are bounded together: a
    // Valkey that takes the connection and never answers fails the test.
    let exchange = async {
        let address = (host.as_str(), url.port().unwrap_or(6379));
        let mut stream = tokio::net::TcpStream::connect(address).await?;
        stream.write_all(&message).await?;
        let mut answer = vec![0_u8; 512];
        let read = stream.read(&mut answer).await?;
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&answer[..read]).to_string())
    };
    Ok(tokio::time::timeout(LIMIT, exchange).await??)
}

#[tokio::test]
async fn the_datastores_that_answer_are_ready() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let datastores = Datastores::connect(&services.env(&[]), LIMIT).await?;
    let health = Health::new(&datastores);
    let open = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    let ready = health.ready_check(&open);
    health.watch(Duration::from_millis(20));
    tokio::time::timeout(LIMIT, async {
        while ready().is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let routes = health.routes();
    for path in [
        "/status/database",
        "/status/global-cache",
        "/status/analytics-database",
        "/api/status/database",
    ] {
        // Each answer is a check of its own, held to `CHECK_TIMEOUT`, which
        // a loaded machine's datastore can miss once: the route is asked
        // again until it answers, and a datastore reported down never is.
        let deadline = tokio::time::Instant::now() + LIMIT;
        let mut answer = get(&routes, path, &[]).await?;
        while answer.status.as_u16() != 200 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
            answer = get(&routes, path, &[]).await?;
        }
        assert_eq!(
            (answer.status.as_u16(), answer.json()?["status"].clone()),
            (200, "ok".into()),
            "{path}"
        );
    }

    // A Valkey whose check key holds a list answers the check with an error. The server goes on
    // without it, so it is ready all the same: Kubernetes would leave out every pod at once.
    let Some(valkey) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let key = "oneuptime:status:global-cache";
    valkey_command(&valkey, &["DEL", key]).await?;
    valkey_command(&valkey, &["LPUSH", key, "x"]).await?;
    let wrong = Datastores::connect(&services.env(&[("VALKEY_DB", "13")]), LIMIT).await?;
    let health = Health::new(&wrong);
    health.check_now().await;
    let ready = health.ready_check(&open)();
    let cache = get(&health.routes(), "/status/global-cache", &[]).await?;
    valkey_command(&valkey, &["DEL", key]).await?;
    assert_eq!(ready, Ok(()));
    assert_eq!(cache.json()?["message"], "Global cache is not connected");
    Ok(())
}
