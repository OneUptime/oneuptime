//! The SMTP transport against scripted local SMTP servers: the session it holds,
//! how it reads replies, and how it reports a server that refuses or breaks off.

mod email_support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use email_support::{accept_all, closed_port, message, one_shot_server, smtp_server, TestResult};
use ou_cache::LocalCacheBackend;
use ou_notifications::email::{
    EmailError, MailTransport, SmtpAuth, SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService,
    SmtpRetries, SmtpTimeouts, SmtpTlsMode, SmtpTransport,
};
use std::sync::Arc;

fn smtp(host: &str, port: u16, tls_mode: SmtpTlsMode, auth: SmtpAuth) -> SmtpTransport {
    SmtpTransport {
        host: host.to_owned(),
        port,
        pinned_addresses: Vec::new(),
        tls_mode,
        auth,
        ehlo_domain: "oneuptime.local".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: std::time::Duration::ZERO,
        },
    }
}

fn plain(port: u16) -> SmtpTransport {
    smtp("127.0.0.1", port, SmtpTlsMode::None, SmtpAuth::None)
}

fn transport_error(result: &Result<Option<String>, EmailError>) -> Option<&str> {
    match result {
        Err(EmailError::Transport(message)) => Some(message),
        _ => None,
    }
}

#[tokio::test]
async fn a_session_without_auth_sends_the_message_dot_stuffed() -> TestResult {
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let mut email = message("<p>Hi</p>");
    // A header line that starts with a dot must be sent with the dot doubled,
    // or the server would read the dot as part of the end-of-data mark. The name
    // is cased as nodemailer cases it: `.x-Dot`.
    email.headers.insert(".X-Dot".to_owned(), "1".to_owned());
    let reply = plain(port).send_mail(&email).await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));

    let lines = lines.lock();
    let commands: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|l| {
            ["EHLO", "MAIL", "RCPT", "DATA", "QUIT", "AUTH"]
                .iter()
                .any(|c| l.starts_with(c))
        })
        .collect();
    assert_eq!(
        commands,
        [
            "EHLO oneuptime.local",
            "MAIL FROM:<alerts@oneuptime.local>",
            "RCPT TO:<bob@example.com>",
            "DATA",
            "QUIT"
        ]
    );
    assert!(lines.iter().any(|l| l == "..x-Dot: 1"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "."));
    Ok(())
}

#[tokio::test]
async fn a_server_that_hangs_up_instead_of_answering_quit_still_took_the_email() -> TestResult {
    fn no_goodbye(cmd: &str) -> &'static str {
        if cmd == "QUIT" {
            ""
        } else {
            accept_all(cmd)
        }
    }
    let (port, _) = smtp_server("220 mock ESMTP\r\n", no_goodbye).await?;
    let reply = plain(port).send_mail(&message("<p>Hi</p>")).await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));
    Ok(())
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_is_a_transport_error() -> TestResult {
    let port = closed_port().await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    let error = transport_error(&result).ok_or("a transport error")?;
    assert!(
        error.starts_with(&format!("SMTP connect 127.0.0.1:{port}:")),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_hangs_up_is_a_transport_error() -> TestResult {
    let port = one_shot_server(b"").await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    assert_eq!(
        transport_error(&result),
        Some("SMTP connection closed unexpectedly")
    );
    Ok(())
}

// A reply that is not UTF-8 is read as nodemailer's SMTPConnection reads it
// (decodeServerResponse): each byte as the Latin-1 character it stands for.
// The expectations are the responses nodemailer reports for the same bytes.

#[tokio::test]
async fn a_greeting_in_latin1_does_not_stop_the_send() -> TestResult {
    let (port, lines) = smtp_server(b"220 mx.example.de ESMTP Gr\xfc\xdfe\r\n", accept_all).await?;
    let reply = plain(port).send_mail(&message("<p>Hi</p>")).await?;
    assert_eq!(reply.as_deref(), Some("MOCK42"));
    assert!(lines.lock().iter().any(|l| l == "."));
    Ok(())
}

/// The code and response of the refusal a server answering `bytes` makes.
async fn refusal(
    bytes: &'static [u8],
) -> Result<(Option<u16>, String), Box<dyn std::error::Error>> {
    let port = one_shot_server(bytes).await?;
    match plain(port).send_mail(&message("<p>Hi</p>")).await {
        Err(EmailError::Smtp {
            response_code,
            response,
            ..
        }) => Ok((response_code, response)),
        other => Err(format!("not a refusal: {other:?}").into()),
    }
}

#[tokio::test]
async fn a_refusal_in_latin1_reads_as_the_server_wrote_it() -> TestResult {
    assert_eq!(
        refusal(b"554 Ung\xfcltiger Absender\r\n").await?,
        (Some(554), "554 Ungültiger Absender".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_is_read_as_latin1_whole_when_any_line_is_not_utf8() -> TestResult {
    // Its first line is UTF-8 ("Grüße"), its last is not ("Ungültig").
    assert_eq!(
        refusal(b"554-Gr\xc3\xbc\xc3\x9fe\r\n554 Ung\xfcltig\r\n").await?,
        (
            Some(554),
            "554-Gr\u{c3}\u{bc}\u{c3}\u{9f}e\n554 Ungültig".to_owned()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_holding_a_replacement_character_is_read_as_latin1() -> TestResult {
    // nodemailer takes a U+FFFD in the decoded text for bytes that were not
    // UTF-8, so even one the server sent goes back to its bytes.
    assert_eq!(
        refusal(b"554 Unbekannt \xef\xbf\xbd\r\n").await?,
        (Some(554), "554 Unbekannt \u{ef}\u{bf}\u{bd}".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_in_utf8_reads_as_utf8() -> TestResult {
    assert_eq!(
        refusal("554 Grüße\r\n".as_bytes()).await?,
        (Some(554), "554 Grüße".to_owned())
    );
    Ok(())
}

// Where nodemailer ends a reply (isPartialLine): after the first line that
// does not start with digits and a hyphen, however many digits.

#[tokio::test]
async fn a_line_led_by_digits_and_a_hyphen_continues_the_reply() -> TestResult {
    assert_eq!(
        refusal(b"554-Zugang verweigert\r\n55-Details folgen\r\n554 Ende\r\n").await?,
        (
            Some(554),
            "554-Zugang verweigert\n55-Details folgen\n554 Ende".to_owned()
        )
    );
    assert_eq!(
        refusal(b"554-Zugang verweigert\r\n5540-mehr\r\n554 Ende\r\n").await?,
        (
            Some(554),
            "554-Zugang verweigert\n5540-mehr\n554 Ende".to_owned()
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_line_not_led_by_digits_and_a_hyphen_ends_the_reply() -> TestResult {
    assert_eq!(
        refusal(b"554-Zugang verweigert\r\nabc-def\r\n").await?,
        (Some(554), "554-Zugang verweigert\nabc-def".to_owned())
    );
    assert_eq!(
        refusal(b"554-Zugang verweigert\r\n-x\r\n").await?,
        (Some(554), "554-Zugang verweigert\n-x".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_without_a_numeric_code_is_refused() -> TestResult {
    let port = one_shot_server(b"hello there\r\n").await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    assert!(
        matches!(&result, Err(EmailError::Smtp { response_code: Some(0), response, .. }) if response == "hello there"),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_reply_cut_inside_a_character_is_refused_without_panicking() -> TestResult {
    // The third byte of "22é" falls inside the "é": reading its first three
    // bytes as a code used to panic the sender.
    let port = one_shot_server("22é ok\r\n".as_bytes()).await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    assert!(
        matches!(
            &result,
            Err(EmailError::Smtp {
                response_code: Some(0),
                ..
            })
        ),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_greeting_refusal_is_no_refusal_of_images() -> TestResult {
    // 5.3.4 would mean "message too big" after DATA; before any message it
    // can only mean the server will not talk.
    let port = one_shot_server(b"554 5.3.4 Go away\r\n").await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    assert!(
        matches!(
            &result,
            Err(EmailError::Smtp {
                response_code: Some(554),
                refused_inline_images: false,
                ..
            })
        ),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_rejected_recipient_is_an_smtp_error_with_its_reply() -> TestResult {
    fn no_such_user(cmd: &str) -> &'static str {
        if cmd.starts_with("RCPT") {
            "550 5.1.1 No such user\r\n"
        } else {
            accept_all(cmd)
        }
    }
    let (port, _) = smtp_server("220 mock ESMTP\r\n", no_such_user).await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    let Err(EmailError::Smtp {
        response_code,
        response,
        refused_inline_images,
        ..
    }) = result
    else {
        return Err(format!("expected an SMTP refusal, got {result:?}").into());
    };
    assert_eq!(response_code, Some(550));
    assert_eq!(response, "550 5.1.1 No such user");
    assert!(!refused_inline_images);
    Ok(())
}

#[tokio::test]
async fn a_message_refused_as_too_big_is_a_refusal_of_its_images() -> TestResult {
    fn too_big(cmd: &str) -> &'static str {
        if cmd == "." {
            "552 5.3.4 Message size exceeds fixed limit\r\n"
        } else {
            accept_all(cmd)
        }
    }
    let (port, _) = smtp_server("220 mock ESMTP\r\n", too_big).await?;
    let result = plain(port).send_mail(&message("<p>Hi</p>")).await;
    assert!(
        matches!(&result, Err(e) if e.refused_inline_images()),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn xoauth2_without_a_token_or_a_token_service_is_refused() -> TestResult {
    let port = closed_port().await?;
    let auth = SmtpAuth::XOAuth2 {
        username: "ops@example.com".to_owned(),
        access_token: None,
        oauth_config: None,
    };
    let result = smtp("127.0.0.1", port, SmtpTlsMode::None, auth)
        .send_mail(&message("<p>Hi</p>"))
        .await;
    assert!(
        matches!(&result, Err(EmailError::OAuth(m)) if m == "XOAUTH2 requires access_token or oauth_service + oauth_config"),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_tls_host_that_is_no_tls_name_is_refused_before_connecting() -> TestResult {
    for mode in [SmtpTlsMode::ImplicitTls, SmtpTlsMode::StartTls] {
        let result = smtp("not a host name!", 465, mode, SmtpAuth::None)
            .send_mail(&message("<p>Hi</p>"))
            .await;
        assert!(
            matches!(&result, Err(EmailError::Validation(m)) if m.starts_with("invalid TLS host:")),
            "{result:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_implicit_tls_server_that_speaks_plain_text_fails_the_handshake() -> TestResult {
    let port = one_shot_server(b"220 plain text, not TLS\r\n").await?;
    let result = smtp("127.0.0.1", port, SmtpTlsMode::ImplicitTls, SmtpAuth::None)
        .send_mail(&message("<p>Hi</p>"))
        .await;
    let error = transport_error(&result).ok_or("a transport error")?;
    assert!(error.starts_with("SMTP TLS handshake:"), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_starttls_server_that_hangs_up_fails_the_handshake() -> TestResult {
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let result = smtp("127.0.0.1", port, SmtpTlsMode::StartTls, SmtpAuth::None)
        .send_mail(&message("<p>Hi</p>"))
        .await;
    let error = transport_error(&result).ok_or("a transport error")?;
    assert!(error.starts_with("STARTTLS handshake:"), "{error}");
    assert_eq!(*lines.lock(), ["EHLO oneuptime.local", "STARTTLS"]);
    Ok(())
}

#[tokio::test]
async fn xoauth2_with_a_static_token_authenticates_with_it() -> TestResult {
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let auth = SmtpAuth::XOAuth2 {
        username: "ops@example.com".to_owned(),
        access_token: Some("static-token".to_owned()),
        oauth_config: None,
    };
    smtp("127.0.0.1", port, SmtpTlsMode::None, auth)
        .send_mail(&message("<p>Hi</p>"))
        .await?;
    let expected = format!(
        "AUTH XOAUTH2 {}",
        STANDARD.encode("user=ops@example.com\x01auth=Bearer static-token\x01\x01")
    );
    assert!(lines.lock().contains(&expected));
    Ok(())
}

#[tokio::test]
async fn a_token_that_cannot_be_fetched_fails_the_send_before_connecting() -> TestResult {
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let config = SmtpOAuthConfig {
        token_url: format!("http://127.0.0.1:{}/token", closed_port().await?),
        client_id: "client".to_owned(),
        scope: "https://outlook.office365.com/.default".to_owned(),
        grant: SmtpOAuthGrant::ClientCredentials {
            client_secret: "secret".to_owned(),
        },
    };
    let mut transport = smtp(
        "127.0.0.1",
        port,
        SmtpTlsMode::None,
        SmtpAuth::XOAuth2 {
            username: "ops@example.com".to_owned(),
            access_token: None,
            oauth_config: Some(config),
        },
    );
    transport.oauth_service = Some(SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10))));
    let result = transport.send_mail(&message("<p>Hi</p>")).await;
    assert!(matches!(result, Err(EmailError::OAuth(_))), "{result:?}");
    assert!(lines.lock().is_empty());
    Ok(())
}
