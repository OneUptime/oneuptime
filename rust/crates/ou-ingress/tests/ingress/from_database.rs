//! The ingress's TLS certificates, from the database (#12140), as Common's
//! tests checked `Index.ts` and its jobs (`NginxConnectsUntilPostgresAnswers`,
//! `NginxCertificateSync`, `NginxCustomCertificatesToDisk`,
//! `NginxAcmeCertificatesToDisk`, `NginxHardeningSidecar`): over certificate
//! rows the tests choose, and over PostgreSQL itself.

use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use ou_admin::certificates::{
    CustomDomainKind, EncryptionSecrets, PgCertificateRows, ACME_ACCOUNT_KEY_RECORD_DOMAIN,
};
use ou_ingress::from_database::{
    is_transient_startup_failure, FromDatabase, Job, ACME_CERTIFICATES_PER_BATCH,
    CONNECT_RETRY_DELAYS_SECONDS, STARTUP_TRANSIENT_WARN_ROUNDS, STARTUP_TRANSIENT_WARN_WINDOW,
};
use ou_ingress::status::Readiness;
use ou_ingress::{Env, LogLevel, FIRST_COPY_GRACE};
use ou_testkit::or_skip;
use tokio::sync::watch;
use uuid::Uuid;

use crate::support::{
    acme_batches, acme_row, certificate_of, env_of, hook, id_of, key_of, mode_of, read_error,
    script, until_stopped, uploaded_row, Failure, FakeClock, Ingress, Made, Rows, TestResult,
    BOUND,
};

const HOST: &str = "oneuptime.acme.com";

fn minutes(count: u64) -> Duration {
    Duration::from_secs(count * 60)
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

/// A failure to connect, as Node's driver says a refused connection.
fn refused() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "connect ECONNREFUSED 10.0.0.5:5432",
    ))
}

/// A failure to connect that waiting does not explain.
fn wrong_password() -> sqlx::Error {
    sqlx::Error::Protocol("password authentication failed for user \"postgres\"".to_string())
}

/// A connection that fails `failures` times, then connects: how often it
/// was tried.
fn connection(
    failures: usize,
    failure: fn() -> sqlx::Error,
) -> (
    Arc<AtomicUsize>,
    impl FnMut() -> std::future::Ready<Result<(), sqlx::Error>>,
) {
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&tries);
    let connect = move || {
        let tried = counted.fetch_add(1, Ordering::SeqCst);
        std::future::ready(if tried < failures {
            Err(failure())
        } else {
            Ok(())
        })
    };
    (tries, connect)
}

fn waiting_message(seconds: u64) -> String {
    format!("The certificate sidecar could not connect to PostgreSQL. It tries again in {seconds} seconds. nginx keeps serving with the certificates on disk.")
}

fn sidecar(ingress: &Ingress, env: Env) -> (Arc<Rows>, FromDatabase) {
    let rows = Arc::new(Rows::new());
    let from_database = ingress.copies_from_database(Arc::clone(&rows) as _, env);
    (rows, from_database)
}

fn with_rows(ingress: &Ingress, rows: Rows, env: Env) -> (Arc<Rows>, FromDatabase) {
    let rows = Arc::new(rows);
    let from_database = ingress.copies_from_database(Arc::clone(&rows) as _, env);
    (rows, from_database)
}

#[tokio::test]
async fn connects_once_without_waiting_when_postgresql_answers() -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (tries, connect) = connection(0, refused);
    let (_stop, mut stopping) = watch::channel(false);
    assert!(
        from_database
            .connect_until_connected(connect, &mut stopping)
            .await
    );
    assert_eq!(tries.load(Ordering::SeqCst), 1);
    assert!(ingress.clock.sleeps().is_empty());
    assert!(ingress.log.lines().is_empty());
    Ok(())
}

#[tokio::test]
async fn tries_again_after_each_failed_round_5_10_20_and_40_seconds_later_then_every_60(
) -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (tries, connect) = connection(7, refused);
    let (_stop, mut stopping) = watch::channel(false);
    assert!(
        from_database
            .connect_until_connected(connect, &mut stopping)
            .await
    );
    assert_eq!(tries.load(Ordering::SeqCst), 8);
    assert_eq!(
        ingress.clock.sleeps(),
        [5, 10, 20, 40, 60, 60, 60].map(seconds)
    );
    assert_eq!(CONNECT_RETRY_DELAYS_SECONDS, [5, 10, 20, 40, 60]);
    Ok(())
}

#[tokio::test]
async fn says_when_it_will_try_again_and_when_it_connected() -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (_, connect) = connection(6, wrong_password);
    let (_stop, mut stopping) = watch::channel(false);
    from_database
        .connect_until_connected(connect, &mut stopping)
        .await;
    assert_eq!(
        ingress.said(LogLevel::Error),
        [5, 10, 20, 40, 60, 60].map(waiting_message)
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["The certificate sidecar connected to PostgreSQL after 6 failed rounds."]
    );
    Ok(())
}

#[tokio::test]
async fn names_one_failed_round_as_one() -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (_, connect) = connection(1, || sqlx::Error::PoolTimedOut);
    let (_stop, mut stopping) = watch::channel(false);
    from_database
        .connect_until_connected(connect, &mut stopping)
        .await;
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["The certificate sidecar connected to PostgreSQL after 1 failed round."]
    );
    Ok(())
}

#[tokio::test]
async fn says_waits_postgresql_starting_explains_as_warnings_in_the_first_rounds_then_as_errors(
) -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (_, connect) = connection(5, refused);
    let (_stop, mut stopping) = watch::channel(false);
    from_database
        .connect_until_connected(connect, &mut stopping)
        .await;
    assert_eq!(STARTUP_TRANSIENT_WARN_ROUNDS, 3);
    assert_eq!(STARTUP_TRANSIENT_WARN_WINDOW, seconds(60));
    assert_eq!(
        ingress.said(LogLevel::Warn),
        [5, 10, 20].map(waiting_message)
    );
    assert_eq!(ingress.said(LogLevel::Error), [40, 60].map(waiting_message));
    Ok(())
}

#[tokio::test]
async fn stops_waiting_cleanly_without_error_lines_during_graceful_shutdown() -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (_, connect) = connection(usize::MAX, refused);
    let (_stop, mut stopping) = watch::channel(true);
    assert!(
        !from_database
            .connect_until_connected(connect, &mut stopping)
            .await
    );
    assert!(ingress.clock.sleeps().is_empty());
    assert!(ingress.said(LogLevel::Error).is_empty());
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["The certificate sidecar stopped waiting for PostgreSQL: shutting down."]
    );
    Ok(())
}

#[tokio::test]
async fn stops_waiting_when_it_is_stopped_while_it_waits() -> TestResult {
    let ingress = Ingress::with_clock(FakeClock::stopping_after(1))?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    let (_, connect) = connection(usize::MAX, refused);
    let (stop, mut stopping) = watch::channel(false);
    let waited = tokio::time::timeout(BOUND, async {
        tokio::join!(
            from_database.connect_until_connected(connect, &mut stopping),
            async {
                ingress.clock.stopped().await;
                let _ = stop.send(true);
            }
        )
    })
    .await?;
    assert!(!waited.0);
    assert_eq!(ingress.said(LogLevel::Warn), [waiting_message(5)]);
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["The certificate sidecar stopped waiting for PostgreSQL: shutting down."]
    );
    Ok(())
}

/// PostgreSQL's answer to a connection, with its code.
#[derive(Debug)]
struct PgFailure {
    code: Option<&'static str>,
    message: &'static str,
}

impl std::fmt::Display for PgFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for PgFailure {}

impl sqlx::error::DatabaseError for PgFailure {
    fn message(&self) -> &str {
        self.message
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        self.code.map(Cow::Borrowed)
    }

    fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> sqlx::error::ErrorKind {
        sqlx::error::ErrorKind::Other
    }
}

#[test]
fn postgresqls_own_codes_say_whether_waiting_explains_a_failure() {
    let answered = |code, message| {
        is_transient_startup_failure(&sqlx::Error::Database(Box::new(PgFailure {
            code,
            message,
        })))
    };
    assert!(answered(
        Some("57P03"),
        "the database system is starting up"
    ));
    assert!(answered(Some("53300"), "sorry, too many clients already"));
    assert!(!answered(
        Some("28P01"),
        "password authentication failed for user \"postgres\""
    ));
    assert!(!answered(
        Some("3D000"),
        "database \"oneuptimedb\" does not exist"
    ));
    // Class 08: out of reach, unless its message says otherwise.
    assert!(answered(Some("08006"), "connection failure"));
    assert!(!answered(
        Some("08001"),
        "password authentication failed for user \"postgres\""
    ));
    assert!(answered(
        Some("XX000"),
        "the database system is not yet accepting connections"
    ));
    assert!(!answered(Some("XX000"), "internal error"));
    assert!(!answered(None, "something else"));
}

#[test]
fn a_socket_that_fails_is_out_of_reach_by_its_kind_or_its_message_and_tls_never_is() {
    use std::io::{Error, ErrorKind};
    let io = |error: Error| is_transient_startup_failure(&sqlx::Error::Io(error));
    assert!(io(Error::from(ErrorKind::ConnectionRefused)));
    assert!(io(Error::from(ErrorKind::TimedOut)));
    // The host's name is not known yet, as Rust's resolver says it.
    assert!(io(Error::other(
        "failed to lookup address information: Name does not resolve"
    )));
    assert!(!io(Error::other("permission denied")));
    assert!(!io(Error::from(ErrorKind::PermissionDenied)));
    assert!(!is_transient_startup_failure(&sqlx::Error::Tls(
        "the server's certificate is not trusted".into()
    )));
    assert!(is_transient_startup_failure(&sqlx::Error::PoolTimedOut));
    assert!(!is_transient_startup_failure(&sqlx::Error::RowNotFound));
}

#[test]
fn the_jobs_keep_their_names_and_run_every_minute_or_every_15_minutes_outside_development() {
    assert_eq!(
        Job::PrimaryHost.name(),
        "CoreSSL:WritePrimaryHostCertificateToDisk"
    );
    assert_eq!(
        Job::LetsEncrypt.name(),
        "StatusPageCerts:WriteAcmeCertsToDisk"
    );
    assert_eq!(
        Job::Uploaded.name(),
        "StatusPageCerts:WriteCustomCertsToDisk"
    );
    let production = Env::new();
    let development = env_of(&[("ENVIRONMENT", "development")]);
    assert_eq!(Job::PrimaryHost.every(&production), minutes(1));
    assert_eq!(Job::LetsEncrypt.every(&production), minutes(15));
    assert_eq!(Job::Uploaded.every(&production), minutes(15));
    assert_eq!(Job::Uploaded.every(&development), minutes(1));
    assert_eq!(ACME_CERTIFICATES_PER_BATCH, 500);
}

#[tokio::test]
async fn writes_each_kinds_uploaded_certificates_where_nginx_serves_custom_domains_named_as_nginx_looks_them_up(
) -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.uploaded = Box::new(|kind| {
        Ok(match kind {
            CustomDomainKind::StatusPage => vec![uploaded_row(
                " Status.Acme.com ",
                &certificate_of("status.acme.com", 1),
                &key_of("status.acme.com", 1),
            )],
            CustomDomainKind::Dashboard => vec![uploaded_row(
                "dash.acme.com",
                &certificate_of("dash.acme.com", 1),
                &key_of("dash.acme.com", 1),
            )],
            CustomDomainKind::Form => vec![uploaded_row(
                "form.acme.com",
                &certificate_of("form.acme.com", 1),
                &key_of("form.acme.com", 1),
            )],
        })
    });
    let (rows, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.write_uploaded_certificates().await, Ok(true));
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "dash.acme.com.crt",
            "dash.acme.com.key",
            "form.acme.com.crt",
            "form.acme.com.key",
            "status.acme.com.crt",
            "status.acme.com.key"
        ]
    );
    assert_eq!(
        std::fs::read_to_string(ingress.file(&["StatusPageCerts", "status.acme.com.crt"]))?,
        certificate_of("status.acme.com", 1)
    );
    assert_eq!(
        mode_of(&ingress.file(&["StatusPageCerts", "form.acme.com.key"]))?,
        0o600
    );
    assert_eq!(
        rows.reads(),
        [
            "uploaded StatusPageDomain",
            "uploaded DashboardDomain",
            "uploaded FormDomain"
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Debug),
        [
            "Wrote custom certs to disk for domain: status.acme.com",
            "Wrote custom certs to disk for domain: dash.acme.com",
            "Wrote custom certs to disk for domain: form.acme.com"
        ]
    );
    // Unchanged: nothing written again.
    assert_eq!(from_database.write_uploaded_certificates().await, Ok(true));
    assert_eq!(ingress.said(LogLevel::Debug).len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_failure_reading_one_kind_keeps_no_other_off_disk_and_the_copy_counts_once_every_kind_is_read(
) -> TestResult {
    let ingress = Ingress::new()?;
    let failures = Arc::new(AtomicUsize::new(0));
    let mut rows = Rows::new();
    rows.uploaded = Box::new({
        let failures = Arc::clone(&failures);
        move |kind| match kind {
            CustomDomainKind::Dashboard if failures.fetch_add(1, Ordering::SeqCst) == 0 => {
                Err(read_error("password authentication failed"))
            }
            _ => Ok(vec![uploaded_row(
                &format!("{}.acme.com", kind.table().to_lowercase()),
                &certificate_of(kind.table(), 1),
                &key_of(kind.table(), 1),
            )]),
        }
    });
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.run_once(Job::Uploaded).await, Ok(()));
    assert!(!from_database.has_copied(Job::Uploaded));
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "formdomain.acme.com.crt",
            "formdomain.acme.com.key",
            "statuspagedomain.acme.com.crt",
            "statuspagedomain.acme.com.key"
        ]
    );
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(
        errors[0],
        "Could not read the uploaded certificates of dashboard domains"
    );
    assert!(
        errors[1].contains("password authentication failed"),
        "{}",
        errors[1]
    );
    assert_eq!(from_database.run_once(Job::Uploaded).await, Ok(()));
    assert!(from_database.has_copied(Job::Uploaded));
    Ok(())
}

#[tokio::test]
async fn one_uploaded_certificate_that_cannot_be_written_keeps_the_rest_on_disk_and_a_row_without_its_parts_is_skipped(
) -> TestResult {
    let ingress = Ingress::new()?;
    std::fs::create_dir_all(ingress.file(&["StatusPageCerts", "broken.acme.com.crt"]))?;
    let mut rows = Rows::new();
    rows.uploaded = Box::new(|kind| {
        Ok(if kind == CustomDomainKind::StatusPage {
            vec![
                uploaded_row(
                    "broken.acme.com",
                    &certificate_of("broken", 1),
                    &key_of("broken", 1),
                ),
                uploaded_row(
                    "../escape.acme.com",
                    &certificate_of("escape", 1),
                    &key_of("escape", 1),
                ),
                uploaded_row("", &certificate_of("nameless", 1), &key_of("nameless", 1)),
                uploaded_row("nokey.acme.com", &certificate_of("nokey", 1), ""),
                uploaded_row(
                    "good.acme.com",
                    &certificate_of("good", 1),
                    &key_of("good", 1),
                ),
            ]
        } else {
            Vec::new()
        })
    });
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.write_uploaded_certificates().await, Ok(true));
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "broken.acme.com.crt",
            "good.acme.com.crt",
            "good.acme.com.key"
        ]
    );
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(
        errors[0],
        "Could not write custom certs for domain: broken.acme.com"
    );
    assert!(
        errors[1].starts_with("EISDIR: illegal operation on a directory, rename '"),
        "{}",
        errors[1]
    );
    assert_eq!(
        errors[2..],
        [
            "Could not write custom certs for domain: ../escape.acme.com",
            "its domain \"../escape.acme.com\" cannot name a file",
            "Not writing the uploaded certificate of nokey.acme.com: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_custom_domains_folder_that_cannot_be_made_is_said() -> TestResult {
    let ingress = Ingress::new()?;
    std::fs::create_dir_all(&ingress.paths.certificates_directory)?;
    std::fs::write(ingress.file(&["StatusPageCerts"]), "not a folder")?;
    let mut rows = Rows::new();
    rows.uploaded = Box::new(|kind| {
        Ok(if kind == CustomDomainKind::Form {
            vec![uploaded_row(
                "form.acme.com",
                &certificate_of("form", 1),
                &key_of("form", 1),
            )]
        } else {
            Vec::new()
        })
    });
    rows.acme_after = Box::new(acme_batches(vec![acme_row(
        0,
        "le.acme.com",
        &certificate_of("le", 1),
        &key_of("le", 1),
    )]));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.write_uploaded_certificates().await, Ok(true));
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );
    let errors = ingress.said(LogLevel::Error);
    let folder = ingress.file(&["StatusPageCerts"]).display().to_string();
    assert_eq!(errors[0], "Create directory err");
    assert_eq!(
        errors[1],
        format!("EEXIST: file already exists, mkdir '{folder}'")
    );
    assert_eq!(
        errors[2],
        "Could not write custom certs for domain: form.acme.com"
    );
    assert!(
        errors[3].starts_with("ENOTDIR: not a directory, open '"),
        "{}",
        errors[3]
    );
    assert_eq!(errors[4], "Create directory err");
    assert_eq!(
        errors[6],
        "Could not write the Let's Encrypt certificate of le.acme.com"
    );
    assert_eq!(errors.len(), 8);
    Ok(())
}

#[tokio::test]
async fn writes_every_lets_encrypt_certificate_but_those_of_domains_served_with_an_uploaded_one(
) -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.uploaded_domains = Box::new(|kind| {
        Ok(match kind {
            CustomDomainKind::Dashboard => vec![Some(" Uploaded.Acme.com ".to_string()), None],
            CustomDomainKind::Form => vec![Some("form.acme.com".to_string()), Some(String::new())],
            CustomDomainKind::StatusPage => Vec::new(),
        })
    });
    rows.acme_after = Box::new(acme_batches(vec![
        acme_row(0, "le.acme.com", &certificate_of("le", 1), &key_of("le", 1)),
        acme_row(
            1,
            "uploaded.acme.com",
            &certificate_of("up", 1),
            &key_of("up", 1),
        ),
        acme_row(
            2,
            "form.acme.com",
            &certificate_of("form", 1),
            &key_of("form", 1),
        ),
        acme_row(3, ACME_ACCOUNT_KEY_RECORD_DOMAIN, "account", "key"),
        acme_row(4, "__oneuptime_internal", "internal", "key"),
        acme_row(5, "  ", "blank", "key"),
        acme_row(
            6,
            "undecryptable.acme.com",
            &certificate_of("undecryptable", 1),
            "",
        ),
        acme_row(
            7,
            "Mixed.Acme.com",
            &certificate_of("mixed", 1),
            &key_of("mixed", 1),
        ),
    ]));
    let (rows, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "le.acme.com.crt",
            "le.acme.com.key",
            "mixed.acme.com.crt",
            "mixed.acme.com.key"
        ]
    );
    assert_eq!(
        rows.reads(),
        [
            "uploaded domains StatusPageDomain",
            "uploaded domains DashboardDomain",
            "uploaded domains FormDomain",
            "acme after none"
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Debug),
        [
            "Wrote custom certs to disk for domain: le.acme.com",
            "Not writing the Let's Encrypt certificate of uploaded.acme.com: it is served with the certificate its owner uploaded",
            "Not writing the Let's Encrypt certificate of form.acme.com: it is served with the certificate its owner uploaded",
            "Wrote custom certs to disk for domain: mixed.acme.com"
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        ["Not writing the Let's Encrypt certificate of undecryptable.acme.com: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."]
    );
    // Unchanged: nothing written again.
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );
    assert_eq!(ingress.said(LogLevel::Debug).len(), 6);
    Ok(())
}

#[tokio::test]
async fn reads_the_lets_encrypt_certificates_a_batch_at_a_time_past_the_last_id_and_writes_every_one(
) -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    let count = 501;
    rows.acme_after = Box::new(acme_batches(
        (0..count)
            .map(|index| acme_row(index, &format!("d{index}.acme.com"), "C", "K"))
            .collect(),
    ));
    let (rows, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );
    assert_eq!(ingress.files_in("StatusPageCerts").len(), count * 2);
    assert_eq!(
        rows.reads()[3..],
        [
            "acme after none".to_string(),
            format!("acme after {}", id_of(499))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn when_the_uploaded_certificate_domains_cannot_be_read_every_lets_encrypt_certificate_is_still_written(
) -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.uploaded_domains = Box::new(|kind| match kind {
        CustomDomainKind::Dashboard => Err(read_error("connection terminated")),
        _ => Ok(vec![Some("le.acme.com".to_string())]),
    });
    rows.acme_after = Box::new(acme_batches(vec![acme_row(
        0,
        "le.acme.com",
        &certificate_of("le", 1),
        &key_of("le", 1),
    )]));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(
        from_database.write_lets_encrypt_certificates().await,
        Ok(true)
    );
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        ["le.acme.com.crt", "le.acme.com.key"]
    );
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(
        errors[0],
        "Could not read which domains use an uploaded certificate; writing every Let's Encrypt certificate"
    );
    assert!(errors[1].contains("connection terminated"));
    Ok(())
}

#[tokio::test]
async fn lets_encrypt_writes_the_other_domains_when_one_cannot_be_written_and_counts_the_copy(
) -> TestResult {
    let ingress = Ingress::new()?;
    std::fs::create_dir_all(ingress.file(&["StatusPageCerts", "broken.acme.com.crt"]))?;
    let mut rows = Rows::new();
    rows.acme_after = Box::new(acme_batches(vec![
        acme_row(0, "broken.acme.com", "BROKEN-CERT", "BROKEN-KEY"),
        acme_row(1, "status.acme.com", "CERT-PEM", "KEY-PEM"),
        acme_row(2, "../escape.acme.com", "CERT-PEM", "KEY-PEM"),
    ]));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.run_once(Job::LetsEncrypt).await, Ok(()));
    assert!(from_database.has_copied(Job::LetsEncrypt));
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "broken.acme.com.crt",
            "status.acme.com.crt",
            "status.acme.com.key"
        ]
    );
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(
        errors[0],
        "Could not write the Let's Encrypt certificate of broken.acme.com"
    );
    assert!(errors[1].starts_with("EISDIR"), "{}", errors[1]);
    assert_eq!(
        errors[2..],
        [
            "Could not write the Let's Encrypt certificate of ../escape.acme.com",
            "its domain \"../escape.acme.com\" cannot name a file"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn lets_encrypt_does_not_count_a_copy_that_could_not_read_the_certificates() -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.acme_after = Box::new(|_, _| Err(read_error("password authentication failed")));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    let copied = from_database.run_once(Job::LetsEncrypt).await;
    assert!(
        copied
            .as_ref()
            .is_err_and(|error| error.contains("password authentication failed")),
        "{copied:?}"
    );
    assert!(!from_database.has_copied(Job::LetsEncrypt));
    Ok(())
}

fn primary_env(host: &str) -> Env {
    env_of(&[("PROVISION_SSL", "true"), ("HOST", host)])
}

/// Rows that hold the certificate of `domain` Let's Encrypt issued
/// `version`.
fn issued_as(domain: &str, version: u32) -> Rows {
    let mut rows = Rows::new();
    let certificate = certificate_of(domain, version);
    let key = key_of(domain, version);
    rows.acme_of = Box::new(move |domain| Ok(Some(acme_row(0, &domain, &certificate, &key))));
    rows
}

fn issued(domain: &str) -> Rows {
    issued_as(domain, 1)
}

#[tokio::test]
async fn writes_the_primary_hosts_certificate_and_its_key_atomically_and_reloads_nginx_for_it(
) -> TestResult {
    let ingress = Ingress::new()?;
    let (rows, from_database) = with_rows(
        &ingress,
        issued(HOST),
        primary_env("OneUptime.Acme.com:443"),
    );
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert!(from_database.has_copied(Job::PrimaryHost));
    assert_eq!(rows.reads(), [format!("acme of {HOST}")]);
    let certificate = ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]);
    let key = ingress.file(&["ServerCerts", "oneuptime.acme.com.key"]);
    assert_eq!(
        std::fs::read_to_string(&certificate)?,
        certificate_of(HOST, 1)
    );
    assert_eq!(std::fs::read_to_string(&key)?, key_of(HOST, 1));
    assert_eq!(mode_of(&certificate)?, 0o644);
    assert_eq!(mode_of(&key)?, 0o600);
    assert_eq!(
        ingress.files_in("ServerCerts"),
        ["oneuptime.acme.com.crt", "oneuptime.acme.com.key"]
    );
    let conf = ingress.conf();
    assert_eq!(
        ingress.calls(),
        [
            format!("envsubst {HOST}"),
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload"),
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["[NginxConfigurator] Reloaded nginx after updating certificate for oneuptime.acme.com."]
    );
    assert_eq!(
        ingress.said(LogLevel::Debug),
        ["CoreSSL:WritePrimaryHostCertificateToDisk: wrote certificate for oneuptime.acme.com to disk."]
    );
    // Unchanged: nothing written, and nginx left alone while its
    // configuration names the certificate.
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(ingress.calls().len(), 3);
    assert_eq!(
        ingress.said(LogLevel::Debug)[1],
        "CoreSSL:WritePrimaryHostCertificateToDisk: certificate for oneuptime.acme.com already up to date; no changes written."
    );
    // Its configuration rendered without it: rendered again, and reloaded.
    std::fs::write(
        &ingress.paths.default_conf_path,
        "server { listen 7849; }\n",
    )?;
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(ingress.calls().len(), 6);
    // Its configuration gone: said, and rendered again.
    std::fs::remove_file(&ingress.paths.default_conf_path)?;
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(ingress.calls().len(), 9);
    assert!(ingress.said(LogLevel::Debug).contains(&format!(
        "[NginxConfigurator] Unable to read {}; regenerating configuration.",
        ingress.paths.default_conf_path.display()
    )));
    // Renewed while its configuration names it: written, and nginx reloaded
    // without rendering its configuration again.
    let (_, renewed) = with_rows(&ingress, issued_as(HOST, 2), primary_env(HOST));
    assert_eq!(renewed.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(
        std::fs::read_to_string(&certificate)?,
        certificate_of(HOST, 2)
    );
    assert_eq!(std::fs::read_to_string(&key)?, key_of(HOST, 2));
    assert_eq!(
        ingress.calls()[9..],
        [
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload")
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_primary_host_copy_counts_with_nothing_to_write() -> TestResult {
    let job = "CoreSSL:WritePrimaryHostCertificateToDisk";
    for (env, level, said) in [
        (
            Env::new(),
            LogLevel::Debug,
            format!("{job}: SSL provisioning disabled; skipping write."),
        ),
        (
            primary_env("  "),
            LogLevel::Warn,
            format!("{job}: HOST environment variable is empty; cannot write certificate."),
        ),
        (
            primary_env("not a domain!"),
            LogLevel::Warn,
            format!("{job}: HOST \"not a domain!\" is not a valid domain; skipping write."),
        ),
        (
            primary_env(HOST),
            LogLevel::Debug,
            format!("{job}: certificate data not yet available for oneuptime.acme.com; will retry later."),
        ),
    ] {
        let ingress = Ingress::new()?;
        let (_, from_database) = sidecar(&ingress, env);
        assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
        assert!(from_database.has_copied(Job::PrimaryHost), "{said}");
        assert_eq!(ingress.said(level), [said]);
        assert!(ingress.calls().is_empty());
    }
    // Issued without its key: not yet available.
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.acme_of = Box::new(|domain| Ok(Some(acme_row(0, &domain, "CERT", ""))));
    let (_, from_database) = with_rows(&ingress, rows, primary_env(HOST));
    assert_eq!(
        from_database.write_primary_host_certificate().await,
        Ok(true)
    );
    assert!(ingress.said(LogLevel::Debug)[0].ends_with("will retry later."));
    Ok(())
}

#[tokio::test]
async fn a_primary_host_certificate_that_cannot_be_read_or_written_fails_the_copy() -> TestResult {
    // PostgreSQL refuses the read.
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.acme_of = Box::new(|_| Err(read_error("connection terminated")));
    let (_, from_database) = with_rows(&ingress, rows, primary_env(HOST));
    let copied = from_database.run_once(Job::PrimaryHost).await;
    assert!(copied
        .as_ref()
        .is_err_and(|error| error.contains("connection terminated")));
    assert!(!from_database.has_copied(Job::PrimaryHost));
    // The certificate on disk cannot be read.
    let ingress = Ingress::new()?;
    let on_disk = ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]);
    std::fs::create_dir_all(&on_disk)?;
    let (_, from_database) = with_rows(&ingress, issued(HOST), primary_env(HOST));
    assert_eq!(
        from_database.write_primary_host_certificate().await,
        Err(format!(
            "EISDIR: illegal operation on a directory, open '{}'",
            on_disk.display()
        ))
    );
    // Its key cannot be written.
    let ingress = Ingress::new()?;
    std::fs::create_dir_all(ingress.file(&["ServerCerts", "oneuptime.acme.com.key"]))?;
    let (_, from_database) = with_rows(&ingress, issued(HOST), primary_env(HOST));
    let written = from_database.write_primary_host_certificate().await;
    assert!(
        written
            .as_ref()
            .is_err_and(|error| error.starts_with("EISDIR")),
        "{written:?}"
    );
    assert!(ingress.calls().is_empty());
    // Its folder cannot be made.
    let ingress = Ingress::new()?;
    std::fs::write(&ingress.paths.certificates_directory, "not a folder")?;
    let (_, from_database) = with_rows(&ingress, issued(HOST), primary_env(HOST));
    assert_eq!(
        from_database.write_primary_host_certificate().await,
        Err(format!(
            "ENOTDIR: not a directory, mkdir '{}'",
            ingress.file(&["ServerCerts"]).display()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn an_nginx_that_fails_after_the_primary_hosts_certificate_is_written_is_said_and_the_copy_still_counts(
) -> TestResult {
    let job = "CoreSSL:WritePrimaryHostCertificateToDisk";
    let ingress = Ingress::new()?;
    ingress.break_nginx(true)?;
    let (_, from_database) = with_rows(&ingress, issued(HOST), primary_env(HOST));
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert!(from_database.has_copied(Job::PrimaryHost));
    let failed = format!(
        "Command failed: {} -t -c {} (exit code 1)",
        ingress.paths.nginx.display(),
        ingress.conf()
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        [
            failed.clone(),
            "[NginxConfigurator] Failed to reload nginx after certificate update.".to_string(),
            failed.clone(),
            format!(
                "{job}: failed to reload nginx after writing certificate for oneuptime.acme.com."
            ),
            failed.clone(),
        ]
    );
    // Unchanged, and its configuration rendered without it: said again.
    std::fs::write(
        &ingress.paths.default_conf_path,
        "server { listen 7849; }\n",
    )?;
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(
        ingress.said(LogLevel::Error)[8..],
        [
            format!("{job}: failed to ensure nginx configuration for oneuptime.acme.com while certificate unchanged."),
            failed,
        ]
    );
    Ok(())
}

#[tokio::test]
async fn configuring_nginx_says_each_failure_in_nginx_configurators_words() -> TestResult {
    let mut ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    assert_eq!(
        from_database
            .ensure_primary_ssl_configured("  ", true)
            .await,
        Ok(())
    );
    assert_eq!(
        ingress.said(LogLevel::Warn),
        ["[NginxConfigurator] Cannot configure SSL because hostname is empty."]
    );

    // The script that renders the configuration cannot be started.
    let missing = ingress.directory.path().join("no-such-script.sh");
    ingress.paths.envsubst_script = missing.clone();
    let (_, from_database) = sidecar(&ingress, Env::new());
    let spawn = format!("spawn {} ENOENT", missing.display());
    assert_eq!(
        from_database
            .ensure_primary_ssl_configured(HOST, true)
            .await,
        Err(spawn.clone())
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        [
            format!("Error executing command: {}", missing.display()),
            spawn.clone(),
            String::new(),
            "[NginxConfigurator] Failed to reload nginx after certificate update.".to_string(),
            spawn,
        ]
    );

    // It fails, saying why.
    let ingress = Ingress::new()?;
    script(
        &ingress.paths.envsubst_script,
        "#!/bin/sh\necho rendering\necho 'no template' >&2\nexit 3\n",
    )?;
    let (_, from_database) = sidecar(&ingress, env_of(&[]));
    let script_path = ingress.paths.envsubst_script.display().to_string();
    let failed = format!("Command failed: {script_path}\nno template\n");
    assert_eq!(
        from_database
            .ensure_primary_ssl_configured(HOST, false)
            .await,
        Err(failed.clone())
    );
    assert_eq!(
        ingress.said(LogLevel::Error)[..4],
        [
            format!("Error executing command: {script_path}"),
            failed,
            "rendering\n".to_string(),
            "no template\n".to_string(),
        ]
    );

    // nginx's logs cannot be made.
    let mut ingress = Ingress::new()?;
    let not_a_folder = ingress.directory.path().join("not-a-folder");
    std::fs::write(&not_a_folder, "")?;
    ingress.paths.log_directory = not_a_folder.join("log");
    let (_, from_database) = sidecar(&ingress, env_of(&[]));
    let made = from_database
        .ensure_primary_ssl_configured(HOST, true)
        .await;
    assert!(
        made.as_ref()
            .is_err_and(|error| error.starts_with("ENOTDIR")),
        "{made:?}"
    );
    assert_eq!(
        ingress.said(LogLevel::Error)[0],
        "[NginxConfigurator] Failed to ensure nginx log files exist before reload."
    );

    // nginx cannot be started.
    let mut ingress = Ingress::new()?;
    let no_nginx = ingress.directory.path().join("no-nginx");
    ingress.paths.nginx = no_nginx.clone();
    let (_, from_database) = sidecar(&ingress, env_of(&[]));
    let spawn = format!("spawn {} ENOENT", no_nginx.display());
    assert_eq!(
        from_database
            .ensure_primary_ssl_configured(HOST, true)
            .await,
        Err(spawn.clone())
    );
    assert_eq!(
        ingress.said(LogLevel::Error)[..2],
        [
            format!(
                "Error executing command: {} -t -c {}",
                no_nginx.display(),
                ingress.conf()
            ),
            spawn,
        ]
    );

    // A signal ends nginx.
    let ingress = Ingress::new()?;
    script(&ingress.paths.nginx, "#!/bin/sh\nkill -TERM $$\n")?;
    let (_, from_database) = sidecar(&ingress, env_of(&[]));
    assert_eq!(
        from_database
            .ensure_primary_ssl_configured(HOST, true)
            .await,
        Err(format!(
            "Command failed: {} -t -c {} (exit code unknown)",
            ingress.paths.nginx.display(),
            ingress.conf()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn is_not_ready_until_every_job_has_copied_once_and_names_what_it_waits_for() -> TestResult {
    let ingress = Ingress::new()?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    assert_eq!(
        from_database.problem().await.as_deref(),
        Some("Not ready: copying the primary host's certificate, the custom domains' Let's Encrypt certificates and the custom domains' uploaded certificates from the database to disk.")
    );
    // Not before any job has run: as while the sidecar waits for PostgreSQL.
    ingress.clock.advance(minutes(10));
    assert!(from_database.problem().await.is_some());
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(from_database.run_once(Job::LetsEncrypt).await, Ok(()));
    assert_eq!(
        from_database.problem().await.as_deref(),
        Some("Not ready: copying the custom domains' uploaded certificates from the database to disk.")
    );
    assert_eq!(from_database.run_once(Job::Uploaded).await, Ok(()));
    assert_eq!(from_database.problem().await, None);
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["Every TLS certificate has been copied from the database to disk."]
    );
    // nginx has stopped: not ready.
    std::fs::write(&ingress.paths.pid_file, "999999999\n")?;
    assert_eq!(
        from_database.problem().await.as_deref(),
        Some("Nginx master process (PID 999999999) is not running.")
    );
    Ok(())
}

#[tokio::test]
async fn stays_ready_when_postgresql_refuses_every_copy_after_the_first() -> TestResult {
    let ingress = Ingress::new()?;
    let failing = Arc::new(AtomicUsize::new(0));
    let mut rows = Rows::new();
    rows.acme_after = Box::new({
        let failing = Arc::clone(&failing);
        move |_, _| {
            if failing.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(Vec::new())
            } else {
                Err(read_error("password authentication failed"))
            }
        }
    });
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    for job in Job::ALL {
        assert_eq!(from_database.run_once(job).await, Ok(()));
    }
    assert!(from_database.run_once(Job::LetsEncrypt).await.is_err());
    assert_eq!(from_database.problem().await, None);
    Ok(())
}

#[tokio::test]
async fn stops_waiting_5_minutes_after_the_first_copy_began_so_the_ingress_always_comes_up(
) -> TestResult {
    let ingress = Ingress::new()?;
    let mut rows = Rows::new();
    rows.acme_after = Box::new(|_, _| Err(read_error("connection terminated")));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert_eq!(from_database.run_once(Job::Uploaded).await, Ok(()));
    assert!(from_database.run_once(Job::LetsEncrypt).await.is_err());
    ingress.clock.advance(FIRST_COPY_GRACE - seconds(1));
    assert!(from_database.problem().await.is_some());
    ingress.clock.advance(seconds(1));
    assert_eq!(from_database.problem().await, None);
    assert_eq!(
        ingress.said(LogLevel::Error),
        ["Ready without the custom domains' Let's Encrypt certificates: they could not be copied from the database in 5 minutes. Until they are, TLS fails for the domains whose certificates are not on disk. The jobs keep trying."]
    );
    Ok(())
}

#[tokio::test]
async fn leaves_a_copy_that_is_still_running_to_finish_when_another_copy_of_the_same_job_begins(
) -> TestResult {
    let ingress = Ingress::new()?;
    let (open, opened) = watch::channel(false);
    let mut rows = Rows::new();
    rows.before = Some(hook(move || {
        let mut opened = opened.clone();
        async move {
            let _ = opened.wait_for(|open| *open).await;
        }
    }));
    let (rows, from_database) = with_rows(&ingress, rows, Env::new());
    let (first, second) = tokio::time::timeout(BOUND, async {
        tokio::join!(from_database.run_once(Job::Uploaded), async {
            while rows.reads().is_empty() {
                tokio::task::yield_now().await;
            }
            let second = from_database.run_once(Job::Uploaded).await;
            let _ = open.send(true);
            second
        })
    })
    .await?;
    assert_eq!((first, second), (Ok(()), Ok(())));
    assert_eq!(rows.reads().len(), 3);
    assert!(from_database.has_copied(Job::Uploaded));
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_for_host_is_copied_from_its_files_and_nginx_reloaded_never_reading_postgresql(
) -> TestResult {
    let job = "CoreSSL:WritePrimaryHostCertificateToDisk";
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    let env = env_of(&[
        ("SSL_CERTIFICATE_FILE", &certificate.display().to_string()),
        ("SSL_CERTIFICATE_KEY_FILE", &key.display().to_string()),
        ("HOST", HOST),
        ("PROVISION_SSL", "true"),
    ]);
    let (rows, from_database) = sidecar(&ingress, env);
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert!(from_database.has_copied(Job::PrimaryHost));
    assert!(rows.reads().is_empty());
    assert_eq!(
        std::fs::read_to_string(ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]))?,
        made.good.certificate
    );
    assert_eq!(
        mode_of(&ingress.file(&["ServerCerts", "oneuptime.acme.com.key"]))?,
        0o600
    );
    assert_eq!(ingress.calls().len(), 3);
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            format!(
                "{job}: HOST (oneuptime.acme.com) is served with the certificate in {}, issued by Acme Corp for oneuptime.acme.com; it expires on {}.",
                certificate.display(),
                made.expires_on
            ),
            "[NginxConfigurator] Reloaded nginx after updating certificate for oneuptime.acme.com.".to_string(),
        ]
    );
    // A pair that cannot be served is not copied, and is said once.
    made.write("host.key", &made.other.key)?;
    for _minute in 0..3 {
        assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    }
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with(&format!(
        "{job}: Not serving your own certificate for HOST: The private key in"
    )));
    assert_eq!(ingress.calls().len(), 3);
    // Served again, then nginx fails: said.
    made.write("host.key", &made.good.key)?;
    made.write("host.crt", &made.good.certificate)?;
    ingress.break_nginx(true)?;
    std::fs::write(
        &ingress.paths.default_conf_path,
        "server { listen 7849; }\n",
    )?;
    assert_eq!(from_database.run_once(Job::PrimaryHost).await, Ok(()));
    assert!(ingress.said(LogLevel::Error).contains(&format!(
        "{job}: failed to reload nginx for your own certificate of oneuptime.acme.com."
    )));
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_that_cannot_be_copied_fails_the_copy() -> TestResult {
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    std::fs::create_dir_all(ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]))?;
    let env = env_of(&[
        ("SSL_CERTIFICATE_FILE", &certificate.display().to_string()),
        ("SSL_CERTIFICATE_KEY_FILE", &key.display().to_string()),
        ("HOST", HOST),
    ]);
    let (_, from_database) = sidecar(&ingress, env.clone());
    let copied = from_database.run_once(Job::PrimaryHost).await;
    assert!(
        copied
            .as_ref()
            .is_err_and(|error| error.starts_with("EISDIR")),
        "{copied:?}"
    );
    let ingress = Ingress::new()?;
    std::fs::write(&ingress.paths.certificates_directory, "not a folder")?;
    let (_, from_database) = sidecar(&ingress, env);
    let copied = from_database.run_once(Job::PrimaryHost).await;
    assert!(
        copied
            .as_ref()
            .is_err_and(|error| error.starts_with("ENOTDIR")),
        "{copied:?}"
    );
    Ok(())
}

#[test]
fn provision_ssl_is_true_exactly_as_written_and_anything_else_is_said_once_at_start() -> TestResult
{
    let ingress = Ingress::new()?;
    for (value, provisioned, said) in [
        (None, false, false),
        (Some("true"), true, false),
        (Some("false"), false, false),
        (Some(" "), false, false),
        (Some("TRUE"), false, true),
    ] {
        let env = value.map_or_else(Env::new, |value| env_of(&[("PROVISION_SSL", value)]));
        let (_, from_database) = sidecar(&ingress, env);
        assert_eq!(from_database.provision_ssl(), provisioned, "{value:?}");
        let before = ingress.said(LogLevel::Warn).len();
        from_database.say_refused_settings();
        assert_eq!(
            ingress.said(LogLevel::Warn).len() - before,
            usize::from(said)
        );
    }
    assert_eq!(
        ingress.said(LogLevel::Warn),
        ["Invalid environment variable PROVISION_SSL=\"TRUE\" (expected true or false, exactly as written). Falling back to default false. Set PROVISION_SSL=true or PROVISION_SSL=false."]
    );
    Ok(())
}

#[tokio::test]
async fn runs_a_job_as_it_starts_then_at_the_top_of_each_minute_it_falls_due() -> TestResult {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 0, 30)
        .single()
        .ok_or("no such time")?;
    let ingress = Ingress::with_clock(FakeClock::at(start, Some(3)))?;
    let (_, from_database) = sidecar(&ingress, Env::new());
    assert!(
        until_stopped(&ingress.clock, from_database.keep_copying(Job::PrimaryHost))
            .await?
            .is_none()
    );
    assert_eq!(
        ingress.clock.sleeps(),
        [seconds(30), minutes(1), minutes(1)]
    );
    let name = Job::PrimaryHost.name();
    assert_eq!(
        ingress
            .said(LogLevel::Debug)
            .iter()
            .filter(|line| line.starts_with("Job "))
            .cloned()
            .collect::<Vec<_>>(),
        [
            format!("Job {name} - Start on Startup"),
            format!("Job {name} End"),
            format!("Job {name} Start"),
            format!("Job {name} End"),
            format!("Job {name} Start"),
            format!("Job {name} End"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_tick_while_the_jobs_run_still_runs_is_skipped_and_said() -> TestResult {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 0, 30)
        .single()
        .ok_or("no such time")?;
    let ingress = Ingress::with_clock(FakeClock::at(start, Some(1)))?;
    let mut rows = issued(HOST);
    let slow = Arc::clone(&ingress.clock);
    rows.before = Some(hook(move || {
        slow.advance(seconds(150));
        async {}
    }));
    let (_, from_database) = with_rows(&ingress, rows, primary_env(HOST));
    until_stopped(&ingress.clock, from_database.keep_copying(Job::PrimaryHost)).await?;
    let name = Job::PrimaryHost.name();
    assert_eq!(
        ingress.said(LogLevel::Warn),
        [
            format!("Job {name} is still running from a previous tick. Skipping overlapping run."),
            format!("Job {name} is still running from a previous tick. Skipping overlapping run."),
            format!("Job {name} is still running from a previous tick. Skipping overlapping run."),
        ]
    );
    assert_eq!(ingress.clock.sleeps(), [minutes(1)]);
    Ok(())
}

#[tokio::test]
async fn tries_a_failed_first_copy_again_15_seconds_later_instead_of_at_the_jobs_next_tick(
) -> TestResult {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 0, 30)
        .single()
        .ok_or("no such time")?;
    let ingress = Ingress::with_clock(FakeClock::at(start, Some(3)))?;
    let reads = Arc::new(AtomicUsize::new(0));
    let mut rows = Rows::new();
    rows.acme_after = Box::new({
        let reads = Arc::clone(&reads);
        move |_, _| {
            if reads.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(read_error("connection terminated"))
            } else {
                Ok(Vec::new())
            }
        }
    });
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    until_stopped(&ingress.clock, from_database.keep_copying(Job::LetsEncrypt)).await?;
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    assert!(from_database.has_copied(Job::LetsEncrypt));
    // Retried at 10:00:45 and 10:01:00, then due at 10:15.
    assert_eq!(
        ingress.clock.sleeps(),
        [seconds(15), seconds(15), minutes(14)]
    );
    let name = Job::LetsEncrypt.name();
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors[0], format!("Job {name} failed"));
    assert!(errors[1].contains("connection terminated"));
    assert_eq!(
        errors[2],
        "Could not copy the custom domains' Let's Encrypt certificates from the database to disk. Trying again in 15 seconds."
    );
    assert_eq!(errors.len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_tick_while_a_retry_runs_finds_the_job_running_as_certificate_sync_does() -> TestResult {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 14, 30)
        .single()
        .ok_or("no such time")?;
    let ingress = Ingress::with_clock(FakeClock::at(start, Some(2)))?;
    let reads = Arc::new(AtomicUsize::new(0));
    let mut rows = Rows::new();
    rows.acme_after = Box::new({
        let reads = Arc::clone(&reads);
        move |_, _| {
            if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(read_error("connection terminated"))
            } else {
                Ok(Vec::new())
            }
        }
    });
    let slow = Arc::clone(&ingress.clock);
    let calls = Arc::new(AtomicUsize::new(0));
    rows.before = Some(hook(move || {
        // The retry's reads take a minute: past 10:15, when the job falls
        // due. Each run reads the three kinds' domains, then a batch.
        if calls.fetch_add(1, Ordering::SeqCst) == 4 {
            slow.advance(minutes(1));
        }
        async {}
    }));
    let (_, from_database) = with_rows(&ingress, rows, Env::new());
    until_stopped(&ingress.clock, from_database.keep_copying(Job::LetsEncrypt)).await?;
    let name = Job::LetsEncrypt.name();
    let debug: Vec<String> = ingress
        .said(LogLevel::Debug)
        .into_iter()
        .filter(|line| line.starts_with("Job "))
        .collect();
    assert_eq!(
        debug,
        [
            format!("Job {name} - Start on Startup"),
            format!("Job {name} Start"),
            format!("Job {name} End"),
        ]
    );
    assert!(ingress.said(LogLevel::Warn).is_empty());
    assert_eq!(ingress.clock.sleeps()[0], seconds(15));
    Ok(())
}

#[tokio::test]
async fn runs_the_three_jobs_for_as_long_as_it_runs() -> TestResult {
    let ingress = Ingress::with_clock(FakeClock::stopping_after(3))?;
    let (rows, from_database) = sidecar(&ingress, Env::new());
    assert!(
        until_stopped(&ingress.clock, from_database.keep_copying_all())
            .await?
            .is_none()
    );
    for job in Job::ALL {
        assert!(from_database.has_copied(job));
    }
    assert!(rows.reads().contains(&"acme after none".to_string()));
    Ok(())
}

/// An installation's custom domains and Let's Encrypt certificates, in
/// PostgreSQL.
struct Installation {
    pool: sqlx::PgPool,
    secret: String,
}

impl Installation {
    async fn new(pool: sqlx::PgPool) -> Result<Self, Failure> {
        // The domains alone: not the rows their tables point at.
        sqlx::query(
            r#"DO $$ DECLARE r record; BEGIN
                 FOR r IN SELECT conrelid::regclass AS t, conname FROM pg_constraint
                   WHERE contype = 'f' AND conrelid IN ('"StatusPageDomain"'::regclass,
                     '"DashboardDomain"'::regclass, '"FormDomain"'::regclass)
                 LOOP EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', r.t, r.conname); END LOOP;
               END $$"#,
        )
        .execute(&pool)
        .await?;
        Ok(Self {
            pool,
            secret: format!("{}-{}", "encryption", Uuid::new_v4().simple()),
        })
    }

    fn rows(&self) -> PgCertificateRows {
        PgCertificateRows::new(
            self.pool.clone(),
            EncryptionSecrets::new(self.secret.clone(), None),
        )
    }

    async fn uploaded(&self, kind: CustomDomainKind, domain: &str) -> Result<(), Failure> {
        let owner = match kind {
            CustomDomainKind::StatusPage => "statusPageId",
            CustomDomainKind::Dashboard => "dashboardId",
            CustomDomainKind::Form => "formId",
        };
        let sql = format!(
            "INSERT INTO \"{}\" (\"version\", \"projectId\", \"domainId\", \"{owner}\", \"subdomain\", \
             \"fullDomain\", \"cnameVerificationToken\", \"isCnameVerified\", \"isCustomCertificate\", \
             \"customCertificate\", \"customCertificateKey\", \"createdAt\") \
             VALUES (1, $1, $2, $3, 'status', $4, 'token', true, true, $5, $6, clock_timestamp())",
            kind.table()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(domain)
            .bind(certificate_of(domain, 1))
            .bind(ou_crypto::encrypt(&key_of(domain, 1), &self.secret))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn lets_encrypt(&self, index: usize, domain: &str) -> Result<(), Failure> {
        sqlx::query(
            "INSERT INTO \"AcmeCertificate\" (\"_id\", \"version\", \"domain\", \"certificate\", \
             \"certificateKey\", \"issuedAt\", \"expiresAt\") VALUES ($1, 1, $2, $3, $4, now(), now())",
        )
        .bind(id_of(index))
        .bind(domain)
        .bind(certificate_of(domain, 2))
        .bind(ou_crypto::encrypt(&key_of(domain, 2), &self.secret))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_key_that_cannot_be_decrypted_keeps_no_other_certificate_off_disk() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool.clone()).await?;
    for domain in ["broken.acme.com", "status.acme.com"] {
        installation
            .uploaded(CustomDomainKind::StatusPage, domain)
            .await?;
    }
    installation.lets_encrypt(0, "broken-le.acme.com").await?;
    installation.lets_encrypt(1, "le.acme.com").await?;
    for (table, domain, key) in [
        ("StatusPageDomain", "fullDomain", "customCertificateKey"),
        ("AcmeCertificate", "domain", "certificateKey"),
    ] {
        let sql =
            format!("UPDATE \"{table}\" SET \"{key}\" = $1 WHERE \"{domain}\" LIKE 'broken%'");
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(format!("{}\u{1}", ou_crypto::ENCRYPTED_VALUE_PREFIX))
            .execute(&pool)
            .await?;
    }
    let ingress = Ingress::new()?;
    let from_database =
        ingress.copies_from_database(Arc::new(installation.rows()), primary_env(HOST));
    for job in [Job::Uploaded, Job::LetsEncrypt] {
        assert_eq!(from_database.run_once(job).await, Ok(()), "{job:?}");
        assert!(from_database.has_copied(job), "{job:?}");
    }
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "le.acme.com.crt",
            "le.acme.com.key",
            "status.acme.com.crt",
            "status.acme.com.key"
        ]
    );
    let unreadable = |certificate: &str| {
        format!("Not writing the {certificate}: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with.")
    };
    assert_eq!(
        ingress.said(LogLevel::Error),
        [
            unreadable("uploaded certificate of broken.acme.com"),
            unreadable("Let's Encrypt certificate of broken-le.acme.com"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn copies_the_certificates_postgresql_holds_where_nginx_serves_them() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation
        .uploaded(CustomDomainKind::StatusPage, "status.acme.com")
        .await?;
    installation
        .uploaded(CustomDomainKind::Dashboard, "dash.acme.com")
        .await?;
    installation.lets_encrypt(0, HOST).await?;
    installation.lets_encrypt(1, "le.acme.com").await?;
    installation.lets_encrypt(2, "status.acme.com").await?;
    let ingress = Ingress::new()?;
    let from_database =
        ingress.copies_from_database(Arc::new(installation.rows()), primary_env(HOST));
    for job in Job::ALL {
        assert_eq!(from_database.run_once(job).await, Ok(()), "{job:?}");
    }
    assert_eq!(from_database.problem().await, None);
    let read = |parts: &[&str]| std::fs::read_to_string(ingress.file(parts));
    assert_eq!(
        read(&["StatusPageCerts", "status.acme.com.crt"])?,
        certificate_of("status.acme.com", 1)
    );
    assert_eq!(
        read(&["StatusPageCerts", "status.acme.com.key"])?,
        key_of("status.acme.com", 1)
    );
    assert_eq!(
        read(&["StatusPageCerts", "dash.acme.com.key"])?,
        key_of("dash.acme.com", 1)
    );
    assert_eq!(
        read(&["StatusPageCerts", "le.acme.com.key"])?,
        key_of("le.acme.com", 2)
    );
    assert_eq!(
        read(&["ServerCerts", "oneuptime.acme.com.crt"])?,
        certificate_of(HOST, 2)
    );
    assert_eq!(
        read(&["ServerCerts", "oneuptime.acme.com.key"])?,
        key_of(HOST, 2)
    );
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "dash.acme.com.crt",
            "dash.acme.com.key",
            "le.acme.com.crt",
            "le.acme.com.key",
            "oneuptime.acme.com.crt",
            "oneuptime.acme.com.key",
            "status.acme.com.crt",
            "status.acme.com.key"
        ]
    );
    Ok(())
}
