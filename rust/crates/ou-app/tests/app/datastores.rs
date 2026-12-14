//! The datastores Node's environment names, connected as Node connects them.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use ou_app::datastores::{
    blob_store, blob_store_with_fallbacks, clickhouse_client, connect_valkey, postgres_options,
    Datastores,
};
use ou_app::AppError;
use ou_cache::ValkeyTls;
use ou_config::{ClickHouseSettings, ClickHouseTls, EnvSource, PostgresSettings, PostgresTls};
use ou_http_kit::testing::{run_again, TestCa};
use sqlx::postgres::PgSslMode;
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::support::{closed_port, Services, TestResult};

fn postgres(tls: Option<PostgresTls>) -> PostgresSettings {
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
            None => "UnknownIssuer",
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

#[tokio::test]
async fn valkey_is_waited_for_then_given_up_on() -> TestResult {
    let url = format!("redis://127.0.0.1:{}", closed_port()?);
    let refused = connect_valkey(&url, &ValkeyTls::default(), Duration::from_millis(1200)).await;
    assert!(
        matches!(refused, Err(AppError::Datastore(message)) if message.contains("could not be reached"))
    );

    let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = silent.local_addr()?;
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            open.push(stream);
        }
    });
    let url = format!("redis://{address}");
    let unanswered = connect_valkey(&url, &ValkeyTls::default(), Duration::from_millis(500)).await;
    held.abort();
    assert!(
        matches!(unanswered, Err(AppError::Datastore(message)) if message.contains("did not answer"))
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
