//! SMTP sessions as Node's MailService holds them through nodemailer, pinned to
//! what Node did against a scripted local server
//! (`tests/fixtures/node_email/smtp_sessions.json`): the commands of a send's
//! first try, how many tries it made, and the error it ended with or the id it
//! answered. The same script is played to the Rust transport here.
//!
//! The server's TLS certificate is made for each run, never kept.
use crate::email_support::TINY_PNG_B64;
use ou_http_kit::testing::SilentAddress;
use ou_markdown::email::EmailInlineImage;
use ou_notifications::email::{
    EmailError, EmailMessage, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts, SmtpTlsMode,
    SmtpTransport,
};
use ou_notifications::email_mime::{local_hostname, smtp_client_name};
use ou_tls::testing::{accept, Certificate, Key, Speaks, SslContext, TestError, Wanted};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const BOUND: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct Fixture {
    scenarios: Vec<Scenario>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Scenario {
    name: String,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    auth: bool,
    password: Option<String>,
    #[serde(default)]
    images: bool,
    from: String,
    to: String,
    cc: Vec<String>,
    #[serde(default)]
    direct: bool,
    greeting: Option<String>,
    ehlo: String,
    ehlo_after_tls: Option<String>,
    rules: Vec<(String, String)>,
    data_answer: Option<String>,
    session: Vec<String>,
    outcome: Outcome,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    message_id: Option<String>,
    error: Option<NodeError>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct NodeError {
    message: String,
    response_code: Option<u16>,
    response: Option<String>,
}

impl Scenario {
    /// What the scripted server answers `line`, as the generator's server does.
    fn reply(&self, line: &str, secured: bool) -> String {
        if line.starts_with("EHLO") {
            let after_tls = self.ehlo_after_tls.as_ref().filter(|_| secured);
            return after_tls.unwrap_or(&self.ehlo).clone();
        }
        let rule = self.rules.iter().find(|(prefix, _)| {
            if prefix.is_empty() {
                line.is_empty()
            } else {
                line.starts_with(prefix.as_str())
            }
        });
        if let Some((_, answer)) = rule {
            return answer.clone();
        }
        let verb = line
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        match verb.as_str() {
            "HELO" => "250 fake.smtp.test\r\n",
            "STARTTLS" => "220 2.0.0 Ready to start TLS\r\n",
            "AUTH" => "235 2.7.0 Authentication successful\r\n",
            "MAIL" => "250 2.1.0 Ok\r\n",
            "RCPT" => "250 2.1.5 Ok\r\n",
            "DATA" => "354 End data with <CR><LF>.<CR><LF>\r\n",
            "QUIT" => "221 2.0.0 Bye\r\n",
            _ => "502 5.5.2 Error: command not recognized\r\n",
        }
        .to_owned()
    }
}

type Log = Arc<Mutex<Vec<String>>>;

/// What a conversation ended with: the connection closed, or the plain
/// stream to secure after `STARTTLS`.
enum Next<S> {
    Done,
    Upgrade(S),
}

/// Answers the client on `stream` as `scenario` scripts it, writing each line
/// it reads to `log` (a message as `<message>`).
async fn converse<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    secured: bool,
    scenario: &Scenario,
    log: &Log,
) -> std::io::Result<Next<S>> {
    let mut reader = BufReader::new(stream);
    let mut in_data = false;
    loop {
        let mut raw = Vec::new();
        if reader.read_until(b'\n', &mut raw).await? == 0 {
            return Ok(Next::Done);
        }
        if in_data {
            if raw == b".\r\n" {
                in_data = false;
                log.lock().push("<message>".to_owned());
                let answer = scenario
                    .data_answer
                    .clone()
                    .unwrap_or_else(|| "250 2.0.0 Ok: queued as 4ABCDEF123\r\n".to_owned());
                reader.get_mut().write_all(answer.as_bytes()).await?;
            }
            continue;
        }
        let line = String::from_utf8_lossy(&raw)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        log.lock().push(line.clone());
        let answer = scenario.reply(&line, secured);
        reader.get_mut().write_all(answer.as_bytes()).await?;
        if line == "QUIT" {
            return Ok(Next::Done);
        }
        in_data = line.starts_with("DATA") && answer.starts_with("354");
        if line == "STARTTLS" && answer.starts_with("220") {
            return Ok(Next::Upgrade(reader.into_inner()));
        }
    }
}

/// The TLS of a server that speaks so, with a self-signed certificate made for this run.
fn tls(speaks: Speaks) -> Result<SslContext, TestError> {
    speaks.server(&Certificate::self_signed(Wanted::default())?, None)
}

/// The scripted server on 127.0.0.1: its port and what it read. With
/// `implicit`, each connection is secured before the greeting.
async fn serve(
    scenario: Scenario,
    tls: SslContext,
    implicit: bool,
) -> Result<(u16, Log), Box<dyn std::error::Error + Send + Sync>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            kept.lock().push("<connect>".to_owned());
            let (scenario, log, tls) = (scenario.clone(), Arc::clone(&kept), tls.clone());
            tokio::spawn(async move {
                let greeting = scenario
                    .greeting
                    .clone()
                    .unwrap_or_else(|| "220 fake.smtp.test ESMTP ready\r\n".to_owned());
                if implicit {
                    if let Ok(mut secure) = accept(&tls, socket).await {
                        let _ = secure.write_all(greeting.as_bytes()).await;
                        let _ = converse(secure, true, &scenario, &log).await;
                    }
                    return;
                }
                let mut socket = socket;
                if socket.write_all(greeting.as_bytes()).await.is_err() {
                    return;
                }
                if let Ok(Next::Upgrade(plain)) = converse(socket, false, &scenario, &log).await {
                    if let Ok(secure) = accept(&tls, plain).await {
                        let _ = converse(secure, true, &scenario, &log).await;
                    }
                }
            });
        }
    });
    Ok((port, log))
}

fn transport(scenario: &Scenario, host: &str, port: u16, tls_mode: SmtpTlsMode) -> SmtpTransport {
    let ehlo_domain = scenario
        .session
        .iter()
        .find_map(|line| line.strip_prefix("EHLO "))
        .unwrap_or("[127.0.0.1]")
        .to_owned();
    SmtpTransport {
        host: host.to_owned(),
        port,
        pinned_addresses: Vec::new(),
        tls_mode,
        auth: if scenario.auth {
            SmtpAuth::Plain {
                username: "fixture-user".to_owned(),
                password: scenario
                    .password
                    .clone()
                    .unwrap_or_else(|| "fixture-password".to_owned()),
            }
        } else {
            SmtpAuth::None
        },
        ehlo_domain,
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        // As many tries as Node makes, none of its waits.
        retries: SmtpRetries {
            attempts: 3,
            base_delay: Duration::ZERO,
        },
    }
}

fn message(scenario: &Scenario) -> EmailMessage {
    let mut email = EmailMessage {
        to: scenario.to.clone(),
        cc: scenario.cc.clone(),
        from_email: scenario.from.clone(),
        from_name: Some("OneUptime".to_owned()),
        reply_to: None,
        subject: "Session".to_owned(),
        html: "<p>Hi</p>".to_owned(),
        text: None,
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    };
    if scenario.images {
        email.html = "<p>Hi</p><img src=\"cid:chart@oneuptime\">".to_owned();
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

/// The lines of a session's first try: up to the next connection, or to the
/// `RSET` nodemailer's pool sends before trying again on the same one. The
/// `QUIT` that ends it is left out: nodemailer's pool says it when it closes
/// the connection, whenever that is.
fn first_try(session: &[String]) -> Vec<String> {
    let rest = session.iter().skip(1);
    let mut lines: Vec<String> = std::iter::once(session.first().cloned().unwrap_or_default())
        .chain(
            rest.take_while(|l| *l != "<connect>" && *l != "RSET")
                .cloned(),
        )
        .collect();
    if lines.last().is_some_and(|l| l == "QUIT") {
        lines.pop();
    }
    lines
}

/// How many tries Node made: each connection, and each `RSET` another try follows.
fn node_tries(session: &[String]) -> usize {
    let connects = session.iter().filter(|l| *l == "<connect>").count();
    let resets = session
        .windows(2)
        .filter(|w| w[0] == "RSET" && w[1] != "QUIT" && w[1] != "<connect>")
        .count();
    connects + resets
}

#[tokio::test]
async fn every_session_goes_as_nodes_goes() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/smtp_sessions.json"
    );
    let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert!(fixture.scenarios.len() > 20);
    let tls = tls(Speaks::Tls13)?;
    let mut mismatches: Vec<String> = Vec::new();
    for scenario in &fixture.scenarios {
        let (port, log) = serve(scenario.clone(), tls.clone(), false).await?;
        let mode = if scenario.secure {
            SmtpTlsMode::StartTls
        } else {
            SmtpTlsMode::None
        };
        let sent = tokio::time::timeout(
            BOUND,
            transport(scenario, "127.0.0.1", port, mode).send_mail(&message(scenario)),
        )
        .await?;
        let rust_session = log.lock().clone();
        let rust_tries = rust_session.iter().filter(|l| *l == "<connect>").count();
        let mut wrong: Vec<String> = Vec::new();
        if first_try(&rust_session) != first_try(&scenario.session) {
            wrong.push(format!(
                "first try\n    rust: {:?}\n    node: {:?}",
                first_try(&rust_session),
                first_try(&scenario.session)
            ));
        }
        // Sent by nodemailer itself, without MailService's tries around it.
        let node_tries = if scenario.direct {
            rust_tries
        } else {
            node_tries(&scenario.session)
        };
        if rust_tries != node_tries {
            wrong.push(format!("tries: rust {rust_tries}, node {node_tries}"));
        }
        match (&sent, &scenario.outcome.error) {
            (Ok(id), None) if scenario.direct || *id == scenario.outcome.message_id => {}
            (
                Err(EmailError::Smtp {
                    message,
                    response_code,
                    response,
                    ..
                }),
                Some(node),
            ) if *message == node.message
                && *response_code == node.response_code
                && Some(response) == node.response.as_ref() => {}
            _ => wrong.push(format!(
                "outcome\n    rust: {sent:?}\n    node: {:?} {:?}",
                scenario.outcome.message_id,
                scenario.outcome.error.as_ref().map(|e| &e.message)
            )),
        }
        if !wrong.is_empty() {
            mismatches.push(format!("{}: {}", scenario.name, wrong.join("; ")));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    Ok(())
}

/// A server that takes any email, offering `STARTTLS` when `starttls`.
fn relay(starttls: bool) -> Scenario {
    let ehlo = if starttls {
        "250-fake.smtp.test\r\n250 STARTTLS\r\n"
    } else {
        "250-fake.smtp.test\r\n250 SIZE 10240000\r\n"
    };
    Scenario {
        name: "relay".to_owned(),
        secure: false,
        auth: false,
        password: None,
        images: false,
        from: "notifications@oneuptime.test".to_owned(),
        to: "jane@acme.test".to_owned(),
        cc: Vec::new(),
        direct: false,
        greeting: None,
        ehlo: ehlo.to_owned(),
        ehlo_after_tls: Some("250-fake.smtp.test\r\n250 SIZE 10240000\r\n".to_owned()),
        rules: Vec::new(),
        data_answer: None,
        session: Vec::new(),
        outcome: Outcome {
            message_id: None,
            error: None,
        },
    }
}

#[tokio::test]
async fn a_pinned_session_connects_only_to_the_addresses_its_host_was_checked_at() -> TestResult {
    // A host no resolver knows: the session goes to the checked address all the same,
    // as Node's pinned socket does for a project's SMTP server.
    let scenario = relay(false);
    let (port, log) = serve(scenario.clone(), tls(Speaks::Tls13)?, true).await?;
    let mut pinned = transport(
        &scenario,
        "smtp.no-such-host.invalid",
        port,
        SmtpTlsMode::ImplicitTlsUnverified,
    );
    pinned.pinned_addresses = vec![std::net::Ipv4Addr::LOCALHOST.into()];
    let sent = tokio::time::timeout(BOUND, pinned.send_mail(&message(&scenario))).await?;
    assert_eq!(sent?, Some("4ABCDEF123".to_owned()));
    assert!(log.lock().iter().any(|l| l == "<message>"));
    Ok(())
}

/// One mail server of several is down: the email goes to the next one, as Node's pinned socket
/// falls through to it (#17559).
#[tokio::test]
async fn an_email_goes_to_the_next_address_when_one_does_not_answer() -> TestResult {
    let scenario = relay(false);
    let (port, log) = serve(scenario.clone(), tls(Speaks::Tls13)?, true).await?;
    let silent = SilentAddress::on(port).await?;
    let mode = SmtpTlsMode::ImplicitTlsUnverified;
    let mut transport = transport(&scenario, "smtp.no-such-host.invalid", port, mode);
    let alive = std::net::Ipv4Addr::LOCALHOST.into();
    transport.pinned_addresses = vec![silent.address().ip(), alive];
    transport.retries.attempts = 1;
    let sent = tokio::time::timeout(BOUND, transport.send_mail(&message(&scenario))).await?;
    assert_eq!(sent?, Some("4ABCDEF123".to_owned()));
    assert!(log.lock().iter().any(|l| l == "<message>"));
    Ok(())
}

/// An email to a server of `tls`, which is not asked for a certificate of any kind: with TLS from
/// the start if `implicit`, else after `STARTTLS`.
async fn send_unchecked(tls: SslContext, implicit: bool) -> Result<Option<String>, TestError> {
    let scenario = relay(!implicit);
    let (port, log) = serve(scenario.clone(), tls, implicit).await?;
    let mode = if implicit {
        SmtpTlsMode::ImplicitTlsUnverified
    } else {
        SmtpTlsMode::None
    };
    let mut transport = transport(&scenario, "127.0.0.1", port, mode);
    transport.retries.attempts = 1;
    let sent = tokio::time::timeout(BOUND, transport.send_mail(&message(&scenario))).await?;
    assert_eq!(log.lock().iter().any(|l| l == "<message>"), sent.is_ok());
    Ok(sent?)
}

/// Every kind of server Node sent to is sent to: TLS 1.3, and TLS 1.2 with older ciphers alone
/// (#17371).
#[tokio::test]
async fn an_unchecked_tls_server_is_sent_to_over_any_cipher_node_had() -> TestResult {
    for (speaks, _) in Speaks::SITES {
        for implicit in [false, true] {
            let sent = send_unchecked(tls(speaks)?, implicit).await?;
            assert_eq!(sent, Some("4ABCDEF123".to_owned()), "{speaks:?}");
        }
    }
    Ok(())
}

/// TLS 1.1 is too old, as it was for Node, and the error says so.
#[tokio::test]
async fn a_server_that_speaks_tls_1_1_alone_is_not_sent_to() -> TestResult {
    let sent = send_unchecked(tls(Speaks::Tls11)?, false).await;
    let said = sent.err().ok_or("it was sent")?.to_string();
    let expected = "email transport error: STARTTLS handshake: no common TLS version:";
    assert!(said.starts_with(expected), "{said}");
    Ok(())
}

/// Where no certificate is checked, none is refused for its form (#17370): X.509 version 1, and a
/// key of 1024 bits.
#[tokio::test]
async fn an_unchecked_certificate_may_be_of_any_form() -> TestResult {
    let weak = Wanted {
        key: Key::Rsa1024,
        ..Wanted::default()
    };
    for wanted in [Wanted::version_1(), weak] {
        let tls = Speaks::Tls13.server(&Certificate::self_signed(wanted)?, None)?;
        let sent = send_unchecked(tls, false).await?;
        assert_eq!(sent, Some("4ABCDEF123".to_owned()), "{wanted:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_checked_tls_server_must_show_a_certificate_the_web_trusts() -> TestResult {
    let tls = tls(Speaks::Tls13)?;
    // Implicit TLS, and a STARTTLS upgrade the settings require.
    for (mode, implicit, starttls, step) in [
        (
            SmtpTlsMode::ImplicitTls,
            true,
            false,
            "SMTP TLS handshake: ",
        ),
        (SmtpTlsMode::StartTls, false, true, "STARTTLS handshake: "),
    ] {
        let scenario = relay(starttls);
        let (port, log) = serve(scenario.clone(), tls.clone(), implicit).await?;
        let mut transport = transport(&scenario, "127.0.0.1", port, mode);
        transport.retries.attempts = 1;
        let sent = tokio::time::timeout(BOUND, transport.send_mail(&message(&scenario))).await?;
        match sent {
            Err(EmailError::Transport(words)) => assert!(words.starts_with(step), "{words}"),
            other => return Err(format!("{mode:?}: {other:?}").into()),
        }
        assert!(!log.lock().iter().any(|l| l == "<message>"));
    }
    Ok(())
}

#[tokio::test]
async fn an_unchecked_upgrade_to_a_host_that_is_no_tls_name_goes_on() -> TestResult {
    // `127.1` reaches 127.0.0.1 but is no name a certificate could carry: the
    // upgrade names the server by its address, as nodemailer goes on without one.
    let scenario = relay(true);
    let (port, log) = serve(scenario.clone(), tls(Speaks::Tls13)?, false).await?;
    let transport = transport(&scenario, "127.1", port, SmtpTlsMode::None);
    let sent = tokio::time::timeout(BOUND, transport.send_mail(&message(&scenario))).await?;
    assert_eq!(sent?, Some("4ABCDEF123".to_owned()));
    assert!(log.lock().iter().any(|l| l == "STARTTLS"));
    Ok(())
}

#[test]
fn a_send_is_tried_as_often_as_nodes_and_greets_as_this_machine() {
    // MailService.transportMail: three tries, a second between the first two.
    let retries = SmtpRetries::default();
    assert_eq!(retries.attempts, 3);
    assert_eq!(retries.base_delay, Duration::from_secs(1));
    assert_eq!(
        SmtpTransport::default_ehlo_domain(),
        smtp_client_name(&local_hostname())
    );
}

#[tokio::test]
async fn tries_after_the_first_wait_longer_each_time() -> TestResult {
    let scenario = Scenario {
        rules: vec![(
            "MAIL FROM".to_owned(),
            "451 4.3.0 Try again later\r\n".to_owned(),
        )],
        ..relay(false)
    };
    let (port, log) = serve(scenario.clone(), tls(Speaks::Tls13)?, false).await?;
    let mut transport = transport(&scenario, "127.0.0.1", port, SmtpTlsMode::None);
    transport.retries.base_delay = Duration::from_millis(40);
    let started = std::time::Instant::now();
    let sent = tokio::time::timeout(BOUND, transport.send_mail(&message(&scenario))).await?;
    let waited = started.elapsed();
    assert!(matches!(sent, Err(EmailError::Smtp { .. })), "{sent:?}");
    assert_eq!(log.lock().iter().filter(|l| *l == "<connect>").count(), 3);
    // 40ms then 80ms, each with up to 40ms more at random.
    assert!(waited >= Duration::from_millis(120), "{waited:?}");
    Ok(())
}
