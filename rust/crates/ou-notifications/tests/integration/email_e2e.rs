use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_cache::LocalCacheBackend;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_markdown::email::{EmailInlineImage, EmailOwnImage};
use ou_notifications::aws_sign_in::AwsSignIn;
use ou_notifications::aws_sts::AwsCredentials;
use ou_notifications::email::{
    build_mime_message, format_mailbox, send_even_without_images, sign_aws_sigv4, sns_signing_key,
    verify_mailgun_event, verify_postmark_event, verify_resend_event, verify_sendgrid_event,
    AmazonSesTransport, EmailError, EmailFileAttachment, EmailMessage, HttpMailApi,
    InlineImageRefusal, MailTransport, MailgunTransport, MicrosoftGraphTransport,
    PostmarkTransport, ResendTransport, SendGridTransport, SmtpAuth, SmtpOAuthConfig,
    SmtpOAuthGrant, SmtpOAuthService, SmtpRetries, SmtpSessionPool, SmtpTimeouts, SmtpTlsMode,
    SmtpTransport, SnsMessage,
};
use ou_notifications::email_service::{MailTransports, ProviderMailTransports};
use ou_notifications::email_settings::{EmailServer, MailTransportType};
use ou_notifications::smtp_egress::EgressPolicy;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn sample_message(html: &str) -> EmailMessage {
    EmailMessage {
        to: "alice@example.com".to_owned(),
        cc: Vec::new(),
        from_email: "alerts@oneuptime.local".to_owned(),
        from_name: Some("OneUptime Alerts".to_owned()),
        reply_to: Some("support@oneuptime.local".to_owned()),
        subject: "Incident #42: Database latency".to_owned(),
        html: html.to_owned(),
        text: None,
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::from([("X-Custom".to_owned(), "val\r\nInjected: bad".to_owned())]),
        idempotency_key: Some("idem-42".to_owned()),
    }
}

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len <= 0xFF {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, (len & 0xFF) as u8]
    }
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + body.len());
    out.push(tag);
    out.extend_from_slice(&der_len(body.len()));
    out.extend_from_slice(body);
    out
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let mut lines = Vec::new();
    for chunk in b64.as_bytes().chunks(64) {
        lines.push(String::from_utf8_lossy(chunk).into_owned());
    }
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// Build a minimal DER X.509 certificate wrapping an RSA SPKI so `extract_x509_cert_public_key_bitstring` parses it.
fn build_minimal_x509_cert_pem(rsa_spki_der: &[u8]) -> String {
    let mut tbs = Vec::new();
    // [0] version v3 (optional)
    tbs.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x02, &[2])));
    // serialNumber
    tbs.extend_from_slice(&der_tlv(0x02, &[1]));
    // signature AlgorithmIdentifier (empty SEQ)
    tbs.extend_from_slice(&der_tlv(0x30, &[]));
    // issuer
    tbs.extend_from_slice(&der_tlv(0x30, &[]));
    // validity
    tbs.extend_from_slice(&der_tlv(0x30, &[]));
    // subject
    tbs.extend_from_slice(&der_tlv(0x30, &[]));
    // subjectPublicKeyInfo (already a DER SEQUENCE)
    tbs.extend_from_slice(rsa_spki_der);
    let tbs_seq = der_tlv(0x30, &tbs);

    let mut cert_body = Vec::new();
    cert_body.extend_from_slice(&tbs_seq);
    cert_body.extend_from_slice(&der_tlv(0x30, &[]));
    cert_body.extend_from_slice(&der_tlv(0x03, &[0x00, 0x01]));
    let cert_der = der_tlv(0x30, &cert_body);
    pem_encode("CERTIFICATE", &cert_der)
}

/// Build SPKI DER for an uncompressed P-256 EC public key point.
fn build_ec_p256_spki_der(pub_point: &[u8]) -> Vec<u8> {
    // OID 1.2.840.10045.2.1 (id-ecPublicKey) + OID 1.2.840.10045.3.1.7 (prime256v1)
    let alg = der_tlv(
        0x30,
        &[
            0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48,
            0xCE, 0x3D, 0x03, 0x01, 0x07,
        ],
    );
    let mut bit_body = Vec::with_capacity(1 + pub_point.len());
    bit_body.push(0x00);
    bit_body.extend_from_slice(pub_point);
    let bit_str = der_tlv(0x03, &bit_body);
    let mut seq = Vec::new();
    seq.extend_from_slice(&alg);
    seq.extend_from_slice(&bit_str);
    der_tlv(0x30, &seq)
}

#[test]
fn inline_image_refusal_matchers_all_seven_providers() {
    // SendGrid
    assert!(InlineImageRefusal::is_sendgrid_refusal(Some(413), &[]));
    assert!(InlineImageRefusal::is_sendgrid_refusal(
        Some(400),
        &["attachments.0.content_id".to_owned()]
    ));
    assert!(!InlineImageRefusal::is_sendgrid_refusal(
        Some(401),
        &["authorization".to_owned()]
    ));

    // Microsoft Graph
    assert!(InlineImageRefusal::is_microsoft_graph_refusal(
        413,
        "RequestBodyTooLarge"
    ));
    assert!(InlineImageRefusal::is_microsoft_graph_refusal(
        400,
        "ErrorMessageSizeExceeded for inline attachment"
    ));
    assert!(!InlineImageRefusal::is_microsoft_graph_refusal(
        403,
        "ErrorAccessDenied"
    ));

    // Amazon SES
    assert!(InlineImageRefusal::is_amazon_ses_refusal(
        400,
        "MessageRejected",
        "Message length exceeds maximum size"
    ));
    assert!(!InlineImageRefusal::is_amazon_ses_refusal(
        400,
        "MessageRejected",
        "Email address is not verified"
    ));

    // Mailgun
    assert!(InlineImageRefusal::is_mailgun_refusal(
        413,
        "Payload too large"
    ));
    assert!(InlineImageRefusal::is_mailgun_refusal(
        400,
        "inline attachment exceeds size limit"
    ));
    assert!(!InlineImageRefusal::is_mailgun_refusal(401, "Forbidden"));

    // Postmark
    assert!(InlineImageRefusal::is_postmark_refusal(
        413,
        None,
        "Too large"
    ));
    assert!(InlineImageRefusal::is_postmark_refusal(
        422,
        Some(300),
        "Attachment content exceeds limit"
    ));
    assert!(!InlineImageRefusal::is_postmark_refusal(
        422,
        Some(406),
        "Inactive recipient"
    ));

    // Resend
    assert!(InlineImageRefusal::is_resend_refusal(
        413,
        "payload_too_large",
        "too big"
    ));
    assert!(InlineImageRefusal::is_resend_refusal(
        422,
        "validation_error",
        "attachment content_id rejected"
    ));
    assert!(!InlineImageRefusal::is_resend_refusal(
        429,
        "daily_quota_exceeded",
        "Daily quota"
    ));

    // SMTP RFC 3463
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 5.3.4 Message size exceeds fixed maximum"
    ));
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 5.2.3 Message too big"
    ));
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(554),
        "554 5.6.1 MIME media not supported"
    ));
    assert!(InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 Message exceeds maximum fixed size"
    ));
    // 5.2.2 is mailbox full — NOT an inline-image refusal!
    assert!(!InlineImageRefusal::is_smtp_refusal(
        Some(552),
        "552 5.2.2 Mailbox full"
    ));
    assert!(!InlineImageRefusal::is_smtp_refusal(
        Some(550),
        "550 5.1.1 User unknown"
    ));
}

#[test]
fn mime_builder_and_mailbox_formatting() {
    assert_eq!(
        format_mailbox("a@b.com", Some("Alice \"Dev\"")),
        "\"Alice \\\"Dev\\\"\" <a@b.com>"
    );
    assert_eq!(format_mailbox("a@b.com", None), "a@b.com");
    assert_eq!(format_mailbox("a@b.com", Some("   ")), "a@b.com");

    let mut msg = sample_message("<p>Hi <img src=\"cid:pic1@oneuptime\"></p>");
    msg.inline_images.push(EmailInlineImage {
        content_id: "pic1@oneuptime".to_owned(),
        file_name: "pic1.png".to_owned(),
        mime_type: "image/png".to_owned(),
        base64: TINY_PNG_B64.to_owned(),
        byte_length: 68,
    });
    msg.attachments.push(EmailFileAttachment {
        file_name: "report.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        base64: STANDARD.encode("hello report"),
    });
    let mime = build_mime_message(&msg);
    assert!(mime.contains("multipart/mixed"));
    assert!(mime.contains("multipart/related"));
    assert!(mime.contains("multipart/alternative"));
    assert!(mime.contains("Content-ID: <pic1@oneuptime>"));
    assert!(mime.contains("report.txt"));
    assert!(!mime.contains("\r\nInjected:"));
    assert!(!mime.contains("\nInjected:"));
}

#[derive(Debug)]
struct MockRefusingTransport {
    attempts: AtomicUsize,
    refuse_images: bool,
    fail_hard: bool,
}

#[async_trait::async_trait]
impl MailTransport for MockRefusingTransport {
    fn provider_name(&self) -> &'static str {
        "MockMail"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let n = self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_hard {
            return Err(EmailError::Provider {
                provider: "MockMail".to_owned(),
                status_code: Some(401),
                message: "invalid api key".to_owned(),
                is_retryable: false,
                retry_after_secs: None,
                refused_inline_images: false,
            });
        }
        if self.refuse_images && n == 0 && !message.inline_images.is_empty() {
            return Err(EmailError::Provider {
                provider: "MockMail".to_owned(),
                status_code: Some(413),
                message: "inline attachment too large".to_owned(),
                is_retryable: false,
                retry_after_secs: None,
                refused_inline_images: true,
            });
        }
        Ok(Some(format!("msg-{n}")))
    }
}

#[tokio::test]
async fn an_email_refused_for_its_images_is_sent_again_without_them() -> TestResult {
    let html_with_img = format!("<p>Alert</p><img src=\"data:image/png;base64,{TINY_PNG_B64}\">");
    let msg = sample_message(&html_with_img);
    let carried = vec![EmailOwnImage {
        data_uri: format!("data:image/png;base64,{TINY_PNG_B64}"),
        file_name: "logo.png".to_owned(),
    }];

    // Refuses inline images on attempt 1 -> strips user images and succeeds on attempt 2.
    let transport = MockRefusingTransport {
        attempts: AtomicUsize::new(0),
        refuse_images: true,
        fail_hard: false,
    };
    let res = send_even_without_images(&transport, &msg, &carried).await?;
    assert!(res.sent_without_images);
    assert_eq!(transport.attempts.load(Ordering::SeqCst), 2);

    // Non-image error does NOT retry.
    let hard_fail = MockRefusingTransport {
        attempts: AtomicUsize::new(0),
        refuse_images: false,
        fail_hard: true,
    };
    assert!(send_even_without_images(&hard_fail, &msg, &[])
        .await
        .is_err());
    assert_eq!(hard_fail.attempts.load(Ordering::SeqCst), 1);

    Ok(())
}

#[tokio::test]
async fn http_mail_api_retries_and_secret_scrubbing() -> TestResult {
    assert_eq!(
        HttpMailApi::scrub_secrets("token=super-secret-key failed", &["super-secret-key"]),
        "token=[redacted] failed"
    );
    let slot = HttpMailApi::slot_key("Resend", Some("cfg-1"), "re_secret");
    assert_eq!(slot.len(), 64);
    assert!(!slot.contains("re_secret"));

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let app = Router::new().route(
        "/flaky",
        post(move || {
            let h = Arc::clone(&hits_clone);
            async move {
                let n = h.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "0")],
                        "rate limited re_secret_123",
                    )
                } else if n == 1 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("retry-after", "0")],
                        "busy",
                    )
                } else {
                    (StatusCode::OK, [("retry-after", "0")], "ok-id")
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let api = HttpMailApi::new(Duration::from_secs(5));
    let url = format!("http://{addr}/flaky");
    let res = api
        .send(
            "TestProvider",
            "slot-1",
            &url,
            HeaderMap::new(),
            b"{}".to_vec(),
            &["re_secret_123"],
            |answer| {
                let (status, body) = (answer.status, answer.body);
                if status.is_success() {
                    Ok(body.to_owned())
                } else {
                    Err(EmailError::Provider {
                        provider: "TestProvider".to_owned(),
                        status_code: Some(status.as_u16()),
                        message: body.to_owned(),
                        is_retryable: status.as_u16() == 429 || status.is_server_error(),
                        retry_after_secs: Some(0),
                        refused_inline_images: false,
                    })
                }
            },
        )
        .await?;
    assert_eq!(res, "ok-id");
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    Ok(())
}

#[tokio::test]
async fn all_six_http_mail_transports_against_local_mock_servers() -> TestResult {
    let app = Router::new()
        // Amazon SES v2
        .route(
            "/v2/email/outbound-emails",
            post(|headers: HeaderMap, body: Bytes| async move {
                let has_sig = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| s.starts_with("AWS4-HMAC-SHA256 "));
                let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                // Node sends SES v2 the Simple content, its parts as JSON.
                if has_sig && parsed.get("Content").and_then(|c| c.get("Simple")).is_some() {
                    (StatusCode::OK, Json(json!({ "MessageId": "ses-msg-1" })))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({ "message": "bad sig" })))
                }
            }),
        )
        // Microsoft Graph
        .route(
            "/v1.0/users/{from}/sendMail",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let auth_ok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer graph-tok");
                if auth_ok && body.get("message").is_some() {
                    (StatusCode::ACCEPTED, Json(json!({})))
                } else {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": { "code": "ErrorMessageSizeExceeded", "message": "too big" } })),
                    )
                }
            }),
        )
        // Mailgun
        .route(
            "/v3/{domain}/messages.mime",
            post(|headers: HeaderMap, _body: Bytes| async move {
                let auth_ok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| s.starts_with("Basic "));
                if auth_ok {
                    (StatusCode::OK, Json(json!({ "id": "<mg-1@example.com>" })))
                } else {
                    (StatusCode::UNAUTHORIZED, Json(json!({ "message": "bad auth" })))
                }
            }),
        )
        // Postmark
        .route(
            "/email",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let tok_ok = headers
                    .get("x-postmark-server-token")
                    .and_then(|v| v.to_str().ok())
                    == Some("pm-token");
                if tok_ok && body.get("HtmlBody").is_some() {
                    (StatusCode::OK, Json(json!({ "MessageID": "pm-msg-1" })))
                } else {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "ErrorCode": 300, "Message": "Attachment invalid" })),
                    )
                }
            }),
        )
        // Resend
        .route(
            "/emails",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let tok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if tok == "Bearer re-quota" {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "name": "daily_quota_exceeded", "message": "Daily limit reached" })),
                    );
                }
                if tok == "Bearer re-ok" && headers.contains_key("idempotency-key") && body.get("html").is_some() {
                    (StatusCode::OK, Json(json!({ "id": "re-msg-1" })))
                } else {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "name": "validation_error", "message": "attachment invalid" })),
                    )
                }
            }),
        )
        // SendGrid
        .route(
            "/v3/mail/send",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let tok_ok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer sg-key");
                if tok_ok && body.get("personalizations").is_some() {
                    (
                        StatusCode::ACCEPTED,
                        [("x-message-id", "sg-msg-1")],
                        Json(json!({})),
                    )
                } else {
                    (
                        StatusCode::BAD_REQUEST,
                        [("x-message-id", "")],
                        Json(json!({ "errors": [{ "field": "attachments.0.content_id", "message": "bad cid" }] })),
                    )
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let mut msg = sample_message("<p>Hello <img src=\"cid:img1@oneuptime\"></p>");
    msg.inline_images.push(EmailInlineImage {
        content_id: "img1@oneuptime".to_owned(),
        file_name: "img1.png".to_owned(),
        mime_type: "image/png".to_owned(),
        base64: TINY_PNG_B64.to_owned(),
        byte_length: 68,
    });
    msg.attachments.push(EmailFileAttachment {
        file_name: "note.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        base64: STANDARD.encode("note"),
    });

    // Verify SigV4 helper directly too.
    let sig_headers = sign_aws_sigv4(
        "POST",
        "https://email.us-east-1.amazonaws.com/v2/email/outbound-emails",
        "us-east-1",
        "ses",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        Some("session-tok"),
        b"{}",
        Utc::now(),
    )?;
    assert!(sig_headers.contains_key("authorization"));
    assert!(sig_headers.contains_key("x-amz-security-token"));

    // 1. Amazon SES
    let ses = AmazonSesTransport {
        region: "us-east-1".to_owned(),
        sign_in: AwsSignIn::AccessKey(AwsCredentials {
            access_key_id: "AKIA123".to_owned(),
            secret_access_key: "SECRET123".to_owned(),
            session_token: Some("TOK123".to_owned()),
            expires_at: None,
        }),
        base_url: Some(base.clone()),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_ses = ses.send_mail(&msg).await?;
    assert_eq!(r_ses.as_deref(), Some("ses-msg-1"));

    // 2. Microsoft Graph
    let graph = MicrosoftGraphTransport {
        access_token: "graph-tok".to_owned(),
        oauth: None,
        base_url: base.clone(),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_graph = graph.send_mail(&msg).await?;
    assert!(r_graph.is_none());

    // 3. Mailgun
    let mg = MailgunTransport {
        api_key: "mg-secret".to_owned(),
        domain: "mg.example.com".to_owned(),
        region: ou_notifications::email::MailgunRegion::Us,
        base_url: base.clone(),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_mg = mg.send_mail(&msg).await?;
    // Kept without its angle brackets, as Node keeps a Message-ID.
    assert_eq!(r_mg.as_deref(), Some("mg-1@example.com"));

    // 4. Postmark
    let pm = PostmarkTransport {
        server_token: "pm-token".to_owned(),
        base_url: base.clone(),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_pm = pm.send_mail(&msg).await?;
    assert_eq!(r_pm.as_deref(), Some("pm-msg-1"));

    // 5. Resend (success + non-retryable quota error)
    let re = ResendTransport {
        api_key: "re-ok".to_owned(),
        base_url: base.clone(),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_re = re.send_mail(&msg).await?;
    assert_eq!(r_re.as_deref(), Some("re-msg-1"));

    let re_quota = ResendTransport {
        api_key: "re-quota".to_owned(),
        base_url: base.clone(),
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let err_quota = re_quota.send_mail(&msg).await;
    assert!(matches!(
        err_quota,
        Err(EmailError::Provider {
            is_retryable: false,
            ..
        })
    ));

    // 6. SendGrid (success + image refusal error)
    let sg = SendGridTransport {
        api_key: "sg-key".to_owned(),
        base_url: base.clone(),
        is_project_config: false,
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let r_sg = sg.send_mail(&msg).await?;
    assert_eq!(r_sg.as_deref(), Some("sg-msg-1"));

    let sg_bad = SendGridTransport {
        api_key: "wrong-key".to_owned(),
        base_url: base,
        is_project_config: false,
        api: HttpMailApi::new(Duration::from_secs(5)),
    };
    let err_sg = sg_bad.send_mail(&msg).await;
    assert!(matches!(
        err_sg,
        Err(EmailError::Provider {
            refused_inline_images: true,
            ..
        })
    ));
    Ok(())
}

async fn spawn_mock_smtp_server(
    refuse_first_data: bool,
) -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let count = Arc::new(AtomicUsize::new(0));

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let c = Arc::clone(&count);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let _ = write_half.write_all(b"220 mock.smtp ESMTP ready\r\n").await;
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let cmd = line.trim().to_owned();
                    line.clear();
                    if cmd.starts_with("EHLO") || cmd.starts_with("HELO") {
                        let _ = write_half
                            .write_all(b"250-mock.smtp\r\n250 AUTH PLAIN XOAUTH2\r\n")
                            .await;
                    } else if cmd.starts_with("AUTH ") {
                        let _ = write_half
                            .write_all(b"235 2.7.0 Authentication successful\r\n")
                            .await;
                    } else if cmd.starts_with("MAIL FROM:") || cmd.starts_with("RCPT TO:") {
                        let _ = write_half.write_all(b"250 2.1.0 OK\r\n").await;
                    } else if cmd == "DATA" {
                        let _ = write_half
                            .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                            .await;
                        let mut data_line = String::new();
                        while let Ok(dn) = reader.read_line(&mut data_line).await {
                            if dn == 0 || data_line == ".\r\n" || data_line == ".\n" {
                                break;
                            }
                            data_line.clear();
                        }
                        let idx = c.fetch_add(1, Ordering::SeqCst);
                        if refuse_first_data && idx == 0 {
                            let _ = write_half
                                .write_all(b"552 5.3.4 Message size exceeds fixed maximum\r\n")
                                .await;
                        } else {
                            let _ = write_half
                                .write_all(b"250 2.0.0 Queued as smtp-ok-1\r\n")
                                .await;
                        }
                    } else if cmd == "QUIT" {
                        let _ = write_half.write_all(b"221 2.0.0 Bye\r\n").await;
                        break;
                    } else {
                        let _ = write_half.write_all(b"500 Unknown command\r\n").await;
                    }
                }
            });
        }
    });
    Ok(port)
}

#[tokio::test]
async fn smtp_transport_plain_xoauth2_and_image_refusal_fallback() -> TestResult {
    // 1. Mock OAuth2 token server for client_credentials & jwt-bearer RS256.
    let token_hits = Arc::new(AtomicUsize::new(0));
    let th = Arc::clone(&token_hits);
    let oauth_app = Router::new().route(
        "/oauth/token",
        post(move |body: Bytes| {
            let h = Arc::clone(&th);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                let txt = String::from_utf8_lossy(&body);
                if txt.contains("grant_type=") {
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "oauth-tok-1", "expires_in": 3600 })),
                    )
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid" })))
                }
            }
        }),
    );
    let oauth_listener = TcpListener::bind("127.0.0.1:0").await?;
    let oauth_addr = oauth_listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(oauth_listener, oauth_app).await;
    });

    let cache = Arc::new(LocalCacheBackend::new(100));
    let oauth_svc = SmtpOAuthService::new(cache).with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });

    // Client credentials grant + cache hit check
    let cc_cfg = SmtpOAuthConfig {
        token_url: format!("http://{oauth_addr}/oauth/token"),
        client_id: "cid-1".to_owned(),
        scope: "https://outlook.office365.com/.default".to_owned(),
        grant: SmtpOAuthGrant::ClientCredentials {
            client_secret: "csec-1".to_owned(),
        },
    };
    let tok1 = oauth_svc.get_access_token(&cc_cfg).await?;
    let tok2 = oauth_svc.get_access_token(&cc_cfg).await?;
    assert_eq!(tok1, "oauth-tok-1");
    assert_eq!(tok2, "oauth-tok-1");
    assert_eq!(token_hits.load(Ordering::SeqCst), 1);

    // JWT-Bearer RS256 grant with generated RSA-2048 keypair
    let rsa_priv = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let pkcs8_der = rsa_priv.as_der()?;
    let private_pem = pem_encode("PRIVATE KEY", pkcs8_der.as_ref());
    let jwt_cfg = SmtpOAuthConfig {
        token_url: format!("http://{oauth_addr}/oauth/token"),
        client_id: "svc@project.iam.gserviceaccount.com".to_owned(),
        scope: "https://mail.google.com/".to_owned(),
        grant: SmtpOAuthGrant::JwtBearer {
            private_key_pem: private_pem,
            subject: Some("alerts@example.com".to_owned()),
        },
    };
    let tok_jwt = oauth_svc.get_access_token(&jwt_cfg).await?;
    assert_eq!(tok_jwt, "oauth-tok-1");
    assert_eq!(token_hits.load(Ordering::SeqCst), 2);

    // 2. Mock SMTP server accepting AUTH PLAIN & AUTH XOAUTH2 + refusing oversized inline image once.
    let smtp_port = spawn_mock_smtp_server(true).await?;

    let smtp_plain = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port: smtp_port,
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::Plain {
            username: "user".to_owned(),
            password: "pass".to_owned(),
        },
        ehlo_domain: "oneuptime.local".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: Duration::ZERO,
        },
    };
    let img_html = format!("<p>Hi</p><img src=\"data:image/png;base64,{TINY_PNG_B64}\">");
    let res = send_even_without_images(&smtp_plain, &sample_message(&img_html), &[]).await?;
    assert!(res.sent_without_images);

    // AUTH XOAUTH2 send
    let smtp_oauth = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port: smtp_port,
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::XOAuth2 {
            username: "alerts@example.com".to_owned(),
            access_token: None,
            oauth_config: Some(cc_cfg),
        },
        ehlo_domain: "oneuptime.local".to_owned(),
        oauth_service: Some(oauth_svc),
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: Duration::ZERO,
        },
    };
    let _res2 = smtp_oauth
        .send_mail(&sample_message("<p>OAuth</p>"))
        .await?;
    Ok(())
}

#[test]
fn all_five_email_delivery_event_webhook_verifiers() -> TestResult {
    let rng = SystemRandom::new();

    // 1. SendGrid ECDSA P-256 SHA-256
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())?;
    let spki_der = build_ec_p256_spki_der(kp.public_key().as_ref());
    let sg_pem = pem_encode("PUBLIC KEY", &spki_der);
    let sg_b64_key = STANDARD.encode(&spki_der);
    let ts = "1700000000";
    let sg_now = 1_700_000_000i64;
    let body = r#"[{"event":"bounce","email":"x@example.com"}]"#;
    let payload = format!("{ts}{body}");
    let sig = kp.sign(&rng, payload.as_bytes())?;
    let sig_b64 = STANDARD.encode(sig.as_ref());

    assert!(verify_sendgrid_event(&sg_pem, Some(&sig_b64), Some(ts), body, sg_now).verified);
    assert!(verify_sendgrid_event(&sg_b64_key, Some(&sig_b64), Some(ts), body, sg_now).verified);
    assert!(!verify_sendgrid_event(&sg_pem, Some(&sig_b64), Some(ts), "tampered", sg_now).verified);
    assert!(!verify_sendgrid_event(&sg_pem, None, Some(ts), body, sg_now).verified);
    assert!(!verify_sendgrid_event("", Some(&sig_b64), Some(ts), body, sg_now).verified);
    assert!(!verify_sendgrid_event(&sg_pem, Some(&sig_b64), Some(ts), body, sg_now + 301).verified);

    // 2. Mailgun HMAC-SHA256
    let mg_key = "mg-signing-key";
    let mg_ts = "1700000001";
    let mg_tok = "tok-abc";
    let mut mac = Hmac::<Sha256>::new_from_slice(mg_key.as_bytes())?;
    mac.update(format!("{mg_ts}{mg_tok}").as_bytes());
    let mg_sig = hex::encode(mac.finalize().into_bytes());
    let mg_body = json!({
        "signature": { "timestamp": mg_ts, "token": mg_tok, "signature": mg_sig }
    });
    assert!(verify_mailgun_event(mg_key, &mg_body, sg_now).verified);
    assert!(!verify_mailgun_event("wrong-key", &mg_body, sg_now).verified);
    assert!(!verify_mailgun_event(mg_key, &json!({}), sg_now).verified);
    assert!(!verify_mailgun_event(mg_key, &mg_body, sg_now + 302).verified);

    // 3. Postmark constant-time Basic Auth
    let pm_auth = format!("Basic {}", STANDARD.encode("pmuser:pmpass"));
    assert!(verify_postmark_event("pmuser", "pmpass", Some(&pm_auth)).verified);
    assert!(!verify_postmark_event("pmuser", "wrong", Some(&pm_auth)).verified);
    assert!(!verify_postmark_event("pmuser", "pmpass", None).verified);
    assert!(!verify_postmark_event("pmuser", "pmpass", Some("Bearer nope")).verified);

    // 4. Resend / Svix (`whsec_`)
    let raw_secret = b"0123456789abcdef0123456789abcdef";
    let whsec = format!("whsec_{}", STANDARD.encode(raw_secret));
    let now = 1_700_000_000i64;
    let svix_id = "msg_123";
    let svix_ts = now.to_string();
    let svix_body = br#"{"type":"email.bounced"}"#;
    let mut smac = Hmac::<Sha256>::new_from_slice(raw_secret)?;
    smac.update(format!("{svix_id}.{svix_ts}.").as_bytes());
    smac.update(svix_body);
    let svix_sig = format!("v1,{}", STANDARD.encode(smac.finalize().into_bytes()));
    assert!(verify_resend_event(&whsec, svix_id, &svix_ts, &svix_sig, svix_body, now).verified);
    assert!(
        !verify_resend_event(&whsec, svix_id, &svix_ts, &svix_sig, svix_body, now + 999).verified
    );

    // 5. Amazon SES / SNS (RSA-SHA256 v2 AND RSA-SHA1 v1 + SubscribeURL host guard)
    let rsa_priv = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let rsa_pkcs8 = rsa_priv.as_der()?;
    let rsa_kp = RsaKeyPair::from_pkcs8(rsa_pkcs8.as_ref())?;
    let rsa_spki = rsa_priv.public_key().as_der()?;
    let cert_pem = build_minimal_x509_cert_pem(rsa_spki.as_ref());
    let cert_url = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem";
    let topic_arn = "arn:aws:sns:us-east-1:123456789012:oneuptime-ses-events";
    let key = sns_signing_key(&cert_pem).ok_or("no key in the certificate")?;
    let is_taken = |message: &Value, topic: &str| {
        let read = SnsMessage::read(message, &[topic.to_owned()]);
        read.is_ok_and(|message| message.is_signed_with(&key))
    };

    let mut sns_v2 = json!({
        "Type": "Notification",
        "MessageId": "m-1",
        "TopicArn": topic_arn,
        "Subject": "SES Bounce",
        "Message": "{\"notificationType\":\"Bounce\"}",
        "Timestamp": "2026-01-01T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": cert_url,
    });
    let canon_v2 = ou_notifications::email::sns_canonical_string_to_sign(&sns_v2)
        .ok_or("canonical v2 failed")?;
    let mut sig_buf = vec![0u8; rsa_kp.public_modulus_len()];
    rsa_kp.sign(&RSA_PKCS1_SHA256, &rng, canon_v2.as_bytes(), &mut sig_buf)?;
    if let Some(obj) = sns_v2.as_object_mut() {
        obj.insert(
            "Signature".to_owned(),
            Value::String(STANDARD.encode(&sig_buf)),
        );
    }
    assert!(is_taken(&sns_v2, topic_arn));
    // Reject unallowlisted topic ARN
    assert!(!is_taken(&sns_v2, "arn:aws:sns:us-east-1:000:other"));

    // SubscriptionConfirmation with RSA-SHA256 v2 + SubscribeURL host check
    let mut sns_sub = json!({
        "Type": "SubscriptionConfirmation",
        "MessageId": "m-2",
        "TopicArn": topic_arn,
        "Message": "Confirm subscription",
        "SubscribeURL": format!(
            "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription&TopicArn={topic_arn}&Token=t1"
        ),
        "Token": "t1",
        "Timestamp": "2026-01-01T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": cert_url,
    });
    let canon_sub = ou_notifications::email::sns_canonical_string_to_sign(&sns_sub)
        .ok_or("canonical sub failed")?;
    let mut sig_buf1 = vec![0u8; rsa_kp.public_modulus_len()];
    rsa_kp.sign(&RSA_PKCS1_SHA256, &rng, canon_sub.as_bytes(), &mut sig_buf1)?;
    if let Some(obj) = sns_sub.as_object_mut() {
        obj.insert(
            "Signature".to_owned(),
            Value::String(STANDARD.encode(&sig_buf1)),
        );
    }
    assert!(is_taken(&sns_sub, topic_arn));

    // SignatureVersion "1" path executes SHA-1 verifier cleanly (rejecting mismatched sig)
    let mut sns_v1_bad = sns_sub.clone();
    if let Some(obj) = sns_v1_bad.as_object_mut() {
        obj.insert("SignatureVersion".to_owned(), Value::String("1".to_owned()));
    }
    assert!(!is_taken(&sns_v1_bad, topic_arn));

    // Reject forged SubscribeURL host
    let mut bad_sub = sns_sub.clone();
    if let Some(obj) = bad_sub.as_object_mut() {
        obj.insert(
            "SubscribeURL".to_owned(),
            Value::String("https://evil.example.com/steal".to_owned()),
        );
    }
    assert!(!is_taken(&bad_sub, topic_arn));

    // Reject forged SigningCertURL
    assert!(!ou_notifications::email::is_valid_sns_signing_cert_url(
        "https://sns.us-east-1.evil.com/cert.pem"
    ));
    assert!(!ou_notifications::email::is_valid_sns_signing_cert_url(
        "http://sns.us-east-1.amazonaws.com/cert.pem"
    ));
    Ok(())
}

#[tokio::test]
async fn smtp_session_pool_reuses_connections_handles_stale_drops_and_rotates_on_max_messages_or_credentials(
) -> TestResult {
    // 1. Rate-limited SMTP server: rejects any connection beyond the 2nd with 421, counts
    //    total TCP connections and AUTH commands.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let total_conns = Arc::new(AtomicUsize::new(0));
    let total_auths = Arc::new(AtomicUsize::new(0));
    let total_msgs = Arc::new(AtomicUsize::new(0));
    let close_after_first = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let c_srv = Arc::clone(&total_conns);
    let a_srv = Arc::clone(&total_auths);
    let m_srv = Arc::clone(&total_msgs);
    let drop_srv = Arc::clone(&close_after_first);

    let server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let conn_no = c_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let a_c = Arc::clone(&a_srv);
            let m_c = Arc::clone(&m_srv);
            let drop_c = Arc::clone(&drop_srv);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                if conn_no > 6 {
                    let _ = write_half
                        .write_all(b"421 4.7.0 too many connections from your address\r\n")
                        .await;
                    return;
                }
                let _ = write_half.write_all(b"220 mock.pooled ESMTP\r\n").await;
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let cmd = line.trim().to_owned();
                    line.clear();
                    if cmd.starts_with("EHLO") {
                        let _ = write_half
                            .write_all(b"250-mock.pooled\r\n250 AUTH PLAIN\r\n")
                            .await;
                    } else if cmd.starts_with("AUTH PLAIN") {
                        a_c.fetch_add(1, Ordering::SeqCst);
                        let _ = write_half.write_all(b"235 2.7.0 OK\r\n").await;
                    } else if cmd.starts_with("MAIL FROM:") || cmd.starts_with("RCPT TO:") {
                        let _ = write_half.write_all(b"250 2.1.0 OK\r\n").await;
                    } else if cmd == "DATA" {
                        let _ = write_half.write_all(b"354 Send body\r\n").await;
                        let mut body_line = String::new();
                        while let Ok(dn) = reader.read_line(&mut body_line).await {
                            if dn == 0 || body_line == ".\r\n" || body_line == ".\n" {
                                break;
                            }
                            body_line.clear();
                        }
                        m_c.fetch_add(1, Ordering::SeqCst);
                        let _ = write_half
                            .write_all(b"250 2.0.0 Queued as pool-ok\r\n")
                            .await;
                        if drop_c.swap(false, Ordering::SeqCst) {
                            break;
                        }
                    } else if cmd == "QUIT" {
                        let _ = write_half.write_all(b"221 2.0.0 Bye\r\n").await;
                        break;
                    } else {
                        let _ = write_half.write_all(b"500 Unknown\r\n").await;
                    }
                }
            });
        }
    });

    // Send 12 emails sequentially through ProviderMailTransports: all 12 must reuse 1 TCP
    // connection and 1 AUTH handshake.
    let transports = ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy {
            block_private_addresses: false,
            include_resolution_detail: true,
        },
    );
    let server_cfg = EmailServer {
        transport_type: MailTransportType::Smtp,
        host: Some("127.0.0.1".to_owned()),
        port: Some(port),
        secure: Some(false),
        auth_type: Some("Username and Password".to_owned()),
        username: Some("mailer@example.com".to_owned()),
        password: Some("pass-1".to_owned()),
        from_email: "alerts@oneuptime.local".to_owned(),
        from_name: "OneUptime".to_owned(),
        ..EmailServer::default()
    };
    let msg = sample_message("<p>Status update</p>");
    for _ in 0..12 {
        let transport = transports.transport(&server_cfg, None).await?;
        transport.send_mail(&msg).await?;
    }
    assert_eq!(total_msgs.load(Ordering::SeqCst), 12);
    assert_eq!(
        total_conns.load(Ordering::SeqCst),
        1,
        "12 sequential emails to the same server must reuse 1 pooled SMTP connection"
    );
    assert_eq!(total_auths.load(Ordering::SeqCst), 1);

    // 2. When the server drops an idle socket after sending a message, the next send transparently
    //    retries once on a fresh connection and succeeds.
    close_after_first.store(true, Ordering::SeqCst);
    transports
        .transport(&server_cfg, None)
        .await?
        .send_mail(&msg)
        .await?;
    // Give the server task a brief tick to close the socket after the 250.
    tokio::time::sleep(Duration::from_millis(25)).await;
    transports
        .transport(&server_cfg, None)
        .await?
        .send_mail(&msg)
        .await?;
    assert_eq!(total_msgs.load(Ordering::SeqCst), 14);
    assert_eq!(
        total_conns.load(Ordering::SeqCst),
        2,
        "dropped idle socket must transparently reconnect once"
    );

    // 3. Changing the password uses a distinct pool (opens a new connection & authenticates again).
    let mut rotated_cfg = server_cfg.clone();
    rotated_cfg.password = Some("pass-2".to_owned());
    transports
        .transport(&rotated_cfg, None)
        .await?
        .send_mail(&msg)
        .await?;
    assert_eq!(total_conns.load(Ordering::SeqCst), 3);
    assert_eq!(total_auths.load(Ordering::SeqCst), 3);

    // 4. Pool rotates a session after `max_messages` (3) messages.
    let small_pool = SmtpSessionPool::with_limits(4, Duration::from_secs(60), 3);
    let direct = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port,
        tls_mode: SmtpTlsMode::None,
        ehlo_domain: "localhost".to_owned(),
        auth: SmtpAuth::Plain {
            username: "mailer@example.com".to_owned(),
            password: "pass-2".to_owned(),
        },
        pinned_addresses: Vec::new(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: Duration::from_millis(1),
        },
    };
    let conns_before = total_conns.load(Ordering::SeqCst);
    for _ in 0..5 {
        direct.send_mail_pooled(&small_pool, &msg).await?;
    }
    assert_eq!(
        total_conns.load(Ordering::SeqCst) - conns_before,
        2,
        "5 emails with max_messages=3 must open exactly 2 connections (3 + 2)"
    );

    server_task.abort();
    Ok(())
}
