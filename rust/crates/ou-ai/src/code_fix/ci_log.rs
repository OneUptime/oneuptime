//! What a failing CI check printed, made fit to keep on a run and to show a model (Node's
//! `CiFailureLogSanitizer`): the terminal's own codes left out, credentials and personal data
//! hidden, and cut to a size.
//!
//! A log is first cut to its last part, at the start of a line; then what must be hidden is
//! looked for in the whole of that; and only then is its tail taken, so no credential is cut in
//! two by the cut and survives it.

use ou_log_redaction::{redact_log_string, REDACTED};

use crate::code_task::present::{js_trim, utf16_len, utf16_prefix};
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// How much of a log is read for its tail (`DEFAULT_CI_LOG_MAX_RAW_CHARS`).
pub const CI_LOG_MAX_RAW_CHARS: usize = 65_536;

/// How much of a job's log is kept (`DEFAULT_CI_LOG_TAIL_MAX_CHARS`).
pub const CI_LOG_TAIL_MAX_CHARS: usize = 8_000;

/// How many lines of it are (`DEFAULT_CI_LOG_TAIL_MAX_LINES`).
pub const CI_LOG_TAIL_MAX_LINES: usize = 150;

/// How long what is kept of every failing check together is
/// (`DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS`).
pub const CI_FAILURE_SUMMARY_MAX_CHARS: usize = 12_000;

/// What a tail that leaves earlier lines out starts with (`CI_LOG_TRUNCATION_BANNER`).
pub const CI_LOG_TRUNCATION_BANNER: &str = "… [earlier log lines truncated]";

/// One failing check, as the summary shows it (`CiFailureSection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFailureSection {
    /// Its heading.
    pub title: String,
    /// What it says.
    pub body: String,
}

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// `text` without what `find` finds: the end of one that starts at a byte.
fn strip(text: &str, find: impl Fn(&[u8], usize) -> Option<usize>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        match find(bytes, at) {
            // Everything found begins and ends with an ASCII character, so both cuts are at
            // the edges of characters.
            Some(end) => {
                out.push_str(text.get(copied..at).unwrap_or_default());
                copied = end;
                at = end;
            }
            None => at += 1,
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

fn run_of(bytes: &[u8], from: usize, wanted: impl Fn(u8) -> bool) -> usize {
    bytes.get(from..).map_or(0, |rest| {
        rest.iter().take_while(|&&byte| wanted(byte)).count()
    })
}

/// An operating system command: `ESC ] ... BEL`, or ended by `ESC \`.
fn osc_at(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.get(at..at + 2)? != [ESC, b']'] {
        return None;
    }
    let end = at + 2 + run_of(bytes, at + 2, |byte| byte != BEL && byte != ESC);
    match bytes.get(end)? {
        &BEL => Some(end + 1),
        _ => (bytes.get(end + 1) == Some(&b'\\')).then_some(end + 2),
    }
}

/// A control sequence, as colors are: `ESC [ 1;31 m`.
fn csi_at(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.get(at..at + 2)? != [ESC, b'['] {
        return None;
    }
    let mut end = at + 2 + run_of(bytes, at + 2, |byte| (b'0'..=b'?').contains(&byte));
    end += run_of(bytes, end, |byte| (b' '..=b'/').contains(&byte));
    bytes
        .get(end)
        .is_some_and(|byte| (b'@'..=b'~').contains(byte))
        .then_some(end + 1)
}

/// An escape of one character.
fn single_escape_at(bytes: &[u8], at: usize) -> Option<usize> {
    let is_escape = bytes.get(at) == Some(&ESC)
        && bytes
            .get(at + 1)
            .is_some_and(|byte| (b'@'..=b'_').contains(byte) && *byte != b'[');
    is_escape.then_some(at + 2)
}

/// A fold mark of GitLab's runner: `section_start:1700000000:step_script[collapsed=true]`.
/// Nothing is looked for past `last_close`, the last `]` there is.
fn gitlab_section_at(bytes: &[u8], at: usize, last_close: Option<usize>) -> Option<usize> {
    let rest = bytes.get(at..)?;
    let mark = [b"section_start:".as_slice(), b"section_end:".as_slice()]
        .into_iter()
        .find(|mark| rest.starts_with(mark))?;
    let digits = at + mark.len();
    let colon = digits + run_of(bytes, digits, |byte| byte.is_ascii_digit());
    if colon == digits || bytes.get(colon) != Some(&b':') {
        return None;
    }
    let name = colon + 1;
    let end = name
        + run_of(bytes, name, |byte| {
            byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)
        });
    if end == name {
        return None;
    }
    if bytes.get(end) != Some(&b'[') || last_close.is_none_or(|close| close < end) {
        return Some(end);
    }
    Some(end + run_of(bytes, end, |byte| byte != b']') + 1)
}

/// `text` as a person would read it in a terminal: no color codes, no fold marks and no control
/// characters, a carriage return starting a new line (`stripAnsiAndControlSequences`).
pub fn strip_terminal_codes(text: &str) -> String {
    let text = strip(text, osc_at);
    let text = strip(&text, csi_at);
    let text = strip(&text, single_escape_at);
    let last_close = text.rfind(']');
    strip(&text, |bytes, at| gitlab_section_at(bytes, at, last_close))
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|character| {
            !character.is_ascii_control() || matches!(character, '\t' | '\n' | '\r')
        })
        .collect()
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The tokens CI logs hold that no other rule knows (`EXTRA_CI_SECRET_PATTERNS`): GitLab's, the
/// `sk-` keys of Stripe, OpenAI and Anthropic, npm's and PyPI's. Their prefix, how many
/// characters must follow, and whether those may be `_` and `-`.
const CI_TOKENS: [(&str, usize, bool); 9] = [
    ("glpat-", 12, true),
    ("gldt-", 12, true),
    ("glrt-", 12, true),
    ("glcbt-", 12, true),
    ("glsoat-", 12, true),
    ("gloas-", 12, true),
    ("sk-", 16, true),
    ("npm_", 20, false),
    ("pypi-", 20, true),
];

/// Where a CI token that starts at `at` ends: at the edge of a word, as `\b` asks.
fn ci_token_at(bytes: &[u8], at: usize) -> Option<usize> {
    if at > 0 && bytes.get(at - 1).is_some_and(|byte| is_word(*byte)) {
        return None;
    }
    let rest = bytes.get(at..)?;
    let (prefix, least, takes_separators) = CI_TOKENS
        .into_iter()
        .find(|(prefix, _, _)| rest.starts_with(prefix.as_bytes()))?;
    let start = at + prefix.len();
    let mut end = start
        + run_of(bytes, start, |byte| {
            byte.is_ascii_alphanumeric() || (takes_separators && b"_-".contains(&byte))
        });
    // A dash is no word's character: one that ends the run is not the token's.
    while end > start && bytes.get(end - 1) == Some(&b'-') {
        end -= 1;
    }
    let is_at_edge = !bytes.get(end).is_some_and(|byte| is_word(*byte));
    (end - start >= least && is_at_edge).then_some(end)
}

fn hide_ci_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        match ci_token_at(bytes, at) {
            Some(end) => {
                out.push_str(text.get(copied..at).unwrap_or_default());
                out.push_str(REDACTED);
                copied = end;
                at = end;
            }
            None => at += 1,
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// The end of the private key a log's cut took the start of: everything up to its `END` line
/// may be the key itself (`scrubOrphanPrivateKeyTail`).
fn hide_orphan_private_key(text: String) -> String {
    const END: &str = "-----END ";
    let bytes = text.as_bytes();
    let footer = text.match_indices(END).find_map(|(start, _)| {
        let label = start + END.len();
        let label_end = label
            + run_of(bytes, label, |byte| {
                byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' '
            });
        let is_footer = text.get(label..label_end)?.ends_with("PRIVATE KEY")
            && text.get(label_end..)?.starts_with("-----");
        is_footer.then_some((start, label_end + 5))
    });
    match footer {
        Some((start, end)) if !text[..start].contains("-----BEGIN ") => {
            format!("{REDACTED}{}", &text[end..])
        }
        _ => text,
    }
}

/// What CI printed, with its credentials and personal data hidden (`redactText`): by the rules
/// of OneUptime's logs, by those of what a model is shown, and by [`CI_TOKENS`].
pub fn redact_ci_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = hide_orphan_private_key(strip_terminal_codes(text));
    let text = hide_ci_tokens(&redact_log_string(&text));
    ToolResultSerializer::redact_and_omit_embedded_data(&text, RedactionOptions::default()).text
}

/// The last `units` UTF-16 units of `text`, as JavaScript counts them.
fn utf16_suffix(text: &str, units: usize) -> &str {
    let mut kept = 0usize;
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, character)| {
            kept += character.len_utf16();
            kept <= units
        })
        .last()
        .map_or(text.len(), |(index, _)| index);
    text.get(start..).unwrap_or_default()
}

/// The end of a log, its credentials hidden: at most `max_lines` lines and `max_chars`
/// characters, and [`CI_LOG_TRUNCATION_BANNER`] first when earlier ones are left out
/// (`extractRedactedLogTail`).
pub fn redacted_log_tail(raw_log: &str, max_chars: usize, max_lines: usize) -> String {
    let max_chars = max_chars.max(200);
    let max_lines = max_lines.max(1);
    let max_raw_chars = CI_LOG_MAX_RAW_CHARS.max(max_chars);
    let mut is_cut = utf16_len(raw_log) > max_raw_chars;
    let mut working = raw_log;
    if is_cut {
        working = utf16_suffix(raw_log, max_raw_chars);
        if let Some((_, rest)) = working
            .split_once('\n')
            .filter(|(_, rest)| !rest.is_empty())
        {
            working = rest;
        }
    }
    let redacted = redact_ci_text(working);
    let redacted = js_trim(&redacted);
    if redacted.is_empty() {
        return String::new();
    }
    let mut lines: Vec<&str> = redacted.split('\n').collect();
    if lines.len() > max_lines {
        is_cut = true;
        lines.drain(..lines.len() - max_lines);
    }
    let tail_budget = max_chars
        .saturating_sub(utf16_len(CI_LOG_TRUNCATION_BANNER) + 1)
        .max(100);
    let budget = if is_cut { tail_budget } else { max_chars };
    let mut joined = lines.join("\n");
    if utf16_len(&joined) > budget {
        is_cut = true;
        let mut kept: Vec<&str> = Vec::new();
        let mut length = 0usize;
        for line in lines.iter().rev() {
            let added = utf16_len(line) + usize::from(!kept.is_empty());
            if length + added > tail_budget {
                if kept.is_empty() {
                    kept.push(utf16_suffix(line, tail_budget));
                }
                break;
            }
            kept.push(line);
            length += added;
        }
        kept.reverse();
        joined = kept.join("\n");
    }
    match is_cut {
        true => format!("{CI_LOG_TRUNCATION_BANNER}\n{joined}"),
        false => joined,
    }
}

/// The failing checks as one text, at most `max_chars` long and its credentials hidden
/// (`formatFailureSummary`): each under its own heading, as many as fit, the last one cut.
pub fn failure_summary(sections: &[CiFailureSection], max_chars: usize) -> String {
    const ELLIPSIS: &str = "\n… [truncated]";
    let cap = max_chars.max(200);
    let mut parts: Vec<String> = Vec::new();
    let mut length = 0usize;
    for section in sections {
        let title = redact_ci_text(&section.title);
        let body = redact_ci_text(&section.body);
        let block = match (js_trim(&title), js_trim(&body)) {
            ("", "") => continue,
            ("", body) => body.to_string(),
            (title, "") => format!("### {title}"),
            (title, body) => format!("### {title}\n{body}"),
        };
        let separator = if parts.is_empty() { 0 } else { 2 };
        let block_length = utf16_len(&block);
        if length + separator + block_length <= cap {
            parts.push(block);
            length += separator + block_length;
            continue;
        }
        let remaining = cap.saturating_sub(length + separator);
        let ellipsis_length = utf16_len(ELLIPSIS);
        if remaining > ellipsis_length + 20 {
            let kept = utf16_prefix(&block, remaining - ellipsis_length);
            parts.push(format!("{kept}{ELLIPSIS}"));
        }
        break;
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminals_codes_are_left_out() {
        let printed = "\u{1b}]0;build\u{7}\u{1b}[1;31mFAIL\u{1b}[0m src/a.test.ts\r\n\u{1b}Mnext\u{0}\tcolumn\rsection_start:1700000000:step_script[collapsed=true]\rdone\u{7f}";
        assert_eq!(
            strip_terminal_codes(printed),
            "FAIL src/a.test.ts\nnext\tcolumn\n\ndone"
        );
        // A mark that is none is kept, and one with no `]` after it ends at its name.
        assert_eq!(
            strip_terminal_codes("section_start:x:y"),
            "section_start:x:y"
        );
        assert_eq!(strip_terminal_codes("section_end:1:a.b["), "[");
        assert_eq!(
            strip_terminal_codes("caf\u{e9} \u{1b}[32m\u{2713}"),
            "caf\u{e9} \u{2713}"
        );
    }

    #[test]
    fn the_tokens_ci_logs_hold_are_hidden() {
        for (token, hidden) in [
            ("glpat-abcdefghijkl", true),
            ("glcbt-64_abcdefghijklm", true),
            ("glpat-short", false),
            ("sk-ant-abcdefghijklmnop", true),
            ("sk-proj-0123456789abcdef", true),
            ("risk-abcdefghijklmnopqrst", false),
            ("npm_abcdefghijklmnopqrst", true),
            ("npm_abcdefghij_klmnopqrst", false),
            ("pypi-AgEIcHlwaS5vcmcCJDU5", true),
        ] {
            let shown = redact_ci_text(&format!("using ({token}) to publish"));
            assert_eq!(!shown.contains(token), hidden, "{token}: {shown}");
            assert!(
                shown.starts_with("using (") && shown.ends_with(") to publish"),
                "{shown}"
            );
        }
    }

    #[test]
    fn the_end_of_a_private_key_a_cut_left_is_hidden() {
        let cut = "c2VjcmV0IGtleSBtYXRlcmlhbA==\n-----END RSA PRIVATE KEY-----\nexit 1";
        let shown = redact_ci_text(cut);
        assert_eq!(shown, format!("{REDACTED}\nexit 1"));
        let certificate = "-----END CERTIFICATE-----\nexit 1";
        assert_eq!(redact_ci_text(certificate), certificate);
    }

    #[test]
    fn a_log_is_kept_by_its_end() {
        assert_eq!(redacted_log_tail("one\ntwo\n", 8_000, 150), "one\ntwo");
        assert_eq!(redacted_log_tail(" \n ", 8_000, 150), "");
        assert_eq!(
            redacted_log_tail("one\ntwo\nthree", 8_000, 2),
            format!("{CI_LOG_TRUNCATION_BANNER}\ntwo\nthree")
        );
        // Whole lines, as many as fit, and the banner within the same length.
        let long = (0..100)
            .map(|line| format!("line {line:03} of the log"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = redacted_log_tail(&long, 200, 150);
        assert!(
            tail.starts_with(&format!("{CI_LOG_TRUNCATION_BANNER}\nline ")),
            "{tail}"
        );
        assert!(tail.ends_with("line 099 of the log"), "{tail}");
        assert!(utf16_len(&tail) <= 200, "{}", utf16_len(&tail));
        // One line longer than all of it keeps its own end.
        let tail = redacted_log_tail(&format!("{}end", "ab ".repeat(400)), 200, 150);
        assert!(
            tail.ends_with("ab end") && utf16_len(&tail) <= 200,
            "{tail}"
        );
        // A log longer than is read starts at a line's start.
        let huge = format!("{}\nlast", "0123 567\n".repeat(CI_LOG_MAX_RAW_CHARS / 8));
        let tail = redacted_log_tail(&huge, usize::MAX / 2, usize::MAX);
        assert!(
            tail.starts_with(CI_LOG_TRUNCATION_BANNER) || tail.starts_with("0123"),
            "{}",
            &tail[..40]
        );
        assert!(tail.ends_with("\nlast"));
    }

    #[test]
    fn a_secret_across_the_cut_is_hidden_before_it_is_cut() {
        let log = format!("{}\npassword=hunter2hunter2hunter2 done", "x\n".repeat(200));
        let tail = redacted_log_tail(&log, 200, 150);
        assert!(!tail.contains("hunter2"), "{tail}");
    }

    #[test]
    fn the_failing_checks_are_one_text_of_a_size() {
        let section = |title: &str, body: &str| CiFailureSection {
            title: title.to_string(),
            body: body.to_string(),
        };
        assert_eq!(
            failure_summary(
                &[
                    section("Check: lint", "Conclusion: failure"),
                    section("", ""),
                    section("Check: unit", "")
                ],
                12_000
            ),
            "### Check: lint\nConclusion: failure\n\n### Check: unit"
        );
        let summary = failure_summary(
            &[
                section("Check: a", &"word ".repeat(30)),
                section("Check: b", &"word ".repeat(30)),
                section("Check: c", "x"),
            ],
            200,
        );
        assert!(summary.ends_with("\n… [truncated]"), "{summary}");
        assert!(utf16_len(&summary) <= 200);
        assert!(!summary.contains("Check: c"));
    }
}
