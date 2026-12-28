//! What a case's timeline says of its playbooks (`Utils/SecurityCase/SecurityCaseMarkdown.ts`),
//! and a step's own text with the case's values in it. What people wrote - a playbook's name, a
//! case's title - stays text in a line.

use ou_config::{TextRoom, MAX_FILLED_MB};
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
        line(
            &[" on ", ""],
            &[MarkdownArg::Markdown(&value_list(targets))],
        )
    };
    line(
        &[
            "⏸️ Playbook **",
            "** is waiting for approval to run step ",
            " (",
            ")",
            ".",
        ],
        &[
            text(step.playbook),
            text(&step.number.to_string()),
            text(step.title),
            MarkdownArg::Markdown(&on),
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
    /// as written (`renderSecurityCaseTemplate`), and so does one that there is no room for
    /// ([`MAX_FILLED_MB`]).
    pub fn render(&self, template: &str) -> MarkdownText {
        let room = TextRoom::of_megabytes(MAX_FILLED_MB);
        let mut rendered = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find("{{") {
            rendered.push_str(&rest[..start]);
            let placeholder = &rest[start..];
            match read_placeholder(placeholder) {
                Some((name, length)) => {
                    let value = self.get(name);
                    match value.filter(|value| room.take(value.len()).is_ok()) {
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
            playbook_stopped("Contain", 3, "").as_str(),
            "🏁 Playbook **Contain** stopped at step 3, as it says to."
        );
    }

    #[test]
    fn what_a_template_takes_of_the_case_has_a_limit() {
        let values = CaseValues {
            title: "x".repeat(1024 * 1024),
            ..CaseValues::default()
        };
        let rendered = |times: usize| {
            let rendered = values.render(&"{{case.title}}".repeat(times));
            let text = rendered.as_str();
            (
                text.len() / values.title.len(),
                text.ends_with("x{{case.title}}"),
            )
        };
        assert_eq!(rendered(16), (16, false));
        assert_eq!(rendered(17), (16, true));
    }

    #[test]
    fn a_template_names_the_case_and_keeps_what_it_does_not_know() {
        let values = CaseValues {
            number: "CASE-7".to_string(),
            title: "Odd [sign-ins] on *db-1* <b>".to_string(),
            priority: "High".to_string(),
            status: "Open".to_string(),
            assignee: "Ana".to_string(),
            url: "https://dash.test/c".to_string(),
            entities: "1.2.3.4".to_string(),
            detections: "3".to_string(),
        };
        assert_eq!(
            values
                .render("{{case.number}}: {{ case.title }} {{case.owner}} {{{case.number}} {{x}}")
                .as_str(),
            "CASE-7: Odd \\[sign-ins\\] on *db-1* \\<b> {{case.owner}} {CASE-7 {{x}}"
        );
        let all = values
            .render("{{case.priority}}|{{case.status}}|{{case.assignee}}|{{case.url}}|{{case.entities}}|{{case.detections}}");
        assert_eq!(all.as_str(), "High|Open|Ana|https://dash.test/c|1.2.3.4|3");
    }
}
