//! `SlackClient` against a local fake of the Slack Web API, its upload URLs and
//! an incoming webhook: every request is recorded and checked against what
//! Node's `SlackUtil` / `SlackInlineImages` send.

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::{InlineImageDataUri, InlineImageMimeType, SLACK_MAX_IMAGE_BYTES_PER_MESSAGE};
use ou_notifications::slack::{
    build_slack_blocks, BuiltSlackBlocks, SlackBlockInput, SlackClient, SlackError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request the fake received.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    authorization: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

impl Seen {
    fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }
}

#[derive(Debug, Clone)]
struct Reply {
    status: StatusCode,
    content_type: &'static str,
    body: String,
}

/// Records every request and answers each path with its scripted replies in
/// order, then `{"ok": true}`.
#[derive(Debug, Clone, Default)]
struct FakeSlack {
    seen: Arc<Mutex<Vec<Seen>>>,
    replies: Arc<Mutex<HashMap<String, VecDeque<Reply>>>>,
}

impl FakeSlack {
    async fn start() -> Result<(Self, String), Box<dyn std::error::Error>> {
        let fake = Self::default();
        let app = Router::new().fallback(answer).with_state(fake.clone());
        Ok((fake, serve(app).await?))
    }

    fn reply_json(&self, path: &str, status: StatusCode, body: Value) {
        self.reply(path, status, "application/json", &body.to_string());
    }

    fn reply(&self, path: &str, status: StatusCode, content_type: &'static str, body: &str) {
        self.replies
            .lock()
            .entry(path.to_owned())
            .or_default()
            .push_back(Reply {
                status,
                content_type,
                body: body.to_owned(),
            });
    }

    fn seen(&self, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .iter()
            .filter(|s| s.path == path)
            .cloned()
            .collect()
    }

    fn request_count(&self) -> usize {
        self.seen.lock().len()
    }
}

fn header(headers: &HeaderMap, name: axum::http::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

async fn answer(State(fake): State<FakeSlack>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let path = parts.uri.path().to_owned();
    fake.seen.lock().push(Seen {
        path: path.clone(),
        authorization: header(&parts.headers, AUTHORIZATION),
        content_type: header(&parts.headers, CONTENT_TYPE),
        body: body.to_vec(),
    });
    let reply = fake
        .replies
        .lock()
        .get_mut(&path)
        .and_then(VecDeque::pop_front)
        .unwrap_or(Reply {
            status: StatusCode::OK,
            content_type: "application/json",
            body: json!({ "ok": true }).to_string(),
        });
    (
        reply.status,
        [(CONTENT_TYPE, reply.content_type)],
        reply.body,
    )
        .into_response()
}

async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

/// A base URL nothing listens on.
async fn closed_base() -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    drop(listener);
    Ok(format!("http://{addr}"))
}

fn image(bytes: &[u8], mime_type: InlineImageMimeType) -> InlineImageDataUri {
    let base64 = STANDARD.encode(bytes);
    InlineImageDataUri {
        mime_type,
        file_extension: mime_type.file_extension(),
        data_uri: format!("data:{};base64,{base64}", mime_type.as_mime_str()),
        byte_length: bytes.len(),
        base64,
    }
}

fn png(n: u8) -> InlineImageDataUri {
    image(
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, n],
        InlineImageMimeType::Png,
    )
}

/// Scripts `files.getUploadURLExternal` to hand out an upload URL on the fake.
fn script_ticket(fake: &FakeSlack, base: &str, file_id: &str) {
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": true, "upload_url": format!("{base}/upload/{file_id}"), "file_id": file_id }),
    );
}

fn text_blocks(text: &str) -> BuiltSlackBlocks {
    build_slack_blocks(
        &[SlackBlockInput::Markdown(text.to_owned())],
        &HashMap::new(),
        false,
    )
}

fn section(text: &str) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })
}

fn api_code(err: &SlackError) -> Option<&str> {
    match err {
        SlackError::Api { code, .. } => Some(code),
        _ => None,
    }
}

#[test]
fn default_client_talks_to_slack_com_with_hosts_enforced() {
    let client = SlackClient::default();
    assert_eq!(client.api_base_url, "https://slack.com/api");
    assert!(client.enforce_slack_hosts);
}

#[tokio::test]
async fn image_is_uploaded_privately_in_three_steps() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F1");
    let client = SlackClient::new(&base, false);
    let shot = png(1);

    let outcome = client
        .upload_single_image("xoxb-1", &shot, "Latency graph")
        .await;
    assert_eq!(outcome.file_id.as_deref(), Some("F1"));
    assert_eq!(outcome.error, None);

    let ticket = fake.seen("/files.getUploadURLExternal");
    assert_eq!(ticket.len(), 1);
    assert_eq!(ticket[0].authorization.as_deref(), Some("Bearer xoxb-1"));
    assert_eq!(
        ticket[0].form(),
        vec![
            ("filename".to_owned(), "image.png".to_owned()),
            ("length".to_owned(), "9".to_owned()),
            ("alt_txt".to_owned(), "Latency graph".to_owned()),
        ]
    );

    let upload = fake.seen("/upload/F1");
    assert_eq!(upload.len(), 1);
    assert_eq!(
        upload[0].content_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(upload[0].body, STANDARD.decode(&shot.base64)?);

    // No channel: the file stays private, seen only where a message shows it.
    let complete = fake.seen("/files.completeUploadExternal");
    assert_eq!(complete.len(), 1);
    let form = complete[0].form();
    assert_eq!(form.len(), 1);
    assert_eq!(form[0].0, "files");
    assert_eq!(
        serde_json::from_str::<Value>(&form[0].1)?,
        json!([{ "id": "F1", "title": "Latency graph" }])
    );
    Ok(())
}

#[tokio::test]
async fn image_without_alt_text_sends_no_alt_txt_and_is_titled_image() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F2");
    let client = SlackClient::new(&base, false);

    let outcome = client.upload_single_image("xoxb-1", &png(2), "").await;
    assert_eq!(outcome.file_id.as_deref(), Some("F2"));
    let ticket = fake.seen("/files.getUploadURLExternal");
    assert!(ticket[0].form().iter().all(|(name, _)| name != "alt_txt"));
    let complete = fake.seen("/files.completeUploadExternal");
    assert_eq!(
        serde_json::from_str::<Value>(&complete[0].form()[0].1)?,
        json!([{ "id": "F2", "title": "Image" }])
    );
    Ok(())
}

#[tokio::test]
async fn upload_alt_text_is_cut_to_1000_utf16_units() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F3");
    let client = SlackClient::new(&base, false);

    let alt = "😀".repeat(600);
    client.upload_single_image("xoxb-1", &png(3), &alt).await;
    let form = fake.seen("/files.getUploadURLExternal")[0].form();
    assert_eq!(
        form.iter()
            .find(|(name, _)| name == "alt_txt")
            .map(|(_, v)| v.clone()),
        Some("😀".repeat(500))
    );
    Ok(())
}

#[tokio::test]
async fn upload_ticket_without_upload_url_or_file_id_fails_the_upload() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": true, "file_id": "F20" }),
    );
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": true, "upload_url": format!("{base}/upload/F21") }),
    );
    let client = SlackClient::new(&base, false);

    for expected in ["missing_upload_url", "missing_file_id"] {
        let outcome = client.upload_single_image("xoxb-1", &png(20), "x").await;
        assert_eq!(outcome.file_id, None);
        assert_eq!(outcome.error.as_deref(), Some(expected));
    }
    assert!(fake.seen("/upload/F21").is_empty());
    Ok(())
}

#[tokio::test]
async fn upload_url_off_slack_com_is_never_sent_the_image() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F4");
    let client = SlackClient::new(&base, true);

    let outcome = client.upload_single_image("xoxb-1", &png(4), "x").await;
    assert_eq!(outcome.error.as_deref(), Some("untrusted_upload_url"));
    assert!(fake.seen("/upload/F4").is_empty());
    assert!(fake.seen("/files.completeUploadExternal").is_empty());
    Ok(())
}

#[tokio::test]
async fn image_whose_base64_does_not_decode_is_not_uploaded() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F5");
    let client = SlackClient::new(&base, false);
    let mut broken = png(5);
    broken.base64 = "@@not base64@@".to_owned();

    let outcome = client.upload_single_image("xoxb-1", &broken, "x").await;
    assert_eq!(outcome.file_id, None);
    assert_eq!(outcome.error.as_deref(), Some("invalid_base64"));
    assert!(fake.seen("/upload/F5").is_empty());
    Ok(())
}

#[tokio::test]
async fn upload_refused_by_the_upload_url_reports_its_status() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F6");
    fake.reply("/upload/F6", StatusCode::FORBIDDEN, "text/plain", "denied");
    let client = SlackClient::new(&base, false);

    let outcome = client.upload_single_image("xoxb-1", &png(6), "x").await;
    assert_eq!(outcome.file_id, None);
    assert_eq!(outcome.error.as_deref(), Some("upload_http_403"));
    assert!(fake.seen("/files.completeUploadExternal").is_empty());
    Ok(())
}

#[tokio::test]
async fn unreachable_upload_url_reports_the_transport_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let nowhere = closed_base().await?;
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": true, "upload_url": format!("{nowhere}/upload"), "file_id": "F7" }),
    );
    let client = SlackClient::new(&base, false);

    let outcome = client.upload_single_image("xoxb-1", &png(7), "x").await;
    assert_eq!(outcome.file_id, None);
    assert!(outcome.error.is_some_and(|e| !e.is_empty()));
    assert!(fake.seen("/files.completeUploadExternal").is_empty());
    Ok(())
}

#[tokio::test]
async fn completion_refused_by_slack_reports_its_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F8");
    fake.reply_json(
        "/files.completeUploadExternal",
        StatusCode::OK,
        json!({ "ok": false, "error": "file_not_found" }),
    );
    let client = SlackClient::new(&base, false);

    let outcome = client.upload_single_image("xoxb-1", &png(8), "x").await;
    assert_eq!(outcome.file_id, None);
    assert_eq!(outcome.error.as_deref(), Some("file_not_found"));
    Ok(())
}

#[tokio::test]
async fn upload_ticket_http_error_reports_the_status() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    for _ in 0..4 {
        fake.reply(
            "/files.getUploadURLExternal",
            StatusCode::SERVICE_UNAVAILABLE,
            "text/html",
            "<html>down</html>",
        );
    }
    let mut client = SlackClient::new(&base, false);
    client.retry_base_delay = Duration::ZERO;

    let outcome = client.upload_single_image("xoxb-1", &png(9), "x").await;
    assert_eq!(outcome.error.as_deref(), Some("HTTP 503"));
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 4);
    Ok(())
}

#[tokio::test]
async fn unreachable_slack_api_fails_the_upload() -> TestResult {
    let client = SlackClient::new(closed_base().await?, false);
    let outcome = client.upload_single_image("xoxb-1", &png(10), "x").await;
    assert_eq!(outcome.file_id, None);
    assert!(outcome.error.is_some_and(|e| !e.starts_with("HTTP")));
    Ok(())
}

#[tokio::test]
async fn upload_ticket_answer_that_is_not_json_fails_the_upload() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        "text/plain",
        "ok",
    );
    let client = SlackClient::new(&base, false);

    let outcome = client.upload_single_image("xoxb-1", &png(11), "x").await;
    assert_eq!(outcome.file_id, None);
    assert!(outcome.error.is_some());
    assert!(fake.seen("/files.completeUploadExternal").is_empty());
    Ok(())
}

#[tokio::test]
async fn an_error_every_upload_would_hit_stops_the_remaining_uploads() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": false, "error": "missing_scope" }),
    );
    let client = SlackClient::new(&base, false);
    let (first, second) = (png(12), png(13));

    let ids = client
        .upload_inline_images("xoxb-1", &[(&first, "a"), (&second, "b")])
        .await;
    assert!(ids.is_empty());
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_error_of_one_upload_does_not_stop_the_next() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/files.getUploadURLExternal",
        StatusCode::OK,
        json!({ "ok": false, "error": "invalid_arguments" }),
    );
    script_ticket(&fake, &base, "F14");
    let client = SlackClient::new(&base, false);
    let (first, second) = (png(14), png(15));

    let ids = client
        .upload_inline_images("xoxb-1", &[(&first, "a"), (&second, "b")])
        .await;
    assert_eq!(
        ids,
        HashMap::from([(second.base64.clone(), "F14".to_owned())])
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 2);
    Ok(())
}

#[tokio::test]
async fn duplicate_and_webp_images_are_not_uploaded() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F16");
    let client = SlackClient::new(&base, false);
    let shot = png(16);
    let webp = image(b"RIFF\x1a\x00\x00\x00WEBPVP8L", InlineImageMimeType::Webp);

    let ids = client
        .upload_inline_images("xoxb-1", &[(&shot, "a"), (&webp, "b"), (&shot, "c")])
        .await;
    assert_eq!(
        ids,
        HashMap::from([(shot.base64.clone(), "F16".to_owned())])
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_message_uploads_at_most_ten_images() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    for n in 0..11u8 {
        script_ticket(&fake, &base, &format!("F{n}"));
    }
    let client = SlackClient::new(&base, false);
    let shots: Vec<InlineImageDataUri> = (20..31u8).map(png).collect();
    let images: Vec<(&InlineImageDataUri, &str)> = shots.iter().map(|s| (s, "shot")).collect();

    let ids = client.upload_inline_images("xoxb-1", &images).await;
    assert_eq!(ids.len(), 10);
    assert!(!ids.contains_key(&shots[10].base64));
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 10);
    Ok(())
}

#[tokio::test]
async fn images_past_ten_mib_in_a_message_are_not_uploaded() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F40");
    let client = SlackClient::new(&base, false);
    let mut huge = png(40);
    huge.byte_length = SLACK_MAX_IMAGE_BYTES_PER_MESSAGE;
    let small = png(41);

    let ids = client
        .upload_inline_images("xoxb-1", &[(&huge, "huge"), (&small, "small")])
        .await;
    assert_eq!(
        ids,
        HashMap::from([(huge.base64.clone(), "F40".to_owned())])
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_upload_is_remembered_for_its_token_only() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F50");
    script_ticket(&fake, &base, "F51");
    let client = SlackClient::new(&base, false);
    let shot = png(50);

    let first = client.upload_inline_images("xoxb-a", &[(&shot, "a")]).await;
    let again = client.upload_inline_images("xoxb-a", &[(&shot, "a")]).await;
    let other_token = client.upload_inline_images("xoxb-b", &[(&shot, "a")]).await;
    assert_eq!(first.get(&shot.base64).map(String::as_str), Some("F50"));
    assert_eq!(again.get(&shot.base64).map(String::as_str), Some("F50"));
    assert_eq!(
        other_token.get(&shot.base64).map(String::as_str),
        Some("F51")
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_upload_past_its_ttl_is_uploaded_again() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    script_ticket(&fake, &base, "F60");
    script_ticket(&fake, &base, "F61");
    let mut client = SlackClient::new(&base, false);
    client.upload_cache_ttl = Duration::ZERO;
    let shot = png(60);

    let first = client.upload_inline_images("xoxb-a", &[(&shot, "a")]).await;
    let again = client.upload_inline_images("xoxb-a", &[(&shot, "a")]).await;
    assert_eq!(first.get(&shot.base64).map(String::as_str), Some("F60"));
    assert_eq!(again.get(&shot.base64).map(String::as_str), Some("F61"));
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_full_upload_cache_forgets_only_its_oldest_upload() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    for id in ["F70", "F71", "F72", "F73"] {
        script_ticket(&fake, &base, id);
    }
    let mut client = SlackClient::new(&base, false);
    client.max_cached_uploads = 2;
    let (oldest, middle, newest) = (png(70), png(71), png(72));

    client
        .upload_inline_images("xoxb-a", &[(&oldest, "a"), (&middle, "b"), (&newest, "c")])
        .await;
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 3);

    let recalled = client
        .upload_inline_images("xoxb-a", &[(&middle, "b"), (&newest, "c")])
        .await;
    assert_eq!(
        recalled.get(&middle.base64).map(String::as_str),
        Some("F71")
    );
    assert_eq!(
        recalled.get(&newest.base64).map(String::as_str),
        Some("F72")
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 3);

    let forgotten = client
        .upload_inline_images("xoxb-a", &[(&oldest, "a")])
        .await;
    assert_eq!(
        forgotten.get(&oldest.base64).map(String::as_str),
        Some("F73")
    );
    assert_eq!(fake.seen("/files.getUploadURLExternal").len(), 4);
    Ok(())
}

#[tokio::test]
async fn message_is_posted_with_escaped_text_and_no_link_previews() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": true, "ts": "1700000000.000100", "channel": "D42" }),
    );
    let client = SlackClient::new(&base, false);
    let built = text_blocks("Disk *full*");

    let posted = client
        .chat_post_message("xoxb-1", "U42", "Deploy <!channel> & <@U1>", &built, None)
        .await?;
    assert_eq!(posted.ts, "1700000000.000100");
    // A message to a member's ID is posted in their DM channel: that is the one named.
    assert_eq!(posted.channel, "D42");
    assert!(!posted.retried_without_thread && !posted.retried_without_images);

    let sent = fake.seen("/chat.postMessage");
    assert_eq!(sent[0].authorization.as_deref(), Some("Bearer xoxb-1"));
    assert_eq!(
        sent[0].json()?,
        json!({
            "channel": "U42",
            "blocks": [section("Disk *full*")],
            "unfurl_links": false,
            "text": "Deploy &lt;!channel&gt; &amp; &lt;@U1&gt;"
        })
    );
    Ok(())
}

#[tokio::test]
async fn message_with_empty_text_is_posted_without_one_into_its_thread() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": true, "ts": "1.2", "channel": "" }),
    );
    let client = SlackClient::new(&base, false);

    let posted = client
        .chat_post_message("xoxb-1", "C1", "", &text_blocks("hi"), Some("1.1"))
        .await?;
    assert_eq!(posted.channel, "C1");
    assert_eq!(
        fake.seen("/chat.postMessage")[0].json()?,
        json!({
            "channel": "C1",
            "blocks": [section("hi")],
            "unfurl_links": false,
            "thread_ts": "1.1"
        })
    );
    Ok(())
}

#[tokio::test]
async fn reply_to_a_deleted_thread_root_is_posted_top_level() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": false, "error": "message_not_found" }),
    );
    let client = SlackClient::new(&base, false);

    let posted = client
        .chat_post_message("xoxb-1", "C1", "t", &text_blocks("hi"), Some("1.1"))
        .await?;
    assert!(posted.retried_without_thread);
    assert_eq!(posted.channel, "C1");
    let sent = fake.seen("/chat.postMessage");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].json()?["thread_ts"], json!("1.1"));
    assert!(sent[1].json()?.get("thread_ts").is_none());
    Ok(())
}

#[tokio::test]
async fn message_slack_refuses_is_an_api_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": false, "error": "channel_not_found" }),
    );
    let client = SlackClient::new(&base, false);

    let err = client
        .chat_post_message("xoxb-1", "C404", "t", &text_blocks("hi"), None)
        .await
        .err()
        .ok_or("expected a refusal")?;
    assert_eq!(api_code(&err), Some("channel_not_found"));
    assert_eq!(fake.seen("/chat.postMessage").len(), 1);
    Ok(())
}

#[tokio::test]
async fn refused_image_block_is_posted_again_as_its_alt_text() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": false, "error": "invalid_blocks" }),
    );
    let client = SlackClient::new(&base, false);
    let built = build_slack_blocks(
        &[SlackBlockInput::Image {
            file_id: "F1".to_owned(),
            alt_text: "graph".to_owned(),
        }],
        &HashMap::new(),
        false,
    );

    let posted = client
        .chat_post_message("xoxb-1", "C1", "t", &built, None)
        .await?;
    assert!(posted.retried_without_images);
    let sent = fake.seen("/chat.postMessage");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].json()?["blocks"][0]["type"], json!("image"));
    assert_eq!(sent[1].json()?["blocks"], json!([section("graph")]));
    Ok(())
}

#[tokio::test]
async fn only_invalid_blocks_reposts_without_images() -> TestResult {
    // Node retries without images only for `invalid_blocks`; a message too
    // long is as long without them.
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": false, "error": "msg_blocks_too_long" }),
    );
    let client = SlackClient::new(&base, false);
    let built = build_slack_blocks(
        &[SlackBlockInput::Image {
            file_id: "F1".to_owned(),
            alt_text: "graph".to_owned(),
        }],
        &HashMap::new(),
        false,
    );

    let err = client
        .chat_post_message("xoxb-1", "C1", "t", &built, None)
        .await
        .err()
        .ok_or("expected a refusal")?;
    assert_eq!(api_code(&err), Some("msg_blocks_too_long"));
    assert_eq!(fake.seen("/chat.postMessage").len(), 1);
    Ok(())
}

#[tokio::test]
async fn invalid_blocks_without_images_to_drop_is_an_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.postMessage",
        StatusCode::OK,
        json!({ "ok": false, "error": "invalid_blocks" }),
    );
    let client = SlackClient::new(&base, false);

    let err = client
        .chat_post_message("xoxb-1", "C1", "t", &text_blocks("hi"), None)
        .await
        .err()
        .ok_or("expected a refusal")?;
    assert_eq!(api_code(&err), Some("invalid_blocks"));
    assert_eq!(fake.seen("/chat.postMessage").len(), 1);
    Ok(())
}

#[tokio::test]
async fn http_error_with_an_html_body_is_reported_by_its_status() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    for _ in 0..4 {
        fake.reply(
            "/chat.postMessage",
            StatusCode::BAD_GATEWAY,
            "text/html",
            "<html>Bad gateway</html>",
        );
    }
    let mut client = SlackClient::new(&base, false);
    client.retry_base_delay = Duration::ZERO;

    let err = client
        .chat_post_message("xoxb-1", "C1", "t", &text_blocks("hi"), None)
        .await
        .err()
        .ok_or("expected an HTTP error")?;
    match err {
        SlackError::Api { code, message } => {
            assert_eq!(code, "HTTP 502");
            assert_eq!(message, "<html>Bad gateway</html>");
        }
        other => return Err(format!("expected an API error, got {other}").into()),
    }
    assert_eq!(fake.seen("/chat.postMessage").len(), 4);
    Ok(())
}

#[tokio::test]
async fn ok_answer_that_is_not_json_is_a_transport_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply("/chat.update", StatusCode::OK, "text/plain", "ok");
    let client = SlackClient::new(&base, false);

    let err = client
        .chat_update("xoxb-1", "C1", "1.1", "t", &[])
        .await
        .err()
        .ok_or("expected a transport error")?;
    assert!(matches!(err, SlackError::Transport(_)));
    Ok(())
}

#[tokio::test]
async fn unreachable_slack_api_is_a_transport_error() -> TestResult {
    let client = SlackClient::new(closed_base().await?, false);
    let err = client
        .chat_post_message("xoxb-1", "C1", "t", &text_blocks("hi"), None)
        .await
        .err()
        .ok_or("expected a transport error")?;
    assert!(matches!(err, SlackError::Transport(_)));
    Ok(())
}

#[tokio::test]
async fn update_sends_escaped_text_and_leaves_empty_text_out() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, false);
    let blocks = [json!({ "type": "divider" })];

    let answer = client
        .chat_update("xoxb-1", "C1", "1.1", "a < b", &blocks)
        .await?;
    assert_eq!(answer, json!({ "ok": true }));
    client
        .chat_update("xoxb-1", "C1", "1.1", "", &blocks)
        .await?;

    let sent = fake.seen("/chat.update");
    assert_eq!(
        sent[0].json()?,
        json!({ "channel": "C1", "ts": "1.1", "blocks": blocks, "text": "a &lt; b" })
    );
    assert_eq!(
        sent[1].json()?,
        json!({ "channel": "C1", "ts": "1.1", "blocks": blocks })
    );
    Ok(())
}

#[tokio::test]
async fn deleting_a_message_slack_no_longer_has_succeeds() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.delete",
        StatusCode::OK,
        json!({ "ok": false, "error": "message_not_found" }),
    );
    let client = SlackClient::new(&base, false);

    let answer = client.chat_delete("xoxb-1", "C1", "1.1").await?;
    assert_eq!(answer, json!({ "ok": false, "error": "message_not_found" }));
    assert_eq!(
        fake.seen("/chat.delete")[0].json()?,
        json!({ "channel": "C1", "ts": "1.1" })
    );
    Ok(())
}

#[tokio::test]
async fn delete_slack_refuses_is_an_api_error() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply_json(
        "/chat.delete",
        StatusCode::OK,
        json!({ "ok": false, "error": "cant_delete_message" }),
    );
    let client = SlackClient::new(&base, false);

    let err = client
        .chat_delete("xoxb-1", "C1", "1.1")
        .await
        .err()
        .ok_or("expected a refusal")?;
    assert_eq!(api_code(&err), Some("cant_delete_message"));
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_text_goes_as_section_blocks_without_top_level_text() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, false);

    client
        .send_incoming_webhook(&format!("{base}/services/T/B/X"), "*Deploy* done", None)
        .await?;
    assert_eq!(
        fake.seen("/services/T/B/X")[0].json()?,
        json!({ "blocks": [section("*Deploy* done")] })
    );
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_long_text_is_split_into_3000_character_sections() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, false);
    let (first, second) = ("a".repeat(2_990), "b".repeat(2_990));

    client
        .send_incoming_webhook(
            &format!("{base}/services/T/B/X"),
            &format!("{first}\n{second}"),
            None,
        )
        .await?;
    assert_eq!(
        fake.seen("/services/T/B/X")[0].json()?,
        json!({ "blocks": [section(&first), section(&second)] })
    );
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_empty_text_is_one_empty_section() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, false);

    client
        .send_incoming_webhook(&format!("{base}/services/T/B/X"), "", None)
        .await?;
    assert_eq!(
        fake.seen("/services/T/B/X")[0].json()?,
        json!({ "blocks": [section("")] })
    );
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_blocks_are_sent_with_the_text() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, false);
    let blocks = [json!({ "type": "divider" })];

    client
        .send_incoming_webhook(&format!("{base}/services/T/B/X"), "hi", Some(&blocks))
        .await?;
    assert_eq!(
        fake.seen("/services/T/B/X")[0].json()?,
        json!({ "text": "hi", "blocks": blocks })
    );
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_refusal_reports_status_and_body() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    fake.reply(
        "/services/T/B/X",
        StatusCode::NOT_FOUND,
        "text/plain",
        "no_service",
    );
    let client = SlackClient::new(&base, false);

    let err = client
        .send_incoming_webhook(&format!("{base}/services/T/B/X"), "hi", None)
        .await
        .err()
        .ok_or("expected a refusal")?;
    match err {
        SlackError::Api { code, message } => {
            assert_eq!(code, "HTTP 404");
            assert_eq!(message, "no_service");
        }
        other => return Err(format!("expected an API error, got {other}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn unreachable_incoming_webhook_is_a_transport_error() -> TestResult {
    let client = SlackClient::new("http://127.0.0.1:9", false);
    let nowhere = closed_base().await?;
    let err = client
        .send_incoming_webhook(&format!("{nowhere}/services/T/B/X"), "hi", None)
        .await
        .err()
        .ok_or("expected a transport error")?;
    assert!(matches!(err, SlackError::Transport(_)));
    Ok(())
}

#[tokio::test]
async fn enforced_client_sends_nothing_to_a_webhook_off_hooks_slack_com() -> TestResult {
    let (fake, base) = FakeSlack::start().await?;
    let client = SlackClient::new(&base, true);

    let err = client
        .send_incoming_webhook(&format!("{base}/services/T/B/X"), "hi", None)
        .await
        .err()
        .ok_or("expected a refusal")?;
    assert!(matches!(err, SlackError::Validation(_)));
    assert_eq!(fake.request_count(), 0);
    Ok(())
}
