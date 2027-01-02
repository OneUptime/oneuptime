//! What a server sent, as a terminal may have it.
//!
//! Most of what the CLI shows somebody was written by somebody else: a log's body, an
//! incident's title, the message of an answer. A terminal obeys the control characters in such
//! a text: they clear the screen, write over what was printed before, rename the window. So
//! every text of a server goes through here on its way into output for people.

use std::borrow::Cow;
use std::fmt::Write as _;

/// How far the lines of a text are set in under its first one.
const SET_IN: &str = "\n    ";

/// `text` with nothing in it that a terminal obeys. Its colors are taken out, which programs
/// write into their logs, and every other control character is written out (`\x1b`). Line
/// breaks and tabs stay.
pub fn printable(text: &str) -> Cow<'_, str> {
    let obeyed = |ch: char| ch.is_control() && !matches!(ch, '\n' | '\t');
    if !text.contains(obeyed) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(obeyed) {
        let (before, from) = rest.split_at(at);
        shown.push_str(before);
        let mut chars = from.chars();
        let control = chars.next().unwrap_or_default();
        rest = chars.as_str();
        if control == '\x1b' {
            if let Some(after) = after_color(rest) {
                rest = after;
                continue;
            }
        }
        if control == '\r' && rest.starts_with('\n') {
            continue;
        }
        let _ = write!(shown, "\\x{:02x}", u32::from(control));
    }
    shown.push_str(rest);
    Cow::Owned(shown)
}

/// What follows a color (`[1;31m`), when `text`, which an escape character came before, starts
/// with one.
fn after_color(text: &str) -> Option<&str> {
    text.strip_prefix('[')?
        .trim_start_matches(|ch: char| ch.is_ascii_digit() || matches!(ch, ';' | ':'))
        .strip_prefix('m')
}

/// [`printable`] text on one line: its line breaks are written out as well (`\n`).
pub fn printable_on_one_line(text: &str) -> Cow<'_, str> {
    let shown = printable(text);
    if shown.contains('\n') {
        Cow::Owned(shown.replace('\n', "\\n"))
    } else {
        shown
    }
}

/// [`printable`] text that goes on under its first line, set in, so that no line of it can be
/// taken for a line of the CLI's own. The line breaks at its end are left out.
pub fn printable_set_in(text: &str) -> Cow<'_, str> {
    let shown = printable(text);
    if !shown.contains('\n') {
        return shown;
    }
    Cow::Owned(shown.trim_end_matches('\n').replace('\n', SET_IN))
}

/// JSON as a terminal may have it: JSON writes out the control characters up to U+001F, and
/// lets those from U+007F to U+009F stand, which some terminals obey as well. They are only
/// ever inside its texts, where an escape says the same.
pub fn printable_json(json: String) -> String {
    let stands = |ch: char| ('\u{7f}'..='\u{9f}').contains(&ch);
    if !json.contains(stands) {
        return json;
    }
    let mut shown = String::with_capacity(json.len() + 8);
    for ch in json.chars() {
        if stands(ch) {
            let _ = write!(shown, "\\u{:04x}", u32::from(ch));
        } else {
            shown.push(ch);
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_text_is_printed_as_it_is() {
        for text in [
            "",
            "disk full",
            "two\nlines\tand a tab",
            "é 中 🙂 \u{200f}עברית",
            "[31m is no color without its escape",
        ] {
            assert!(
                matches!(printable(text), Cow::Borrowed(same) if same == text),
                "{text:?}"
            );
        }
    }

    #[test]
    fn what_a_terminal_obeys_is_written_out() {
        for (text, shown) in [
            ("a\x1b[2Jb", "a\\x1b[2Jb"),
            ("\x1b]0;title\x07", "\\x1b]0;title\\x07"),
            ("50%\r100%", "50%\\x0d100%"),
            ("a\x08b\x7f", "a\\x08b\\x7f"),
            ("\u{9b}2J", "\\x9b2J"),
            ("ends in \x1b", "ends in \\x1b"),
            ("\x1b[31", "\\x1b[31"),
        ] {
            assert_eq!(printable(text), shown, "{text:?}");
        }
    }

    #[test]
    fn the_colors_of_a_log_are_taken_out_and_windows_line_breaks_are_line_breaks() {
        for (text, shown) in [
            ("\x1b[1;31mERROR\x1b[0m disk full", "ERROR disk full"),
            ("\x1b[mplain\x1b[38:2::9:9:9mx", "plainx"),
            ("one\r\ntwo\r\n", "one\ntwo\n"),
        ] {
            assert_eq!(printable(text), shown, "{text:?}");
        }
    }

    #[test]
    fn a_text_goes_on_one_line_or_is_set_in() {
        assert_eq!(printable_on_one_line("a\nb\x1bc"), "a\\nb\\x1bc");
        assert_eq!(printable_on_one_line("a"), "a");
        assert_eq!(
            printable_set_in("Error: x\n  at y\nat z\n\n"),
            "Error: x\n      at y\n    at z"
        );
        assert_eq!(printable_set_in("a\n"), "a");
        assert_eq!(printable_set_in("a"), "a");
    }

    #[test]
    fn json_keeps_its_meaning() -> Result<(), serde_json::Error> {
        let text = "a\u{7f}\u{9b}2J\u{a0}é\x1b\n";
        let json = printable_json(serde_json::to_string(text)?);
        assert!(!json.contains(char::is_control), "{json:?}");
        assert!(json.contains("\\u007f\\u009b2J\u{a0}é"), "{json}");
        assert_eq!(serde_json::from_str::<String>(&json)?, text);
        assert_eq!(printable_json("{\"a\":1}".to_string()), "{\"a\":1}");
        Ok(())
    }
}
