//! The RFC 5322 MIME messages the SMTP and Amazon SES transports send.

mod email_support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use email_support::message;
use ou_notifications::email::{build_mime_message, EmailFileAttachment};

#[test]
fn a_custom_header_without_a_name_is_left_out() {
    let mut email = message("<p>Hi</p>");
    email
        .headers
        .insert(" \r\n ".to_owned(), "orphan".to_owned());
    email.headers.insert("X-Kept".to_owned(), "1".to_owned());
    let mime = build_mime_message(&email);
    assert!(mime.contains("\r\nX-Kept: 1\r\n"));
    assert!(!mime.contains("orphan"));
}

#[test]
fn a_long_attachment_is_wrapped_in_76_character_lines_without_losing_any() {
    let bytes: Vec<u8> = (0..=255u8).cycle().take(1_000).collect();
    let encoded = STANDARD.encode(&bytes);
    let mut email = message("<p>Report attached</p>");
    email.attachments.push(EmailFileAttachment {
        file_name: "report.bin".to_owned(),
        mime_type: "application/octet-stream".to_owned(),
        base64: encoded.clone(),
    });
    let mime = build_mime_message(&email);
    let (_, part) = mime
        .split_once("filename=\"report.bin\"\r\n\r\n")
        .unwrap_or_default();
    let lines: Vec<&str> = part
        .split("\r\n")
        .take_while(|l| !l.starts_with("--"))
        .collect();
    assert!(lines.iter().all(|l| l.len() <= 76));
    assert_eq!(lines.concat(), encoded);
    assert_eq!(lines.first().map(|l| l.len()), Some(76));
}
