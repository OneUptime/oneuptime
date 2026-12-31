//! A calendar's text, cut down to what is read of it before it is parsed.
//!
//! Much of a real calendar is never read here: descriptions written as HTML (X-ALT-DESC),
//! attendee lists, attachments carried inline as base64 - megabytes on one line in an Exchange
//! export. Those lines are dropped first, in one pass over the text:
//!
//! - only the properties in [`KEPT_PROPERTIES`] stay, with BEGIN and END so the components stay
//!   whole;
//! - a line longer than [`MAX_LINE_LENGTH`] is dropped too: no title, time or rule is that long;
//! - EXDATE and RDATE keep at most [`MAX_DATE_LIST_VALUES`] dates between them.
//!
//! Lines are unfolded as RFC 5545 says - a line break followed by one space or tab continues the
//! line - with CRLF or LF line breaks.

/// The properties read from a calendar (components' BEGIN and END included).
pub const KEPT_PROPERTIES: &[&str] = &[
    "BEGIN",
    "END",
    "VERSION",
    "PRODID",
    "CALSCALE",
    "X-WR-TIMEZONE",
    "UID",
    "SUMMARY",
    "CLASS",
    "STATUS",
    "DTSTART",
    "DTEND",
    "DURATION",
    "RRULE",
    "RDATE",
    "EXDATE",
    "RECURRENCE-ID",
    "TZID",
    "TZOFFSETFROM",
    "TZOFFSETTO",
    "TZNAME",
];

/// The longest line kept, in characters, once unfolded.
pub const MAX_LINE_LENGTH: usize = 16 * 1024;

/// The most EXDATE and RDATE dates kept, across the whole calendar.
pub const MAX_DATE_LIST_VALUES: usize = 20_000;

const BYTE_ORDER_MARK: char = '\u{feff}';

/// A calendar's lines, unfolded, with the ones never read left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedText {
    /// The lines kept, in the calendar's order.
    pub lines: Vec<String>,
    /// How many lines were left out.
    pub dropped_line_count: usize,
}

/// The name of a content line: what comes before its first `;` or `:`.
pub fn property_name(line: &str) -> String {
    let end = line.find([';', ':']).unwrap_or(line.len());
    line.get(..end).unwrap_or(line).trim().to_uppercase()
}

/// The value of a content line without parameters: what comes after its first colon.
fn simple_value(line: &str) -> &str {
    line.split_once(':').map_or("", |(_, value)| value.trim())
}

/// How many characters `text` has, as JavaScript counts them.
fn length_of(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The calendar as it is parsed, or `None` when the text is not a calendar at all: its first line
/// must be BEGIN:VCALENDAR (a sign-in page or an error page an address answers with is not).
pub fn prepare(raw: &str) -> Option<PreparedText> {
    let raw = raw.strip_prefix(BYTE_ORDER_MARK).unwrap_or(raw);
    let mut physical = raw
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .peekable();
    let mut kept = Vec::new();
    let mut dropped_line_count = 0;
    let mut date_list_values = 0;
    let mut is_first_line = true;

    while let Some(first) = physical.next() {
        // One logical line: a physical line and those that continue it.
        // Track UTF-16 length incrementally so folded multibyte lines never cause O(L^2) rescans.
        let mut line = first.to_string();
        let mut utf16_len = length_of(first);
        let mut too_long = utf16_len > MAX_LINE_LENGTH;
        while let Some(continued) = physical
            .next_if(|next| next.starts_with([' ', '\t']))
            .and_then(|next| next.get(1..))
        {
            // Once it is too long nothing more of it is held.
            if !too_long {
                utf16_len = utf16_len.saturating_add(length_of(continued));
                if utf16_len > MAX_LINE_LENGTH {
                    too_long = true;
                } else {
                    line.push_str(continued);
                }
            }
        }
        if too_long {
            if is_first_line {
                return None;
            }
            dropped_line_count += 1;
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let name = property_name(&line);
        if is_first_line {
            is_first_line = false;
            if name != "BEGIN" || !simple_value(&line).eq_ignore_ascii_case("VCALENDAR") {
                return None;
            }
        }
        if !KEPT_PROPERTIES.contains(&name.as_str()) {
            dropped_line_count += 1;
            continue;
        }
        if name == "EXDATE" || name == "RDATE" {
            let value = simple_value(&line);
            date_list_values += if value.is_empty() {
                0
            } else {
                value.split(',').count()
            };
            if date_list_values > MAX_DATE_LIST_VALUES {
                dropped_line_count += 1;
                continue;
            }
        }
        kept.push(line);
    }

    // Nothing but blank lines is no calendar.
    (!is_first_line).then_some(PreparedText {
        lines: kept,
        dropped_line_count,
    })
}

/// An event's title as the calendar draws it: on one line, its control characters (an escaped
/// line break in the text) as spaces, runs of spaces as one, and cut to `max_length` characters.
pub fn clean_title(title: &str, max_length: usize) -> String {
    let mut cleaned = String::new();
    let mut length = 0;
    let mut last_was_space = true;
    for character in title.chars() {
        if character.is_ascii_control() || character == ' ' {
            if !last_was_space {
                cleaned.push(' ');
                length += 1;
                last_was_space = true;
            }
            continue;
        }
        if length + character.len_utf16() > max_length {
            break;
        }
        cleaned.push(character);
        length += character.len_utf16();
        last_was_space = false;
        if length >= max_length {
            break;
        }
    }
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        prepare(text).map(|text| text.lines).unwrap_or_default()
    }

    #[test]
    fn only_the_lines_read_are_kept() -> Result<(), &'static str> {
        let text = [
            "BEGIN:VCALENDAR",
            "X-WR-CALNAME:Holidays",
            "BEGIN:VEVENT",
            "UID:1",
            "DESCRIPTION:Not read",
            "summary;LANGUAGE=en:Read",
            "ATTENDEE;CN=Ops:mailto:ops@example.com",
            "END:VEVENT",
            "END:VCALENDAR",
        ]
        .join("\r\n");
        let prepared = prepare(&text).ok_or("a calendar")?;
        assert_eq!(
            prepared.lines,
            [
                "BEGIN:VCALENDAR",
                "BEGIN:VEVENT",
                "UID:1",
                "summary;LANGUAGE=en:Read",
                "END:VEVENT",
                "END:VCALENDAR",
            ]
        );
        assert_eq!(prepared.dropped_line_count, 3);
        Ok(())
    }

    #[test]
    fn a_folded_line_is_one_line() {
        let text = "BEGIN:VCALENDAR\nSUMMARY:A title\r\n  that goes on\n\tand on\nEND:VCALENDAR";
        assert_eq!(
            lines(text),
            [
                "BEGIN:VCALENDAR",
                "SUMMARY:A title that goes onand on",
                "END:VCALENDAR",
            ]
        );
    }

    #[test]
    fn what_does_not_begin_as_a_calendar_is_none() {
        for text in [
            "",
            "\r\n\r\n   \r\n",
            "<!doctype html><html><body>Sign in</body></html>",
            "{\"events\": []}",
            "BEGIN:VCARD\r\nVERSION:4.0\r\nEND:VCARD",
        ] {
            assert_eq!(prepare(text), None, "{text:?}");
        }
        let too_long = format!("BEGIN:VCALENDAR{}", " ".repeat(MAX_LINE_LENGTH));
        assert_eq!(prepare(&too_long), None);
        assert!(prepare("\u{feff}\r\nbegin: vcalendar \r\nEND:VCALENDAR").is_some());
    }

    #[test]
    fn a_line_too_long_is_dropped_however_it_is_folded() {
        let long = "x".repeat(MAX_LINE_LENGTH);
        let folded = format!("SUMMARY:{}\r\n {}", "y".repeat(10), long);
        let text =
            format!("BEGIN:VCALENDAR\r\nSUMMARY:{long}\r\n{folded}\r\nUID:1\r\nEND:VCALENDAR");
        assert_eq!(lines(&text), ["BEGIN:VCALENDAR", "UID:1", "END:VCALENDAR"]);
        // Characters are counted, not bytes.
        let accents = format!("SUMMARY:{}", "é".repeat(MAX_LINE_LENGTH - 8));
        let text = format!("BEGIN:VCALENDAR\r\n{accents}\r\nEND:VCALENDAR");
        assert_eq!(lines(&text).len(), 3);
    }

    #[test]
    fn dates_past_the_most_kept_are_dropped() -> Result<(), &'static str> {
        let dates = vec!["20261103T080000Z"; 500].join(",");
        let exdate = format!("EXDATE:{dates}");
        let mut text = vec!["BEGIN:VCALENDAR".to_string()];
        text.extend(vec![exdate; 41]);
        text.push("RDATE:".to_string());
        text.push("END:VCALENDAR".to_string());
        let prepared = prepare(&text.join("\r\n")).ok_or("a calendar")?;
        // 40 lists of 500 dates fit; the 41st does not, nor does any list after it.
        assert_eq!(prepared.lines.len(), 42);
        assert_eq!(prepared.dropped_line_count, 2);
        Ok(())
    }

    #[test]
    fn a_title_is_one_line_of_500_characters() {
        assert_eq!(
            clean_title("Line one\nLine two\n\n   Line three\u{7f}", 500),
            "Line one Line two Line three"
        );
        assert_eq!(clean_title(&"x".repeat(2000), 500), "x".repeat(500));
        assert_eq!(clean_title("abcd ef", 5), "abcd");
        // An emoji is two of JavaScript's characters, and is never cut in half.
        assert_eq!(clean_title("abcd\u{1f600}", 5), "abcd");
        assert_eq!(clean_title("abc\u{1f600}", 5), "abc\u{1f600}");
        assert_eq!(clean_title(" \t ", 500), "");
    }

    #[test]
    fn a_property_is_named_before_its_parameters_or_value() {
        assert_eq!(property_name("dtstart;TZID=A:B"), "DTSTART");
        assert_eq!(property_name("SUMMARY:a;b"), "SUMMARY");
        assert_eq!(property_name(" x-wr-timezone : UTC"), "X-WR-TIMEZONE");
        assert_eq!(property_name("nothing"), "NOTHING");
    }
}
