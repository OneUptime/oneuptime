//! Every mail service is sent what Node sends it for the same email.
//!
//! `tests/fixtures/node_email/*.json` hold what Node's own code sent local fake
//! servers - `MailService.transportMail` over SMTP, and each of
//! `MailProviders/*MailProvider.ts` over HTTP - run with ts-node with the clock
//! at 2026-12-13T10:04:05Z. Only what each run draws at random is replaced by a
//! name: nodemailer's boundary (`_NmP-BOUNDARY-Part_`) and Message-ID
//! (`MESSAGE-ID@`), and undici's form boundary (`FORM-BOUNDARY`).
use crate::email_support::{serve, TestResult};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap as AxumHeaders, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Router;
use chrono::{TimeZone, Utc};
use ou_markdown::EmailInlineImage;
use ou_notifications::aws_sign_in::AwsSignIn;
use ou_notifications::aws_sts::AwsCredentials;
use ou_notifications::email::{
    AmazonSesTransport, EmailFileAttachment, EmailMessage, HttpMailApi, MailTransport,
    MailgunRegion, MailgunTransport, MicrosoftGraphTransport, PostmarkTransport, ResendTransport,
    SendDraw, SendGridTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use ou_notifications::email_mime::{smtp_client_name, MimeIds};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The longest any one send in these tests may take.
const BOUND: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    input: Input,
    #[serde(default)]
    requests: Vec<Recorded>,
    message_id: Option<String>,
    #[serde(default)]
    session: Vec<String>,
    #[serde(default)]
    data_answer: String,
    #[serde(default)]
    hostname: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    from_email: String,
    from_name: String,
    to: String,
    #[serde(default)]
    cc: Vec<String>,
    reply_to: Option<String>,
    subject: String,
    html: String,
    #[serde(default)]
    inline_images: Vec<InputImage>,
    #[serde(default)]
    attachments: Vec<InputFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputImage {
    content_id: String,
    file_name: String,
    mime_type: String,
    base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputFile {
    file_name: String,
    mime_type: String,
    content_base64: String,
}

#[derive(Deserialize)]
struct Recorded {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: String,
}

fn fixture(provider: &str) -> Result<Fixture, Box<dyn std::error::Error>> {
    let path = format!(
        "{}/tests/fixtures/node_email/{provider}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// The email Node was handed, as a Rust transport is.
fn message(input: &Input) -> EmailMessage {
    EmailMessage {
        to: input.to.clone(),
        cc: input.cc.clone(),
        from_email: input.from_email.clone(),
        from_name: Some(input.from_name.clone()),
        reply_to: input.reply_to.clone(),
        subject: input.subject.clone(),
        html: input.html.clone(),
        text: None,
        inline_images: input
            .inline_images
            .iter()
            .map(|image| EmailInlineImage {
                content_id: image.content_id.clone(),
                file_name: image.file_name.clone(),
                mime_type: image.mime_type.clone(),
                base64: image.base64.clone(),
                byte_length: image.base64.len() / 4 * 3,
            })
            .collect(),
        attachments: input
            .attachments
            .iter()
            .map(|file| EmailFileAttachment {
                file_name: file.file_name.clone(),
                mime_type: file.mime_type.clone(),
                base64: file.content_base64.clone(),
            })
            .collect(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    }
}

const BASE_BOUNDARY: &str = "0123456789abcdef";
const MESSAGE_ID_LOCAL: &str = "01234567-89ab-cdef-0123-456789abcdef";
const FORM_BOUNDARY: &str = "----formdata-undici-012345678901";
const IDEMPOTENCY_KEY: &str = "00000000-0000-4000-8000-000000000000";

/// The draw of Node's runs: its clock, and ids of the shapes Node draws.
fn draw() -> SendDraw {
    SendDraw {
        now: Utc
            .with_ymd_and_hms(2026, 12, 13, 10, 4, 5)
            .single()
            .unwrap_or_default(),
        mime: MimeIds {
            base_boundary: BASE_BOUNDARY.to_owned(),
            message_id_local: MESSAGE_ID_LOCAL.to_owned(),
        },
        form_boundary: FORM_BOUNDARY.to_owned(),
        idempotency_key: IDEMPOTENCY_KEY.to_owned(),
    }
}

/// `text` with the ids of [`draw`] named as the fixtures name them.
fn normalized(text: &str) -> String {
    text.replace(
        &format!("_NmP-{BASE_BOUNDARY}-Part_"),
        "_NmP-BOUNDARY-Part_",
    )
    .replace(&format!("{MESSAGE_ID_LOCAL}@"), "MESSAGE-ID@")
    .replace(FORM_BOUNDARY, "FORM-BOUNDARY")
}

/// Whether `text` is a version-4 UUID as Node's `randomUUID` writes it.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|g| g.len()).collect::<Vec<_>>() == [8, 4, 4, 4, 12]
        && groups.iter().all(|g| {
            g.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
}

/// Node's headers without what its HTTP client adds to every request, which
/// reqwest adds too (`accept: */*`) or is no part of the service's API
/// (undici's `user-agent: node`); a random `Idempotency-Key` as `UUID`.
fn node_headers(recorded: &Recorded) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = recorded
        .headers
        .iter()
        .filter(|(name, value)| {
            !((name.as_str() == "accept" && value.as_str() == "*/*")
                || (name.as_str() == "user-agent" && value.as_str() == "node"))
        })
        .map(|(name, value)| {
            let value = if name == "idempotency-key" && is_uuid(value) {
                "UUID".to_owned()
            } else {
                value.clone()
            };
            (name.clone(), value)
        })
        .collect();
    headers.sort();
    headers
}

/// A built request's headers as the fixtures name them.
fn rust_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = headers
        .iter()
        .map(|(name, value)| {
            let value = if value == IDEMPOTENCY_KEY {
                "UUID".to_owned()
            } else {
                normalized(value)
            };
            (name.to_lowercase(), value)
        })
        .collect();
    headers.sort();
    headers
}

/// Compares a built request with the one Node sent for `case`.
fn assert_request(case: &Case, url: &str, headers: &[(String, String)], body: &[u8]) -> TestResult {
    let [recorded] = case.requests.as_slice() else {
        return Err(format!("{}: Node sent {} requests", case.name, case.requests.len()).into());
    };
    assert_eq!(recorded.method, "POST", "{}", case.name);
    assert_eq!(url, recorded.url, "{}: url", case.name);
    assert_eq!(
        rust_headers(headers),
        node_headers(recorded),
        "{}: headers",
        case.name
    );
    assert_eq!(
        normalized(std::str::from_utf8(body)?),
        recorded.body,
        "{}: body",
        case.name
    );
    Ok(())
}

fn api() -> HttpMailApi {
    HttpMailApi::new(Duration::from_secs(10))
}

fn ses_key() -> AwsCredentials {
    AwsCredentials {
        access_key_id: "fixture-access-key-id".to_owned(),
        secret_access_key: "fixture-secret-access-key".to_owned(),
        session_token: None,
        expires_at: None,
    }
}

fn ses() -> AmazonSesTransport {
    AmazonSesTransport {
        region: "eu-west-1".to_owned(),
        sign_in: AwsSignIn::AccessKey(ses_key()),
        base_url: None,
        api: api(),
    }
}

fn graph(base_url: &str) -> MicrosoftGraphTransport {
    MicrosoftGraphTransport {
        access_token: "fixture-graph-token".to_owned(),
        oauth: None,
        base_url: base_url.to_owned(),
        api: api(),
    }
}

fn mailgun(base_url: &str) -> MailgunTransport {
    MailgunTransport {
        domain: "mg.acme.test".to_owned(),
        api_key: "fixture-mailgun-key".to_owned(),
        region: MailgunRegion::Eu,
        base_url: base_url.to_owned(),
        api: api(),
    }
}

fn postmark(base_url: &str) -> PostmarkTransport {
    PostmarkTransport {
        server_token: "fixture-postmark-token".to_owned(),
        base_url: base_url.to_owned(),
        api: api(),
    }
}

fn resend(base_url: &str) -> ResendTransport {
    ResendTransport {
        api_key: "fixture-resend-key".to_owned(),
        base_url: base_url.to_owned(),
        api: api(),
    }
}

fn sendgrid(base_url: &str) -> SendGridTransport {
    SendGridTransport {
        api_key: concat!("SG", ".fixture-sendgrid-key").to_owned(),
        base_url: base_url.to_owned(),
        is_project_config: true,
        api: api(),
    }
}

#[test]
fn amazon_ses_gets_nodes_request_and_signature() -> TestResult {
    for case in fixture("amazon_ses")?.cases {
        let request = ses().build_request(&ses_key(), &message(&case.input), &draw())?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

#[test]
fn microsoft_graph_gets_nodes_request() -> TestResult {
    for case in fixture("microsoft_graph")?.cases {
        let transport = graph(ou_notifications::email_providers::MICROSOFT_GRAPH_ORIGIN);
        let request = transport.build_request(&message(&case.input), "fixture-graph-token")?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

#[test]
fn mailgun_gets_nodes_form_and_mime_message() -> TestResult {
    for case in fixture("mailgun")?.cases {
        let transport = mailgun(MailgunRegion::Eu.api_base_url());
        let request = transport.build_request(&message(&case.input), &draw())?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

#[test]
fn postmark_gets_nodes_request() -> TestResult {
    for case in fixture("postmark")?.cases {
        let transport = postmark(ou_notifications::email_providers::POSTMARK_ORIGIN);
        let request = transport.build_request(&message(&case.input))?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

#[test]
fn resend_gets_nodes_request() -> TestResult {
    for case in fixture("resend")?.cases {
        let transport = resend(ou_notifications::email_providers::RESEND_ORIGIN);
        let request = transport.build_request(&message(&case.input), &draw())?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

#[test]
fn sendgrid_gets_nodes_request() -> TestResult {
    for case in fixture("sendgrid")?.cases {
        let transport = sendgrid(ou_notifications::email_providers::SENDGRID_ORIGIN);
        let request = transport.build_request(&message(&case.input))?;
        assert_request(&case, &request.url, &request.headers, &request.body)?;
    }
    Ok(())
}

/// What one request to a fake mail service carried.
#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    path_and_query: String,
    headers: AxumHeaders,
    body: Vec<u8>,
}

type SeenLog = Arc<Mutex<Vec<Seen>>>;

/// A fake service's state: what it saw, and its status, headers and body.
type FakeState = (
    SeenLog,
    u16,
    &'static [(&'static str, &'static str)],
    &'static str,
);

/// A fake mail service answering every request with `status`, `headers` and `body`.
async fn fake_service(
    status: u16,
    headers: &'static [(&'static str, &'static str)],
    body: &'static str,
) -> Result<(String, SeenLog), Box<dyn std::error::Error>> {
    let seen: SeenLog = Arc::new(Mutex::new(Vec::new()));
    async fn record(
        State((log, status, headers, body)): State<FakeState>,
        method: Method,
        uri: Uri,
        request_headers: AxumHeaders,
        request_body: Bytes,
    ) -> impl IntoResponse {
        log.lock().push(Seen {
            method,
            path_and_query: uri
                .path_and_query()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default(),
            headers: request_headers,
            body: request_body.to_vec(),
        });
        let mut answer_headers = AxumHeaders::new();
        for (name, value) in headers {
            if let Ok(value) = value.parse() {
                answer_headers.insert(*name, value);
            }
        }
        (
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
            answer_headers,
            body,
        )
    }
    let app = Router::new()
        .fallback(record)
        .with_state((Arc::clone(&seen), status, headers, body));
    Ok((serve(app).await?, seen))
}

/// The one request a fake service got.
fn only(seen: &SeenLog) -> Result<Seen, Box<dyn std::error::Error>> {
    let seen = seen.lock();
    match seen.as_slice() {
        [one] => Ok(one.clone()),
        other => Err(format!("expected one request, got {}", other.len()).into()),
    }
}

/// What reached the fake service, compared with what Node sent: the path, every
/// header Node's request had, and the body.
fn assert_arrived(case: &Case, seen: &Seen) -> TestResult {
    let [recorded] = case.requests.as_slice() else {
        return Err(format!("{}: Node sent {} requests", case.name, case.requests.len()).into());
    };
    assert_eq!(seen.method, Method::POST);
    let path = recorded
        .url
        .splitn(4, '/')
        .nth(3)
        .map(|p| format!("/{p}"))
        .unwrap_or_default();
    assert_eq!(seen.path_and_query, path, "{}", case.name);
    for (name, value) in node_headers(recorded) {
        let arrived = seen
            .headers
            .get(&name)
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                if name == "idempotency-key" && is_uuid(v) {
                    "UUID".to_owned()
                } else {
                    v.to_owned()
                }
            })
            .unwrap_or_default();
        if name == "content-type" && value.contains("FORM-BOUNDARY") {
            assert!(arrived.starts_with("multipart/form-data; boundary=----formdata-undici-0"));
            continue;
        }
        if name == "authorization" && value.starts_with("AWS4-HMAC-SHA256") {
            assert!(arrived.starts_with("AWS4-HMAC-SHA256 Credential=fixture-access-key-id/"));
            continue;
        }
        if name == "x-amz-date" {
            assert_eq!(arrived.len(), value.len());
            continue;
        }
        assert_eq!(arrived, value, "{}: {name}", case.name);
    }
    assert!(seen
        .headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .is_some());
    Ok(())
}

/// The first case of `provider`'s fixture, sent through `transport` to the fake
/// service answering as Node's fake did: it arrives as Node's did, and the send
/// answers the id Node's did.
async fn send_first_case(
    provider: &str,
    transport: &dyn MailTransport,
    seen: &SeenLog,
) -> TestResult {
    let fixture = fixture(provider)?;
    let Some(case) = fixture.cases.first() else {
        return Err(format!("{provider}: no cases").into());
    };
    let id = tokio::time::timeout(BOUND, transport.send_mail(&message(&case.input))).await??;
    assert_eq!(id, case.message_id, "{}: message id", case.name);
    let arrived = only(seen)?;
    assert_arrived(case, &arrived)?;
    if provider != "mailgun" {
        assert_eq!(
            normalized(std::str::from_utf8(&arrived.body)?),
            case.requests
                .first()
                .map(|r| r.body.clone())
                .unwrap_or_default()
        );
    }
    Ok(())
}

#[tokio::test]
async fn amazon_ses_sends_and_reads_the_message_id_as_node_does() -> TestResult {
    let (origin, seen) =
        fake_service(200, &[], r#"{"MessageId":"0102018c-ses-message-id"}"#).await?;
    let mut transport = ses();
    transport.base_url = Some(origin);
    send_first_case("amazon_ses", &transport, &seen).await
}

#[tokio::test]
async fn microsoft_graph_sends_and_answers_no_id_as_node_does() -> TestResult {
    let (origin, seen) = fake_service(202, &[], "").await?;
    send_first_case("microsoft_graph", &graph(&origin), &seen).await
}

#[tokio::test]
async fn mailgun_sends_and_reads_the_message_id_as_node_does() -> TestResult {
    let (origin, seen) = fake_service(
        200,
        &[],
        r#"{"id":"<20261213.1@mg.acme.test>","message":"Queued. Thank you."}"#,
    )
    .await?;
    send_first_case("mailgun", &mailgun(&origin), &seen).await
}

#[tokio::test]
async fn postmark_sends_and_reads_the_message_id_as_node_does() -> TestResult {
    let (origin, seen) = fake_service(
        200,
        &[],
        r#"{"ErrorCode":0,"Message":"OK","MessageID":"b7bc2f4a-e38e-4336-af7d-e6c392c2f817"}"#,
    )
    .await?;
    send_first_case("postmark", &postmark(&origin), &seen).await
}

#[tokio::test]
async fn resend_sends_and_reads_the_message_id_as_node_does() -> TestResult {
    let (origin, seen) =
        fake_service(200, &[], r#"{"id":"49a3999c-0ce1-4ea6-ab68-afcd6dc2e794"}"#).await?;
    send_first_case("resend", &resend(&origin), &seen).await
}

#[tokio::test]
async fn sendgrid_sends_and_reads_the_message_id_as_node_does() -> TestResult {
    let (origin, seen) = fake_service(202, &[("x-message-id", "sg-message-id-1")], "").await?;
    send_first_case("sendgrid", &sendgrid(&origin), &seen).await
}

/// A fake SMTP server as Node's fixture run had: it answers as a plain relay
/// would, and keeps each command and the message as it arrived after `DATA`.
async fn fake_smtp(
    data_answer: String,
) -> Result<(u16, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let kept = Arc::clone(&kept);
            let data_answer = data_answer.clone();
            tokio::spawn(async move {
                let _ = socket
                    .write_all(b"220 fake.smtp.test ESMTP ready\r\n")
                    .await;
                let mut buf: Vec<u8> = Vec::new();
                let mut in_data = false;
                let mut chunk = [0u8; 8192];
                loop {
                    let Ok(read) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..read]);
                    loop {
                        if in_data {
                            let Some(end) = buf.windows(5).position(|w| w == b"\r\n.\r\n") else {
                                break;
                            };
                            let content: String =
                                buf[..end + 2].iter().map(|&b| char::from(b)).collect();
                            kept.lock().push(format!("DATA-CONTENT {content}"));
                            buf.drain(..end + 5);
                            in_data = false;
                            let _ = socket
                                .write_all(format!("{data_answer}\r\n").as_bytes())
                                .await;
                            continue;
                        }
                        let Some(nl) = buf.windows(2).position(|w| w == b"\r\n") else {
                            break;
                        };
                        let line = String::from_utf8_lossy(&buf[..nl]).into_owned();
                        buf.drain(..nl + 2);
                        let verb = line.split(' ').next().unwrap_or_default().to_uppercase();
                        if verb != "QUIT" {
                            kept.lock().push(line.clone());
                        }
                        let reply: &[u8] = match verb.as_str() {
                            "EHLO" => b"250-fake.smtp.test\r\n250-SIZE 10240000\r\n250-8BITMIME\r\n250-AUTH PLAIN LOGIN\r\n250 SMTPUTF8\r\n",
                            "AUTH" => b"235 2.7.0 Authentication successful\r\n",
                            "MAIL" => b"250 2.1.0 Ok\r\n",
                            "RCPT" => b"250 2.1.5 Ok\r\n",
                            "DATA" => {
                                in_data = true;
                                b"354 End data with <CR><LF>.<CR><LF>\r\n"
                            }
                            "QUIT" => {
                                let _ = socket.write_all(b"221 2.0.0 Bye\r\n").await;
                                return;
                            }
                            _ => b"502 5.5.2 Error: command not recognized\r\n",
                        };
                        let _ = socket.write_all(reply).await;
                    }
                }
            });
        }
    });
    Ok((port, log))
}

/// `line` with the clock's `Date:` header as Node's run had it.
fn dated_as_node(line: &str) -> String {
    match line.find("\r\nDate: ") {
        Some(at) => {
            let start = at + "\r\nDate: ".len();
            let end = line[start..].find("\r\n").map_or(line.len(), |e| start + e);
            format!(
                "{}Sun, 13 Dec 2026 10:04:05 +0000{}",
                &line[..start],
                &line[end..]
            )
        }
        None => line.to_owned(),
    }
}

/// `text` with every nodemailer boundary and Message-ID named as the fixtures
/// name them, whatever was drawn.
fn ids_named(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("_NmP-") {
        let hex = rest.get(at + 5..at + 21).unwrap_or_default();
        let tail = rest.get(at + 21..at + 27).unwrap_or_default();
        if hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()) && tail == "-Part_" {
            out.push_str(&rest[..at]);
            out.push_str("_NmP-BOUNDARY-Part_");
            rest = &rest[at + 27..];
        } else {
            out.push_str(&rest[..at + 5]);
            rest = &rest[at + 5..];
        }
    }
    out.push_str(rest);
    match out.find("Message-ID: <") {
        Some(at) => {
            let start = at + "Message-ID: <".len();
            match out[start..].find('@') {
                Some(len) if is_uuid(&out[start..start + len]) => {
                    format!("{}MESSAGE-ID{}", &out[..start], &out[start + len..])
                }
                _ => out,
            }
        }
        None => out,
    }
}

#[tokio::test]
async fn smtp_gets_nodes_session_and_message() -> TestResult {
    for case in fixture("smtp")?.cases {
        let (port, log) = fake_smtp(case.data_answer.clone()).await?;
        let transport = SmtpTransport {
            host: "127.0.0.1".to_owned(),
            port,
            pinned_addresses: Vec::new(),
            tls_mode: SmtpTlsMode::None,
            auth: SmtpAuth::Plain {
                username: "fixture-user".to_owned(),
                password: "fixture-password".to_owned(),
            },
            ehlo_domain: smtp_client_name(&case.hostname),
            oauth_service: None,
            timeouts: SmtpTimeouts::default(),
            retries: SmtpRetries {
                attempts: 1,
                base_delay: std::time::Duration::ZERO,
            },
        };
        let id = tokio::time::timeout(BOUND, transport.send_mail(&message(&case.input))).await??;
        let id = id.map(|id| ids_named(&format!("Message-ID: <{id}")).replace("Message-ID: <", ""));
        assert_eq!(id, case.message_id, "{}: message id", case.name);
        let session: Vec<String> = log
            .lock()
            .iter()
            .map(|l| ids_named(&dated_as_node(l)))
            .collect();
        assert_eq!(session, case.session, "{}: session", case.name);
    }
    Ok(())
}

#[test]
fn smtp_message_is_composed_as_nodemailer_composes_it() -> TestResult {
    let transport = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port: 25,
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::None,
        ehlo_domain: "[127.0.0.1]".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: std::time::Duration::ZERO,
        },
    };
    let draw = draw();
    for case in fixture("smtp")?.cases {
        let composed = transport.compose(&message(&case.input), draw.now, &draw.mime);
        let data = ou_notifications::email_mime::smtp_data(composed.message.as_bytes());
        let content: String = data[..data.len() - 3]
            .iter()
            .map(|&b| char::from(b))
            .collect();
        let sent = case
            .session
            .iter()
            .find_map(|line| line.strip_prefix("DATA-CONTENT "))
            .unwrap_or_default();
        assert_eq!(normalized(&content), sent, "{}", case.name);
    }
    Ok(())
}
