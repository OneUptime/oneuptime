//! Quotes and lists within one another, deeper than people write them.
//!
//! `pulldown_cmark` goes through all that are open at each line, a line that only goes on with a
//! paragraph in them included: with many levels and many lines it would be busy for minutes.

use std::borrow::Cow;

/// How many levels a text of many lines has at most.
const MAX_LEVELS: usize = 32;
/// What the levels of a text times its lines may come to before [`MAX_LEVELS`] holds for it.
const MAX_LEVELS_TIMES_LINES: usize = 1 << 20;

/// `markdown`, where it has so many levels and so many lines that reading it would take long, with
/// the marks past [`MAX_LEVELS`] of a line as text. Any other text stays as it is.
pub(crate) fn with_few_levels(markdown: &str) -> Cow<'_, str> {
    let (mut deepest, mut lines) = (0usize, 0usize);
    for line in lines_of(markdown) {
        deepest = deepest.max(levels_of(line, deepest).0);
        lines += 1;
    }
    if deepest <= MAX_LEVELS || deepest.saturating_mul(lines) <= MAX_LEVELS_TIMES_LINES {
        return Cow::Borrowed(markdown);
    }
    let mut text = String::with_capacity(markdown.len() + lines);
    for line in lines_of(markdown) {
        let (_, past) = levels_of(line, MAX_LEVELS);
        let (levels, rest) = line.split_at(past.unwrap_or(0));
        text.push_str(levels);
        text.push_str(if past.is_some() { "\\" } else { "" });
        text.push_str(rest);
    }
    Cow::Owned(text)
}

fn lines_of(markdown: &str) -> impl Iterator<Item = &str> {
    markdown.split_inclusive(['\n', '\r'])
}

/// How many levels `line` is in at most, where no line before it is in more than `deepest`, and
/// where its first mark past [`MAX_LEVELS`] is.
fn levels_of(line: &str, deepest: usize) -> (usize, Option<usize>) {
    let bytes = line.as_bytes();
    let (mut at, mut levels, mut columns, mut past) = (0usize, 0usize, 0usize, None);
    loop {
        // A line goes on in an item where it starts two columns or more further in.
        let goes_on_in = deepest.min(columns / 2);
        match bytes.get(at) {
            Some(b' ') => columns += 1,
            Some(b'\t') => columns += 4,
            _ => match mark_at(bytes, at) {
                Some(mark) => {
                    levels += 1;
                    if goes_on_in + levels > MAX_LEVELS {
                        past = past.or(Some(mark));
                    }
                    at = mark;
                }
                None => return (goes_on_in + levels, past),
            },
        }
        at += 1;
    }
}

/// Where the sign is that makes a quote or an item of a list of what starts at `at`, if one does:
/// with a backslash before it, it does not.
fn mark_at(bytes: &[u8], at: usize) -> Option<usize> {
    let number = bytes[at..].iter().take(9);
    let sign = at + number.take_while(|byte| byte.is_ascii_digit()).count();
    let ends = matches!(
        bytes.get(sign + 1),
        None | Some(b' ' | b'\t' | b'\n' | b'\r')
    );
    let is_mark = match bytes.get(sign)? {
        b'>' => sign == at,
        b'-' | b'+' | b'*' => sign == at && ends,
        b'.' | b')' => sign > at && ends,
        _ => false,
    };
    is_mark.then_some(sign)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_people_write_stays_as_it_is() {
        let listed = "- one\n  - two\n    1. three\n       > four\n\n".repeat(20_000);
        let log = format!("```\n{}\n```\n", " ".repeat(5_000)) + &"a line of it\n".repeat(50_000);
        for text in ["", "> > > five\n", &"> ".repeat(900), &listed, &log] {
            assert!(matches!(with_few_levels(text), Cow::Borrowed(same) if same == text));
        }
    }

    #[test]
    fn past_the_most_levels_a_mark_is_text() {
        let lines = "\na".repeat(40_000);
        for (mark, escaped) in [
            (">", "\\>"),
            ("- ", "\\- "),
            ("12. ", "12\\. "),
            ("1)\t", "1\\)\t"),
        ] {
            let text = mark.repeat(1_000) + &lines;
            let read = with_few_levels(&text);
            let (levels, rest) = read.split_once('\\').unwrap_or_default();
            assert!(levels.len() <= mark.len() * (MAX_LEVELS + 1), "{mark}");
            assert!(rest.ends_with(&lines), "{mark}");
            assert_eq!(read.replacen(escaped, mark, 1), text, "{mark}");
        }
    }
}
