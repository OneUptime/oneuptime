//! Text read the way Node reads it, for answers that must match the Node services.

/// JavaScript's `\s`, and what `String.prototype.trim` takes off: Unicode's spaces
/// and line breaks and the byte-order mark, but not U+0085, which Rust's
/// `char::is_whitespace` counts.
pub(crate) fn is_javascript_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_javascript_space)
}

/// `ObjectID.isValidUUID` (`Types/ObjectID.ts`): the hyphenated form only, hex
/// digits in any case. `Uuid::parse_str` also takes the simple, braced and URN
/// forms, which Node refuses.
pub(crate) fn is_hyphenated_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// `Number.MAX_SAFE_INTEGER`, the largest whole number a JavaScript number holds
/// exactly.
pub(crate) const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// `Number(text)` when `Number.isSafeInteger` takes it, as
/// `parseNumberEnvVar(name, default, { isInteger: true })` keeps it: decimal
/// digits with an optional sign, fraction and exponent, or `0x`, `0o` or `0b`
/// digits, with JavaScript's spaces around them, whose value is a whole number
/// within `Number.MAX_SAFE_INTEGER` of 0 (`-0` is 0). `None` for anything else,
/// blank text included, which that parser answers with its default.
pub(crate) fn js_safe_integer(text: &str) -> Option<i64> {
    let text = js_trim(text);
    let radix = match text.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    let value = match radix {
        Some(radix) => {
            let digits = &text[2..];
            if !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            i64::from_str_radix(digits, radix).ok()?
        }
        None => {
            // Rust's float grammar is JavaScript's StrDecimalLiteral for every finite
            // value; the infinities and NaN it also reads are refused below.
            let number: f64 = text.parse().ok()?;
            if number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            number as i64
        }
    };
    (value.unsigned_abs() <= MAX_SAFE_INTEGER).then_some(value)
}
