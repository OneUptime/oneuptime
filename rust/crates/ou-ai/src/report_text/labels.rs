//! A line of a report that names a section (`matchSectionStart` of `InvestigationReport.ts`): a
//! heading ("## Summary"), a bold label ("**Summary:** text") or a plain one ("Summary: text"),
//! in English or in another language of the Dashboard ([`super::languages`]).

use std::sync::LazyLock;

use regex_automata::meta::Regex;

use super::citation_length;
use super::languages::{translated_term, Term};

/// What a section of a report is about (`InvestigationReportSectionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SectionKind {
    Summary,
    Impact,
    RootCause,
    Evidence,
    RuledOut,
    NextSteps,
    /// A section the model gave a name of its own.
    Other,
}

/// What a label names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Label {
    Section(SectionKind),
    /// The list OneUptime writes under a report. Where the model writes one, it is a section of
    /// its own name.
    EvidenceChecked,
}

/// A line that reads like the label of a section (`LabelLineMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LabelLine<'a> {
    /// What it names, when the word is known.
    pub(super) label: Option<Label>,
    /// What follows the label on its line.
    pub(super) body: &'a str,
    /// Whether the label stands alone on its line.
    pub(super) is_bare: bool,
    /// Its heading's level, 0 for a bold or a plain label.
    pub(super) level: usize,
}

/// The colon a label ends with, and the full-width one Chinese and Japanese write.
pub(super) const COLONS: [char; 2] = [':', '：'];

/// Brackets of either width.
const OPENING: [char; 2] = ['(', '（'];
const CLOSING: [char; 2] = [')', '）'];

/// Longer text is prose, whatever it opens with: the longest word known, with an emoji, a colon
/// and "(medium confidence)".
const MAX_LABEL_CHARS: usize = 160;

/// A longer line in bold is a sentence, not a label.
const MAX_BOLD_LABEL_CHARS: usize = 80;

/// The longest text in brackets behind a label.
const MAX_BRACKETS_CHARS: usize = 80;

/// The words before the colon of a plain label, in any script: letters with their marks and
/// joiners, spaces, and what stands in brackets.
static PLAIN_LABEL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\p{L}[\p{L}\p{M}\p{Cf} \t;,()（）]{0,60}$").ok());

/// The label a line is, when it reads like one.
pub(super) fn label_line(line: &str) -> Option<LabelLine<'_>> {
    // Four spaces or a tab make code, and "*****" is a rule across the page.
    if line.starts_with("    ") || line.starts_with('\t') || is_rule(line) {
        return None;
    }
    if let Some((level, text)) = heading(line) {
        return heading_label(text).map(|label| LabelLine { level, ..label });
    }
    bold_or_plain_label(line.trim())
}

/// Whether a line is a rule across the page: three dashes, asterisks or underscores or more.
pub(super) fn is_rule(line: &str) -> bool {
    let text = line.trim_start_matches(' ');
    let Some(mark) = text.chars().next().filter(|mark| "-*_".contains(*mark)) else {
        return false;
    };
    line.len() - text.len() <= 3
        && text.chars().all(|c| c == mark || c == ' ' || c == '\t')
        && text.chars().filter(|c| *c == mark).count() >= 3
}

/// A heading's level and its text: "### Evidence" is 3 and "Evidence".
fn heading(line: &str) -> Option<(usize, &str)> {
    let marks = line.trim_start_matches(' ');
    let text = marks.trim_start_matches('#');
    let level = marks.len() - text.len();
    let is_heading = line.len() - marks.len() <= 3
        && (1..=6).contains(&level)
        && (text.is_empty() || text.starts_with([' ', '\t']));
    is_heading.then_some((level, text))
}

/// What a heading's text names (`matchHeading`). Any heading may open a section.
fn heading_label(heading: &str) -> Option<LabelLine<'_>> {
    let text = without_closing_hashes(heading).trim();
    if text.is_empty() {
        return None;
    }
    let alone = |label| LabelLine {
        label,
        body: "",
        is_bare: true,
        level: 0,
    };
    if let Some(label) = named(bare_label(text)) {
        return Some(alone(Some(label)));
    }
    // "## Summary: text" and "## **Summary** — text".
    if let Some(label) = bold_or_plain_label(text).filter(|label| label.label.is_some()) {
        return Some(LabelLine {
            is_bare: label.body.is_empty(),
            ..label
        });
    }
    // "## Summary — text".
    if let Some((words, body)) = at_first_dash(text) {
        if let Some(label) = named(bare_label(words)) {
            let body = body.trim();
            return Some(LabelLine {
                label: Some(label),
                body,
                is_bare: body.is_empty(),
                level: 0,
            });
        }
    }
    Some(alone(None))
}

fn bold_or_plain_label(text: &str) -> Option<LabelLine<'_>> {
    if text.starts_with("**") || text.starts_with("__") {
        bold_label(text)
    } else {
        plain_label(text)
    }
}

/// "**Label**", "**Label:** text", "**Label** — text" and "**Label** (medium confidence) — text"
/// (`matchStrongLead`). Words in bold that a sentence goes on from name nothing.
fn bold_label(text: &str) -> Option<LabelLine<'_>> {
    let (inner, rest) = bold_lead(text)?;
    let words = bare_label(inner);
    if words.is_empty() {
        return None;
    }
    let behind_brackets = after_brackets(rest);
    let rest = behind_brackets.unwrap_or(rest).trim();
    let is_alone = rest.is_empty() || rest == ":" || rest == "：";
    let body = if is_alone {
        ""
    } else if let Some(body) = after_separator(rest) {
        body
    } else if inner.trim_end().ends_with(COLONS) {
        rest
    } else {
        return None;
    };
    let label = named(words);
    let is_bare = is_alone && behind_brackets.is_none() && reads_like_a_label(words);
    (label.is_some() || is_bare).then_some(LabelLine {
        label,
        body,
        is_bare,
        level: 0,
    })
}

/// The words a text opens with in bold (or bold and italic), and what follows them.
fn bold_lead(text: &str) -> Option<(&str, &str)> {
    let mark = ["**", "__"]
        .into_iter()
        .find(|mark| text.starts_with(mark))?;
    let inner = &text[mark.len()..];
    let italic = inner.chars().next().filter(|c| matches!(c, '*' | '_'));
    italic
        .and_then(|italic| closed_by(&inner[1..], Some(italic), mark))
        .or_else(|| closed_by(inner, None, mark))
}

/// A text up to the first `mark` behind its first character, and what follows that mark.
fn closed_by<'a>(text: &'a str, italic: Option<char>, mark: &str) -> Option<(&'a str, &'a str)> {
    text.char_indices().skip(1).find_map(|(at, _)| {
        let end = &text[at..];
        let behind_italic = italic
            .and_then(|italic| end.strip_prefix(italic))
            .and_then(|end| end.strip_prefix(mark));
        let rest = behind_italic.or_else(|| end.strip_prefix(mark))?;
        Some((&text[..at], rest))
    })
}

/// "Summary: text" and "摘要：text" (`matchPlainLabel`): only for a word that is known.
fn plain_label(text: &str) -> Option<LabelLine<'_>> {
    let (words, body) = text.split_once(COLONS)?;
    let words = words.trim();
    if !PLAIN_LABEL.as_ref()?.is_match(words) {
        return None;
    }
    let label = named(words)?;
    let body = body.trim();
    Some(LabelLine {
        label: Some(label),
        body,
        is_bare: body.is_empty(),
        level: 0,
    })
}

/// What a label's words name, whatever stands around them (`lookupLabel`).
fn named(words: &str) -> Option<Label> {
    if words.chars().nth(MAX_LABEL_CHARS).is_some() {
        return None;
    }
    let bare = without_colon(without_brackets_behind(without_decoration(words)));
    let english = bare
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    named_in_english(&english).or_else(|| section_of(translated_term(bare)?).map(Label::Section))
}

/// What a word of English names (`KNOWN_LABELS`): the ones a run is asked for, and others a
/// model writes for them.
fn named_in_english(words: &str) -> Option<Label> {
    Some(Label::Section(match words {
        "summary" | "tl;dr" | "tl; dr" | "tldr" => SectionKind::Summary,
        "impact" | "customer impact" | "user impact" | "business impact" | "impact assessment"
        | "impact and scope" | "scope of impact" | "blast radius" | "who is affected"
        | "what is affected" => SectionKind::Impact,
        "most likely root cause"
        | "likely root cause"
        | "probable root cause"
        | "root cause"
        | "root cause hypothesis" => SectionKind::RootCause,
        "evidence" | "key evidence" | "supporting evidence" | "key findings" | "findings" => {
            SectionKind::Evidence
        }
        "ruled out"
        | "what was ruled out"
        | "other causes ruled out"
        | "causes ruled out"
        | "other causes checked"
        | "alternatives ruled out"
        | "hypotheses ruled out"
        | "ruled out causes"
        | "ruled-out causes"
        | "ruled out hypotheses"
        | "ruled-out hypotheses" => SectionKind::RuledOut,
        "suggested next steps"
        | "next steps"
        | "recommended next steps"
        | "recommended actions"
        | "recommendations" => SectionKind::NextSteps,
        "evidence checked" => return Some(Label::EvidenceChecked),
        _ => return None,
    }))
}

/// The section a word of another language heads: the label of an impact's line heads none.
fn section_of(term: Term) -> Option<SectionKind> {
    Some(match term {
        Term::Summary => SectionKind::Summary,
        Term::Impact => SectionKind::Impact,
        Term::RootCause => SectionKind::RootCause,
        Term::Evidence => SectionKind::Evidence,
        Term::RuledOut => SectionKind::RuledOut,
        Term::NextSteps => SectionKind::NextSteps,
        Term::Users | Term::Services | Term::Slos => return None,
    })
}

/// A label without the emphasis around it and the colon inside or outside of it: "**Summary:**",
/// "**Summary**:" and "***Summary***" (`cleanLabel`).
fn bare_label(text: &str) -> &str {
    let mut label = without_colon(text.trim());
    for mark in ["**", "__", "*", "_"] {
        let inner = label
            .strip_prefix(mark)
            .and_then(|label| label.strip_suffix(mark))
            .filter(|inner| !inner.is_empty() && !inner.contains(mark));
        if let Some(inner) = inner {
            label = without_colon(inner.trim());
        }
    }
    label
}

fn without_colon(text: &str) -> &str {
    let text = text.trim_end();
    text.strip_suffix(COLONS).unwrap_or(text).trim_end()
}

/// A label without the emoji and the number a model puts in front of it.
fn without_decoration(label: &str) -> &str {
    let label = label.trim_start_matches(|c: char| c.is_whitespace() || is_pictograph(c));
    let digits = label.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return label;
    }
    label[digits..]
        .strip_prefix(['.', ')'])
        .filter(|rest| rest.starts_with([' ', '\t']))
        .map_or(label, str::trim_start)
}

fn is_pictograph(c: char) -> bool {
    matches!(c, '\u{2000}'..='\u{2BFF}' | '\u{FE0F}') || c >= '\u{1F000}'
}

/// "Most likely root cause (medium confidence)" and "最可能的根本原因（中等置信度）" without the
/// brackets behind.
fn without_brackets_behind(label: &str) -> &str {
    let label = label.trim_end();
    let Some(inside) = label.strip_suffix(CLOSING) else {
        return label;
    };
    match inside.rfind(OPENING) {
        Some(open) if !inside[open..].contains(CLOSING) => inside[..open].trim_end(),
        _ => label,
    }
}

/// What follows "(medium confidence)" when a text opens with it.
fn after_brackets(text: &str) -> Option<&str> {
    let inside = text.trim_start_matches([' ', '\t']).strip_prefix(OPENING)?;
    let end = inside.find(['(', '（', ')', '）'])?;
    let (words, rest) = inside.split_at(end);
    let is_short = !words.is_empty() && words.chars().nth(MAX_BRACKETS_CHARS).is_none();
    rest.strip_prefix(CLOSING).filter(|_| is_short)
}

/// What follows the colon or the dash behind a label.
fn after_separator(text: &str) -> Option<&str> {
    text.strip_prefix(COLONS)
        .or_else(|| text.strip_prefix(['—', '–']))
        .or_else(|| {
            let rest = text.strip_prefix('-')?;
            Some(rest.strip_prefix('-').unwrap_or(rest))
        })
        .map(str::trim)
}

/// "Summary — text" and "Summary - text" on the two sides of the first dash. A hyphen counts
/// only between spaces: "on-call" is one word (`splitAtFirstDash`).
fn at_first_dash(text: &str) -> Option<(&str, &str)> {
    text.char_indices().find_map(|(at, c)| {
        let rest = &text[at + c.len_utf8()..];
        let rest = match c {
            '—' | '–' => rest,
            '-' if text[..at].ends_with([' ', '\t']) => {
                let rest = rest.strip_prefix('-').unwrap_or(rest);
                rest.starts_with([' ', '\t']).then_some(rest)?
            }
            _ => return None,
        };
        Some((&text[..at], rest))
    })
}

/// "## Summary ##" without the closing hashes; "## C#" keeps its own.
fn without_closing_hashes(heading: &str) -> &str {
    let heading = heading.trim_end();
    let text = heading.trim_end_matches('#');
    if text.is_empty() || text.ends_with([' ', '\t']) {
        text.trim_end()
    } else {
        heading
    }
}

/// Whether words in bold read like a label of the model's own: short, no sentence, no claim with
/// its source.
fn reads_like_a_label(words: &str) -> bool {
    let title = match without_decoration(words).trim() {
        "" => words,
        title => title,
    };
    title
        .chars()
        .any(|c| !c.is_whitespace() && !"*_~`#:：.—–-".contains(c))
        && title.chars().nth(MAX_BOLD_LABEL_CHARS).is_none()
        && !title.ends_with(['.', '!', '?', '。', '！', '？', '؟', '।'])
        && !title
            .match_indices('[')
            .any(|(at, _)| citation_length(&title[at..]).is_some())
}

#[cfg(test)]
#[path = "labels_tests.rs"]
mod tests;
