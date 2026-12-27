//! What Node's StatusAPI says of the datastores, and `/status/ready`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use ou_app::boot::{start, BootPolicy, BootStep};
use ou_app::datastores::{clickhouse_client, postgres_options, Datastores, PostgresTlsInfo};
use ou_app::health::{not_ready_answer, within, Health};
use ou_config::{ClickHouseSettings, DatastoreConfig, PostgresSettings, PostgresTls};
use ou_db_pg::migration_lock_wait::LockWaits;
use ou_db_pg::migration_progress::{
    MigrationProgress, DATA_MIGRATION, MIGRATION_HEARTBEAT_INTERVAL,
};
use ou_http_kit::testing::TestCa;
use ou_runtime::app_metrics::health::DEPENDENCY_CHECK_COUNT;
use ou_testkit::{CapturedLog, TestPgRole};
use sqlx::postgres::PgPoolOptions;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use url::Url;

use crate::datastores::{postgres, postgres_over_tls_for_sans};
use crate::support::{closed_port, get, unreachable_pool, Services, TestResult, LIMIT};

fn unreachable() -> TestResult<Datastores> {
    with_clickhouse_at(closed_port()?)
}

/// Datastores of which only a ClickHouse at `port` can answer, and no Valkey is set up.
fn with_clickhouse_at(port: u16) -> TestResult<Datastores> {
    Ok(Datastores {
        postgres: unreachable_pool()?,
        postgres_tls: PostgresTlsInfo::default(),
        read_replica: None,
        clickhouse: clickhouse_client(&ClickHouseSettings {
            url: format!("http://127.0.0.1:{port}"),
            username: "default".into(),
            password: String::new(),
            database: "default".into(),
            cluster: String::new(),
            sharding_key: None,
            tls: None,
        })?,
        cache: None,
        left_in_valkey: None,
        blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
        local_cache: Arc::new(ou_cache::LocalCacheBackend::new(1024)),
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

/// A ClickHouse that takes its time is asked once for everybody who wants to know, at either
/// address, and nobody who asks about another datastore waits for it.
#[tokio::test]
async fn a_datastore_is_asked_once_for_everybody_who_wants_to_know() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let asked = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Semaphore::new(0));
    let (counted, may_answer) = (Arc::clone(&asked), Arc::clone(&release));
    let clickhouse = Router::new().fallback(move || {
        let (counted, may_answer) = (Arc::clone(&counted), Arc::clone(&may_answer));
        async move {
            counted.fetch_add(1, Ordering::SeqCst);
            let _permit = may_answer.acquire_owned().await;
            "Ok.\n"
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, clickhouse).await });

    let routes = Health::new(&with_clickhouse_at(port)?).routes();
    let paths = [
        "/status/analytics-database",
        "/api/status/analytics-database",
    ];
    let everybody = futures::future::try_join_all((0..10).map(|n| get(&routes, paths[n % 2], &[])));
    let another = async {
        while asked.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let cache = get(&routes, "/status/global-cache", &[]).await;
        release.add_permits(1);
        cache
    };
    let (analytics, cache) =
        tokio::time::timeout(LIMIT, async { tokio::join!(everybody, another) }).await?;
    assert_eq!(cache?.status, 200);
    for answer in analytics? {
        assert_eq!(answer.json()?, serde_json::json!({ "status": "ok" }));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    server.abort();
    Ok(())
}

/// What `/status/ready` says of a server that asked the PostgreSQL of `settings` twice, and the
/// lines of the log that say it too.
async fn told_of(settings: &PostgresSettings) -> TestResult<(String, Vec<String>)> {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let health = Health::new(&Datastores {
        // A pool that soon gives up on a connection.
        postgres: PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(300))
            .connect_lazy_with(postgres_options(settings)),
        postgres_tls: PostgresTlsInfo::from_settings(settings),
        ..unreachable()?
    });
    health.check_now().await;
    health.check_now().await;
    let open = start(Vec::new(), BootPolicy::default(), "OneUptime".into());
    let said = health.ready_check(&open)().err().ok_or("it is ready")?;
    let lines = log.lines().into_iter();
    let lines = lines.filter(|line| line.contains(&said)).collect();
    Ok((said, lines))
}

/// A server that loses PostgreSQL says so on `/status/ready`, and which kind of failure it is.
/// What PostgreSQL's client said, with names and settings, the log has, once (#18872).
#[tokio::test]
async fn a_server_that_loses_postgresql_says_which_kind_of_failure_it_is() -> TestResult {
    let ca = TestCa::new("Internal PostgreSQL Root")?;
    let other_ca = TestCa::new("Other PostgreSQL Root")?;
    let mut refuses = postgres(None);
    refuses.port = closed_port()?;
    let mut untrusted = postgres(Some(PostgresTls {
        ca_pem: Some(other_ca.pem().to_string()),
        cert_pem: None,
        key_pem: None,
        verify: true,
    }));
    untrusted.port = postgres_over_tls_for_sans(&ca, &["127.0.0.1"]).await?;
    for (mut settings, kind, in_the_log) in [
        (refuses, "connection refused", "Connection refused"),
        (
            untrusted,
            "TLS failed: no CA this server trusts signed its certificate",
            "TLS verification of PostgreSQL's certificate failed: unable to verify the first certificate",
        ),
    ] {
        settings.host = "127.0.0.1".into();
        let (said, lines) = told_of(&settings).await?;
        assert_eq!(said, format!("PostgreSQL is not ready: {kind}"));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains(in_the_log), "{lines:?}");
    }
    Ok(())
}

/// A password that PostgreSQL refuses is a login that failed: whose it was, the log says.
#[tokio::test]
async fn a_password_postgresql_refuses_is_named_without_its_user() -> TestResult {
    let Some(role) = TestPgRole::create("the-password").await? else {
        return Ok(());
    };
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("DATABASE_USERNAME", role.name()),
        ("DATABASE_PASSWORD", "another-password"),
    ]);
    let (said, lines) = told_of(&DatastoreConfig::from_env(&env).postgres).await?;
    assert_eq!(said, "PostgreSQL is not ready: authentication failed");
    assert_eq!(lines.len(), 1, "{lines:?}");
    let refusal = format!(
        r#"password authentication failed for user "{}""#,
        role.name()
    );
    assert!(lines[0].contains(&refusal), "{lines:?}");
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
        // Each check is held to `CHECK_TIMEOUT`, which a loaded machine's
        // datastore can miss once: the route is asked again until it
        // answers, and a datastore reported down never does.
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
