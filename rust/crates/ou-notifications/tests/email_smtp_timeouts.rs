//! How long the SMTP transport waits on a server that stalls, and how much of
//! a reply it takes, against local servers that stop answering, stop reading,
//! never complete a handshake or never end a reply.

mod email_support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use email_support::{accept_all, message, smtp_server, TestResult};
use ou_notifications::email::{
    EmailError, EmailFileAttachment, MailTransport, SmtpAuth, SmtpRetries, SmtpTimeouts,
    SmtpTlsMode, SmtpTransport,
};
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

/// Long enough never to be the limit a test is about.
const PATIENT: Duration = Duration::from_secs(20);
/// The limit a test is about: short, so the test is quick.
const SHORT: Duration = Duration::from_millis(300);
/// Far more than any limit a test waits out, far less than `PATIENT`.
const PROMPTLY: Duration = Duration::from_secs(5);

fn transport(port: u16, tls_mode: SmtpTlsMode, timeouts: SmtpTimeouts) -> SmtpTransport {
    SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port,
        pinned_addresses: Vec::new(),
        tls_mode,
        auth: SmtpAuth::None,
        ehlo_domain: "oneuptime.local".to_owned(),
        oauth_service: None,
        timeouts,
        // One try: each test is about the limits of one session.
        retries: SmtpRetries {
            attempts: 1,
            base_delay: Duration::ZERO,
        },
    }
}

fn timeouts(connection: Duration, greeting: Duration, socket: Duration) -> SmtpTimeouts {
    SmtpTimeouts {
        connection,
        greeting,
        socket,
    }
}

/// The message of a transport error, or `None` for any other outcome.
fn transport_error(result: &Result<Option<String>, EmailError>) -> Option<&str> {
    match result {
        Err(EmailError::Transport(message)) => Some(message),
        _ => None,
    }
}

/// A server on 127.0.0.1 whose first connection goes through `script`, then is
/// held open in silence until the test ends.
async fn server<F, Fut>(script: F) -> Result<u16, Box<dyn std::error::Error>>
where
    F: FnOnce(BufReader<TcpStream>) -> Fut + Send + 'static,
    Fut: Future<Output = std::io::Result<BufReader<TcpStream>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            if let Ok(_held) = script(BufReader::new(stream)).await {
                std::future::pending::<()>().await;
            }
        }
    });
    Ok(port)
}

/// Answers commands as a server that accepts everything, until one starting
/// with `stop_at`, which it reads but leaves unanswered.
async fn answer_until(conn: &mut BufReader<TcpStream>, stop_at: &str) -> std::io::Result<()> {
    let mut line = String::new();
    while conn.read_line(&mut line).await? > 0 {
        let command = line.trim_end_matches(['\r', '\n']).to_owned();
        line.clear();
        if command.starts_with(stop_at) {
            break;
        }
        conn.write_all(accept_all(&command).as_bytes()).await?;
    }
    Ok(())
}

/// Answers a whole session as a server that accepts everything, message and all.
async fn answer_session(conn: &mut BufReader<TcpStream>) -> std::io::Result<()> {
    let mut line = String::new();
    let mut in_message = false;
    while conn.read_line(&mut line).await? > 0 {
        let command = line.trim_end_matches(['\r', '\n']).to_owned();
        line.clear();
        if in_message && command != "." {
            continue;
        }
        in_message = command == "DATA";
        conn.write_all(accept_all(&command).as_bytes()).await?;
    }
    Ok(())
}

#[test]
fn the_timeouts_are_what_node_gives_nodemailer() {
    // MailService.createTransporter: connectionTimeout 60s, greetingTimeout
    // min(60s, 30s), socketTimeout 60s.
    let defaults = SmtpTimeouts::default();
    assert_eq!(defaults.connection, Duration::from_secs(60));
    assert_eq!(defaults.greeting, Duration::from_secs(30));
    assert_eq!(defaults.socket, Duration::from_secs(60));
}

#[tokio::test]
async fn timeouts_too_long_to_add_to_the_clock_mean_no_limit() -> TestResult {
    let (port, _) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let forever = timeouts(Duration::MAX, Duration::MAX, Duration::MAX);
    let reply = transport(port, SmtpTlsMode::None, forever)
        .send_mail(&message("<p>Hi</p>"))
        .await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));
    Ok(())
}

#[tokio::test]
async fn a_server_that_never_greets_fails_the_send_after_the_greeting_timeout() -> TestResult {
    let port = server(|conn| async { Ok(conn) }).await?;
    let started = Instant::now();
    let result = transport(port, SmtpTlsMode::None, timeouts(PATIENT, SHORT, PATIENT))
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert_eq!(transport_error(&result), Some("SMTP greeting: timed out"));
    assert!(started.elapsed() >= SHORT);
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn the_greeting_gets_no_more_than_is_left_of_the_connection_timeout() -> TestResult {
    let port = server(|conn| async { Ok(conn) }).await?;
    let started = Instant::now();
    let result = transport(port, SmtpTlsMode::None, timeouts(SHORT, PATIENT, PATIENT))
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert_eq!(transport_error(&result), Some("SMTP greeting: timed out"));
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_server_that_goes_silent_mid_session_fails_the_send_after_the_socket_timeout(
) -> TestResult {
    let port = server(|mut conn| async {
        conn.write_all(b"220 mock ESMTP\r\n").await?;
        answer_until(&mut conn, "MAIL").await?;
        Ok(conn)
    })
    .await?;
    let started = Instant::now();
    let result = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, SHORT))
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert_eq!(transport_error(&result), Some("SMTP read error: timed out"));
    assert!(started.elapsed() >= SHORT);
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_reply_that_keeps_arriving_is_waited_for_however_long_it_takes() -> TestResult {
    // Silence, not a slow reply, is what the socket timeout ends: each byte
    // of this greeting comes well within it, the whole of it well after.
    let port = server(|mut conn| async {
        for byte in b"220 slow but steady\r\n" {
            tokio::time::sleep(SHORT / 6).await;
            conn.write_all(&[*byte]).await?;
        }
        answer_session(&mut conn).await?;
        Ok(conn)
    })
    .await?;
    let started = Instant::now();
    let reply = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, SHORT))
        .send_mail(&message("<p>Hi</p>"))
        .await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));
    assert!(started.elapsed() > SHORT * 2);
    Ok(())
}

#[tokio::test]
async fn a_server_that_stops_reading_the_message_fails_the_send_after_the_socket_timeout(
) -> TestResult {
    let listener = {
        let socket = TcpSocket::new_v4()?;
        // A small window, so the message soon fills it and the write waits.
        socket.set_recv_buffer_size(16 * 1024)?;
        socket.bind("127.0.0.1:0".parse()?)?;
        socket.listen(8)?
    };
    let port = listener.local_addr()?.port();
    // When the message's first line came: the message was built by then.
    let (writing, written_from) = tokio::sync::oneshot::channel::<Instant>();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let mut conn = BufReader::new(stream);
            let answered = async {
                conn.write_all(b"220 mock ESMTP\r\n").await?;
                answer_until(&mut conn, "DATA").await?;
                conn.write_all(b"354 go ahead\r\n").await?;
                conn.read_line(&mut String::new()).await
            };
            if answered.await.is_ok() {
                let _ = writing.send(Instant::now());
                std::future::pending::<()>().await;
            }
        }
    });
    let mut email = message("<p>Report attached</p>");
    // Far more than the buffers between the two ends hold.
    email.attachments.push(EmailFileAttachment {
        file_name: "big.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        base64: STANDARD.encode(vec![0u8; 15 * 1024 * 1024]),
    });
    let started = Instant::now();
    let result = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, SHORT))
        .send_mail(&email)
        .await;
    let failed_at = Instant::now();
    assert_eq!(
        transport_error(&result),
        Some("SMTP write error: timed out")
    );
    assert!(failed_at.duration_since(started) >= SHORT);
    // Timed from the message's first line, not from the send: building a
    // 20 MB message is no part of the wait, and takes seconds on a slow
    // runner, more under coverage.
    let waited = failed_at.duration_since(written_from.await?);
    assert!(waited < PROMPTLY, "{waited:?}");
    Ok(())
}

#[tokio::test]
async fn an_implicit_tls_server_that_never_answers_the_handshake_fails_after_the_connection_timeout(
) -> TestResult {
    let port = server(|conn| async { Ok(conn) }).await?;
    let started = Instant::now();
    let result = transport(
        port,
        SmtpTlsMode::ImplicitTls,
        timeouts(SHORT, PATIENT, PATIENT),
    )
    .send_mail(&message("<p>Hi</p>"))
    .await;
    assert_eq!(
        transport_error(&result),
        Some("SMTP TLS handshake: timed out")
    );
    assert!(started.elapsed() >= SHORT);
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_starttls_handshake_the_server_never_answers_fails_after_the_greeting_timeout(
) -> TestResult {
    let port = server(|mut conn| async {
        conn.write_all(b"220 mock ESMTP\r\n").await?;
        answer_until(&mut conn, "STARTTLS").await?;
        conn.write_all(b"220 2.0.0 Ready to start TLS\r\n").await?;
        Ok(conn)
    })
    .await?;
    let started = Instant::now();
    let result = transport(
        port,
        SmtpTlsMode::StartTls,
        timeouts(PATIENT, SHORT, PATIENT),
    )
    .send_mail(&message("<p>Hi</p>"))
    .await;
    assert_eq!(
        transport_error(&result),
        Some("STARTTLS handshake: timed out")
    );
    assert!(started.elapsed() >= SHORT);
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_server_that_never_takes_the_connection_fails_the_send_after_the_connection_timeout(
) -> TestResult {
    // A listener that accepts nothing, its queue full: a new connection's
    // SYN goes unanswered, as from a server that is gone or filtered.
    let listener = {
        let socket = TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        socket.listen(1)?
    };
    let addr = listener.local_addr()?;
    let mut queued = Vec::new();
    loop {
        match tokio::time::timeout(SHORT, TcpStream::connect(addr)).await {
            Ok(connected) => queued.push(connected?),
            Err(_) => break,
        }
        if queued.len() > 16 {
            return Err("the listen queue never filled".into());
        }
    }
    let started = Instant::now();
    let result = transport(
        addr.port(),
        SmtpTlsMode::None,
        timeouts(SHORT, PATIENT, PATIENT),
    )
    .send_mail(&message("<p>Hi</p>"))
    .await;
    assert_eq!(
        transport_error(&result).map(str::to_owned),
        Some(format!("SMTP connect {addr}: timed out"))
    );
    assert!(started.elapsed() >= SHORT);
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_reply_line_that_never_ends_is_refused_past_a_mebibyte() -> TestResult {
    let port = server(|mut conn| async {
        conn.write_all(b"220 ").await?;
        conn.write_all(&vec![b'a'; 2 * 1024 * 1024]).await?;
        Ok(conn)
    })
    .await?;
    let started = Instant::now();
    let result = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, PATIENT))
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert_eq!(
        transport_error(&result),
        Some("SMTP reply over 1048576 bytes")
    );
    assert!(started.elapsed() < PROMPTLY);
    Ok(())
}

#[tokio::test]
async fn a_reply_of_many_lines_is_refused_past_a_mebibyte_in_all() -> TestResult {
    let port = server(|mut conn| async {
        let line = format!("220-{}\r\n", "a".repeat(994));
        for _ in 0..1_100 {
            conn.write_all(line.as_bytes()).await?;
        }
        Ok(conn)
    })
    .await?;
    let result = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, PATIENT))
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert_eq!(
        transport_error(&result),
        Some("SMTP reply over 1048576 bytes")
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_of_many_lines_under_a_mebibyte_is_read() -> TestResult {
    let port = server(|mut conn| async {
        // 1,000 lines of 1,000 bytes and a last one: 1,000,008 bytes.
        let line = format!("220-{}\r\n", "a".repeat(994));
        for _ in 0..1_000 {
            conn.write_all(line.as_bytes()).await?;
        }
        conn.write_all(b"220 ok\r\n").await?;
        answer_session(&mut conn).await?;
        Ok(conn)
    })
    .await?;
    let reply = transport(port, SmtpTlsMode::None, timeouts(PATIENT, PATIENT, PATIENT))
        .send_mail(&message("<p>Hi</p>"))
        .await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));
    Ok(())
}
