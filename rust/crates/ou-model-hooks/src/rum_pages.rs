//! How a RUM application's events name things: an event's kind and name, and a page's path in
//! its one spelling with what could identify a person taken out of it (Node's
//! `toProductAnalyticsEventName`, `toProductAnalyticsPage` and `UrlScrubber`). The recorders
//! and the ingest store events so; what is saved to read them later names them the same way.

use crate::js;
use unicode_normalization::UnicodeNormalization;

/// The longest event name and page path kept, in UTF-16 units.
const MAX_EVENT_NAME_LENGTH: usize = 64;
const MAX_PAGE_LENGTH: usize = 512;

/// What stands for a part of a path that names a person or a secret.
const REDACTED: &str = "[redacted]";

/// The name of an event the application sent with `track()`, without control characters,
/// trimmed and cut; `None` for none (`toProductAnalyticsEventName`).
pub fn event_name(name: &str) -> Option<String> {
    let kept: String = name
        .chars()
        .filter(|c| !matches!(*c, '\u{0}'..='\u{1f}' | '\u{7f}'))
        .collect();
    let name = js::trim(js::slice(js::trim(&kept), MAX_EVENT_NAME_LENGTH));
    (!name.is_empty()).then(|| name.to_string())
}

/// A page's path as the events keep one: no origin, query or anchor, a hash router's route kept
/// as part of it, in one spelling, its identifiers taken out; `""` for no page
/// (`toProductAnalyticsPage`).
pub fn page(page: &str) -> String {
    let trimmed = js::trim(page);
    let (page, has_scheme) = match after_scheme(trimmed) {
        Some(address) => (
            address
                .find(['/', '?', '#'])
                .map_or("", |end_of_host| &address[end_of_host..]),
            true,
        ),
        None => (trimmed, false),
    };
    let (path, route) = match page.find('#') {
        Some(at) => (&page[..at], hash_route(&page[at..])),
        None => (page, None),
    };
    let path = path.split('?').next().unwrap_or_default();
    // An address with no path ("https://shop.example.com") is its root.
    if path.is_empty() && !has_scheme && route.is_none() {
        return String::new();
    }
    let mut kept = if path.starts_with('/') {
        scrub_path(path)
    } else {
        scrub_path(&format!("/{path}"))
    };
    if let Some(route) = route {
        // After the page's path without its last "/": "/shop/" and "#/cart" are "/shop/cart".
        // A fragment inside the route ("#/a#b") is no route of its own.
        if kept.ends_with('/') {
            kept.pop();
        }
        let route = route.split('#').next().unwrap_or_default();
        kept.push_str(&scrub_path(route));
    }
    if js::length(&kept) <= MAX_PAGE_LENGTH {
        return kept;
    }
    let scrubbed = scrub_path(js::slice(&kept, MAX_PAGE_LENGTH));
    js::slice(&scrubbed, MAX_PAGE_LENGTH).to_string()
}

/// What follows an address's scheme (`https://`, `app://`), when it starts with one.
pub(crate) fn after_scheme(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_once("://")?;
    let mut chars = scheme.chars();
    (chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
    .then_some(rest)
}

/// The path of a hash router's route (`#/orders/42`, `#!/orders/42`), without the query it can
/// carry; `None` for a fragment that is an anchor or a token (`getHashRoute`).
pub(crate) fn hash_route(hash: &str) -> Option<&str> {
    let route = hash.strip_prefix('#')?;
    let route = route.strip_prefix('!').unwrap_or(route);
    route
        .starts_with('/')
        .then(|| route.split('?').next().unwrap_or_default())
}

/// `path` in its one spelling, each part that looks like an identifier, an email address or a
/// token taken out (`scrubPath`).
pub fn scrub_path(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    spell_path(path)
        .split('/')
        .map(|segment| {
            if names_someone(segment) {
                REDACTED
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether a part of a path looks like an identifier, read as it is, with its escapes decoded,
/// and with them decoded twice.
fn names_someone(segment: &str) -> bool {
    let mut read = segment.to_string();
    (0..2).any(|_| {
        if let Some(decoded) = decode_uri_component(&read) {
            read = decoded;
        }
        is_identifier(&read)
    })
}

/// `decodeURIComponent(text)`; `None` where it throws: an escape cut short, or bytes that are
/// not UTF-8.
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        if *byte == b'%' {
            decoded.push(escaped_byte(bytes.get(at..)?)?);
            at += 3;
        } else {
            decoded.push(*byte);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The byte an escape (`%C3`) at the start of `bytes` writes.
fn escaped_byte(bytes: &[u8]) -> Option<u8> {
    let [b'%', high, low, ..] = bytes else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()
}

fn is_identifier(text: &str) -> bool {
    let is_hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
    let is_token = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    };
    // A UUID, or the 24 hex digits of an object id.
    if crate::feed::is_uuid(text) || (text.len() == 24 && is_hex(text)) {
        return true;
    }
    // 9 digits or more: card and phone numbers.
    if text.len() >= 9 && text.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    // 32 characters or more of base64, or of base64url.
    let unpadded = text
        .strip_suffix("==")
        .or_else(|| text.strip_suffix('='))
        .unwrap_or(text);
    if unpadded.len() >= 32
        && unpadded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'/' | b'-'))
    {
        return true;
    }
    // A JSON Web Token: base64url JSON ("eyJ" is '{"'), and one to four more parts.
    if let Some(token) = text.strip_prefix("eyJ") {
        let mut parts = token.split('.');
        let has_header = parts
            .next()
            .is_some_and(|header| header.len() >= 8 && is_token(header));
        let others: Vec<&str> = parts.collect();
        if has_header && (1..=4).contains(&others.len()) && others.iter().all(|part| is_token(part))
        {
            return true;
        }
    }
    is_email(text)
}

/// `^[^@\s/]{1,64}@[^@\s/]{1,253}\.[^@\s/]{1,63}$`.
fn is_email(text: &str) -> bool {
    let Some((local, host)) = text.split_once('@') else {
        return false;
    };
    let is_part = |part: &str| !part.contains(|c: char| c == '@' || c == '/' || js::is_space(c));
    (1..=64).contains(&js::length(local))
        && is_part(local)
        && is_part(host)
        && host.match_indices('.').any(|(at, _)| {
            (1..=253).contains(&js::length(&host[..at]))
                && (1..=63).contains(&js::length(&host[at + 1..]))
        })
}

/// A path in the one spelling the URL parser writes for its words (`normalizePathSpelling`):
/// every escape in upper-case hex, and the characters beyond ASCII composed and escaped, so
/// `/café`, `/caf%c3%a9` and `/cafe%CC%81` are one page. Every other escape keeps its place
/// (`/a%2Fb` is not `/a/b`), and so does one whose character composes into ASCII.
fn spell_path(path: &str) -> String {
    if path.is_ascii() && !path.contains('%') {
        return path.to_string();
    }
    let mut spelled = String::with_capacity(path.len());
    // The words since the last escape kept as written, decoded.
    let mut words = String::new();
    let mut rest = path;
    while let Some(next) = rest.chars().next() {
        let Some(byte) = escaped_byte(rest.as_bytes()) else {
            words.push(next);
            rest = &rest[next.len_utf8()..];
            continue;
        };
        if let Some((character, escapes)) = escaped_character(rest, byte) {
            words.push(character);
            rest = &rest[escapes..];
            continue;
        }
        spell_words(&words, &mut spelled);
        words.clear();
        spelled.push_str(&format!("%{byte:02X}"));
        rest = &rest[3..];
    }
    spell_words(&words, &mut spelled);
    spelled
}

/// The character beyond ASCII that the escapes at the start of `text` write, and their length,
/// when it stays beyond ASCII composed. `first` is the byte the first of them writes.
fn escaped_character(text: &str, first: u8) -> Option<(char, usize)> {
    let count = match first {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let escapes = text.get(..count * 3)?;
    let decoded = decode_uri_component(escapes)?;
    let mut characters = decoded.chars();
    let character = characters.next()?;
    let stays = characters.next().is_none() && decoded.nfc().all(|c| !c.is_ascii());
    stays.then_some((character, count * 3))
}

/// Writes `words` composed, each character beyond ASCII escaped, onto `spelled`.
fn spell_words(words: &str, spelled: &mut String) {
    for character in words.nfc() {
        if character.is_ascii() {
            spelled.push(character);
            continue;
        }
        let mut buffer = [0; 4];
        for byte in character.encode_utf8(&mut buffer).bytes() {
            spelled.push_str(&format!("%{byte:02X}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_its_path_without_its_address_query_or_anchor() {
        for (written, kept) in [
            ("https://shop.example.com/cart?x=1#top", "/cart"),
            ("https://shop.example.com", "/"),
            ("https://shop.example.com?x=1", "/"),
            ("app://shop/home", "/home"),
            ("/orders/42", "/orders/42"),
            ("orders", "/orders"),
            ("  /orders  ", "/orders"),
            ("", ""),
            ("   ", ""),
            ("#pricing", ""),
            ("?tab=open", ""),
            ("#/orders/42?tab=open", "/orders/42"),
            ("/shop/#/cart", "/shop/cart"),
            ("/shop#!/cart#b", "/shop/cart"),
            ("https://shop.example.com/#/a#b", "/a"),
        ] {
            assert_eq!(page(written), kept, "{written}");
        }
    }

    #[test]
    fn what_names_a_person_is_taken_out_of_a_page() {
        for (written, kept) in [
            (
                "/u/11111111-1111-4111-8111-111111111111/edit",
                "/u/[redacted]/edit",
            ),
            ("/o/507f1f77bcf86cd799439011", "/o/[redacted]"),
            ("/u/ada@example.com", "/u/[redacted]"),
            ("/u/ada%40example.com", "/u/[redacted]"),
            ("/u/ada%2540example.com", "/u/[redacted]"),
            ("/p/123456789", "/p/[redacted]"),
            ("/p/12345678", "/p/12345678"),
            ("/t/0123456789abcdefghijABCDEFGHIJ_-", "/t/[redacted]"),
            ("/t/eyJhbGciOiJI.eyJzdWIi.c2ln", "/t/[redacted]"),
            (
                "/files/report-2026-11-15.pdf",
                "/files/report-2026-11-15.pdf",
            ),
            ("/u/ada@localhost", "/u/ada@localhost"),
        ] {
            assert_eq!(page(written), kept, "{written}");
        }
    }

    #[test]
    fn a_page_has_one_spelling() {
        for written in [
            "/café",
            "/caf%c3%a9",
            "/caf%C3%A9",
            "/cafe%CC%81",
            "/cafe\u{301}",
        ] {
            assert_eq!(page(written), "/caf%C3%A9", "{written}");
        }
        // An escaped "/", bytes that are not UTF-8, and a character that composes into ASCII
        // (the Kelvin sign) keep their place.
        assert_eq!(page("/a%2fb"), "/a%2Fb");
        assert_eq!(page("/a%ff"), "/a%FF");
        assert_eq!(page("/a%E2%84%AA"), "/a%E2%84%AA");
        assert_eq!(page("/100%"), "/100%");
        // Kept as it is the second time.
        assert_eq!(page(&page("/cafe%CC%81/a%2fb")), "/caf%C3%A9/a%2Fb");
    }

    #[test]
    fn a_long_page_is_cut() {
        let long = format!("/{}", "ab/".repeat(400));
        let kept = page(&long);
        assert_eq!(kept.len(), 512);
        assert!(long.starts_with(&kept));
    }

    #[test]
    fn an_events_name_is_trimmed_cut_and_without_control_characters() {
        assert_eq!(
            event_name("  check\u{7}out \n"),
            Some("checkout".to_string())
        );
        assert_eq!(event_name(" \u{1} "), None);
        assert_eq!(event_name(&"x".repeat(80)).map(|name| name.len()), Some(64));
        assert_eq!(
            event_name(&format!("{} y", "x".repeat(63))),
            Some("x".repeat(63))
        );
    }
}
