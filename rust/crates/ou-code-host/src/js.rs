//! What Node's code gets from JavaScript when it reads text, and which this crate reads text
//! the same way with.

/// JavaScript's white space and line terminators, as `String.prototype.trim` and `\s` read
/// them.
pub(crate) fn is_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `text.trim()`.
pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text.length`: how many UTF-16 code units JavaScript counts in it.
pub(crate) fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
#[cfg(feature = "server")]
const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `encodeURIComponent(value)`: a name as one segment of a path.
#[cfg(feature = "server")]
pub(crate) fn encode_uri_component(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// `decodeURIComponent(value)`, or `None` where JavaScript throws: an escape that is not
/// one, or bytes that are not UTF-8.
#[cfg(feature = "server")]
pub(crate) fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let well_formed = bytes.iter().enumerate().all(|(index, byte)| {
        *byte != b'%'
            || (bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit))
    });
    if !well_formed {
        return None;
    }
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_trimmed_as_javascript_trims_it() {
        assert_eq!(trim("\u{feff}\u{a0} id \u{3000}\n"), "id");
        // NEL is no white space to JavaScript.
        assert_eq!(trim("\u{85}id\u{85}"), "\u{85}id\u{85}");
        assert!(is_space('\u{2028}'));
        assert!(!is_space('x'));
    }

    #[test]
    fn text_is_counted_as_javascript_counts_it() {
        assert_eq!(length("abc"), 3);
        // One code point past the Basic Multilingual Plane is two code units.
        assert_eq!(length("\u{1f600}"), 2);
    }

    #[cfg(feature = "server")]
    #[test]
    fn components_are_encoded_and_decoded_as_javascript_does() {
        assert_eq!(encode_uri_component("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
        assert_eq!(decode_uri_component("a%20b").as_deref(), Some("a b"));
        assert_eq!(decode_uri_component("%zz"), None);
        assert_eq!(decode_uri_component("%E0%A4%A"), None);
        assert_eq!(decode_uri_component("%ff"), None);
    }
}
