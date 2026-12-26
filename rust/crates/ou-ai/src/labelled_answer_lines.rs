//! A model's "Label: value" lines, read in time in line with its answer (Node's
//! `Server/Utils/AI/LabelledAnswerLines`).
//!
//! An AI run ends its answer with a line the server acts on - "SelectedRunbook: <id>" - and the
//! server reads every such line, as the global, case-insensitive, multi-line pattern
//!
//! ```text
//! ^\s*\**\s*<label>\s*\**\s*[:=]\s*\**\s*(<value>)\b
//! ```
//!
//! found them, and acts on the last. The answer is what a model wrote, and what it read can
//! steer it, so the white space, the `**` and the white space are each taken whole: every line
//! start in one run of white space reaches the same label, and one that leads to no value is
//! not read again. The values are found where the pattern found them, in the same order.

use crate::llm::is_js_white_space;

/// Where a value a line names ends, when one starts at `start` of `text` (the value pattern,
/// tried right where the value starts): its end, the end of the pattern's group 1.
pub type ValueMatcher = fn(text: &[char], start: usize) -> Option<usize>;

/// A line terminator, as `^` with the `m` flag reads one.
const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The end of the run of white space (`\s`) from `from`.
fn white_space_end(text: &[char], from: usize) -> usize {
    let mut index = from;
    while index < text.len() && is_js_white_space(text[index]) {
        index += 1;
    }
    index
}

/// `\s*\**\s*` taken whole from `from`: where it ends.
fn after_white_space_and_stars(text: &[char], from: usize) -> usize {
    let mut index = white_space_end(text, from);
    while index < text.len() && text[index] == '*' {
        index += 1;
    }
    white_space_end(text, index)
}

/// The first line start at or after `from`, if there is one.
fn line_start_at_or_after(text: &[char], from: usize) -> Option<usize> {
    if from == 0 {
        return Some(0);
    }
    (from - 1..text.len())
        .find(|index| is_line_terminator(text[*index]))
        .map(|index| index + 1)
}

/// Whether `label` (lower case ASCII) is written at `at`, in any case of its ASCII letters.
fn starts_with_label(text: &[char], at: usize, label: &[char]) -> bool {
    at + label.len() <= text.len()
        && label
            .iter()
            .zip(&text[at..at + label.len()])
            .all(|(expected, written)| written.to_ascii_lowercase() == *expected)
}

/// Every value the pattern finds in `text`, in order: group 1 of each match of
/// `^\s*\**\s*<label>\s*\**\s*[:=]\s*\**\s*(<value>)` with the `g`, `i` and `m` flags.
/// `label` is in lower case.
pub fn find_labelled_values(text: &str, label: &str, value: ValueMatcher) -> Vec<String> {
    let text: Vec<char> = text.chars().collect();
    let label: Vec<char> = label.chars().collect();
    let mut values = Vec::new();
    let mut search_from = 0;
    while let Some(line_start) = line_start_at_or_after(&text, search_from) {
        let label_start = after_white_space_and_stars(&text, line_start);
        if starts_with_label(&text, label_start, &label) {
            let separator = after_white_space_and_stars(&text, label_start + label.len());
            if matches!(text.get(separator), Some(':' | '=')) {
                let value_start = after_white_space_and_stars(&text, separator + 1);
                if let Some(value_end) = value(&text, value_start) {
                    values.push(text[value_start..value_end].iter().collect());
                    search_from = value_end;
                    continue;
                }
            }
        }
        // No value from this line start, nor from any other in the run of white space it is
        // in: each takes the rest of that run and goes on the same way.
        search_from = (line_start + 1).max(white_space_end(&text, line_start));
    }
    values
}

/// `\w` of a pattern without the `u` flag.
fn is_word(ch: Option<&char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
}

/// Whether `\b` holds at `at`.
fn is_word_boundary(text: &[char], at: usize) -> bool {
    let before = at.checked_sub(1).and_then(|index| text.get(index));
    is_word(before) != is_word(text.get(at))
}

/// `/([a-z0-9-]{8,64}|none)\b/iy`: a runbook's id, or the word none (`SELECTED_RUNBOOK_VALUE`).
/// The first alternative backtracks from its longest run to its shortest before the second is
/// tried, as the pattern does.
pub fn id_or_none(text: &[char], start: usize) -> Option<usize> {
    let run = text[start.min(text.len())..]
        .iter()
        .take(64)
        .take_while(|ch| ch.is_ascii_alphanumeric() || **ch == '-')
        .count();
    if let Some(end) = (8..=run)
        .rev()
        .map(|length| start + length)
        .find(|end| is_word_boundary(text, *end))
    {
        return Some(end);
    }
    one_of(text, start, &["none"])
}

/// `/(<word>|<word>...)\b/iy`: where one of `words` (lower case ASCII, none the start of another)
/// ends that is written at `start` in any case.
pub fn one_of(text: &[char], start: usize, words: &[&str]) -> Option<usize> {
    words.iter().find_map(|word| {
        let end = start + word.len();
        let is_written = text.get(start..end).is_some_and(|written| {
            written
                .iter()
                .map(char::to_ascii_lowercase)
                .eq(word.chars())
        });
        (is_written && is_word_boundary(text, end)).then_some(end)
    })
}

/// `/(none|<a UUID>)\b/iy`: a record's id as OneUptime writes one, or the word none.
pub fn uuid_or_none(text: &[char], start: usize) -> Option<usize> {
    if let Some(end) = one_of(text, start, &["none"]) {
        return Some(end);
    }
    let end = start + 36;
    let is_uuid = text.get(start..end).is_some_and(|written| {
        written.iter().enumerate().all(|(at, ch)| match at {
            8 | 13 | 18 | 23 => *ch == '-',
            _ => ch.is_ascii_hexdigit(),
        })
    });
    (is_uuid && is_word_boundary(text, end)).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_one_of_those_offered_and_ends_where_it_ends() {
        fn level(text: &[char], start: usize) -> Option<usize> {
            one_of(text, start, &["high", "low"])
        }
        let read = |text: &str| find_labelled_values(text, "priority", level);
        assert_eq!(read("Priority: HIGH\n**Priority** = low."), ["HIGH", "low"]);
        assert!(read("Priority: highest\nPriority: medium\nPriority:").is_empty());
    }

    #[test]
    fn a_record_is_named_by_its_whole_id_or_by_none() {
        let read = |text: &str| find_labelled_values(text, "playbook", uuid_or_none);
        let id = "0f1e2d3c-4b5a-4678-9abc-def012345678";
        assert_eq!(read(&format!("Playbook: {id}")), [id]);
        assert_eq!(
            read(&format!("Playbook: **{}**", id.to_uppercase())),
            [id.to_uppercase()]
        );
        assert_eq!(read("Playbook: None."), ["None"]);
        assert!(read(&format!("Playbook: {id}9")).is_empty());
        assert!(read(&format!("Playbook: {}", &id[..35])).is_empty());
        assert!(read("Playbook: nonetheless").is_empty());
    }

    fn selected(text: &str) -> Vec<String> {
        find_labelled_values(text, "selectedrunbook", id_or_none)
    }

    #[test]
    fn reads_every_line_in_order_in_any_case_and_with_bold() {
        let text = "I looked.\nSelectedRunbook: 0f1e2d3c-aaaa\n\n**selectedrunbook** = NONE\n  ** SELECTEDRUNBOOK ** :  **abcdefgh12";
        assert_eq!(selected(text), ["0f1e2d3c-aaaa", "NONE", "abcdefgh12"]);
    }

    #[test]
    fn a_label_not_at_a_line_start_or_without_a_separator_is_no_line() {
        assert!(selected("We could set SelectedRunbook: abcdefgh12 later.").is_empty());
        assert!(selected("SelectedRunbook abcdefgh12").is_empty());
        assert!(selected("SelectedRunbooks: abcdefgh12").is_empty());
    }

    #[test]
    fn a_value_is_eight_to_sixty_four_characters_ending_at_a_word_boundary() {
        assert!(selected("SelectedRunbook: abc1234").is_empty());
        // A dash at the end is no word character: the value ends before it.
        assert_eq!(selected("SelectedRunbook: abcdefgh-"), ["abcdefgh"]);
        // A word that runs on past 64 characters ends at no boundary within them.
        let long = format!("SelectedRunbook: {}", "a".repeat(65));
        assert!(selected(&long).is_empty());
        let longest = format!("SelectedRunbook: {}", "a".repeat(64));
        assert_eq!(selected(&longest), ["a".repeat(64)]);
        // A word of eight letters or more is an id to the pattern; "none" must end at a word
        // boundary too.
        assert_eq!(selected("SelectedRunbook: nonetheless"), ["nonetheless"]);
        assert!(selected("SelectedRunbook: none_x").is_empty());
        assert_eq!(selected("SelectedRunbook: none."), ["none"]);
    }

    #[test]
    fn a_line_start_inside_a_run_of_white_space_takes_the_whole_run() {
        // The label is reached from a line start in the white space before it.
        assert_eq!(
            selected("Answer.\n\n\n   \n  SelectedRunbook: abcdefgh12"),
            ["abcdefgh12"]
        );
        // A long run of blank lines before nothing reads in time (each line start once).
        let blank = format!("x{}", "\n".repeat(50_000));
        assert!(selected(&blank).is_empty());
    }

    #[test]
    fn crlf_and_unicode_line_separators_start_lines() {
        assert_eq!(
            selected("a\r\nSelectedRunbook: abcdefgh12\u{2028}SelectedRunbook: none"),
            ["abcdefgh12", "none"]
        );
    }
}
