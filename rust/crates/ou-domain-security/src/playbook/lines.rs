//! What a case's timeline says of its playbooks (`Utils/SecurityCase/SecurityCaseMarkdown.ts`),
//! and a step's own text with the case's values in it. What people wrote - a playbook's name, a
//! case's title - stays text in a line.

use ou_markdown::escape::escape_markdown_value;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

fn line(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn text(value: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(value)
}

/// `value`, each as code (`valueList`).
pub fn value_list<S: AsRef<str>>(values: &[S]) -> MarkdownText {
    let codes: Vec<MarkdownText> = values
        .iter()
        .map(|value| FeedMarkdown::code(value.as_ref()))
        .collect();
    let items: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&items, ", ")
}

/// A step of a playbook, as a line names it.
#[derive(Debug, Clone, Copy)]
pub struct StepName<'a> {
    /// The playbook's name.
    pub playbook: &'a str,
    /// The step's number, from 1.
    pub number: usize,
    /// What the step is called.
    pub title: &'a str,
}

/// `playbookStartedMarkdown`.
pub fn playbook_started(playbook: &str, trigger: &str) -> MarkdownText {
    let when = match trigger {
        "Case Opened" => "when the case opened",
        "Detection Added" => "for a new detection",
        "Triaged as Likely Malicious" => "when AI triage read the case as Likely Malicious",
        _ => "by hand",
    };
    line(
        &["▶️ Started playbook **", "** ", "."],
        &[text(playbook), text(when)],
    )
}

/// `playbookCancelledMarkdown`.
pub fn playbook_cancelled(playbook: &str) -> MarkdownText {
    line(&["⏹️ Cancelled playbook **", "**."], &[text(playbook)])
}

/// `playbookFinishedMarkdown`.
pub fn playbook_finished(
    playbook: &str,
    succeeded: usize,
    skipped: usize,
    failed: usize,
) -> MarkdownText {
    let mut parts = vec![format!(
        "{succeeded} step{} ran",
        if succeeded == 1 { "" } else { "s" }
    )];
    if skipped > 0 {
        parts.push(format!("{skipped} skipped"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed and the run went on"));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::from).collect();
    let parts = FeedMarkdown::join(&parts, ", ");
    line(
        &["🏁 Playbook **", "** finished: ", "."],
        &[text(playbook), MarkdownArg::Markdown(&parts)],
    )
}

/// `playbookStoppedMarkdown`.
pub fn playbook_stopped(playbook: &str, number: usize, reason: &str) -> MarkdownText {
    let number = number.to_string();
    if reason.is_empty() {
        return line(
            &["🏁 Playbook **", "** stopped at step ", ", as it says to."],
            &[text(playbook), text(&number)],
        );
    }
    line(
        &["🏁 Playbook **", "** stopped at step ", ": ", ""],
        &[text(playbook), text(&number), text(reason)],
    )
}

/// `playbookFailedMarkdown`.
pub fn playbook_failed(step: StepName<'_>) -> MarkdownText {
    line(
        &["❌ Playbook **", "** stopped: step ", " (", ") failed."],
        &[
            text(step.playbook),
            text(&step.number.to_string()),
            text(step.title),
        ],
    )
}

/// `playbookStepMarkdown`.
pub fn playbook_step(step: StepName<'_>, summary: &MarkdownText) -> MarkdownText {
    line(
        &["⚙️ **", "**, step ", " (", "): ", ""],
        &[
            text(step.playbook),
            text(&step.number.to_string()),
            text(step.title),
            MarkdownArg::Markdown(summary),
        ],
    )
}

/// `oneStepRunMarkdown`.
pub fn one_step(summary: &MarkdownText) -> MarkdownText {
    line(&["⚙️ ", ""], &[MarkdownArg::Markdown(summary)])
}

/// `oneStepRunFailedMarkdown`.
pub fn one_step_failed(title: &str) -> MarkdownText {
    line(&["❌ ", " did not finish."], &[text(title)])
}

/// `aiStepRunMarkdown`.
pub fn ai_step(ai_name: &str, summary: &MarkdownText) -> MarkdownText {
    line(
        &["🤖 **", ":** ", ""],
        &[text(ai_name), MarkdownArg::Markdown(summary)],
    )
}

/// `aiStepRunFailedMarkdown`.
pub fn ai_step_failed(ai_name: &str, title: &str) -> MarkdownText {
    line(
        &["❌ **", ":** ", " did not finish."],
        &[text(ai_name), text(title)],
    )
}

/// `approvalRequestedMarkdown`: the step waits, and on what it would act.
pub fn approval_requested(step: StepName<'_>, targets: &[String]) -> MarkdownText {
    let on = if targets.is_empty() {
        MarkdownText::default()
    } else {
        line(&[" on ", ""], &[MarkdownArg::Markdown(&value_list(targets))])
    };
    line(
        &["⏸️ Playbook **", "** is waiting for approval to run step ", " (", ")", "."],
        &[
            text(step.playbook),
            text(&step.number.to_string()),
            text(step.title),
            MarkdownArg::Markdown(&on),
        ],
    )
}

/// `approvalDecidedMarkdown`: who said so is who the line is credited to; `from` says where from
/// when not the case's page.
pub fn approval_decided(
    step: StepName<'_>,
    is_approved: bool,
    targets: &[String],
    left_out: &[String],
    from: Option<&str>,
) -> MarkdownText {
    let from = from.map_or_else(MarkdownText::default, |from| {
        line(&[", from ", ""], &[text(from)])
    });
    let number = step.number.to_string();
    if !is_approved {
        return line(
            &["👎 Rejected step ", " (", ") of playbook **", "**", ", which ends the run."],
            &[
                text(&number),
                text(step.title),
                text(step.playbook),
                MarkdownArg::Markdown(&from),
            ],
        );
    }
    let values = |before: &str, values: &[String]| {
        if values.is_empty() {
            MarkdownText::default()
        } else {
            line(&[before, ""], &[MarkdownArg::Markdown(&value_list(values))])
        }
    };
    let (targets, left_out) = (
        values(" for ", targets),
        values(", leaving out ", left_out),
    );
    line(
        &["👍 Approved step ", " (", ") of playbook **", "**", "", "", "."],
        &[
            text(&number),
            text(step.title),
            text(step.playbook),
            MarkdownArg::Markdown(&targets),
            MarkdownArg::Markdown(&left_out),
            MarkdownArg::Markdown(&from),
        ],
    )
}

/// `targetUndoneMarkdown`.
pub fn target_undone(
    step: StepName<'_>,
    undo_title: &str,
    value: &str,
    detail: &str,
) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    line(
        &["↩️ ", ": ", " ", ", undoing step ", " (", ") of playbook **", "**."],
        &[
            text(undo_title),
            MarkdownArg::Markdown(&value),
            text(detail),
            text(&step.number.to_string()),
            text(step.title),
            text(step.playbook),
        ],
    )
}

/// `playbookInterruptedMarkdown`.
pub fn playbook_interrupted(playbook: &str) -> MarkdownText {
    line(
        &["❌ Playbook **", "** stopped without finishing: the worker running it was restarted or timed out. Run it again from the case."],
        &[text(playbook)],
    )
}

/// Who did something to a case, in the words after it (`byActor`).
fn by_actor(playbook: Option<&str>, ai_name: Option<&str>) -> MarkdownText {
    match (ai_name, playbook) {
        (Some(ai_name), _) => line(&[" (by **", "**)"], &[text(ai_name)]),
        (None, Some(playbook)) => line(&[" (playbook **", "**)"], &[text(playbook)]),
        (None, None) => MarkdownText::default(),
    }
}

/// `incidentDeclaredMarkdown`, on the case.
pub fn incident_declared(
    number: &str,
    url: &str,
    playbook: Option<&str>,
    ai_name: Option<&str>,
) -> MarkdownText {
    let by = by_actor(playbook, ai_name);
    line(
        &["🚨 Declared incident [", "](", ")", "."],
        &[text(number), text(url), MarkdownArg::Markdown(&by)],
    )
}

/// `incidentDeclaredFromCaseMarkdown`, on the incident.
pub fn incident_declared_from_case(case_number: &str, case_url: &str) -> MarkdownText {
    line(
        &["🛡️ Declared from security case [", "](", ")."],
        &[text(case_number), text(case_url)],
    )
}

/// What a step's own text may name of the case (`SecurityCaseTemplateValues`), and a summary says
/// of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaseValues {
    /// Its number, as the project writes it.
    pub number: String,
    /// Its title.
    pub title: String,
    /// Its priority, as the project names it.
    pub priority: String,
    /// Its status, as the project names it.
    pub status: String,
    /// Who it is assigned to, or "Unassigned".
    pub assignee: String,
    /// Its page.
    pub url: String,
    /// The users, hosts and addresses it is about.
    pub entities: String,
    /// How many detections it holds.
    pub detections: String,
}

impl CaseValues {
    fn get(&self, name: &str) -> Option<&str> {
        Some(match name {
            "number" => &self.number,
            "title" => &self.title,
            "priority" => &self.priority,
            "status" => &self.status,
            "assignee" => &self.assignee,
            "url" => &self.url,
            "entities" => &self.entities,
            "detections" => &self.detections,
            _ => return None,
        })
    }

    /// `template` with each `{{case.…}}` it names filled in as text; one it does not know stays
    /// as written (`renderSecurityCaseTemplate`).
    pub fn render(&self, template: &str) -> MarkdownText {
        let mut rendered = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find("{{") {
            rendered.push_str(&rest[..start]);
            let placeholder = &rest[start..];
            match read_placeholder(placeholder) {
                Some((name, length)) => {
                    match self.get(name) {
                        Some(value) => rendered.push_str(&escape_markdown_value(value, false)),
                        None => rendered.push_str(&placeholder[..length]),
                    }
                    rest = &placeholder[length..];
                }
                None => {
                    rendered.push('{');
                    rest = &placeholder[1..];
                }
            }
        }
        rendered.push_str(rest);
        FeedMarkdown::as_markdown(&rendered)
    }
}

/// The name in a `{{ case.name }}` that `text` starts with, and how long that is
/// (`PLACEHOLDER_PATTERN`).
fn read_placeholder(text: &str) -> Option<(&str, usize)> {
    let space = |text: &str| -> Option<usize> {
        let end = text
            .char_indices()
            .find(|(_, c)| !ou_model_hooks::js::is_space(*c))
            .map_or(text.len(), |(at, _)| at);
        (text[..end].chars().count() <= 8).then_some(end)
    };
    let inner = text.strip_prefix("{{")?;
    let inner = &inner[space(inner)?..];
    let inner = inner.strip_prefix("case.")?;
    let end = inner
        .find(|c: char| !c.is_ascii_alphabetic())
        .filter(|end| (1..=40).contains(end))?;
    let (name, after) = inner.split_at(end);
    let after = after[space(after)?..].strip_prefix("}}")?;
    Some((name, text.len() - after.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: StepName<'_> = StepName {
        playbook: "Contain",
        number: 2,
        title: "Block the address",
    };

    #[test]
    fn a_run_s_lines_read_as_node_words_them() {
        assert_eq!(
            playbook_finished("Contain", 1, 2, 0).as_str(),
            "🏁 Playbook **Contain** finished: 1 step ran, 2 skipped."
        );
        assert_eq!(
            playbook_step(STEP, &line(&["done"], &[])).as_str(),
            "⚙️ **Contain**, step 2 (Block the address): done"
        );
        assert_eq!(
            approval_requested(STEP, &["203.0.113.9".to_string()]).as_str(),
            "⏸️ Playbook **Contain** is waiting for approval to run step 2 (Block the address) on `203.0.113.9`."
        );
        assert_eq!(
            approval_decided(
                STEP,
                true,
                &["a".to_string()],
                &["b".to_string()],
                Some("Slack")
            )
            .as_str(),
            "👍 Approved step 2 (Block the address) of playbook **Contain** for `a`, leaving out `b`, from Slack."
        );
        assert_eq!(
            approval_decided(STEP, false, &[], &[], None).as_str(),
            "👎 Rejected step 2 (Block the address) of playbook **Contain**, which ends the run."
        );
        assert_eq!(
            incident_declared("INC-7", "https://x/7", None, Some("OneUptime AI")).as_str(),
            "🚨 Declared incident [INC-7](https://x/7) (by **OneUptime AI**)."
        );
        assert_eq!(
            playbook_stopped("Contain", 3, "").as_str(),
            "🏁 Playbook **Contain** stopped at step 3, as it says to."
        );
    }

    #[test]
    fn a_template_names_the_case_and_keeps_what_it_does_not_know() {
        let values = CaseValues {
            number: "CASE-7".to_string(),
            title: "Odd *sign-ins*".to_string(),
            ..CaseValues::default()
        };
        assert_eq!(
            values
                .render("{{case.number}}: {{ case.title }} {{case.owner}} {{{case.number}} {{x}}")
                .as_str(),
            "CASE-7: Odd \\*sign-ins\\* {{case.owner}} {CASE-7 {{x}}"
        );
    }
}
