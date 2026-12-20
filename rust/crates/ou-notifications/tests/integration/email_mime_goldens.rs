//! The Rust composer against nodemailer's MailComposer, the composer Node's
//! Mailgun and SMTP sends use: each fixture case is a message nodemailer 10
//! composed at a fixed time, its random boundary and Message-ID replaced with
//! the ones given here; the Rust composer writes the same bytes and envelope.

use chrono::{TimeZone, Utc};
use ou_markdown::email::EmailInlineImage;
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_mime::{
    compose_mime, local_hostname, qp_wrap, smtp_client_name, smtp_data, MimeIds, MimeMail,
};
use serde::Deserialize;
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    cases: Vec<Case>,
    data_stream: Vec<DataCase>,
    hostnames: Vec<HostnameCase>,
    qp_wrap: Vec<DataCase>,
}

/// What nodemailer's `DataStream` sends after `DATA` for an input, read as latin1;
/// or what its `qp.wrap` makes of an input, 76 characters to a line.
#[derive(Deserialize)]
struct DataCase {
    input: String,
    output: String,
}

/// The name nodemailer's SMTP client greets with on a machine of this host name.
#[derive(Deserialize)]
struct HostnameCase {
    hostname: String,
    name: String,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/mime.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// A latin1 string's bytes.
fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u32 as u8).collect()
}

#[test]
fn a_message_goes_after_data_as_nodemailer_sends_it() -> TestResult {
    let fixture = fixture()?;
    assert!(fixture.data_stream.len() > 10);
    for case in &fixture.data_stream {
        assert_eq!(
            smtp_data(&latin1(&case.input)),
            latin1(&case.output),
            "{:?}",
            case.input
        );
    }
    Ok(())
}

#[test]
fn quoted_printable_lines_break_where_nodemailer_breaks_them() -> TestResult {
    let fixture = fixture()?;
    assert!(fixture.qp_wrap.len() > 5);
    for case in &fixture.qp_wrap {
        assert_eq!(qp_wrap(&case.input, 76), case.output, "{:?}", case.input);
    }
    Ok(())
}

#[test]
fn the_client_greets_with_the_name_nodemailer_greets_with() -> TestResult {
    for case in fixture()?.hostnames {
        assert_eq!(
            smtp_client_name(&case.hostname),
            case.name,
            "{:?}",
            case.hostname
        );
    }
    // This machine's own name, as Node's os.hostname() reads it.
    let name = local_hostname();
    assert_eq!(name.trim(), name);
    assert!(!name.contains('\n'));
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    input: Input,
    message: String,
    message_id: String,
    envelope: Envelope,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    from_name: String,
    from_address: String,
    to: String,
    cc: Vec<String>,
    reply_to: Option<String>,
    subject: String,
    text: String,
    html: String,
    inline_images: Vec<Image>,
    attachments: Vec<File>,
    headers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    content_id: String,
    file_name: String,
    mime_type: String,
    base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    file_name: String,
    mime_type: String,
    base64: String,
}

#[derive(Deserialize)]
struct Envelope {
    from: String,
    to: Vec<String>,
}

#[test]
fn every_message_is_composed_as_nodemailer_composes_it() -> TestResult {
    let fixture = fixture()?;
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 10, 4, 5)
        .single()
        .ok_or("the fixed time")?;
    let ids = MimeIds {
        base_boundary: "0123456789abcdef".to_owned(),
        message_id_local: "01234567-89ab-cdef-0123-456789abcdef".to_owned(),
    };
    assert!(fixture.cases.len() > 20);
    let mut mismatches: Vec<String> = Vec::new();
    for case in &fixture.cases {
        let input = &case.input;
        let inline_images: Vec<EmailInlineImage> = input
            .inline_images
            .iter()
            .map(|i| EmailInlineImage {
                content_id: i.content_id.clone(),
                file_name: i.file_name.clone(),
                mime_type: i.mime_type.clone(),
                base64: i.base64.clone(),
                byte_length: 0,
            })
            .collect();
        let attachments: Vec<EmailFileAttachment> = input
            .attachments
            .iter()
            .map(|f| EmailFileAttachment {
                file_name: f.file_name.clone(),
                mime_type: f.mime_type.clone(),
                base64: f.base64.clone(),
            })
            .collect();
        let composed = compose_mime(
            &MimeMail {
                from_name: &input.from_name,
                from_address: &input.from_address,
                to: &input.to,
                cc: &input.cc,
                reply_to: input.reply_to.as_deref(),
                subject: &input.subject,
                text: &input.text,
                html: &input.html,
                inline_images: &inline_images,
                attachments: &attachments,
                headers: &input.headers,
            },
            now,
            &ids,
        );
        if composed.message != case.message
            || composed.message_id != case.message_id
            || composed.envelope_from != case.envelope.from
            || composed.envelope_to != case.envelope.to
        {
            mismatches.push(case.name.clone());
            eprintln!(
                "{}:\n  rust: {:?}\n  node: {:?}\n  rust envelope: {:?}\n  node envelope: {:?}",
                case.name, composed.message, case.message, composed.envelope_to, case.envelope.to
            );
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
    Ok(())
}
