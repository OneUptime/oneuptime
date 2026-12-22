//! URI component percent-encoding matching JavaScript `encodeURIComponent`.

/// Percent-encodes `input` using JavaScript `encodeURIComponent` rules:
/// ASCII letters, digits, and `- _ . ! ~ * ' ( )` are left unescaped; every
/// other UTF-8 byte is encoded as uppercase `%XX`.
#[must_use]
pub fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::encode_uri_component;

    #[test]
    fn preserves_js_encode_uri_component_unreserved_set() {
        let unreserved = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
        assert_eq!(encode_uri_component(unreserved), unreserved);
        assert_eq!(encode_uri_component(""), "");
    }

    #[test]
    fn encodes_reserved_punctuation_spaces_and_utf8_bytes_uppercase() {
        assert_eq!(
            encode_uri_component("a b/c?d=e&f#g+h:i@j%k"),
            "a%20b%2Fc%3Fd%3De%26f%23g%2Bh%3Ai%40j%25k"
        );
        assert_eq!(
            encode_uri_component("../admin/user@example.com"),
            "..%2Fadmin%2Fuser%40example.com"
        );
        assert_eq!(encode_uri_component("a+b=c:d@é"), "a%2Bb%3Dc%3Ad%40%C3%A9");
        assert_eq!(encode_uri_component("🛡️"), "%F0%9F%9B%A1%EF%B8%8F");
    }
}
