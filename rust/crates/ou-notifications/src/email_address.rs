//! Email addresses as Node reads them before sending: `Common/Types/Email.ts`
//! (`Email.isValid`, and `new Email`, which trims and lowercases an address first)
//! and `Common/Types/Email/EmailRecipients.ts` (who is copied and where a reply goes).

use crate::handlebars::is_js_space;
use crate::node_url::refused_value;

/// The longest address Node takes (`MAX_EMAIL_ADDRESS_LENGTH`).
pub const MAX_EMAIL_ADDRESS_LENGTH: usize = ou_config::js::MAX_EMAIL_ADDRESS_LENGTH;

/// Whether `value` is one address as Node's `Email.isValid` reads it (`ou_config::js::is_valid_email_strict`).
pub fn is_valid_email_address(value: &str) -> bool {
    ou_config::js::is_valid_email_strict(value)
}

/// The address `new Email(value)` holds, trimmed and lowercased, or the message
/// Node refuses `value` with (`Email {value} is not in valid format.`, naming it
/// trimmed and lowercased).
pub fn to_email(value: &str) -> Result<String, String> {
    let address = value.trim_matches(is_js_space).to_lowercase();
    if is_valid_email_address(&address) {
        Ok(address)
    } else {
        Err(format!(
            "Email {} is not in valid format.",
            refused_value(&address)
        ))
    }
}

/// The address `new Email(value)` holds for a value read from JSON, or the message
/// Node refuses it with: text is read as [`to_email`] reads it; anything else - a
/// value not posted, null, a number, a list, an object - is refused, named as
/// JavaScript's `String` writes it, untrimmed.
pub fn new_email(value: Option<&serde_json::Value>) -> Result<String, String> {
    use serde_json::Value;
    let named = match value {
        Some(Value::String(text)) => return to_email(text),
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(other) => crate::email_settings::js_text(other),
    };
    Err(format!(
        "Email {} is not in valid format.",
        refused_value(&named)
    ))
}

/// An address as every transport writes it (Node's `toMailboxAddress`): trimmed and
/// lowercased, or `None` when it is no address.
pub fn to_mailbox_address(value: &str) -> Option<String> {
    let address = value.trim_matches(is_js_space).to_lowercase();
    is_valid_email_address(&address).then_some(address)
}

/// Who an email is copied to (Node's `getCcAddresses`): each address as
/// [`to_mailbox_address`] writes it, without the ones that are no address, the
/// recipient's own, or one already listed.
pub fn cc_addresses(to: &str, cc: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = to_mailbox_address(to).into_iter().collect();
    let mut addresses = Vec::new();
    for address in cc.iter().filter_map(|c| to_mailbox_address(c)) {
        if !seen.contains(&address) {
            seen.push(address.clone());
            addresses.push(address);
        }
    }
    addresses
}

/// Where a reply goes (Node's `getReplyToAddress`), when it is an address.
pub fn reply_to_address(reply_to: Option<&str>) -> Option<String> {
    reply_to.and_then(to_mailbox_address)
}

/// A value on one line (Node's `toOneLine`, `MimeMessage.withoutLineBreaks`): each
/// CR and each LF a space, then trimmed.
pub fn to_one_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_owned()
}

/// The addresses a request names (`readEmailAddresses`): each text of a list that is
/// an address, as [`to_mailbox_address`] reads it; none for anything but a list.
pub fn read_email_addresses(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(to_mailbox_address)
                .collect()
        })
        .unwrap_or_default()
}

/// The address a request names (`readEmailAddress`): a text that is one.
pub fn read_email_address(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .and_then(to_mailbox_address)
}
