//! A security case in a few lines (`securityCaseSummaryMarkdown`): what its notices, its channel
//! posts and a playbook's messages say of it, whatever people wrote kept as text.

use crate::security_signals::entities::SecurityEntity;
use crate::security_signals::mitre::describe_mitre_id;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

/// At most this many entities are listed.
const SUMMARY_ENTITY_LIMIT: usize = 10;

/// What the lines say of a case (`SecurityCaseSummaryInput`).
#[derive(Debug, Clone, Copy)]
pub struct CaseSummary<'a> {
    /// Its number, as the project writes it.
    pub number: &'a str,
    /// Its title.
    pub title: &'a str,
    /// Its priority, as the project names it.
    pub priority: &'a str,
    /// Its status, as the project names it.
    pub status: &'a str,
    /// Who it is assigned to, when it is.
    pub assignee: Option<&'a str>,
    /// How many detections it holds.
    pub detection_count: i64,
    /// The users, hosts and addresses it is about.
    pub entities: &'a [SecurityEntity],
    /// The MITRE ATT&CK tactics its detections name.
    pub mitre_tactics: &'a [String],
    /// Its page, or `""` for none.
    pub url: &'a str,
}

impl CaseSummary<'_> {
    /// The case in a few lines, for an email, a Slack or Teams post, or a note
    /// (`securityCaseSummaryMarkdown`).
    pub fn to_markdown(&self) -> MarkdownText {
        let mut lines: Vec<MarkdownText> = Vec::new();
        lines.push(if self.url.is_empty() {
            FeedMarkdown::builder()
                .lit("**")
                .text(self.number)
                .lit("** ")
                .text(self.title)
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("**[")
                .text(self.number)
                .lit("](")
                .text(self.url)
                .lit(")** ")
                .text(self.title)
                .build()
        });
        let assigned = match self.assignee {
            None => FeedMarkdown::as_markdown("Unassigned"),
            Some(assignee) => FeedMarkdown::builder()
                .lit("Assigned to **")
                .text(assignee)
                .lit("**")
                .build(),
        };
        lines.push(
            FeedMarkdown::builder()
                .lit("Priority **")
                .text(self.priority)
                .lit("** · Status **")
                .text(self.status)
                .lit("** · ")
                .markdown(&assigned)
                .build(),
        );
        let detections = format!(
            "{} detection{}",
            self.detection_count,
            if self.detection_count == 1 { "" } else { "s" }
        );
        lines.push(FeedMarkdown::builder().text(&detections).build());
        if !self.entities.is_empty() {
            let shown: Vec<MarkdownText> = self
                .entities
                .iter()
                .take(SUMMARY_ENTITY_LIMIT)
                .map(|entity| {
                    let code = FeedMarkdown::code(&entity.value);
                    FeedMarkdown::builder()
                        .markdown(&code)
                        .lit(" (")
                        .text(&entity.entity_type)
                        .lit(")")
                        .build()
                })
                .collect();
            let more = self.entities.len().saturating_sub(shown.len());
            let args: Vec<MarkdownArg<'_>> = shown.iter().map(MarkdownArg::Markdown).collect();
            let joined = FeedMarkdown::join(&args, ", ");
            let more_text = more.to_string();
            let line = if more > 0 {
                FeedMarkdown::builder()
                    .lit("Entities: ")
                    .markdown(&joined)
                    .lit(", and ")
                    .text(&more_text)
                    .lit(" more")
                    .build()
            } else {
                FeedMarkdown::builder()
                    .lit("Entities: ")
                    .markdown(&joined)
                    .build()
            };
            lines.push(line);
        }
        if !self.mitre_tactics.is_empty() {
            let described: Vec<String> = self
                .mitre_tactics
                .iter()
                .map(|tactic| describe_mitre_id(tactic))
                .collect();
            let args: Vec<MarkdownArg<'_>> = described.iter().map(MarkdownArg::from).collect();
            let joined = FeedMarkdown::join(&args, ", ");
            lines.push(
                FeedMarkdown::builder()
                    .lit("MITRE ATT&CK: ")
                    .markdown(&joined)
                    .build(),
            );
        }
        let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&args, "\n\n")
    }
}
