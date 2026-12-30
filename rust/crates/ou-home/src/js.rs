//! JavaScript's own readings of text, where Node's server leaned on them: what counts as
//! space, and how `parseFloat` and `parseInt` read a number.

/// What JavaScript's `\s` and `String.prototype.trim` take for space (`ou_config::js::is_whitespace`).
pub fn is_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// What a JavaScript regular expression's `.` does not match.
pub fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `String.prototype.trim` (`ou_config::js::trim`).
pub fn trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `parseFloat` (`ou_config::js::parse_float`).
pub fn parse_float(text: Option<&str>) -> f64 {
    ou_config::js::parse_float(text.unwrap_or("undefined"))
}

/// `parseInt(text, 10)` (`ou_config::js::parse_int`).
pub fn parse_int(text: &str) -> f64 {
    ou_config::js::parse_int(text, Some(10))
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
