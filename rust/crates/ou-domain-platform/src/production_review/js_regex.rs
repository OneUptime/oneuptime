//! Node's regular expressions, as JavaScript reads them.
//!
//! The readers of a pull request's migrations and models are ports of TypeScript that read text
//! with regular expressions. Each is compiled by OneUptime's ECMAScript engine
//! (`ou_sandbox::js::regexp`), so a pattern means what it meant to Node: `\s` and `\w` are
//! JavaScript's, `.` stops at every line terminator, and `i` folds ASCII letters alone. A
//! pattern is compiled once; one that would not compile matches nothing, and a test compiles
//! every one of them.
//!
//! Matches are asked for from a position, never through a `lastIndex`, so one pattern is read by
//! every review at once.

use std::sync::Arc;

use ou_sandbox::js::regexp::{JsRegExp, RegExpMatch};

/// One of Node's patterns, compiled.
pub struct JsPattern(Option<Arc<JsRegExp>>);

impl std::fmt::Debug for JsPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(regex) => write!(f, "{}", regex.to_js_string()),
            None => f.write_str("<a pattern that did not compile>"),
        }
    }
}

impl JsPattern {
    /// `new RegExp(source, flags)`, with `flags` among `i`, `m` and `s`: a search's position is
    /// always given, so a pattern is never global or sticky here.
    pub fn new(source: &str, flags: &str) -> Self {
        Self(JsRegExp::compile(source, flags).ok())
    }

    /// Whether it compiled.
    pub fn compiles(&self) -> bool {
        self.0.is_some()
    }

    /// `text.match(pattern)` of a pattern that is not global: its first match.
    pub fn find(&self, text: &str) -> Option<RegExpMatch> {
        self.find_from(text, 0)
    }

    /// The first match at or after the byte `from`.
    pub fn find_from(&self, text: &str, from: usize) -> Option<RegExpMatch> {
        self.0.as_ref()?.match_at(text, from, false)
    }

    /// `pattern.test(text)`.
    pub fn test(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// `text.matchAll(pattern)`: every match, none overlapping another.
    pub fn find_all(&self, text: &str) -> Vec<RegExpMatch> {
        self.0
            .as_ref()
            .map(|regex| regex.find_all(text))
            .unwrap_or_default()
    }
}

/// `match[index]`: a group's text, none for one that took part in no match.
pub fn group(found: &RegExpMatch, index: usize) -> Option<&str> {
    found.groups.get(index).and_then(Option::as_deref)
}

/// `match[index]!` of a group that always takes part.
pub fn group_text(found: &RegExpMatch, index: usize) -> String {
    group(found, index).unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_reads_text_as_javascript_does() {
        let word = JsPattern::new(r"\b(\w+)\b", "");
        assert!(word.compiles());
        // \w is ASCII alone, as without the u flag.
        assert_eq!(
            word.find("é abc").and_then(|found| group(&found, 1).map(str::to_string)),
            Some("abc".to_string())
        );
        let folded = JsPattern::new("^k$", "i");
        assert!(folded.test("K"));
        assert!(!folded.test("\u{212A}"));
        let all = JsPattern::new(r"\d", "");
        assert_eq!(all.find_all("a1b22").len(), 3);
        assert_eq!(
            all.find_from("1a2", 1).map(|found| found.byte_start),
            Some(2)
        );
        let broken = JsPattern::new("(", "");
        assert!(!broken.compiles());
        assert!(!broken.test("("));
        assert!(broken.find_all("(").is_empty());
        assert!(format!("{word:?}").starts_with("/\\b"));
    }
}
