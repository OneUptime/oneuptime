//! `InstanceHealth:EvaluateServedCertificate` (#14399), run as the worker
//! runs it: the certificate people get at https://HOST - a server this test
//! starts, with certificates made as it runs - is told to every master admin
//! once, through a stand-in mail server, when browsers refuse it; nothing
//! more while it stays so; a `Resolved` entry once it is valid. A HOST that
//! cannot be opened holds what was told, plain HTTP tells nothing, and the
//! ingress's temporary certificate waits for HOST's first order to fail.

use crate::fixtures::{deps, run_job, TestResult};
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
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

/// A mail server that keeps what it is handed.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

impl Mailbox {
    fn take(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[derive(Debug)]
struct Transports(Arc<Mailbox>);

#[async_trait]
impl MailTransport for Transports {
    fn provider_name(&self) -> &'static str {
        "ServedCertificateTestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Transports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Transports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Transports(Arc::clone(&self.0)))
    }
}

/// The server's settings row, its email set up.
async fn global_config(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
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
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(Transports(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://localhost/admin".to_owned(),
    ));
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
        .with_mail_service(mail)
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
    global_config(&pool).await?;
    master_admin(&pool, "admin@example.com").await?;
    let mailbox = Arc::new(Mailbox::default());

    // HOST serves a certificate that signs itself: browsers refuse it.
    let refused = serve(self_signed("localhost")?).await?;
    let deps = server(&pool, &mailbox, &https_at(refused, &[]));
    run_job(&deps, JOB, JobDeadline::none()).await?;

    let sent = mailbox.take();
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
    assert!(mailbox.take().is_empty());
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
    assert!(mailbox.take().is_empty());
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
    assert!(mailbox.take().is_empty());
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
    global_config(&pool).await?;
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
    assert!(mailbox.take().is_empty());
    assert!(health_log(&pool).await?.is_empty());

    // Trusted, and expiring in ten days: told, as a warning.
    let https = https_at(soon, &[("NODE_EXTRA_CA_CERTS", trusted.path())]);
    run_job(&server(&pool, &mailbox, &https), JOB, JobDeadline::none()).await?;
    let sent = mailbox.take();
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
    assert!(mailbox.take().is_empty());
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
    global_config(&pool).await?;
    master_admin(&pool, "admin@example.com").await?;
    let mailbox = Arc::new(Mailbox::default());
    let port = serve(placeholder("localhost")?).await?;
    let (base, cache) = deps(&pool, Vec::new());
    let provisioning = https_at(port, &[("PROVISION_SSL", "true".to_string())]);
    let deps = server_with(base, &pool, &mailbox, &provisioning);

    // OneUptime is still ordering HOST's first certificate: nothing yet.
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(mailbox.take().is_empty());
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
    let sent = mailbox.take();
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
