//! What one notification did on each status page it went to: how many of its messages were sent
//! and how many failed (Node's `SubscriberNotificationDeliveryRecord`). It is written out for the
//! status message people read on the notification, and for the feed of what it is about.

use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::email_log::redact_subscription_credentials;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::sending::RETRY_GOES_ON;
use super::STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE;

/// How many status pages a message names before it counts the rest.
const MAX_LISTED_PAGES: usize = 25;

/// The channels subscribers are reached on, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Channel {
    Email,
    Sms,
    Slack,
    MicrosoftTeams,
    Webhook,
}

impl Channel {
    const ALL: [Self; 5] = [
        Self::Email,
        Self::Sms,
        Self::Slack,
        Self::MicrosoftTeams,
        Self::Webhook,
    ];

    /// What it is called where a message that failed is kept.
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoftTeams",
            Self::Webhook => "webhook",
        }
    }

    pub(super) fn of_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|channel| channel.key() == key)
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "SMS",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Webhook => "webhook",
        }
    }
}

/// What became of one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Sent,
    Failed,
    /// Its address was sent the same through a page before this one.
    AlreadySent,
}

/// Why a page was sent nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PassedOver {
    AlreadyNotified,
    NotificationsOff,
    /// It does not show what this is about: "incidents".
    Hides(&'static str),
    OutOfTime,
}

impl PassedOver {
    fn reason(self) -> String {
        match self {
            Self::AlreadyNotified => {
                "not sent again, its subscribers were already sent this notification".to_owned()
            }
            Self::NotificationsOff => {
                "not sent, this status page does not send notifications to its subscribers"
                    .to_owned()
            }
            Self::Hides(what) => format!("not sent, this status page does not show {what}"),
            Self::OutOfTime => {
                "not sent, the send ran out of time before it reached this status page".to_owned()
            }
        }
    }
}

/// Why sending to a page ended before its last subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stopped {
    Failed,
    OutOfTime,
}

type Counts = BTreeMap<Channel, u64>;

fn total(counts: &Counts) -> u64 {
    counts.values().sum()
}

/// "6 email, 5 SMS".
fn by_channel(counts: &Counts) -> String {
    let listed: Vec<String> = counts
        .iter()
        .map(|(channel, count)| format!("{count} {}", channel.name()))
        .collect();
    listed.join(", ")
}

/// What a notification did on one status page. While it is sent, the counts and the subject are
/// kept with how far it has come.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct PageDelivery {
    /// The page's name in the dashboard.
    name: String,
    #[serde(skip)]
    passed_over: Option<PassedOver>,
    #[serde(skip)]
    stopped: Option<Stopped>,
    sent: Counts,
    failed: Counts,
    already_sent: Counts,
    /// How many of its subscribers an earlier run told.
    #[serde(skip)]
    told_before: u64,
    /// Of the first email.
    subject: Option<String>,
    /// Why the page's own mail server cannot be used.
    #[serde(skip)]
    mail_server_problem: Option<String>,
}

impl PageDelivery {
    pub(super) fn to(name: &str, mail_server_problem: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            mail_server_problem,
            ..Self::default()
        }
    }

    pub(super) fn passed_over(name: &str, reason: PassedOver) -> Self {
        Self {
            passed_over: Some(reason),
            ..Self::to(name, None)
        }
    }

    /// Goes on with the page as it is now.
    pub(super) fn go_on_to(&mut self, name: &str, mail_server_problem: Option<String>) {
        name.clone_into(&mut self.name);
        self.mail_server_problem = mail_server_problem;
    }

    /// The same counts, for a page that is not told of it any more: what failed there is not
    /// missing.
    pub(super) fn without_failures(self) -> Self {
        Self {
            failed: Counts::default(),
            ..self
        }
    }

    pub(super) fn has_failures(&self) -> bool {
        !self.failed.is_empty()
    }

    /// How many messages were sent.
    pub(super) fn sent(&self) -> u64 {
        total(&self.sent)
    }

    /// Takes back that a message on `channel` failed: it is sent again, or there is nobody to
    /// send it to any more.
    pub(super) fn forget_failure(&mut self, channel: Channel) {
        if let Some(failed) = self.failed.get_mut(&channel) {
            *failed = failed.saturating_sub(1);
            if *failed == 0 {
                self.failed.remove(&channel);
            }
        }
    }

    pub(super) fn count(&mut self, channel: Channel, outcome: Outcome) {
        let counts = match outcome {
            Outcome::Sent => &mut self.sent,
            Outcome::Failed => &mut self.failed,
            Outcome::AlreadySent => &mut self.already_sent,
        };
        *counts.entry(channel).or_default() += 1;
    }

    /// Counts a subscriber whom an earlier run told.
    pub(super) fn count_told_before(&mut self) {
        self.told_before += 1;
    }

    /// Keeps the subject of the page's first email. Everyone who may read the incident reads
    /// it, so the link of one subscriber in it opens nothing.
    pub(super) fn note_subject(&mut self, subject: &str) {
        if self.subject.is_none() {
            self.subject = Some(redact_subscription_credentials(subject));
        }
    }

    pub(super) fn stop(&mut self, why: Stopped) {
        self.stopped.get_or_insert(why);
    }

    pub(super) fn has_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    pub(super) fn has_sent(&self, channel: Channel) -> bool {
        self.sent.contains_key(&channel)
    }

    /// Somebody who should have been told was not.
    pub(super) fn fell_short(&self) -> bool {
        !self.failed.is_empty() || self.is_cut_short()
    }

    /// It ended before its last subscriber, or did not begin.
    fn is_cut_short(&self) -> bool {
        self.stopped.is_some() || self.passed_over == Some(PassedOver::OutOfTime)
    }

    /// Whom it told: "6 email sent; 1 SMS failed".
    fn counts(&self) -> String {
        if self.sent.is_empty() && self.failed.is_empty() {
            let is_explained =
                self.stopped.is_some() || !self.already_sent.is_empty() || self.told_before > 0;
            let nothing = if is_explained {
                "nothing sent"
            } else {
                "nothing sent, no subscriber matched"
            };
            return nothing.to_owned();
        }
        let sent = match by_channel(&self.sent) {
            sent if sent.is_empty() => "nothing sent".to_owned(),
            sent => format!("{sent} sent"),
        };
        if self.failed.is_empty() {
            sent
        } else {
            format!("{sent}; {} failed", by_channel(&self.failed))
        }
    }

    /// Why its emails failed, when it was the settings of its own mail server.
    fn mail_server(&self) -> Option<String> {
        let problem = self.mail_server_problem.as_deref()?;
        self.failed.get(&Channel::Email)?;
        let problem = problem.trim_end_matches('.');
        Some(format!("Its own mail server cannot be used: {problem}."))
    }

    /// Its sentences in the status message, after its name.
    fn in_status_message(&self) -> String {
        if let Some(reason) = self.passed_over {
            return format!("{}.", reason.reason());
        }
        let mut text = self.counts();
        text.push_str(match self.stopped {
            Some(_) => ", then sending failed part-way.",
            None => ".",
        });
        if let Some(problem) = self.mail_server() {
            text = format!("{text} {problem}");
        }
        text
    }

    /// Its line in the feed, after its name.
    fn in_feed(&self) -> String {
        if let Some(reason) = self.passed_over {
            return format!("{}.", reason.reason());
        }
        let mut sentences = vec![format!("{}.", self.counts())];
        sentences.extend(self.mail_server());
        sentences.extend(self.stopped.map(|stopped| {
            match stopped {
                Stopped::Failed => "Sending to this status page failed part-way, so some of its subscribers may not have been sent it.",
                Stopped::OutOfTime => "The send ran out of time part-way through this status page, so some of its subscribers were not sent it.",
            }
            .to_owned()
        }));
        let already: Vec<String> = [
            (Channel::Email, "email address", "email addresses"),
            (Channel::Sms, "phone number", "phone numbers"),
        ]
        .iter()
        .filter_map(|(channel, one, many)| {
            let count = self.already_sent.get(channel)?;
            Some(format!("{count} {}", if *count == 1 { one } else { many }))
        })
        .collect();
        if !already.is_empty() {
            sentences.push(format!(
                "Not sent again to {} already sent it through another status page.",
                already.join(" and ")
            ));
        }
        if self.told_before > 0 {
            let subscribers = if self.told_before == 1 {
                "subscriber who was"
            } else {
                "subscribers who were"
            };
            sentences.push(format!(
                "Not sent again to {} {subscribers} sent it before.",
                self.told_before
            ));
        }
        if let Some(subject) = &self.subject {
            sentences.push(format!("Subject: \"{subject}\"."));
        }
        sentences.join(" ")
    }
}

/// The pages that list what an incident is on and that its status page scope left out, by the
/// names of the dashboard.
#[derive(Debug, Clone, Default)]
pub(super) struct LeftOutPages {
    /// The incident is limited to other pages.
    pub(super) outside_scope: Vec<String>,
    /// The page only shows incidents that are limited to it.
    pub(super) only_shows_scoped: Vec<String>,
}

impl LeftOutPages {
    /// The names of each reason, with its words for so many pages: "status page outside the
    /// status pages this is limited to".
    fn by_reason(&self) -> Vec<(&'static str, &[String])> {
        [
            (
                &self.outside_scope,
                "status page outside the status pages this is limited to",
                "status pages outside the status pages this is limited to",
            ),
            (
                &self.only_shows_scoped,
                "status page that only shows incidents limited to it",
                "status pages that only show incidents limited to them",
            ),
        ]
        .into_iter()
        .filter(|(names, _, _)| !names.is_empty())
        .map(|(names, one, many)| {
            let words = if names.len() == 1 { one } else { many };
            (words, names.as_slice())
        })
        .collect()
    }
}

/// What a notification settles on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settlement {
    Sent,
    /// Somebody who should have been told was not.
    FellShort,
    /// Nobody was told, and nothing failed.
    Skipped,
}

impl Settlement {
    /// As it is stored (`StatusPageSubscriberNotificationStatus`).
    pub(super) const fn status(self) -> &'static str {
        match self {
            Self::Sent => "Success",
            Self::FellShort => "Failed",
            Self::Skipped => "Skipped",
        }
    }
}

/// What a notification did on every page, in the order it went to them.
#[derive(Debug, Clone, Default)]
pub(super) struct DeliveryRecord {
    pub(super) pages: Vec<PageDelivery>,
    pub(super) left_out: LeftOutPages,
    /// Email and SMS went once per address across the pages.
    pub(super) is_once_per_address: bool,
    /// An earlier run told some pages or subscribers, and only the others are told again.
    pub(super) goes_on: bool,
    pub(super) is_project_blocked: bool,
    /// The values of the incident's custom fields that went out with it.
    pub(super) custom_fields_sent: MarkdownText,
}

impl DeliveryRecord {
    /// It ended before the last subscriber of the last page.
    pub(super) fn is_cut_short(&self) -> bool {
        self.pages.iter().any(PageDelivery::is_cut_short)
    }

    /// A message went out or failed.
    pub(super) fn has_messages(&self) -> bool {
        (self.pages.iter()).any(|page| !page.sent.is_empty() || !page.failed.is_empty())
    }

    pub(super) fn settlement(&self) -> Settlement {
        if self.is_project_blocked {
            Settlement::Skipped
        } else if self.pages.iter().any(PageDelivery::fell_short) {
            Settlement::FellShort
        } else if self.goes_on || self.sent() > 0 {
            Settlement::Sent
        } else {
            Settlement::Skipped
        }
    }

    pub(super) fn sent(&self) -> u64 {
        self.pages.iter().map(PageDelivery::sent).sum()
    }

    fn failed(&self) -> u64 {
        self.pages.iter().map(|page| total(&page.failed)).sum()
    }

    /// What the notification says while it is still sent: how many messages went out so far, on
    /// which pages.
    pub(super) fn message_under_way(&self) -> String {
        let sent = match self.sent() {
            1 => "1 message was sent".to_owned(),
            sent => format!("{sent} messages were sent"),
        };
        let failed = match self.failed() {
            0 => String::new(),
            failed => format!(", {failed} failed"),
        };
        let mut sentences = vec![format!(
            "This notification is still being sent. So far {sent}{failed}."
        )];
        let has_begun = |page: &&PageDelivery| page.sent() > 0 || page.has_failures();
        sentences.extend(listed(self.pages.iter().filter(has_begun)));
        sentences.join(" ")
    }

    /// The notification's status message: whether everyone was sent it, what was sent and what
    /// failed on each page, and what Retry does. `sent_message` says that everyone was.
    pub(super) fn status_message(&self, sent_message: &str) -> String {
        if self.is_project_blocked {
            return STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE.to_owned();
        }
        let settlement = self.settlement();
        let has_started = self.pages.iter().any(|page| page.passed_over.is_none());
        if settlement != Settlement::FellShort && !has_started {
            return self.nobody_was_told();
        }
        let (sent, failed) = (self.sent(), self.failed());
        let mut sentences: Vec<String> = Vec::new();
        if settlement != Settlement::FellShort {
            let nobody = "Not sent to any subscriber.";
            sentences.push(if sent > 0 { sent_message } else { nobody }.to_owned());
        } else {
            let all = sent.saturating_add(failed);
            let messages = if all == 1 { "message" } else { "messages" };
            sentences.push(if failed > 0 {
                format!("Not every subscriber was sent this notification: {failed} of {all} {messages} failed.")
            } else {
                "Not every subscriber was sent this notification.".to_owned()
            });
            if self.pages.iter().any(|page| page.stopped.is_some()) {
                sentences.push("Sending to a status page failed part-way.".to_owned());
            }
        }
        sentences.extend(listed(
            self.pages.iter().filter(|page| page.passed_over.is_none()),
        ));
        if settlement == Settlement::FellShort {
            sentences.push(RETRY_GOES_ON.to_owned());
        }
        sentences.join(" ")
    }

    /// The status message of a notification that went to no page, and why.
    fn nobody_was_told(&self) -> String {
        let mut sentences = vec![
            "Not sent to any subscriber: no status page was sent this notification.".to_owned(),
        ];
        let left_out: Vec<String> = self
            .left_out
            .by_reason()
            .iter()
            .map(|(words, names)| format!("{} {words}", names.len()))
            .collect();
        if !left_out.is_empty() {
            sentences.push(format!(
                "Left out by its status page scope: {}.",
                left_out.join("; ")
            ));
        }
        sentences.extend(listed(self.pages.iter()));
        if left_out.is_empty() && self.pages.is_empty() {
            sentences.push("No status page lists what it is about.".to_owned());
        }
        sentences.join(" ")
    }

    /// The record for the feed (`toMarkdown`): a line for each page, and the pages that were
    /// left out. Empty when there was no page at all.
    pub(super) fn markdown(&self) -> MarkdownText {
        let mut sections: Vec<MarkdownText> = Vec::new();
        if !self.pages.is_empty() {
            let lines: Vec<MarkdownText> = self
                .pages
                .iter()
                .map(|page| {
                    let line = ["**", "**: ", ""];
                    let told = page.in_feed();
                    let values = [MarkdownArg::from(&page.name), (&told).into()];
                    FeedMarkdown::template(&line, &values)
                })
                .collect();
            let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::from).collect();
            sections.push(FeedMarkdown::template(
                &["**Status pages:**\n\n", ""],
                &[(&FeedMarkdown::bullet_list(&lines, None)).into()],
            ));
            if self.is_once_per_address {
                sections.push(FeedMarkdown::as_markdown("Email and SMS were sent once per address across these status pages, because this is limited to specific status pages. Someone subscribed on more than one of them got the message of the first page in this list."));
            }
        }
        for (words, names) in self.left_out.by_reason() {
            let listed: Vec<MarkdownArg<'_>> = names
                .iter()
                .take(MAX_LISTED_PAGES)
                .map(MarkdownArg::from)
                .collect();
            let more = match names.len().saturating_sub(MAX_LISTED_PAGES) {
                0 => ".".to_owned(),
                more => format!(", and {more} more."),
            };
            let heading = format!("{} {words}", names.len());
            sections.push(FeedMarkdown::template(
                &["**Not sent to ", ":** ", "", ""],
                &[
                    (&heading).into(),
                    (&FeedMarkdown::join(&listed, ", ")).into(),
                    (&more).into(),
                ],
            ));
        }
        let sections: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::from).collect();
        FeedMarkdown::join(&sections, "\n\n")
    }
}

/// A sentence for each of `pages`, the first ones by name and the rest counted.
fn listed<'a>(pages: impl Iterator<Item = &'a PageDelivery>) -> Vec<String> {
    let pages: Vec<&PageDelivery> = pages.collect();
    let mut sentences: Vec<String> = pages
        .iter()
        .take(MAX_LISTED_PAGES)
        .map(|page| format!("{}: {}", on_one_line(&page.name), page.in_status_message()))
        .collect();
    match pages.len().saturating_sub(MAX_LISTED_PAGES) {
        0 => {}
        1 => sentences.push("And 1 more status page.".to_owned()),
        more => sentences.push(format!("And {more} more status pages.")),
    }
    sentences
}

fn on_one_line(name: &str) -> String {
    let lines: Vec<&str> = name
        .split(['\r', '\n'])
        .filter(|line| !line.is_empty())
        .collect();
    lines.join(" ")
}
