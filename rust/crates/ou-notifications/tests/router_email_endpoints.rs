//! The notification router's email endpoints: sending, the SMTP test, broadcasts,
//! the subscriber preview, and the mail services' delivery-event webhooks.

mod router_support;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_notifications::router::{EmailEventSecrets, NotificationRouterState};
use router_support::{post_json, router, send, RecordingMailTransport, Reply, TestResult};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;

fn state_with_mail(transport: &Arc<RecordingMailTransport>) -> NotificationRouterState {
    NotificationRouterState {
        mail_transport: Some(Arc::clone(transport) as _),
        ..NotificationRouterState::default()
    }
}

async fn post_event(
    secrets: EmailEventSecrets,
    provider: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        email_event_secrets: secrets,
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/api/notification/email/events/{provider}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

#[tokio::test]
async fn email_send_delivers_the_given_html_over_the_markdown() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(state_with_mail(&transport));

    let reply = post_json(
        &app,
        "/email/send",
        &json!({
            "to": "oncall@example.com",
            "from_email": "alerts@oneuptime.local",
            "from_name": "OneUptime Alerts",
            "subject": "Monitor is down",
            "html": "<p>Checkout API is down</p>",
            "markdown": "**not this one**"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let answer = reply.json()?;
    assert_eq!(answer["message_id"], "message-1");
    assert_eq!(answer["sent_without_images"], false);
    let sent = transport.sent();
    let [email] = sent.as_slice() else {
        return Err("expected exactly one email".into());
    };
    assert_eq!(email.to, "oncall@example.com");
    assert_eq!(email.from_email, "alerts@oneuptime.local");
    assert_eq!(email.from_name.as_deref(), Some("OneUptime Alerts"));
    assert_eq!(email.subject, "Monitor is down");
    assert!(email.html.contains("<p>Checkout API is down</p>"));
    assert!(!email.html.contains("not this one"));
    assert!(email
        .text
        .as_deref()
        .is_some_and(|text| text.contains("Checkout API is down")));
    Ok(())
}

#[tokio::test]
async fn email_send_renders_markdown_when_no_html_is_given() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(state_with_mail(&transport));

    let reply = post_json(
        &app,
        "/api/notification/email/send",
        &json!({
            "to": "oncall@example.com",
            "from_email": "alerts@oneuptime.local",
            "subject": "Incident",
            "markdown": "**Checkout** is degraded"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let sent = transport.sent();
    let email = sent.first().ok_or("no email was sent")?;
    assert!(email.html.contains("<strong>Checkout</strong>"));
    assert!(!email.html.contains("**"));
    Ok(())
}

#[tokio::test]
async fn email_send_without_html_or_markdown_is_refused_unsent() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(state_with_mail(&transport));

    let reply = post_json(
        &app,
        "/email/send",
        &json!({ "to": "a@example.com", "from_email": "f@example.com", "subject": "s" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "html or markdown is required");
    assert!(transport.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn email_send_answers_502_with_the_transport_failure() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::failing_for(&["gone@example.com"]));
    let app = router(state_with_mail(&transport));

    let reply = post_json(
        &app,
        "/email/send",
        &json!({
            "to": "gone@example.com",
            "from_email": "f@example.com",
            "subject": "s",
            "html": "<p>h</p>"
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        reply.error()?,
        "email transport error: mailbox gone@example.com is unavailable"
    );
    Ok(())
}

#[tokio::test]
async fn smtp_config_test_sends_through_the_smtp_test_transport() -> TestResult {
    let smtp = Arc::new(RecordingMailTransport::default());
    let mail = Arc::new(RecordingMailTransport::default());
    let app = router(NotificationRouterState {
        smtp_test_transport: Some(Arc::clone(&smtp) as _),
        mail_transport: Some(Arc::clone(&mail) as _),
        ..NotificationRouterState::default()
    });

    let reply = post_json(
        &app,
        "/smtp-config/test",
        &json!({ "to": "admin@example.com", "from_email": "smtp@example.com", "subject": "SMTP test" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let answer = reply.json()?;
    assert_eq!(answer["ok"], true);
    assert_eq!(answer["result"]["message_id"], "message-1");
    assert!(mail.sent().is_empty());
    let sent = smtp.sent();
    let email = sent.first().ok_or("the SMTP test transport sent nothing")?;
    assert_eq!(email.to, "admin@example.com");
    assert!(email.html.contains("<p>OneUptime SMTP test</p>"));
    Ok(())
}

#[tokio::test]
async fn smtp_config_test_falls_back_to_the_mail_transport_and_reports_its_failure() -> TestResult {
    let mail = Arc::new(RecordingMailTransport::failing_for(&["admin@example.com"]));
    let app = router(state_with_mail(&mail));

    let reply = post_json(
        &app,
        "/smtp-config/test",
        &json!({ "to": "admin@example.com", "from_email": "smtp@example.com", "subject": "SMTP test", "html": "<p>custom</p>" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        reply.error()?,
        "email transport error: mailbox admin@example.com is unavailable"
    );
    Ok(())
}

#[tokio::test]
async fn broadcast_email_reports_each_recipient_it_could_not_reach() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::failing_for(&["b@example.com"]));
    let app = router(state_with_mail(&transport));

    let reply = post_json(
        &app,
        "/broadcast-email/send",
        &json!({
            "from_email": "news@oneuptime.local",
            "subject": "Maintenance tonight",
            "html": "<p>We will be down for 5 minutes.</p>",
            "recipients": ["a@example.com", "b@example.com", "c@example.com"]
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({
            "total": 3,
            "batches": 1,
            "delivered": 2,
            "failures": [["b@example.com", "email transport error: mailbox b@example.com is unavailable"]]
        })
    );
    let recipients: Vec<String> = transport.sent().into_iter().map(|e| e.to).collect();
    assert_eq!(recipients, ["a@example.com", "c@example.com"]);
    Ok(())
}

#[tokio::test]
async fn subscriber_preview_refuses_a_template_that_does_not_parse() -> TestResult {
    let app = router(NotificationRouterState::default());

    let reply = post_json(
        &app,
        "/subscriber-notification-preview/render",
        &json!({
            "subject_template": "Status: {{ status",
            "body_template": "<p>{{ msg }}</p>",
            "variables": { "status": "Up", "msg": "ok" }
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.error()?.starts_with("email template error"));
    Ok(())
}

#[tokio::test]
async fn subscriber_preview_renders_subject_and_body_with_the_variables() -> TestResult {
    let app = router(NotificationRouterState::default());

    let reply = post_json(
        &app,
        "/subscriber-notification-preview/render",
        &json!({
            "subject_template": "Status: {{ status }}",
            "body_template": "<p>{{ msg }}</p>",
            "variables": { "status": "Degraded", "msg": "Checkout is slow" }
        }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let answer = reply.json()?;
    assert_eq!(answer["subject"], "Status: Degraded");
    assert!(answer["html"]
        .as_str()
        .is_some_and(|html| html.contains("<p>Checkout is slow</p>")));
    Ok(())
}

// ----------------------------------------------------------------------------
// Delivery-event webhooks (`POST /email/events/{provider}`)
// ----------------------------------------------------------------------------

#[tokio::test]
async fn email_events_of_a_mail_service_the_server_does_not_read_are_404() -> TestResult {
    // Node reads exactly these names (`isEmailEventProvider`): no aliases, no other case.
    for provider in ["sparkpost", "ses", "sns", "SendGrid"] {
        let reply = post_event(EmailEventSecrets::default(), provider, &[], "{}").await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "provider {provider}");
        assert_eq!(reply.error()?, "unknown email event provider");
    }
    Ok(())
}

#[tokio::test]
async fn email_events_are_refused_with_403_while_nothing_is_saved_to_check_them() -> TestResult {
    let only_username = EmailEventSecrets {
        postmark_basic_username: Some("hooks".to_owned()),
        ..EmailEventSecrets::default()
    };
    let empty_key = EmailEventSecrets {
        sendgrid_verification_key: Some(String::new()),
        ..EmailEventSecrets::default()
    };
    let cases = [
        (EmailEventSecrets::default(), "sendgrid"),
        (empty_key, "sendgrid"),
        (EmailEventSecrets::default(), "mailgun"),
        (EmailEventSecrets::default(), "postmark"),
        (only_username, "postmark"),
        (EmailEventSecrets::default(), "resend"),
        (EmailEventSecrets::default(), "amazon-ses"),
    ];
    for (secrets, provider) in cases {
        let reply = post_event(secrets, provider, &[], "{}").await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "provider {provider}");
        assert_eq!(
            reply.error()?,
            "nothing is saved to check this mail service's events with"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sendgrid_events_signed_with_the_saved_key_are_accepted() -> TestResult {
    let key_pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING)?;
    let verification_key = STANDARD.encode(key_pair.public_key().as_der()?.as_ref());
    let secrets = EmailEventSecrets {
        sendgrid_verification_key: Some(verification_key),
        ..EmailEventSecrets::default()
    };
    let body = r#"[{"email":"a@example.com","event":"delivered"}]"#;
    let timestamp = Utc::now().timestamp().to_string();
    let signature = key_pair.sign(
        &SystemRandom::new(),
        format!("{timestamp}{body}").as_bytes(),
    )?;
    let signature = STANDARD.encode(signature.as_ref());
    let headers = [
        ("x-twilio-email-event-webhook-signature", signature.as_str()),
        ("x-twilio-email-event-webhook-timestamp", timestamp.as_str()),
    ];

    let accepted = post_event(secrets.clone(), "sendgrid", &headers, body).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "sendgrid" })
    );

    let tampered = post_event(
        secrets,
        "sendgrid",
        &headers,
        r#"[{"email":"a@example.com","event":"bounce"}]"#,
    )
    .await?;
    assert_eq!(tampered.status, StatusCode::UNAUTHORIZED);
    assert_eq!(tampered.error()?, "SendGrid ECDSA signature mismatch.");
    Ok(())
}

fn mailgun_body(signing_key: &str, token: &str) -> Result<String, Box<dyn std::error::Error>> {
    let timestamp = Utc::now().timestamp().to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_key.as_bytes())?;
    mac.update(format!("{timestamp}{token}").as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());
    Ok(json!({
        "signature": { "timestamp": timestamp, "token": token, "signature": signature },
        "event-data": { "event": "delivered" }
    })
    .to_string())
}

#[tokio::test]
async fn mailgun_events_are_verified_from_the_signature_in_their_body() -> TestResult {
    let secrets = EmailEventSecrets {
        mailgun_signing_key: Some("mg-signing-key".to_owned()),
        ..EmailEventSecrets::default()
    };

    let signed = post_event(
        secrets.clone(),
        "mailgun",
        &[],
        &mailgun_body("mg-signing-key", "tok-1")?,
    )
    .await?;
    assert_eq!(signed.status, StatusCode::OK);
    assert_eq!(
        signed.json()?,
        json!({ "accepted": true, "provider": "mailgun" })
    );

    let forged = post_event(
        secrets.clone(),
        "mailgun",
        &[],
        &mailgun_body("someone-elses-key", "tok-2")?,
    )
    .await?;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);
    assert_eq!(forged.error()?, "Mailgun signature mismatch.");

    let not_json = post_event(secrets, "mailgun", &[], "event=delivered").await?;
    assert_eq!(not_json.status, StatusCode::BAD_REQUEST);
    assert_eq!(not_json.error()?, "invalid json");
    Ok(())
}

#[tokio::test]
async fn postmark_events_need_the_saved_basic_credentials() -> TestResult {
    let secrets = EmailEventSecrets {
        postmark_basic_username: Some("hooks".to_owned()),
        postmark_basic_password: Some("s3cret".to_owned()),
        ..EmailEventSecrets::default()
    };
    let good = format!("Basic {}", STANDARD.encode("hooks:s3cret"));
    let bad = format!("Basic {}", STANDARD.encode("hooks:guess"));

    let accepted = post_event(
        secrets.clone(),
        "postmark",
        &[("authorization", good.as_str())],
        r#"{"RecordType":"Delivery"}"#,
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);

    let refused = post_event(
        secrets,
        "postmark",
        &[("authorization", bad.as_str())],
        r#"{"RecordType":"Delivery"}"#,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(!refused.error()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn resend_events_are_verified_with_their_svix_signature() -> TestResult {
    let key = b"resend-signing-key-bytes";
    let secrets = EmailEventSecrets {
        resend_webhook_secret: Some(format!("whsec_{}", STANDARD.encode(key))),
        ..EmailEventSecrets::default()
    };
    let body = r#"{"type":"email.delivered"}"#;
    let timestamp = Utc::now().timestamp().to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
    mac.update(format!("msg_1.{timestamp}.{body}").as_bytes());
    let signature = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));

    let accepted = post_event(
        secrets.clone(),
        "resend",
        &[
            ("svix-id", "msg_1"),
            ("svix-timestamp", timestamp.as_str()),
            ("svix-signature", signature.as_str()),
        ],
        body,
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "resend" })
    );

    let unsigned = post_event(secrets, "resend", &[], body).await?;
    assert_eq!(unsigned.status, StatusCode::UNAUTHORIZED);
    assert!(!unsigned.error()?.is_empty());
    Ok(())
}

const SNS_TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:ses-events";
const SNS_CERT_URL: &str =
    "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem";

fn pem(label: &str, der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let lines: Vec<&str> = b64
        .as_bytes()
        .chunks(64)
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// An SNS notification signed (SignatureVersion 2) by `key_pair`.
fn signed_sns_notification(
    key_pair: &RsaKeyPair,
    cert_url: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut message = json!({
        "Type": "Notification",
        "MessageId": "msg-1",
        "TopicArn": SNS_TOPIC,
        "Message": r#"{"eventType":"Delivery"}"#,
        "Timestamp": "2026-12-12T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": cert_url
    });
    let string_to_sign = format!(
        "Message\n{}\nMessageId\nmsg-1\nTimestamp\n2026-12-12T00:00:00.000Z\nTopicArn\n{SNS_TOPIC}\nType\nNotification\n",
        r#"{"eventType":"Delivery"}"#
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        string_to_sign.as_bytes(),
        &mut signature,
    )?;
    message["Signature"] = json!(STANDARD.encode(&signature));
    Ok(message)
}

#[tokio::test]
async fn amazon_ses_events_are_verified_against_the_cached_signing_certificate() -> TestResult {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_pem = pem("PUBLIC KEY", private_key.public_key().as_der()?.as_ref());
    let secrets = EmailEventSecrets {
        sns_allowed_topic_arns: vec![SNS_TOPIC.to_owned()],
        sns_cert_pem_by_url: HashMap::from([(SNS_CERT_URL.to_owned(), public_pem)]),
        ..EmailEventSecrets::default()
    };

    let notification = signed_sns_notification(&key_pair, SNS_CERT_URL)?;
    let accepted = post_event(
        secrets.clone(),
        "amazon-ses",
        &[],
        &notification.to_string(),
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "amazon-ses" })
    );

    let other_cert = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-notcached.pem";
    let uncached = signed_sns_notification(&key_pair, other_cert)?;
    let refused = post_event(secrets.clone(), "amazon-ses", &[], &uncached.to_string()).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.error()?,
        "Failed reading SNS cert: certificate not cached"
    );
    Ok(())
}

#[tokio::test]
async fn amazon_ses_events_that_are_no_json_object_are_refused_as_unsigned() -> TestResult {
    let secrets = EmailEventSecrets {
        sns_allowed_topic_arns: vec![SNS_TOPIC.to_owned()],
        ..EmailEventSecrets::default()
    };
    for body in ["not json", "[1,2]", "\"Notification\""] {
        let reply = post_event(secrets.clone(), "amazon-ses", &[], body).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "body {body}");
        assert_eq!(
            reply.error()?,
            "the message is not signed the way Amazon SNS signs one"
        );
    }
    Ok(())
}
