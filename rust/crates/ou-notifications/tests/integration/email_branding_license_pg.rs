//! The name and logo an installation shows in its emails: its own only while its license
//! allows it, asked for every email, and only values that could be saved today (#16862).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::{DbError, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports, OutgoingEmail,
};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::email_templates::{EmailBranding, EmailEnvelope, EmailRenderSettings};
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::server_test_sends::send_server_test_email;
use ou_notifications::set_own_branding_gate;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_support::{TestResult, TINY_PNG_B64};

/// Keeps every email, and refuses the images of one when told to.
#[derive(Debug, Default)]
pub(crate) struct Outbox {
    sent: Mutex<Vec<EmailMessage>>,
    refuses_images: AtomicBool,
}

impl Outbox {
    pub(crate) fn last(&self) -> Result<EmailMessage, &'static str> {
        self.sent.lock().last().cloned().ok_or("no email was sent")
    }
}

#[derive(Debug)]
struct OutboxTransport(Arc<Outbox>);

#[async_trait]
impl MailTransport for OutboxTransport {
    fn provider_name(&self) -> &'static str {
        "Outbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.0.refuses_images.load(Ordering::SeqCst) && !message.inline_images.is_empty() {
            return Err(EmailError::Provider {
                provider: "Outbox".to_owned(),
                status_code: Some(400),
                message: "This mail service takes no images.".to_owned(),
                is_retryable: false,
                retry_after_secs: None,
                refused_inline_images: true,
            });
        }
        self.0.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for OutboxTransport {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Self(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Self(Arc::clone(&self.0)))
    }
}

pub(crate) fn mail_service(
    store: Arc<dyn EmailStore>,
    outbox: &Arc<Outbox>,
    render_settings: EmailRenderSettings,
) -> MailService {
    MailService::new(
        store,
        Arc::new(OutboxTransport(Arc::clone(outbox))),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some(EmailServerType::Sendgrid.as_str().to_owned()),
                sendgrid_api_key: Some("made-up-for-a-test".to_owned()),
                sendgrid_from_email: Some("noreply@oneuptime.test".to_owned()),
                sendgrid_from_name: Some("OneUptime".to_owned()),
                ..ServerEmailSettings::default()
            }),
            ..ServerEmailEnvironmentReading::default()
        },
        render_settings,
        "https://oneuptime.test/admin".to_owned(),
    )
}

/// The email a new user is welcomed with, as it went out.
pub(crate) async fn send(
    service: &MailService,
    outbox: &Outbox,
) -> Result<EmailMessage, EmailSendError> {
    let vars = json!({ "name": "Ops" });
    service
        .send(
            &OutgoingEmail {
                to_email: "person@example.test".to_owned(),
                envelope: EmailEnvelope {
                    subject: "Welcome to OneUptime".to_owned(),
                    template_type: Some("SignupWelcomeEmail.hbs".to_owned()),
                    vars: vars.as_object().cloned().unwrap_or_default(),
                    ..EmailEnvelope::default()
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            },
            &EmailSendOptions::default(),
        )
        .await?;
    outbox
        .last()
        .map_err(|error| EmailSendError::BadData(error.to_owned()))
}

pub(crate) fn pg_store(pool: &PgPool) -> PgEmailStore {
    PgEmailStore::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )))
}

/// Saves how the installation names and shows itself, whatever the license says of it.
pub(crate) async fn save_branding(
    pool: &PgPool,
    name: &str,
    website: &str,
    logo: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "brandingProductName", "brandingWebsiteUrl", "brandingLogo", "version"
           ) VALUES ($1, $2, $3, $4, 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "brandingProductName" = EXCLUDED."brandingProductName",
               "brandingWebsiteUrl" = EXCLUDED."brandingWebsiteUrl",
               "brandingLogo" = EXCLUDED."brandingLogo""#,
    )
    .bind(Uuid::nil())
    .bind(name)
    .bind(website)
    .bind(logo)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) fn data_url(mime_type: &str, bytes: &[u8]) -> String {
    format!("data:{mime_type};base64,{}", STANDARD.encode(bytes))
}

fn carries_own_logo(email: &EmailMessage) -> bool {
    email
        .inline_images
        .iter()
        .any(|image| image.base64 == TINY_PNG_B64)
}

fn assert_shows_acme(email: &EmailMessage) {
    assert_eq!(email.subject, "Welcome to Acme Status");
    assert!(email.html.contains("Acme Status"), "{}", email.html);
    assert!(
        email.html.contains("https://acme.example"),
        "{}",
        email.html
    );
    assert!(carries_own_logo(email), "{:?}", email.inline_images);
    // Opening the email fetches the logo from nowhere.
    assert!(!email.html.contains("data:image"), "{}", email.html);
}

fn assert_shows_oneuptime(email: &EmailMessage) {
    assert_eq!(email.subject, "Welcome to OneUptime");
    assert!(!email.html.contains("Acme"), "{}", email.html);
    assert!(!email.html.contains("acme.example"), "{}", email.html);
    assert!(!carries_own_logo(email), "{:?}", email.inline_images);
    // OneUptime's own logo goes in its place.
    assert_eq!(email.inline_images.len(), 1, "{:?}", email.inline_images);
}

#[tokio::test]
async fn emails_show_the_installations_own_name_only_while_its_license_allows_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    save_branding(
        &pool,
        "Acme Status",
        "https://acme.example",
        &format!("data:image/png;base64,{TINY_PNG_B64}"),
    )
    .await?;
    let outbox = Arc::new(Outbox::default());
    let service = mail_service(
        Arc::new(pg_store(&pool)),
        &outbox,
        EmailRenderSettings::default(),
    );

    // The Community Edition, and an Enterprise server before it has read its license: nothing
    // says the installation may show its own name, whatever is saved.
    assert_shows_oneuptime(&send(&service, &outbox).await?);

    // The license allows it, lapses, and is renewed: each time from the very next email on.
    let allowed = Arc::new(AtomicBool::new(true));
    let license = Arc::clone(&allowed);
    set_own_branding_gate(Arc::new(move || license.load(Ordering::SeqCst)));
    assert_shows_acme(&send(&service, &outbox).await?);
    assert_shows_acme(&send(&service, &outbox).await?);
    allowed.store(false, Ordering::SeqCst);
    assert_shows_oneuptime(&send(&service, &outbox).await?);
    allowed.store(true, Ordering::SeqCst);
    assert_shows_acme(&send(&service, &outbox).await?);

    // A mail service made before or after the gate was set asks the same gate.
    let another = mail_service(
        Arc::new(pg_store(&pool)),
        &outbox,
        EmailRenderSettings::default(),
    );
    assert_shows_acme(&send(&another, &outbox).await?);
    allowed.store(false, Ordering::SeqCst);
    assert_shows_oneuptime(&send(&another, &outbox).await?);
    Ok(())
}

#[tokio::test]
async fn an_email_sent_again_without_images_names_the_installation() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    save_branding(
        &pool,
        "Acme Status",
        "https://acme.example",
        &format!("data:image/png;base64,{TINY_PNG_B64}"),
    )
    .await?;
    set_own_branding_gate(Arc::new(|| true));
    let outbox = Arc::new(Outbox::default());
    outbox.refuses_images.store(true, Ordering::SeqCst);
    let service = mail_service(
        Arc::new(pg_store(&pool)),
        &outbox,
        EmailRenderSettings::default(),
    );

    let email = send(&service, &outbox).await?;

    assert!(email.inline_images.is_empty());
    assert!(email.html.contains("Acme Status"), "{}", email.html);
    // The header is the name alone, with no note about a logo that could not go.
    assert!(!email.html.contains("<img"), "{}", email.html);
    assert!(!email.html.contains("Image not shown"), "{}", email.html);
    Ok(())
}

#[tokio::test]
async fn a_name_website_or_logo_that_could_not_be_saved_is_left_out() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    set_own_branding_gate(Arc::new(|| true));
    let store = pg_store(&pool);
    let png = format!("data:image/png;base64,{TINY_PNG_B64}");
    let of = |name: Option<&str>, website: Option<&str>, logo: Option<&str>| EmailBranding {
        product_name: name.map(str::to_owned),
        website_url: website.map(str::to_owned),
        email_logo_url: logo.map(str::to_owned),
    };
    let (name, website) = ("Acme", "https://acme.example/status");
    let fifty = "é".repeat(50);
    let fifty_one = "é".repeat(51);

    let webp = data_url("image/webp", b"RIFF\x24\0\0\0WEBPVP8 ");
    let webp_called_png = data_url("image/png", b"RIFF\x24\0\0\0WEBPVP8 ");
    let svg = data_url(
        "image/svg+xml",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    );
    let png_called_jpeg = format!("data:image/jpeg;base64,{TINY_PNG_B64}");
    let mut too_large = STANDARD.decode(TINY_PNG_B64)?;
    too_large.resize(512 * 1024 + 1, 0);
    let too_large = data_url("image/png", &too_large);

    let cases = [
        // What can be saved is shown, without the spaces around it.
        (
            (" Acme ", website, png.as_str()),
            of(Some(name), Some(website), Some(&png)),
        ),
        ((fifty.as_str(), "", ""), of(Some(&fifty), None, None)),
        // Not a name for a subject or a page title.
        (
            (fifty_one.as_str(), website, ""),
            of(None, Some(website), None),
        ),
        (("Acme\nBcc: x", website, ""), of(None, Some(website), None)),
        (("Acme <b>", website, ""), of(None, Some(website), None)),
        (("{{year}}", website, ""), of(None, Some(website), None)),
        // Not a website "Powered by" may link to.
        (
            (name, "javascript:alert(1)", ""),
            of(Some(name), None, None),
        ),
        (
            (name, "https://user:pw@acme.example", ""),
            of(Some(name), None, None),
        ),
        (
            (name, "https:///acme.example", ""),
            of(Some(name), None, None),
        ),
        (
            (name, "https://acme.example/a b", ""),
            of(Some(name), None, None),
        ),
        // Only the image itself, never an address each reader's mail client would fetch.
        (
            (name, "", "https://cdn.example.test/logo.png"),
            of(Some(name), None, None),
        ),
        (
            (name, "", "javascript:alert(1)"),
            of(Some(name), None, None),
        ),
        // Only an image every mail client draws, by its own bytes.
        ((name, "", webp.as_str()), of(Some(name), None, None)),
        (
            (name, "", webp_called_png.as_str()),
            of(Some(name), None, None),
        ),
        ((name, "", svg.as_str()), of(Some(name), None, None)),
        (
            (name, "", "data:image/png;base64,AAAA"),
            of(Some(name), None, None),
        ),
        ((name, "", too_large.as_str()), of(Some(name), None, None)),
        (
            (name, "", png_called_jpeg.as_str()),
            of(Some(name), None, Some(&png)),
        ),
    ];
    for ((name, website, logo), expected) in cases {
        save_branding(&pool, name, website, logo).await?;
        let read = store.saved_email_branding().await?;
        assert_eq!(
            read,
            Some((expected, None)),
            "{name:?} {website:?} {}",
            logo.get(..60).unwrap_or(logo)
        );
    }

    // Nothing left to show is no branding at all.
    save_branding(&pool, "  ", "", "").await?;
    assert_eq!(store.saved_email_branding().await?, None);
    Ok(())
}

/// A database whose branding settings are read, or cannot be, as the test says.
#[derive(Debug, Default)]
struct ScriptedStore {
    /// The name saved, or none while the database is away.
    saved_name: Mutex<Option<String>>,
    is_allowed: AtomicBool,
    reads: AtomicUsize,
}

#[async_trait]
impl NotificationRecords for ScriptedStore {
    async fn is_project_blocked(&self, _: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn record_send_result(&self, _: &str, _: bool, _: &str) -> Result<bool, DbError> {
        Ok(true)
    }
}

#[async_trait]
impl EmailStore for ScriptedStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(None)
    }
    async fn create_email_log(&self, _: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_server_email_log(&self, _: PgRow) -> Result<(), DbError> {
        Ok(())
    }
    async fn saved_email_branding(
        &self,
    ) -> Result<Option<(EmailBranding, Option<String>)>, DbError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if !self.is_allowed.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let Some(name) = self.saved_name.lock().clone() else {
            return Err(DbError::Database("the database is away".to_owned()));
        };
        let branding = EmailBranding {
            product_name: Some(name),
            ..EmailBranding::default()
        };
        Ok(Some((branding, None)))
    }
    fn is_own_branding_active(&self) -> bool {
        self.is_allowed.load(Ordering::SeqCst)
    }
}

#[tokio::test(start_paused = true)]
async fn a_database_that_is_away_does_not_change_the_name_emails_go_by() -> TestResult {
    let store = Arc::new(ScriptedStore::default());
    *store.saved_name.lock() = Some("Acme".to_owned());
    store.is_allowed.store(true, Ordering::SeqCst);
    let outbox = Arc::new(Outbox::default());
    let service = mail_service(
        Arc::clone(&store) as Arc<dyn EmailStore>,
        &outbox,
        EmailRenderSettings::default(),
    );
    let reads = || store.reads.load(Ordering::SeqCst);

    // Read once, and again after half a minute.
    assert_eq!(send(&service, &outbox).await?.subject, "Welcome to Acme");
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(send(&service, &outbox).await?.subject, "Welcome to Acme");
    assert_eq!(reads(), 1);

    // The database goes away: the emails keep the name, and it is asked again soon.
    *store.saved_name.lock() = None;
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(send(&service, &outbox).await?.subject, "Welcome to Acme");
    assert_eq!(send(&service, &outbox).await?.subject, "Welcome to Acme");
    assert_eq!(reads(), 2);
    *store.saved_name.lock() = Some("Acme Two".to_owned());
    tokio::time::advance(Duration::from_secs(6)).await;
    assert_eq!(
        send(&service, &outbox).await?.subject,
        "Welcome to Acme Two"
    );
    assert_eq!(reads(), 3);

    // The license lapses while the database is away: its name is not kept.
    *store.saved_name.lock() = None;
    store.is_allowed.store(false, Ordering::SeqCst);
    assert_eq!(
        send(&service, &outbox).await?.subject,
        "Welcome to OneUptime"
    );
    Ok(())
}

/// The email that tests the server's email settings.
#[tokio::test]
async fn the_test_email_says_the_installations_own_name_only_while_its_license_allows_it(
) -> TestResult {
    let store = Arc::new(ScriptedStore::default());
    *store.saved_name.lock() = Some("Acme".to_owned());
    let outbox = Arc::new(Outbox::default());
    for (is_allowed, name) in [(false, "OneUptime"), (true, "Acme"), (false, "OneUptime")] {
        store.is_allowed.store(is_allowed, Ordering::SeqCst);
        let service = mail_service(
            Arc::clone(&store) as Arc<dyn EmailStore>,
            &outbox,
            EmailRenderSettings::default(),
        );
        send_server_test_email(&service, "admin@example.test").await?;
        let email = outbox.last()?;
        assert_eq!(email.subject, format!("Test Email from {name}"));
        assert!(email.html.contains(name), "{}", email.html);
        assert_eq!(email.html.contains("OneUptime"), !is_allowed);
    }
    Ok(())
}

#[tokio::test]
async fn branding_a_mail_service_is_made_with_does_not_pass_the_license_by() -> TestResult {
    let outbox = Arc::new(Outbox::default());
    let service = mail_service(
        Arc::new(ScriptedStore::default()),
        &outbox,
        EmailRenderSettings {
            branding: Some(EmailBranding {
                product_name: Some("Acme".to_owned()),
                ..EmailBranding::default()
            }),
            ..EmailRenderSettings::default()
        },
    );

    let email = send(&service, &outbox).await?;

    assert_eq!(email.subject, "Welcome to OneUptime");
    assert!(!email.html.contains("Acme"), "{}", email.html);
    Ok(())
}
