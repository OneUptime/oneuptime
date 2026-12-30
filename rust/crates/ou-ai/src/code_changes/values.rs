//! What a change writes in place of values that were hidden from OneUptime AI, and those values
//! written back as the file has them (Node's `CodeFileValuesHidden.ts` and
//! `CodeFileValuesRestored.ts`).
//!
//! A read shows what looks like a secret or personal data as a placeholder ("[redacted-ip]"),
//! and a commit writes a file whole from what the model was shown. So OneUptime writes the
//! value back itself where it can tell which it was: on a line that reads exactly as one text
//! of the file is shown. A line the model changed keeps its placeholder, and so do two lines
//! that are shown alike and hold different values; those are said on the card.
//!
//! Pure. The text with the values in it goes to the commit of that file alone: never into the
//! change's arguments, its result, the conversation or a log. Of what is left, only counts and
//! lines are handed on.

use std::collections::hash_map::{Entry, HashMap};
use std::ops::Range;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::lines::{
    code_line_prefix_length, code_lines_with_numbers, joined, split_code_file_lines,
};
use crate::ask_ai::records_seen::LineRange;
use crate::redaction::{redaction_placeholders, RedactionOptions, ToolResultSerializer};

/// What the redaction writes in place of what it hides: each its own text, none part of
/// another.
static PLACEHOLDERS: LazyLock<Vec<&'static str>> = LazyLock::new(redaction_placeholders);

/// A placeholder that a new version of a file holds more often than the file does
/// (`CodeFilePlaceholderWritten`). A repository may hold a placeholder's text itself, so it is
/// the count that tells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlaceholderWritten {
    /// The text shown in place of a hidden value.
    pub(crate) placeholder: String,
    /// How often the new version holds it.
    pub(crate) written: usize,
    /// How often the file on the branch holds it.
    pub(crate) on_branch: usize,
    /// The lines of the new version that hold it.
    pub(crate) lines: Vec<LineRange>,
}

/// Whether a text holds any placeholder (`holdsCodePlaceholder`).
pub(crate) fn holds_placeholder(text: &str) -> bool {
    PLACEHOLDERS
        .iter()
        .any(|placeholder| text.contains(placeholder))
}

/// The lines that the bytes at `positions` of a text are on, in runs.
fn lines_of(text: &str, positions: &[usize]) -> Vec<LineRange> {
    let mut line = 1;
    let mut read = 0;
    joined(positions.iter().map(|&at| {
        line += text[read..at].matches('\n').count();
        read = at;
        LineRange {
            first: line,
            last: line,
        }
    }))
}

/// Each placeholder `content` holds more often than the file on the branch does, in the order
/// `content` first holds them (`findCodePlaceholdersWritten`).
pub(crate) fn placeholders_written(content: &str, on_branch: &str) -> Vec<PlaceholderWritten> {
    let mut written: Vec<PlaceholderWritten> = PLACEHOLDERS
        .iter()
        .filter_map(|placeholder| {
            let positions: Vec<usize> = content
                .match_indices(placeholder)
                .map(|(at, _)| at)
                .collect();
            let on_branch = on_branch.matches(placeholder).count();
            (positions.len() > on_branch).then(|| PlaceholderWritten {
                placeholder: (*placeholder).to_string(),
                written: positions.len(),
                on_branch,
                lines: lines_of(content, &positions),
            })
        })
        .collect();
    written.sort_by_key(|placeholder| placeholder.lines.first().map(|run| run.first));
    written
}

/// Some of a file's lines, and the lines of a read that show them.
pub(crate) struct ShownRun {
    /// The file's lines, counted from 0.
    pub(crate) lines: Range<usize>,
    /// The read's.
    pub(crate) parts: Range<usize>,
    /// Whether the read shows them otherwise than the file has them.
    pub(crate) is_changed: bool,
}

/// What each line of a read shows of a file's `numbered` lines: one line as the file has it, or
/// a run of lines that the redaction changed, which ends where the number of a later line
/// begins a line of the read.
pub(crate) fn shown_runs(
    numbered: &[String],
    prefix_length: usize,
    parts: &[&str],
) -> Vec<ShownRun> {
    let prefix = |text: &str| -> Option<String> { text.get(..prefix_length).map(str::to_string) };
    let line_by_prefix: HashMap<String, usize> = numbered
        .iter()
        .enumerate()
        .filter_map(|(index, line)| prefix(line).map(|prefix| (prefix, index)))
        .collect();
    let mut runs = Vec::new();
    let (mut line, mut part) = (0, 0);
    while part < parts.len() && line < numbered.len() {
        let (mut next_line, mut next_part) = (line + 1, part + 1);
        let is_changed = parts[part] != numbered[line];
        if is_changed {
            let later = |text: &&str| {
                prefix(text)
                    .and_then(|prefix| line_by_prefix.get(&prefix).copied())
                    .filter(|at| *at > line)
            };
            let found = parts[next_part..]
                .iter()
                .enumerate()
                .find_map(|(index, text)| later(text).map(|at| (index, at)));
            (next_line, next_part) = match found {
                Some((index, at)) => (at, next_part + index),
                None => (numbered.len(), parts.len()),
            };
        }
        runs.push(ShownRun {
            lines: line..next_line,
            parts: part..next_part,
            is_changed,
        });
        (line, part) = (next_line, next_part);
    }
    runs
}

/// A text as a read shows it.
fn as_shown(text: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(text, RedactionOptions::default()).text
}

/// A line without the "\r" a Windows line ends with.
fn without_return(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// Each line that a read of the whole file shows with a placeholder in it, with the one text of
/// the file it stands for: a line's, or a private key block's lines. None where two different
/// texts are shown alike (`getLinesShownWithPlaceholders`). A line that shows that way only
/// beside the one before it is not among them.
fn texts_shown_with_placeholders(file: &str) -> HashMap<String, Option<String>> {
    let lines = split_code_file_lines(file);
    let numbered = code_lines_with_numbers(&lines, 1);
    let prefix_length = code_line_prefix_length(lines.len());
    let shown = as_shown(&numbered.join("\n"));
    let parts: Vec<&str> = shown.split('\n').collect();
    let mut texts: HashMap<String, Option<String>> = HashMap::new();
    let mut add = |shown: &str, text: &str| {
        let text = without_return(text).to_string();
        match texts.entry(without_return(shown).to_string()) {
            Entry::Vacant(entry) => {
                entry.insert(Some(text));
            }
            Entry::Occupied(mut entry) => {
                if entry.get().as_ref() != Some(&text) {
                    entry.insert(None);
                }
            }
        }
    };
    for run in shown_runs(&numbered, prefix_length, &parts) {
        let text = lines[run.lines.clone()].join("\n");
        if !run.is_changed {
            if holds_placeholder(&text) {
                add(&text, &text);
            }
            continue;
        }
        // Shown as one line under the first one's number, as those lines alone are shown.
        let [part] = parts[run.parts.clone()] else {
            continue;
        };
        let numbered = &numbered[run.lines.clone()];
        let shown = numbered
            .first()
            .and_then(|first| first.get(..prefix_length))
            .and_then(|prefix| part.strip_prefix(prefix));
        if let Some(shown) = shown.filter(|shown| holds_placeholder(shown)) {
            if as_shown(&numbered.join("\n")) == part {
                add(shown, &text);
            }
        }
    }
    texts
}

/// A new version of a file with the values hidden from the model written back. It is never
/// printed: it holds them.
pub(crate) struct Restored {
    /// The version to commit.
    pub(crate) content: String,
    /// What it still writes in place of hidden values, by the lines of the model's version.
    pub(crate) left: Vec<PlaceholderWritten>,
}

/// The model's version of a file, each line it kept as it was shown written as `file` has it
/// (`restoreCodeFileValuesHidden`).
pub(crate) fn restore(content: &str, file: &str) -> Restored {
    let texts = match holds_placeholder(content) {
        true => texts_shown_with_placeholders(file),
        false => HashMap::new(),
    };
    let mut restored = String::with_capacity(content.len());
    // The model's line that each line of the version to commit comes from.
    let mut from_line: Vec<usize> = Vec::new();
    for (index, line) in content.split('\n').enumerate() {
        if index > 0 {
            restored.push('\n');
        }
        let text = Some(line)
            .filter(|line| holds_placeholder(line))
            .and_then(|line| texts.get(without_return(line)))
            .and_then(Option::as_deref);
        let written = text.unwrap_or(line);
        restored.push_str(written);
        if text.is_some() && line.ends_with('\r') {
            restored.push('\r');
        }
        from_line.extend(std::iter::repeat_n(
            index + 1,
            written.matches('\n').count() + 1,
        ));
    }
    let of_the_model = |line: usize| from_line.get(line - 1).copied().unwrap_or(line);
    let mut left = placeholders_written(&restored, file);
    for placeholder in &mut left {
        placeholder.lines = joined(placeholder.lines.iter().map(|run| LineRange {
            first: of_the_model(run.first),
            last: of_the_model(run.last),
        }));
    }
    Restored {
        content: restored,
        left,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVERS: &str = "export const PRIMARY_HOST = \"203.0.113.12\";\n\
        export const BACKUP_HOST = \"203.0.113.13\";\n\
        export const ON_CALL = \"ops@example.com\";\n\
        export const RETRIES = 3;\n";

    /// A file as a model writes it whole from a read of all of it: each line as it was shown,
    /// its number taken off.
    fn written_as_shown(file: &str) -> String {
        let lines = split_code_file_lines(file);
        let prefix_length = code_line_prefix_length(lines.len());
        let is_numbered = |line: &str| {
            line.trim_start()
                .split_once("| ")
                .is_some_and(|(number, _)| number.parse::<usize>().is_ok())
        };
        let shown = as_shown(&code_lines_with_numbers(&lines, 1).join("\n"))
            .split('\n')
            .map(|line| match is_numbered(line) {
                true => line[prefix_length..].to_string(),
                false => line.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        match file.ends_with('\n') {
            true => format!("{shown}\n"),
            false => shown,
        }
    }

    fn five_retries(text: &str) -> String {
        text.replace("RETRIES = 3;", "RETRIES = 5;")
    }

    fn left(
        placeholder: &str,
        written: usize,
        on_branch: usize,
        lines: &[(usize, usize)],
    ) -> PlaceholderWritten {
        PlaceholderWritten {
            placeholder: placeholder.to_string(),
            written,
            on_branch,
            lines: lines
                .iter()
                .map(|&(first, last)| LineRange { first, last })
                .collect(),
        }
    }

    #[test]
    fn a_placeholder_written_more_often_than_the_file_holds_it_is_said_with_its_lines() {
        let content = "a [redacted-ip]\nb\nc [redacted]\nd [redacted-ip] [redacted-ip]\n";
        assert_eq!(
            placeholders_written(content, ""),
            vec![
                left("[redacted-ip]", 3, 0, &[(1, 1), (4, 4)]),
                left("[redacted]", 1, 0, &[(3, 3)]),
            ]
        );
        // What the file holds itself is no value written over.
        assert_eq!(
            placeholders_written(
                content,
                "[redacted-ip][redacted-ip] [redacted-ip] [redacted]"
            ),
            Vec::new()
        );
        assert_eq!(
            placeholders_written(content, "x [redacted-ip]\n"),
            vec![
                left("[redacted-ip]", 3, 1, &[(1, 1), (4, 4)]),
                left("[redacted]", 1, 0, &[(3, 3)]),
            ]
        );
        assert_eq!(placeholders_written("no value\n", ""), Vec::new());
        assert!(holds_placeholder("x [redacted-private-key]"));
        assert!(!holds_placeholder("x [redacted-something]"));
    }

    #[test]
    fn each_line_kept_as_it_was_shown_is_written_as_the_file_has_it() {
        let content = written_as_shown(SERVERS);
        assert!(content.contains("PRIMARY_HOST = \"[redacted-ip]\";"));
        assert!(content.contains("ON_CALL = \"[redacted-email]\";"));
        let restored = restore(&five_retries(&content), SERVERS);
        assert_eq!(restored.content, five_retries(SERVERS));
        assert_eq!(restored.left, Vec::new());

        // A version that holds no placeholder stays exactly as it was written.
        let plain = restore("export const RETRIES = 5;\n", SERVERS);
        assert_eq!(plain.content, "export const RETRIES = 5;\n");
        assert_eq!(plain.left, Vec::new());
    }

    #[test]
    fn a_line_that_changed_keeps_its_placeholder_and_is_named() {
        let content = five_retries(&written_as_shown(SERVERS)).replace(
            "ON_CALL = \"[redacted-email]\";",
            "ON_CALL = \"[redacted-email]\"; // pager",
        );
        let restored = restore(&content, SERVERS);
        assert_eq!(
            restored.content,
            five_retries(SERVERS).replace(
                "ON_CALL = \"ops@example.com\";",
                "ON_CALL = \"[redacted-email]\"; // pager"
            )
        );
        assert_eq!(
            restored.left,
            vec![left("[redacted-email]", 1, 0, &[(3, 3)])]
        );

        // A line that no text of the file is shown as is never given a value.
        let guessed = restore("PRIMARY_HOST = \"[redacted-email]\";\n", SERVERS);
        assert_eq!(guessed.content, "PRIMARY_HOST = \"[redacted-email]\";\n");
        assert_eq!(guessed.left.len(), 1);
    }

    #[test]
    fn two_lines_that_are_shown_alike_are_written_back_only_when_they_hold_the_same() {
        let differing = "host = \"203.0.113.1\"\nhost = \"203.0.113.2\"\n";
        let restored = restore(&written_as_shown(differing), differing);
        assert_eq!(
            restored.content,
            "host = \"[redacted-ip]\"\nhost = \"[redacted-ip]\"\n"
        );
        assert_eq!(restored.left, vec![left("[redacted-ip]", 2, 0, &[(1, 2)])]);

        let same = "host = \"203.0.113.1\"\nx = 1\nhost = \"203.0.113.1\"\n";
        assert_eq!(restore(&written_as_shown(same), same).content, same);
    }

    #[test]
    fn a_placeholder_the_file_holds_itself_stays_and_makes_a_line_like_it_unclear() {
        let own = "expect(shown).toBe(\"[redacted]\");\n";
        let kept = restore(&format!("{own}// more\n"), own);
        assert_eq!(kept.content, format!("{own}// more\n"));
        assert_eq!(kept.left, Vec::new());

        let file = "ip = \"203.0.113.1\"\nexpect(x).toBe(1);\nip = \"[redacted-ip]\"\n";
        let restored = restore(&written_as_shown(file), file);
        assert_eq!(
            restored.content,
            "ip = \"[redacted-ip]\"\nexpect(x).toBe(1);\nip = \"[redacted-ip]\"\n"
        );
        assert_eq!(
            restored.left,
            vec![left("[redacted-ip]", 2, 1, &[(1, 1), (3, 3)])]
        );
    }

    #[test]
    fn each_value_goes_with_its_line_when_lines_move() {
        let moved = |text: &str| {
            let lines = split_code_file_lines(text);
            format!("{}\n{}\n{}\n{}\n", lines[3], lines[2], lines[0], lines[1])
        };
        assert_eq!(
            restore(&moved(&written_as_shown(SERVERS)), SERVERS).content,
            moved(SERVERS)
        );
    }

    #[test]
    fn a_private_key_block_is_written_back_whole_and_later_lines_keep_the_models_numbers() {
        let file = "const KEY = `\n\
            -----BEGIN PRIVATE KEY-----\n\
            Zmlyc3Qga2V5IGJvZHk\n\
            c2Vjb25kIGxpbmU\n\
            -----END PRIVATE KEY-----\n\
            `;\n\
            const HOST = \"203.0.113.9\";\n";
        let shown = written_as_shown(file);
        assert_eq!(
            shown,
            "const KEY = `\n[redacted-private-key]\n`;\nconst HOST = \"[redacted-ip]\";\n"
        );
        let content = shown.replace("\"[redacted-ip]\";", "\"[redacted-ip]\"; // edge");
        let restored = restore(&content, file);
        assert_eq!(
            restored.content,
            file.replace("\"203.0.113.9\";", "\"[redacted-ip]\"; // edge")
        );
        assert_eq!(restored.left, vec![left("[redacted-ip]", 1, 0, &[(4, 4)])]);
    }

    #[test]
    fn a_line_that_is_shown_so_only_beside_the_one_before_it_is_not_written_back() {
        let lines: Vec<String> = (1..=120)
            .map(|line| match line {
                99 => "const password =".to_string(),
                line => format!("v{line} = {line};"),
            })
            .collect();
        let file = format!("{}\n", lines.join("\n"));
        let shown = written_as_shown(&file);
        assert!(shown.contains("const password =\n[redacted] v100 = 100;\n"));
        let restored = restore(&shown, &file);
        assert_eq!(restored.content, shown);
        assert_eq!(restored.left, vec![left("[redacted]", 1, 0, &[(100, 100)])]);
    }

    #[test]
    fn a_windows_line_ends_as_the_model_ended_it() {
        let file = "a = \"203.0.113.1\"\r\nb = 2\r\n";
        let shown = written_as_shown(file);
        assert_eq!(shown, "a = \"[redacted-ip]\"\r\nb = 2\r\n");
        assert_eq!(restore(&shown, file).content, file);
        assert_eq!(
            restore(&shown.replace('\r', ""), file).content,
            "a = \"203.0.113.1\"\nb = 2\n"
        );
    }

    #[test]
    fn nothing_is_written_back_from_an_empty_file_or_one_without_the_line() {
        for file in ["", "x = 1\n"] {
            let restored = restore("host = \"[redacted-ip]\"\n", file);
            assert_eq!(restored.content, "host = \"[redacted-ip]\"\n");
            assert_eq!(restored.left, vec![left("[redacted-ip]", 1, 0, &[(1, 1)])]);
        }
    }
}
