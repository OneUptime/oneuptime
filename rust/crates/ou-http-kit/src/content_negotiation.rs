//! Shared RFC 9110 content negotiation (`Accept-Encoding`) and conditional
//! entity-tag (`ETag` / `If-None-Match`) helpers.
//!
//! Consolidated across `ou-frontend-host`, `ou-codegen`, and `ou-home` so every
//! HTTP surface applies identical q-weight parsing (honoring `q=0` refusals,
//! `x-gzip`, `*`, and `identity`), distinct content-coded strong ETags
//! (RFC 9110 §8.8.3.3), and weak `If-None-Match` matching (RFC 9110 §13.1.2).

use http::{header, HeaderMap};
use std::collections::HashMap;

/// Supported precompressed sibling encodings in preference order (`br` > `gzip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrecompressedEncoding {
    /// Brotli (`.br`).
    Brotli,
    /// Gzip (`.gz`).
    Gzip,
}

impl PrecompressedEncoding {
    /// HTTP `Content-Encoding` header value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }

    /// File suffix written beside an asset on disk.
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Brotli => ".br",
            Self::Gzip => ".gz",
        }
    }
}

/// Parses an `Accept-Encoding` header value according to RFC 9110 q-weights:
/// - `br` beats `gzip` on equal weights,
/// - `x-gzip` maps to `gzip`,
/// - honors `*` wildcard, `identity`, and `q=0` refusals,
/// - rejects non-finite weights (`NaN`, `1e999`) and bare `q` parameters as `0.0`.
pub fn accepted_encodings(accept_encoding: Option<&str>) -> Vec<PrecompressedEncoding> {
    let header_val = accept_encoding.unwrap_or("");
    let mut weights: HashMap<String, f64> = HashMap::new();

    for part in header_val.split(',') {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or("").trim().to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut weight = 1.0_f64;
        for param in pieces {
            let mut key_value = param.split('=');
            if !key_value
                .next()
                .is_some_and(|key| key.trim().eq_ignore_ascii_case("q"))
            {
                continue;
            }
            let parsed = key_value
                .next()
                .unwrap_or("")
                .trim()
                .parse::<f64>()
                .unwrap_or(0.0);
            weight = if parsed.is_finite() {
                parsed.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        let canonical = if name == "x-gzip" {
            "gzip".to_string()
        } else {
            name
        };
        let entry = weights.entry(canonical).or_insert(0.0);
        if weight > *entry {
            *entry = weight;
        }
    }

    let wildcard = weights.get("*").copied().unwrap_or(0.0);
    let identity = weights.get("identity").copied();
    let weight_of = |enc: &str| -> f64 { weights.get(enc).copied().unwrap_or(wildcard) };

    let mut candidates = [
        (PrecompressedEncoding::Brotli, weight_of("br"), 0usize),
        (PrecompressedEncoding::Gzip, weight_of("gzip"), 1usize),
    ]
    .into_iter()
    .filter(|&(_, q, _)| q > 0.0 && identity.is_none_or(|id_q| q >= id_q))
    .collect::<Vec<_>>();

    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    candidates.into_iter().map(|(enc, _, _)| enc).collect()
}

/// Extracts and joins all `Accept-Encoding` header values (RFC 9110 §5.3) and
/// returns the accepted precompressed encodings in preference order.
pub fn accepted_encodings_from_headers(headers: &HeaderMap) -> Vec<PrecompressedEncoding> {
    let joined = join_header_values(headers, header::ACCEPT_ENCODING);
    if joined.is_empty() {
        Vec::new()
    } else {
        accepted_encodings(Some(&joined))
    }
}

/// Returns `true` when `headers`'s `Accept-Encoding` permits `gzip` (or `x-gzip` / `*`)
/// with a positive q-weight not beaten by `identity`.
pub fn accepts_gzip(headers: &HeaderMap) -> bool {
    accepted_encodings_from_headers(headers).contains(&PrecompressedEncoding::Gzip)
}

/// Formats a quoted strong ETag distinct between identity and gzip-encoded
/// representations (RFC 9110 §8.8.3.3): `"{hash}"` vs `"{hash}-gzip"`.
pub fn etag_for_encoding(hash: &str, gzipped: bool) -> String {
    if gzipped {
        format!("\"{hash}-gzip\"")
    } else {
        format!("\"{hash}\"")
    }
}

/// Returns `true` if `headers`'s `If-None-Match` matches `etag` under RFC 9110 §13.1.2
/// weak comparison (matching Express `fresh` semantics):
/// - joins repeated `If-None-Match` header lines with `", "`,
/// - accepts `"*"` as the whole header (not embedded in a list),
/// - splits comma-separated entity tags trimming ASCII spaces only,
/// - compares opaque tags weakly (stripping a leading `"W/"` on either side).
pub fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let wanted = strip_weak_prefix(etag.trim_matches(' '));
    if wanted.is_empty() {
        return false;
    }
    let none_match = join_header_values(headers, header::IF_NONE_MATCH);
    if none_match.is_empty() {
        return false;
    }
    if none_match.trim_matches(' ') == "*" {
        return true;
    }
    none_match
        .split(',')
        .map(|item| strip_weak_prefix(item.trim_matches(' ')))
        .any(|candidate| !candidate.is_empty() && candidate == wanted)
}

fn strip_weak_prefix(tag: &str) -> &str {
    tag.strip_prefix("W/").unwrap_or(tag)
}

fn join_header_values(headers: &HeaderMap, name: header::HeaderName) -> String {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn accept_encoding_honors_q_weights_refusals_wildcards_and_aliases() {
        assert!(accepted_encodings(None).is_empty());
        assert!(accepted_encodings(Some("")).is_empty());
        assert!(accepted_encodings(Some("br;q=0, gzip;q=0")).is_empty());
        assert!(accepted_encodings(Some("br;q=0, identity")).is_empty());
        assert!(accepted_encodings(Some("x-breeze, not-gzip")).is_empty());
        assert!(accepted_encodings(Some("gzip;q")).is_empty());
        assert!(accepted_encodings(Some("gzip;q=NaN")).is_empty());
        assert!(accepted_encodings(Some("gzip;q=1e999")).is_empty());
        assert!(accepted_encodings(Some("br;q=0.5, identity;q=0.8")).is_empty());

        assert_eq!(
            accepted_encodings(Some("gzip, br")),
            vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
        );
        assert_eq!(
            accepted_encodings(Some("gzip;q=0.8, br;q=0.5")),
            vec![PrecompressedEncoding::Gzip, PrecompressedEncoding::Brotli]
        );
        assert_eq!(
            accepted_encodings(Some("x-gzip")),
            vec![PrecompressedEncoding::Gzip]
        );
        assert_eq!(
            accepted_encodings(Some("*")),
            vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
        );
        assert_eq!(
            accepted_encodings(Some("br;q=0, *")),
            vec![PrecompressedEncoding::Gzip]
        );
        assert_eq!(
            accepted_encodings(Some("br;q=0.5=1, gzip;q=0.4")),
            vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
        );
        assert_eq!(
            accepted_encodings(Some("gzip;level=1")),
            vec![PrecompressedEncoding::Gzip]
        );

        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip;q=0"),
        );
        assert!(!accepts_gzip(&hdrs));

        let mut hdrs = HeaderMap::new();
        hdrs.append(header::ACCEPT_ENCODING, HeaderValue::from_static("deflate"));
        hdrs.append(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("x-gzip;q=0.7"),
        );
        assert!(accepts_gzip(&hdrs));
    }

    #[test]
    fn etag_and_if_none_match_handle_strong_weak_lists_wildcards_and_encoding_distinction() {
        let raw_etag = etag_for_encoding("deadbeef", false);
        let gz_etag = etag_for_encoding("deadbeef", true);
        assert_eq!(raw_etag, "\"deadbeef\"");
        assert_eq!(gz_etag, "\"deadbeef-gzip\"");
        assert_ne!(raw_etag, gz_etag);

        let mut hdrs = HeaderMap::new();
        assert!(!if_none_match_matches(&hdrs, &raw_etag));
        assert!(!if_none_match_matches(&hdrs, ""));

        hdrs.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"other\", W/\"deadbeef\", \"cafe\""),
        );
        assert!(if_none_match_matches(&hdrs, &raw_etag));
        assert!(if_none_match_matches(&hdrs, "W/\"deadbeef\""));
        assert!(!if_none_match_matches(&hdrs, &gz_etag));

        let mut star = HeaderMap::new();
        star.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match_matches(&star, &raw_etag));

        let mut star_in_list = HeaderMap::new();
        star_in_list.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"other\", *"),
        );
        assert!(!if_none_match_matches(&star_in_list, &raw_etag));

        let mut tabbed = HeaderMap::new();
        tabbed.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"other\",\t\"deadbeef\""),
        );
        assert!(!if_none_match_matches(&tabbed, &raw_etag));

        let mut multi = HeaderMap::new();
        multi.append(header::IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
        multi.append(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"deadbeef-gzip\""),
        );
        assert!(if_none_match_matches(&multi, &gz_etag));

        assert_eq!(PrecompressedEncoding::Brotli.as_str(), "br");
        assert_eq!(PrecompressedEncoding::Gzip.as_str(), "gzip");
        assert_eq!(PrecompressedEncoding::Brotli.suffix(), ".br");
        assert_eq!(PrecompressedEncoding::Gzip.suffix(), ".gz");
        assert!(accepted_encodings_from_headers(&HeaderMap::new()).is_empty());
    }
}
