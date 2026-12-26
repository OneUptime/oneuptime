//! Sites of older TLS, and certificates people made themselves: Node's probe read both (issues
//! #17370 and #17371).

use super::*;
use crate::monitors::sql::tls_tests::{over_tls, ENGINES, LET_IN};
use crate::test_support::{localhost_policy, BoxError};
use ou_http_kit::testing::run_again;
use ou_tls::testing::{cases, Certificate, Key, Server, Speaks, Wanted};
use std::process::Command;

const CERTIFICATE_CHECK: &str = "SSL Certificate";
const CHECKS: [&str; 5] = [
    "Website",
    "API",
    "External Status Page",
    "Custom JavaScript Code",
    CERTIFICATE_CHECK,
];

/// The step of a monitor of the type `kind` that reads `url`.
fn step_of(kind: &str, url: &str) -> Value {
    match kind {
        "External Status Page" => json!({ "externalStatusPageMonitor": { "statusPageUrl": url } }),
        "Custom JavaScript Code" => json!({ "customCode": format!("await axios.get('{url}');") }),
        _ => json!({ "monitorDestination": url, "useHeadRequest": false }),
    }
}

/// The step of a SQL monitor that asks the `engine` at `port` of this machine over TLS.
fn sql_step(engine: &str, port: u16) -> Value {
    json!({ "sqlMonitor": {
        "databaseType": engine,
        "host": "localhost",
        "port": port,
        "databaseName": "app",
        "username": "monitor",
        "password": "open sesame",
        "useSsl": true,
        "rejectUnauthorizedSsl": true,
        "query": "SELECT 1",
    } })
}

/// A server that speaks as `speaks` says, shows `certificate` and answers as a status page does.
/// And its URL, by the name `host`.
async fn site(
    speaks: Speaks,
    certificate: &Certificate,
    host: &str,
) -> Result<(Server, String), BoxError> {
    let page = r#"{"status":{"indicator":"none"},"components":[],"incidents":[]}"#;
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    let server = Server::answering(speaks.server(certificate, None)?, answer).await?;
    let url = format!("https://{host}:{}/summary.json", server.port());
    Ok((server, url))
}

/// An executor whose probe trusts `authority`.
fn trusting(authority: &Certificate) -> Result<MonitorExecutor, BoxError> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("trusted.pem");
    std::fs::write(&file, authority.pem()?)?;
    of_this_machine(&file.display().to_string())
}

/// An executor that reaches this machine by its name too, and trusts the authorities of `file`.
fn of_this_machine(file: &str) -> Result<MonitorExecutor, BoxError> {
    let executor = executor_with(&[("NODE_EXTRA_CA_CERTS", file)])?;
    Ok(executor.with_ssrf_policy(localhost_policy()))
}

/// A certificate for this machine, by its name and its address.
fn local() -> Wanted {
    Wanted {
        names: &["localhost", "127.0.0.1"],
        ..Wanted::default()
    }
}

#[tokio::test]
async fn sites_of_every_age_are_up_and_their_certificates_read() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(local())?;
    let exec = trusting(&root)?;
    for (speaks, cipher) in Speaks::SITES {
        let (_server, url) = site(speaks, &certificate, "127.0.0.1").await?;
        for kind in CHECKS {
            let res = run_step(&exec, kind, step_of(kind, &url)).await?;
            assert_eq!(
                res.is_online,
                Some(true),
                "{kind}, {speaks:?}: {}",
                res.failure_cause
            );
            if kind == CERTIFICATE_CHECK {
                let read = res.ssl_response.ok_or("no certificate")?;
                assert_eq!(read.is_valid_certificate, Some(true), "{speaks:?}");
                assert_eq!(read.tls_cipher.as_deref(), Some(cipher));
                assert!(read.expires_at.is_some());
            }
        }
    }
    Ok(())
}

/// TLS 1.0 and 1.1 stay refused, as Node refused them. The words say what is missing.
#[tokio::test]
async fn a_server_without_a_version_or_a_cipher_in_common_is_down() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(local())?;
    let exec = trusting(&root)?;
    let too_old = "The server offers no TLS version and cipher this probe accepts. It needs TLS \
                   1.2 or 1.3.";
    for (speaks, cause) in [
        (Speaks::Tls10, too_old),
        (Speaks::Tls11, too_old),
        (
            Speaks::Tls12("AES128-CCM8"),
            "The server and this probe have no TLS cipher in common, or the server has no site \
             under this name.",
        ),
    ] {
        let (_server, url) = site(speaks, &certificate, "127.0.0.1").await?;
        for kind in ["Website", "API", CERTIFICATE_CHECK] {
            let res = run_step(&exec, kind, step_of(kind, &url)).await?;
            assert_eq!(res.is_online, Some(false), "{kind}, {speaks:?}");
            assert_eq!(res.failure_cause, cause, "{kind}, {speaks:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_certificate_is_taken_or_refused_as_node_did() -> TestResult {
    for case in cases()? {
        let exec = trusting(&case.ca)?;
        let (_server, url) = site(Speaks::Tls13, &case.certificate, "localhost").await?;
        for kind in CHECKS {
            let res = run_step(&exec, kind, step_of(kind, &url)).await?;
            let taken = match res.ssl_response {
                Some(read) => read.is_valid_certificate,
                None => res.is_online,
            };
            assert_eq!(
                taken,
                Some(case.refused.is_none()),
                "{kind}, {}: {}",
                case.kind,
                res.failure_cause
            );
        }
    }
    Ok(())
}

/// Where a monitor allows a self-signed certificate, none is refused for its form.
#[tokio::test]
async fn an_unchecked_certificate_may_be_of_any_form() -> TestResult {
    let short = Wanted {
        key: Key::Rsa1024,
        ..Wanted::version_1()
    };
    for wanted in [Wanted::version_1(), Wanted::common_name_only(), short] {
        let certificate = Certificate::self_signed(wanted)?;
        let (_server, url) = site(Speaks::Tls13, &certificate, "127.0.0.1").await?;
        for kind in ["Website", "API"] {
            let mut step = step_of(kind, &url);
            let refused = run_step(&executor()?, kind, step.clone()).await?;
            assert_eq!(refused.is_online, Some(false), "{kind}, {wanted:?}");
            step["allowSelfSignedCertificates"] = json!(true);
            let taken = run_step(&executor()?, kind, step).await?;
            assert_eq!(taken.is_online, Some(true), "{}", taken.failure_cause);
        }
        // It is read, and said to be no valid one.
        let step = step_of(CERTIFICATE_CHECK, &url);
        let res = run_step(&executor()?, CERTIFICATE_CHECK, step).await?;
        let read = res.ssl_response.ok_or("no certificate")?;
        assert_eq!(read.is_valid_certificate, Some(false));
        assert_eq!(read.common_name.as_deref(), Some(wanted.common_name));
    }
    Ok(())
}

/// With `NODE_TLS_REJECT_UNAUTHORIZED=0` a site with any certificate is up. An SSL Certificate
/// monitor still says what is wrong with it, and a database's is still checked (#17957).
#[tokio::test]
async fn where_no_certificate_is_checked_a_site_is_up_with_any() -> TestResult {
    const SETTING: &str = "NODE_TLS_REJECT_UNAUTHORIZED";
    if std::env::var_os(SETTING).is_none() {
        let test =
            "monitors::tests::older_servers::where_no_certificate_is_checked_a_site_is_up_with_any";
        run_again(test, &[(SETTING, "0".into())], &[]).await?;
        return Ok(());
    }
    let exec = of_this_machine("")?;
    let certificate = Certificate::self_signed(Wanted::authority("Nobody's Root"))?.sign(local())?;
    let (_server, url) = site(Speaks::Tls13, &certificate, "localhost").await?;
    for kind in CHECKS {
        let res = run_step(&exec, kind, step_of(kind, &url)).await?;
        if kind == CERTIFICATE_CHECK {
            let read = res.ssl_response.ok_or("no certificate")?;
            assert_eq!(read.is_valid_certificate, Some(false));
            continue;
        }
        assert_eq!(res.is_online, Some(true), "{kind}: {}", res.failure_cause);
    }
    for engine in ENGINES {
        let context = Speaks::Tls12("ALL").server(&certificate, None)?;
        let database = over_tls(engine, context).await?;
        let step = sql_step(engine, database.address.port());
        let res = run_step(&exec, "SQL Query", step).await?;
        assert_ne!(res.failure_cause, LET_IN, "{engine}");
    }
    Ok(())
}

/// The variable that names, for the child of the test below, the two authorities.
const CHILD: &str = "OU_PROBE_TEST_AUTHORITIES";

/// Node's probe trusted the certificates of the machine or image it ran on beside those of
/// `NODE_EXTRA_CA_CERTS`, in all it connected to. A process reads them once, so the test runs
/// itself again with both set.
#[tokio::test]
async fn every_check_trusts_the_system_s_certificates_and_your_own() -> TestResult {
    let (systems, own) = ("SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS");
    let Some(dir) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
        let dir = tempfile::tempdir()?;
        for name in [systems, own] {
            let root = Certificate::self_signed(Wanted::authority(name))?;
            std::fs::write(dir.path().join(name), root.pem()?)?;
            let server = root.sign(local())?;
            let both = format!("{}{}", server.pem()?, server.key_pem()?);
            std::fs::write(dir.path().join(format!("{name}.server")), both)?;
        }
        let test = "monitors::tests::older_servers::every_check_trusts_the_system_s_certificates_and_your_own";
        let child = Command::new(std::env::current_exe()?)
            .args([test, "--exact"])
            .env(CHILD, dir.path())
            .env(systems, dir.path().join(systems))
            .env(own, dir.path().join(own))
            .output()?;
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && said.contains("1 passed"),
            "{said}"
        );
        return Ok(());
    };
    let exec = of_this_machine(&dir.join(own).display().to_string())?;
    for name in [systems, own] {
        let server = std::fs::read(dir.join(format!("{name}.server")))?;
        let certificate = Certificate::from_pem(&server)?;
        let (_server, url) = site(Speaks::Tls13, &certificate, "localhost").await?;
        for kind in CHECKS {
            let res = run_step(&exec, kind, step_of(kind, &url)).await?;
            assert_eq!(res.is_online, Some(true), "{kind}: {}", res.failure_cause);
            if let Some(read) = res.ssl_response {
                assert_eq!(read.is_valid_certificate, Some(true), "{name}");
            }
        }
        for engine in ENGINES {
            let context = Speaks::Tls12("ALL").server(&certificate, None)?;
            let database = over_tls(engine, context).await?;
            let step = sql_step(engine, database.address.port());
            let res = run_step(&exec, "SQL Query", step).await?;
            assert_eq!(res.failure_cause, LET_IN, "{engine}, {name}");
        }
    }
    Ok(())
}
