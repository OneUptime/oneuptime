//! The HTTP email providers against local fakes: credentials that cannot be sent,
//! Amazon SES Regions and request signing (checked against botocore, the AWS SDK's
//! own SigV4 signer), and how provider answers are read.
use crate::email_support::{message, message_with_inline_image, serve, TestResult};
use axum::http::Uri;
use axum::Router;
use chrono::{TimeZone, Utc};
use http::{HeaderMap, StatusCode};
use ou_notifications::aws_sign_in::AwsSignIn;
use ou_notifications::aws_sts::AwsCredentials;
use ou_notifications::email::{
    format_mailbox, sign_aws_sigv4, sign_aws_sigv4_with_headers, AmazonSesTransport, EmailError,
    HttpMailApi, MailTransport, MailgunRegion, MailgunTransport, MicrosoftGraphTransport,
    PostmarkTransport, ResendTransport, SendGridTransport,
};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// A request a fake provider received: path, headers, body.
type Received = Arc<Mutex<Vec<(String, HeaderMap, String)>>>;

/// A fake provider answering every request with `status`, `headers` and `body`,
/// recording what it received; returns its origin.
async fn provider(
    status: u16,
    headers: &'static [(&'static str, &'static str)],
    body: String,
) -> Result<(String, Received), Box<dyn std::error::Error>> {
    let received: Received = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);
    let app = Router::new().fallback(move |uri: Uri, req_headers: HeaderMap, req_body: String| {
        let seen = Arc::clone(&seen);
        let body = body.clone();
        async move {
            seen.lock().push((uri.to_string(), req_headers, req_body));
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.insert(*name, http::HeaderValue::from_static(value));
            }
            (
                StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                map,
                body,
            )
        }
    });
    Ok((serve(app).await?, received))
}

/// An engine that tries once, so a refusal is reported at once.
fn one_attempt() -> HttpMailApi {
    let mut api = HttpMailApi::new(Duration::from_secs(5));
    api.max_attempts = 1;
    api
}

fn ses(region: &str, base_url: &str) -> AmazonSesTransport {
    AmazonSesTransport {
        region: region.to_owned(),
        sign_in: AwsSignIn::access_key("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"),
        base_url: Some(base_url.to_owned()),
        api: one_attempt(),
    }
}

fn is_validation(result: &Result<Option<String>, EmailError>) -> bool {
    matches!(result, Err(EmailError::Validation(_)))
}

#[tokio::test]
async fn a_credential_with_a_line_break_is_refused_before_anything_is_sent() -> TestResult {
    let (origin, received) = provider(200, &[], String::new()).await?;
    let email = message("<p>Hi</p>");
    let broken = "key\r\nX-Injected: yes".to_owned();

    let graph = MicrosoftGraphTransport {
        access_token: broken.clone(),
        oauth: None,
        base_url: origin.clone(),
        api: one_attempt(),
    };
    assert!(is_validation(&graph.send_mail(&email).await));
    let postmark = PostmarkTransport {
        server_token: broken.clone(),
        base_url: origin.clone(),
        api: one_attempt(),
    };
    assert!(is_validation(&postmark.send_mail(&email).await));
    let resend = ResendTransport {
        api_key: broken.clone(),
        base_url: origin.clone(),
        api: one_attempt(),
    };
    assert!(is_validation(&resend.send_mail(&email).await));
    let sendgrid = SendGridTransport {
        api_key: broken.clone(),
        base_url: origin.clone(),
        is_project_config: false,
        api: one_attempt(),
    };
    assert!(is_validation(&sendgrid.send_mail(&email).await));
    let mut amazon = ses("us-east-1", &origin);
    amazon.sign_in = AwsSignIn::AccessKey(AwsCredentials {
        access_key_id: "ASIDEXAMPLE".to_owned(),
        secret_access_key: "a-secret".to_owned(),
        session_token: Some(broken),
        expires_at: None,
    });
    assert!(is_validation(&amazon.send_mail(&email).await));

    assert!(received.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_idempotency_key_with_a_line_break_is_refused_by_resend() -> TestResult {
    let (origin, received) = provider(200, &[], String::new()).await?;
    let mut email = message("<p>Hi</p>");
    email.idempotency_key = Some("idem\n1".to_owned());
    let resend = ResendTransport {
        api_key: "re_123456".to_owned(),
        base_url: origin,
        api: one_attempt(),
    };
    assert!(is_validation(&resend.send_mail(&email).await));
    assert!(received.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn microsoft_graph_reports_no_message_id() -> TestResult {
    // Graph answers 202 with a request id, which no delivery event ever names,
    // so Node keeps no id for the email (#12950).
    let (origin, received) = provider(202, &[("request-id", "graph-req-7")], String::new()).await?;
    let graph = MicrosoftGraphTransport {
        access_token: "graph-token".to_owned(),
        oauth: None,
        base_url: origin,
        api: one_attempt(),
    };
    assert_eq!(graph.send_mail(&message("<p>Hi</p>")).await?, None);
    let received = received.lock();
    assert_eq!(
        received[0].0,
        "/v1.0/users/alerts%40oneuptime.local/sendMail"
    );
    Ok(())
}

#[tokio::test]
async fn amazon_ses_reads_an_error_message_under_either_key() -> TestResult {
    let (origin, _) = provider(
        400,
        &[(
            "x-amzn-errortype",
            "MessageRejected:http://internal.amazon.com/coral/",
        )],
        r#"{"Message":"Message length exceeds the limit"}"#.to_owned(),
    )
    .await?;
    let err = ses("us-east-1", &origin)
        .send_mail(&message_with_inline_image())
        .await;
    let Err(EmailError::Provider {
        message,
        refused_inline_images,
        is_retryable,
        ..
    }) = err
    else {
        return Err(format!("expected a provider refusal, got {err:?}").into());
    };
    assert_eq!(
        message,
        "Amazon SES rejected the email (HTTP 400 MessageRejected). Amazon SES said: MessageRejected: Message length exceeds the limit"
    );
    assert!(refused_inline_images);
    assert!(!is_retryable);
    Ok(())
}

#[tokio::test]
async fn amazon_ses_refuses_a_region_that_is_not_an_aws_region() -> TestResult {
    // The Region becomes part of a host name, so anything else could point the
    // signed request, and its credentials, at another host.
    let (origin, received) = provider(200, &[], "{}".to_owned()).await?;
    for region in [
        "evil.com/x",
        "us-east-1.attacker.example",
        "us",
        "us-east",
        "us-east-123",
        "a-b-c-d-1",
        "us--1",
        "us-east-1x",
        "us-ea5t-1",
        "verylongpartitionname-east-1",
    ] {
        let err = ses(region, &origin).send_mail(&message("<p>Hi</p>")).await;
        let expected = format!(
            "\"{region}\" is not an AWS Region. Set the Amazon SES Region to a code such as us-east-1."
        );
        assert!(
            matches!(&err, Err(EmailError::Validation(m)) if *m == expected),
            "{region}: {err:?}"
        );
    }
    assert!(received.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn amazon_ses_shows_at_most_40_characters_of_a_wrong_region() -> TestResult {
    let (origin, _) = provider(200, &[], "{}".to_owned()).await?;
    let region = "x".repeat(60);
    let err = ses(&region, &origin).send_mail(&message("<p>Hi</p>")).await;
    let expected = format!(
        "\"{}\" is not an AWS Region. Set the Amazon SES Region to a code such as us-east-1.",
        "x".repeat(40)
    );
    assert!(
        matches!(&err, Err(EmailError::Validation(m)) if *m == expected),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn amazon_ses_signs_with_the_region_written_in_lowercase() -> TestResult {
    let (origin, received) = provider(200, &[], r#"{"MessageId":"ses-1"}"#.to_owned()).await?;
    for region in [" EU-WEST-1 ", "us-gov-west-1", "cn-north-1"] {
        let id = ses(region, &origin)
            .send_mail(&message("<p>Hi</p>"))
            .await?;
        assert_eq!(id.as_deref(), Some("ses-1"));
    }
    let received = received.lock();
    let scopes: Vec<String> = received
        .iter()
        .map(|(_, headers, _)| {
            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            auth.split('/').nth(2).unwrap_or_default().to_owned()
        })
        .collect();
    assert_eq!(scopes, ["eu-west-1", "us-gov-west-1", "cn-north-1"]);
    Ok(())
}

#[test]
fn a_sender_is_formatted_as_node_formats_it_for_an_http_mail_api() {
    // Node's MailboxAddress.formatMailbox, run on the same names.
    let cases = [
        ("Alerts", "Alerts <alerts@oneuptime.local>"),
        (
            "OneUptime Alerts",
            "OneUptime Alerts <alerts@oneuptime.local>",
        ),
        ("O'Brien", "O'Brien <alerts@oneuptime.local>"),
        ("Jörg Müller", "Jörg Müller <alerts@oneuptime.local>"),
        ("Acme, Inc.", "\"Acme, Inc.\" <alerts@oneuptime.local>"),
        ("a_b-c.d", "\"a_b-c.d\" <alerts@oneuptime.local>"),
        ("Jörg, Müller", "\"Jörg, Müller\" <alerts@oneuptime.local>"),
        (
            "Alice \"Dev\"",
            "\"Alice \\\"Dev\\\"\" <alerts@oneuptime.local>",
        ),
        ("back\\slash", "\"back\\\\slash\" <alerts@oneuptime.local>"),
        ("Alerts\tTeam", "\"Alerts\tTeam\" <alerts@oneuptime.local>"),
        ("   ", "alerts@oneuptime.local"),
    ];
    for (name, expected) in cases {
        assert_eq!(
            format_mailbox("alerts@oneuptime.local", Some(name)),
            expected,
            "{name:?}"
        );
    }
}

#[tokio::test]
async fn postmark_and_resend_take_the_sender_as_node_formats_it() -> TestResult {
    let (origin, received) =
        provider(200, &[], r#"{"MessageID":"pm-1","id":"re-1"}"#.to_owned()).await?;
    let mut email = message("<p>Hi</p>");
    email.from_name = Some("Jörg Müller".to_owned());
    let postmark = PostmarkTransport {
        server_token: "pm-token".to_owned(),
        base_url: origin.clone(),
        api: one_attempt(),
    };
    postmark.send_mail(&email).await?;
    email.from_name = Some("Acme, Inc.".to_owned());
    let resend = ResendTransport {
        api_key: "re_123456".to_owned(),
        base_url: origin,
        api: one_attempt(),
    };
    resend.send_mail(&email).await?;
    let received = received.lock();
    let mut senders = Vec::new();
    for (_, _, body) in received.iter() {
        let payload: serde_json::Value = serde_json::from_str(body)?;
        let sender = payload.get("From").or_else(|| payload.get("from"));
        senders.push(
            sender
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned(),
        );
    }
    assert_eq!(
        senders,
        [
            "Jörg Müller <alerts@oneuptime.local>",
            "\"Acme, Inc.\" <alerts@oneuptime.local>",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn amazon_ses_takes_a_sender_name_beyond_ascii_as_b_encoded_words() -> TestResult {
    let (origin, received) = provider(200, &[], r#"{"MessageId":"ses-1"}"#.to_owned()).await?;
    let mut email = message("<p>Hi</p>");
    for name in [
        "Jörg Müller",
        "株式会社ワンアップタイム 通知",
        "Acme, Inc.",
        "Alerts",
    ] {
        email.from_name = Some(name.to_owned());
        ses("eu-west-1", &origin).send_mail(&email).await?;
    }
    let received = received.lock();
    let mut senders = Vec::new();
    for (_, _, body) in received.iter() {
        let payload: serde_json::Value = serde_json::from_str(body)?;
        senders.push(
            payload["FromEmailAddress"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
    }
    // Node's formatMailbox with encodeNonAscii: nodemailer's encodeWord(name, "B", 52).
    assert_eq!(
        senders,
        [
            "=?UTF-8?B?SsO2cmcgTcO8bGxlcg==?= <alerts@oneuptime.local>",
            "=?UTF-8?B?5qCq5byP5Lya56S+44Ov44Oz44Ki44OD44OX44K/?= =?UTF-8?B?44Kk44OgIOmAmuefpQ==?= <alerts@oneuptime.local>",
            "\"Acme, Inc.\" <alerts@oneuptime.local>",
            "Alerts <alerts@oneuptime.local>",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn sendgrid_finds_an_attachments_error_after_500_characters_of_others() -> TestResult {
    // SendGrid lists every error; the one naming `attachments` can come after
    // more than the 500 characters a log line keeps, and must still be read.
    let others: Vec<serde_json::Value> = (0..20)
        .map(|i| serde_json::json!({ "field": format!("personalizations.{i}.to"), "message": "Does not contain a valid address." }))
        .collect();
    let mut errors = others;
    errors.push(serde_json::json!({ "field": "attachments.0.content", "message": "The attachment content is too large." }));
    let body = serde_json::json!({ "errors": errors }).to_string();
    assert!(body.len() > 1_000);
    let (origin, _) = provider(400, &[], body).await?;
    let sendgrid = SendGridTransport {
        api_key: "SG.secret-key".to_owned(),
        base_url: origin,
        is_project_config: false,
        api: one_attempt(),
    };
    let err = sendgrid.send_mail(&message_with_inline_image()).await;
    assert!(
        matches!(&err, Err(e) if e.refused_inline_images()),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_mailgun_refusal_is_reported_with_its_status() -> TestResult {
    let (origin, received) = provider(401, &[], "Forbidden".to_owned()).await?;
    let mailgun = MailgunTransport {
        domain: "mg.example.com".to_owned(),
        api_key: "key-secret".to_owned(),
        region: MailgunRegion::Us,
        base_url: origin.clone(),
        api: one_attempt(),
    };
    let err = mailgun.send_mail(&message("<p>Hi</p>")).await;
    assert!(
        matches!(
            &err,
            Err(EmailError::Provider {
                status_code: Some(401),
                ..
            })
        ),
        "{err:?}"
    );
    assert_eq!(received.lock()[0].0, "/v3/mg.example.com/messages.mime");
    Ok(())
}

fn fixed_time() -> Result<chrono::DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(Utc
        .with_ymd_and_hms(2015, 8, 30, 12, 36, 0)
        .single()
        .ok_or("a valid time")?)
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    Ok(headers.get(name).ok_or("header is set")?.to_str()?)
}

#[test]
fn sigv4_signs_a_query_as_the_aws_sdk_does() -> TestResult {
    // Reference values from botocore's `SigV4Auth` for this exact request.
    // AWS leaves `- _ . ~` unencoded in a canonical query, so `2010-03-31` and
    // `a_b.c~d-e` are signed as they are.
    let headers = sign_aws_sigv4(
        "POST",
        "https://sns.us-east-1.amazonaws.com/?Version=2010-03-31&Filter=a_b.c~d-e&Action=ListTopics&Message=hello%20world",
        "us-east-1",
        "sns",
        "AKIDEXAMPLE",
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        None,
        b"",
        fixed_time()?,
    )?;
    assert_eq!(
        header(&headers, "authorization")?,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/sns/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=6983c8658f0f6195dbff66e80d7ae3fd2c8c3184637b4a6f344f7cfd0eb55f4a"
    );
    assert_eq!(header(&headers, "x-amz-date")?, "20150830T123600Z");
    assert!(headers.get("x-amz-security-token").is_none());
    Ok(())
}

#[test]
fn sigv4_signs_a_body_and_session_token_as_the_aws_sdk_does() -> TestResult {
    let headers = sign_aws_sigv4(
        "POST",
        "https://email.eu-west-1.amazonaws.com/v2/email/outbound-emails",
        "eu-west-1",
        "ses",
        "AKIDEXAMPLE",
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        Some("session-token-1"),
        br#"{"a":1}"#,
        fixed_time()?,
    )?;
    assert_eq!(
        header(&headers, "authorization")?,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/eu-west-1/ses/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token, Signature=d5ff49691271077004564968ac1d7c7028cb5755b1d5643195c93d9a27fd1973"
    );
    assert_eq!(
        header(&headers, "x-amz-content-sha256")?,
        "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
    );
    assert_eq!(header(&headers, "x-amz-security-token")?, "session-token-1");
    Ok(())
}

#[test]
fn sigv4_refuses_a_url_without_a_host() -> TestResult {
    for url in ["not a url", "mailto:ops@example.com"] {
        let err = sign_aws_sigv4(
            "POST",
            url,
            "us-east-1",
            "ses",
            "AK",
            "SK",
            None,
            b"",
            fixed_time()?,
        );
        assert!(matches!(err, Err(EmailError::Validation(_))), "{url}");
    }
    Ok(())
}

#[test]
fn a_session_token_that_cannot_be_a_header_is_refused() -> TestResult {
    let signed = sign_aws_sigv4(
        "POST",
        "https://sns.us-east-1.amazonaws.com/",
        "us-east-1",
        "sns",
        "AKIDEXAMPLE",
        "secret",
        Some("token\nwith a line break"),
        b"",
        fixed_time()?,
    );
    assert!(
        matches!(signed, Err(EmailError::Validation(_))),
        "{signed:?}"
    );
    Ok(())
}

#[test]
fn sigv4_with_headers_signs_extra_headers_and_encoded_paths_without_double_encoding() -> TestResult
{
    let headers = sign_aws_sigv4_with_headers(
        "GET",
        "https://s3.us-east-1.amazonaws.com/my-bucket/hello%20world/report%251.parquet?list-type=2",
        "us-east-1",
        "s3",
        "AKIDEXAMPLE",
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        None,
        &[
            ("x-amz-expected-bucket-owner", "123456789012"),
            ("Host", "ignored.example.com"),
        ],
        b"",
        fixed_time()?,
    )?;
    let payload_hash = ou_http_kit::aws_sigv4::sha256_hex(b"");
    let direct = ou_http_kit::sign_aws_request(&ou_http_kit::AwsSignInput {
        method: "GET",
        host: "s3.us-east-1.amazonaws.com",
        path: "/my-bucket/hello world/report%1.parquet",
        query: &[("list-type", "2")],
        headers: &[
            ("x-amz-expected-bucket-owner", "123456789012"),
            ("x-amz-content-sha256", payload_hash.as_str()),
        ],
        body: b"",
        access_key_id: "AKIDEXAMPLE",
        secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        session_token: None,
        region: "us-east-1",
        service: "s3",
        now: fixed_time()?,
    });
    let expected_auth = direct
        .iter()
        .find(|(name, _)| name == "Authorization")
        .map(|(_, value)| value.as_str())
        .ok_or("Authorization")?;
    assert_eq!(header(&headers, "authorization")?, expected_auth);
    assert_eq!(
        header(&headers, "x-amz-expected-bucket-owner")?,
        "123456789012"
    );
    Ok(())
}
