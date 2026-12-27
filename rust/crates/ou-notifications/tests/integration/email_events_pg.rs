//! What the mail services tell of the emails they sent (`POST /email/events/{provider}`), over a
//! database: an event is checked with what the administrator saved for its service, as it is saved
//! when the event comes.
use crate::logs_support::Logs;
use crate::router_support::{post_json, router, send, BoxError, FakeProvider, Reply, TestResult};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::alt_callbacks::AltProviderCallbackSecrets;
use ou_notifications::router::NotificationRouterState;
use ou_testkit::{or_skip, CapturedLog, TestPgDatabase};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The token in the address that Amazon SNS brings the reports of SMS to.
const SMS_TOKEN: &str = "aws-tok-1";

/// A server that was started before anything was saved.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
}

impl Server {
    /// `None` where there is no database to test with.
    async fn start() -> Result<Option<Self>, BoxError> {
        // Nobody listens there.
        Self::asking_amazon_at("http://127.0.0.1:1").await
    }

    /// One for which `amazon` stands in for Amazon SNS.
    async fn asking_amazon_at(amazon: &str) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
        let state = NotificationRouterState {
            alt_callback_secrets: AltProviderCallbackSecrets {
                aws_webhook_verify_tokens: vec![SMS_TOKEN.to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            aws_sns_base_url_override: Some(amazon.to_owned()),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            app: router(state),
        }))
    }

    /// Saves `settings` of the server, as the Admin Dashboard does.
    async fn saves(&self, settings: Value) -> TestResult {
        let table = find_table("GlobalConfig").ok_or("no GlobalConfig")?;
        let settings = settings.as_object().cloned().ok_or("no settings")?;
        let root = InteractionProps::root();
        let saved = self
            .service
            .update_one_by_id(table, Uuid::nil(), settings, None, &root)
            .await?;
        assert_eq!(saved, 1);
        Ok(())
    }

    /// Nothing can be read from `table` or written to it until [`Self::brings_back`].
    async fn loses(&self, table: &str) -> TestResult {
        self.renames(table, "Lost").await
    }

    async fn brings_back(&self, table: &str) -> TestResult {
        self.renames("Lost", table).await
    }

    async fn renames(&self, from: &str, to: &str) -> TestResult {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What it answers to `post`.
    async fn answers(&self, post: &Post) -> Result<Reply, BoxError> {
        post.to(&self.app).await
    }
}

/// What a mail service posts.
struct Post {
    service: &'static str,
    headers: Vec<(&'static str, String)>,
    body: String,
}

impl Post {
    fn unsigned(service: &'static str, body: &str) -> Self {
        Self {
            service,
            headers: Vec::new(),
            body: body.to_owned(),
        }
    }

    async fn to(&self, app: &Router) -> Result<Reply, BoxError> {
        let path = format!("/api/notification/email/events/{}", self.service);
        let mut request = Request::builder().method("POST").uri(path);
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        send(app, request.body(Body::from(self.body.clone()))?).await
    }
}

fn hmac_sha256(key: &[u8], text: &str) -> Result<Vec<u8>, BoxError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
    mac.update(text.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

/// SendGrid tells that an email was delivered, signed with `key`.
fn sendgrid(key: &EcdsaKeyPair) -> Result<Post, BoxError> {
    let body = r#"[{"email":"ada@example.com","event":"delivered"}]"#;
    let timestamp = Utc::now().timestamp().to_string();
    let signature = key.sign(
        &SystemRandom::new(),
        format!("{timestamp}{body}").as_bytes(),
    )?;
    let signature = STANDARD.encode(signature.as_ref());
    Ok(Post {
        headers: vec![
            ("x-twilio-email-event-webhook-signature", signature),
            ("x-twilio-email-event-webhook-timestamp", timestamp),
        ],
        ..Post::unsigned("sendgrid", body)
    })
}

/// The box with the key that SendGrid shows of `key`.
fn sendgrid_box(key: &EcdsaKeyPair) -> Result<Value, BoxError> {
    let shown = STANDARD.encode(key.public_key().as_der()?.as_ref());
    Ok(json!({ "sendgridEventWebhookVerificationKey": shown }))
}

fn mailgun(key: &str) -> Result<Post, BoxError> {
    let timestamp = Utc::now().timestamp().to_string();
    let token = Uuid::new_v4().simple().to_string();
    let signature = hex::encode(hmac_sha256(key.as_bytes(), &format!("{timestamp}{token}"))?);
    let body = json!({
        "signature": { "timestamp": timestamp, "token": token, "signature": signature },
        "event-data": { "event": "delivered" },
    });
    Ok(Post::unsigned("mailgun", &body.to_string()))
}

/// Postmark logs in as `login`, a username and a password with a colon between them.
fn postmark(login: &str) -> Post {
    let login = format!("Basic {}", STANDARD.encode(login));
    let body = r#"{"RecordType":"Delivery","MessageID":"m-1","Recipient":"ada@example.com"}"#;
    Post {
        headers: vec![("authorization", login)],
        ..Post::unsigned("postmark", body)
    }
}

fn postmark_box(username: &str, password: &str) -> Value {
    json!({
        "postmarkWebhookUsername": username,
        "postmarkWebhookPassword": password,
    })
}

fn resend(key: &str) -> Result<Post, BoxError> {
    resend_with_header_names(key, "svix-id", "svix-timestamp", "svix-signature")
}

fn resend_with_header_names(
    key: &str,
    id_header: &'static str,
    timestamp_header: &'static str,
    signature_header: &'static str,
) -> Result<Post, BoxError> {
    let body = r#"{"type":"email.delivered"}"#;
    let timestamp = Utc::now().timestamp().to_string();
    let signature = hmac_sha256(key.as_bytes(), &format!("msg_1.{timestamp}.{body}"))?;
    let signature = format!("v1,{}", STANDARD.encode(signature));
    Ok(Post {
        headers: vec![
            (id_header, "msg_1".to_owned()),
            (timestamp_header, timestamp),
            (signature_header, signature),
        ],
        ..Post::unsigned("resend", body)
    })
}

/// The box with the signing secret that Resend shows of `key`.
fn resend_box(key: &str) -> Value {
    json!({ "resendWebhookSigningSecret": format!("whsec_{}", STANDARD.encode(key)) })
}

const TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:ses-events";
const OTHER_TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:more-events";
const AMAZON: &str = "https://sns.us-east-1.amazonaws.com";
/// Where Amazon SNS has its certificate.
const CERTIFICATE: &str = "/SimpleNotificationService-abc123.pem";

/// What Amazon SNS signs with.
struct AmazonSns {
    key: RsaKeyPair,
    certificate: String,
}

impl AmazonSns {
    fn new() -> Result<Self, BoxError> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
        let names = vec!["sns.amazonaws.com".to_owned()];
        let certificate = rcgen::CertificateParams::new(names)?.self_signed(&key)?;
        Ok(Self {
            key: RsaKeyPair::from_pkcs8(key.serialized_der())?,
            certificate: certificate.pem(),
        })
    }

    /// A stand-in that has the certificate, and answers `status` to whoever confirms.
    async fn answering(&self, status: StatusCode) -> Result<FakeProvider, BoxError> {
        let certificate = self.certificate.clone();
        let amazon = FakeProvider::answering(move |asked| {
            if asked.path == CERTIFICATE {
                (StatusCode::OK, certificate.clone())
            } else {
                (status, "{}".to_owned())
            }
        });
        Ok(amazon.await?)
    }

    /// `message` as Amazon SNS sends it: signed over `fields`.
    fn sends(&self, mut message: Value, fields: &[&str]) -> Result<Value, BoxError> {
        let mut signed = String::new();
        for field in fields {
            let text = message[*field].as_str().ok_or("a field is no text")?;
            signed.push_str(&format!("{field}\n{text}\n"));
        }
        let mut signature = vec![0u8; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )?;
        message["Signature"] = json!(STANDARD.encode(&signature));
        Ok(message)
    }

    /// Amazon SES tells through `topic` that an email was delivered.
    fn tells(&self, topic: &str) -> Result<Value, BoxError> {
        let message = json!({
            "Type": "Notification",
            "MessageId": "msg-1",
            "TopicArn": topic,
            "Message": r#"{"eventType":"Delivery"}"#,
            "Timestamp": "2026-12-12T00:00:00.000Z",
            "SignatureVersion": "2",
            "SigningCertURL": format!("{AMAZON}{CERTIFICATE}"),
        });
        let fields = ["Message", "MessageId", "Timestamp", "TopicArn", "Type"];
        self.sends(message, &fields)
    }

    /// Amazon SNS asks to confirm the subscription to [`TOPIC`] at `subscribe_url`.
    fn asks_to_confirm_at(&self, subscribe_url: &str) -> Result<Value, BoxError> {
        let message = json!({
            "Type": "SubscriptionConfirmation",
            "MessageId": "msg-2",
            "Token": "token-that-confirms",
            "TopicArn": TOPIC,
            "Message": "You have chosen to subscribe",
            "SubscribeURL": subscribe_url,
            "Timestamp": "2026-12-12T00:00:00.000Z",
            "SignatureVersion": "2",
            "SigningCertURL": format!("{AMAZON}{CERTIFICATE}"),
        });
        let fields = [
            "Message",
            "MessageId",
            "SubscribeURL",
            "Timestamp",
            "Token",
            "TopicArn",
            "Type",
        ];
        self.sends(message, &fields)
    }
}

fn amazon_ses(message: &Value) -> Post {
    Post::unsigned("amazon-ses", &message.to_string())
}

fn topics_box(topics: &str) -> Value {
    json!({ "amazonSesEventTopicArns": topics })
}

/// The boxes of `settings`, emptied as the page sends them: none for a secret, since an empty text
/// keeps the saved one.
fn emptied(settings: &Value) -> Value {
    let table = find_table("GlobalConfig");
    let empty = |name: &str| match table.and_then(|table| table.find_column(name)) {
        Some(column) if column.encrypted => Value::Null,
        _ => json!(""),
    };
    let boxes = settings.as_object().into_iter().flatten();
    boxes.map(|(name, _)| (name.clone(), empty(name))).collect()
}

/// A service's events are checked with what is saved when they come, on a server that runs since
/// before: what the administrator changes counts for the next event, and once the box is empty
/// they are refused as they were before anything was saved.
#[tokio::test]
async fn an_email_event_is_checked_with_what_is_saved_when_it_comes() -> TestResult {
    let sns = AmazonSns::new()?;
    let amazon = sns.answering(StatusCode::OK).await?;
    let server = or_skip!(Server::asking_amazon_at(&amazon.base_url).await?);
    let new_key = || EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING);
    let (old, new) = (new_key()?, new_key()?);
    let changes = [
        (
            (sendgrid_box(&old)?, sendgrid(&old)?),
            (sendgrid_box(&new)?, sendgrid(&new)?),
        ),
        (
            (
                json!({ "mailgunWebhookSigningKey": "old" }),
                mailgun("old")?,
            ),
            (
                json!({ "mailgunWebhookSigningKey": "new" }),
                mailgun("new")?,
            ),
        ),
        (
            (postmark_box("hooks", "old"), postmark("hooks:old")),
            (postmark_box("hooks", "new"), postmark("hooks:new")),
        ),
        (
            (postmark_box("old", "s3cret"), postmark("old:s3cret")),
            (postmark_box("new", "s3cret"), postmark("new:s3cret")),
        ),
        (
            (
                resend_box("the old signing key"),
                resend("the old signing key")?,
            ),
            (
                resend_box("the new signing key"),
                resend("the new signing key")?,
            ),
        ),
        (
            (topics_box(TOPIC), amazon_ses(&sns.tells(TOPIC)?)),
            (
                topics_box(OTHER_TOPIC),
                amazon_ses(&sns.tells(OTHER_TOPIC)?),
            ),
        ),
    ];
    for ((before, first), (after, second)) in changes {
        let nothing = emptied(&after);
        for (saved, of_first, of_second) in [
            (before, StatusCode::OK, StatusCode::UNAUTHORIZED),
            (after, StatusCode::UNAUTHORIZED, StatusCode::OK),
            (nothing, StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
        ] {
            server.saves(saved.clone()).await?;
            for (event, status) in [(&first, of_first), (&second, of_second)] {
                let answer = server.answers(event).await?;
                assert_eq!(answer.status, status, "{saved}: {}", answer.text());
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn email_events_of_a_mail_service_the_server_does_not_read_are_404() -> TestResult {
    let app = router(NotificationRouterState::default());
    // Node reads exactly these names (`isEmailEventProvider`): no aliases, no other case.
    for service in ["sparkpost", "ses", "sns", "SendGrid"] {
        let reply = Post::unsigned(service, "{}").to(&app).await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{service}");
        assert_eq!(reply.error()?, "unknown email event provider");
    }
    Ok(())
}

#[tokio::test]
async fn email_events_are_refused_with_403_while_nothing_is_saved_to_check_them() -> TestResult {
    let server = or_skip!(Server::start().await?);
    for (saved, service) in [
        (json!({}), "sendgrid"),
        (json!({}), "mailgun"),
        (json!({}), "postmark"),
        (json!({}), "resend"),
        (json!({}), "amazon-ses"),
        (postmark_box("hooks", ""), "postmark"),
        (postmark_box("", "s3cret"), "postmark"),
        (topics_box(" ,\n;"), "amazon-ses"),
    ] {
        if saved != json!({}) {
            server.saves(saved.clone()).await?;
        }
        let reply = server.answers(&Post::unsigned(service, "{}")).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{service}: {saved}");
        assert_eq!(
            reply.error()?,
            "nothing is saved to check this mail service's events with"
        );
    }
    Ok(())
}

/// Without what they are checked with, the events are not taken, and not checked with what was
/// saved before either: the service is asked for them again. The log says why, and the answer
/// does not.
#[tokio::test]
async fn email_events_are_asked_for_again_while_what_is_saved_cannot_be_read() -> TestResult {
    let server = or_skip!(Server::start().await?);
    server.saves(postmark_box("hooks", "s3cret")).await?;
    let event = postmark("hooks:s3cret");
    assert_eq!(server.answers(&event).await?.status, StatusCode::OK);

    server.loses("GlobalConfig").await?;
    let log = CapturedLog::default();
    let listening = log.listen();
    let reply = server.answers(&event).await?;
    drop(listening);
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        reply.error()?,
        "what this mail service's events are checked with could not be read: send it again"
    );
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    let [line] = lines.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    let said = "WARN Refused a post of Postmark's email events (HTTP 503): what this mail service's events are checked with could not be read: ";
    assert!(
        line.starts_with(said) && line.contains("does not exist"),
        "{line}"
    );

    server.brings_back("GlobalConfig").await?;
    assert_eq!(server.answers(&event).await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn sendgrid_events_signed_with_the_saved_key_are_accepted() -> TestResult {
    let server = or_skip!(Server::start().await?);
    let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING)?;
    server.saves(sendgrid_box(&key)?).await?;
    let signed = sendgrid(&key)?;
    let accepted = server.answers(&signed).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "sendgrid" })
    );

    let tampered = Post {
        body: signed.body.replace("delivered", "bounce"),
        ..signed
    };
    let refused = server.answers(&tampered).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.error()?, "SendGrid ECDSA signature mismatch.");
    Ok(())
}

#[tokio::test]
async fn mailgun_events_are_verified_from_the_signature_in_their_body() -> TestResult {
    let server = or_skip!(Server::start().await?);
    let key = json!({ "mailgunWebhookSigningKey": "mg-signing-key" });
    server.saves(key).await?;
    let accepted = server.answers(&mailgun("mg-signing-key")?).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "mailgun" })
    );

    let forged = server.answers(&mailgun("someone-elses-key")?).await?;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);
    assert_eq!(forged.error()?, "Mailgun signature mismatch.");

    let not_json = Post::unsigned("mailgun", "event=delivered");
    let not_json = server.answers(&not_json).await?;
    assert_eq!(not_json.status, StatusCode::BAD_REQUEST);
    assert_eq!(not_json.error()?, "invalid json");
    Ok(())
}

#[tokio::test]
async fn resend_events_are_verified_with_their_svix_signature() -> TestResult {
    let server = or_skip!(Server::start().await?);
    server.saves(resend_box("resend-signing-key")).await?;
    let signed = resend("resend-signing-key")?;
    let accepted = server.answers(&signed).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "resend" })
    );

    let unsigned = Post::unsigned("resend", &signed.body);
    let refused = server.answers(&unsigned).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(!refused.error()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn resend_events_accept_standard_webhook_headers_when_svix_headers_are_missing_or_blank(
) -> TestResult {
    let server = or_skip!(Server::start().await?);
    server.saves(resend_box("resend-signing-key")).await?;
    let standard = resend_with_header_names(
        "resend-signing-key",
        "webhook-id",
        "webhook-timestamp",
        "webhook-signature",
    )?;
    assert_eq!(server.answers(&standard).await?.status, StatusCode::OK);

    let mut with_blank_svix = resend("resend-signing-key")?;
    with_blank_svix.headers.extend(
        standard
            .headers
            .iter()
            .map(|(name, value)| (*name, value.clone())),
    );
    for (name, value) in &mut with_blank_svix.headers {
        if name.starts_with("svix-") {
            *value = String::new();
        }
    }
    assert_eq!(
        server.answers(&with_blank_svix).await?.status,
        StatusCode::OK
    );

    let mut with_oversized_svix = resend("resend-signing-key")?;
    with_oversized_svix.headers.extend(
        standard
            .headers
            .iter()
            .map(|(name, value)| (*name, value.clone())),
    );
    for (name, value) in &mut with_oversized_svix.headers {
        if name.starts_with("svix-") {
            *value = "x".repeat(4097);
        }
    }
    assert_eq!(
        server.answers(&with_oversized_svix).await?.status,
        StatusCode::OK
    );

    let mut wrong_signature = standard;
    for (name, value) in &mut wrong_signature.headers {
        if *name == "webhook-signature" {
            *value = "v1,invalid".to_owned();
        }
    }
    assert_eq!(
        server.answers(&wrong_signature).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

/// The guides of the mail services and of OneUptime Health have an administrator search the log
/// for "email event": a post that is refused is there with its service, the status and why, and
/// another one within the minute is not.
#[tokio::test]
async fn a_refused_post_of_email_events_is_in_the_log_with_why() -> TestResult {
    let server = or_skip!(Server::start().await?);
    server.saves(postmark_box("hooks", "s3cret")).await?;
    let log = CapturedLog::default();
    let listening = log.listen();
    for _ in 0..3 {
        let refused = server.answers(&postmark("hooks:guess")).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
        assert_eq!(refused.error()?, "Postmark Basic Authorization mismatch.");
    }
    let event = r#"[{"email":"ada@example.com","event":"bounce"}]"#;
    let not_set_up = server.answers(&Post::unsigned("sendgrid", event)).await?;
    assert_eq!(not_set_up.status, StatusCode::FORBIDDEN);
    drop(listening);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    assert_eq!(
        lines,
        [
            "WARN Refused a post of Postmark's email events (HTTP 401): Postmark Basic Authorization mismatch.",
            "WARN Refused a post of SendGrid's email events (HTTP 403): nothing is saved to check this mail service's events with.",
        ]
    );
    Ok(())
}

/// An event that cannot be written is in the log too, and its mail service is asked for it again.
#[tokio::test]
async fn an_email_event_that_could_not_be_written_is_in_the_log() -> TestResult {
    let server = or_skip!(Server::start().await?);
    server.saves(postmark_box("hooks", "s3cret")).await?;
    server.loses("EmailLog").await?;
    let event = postmark("hooks:s3cret");
    let log = CapturedLog::default();
    let listening = log.listen();
    let answered = server.answers(&event).await?;
    drop(listening);
    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    let [line] = lines.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    assert!(
        line.starts_with("ERROR Could not write 1 email event(s) of Postmark, which is asked to send them again (HTTP 503): "),
        "{line}"
    );
    assert!(!line.contains("ada@example.com"), "{line}");

    server.brings_back("EmailLog").await?;
    assert_eq!(server.answers(&event).await?.status, StatusCode::OK);
    Ok(())
}

/// Amazon SNS signs many messages with one key, so its certificate is asked for once.
#[tokio::test]
async fn amazon_ses_events_are_checked_with_amazons_certificate_which_is_read_once() -> TestResult {
    let sns = AmazonSns::new()?;
    let amazon = sns.answering(StatusCode::OK).await?;
    let server = or_skip!(Server::asking_amazon_at(&amazon.base_url).await?);
    // One a line, as the box asks, or however else they are kept apart.
    for apart in ["\n", "\r\n", " ", ",", " ; "] {
        let topics = format!("{TOPIC}{apart}{OTHER_TOPIC}");
        server.saves(topics_box(&topics)).await?;
        for topic in [TOPIC, OTHER_TOPIC] {
            let accepted = server.answers(&amazon_ses(&sns.tells(topic)?)).await?;
            assert_eq!(accepted.status, StatusCode::OK, "{topics:?}");
            assert_eq!(
                accepted.json()?,
                json!({ "accepted": true, "provider": "amazon-ses" })
            );
        }
    }
    let somebody_else = AmazonSns::new()?.tells(TOPIC)?;
    let refused = server.answers(&amazon_ses(&somebody_else)).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.error()?, "SNS RSA signature verification failed.");
    let asked = amazon.single_request()?;
    assert_eq!(
        (asked.method.as_str(), asked.path.as_str()),
        ("GET", CERTIFICATE)
    );
    Ok(())
}

/// Amazon SNS does not send again what was refused, so an event whose certificate cannot be read
/// is asked for again.
#[tokio::test]
async fn an_event_whose_certificate_could_not_be_read_is_asked_for_again() -> TestResult {
    let sns = AmazonSns::new()?;
    let event = amazon_ses(&sns.tells(TOPIC)?);
    let unreadable = [
        (StatusCode::INTERNAL_SERVER_ERROR, "{}".to_owned()),
        (StatusCode::OK, "no certificate".to_owned()),
    ];
    let mut answers = unreadable.to_vec();
    answers.push((StatusCode::OK, sns.certificate));
    answers.reverse();
    let answers = parking_lot::Mutex::new(answers);
    let amazon = FakeProvider::answering(move |_| {
        let answer = answers.lock().pop();
        answer.unwrap_or((StatusCode::NOT_FOUND, String::new()))
    });
    let amazon = amazon.await?;
    let server = or_skip!(Server::asking_amazon_at(&amazon.base_url).await?);
    server.saves(topics_box(TOPIC)).await?;
    let log = CapturedLog::default();
    let listening = log.listen();
    for _ in unreadable {
        let reply = server.answers(&event).await?;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            reply.error()?,
            "the certificate that Amazon SNS signed it with could not be read: send it again"
        );
    }
    let taken = server.answers(&event).await?;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.text());
    drop(listening);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    assert_eq!(
        lines,
        ["WARN Refused a post of Amazon SES's email events (HTTP 503): the certificate that Amazon SNS signed it with could not be read: Amazon SNS answered HTTP 500."]
    );
    Ok(())
}

#[tokio::test]
async fn what_is_not_from_a_saved_topic_of_amazon_sns_is_refused_and_nobody_is_asked() -> TestResult
{
    let sns = AmazonSns::new()?;
    let amazon = sns.answering(StatusCode::OK).await?;
    let server = or_skip!(Server::asking_amazon_at(&amazon.base_url).await?);
    server.saves(topics_box(TOPIC)).await?;
    let mut elsewhere = sns.tells(TOPIC)?;
    elsewhere["SigningCertURL"] = json!(format!("https://sns.example.com{CERTIFICATE}"));
    let to_confirm = "https://sns.example.com/?Action=ConfirmSubscription&Token=t";
    for (message, why) in [
        (sns.tells(OTHER_TOPIC)?, "SNS TopicArn is not allowlisted."),
        (elsewhere, "SNS SigningCertURL is not an Amazon SNS host."),
        (
            sns.asks_to_confirm_at(to_confirm)?,
            "SNS SubscribeURL is not a valid Amazon SNS confirmation URL for this TopicArn.",
        ),
    ] {
        let reply = server.answers(&amazon_ses(&message)).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{message}");
        assert_eq!(reply.error()?, why);
    }
    for body in ["not json", "[1,2]", "\"Notification\""] {
        let reply = server.answers(&Post::unsigned("amazon-ses", body)).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(
            reply.error()?,
            "the message is not signed the way Amazon SNS signs one"
        );
    }
    let asked: Vec<String> = amazon.requests().into_iter().map(|one| one.path).collect();
    assert!(asked.is_empty(), "{asked:?}");
    Ok(())
}

/// Amazon SNS asks each address it is subscribed to, for the events of emails and for the reports
/// of SMS, to confirm the subscription, and asks again until it is answered 2xx: it is answered so
/// once Amazon confirmed it. The log says why it did not, without the address, which holds the
/// token that confirms (#18172).
#[tokio::test]
async fn a_subscription_that_amazon_did_not_confirm_is_asked_for_again() -> TestResult {
    let logs = Logs::capture();
    let sns = AmazonSns::new()?;
    let query = format!("Action=ConfirmSubscription&TopicArn={TOPIC}&Token=token-that-confirms");
    let confirmation = sns.asks_to_confirm_at(&format!("{AMAZON}/?{query}"))?;
    let confirms = sns.answering(StatusCode::OK).await?;
    let refuses = sns.answering(StatusCode::INTERNAL_SERVER_ERROR).await?;
    // Nobody listens there once the listener is dropped.
    let nobody = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await?
        .local_addr()?;
    let nobody = format!("http://{nobody}");
    let of_emails = "/email/events/amazon-ses".to_owned();
    let of_sms = format!("/sms/aws-status-callback/{SMS_TOKEN}");
    let both = [of_emails, of_sms.clone()];
    // Without the certificate, a message about emails does not come this far.
    let only_sms = [of_sms];
    for (amazon, paths, why) in [
        (&confirms.base_url, &both[..], None),
        (
            &refuses.base_url,
            &both[..],
            Some("Amazon SNS answered HTTP 500."),
        ),
        (
            &nobody,
            &only_sms[..],
            Some("Amazon SNS could not be reached: the connection was refused."),
        ),
    ] {
        let server = or_skip!(Server::asking_amazon_at(amazon).await?);
        server.saves(topics_box(TOPIC)).await?;
        for path in paths {
            let before = logs.lines().len();
            let reply = post_json(&server.app, path, &confirmation).await?;
            let logged = logs.lines().split_off(before);
            let said: Vec<&String> = logged
                .iter()
                .filter(|line| line.contains("could not be confirmed"))
                .collect();
            match why {
                None => {
                    assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.text());
                    assert!(said.is_empty(), "{path}: {said:?}");
                }
                Some(why) => {
                    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
                    assert_eq!(
                        reply.error()?,
                        "Amazon SNS could not be reached to confirm the subscription. It sends the confirmation again."
                    );
                    assert_eq!(said.len(), 1, "{path}: {logged:?}");
                    assert!(
                        said[0].starts_with("WARN ") && said[0].contains(why),
                        "{said:?}"
                    );
                }
            }
            for line in logged {
                assert!(!line.contains("token-that-confirms"), "{line}");
            }
        }
    }
    let confirmed = confirms.requests().into_iter();
    let confirmed: Vec<_> = confirmed.filter_map(|asked| asked.query).collect();
    assert_eq!(confirmed, [query.clone(), query]);
    Ok(())
}
