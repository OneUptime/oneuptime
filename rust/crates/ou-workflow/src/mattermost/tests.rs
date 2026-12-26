//! The cases of Node's `MattermostWebhook.test.ts` and `MattermostSendMessageToChannel.test.ts`.

use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use ou_http_kit::WEBHOOK_PRIVATE_NETWORK_HINT;
use ou_notifications::tries::WayOut;
use ou_sandbox::SandboxError;
use parking_lot::Mutex;
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::PrivateKeyDer;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::*;
use crate::step_log::StepLog;
use crate::test_step_context::{StaticDns, StepHarness, TEST_HOST};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOOK_ID: &str = "3fd8pjcne7ry5bauiz8kpfo3hy";
/// What OneUptime says it is in these tests.
const TEST_AGENT: &str = "OneUptime/1.2.3 (+https://oneuptime.com)";

/// What the tests' Mattermost does with a message.
#[derive(Clone)]
enum Answer {
    /// Answers with a status, headers of its own (each ending in a line break) and a body.
    Http(u16, String, String),
    /// Closes the connection.
    HangUp,
    /// Says nothing at all.
    Nothing,
}

impl Answer {
    fn ok() -> Self {
        Self::said(200, "ok")
    }

    fn said(status: u16, body: &str) -> Self {
        Self::Http(status, String::new(), body.to_string())
    }

    /// An error as Mattermost's API writes each of them.
    fn refusal(status: u16, id: &str, message: &str) -> Self {
        let body = json!({
            "id": id,
            "message": message,
            "detailed_error": "",
            "request_id": "r",
            "status_code": status,
        });
        Self::said(status, &body.to_string())
    }
}

/// One request as it came in: its first line and headers, and its body.
#[derive(Clone)]
struct Received {
    head: String,
    body: Value,
}

struct FakeMattermost {
    port: u16,
    received: Arc<Mutex<Vec<Received>>>,
}

impl FakeMattermost {
    async fn answering(answer: Answer) -> io::Result<Self> {
        Self::answering_in_turn(vec![answer]).await
    }

    /// One that gives each of `answers` once, and the last from then on.
    async fn answering_in_turn(answers: Vec<Answer>) -> io::Result<Self> {
        Self::start(answers, None).await
    }

    /// One that speaks TLS, with a certificate for [`TEST_HOST`] that signs itself.
    async fn with_own_certificate() -> Result<Self, Box<dyn std::error::Error>> {
        let key = KeyPair::generate()?;
        let certificate = CertificateParams::new(vec![TEST_HOST.to_string()])?.self_signed(&key)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivateKeyDer::try_from(key.serialize_der())?,
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        Ok(Self::start(vec![Answer::ok()], Some(acceptor)).await?)
    }

    async fn start(answers: Vec<Answer>, tls: Option<TlsAcceptor>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        tokio::spawn(async move {
            let mut answers = VecDeque::from(answers);
            while let Ok((stream, _)) = listener.accept().await {
                let next = if answers.len() > 1 {
                    answers.pop_front()
                } else {
                    answers.front().cloned()
                };
                let Some(answer) = next else { break };
                let (tls, log) = (tls.clone(), Arc::clone(&log));
                tokio::spawn(async move {
                    match tls {
                        Some(tls) => answer_one(tls.accept(stream).await?, &answer, &log).await,
                        None => answer_one(stream, &answer, &log).await,
                    }
                });
            }
        });
        Ok(Self { port, received })
    }

    fn url(&self) -> String {
        format!("http://{TEST_HOST}:{}/hooks/{HOOK_ID}", self.port)
    }

    fn bodies(&self) -> Vec<Value> {
        let received = self.received.lock();
        received
            .iter()
            .map(|request| request.body.clone())
            .collect()
    }
}

/// Reads one request off `stream`, and answers it.
async fn answer_one(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    answer: &Answer,
    received: &Mutex<Vec<Received>>,
) -> io::Result<()> {
    let mut read = Vec::new();
    let head_end = loop {
        if stream.read_buf(&mut read).await? == 0 {
            return Ok(());
        }
        if !read.starts_with(b"P") {
            // Not a request in plain HTTP: a client that speaks TLS to this port.
            return stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        }
        if let Some(at) = read.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&read[..head_end]).to_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .and_then(|length| length.parse::<usize>().ok())
        .unwrap_or_default();
    while read.len() < head_end + length {
        if stream.read_buf(&mut read).await? == 0 {
            break;
        }
    }
    received.lock().push(Received {
        head,
        body: serde_json::from_slice(&read[head_end..]).unwrap_or_default(),
    });
    match answer {
        Answer::Http(status, headers, body) => {
            let answer = format!(
                "HTTP/1.1 {status} Said\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).await?;
            stream.shutdown().await
        }
        Answer::HangUp => Ok(()),
        Answer::Nothing => std::future::pending().await,
    }
}

fn settings(args: Value) -> Map<String, Value> {
    args.as_object().cloned().unwrap_or_default()
}

/// Runs the step with the harness's policy, names, time and logs: its port and what it returned.
async fn run(harness: &mut StepHarness, args: Value) -> Result<(String, Value), WorkflowError> {
    let (policy, dns) = (harness.policy.clone(), Arc::clone(&harness.dns));
    let sender = MattermostSender {
        policy: &policy,
        dns_lookup: dns.as_ref(),
        user_agent: TEST_AGENT,
        tries: Tries {
            first_wait: Duration::from_millis(1),
            ..WayOut::OwnChatPost.tries()
        },
    };
    let outcome =
        run_mattermost_send_message(&settings(args), &sender, &mut harness.context()).await?;
    Ok((outcome.execute_port, outcome.return_values.into()))
}

/// What the Error output says of a message sent with `args`, which the log says too.
async fn failure(
    harness: &mut StepHarness,
    args: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let (port, values) = run(harness, args).await?;
    let error = values["error"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        (port.as_str(), &values),
        ("error", &json!({ "error": error }))
    );
    assert_eq!(harness.logs.last(), Some(&error));
    Ok(error)
}

/// Why a run stops at a step with `args`: a mistake in its settings.
async fn stop(args: Value) -> Result<String, String> {
    let mut harness = StepHarness::new();
    // No name is looked up, let alone called: every lookup here would fail in other words.
    harness.dns = Arc::new(StaticDns(None));
    match run(&mut harness, args).await {
        Err(WorkflowError::BadData(problem)) if harness.logs.is_empty() => Ok(problem),
        other => Err(format!("{other:?}, {:?}", harness.logs)),
    }
}

#[test]
fn the_url_is_an_incoming_webhooks() {
    let id = HOOK_ID;
    let good = [
        format!("https://mattermost.example.com/hooks/{id}"),
        format!("http://mattermost.example.com/hooks/{id}"),
        format!("https://mattermost.example.com:8065/hooks/{id}"),
        format!("https://example.com/mattermost/hooks/{id}"),
        format!("https://example.com/a/b/c/hooks/{id}"),
        format!("https://acme.cloud.mattermost.com/hooks/{id}"),
        format!("http://10.0.0.5:8065/hooks/{id}"),
        format!("http://[fd00::1]:8065/hooks/{id}"),
        format!("https://chat.example.com/hooks/{}", "0".repeat(26)),
        format!("https://chat.example.com/hooks/{}", "z".repeat(26)),
    ];
    for url in &good {
        let read = read_webhook_url(url).map(|url| url.to_string());
        assert_eq!(read.as_ref(), Ok(url));
    }

    let not_found = " not found. Paste the URL Mattermost shows for the webhook under Integrations, Incoming Webhooks.";
    let not_a_url = " is not a URL. It looks like https://mattermost.example.com/hooks/ and then the webhook's ID.";
    let scheme = " must start with https:// (or http:// for a server without TLS).";
    let user = " must not hold a user name or a password.";
    let after = " ends with the webhook's ID: nothing goes after it, no ? and no #.";
    let other = " is not an incoming webhook's URL. It is the server's address, then /hooks/ and the webhook's ID of 26 lowercase letters and digits, as Mattermost shows it under Integrations, Incoming Webhooks.";
    let blank = " holds a space, a line break or a backslash, which a webhook's URL never does. Paste it again, exactly as Mattermost shows it.";
    let host = "mattermost.example.com";
    let bad = [
        (String::new(), not_found),
        (host.to_string(), not_a_url),
        (format!("{host}/hooks/{id}"), not_a_url),
        (format!("ftp://{host}/hooks/{id}"), scheme),
        (format!("ws://{host}/hooks/{id}"), scheme),
        (format!("file:///etc/hooks/{id}"), scheme),
        (format!("javascript:alert(1)//hooks/{id}"), scheme),
        // What the URL parser would read as a webhook's URL, but nobody pastes.
        (format!("HTTPS://{host}/hooks/{id}"), scheme),
        (format!("https:/{host}/hooks/{id}"), scheme),
        (format!("https://user@{host}/hooks/{id}"), user),
        (format!("https://user:pass@{host}/hooks/{id}"), user),
        (format!("https://evil.example@{host}/hooks/{id}"), user),
        (format!("https:///hooks/{id}"), " has no server in it."),
        (format!("https://{host}/hooks/{id}?a=b"), after),
        (format!("https://{host}/hooks/{id}?"), after),
        (format!("https://{host}/hooks/{id}#"), after),
        (format!("https://{host}/hooks/{id}/"), other),
        (format!("https://{host}/hooks/{id}x"), other),
        (format!("https://{host}/hooks/{}", &id[1..]), other),
        (format!("https://{host}/hooks/{}-", &id[1..]), other),
        (format!("https://{host}/hooks/{}", id.to_uppercase()), other),
        (format!("https://{host}/hooks/commands/{id}"), other),
        (format!("https://{host}/hooks/x/../{id}"), other),
        (format!("https://{host}/hooks/./{id}"), other),
        (format!("https://{host}/hooks/{id}/../../admin"), other),
        (format!("https://{host}/hooks/"), other),
        (format!("https://{host}/hooks"), other),
        (format!("https://{host}/"), other),
        (format!("https://{host}"), other),
        (format!("https://{host}/api/v4/posts"), other),
        (format!("https://{host}/hooks/ {id}"), blank),
        (format!("https://{host} /hooks/{id}"), blank),
        (format!("https://{host}\\hooks\\{id}"), blank),
        (
            format!("https://{host}\\@169.254.169.254/hooks/{id}"),
            blank,
        ),
        (format!("https://{host}/hooks/{id}\n"), blank),
        (
            format!("https://{host}/{}hooks/{id}", "a/".repeat(1100)),
            " is too long to be a webhook's URL.",
        ),
    ];
    for (url, problem) in &bad {
        let read = read_webhook_url(url).map(|url| url.to_string());
        assert_eq!(read, Err(format!("{URL_LABEL}{problem}")), "{url}");
    }
}

#[test]
fn a_channel_a_username_and_an_icon_are_read_as_mattermost_takes_them() {
    let longest = "a".repeat(MAX_NAME_LENGTH);
    let channels = [
        ("town-square", "town-square"),
        ("~town-square", "town-square"),
        ("#town-square", "town-square"),
        ("TOWN-SQUARE", "town-square"),
        (" ops_alerts ", "ops_alerts"),
        ("off-topic.2026", "off-topic.2026"),
        ("@jane.doe", "@jane.doe"),
        ("@JANE_DOE", "@jane_doe"),
        ("#@jane", "@jane"),
        (&longest, &longest),
        // A direct message's channel, as its URL names it.
        (
            "4xp9fdt77pncbef59f4k1qe83o__9a6u3eqz9fbjxctjo4ixnmz4ie",
            "4xp9fdt77pncbef59f4k1qe83o__9a6u3eqz9fbjxctjo4ixnmz4ie",
        ),
    ];
    for (typed, channel) in channels {
        assert_eq!(read_channel(typed), Ok(channel.to_string()), "{typed}");
    }
    let shown = "Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under: lowercase letters, digits, '-' and '_'.";
    let none = "Channel needs a channel's name, such as town-square, or @ and a username for a direct message.";
    let long = "Channel is longer than a Mattermost channel's name can be (64 characters).";
    let refused = [
        ("Town Square".to_string(), shown),
        ("#ops,#dev".to_string(), shown),
        ("op\ns".to_string(), shown),
        ("ops\0".to_string(), shown),
        ("ops/dev".to_string(), shown),
        ("ops🚨".to_string(), shown),
        (
            "@jane doe".to_string(),
            "Channel takes @ and a username for a direct message, such as @jane.doe: lowercase letters, digits, '.', '-' and '_'.",
        ),
        ("@".to_string(), none),
        ("#".to_string(), none),
        ("~".to_string(), none),
        ("a".repeat(MAX_NAME_LENGTH + 1), long),
        (format!("@{}", "a".repeat(MAX_NAME_LENGTH + 1)), long),
    ];
    for (typed, problem) in refused {
        assert_eq!(read_channel(&typed), Err(problem.to_string()), "{typed}");
    }

    let too_long = "Username can be at most 64 characters, as a Mattermost username can.";
    let one_line = "Username must be one line, without line breaks or tabs.";
    let longest = "x".repeat(MAX_NAME_LENGTH);
    for (typed, username) in [
        ("  OneUptime Alerts  ".to_string(), Ok("OneUptime Alerts")),
        ("Ünïcödé 🚨".to_string(), Ok("Ünïcödé 🚨")),
        (String::new(), Ok("")),
        (longest.clone(), Ok(longest.as_str())),
        // Mattermost counts as JavaScript does: this is 65.
        (format!("{}🚨", "x".repeat(63)), Err(too_long)),
        ("x".repeat(MAX_NAME_LENGTH + 1), Err(too_long)),
        ("One\nUptime".to_string(), Err(one_line)),
        ("One\tUptime".to_string(), Err(one_line)),
        ("One\u{7f}Uptime".to_string(), Err(one_line)),
    ] {
        let expected = username.map(str::to_string).map_err(str::to_string);
        assert_eq!(read_username(&typed), expected, "{typed}");
    }

    for (typed, icon_url) in [
        (
            " https://example.com/oneuptime.png ",
            "https://example.com/oneuptime.png",
        ),
        (
            "http://example.com/icon.svg?size=64",
            "http://example.com/icon.svg?size=64",
        ),
    ] {
        assert_eq!(read_icon_url(typed), Ok(icon_url.to_string()));
    }
    for typed in [
        "icon.png".to_string(),
        "//example.com/icon.png".to_string(),
        "javascript:alert(1)".to_string(),
        "data:image/png;base64,AAAA".to_string(),
        "file:///etc/passwd".to_string(),
        "ftp://example.com/icon.png".to_string(),
        format!("https://example.com/{}.png", "a".repeat(3000)),
    ] {
        assert_eq!(
            read_icon_url(&typed),
            Err("Icon URL must be the https:// address of a picture, such as https://example.com/oneuptime.png.".to_string()),
            "{typed}"
        );
    }
}

#[tokio::test]
async fn a_setting_that_can_never_work_stops_the_run_before_anything_is_sent() -> TestResult {
    let url = format!("https://{TEST_HOST}/hooks/{HOOK_ID}");
    let not_found = format!("{URL_LABEL} not found. Paste the URL Mattermost shows for the webhook under Integrations, Incoming Webhooks.");
    let cases = [
        (json!({ "text": "Deploy finished" }), not_found.clone()),
        (json!({ "webhook-url": " \n ", "text": "Deploy finished" }), not_found),
        (
            json!({ "webhook-url": format!("{url}?channel=ops"), "text": "Deploy finished" }),
            format!("{URL_LABEL} ends with the webhook's ID: nothing goes after it, no ? and no #."),
        ),
        (json!({ "webhook-url": url }), "Mattermost message not found.".to_string()),
        (json!({ "webhook-url": url, "text": "" }), "Mattermost message not found.".to_string()),
        (
            json!({ "webhook-url": url, "text": "  \n\t " }),
            "Message Text has nothing to send: it is blank.".to_string(),
        ),
        (
            json!({ "webhook-url": url, "text": "Deploy finished", "channel": "@" }),
            "Channel needs a channel's name, such as town-square, or @ and a username for a direct message.".to_string(),
        ),
        (
            json!({ "webhook-url": url, "text": "Deploy finished", "username": "One\nUptime" }),
            "Username must be one line, without line breaks or tabs.".to_string(),
        ),
        (
            json!({ "webhook-url": url, "text": "Deploy finished", "icon-url": "oneuptime.png" }),
            "Icon URL must be the https:// address of a picture, such as https://example.com/oneuptime.png.".to_string(),
        ),
    ];
    for (args, problem) in cases {
        assert_eq!(stop(args).await, Ok(problem));
    }
    Ok(())
}

#[tokio::test]
async fn a_message_is_posted_as_mattermost_takes_it() -> TestResult {
    let mut harness = StepHarness::new();
    let server = FakeMattermost::answering(Answer::ok()).await?;
    let text = ":rotating_light: **Incident 42**\n_Severity:_ Critical | @channel\n> quoted `code` <https://example.com|link> 🚨  ";
    let messages = [
        (
            json!({
                "webhook-url": format!("  {}\r\n", server.url()),
                "text": text,
                "channel": " ~Ops-Alerts ",
                "username": "  OneUptime  ",
                "icon-url": " https://example.com/oneuptime.png ",
            }),
            json!({
                "text": text,
                "channel": "ops-alerts",
                "username": "OneUptime",
                "icon_url": "https://example.com/oneuptime.png",
            }),
            "Mattermost took the message for ops-alerts.",
        ),
        (
            json!({
                "webhook-url": server.url(),
                "text": 42,
                "channel": "   ",
                "username": "",
                "icon-url": null,
            }),
            json!({ "text": "42" }),
            "Mattermost took the message.",
        ),
        (
            json!({
                "webhook-url": format!("http://{TEST_HOST}:{}/chat/mattermost/hooks/{HOOK_ID}", server.port),
                "text": { "incident": "42" },
            }),
            json!({ "text": "{\"incident\":\"42\"}" }),
            "Mattermost took the message.",
        ),
    ];
    for (args, _, line) in &messages {
        harness.logs = StepLog::default();
        let ran = run(&mut harness, args.clone()).await?;
        assert_eq!(ran, ("success".to_string(), json!({})));
        assert_eq!(harness.logs, vec![line.to_string()]);
    }
    let sent: Vec<Value> = messages.iter().map(|(_, sent, _)| sent.clone()).collect();
    assert_eq!(server.bodies(), sent);

    let heads: Vec<String> = server
        .received
        .lock()
        .iter()
        .map(|request| request.head.clone())
        .collect();
    assert!(heads[0].starts_with(&format!("post /hooks/{HOOK_ID} http/1.1\r\n")));
    assert!(heads[2].starts_with(&format!(
        "post /chat/mattermost/hooks/{HOOK_ID} http/1.1\r\n"
    )));
    for header in [
        "content-type: application/json",
        "accept: application/json",
        &format!("user-agent: {}", TEST_AGENT.to_lowercase()),
        &format!("host: {TEST_HOST}:{}", server.port),
    ] {
        assert!(
            heads[0].lines().any(|line| line == header),
            "{header}: {}",
            heads[0]
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_message_longer_than_a_post_is_cut_to_one_and_the_log_says_so() -> TestResult {
    let mut harness = StepHarness::new();
    let server = FakeMattermost::answering(Answer::ok()).await?;
    let fits = "x".repeat(MATTERMOST_MAX_MESSAGE_CHARS);
    for text in [
        fits.clone(),
        format!("Deploy log:\n{}", "step finished\n".repeat(2000)),
        format!("{}{}", "a".repeat(16_000), "🚨".repeat(1000)),
        "A".repeat(16 * 1024 * 1024),
    ] {
        let ran = run(
            &mut harness,
            json!({ "webhook-url": server.url(), "text": text }),
        )
        .await?;
        assert_eq!(ran.0, "success");
    }
    let sent: Vec<String> = server
        .bodies()
        .iter()
        .map(|body| js::to_text(body.get("text")))
        .collect();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[0], fits);
    for cut in &sent[1..] {
        assert!(js::utf16_len(cut) <= MATTERMOST_MAX_MESSAGE_CHARS);
        assert!(cut.ends_with(TRUNCATED_TEXT_NOTE));
    }
    // Cut between lines, not inside one, and not inside an emoji.
    let kept = sent[1].trim_end_matches(TRUNCATED_TEXT_NOTE);
    assert!(kept.starts_with("Deploy log:\nstep finished\n") && kept.ends_with("step finished"));
    assert!(sent[2]
        .trim_end_matches(TRUNCATED_TEXT_NOTE)
        .ends_with('🚨'));

    let took = "Mattermost took the message.";
    let was_cut = "Message Text is longer than a Mattermost post can be (16,383 characters), so it was cut to fit and ends with \"… (truncated — see OneUptime for the full text)\".";
    assert_eq!(
        harness.logs,
        [took, was_cut, took, was_cut, took, was_cut, took]
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_not_a_yes_takes_error_and_says_why() -> TestResult {
    let page = "<html><body>502 Bad Gateway nginx INTERNAL-DETAIL</body></html>";
    let cases = [
        (
            Answer::refusal(404, "web.incoming_webhook.invalid.app_error", "Invalid webhook."),
            "Mattermost refused the message (HTTP 404 Not Found): Invalid webhook. The webhook may have been deleted: add a new one, and use its URL.",
        ),
        (
            Answer::refusal(501, "web.incoming_webhook.disabled.app_error", "Incoming webhooks have been disabled by the system admin."),
            "Mattermost could not take the message (HTTP 501 Not Implemented): Incoming webhooks have been disabled by the system admin. A Mattermost system admin turns incoming webhooks on in the System Console, under Integrations.",
        ),
        (
            Answer::refusal(403, "web.incoming_webhook.channel_locked.app_error", "This webhook is not permitted to post to the requested channel."),
            "Mattermost refused the message (HTTP 403 Forbidden): This webhook is not permitted to post to the requested channel. This webhook is locked to its own channel: leave Channel empty, or use a webhook that is not locked.",
        ),
        // It is the webhook's own channel that is gone: Channel is empty.
        (
            Answer::refusal(404, "web.incoming_webhook.channel.app_error", "Couldn't find the channel."),
            "Mattermost refused the message (HTTP 404 Not Found): Couldn't find the channel.",
        ),
        (
            Answer::refusal(403, "api.post.create_post.town_square_read_only", "This channel is read-only. Only members with permission can post here"),
            "Mattermost refused the message (HTTP 403 Forbidden): This channel is read-only. Only members with permission can post here.",
        ),
        (
            Answer::refusal(503, "x", "Try again later!"),
            "Mattermost could not take the message (HTTP 503 Service Unavailable): Try again later!",
        ),
        (
            Answer::said(400, r#" {"message": "Unable to parse incoming data."} "#),
            "Mattermost refused the message (HTTP 400 Bad Request): Unable to parse incoming data.",
        ),
        (
            Answer::said(502, page),
            "Mattermost did not take the message: the server answered HTTP 502 Bad Gateway.",
        ),
        (
            Answer::said(429, "limit exceeded"),
            "Mattermost did not take the message: the server answered HTTP 429 Too Many Requests.",
        ),
        (
            Answer::said(500, r#"{"error": "INTERNAL-DETAIL"}"#),
            "Mattermost did not take the message: the server answered HTTP 500 Internal Server Error.",
        ),
        (
            Answer::said(404, page),
            "Mattermost did not take the message: the server answered HTTP 404 Not Found, and not as Mattermost answers. Check that Mattermost Incoming Webhook URL is the webhook's URL, as Mattermost shows it.",
        ),
        (
            Answer::said(599, ""),
            "Mattermost did not take the message: the server answered HTTP 599.",
        ),
    ];
    let mut harness = StepHarness::new();
    for (answer, said) in cases {
        let is_away = matches!(answer, Answer::Http(429 | 503, ..));
        let server = FakeMattermost::answering(answer).await?;
        let args = json!({ "webhook-url": server.url(), "text": "Deploy finished" });
        assert_eq!(failure(&mut harness, args).await?, said);
        assert_eq!(server.bodies().len(), if is_away { 4 } else { 1 }, "{said}");
    }

    let gone = Answer::refusal(
        404,
        "web.incoming_webhook.channel.app_error",
        "Couldn't find the channel.",
    );
    let server = FakeMattermost::answering(gone).await?;
    let args = json!({ "webhook-url": server.url(), "text": "Deploy finished", "channel": "ops" });
    assert_eq!(
        failure(&mut harness, args).await?,
        "Mattermost refused the message (HTTP 404 Not Found): Couldn't find the channel. Channel takes the channel's name as its URL shows it, such as town-square, not the name it is shown under."
    );

    let created = FakeMattermost::answering(Answer::said(201, "")).await?;
    let args = json!({ "webhook-url": created.url(), "text": "Deploy finished" });
    assert_eq!(run(&mut harness, args).await?.0, "success");
    Ok(())
}

#[tokio::test]
async fn a_redirect_is_not_followed() -> TestResult {
    let mut harness = StepHarness::new();
    for (status, name) in [
        (301, "301 Moved Permanently"),
        (302, "302 Found"),
        (307, "307 Temporary Redirect"),
        (308, "308 Permanent Redirect"),
    ] {
        let elsewhere = FakeMattermost::answering(Answer::ok()).await?;
        let to = format!("Location: {}\r\n", elsewhere.url());
        let body = json!({ "id": "x", "message": "Moved" }).to_string();
        let server = FakeMattermost::answering(Answer::Http(status, to, body)).await?;
        let args = json!({ "webhook-url": server.url(), "text": "Deploy finished" });
        assert_eq!(
            failure(&mut harness, args).await?,
            format!("Mattermost did not take the message: the server answered with a redirect (HTTP {name}), which the step does not follow. Use the webhook's URL exactly as Mattermost shows it, with https:// if the server uses it.")
        );
        assert_eq!((server.bodies().len(), elsewhere.bodies().len()), (1, 0));
    }
    Ok(())
}

#[test]
fn a_reason_is_one_short_line_and_only_mattermosts_own() -> TestResult {
    let settings = read_settings(&settings(json!({
        "webhook-url": format!("https://{TEST_HOST}/hooks/{HOOK_ID}"),
        "text": "x",
    })))?;
    let said = |body: &str| describe_answer(StatusCode::BAD_REQUEST, body, &settings);
    let reason = |message: &str| said(&json!({ "id": "x", "message": message }).to_string());

    let start = "Mattermost refused the message (HTTP 400 Bad Request): ";
    assert_eq!(
        reason("Bad\u{0}thing\r\nhappened\u{202e} here\u{85}. "),
        format!("{start}Bad thing happened here .")
    );
    let long = reason(&format!("Bad thing.{}", " and more".repeat(100)));
    assert!(long.starts_with(&format!("{start}Bad thing. and more")) && long.ends_with('…'));
    assert!(js::utf16_len(&long) <= js::utf16_len(start) + 301);

    // Nothing is left of it once it is cleaned, so it is no reason.
    let no_reason =
        "Mattermost did not take the message: the server answered HTTP 400 Bad Request.";
    assert_eq!(reason("\u{202e}\u{2066}"), no_reason);
    for body in [
        "",
        "ok",
        "null",
        "[]",
        r#"["message"]"#,
        r#"{"message": ""}"#,
        r#"{"message": "   "}"#,
        r#"{"message": 42}"#,
        r#"{"msg": "Invalid webhook."}"#,
        "{not json",
        r#" <html>{"message":"x"}</html>"#,
    ] {
        assert_eq!(said(body), no_reason, "{body}");
    }
    Ok(())
}

/// A company's own server is away for a moment while it is updated. A message that it may have
/// posted all the same is not sent again: the channel would have it twice.
#[tokio::test]
async fn a_message_is_sent_again_when_mattermost_surely_did_not_take_it() -> TestResult {
    let mut harness = StepHarness::new();
    for (answer, port, posts) in [
        (Answer::said(503, ""), "success", 3),
        (Answer::said(429, "limit exceeded"), "success", 3),
        (Answer::said(504, ""), "error", 1),
        (Answer::HangUp, "error", 1),
    ] {
        let answers = vec![answer.clone(), answer, Answer::ok()];
        let server = FakeMattermost::answering_in_turn(answers).await?;
        let args = json!({ "webhook-url": server.url(), "text": "Deploy finished" });
        assert_eq!(run(&mut harness, args).await?.0, port);
        assert_eq!(server.bodies().len(), posts);
    }

    // The run is over before another answer could come.
    harness.remaining_ms = 4_000;
    let away = FakeMattermost::answering(Answer::said(503, "")).await?;
    let args = json!({ "webhook-url": away.url(), "text": "Deploy finished" });
    assert_eq!(
        failure(&mut harness, args).await?,
        "Mattermost did not take the message: the server answered HTTP 503 Service Unavailable."
    );
    assert_eq!(away.bodies().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_message_nothing_answered_takes_error_and_says_why() -> TestResult {
    let mut harness = StepHarness::new();
    let message = |url: String| json!({ "webhook-url": url, "text": "Deploy finished" });

    // Its port is free again once the listener is gone.
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    assert_eq!(
        failure(
            &mut harness,
            message(format!("http://{TEST_HOST}:{closed}/hooks/{HOOK_ID}"))
        )
        .await?,
        "The Mattermost server refused the connection. Check the server and port in Mattermost Incoming Webhook URL."
    );

    let gone = FakeMattermost::answering(Answer::HangUp).await?;
    assert_eq!(
        failure(&mut harness, message(gone.url())).await?,
        "The connection to the Mattermost server closed before it answered, so the message may not have been posted."
    );

    for status in [200, 400] {
        let body = json!({ "message": "x".repeat(200 * 1024) }).to_string();
        let endless = FakeMattermost::answering(Answer::said(status, &body)).await?;
        assert_eq!(
            failure(&mut harness, message(endless.url())).await?,
            "Mattermost's answer was larger than an answer to a webhook can be, so it was not read."
        );
    }

    let own_certificate = FakeMattermost::with_own_certificate().await?;
    let secure = |server: &FakeMattermost| server.url().replace("http://", "https://");
    assert_eq!(
        failure(&mut harness, message(secure(&own_certificate))).await?,
        "The Mattermost server's TLS certificate is not trusted (DEPTH_ZERO_SELF_SIGNED_CERT). A self-hosted install can trust its own certificate authority: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes."
    );
    let plain = FakeMattermost::answering(Answer::ok()).await?;
    assert_eq!(
        failure(&mut harness, message(secure(&plain))).await?,
        "Could not make a TLS connection to the Mattermost server. If it does not use TLS, Mattermost Incoming Webhook URL starts with http://."
    );
    assert!(own_certificate.bodies().is_empty() && plain.bodies().is_empty());

    harness.dns = Arc::new(StaticDns(None));
    assert_eq!(
        failure(&mut harness, message(plain.url())).await?,
        "Mattermost Incoming Webhook URL hostname could not be resolved via DNS."
    );
    Ok(())
}

/// Never finds a name.
#[derive(Debug)]
struct EndlessLookup;

#[async_trait]
impl DnsLookup for EndlessLookup {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn the_step_ends_inside_the_workflows_time() -> TestResult {
    assert_eq!(
        [600_000, 12_000, 4_000, 3_999, 0].map(|run_has| step_time(Duration::from_millis(run_has))),
        [
            Some(Duration::from_secs(30)),
            Some(Duration::from_secs(10)),
            Some(Duration::from_secs(2)),
            None,
            None,
        ]
    );

    let mut harness = StepHarness::new();
    let silent = FakeMattermost::answering(Answer::Nothing).await?;
    let args = json!({ "webhook-url": silent.url(), "text": "Deploy finished" });

    // Two seconds are kept back, which leaves two for the step.
    harness.remaining_ms = 4_000;
    let started = Instant::now();
    assert_eq!(
        failure(&mut harness, args.clone()).await?,
        "Mattermost did not answer within 2 seconds, so the message may not have been posted."
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(silent.bodies().len(), 1);

    harness.dns = Arc::new(EndlessLookup);
    let started = Instant::now();
    assert_eq!(
        failure(&mut harness, args.clone()).await?,
        "Looking up the Mattermost server took all the time the step had, so the message was not sent."
    );
    assert!(started.elapsed() < Duration::from_secs(4));

    harness.remaining_ms = 3_000;
    assert_eq!(
        failure(&mut harness, args).await?,
        "Not enough of the workflow's run time is left to send a message to Mattermost."
    );
    assert_eq!(silent.bodies().len(), 1);
    Ok(())
}

#[test]
fn a_failed_connection_is_told_by_its_code() {
    let not_in_time =
        "Mattermost did not answer within 12 seconds, so the message may not have been posted.";
    let untrusted = |code: &str| {
        format!("The Mattermost server's TLS certificate is not trusted ({code}). A self-hosted install can trust its own certificate authority: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes.")
    };
    let cases = [
        ("ECONNABORTED", not_in_time.to_string()),
        ("ETIMEDOUT", not_in_time.to_string()),
        ("ECONNREFUSED", "The Mattermost server refused the connection. Check the server and port in Mattermost Incoming Webhook URL.".to_string()),
        ("ECONNRESET", "The connection to the Mattermost server closed before it answered, so the message may not have been posted.".to_string()),
        ("EHOSTUNREACH", "The Mattermost server could not be reached from OneUptime (EHOSTUNREACH).".to_string()),
        ("ENETUNREACH", "The Mattermost server could not be reached from OneUptime (ENETUNREACH).".to_string()),
        ("ERR_TLS_CERT_ALTNAME_INVALID", "The Mattermost server's TLS certificate is not for the server named in Mattermost Incoming Webhook URL.".to_string()),
        ("CERT_HAS_EXPIRED", "The Mattermost server's TLS certificate is not valid now (CERT_HAS_EXPIRED).".to_string()),
        ("CERT_NOT_YET_VALID", "The Mattermost server's TLS certificate is not valid now (CERT_NOT_YET_VALID).".to_string()),
        ("DEPTH_ZERO_SELF_SIGNED_CERT", untrusted("DEPTH_ZERO_SELF_SIGNED_CERT")),
        ("UNABLE_TO_VERIFY_LEAF_SIGNATURE", untrusted("UNABLE_TO_VERIFY_LEAF_SIGNATURE")),
        ("EPROTO", "Could not make a TLS connection to the Mattermost server. If it does not use TLS, Mattermost Incoming Webhook URL starts with http://.".to_string()),
        ("ERR_SSL_WRONG_VERSION_NUMBER", "Could not make a TLS connection to the Mattermost server. If it does not use TLS, Mattermost Incoming Webhook URL starts with http://.".to_string()),
        ("HPE_INVALID_CONSTANT", "Could not reach the Mattermost server (HPE_INVALID_CONSTANT).".to_string()),
        ("", "Could not reach the Mattermost server.".to_string()),
    ];
    for (code, said) in cases {
        assert_eq!(describe_failure(code, Duration::from_secs(12)), said);
    }
    let rounded = [400, 1_400, 2_500].map(|ms| seconds(Duration::from_millis(ms)));
    assert_eq!(rounded, [1, 1, 3]);
}

#[tokio::test]
async fn a_message_goes_only_where_the_address_guard_lets_it() -> TestResult {
    let mut harness = StepHarness::new();
    let server = FakeMattermost::answering(Answer::ok()).await?;
    let message = |url: String| json!({ "webhook-url": url, "text": "Deploy finished" });
    let forbidden = " a private, loopback, or link-local address and is not allowed.".to_string();

    // Refused whether or not an administrator allows private networks.
    for allow_private_networks in [false, true] {
        harness.policy = SsrfPolicy {
            allow_private_networks,
            ..SsrfPolicy::default()
        };
        for host in [
            format!("127.0.0.1:{}", server.port),
            "169.254.169.254".to_string(),
            "[::1]".to_string(),
            "localhost".to_string(),
            "metadata.google.internal".to_string(),
            "0.0.0.0".to_string(),
        ] {
            let error = failure(
                &mut harness,
                message(format!("http://{host}/hooks/{HOOK_ID}")),
            );
            assert_eq!(error.await?, format!("{URL_LABEL} points to{forbidden}"));
        }
        let error = failure(&mut harness, message(server.url())).await?;
        assert_eq!(error, format!("{URL_LABEL} resolves to{forbidden}"));
    }

    // A private network's, unless one does; and with no word on which where the server is shared.
    let private = message(format!("http://{TEST_HOST}/hooks/{HOOK_ID}"));
    harness.dns = Arc::new(StaticDns(Some(vec![IpAddr::V4(Ipv4Addr::new(
        10, 1, 2, 3,
    ))])));
    harness.policy = SsrfPolicy::default();
    assert_eq!(
        failure(&mut harness, private.clone()).await?,
        format!("{URL_LABEL} resolves to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}")
    );
    harness.policy.opaque_errors = true;
    assert_eq!(
        failure(&mut harness, private).await?,
        format!("{URL_LABEL} could not be reached.")
    );
    assert!(server.bodies().is_empty());
    Ok(())
}

#[tokio::test]
async fn nothing_the_step_says_gives_the_webhook_away() -> TestResult {
    let echoed = json!({ "message": format!("Cannot POST /hooks/{HOOK_ID}") }).to_string();
    let to = format!("Location: http://{TEST_HOST}/hooks/{HOOK_ID}\r\n");
    let answers = [
        Answer::ok(),
        Answer::refusal(
            404,
            "web.incoming_webhook.invalid.app_error",
            "Invalid webhook.",
        ),
        Answer::said(404, &echoed),
        Answer::said(502, &format!("<html>{HOOK_ID}</html>")),
        Answer::Http(302, to, String::new()),
        Answer::HangUp,
    ];
    let mut harness = StepHarness::new();
    let mut returned = Vec::new();
    for answer in answers {
        let server = FakeMattermost::answering(answer).await?;
        for url in [server.url(), server.url().replace("http://", "https://")] {
            let args = json!({ "webhook-url": url, "text": "Deploy finished" });
            returned.push(run(&mut harness, args).await?.1.to_string());
        }
    }
    harness.policy = SsrfPolicy::default();
    let guarded =
        json!({ "webhook-url": format!("http://127.0.0.1/hooks/{HOOK_ID}"), "text": "x" });
    returned.push(run(&mut harness, guarded).await?.1.to_string());

    assert_eq!((returned.len(), harness.logs.len()), (13, 13));
    assert!(returned
        .iter()
        .any(|said| said.contains("Cannot POST [webhook URL]")));
    for said in returned.iter().chain(harness.logs.iter()) {
        assert!(!said.contains(HOOK_ID), "{said}");
    }
    Ok(())
}
