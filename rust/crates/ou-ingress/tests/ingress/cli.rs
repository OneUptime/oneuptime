//! `oneuptime-ingress` as run.sh runs it, in this process: each mode, its
//! status checks, its stop, and its exit status.

use std::ffi::OsString;
use std::io::Write;
use std::time::Duration;

use ou_config::datastores::{PostgresSettings, PostgresTls};
use ou_db_pg::testing::outcome_over_tls;
use ou_http_kit::testing::run_again;
use ou_ingress::cli::{postgres_options, run_until};
use ou_ingress::Env;
use ou_runtime::testing::port_of_its_own;
use ou_testkit::{or_skip, TestPgRole};
use ou_tls::testing::{postgres_over_tls, Certificate, Speaks, Wanted, NO_USER_IS_LET_IN};
use serde_json::json;
use sqlx::postgres::PgSslMode;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::support::{
    certificates_answer, env_of, json_answer, wait_for_status, with, App, Failure, TestResult,
    BOUND,
};

/// `oneuptime-ingress` with `args`, running until the stop it returns is sent.
pub(super) fn start(args: &[&str], env: Env) -> (oneshot::Sender<()>, JoinHandle<i32>) {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(async move {
        run_until(&args, env, async {
            let _ = stopped.await;
        })
        .await
    });
    (stop, running)
}

/// Its exit status, once it has ended.
pub(super) async fn ended(running: JoinHandle<i32>) -> Result<i32, Failure> {
    Ok(tokio::time::timeout(BOUND, running).await??)
}

/// An nginx PID file naming this process, which runs.
fn pid_file() -> Result<(tempfile::TempDir, String), Failure> {
    let directory = tempfile::Builder::new().prefix("nginx-pid-").tempdir()?;
    let file = directory.path().join("nginx.pid");
    std::fs::write(&file, format!("{}\n", std::process::id()))?;
    let shown = file.display().to_string();
    Ok((directory, shown))
}

#[tokio::test]
async fn host_certificate_checks_your_own_certificate_for_host() -> TestResult {
    let status = tokio::time::timeout(
        BOUND,
        run_until(
            &["host-certificate".to_string(), "--check".to_string()],
            env_of(&[("HOST", "oneuptime.acme.com")]),
            std::future::pending(),
        ),
    )
    .await?;
    assert_eq!(status, 0);
    Ok(())
}

#[tokio::test]
async fn once_copies_each_set_once_and_exits_78_when_the_app_cannot_be_asked() -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let (_stop, running) = start(&["--once"], app.env());
    assert_eq!(ended(running).await?, 0);
    app.answer_with(json_answer(404, &json!({"message": "Page not found"})));
    let (_stop, running) = start(&["--once"], app.env());
    assert_eq!(ended(running).await?, 78);
    Ok(())
}

#[tokio::test]
async fn it_exits_78_at_once_when_oneuptime_secret_is_shipped() -> TestResult {
    let port = port_of_its_own()?.to_string();
    let (_stop, running) = start(
        &[],
        env_of(&[("PORT", &port), ("ONEUPTIME_SECRET", "please-change-this")]),
    );
    assert_eq!(ended(running).await?, 78);
    Ok(())
}

#[tokio::test]
async fn it_is_ready_once_both_sets_are_copied_and_a_stop_ends_it_with_0() -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let port = port_of_its_own()?;
    let (_pid_directory, pid_file) = pid_file()?;
    let (stop, running) = start(
        &[],
        with(
            app.env(),
            &[("PORT", &port.to_string()), ("NGINX_PID_FILE", &pid_file)],
        ),
    );
    assert_eq!(
        wait_for_status(port, "/status/ready", 200).await?,
        Some((200, json!({"status": "ok"})))
    );
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_port_that_is_taken_stops_it_with_1() -> TestResult {
    let port = port_of_its_own()?;
    let _taken = std::net::TcpListener::bind(("0.0.0.0", port))?;
    let port = port.to_string();
    let app = App::start().await?;
    let (_stop, running) = start(&[], with(app.env(), &[("PORT", &port)]));
    assert_eq!(ended(running).await?, 1);
    let (_stop, running) = start(
        &["--from-database"],
        env_of(&[("PORT", &port), ("DATABASE_HOST", "127.0.0.1")]),
    );
    assert_eq!(ended(running).await?, 1);
    Ok(())
}

#[tokio::test]
async fn from_the_database_a_secret_file_that_cannot_be_read_stops_it_with_1() -> TestResult {
    let (_stop, running) = start(
        &["--from-database"],
        env_of(&[(
            "DATABASE_PASSWORD_FILE",
            "/nonexistent/oneuptime/database-password",
        )]),
    );
    assert_eq!(ended(running).await?, 1);
    Ok(())
}

/// The database sidecar's environment, for PostgreSQL at `host`:`port`.
fn database_env(host: &str, port: u16, status_port: u16, pid_file: &str) -> Env {
    env_of(&[
        ("DATABASE_HOST", host),
        ("DATABASE_PORT", &port.to_string()),
        ("PORT", &status_port.to_string()),
        ("NGINX_PID_FILE", pid_file),
        ("ENCRYPTION_SECRET", "an-encryption-secret"),
        ("ENCRYPTION_SECRET_PREVIOUS", "an-older-encryption-secret"),
    ])
}

#[tokio::test]
async fn from_the_database_it_answers_at_once_waits_for_postgresql_and_a_stop_ends_its_wait_with_0(
) -> TestResult {
    let (_pid_directory, pid_file) = pid_file()?;
    // Refused, with settings Node refuses said as warnings.
    let status_port = port_of_its_own()?;
    let env = with(
        database_env("127.0.0.1", port_of_its_own()?, status_port, &pid_file),
        &[("DATABASE_SSL_ENABLED", "maybe"), ("PROVISION_SSL", "TRUE")],
    );
    let (stop, running) = start(&["--from-database"], env);
    assert_eq!(
        wait_for_status(status_port, "/status/live", 200).await?,
        Some((200, json!({"status": "ok"})))
    );
    assert_eq!(
        wait_for_status(status_port, "/status/ready", 503).await?,
        Some((
            503,
            json!({"message": "Not ready: copying the primary host's certificate, the custom domains' Let's Encrypt certificates and the custom domains' uploaded certificates from the database to disk."})
        ))
    );
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    // A server that never answers: each try gives up after the timeout.
    let silent = std::net::TcpListener::bind("127.0.0.1:0")?;
    let status_port = port_of_its_own()?;
    let env = with(
        database_env(
            "127.0.0.1",
            silent.local_addr()?.port(),
            status_port,
            &pid_file,
        ),
        &[("DATABASE_CONNECTION_TIMEOUT_MS", "50")],
    );
    let (stop, running) = start(&["--from-database"], env);
    wait_for_status(status_port, "/status/live", 200).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    drop(silent);
    Ok(())
}

#[tokio::test]
async fn from_the_database_it_is_ready_once_each_job_has_copied_and_a_stop_ends_it_with_0(
) -> TestResult {
    let (database, _pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = url::Url::parse(database.url())?;
    let (_pid_directory, pid_file) = pid_file()?;
    let status_port = port_of_its_own()?;
    let env = with(
        database_env(
            url.host_str().ok_or("no host")?,
            url.port().ok_or("no port")?,
            status_port,
            &pid_file,
        ),
        &[
            ("DATABASE_USERNAME", url.username()),
            ("DATABASE_PASSWORD", url.password().unwrap_or_default()),
            ("DATABASE_NAME", url.path().trim_start_matches('/')),
        ],
    );
    let (stop, running) = start(&["--from-database"], env);
    assert_eq!(
        wait_for_status(status_port, "/status/ready", 200).await?,
        Some((200, json!({"status": "ok"})))
    );
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    Ok(())
}

/// PostgreSQL's password was rotated, and its file does not hold the new one yet (#17484).
#[tokio::test]
async fn from_the_database_it_logs_in_with_the_password_its_file_comes_to_hold() -> TestResult {
    let role = or_skip!(TestPgRole::create("the-second-password").await?);
    let (database, _pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = url::Url::parse(database.url())?;
    let (directory, pid_file) = pid_file()?;
    let password_file = directory.path().join("password");
    std::fs::write(&password_file, "the-first-password")?;
    let status_port = port_of_its_own()?;
    let env = with(
        database_env(
            url.host_str().ok_or("no host")?,
            url.port().ok_or("no port")?,
            status_port,
            &pid_file,
        ),
        &[
            ("DATABASE_USERNAME", role.name()),
            (
                "DATABASE_PASSWORD_FILE",
                &password_file.display().to_string(),
            ),
            ("DATABASE_NAME", url.path().trim_start_matches('/')),
        ],
    );
    let (stop, running) = start(&["--from-database"], env);
    wait_for_status(status_port, "/status/ready", 503).await?;
    std::fs::write(&password_file, "the-second-password")?;
    assert_eq!(
        wait_for_status(status_port, "/status/ready", 200).await?,
        Some((200, json!({"status": "ok"})))
    );
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    Ok(())
}

fn settings(tls: Option<PostgresTls>) -> PostgresSettings {
    PostgresSettings {
        host: "postgres".to_string(),
        port: 5432,
        username: "postgres".to_string(),
        password: ["pass", "word"].concat(),
        database: "oneuptimedb".to_string(),
        tls,
        connect_timeout_ms: 5000,
    }
}

/// Set in the child: the port of a PostgreSQL that shows a certificate signed by the CA of the
/// file NODE_EXTRA_CA_CERTS names.
const CHILD_PORT: &str = "OU_INGRESS_POSTGRES_ROOTS_CHILD_PORT";

/// Without DATABASE_SSL_CA, PostgreSQL's TLS trusts the certificates of the file
/// NODE_EXTRA_CA_CERTS names beside the public CAs, as Node's did; with it, that CA alone. A
/// process reads the file once, so a child connects.
#[tokio::test]
async fn postgresql_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names(
) -> TestResult {
    if let Some(port) = std::env::var_os(CHILD_PORT) {
        let port = port.into_string().map_err(|_| "not text")?.parse()?;
        let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
        for (ca_pem, outcome) in [
            (None, NO_USER_IS_LET_IN),
            (Some(other.pem()?), "unable to verify the first certificate"),
        ] {
            let tls = PostgresTls {
                ca_pem,
                cert_pem: None,
                key_pem: None,
                verify: true,
            };
            let settings = PostgresSettings {
                host: "127.0.0.1".into(),
                port,
                ..settings(Some(tls))
            };
            let came = outcome_over_tls(&postgres_options(&settings)).await?;
            assert_eq!(came, outcome);
        }
        return Ok(());
    }
    let ca = Certificate::self_signed(Wanted::authority("Internal PostgreSQL Root"))?;
    let server = postgres_over_tls(Speaks::Tls13, &ca.sign(Wanted::default())?, None).await?;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(ca.pem()?.as_bytes())?;
    file.flush()?;
    let set = [
        (CHILD_PORT, OsString::from(server.port().to_string())),
        ("NODE_EXTRA_CA_CERTS", OsString::from(file.path())),
    ];
    run_again(
        "cli::postgresql_tls_without_a_ca_trusts_the_certificates_node_extra_ca_certs_names",
        &set,
        &[],
    )
    .await?;
    Ok(())
}

#[test]
fn postgresql_is_asked_for_tls_as_nodes_database_ssl_settings_ask_for_it() {
    let plain = postgres_options(&settings(None));
    assert_eq!(plain.get_host(), "postgres");
    assert_eq!(plain.get_port(), 5432);
    assert_eq!(plain.get_username(), "postgres");
    assert_eq!(plain.get_database(), Some("oneuptimedb"));
    assert_eq!(plain.get_application_name(), Some("oneuptime-ingress"));
    assert!(matches!(plain.get_ssl_mode(), PgSslMode::Disable));
    let unchecked = postgres_options(&settings(Some(PostgresTls {
        ca_pem: None,
        cert_pem: None,
        key_pem: None,
        verify: false,
    })));
    assert!(matches!(unchecked.get_ssl_mode(), PgSslMode::Require));
    let checked = postgres_options(&settings(Some(PostgresTls {
        ca_pem: Some("a certificate authority".to_string()),
        cert_pem: Some("a client certificate".to_string()),
        key_pem: Some("a client key".to_string()),
        verify: true,
    })));
    assert!(matches!(checked.get_ssl_mode(), PgSslMode::VerifyFull));
}
