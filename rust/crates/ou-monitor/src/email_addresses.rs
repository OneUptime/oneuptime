//! The addresses in an email's headers (`EmailAddressList`), and the masking of OneUptime's own
//! addresses in an email before anything is kept of it (`MonitorPayloadRedaction`): whoever reads
//! the address of a monitor or a workflow can send to it.

use crate::incoming_request::{
    length_in_any_case, lower_cased, mask_places, redact_texts, MIN_SWEEPABLE_SECRET_LENGTH,
};
use ou_config::each_once;
use ou_config::js::{is_whitespace, trim, utf16_len};
use serde_json::Value;
use uuid::Uuid;

/// How the generated addresses on the inbound email domain begin: an Incoming Email monitor's and
/// a workflow's. The key that follows lets anyone send to them.
const GENERATED_ADDRESS_PREFIXES: [&str; 2] = ["monitor-", "workflow-"];

/// The length of a key: a UUID with its dashes.
const KEY_LENGTH: usize = 36;

/// What tells an Incoming Email monitor's own address.
#[derive(Clone, Copy)]
pub(crate) struct OwnAddress<'a> {
    /// The key of its generated address.
    pub key: Option<&'a str>,
    /// The name somebody gave its address, in place of the generated one.
    pub custom_name: Option<&'a str>,
    /// The inbound email domain; with none, the name is masked on every domain.
    pub domain: Option<&'a str>,
}

/// `email` with the monitor's `own` address masked wherever it stands, in any case, in its texts
/// and names, and with the key of every other monitor and workflow the email was sent to masked
/// too. The domain stays, so what was sent where can still be read.
pub(crate) fn mask_inbound_addresses(email: &Value, own: OwnAddress<'_>) -> Value {
    let key = own
        .key
        .filter(|key| utf16_len(key) >= MIN_SWEEPABLE_SECRET_LENGTH)
        .map(lower_cased);
    let name = own.custom_name.filter(|name| !name.is_empty());
    let name = name.map(|name| {
        let address = format!("{name}@{}", own.domain.unwrap_or_default());
        (lower_cased(name), lower_cased(&address))
    });
    let mask = |text: &str| {
        mask_places(text, |before, rest| {
            let own_key = key.as_ref().and_then(|key| length_in_any_case(rest, key));
            let own_name = || {
                let (name, address) = name.as_ref()?;
                let is_own = length_in_any_case(rest, address).is_some()
                    && !before.ends_with(is_local_part_character);
                length_in_any_case(rest, name).filter(|_| is_own)
            };
            own_key
                .or_else(own_name)
                .or_else(|| generated_key_length(before, rest))
        })
    };
    redact_texts(&email.into(), &mask).into()
}

/// Whether `character` can stand in the part of an address before its `@`.
fn is_local_part_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || "!#$%&'*+/=?^_`{|}~.-".contains(character)
}

/// The length of the key that `rest` begins with, when `before` ends as a generated address
/// begins: `monitor-` or `workflow-`, a word of its own in any case.
fn generated_key_length(before: &str, rest: &str) -> Option<usize> {
    if !before.ends_with('-') {
        return None;
    }
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let is_generated = GENERATED_ADDRESS_PREFIXES.iter().any(|prefix| {
        let start = before.len().saturating_sub(prefix.len());
        let end = before.get(start..).unwrap_or_default();
        end.eq_ignore_ascii_case(prefix) && !before[..start].ends_with(is_word)
    });
    let key = rest.get(..KEY_LENGTH).filter(|_| is_generated)?;
    let is_key = Uuid::try_parse(key).is_ok() && !rest[KEY_LENGTH..].starts_with(is_word);
    is_key.then_some(KEY_LENGTH)
}

/// Every address in `header`, a header that lists mailboxes, in the order written, lower-cased and
/// once each (`EmailAddressList.parse`).
pub fn parse_addresses(header: &str) -> Vec<String> {
    let mailboxes = split_mailboxes(header);
    each_once(mailboxes.iter().filter_map(|text| address_of_mailbox(text)))
}

/// `header` split at each comma and semicolon that is outside quotes, angle brackets and comments:
/// `"Doe, Jane" <jane@example.com>` is one mailbox.
fn split_mailboxes(header: &str) -> Vec<String> {
    let mut mailboxes = Vec::new();
    let mut current = String::new();
    let mut is_in_quotes = false;
    let mut is_escaped = false;
    let mut angle_depth = 0_usize;
    let mut comment_depth = 0_usize;
    for character in header.chars() {
        if is_in_quotes {
            is_in_quotes = is_escaped || character != '"';
            is_escaped = !is_escaped && character == '\\';
        } else {
            match character {
                '"' => is_in_quotes = true,
                '(' => comment_depth += 1,
                ')' => comment_depth = comment_depth.saturating_sub(1),
                '<' => angle_depth += 1,
                '>' => angle_depth = angle_depth.saturating_sub(1),
                ',' | ';' if angle_depth == 0 && comment_depth == 0 => {
                    mailboxes.push(std::mem::take(&mut current));
                    continue;
                }
                _ => {}
            }
        }
        current.push(character);
    }
    mailboxes.push(current);
    mailboxes
}

/// The address of `Jane <jane@example.com>`, `jane@example.com (Jane)` or
/// `Group: jane@example.com`, if `mailbox` names one.
fn address_of_mailbox(mailbox: &str) -> Option<String> {
    let text = without_comments(mailbox);
    let text = trim(&text);
    let bracketed = text.strip_suffix('>').and_then(|text| {
        let (before, address) = text.rsplit_once(['<', '>'])?;
        text[before.len()..].starts_with('<').then_some(address)
    });
    let address = match bracketed {
        Some(address) => address,
        // The first mailbox of a group comes after the group's name.
        None if !text.starts_with('"') => text.rsplit_once(':').map_or(text, |(_, last)| last),
        None => text,
    };
    let address = trim(address).to_lowercase();
    let (local_part, domain) = address.split_once('@')?;
    let is_plain = |part: &str| {
        !part.is_empty()
            && !part.contains(|character: char| {
                is_whitespace(character) || r#"@<>()",;:[]\"#.contains(character)
            })
    };
    (is_plain(local_part) && is_plain(domain)).then_some(address)
}

/// `mailbox` with each comment that holds no other comment gone.
fn without_comments(mailbox: &str) -> String {
    let mut kept = String::with_capacity(mailbox.len());
    let mut rest = mailbox;
    while let Some((before, comment)) = rest.split_once('(') {
        kept.push_str(before);
        match comment.split_once(['(', ')']) {
            Some((inside, after)) if comment[inside.len()..].starts_with(')') => {
                kept.push(' ');
                rest = after;
            }
            _ => {
                kept.push('(');
                rest = comment;
            }
        }
    }
    kept.push_str(rest);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Compared one by one, these would take longer than a test may.
    #[test]
    fn many_addresses_are_read_in_a_time_in_line_with_their_number() {
        let address = |n: usize| format!("person-{n}@example.com");
        let header: Vec<String> = (0..300_000).chain([0]).map(address).collect();
        assert_eq!(parse_addresses(&header.join(", ")).len(), 300_000);
    }

    #[test]
    fn an_address_that_can_be_sent_to_is_masked_wherever_it_stands() {
        let key = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let other = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
        let own = OwnAddress {
            key: Some(key),
            custom_name: Some("backups"),
            domain: Some("in.example.com"),
        };
        let shout = key.to_uppercase();
        let email = json!({
            "emailTo": format!("monitor-{key}@in.example.com"),
            "emailHeaders": {
                "Received": format!("for <MONITOR-{shout}@IN.EXAMPLE.COM>; workflow-{other}@in.example.com"),
                key: ["Backups@In.Example.com", "my-backups@in.example.com", "backups@shop.example"],
            },
            "attachments": [{ "filename": format!("{key}{key}"), "size": 7 }],
            // The key of another monitor, and what only looks like one.
            "emailBody": format!("(Monitor-{other}) xmonitor-{other} monitor-{other}0 monitor-{} {other}", &other[1..]),
        });
        assert_eq!(
            mask_inbound_addresses(&email, own),
            json!({
                "emailTo": "monitor-[REDACTED]@in.example.com",
                "emailHeaders": {
                    "Received": "for <MONITOR-[REDACTED]@IN.EXAMPLE.COM>; workflow-[REDACTED]@in.example.com",
                    "[REDACTED]": ["[REDACTED]@In.Example.com", "my-backups@in.example.com", "backups@shop.example"],
                },
                "attachments": [{ "filename": "[REDACTED][REDACTED]", "size": 7 }],
                "emailBody": format!("(Monitor-[REDACTED]) xmonitor-{other} monitor-{other}0 monitor-{} {other}", &other[1..]),
            })
        );
        // Which domain the address is on is not known: its name is masked on every one.
        let nowhere = OwnAddress {
            domain: None,
            ..own
        };
        assert_eq!(
            mask_inbound_addresses(
                &json!("backups@in.example.com, backups@shop.example, backups"),
                nowhere
            ),
            "[REDACTED]@in.example.com, [REDACTED]@shop.example, backups"
        );
    }
}
