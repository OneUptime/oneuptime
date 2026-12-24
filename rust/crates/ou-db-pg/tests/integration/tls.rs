//! TLS to PostgreSQL: which servers are reached (#17371), and which certificates are taken
//! (#17370).

use std::net::{IpAddr, Ipv4Addr};

use ou_config::PostgresTls;
use ou_db_pg::testing::outcome_over_tls;
use ou_db_pg::tls::with_tls;
use ou_tls::testing::{
    cases, postgres_over_tls, Certificate, Key, Server, Speaks, TestError, UsedBy, Wanted, HOST,
    NO_USER_IS_LET_IN as REACHED, RSA_KEY_EXCHANGE,
};
use sqlx::postgres::PgConnectOptions;

type TestResult = Result<(), TestError>;

/// What comes of connecting to `server`, named `host`.
async fn connect(server: &Server, host: &str, tls: &PostgresTls) -> Result<String, TestError> {
    let options = PgConnectOptions::new()
        .host(host)
        .hostaddr(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .port(server.port());
    outcome_over_tls(&with_tls(options, Some(tls))).await
}

fn trusting(authority: &Certificate) -> Result<PostgresTls, TestError> {
    Ok(PostgresTls {
        ca_pem: Some(authority.pem()?),
        cert_pem: None,
        key_pem: None,
        verify: true,
    })
}

/// The certificates people make themselves are taken (#17370). The others are refused, with their
/// reason, and only where one is checked.
#[tokio::test]
async fn a_certificate_is_taken_or_refused_as_node_did() -> TestResult {
    for case in cases()? {
        // A server of TLS 1.3, and one that knows nothing but the RSA key exchange (#17371).
        for speaks in [Speaks::Tls13, RSA_KEY_EXCHANGE] {
            let server = postgres_over_tls(speaks, &case.certificate, None).await?;
            let checked = trusting(&case.ca)?;
            let came = connect(&server, "localhost", &checked).await?;
            let expected = case.refused.unwrap_or(REACHED);
            assert!(came.contains(expected), "{}, {speaks:?}: {came}", case.kind);
            let unchecked = PostgresTls {
                verify: false,
                ..checked
            };
            let came = connect(&server, "localhost", &unchecked).await?;
            assert_eq!(came, REACHED, "{}, {speaks:?}", case.kind);
        }
    }
    Ok(())
}

/// A key of 1024 bits is too weak to be checked, as with Node, and gets through where nothing is.
/// TLS 1.1 never does.
#[tokio::test]
async fn what_is_too_old_is_refused_with_its_reason() -> TestResult {
    let ca = Certificate::self_signed(Wanted::authority("Internal CA"))?;
    let small = ca.sign(Wanted {
        key: Key::Rsa1024,
        ..Wanted::version_1()
    })?;
    let checked = trusting(&ca)?;
    let unchecked = PostgresTls {
        verify: false,
        ..checked.clone()
    };
    for (speaks, certificate, tls, expected) in [
        (Speaks::Tls13, &small, &checked, "certificate key too weak"),
        (Speaks::Tls13, &small, &unchecked, REACHED),
        (Speaks::Tls11, &small, &unchecked, "no common TLS version"),
    ] {
        let server = postgres_over_tls(speaks, certificate, None).await?;
        let came = connect(&server, HOST, tls).await?;
        assert!(came.contains(expected), "{came}, not {expected}");
    }
    Ok(())
}

/// A server that asks for the client's certificate gets it (`DATABASE_SSL_CERT` and `_KEY`).
#[tokio::test]
async fn the_clients_certificate_is_shown() -> TestResult {
    let ca = Certificate::self_signed(Wanted::authority("Internal CA"))?;
    let client = ca.sign(Wanted {
        common_name: "app",
        names: &[],
        used_by: UsedBy::Clients,
        ..Wanted::default()
    })?;
    let certificate = ca.sign(Wanted::default())?;
    let server =
        postgres_over_tls(Speaks::Tls12("AES256-GCM-SHA384"), &certificate, Some(&ca)).await?;
    // A key as OpenSSL 1 wrote it, and as OpenSSL 3 does.
    for key in [client.old_key_pem(None)?, client.key_pem()?] {
        let tls = PostgresTls {
            cert_pem: Some(client.pem()?),
            key_pem: Some(key),
            ..trusting(&ca)?
        };
        assert_eq!(connect(&server, HOST, &tls).await?, REACHED);
    }
    let came = connect(&server, HOST, &trusting(&ca)?).await?;
    assert_ne!(came, REACHED);
    Ok(())
}
