//! The lines of a code file that OneUptime AI reads and writes: how a read numbers them, which
//! of them it showed, and how runs of them are said (Node's `CodeFileLines.ts`, and the lines of
//! `CodeFileSeen.ts` and `CodeFilesSeen.ts`).

use crate::ask_ai::records_seen::{LineRange, LinesShown};

/// The most runs of lines a message writes out; the rest it counts.
const MAX_LINE_RANGES_WRITTEN: usize = 20;

/// `splitCodeFileLines`: a file's lines, split at each newline: none after a last one, none for
/// an empty file.
pub(crate) fn split_code_file_lines(content: &str) -> Vec<&str> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = content.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// `getCodeLinePrefixLength`: how long each line's `NNN| ` is, up to `last_line`.
pub(crate) fn code_line_prefix_length(last_line: usize) -> usize {
    last_line.to_string().len() + 2
}

/// `formatCodeLinesWithNumbers`: each line with its number before it, `NNN| `.
pub(crate) fn code_lines_with_numbers(lines: &[&str], start_line: usize) -> Vec<String> {
    let width = (start_line + lines.len())
        .saturating_sub(1)
        .to_string()
        .len();
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{:>width$}| {line}", start_line + index))
        .collect()
}

/// The runs in order, those that meet or overlap made one (`addLineRanges`).
pub(crate) fn joined(ranges: impl IntoIterator<Item = LineRange>) -> Vec<LineRange> {
    let mut sorted: Vec<LineRange> = ranges
        .into_iter()
        .filter(|range| range.first <= range.last)
        .collect();
    sorted.sort_by_key(|range| (range.first, range.last));
    let mut runs: Vec<LineRange> = Vec::new();
    for range in sorted {
        match runs.last_mut() {
            Some(before) if range.first <= before.last.saturating_add(1) => {
                before.last = before.last.max(range.last);
            }
            _ => runs.push(range),
        }
    }
    runs
}

/// The runs of a file of `line_count` lines that none of `ranges` holds (`getLinesNotShown`).
pub(crate) fn not_shown(line_count: usize, ranges: &[LineRange]) -> Vec<LineRange> {
    let mut gaps = Vec::new();
    let mut next = 1;
    for range in joined(ranges.iter().copied()) {
        if range.first > next && next <= line_count {
            gaps.push(LineRange {
                first: next,
                last: (range.first - 1).min(line_count),
            });
        }
        next = next.max(range.last.saturating_add(1));
    }
    if next <= line_count {
        gaps.push(LineRange {
            first: next,
            last: line_count,
        });
    }
    gaps
}

/// What a read that showed the lines `first` to `last` of a file showed of it: none when that is
/// every line.
pub(crate) fn lines_shown(line_count: usize, first: usize, last: usize) -> Option<LinesShown> {
    if line_count == 0 || (first <= 1 && last >= line_count) {
        return None;
    }
    let shown = LineRange {
        first: first.max(1),
        last: last.min(line_count),
    };
    Some(LinesShown {
        line_count,
        ranges: joined([shown]),
    })
}

/// What two reads of one version of a file showed of it together (`addLinesShown`): none, as
/// either of them says it, for every line.
pub(crate) fn shown_together(
    one: Option<&LinesShown>,
    other: Option<&LinesShown>,
) -> Option<LinesShown> {
    let (one, other) = (one?, other?);
    let line_count = one.line_count.max(other.line_count);
    let ranges = joined(one.ranges.iter().chain(&other.ranges).copied());
    (!not_shown(line_count, &ranges).is_empty()).then_some(LinesShown { line_count, ranges })
}

/// "a", "a and b", "a, b and c".
pub(crate) fn english_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Whether the runs are one line alone.
fn is_one_line(runs: &[LineRange]) -> bool {
    matches!(runs, [run] if run.first == run.last)
}

/// `describeLineRanges`: "line 7", "lines 1-339 and 461-2000", the first few written out and
/// the rest counted.
pub(crate) fn describe_line_ranges(runs: &[LineRange]) -> String {
    let mut written: Vec<String> = runs
        .iter()
        .take(MAX_LINE_RANGES_WRITTEN)
        .map(|run| match run.first == run.last {
            true => run.first.to_string(),
            false => format!("{}-{}", run.first, run.last),
        })
        .collect();
    let rest = runs.len() - written.len();
    if rest > 0 {
        written.push(format!(
            "{rest} more {} of lines",
            if rest == 1 { "run" } else { "runs" }
        ));
    }
    format!(
        "{} {}",
        if is_one_line(runs) { "line" } else { "lines" },
        english_list(&written)
    )
}

/// "it" for one line, "them" for more: what [`describe_line_ranges`] names
/// (`describeLinesPronoun`).
pub(crate) fn describe_lines_pronoun(runs: &[LineRange]) -> &'static str {
    match is_one_line(runs) {
        true => "it",
        false => "them",
    }
}

/// "1 line", "2000 lines" (`describeLineCount`).
pub(crate) fn describe_line_count(line_count: usize) -> String {
    format!(
        "{line_count} {}",
        if line_count == 1 { "line" } else { "lines" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(of: &[(usize, usize)]) -> Vec<LineRange> {
        of.iter()
            .map(|&(first, last)| LineRange { first, last })
            .collect()
    }

    fn shown(line_count: usize, of: &[(usize, usize)]) -> LinesShown {
        LinesShown {
            line_count,
            ranges: runs(of),
        }
    }

    #[test]
    fn a_files_lines_are_split_and_numbered_to_the_width_of_the_last_number() {
        assert_eq!(split_code_file_lines(""), Vec::<&str>::new());
        assert_eq!(split_code_file_lines("a\nb\n"), vec!["a", "b"]);
        assert_eq!(split_code_file_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(split_code_file_lines("a\n\n"), vec!["a", ""]);
        assert_eq!(split_code_file_lines("a\r\n"), vec!["a\r"]);
        assert_eq!(
            code_lines_with_numbers(&["x", "y"], 9),
            vec![" 9| x", "10| y"]
        );
        assert_eq!(code_line_prefix_length(10), 4);
        assert_eq!(code_line_prefix_length(999), 5);
    }

    #[test]
    fn runs_that_meet_or_overlap_are_one_and_what_is_between_them_was_not_shown() {
        assert_eq!(
            joined(runs(&[
                (461, 860),
                (1, 200),
                (201, 339),
                (150, 180),
                (9, 3)
            ])),
            runs(&[(1, 339), (461, 860)])
        );
        assert_eq!(
            not_shown(2000, &runs(&[(340, 460)])),
            runs(&[(1, 339), (461, 2000)])
        );
        assert_eq!(not_shown(10, &runs(&[(1, 10)])), runs(&[]));
        assert_eq!(not_shown(10, &[]), runs(&[(1, 10)]));
        assert_eq!(not_shown(0, &[]), runs(&[]));
        // A run past the end says nothing of lines that are not there.
        assert_eq!(not_shown(5, &runs(&[(4, 90)])), runs(&[(1, 3)]));
        assert_eq!(not_shown(5, &runs(&[(8, 90)])), runs(&[(1, 5)]));
    }

    #[test]
    fn a_read_of_every_line_says_so_by_naming_none() {
        assert_eq!(lines_shown(40, 1, 40), None);
        assert_eq!(lines_shown(0, 1, 0), None);
        assert_eq!(lines_shown(900, 1, 400), Some(shown(900, &[(1, 400)])));
        // Nothing of a file whose lines were all cut off.
        assert_eq!(lines_shown(900, 401, 400), Some(shown(900, &[])));

        let (first, second) = (shown(900, &[(1, 400)]), shown(900, &[(401, 900)]));
        assert_eq!(shown_together(Some(&first), Some(&second)), None);
        assert_eq!(shown_together(Some(&first), None), None);
        assert_eq!(
            shown_together(Some(&first), Some(&shown(900, &[(500, 600)]))),
            Some(shown(900, &[(1, 400), (500, 600)]))
        );
    }

    #[test]
    fn runs_of_lines_are_said_in_words_and_only_so_many_of_them() {
        assert_eq!(describe_line_ranges(&runs(&[(7, 7)])), "line 7");
        assert_eq!(
            describe_line_ranges(&runs(&[(1, 339), (461, 2000)])),
            "lines 1-339 and 461-2000"
        );
        assert_eq!(
            describe_line_ranges(&runs(&[(1, 3), (7, 7), (9, 12)])),
            "lines 1-3, 7 and 9-12"
        );
        let many: Vec<LineRange> = (0..22)
            .map(|n| LineRange {
                first: n * 2 + 1,
                last: n * 2 + 1,
            })
            .collect();
        assert!(describe_line_ranges(&many).ends_with("39 and 2 more runs of lines"));
        assert_eq!(describe_lines_pronoun(&runs(&[(7, 7)])), "it");
        assert_eq!(describe_lines_pronoun(&runs(&[(7, 8)])), "them");
        assert_eq!(describe_line_count(1), "1 line");
        assert_eq!(describe_line_count(2000), "2000 lines");
        assert_eq!(english_list(&[]), "");
    }
}
