//! What the CLI's connections trust (#14472, finding 9): the certificates of the file
//! `NODE_EXTRA_CA_CERTS` names, as Node's runtime trusted them, any certificate with
//! `NODE_TLS_REJECT_UNAUTHORIZED=0`, and a failure that says why it failed. And what they call
//! themselves.

use ou_cli::{run_cli, CliExitCode, CliOutput, CliRuntime};
use ou_config::EnvSource;
use ou_http_kit::testing::{run_again, CalledServer, TestCa, TestError};
use ou_tls::testing::{cases, Server, Speaks};
use std::ffi::OsString;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const COUNTED: &str = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"count\":3}";

/// Stand-in, as no real server's certificate is one a test's CA signed: serves HTTPS at
/// 127.0.0.1 with a certificate `ca` signed, answering `POST /api/incident/count` with
/// `{"count":3}` and any other request with a 404, until the test ends.
async fn serve(ca: &TestCa) -> Result<(u16, tokio::task::JoinHandle<()>), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let served = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let mut request = [0_u8; 4096];
                    let read = tls.read(&mut request).await.unwrap_or_default();
                    let asked = request.get(..read).unwrap_or_default();
                    let answer = if asked.starts_with(b"POST /api/incident/count ") {
                        COUNTED
                    } else {
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    };
                    let _ = tls.write_all(answer.as_bytes()).await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    Ok((port, served))
}

async fn count(port: u16, home: &std::path::Path, extra: &[(&str, &str)]) -> CliOutput {
    count_at(&format!("https://127.0.0.1:{port}"), home, extra).await
}

async fn count_at(url: &str, home: &std::path::Path, extra: &[(&str, &str)]) -> CliOutput {
    let mut pairs = vec![("HOME".to_string(), home.display().to_string())];
    pairs.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
    );
    let runtime = CliRuntime::from_process(EnvSource::from_pairs(pairs), false);
    let line: Vec<String> = [
        "oneuptime",
        "incident",
        "count",
        "--url",
        url,
        "--api-key",
        "key",
    ]
    .iter()
    .map(|arg| (*arg).to_string())
    .collect();
    run_cli(&line, &runtime).await
}

/// A firewall in front of OneUptime, and its access log, know the CLI by this name.
#[tokio::test]
async fn every_request_to_oneuptime_names_the_cli_and_its_version() -> Result<(), TestError> {
    let oneuptime = CalledServer::answering(r#"{"data":[],"ingested":1}"#).await?;
    let (home, url) = (tempfile::tempdir()?, oneuptime.url());
    let env = EnvSource::from_pairs([
        ("HOME", home.path().display().to_string()),
        ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "a-key".to_string()),
    ]);
    let runtime = CliRuntime::from_process(env, false);
    for line in [
        ["oneuptime", "login", "key", &url],
        ["oneuptime", "deploy", "--service-version", "1.2.3"],
    ] {
        let out = run_cli(&line.map(str::to_string), &runtime).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    }
    let name = format!("OneUptime-CLI/{}", runtime.cli_version);
    assert_eq!(
        oneuptime.callers(),
        [
            format!("POST /api/project/get-list {name}"),
            format!("POST /telemetry/change-events/v1/ingest {name}"),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_ca_is_trusted_through_node_extra_ca_certs() -> Result<(), TestError> {
    let ca = TestCa::new("Company Root")?;
    let (port, _served) = serve(&ca).await?;
    let home = tempfile::tempdir()?;

    // Without it the certificate is refused, and the error says so and what to do.
    let refused = count(port, home.path(), &[]).await;
    assert_eq!(refused.exit_code, CliExitCode::GeneralError, "{refused:?}");
    assert!(
        refused.stderr.contains(&format!(
            "Request failed to https://127.0.0.1:{port}/api/incident/count. The server's certificate was not accepted"
        )),
        "{refused:?}"
    );
    assert!(
        refused
            .stderr
            .contains("set NODE_EXTRA_CA_CERTS to its path"),
        "{refused:?}"
    );

    // With the CA's file named, the same request goes through.
    let pem = ca.pem_file()?;
    let path = pem.path().display().to_string();
    let trusted = count(port, home.path(), &[("NODE_EXTRA_CA_CERTS", &path)]).await;
    assert_eq!(trusted.exit_code, CliExitCode::Success, "{trusted:?}");
    assert_eq!(trusted.stdout, "3");
    assert_eq!(trusted.stderr, "");
    Ok(())
}

/// What the CLI advises, by what is wrong with the certificate.
const ADVICE: [(&str, &str); 4] = [
    (
        "unable to verify the first certificate",
        "If the server signed its certificate itself, put that one in the file.",
    ),
    (
        "is not in the cert's altnames",
        "Use an address of the server that its certificate names",
    ),
    (
        "certificate has expired",
        "Renew the server's certificate or, if it is valid today, set the clock",
    ),
    (
        "unsuitable certificate purpose",
        "Give the server another certificate.",
    ),
];

/// The certificate a server made itself counts once its file is named, as the one of its
/// authority does (#18645). What is refused is said with what to do.
#[tokio::test(flavor = "multi_thread")]
async fn a_servers_certificate_is_taken_or_refused_with_what_to_do() -> Result<(), TestError> {
    let home = tempfile::tempdir()?;
    let trusted = home.path().join("trusted.pem");
    let file = trusted.display().to_string();
    for case in cases()? {
        let shows = Speaks::Anything.server(&case.certificate, None)?;
        let server = Server::answering(shows, COUNTED).await?;
        std::fs::write(&trusted, case.ca.pem()?)?;
        let url = format!("https://localhost:{}", server.port());
        let out = count_at(&url, home.path(), &[("NODE_EXTRA_CA_CERTS", &file)]).await;
        let Some(why) = case.refused else {
            assert_eq!(out.stdout, "3", "{}: {out:?}", case.kind);
            continue;
        };
        let advice = ADVICE.iter().find(|(words, _)| why.contains(words));
        let (_, advice) = advice.ok_or(why)?;
        assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
        for said in ["The server's certificate was not accepted: ", why, advice] {
            assert!(out.stderr.contains(said), "{}: {out:?}", case.kind);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn certificate_checks_can_be_turned_off_with_a_warning() -> Result<(), TestError> {
    let ca = TestCa::new("Unknown Root")?;
    let (port, _served) = serve(&ca).await?;
    let home = tempfile::tempdir()?;
    let out = count(port, home.path(), &[("NODE_TLS_REJECT_UNAUTHORIZED", "0")]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stdout, "3");
    Ok(())
}

#[test]
fn an_unreadable_file_of_extra_certificates_is_warned_about() {
    let env = EnvSource::from_pairs([
        ("NODE_EXTRA_CA_CERTS", "/nonexistent/company-root.pem"),
        ("NODE_TLS_REJECT_UNAUTHORIZED", "0"),
    ]);
    let (_, warnings) = ou_cli::client::ConnectionSettings::from_env(&env);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].starts_with(
        "Warning: Ignoring extra certs from `/nonexistent/company-root.pem`, load failed:"
    ));
    assert!(warnings[1].contains("NODE_TLS_REJECT_UNAUTHORIZED"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_is_not_found_is_named_as_such() -> Result<(), TestError> {
    let home = tempfile::tempdir()?;
    let runtime = CliRuntime::from_process(
        EnvSource::from_pairs([("HOME", home.path().display().to_string())]),
        false,
    );
    let line: Vec<String> = [
        "oneuptime",
        "incident",
        "count",
        "--url",
        "https://oneuptime-cli-test.invalid",
        "--api-key",
        "key",
    ]
    .iter()
    .map(|arg| (*arg).to_string())
    .collect();
    let out = run_cli(&line, &runtime).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    assert!(
        out.stderr.contains(
            "Request failed to https://oneuptime-cli-test.invalid/api/incident/count. Unknown host: "
        ),
        "{out:?}"
    );
    Ok(())
}

/// Regression test for `#16625` (`R3-T8-16`):
/// `ou-cli` honors `SSL_CERT_FILE` (and OS native CA store) both through `EnvSource` and
/// through the OS process environment via `rustls-native-certs` + `ou_http_kit::trusting_process_roots`.
#[tokio::test(flavor = "multi_thread")]
async fn a_company_ca_is_trusted_through_ssl_cert_file_and_process_roots() -> Result<(), TestError>
{
    const CHILD_PORT: &str = "OU_CLI_TEST_SSL_CERT_FILE_PORT";
    if let Ok(port_raw) = std::env::var(CHILD_PORT) {
        let port: u16 = port_raw.parse()?;
        let home = tempfile::tempdir()?;
        // Pass an empty EnvSource so trust MUST come from the process-level native/extra roots
        // loaded by `ou_http_kit::trusting_process_roots` and `rustls_native_certs`.
        let out = count(port, home.path(), &[]).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
        assert_eq!(out.stdout, "3");
        return Ok(());
    }

    let ca = TestCa::new("Company Native Root")?;
    let (port, _served) = serve(&ca).await?;
    let home = tempfile::tempdir()?;
    let pem = ca.pem_file()?;
    let pem_path = pem.path().display().to_string();

    // 1. In-process `EnvSource` with `SSL_CERT_FILE` trusts the custom CA.
    let via_env = count(port, home.path(), &[("SSL_CERT_FILE", &pem_path)]).await;
    assert_eq!(via_env.exit_code, CliExitCode::Success, "{via_env:?}");
    assert_eq!(via_env.stdout, "3");

    // 2. Real child process with `SSL_CERT_FILE` in OS env (no `NODE_EXTRA_CA_CERTS`, empty CLI
    //    `EnvSource`) trusts the custom CA via `rustls_native_certs::load_native_certs()`.
    run_again(
        "a_company_ca_is_trusted_through_ssl_cert_file_and_process_roots",
        &[
            (CHILD_PORT, OsString::from(port.to_string())),
            ("SSL_CERT_FILE", OsString::from(&pem_path)),
        ],
        &["NODE_EXTRA_CA_CERTS", "NODE_TLS_REJECT_UNAUTHORIZED"],
    )
    .await?;

    // 3. Real child process with `NODE_EXTRA_CA_CERTS` in OS env (empty CLI `EnvSource`) trusts
    //    the custom CA via `ou_http_kit::trusting_process_roots`.
    run_again(
        "a_company_ca_is_trusted_through_ssl_cert_file_and_process_roots",
        &[
            (CHILD_PORT, OsString::from(port.to_string())),
            ("NODE_EXTRA_CA_CERTS", OsString::from(&pem_path)),
        ],
        &["SSL_CERT_FILE", "NODE_TLS_REJECT_UNAUTHORIZED"],
    )
    .await?;
    Ok(())
}
