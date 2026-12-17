//! A contact a status page's visitor names, as Node knew it however it is written: one mailbox
//! (`PublicMessageRateLimit.forEmail`), one phone line and one webhook address
//! (`SubscriberContactKey`), so a contact is the same one however it is typed.

use crate::node_text::js_trim;
use std::fmt::Write as _;
use url::Url;

/// The longest address there is (RFC 5321): nothing longer is one mailbox.
const MAX_EMAIL_ADDRESS_LENGTH: usize = 254;
/// Providers whose mailboxes ignore the dots of the local part.
const DOTS_IGNORED_DOMAINS: [&str; 2] = ["gmail.com", "googlemail.com"];

/// The mailbox `email` names, as its counts know it (`PublicMessageRateLimit.forEmail`): in
/// lower case, without a `+tag` (most providers deliver `name+anything@` to `name@`), and for
/// Gmail without the dots of the local part, which Gmail ignores. `None` unless it is one
/// mailbox: a list, a name and an address, a quoted local part or a domain literal is sent to
/// the addresses inside it, not counted as one.
pub fn mailbox_of(email: &str) -> Option<String> {
    let value = js_trim(email).to_lowercase();
    if value.len() > MAX_EMAIL_ADDRESS_LENGTH {
        return None;
    }
    let (local, domain) = one_mailbox(&value)?;
    let local = match local.split_once('+') {
        Some((name, _)) if !name.is_empty() => name,
        _ => local,
    };
    if DOTS_IGNORED_DOMAINS.contains(&domain) {
        return Some(format!("{}@gmail.com", local.replace('.', "")));
    }
    Some(format!("{local}@{domain}"))
}

/// The local part and the domain of `value`, in lower case, if it is one mailbox as
/// `ONE_MAILBOX` reads one: dot-separated words of `a-z0-9!#$%&'*+/=?^_\`{|}~-`, an `@`, and
/// two or more dot-separated labels of letters and digits with hyphens inside.
fn one_mailbox(value: &str) -> Option<(&str, &str)> {
    let is_word = |word: &str| {
        !word.is_empty()
            && word.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || b"!#$%&'*+/=?^_`{|}~-".contains(&b)
            })
    };
    let is_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let (local, domain) = value.split_once('@')?;
    let is_one =
        local.split('.').all(is_word) && domain.contains('.') && domain.split('.').all(is_label);
    is_one.then_some((local, domain))
}

/// A phone number's line (`SubscriberContactKey.forPhone`): its digits, with a leading `00` -
/// how most of the world dials out of its country - read as the `+` it stands for, so
/// `+1 415 555 0100`, `14155550100` and `0014155550100` are one phone.
pub fn phone_line(number: &str) -> String {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    match digits.strip_prefix("00") {
        Some(line) => line.to_string(),
        None => digits,
    }
}

/// The address a webhook is called at (`SubscriberContactKey.forUrl`): its scheme, host and
/// port as URL parsing writes them, its path and query with every spelling of one character
/// written one way, and without the credentials and the fragment, which do not change where it
/// is sent. Text that is no absolute URL is kept in lower case: nothing is ever sent to it.
pub fn webhook_address(url: &str) -> String {
    let value = js_trim(url);
    let Ok(parsed) = Url::parse(value) else {
        return value.to_lowercase();
    };
    let port = parsed.port().map(|port| format!(":{port}"));
    let query = parsed.query().filter(|query| !query.is_empty());
    format!(
        "{}://{}{}{}{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default(),
        port.unwrap_or_default(),
        one_percent_encoding(parsed.path()),
        query.map_or_else(String::new, |query| {
            format!("?{}", one_percent_encoding(query))
        }),
    )
}

/// `text` with each percent-encoded unreserved character written as itself, and the hex of
/// every other percent-encoded octet in upper case: the spellings RFC 3986 calls equivalent
/// read alike.
fn one_percent_encoding(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let octet = after
            .get(..2)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let Some(octet) = octet else {
            out.push('%');
            rest = after;
            continue;
        };
        if octet.is_ascii_alphanumeric() || b"-._~".contains(&octet) {
            out.push(char::from(octet));
        } else {
            // Writing to a String does not fail.
            let _ = write!(out, "%{octet:02X}");
        }
        rest = after.get(2..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contact_is_one_however_it_is_written() {
        assert_eq!(
            mailbox_of(" Ada+news@Example.com ").as_deref(),
            Some("ada@example.com")
        );
        assert_eq!(
            mailbox_of("A.D.A+x@googlemail.com").as_deref(),
            Some("ada@gmail.com")
        );
        for not_one in [
            "a@x.com,b@y.com",
            "Ada <ada@example.com>",
            "x:a@x.com",
            "\"a b\"@x.com",
            "a@x.com.",
            "ada",
            "ada@localhost",
            "",
        ] {
            assert_eq!(mailbox_of(not_one), None, "{not_one}");
        }
        assert_eq!(mailbox_of(&format!("{}@x.com", "a".repeat(250))), None);

        for number in [
            "+1 415 555 0100",
            "14155550100",
            "0014155550100",
            "1-415-555-0100",
        ] {
            assert_eq!(phone_line(number), "14155550100", "{number}");
        }
        for url in [
            "https://Hooks.Example.com:443/a%62c?x=%7e%2f#top",
            "https://user:secret@hooks.example.com/abc?x=~%2F",
        ] {
            assert_eq!(
                webhook_address(url),
                "https://hooks.example.com/abc?x=~%2F",
                "{url}"
            );
        }
        assert_eq!(
            webhook_address("http://h.test:8080/%zz%"),
            "http://h.test:8080/%zz%"
        );
        assert_eq!(webhook_address(" Not a URL "), "not a url");
    }
}
