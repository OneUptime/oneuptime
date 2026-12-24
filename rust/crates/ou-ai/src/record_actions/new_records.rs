//! Declaring an incident or an alert: its severity, where it starts, and what it is linked to.
//!
//! The severity is the one the call names, else the project's first, never an archived one; the
//! card says which before anyone allows it.
//!
//! A record starts where every new one starts, and its create sets off what answers a live
//! problem: its on-call policies page people. Somebody writing up what already happened needs it
//! to start later, so that nobody is paged for a problem that is handled or over: acknowledged,
//! or resolved, whatever the project calls these states. Such a record is one that was created
//! and then acknowledged or resolved, so it takes the permission to change the record's state
//! too: who may file incidents but not close them must not be able to file one nobody is paged
//! for.

use ou_db_pg::{DbError, InteractionProps, PgRow};
use ou_markdown::FeedMarkdown;
use ou_model_hooks::state_order::built_in_row;
use serde_json::{json, Map, Value};

use super::affected_resources::{self, ToLink};
use super::subject::{Record, Subject};
use super::{
    answer, bad_data, columns, create_as_person, name_of, new_row, project_states, read_one,
    signed_in, start_of,
};
use crate::setup_actions::cards::{ActionCard, CardFact, FactValue, LinePart};
use crate::setup_actions::reads::{read_as_person, row_id};
use crate::setup_actions::words::{text, CardWords, Sentence};
use crate::setup_actions::{arg_string, ActionFailure, ActionResult, Prepared, SetupActionContext};

/// The argument that says where a new record starts.
const START_ARGUMENT: &str = "initialState";

/// The most severities of a project that are read.
const MAX_SEVERITIES: u32 = 50;

/// Where a new record starts, when not where every new one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// Somebody is on it already: no on-call policy pages anyone.
    Acknowledged,
    /// It is over: it pages nobody, and nothing answers it as a live problem.
    Resolved,
}

impl Start {
    fn as_str(self) -> &'static str {
        match self {
            Self::Acknowledged => "acknowledged",
            Self::Resolved => "resolved",
        }
    }

    /// The flag of the project's state it starts in.
    fn flag(self) -> &'static str {
        match self {
            Self::Acknowledged => "isAcknowledgedState",
            Self::Resolved => "isResolvedState",
        }
    }

    /// What the approval card says of it.
    fn on_approval(self) -> Sentence {
        Sentence::plain(match self {
            Self::Acknowledged => "Starts acknowledged, so it pages nobody.",
            Self::Resolved => "Starts resolved, so it pages nobody.",
        })
    }

    /// What the card the record leaves says of it.
    fn on_card(self) -> Sentence {
        Sentence::plain(match self {
            Self::Acknowledged => "Started acknowledged",
            Self::Resolved => "Started resolved",
        })
    }

    /// What the model is told the record set off.
    fn for_model(self, noun: &str) -> String {
        match self {
            Self::Acknowledged => format!("It started in the project's acknowledged state, so no on-call policy paged anyone; its feed says why. Its rules, owners and feed ran as for any new {noun}."),
            Self::Resolved => format!("It started in the project's resolved state: no on-call policy paged anyone, and it is not grouped into an episode, remediated or investigated, and no Slack or Microsoft Teams channel is opened for it. Its rules, owners and feed ran as for any new {noun}."),
        }
    }
}

/// The start a call asks for: none, one of the two, or something that is neither.
fn requested_start(args: &Map<String, Value>) -> Result<Option<Start>, ()> {
    match args.get(START_ARGUMENT) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(start)) => match start.trim().to_lowercase().as_str() {
            "" => Ok(None),
            "acknowledged" => Ok(Some(Start::Acknowledged)),
            "resolved" => Ok(Some(Start::Resolved)),
            _ => Err(()),
        },
        Some(_) => Err(()),
    }
}

/// Whether the call asks for a start of its own, one that is neither of the two too: a value
/// the action refuses is never a way past the permission it takes.
pub(super) fn asks_for_start(args: &Map<String, Value>) -> bool {
    requested_start(args) != Ok(None)
}

/// The argument's schema.
pub(super) fn start_schema(subject: Subject) -> Value {
    let noun = subject.info().noun;
    json!({
        "type": "string",
        "enum": [Start::Acknowledged.as_str(), Start::Resolved.as_str()],
        "description": format!("Leave it out for a new {noun}: it starts where every new {noun} starts, and its on-call policies page people. Only to write up a problem that already happened, on the user's word: \"acknowledged\" when somebody is already on it, \"resolved\" when it is over. Either way it pages nobody, and a resolved {noun} is also not grouped, remediated or investigated. Never use it to keep people from being paged about a live problem."),
    })
}

/// The severities a new record may take, in the project's order: what the Dashboard's form
/// offers the person.
pub(super) async fn read_severities(
    subject: Subject,
    ctx: &SetupActionContext,
) -> Result<Vec<PgRow>, DbError> {
    let mut query = Map::new();
    query.insert("isArchived".to_string(), json!(false));
    read_as_person(
        ctx,
        subject.info().severity_table,
        query,
        &["_id", "name", "order"],
        Some(("order", "ASC")),
        MAX_SEVERITIES,
    )
    .await
}

/// The severity a call names, matched without regard to case or the spaces around it.
pub(super) fn severity_called<'r>(severities: &'r [PgRow], named: &str) -> Option<&'r PgRow> {
    let named = named.trim().to_lowercase();
    severities
        .iter()
        .find(|severity| !named.is_empty() && name_of(severity).trim().to_lowercase() == named)
}

/// The severity a new record takes, and whether it is the one the call named; else the
/// project's first.
fn pick_severity<'r>(severities: &'r [PgRow], named: Option<&str>) -> Option<(&'r PgRow, bool)> {
    let first = severities.first()?;
    let found = named.and_then(|named| severity_called(severities, named));
    Some(found.map_or((first, false), |severity| (severity, true)))
}

/// What the person approves: the page's resource, the severity and the start written out, and
/// each of them in words.
pub(super) async fn prepare(
    subject: Subject,
    mut args: Map<String, Value>,
    ctx: &SetupActionContext,
) -> Prepared {
    affected_resources::write_out_page_resource(&mut args, ctx);
    let start = requested_start(&args).ok().flatten();
    if let Some(start) = start {
        args.insert(START_ARGUMENT.to_string(), json!(start.as_str()));
    }
    // A read that fails leaves its line out: the card shows the call's own arguments, and
    // running it says what went wrong.
    let to_link = affected_resources::resolve(&args, ctx)
        .await
        .unwrap_or_default();
    let severities = read_severities(subject, ctx).await.unwrap_or_default();
    let severity = pick_severity(&severities, arg_string(&args, "severityName"))
        .map(|(severity, _)| name_of(severity).trim())
        .filter(|name| !name.is_empty());
    let mut described_arguments = Vec::new();
    let mut description = Vec::new();
    if let Some(severity) = severity {
        args.insert("severityName".to_string(), json!(severity));
        description.push(Sentence::of(
            "Severity: {{severity}}.",
            vec![("severity", text(severity))],
        ));
    }
    if arg_string(&args, "severityName").is_some() {
        described_arguments.push("severityName".to_string());
    }
    if let Some(start) = start {
        description.push(start.on_approval());
        described_arguments.push(START_ARGUMENT.to_string());
    }
    description.extend(affected_resources::lines_for_person(
        "Linked to {{resources}}.",
        &to_link,
    ));
    Prepared {
        arguments: args,
        words: CardWords {
            description,
            described_arguments,
            ..CardWords::default()
        },
        not_run_without_approval: None,
    }
}

/// The project's state a record that is written up afterwards starts in, read as OneUptime:
/// which state that is, is the project's to say.
async fn state_to_start_in(
    subject: Subject,
    start: Start,
    ctx: &SetupActionContext,
) -> Result<String, ActionFailure> {
    let info = subject.info();
    let states = project_states(subject, ctx).await?;
    built_in_row(&states, start.flag())
        .map(|state| state.id)
        .ok_or_else(|| {
            bad_data(format!(
                "This project has no {} {} state. Add one in {} first.",
                start.as_str(),
                info.noun,
                info.state_settings
            ))
        })
}

/// Whether the project tells its status pages' subscribers of a new incident when nobody is
/// asked. A project that cannot be read tells them, as every project did before it could
/// choose.
async fn tells_subscribers(ctx: &SetupActionContext) -> bool {
    const COLUMN: &str = "notifyStatusPageSubscribersOfNewIncidentsByDefault";
    let select = columns(&["_id", COLUMN]);
    let root = InteractionProps::root();
    match read_one(ctx, "Project", ctx.project_id, &select, &root).await {
        Ok(project) => {
            project.as_ref().and_then(|row| row.get(COLUMN)) != Some(&Value::Bool(false))
        }
        Err(error) => {
            tracing::warn!(project_id = %ctx.project_id, "Ask AI could not read whether the project tells status page subscribers of new incidents by default; this one tells them: {error:?}");
            true
        }
    }
}

/// Declares it.
pub(super) async fn execute(
    subject: Subject,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let info = subject.info();
    let title = arg_string(args, "title")
        .ok_or_else(|| bad_data(format!("title is required to create {}.", info.a_noun)))?;
    let user_id = signed_in(ctx, &format!("create {}", info.a_noun))?;
    let start = requested_start(args).map_err(|()| {
        bad_data(format!(
            "{START_ARGUMENT} must be \"acknowledged\" or \"resolved\". Leave it out for a new {} that pages its on-call policies.",
            info.noun
        ))
    })?;
    let severities = read_severities(subject, ctx).await?;
    let severity_named = arg_string(args, "severityName");
    let (severity, is_named) =
        pick_severity(&severities, severity_named).ok_or_else(|| bad_data(info.no_severities))?;
    let to_link = affected_resources::resolve(args, ctx).await?;
    let state = match start {
        Some(start) => Some(state_to_start_in(subject, start, ctx).await?),
        None => None,
    };

    let description = arg_string(args, "description").unwrap_or_default();
    let mut record = new_row(ctx, user_id);
    record.insert("title".to_string(), json!(title));
    // The model wrote it from what it read, telemetry included: nothing in it acts on its own
    // in the record's feed, in Slack or in Microsoft Teams.
    record.insert(
        "description".to_string(),
        json!(FeedMarkdown::ai_written(description).into_string()),
    );
    record.insert(
        info.severity_column.to_string(),
        severity.get("_id").cloned().unwrap_or_default(),
    );
    if let Some(state) = state {
        record.insert(info.state_column.to_string(), json!(state));
    }
    // Linked with the create itself: the investigation and the fixes it starts read these.
    record.extend(affected_resources::lists_of(&to_link.linked));
    if subject == Subject::Incident && !tells_subscribers(ctx).await {
        record.insert(
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
            json!(false),
        );
    }
    let row = create_as_person(ctx, info.table, record).await?;
    let id = row_id(&row, "_id")
        .ok_or_else(|| ActionFailure::Failed(format!("the new {} has no ID", info.noun)))?;
    let created = Record { subject, id, row };
    let told = Told {
        title,
        description,
        severity: name_of(severity),
        severity_not_found: severity_named
            .filter(|_| !is_named)
            .map(|named| severity_not_found(subject, named, &severities)),
        start,
        to_link: &to_link,
    };
    Ok(told.of(&created))
}

/// What the model is told when the severity it named is not one of the project's.
fn severity_not_found(subject: Subject, named: &str, severities: &[PgRow]) -> String {
    let noun = subject.info().noun;
    let names: Vec<&str> = severities
        .iter()
        .map(name_of)
        .filter(|name| !name.is_empty())
        .collect();
    format!(
        "No {noun} severity of this project is named {}, so it took the first, {}. The project's {noun} severities: {}.",
        Value::from(named),
        severities.first().map(name_of).unwrap_or_default(),
        names.join(", ")
    )
}

/// What is said of a record that was declared.
struct Told<'a> {
    title: &'a str,
    description: &'a str,
    severity: &'a str,
    severity_not_found: Option<String>,
    start: Option<Start>,
    to_link: &'a ToLink,
}

impl Told<'_> {
    fn of(&self, created: &Record) -> ActionResult {
        let info = created.subject.info();
        let linked = &self.to_link.linked;
        // An alert is known by its number with the project's prefix everywhere here.
        let number = match created.subject {
            Subject::Incident => created.plain_number(),
            Subject::Alert => created.shown_number(),
        };
        let mut lines = vec![format!(
            "Successfully created {} {number} (\"{}\", severity {}).",
            info.noun, self.title, self.severity
        )];
        lines.extend(self.start.map(|start| start.for_model(info.noun)));
        lines.extend(self.severity_not_found.clone());
        if !linked.is_empty() {
            lines.push(format!(
                "Linked to: {}.",
                affected_resources::described(linked)
            ));
        }
        lines.extend(
            self.to_link
                .not_linked
                .iter()
                .map(|reason| format!("Not linked: {reason}")),
        );
        if linked.is_empty() {
            lines.push(format!(
                "It is linked to no infrastructure or service, and OneUptime AI fixes only what {} is linked to. When you know what it is about, link it with {}.",
                info.a_noun, info.link_tool
            ));
        }
        let mut row = vec![
            ("id", json!(created.id.to_string())),
            (
                info.number_column,
                match created.subject {
                    Subject::Incident => json!(created.number()),
                    Subject::Alert => json!(number),
                },
            ),
            ("title", json!(self.title)),
            ("severity", json!(self.severity)),
        ];
        if !linked.is_empty() {
            row.push((
                "affectedResources",
                json!(affected_resources::described(linked)),
            ));
        }

        let mut line = Vec::new();
        if !self.severity.is_empty() {
            line.push(LinePart::Sentence(Sentence::of(
                "Severity: {{severity}}",
                vec![("severity", text(self.severity))],
            )));
        }
        line.extend(self.start.map(|start| LinePart::Sentence(start.on_card())));
        let mut facts = Vec::new();
        if !linked.is_empty() {
            facts.push(CardFact {
                label: "Affected resources",
                value: FactValue::List(affected_resources::listed(linked)),
            });
        }
        if !self.description.is_empty() {
            facts.push(CardFact::text("Description", start_of(self.description)));
        }
        answer(
            &lines,
            &row,
            Sentence::of(info.created_citation, vec![(info.noun, text(number))]),
            Some(created.subject.view(created.id)),
            ActionCard {
                title: info.created_card,
                heading: format!("{} · {}", created.shown_number(), self.title),
                kind: info.table,
                line,
                facts: (!facts.is_empty()).then_some(facts),
                link: Some(created.subject.view(created.id)),
                test_page: None,
            },
        )
    }
}

#[cfg(test)]
#[path = "new_records_tests.rs"]
mod tests;
