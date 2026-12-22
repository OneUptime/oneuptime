//! Who an email goes to, is copied to and is answered at, as Node reads them:
//! `Email.isValid`, `toMailboxAddress`, `getCcAddresses` and `getReplyToAddress`
//! (Common/Types/Email*.ts), and `toOneLine` (MailProviders/MailboxAddress.ts).
//! The fixture is what Node answered for each input.

use ou_notifications::email_address::{
    cc_addresses, is_valid_email_address, reply_to_address, to_mailbox_address, to_one_line,
};
use serde::Deserialize;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    addresses: Vec<AddressCase>,
    cc: Vec<CcCase>,
    reply_to: Vec<ReplyToCase>,
    one_line: Vec<OneLineCase>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddressCase {
    input: String,
    is_valid: bool,
    mailbox: Option<String>,
}

#[derive(Deserialize)]
struct CcCase {
    to: String,
    cc: Vec<String>,
    addresses: Vec<String>,
}

#[derive(Deserialize)]
struct ReplyToCase {
    input: String,
    address: Option<String>,
}

#[derive(Deserialize)]
struct OneLineCase {
    input: String,
    line: String,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_email/addresses.json"
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

#[test]
fn an_address_is_valid_and_written_as_node_reads_it() -> TestResult {
    let fixture = fixture()?;
    assert!(fixture.addresses.len() > 40);
    for case in &fixture.addresses {
        assert_eq!(
            is_valid_email_address(&case.input),
            case.is_valid,
            "{:?}",
            case.input
        );
        assert_eq!(
            to_mailbox_address(&case.input),
            case.mailbox,
            "{:?}",
            case.input
        );
    }
    Ok(())
}

#[test]
fn an_email_is_copied_to_each_address_once_never_the_recipient() -> TestResult {
    for case in fixture()?.cc {
        assert_eq!(
            cc_addresses(&case.to, &case.cc),
            case.addresses,
            "{:?}",
            case.cc
        );
    }
    Ok(())
}

#[test]
fn a_reply_goes_where_node_sends_it() -> TestResult {
    for case in fixture()?.reply_to {
        let given = (!case.input.is_empty()).then_some(case.input.as_str());
        assert_eq!(reply_to_address(given), case.address, "{:?}", case.input);
    }
    assert_eq!(reply_to_address(None), None);
    Ok(())
}

#[test]
fn a_name_or_subject_goes_on_one_line() -> TestResult {
    for case in fixture()?.one_line {
        assert_eq!(to_one_line(&case.input), case.line, "{:?}", case.input);
    }
    Ok(())
}
