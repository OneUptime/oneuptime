//! What a playbook step's approval says, in its reader's language
//! (`SecurityPlaybookApprovalWords.ts`): the message in Slack and Microsoft Teams, Approve Some's
//! form, the answer to a press, and the plain lines of the email and of the mobile app's card.
//!
//! A person's own message, the form they open and the answer to their press are in the language
//! of their account. A channel's message, an email and the app's card are in English. The product
//! goes by the name of this installation.

use chrono::{DateTime, Utc};
use ou_i18n::figures::format_number;
use ou_i18n::{list_separator, ServerTranslator, DEFAULT_LANGUAGE};
use ou_markdown::{convert_to_plain_text, FeedMarkdown, MarkdownArg, MarkdownText};

use super::{
    action_title, ApprovalAnswer, ApprovalEvidence, ApprovalSource, ApprovalTargetView, Progress,
    Standing,
};
use crate::installation_brand::installation_name;
use crate::workspace_message_time;

/// One line, both ways: Markdown for a chat, with each value placed as text, and plain text for
/// an email, a notification or the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalLine {
    pub markdown: String,
    pub text: String,
}

impl ApprovalLine {
    fn plain(value: &str) -> Self {
        Self {
            markdown: FeedMarkdown::text_in_line(value).into_string(),
            text: value.to_owned(),
        }
    }

    fn code(value: &str) -> Self {
        Self {
            markdown: FeedMarkdown::code(value).into_string(),
            text: value.to_owned(),
        }
    }

    /// What the server wrote in Markdown, as it is.
    fn written(value: &MarkdownText) -> Self {
        Self {
            markdown: value.as_str().to_owned(),
            text: convert_to_plain_text(value.as_str()),
        }
    }

    /// In bold; nothing at all for no text.
    fn bold(value: &str) -> Self {
        let mut line = Self::plain(value);
        if !line.markdown.is_empty() {
            line.markdown = format!("**{}**", line.markdown);
        }
        line
    }

    /// With what a product said of a target after it, as the product said it.
    fn with_detail(self, detail: &str) -> Self {
        if detail.is_empty() {
            return self;
        }
        let detail = Self::plain(detail);
        Self {
            markdown: format!("{} · {}", self.markdown, detail.markdown),
            text: format!("{} · {}", self.text, detail.text),
        }
    }
}

/// The case an approval is on.
#[derive(Debug, Clone, Copy)]
pub struct ApprovalCase<'a> {
    pub number: &'a str,
    pub title: &'a str,
    /// The approval on the case in OneUptime; empty where the number is to be no link.
    pub url: &'a str,
}

/// The words of an approval for one reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalWords {
    translator: ServerTranslator,
    /// Whether a moment in plain text is written with its day.
    names_days: bool,
}

/// The product, by this installation's name for it.
fn product() -> ApprovalLine {
    ApprovalLine::plain(installation_name())
}

/// The product's AI: one value, which no translation words as its own.
fn product_ai() -> ApprovalLine {
    ApprovalLine::plain(&format!("{} AI", installation_name()))
}

/// Items as English lists them: "A, B, and C".
fn english_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, other] => format!("{one} and {other}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

impl ApprovalWords {
    /// In the language an account keeps: English for none, and for one without translations.
    pub fn in_language(language: Option<&str>) -> Self {
        Self {
            translator: ServerTranslator::for_reader(language),
            names_days: false,
        }
    }

    /// In English, as a channel's message, an email and the mobile app's card are.
    pub fn in_english() -> Self {
        Self::in_language(None)
    }

    /// With the day before each time in plain text, for what may be read on another one.
    #[must_use]
    pub fn with_days(mut self) -> Self {
        self.names_days = true;
        self
    }

    /// `template` in the reader's language, filled both ways.
    fn say(&self, template: &str, values: &[(&str, &ApprovalLine)]) -> ApprovalLine {
        let markdown: Vec<(&str, &str)> = values
            .iter()
            .map(|(key, value)| (*key, value.markdown.as_str()))
            .collect();
        let text: Vec<(&str, &str)> = values
            .iter()
            .map(|(key, value)| (*key, value.text.as_str()))
            .collect();
        ApprovalLine {
            markdown: self.translator.translate_template(template, &markdown),
            text: self.translator.translate_template(template, &text),
        }
    }

    /// Somebody by their name, or "Someone" when it is not known.
    fn person(&self, name: &str) -> ApprovalLine {
        if name.is_empty() {
            ApprovalLine::plain(&self.translator.translate_text("Someone"))
        } else {
            ApprovalLine::plain(name)
        }
    }

    /// A moment: in each reader's own time where a chat can draw it, and in UTC in plain text.
    fn moment(&self, at: DateTime<Utc>) -> ApprovalLine {
        let token = workspace_message_time::time(at);
        let text = if self.names_days {
            at.format("%Y-%m-%d %H:%M UTC").to_string()
        } else {
            workspace_message_time::to_plain_text(token.as_str())
        };
        ApprovalLine {
            markdown: token.into_string(),
            text,
        }
    }

    /// An action's title, in bold.
    fn title(&self, action: &str) -> ApprovalLine {
        ApprovalLine::bold(&self.translator.translate_text(action_title(action)))
    }

    fn count(&self, count: u64) -> ApprovalLine {
        let written = format_number(count as f64, self.translator.language());
        ApprovalLine {
            markdown: written.clone(),
            text: written,
        }
    }

    /// `items` as the reader's language lists them.
    fn list(&self, items: &[ApprovalLine]) -> ApprovalLine {
        let language = self.translator.language();
        let join = |items: Vec<&str>| {
            if language == DEFAULT_LANGUAGE {
                english_list(&items)
            } else {
                items.join(list_separator(language))
            }
        };
        ApprovalLine {
            markdown: join(items.iter().map(|item| item.markdown.as_str()).collect()),
            text: join(items.iter().map(|item| item.text.as_str()).collect()),
        }
    }

    /// Where the approval stands (`wordHeadline`): what is asked for, who decided it and when, or
    /// that nobody is asked any more. `decided_by` is how the message names whoever decided.
    pub fn headline(
        &self,
        standing: &Standing,
        case: &ApprovalCase<'_>,
        decided_by: &str,
    ) -> ApprovalLine {
        let decided = |template: &str, at: Option<DateTime<Utc>>| {
            self.say(
                template,
                &[
                    ("person", &self.person(decided_by)),
                    ("time", &self.moment(at.unwrap_or_else(Utc::now))),
                ],
            )
        };
        match standing {
            Standing::Waiting => {
                let mut number = ApprovalLine::plain(case.number);
                if !case.url.is_empty() {
                    number.markdown =
                        FeedMarkdown::link(MarkdownArg::Text(case.number), case.url).into_string();
                }
                self.say(
                    "Approval needed on {{case}}: {{title}}",
                    &[
                        ("case", &number),
                        ("title", &ApprovalLine::plain(case.title)),
                    ],
                )
            }
            Standing::Approved { decided_at, .. } => {
                decided("Approved by {{person}} at {{time}}", *decided_at)
            }
            Standing::Rejected { decided_at, .. } => decided(
                "Rejected by {{person}} at {{time}}. Nothing was done.",
                *decided_at,
            ),
            Standing::NoLongerWaiting {
                is_run_cancelled: true,
            } => self.say(
                "No longer waiting for approval: the run was cancelled.",
                &[],
            ),
            Standing::NoLongerWaiting { .. } => self.say("No longer waiting for approval.", &[]),
        }
    }

    /// How an approved step goes since (`wordProgress`); none for one nobody approved.
    pub fn progress(&self, standing: &Standing) -> Option<ApprovalLine> {
        let Standing::Approved {
            decided_at,
            progress,
            ..
        } = standing
        else {
            return None;
        };
        let finished =
            |at: Option<DateTime<Utc>>| self.moment(at.or(*decided_at).unwrap_or_else(Utc::now));
        Some(match progress {
            Progress::Running => self.say("Running now.", &[]),
            Progress::Done { completed_at } => {
                self.say("Done at {{time}}.", &[("time", &finished(*completed_at))])
            }
            Progress::Skipped {
                completed_at,
                reason,
            } => self.say(
                "Skipped at {{time}}: {{reason}}",
                &[
                    ("time", &finished(*completed_at)),
                    ("reason", &ApprovalLine::written(reason)),
                ],
            ),
            Progress::Failed {
                completed_at,
                error,
            } => self.say(
                "Failed at {{time}}: {{error}}",
                &[
                    ("time", &finished(*completed_at)),
                    ("error", &ApprovalLine::plain(error)),
                ],
            ),
            Progress::CancelledBeforeRun => {
                self.say("The run was cancelled before this step ran.", &[])
            }
            Progress::StoppedBeforeRun => self.say("The run stopped before this step ran.", &[]),
        })
    }

    /// What the step does, and through which connection (`wordAction`).
    pub fn action(&self, action: &str, connection_name: Option<&str>) -> ApprovalLine {
        let title = self.title(action);
        match connection_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(connection) => self.say(
                "{{action}}, through {{connection}}",
                &[
                    ("action", &title),
                    ("connection", &ApprovalLine::plain(connection)),
                ],
            ),
            None => title,
        }
    }

    /// One target (`wordTarget`): why it is one, why it is left alone, or what came of it.
    pub fn target(&self, target: &ApprovalTargetView) -> ApprovalLine {
        let value = ApprovalLine::code(&target.value);
        let detail = target.detail.as_deref().map(str::trim).unwrap_or_default();
        let says = |template: &str| self.say(template, &[("target", &value)]);
        match target.state.as_str() {
            // One of the project's own addresses: the detail says which.
            "Protected" if !detail.is_empty() => {
                says("{{target}}: one of your own addresses, so it is never blocked")
                    .with_detail(detail)
            }
            "Protected" => match target
                .protected_by
                .as_deref()
                .filter(|entry| !entry.is_empty() && !entry.eq_ignore_ascii_case(&target.value))
            {
                Some(entry) => self.say(
                    "{{target}}: matches {{entry}} on your protected list, so it is never acted on",
                    &[("target", &value), ("entry", &ApprovalLine::code(entry))],
                ),
                None => says("{{target}}: on your protected list, so it is never acted on"),
            },
            "Left Out" => says("{{target}}: left out by the approver"),
            "Done" => says("{{target}}: done").with_detail(detail),
            "Already Done" => {
                says("{{target}}: it already was, before the step ran").with_detail(detail)
            }
            "Not Found" => says("{{target}}: not found").with_detail(detail),
            "Failed" => says("{{target}}: failed").with_detail(detail),
            "Undone" => {
                let at = self.moment(target.undone_at.unwrap_or_else(Utc::now));
                match target
                    .undone_by_name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                {
                    Some(person) => self.say(
                        "{{target}}: undone by {{person}} at {{time}}",
                        &[
                            ("target", &value),
                            ("person", &ApprovalLine::plain(person)),
                            ("time", &at),
                        ],
                    ),
                    None => self.say(
                        "{{target}}: undone at {{time}}",
                        &[("target", &value), ("time", &at)],
                    ),
                }
            }
            _ => says(match target.reason.as_str() {
                "Threat Intel" => "{{target}}: known to threat intel",
                "On the Case" => "{{target}}: one of the case's addresses",
                "In the Campaign" => {
                    "{{target}}: sent the same requests with the same tools as the case's address"
                }
                _ => "{{target}}: the case is grouped on it",
            }),
        }
    }

    /// Who or what asked for the step (`wordSource`).
    pub fn source(&self, source: &ApprovalSource) -> ApprovalLine {
        match source {
            ApprovalSource::OneUptimeAi => self.say(
                "Asked by {{ai}}, which is working the case.",
                &[("ai", &product_ai())],
            ),
            ApprovalSource::AutomaticResponse { policy_name } => self.say(
                "Asked by the automatic response policy {{policy}}.",
                &[("policy", &ApprovalLine::bold(policy_name))],
            ),
            ApprovalSource::Person {
                person_name,
                playbook_name,
            } if playbook_name.is_empty() => self.say(
                "Asked by {{person}}, on the case.",
                &[("person", &self.person(person_name))],
            ),
            ApprovalSource::Person {
                person_name,
                playbook_name,
            } => self.say(
                "Asked by {{person}}, who started playbook {{playbook}} by hand.",
                &[
                    ("person", &self.person(person_name)),
                    ("playbook", &ApprovalLine::bold(playbook_name)),
                ],
            ),
            ApprovalSource::Playbook {
                playbook_name,
                trigger,
            } => {
                let playbook = ApprovalLine::bold(playbook_name);
                match trigger.as_str() {
                    "Case Opened" => self.say(
                        "Asked by playbook {{playbook}}, which started when the case opened.",
                        &[("playbook", &playbook)],
                    ),
                    "Detection Added" => self.say(
                        "Asked by playbook {{playbook}}, which started for a new detection.",
                        &[("playbook", &playbook)],
                    ),
                    "Triaged as Likely Malicious" => self.say(
                        "Asked by playbook {{playbook}}, which started when {{ai}} triaged the case as likely malicious.",
                        &[("playbook", &playbook), ("ai", &product_ai())],
                    ),
                    _ => self.say(
                        "Asked by playbook {{playbook}}, which was started by hand.",
                        &[("playbook", &playbook)],
                    ),
                }
            }
        }
    }

    /// The evidence the message carries, a line each (`wordEvidence`).
    pub fn evidence(&self, evidence: &[ApprovalEvidence]) -> Vec<ApprovalLine> {
        evidence
            .iter()
            .filter_map(|item| match item {
                ApprovalEvidence::Requests {
                    rejected,
                    reached_app,
                    errored,
                    reached_database,
                } => self.requests(&[
                    ("Turned away: {{count}}", *rejected),
                    ("Reached the app: {{count}}", *reached_app),
                    ("Errored: {{count}}", *errored),
                    ("Reached the database: {{count}}", *reached_database),
                ]),
                ApprovalEvidence::NotProtected => {
                    Some(self.say("Nothing it acts on is on your protected list.", &[]))
                }
                ApprovalEvidence::ThreatIntel(values) => {
                    self.values("Known to threat intel: {{values}}", values)
                }
                ApprovalEvidence::NotOwnAddress(values) => {
                    self.values("Not one of your addresses: {{values}}", values)
                }
                ApprovalEvidence::NoSignedInUser(values) => {
                    self.values("No signed-in user used it: {{values}}", values)
                }
            })
            .collect()
    }

    /// `template` over the listed `values`; none for no value.
    fn values(&self, template: &str, values: &[String]) -> Option<ApprovalLine> {
        let values: Vec<ApprovalLine> = values
            .iter()
            .map(|value| ApprovalLine::code(value))
            .collect();
        (!values.is_empty()).then(|| self.say(template, &[("values", &self.list(&values))]))
    }

    /// The requests behind the case by how far they got (`wordRequests`); none for no request.
    fn requests(&self, outcomes: &[(&str, u64)]) -> Option<ApprovalLine> {
        let reached: Vec<ApprovalLine> = outcomes
            .iter()
            .filter(|(_, count)| *count > 0)
            .map(|(template, count)| self.say(template, &[("count", &self.count(*count))]))
            .collect();
        if reached.is_empty() {
            return None;
        }
        let total = outcomes
            .iter()
            .fold(0_u64, |total, (_, count)| total.saturating_add(*count));
        let written = self.count(total);
        let reached = self.list(&reached);
        let fill = |outcomes: &str| {
            self.translator.translate_plural(
                "{{count}} request behind the case: {{outcomes}}",
                "{{count}} requests behind the case: {{outcomes}}",
                i64::try_from(total).unwrap_or(i64::MAX),
                &[("count", written.text.as_str()), ("outcomes", outcomes)],
            )
        };
        Some(ApprovalLine {
            markdown: fill(&reached.markdown),
            text: fill(&reached.text),
        })
    }

    /// How the step is undone, or that it cannot be (`wordUndo`).
    pub fn undo(&self, undo_action: Option<&str>) -> ApprovalLine {
        match undo_action.filter(|action| !action.is_empty()) {
            Some(action) => self.say(
                "Can be undone: each one, with {{undo}} on the case.",
                &[("undo", &self.title(action))],
            ),
            None => self.say(
                "Cannot be undone from {{product}}.",
                &[("product", &product())],
            ),
        }
    }

    /// What the buttons of a waiting approval do, with or without Approve Some.
    pub fn note(&self, offers_approve_some: bool) -> String {
        self.translator.translate_text(if offers_approve_some {
            "Approve runs this step now, as you. Approve Some lets you leave some out. Reject ends the run."
        } else {
            "Approve runs this step now, as you. Reject ends the run."
        })
    }

    /// What a button or the form says, by its English: [`super::BUTTON_APPROVE`],
    /// [`super::FORM_TITLE`] and the others.
    pub fn label(&self, english: &str) -> String {
        self.translator.translate_text(english)
    }

    /// What a press is answered (`wordSecurityPlaybookApprovalAnswer`).
    pub fn answer(&self, answer: &ApprovalAnswer) -> String {
        let too_late = |template: &str, person: &str, time: &str| {
            self.say(
                template,
                &[
                    ("person", &self.person(person)),
                    ("time", &ApprovalLine::plain(time)),
                ],
            )
        };
        let product = product();
        let of_product = |template: &str| self.say(template, &[("product", &product)]);
        match answer {
            ApprovalAnswer::Approved => self.say(
                "You approved it. The step is running now, and this message shows how it goes.",
                &[],
            ),
            ApprovalAnswer::Rejected => self.say(
                "You rejected it. The run has ended, and nothing was done.",
                &[],
            ),
            ApprovalAnswer::AlreadyApproved { person, time } => too_late(
                "Already approved by {{person}} at {{time}}, so nothing more was done.",
                person,
                time,
            ),
            ApprovalAnswer::AlreadyRejected { person, time } => too_late(
                "Already rejected by {{person}} at {{time}}, so nothing was done.",
                person,
                time,
            ),
            ApprovalAnswer::NoLongerWaiting => of_product(
                "This step no longer waits for approval, so nothing was done. Open the case in {{product}} to see where its run is.",
            ),
            ApprovalAnswer::StartedTheRun => self.say(
                "You started this run, so someone else must approve its steps.",
                &[],
            ),
            ApprovalAnswer::Changed => of_product(
                "This approval changed after the message was sent, so nothing was done. Open the case in {{product}} to decide there.",
            ),
            ApprovalAnswer::NotReadable => of_product(
                "This button does not name an approval {{product}} can check, so nothing was done. Open the case in {{product}} to decide there.",
            ),
            ApprovalAnswer::CouldNotCheck => of_product(
                "{{product}} could not check this approval, so nothing was done. Open the case in {{product}} to decide there.",
            ),
            ApprovalAnswer::KeepAtLeastOne => self.say(
                "Keep at least one ticked to approve the step, or reject it.",
                &[],
            ),
        }
        .text
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ou_i18n::SUPPORTED_LOCALES;

    use super::super::{
        BUTTON_APPROVE, BUTTON_APPROVE_SOME, BUTTON_OPEN_CASE, BUTTON_REJECT, FORM_CANCEL,
        FORM_INTRO, FORM_TITLE,
    };
    use super::*;
    use crate::installation_brand::{set_installation_brand, InstallationBrand};

    const CASE: ApprovalCase<'static> = ApprovalCase {
        number: "SEC-12",
        title: "Credential *stuffing*",
        url: "https://security.example.com/case",
    };

    fn words(language: &str) -> ApprovalWords {
        ApprovalWords::in_language(Some(language))
    }

    fn target(state: &str) -> ApprovalTargetView {
        ApprovalTargetView {
            value: "203.0.113.5".to_owned(),
            reason: String::new(),
            state: state.to_owned(),
            detail: None,
            protected_by: None,
            undone_by_name: None,
            undone_at: None,
        }
    }

    fn approved(progress: Progress) -> Standing {
        Standing::Approved {
            decided_by: None,
            decided_at: Some(DateTime::UNIX_EPOCH),
            progress,
        }
    }

    fn skipped() -> Progress {
        Progress::Skipped {
            completed_at: None,
            reason: FeedMarkdown::as_markdown("No user to act on: `ada` is **protected**."),
        }
    }

    fn rejected() -> Standing {
        Standing::Rejected {
            decided_by: None,
            decided_at: Some(DateTime::UNIX_EPOCH),
        }
    }

    /// What `words` says of where the step stands, of its action, its targets and its source.
    fn said_of_the_step(words: ApprovalWords) -> Vec<String> {
        let mut said = Vec::new();
        for standing in [
            Standing::Waiting,
            approved(Progress::Running),
            approved(Progress::Done { completed_at: None }),
            approved(skipped()),
            approved(Progress::Failed {
                completed_at: None,
                error: "timeout".to_owned(),
            }),
            approved(Progress::CancelledBeforeRun),
            approved(Progress::StoppedBeforeRun),
            rejected(),
            Standing::NoLongerWaiting {
                is_run_cancelled: true,
            },
            Standing::NoLongerWaiting {
                is_run_cancelled: false,
            },
        ] {
            said.push(words.headline(&standing, &CASE, "").text);
            said.extend(words.progress(&standing).map(|line| line.text));
        }
        said.push(words.action("Suspend Okta User", None).text);
        said.push(words.action("Block Address", Some("Edge")).text);

        let mut targets: Vec<ApprovalTargetView> = [
            "Protected",
            "Left Out",
            "Done",
            "Already Done",
            "Not Found",
            "Failed",
            "Undone",
        ]
        .into_iter()
        .map(target)
        .collect();
        for reason in ["", "Threat Intel", "On the Case", "In the Campaign"] {
            targets.push(ApprovalTargetView {
                reason: reason.to_owned(),
                ..target("Proposed")
            });
        }
        targets.push(ApprovalTargetView {
            detail: Some("a load balancer".to_owned()),
            ..target("Protected")
        });
        targets.push(ApprovalTargetView {
            protected_by: Some("203.0.113.0/24".to_owned()),
            ..target("Protected")
        });
        targets.push(ApprovalTargetView {
            undone_by_name: Some("Ada".to_owned()),
            ..target("Undone")
        });
        said.extend(targets.iter().map(|target| words.target(target).text));

        let playbook = |trigger: &str| ApprovalSource::Playbook {
            playbook_name: "Contain".to_owned(),
            trigger: trigger.to_owned(),
        };
        let person = |playbook_name: &str| ApprovalSource::Person {
            person_name: "Ada".to_owned(),
            playbook_name: playbook_name.to_owned(),
        };
        for source in [
            playbook("Case Opened"),
            playbook("Detection Added"),
            playbook("Triaged as Likely Malicious"),
            playbook("Manual"),
            person(""),
            person("Contain"),
            ApprovalSource::AutomaticResponse {
                policy_name: "Nights".to_owned(),
            },
            ApprovalSource::OneUptimeAi,
        ] {
            said.push(words.source(&source).text);
        }
        said
    }

    /// What `words` says of the evidence and the undo, on the buttons, in the form and of a press.
    fn said_of_the_decision(words: ApprovalWords) -> Vec<String> {
        let address = vec!["203.0.113.5".to_owned()];
        let requests = |rejected: u64, others: u64| ApprovalEvidence::Requests {
            rejected,
            reached_app: others,
            errored: others,
            reached_database: others,
        };
        let evidence = words.evidence(&[
            requests(1, 0),
            requests(1, 2),
            ApprovalEvidence::ThreatIntel(address.clone()),
            ApprovalEvidence::NotProtected,
            ApprovalEvidence::NotOwnAddress(address.clone()),
            ApprovalEvidence::NoSignedInUser(address),
        ]);
        assert_eq!(evidence.len(), 6);
        let mut said: Vec<String> = evidence.into_iter().map(|line| line.text).collect();
        said.push(words.undo(None).text);
        said.push(words.undo(Some("Unsuspend Okta User")).text);
        said.push(words.note(false));
        said.push(words.note(true));
        for label in [
            BUTTON_APPROVE,
            BUTTON_APPROVE_SOME,
            BUTTON_REJECT,
            BUTTON_OPEN_CASE,
            FORM_TITLE,
            FORM_INTRO,
            FORM_CANCEL,
        ] {
            said.push(words.label(label));
        }
        for answer in [
            ApprovalAnswer::Approved,
            ApprovalAnswer::Rejected,
            ApprovalAnswer::AlreadyApproved {
                person: String::new(),
                time: "10:00 UTC".to_owned(),
            },
            ApprovalAnswer::AlreadyRejected {
                person: "Ana".to_owned(),
                time: "10:00 UTC".to_owned(),
            },
            ApprovalAnswer::NoLongerWaiting,
            ApprovalAnswer::StartedTheRun,
            ApprovalAnswer::Changed,
            ApprovalAnswer::NotReadable,
            ApprovalAnswer::CouldNotCheck,
            ApprovalAnswer::KeepAtLeastOne,
        ] {
            said.push(words.answer(&answer));
        }
        said
    }

    #[test]
    fn every_sentence_is_in_the_reader_s_language() {
        for sentences in [said_of_the_step, said_of_the_decision] {
            let english = sentences(ApprovalWords::in_english());
            for language in SUPPORTED_LOCALES
                .iter()
                .filter(|language| **language != DEFAULT_LANGUAGE)
            {
                let said = sentences(words(language));
                assert_eq!(said.len(), english.len(), "{language}");
                for (line, english) in said.iter().zip(&english) {
                    assert_ne!(line, english, "{language}");
                    assert!(!line.contains("{{"), "{language}: {line}");
                }
            }
        }
        // No language, and one without translations.
        assert_eq!(ApprovalWords::in_english(), words("xx"));
    }

    #[test]
    fn a_line_is_worded_for_a_chat_and_in_plain_text() {
        let german = words("de");
        let asked = german.headline(&Standing::Waiting, &CASE, "");
        assert_eq!(
            asked.text,
            "Genehmigung nötig für SEC-12: Credential *stuffing*"
        );
        assert_eq!(
            asked.markdown,
            "Genehmigung nötig für [SEC-12](https://security.example.com/case): Credential \\*stuffing\\*"
        );
        let action = german.action("Suspend Okta User", Some(" Okta acme "));
        assert_eq!(action.text, "Benutzer in Okta sperren, über Okta acme");
        assert_eq!(
            action.markdown,
            "**Benutzer in Okta sperren**, über Okta acme"
        );
        let done = german.target(&ApprovalTargetView {
            detail: Some(" blocked ".to_owned()),
            ..target("Done")
        });
        assert_eq!(done.text, "203.0.113.5: erledigt · blocked");
        assert_eq!(done.markdown, "`203.0.113.5`: erledigt · blocked");
        // Why a step was skipped is on the case in Markdown already.
        let skipped = german.progress(&approved(skipped()));
        assert_eq!(
            skipped,
            Some(ApprovalLine {
                markdown: "Übersprungen um {{TIME(1970-01-01T00:00:00Z)}}: No user to act on: `ada` is **protected**.".to_owned(),
                text: "Übersprungen um 00:00 UTC: No user to act on: ada is protected.".to_owned(),
            })
        );
    }

    #[test]
    fn who_decided_and_when_is_said_even_when_nobody_knows_them() {
        let german = words("de");
        let by_ben = german.headline(&rejected(), &CASE, "Ben Baker");
        assert_eq!(
            by_ben.markdown,
            "Von Ben Baker um {{TIME(1970-01-01T00:00:00Z)}} abgelehnt. Es wurde nichts getan."
        );
        assert_eq!(
            by_ben.text,
            "Von Ben Baker um 00:00 UTC abgelehnt. Es wurde nichts getan."
        );
        let english = ApprovalWords::in_english().with_days();
        assert_eq!(
            english.headline(&rejected(), &CASE, "").text,
            "Rejected by Someone at 1970-01-01 00:00 UTC. Nothing was done."
        );
        // A step without a time of its own finished no sooner than it was approved.
        assert_eq!(
            english
                .progress(&approved(Progress::Done { completed_at: None }))
                .map(|line| line.text)
                .as_deref(),
            Some("Done at 1970-01-01 00:00 UTC.")
        );
        assert_eq!(english.progress(&rejected()), None);
    }

    #[test]
    fn lists_and_numbers_are_written_as_the_reader_s_language_writes_them() {
        let evidence = [
            ApprovalEvidence::Requests {
                rejected: 1_180,
                reached_app: 24,
                errored: 0,
                reached_database: 1,
            },
            ApprovalEvidence::ThreatIntel(vec!["a.test".to_owned(), "b.test".to_owned()]),
            ApprovalEvidence::Requests {
                rejected: 1,
                reached_app: 0,
                errored: 0,
                reached_database: 0,
            },
            ApprovalEvidence::Requests {
                rejected: 0,
                reached_app: 0,
                errored: 0,
                reached_database: 0,
            },
            ApprovalEvidence::NotOwnAddress(Vec::new()),
        ];
        let said = |language: &str| -> Vec<String> {
            words(language)
                .evidence(&evidence)
                .into_iter()
                .map(|line| line.text)
                .collect()
        };
        assert_eq!(
            said("en"),
            [
                "1,205 requests behind the case: Turned away: 1,180, Reached the app: 24, and Reached the database: 1",
                "Known to threat intel: a.test and b.test",
                "1 request behind the case: Turned away: 1",
            ]
        );
        assert_eq!(
            said("de"),
            [
                "1.205 Anfragen hinter dem Fall: Abgewiesen: 1.180, Bis zur App gelangt: 24, Bis zur Datenbank gelangt: 1",
                "Threat Intel bekannt: a.test, b.test",
                "1 Anfrage hinter dem Fall: Abgewiesen: 1",
            ]
        );
        assert_eq!(said("ja")[1], "脅威インテリジェンスで既知：a.test、b.test");
        assert_eq!(
            words("de").evidence(&evidence)[1].markdown,
            "Threat Intel bekannt: `a.test`, `b.test`"
        );
    }

    #[test]
    fn a_press_is_answered_with_who_was_first() {
        let late = ApprovalAnswer::AlreadyRejected {
            person: "Ana".to_owned(),
            time: "10:00 UTC".to_owned(),
        };
        assert_eq!(
            ApprovalWords::in_english().answer(&late),
            "Already rejected by Ana at 10:00 UTC, so nothing was done."
        );
        assert_eq!(
            words("de").answer(&late),
            "Bereits von Ana um 10:00 UTC abgelehnt, daher wurde nichts getan."
        );
        assert!(ApprovalWords::in_english()
            .answer(&ApprovalAnswer::NotReadable)
            .contains("Open the case in OneUptime"));
    }

    #[test]
    fn the_product_goes_by_the_name_of_the_installation() {
        set_installation_brand(Arc::new(|| InstallationBrand {
            product_name: Some("Acme Ops".to_owned()),
            ..InstallationBrand::default()
        }));
        let english = ApprovalWords::in_english();
        assert_eq!(
            english.source(&ApprovalSource::OneUptimeAi).text,
            "Asked by Acme Ops AI, which is working the case."
        );
        assert_eq!(
            words("de").undo(None).text,
            "Kann in Acme Ops nicht rückgängig gemacht werden."
        );
        assert!(english
            .answer(&ApprovalAnswer::Changed)
            .ends_with("Open the case in Acme Ops to decide there."));
        for line in said_of_the_step(english)
            .into_iter()
            .chain(said_of_the_decision(english))
        {
            assert!(!line.contains("OneUptime"), "{line}");
        }
    }
}
