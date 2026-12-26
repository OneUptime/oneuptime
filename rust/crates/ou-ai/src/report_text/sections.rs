//! A report cut into its sections, as the Dashboard's card cuts it (`parseInvestigationReport`).

use super::labels::{is_rule, label_line, Label, LabelLine, SectionKind};
use crate::investigation_report::analysis_of;

/// What OneUptime's note begins with when a limit stopped a run (`AI_RUN_STOP_NOTE_OPENINGS`).
const STOP_NOTE_OPENINGS: [&str; 3] = [
    "This run stopped ",
    "This investigation stopped ",
    "This answer stopped ",
];

/// How deep a bold or a plain label sits: below every heading.
const BELOW_HEADINGS: usize = 7;

/// What the model wrote of a report: OneUptime's heading, its list of the evidence, the note of a
/// limit and the last line are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) text: String,
    /// Its sections in order, each with what stands under its label. A label with nothing under
    /// it is none.
    pub(super) sections: Vec<(SectionKind, String)>,
}

impl Report {
    pub(super) fn read(markdown: &str) -> Self {
        let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines: Vec<&str> = analysis_of(&markdown).split('\n').collect();
        let is_code = code_lines(&lines);
        lines.truncate(end_of_analysis(&lines, &is_code));

        let candidates = candidates(&lines, &is_code);
        let starts = section_starts(&lines, &candidates);
        let ends = starts
            .iter()
            .skip(1)
            .map(|start| start.at)
            .chain([lines.len()]);
        let sections = starts
            .iter()
            .zip(ends)
            .map(|(start, end)| {
                let below = lines[start.at + 1..end].join("\n");
                let text = format!("{}\n{below}", start.body).trim().to_string();
                (start.kind, text)
            })
            .filter(|(_, text)| !text.is_empty())
            .collect();
        Self {
            text: lines.join("\n").trim().to_string(),
            sections,
        }
    }

    /// What its first section of a kind says.
    pub(super) fn section(&self, wanted: SectionKind) -> Option<&str> {
        self.sections
            .iter()
            .find(|(kind, _)| *kind == wanted)
            .map(|(_, text)| text.as_str())
    }
}

/// Which lines belong to a fenced block of code, the fences included: nothing in one is a label.
/// A block that is not closed runs to the end, as it is drawn (`markFencedLines`).
fn code_lines(lines: &[&str]) -> Vec<bool> {
    let mut open: Option<&str> = None;
    lines
        .iter()
        .map(|line| {
            let Some((marks, info)) = fence(line) else {
                return open.is_some();
            };
            match open {
                // "```a```" is code within a line.
                None if marks.starts_with('`') && info.contains('`') => return false,
                None => open = Some(marks),
                Some(opened) if marks.starts_with(opened) && info.trim().is_empty() => open = None,
                Some(_) => {}
            }
            true
        })
        .collect()
}

/// A line's fence, three backticks or tildes or more, and what follows it.
fn fence(line: &str) -> Option<(&str, &str)> {
    let text = line.trim_start_matches([' ', '\t']);
    let mark = text
        .chars()
        .next()
        .filter(|mark| matches!(mark, '`' | '~'))?;
    let info = text.trim_start_matches(mark);
    let length = text.len() - info.len();
    (length >= 3).then(|| text.split_at(length))
}

/// Where the model's text ends: before the note of a limit that stopped the run, which is the
/// last line and a paragraph of its own (`takeStopNote`).
fn end_of_analysis(lines: &[&str], is_code: &[bool]) -> usize {
    let is_blank = |at: usize| lines[at].trim().is_empty();
    let Some(last) = (0..lines.len()).rev().find(|at| !is_blank(*at)) else {
        return 0;
    };
    let is_paragraph = last.checked_sub(1).is_none_or(is_blank);
    if is_paragraph && !is_code[last] && is_stop_note(lines[last]) {
        last
    } else {
        last + 1
    }
}

/// Whether a line is OneUptime's note of a limit that stopped a run: in italics from end to end
/// (`isRunStopNoteLine`).
fn is_stop_note(line: &str) -> bool {
    line.trim()
        .strip_prefix('_')
        .and_then(|note| note.strip_suffix('_'))
        .is_some_and(|note| {
            STOP_NOTE_OPENINGS
                .iter()
                .any(|opening| note.starts_with(opening))
        })
}

/// A line that may start a section.
struct Candidate<'a> {
    at: usize,
    line: LabelLine<'a>,
}

impl Candidate<'_> {
    /// The section it names, when the word is known.
    fn kind(&self) -> Option<SectionKind> {
        match self.line.label {
            Some(Label::Section(kind)) => Some(kind),
            _ => None,
        }
    }
}

/// The lines that read like a label (`findSectionCandidates`): one whose word is known, and one
/// that stands alone. An indented line within a list goes on with its item and names nothing.
fn candidates<'a>(lines: &[&'a str], is_code: &[bool]) -> Vec<Candidate<'a>> {
    let mut found = Vec::new();
    let mut in_list = false;
    for (at, line) in lines.iter().copied().enumerate() {
        if is_code[at] || line.trim().is_empty() {
            continue;
        }
        if is_rule(line) {
            in_list = false;
        } else if list_item(line).is_some() {
            in_list = true;
        } else if !line.starts_with([' ', '\t']) {
            in_list = false;
        } else if in_list {
            continue;
        }
        if let Some(line) = label_line(line) {
            let candidate = Candidate { at, line };
            if candidate.kind().is_some() || candidate.line.is_bare {
                found.push(candidate);
            }
        }
    }
    found
}

/// The text of a list's item, without its bullet or number.
pub(super) fn list_item(line: &str) -> Option<&str> {
    let line = line.trim_start_matches([' ', '\t']);
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let text = match digits {
        0 => line.strip_prefix(['-', '*', '+']),
        1..=3 => line[digits..].strip_prefix(['.', ')']),
        _ => None,
    }?;
    (text.is_empty() || text.starts_with([' ', '\t'])).then(|| text.trim())
}

/// Where a section starts, and what follows its label on the line.
struct Start<'a> {
    at: usize,
    kind: SectionKind,
    body: &'a str,
    level: usize,
    /// How deep the labels of the groups under it sit, when it opens with one.
    group_rank: Option<usize>,
}

/// The labels a report is cut at (`resolveSectionStarts`).
///
/// A word that is known starts a section wherever it stands. Any other label starts one of its
/// own name only behind the first known one, and only when it is no part of the section it stands
/// in: a deeper heading, the first label under a label without a text of its own with those that
/// follow it at its depth ("## Most likely root cause", then "### Pool exhaustion"), or a label
/// with nothing under it ("**Confidence: medium**"). "Ruled out" and "Impact" are such a part
/// too, where a section's findings are grouped under them.
fn section_starts<'a>(lines: &[&str], candidates: &[Candidate<'a>]) -> Vec<Start<'a>> {
    // The lines with a text before each line: whether there is one between two is then one look.
    let mut texts_before = vec![0_usize];
    for line in lines {
        let before = texts_before.last().copied().unwrap_or_default();
        texts_before.push(before + usize::from(!line.trim().is_empty()));
    }
    let has_text = |from: usize, to: usize| from < to && texts_before[to] > texts_before[from];
    // A heading as high as the one before it, or higher, stands beside it and not under it.
    let is_beside = |open: usize, level: usize| open > 0 && level > 0 && level <= open;

    let mut has_body = vec![false; candidates.len()];
    for (position, candidate) in candidates.iter().enumerate().rev() {
        let next = candidates.get(position + 1);
        has_body[position] = has_text(candidate.at + 1, next.map_or(lines.len(), |next| next.at))
            || next.is_some_and(|next| {
                next.kind().is_none()
                    && !is_beside(candidate.line.level, next.line.level)
                    && has_body[position + 1]
            });
    }

    let mut starts: Vec<Start<'a>> = Vec::new();
    for (candidate, has_body) in candidates.iter().zip(has_body) {
        let level = candidate.line.level;
        let known = candidate.kind();
        let open = starts.last_mut();
        let is_deeper = open.as_ref().is_some_and(|open| {
            open.kind != SectionKind::Other && open.level > 0 && level > open.level
        });
        let is_first_under = open.as_ref().is_some_and(|open| {
            open.body.is_empty()
                && !has_text(open.at + 1, candidate.at)
                && !is_beside(open.level, level)
        });
        let groups_findings = matches!(known, Some(SectionKind::RuledOut | SectionKind::Impact))
            && (is_deeper || is_first_under);
        let kind = match (known, open) {
            (Some(kind), _) if !groups_findings => kind,
            // Before the first known section, a label belongs to what the report opens with.
            (_, None) => continue,
            (_, Some(open)) => {
                let rank = if level > 0 { level } else { BELOW_HEADINGS };
                if is_deeper {
                    continue;
                }
                if is_first_under {
                    open.group_rank = Some(rank);
                    continue;
                }
                if !has_body || open.group_rank.is_some_and(|group| rank >= group) {
                    continue;
                }
                SectionKind::Other
            }
        };
        starts.push(Start {
            at: candidate.at,
            kind,
            body: candidate.line.body,
            level,
            group_rank: None,
        });
    }
    starts
}

#[cfg(test)]
#[path = "sections_tests.rs"]
mod tests;
