//! What the probe makes of the certificate of a database it reads for Data Observability and
//! for Data Security.

use crate::trusted_ca::TrustedCas;
use crate::{data_observability, data_security};
use ou_http_kit::testing::{TestCa, TestError};
use ou_testkit::{DatabaseProtocol, TlsDatabase};
use serde_json::json;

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

/// `sslmode=verify-ca`, and MySQL's `ssl-mode=VERIFY_CA`, check who signed a certificate and
/// not the name in it.
#[tokio::test]
async fn a_connection_that_checks_the_authority_alone_reads_the_database() -> Result<(), TestError>
{
    ou_runtime::choose_tls_cryptography();
    let ca = TestCa::new("Database CA")?;
    let (trusted, another) = (ca.pem_file()?, TestCa::new("Another CA")?.pem_file()?);
    for (engine, scheme, protocol, mode) in [
        (
            "postgresql",
            "postgres",
            DatabaseProtocol::Postgres,
            "sslmode=verify-ca&sslrootcert",
        ),
        (
            "redshift",
            "redshift",
            DatabaseProtocol::Postgres,
            "sslmode=verify-ca&sslrootcert",
        ),
        (
            "mysql",
            "mysql",
            DatabaseProtocol::MySql,
            "ssl-mode=VERIFY_CA&ssl-ca",
        ),
    ] {
        let database = TlsDatabase::start(protocol, ca.server_config(&["db.example.com"])?).await?;
        let url = |authority: &std::path::Path| {
            format!(
                "{scheme}://reader:made-up@127.0.0.1:{}/shop?{mode}={}",
                database.port(),
                authority.display()
            )
        };
        for error in errors_of(engine, &url(trusted.path())).await? {
            assert!(error.contains(TlsDatabase::REFUSAL), "{engine}: {error}");
        }
        for error in errors_of(engine, &url(another.path())).await? {
            assert!(error.contains("certificate"), "{engine}: {error}");
        }
    }
    Ok(())
}
