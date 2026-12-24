//! The Page someone form: what it asks, what it opens with, and what a submitted one says. Each
//! chat draws it its own way: Slack as a modal, Microsoft Teams as a card, Mattermost as a
//! dialog.

use ou_db_pg::unique_constraints::normalize_unique_name_key;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::MarkdownText;
use uuid::Uuid;

use super::about::{record_of_value, PageSubject};
use super::choices::{ChoiceGroup, ChoiceKind};
use super::people::{NamedGroups, NamedPeople};
use super::text::{split_name, PageText};
use super::ChatPages;
use crate::chat_members::ChatRefusal;
use crate::on_call_pages::{PageTargets, MAX_PAGE_MESSAGE_LENGTH, MAX_PAGE_TARGETS};

/// The longest message a page about something new takes: what a chat's text field holds.
pub(crate) const MAX_NEW_ALERT_MESSAGE_LENGTH: usize = 3_000;

const NOBODY_TO_PAGE: &str = "There is nobody you can page in this project yet: no on-call schedules, people, teams or on-call policies are available to you.";

/// What the people picked are asked to do, as a form's choice: its value and its label.
pub(crate) const RESPONDERS: (&str, &str) = ("Responders", "Responders: they take it on");
pub(crate) const OBSERVERS: (&str, &str) = ("Observers", "Observers: keep them informed");

/// The form, with what was typed filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageForm {
    /// The open incident or alert the page is about.
    pub(crate) heading: Option<MarkdownText>,
    /// Whom the form could not pick, and what to do about it.
    pub(crate) notes: Vec<String>,
    pub(crate) groups: Vec<ChoiceGroup>,
    /// The values of the choices picked already.
    pub(crate) picked: Vec<String>,
    pub(crate) who_hint: String,
    pub(crate) message: String,
    pub(crate) message_hint: String,
    /// Whether "Observers" is picked; none for something new, which needs responders.
    pub(crate) as_observers: Option<bool>,
    /// What the page is about, for the form's submission.
    pub(crate) value: String,
}

impl PageForm {
    pub(crate) const TITLE: &str = "Page someone";
    pub(crate) const WHO_LABEL: &str = "Who to page";
    pub(crate) const WHO_PLACEHOLDER: &str = "Pick people, a team or a schedule";
    pub(crate) const MESSAGE_LABEL: &str = "Message";
    pub(crate) const MESSAGE_PLACEHOLDER: &str = "What should they look at?";
    pub(crate) const PAGE_AS_LABEL: &str = "Page them as";
    pub(crate) const PAGE_AS_HINT: &str = "Observers are told while the people responding stay on it. Their answer only says they've seen it: nothing is acknowledged.";
    pub(crate) const SUBMIT: &str = "Page";

    /// Whether the page is about a record: then the record says what it is about, and the
    /// message may be left out.
    pub(crate) fn is_about_a_record(&self) -> bool {
        self.as_observers.is_some()
    }

    pub(crate) fn max_message_length(&self) -> usize {
        if self.is_about_a_record() {
            MAX_PAGE_MESSAGE_LENGTH
        } else {
            MAX_NEW_ALERT_MESSAGE_LENGTH
        }
    }
}

/// What a submitted form holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SubmittedPage {
    pub(crate) picked: Vec<String>,
    pub(crate) message: String,
    pub(crate) as_observers: bool,
    /// What the form was opened about ([`PageForm::value`]).
    pub(crate) value: String,
}

/// What is wrong with a submitted form, by the field it is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FormProblems {
    pub(crate) who: Option<String>,
    pub(crate) message: Option<String>,
}

impl SubmittedPage {
    /// What to correct before it can page, told from the form alone.
    pub(crate) fn problems(&self) -> Option<FormProblems> {
        let who = match self.targets().count() {
            0 => Some("Pick who to page.".to_owned()),
            count if count > MAX_PAGE_TARGETS => Some(format!("Pick {MAX_PAGE_TARGETS} at most.")),
            _ => None,
        };
        let message = (!self.is_about_a_record() && self.message.trim().is_empty())
            .then(|| "Write what the page is about.".to_owned());
        (who.is_some() || message.is_some()).then_some(FormProblems { who, message })
    }

    pub(crate) fn is_about_a_record(&self) -> bool {
        record_of_value(&self.value).is_some()
    }

    /// Whom it pages. A value no form of OneUptime's writes is left out.
    pub(crate) fn targets(&self) -> PageTargets {
        let mut targets = PageTargets::default();
        for value in &self.picked {
            let Some((kind, id)) = value.split_once(':') else {
                continue;
            };
            let Ok(id) = Uuid::try_parse(id.trim()) else {
                continue;
            };
            let kinds = [
                (ChoiceKind::Person, &mut targets.user_ids),
                (ChoiceKind::Team, &mut targets.team_ids),
                (ChoiceKind::Schedule, &mut targets.schedule_ids),
                (ChoiceKind::Policy, &mut targets.policy_ids),
            ];
            if let Some((_, ids)) = kinds.into_iter().find(|(own, _)| own.word() == kind) {
                ids.push(id);
            }
        }
        targets
    }
}

/// Whether what was typed pages at once: somebody to page, nobody named who cannot be, and a
/// message where the page needs one.
pub(crate) fn is_ready(
    text: &PageText,
    people: &NamedPeople,
    groups: &NamedGroups,
    subject: &PageSubject,
) -> bool {
    people.people.len() + groups.paged.len() > 0
        && people.not_told.is_empty()
        && groups.not_paged.is_empty()
        && text.unknown_names.is_empty()
        && (subject.record().is_some() || !text.message.is_empty())
}

/// What a form about a record is told when the record was resolved after it opened.
pub(crate) fn resolved_since(subject: &PageSubject) -> String {
    let label = match subject {
        PageSubject::New {
            resolved: Some(label),
        } => label,
        PageSubject::New { resolved: None } => "It",
        PageSubject::Record(record) => &record.label,
    };
    format!("{label} was resolved after the form opened, so nobody was paged.")
}

/// What the form opens with, from what was typed.
struct Prefill<'a> {
    groups: &'a [ChoiceGroup],
    picked: Vec<String>,
    notes: Vec<String>,
}

impl Prefill<'_> {
    /// Picks what the form offers. Whether it does.
    fn pick(&mut self, kind: ChoiceKind, id: Uuid) -> bool {
        let value = kind.value(id);
        let is_offered = self
            .groups
            .iter()
            .flat_map(|group| &group.choices)
            .any(|choice| choice.value == value);
        if is_offered {
            self.pick_value(&value);
        }
        is_offered
    }

    fn pick_value(&mut self, value: &str) {
        if !self.picked.iter().any(|picked| picked == value) {
            self.picked.push(value.to_owned());
        }
    }

    /// With nobody mentioned, the name of a schedule, team or policy the text starts with is
    /// picked, and what follows it is the message. Two of one kind with the name are left to the
    /// person: a page never guesses.
    fn pick_by_name(&mut self, message: &str) -> String {
        let groups = self.groups;
        let named = || {
            groups
                .iter()
                .filter(|group| group.kind != ChoiceKind::Person)
        };
        let names = named().flat_map(|group| group.choices.iter().map(|one| one.name.as_str()));
        let Some((name, rest)) = split_name(message, names) else {
            return message.to_owned();
        };
        let key = normalize_unique_name_key(name);
        for group in named() {
            let mut matching = group
                .choices
                .iter()
                .filter(|choice| normalize_unique_name_key(&choice.name) == key);
            match (matching.next(), matching.next()) {
                (Some(first), Some(_)) => self.notes.push(format!(
                    "More than one {} is called {}. Pick the one you mean below.",
                    group.kind.noun(),
                    first.name.trim()
                )),
                (Some(only), None) => self.pick_value(&only.value),
                (None, _) => {}
            }
        }
        rest
    }
}

impl ChatPages<'_> {
    /// The form for what was typed, or why there is none to open.
    pub(crate) async fn form(
        &self,
        text: &PageText,
        people: &NamedPeople,
        groups: &NamedGroups,
        subject: &PageSubject,
    ) -> Result<PageForm, ChatRefusal> {
        let choices = self.choices().await.map_err(|_| {
            ChatRefusal::Unavailable(format!(
                "{} couldn't open the form to page someone just now. Please try again in a minute.",
                self.product_name
            ))
        })?;
        if choices.is_empty() {
            return Err(ChatRefusal::Said(NOBODY_TO_PAGE.to_owned()));
        }
        Ok(self.form_of(text, people, groups, subject, choices))
    }

    fn form_of(
        &self,
        text: &PageText,
        people: &NamedPeople,
        groups: &NamedGroups,
        subject: &PageSubject,
        choices: Vec<ChoiceGroup>,
    ) -> PageForm {
        let product = self.product_name;
        let page_again = match self.workspace {
            WorkspaceType::MicrosoftTeams => "type page again",
            _ => "run /oneuptime page again",
        };
        let mut prefill = Prefill {
            groups: &choices,
            picked: Vec::new(),
            notes: people.not_told.clone(),
        };
        for person in &people.people {
            // Past its first hundred people the list leaves some out; a mention still pages them.
            if !prefill.pick(ChoiceKind::Person, person.user_id) {
                prefill.notes.push(format!(
                    "{} isn't in the list below. To page them, {page_again} with them @mentioned and a message.",
                    person.name
                ));
            }
        }
        for group in &groups.paged {
            let mut is_any_picked = false;
            for id in &group.schedule_ids {
                is_any_picked |= prefill.pick(ChoiceKind::Schedule, *id);
            }
            if !is_any_picked {
                let name = &group.name;
                prefill.notes.push(format!(
                    "The on-call schedules @{name} follows aren't in the list below. To page them, {page_again} with @{name} and a message."
                ));
            }
        }
        for group in &groups.not_paged {
            let why = if group.id.is_empty() {
                "."
            } else {
                ": it isn't connected to an on-call schedule you can see."
            };
            prefill.notes.push(format!(
                "{product} can't page @{}{why} Pick the on-call schedule, the team or the people below.",
                group.name
            ));
        }
        for name in &text.unknown_names {
            prefill.notes.push(format!(
                "{product} can't tell who {name} is. Pick them below."
            ));
        }
        let message = if text.names_nobody() {
            prefill.pick_by_name(&text.message)
        } else {
            text.message.clone()
        };
        let Prefill { picked, notes, .. } = prefill;
        PageForm {
            heading: subject.record().map(|record| record.heading()),
            notes,
            picked,
            who_hint: who_hint(&choices),
            groups: choices,
            message,
            message_hint: subject.message_hint(),
            as_observers: subject.record().map(|_| text.as_observers),
            value: subject.value(),
        }
    }
}

/// What the list says under it, with how to page whom it leaves out.
fn who_hint(groups: &[ChoiceGroup]) -> String {
    const HINT: &str = "A schedule pages whoever is on call in it now. A policy pages through its escalation rules.";
    match groups.iter().map(|group| group.not_shown).sum::<usize>() {
        0 => HINT.to_owned(),
        1 => format!("{HINT} 1 more person isn't listed. @mention anyone to page them at once."),
        more => format!(
            "{HINT} {more} more people aren't listed. @mention anyone to page them at once."
        ),
    }
}
