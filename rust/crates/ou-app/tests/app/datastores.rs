//! The datastores Node's environment names, connected as Node connects them.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ou_app::datastores::{
    blob_store, blob_store_with_fallbacks, clickhouse_client, clickhouse_client_with_env,
    connect_valkey, describe_postgres_tls_error, describe_postgres_tls_error_with_info,
    postgres_options, AppCache, Datastores, PostgresTlsInfo,
};
use ou_app::health::check_postgres_with_tls;
use ou_app::AppError;
use ou_cache::{
    AtomicCacheBackend, AttemptPace, CacheBackend, LocalCacheBackend, PacedAttempt, PubSubBackend,
    PubSubEvent, ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls,
};
use ou_config::{ClickHouseSettings, ClickHouseTls, EnvSource, PostgresSettings, PostgresTls};
use ou_http_kit::testing::{run_again, TestCa};
use sqlx::postgres::{PgPoolOptions, PgSslMode};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::support::{closed_port, Services, TestResult};

pub(crate) fn postgres(tls: Option<PostgresTls>) -> PostgresSettings {
    PostgresSettings {
        host: "db.internal".into(),
        port: 6432,
        username: "app".into(),
        password: concat!("app-", "password").into(),
        database: "oneuptime".into(),
        tls,
        connect_timeout_ms: 1000,
    }
}

#[test]
fn postgres_tls_is_what_database_ssl_asks_for() {
    let plain = postgres_options(&postgres(None));
    assert_eq!(plain.get_host(), "db.internal");
    assert_eq!(plain.get_port(), 6432);
    assert!(matches!(plain.get_ssl_mode(), PgSslMode::Disable));
    let verified = postgres_options(&postgres(Some(PostgresTls {
        ca_pem: Some("ca".into()),
        cert_pem: Some("cert".into()),
        key_pem: Some("key".into()),
        verify: true,
    })));
    assert!(matches!(verified.get_ssl_mode(), PgSslMode::VerifyFull));
    let required = postgres_options(&postgres(Some(PostgresTls {
        ca_pem: None,
        cert_pem: None,
        key_pem: None,
        verify: false,
    })));
    assert!(matches!(required.get_ssl_mode(), PgSslMode::Require));
}

/// Set in the child: the port of a PostgreSQL the test's CA signed for, the CA
/// the app is given, if any, and whether the handshake must succeed.
const CHILD_PORT: &str = "OU_APP_POSTGRES_ROOTS_CHILD_PORT";
const CHILD_CA: &str = "OU_APP_POSTGRES_ROOTS_CHILD_CA";
const CHILD_TRUSTED: &str = "OU_APP_POSTGRES_ROOTS_CHILD_TRUSTED";

/// A server on 127.0.0.1 that takes PostgreSQL's request for TLS, presents a
/// certificate `ca` signed for 127.0.0.1, and refuses the session that
/// follows, so what a client gets back says whether its handshake succeeded.
async fn postgres_over_tls(ca: &TestCa) -> TestResult<u16> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            drop(tokio::spawn(async move {
                let mut ssl_request = [0u8; 8];
                if tcp.read_exact(&mut ssl_request).await.is_err()
                    || tcp.write_all(b"S").await.is_err()
                {
                    return;
                }
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut startup = [0u8; 1024];
                let _ = tls.read(&mut startup).await;
                let fields = b"SFATAL\0VFATAL\0C28000\0Mrefused by the test server\0\0";
                let mut refusal = vec![b'E'];
                refusal.extend_from_slice(&(fields.len() as u32 + 4).to_be_bytes());
                refusal.extend_from_slice(fields);
                let _ = tls.write_all(&refusal).await;
                let _ = tls.shutdown().await;
            }));
        }
    }));
    Ok(port)
}

/// Without `DATABASE_SSL_CA`, the server's certificate chains to what Node's
/// does: the public CAs and the certificates of the file `NODE_EXTRA_CA_CERTS`
/// names, which a process reads once, so each case is a child process of its
/// own. A CA of the app's own takes their place.
#[tokio::test]
async fn postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names() -> TestResult
{
    if let Some(port) = std::env::var_os(CHILD_PORT) {
        let mut settings = postgres(Some(PostgresTls {
            ca_pem: std::env::var_os(CHILD_CA)
                .map(|ca| ca.into_string().map_err(|_| "not text"))
                .transpose()?,
            cert_pem: None,
            key_pem: None,
            verify: true,
        }));
        settings.host = "127.0.0.1".into();
        settings.port = port.into_string().map_err(|_| "not text")?.parse()?;
        let options = postgres_options(&settings);
        let connecting = PgConnection::connect_with(&options);
        let connected = tokio::time::timeout(Duration::from_secs(20), connecting).await?;
        let error = connected
            .err()
            .ok_or("the test server took a session")?
            .to_string();
        let expected = match std::env::var_os(CHILD_TRUSTED) {
            Some(_) => "refused by the test server",
            None => "unable to verify the first certificate",
        };
        assert!(error.contains(expected), "{error}");
        return Ok(());
    }
    let test =
        "datastores::postgres_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names";
    let (ca, other) = (
        TestCa::new("Internal PostgreSQL Root")?,
        TestCa::new("Other Root")?,
    );
    let file = ca.pem_file()?;
    let port = (
        CHILD_PORT,
        OsString::from(postgres_over_tls(&ca).await?.to_string()),
    );
    let extra = ("NODE_EXTRA_CA_CERTS", OsString::from(file.path()));
    let trusted = (CHILD_TRUSTED, OsString::from("1"));
    run_again(test, &[port.clone(), extra.clone(), trusted], &[]).await?;
    run_again(test, std::slice::from_ref(&port), &["NODE_EXTRA_CA_CERTS"]).await?;
    // A file that cannot be read leaves the public CAs alone.
    let gone = tempfile::tempdir()?;
    let unreadable = (
        "NODE_EXTRA_CA_CERTS",
        OsString::from(gone.path().join("ca.pem")),
    );
    run_again(test, &[port.clone(), unreadable], &[]).await?;
    // The app's own CA is trusted in place of the file's certificates.
    let own = (CHILD_CA, OsString::from(other.pem()));
    run_again(test, &[port, extra, own], &[]).await?;
    Ok(())
}

fn clickhouse(tls: Option<ClickHouseTls>) -> ClickHouseSettings {
    ClickHouseSettings {
        url: "http://clickhouse:8123".into(),
        username: "default".into(),
        password: String::new(),
        database: "oneuptime".into(),
        cluster: String::new(),
        sharding_key: None,
        tls,
    }
}

#[test]
fn a_clickhouse_client_is_made_from_the_settings() {
    assert!(clickhouse_client(&clickhouse(None)).is_ok());
    let refused = clickhouse_client(&clickhouse(Some(ClickHouseTls {
        ca_pem: "not a certificate".into(),
        client_pem: Some(("not a certificate".into(), "not a key".into())),
    })));
    assert!(
        matches!(refused, Err(AppError::Datastore(message)) if message.starts_with("ClickHouse"))
    );
}

/// The Valkey at `url`, which has `wait` to answer.
async fn plain_valkey(url: &str, wait: Duration) -> Result<ValkeyCacheBackend, AppError> {
    let (tls, timeouts) = (ValkeyTls::default(), ValkeyTimeouts::default());
    connect_valkey(url, &tls, timeouts, wait).await
}

/// A server goes on without a Valkey that is away as it starts, or that takes connections and
/// answers nothing, once it had its time; one the settings do not lead to is an error (#17777).
#[tokio::test]
async fn a_valkey_that_is_away_is_given_its_time_and_then_done_without() -> TestResult {
    let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let silent_address = silent.local_addr()?;
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            open.push(stream);
        }
    });
    for address in [
        format!("127.0.0.1:{}", closed_port()?),
        silent_address.to_string(),
    ] {
        let (started, wait) = (Instant::now(), Duration::from_millis(500));
        let away = plain_valkey(&format!("redis://{address}"), wait).await?;
        assert!(started.elapsed() >= wait, "{address}");
        assert!(away.is_away(), "{address}");
        let asked = away.get("a key").await;
        assert!(
            matches!(&asked, Err(error) if error.is_away()),
            "{address}: {asked:?}"
        );
    }
    held.abort();

    let wrong = plain_valkey("redis://127.0.0.1:6379/300", Duration::ZERO).await;
    let said = wrong.err().map(|error| error.to_string());
    assert!(
        said.as_ref()
            .is_some_and(|said| said.starts_with("Valkey at 127.0.0.1:6379 cannot be used: ")),
        "{said:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_datastores_are_connected_as_node_names_them() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let connected = Datastores::connect(
        &services.env(&[("DATABASE_PORT", "not-a-port")]),
        Duration::from_secs(5),
    )
    .await;
    assert!(connected.is_ok_and(|datastores| datastores.cache.is_some()));

    let without_valkey: Vec<(String, String)> = services
        .pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("VALKEY_"))
        .cloned()
        .collect();
    let in_process = Datastores::connect(
        &ou_config::EnvSource::from_pairs(without_valkey),
        Duration::from_secs(1),
    )
    .await?;
    assert!(in_process.cache.is_none());

    let bad_database = Datastores::connect(
        &services.env(&[("VALKEY_DB", "300")]),
        Duration::from_secs(1),
    )
    .await;
    assert!(
        matches!(bad_database, Err(AppError::Datastore(message)) if message.starts_with("Valkey"))
    );

    let bad_clickhouse = Datastores::connect(
        &services.env(&[("CLICKHOUSE_TLS_CA", "not a certificate")]),
        Duration::from_secs(1),
    )
    .await;
    assert!(
        matches!(bad_clickhouse, Err(AppError::Datastore(message)) if message.starts_with("ClickHouse"))
    );

    let bad_blob = Datastores::connect(
        &services.env(&[("BLOB_STORE_BACKEND", "not-a-backend")]),
        Duration::from_secs(1),
    )
    .await;
    assert!(
        matches!(bad_blob, Err(AppError::Datastore(message)) if message.starts_with("BlobStore"))
    );
    Ok(())
}

#[test]
fn blob_store_is_built_from_blob_store_env_settings() -> TestResult {
    let mem = blob_store(&EnvSource::from_pairs([("BLOB_STORE_BACKEND", "memory")]))?;
    assert_eq!(mem.backend_name(), "memory");

    let dir = tempfile::tempdir()?;
    let local_dir = dir.path().join("blobs");
    let local = blob_store(&EnvSource::from_pairs([
        ("BLOB_STORE_BACKEND", "local"),
        ("BLOB_STORE_LOCAL_DIR", &local_dir.to_string_lossy()),
    ]))?;
    assert_eq!(local.backend_name(), "local-fs");
    assert!(local_dir.is_dir());

    let missing_bucket = blob_store(&EnvSource::from_pairs([("BLOB_STORE_BACKEND", "s3")]));
    assert!(
        matches!(missing_bucket, Err(AppError::Datastore(message)) if message.contains("BLOB_STORE_S3_BUCKET"))
    );
    Ok(())
}

#[test]
fn blob_store_falls_back_when_default_dirs_are_not_writable_but_fails_loudly_when_explicit(
) -> TestResult {
    let dir = tempfile::tempdir()?;
    // A regular file as parent forces create_dir_all to fail deterministically (even as root).
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"readonly-sentinel")?;
    let unwritable_default = blocker.join("blobs");
    let writable_temp = dir.path().join("temp-blobs");

    // 1. Implicit default unwritable -> falls back to temp local-fs directory.
    let via_temp = blob_store_with_fallbacks(
        &EnvSource::from_pairs(std::iter::empty::<(&str, &str)>()),
        Some(&unwritable_default),
        &writable_temp,
    )?;
    assert_eq!(via_temp.backend_name(), "local-fs");
    assert!(writable_temp.is_dir());

    // 2. Both implicit default and temp unwritable (readOnlyRootFilesystem) -> falls back to memory.
    let unwritable_temp = blocker.join("temp-blobs");
    let via_mem = blob_store_with_fallbacks(
        &EnvSource::from_pairs(std::iter::empty::<(&str, &str)>()),
        Some(&unwritable_default),
        &unwritable_temp,
    )?;
    assert_eq!(via_mem.backend_name(), "memory");

    // 3. Explicit BLOB_STORE_LOCAL_DIR unwritable -> fails loudly, never silently falls back.
    let explicit_err = blob_store_with_fallbacks(
        &EnvSource::from_pairs([(
            "BLOB_STORE_LOCAL_DIR",
            unwritable_default.to_string_lossy().as_ref(),
        )]),
        None,
        &writable_temp,
    );
    assert!(
        matches!(explicit_err, Err(AppError::Datastore(message)) if message.starts_with("BlobStore:"))
    );
    Ok(())
}

/// Starts a fake PostgreSQL TLS listener serving a certificate signed by `ca`
/// for the given Subject Alternative Names (`sans`).
pub(crate) async fn postgres_over_tls_for_sans(ca: &TestCa, sans: &[&str]) -> TestResult<u16> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(sans)?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            drop(tokio::spawn(async move {
                let mut ssl_request = [0u8; 8];
                if tcp.read_exact(&mut ssl_request).await.is_err()
                    || tcp.write_all(b"S").await.is_err()
                {
                    return;
                }
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut startup = [0u8; 1024];
                let _ = tls.read(&mut startup).await;
                let fields = b"SFATAL\0VFATAL\0C28000\0Mrefused by the test server\0\0";
                let mut refusal = vec![b'E'];
                refusal.extend_from_slice(&(fields.len() as u32 + 4).to_be_bytes());
                refusal.extend_from_slice(fields);
                let _ = tls.write_all(&refusal).await;
                let _ = tls.shutdown().await;
            }));
        }
    }));
    Ok(port)
}

#[tokio::test]
async fn postgres_tls_verification_errors_are_explained_for_operators() -> TestResult {
    let ca = TestCa::new("Internal PostgreSQL Root")?;
    let other_ca = TestCa::new("Other PostgreSQL Root")?;

    // 1. Untrusted issuer without DATABASE_SSL_CA
    let ip_port = postgres_over_tls_for_sans(&ca, &["127.0.0.1"]).await?;
    let mut no_ca = postgres(Some(PostgresTls {
        ca_pem: None,
        cert_pem: None,
        key_pem: None,
        verify: true,
    }));
    no_ca.host = "127.0.0.1".into();
    no_ca.port = ip_port;
    let err = PgConnection::connect_with(&postgres_options(&no_ca))
        .await
        .err()
        .ok_or("expected TLS failure with untrusted CA")?;
    let explained = describe_postgres_tls_error(&err, &no_ca)
        .ok_or("expected structured PostgreSQL TLS explanation")?;
    assert!(
        explained.starts_with(
            "TLS verification of PostgreSQL's certificate failed: unable to verify the first certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)."
        ),
        "{explained}"
    );
    assert!(
        explained.contains("DATABASE_SSL_REJECT_UNAUTHORIZED=true"),
        "{explained}"
    );
    assert!(
        explained.contains("a public CA this server trusts, as DATABASE_SSL_CA is empty must have signed it, for 127.0.0.1."),
        "{explained}"
    );
    assert!(
        explained.contains("externalPostgres.ssl.ca, or its existingSecret"),
        "{explained}"
    );

    // 2. Wrong CA supplied in DATABASE_SSL_CA (and verified via Health check_postgres_with_tls)
    let mut wrong_ca = no_ca.clone();
    wrong_ca.tls = Some(PostgresTls {
        ca_pem: Some(other_ca.pem().to_string()),
        cert_pem: None,
        key_pem: None,
        verify: true,
    });
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(postgres_options(&wrong_ca));
    let health_err = check_postgres_with_tls(&pool, &PostgresTlsInfo::from_settings(&wrong_ca))
        .await
        .err()
        .ok_or("expected health check failure with wrong CA")?;
    assert!(
        health_err.contains("TLS verification of PostgreSQL's certificate failed: unable to verify the first certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)."),
        "{health_err}"
    );
    assert!(
        health_err.contains("the CA in DATABASE_SSL_CA must have signed it, for 127.0.0.1."),
        "{health_err}"
    );

    // 3. Trusted CA, wrong hostname/IP SAN
    let wrong_san_port = postgres_over_tls_for_sans(&ca, &["db.example.com"]).await?;
    let mut san_mismatch = postgres(Some(PostgresTls {
        ca_pem: Some(ca.pem().to_string()),
        cert_pem: None,
        key_pem: None,
        verify: true,
    }));
    san_mismatch.host = "127.0.0.1".into();
    san_mismatch.port = wrong_san_port;
    let san_err = PgConnection::connect_with(&postgres_options(&san_mismatch))
        .await
        .err()
        .ok_or("expected TLS hostname/IP mismatch failure")?;
    let san_explained = describe_postgres_tls_error(&san_err, &san_mismatch)
        .ok_or("expected an explanation of the name")?;
    assert!(
        san_explained.starts_with("TLS verification of PostgreSQL's certificate failed: ")
            && san_explained.contains("IP: 127.0.0.1 is not in the cert's list: ")
            && san_explained.contains("(ERR_TLS_CERT_ALTNAME_INVALID)."),
        "{san_explained}"
    );
    assert!(
        san_explained.contains("the CA in DATABASE_SSL_CA must have signed it, for 127.0.0.1."),
        "{san_explained}"
    );

    // 4. Trusted CA + matching IP SAN reaches Postgres protocol error -> NOT a TLS verification error
    let mut trusted_ip = san_mismatch.clone();
    trusted_ip.port = ip_port;
    let pg_err = PgConnection::connect_with(&postgres_options(&trusted_ip))
        .await
        .err()
        .ok_or("expected test server SQL refusal")?;
    assert!(pg_err.to_string().contains("refused by the test server"));
    assert_eq!(describe_postgres_tls_error(&pg_err, &trusted_ip), None);

    // 5. Without a host to name, and without a check
    let mut info = PostgresTlsInfo {
        host: "   ".into(),
        has_ca: false,
        verify: true,
    };
    let explained = describe_postgres_tls_error_with_info(&err, &info)
        .ok_or("expected an explanation without a host")?;
    assert!(
        explained.contains("for the PostgreSQL host."),
        "{explained}"
    );
    info.verify = false;
    assert_eq!(describe_postgres_tls_error_with_info(&err, &info), None);

    Ok(())
}

#[tokio::test]
async fn app_cache_forwards_increment_with_expiry() -> TestResult {
    let local = AppCache::Local(Arc::new(LocalCacheBackend::new(64)));
    assert_eq!(
        local
            .increment_with_expiry("app-cache-incr-test", Duration::from_secs(60))
            .await?,
        1
    );
    assert_eq!(
        local
            .increment_by_with_expiry("app-cache-incr-test", 4, Duration::from_secs(60))
            .await?,
        5
    );
    Ok(())
}

/// Whatever a feature asks of the app's cache is answered by the cache the app has, and by no
/// "not supported" of the trait: for want of a count, no certificate was ordered for a custom
/// domain when its settings were saved (#17180).
#[tokio::test]
async fn app_cache_passes_every_count_and_every_event_on() -> TestResult {
    let mut caches = vec![AppCache::Local(Arc::new(LocalCacheBackend::new(64)))];
    if let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        caches.push(AppCache::Valkey(Arc::new(valkey)));
    }
    let minute = Duration::from_secs(60);
    for cache in caches {
        let run = uuid::Uuid::new_v4();
        let (limited, told) = (
            format!("app-cache-test:{run}:limited"),
            format!("app-cache-test:{run}:told"),
        );
        assert_eq!(cache.increment_if_exists(&limited).await?, None);
        for counted in [Some(1), Some(2), None] {
            assert_eq!(
                cache.increment_if_below(&limited, 1, 2, minute).await?,
                counted
            );
        }
        assert_eq!(cache.increment_if_exists(&limited).await?, Some(3));
        for (value, is_news) in [("a", true), ("a", false), ("b", true)] {
            assert_eq!(
                cache
                    .set_if_changed(&told, value.to_string(), minute)
                    .await?,
                is_news
            );
        }
        for key in [&limited, &told] {
            cache.delete(key).await?;
        }

        let channel = format!("app-cache-test:{run}");
        let mut events = cache.subscribe_events(&channel).await?;
        cache.publish(&channel, "heard".to_string()).await?;
        let heard = tokio::time::timeout(Duration::from_secs(10), events.recv()).await?;
        assert_eq!(heard, Some(PubSubEvent::Message("heard".to_string())));
    }
    Ok(())
}

#[tokio::test]
async fn app_cache_forwards_paced_attempts() -> TestResult {
    let local = AppCache::Local(Arc::new(LocalCacheBackend::new(64)));
    let pace = AttemptPace {
        before_waiting: 1,
        first_wait: Duration::from_secs(60),
        longest_wait: Duration::from_secs(60),
        forgotten_after: Duration::from_secs(60),
    };
    let (in_a_row, wait) = (1, pace.first_wait);
    assert_eq!(
        local
            .start_paced_attempt("app-cache-pace-test", 0, &pace)
            .await?,
        PacedAttempt::Allowed {
            in_a_row,
            next_wait: wait
        }
    );
    assert_eq!(
        local
            .start_paced_attempt("app-cache-pace-test", 0, &pace)
            .await?,
        PacedAttempt::Waiting {
            in_a_row,
            left: wait
        }
    );
    Ok(())
}

#[tokio::test]
async fn clickhouse_client_with_env_applies_insert_settings() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let captured = tokio::spawn(async move {
        let mut requests = Vec::new();
        // Asked how many shards its cluster has, ClickHouse says one, and then it takes the insert.
        for answer in ["{\"shards\":1}\n", ""] {
            let (mut tcp, _) = listener.accept().await?;
            let mut buf = vec![0_u8; 4096];
            let n = tcp.read(&mut buf).await?;
            requests.push(String::from_utf8_lossy(&buf[..n]).to_string());
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            let _ = tcp.write_all(answer.as_bytes()).await;
        }
        Ok::<Vec<String>, std::io::Error>(requests)
    });

    let env = EnvSource::from_pairs([
        ("TELEMETRY_WAIT_FOR_ASYNC_INSERT", "false"),
        ("TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES", "2097152"),
        ("TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS", "250"),
    ]);
    let client = clickhouse_client_with_env(
        &ClickHouseSettings {
            url: format!("http://127.0.0.1:{port}"),
            username: "default".into(),
            password: String::new(),
            database: "oneuptime".into(),
            cluster: "prod".into(),
            sharding_key: None,
            tls: None,
        },
        &env,
    )?;
    client
        .insert_json_each_row_bytes("LogItemV3", br#"{"body":"hi"}"#)
        .await?;
    let requests = tokio::time::timeout(Duration::from_secs(5), captured).await???;
    let mut first_lines = requests
        .iter()
        .map(|request| request.lines().next().unwrap_or_default());
    let question = first_lines.next().unwrap_or_default();
    assert!(question.contains("=prod"), "{question}");
    let first_line = first_lines.next().unwrap_or_default();
    // With one shard, rows go straight into the table that keeps them.
    assert!(
        first_line.contains("INSERT+INTO+LogItemV3Local+FORMAT"),
        "{first_line}"
    );
    assert!(
        first_line.contains("async_insert=1"),
        "expected async_insert=1 in ClickHouse request line: {first_line}"
    );
    assert!(
        first_line.contains("wait_for_async_insert=0"),
        "expected wait_for_async_insert=0 in ClickHouse request line: {first_line}"
    );
    assert!(
        first_line.contains("async_insert_max_data_size=2097152"),
        "expected async_insert_max_data_size in ClickHouse request line: {first_line}"
    );
    assert!(
        first_line.contains("async_insert_busy_timeout_ms=250"),
        "expected async_insert_busy_timeout_ms in ClickHouse request line: {first_line}"
    );
    Ok(())
}
