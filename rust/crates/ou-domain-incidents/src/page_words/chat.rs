//! A page as a message in a chat: Slack, Microsoft Teams and Mattermost take Markdown, Telegram
//! takes HTML (`UserNotificationRuleService.buildWorkspaceMessageBlocks`,
//! `generateTelegramBodyForIncidentCreated` and its like).

use super::{PageLinks, PageWords};
use crate::policy_runs::execute_pending::PendingRecordKind;
use ou_config::escape::escape_html_basic;
use ou_markdown::FeedMarkdown;
use ou_notifications::notification_line;

/// A line of the message, after its icon.
pub(super) enum Line<'a> {
    Bold(&'static str, String),
    Words(&'static str, String),
    /// A sentence without an icon.
    Plain(String),
    Link(&'static str, String, &'a str),
}

impl Line<'_> {
    /// As Markdown. What people typed reads as they typed it: a title cannot become an image, a
    /// mention, or a link that hides where it goes.
    pub(super) fn markdown(&self) -> String {
        let text = match self {
            Self::Bold(icon, words) => {
                FeedMarkdown::template(&[format!("{icon} **").as_str(), "**"], &[words.into()])
            }
            Self::Words(icon, words) => {
                FeedMarkdown::template(&[format!("{icon} ").as_str(), ""], &[words.into()])
            }
            Self::Plain(words) => FeedMarkdown::template(&["", ""], &[words.into()]),
            Self::Link(icon, words, address) => FeedMarkdown::template(
                &[format!("{icon} [").as_str(), "](", ")"],
                &[words.into(), (*address).into()],
            ),
        };
        text.to_string()
    }

    pub(super) fn html(&self) -> String {
        match self {
            Self::Bold(icon, words) => format!("{icon} <b>{}</b>", escape_html_basic(words)),
            Self::Words(icon, words) => format!("{icon} {}", escape_html_basic(words)),
            Self::Plain(words) => escape_html_basic(words),
            Self::Link(icon, words, address) => format!(
                "{icon} <a href=\"{}\">{}</a>",
                escape_html_basic(address),
                escape_html_basic(words)
            ),
        }
    }
}

impl PageWords<'_> {
    /// The record's title, or its kind when it has none.
    fn title_or_kind(&self) -> String {
        match self.title.trim() {
            "" => self.say("{Kind}", &[]),
            title => title.to_string(),
        }
    }

    /// What happened, how bad it is, since when the record is open, for one that is not new, why
    /// the person is paged, and what they can do.
    fn lines<'a>(
        &self,
        first_icon: &'static str,
        acknowledge: &str,
        links: &PageLinks<'a>,
    ) -> Vec<Line<'a>> {
        let t = self.translator;
        let title = self.title_or_kind();
        let record = match self.number.trim() {
            "" => title,
            number => format!("{number} — {title}"),
        };
        let quoted = self.asked_for.and_then(|asked| asked.quoted_message(t));
        let mut lines = vec![
            Line::Bold(first_icon, self.chat_headline()),
            Line::Bold("📋", record),
        ];
        lines.extend(
            self.severity_line()
                .map(|severity| Line::Words("⚠️", severity)),
        );
        lines.extend(self.open_since_line().map(|since| Line::Words("🕒", since)));
        lines.extend(quoted.map(|message| Line::Words("💬", message)));
        lines.push(Line::Words("👤", self.chat_why()));
        lines.push(Line::Link("🔎", self.view(), links.view));
        if self.is_observer {
            let seen = t.translate_text("I've seen it");
            lines.push(Line::Link("✅", seen, links.acknowledge));
        } else {
            let acknowledge = t.translate_text(acknowledge);
            let escalate = t.translate_text("Can't take it? Escalate");
            lines.push(Line::Link("✅", acknowledge, links.acknowledge));
            lines.push(Line::Link("⬆️", escalate, links.escalate));
        }
        lines
    }

    /// Its message in Slack, Microsoft Teams and Mattermost.
    pub(crate) fn chat_markdown(&self, links: &PageLinks<'_>) -> String {
        let lines = self.lines("🚨", "Acknowledge", links);
        let lines: Vec<String> = lines.iter().map(Line::markdown).collect();
        lines.join("\n\n")
    }

    /// Its message in Telegram.
    pub(crate) fn telegram_html(&self, links: &PageLinks<'_>) -> String {
        let icon = match self.kind {
            PendingRecordKind::Incident | PendingRecordKind::IncidentEpisode => "🔥",
            PendingRecordKind::Alert => "🚨",
            PendingRecordKind::AlertEpisode => "🔔",
        };
        let lines = self.lines(icon, "Tap to acknowledge", links);
        let lines: Vec<String> = lines.iter().map(Line::html).collect();
        lines.join("\n\n")
    }

    /// What a phone shows of its message in Slack or Microsoft Teams before it is opened: "🚨 New
    /// incident assigned to you: INC-42 (High) — Checkout API is down". A long title is cut, so
    /// it comes last.
    pub(crate) fn chat_notification(&self) -> String {
        let severity = match self.severity.trim() {
            "" => String::new(),
            severity => format!(" ({severity})"),
        };
        let (headline, title) = (self.chat_headline(), self.title_or_kind());
        // What is new about a record names it already, as a new severity does how bad it is.
        let has_news = self.news(self.translator).is_some();
        let line = if has_news && self.has_severity_in_news() {
            format!("{headline}: {title}")
        } else if has_news {
            format!("{headline}{severity}: {title}")
        } else {
            match format!("{}{severity}", self.number.trim()).trim_start() {
                "" => format!("{headline}: {title}"),
                record => format!("{headline}: {record} — {title}"),
            }
        };
        notification_line(&Line::Words("🚨", line).markdown())
    }
}
