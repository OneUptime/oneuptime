//! What OneUptime AI changes in the project's records when somebody asks for it: incidents and
//! alerts it declares, acknowledges, resolves, links and writes notes on, on-call policies it
//! pages, and the runbooks, playbooks and investigations it starts.
//!
//! Each makes the change the Dashboard makes for the same action, as the person who asked: what
//! they may not do there, they may not do here. The card that asks for their approval names the
//! records as they know them, and the card an action leaves says what it did.

mod affected_resources;
mod cases;
mod definitions;
mod investigation;
mod links;
mod names;
mod new_records;
mod notes;
mod runs;
mod states;
mod subject;

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use ou_model_hooks::state_order::{to_state_list_row, StateListRow};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

pub(crate) use self::affected_resources::{resource_declared_on, writes_links_to_fix};
pub use self::cases::playbook_steps_in_words;
use self::names::RecordNames;
use self::states::Move;
pub(crate) use self::subject::Subject;
use crate::insight_scan::exception_text::{slice_utf16, utf16_len};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::setup_actions::cards::ActionCard;
use crate::setup_actions::words::{CardWords, Sentence};
use crate::setup_actions::{
    arg_string, create_permissions, update_permissions, ActionFailure, ActionResult, Prepared,
    SetupAction, SetupActionContext, SetupRefusal,
};

/// How much of a note or a description a card shows.
const MAX_ON_CARD: usize = 200;

/// Who may start a runbook, some or all of them: which ones the person's own permission
/// reaches is asked for the runbook that is named.
const RUNBOOK_RUN_PERMISSIONS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// One change of the project's records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordAction {
    Create(Subject),
    Acknowledge(Subject),
    Resolve(Subject),
    /// Links one to the infrastructure and services it is about.
    Link(Subject),
    /// Writes a note only the people who can see it read.
    AddNote(Subject),
    PagePolicy,
    RunRunbook,
    PostStatusUpdate,
    ChangeSeverity,
    StartInvestigation,
    AddCaseNote,
    RunPlaybook,
}

/// Every one, in the order the model is offered them.
pub(crate) static RECORD_ACTIONS: [RecordAction; 17] = [
    RecordAction::Create(Subject::Incident),
    RecordAction::Acknowledge(Subject::Incident),
    RecordAction::Resolve(Subject::Incident),
    RecordAction::Create(Subject::Alert),
    RecordAction::Acknowledge(Subject::Alert),
    RecordAction::Resolve(Subject::Alert),
    RecordAction::Link(Subject::Incident),
    RecordAction::Link(Subject::Alert),
    RecordAction::PagePolicy,
    RecordAction::RunRunbook,
    RecordAction::PostStatusUpdate,
    RecordAction::ChangeSeverity,
    RecordAction::AddNote(Subject::Incident),
    RecordAction::AddNote(Subject::Alert),
    RecordAction::StartInvestigation,
    RecordAction::AddCaseNote,
    RecordAction::RunPlaybook,
];

/// The one the model calls by this name.
pub(crate) fn record_action(name: &str) -> Option<&'static RecordAction> {
    RECORD_ACTIONS.iter().find(|action| action.name() == name)
}

#[async_trait]
impl SetupAction for RecordAction {
    fn name(&self) -> &'static str {
        use Subject::{Alert, Incident};
        match self {
            Self::Create(Incident) => "create_incident",
            Self::Create(Alert) => "create_alert",
            Self::Acknowledge(Incident) => "acknowledge_incident",
            Self::Acknowledge(Alert) => "acknowledge_alert",
            Self::Resolve(Incident) => "resolve_incident",
            Self::Resolve(Alert) => "resolve_alert",
            Self::Link(subject) => subject.info().link_tool,
            Self::AddNote(Incident) => "create_incident_note",
            Self::AddNote(Alert) => "create_alert_note",
            Self::PagePolicy => "page_on_call_policy",
            Self::RunRunbook => "run_runbook",
            Self::PostStatusUpdate => "post_incident_status_update",
            Self::ChangeSeverity => "change_incident_severity",
            Self::StartInvestigation => "start_investigation",
            Self::AddCaseNote => "add_security_case_note",
            Self::RunPlaybook => "run_security_playbook",
        }
    }

    fn description(&self) -> &'static str {
        definitions::description(*self)
    }

    fn input_schema(&self) -> Value {
        definitions::input_schema(*self)
    }

    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        match self {
            // One that starts acknowledged or resolved is one created and then acknowledged or
            // resolved, paging nobody: it takes the permission to change its state too.
            Self::Create(subject) => {
                let info = subject.info();
                let mut groups = vec![create_permissions(info.table)];
                if new_records::asks_for_start(args) {
                    groups.push(create_permissions(info.timeline_table));
                }
                groups
            }
            Self::Acknowledge(subject) | Self::Resolve(subject) => {
                vec![create_permissions(subject.info().timeline_table)]
            }
            Self::Link(subject) => vec![update_permissions(subject.info().table)],
            Self::AddNote(subject) => vec![create_permissions(subject.info().note_table)],
            Self::PagePolicy => vec![create_permissions("OnCallDutyPolicyExecutionLog")],
            Self::RunRunbook => vec![RUNBOOK_RUN_PERMISSIONS.to_vec()],
            Self::PostStatusUpdate => vec![create_permissions("IncidentPublicNote")],
            Self::ChangeSeverity => vec![update_permissions("Incident")],
            // Which of the two it is for is asked when it runs.
            Self::StartInvestigation => {
                let mut either = update_permissions("Incident");
                either.extend(update_permissions("Alert"));
                vec![either]
            }
            Self::AddCaseNote => vec![create_permissions("SecurityCaseNote")],
            Self::RunPlaybook => vec![create_permissions("SecurityPlaybookRun")],
        }
    }

    fn products(&self) -> &'static [ProductKey] {
        match self {
            Self::Create(subject)
            | Self::Acknowledge(subject)
            | Self::Resolve(subject)
            | Self::Link(subject)
            | Self::AddNote(subject) => match subject {
                Subject::Incident => &[ProductKey::Incidents],
                Subject::Alert => &[ProductKey::Alerts],
            },
            Self::PostStatusUpdate | Self::ChangeSeverity => &[ProductKey::Incidents],
            Self::PagePolicy => &[ProductKey::OnCall],
            Self::RunRunbook => &[ProductKey::Runbooks],
            Self::StartInvestigation => &[],
            Self::AddCaseNote | Self::RunPlaybook => &[ProductKey::SecurityEvents],
        }
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    /// High-impact external/execution actions (running runbooks or security playbooks, publishing
    /// external status page updates, and paging on-call policies) always require responder approval
    /// even when a conversation runs in AutoRun mode.
    fn asks_in_every_mode(&self, _args: &Map<String, Value>, _words: &CardWords) -> bool {
        matches!(
            self,
            Self::RunRunbook | Self::RunPlaybook | Self::PostStatusUpdate | Self::PagePolicy
        )
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        self.title_with(args, &RecordNames::default())
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        match *self {
            Self::Create(subject) => new_records::prepare(subject, args, ctx).await,
            Self::Link(subject) => links::prepare(subject, args, ctx).await,
            action => {
                let names = RecordNames::read(&args, ctx, action.records_in_title()).await;
                Prepared {
                    words: CardWords {
                        title: (!names.is_empty()).then(|| action.title_with(&args, &names)),
                        named_arguments: names.arguments(),
                        ..CardWords::default()
                    },
                    arguments: args,
                    not_run_without_approval: None,
                }
            }
        }
    }

    async fn check(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        match *self {
            Self::Create(subject) => new_records::execute(subject, args, ctx).await,
            Self::Acknowledge(subject) => {
                states::execute(subject, Move::Acknowledge, args, ctx).await
            }
            Self::Resolve(subject) => states::execute(subject, Move::Resolve, args, ctx).await,
            Self::Link(subject) => links::execute(subject, args, ctx).await,
            Self::AddNote(subject) => notes::add_note(subject, args, ctx).await,
            Self::PagePolicy => runs::page_policy(args, ctx).await,
            Self::RunRunbook => runs::run_runbook(args, ctx).await,
            Self::PostStatusUpdate => notes::post_status_update(args, ctx).await,
            Self::ChangeSeverity => states::change_severity(args, ctx).await,
            Self::StartInvestigation => investigation::execute(args, ctx).await,
            Self::AddCaseNote => cases::add_note(args, ctx).await,
            Self::RunPlaybook => cases::run_playbook(args, ctx).await,
        }
    }
}

fn bad_data(why: impl Into<String>) -> ActionFailure {
    ActionFailure::BadData(why.into())
}

/// The ID a call names a record by, when it is one.
fn id_argument(args: &Map<String, Value>, argument: &str) -> Option<Uuid> {
    arg_string(args, argument).and_then(|id| Uuid::parse_str(id).ok())
}

/// The ID a call may name a record by; what is no ID is refused.
fn optional_id(args: &Map<String, Value>, argument: &str) -> Result<Option<Uuid>, ActionFailure> {
    match (arg_string(args, argument), id_argument(args, argument)) {
        (Some(_), None) => Err(bad_data(format!(
            "{argument} must be a OneUptime ID (a UUID)."
        ))),
        (_, id) => Ok(id),
    }
}

/// The ID a call has to name a record by; `missing` says how to find one.
fn required_id(
    args: &Map<String, Value>,
    argument: &str,
    missing: impl Into<String>,
) -> Result<Uuid, ActionFailure> {
    optional_id(args, argument)?.ok_or_else(|| bad_data(missing))
}

/// The person who asked; a change nobody signed in asked for is refused.
fn signed_in(ctx: &SetupActionContext, doing: &str) -> Result<Uuid, ActionFailure> {
    ctx.user_id()
        .ok_or_else(|| bad_data(format!("No authenticated user in context; cannot {doing}.")))
}

fn table_of(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("there is no {name} table")))
}

fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_string(), Value::Bool(true)))
        .collect()
}

/// The name a row holds, or nothing.
fn name_of(row: &PgRow) -> &str {
    row.get("name").and_then(Value::as_str).unwrap_or_default()
}

/// One record of the project, read with `props`.
async fn read_one(
    ctx: &SetupActionContext,
    table: &str,
    id: Uuid,
    select: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    ctx.service
        .find_one_by_id(table_of(table)?, id, Some(select), props)
        .await
}

/// A new record of the project, by the person who asked for it.
fn new_row(ctx: &SetupActionContext, user_id: Uuid) -> PgRow {
    let mut row = PgRow::new();
    row.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    row.insert("createdByUserId".to_string(), json!(user_id.to_string()));
    row
}

/// Creates a record as the person; the row as it was stored.
async fn create_as_person(
    ctx: &SetupActionContext,
    table: &str,
    row: PgRow,
) -> Result<PgRow, ActionFailure> {
    let created = ctx
        .service
        .create(table_of(table)?, row, &ctx.props, Vec::new())
        .await?;
    Ok(created.record)
}

/// The project's states of incidents or alerts, in their order, read as OneUptime: where each
/// stands is the project's to say.
async fn project_states(
    subject: Subject,
    ctx: &SetupActionContext,
) -> Result<Vec<StateListRow>, DbError> {
    let definition = &subject.info().states;
    let mut select = columns(&["_id", "name", "createdAt", definition.order_column]);
    for built_in in definition.built_ins {
        select.insert(built_in.flag.to_string(), Value::Bool(true));
    }
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let mut sort = Map::new();
    sort.insert(definition.order_column.to_string(), json!("ASC"));
    let found = ctx
        .service
        .find_by(
            table_of(definition.table)?,
            query,
            Some(&select),
            Some(&sort),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .map(|row| to_state_list_row(definition, row))
        .collect())
}

/// The start of a long text, for a card.
fn start_of(text: &str) -> String {
    if utf16_len(text) <= MAX_ON_CARD {
        return text.to_string();
    }
    format!("{}…", slice_utf16(text, MAX_ON_CARD))
}

/// What an action answers: what the model is told and the record it reads on from, the chip
/// that opens the record, and the card.
fn answer(
    lines: &[String],
    row: &[(&str, Value)],
    citation: Sentence,
    citation_target: Option<Value>,
    card: ActionCard,
) -> ActionResult {
    let row: Vec<(String, Value)> = row
        .iter()
        .map(|(name, value)| ((*name).to_string(), value.clone()))
        .collect();
    let serialized =
        ToolResultSerializer::serialize_rows(&[row], None, RedactionOptions::default());
    ActionResult {
        text_for_llm: format!("{}\n{}", lines.join("\n"), serialized.text),
        row_count: 1,
        citation,
        citation_target,
        card: Some(card),
        record_seen: None,
    }
}

#[cfg(test)]
#[path = "record_actions_tests.rs"]
mod tests;
