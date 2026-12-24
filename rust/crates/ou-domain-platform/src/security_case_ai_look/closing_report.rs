//! The report OneUptime AI closes a case with (Node's `SecurityCaseClosingReport`): what happened,
//! its impact, what was done, what was fixed and what to watch. Written from the case's records and
//! OneUptime's own checks alone, in English and in UTC, so everyone reads the same; no model writes
//! a word of it. A title, an address and a name are text in it, never markup.

use super::action_log::ActionRow;
use super::limits::{ActionKind, ActionStatus};
use super::words::action_title;
use crate::security_case_step_checks::response_plan::{
    is_response_step_of_kind, ResponsePhase, ResponsePlan, ResponseStep,
    RESPONSE_STEP_KINDS as KINDS,
};
use crate::security_case_step_checks::types::{
    word_step_check_sentence_english_utc, SecurityCaseStepCheckState as CheckState,
};
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_security::mitre::describe_mitre_id;
use std::collections::HashSet;

/// The most entities the report names.
const MAX_ENTITIES: usize = 10;

/// What the report is written from (`ClosingReportInput`).
#[derive(Debug, Clone)]
pub(super) struct ReportFacts<'a> {
    /// The case's number, as people know it.
    pub(super) number: &'a str,
    pub(super) title: &'a str,
    /// What it closes as.
    pub(super) verdict: &'a str,
    pub(super) first_detected_at: Option<DateTime<Utc>>,
    pub(super) last_detected_at: Option<DateTime<Utc>>,
    pub(super) detection_count: i32,
    /// The rule that opened the case, or its detection's title.
    pub(super) opened_by: Option<&'a str>,
    pub(super) entities: &'a [SecurityEntity],
    pub(super) mitre_tactics: &'a [String],
    pub(super) has_incident: bool,
    pub(super) plan: &'a ResponsePlan,
    /// OneUptime AI's log of the case.
    pub(super) log: &'a [ActionRow],
    /// The blocks the case made that still stand, and until when.
    pub(super) blocks: &'a [(String, Option<DateTime<Utc>>)],
    pub(super) ai_name: &'a str,
}

/// The report (`buildSecurityCaseClosingReport`).
pub(super) fn write(facts: &ReportFacts<'_>) -> String {
    let sections = [
        ("### What happened\n\n", list(&what_happened(facts))),
        ("### The impact\n\n", list(&the_impact(facts))),
        ("### What was done\n\n", what_was_done(facts)),
        ("### What was fixed\n\n", what_was_fixed(facts)),
        ("### What to watch\n\n", list(&what_to_watch(facts))),
    ]
    .map(|(heading, body)| FeedMarkdown::builder().lit(heading).markdown(&body).build());
    let sections: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&sections, "\n\n").into_string()
}

/// A moment as the report writes it.
fn time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn list(lines: &[MarkdownText]) -> MarkdownText {
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&lines, None)
}

/// A line whose every part of `parts` at an odd place is a value.
fn line(parts: &[&str]) -> MarkdownText {
    let mut builder = FeedMarkdown::builder();
    for (place, part) in parts.iter().enumerate() {
        builder = if place % 2 == 0 {
            builder.lit(part)
        } else {
            builder.text(part)
        };
    }
    builder.build()
}

/// A step as the plan words it.
pub(super) fn step_words(step: &ResponseStep) -> String {
    let words = step.english_title();
    if words.is_empty() {
        step.key.clone()
    } else {
        words
    }
}

/// What OneUptime's own check says of a step.
fn check_words(step: &ResponseStep) -> Option<String> {
    let check = step.check.as_ref()?;
    Some(word_step_check_sentence_english_utc(
        &check.evidence.sentence,
    ))
}

fn what_happened(facts: &ReportFacts<'_>) -> Vec<MarkdownText> {
    let mut lines = vec![match facts.opened_by {
        Some(rule) => line(&[
            "The detection **",
            rule,
            "** opened ",
            facts.number,
            ": ",
            facts.title,
            ".",
        ]),
        None => line(&["", facts.number, ": ", facts.title, "."]),
    }];
    if let (Some(first), Some(last)) = (facts.first_detected_at, facts.last_detected_at) {
        lines.push(line(&[
            "It fired ",
            &facts.detection_count.to_string(),
            " time(s), first at ",
            &time(first),
            " and last at ",
            &time(last),
            ".",
        ]));
    }
    if !facts.entities.is_empty() {
        let entities: Vec<MarkdownText> = facts
            .entities
            .iter()
            .take(MAX_ENTITIES)
            .map(|entity| {
                FeedMarkdown::builder()
                    .markdown(&FeedMarkdown::code(&entity.value))
                    .lit(" (")
                    .text(&entity.entity_type)
                    .lit(")")
                    .build()
            })
            .collect();
        let entities: Vec<MarkdownArg<'_>> = entities.iter().map(MarkdownArg::Markdown).collect();
        lines.push(
            FeedMarkdown::builder()
                .lit("It is about ")
                .markdown(&FeedMarkdown::join(&entities, ", "))
                .lit(".")
                .build(),
        );
    }
    if !facts.mitre_tactics.is_empty() {
        let tactics: Vec<String> = facts
            .mitre_tactics
            .iter()
            .map(|tactic| describe_mitre_id(tactic))
            .collect();
        lines.push(line(&["ATT&CK: ", &tactics.join(", "), "."]));
    }
    lines.push(line(&["Verdict: **", facts.verdict, "**."]));
    lines
}

fn the_impact(facts: &ReportFacts<'_>) -> Vec<MarkdownText> {
    let checked = |kind: &str| {
        let mut steps = facts.plan.steps.iter();
        steps
            .find(|step| is_response_step_of_kind(&step.key, kind))
            .and_then(check_words)
    };
    let mut lines = Vec::new();
    if let Some(words) = checked(KINDS.requests) {
        lines.push(line(&["", &words, ""]));
    }
    if facts.has_incident {
        lines.push(line(&["An incident was declared for the case."]));
    } else if let Some(words) = checked(KINDS.incident) {
        lines.push(line(&["", &words, ""]));
    }
    if lines.is_empty() {
        lines.push(line(&[
            "OneUptime has no record of the case's requests reaching the app.",
        ]));
    }
    lines
}

fn what_was_done(facts: &ReportFacts<'_>) -> MarkdownText {
    let steps = &facts.plan.steps;
    let in_plan: HashSet<&str> = steps.iter().map(|step| step.key.as_str()).collect();
    let mut by_ai: HashSet<&str> = HashSet::new();
    let mut lines = Vec::new();
    for row in facts.log {
        let is_told = !matches!(
            row.log.kind,
            ActionKind::CloseCase | ActionKind::HandToPeople | ActionKind::StepForPeople
        );
        if row.log.status != ActionStatus::Done || !is_told {
            continue;
        }
        // A step of the plan says it below, with who did it and its check.
        let step = row.log.step_key.as_deref();
        if let Some(step) = step.filter(|step| in_plan.contains(step)) {
            by_ai.insert(step);
            continue;
        }
        let title = action_title(row.log.kind, row.log.status, row.target.as_deref(), None);
        lines.push(match row.log.done_at {
            Some(at) => line(&["", &title, " - ", facts.ai_name, ", ", &time(at), "."]),
            None => line(&["", &title, " - ", facts.ai_name, "."]),
        });
    }
    let done = steps.iter().filter(|step| {
        step.is_done && !matches!(step.phase, ResponsePhase::Close | ResponsePhase::Fix)
    });
    for step in done {
        let by = if by_ai.contains(step.key.as_str()) {
            facts.ai_name
        } else if let Some(person) = step.done_by_name.as_deref() {
            person
        } else if step.is_checked_by_oneuptime {
            "OneUptime's check"
        } else {
            "the case"
        };
        let words = step_words(step);
        lines.push(match check_words(step) {
            Some(check) => line(&["", &words, " - ", by, ". Checked: ", &check, ""]),
            None => line(&["", &words, " - ", by, "."]),
        });
    }
    if lines.is_empty() {
        return line(&["Nothing was done on the case."]);
    }
    list(&lines)
}

fn what_was_fixed(facts: &ReportFacts<'_>) -> MarkdownText {
    let lines: Vec<MarkdownText> = facts
        .plan
        .steps
        .iter()
        .filter(|step| step.phase == ResponsePhase::Fix)
        .map(|step| {
            let words = step_words(step);
            match check_words(step) {
                _ if !step.is_done => line(&["", &words, " - not done."]),
                Some(check) => line(&["", &words, " - done. Checked: ", &check, ""]),
                None => line(&["", &words, " - done."]),
            }
        })
        .collect();
    if lines.is_empty() {
        return line(&["Nothing needed fixing."]);
    }
    list(&lines)
}

fn what_to_watch(facts: &ReportFacts<'_>) -> Vec<MarkdownText> {
    let mut lines: Vec<MarkdownText> = facts
        .blocks
        .iter()
        .map(|(value, expires_at)| {
            let value = FeedMarkdown::code(value);
            let block = FeedMarkdown::builder()
                .lit("The block on ")
                .markdown(&value);
            match expires_at {
                Some(at) => block
                    .lit(" ends at ")
                    .text(&time(*at))
                    .lit(". If the address comes back, its detection opens a new case.")
                    .build(),
                None => block.lit(" stays until someone lifts it.").build(),
            }
        })
        .collect();
    for step in &facts.plan.steps {
        let state = step.check.as_ref().map(|check| check.state);
        if state == Some(CheckState::LooksDone) {
            lines.push(line(&[
                "",
                &step_words(step),
                ": OneUptime sees it done, but cannot prove it. Watch it.",
            ]));
        }
    }
    if lines.is_empty() {
        lines.push(line(&["Nothing is left to watch on this case."]));
    }
    lines
}

#[cfg(test)]
#[path = "closing_report_tests.rs"]
mod tests;
