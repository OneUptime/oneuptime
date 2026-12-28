//! What an AI report says, read by its headings as the Dashboard's card reads it, in every
//! language of the Dashboard (`InvestigationReport.ts`).
//!
//! A team's notes for OneUptime AI may ask for another language ("用中文回复"), and a report is then
//! written in it, headings included. One table of words keeps both sides together: a run that
//! read such notes is told the words, and by the same words the card lays the report out and the
//! server reads its summary, its root cause, the causes it ruled out and its next steps, and takes
//! the word "Summary" off a short summary.

mod instructions;
mod labels;
mod languages;
mod sections;
mod short_summary;

pub use instructions::with_ai_context;
pub(crate) use short_summary::flatten_summary;

use labels::SectionKind;
use ou_markdown::WORD_JOINER;
use sections::{list_item, Report};

/// How far a step may be indented.
const MAX_STEP_INDENT: usize = 3;

/// A report's summary, as it is written (`parseInvestigationReport(...).summary`).
pub(crate) fn summary_section(markdown: &str) -> Option<String> {
    section(markdown, SectionKind::Summary)
}

/// A report's most likely root cause, as it is written.
pub fn extract_root_cause_section(markdown: &str) -> Option<String> {
    section(markdown, SectionKind::RootCause)
}

/// The next steps a report suggests, as they are written.
pub fn next_steps_section(markdown: &str) -> Option<String> {
    section(markdown, SectionKind::NextSteps)
}

fn section(markdown: &str, wanted: SectionKind) -> Option<String> {
    Report::read(markdown).section(wanted).map(str::to_string)
}

/// A report in one or two plain sentences (`InvestigationReportSummary.fromReport`): its summary,
/// else its root cause, else, where it has neither, what it says; without its citations, and as
/// short as a short summary. `None` when that says nothing.
pub fn report_summary(markdown: &str) -> Option<String> {
    let report = Report::read(markdown);
    let text = report
        .section(SectionKind::Summary)
        .or_else(|| report.section(SectionKind::RootCause))
        .unwrap_or(&report.text);
    // A posted report has a word joiner after each bracket that a link or another citation
    // follows.
    let text = text.replace(&format!("]{WORD_JOINER}"), "]");
    flatten_summary(&without_citations(&text))
}

/// The first of the next steps a report suggests, in one or two plain sentences
/// (`InvestigationReportSummary.nextStepFromReport`). `None` when it suggests none.
pub(crate) fn first_next_step(markdown: &str) -> Option<String> {
    let steps = next_steps_section(markdown)?;
    flatten_summary(&without_citations(&first_step(&steps)))
}

/// The first step of a list, with the lines it goes on over; of a text without a list, its first
/// paragraph.
fn first_step(steps: &str) -> String {
    let is_blank = |line: &str| line.trim().is_empty();
    let lines: Vec<&str> = steps.lines().collect();
    let start = lines.iter().position(|line| step(line).is_some());
    let start = start.or_else(|| lines.iter().position(|line| !is_blank(line)));
    let mut lines = lines.into_iter().skip(start.unwrap_or_default());
    let first = lines.next().map(|line| step(line).unwrap_or(line));
    let rest = lines.take_while(|line| !is_blank(line) && step(line).is_none());
    let words: Vec<&str> = first.into_iter().chain(rest).map(str::trim).collect();
    words.join(" ")
}

/// The text of a step: of an item of a list that is no detail of the one above it.
fn step(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    list_item(line).filter(|_| indent <= MAX_STEP_INDENT)
}

/// The causes a report ruled out, at most `max`, each as its item is written: with the reason,
/// and with the lines the item goes on over. A report may list them within another section: "##
/// Root cause", then "### Ruled out".
pub(crate) fn extract_ruled_out_causes(markdown: &str, max: usize) -> Vec<String> {
    let report = Report::read(markdown);
    let own = report.section(SectionKind::RuledOut).map(str::to_string);
    let within = |(_, text): &(SectionKind, String)| section(text, SectionKind::RuledOut);
    let Some(section) = own.or_else(|| report.sections.iter().find_map(within)) else {
        return Vec::new();
    };
    let mut causes: Vec<String> = Vec::new();
    let mut is_open = false;
    for line in section.lines() {
        if let Some(cause) = list_item(line) {
            causes.push(cause.to_string());
            is_open = true;
        } else if line.trim().is_empty() {
            is_open = false;
        } else if let Some(cause) = causes.last_mut().filter(|_| is_open) {
            cause.push(' ');
            cause.push_str(line.trim());
        }
    }
    causes.retain(|cause| !cause.is_empty());
    causes.truncate(max);
    causes
}

/// The length of the citation a text opens with ("[C3]").
fn citation_length(text: &str) -> Option<usize> {
    let digits = text.strip_prefix("[C")?;
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    ((1..=3).contains(&count) && digits[count..].starts_with(']')).then_some(count + 3)
}

/// A text without its citations, and without the space one leaves before a full stop: "dry
/// [C1]." reads "dry.".
fn without_citations(text: &str) -> String {
    let mut left = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        left.push_str(&rest[..at]);
        rest = &rest[at..];
        let length = citation_length(rest);
        if length.is_none() {
            left.push('[');
        }
        rest = &rest[length.unwrap_or(1)..];
    }
    left.push_str(rest);

    let mut text = String::with_capacity(left.len());
    for c in left.chars() {
        if ".,;:!?。，、；：！？".contains(c) {
            text.truncate(text.trim_end_matches([' ', '\t']).len());
        }
        text.push(c);
    }
    text
}

#[cfg(test)]
mod tests;
