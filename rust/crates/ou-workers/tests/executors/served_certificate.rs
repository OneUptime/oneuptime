//! `InstanceHealth:EvaluateServedCertificate` (#14399), run as the worker
//! runs it: the certificate people get at https://HOST - a server this test
//! starts, with certificates made as it runs - is told to every master admin
//! once, through a stand-in mail server, when browsers refuse it; nothing
//! more while it stays so; a `Resolved` entry once it is valid. A HOST that
//! cannot be opened holds what was told, plain HTTP tells nothing, and the
//! ingress's temporary certificate waits for HOST's first order to fail. What
//! becomes worse after that email, the outage notifications tell (#20917).

use crate::fixtures::{deps, mail_to, run_job, server_email, Mailbox, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::health_history::{record_check, HealthCheck};
use ou_admin::tls_certificates::{
    served_certificate_findings, ServedCertificateFact, ServedCertificateState,
    TLS_CERTIFICATES_CHECK,
};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_notifications::email::EmailMessage;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::finding_alerts::{tell_master_admins_as, ServerSenders};
use ou_workers::executors::instance_capacity::read_latest_health_log;
use ou_workers::executors::instance_health_notification::{
    evaluate_instance_health_notification, InstanceHealthNotification,
};
use ou_workers::executors::served_certificate::{
    to_served_certificate_check_result, SERVED_CERTIFICATE_EVENT_TYPE,
    SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT, SERVED_CERTIFICATE_HEALTH_ROUTE,
    SERVED_CERTIFICATE_TEMPLATE,
};
use ou_workers::executors::server_alert_destinations::ServerAlertDestinationSender;
use ou_workers::executors::server_alert_subjects::SubjectSignals;
use ou_workers::user_notifications::ChannelDispatcher;
use ou_workers::ExecutorDeps;
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair,
};
use serde_json::Value;
use sqlx::PgPool;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

const JOB: &str = "InstanceHealth:EvaluateServedCertificate";

/// The emails handed to the mail server since it was last asked.
fn take(mailbox: &Mailbox) -> Vec<EmailMessage> {
    std::mem::take(&mut *mailbox.sent.lock())
}

async fn master_admin(pool: &PgPool, email: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isMasterAdmin")
           VALUES (1, $1, $2, TRUE) RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("admin-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// The server's deps: HOST and its settings as `pairs` say, email through
/// `mailbox`.
fn server(pool: &PgPool, mailbox: &Arc<Mailbox>, pairs: &[(&str, String)]) -> ExecutorDeps {
    let (base, _cache) = deps(pool, Vec::new());
    server_with(base, pool, mailbox, pairs)
}

fn server_with(
    base: ExecutorDeps,
    pool: &PgPool,
    mailbox: &Arc<Mailbox>,
    pairs: &[(&str, String)],
) -> ExecutorDeps {
    let mut env: Vec<(String, String)> = vec![(
        "ENCRYPTION_SECRET".to_string(),
        "an encryption secret".to_string(),
    )];
    env.extend(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone())),
    );
    base.with_env(EnvSource::from_pairs(env))
        .with_mail_service(mail_to(pool, mailbox))
}

fn https_at(port: u16, extra: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    let mut pairs = vec![
        ("HOST", format!("localhost:{port}")),
        ("HTTP_PROTOCOL", "https".to_string()),
    ];
    pairs.extend(extra.iter().cloned());
    pairs
}

/// The certificate and key a server presents.
struct Served {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

/// `params`, valid from `from` days ago until `days` days from now.
fn valid_for(mut params: CertificateParams, from: u64, days: u64) -> CertificateParams {
    // Now, as rcgen writes dates: the time since 2026-01-01T00:00:00Z after it.
    let since_2026 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(Duration::from_secs(1_767_225_600));
    let now = date_time_ymd(2026, 1, 1) + since_2026;
    params.not_before = now - Duration::from_secs(from * 86_400);
    params.not_after = now + Duration::from_secs(days * 86_400);
    params
}

fn self_signed(name: &str) -> Result<Served, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let certificate =
        valid_for(CertificateParams::new(vec![name.to_string()])?, 1, 90).self_signed(&key)?;
    Ok(Served {
        der: certificate.der().clone(),
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

/// The ingress's temporary certificate: O=OneUptime, OU=Ingress, signing itself.
fn placeholder(name: &str) -> Result<Served, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let mut params = valid_for(CertificateParams::new(vec![name.to_string()])?, 1, 3);
    params
        .distinguished_name
        .push(DnType::OrganizationName, "OneUptime");
    params
        .distinguished_name
        .push(DnType::OrganizationalUnitName, "Ingress");
    params.distinguished_name.push(DnType::CommonName, name);
    let certificate = params.self_signed(&key)?;
    Ok(Served {
        der: certificate.der().clone(),
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

fn authority() -> Result<CertifiedIssuer<'static, KeyPair>, Box<dyn std::error::Error>> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params
        .distinguished_name
        .push(DnType::OrganizationName, "Served Test Root");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(CertifiedIssuer::self_signed(params, KeyPair::generate()?)?)
}

/// A certificate for `name` that `issuer` signed, issued `from` days ago and
/// expiring in `days`.
fn signed(
    name: &str,
    from: u64,
    days: u64,
    issuer: &CertifiedIssuer<'static, KeyPair>,
) -> Result<Served, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let certificate = valid_for(CertificateParams::new(vec![name.to_string()])?, from, days)
        .signed_by(&key, issuer)?;
    Ok(Served {
        der: certificate.der().clone(),
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

/// A server on 127.0.0.1 presenting `served`; its port.
async fn serve(served: Served) -> Result<u16, Box<dyn std::error::Error>> {
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![served.der], served.key)?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            drop(tokio::spawn(async move {
                let _ = acceptor.accept(socket).await;
            }));
        }
    }));
    Ok(port)
}

/// A file holding `pem`, gone when the test drops it.
struct PemFile(std::path::PathBuf);

impl PemFile {
    fn new(pem: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!("ou-workers-served-{}.pem", Uuid::new_v4()));
        std::fs::write(&path, pem)?;
        Ok(Self(path))
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for PemFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The stream's entries, oldest first: `(status, message, metadata)`.
async fn health_log(pool: &PgPool) -> Result<Vec<(String, String, Value)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "message", COALESCE("metadata", '{}'::jsonb)
           FROM "InstanceHealthLog"
           WHERE "eventType" = 'ServedCertificateNotification'
           ORDER BY "createdAt" ASC, "updatedAt" ASC"#,
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn a_refused_certificate_is_told_to_the_master_admins_once_and_resolved_once_valid(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    server_email(&pool).await?;
    master_admin(&pool, "admin@example.com").await?;
    let mailbox = Arc::new(Mailbox::default());

    // HOST serves a certificate that signs itself: browsers refuse it.
    let refused = serve(self_signed("localhost")?).await?;
    let deps = server(&pool, &mailbox, &https_at(refused, &[]));
    run_job(&deps, JOB, JobDeadline::none()).await?;

    let sent = take(&mailbox);
    assert_eq!(sent.len(), 1, "one email: {sent:?}");
    let email = sent.first().ok_or("an email")?;
    assert_eq!(email.to, "admin@example.com");
    assert_eq!(
        email.subject,
        format!(
            "People who open https://localhost:{refused} get a certificate browsers do not trust"
        )
    );
    for words in [
        "Certificate refused",
        "DEPTH_ZERO_SELF_SIGNED_CERT",
        "View OneUptime Health",
        "Serve a certificate from an authority browsers trust",
    ] {
        assert!(email.html.contains(words), "{words} in {}", email.html);
    }
    assert!(email
        .html
        .contains(&format!("https://localhost:{refused}/admin/health")));
    let log = health_log(&pool).await?;
    assert_eq!(log.len(), 1, "{log:?}");
    let (status, message, metadata) = log.first().ok_or("an entry")?;
    assert_eq!(status, "NotificationActive");
    assert_eq!(
        message,
        &format!("The certificate people get at https://localhost:{refused} needs attention: a certificate browsers do not trust. Notification email delivery: 1 succeeded, 0 failed.")
    );
    assert_eq!(metadata["state"], "untrusted");
    assert_eq!(metadata["address"], format!("localhost:{refused}"));
    assert_eq!(metadata["notificationDelivery"]["succeeded"], 1);

    // The next run finds it told, and says nothing more.
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(take(&mailbox).is_empty());
    assert_eq!(health_log(&pool).await?.len(), 1);

    // HOST cannot be opened from inside the network: what was told holds.
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    run_job(
        &server(&pool, &mailbox, &https_at(closed_port, &[])),
        JOB,
        JobDeadline::none(),
    )
    .await?;
    assert!(take(&mailbox).is_empty());
    assert_eq!(health_log(&pool).await?.len(), 1);

    // A valid certificate, from an authority of your own the server trusts
    // (NODE_EXTRA_CA_CERTS): resolved, and nobody emailed.
    let root = authority()?;
    let trusted = PemFile::new(&root.pem())?;
    let valid = serve(signed("localhost", 1, 90, &root)?).await?;
    run_job(
        &server(
            &pool,
            &mailbox,
            &https_at(valid, &[("NODE_EXTRA_CA_CERTS", trusted.path())]),
        ),
        JOB,
        JobDeadline::none(),
    )
    .await?;
    assert!(take(&mailbox).is_empty());
    let log = health_log(&pool).await?;
    assert_eq!(log.len(), 2, "{log:?}");
    let (status, message, metadata) = log.last().ok_or("an entry")?;
    assert_eq!(status, "Resolved");
    assert_eq!(
        message,
        &format!("The certificate people get at https://localhost:{valid} is valid again.")
    );
    assert_eq!(metadata["resolutionReason"], "ConditionCleared");
    assert_eq!(metadata["state"], "ok");
    Ok(())
}

#[tokio::test]
async fn one_expiring_soon_is_a_warning_and_plain_http_tells_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    server_email(&pool).await?;
    master_admin(&pool, "admin@example.com").await?;
    let mailbox = Arc::new(Mailbox::default());

    // Over plain HTTP there is nothing to check, and nothing is told.
    let root = authority()?;
    let trusted = PemFile::new(&root.pem())?;
    // A 90-day certificate: one that lives less expires soon later (#12984).
    let soon = serve(signed("localhost", 80, 10, &root)?).await?;
    let plain = vec![
        ("HOST", format!("localhost:{soon}")),
        ("HTTP_PROTOCOL", "http".to_string()),
    ];
    run_job(&server(&pool, &mailbox, &plain), JOB, JobDeadline::none()).await?;
    assert!(take(&mailbox).is_empty());
    assert!(health_log(&pool).await?.is_empty());

    // Trusted, and expiring in ten days: told, as a warning.
    let https = https_at(soon, &[("NODE_EXTRA_CA_CERTS", trusted.path())]);
    run_job(&server(&pool, &mailbox, &https), JOB, JobDeadline::none()).await?;
    let sent = take(&mailbox);
    let email = sent.first().ok_or("an email")?;
    assert_eq!(
        email.subject,
        format!("People who open https://localhost:{soon} get a certificate that expires within two weeks")
    );
    assert!(
        email.html.contains("Certificate expiring"),
        "{}",
        email.html
    );
    assert!(email.html.contains("Served Test Root"), "{}", email.html);

    // Switched to plain HTTP, what was told is resolved as switched off.
    run_job(&server(&pool, &mailbox, &plain), JOB, JobDeadline::none()).await?;
    assert!(take(&mailbox).is_empty());
    let log = health_log(&pool).await?;
    let (status, message, metadata) = log.last().ok_or("an entry")?;
    assert_eq!(status, "Resolved");
    assert_eq!(
        message,
        "This instance-health notification state was resolved because the notification was disabled."
    );
    assert_eq!(metadata["resolutionReason"], "NotificationsDisabled");
    Ok(())
}

#[tokio::test]
async fn the_ingress_temporary_certificate_waits_for_hosts_first_order_to_fail() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    server_email(&pool).await?;
    master_admin(&pool, "admin@example.com").await?;
    let mailbox = Arc::new(Mailbox::default());
    let port = serve(placeholder("localhost")?).await?;
    let (base, cache) = deps(&pool, Vec::new());
    let provisioning = https_at(port, &[("PROVISION_SSL", "true".to_string())]);
    let deps = server_with(base, &pool, &mailbox, &provisioning);

    // OneUptime is still ordering HOST's first certificate: nothing yet.
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(take(&mailbox).is_empty());
    assert!(health_log(&pool).await?.is_empty());

    // Its order failed (as Node's CertificateOrderFailures keeps it): told,
    // with Let's Encrypt's reason. The served certificate is kept ten
    // minutes, so the next run reads it as it was.
    let reason = "Let's Encrypt refused the order: CAA record for localhost prevents issuance.";
    cache
        .set(
            "CustomDomainCertificateOrderFailure-localhost",
            serde_json::json!({
                "error": reason,
                "cause": "caa",
                "failedAt": "2026-12-04T09:00:00.000Z",
                "failures": 1,
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;
    run_job(&deps, JOB, JobDeadline::none()).await?;
    let sent = take(&mailbox);
    let email = sent.first().ok_or("an email")?;
    assert_eq!(
        email.subject,
        format!("People who open https://localhost:{port} get a temporary certificate: Let's Encrypt has not issued one yet")
    );
    assert!(email.html.contains("Last order:"), "{}", email.html);
    assert!(
        email
            .html
            .contains("CAA record for localhost prevents issuance"),
        "{}",
        email.html
    );
    let log = health_log(&pool).await?;
    assert_eq!(
        log.first().map(|(status, _, _)| status.as_str()),
        Some("NotificationActive")
    );
    Ok(())
}

/// A server that only each master admin's own email tells of anything: no device takes a push, and
/// no number, Admin Notification Email or alert destination is set.
struct NewServer {
    pool: PgPool,
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
}

impl NewServer {
    async fn of(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        server_email(&pool).await?;
        master_admin(&pool, "admin@example.com").await?;
        let mailbox = Arc::new(Mailbox::default());
        let settings = [
            ("HOST", "oneuptime.example.com".to_string()),
            ("HTTP_PROTOCOL", "https".to_string()),
        ];
        Ok(Self {
            deps: server(&pool, &mailbox, &settings),
            pool,
            mailbox,
        })
    }

    /// One look at `now` of each job that looks at the certificate people get: the one that emails
    /// of it, OneUptime Health's record, and the outage notifications. What is emailed: each
    /// subject and text.
    async fn look(
        &self,
        served: &ServedCertificateFact,
        now: DateTime<Utc>,
    ) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        let latest = read_latest_health_log(&self.pool, SERVED_CERTIFICATE_EVENT_TYPE).await?;
        evaluate_instance_health_notification(
            &self.deps,
            &ChannelDispatcher::from_executor_deps(&self.deps),
            &InstanceHealthNotification {
                event_type: SERVED_CERTIFICATE_EVENT_TYPE,
                template: SERVED_CERTIFICATE_TEMPLATE,
                health_route: SERVED_CERTIFICATE_HEALTH_ROUTE,
                health_page_button_text: SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT,
                is_enabled: true,
                check: to_served_certificate_check_result(Some(served), false, None),
            },
            latest.as_ref(),
            now,
        )
        .await?;
        let check = HealthCheck {
            checked_at: now,
            findings: served_certificate_findings(Some(served), &[], InstallKind::DockerCompose),
            checked: vec![TLS_CERTIFICATES_CHECK.to_string()],
            unchecked: Vec::new(),
        };
        record_check(&self.pool, &check).await?;
        tell_master_admins_as(
            &self.deps,
            &ServerSenders::new(&self.deps),
            &ServerAlertDestinationSender::new(&self.deps),
            Some(&SubjectSignals::of_sending),
            now,
        )
        .await?;
        let sent = take(&self.mailbox).into_iter();
        Ok(sent.map(|email| (email.subject, email.html)).collect())
    }
}

/// The certificate of oneuptime.example.com, which runs out at `expires_at`.
fn certificate(state: ServedCertificateState, expires_at: DateTime<Utc>) -> ServedCertificateFact {
    ServedCertificateFact {
        state,
        address: "oneuptime.example.com".to_string(),
        issuer: Some("Acme CA".to_string()),
        expires_at: Some(expires_at),
        days_until_expiry: Some(10),
        reason: None,
        checked_at: expires_at,
        is_own_certificate: None,
    }
}

/// The subjects of `emails`.
fn subjects(emails: &[(String, String)]) -> Vec<&str> {
    emails.iter().map(|(subject, _)| subject.as_str()).collect()
}

const TO_FIX: &str = "To fix on oneuptime.example.com: TLS certificate";
const STILL_TO_FIX: &str = "Still to fix on oneuptime.example.com: TLS certificate";
const NO_LONGER_TO_FIX: &str = "No longer to fix on oneuptime.example.com: TLS certificate";

/// Two weeks before it runs out, an email says so. Whatever browsers then refuse is told at the
/// next look, each once, and counted from when they began to refuse it.
#[tokio::test]
async fn a_certificate_refused_after_the_email_that_it_expires_soon_is_told_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = NewServer::of(pool).await?;
    let (days, minutes) = (ChronoDuration::days, ChronoDuration::minutes);
    let mut start = Utc::now();
    for (state, says) in [
        (ServedCertificateState::Expired, "expired on"),
        (
            ServedCertificateState::WrongName,
            "a certificate for another name",
        ),
        (
            ServedCertificateState::Untrusted,
            "a certificate browsers do not trust",
        ),
    ] {
        let expires_at = start + days(14);
        let soon = certificate(ServedCertificateState::ExpiringSoon, expires_at);
        let warned = server.look(&soon, start).await?;
        assert_eq!(
            subjects(&warned),
            ["People who open https://oneuptime.example.com get a certificate that expires within two weeks"]
        );
        for look in [start + minutes(5), start + days(1), start + days(13)] {
            assert!(server.look(&soon, look).await?.is_empty(), "{state:?}");
        }

        // Browsers refuse it from here on: told at once, and once.
        let refused = certificate(state, expires_at);
        let told = server.look(&refused, expires_at).await?;
        assert_eq!(subjects(&told), [TO_FIX], "{state:?}");
        assert!(told[0].1.contains(says), "{state:?}: {}", told[0].1);
        let next = expires_at + minutes(5);
        assert!(server.look(&refused, next).await?.is_empty(), "{state:?}");

        // A day later the reminder counts from there, not from the warning.
        let reminded = server.look(&refused, expires_at + days(1)).await?;
        assert_eq!(subjects(&reminded), [STILL_TO_FIX], "{state:?}");
        assert!(
            reminded[0].1.contains("for 24 hours: "),
            "{}",
            reminded[0].1
        );

        // And so does the all-clear, once two checks found nothing.
        let fine = certificate(ServedCertificateState::Ok, expires_at + days(90));
        let renewed_at = expires_at + days(1) + minutes(60);
        assert!(
            server.look(&fine, renewed_at).await?.is_empty(),
            "{state:?}"
        );
        let over = server.look(&fine, renewed_at + minutes(5)).await?;
        assert_eq!(subjects(&over), [NO_LONGER_TO_FIX], "{state:?}");
        assert!(over[0].1.contains("It lasted 25 hours."), "{}", over[0].1);
        start = renewed_at + days(75);
    }
    Ok(())
}

/// What its email said, that browsers refuse it, is not emailed again but as a daily reminder.
#[tokio::test]
async fn a_certificate_that_its_email_said_is_refused_is_not_told_twice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = NewServer::of(pool).await?;
    let start = Utc::now();
    let refused = certificate(ServedCertificateState::Untrusted, start);
    let told = server.look(&refused, start).await?;
    assert_eq!(
        subjects(&told),
        ["People who open https://oneuptime.example.com get a certificate browsers do not trust"]
    );
    for minute in [5, 10, 60, 23 * 60] {
        let look = start + ChronoDuration::minutes(minute);
        assert!(server.look(&refused, look).await?.is_empty(), "{minute}");
    }
    let day_on = start + ChronoDuration::minutes(5) + ChronoDuration::days(1);
    let reminded = server.look(&refused, day_on).await?;
    assert_eq!(subjects(&reminded), [STILL_TO_FIX]);
    Ok(())
}
