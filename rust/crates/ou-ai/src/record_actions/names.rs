//! The names a person knows an action's records by. The model names a record by its ID, which
//! tells the person who is asked to approve the action nothing; before the card is shown, each
//! record is read as the person and named as they know it - an incident by its number, a policy
//! or a runbook by its name in quotes. One they may not read, or that cannot be read, keeps
//! the ID the call named it by: running the action says why.

use serde_json::{Map, Value};
use uuid::Uuid;

use super::subject::{shown_number, Subject, TitleWords};
use super::{columns, id_argument, read_one, RecordAction};
use crate::setup_actions::words::{json_text, text, Sentence, SentenceValue};
use crate::setup_actions::{arg_string, SetupActionContext};

/// What a person calls a record.
#[derive(Debug, Clone, Copy)]
enum KnownBy {
    /// Its number: the column with the project's prefix, and the one without.
    Number(&'static str, &'static str),
    Name,
}

/// The table and the name of the record each argument names.
fn record_of(argument: &str) -> Option<(&'static str, KnownBy)> {
    Some(match argument {
        "incidentId" => (
            "Incident",
            KnownBy::Number("incidentNumberWithPrefix", "incidentNumber"),
        ),
        "alertId" => (
            "Alert",
            KnownBy::Number("alertNumberWithPrefix", "alertNumber"),
        ),
        "securityCaseId" => (
            "SecurityCase",
            KnownBy::Number("caseNumberWithPrefix", "caseNumber"),
        ),
        "onCallDutyPolicyId" => ("OnCallDutyPolicy", KnownBy::Name),
        "runbookId" => ("Runbook", KnownBy::Name),
        "securityPlaybookId" => ("SecurityPlaybook", KnownBy::Name),
        _ => return None,
    })
}

/// How the person knows the record of `id` that `argument` names.
pub(super) async fn name_for_person(
    ctx: &SetupActionContext,
    argument: &str,
    id: Uuid,
) -> Option<SentenceValue> {
    let (table, known_by) = record_of(argument)?;
    let select = match known_by {
        KnownBy::Number(prefixed, number) => columns(&["_id", prefixed, number]),
        KnownBy::Name => columns(&["_id", "name"]),
    };
    let row = read_one(ctx, table, id, &select, &ctx.props)
        .await
        .ok()
        .flatten()?;
    match known_by {
        KnownBy::Number(prefixed, number) => shown_number(&row, prefixed, number).map(text),
        // In quotes, so that a name does not run on into the sentence.
        KnownBy::Name => row
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(json_text),
    }
}

/// The records of a call that were read, by the argument that names each.
#[derive(Debug, Clone, Default)]
pub(super) struct RecordNames(Vec<(&'static str, SentenceValue)>);

impl RecordNames {
    /// Reads the records `arguments` name, as the person.
    pub(super) async fn read(
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
        arguments: &[&'static str],
    ) -> Self {
        let mut names = Vec::new();
        for &argument in arguments {
            let Some(id) = id_argument(args, argument) else {
                continue;
            };
            if let Some(name) = name_for_person(ctx, argument, id).await {
                names.push((argument, name));
            }
        }
        Self(names)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The arguments whose record the title names, which the card's list of arguments leaves
    /// out.
    pub(super) fn arguments(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|(argument, _)| (*argument).to_string())
            .collect()
    }

    /// The record's name, when it was read.
    fn read_name(&self, argument: &str) -> Option<SentenceValue> {
        self.0
            .iter()
            .find(|(name, _)| *name == argument)
            .map(|(_, value)| value.clone())
    }

    /// What a title calls the record: its name, else what the call named it by.
    fn of(&self, args: &Map<String, Value>, argument: &str) -> Option<SentenceValue> {
        self.read_name(argument)
            .or_else(|| arg_string(args, argument).map(text))
    }
}

/// A title that names one record, or none.
pub(super) fn one_named(
    words: TitleWords,
    placeholder: &'static str,
    name: Option<SentenceValue>,
) -> Sentence {
    match name {
        Some(name) => Sentence::of(words.named, vec![(placeholder, name)]),
        None => Sentence::plain(words.unnamed),
    }
}

impl RecordAction {
    /// The arguments whose records its title names.
    pub(super) fn records_in_title(self) -> &'static [&'static str] {
        match self {
            Self::Create(_) | Self::Link(_) => &[],
            Self::Acknowledge(subject) | Self::Resolve(subject) | Self::AddNote(subject) => {
                match subject {
                    Subject::Incident => &["incidentId"],
                    Subject::Alert => &["alertId"],
                }
            }
            Self::PostStatusUpdate | Self::ChangeSeverity => &["incidentId"],
            Self::PagePolicy => &["onCallDutyPolicyId", "incidentId"],
            Self::RunRunbook => &["runbookId", "incidentId"],
            Self::StartInvestigation => &["incidentId", "alertId"],
            Self::AddCaseNote => &["securityCaseId"],
            Self::RunPlaybook => &["securityCaseId", "securityPlaybookId"],
        }
    }

    /// The title of its card, its records named as `names` has them.
    pub(super) fn title_with(self, args: &Map<String, Value>, names: &RecordNames) -> Sentence {
        let incident = || names.of(args, "incidentId");
        match self {
            Self::Create(subject) => Sentence::of(
                subject.info().create_title,
                vec![(
                    "title",
                    arg_string(args, "title").map_or(SentenceValue::Term("Untitled"), text),
                )],
            ),
            Self::Acknowledge(subject) => {
                let info = subject.info();
                one_named(
                    info.acknowledge_title,
                    info.noun,
                    names.of(args, info.id_argument),
                )
            }
            Self::Resolve(subject) => {
                let info = subject.info();
                one_named(
                    info.resolve_title,
                    info.noun,
                    names.of(args, info.id_argument),
                )
            }
            Self::Link(subject) => {
                let info = subject.info();
                one_named(info.link_title, info.noun, names.of(args, info.id_argument))
            }
            Self::AddNote(subject) => {
                let info = subject.info();
                one_named(info.note_title, info.noun, names.of(args, info.id_argument))
            }
            Self::PostStatusUpdate => one_named(
                TitleWords {
                    named: "Post public status update on incident {{incident}}",
                    unnamed: "Post public status update on incident",
                },
                "incident",
                incident(),
            ),
            Self::ChangeSeverity => match (incident(), arg_string(args, "severityName")) {
                (Some(incident), Some(severity)) => Sentence::of(
                    "Change incident {{incident}} severity to {{severity}}",
                    vec![("incident", incident), ("severity", text(severity))],
                ),
                _ => Sentence::plain("Change incident severity"),
            },
            Self::PagePolicy => match (
                names.of(args, "onCallDutyPolicyId"),
                names.read_name("incidentId"),
            ) {
                (None, _) => Sentence::plain("Page on-call policy"),
                (Some(policy), Some(incident)) => Sentence::of(
                    "Page on-call policy {{policy}} for incident {{incident}}",
                    vec![("policy", policy), ("incident", incident)],
                ),
                (Some(policy), None) => {
                    Sentence::of("Page on-call policy {{policy}}", vec![("policy", policy)])
                }
            },
            Self::RunRunbook => {
                match (names.of(args, "runbookId"), names.read_name("incidentId")) {
                    (None, _) => Sentence::plain("Run runbook"),
                    (Some(runbook), Some(incident)) => Sentence::of(
                        "Run runbook {{runbook}} for incident {{incident}}",
                        vec![("runbook", runbook), ("incident", incident)],
                    ),
                    (Some(runbook), None) => {
                        Sentence::of("Run runbook {{runbook}}", vec![("runbook", runbook)])
                    }
                }
            }
            Self::StartInvestigation => [Subject::Incident, Subject::Alert]
                .into_iter()
                .find_map(|subject| {
                    let info = subject.info();
                    let name = names.of(args, info.id_argument)?;
                    Some(Sentence::of(
                        info.investigate_title,
                        vec![(info.noun, name)],
                    ))
                })
                .unwrap_or_else(|| Sentence::plain("Start AI investigation")),
            Self::AddCaseNote => one_named(
                TitleWords {
                    named: "Add a note to security case {{securityCase}}",
                    unnamed: "Add a note to security case",
                },
                "securityCase",
                names.of(args, "securityCaseId"),
            ),
            Self::RunPlaybook => match (
                names.of(args, "securityPlaybookId"),
                names.of(args, "securityCaseId"),
            ) {
                (Some(playbook), Some(security_case)) => Sentence::of(
                    "Run playbook {{playbook}} on security case {{securityCase}}",
                    vec![("playbook", playbook), ("securityCase", security_case)],
                ),
                _ => Sentence::plain("Run a playbook on a security case"),
            },
        }
    }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
