//! The From and To of an email as nodemailer 10 reads them: each fixture case is a text
//! nodemailer's `addressparser` and `MailComposer` were given as both, with the entries, the two
//! headers and the envelope they made of it.

use ou_notifications::email_address_list::{parse_address_list, AddressEntry};
use ou_notifications::email_mime::{compose_mime, MimeIds, MimeMail};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    field: String,
    entries: Value,
    from_header: Option<String>,
    to_header: Option<String>,
    envelope_from: String,
    envelope_to: Vec<String>,
}

fn cases() -> Result<Vec<Case>, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/address_lists.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn as_json(entry: &AddressEntry) -> Value {
    let group = entry
        .group
        .as_ref()
        .map(|members| members.iter().map(as_json).collect::<Vec<_>>());
    json!({ "name": entry.name, "address": entry.address, "group": group })
}

#[test]
fn a_from_and_a_to_are_read_as_nodemailer_reads_them() -> TestResult {
    let cases = cases()?;
    assert!(cases.len() > 30);
    let headers = BTreeMap::new();
    for case in cases {
        let entries: Vec<Value> = parse_address_list(&case.field)
            .iter()
            .map(as_json)
            .collect();
        assert_eq!(Value::Array(entries), case.entries, "{:?}", case.field);
        let composed = compose_mime(
            &MimeMail {
                from_name: "",
                from_address: &case.field,
                to: &case.field,
                cc: &[],
                reply_to: None,
                subject: "s",
                text: "t",
                html: "",
                inline_images: &[],
                attachments: &[],
                headers: &headers,
            },
            chrono::Utc::now(),
            &MimeIds::random(),
        );
        let (head, _) = composed.message.split_once("\r\n\r\n").unwrap_or_default();
        let header = |key: &str| {
            head.split("\r\n")
                .find(|line| line.starts_with(key))
                .map(str::to_owned)
        };
        assert_eq!(header("From:"), case.from_header, "{:?}", case.field);
        assert_eq!(header("To:"), case.to_header, "{:?}", case.field);
        assert_eq!(
            composed.envelope_from, case.envelope_from,
            "{:?}",
            case.field
        );
        assert_eq!(composed.envelope_to, case.envelope_to, "{:?}", case.field);
    }
    Ok(())
}
