//! Port of `Common/Server/Utils/AnalyticsDatabase/UrlScrubberSql.ts` for the
//! pre-17.0.0 ClickHouse address-scrubbing data migrations
//! (`ScrubProductAnalyticsAddresses`, `ScrubSessionReplayAddresses`).

use std::fmt::Write;

/// JavaScript `\s` whitespace code points beyond RE2's ASCII `\t \n \f \r` and
/// space: `\v` (`0x0B`) plus all Unicode space separators and BOM.
const JAVASCRIPT_ONLY_SPACES: &[u32] = &[
    0x0b, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
    0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff,
];

/// Lead bytes of UTF-8 code points beyond U+FFFF.
const BEYOND_BMP_LEAD_BYTES: &str = "['\\xF0', '\\xF1', '\\xF2', '\\xF3', '\\xF4']";

/// ASCII whitespace JavaScript's `\s` names, as ClickHouse string literal escapes.
const ASCII_SPACES: &str = " \\t\\n\\x0B\\f\\r";

/// Identifier path segment shapes other than email: UUID, 24-hex ObjectId,
/// 9+ digits, base64/base64url 32+ token (with up to two `=` padding), or JWT.
pub(crate) const IDENTIFIER_SEGMENT_PATTERN: &str = "^(?:[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}|[0-9A-Fa-f]{24}|[0-9]{9,}|[A-Za-z0-9_+/-]{32,}={0,2}|eyJ[A-Za-z0-9_-]{8,}(?:[.][A-Za-z0-9_-]*){1,4})$";

fn utf8_literal(code_point: u32) -> String {
    let Some(ch) = char::from_u32(code_point) else {
        return "''".to_string();
    };
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    let mut out = String::with_capacity(encoded.len() * 4 + 2);
    out.push('\'');
    for b in encoded.as_bytes() {
        let _ = write!(&mut out, "\\x{b:02X}");
    }
    out.push('\'');
    out
}

fn javascript_only_space_literals() -> String {
    let parts: Vec<String> = JAVASCRIPT_ONLY_SPACES
        .iter()
        .map(|&cp| utf8_literal(cp))
        .collect();
    format!("[{}]", parts.join(", "))
}

pub(crate) fn email_segment_pattern() -> String {
    let email_char = format!("[^@/{ASCII_SPACES}]");
    format!("^{email_char}{{1,64}}@{email_char}{{1,253}}[.]{email_char}{{1,63}}$")
}

fn decode_throws_sql(text: &str) -> String {
    format!(
        "(match({text}, '%[0-9A-Fa-f]?([^0-9A-Fa-f]|$)') OR NOT isValidUTF8(decodeURLComponent({text})))"
    )
}

pub(crate) fn decoded_segment_sql(text: &str) -> String {
    format!(
        "if({}, {text}, decodeURLComponent({text}))",
        decode_throws_sql(text)
    )
}

fn decoded_first_sql(segment: &str) -> String {
    format!(
        "if({}, if(length({segment}) = lengthUTF8({segment}), {segment}, ''), decodeURLComponent({segment}))",
        decode_throws_sql(segment)
    )
}

fn is_identifier_text_sql(decoded: &str) -> String {
    format!(
        "(match({decoded}, '{IDENTIFIER_SEGMENT_PATTERN}') OR (match({decoded}, '{}') AND NOT multiSearchAny({decoded}, {}) AND NOT multiSearchAny({decoded}, {BEYOND_BMP_LEAD_BYTES})))",
        email_segment_pattern(),
        javascript_only_space_literals(),
    )
}

pub(crate) fn is_identifier_segment_sql(segment: &str) -> String {
    format!(
        "arrayExists(paDecoded -> {}, arrayMap(paOnce -> [paOnce, {}], [{}])[1])",
        is_identifier_text_sql("paDecoded"),
        decoded_segment_sql("paOnce"),
        decoded_first_sql(segment),
    )
}

pub(crate) fn has_identifier_segment_sql(path: &str) -> String {
    format!(
        "arrayExists(paSegment -> {}, splitByChar('/', {path}))",
        is_identifier_segment_sql("paSegment"),
    )
}

pub(crate) fn redacted_path_sql(path: &str) -> String {
    format!(
        "arrayStringConcat(arrayMap(paSegment -> if({}, '[redacted]', paSegment), splitByChar('/', {path})), '/')",
        is_identifier_segment_sql("paSegment"),
    )
}

struct AddressParts {
    origin: &'static str,
    path: &'static str,
    query: String,
    has_fragment: &'static str,
    fragment: &'static str,
    route_mark: &'static str,
    route: &'static str,
}

fn address_parts_sql(address: &str, use_parts: impl FnOnce(&AddressParts) -> String) -> String {
    let path = "splitByRegexp('[?#]', paRest)[1]";
    let parts = AddressParts {
        origin: "paOrigin",
        path,
        query: format!("splitByChar('#', substring(paRest, length({path}) + 1))[1]"),
        has_fragment: "(position(paRest, '#') > 0)",
        fragment: "paFragment",
        route_mark: "multiIf(startsWith(paFragment, '/'), '#', startsWith(paFragment, '!/'), '#!', '')",
        route: "splitByChar('?', multiIf(startsWith(paFragment, '/'), paFragment, startsWith(paFragment, '!/'), substring(paFragment, 2), ''))[1]",
    };
    let rendered = use_parts(&parts);
    format!(
        "arrayMap(paOrigin -> arrayMap(paRest -> arrayMap(paFragment -> {rendered}, [if(position(paRest, '#') > 0, substring(paRest, position(paRest, '#') + 1), '')])[1], [substring({address}, length(paOrigin) + 1)])[1], [extract({address}, '^((?:[A-Za-z][A-Za-z0-9+.-]*:)?//[^/?#]*)')])[1]"
    )
}

pub(crate) fn address_has_identifier_sql(address: &str) -> String {
    address_parts_sql(address, |parts| {
        format!(
            "({} OR {})",
            has_identifier_segment_sql(parts.path),
            has_identifier_segment_sql(parts.route),
        )
    })
}

pub(crate) fn redacted_address_sql(address: &str) -> String {
    address_parts_sql(address, |parts| {
        format!(
            "concat({}, {}, {}, if({}, if({} = '', concat('#', {}), concat({}, {}, substring({}, length({}) + length({})))), ''))",
            parts.origin,
            redacted_path_sql(parts.path),
            parts.query,
            parts.has_fragment,
            parts.route_mark,
            parts.fragment,
            parts.route_mark,
            redacted_path_sql(parts.route),
            parts.fragment,
            parts.route_mark,
            parts.route,
        )
    })
}

pub(crate) fn scrubbed_address_sql(address: &str) -> String {
    address_parts_sql(address, |parts| {
        format!(
            "concat(replaceRegexpOne({}, '//.*@', '//'), {}, if({} = '', '', concat({}, {})))",
            parts.origin,
            redacted_path_sql(parts.path),
            parts.route_mark,
            parts.route_mark,
            redacted_path_sql(parts.route),
        )
    })
}

pub(crate) fn scrubbed_property_value_sql(value: &str) -> String {
    format!(
        "arrayMap(paTrimmed -> if(match(paTrimmed, '^(?:[Hh][Tt][Tt][Pp][Ss]?://|/)[^{ASCII_SPACES}]*$') AND NOT multiSearchAny({value}, {}), {}, {value}), [trim(BOTH '{ASCII_SPACES}' FROM {value})])[1]",
        javascript_only_space_literals(),
        scrubbed_address_sql("paTrimmed"),
    )
}

pub(crate) fn map_has_unscrubbed_address_sql(column: &str) -> String {
    format!(
        "arrayExists(paValue -> {} != paValue, mapValues({column}))",
        scrubbed_property_value_sql("paValue"),
    )
}

pub(crate) fn scrubbed_map_sql(column: &str) -> String {
    format!(
        "mapApply((paKey, paValue) -> (paKey, {}), {column})",
        scrubbed_property_value_sql("paValue"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_scrubber_sql_contains_expected_patterns_and_space_literals() {
        let literals = javascript_only_space_literals();
        assert!(literals.contains("'\\x0B'"));
        assert!(literals.contains("'\\xC2\\xA0'"));
        assert!(literals.contains("'\\xEF\\xBB\\xBF'"));

        let red = redacted_address_sql("entryUrl");
        assert!(red.contains("'[redacted]'"));
        assert!(red.contains("decodeURLComponent"));
        assert!(red.contains("isValidUTF8"));

        let map_sql = scrubbed_map_sql("properties");
        assert!(map_sql.starts_with("mapApply((paKey, paValue) -> (paKey, "));
        assert!(map_sql.contains("replaceRegexpOne(paOrigin, '//.*@', '//')"));
        assert!(map_sql.contains("^[^@/"));
    }
}
