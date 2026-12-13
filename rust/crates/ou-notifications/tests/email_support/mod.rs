//! Fixtures and local fakes shared by the `email_*` test suites: a message, PEM and
//! DER builders, an HTTP server on 127.0.0.1, and a scripted SMTP server.
#![allow(dead_code)]

use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_notifications::email::EmailMessage;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A 1x1 PNG.
pub const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// An email to `bob@example.com` with `html` as its body and nothing else set.
pub fn message(html: &str) -> EmailMessage {
    EmailMessage {
        to: "bob@example.com".to_owned(),
        cc: Vec::new(),
        from_email: "alerts@oneuptime.local".to_owned(),
        from_name: Some("Alerts".to_owned()),
        reply_to: None,
        subject: "Subject".to_owned(),
        html: html.to_owned(),
        text: Some("Hi".to_owned()),
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    }
}

/// HTML carrying one inline `data:` image, which the sender attaches by CID.
pub fn html_with_image() -> String {
    format!("<p>Graph</p><img src=\"data:image/png;base64,{TINY_PNG_B64}\" alt=\"Latency\">")
}

/// An email as a provider is handed it once its inline image is attached: the
/// HTML names the image by CID, and the image goes with it.
pub fn message_with_inline_image() -> EmailMessage {
    let mut email = message("<p>Graph</p><img src=\"cid:image-1@oneuptime\" alt=\"Latency\">");
    email
        .inline_images
        .push(ou_markdown::email::EmailInlineImage {
            content_id: "image-1@oneuptime".to_owned(),
            file_name: "image-1.png".to_owned(),
            mime_type: "image/png".to_owned(),
            base64: TINY_PNG_B64.to_owned(),
            byte_length: 68,
        });
    email
}

/// A DER length.
fn der_len(len: usize) -> Vec<u8> {
    let bytes = len.to_be_bytes();
    let first = bytes
        .iter()
        .position(|b| *b != 0)
        .unwrap_or(bytes.len() - 1);
    let significant = &bytes[first..];
    if len < 0x80 {
        significant.to_vec()
    } else {
        let mut out = vec![0x80 | significant.len() as u8];
        out.extend_from_slice(significant);
        out
    }
}

/// A DER tag-length-value.
pub fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&der_len(body.len()));
    out.extend_from_slice(body);
    out
}

/// `der` as PEM with `label`, base64 in 64-character lines.
pub fn pem(label: &str, der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let lines: Vec<String> = b64
        .as_bytes()
        .chunks(64)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// A minimal X.509 certificate DER around `spki_der`: version 3 when `v3`, else a
/// version 1 certificate, which has no `[0] version` field.
pub fn certificate_der(spki_der: &[u8], v3: bool) -> Vec<u8> {
    let mut tbs = Vec::new();
    if v3 {
        tbs.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x02, &[2])));
    }
    tbs.extend_from_slice(&der_tlv(0x02, &[1])); // serialNumber
    tbs.extend_from_slice(&der_tlv(0x30, &[])); // signature
    tbs.extend_from_slice(&der_tlv(0x30, &[])); // issuer
    tbs.extend_from_slice(&der_tlv(0x30, &[])); // validity
    tbs.extend_from_slice(&der_tlv(0x30, &[])); // subject
    tbs.extend_from_slice(spki_der);
    let mut cert = der_tlv(0x30, &tbs);
    cert.extend_from_slice(&der_tlv(0x30, &[]));
    cert.extend_from_slice(&der_tlv(0x03, &[0x00, 0x01]));
    der_tlv(0x30, &cert)
}

/// Serves `app` on 127.0.0.1 and returns its origin (`http://127.0.0.1:PORT`).
pub async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

/// A local port nothing listens on.
pub async fn closed_port() -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    Ok(listener.local_addr()?.port())
}

/// A server that answers its first connection with `bytes` and hangs up.
pub async fn one_shot_server(bytes: &'static [u8]) -> Result<u16, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.write_all(bytes).await;
        }
    });
    Ok(port)
}

/// What a [`smtp_server`] answers to one command line.
pub type SmtpAnswer = fn(&str) -> &'static str;

/// Every line a [`smtp_server`] read, commands and message alike.
pub type SmtpLines = Arc<Mutex<Vec<String>>>;

/// The answers of a well-behaved server that accepts everything (`.` ends a message).
pub fn accept_all(cmd: &str) -> &'static str {
    match cmd.split_whitespace().next().unwrap_or("") {
        "EHLO" => "250-mock.smtp\r\n250 AUTH PLAIN XOAUTH2\r\n",
        "AUTH" => "235 2.7.0 Authentication successful\r\n",
        "DATA" => "354 End data with <CR><LF>.<CR><LF>\r\n",
        "." => "250 2.0.0 Ok: queued as MOCK42\r\n",
        "QUIT" => "221 2.0.0 Bye\r\n",
        _ => "250 2.1.0 OK\r\n",
    }
}

/// A scripted SMTP server on 127.0.0.1: it greets with `greeting` (text, or
/// bytes that need not be UTF-8), answers each
/// command with `answer(command)`, takes a message after `DATA` up to its `.`
/// line (answered with `answer(".")`), hangs up after answering `STARTTLS` or
/// `QUIT` or when an answer is empty, and records every line it read.
pub async fn smtp_server(
    greeting: impl AsRef<[u8]> + Copy + Send + 'static,
    answer: SmtpAnswer,
) -> Result<(u16, SmtpLines), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let lines: SmtpLines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&lines);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let _ = write_half.write_all(greeting.as_ref()).await;
                let mut in_data = false;
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
                    let text = line.trim_end_matches(['\r', '\n']).to_owned();
                    line.clear();
                    seen.lock().push(text.clone());
                    if in_data && text != "." {
                        continue;
                    }
                    let reply = answer(&text);
                    in_data = !in_data && text == "DATA" && reply.starts_with("354");
                    if reply.is_empty() {
                        break;
                    }
                    let _ = write_half.write_all(reply.as_bytes()).await;
                    if text == "STARTTLS" || text == "QUIT" {
                        break;
                    }
                }
            });
        }
    });
    Ok((port, lines))
}
