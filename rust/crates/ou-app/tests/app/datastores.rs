//! The datastores Node's environment names, connected as Node connects them.

use std::time::Duration;

use ou_app::datastores::{clickhouse_client, connect_valkey, postgres_options, Datastores};
use ou_app::AppError;
use ou_cache::ValkeyTls;
use ou_config::{ClickHouseSettings, ClickHouseTls, PostgresSettings, PostgresTls};
use sqlx::postgres::PgSslMode;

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
    Ok(())
}
