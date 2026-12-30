//! Headers as Node's HTTP reader hands them on, those of a request as those of an answer.

use http::{HeaderMap, HeaderName, HeaderValue};

/// Headers of which Node keeps the first value it gets and drops the rest (`matchKnownFields`).
const FIRST_VALUE_ONLY: [&str; 18] = [
    "age",
    "authorization",
    "content-length",
    "content-type",
    "etag",
    "expires",
    "from",
    "host",
    "if-modified-since",
    "if-unmodified-since",
    "last-modified",
    "location",
    "max-forwards",
    "proxy-authorization",
    "referer",
    "retry-after",
    "server",
    "user-agent",
];

/// Each header once: its name in lower case, and its value read byte by byte (as Latin-1), so
/// that any value can be read. The values of a repeated header are joined, a cookie's with "; ".
/// Of a header that Node keeps one of, the first stays.
pub fn header_texts(headers: &HeaderMap) -> impl Iterator<Item = (String, String)> + '_ {
    headers.keys().map(move |name| {
        let mut values = headers
            .get_all(name)
            .iter()
            .map(|value| value.as_bytes().iter().copied().map(char::from));
        let value = match name.as_str() {
            first_only if FIRST_VALUE_ONLY.contains(&first_only) => {
                values.next().into_iter().flatten().collect()
            }
            "cookie" => values.map(String::from_iter).collect::<Vec<_>>().join("; "),
            _ => values.map(String::from_iter).collect::<Vec<_>>().join(", "),
        };
        (name.to_string(), value)
    })
}

/// Cleans a header value as Node's axios `sanitizeHeaderValue` and byte-string pass do:
/// strips control characters, trims spaces and tabs, keeps Latin-1 characters, and trims again.
pub fn clean_header_value_text(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| !matches!(c, '\u{0}'..='\u{8}' | '\u{a}'..='\u{1f}' | '\u{7f}'))
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == ' ' || c == '\t');
    let latin1: String = trimmed
        .chars()
        .filter(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'))
        .collect();
    latin1.trim_matches(|c| c == ' ' || c == '\t').to_string()
}

/// Cleans a header value with [`clean_header_value_text`] and encodes its Latin-1 characters
/// into an HTTP [`HeaderValue`].
pub fn clean_header_value(value: &str) -> HeaderValue {
    let cleaned = clean_header_value_text(value);
    let bytes: Vec<u8> = cleaned
        .chars()
        .filter_map(|c| u8::try_from(u32::from(c)).ok())
        .collect();
    HeaderValue::from_bytes(&bytes).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// Trims whitespace around a header name and parses it as an HTTP token.
/// Returns `Ok(None)` for blank names, and `Err` naming the trimmed token when invalid.
pub fn clean_header_name(name: &str) -> Result<Option<HeaderName>, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    HeaderName::from_bytes(trimmed.as_bytes())
        .map(Some)
        .map_err(|_| format!("Header name must be a valid HTTP token [\"{trimmed}\"]"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderName, HeaderValue};
    use std::collections::BTreeMap;

    #[test]
    fn a_header_is_read_whatever_its_bytes_and_however_often_it_is_sent() -> Result<(), http::Error>
    {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("X-Site", &b"K\xf6ln"[..]),
            // The same letter as UTF-8 has two bytes, so it is two characters.
            ("x-utf-8", "K\u{f6}ln".as_bytes()),
            ("x-tag", b"one"),
            ("X-Tag", b"two"),
            ("cookie", b"a=1"),
            ("cookie", b"b=2"),
            ("user-agent", b"first"),
            ("user-agent", b"second"),
            ("x-empty", b""),
        ] {
            let name = HeaderName::from_bytes(name.as_bytes())?;
            headers.append(name, HeaderValue::from_bytes(value)?);
        }
        let read: BTreeMap<String, String> = header_texts(&headers).collect();
        let texts = [
            ("cookie", "a=1; b=2"),
            ("user-agent", "first"),
            ("x-empty", ""),
            ("x-site", "K\u{f6}ln"),
            ("x-tag", "one, two"),
            ("x-utf-8", "K\u{c3}\u{b6}ln"),
        ];
        let texts = texts.map(|(name, value)| (name.to_string(), value.to_string()));
        assert_eq!(read, BTreeMap::from(texts));
        Ok(())
    }

    #[test]
    fn clean_header_helpers_trim_strip_controls_keep_latin1_and_refuse_invalid_names() {
        assert_eq!(clean_header_value_text("  Bearer abc\r\n"), "Bearer abc");
        assert_eq!(clean_header_value_text("a\r\nb"), "ab");
        assert_eq!(clean_header_value_text("  h\u{e9}  "), "h\u{e9}");
        assert_eq!(clean_header_value("h\u{e9}").as_bytes(), &[b'h', 0xe9]);
        assert_eq!(
            clean_header_value("Bearer abc\r\n").as_bytes(),
            b"Bearer abc"
        );
        assert_eq!(clean_header_value("  \tvalue\t ").as_bytes(), b"value");
        assert_eq!(
            clean_header_name("  X-Sp  ").ok().flatten(),
            HeaderName::from_bytes(b"x-sp").ok()
        );
        assert_eq!(clean_header_name("   ").ok().flatten(), None);
        assert_eq!(
            clean_header_name("bad name").err().as_deref(),
            Some("Header name must be a valid HTTP token [\"bad name\"]")
        );
    }
}
