//! How each mail API's refusal is explained, retried and flagged, as Node's
//! providers explain it: the fixture is what Node's MailProviders threw for each
//! answer of a local fake service (their retries made instant), and how many
//! requests they made. The Rust transports, sent the same answers, end with the
//! same words, the same retry and image-refusal flags and as many requests.

mod email_support;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use email_support::{serve, TestResult, TINY_PNG_B64};
use hyper::ext::ReasonPhrase;
use ou_markdown::email::EmailInlineImage;
use ou_notifications::email::{
    AmazonSesTransport, EmailError, EmailMessage, HttpMailApi, MailTransport, MailgunRegion,
    MailgunTransport, MicrosoftGraphTransport, PostmarkTransport, ResendTransport,
    SendGridTransport,
};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const BOUND: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    answer: Answer,
    with_image: bool,
    attempts: usize,
    error: Thrown,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Answer {
    status: u16,
    /// The words Node's fake service wrote after the status.
    status_text: String,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thrown {
    message: String,
    status_code: Option<u16>,
    is_retryable: bool,
    retry_after_seconds: Option<u64>,
    refused_inline_images: bool,
}

/// A fake service giving every request `answer`; its origin and request count.
async fn answering(
    answer: Answer,
) -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    let app = Router::new().fallback(move || {
        let answer = answer.clone();
        let counted = Arc::clone(&counted);
        async move {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut headers = HeaderMap::new();
            headers.insert("content-type", HeaderValue::from_static("application/json"));
            for (name, value) in &answer.headers {
                if let (Ok(name), Ok(value)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(value),
                ) {
                    headers.insert(name, value);
                }
            }
            let mut response = (
                StatusCode::from_u16(answer.status).unwrap_or(StatusCode::OK),
                headers,
                answer.body,
            )
                .into_response();
            if let Ok(words) = ReasonPhrase::try_from(answer.status_text.into_bytes()) {
                response.extensions_mut().insert(words);
            }
            response
        }
    });
    Ok((serve(app).await?, hits))
}

/// The email Node's providers were handed: with its inline image or without.
fn message(with_image: bool) -> EmailMessage {
    let mut email = EmailMessage {
        to: "jane@acme.test".to_owned(),
        cc: Vec::new(),
        from_email: "notifications@oneuptime.test".to_owned(),
        from_name: Some("OneUptime".to_owned()),
        reply_to: None,
        subject: "Refused".to_owned(),
        html: "<p>Plain</p>".to_owned(),
        text: None,
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    };
    if with_image {
        email.html = "<p>Chart</p><img src=\"cid:chart@oneuptime\">".to_owned();
        email.inline_images.push(EmailInlineImage {
            content_id: "chart@oneuptime".to_owned(),
            file_name: "chart.png".to_owned(),
            mime_type: "image/png".to_owned(),
            base64: TINY_PNG_B64.to_owned(),
            byte_length: 68,
        });
    }
    email
}

/// The engine as Node's runs here: four attempts, no wait between them.
fn instant() -> HttpMailApi {
    let mut api = HttpMailApi::new(Duration::from_secs(10));
    api.base_delay = Duration::ZERO;
    api.max_retry_wait = Duration::ZERO;
    api
}

fn transport(provider: &str, base_url: String) -> Result<Box<dyn MailTransport>, String> {
    Ok(match provider {
        "amazon_ses" => Box::new(AmazonSesTransport {
            region: "eu-west-1".to_owned(),
            access_key_id: "fixture-access-key-id".to_owned(),
            secret_access_key: "fixture-secret-access-key".to_owned(),
            session_token: None,
            base_url: Some(base_url),
            api: instant(),
        }),
        "microsoft_graph" => Box::new(MicrosoftGraphTransport {
            access_token: "fixture-graph-token".to_owned(),
            oauth: None,
            base_url,
            api: instant(),
        }),
        "mailgun" => Box::new(MailgunTransport {
            domain: "mg.acme.test".to_owned(),
            api_key: "fixture-mailgun-key".to_owned(),
            region: MailgunRegion::Eu,
            base_url,
            api: instant(),
        }),
        "postmark" => Box::new(PostmarkTransport {
            server_token: "fixture-postmark-token".to_owned(),
            base_url,
            api: instant(),
        }),
        "resend" => Box::new(ResendTransport {
            api_key: "fixture-resend-key".to_owned(),
            base_url,
            api: instant(),
        }),
        "sendgrid" | "sendgrid_server" => Box::new(SendGridTransport {
            api_key: concat!("SG", ".fixture-sendgrid-key").to_owned(),
            base_url,
            is_project_config: provider == "sendgrid",
            api: instant(),
        }),
        other => return Err(format!("no transport for {other}")),
    })
}

#[tokio::test]
async fn every_refusal_is_explained_retried_and_flagged_as_node_does() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/refusals.json"
    );
    let fixture: HashMap<String, Vec<Case>> =
        serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(fixture.len(), 7);
    let mut mismatches: Vec<String> = Vec::new();
    for (provider, cases) in &fixture {
        for case in cases {
            let (origin, hits) = answering(case.answer.clone()).await?;
            let transport = transport(provider, origin)?;
            let sent =
                tokio::time::timeout(BOUND, transport.send_mail(&message(case.with_image))).await?;
            let what = format!("{provider} {} {}", case.answer.status, case.answer.body);
            let Err(EmailError::Provider {
                status_code,
                message,
                is_retryable,
                retry_after_secs,
                refused_inline_images,
                ..
            }) = sent
            else {
                mismatches.push(format!("{what}: {sent:?}"));
                continue;
            };
            let node = &case.error;
            let same = message == node.message
                && is_retryable == node.is_retryable
                && retry_after_secs == node.retry_after_seconds
                && refused_inline_images == node.refused_inline_images
                && node
                    .status_code
                    .is_none_or(|code| status_code == Some(code))
                && hits.load(Ordering::SeqCst) == case.attempts;
            if !same {
                mismatches.push(format!(
                    "{what}:\n  rust: {message:?} retry={is_retryable} after={retry_after_secs:?} images={refused_inline_images} status={status_code:?} attempts={}\n  node: {:?} retry={} after={:?} images={} status={:?} attempts={}",
                    hits.load(Ordering::SeqCst),
                    node.message,
                    node.is_retryable,
                    node.retry_after_seconds,
                    node.refused_inline_images,
                    node.status_code,
                    case.attempts
                ));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    Ok(())
}
