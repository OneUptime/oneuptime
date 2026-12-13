//! JavaScript's own readings of text, where Node's server leaned on them: what counts as
//! space, and how `parseFloat` and `parseInt` read a number.

/// What JavaScript's `\s` and `String.prototype.trim` take for space: its white space and
/// line terminators.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r'
            | ' '
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// What a JavaScript regular expression's `.` does not match.
pub fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `String.prototype.trim`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// The end of the run of ASCII digits in `text` that starts at byte `from`.
fn digits_end(text: &str, from: usize) -> usize {
    from + text[from..]
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len() - from)
}

/// `text` without its leading space, split into its sign and what follows it.
fn signed(text: &str) -> (f64, &str) {
    let text = text.trim_start_matches(is_space);
    let sign = if text.starts_with('-') { -1.0 } else { 1.0 };
    (sign, text.strip_prefix(['+', '-']).unwrap_or(text))
}

/// `parseFloat`: the longest decimal number (or `Infinity`) the text starts with, after its
/// leading space; `NaN` when it starts with none, as it does for `undefined`.
pub fn parse_float(text: Option<&str>) -> f64 {
    let (sign, unsigned) = signed(text.unwrap_or("undefined"));
    if unsigned.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let integer_end = digits_end(unsigned, 0);
    let mut end = match unsigned[integer_end..].strip_prefix('.') {
        Some(_) => digits_end(unsigned, integer_end + 1),
        None => integer_end,
    };
    if !unsigned[..end].contains(|c: char| c.is_ascii_digit()) {
        return f64::NAN;
    }
    if let Some(exponent) = unsigned[end..].strip_prefix(['e', 'E']) {
        let exponent_digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent_digits.starts_with(|c: char| c.is_ascii_digit()) {
            end = digits_end(unsigned, unsigned.len() - exponent_digits.len());
        }
    }
    sign * unsigned[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseInt(text, 10)`: the decimal digits the text starts with, after its leading space
/// and sign; `NaN` when it starts with none.
pub fn parse_int(text: &str) -> f64 {
    let (sign, unsigned) = signed(text);
    let digits = &unsigned[..digits_end(unsigned, 0)];
    sign * digits.parse::<f64>().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
    }

    /// `parseFloat` as Node runs it on each text.
    #[test]
    fn parse_float_reads_what_node_reads() {
        let cases: &[(Option<&str>, f64)] = &[
            (None, f64::NAN),
            (Some(""), f64::NAN),
            (Some("0.5"), 0.5),
            (Some(" \u{A0}0.25x"), 0.25),
            (Some(".5e1"), 5.0),
            (Some("1."), 1.0),
            (Some("1e"), 1.0),
            (Some("1e+"), 1.0),
            (Some("2E-1"), 0.2),
            (Some("-.5e1"), -5.0),
            (Some("+Infinityx"), f64::INFINITY),
            (Some("-Infinity"), f64::NEG_INFINITY),
            (Some("infinity"), f64::NAN),
            (Some("."), f64::NAN),
            (Some("-"), f64::NAN),
            (Some("e5"), f64::NAN),
            (Some("0x1"), 0.0),
            (Some("1e-400"), 0.0),
            (Some("1.5.5"), 1.5),
        ];
        for (text, node) in cases {
            let parsed = parse_float(*text);
            assert!(
                same(parsed, *node),
                "parseFloat({text:?}) = {node}, not {parsed}"
            );
        }
    }

    /// `parseInt(text, 10)` as Node runs it on each text.
    #[test]
    fn parse_int_reads_what_node_reads() {
        let cases: &[(&str, f64)] = &[
            ("2", 2.0),
            ("2abc", 2.0),
            (" \u{A0} 7", 7.0),
            ("+3", 3.0),
            ("-1", -1.0),
            ("0", 0.0),
            ("-0", -0.0),
            ("", f64::NAN),
            ("abc", f64::NAN),
            ("0x10", 0.0),
            ("1e3", 1.0),
            ("99999999999999999999", 1e20),
            ("00012", 12.0),
            (".5", f64::NAN),
            ("1.9", 1.0),
        ];
        for (text, node) in cases {
            let parsed = parse_int(text);
            assert!(
                same(parsed, *node),
                "parseInt({text:?}, 10) = {node}, not {parsed}"
            );
        }
    }

    #[test]
    fn space_is_what_javascript_trims() {
        assert_eq!(trim("\u{FEFF}\t a \u{2028}\u{3000}"), "a");
        // NEL is space to Rust, not to JavaScript.
        assert_eq!(trim("\u{85}a"), "\u{85}a");
        assert!(is_line_terminator('\u{2029}'));
        assert!(!is_line_terminator('\t'));
    }
}
