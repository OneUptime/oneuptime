//! Content negotiation as Express answers `req.accepts(types)`: `accepts` 1.3.8's `types()`
//! over `negotiator` 0.6.3's `preferredMediaTypes` (`lib/mediaType.js`), so a page that is
//! HTML or Markdown answers each `Accept` header as Node's server did.

use crate::js;
use axum::http::{header, HeaderMap};
use std::cmp::Ordering;

/// Maximum total bytes of an `Accept` header parsed for content negotiation.
pub const MAX_ACCEPT_HEADER_BYTES: usize = 8 * 1024;

/// The `Accept` header as Node's `req.headers.accept` holds it: each `Accept` line read byte
/// for byte as Latin-1, the lines joined by ", "; `None` when the request sent none or when
/// the combined header exceeds [`MAX_ACCEPT_HEADER_BYTES`].
pub fn accept_header(headers: &HeaderMap) -> Option<String> {
    let mut total_bytes: usize = 0;
    let mut lines: Vec<String> = Vec::new();
    for line in headers.get_all(header::ACCEPT) {
        let bytes = line.as_bytes();
        let separator = if lines.is_empty() { 0 } else { 2 };
        total_bytes = total_bytes.saturating_add(separator + bytes.len());
        if total_bytes > MAX_ACCEPT_HEADER_BYTES {
            return None;
        }
        lines.push(bytes.iter().map(|&byte| char::from(byte)).collect());
    }
    (!lines.is_empty()).then(|| lines.join(", "))
}

/// Which of `provided` the request prefers, as `accepts(req).types(provided)` answers: the
/// first when the request names no type, `None` when it accepts none of them.
pub fn preferred_media_type<'a>(accept: Option<&str>, provided: &[&'a str]) -> Option<&'a str> {
    let Some(accept) = accept.filter(|accept| !accept.is_empty()) else {
        return provided.first().copied();
    };
    let accepted = parse_accept(accept);
    provided
        .iter()
        .enumerate()
        .filter_map(|(index, media_type)| {
            let priority = media_type_priority(&parse_media_type(media_type, index)?, &accepted);
            Some((*media_type, priority))
        })
        .filter(|(_, priority)| priority.q > 0.0)
        .min_by(|(_, a), (_, b)| compare_specs(a, b))
        .map(|(media_type, _)| media_type)
}

/// A media range of an `Accept` header, or a type on offer: negotiator's parsed media type.
struct MediaRange {
    media_type: String,
    subtype: String,
    /// Its parameters before `q`, by lowercased name; a name without `=` has no value.
    params: Vec<(String, Option<String>)>,
    q: f64,
    /// Where it comes in the header.
    i: usize,
}

impl MediaRange {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.as_deref())
    }
}

/// How well an offered type matches a media range: negotiator's priority.
struct Priority {
    /// Where the matching range comes in the header (-1 for none).
    o: i64,
    q: f64,
    /// Its specificity: 4 for the type, 2 for the subtype, 1 for the parameters.
    s: u8,
}

/// `text` split at each `separator` that is not inside double quotes (negotiator's
/// `splitMediaTypes` and `splitParameters`), in a single linear pass.
fn split_unquoted(text: &str, separator: char) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut in_quotes = false;
    for piece in text.split(separator) {
        let toggles = piece.bytes().filter(|&b| b == b'"').count() % 2 == 1;
        if in_quotes {
            if let Some(last) = parts.last_mut() {
                last.push(separator);
                last.push_str(piece);
            }
        } else {
            parts.push(piece.to_string());
        }
        in_quotes ^= toggles;
    }
    parts
}

fn parse_accept(accept: &str) -> Vec<MediaRange> {
    if accept.len() > MAX_ACCEPT_HEADER_BYTES {
        return Vec::new();
    }
    split_unquoted(accept, ',')
        .iter()
        .enumerate()
        .filter_map(|(i, range)| parse_media_type(js::trim(range), i))
        .collect()
}

/// A media range as `/^\s*([^\s\/;]+)\/([^;\s]+)\s*(?:;(.*))?$/` reads it, its parameters up
/// to `q` kept and `q` read as `parseFloat` reads it.
fn parse_media_type(text: &str, i: usize) -> Option<MediaRange> {
    let (media_type, rest) = text.trim_start_matches(js::is_space).split_once('/')?;
    if media_type.is_empty() || media_type.contains(|c: char| c == ';' || js::is_space(c)) {
        return None;
    }
    let subtype_end = rest
        .find(|c: char| c == ';' || js::is_space(c))
        .unwrap_or(rest.len());
    let (subtype, rest) = rest.split_at(subtype_end);
    let rest = rest.trim_start_matches(js::is_space);
    if subtype.is_empty() || !(rest.is_empty() || rest.starts_with(';')) {
        return None;
    }
    let params_text = rest.get(1..).unwrap_or_default();
    if params_text.contains(js::is_line_terminator) {
        return None;
    }
    let mut range = MediaRange {
        media_type: media_type.to_string(),
        subtype: subtype.to_string(),
        params: Vec::new(),
        q: 1.0,
        i,
    };
    let pairs = if params_text.is_empty() {
        Vec::new()
    } else {
        split_unquoted(params_text, ';')
    };
    for pair in &pairs {
        let pair = js::trim(pair);
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (pair, None),
        };
        let key = key.to_lowercase();
        // A value in double quotes is the text between them ("" for a lone quote).
        let value = value.map(|value| {
            if value.starts_with('"') && value.ends_with('"') {
                value.get(1..value.len() - 1).unwrap_or_default()
            } else {
                value
            }
        });
        if key == "q" {
            range.q = js::parse_float(value);
            break;
        }
        let value = value.map(str::to_string);
        match range.params.iter_mut().find(|(name, _)| *name == key) {
            Some(param) => param.1 = value,
            None => range.params.push((key, value)),
        }
    }
    Some(range)
}

/// How `spec`, a range of the header, matches the offered type `offered`; `None` when it
/// does not (negotiator's `specify`).
fn specify(offered: &MediaRange, spec: &MediaRange) -> Option<Priority> {
    let mut s = 0;
    if spec.media_type.to_lowercase() == offered.media_type.to_lowercase() {
        s |= 4;
    } else if spec.media_type != "*" {
        return None;
    }
    if spec.subtype.to_lowercase() == offered.subtype.to_lowercase() {
        s |= 2;
    } else if spec.subtype != "*" {
        return None;
    }
    if !spec.params.is_empty() {
        let all_match = spec.params.iter().all(|(key, value)| {
            let value = value.as_deref().unwrap_or_default();
            value == "*"
                || value.to_lowercase() == offered.param(key).unwrap_or_default().to_lowercase()
        });
        if !all_match {
            return None;
        }
        s |= 1;
    }
    Some(Priority {
        o: i64::try_from(spec.i).unwrap_or(i64::MAX),
        q: spec.q,
        s,
    })
}

/// JavaScript's `a || b` over numbers, as a sort order: the first that is neither 0 nor `NaN`.
fn js_ordering(difference: f64) -> Ordering {
    difference.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
}

/// The best match of the header for an offered type (negotiator's `getMediaTypePriority`):
/// the most specific, then the highest quality, then the earliest in the header.
fn media_type_priority(offered: &MediaRange, accepted: &[MediaRange]) -> Priority {
    let mut priority = Priority {
        o: -1,
        q: 0.0,
        s: 0,
    };
    for spec in accepted {
        let Some(candidate) = specify(offered, spec) else {
            continue;
        };
        let better = priority
            .s
            .cmp(&candidate.s)
            .then(js_ordering(priority.q - candidate.q))
            .then(priority.o.cmp(&candidate.o))
            == Ordering::Less;
        if better {
            priority = candidate;
        }
    }
    priority
}

/// negotiator's `compareSpecs`: the highest quality first, then the most specific, then the
/// earliest in the header; offered types that tie keep their order.
fn compare_specs(a: &Priority, b: &Priority) -> Ordering {
    js_ordering(b.q - a.q)
        .then(b.s.cmp(&a.s))
        .then(a.o.cmp(&b.o))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const HTML_OR_MARKDOWN: [&str; 2] = ["text/html", "text/markdown"];

    /// What Express 4.22.3's `req.accepts(["text/html", "text/markdown"])` gives for each
    /// header (accepts 1.3.8, negotiator 0.6.3): `None` where it gives `false`.
    const NODE_ANSWERS: &[(Option<&str>, Option<&str>)] = &[
        (None, Some("text/html")),
        (Some(""), Some("text/html")),
        (Some("text/markdown, text/html, */*"), Some("text/markdown")),
        (
            Some("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
            Some("text/html"),
        ),
        (Some("*/*"), Some("text/html")),
        (Some("text/markdown"), Some("text/markdown")),
        (Some("text/markdown;q=0"), None),
        (
            Some("text/html;q=0.9, text/markdown;q=0.5"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;foo;level=1;q=0.9, text/html;q=bad, */*;q=0.1"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;level=1;q=0.9, text/html;q=0.5, */*;q=0.1"),
            Some("text/html"),
        ),
        (Some("text/*, text/markdown"), Some("text/markdown")),
        (Some("TEXT/MARKDOWN"), Some("text/markdown")),
        (
            Some("text/markdown;charset=\"utf-8,x\", text/html"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=1.0, text/html;q=1"),
            Some("text/markdown"),
        ),
        (
            Some("text/html;q=0.5, text/markdown;q=0.5"),
            Some("text/html"),
        ),
        (Some("text/markdown;q=2, text/html"), Some("text/markdown")),
        (Some("text/markdown;q=-1, */*"), Some("text/html")),
        (
            Some("text/markdown;q=Infinity, text/html;q=Infinity"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown; q=0.5 , text/html; q=0.4"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;Q=0.5, text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q =0.5, text/html;q=0.4"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=.5e1, text/html"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=0.5abc, text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;q=, text/html;q=0.1"), Some("text/html")),
        (Some("text/markdown;q, text/html;q=0.1"), Some("text/html")),
        (
            Some("text/markdown ;q=0.9, text/html;q=0.8"),
            Some("text/markdown"),
        ),
        (Some("text/ markdown"), None),
        (Some(", , text/markdown"), Some("text/markdown")),
        (
            Some("text/markdown;q=0.8;level=1, text/html;q=0.8"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;level=1;q=0.8"), None),
        (Some("*/markdown"), Some("text/markdown")),
        (Some("text/markdown;charset=*"), Some("text/markdown")),
        (
            Some("text/markdown;charset=UTF-8, text/html"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;charset=, text/html"),
            Some("text/markdown"),
        ),
        (
            Some("text/html;level=1;q=0.1, text/markdown;q=0.05"),
            Some("text/markdown"),
        ),
        (Some("\u{A0}text/markdown\u{A0}"), Some("text/markdown")),
        (Some("\u{FEFF}text/markdown"), Some("text/markdown")),
        (Some("\u{85}text/markdown"), None),
        (
            Some("text/markdown\t;q=0.5, text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown, text/html;q=1.0000001"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=0.5, text/markdown;q=0"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=0, text/markdown;q=0.5"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;q=NaN, text/html"), Some("text/html")),
        (Some("text/markdown;q=infinity"), None),
        (
            Some("text/markdown;q=+0.5, text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;q=-0, text/html;q=0"), None),
        (
            Some("text/markdown;q=\"0.5\", text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;q=1e-400"), None),
        (
            Some("text/markdown;a=\"b;c\", text/html"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;=x;q=0.9, text/html;q=0.5"),
            Some("text/html"),
        ),
        (Some("text/markdown/extra"), None),
        (Some("text/markdown;q=\", text/html;q=0.1"), None),
        (
            Some("text/markdown;q=\"\", text/html;q=0.1"),
            Some("text/html"),
        ),
        (Some("text\u{E0}/markdown"), None),
        (
            Some("text/markdown;q= 0.7, text/html;q=0.6"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=0x1, text/html;q=0.6"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=1e, text/html;q=0.9"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=1e+, text/html;q=0.9"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;q=-.5e1"), None),
        (
            Some("text/markdown;q=Infinityx, text/html;q=0.9"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=-Infinity, text/html;q=0.9"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=., text/html;q=0.9"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;q=1.5.5, text/html;q=1.4"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=00.9, text/html;q=0.8"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=\u{A0}0.9, text/html;q=0.8"),
            Some("text/markdown"),
        ),
        (
            Some("text/*;q=0.5, */*;q=0.9, text/markdown;q=0.6"),
            Some("text/markdown"),
        ),
        (Some("text/markdown;"), Some("text/markdown")),
        (
            Some("text/markdown;;q=0.5, text/html;q=0.4"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;a=1;q=0.9;b=2, text/html;q=0.5"),
            Some("text/html"),
        ),
        (
            Some("text/markdown;A=\"*\", text/html"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;a=\"*\";q=0.9, text/html"),
            Some("text/html"),
        ),
        (Some("/markdown"), None),
        (Some("text/"), None),
        (Some("text/markdown,"), Some("text/markdown")),
        (Some("text/markdown\",\"x, text/html"), Some("text/html")),
        (
            Some("text/markdown\u{2028}, text/html;q=0.1"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;x=\u{2028}, text/html;q=0.1"),
            Some("text/markdown"),
        ),
        (
            Some("text/markdown;q=0.9;x=\u{2028}, text/html;q=0.1"),
            Some("text/markdown"),
        ),
    ];

    #[test]
    fn every_accept_header_gets_what_express_gave_it() {
        for (accept, node) in NODE_ANSWERS {
            assert_eq!(
                preferred_media_type(*accept, &HTML_OR_MARKDOWN),
                *node,
                "Accept: {accept:?}"
            );
        }
    }

    /// What Express 4.22.3's `req.accepts(offered)` gives for each header and types on offer:
    /// parameters on both sides, a parameter named twice, and a line terminator in them.
    const NODE_ANSWERS_FOR_OFFERED: &[(&str, &[&str], Option<&str>)] = &[
        (
            "text/markdown;x=\u{2028}y, text/html;q=0.1",
            &HTML_OR_MARKDOWN,
            Some("text/html"),
        ),
        (
            "text/markdown;level=1;LEVEL=2, text/html;q=0.5",
            &["text/html", "text/markdown;level=2"],
            Some("text/markdown;level=2"),
        ),
        (
            "text/markdown;level=1;LEVEL=2, text/html;q=0.5",
            &["text/html", "text/markdown;level=1"],
            Some("text/html"),
        ),
        (
            "text/markdown;level=1, text/html;q=0.5",
            &["text/html", "text/markdown;Level=1"],
            Some("text/markdown;Level=1"),
        ),
        (
            "text/markdown;level=1, text/html;q=0.5",
            &["text/html", "text/markdown;level=2"],
            Some("text/html"),
        ),
        (
            "text/markdown;flag, text/html;q=0.5",
            &["text/html", "text/markdown;flag"],
            Some("text/markdown;flag"),
        ),
        (
            "text/markdown;flag, text/html;q=0.5",
            &HTML_OR_MARKDOWN,
            Some("text/markdown"),
        ),
        (
            "text/markdown;level=*, text/html;q=0.5",
            &["text/html", "text/markdown;level=3"],
            Some("text/markdown;level=3"),
        ),
        (
            "text/markdown;constructor=x, text/html;q=0.5",
            &HTML_OR_MARKDOWN,
            Some("text/html"),
        ),
        (
            "text/markdown;__proto__=x, text/html;q=0.5",
            &HTML_OR_MARKDOWN,
            Some("text/html"),
        ),
    ];

    #[test]
    fn parameters_are_matched_as_express_matched_them() {
        for (accept, offered, node) in NODE_ANSWERS_FOR_OFFERED {
            assert_eq!(
                preferred_media_type(Some(accept), offered),
                *node,
                "Accept: {accept:?}, offered {offered:?}"
            );
        }
    }

    /// Node's `req.accepts([...])` with no type offered is not a question this server asks.
    #[test]
    fn nothing_offered_is_nothing_preferred() {
        assert_eq!(preferred_media_type(None, &[]), None);
        assert_eq!(preferred_media_type(Some("text/html"), &[]), None);
        assert_eq!(
            preferred_media_type(Some("text/html"), &["not a type", "text/html"]),
            Some("text/html")
        );
    }

    #[test]
    fn the_header_is_every_accept_line_read_as_latin1() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(accept_header(&HeaderMap::new()), None);

        // Node joins repeated Accept lines with ", " and reads each byte as one character,
        // as a raw request to its http server shows: "text/html;q=0.5, text/markdown", and
        // " text/markdown" for the byte 0xa0 before the type.
        let mut headers = HeaderMap::new();
        headers.append(header::ACCEPT, HeaderValue::from_static("text/html;q=0.5"));
        headers.append(header::ACCEPT, HeaderValue::from_static("text/markdown"));
        assert_eq!(
            accept_header(&headers).as_deref(),
            Some("text/html;q=0.5, text/markdown")
        );

        let mut latin1 = HeaderMap::new();
        latin1.insert(
            header::ACCEPT,
            HeaderValue::from_bytes(b"\xa0text/markdown")?,
        );
        let accept = accept_header(&latin1);
        assert_eq!(accept.as_deref(), Some("\u{A0}text/markdown"));
        assert_eq!(
            preferred_media_type(accept.as_deref(), &HTML_OR_MARKDOWN),
            Some("text/markdown")
        );
        Ok(())
    }

    #[test]
    fn accept_header_caps_length_and_splits_unquoted_in_linear_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Oversized Accept header is ignored without allocating or scanning.
        let oversized_str = format!("text/markdown, {}", "a,".repeat(MAX_ACCEPT_HEADER_BYTES));
        assert_eq!(
            preferred_media_type(Some(&oversized_str), &HTML_OR_MARKDOWN),
            None
        );

        let mut headers = HeaderMap::new();
        headers.append(
            header::ACCEPT,
            HeaderValue::from_str(&"a".repeat(MAX_ACCEPT_HEADER_BYTES + 1))?,
        );
        assert_eq!(accept_header(&headers), None);

        // Pathological unclosed quote + thousands of commas/semicolons finishes in linear time.
        let pathological = format!("text/html;p=\"{}", ",".repeat(50_000));
        let start = std::time::Instant::now();
        let parts = split_unquoted(&pathological, ',');
        assert_eq!(parts.len(), 1);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "split_unquoted took {:?}",
            start.elapsed()
        );
        Ok(())
    }
}
