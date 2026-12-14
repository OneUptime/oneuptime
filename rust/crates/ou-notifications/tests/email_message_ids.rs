//! The id each transport reports for an email it handed over, which the Email Log
//! keeps so a delivery event can find its email (Node's `MailProviderMessageId`).

mod email_support;

use axum::Router;
use email_support::{message, serve, smtp_server, SmtpAnswer, TestResult};
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_notifications::email::{
    HttpMailApi, MailTransport, PostmarkTransport, SendGridTransport, SmtpAuth, SmtpRetries,
    SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use std::time::Duration;

/// An answer naming an id of 270 characters, longer than any kept.
const LONG_ID_ANSWER: &str = concat!(
    "250 queued as ",
    "0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789",
    "0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789",
    "0123456789012345678901234567890123456789012345678901234567890123456789",
    "\r\n"
);

/// The answers of an SMTP server that ends each email with `end`.
macro_rules! ending_with {
    ($end:expr) => {{
        fn answer(cmd: &str) -> &'static str {
            match cmd.split_whitespace().next().unwrap_or("") {
                "DATA" => "354 go ahead\r\n",
                "." => $end,
                "QUIT" => "221 bye\r\n",
                _ => "250 OK\r\n",
            }
        }
        answer as SmtpAnswer
    }};
}

/// The id the SMTP transport reports, and the Message-ID its email was sent with.
async fn smtp_id(
    answer: SmtpAnswer,
) -> Result<(Option<String>, String), Box<dyn std::error::Error>> {
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", answer).await?;
    let transport = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port,
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::None,
        ehlo_domain: "oneuptime.local".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: std::time::Duration::ZERO,
        },
    };
    let id = transport.send_mail(&message("<p>Hi</p>")).await?;
    let sent = lines
        .lock()
        .iter()
        .find_map(|l| l.strip_prefix("Message-ID: ").map(str::to_owned))
        .ok_or("the email has a Message-ID")?;
    Ok((id, sent))
}

#[tokio::test]
async fn an_smtp_answer_naming_the_queued_email_gives_its_id() -> TestResult {
    let (id, _) = smtp_id(ending_with!("250 2.0.0 Ok: Queued as <4Bk7d3QxRZ6q>\r\n")).await?;
    assert_eq!(id.as_deref(), Some("4Bk7d3QxRZ6q"));
    // The first "queued as" with an id after it names the email.
    let (id, _) = smtp_id(ending_with!(
        "250 Message queued as: see queued as\t9F3A\r\n"
    ))
    .await?;
    assert_eq!(id.as_deref(), Some("9F3A"));
    Ok(())
}

#[tokio::test]
async fn an_amazon_ses_smtp_answer_gives_its_message_id() -> TestResult {
    let (id, _) = smtp_id(ending_with!(
        "250 Ok 0100018c1b2c3d4e-1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d-000000\r\n"
    ))
    .await?;
    assert_eq!(
        id.as_deref(),
        Some("0100018c1b2c3d4e-1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d-000000")
    );
    Ok(())
}

#[tokio::test]
async fn an_smtp_answer_without_an_id_leaves_the_message_id_sent() -> TestResult {
    for answer in [
        ending_with!("250 2.0.0 OK\r\n"),
        // "queued as" with nothing after it, or no space before the id.
        ending_with!("250 queued as <>\r\n"),
        ending_with!("250 queued asX1\r\n"),
        // Not Amazon SES's shape: a short or non-hex id.
        ending_with!("250 Ok 0100018c1b2c3d4e-123\r\n"),
        ending_with!("250 Ok 0100018c1b2c3d4z-1a2b3c4d-5e6f-7a8b-9c0d\r\n"),
        ending_with!("250 Ok 0100018c1b2c3d4e_1a2b3c4d-5e6f-7a8b-9c0d\r\n"),
        ending_with!("250 Ok 0100018c1b2\r\n"),
        // An id too long to keep.
        ending_with!(LONG_ID_ANSWER),
    ] {
        let (id, sent) = smtp_id(answer).await?;
        let kept = sent.trim_start_matches('<').trim_end_matches('>');
        assert_eq!(id.as_deref(), Some(kept), "sent {sent}");
        // nodemailer names the sender's domain after the random id.
        assert!(kept.ends_with("@oneuptime.local"), "{kept}");
    }
    Ok(())
}

/// A fake provider answering 200 with `headers` and `body`; returns its origin.
async fn answering(
    headers: HeaderMap,
    body: &'static str,
) -> Result<String, Box<dyn std::error::Error>> {
    let app = Router::new().fallback(move || {
        let headers = headers.clone();
        async move { (StatusCode::OK, headers, body) }
    });
    serve(app).await
}

fn one_attempt() -> HttpMailApi {
    let mut api = HttpMailApi::new(Duration::from_secs(5));
    api.max_attempts = 1;
    api
}

async fn postmark_id(body: &'static str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let postmark = PostmarkTransport {
        server_token: "pm-token".to_owned(),
        base_url: answering(HeaderMap::new(), body).await?,
        api: one_attempt(),
    };
    Ok(postmark.send_mail(&message("<p>Hi</p>")).await?)
}

#[tokio::test]
async fn a_json_answer_id_is_kept_without_angle_brackets_or_not_at_all() -> TestResult {
    assert_eq!(
        postmark_id(r#"{"MessageID":" <pm-1@example.com> "}"#)
            .await?
            .as_deref(),
        Some("pm-1@example.com")
    );
    for body in [
        r#"{"MessageID":"two words"}"#,
        r#"{"MessageID":"<>"}"#,
        r#"{"MessageID":""}"#,
        r#"{"MessageID":42}"#,
        r#"[{"MessageID":"pm-1"}]"#,
        r#"{"ErrorCode":0}"#,
        "accepted",
    ] {
        assert_eq!(postmark_id(body).await?, None, "{body}");
    }
    let long = format!(r#"{{"MessageID":"{}"}}"#, "é".repeat(251));
    assert_eq!(postmark_id(long.leak()).await?, None);
    let longest = format!(r#"{{"MessageID":"{}"}}"#, "é".repeat(250));
    assert_eq!(
        postmark_id(longest.leak())
            .await?
            .map(|id| id.chars().count()),
        Some(250)
    );
    Ok(())
}

#[tokio::test]
async fn a_sendgrid_message_id_header_is_kept_only_when_usable() -> TestResult {
    for (header, expected) in [("<sg-1>", Some("sg-1")), (" ", None)] {
        let mut headers = HeaderMap::new();
        headers.insert("x-message-id", HeaderValue::from_static(header));
        let sendgrid = SendGridTransport {
            api_key: "SG.key".to_owned(),
            base_url: answering(headers, "").await?,
            is_project_config: false,
            api: one_attempt(),
        };
        assert_eq!(
            sendgrid.send_mail(&message("<p>Hi</p>")).await?.as_deref(),
            expected
        );
    }
    Ok(())
}
