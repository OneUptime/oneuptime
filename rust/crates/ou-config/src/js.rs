//! Strings as JavaScript reads them, for values the Node release reads:
//! what `String.prototype.trim` takes away, lengths and cuts in UTF-16
//! code units, which `length` and `substring` count, and numbers as
//! `Number(text)` reads them and `String(number)` writes them.

/// Whether `ch` is white space to JavaScript: what `trim` takes away, and
/// what `\s` matches in a regular expression.
pub const fn is_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Whether a UTF-16 code unit `unit` is white space to JavaScript (all 25
/// ECMAScript WhiteSpace and LineTerminator code points lie in the BMP).
pub const fn is_whitespace_utf16(unit: u16) -> bool {
    match char::from_u32(unit as u32) {
        Some(ch) => is_whitespace(ch),
        None => false,
    }
}

/// Whether `ch` ends a line to JavaScript: what the `.` of a regular
/// expression does not match.
pub const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

/// `text.trimStart()`.
pub fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_whitespace)
}

/// `text.trimEnd()`.
pub fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_whitespace)
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max)`, never splitting a surrogate pair (returns a borrowed slice).
pub fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            return &text[..index];
        }
        units += width;
    }
    text
}

/// `text.substring(0, max)`, as the Node release writes it to PostgreSQL: a
/// character the cut splits in two leaves its first half, which Node writes
/// as U+FFFD.
pub fn substring(text: &str, max: usize) -> String {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            let mut cut = text[..index].to_string();
            if units < max {
                cut.push('\u{fffd}');
            }
            return cut;
        }
        units += width;
    }
    text.to_string()
}

/// JavaScript's `Number(text)`: the text without its surrounding white
/// space read as a decimal (`1e3`, `.5`, `-2`), `Infinity`, or an unsigned
/// `0x` / `0o` / `0b` literal; empty text is `0`, anything else `NaN`.
pub fn number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    if let Some(value) = radix_literal(text) {
        return value;
    }
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }
    unsigned
        .parse::<f64>()
        .map(|value| sign * value)
        .unwrap_or(f64::NAN)
}

/// `0x1f`, `0o17`, `0b101`: `None` when the text is not one, and `NaN` when
/// it starts like one but has a digit its base does not.
fn radix_literal(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'0' {
        return None;
    }
    let radix: u32 = match bytes[1] {
        b'x' | b'X' => 16,
        b'o' | b'O' => 8,
        b'b' | b'B' => 2,
        _ => return None,
    };
    let digits = &text[2..];
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let bits = radix.trailing_zeros();
    let mut kept: u128 = 0;
    let mut dropped: i32 = 0;
    let mut sticky = false;
    for ch in digits.chars() {
        let Some(digit) = ch.to_digit(radix) else {
            return Some(f64::NAN);
        };
        if kept >> (128 - bits) == 0 {
            kept = (kept << bits) | u128::from(digit);
        } else {
            sticky |= digit != 0;
            dropped = dropped.saturating_add(bits as i32);
        }
    }
    Some((kept | u128::from(sticky)) as f64 * 2f64.powi(dropped))
}

/// `StrUnsignedDecimalLiteral`: digits with an optional fraction (at least
/// one digit in all), then an optional exponent.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

/// JavaScript's `parseInt(text, radix)`: strips leading JavaScript white space,
/// reads an optional `+` or `-`, auto-detects `0x`/`0X` hex when `radix` is
/// `None` or `Some(0)` (and strips `0x`/`0X` when `radix` is `Some(16)`), and
/// parses the longest valid prefix in `radix` (`2..=36`). Returns `NaN` when
/// `radix` is out of range or no valid leading digit is present.
pub fn parse_int(text: &str, radix: Option<u32>) -> f64 {
    let trimmed = trim_start(text);
    let (sign, rest) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1.0, &trimmed[1..]),
        Some(b'+') => (1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };
    let (radix, rest) = match radix {
        None | Some(0) => {
            if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                (16, hex)
            } else {
                (10, rest)
            }
        }
        Some(16) => {
            let stripped = rest
                .strip_prefix("0x")
                .or_else(|| rest.strip_prefix("0X"))
                .unwrap_or(rest);
            (16, stripped)
        }
        Some(r) if (2..=36).contains(&r) => (r, rest),
        Some(_) => return f64::NAN,
    };
    let digit_end = rest
        .bytes()
        .take_while(|&b| char::from(b).is_digit(radix))
        .count();
    if digit_end == 0 {
        return f64::NAN;
    }
    let digits = &rest[..digit_end];
    if radix == 10 {
        return digits
            .parse::<f64>()
            .map(|value| sign * value)
            .unwrap_or(f64::NAN);
    }
    let mut value = 0.0f64;
    for ch in digits.chars() {
        if let Some(digit) = ch.to_digit(radix) {
            value = value * f64::from(radix) + f64::from(digit);
        }
    }
    sign * value
}

/// JavaScript's `parseInt(text, 10)` returning a saturating `i64` (`None` for `NaN`).
pub fn parse_int_i64(text: &str) -> Option<i64> {
    let trimmed = trim_start(text);
    let (negative, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let magnitude = unsigned[..end].parse::<i64>().unwrap_or(i64::MAX);
    Some(if negative { -magnitude } else { magnitude })
}

/// JavaScript's `Number.parseFloat(text)`: skips leading JavaScript white space,
/// then parses the longest leading decimal literal or `Infinity` prefix; returns
/// `NaN` when the text does not start with one.
pub fn parse_float(text: &str) -> f64 {
    let trimmed = trim_start(text);
    let bytes = trimmed.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    if trimmed[end..].starts_with("Infinity") {
        return if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let count_digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let whole = count_digits(end);
    end += whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = count_digits(end + 1);
        if whole > 0 || fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole == 0 && fraction == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut at = end + 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let exponent = count_digits(at);
        if exponent > 0 {
            end = at + exponent;
        }
    }
    trimmed[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// JavaScript's `String(value)` for a JSON value (`Array.prototype.join(",")` for arrays,
/// `"[object Object]"` for objects, [`number_to_string`] for numbers).
pub fn value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        serde_json::Value::Number(n) => number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::Null => String::new(),
                other => value_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        serde_json::Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JavaScript's `Number.isSafeInteger(value)`: a whole number no float
/// rounds, from -(2^53 - 1) to 2^53 - 1.
pub fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// JavaScript's `JSON.stringify` encoding of an `f64` as a `serde_json::Value`:
/// finite numbers serialize as JSON numbers (whole `i64` values without a `.0`
/// tail, `-0.0` normalized to `0`), and `NaN` / `±Infinity` serialize as `null`.
pub fn json_number(value: f64) -> serde_json::Value {
    if !value.is_finite() {
        return serde_json::Value::Null;
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    // Below 2^63 a whole number is an `i64` to the digit.
    if normalized.fract() == 0.0 && normalized.abs() < 9_223_372_036_854_775_808.0 {
        return serde_json::Value::Number(serde_json::Number::from(normalized as i64));
    }
    serde_json::Number::from_f64(normalized)
        .map_or(serde_json::Value::Null, serde_json::Value::Number)
}

/// `Buffer.from(text, "base64")`: base64 of either alphabet up to the first `=`, every other
/// character (a line break, a blank) skipped, the bits left over at its end dropped.
pub fn base64_bytes(text: &str) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    for c in text.bytes().take_while(|&c| c != b'=') {
        let sextet = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        bits = (bits << 6 | u32::from(sextet)) & 0xFFFF;
        held += 6;
        if held >= 8 {
            held -= 8;
            decoded.push((bits >> held).to_le_bytes()[0]);
        }
    }
    decoded
}

/// JavaScript's `Boolean(value)` for a JSON value.
pub fn truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

/// The shortest digits that read back as `value`, which is above 0, in exponent form (`1.5e-7`).
/// Of two such numbers that are as close to it, JavaScript takes the even one, and Rust's `{:e}`
/// the upper one.
fn shortest_digits(value: f64) -> String {
    let shortest = format!("{value:e}");
    let digits = shortest
        .bytes()
        .take_while(|byte| *byte != b'e')
        .filter(u8::is_ascii_digit)
        .count();
    // So few digits are never two numbers that read back as one.
    if digits <= f64::DIGITS as usize {
        return shortest;
    }
    // Rounded to so many digits, a tie goes to the even one.
    let closest = format!("{value:.*e}", digits - 1);
    if closest.parse() == Ok(value) {
        closest
    } else {
        shortest
    }
}

/// JavaScript's `String(number)`: `NaN`, `Infinity`, an integer without a
/// fraction, and the shortest digits that read back as the same number, in
/// exponent form below `1e-6` and from `1e21`.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let scientific = shortest_digits(value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent_sign = if n - 1 < 0 { "-" } else { "+" };
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() {
            format!("{first}e{exponent_sign}{}", (n - 1).abs())
        } else {
            format!("{first}.{rest}e{exponent_sign}{}", (n - 1).abs())
        }
    };
    format!("{sign}{body}")
}

/// The longest address `Email.isValid` (`Common/Types/Email.ts`) takes
/// (`MAX_EMAIL_ADDRESS_LENGTH`, RFC 5321).
pub const MAX_EMAIL_ADDRESS_LENGTH: usize = 254;

/// Whether `value` as-is (with no trimming) is one email address, as Node's
/// `Email.isValid` (`ONE_EMAIL_ADDRESS`, `Common/Types/Email.ts`) reads one:
/// an RFC 5322 dot-atom or quoted local part, `@`, and dotted labels or a
/// bracketed literal, at most [`MAX_EMAIL_ADDRESS_LENGTH`] UTF-16 code units,
/// all ASCII.
pub fn is_valid_email_strict(value: &str) -> bool {
    if value.is_empty() || utf16_len(value) > MAX_EMAIL_ADDRESS_LENGTH {
        return false;
    }
    // A quoted local part may hold an "@"; the domain never does.
    let Some((local, domain)) = value.rsplit_once('@') else {
        return false;
    };
    is_email_local_part(local) && is_email_domain(domain)
}

/// Whether `raw`, trimmed with JavaScript's `String.prototype.trim` ([`trim`]),
/// is one email address ([`is_valid_email_strict`]).
///
/// Unlike Rust's `str::trim`, JavaScript's `trim` removes U+FEFF (BOM) and
/// does not remove U+0085 (NEL).
pub fn is_valid_email(raw: &str) -> bool {
    is_valid_email_strict(trim(raw))
}

/// Whether `id` is a canonical hyphenated 8-4-4-4-12 UUID in either case
/// (`ObjectID.isValidUUID`): refuses braced (`{...}`), URN (`urn:uuid:...`),
/// and compact 32-character forms.
pub fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn is_email_local_part(local: &str) -> bool {
    let Some(quoted) = local.strip_prefix('"') else {
        return local.split('.').all(|atom| {
            !atom.is_empty()
                && atom
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&b))
        });
    };
    let Some(inner) = quoted.strip_suffix('"') else {
        return false;
    };
    let mut bytes = inner.bytes();
    while let Some(b) = bytes.next() {
        let allowed = match b {
            b'\\' => matches!(bytes.next(), Some(0x01..=0x09 | 0x0b | 0x0c | 0x0e..=0x7f)),
            _ => {
                matches!(
                    b,
                    0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x21 | 0x23..=0x5b | 0x5d..=0x7f
                )
            }
        };
        if !allowed {
            return false;
        }
    }
    true
}

fn is_email_domain(domain: &str) -> bool {
    if let Some(literal) = domain.strip_prefix('[') {
        return literal.strip_suffix(']').is_some_and(|inner| {
            (1..=64).contains(&inner.len())
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
        });
    }
    domain.contains('.')
        && domain.split('.').all(|label| {
            label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && label
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .last()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_read_however_it_is_written() {
        for written in ["QUJDRA==", "QUJDRA", " QU\tJD\r\nRA= =", "QUJDRA==QUJD"] {
            assert_eq!(base64_bytes(written), b"ABCD", "{written:?}");
        }
        assert_eq!(base64_bytes("+/8"), [0xfb, 0xff]);
        assert_eq!(base64_bytes("-_8"), [0xfb, 0xff]);
        // A last character alone holds no whole byte.
        assert_eq!(base64_bytes("QUJDR"), b"ABC");
        assert!(base64_bytes("=").is_empty());
    }

    #[test]
    fn numbers_are_read_as_number_reads_them() {
        assert_eq!(number(" 42 "), 42.0);
        assert_eq!(number("-0010"), -10.0);
        assert_eq!(number("+5"), 5.0);
        assert_eq!(number("1e3"), 1000.0);
        assert_eq!(number(".5"), 0.5);
        assert_eq!(number("5."), 5.0);
        assert_eq!(number("0x1f"), 31.0);
        assert_eq!(number("0b101"), 5.0);
        assert_eq!(number("0o17"), 15.0);
        assert_eq!(number(""), 0.0);
        assert_eq!(number("-Infinity"), f64::NEG_INFINITY);
        for not_a_number in [
            "1_000", "12px", "0x", "0x1g", "-0x10", "e3", ".", "1e", "inf", "-inf", "+inf",
            "infinity", "NaN", "nan", "+NaN", "-NaN",
        ] {
            assert!(number(not_a_number).is_nan(), "{not_a_number}");
        }
    }

    #[test]
    fn parse_int_matches_ecmascript() {
        assert_eq!(parse_int(" 42px", Some(10)), 42.0);
        assert_eq!(parse_int("\u{feff}-0x10z", None), -16.0);
        assert_eq!(parse_int("0x10", Some(16)), 16.0);
        assert_eq!(parse_int("0x10", Some(10)), 0.0);
        assert_eq!(parse_int("010", None), 10.0);
        assert_eq!(parse_int("101", Some(2)), 5.0);
        assert_eq!(parse_int("-0", Some(10)).to_bits(), (-0.0f64).to_bits());
        assert!(parse_int("", Some(10)).is_nan());
        assert!(parse_int("abc", Some(10)).is_nan());
        assert!(parse_int("10", Some(1)).is_nan());
        assert!(parse_int("10", Some(37)).is_nan());
        assert!(parse_int("\u{85}10", Some(10)).is_nan());
        assert_eq!(parse_int("99999999999999999999", Some(10)), 1e20);

        assert_eq!(parse_int_i64("  \u{feff}-42px"), Some(-42));
        assert_eq!(parse_int_i64("99999999999999999999"), Some(i64::MAX));
        assert_eq!(parse_int_i64("\u{85}12"), None);
        assert_eq!(parse_int_i64("abc"), None);

        assert_eq!(parse_float(" \u{a0}0.25x"), 0.25);
        assert_eq!(parse_float("-.5e1"), -5.0);
        assert_eq!(parse_float("+Infinityx"), f64::INFINITY);
        assert_eq!(parse_float("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(parse_float("1e"), 1.0);
        assert!(parse_float("infinity").is_nan());
        assert!(parse_float("").is_nan());

        assert_eq!(utf16_prefix("ab😀c", 3), "ab");
        assert_eq!(utf16_prefix("ab😀c", 4), "ab😀");
        assert_eq!(
            value_to_string(&serde_json::json!([1, null, "a", [2, 3]])),
            "1,,a,2,3"
        );
        assert_eq!(
            value_to_string(&serde_json::json!({"a": 1})),
            "[object Object]"
        );
        assert_eq!(value_to_string(&serde_json::json!(1e21)), "1e+21");
        assert_eq!(
            value_to_string(&serde_json::json!(9_007_199_254_740_991_i64)),
            "9007199254740991"
        );
        assert_eq!(
            value_to_string(&serde_json::json!(9_007_199_254_740_993_i64)),
            "9007199254740992"
        );
        assert_eq!(
            value_to_string(&serde_json::json!(u64::MAX)),
            "18446744073709552000"
        );
        assert_eq!(
            value_to_string(&serde_json::json!(i64::MAX)),
            "9223372036854776000"
        );
        assert_eq!(
            value_to_string(&serde_json::json!(i64::MIN)),
            "-9223372036854776000"
        );
    }

    #[test]
    fn json_number_and_truthy_match_ecmascript() {
        assert_eq!(json_number(5.0), serde_json::json!(5));
        assert_eq!(json_number(-0.0), serde_json::json!(0));
        assert_eq!(json_number(-0.5), serde_json::json!(-0.5));
        assert_eq!(json_number(1e300), serde_json::json!(1e300));
        assert_eq!(
            json_number(9_007_199_254_740_992.0).to_string(),
            "9007199254740992"
        );
        assert_eq!(json_number(f64::NAN), serde_json::Value::Null);
        assert_eq!(json_number(f64::INFINITY), serde_json::Value::Null);
        assert_eq!(json_number(f64::NEG_INFINITY), serde_json::Value::Null);

        assert!(!truthy(&serde_json::json!(null)));
        assert!(!truthy(&serde_json::json!(false)));
        assert!(!truthy(&serde_json::json!(0)));
        assert!(!truthy(&serde_json::json!("")));
        assert!(truthy(&serde_json::json!(true)));
        assert!(truthy(&serde_json::json!(1)));
        assert!(truthy(&serde_json::json!("0")));
        assert!(truthy(&serde_json::json!([])));
        assert!(truthy(&serde_json::json!({})));
    }

    #[test]
    fn unicode_whitespace_table_matches_exact_ecmascript_25_code_points() {
        // Guards against Unicode table drift across the entire Unicode scalar range.
        const EXPECTED: &[char] = &[
            '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{00A0}',
            '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
            '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
            '\u{202F}', '\u{205F}', '\u{3000}', '\u{FEFF}',
        ];
        let matched: Vec<char> = ('\u{0}'..=char::MAX)
            .filter(|&ch| is_whitespace(ch))
            .collect();
        assert_eq!(matched, EXPECTED);
        assert_eq!(trim_start("\u{feff} a "), "a ");
        assert_eq!(trim_end(" a \u{feff}"), " a");
    }

    #[test]
    fn a_number_half_way_between_two_texts_ends_in_the_even_digit() {
        for (value, text) in [
            // 2.21363067626953125
            (290_145.0 / 131_072.0, "2.2136306762695312"),
            (964_595_762_081_444.0 + 0.25, "964595762081444.2"),
            (964_595_762_081_444.0 + 0.75, "964595762081444.8"),
            (123_456_789_012_345.0 + 0.625, "123456789012345.62"),
            (1_125_899_906_842_624.0 + 0.5, "1125899906842624.5"),
        ] {
            assert_eq!(number_to_string(value), text);
            assert_eq!(number_to_string(-value), format!("-{text}"));
        }
        // Whatever the digits, they are the number's.
        let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..50_000 {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            let value = f64::from_bits(bits);
            if value.is_finite() {
                assert_eq!(number_to_string(value).parse(), Ok(value), "{bits:x}");
            }
        }
    }

    #[test]
    fn numbers_are_written_as_string_writes_them() {
        assert_eq!(number_to_string(10.0), "10");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(1.5), "1.5");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(0.000_001), "0.000001");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(
            number_to_string(123_456_789_012_345_680_000.0),
            "123456789012345680000"
        );
        assert_eq!(number_to_string(-2.5e-8), "-2.5e-8");
        assert_eq!(number_to_string(5e-324), "5e-324");
        assert_eq!(number_to_string(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::INFINITY), "Infinity");
        assert!(is_safe_integer(9_007_199_254_740_991.0));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
        assert!(!is_safe_integer(1.5));
        assert!(is_safe_integer(-0.0));
    }

    #[test]
    fn trim_takes_away_what_javascript_takes_away() {
        assert_eq!(trim("\u{feff}\u{a0} value\t\u{3000}"), "value");
        // Not white space to JavaScript, though it is to Rust.
        assert_eq!(trim("\u{85}value\u{85}"), "\u{85}value\u{85}");
        assert_eq!(trim("   "), "");
        assert!(is_whitespace('\u{2005}'));
        assert!(!is_whitespace('x'));
        assert!(is_whitespace_utf16(b' ' as u16));
        assert!(is_whitespace_utf16(0xfeff));
        assert!(!is_whitespace_utf16(b'a' as u16));
        assert!(!is_whitespace_utf16(0xd800));
        assert_eq!(utf16_prefix("abc", 5), "abc");
        assert_eq!(utf16_prefix("a😀b", 2), "a");
        // Wide hex literal (> 128 bits) exercises radix sticky-bit & exponent shift.
        let wide_hex = format!("0x1{}1", "0".repeat(36));
        assert!(number(&wide_hex).is_finite() && number(&wide_hex) > 1e40);
        assert_eq!(number("1e+2"), 100.0);
        assert_eq!(number("1e-2"), 0.01);
        assert_eq!(parse_int("+42", Some(10)), 42.0);
        assert_eq!(parse_int("0X1f", Some(16)), 31.0);
        assert_eq!(parse_int("0X1f", None), 31.0);
        assert_eq!(parse_float("1.5e+2"), 150.0);
        assert_eq!(parse_float("1.5e-2"), 0.015);
        assert_eq!(parse_float("1."), 1.0);
        assert_eq!(value_to_string(&serde_json::Value::Null), "null");
        assert_eq!(value_to_string(&serde_json::Value::Bool(true)), "true");
        assert_eq!(value_to_string(&serde_json::Value::Bool(false)), "false");
        assert!(is_valid_email_strict(r#""a\"b"@example.com"#));
        assert!(!is_valid_email_strict("\"a\nb\"@example.com"));
        assert!(!is_valid_email_strict(r#""unclosed@example.com"#));
    }

    #[test]
    fn lengths_and_cuts_count_utf16_code_units() {
        assert_eq!(utf16_len("a😀b"), 4);
        assert_eq!(substring("abc", 2), "ab");
        assert_eq!(substring("abc", 5), "abc");
        assert_eq!(substring("a😀b", 3), "a😀");
        // The cut falls inside the pair: its first half, written as U+FFFD.
        assert_eq!(substring("a😀b", 2), "a\u{fffd}");
        assert_eq!(substring("😀", 0), "");
    }

    #[test]
    fn email_check_trims_exact_javascript_whitespace() {
        // Every whitespace code point JavaScript's String.prototype.trim strips
        // (notably U+FEFF BOM, which Rust's str::trim leaves intact).
        for ws in [
            '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}',
            '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
            '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
            '\u{feff}',
        ] {
            let wrapped = format!("{ws}ada@example.com{ws}");
            assert!(is_valid_email(&wrapped), "JS trim should strip {ws:?}");
            assert!(
                !is_valid_email_strict(&wrapped),
                "strict check must reject {ws:?}"
            );
        }

        // U+0085 (NEL) is whitespace to Rust's str::trim, NOT to JavaScript's
        // String.prototype.trim — so it stays in the string and fails Email.isValid.
        assert!("\u{85}".trim().is_empty());
        assert!(!is_valid_email("\u{85}ada@example.com"));
        assert!(!is_valid_email("ada@example.com\u{85}"));
        assert!(!is_valid_email_strict("\u{85}ada@example.com"));

        // U+FEFF (BOM) is NOT whitespace to Rust's str::trim, IS whitespace to JS trim.
        assert_eq!("\u{feff}".trim(), "\u{feff}");
        assert!(is_valid_email("\u{feff}ada@example.com\u{feff}"));
        assert!(!is_valid_email_strict("\u{feff}ada@example.com"));

        // RFC 5322 shapes & length bounds.
        assert!(is_valid_email_strict("\"a@b\"@example.com"));
        assert!(is_valid_email_strict("a@[IPv6:2001:db8::1]"));
        assert!(is_valid_email_strict("ivan@xn--e1afmkfd.xn--p1ai"));
        assert!(!is_valid_email_strict("a@b.com,c"));
        assert!(!is_valid_email_strict("Alice <a@example.com>"));
        assert!(!is_valid_email_strict("a@example.com, b@example.com"));
        let max = format!("{}@example.com", "a".repeat(MAX_EMAIL_ADDRESS_LENGTH - 12));
        assert!(is_valid_email_strict(&max));
        let too_long = format!("{}@example.com", "a".repeat(MAX_EMAIL_ADDRESS_LENGTH - 11));
        assert!(!is_valid_email_strict(&too_long));
    }

    #[test]
    fn uuid_check_requires_canonical_hyphenated_form() {
        assert!(is_uuid("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_uuid("550E8400-E29B-41D4-A716-446655440000"));
        assert!(!is_uuid("{550e8400-e29b-41d4-a716-446655440000}"));
        assert!(!is_uuid("urn:uuid:550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_uuid("550e8400e29b41d4a716446655440000"));
        assert!(!is_uuid(" 550e8400-e29b-41d4-a716-446655440000 "));
        assert!(!is_uuid("550e8400-e29b-41d4-a716-44665544000g"));
        assert!(!is_uuid(""));
    }
}
