//! What the probe makes of the certificate of a database it reads for Data Observability and
//! for Data Security.

use crate::trusted_ca::TrustedCas;
use crate::{data_observability, data_security};
use ou_database_agent::connection_string::mysql_options;
use ou_http_kit::testing::{TestCa, TestError};
use ou_testkit::{DatabaseProtocol, TlsDatabase};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const VARIABLE: &str = "ORDERS_DB_URL";

/// What each of the two that read `engine` at `url` reports as its error.
async fn errors_of(engine: &str, url: &str) -> Result<Vec<String>, TestError> {
    let work = json!({
        "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "engine": engine,
        "probeConnectionVariable": VARIABLE,
    });
    let connection = |name: &str| (name == VARIABLE).then(|| url.to_string());
    let trusted = TrustedCas::default();
    let mut errors = Vec::new();
    let health = data_observability::collect_store(&work, &connection, &trusted).await;
    errors.push(health.and_then(|report| report.error));
    // Data Security scans no Redshift.
    if engine != "redshift" {
        let scan = data_security::scan_store(&work, &connection, &trusted).await;
        errors.push(scan.and_then(|report| report.error));
    }
    Ok(errors
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or("a report without an error")?)
}

/// The databases of one kind a case can be about.
struct Databases {
    /// Shows a certificate for `localhost`, the name it is reached by.
    good: TlsDatabase,
    /// Shows one for another name.
    elsewhere: TlsDatabase,
    without_tls: TlsDatabase,
    broken: TlsDatabase,
}

impl Databases {
    async fn start(protocol: DatabaseProtocol, ca: &TestCa) -> Result<Self, TestError> {
        Ok(Self {
            good: TlsDatabase::start(protocol, ca.server_config(&["localhost"])?).await?,
            elsewhere: TlsDatabase::start(protocol, ca.server_config(&["db.example.com"])?).await?,
            without_tls: TlsDatabase::without_tls(protocol).await?,
            broken: TlsDatabase::with_broken_tls(protocol).await?,
        })
    }
}

/// What is said of a certificate for `db.example.com` alone.
const NOT_ITS_NAME: &str = "TLS failed: Host: localhost. is not in the cert's altnames: ";

/// Whoever asks for TLS has the certificate checked, and hears which setting to change when it
/// is refused. Nobody gets a connection without TLS who asked for it.
#[tokio::test]
async fn a_postgresql_string_asks_for_the_tls_it_asked_node_for() -> Result<(), TestError> {
    ou_runtime::choose_tls_cryptography();
    let ca = TestCa::new("Database CA")?;
    let file = ca.pem_file()?;
    let trusting = |mode: &str| format!("{mode}sslrootcert={}", file.path().display());
    let databases = Databases::start(DatabaseProtocol::Postgres, &ca).await?;
    let Databases {
        good,
        elsewhere,
        without_tls,
        broken,
    } = &databases;
    let untrusted = "Set sslmode=no-verify in the connection string to take any certificate, or, through a probe, sslrootcert to the file of your own CA.";
    let no_tls =
        "The database offers no TLS. Set sslmode=disable in the connection string to connect";
    for (settings, database, expected) in [
        ("sslmode=require".to_string(), good, untrusted),
        ("sslmode=prefer".to_string(), good, untrusted),
        ("ssl=true".to_string(), good, untrusted),
        ("sslmode=no-verify".to_string(), good, TlsDatabase::REFUSAL),
        (trusting("sslmode=require&"), good, TlsDatabase::REFUSAL),
        (trusting(""), good, TlsDatabase::REFUSAL),
        (trusting("sslmode=verify-ca&"), elsewhere, NOT_ITS_NAME),
        ("sslmode=require".to_string(), without_tls, no_tls),
        ("ssl=true".to_string(), without_tls, no_tls),
        ("ssl=true".to_string(), broken, "TLS failed: "),
        (
            "sslmode=disable".to_string(),
            good,
            TlsDatabase::REFUSAL_WITHOUT_TLS,
        ),
        (String::new(), without_tls, TlsDatabase::REFUSAL_WITHOUT_TLS),
        (String::new(), broken, TlsDatabase::REFUSAL_WITHOUT_TLS),
    ] {
        for (engine, scheme) in [("postgresql", "postgres"), ("redshift", "redshift")] {
            let port = database.port();
            let url = format!("{scheme}://reader:made-up@localhost:{port}/shop?{settings}");
            for error in errors_of(engine, &url).await? {
                assert!(error.contains(expected), "{engine}?{settings}: {error}");
            }
        }
    }
    Ok(())
}

/// As for PostgreSQL, with the settings of MySQL's own clients and those of Node's driver. The
/// name in a certificate is checked although the probe connects to an address.
#[tokio::test]
async fn a_mysql_string_asks_for_the_tls_it_asked_node_for() -> Result<(), TestError> {
    ou_runtime::choose_tls_cryptography();
    let ca = TestCa::new("Database CA")?;
    let file = ca.pem_file()?;
    let trusting = |mode: &str| format!("ssl-mode={mode}&ssl-ca={}", file.path().display());
    let databases = Databases::start(DatabaseProtocol::MySql, &ca).await?;
    let Databases {
        good,
        elsewhere,
        without_tls,
        broken,
    } = &databases;
    let untrusted = "Set ssl-mode=REQUIRED in the connection string to take any certificate, or, through a probe, ssl-ca to the file of your own CA.";
    let no_tls =
        "The database offers no TLS. Set ssl-mode=DISABLED in the connection string to connect";
    for (settings, database, expected) in [
        ("ssl-mode=VERIFY_CA".to_string(), good, untrusted),
        ("ssl-mode=VERIFY_IDENTITY".to_string(), good, untrusted),
        (
            r#"ssl={"rejectUnauthorized":true}"#.to_string(),
            good,
            untrusted,
        ),
        ("ssl=true".to_string(), good, untrusted),
        ("ssl-mode=REQUIRED".to_string(), good, TlsDatabase::REFUSAL),
        (
            r#"ssl={"rejectUnauthorized":false}"#.to_string(),
            good,
            TlsDatabase::REFUSAL,
        ),
        (trusting("VERIFY_IDENTITY"), good, TlsDatabase::REFUSAL),
        (trusting("VERIFY_IDENTITY"), elsewhere, NOT_ITS_NAME),
        (trusting("VERIFY_CA"), elsewhere, TlsDatabase::REFUSAL),
        ("ssl-mode=REQUIRED".to_string(), without_tls, no_tls),
        ("ssl-mode=REQUIRED".to_string(), broken, "TLS failed: "),
        (
            "ssl-mode=DISABLED".to_string(),
            good,
            TlsDatabase::REFUSAL_WITHOUT_TLS,
        ),
        (String::new(), good, TlsDatabase::REFUSAL),
        (String::new(), without_tls, TlsDatabase::REFUSAL_WITHOUT_TLS),
        (String::new(), broken, TlsDatabase::REFUSAL_WITHOUT_TLS),
    ] {
        for scheme in ["mysql", "mariadb"] {
            let port = database.port();
            let url = format!("{scheme}://reader:made-up@localhost:{port}/shop?{settings}");
            for error in errors_of("mysql", &url).await? {
                assert!(error.contains(expected), "{scheme}?{settings}: {error}");
            }
        }
    }
    Ok(())
}

/// `localhost` is two addresses on many a machine, and a database listens at one of them. What
/// it answers is what is reported, not that the other address is refused.
#[tokio::test]
async fn a_database_that_refuses_at_one_address_is_heard_though_the_other_is_unreachable(
) -> Result<(), TestError> {
    ou_runtime::choose_tls_cryptography();
    let ca = TestCa::new("Database CA")?;
    let database =
        TlsDatabase::start(DatabaseProtocol::MySql, ca.server_config(&["localhost"])?).await?;
    let port = database.port();
    let options = mysql_options(&format!(
        "mysql://reader:made-up@localhost:{port}/shop?ssl-mode=VERIFY_CA"
    ))
    .await?;
    let here = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let nobody = IpAddr::V6(Ipv6Addr::LOCALHOST);
    for addresses in [vec![here, nobody], vec![nobody, here]] {
        let error = data_security::connect_mysql_at(&options, &addresses)
            .await
            .err()
            .ok_or("connected")?;
        assert!(
            error.contains("Set ssl-mode=REQUIRED"),
            "{addresses:?}: {error}"
        );
    }
    for addresses in [vec![nobody], vec![]] {
        let error = data_security::connect_mysql_at(&options, &addresses)
            .await
            .err()
            .ok_or("connected")?;
        assert!(!error.contains("ssl-mode"), "{addresses:?}: {error}");
    }
    Ok(())
}
