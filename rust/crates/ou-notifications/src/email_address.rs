//! Email addresses as Node reads them before sending: `Common/Types/Email.ts`
//! (`Email.isValid`, and `new Email`, which trims and lowercases an address first)
//! and `Common/Types/Email/EmailRecipients.ts` (who is copied and where a reply goes).

use crate::handlebars::is_js_space;
use crate::node_url::refused_value;

/// The longest address Node takes (`MAX_EMAIL_ADDRESS_LENGTH`).
pub const MAX_EMAIL_ADDRESS_LENGTH: usize = 254;

/// The symbols an unquoted local part may hold besides letters and digits.
const LOCAL_SYMBOLS: &str = "!#$%&'*+/=?^_`{|}~-";

/// Whether `value` is one address as Node's `Email.isValid` reads it: at most 254
/// characters, matching `ONE_EMAIL_ADDRESS` (any case) - a dot-atom or a quoted local
/// part, then a domain of letter, digit and hyphen labels, or an address literal.
/// An address beyond ASCII is not one.
pub fn is_valid_email_address(value: &str) -> bool {
    if value.is_empty() || value.encode_utf16().count() > MAX_EMAIL_ADDRESS_LENGTH {
        return false;
    }
    // A quoted local part may hold an `@`; a domain never does.
    let Some((local, domain)) = value.rsplit_once('@') else {
        return false;
    };
    (is_dot_atom(local) || is_quoted_local_part(local)) && is_domain(domain)
}

/// `[a-z0-9!#$%&'*+/=?^_`{|}~-]+` words joined by single dots.
fn is_dot_atom(local: &str) -> bool {
    local.split('.').all(|word| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || LOCAL_SYMBOLS.contains(c))
    })
}

/// `"..."` holding printable ASCII but `"` and `\`, the controls but tab, LF and CR,
/// and backslash-quoted pairs.
fn is_quoted_local_part(local: &str) -> bool {
    let Some(inner) = local
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return false;
    };
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        let fits = if c == '\\' {
            chars.next().is_some_and(
                |q| matches!(q, '\u{1}'..='\u{9}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{7f}'),
            )
        } else {
            matches!(c, '\u{1}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{21}' | '\u{23}'..='\u{5b}' | '\u{5d}'..='\u{7f}')
        };
        if !fits {
            return false;
        }
    }
    true
}

/// Two or more `[a-z0-9]([a-z0-9-]*[a-z0-9])?` labels joined by dots, or an
/// address literal `[...]` of 1 to 64 of `a-z 0-9 : . _ -`.
fn is_domain(domain: &str) -> bool {
    if let Some(literal) = domain
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return (1..=64).contains(&literal.len())
            && literal
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ":._-".contains(c));
    }
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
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
