//! Headers as Node's HTTP reader hands them on, those of a request as those of an answer.

use http::HeaderMap;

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
}
