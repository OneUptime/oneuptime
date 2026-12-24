//! Ask AI builds a workflow (Node's `Toolbox/WorkflowBuilderTools`, #5945): two reads - what
//! steps there are ([`find_workflow_components`]) and whether a draft holds together
//! ([`check_workflow_draft`]) - and the action that makes it ([`CreateWorkflow`]), from the
//! draft the reads helped write, built into the graph the Builder saves
//! ([`ou_workflow::builder`]).
//!
//! The workflow is made as the Dashboard makes one: through the app's service, as the person,
//! so what they may not create in the Builder this does not create, and the trigger is
//! denormalized and a schedule registered as for any other save. It is an ordinary action, not
//! a setup action: the conversation's permission mode decides whether it waits for the person's
//! approval (Ask for approval) or runs at once (Auto-run).
//!
//! A new workflow starts turned off, and nothing here turns one on: a person reads it in the
//! Builder and flips the switch, since a workflow acts on its own afterwards. A secret is never
//! asked for in chat either: the setting is left empty, and the Builder's own checks say which
//! to fill in.
//!
//! Changing a workflow (`update_workflow`) is [`super::workflow_change`].

use async_trait::async_trait;
use ou_base_api::signing_key::token_signing_key;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, PgService, WriteSource};
use ou_workflow::builder::{
    build_graph_from_draft, catalog, check_workflow_draft, lint_graph, read_workflow_draft,
    Argument, Component, WorkflowDraft, WorkflowLintIssue, WorkflowLintRule,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::cards::{ActionCard, CardFact, LinePart};
use super::reads::{read_as_person, row_id};
use super::words::{term, text, CardWords, Sentence};
use super::{
    arg_bool, arg_string, create_permissions, ActionFailure, ActionResult, Prepared, SetupAction,
    SetupActionContext, SetupRefusal,
};
use crate::llm::LLMToolDefinition;
use crate::workflow_draft::seen::see_workflow;
use crate::workflow_draft::{title_of_step, StepFingerprints};

/// The read that finds what a workflow can be made of.
pub const FIND_WORKFLOW_COMPONENTS: &str = "find_workflow_components";
/// The read that checks a draft.
pub const CHECK_WORKFLOW_DRAFT: &str = "check_workflow_draft";
/// The action that makes a workflow.
pub const CREATE_WORKFLOW: &str = "create_workflow";

/// The most components a search lists (`MAX_SEARCH_RESULTS`).
const MAX_SEARCH_RESULTS: usize = 25;
/// The most components read in full at once (`MAX_COMPONENTS_IN_DETAIL`).
const MAX_COMPONENTS_IN_DETAIL: usize = 8;
/// The most of the Builder's issues the model is told (`MAX_ISSUES_TOLD`).
const MAX_ISSUES_TOLD: usize = 30;
/// The longest a workflow's name is (`MAX_WORKFLOW_NAME_LENGTH`).
const MAX_WORKFLOW_NAME_LENGTH: usize = 100;
/// The longest a workflow's description is kept (`MAX_WORKFLOW_DESCRIPTION_LENGTH`).
pub(super) const MAX_WORKFLOW_DESCRIPTION_LENGTH: usize = 500;
/// How many custom fields of a kind are read (`limit: 100`).
const MAX_CUSTOM_FIELDS: u32 = 100;

/// The citations' words (`AI_TOOL_CITATIONS`).
pub const WORKFLOW_COMPONENTS_CITATION: &str = "Workflow components";
pub const WORKFLOW_DRAFT_CITATION: &str = "Workflow draft";
const CREATED_WORKFLOW_CITATION: &str = "Created workflow \"{{name}}\"";
/// The card's title and lines (`AI_ACTION_TITLES.createWorkflow`, `AI_ACTION_LINES`).
const TITLE: &str = "Create workflow: {{name}}";
const UNTITLED: &str = "Untitled";
const WORKFLOW_STEPS: &str = "Steps: {{steps}}.";
const WORKFLOW_STARTS_OFF: &str =
    "It starts turned off, so nothing runs until someone turns it on.";

const FIND_DESCRIPTION: &str = "What a workflow can be made of. Pass query to search the triggers and steps by what they do, and trigger=true for triggers only. Then pass componentIds for up to 8 of them to get each one's settings, outputs and return values, and for a record step the columns of its record and the project's custom fields. Do this before writing a draft for create_workflow or update_workflow: a setting's id, an output's id and a return value's id are all read from here.";
const CHECK_DESCRIPTION: &str = "Check a draft before asking the user to approve create_workflow or update_workflow. It changes nothing. It says what stops the draft being saved, and what the Builder would say of it: settings still to fill in, a reference to a step or value that does not exist, a step nothing leads to. Fix what it finds, except settings only the user can fill in.";
const CREATE_DESCRIPTION: &str = "Create a new workflow from a draft of its steps and connections, as the user describes it. It starts turned off, and you cannot turn it on: the user reads it in the Builder and does that. Find its components with find_workflow_components, and check the draft with check_workflow_draft first. Use this when the user asks you to build, make or set up a workflow or an automation.";

/// What a step of a draft is (`STEPS_ARGUMENT_SCHEMA`).
pub(crate) fn steps_schema() -> Value {
    json!({
        "type": "array",
        "description": "Every step, the trigger first. id is yours to choose (letters, numbers, - and _), and is how later steps read it: {{local.components.<id>.returnValues.<returnValueId>}}. componentId and the keys of arguments come from find_workflow_components. Leave a password, token or webhook URL out: a person fills those in.",
        "items": {
            "type": "object",
            "properties": {
                "id": { "type": "string" },
                "componentId": { "type": "string" },
                "arguments": { "type": "object" }
            },
            "required": ["id", "componentId"]
        }
    })
}

/// What a connection of a draft is (`CONNECTIONS_ARGUMENT_SCHEMA`).
pub(crate) fn connections_schema() -> Value {
    json!({
        "type": "array",
        "description": "What leads to what, by step id. fromOutput is the output it leaves by. It can be left out where a step has one output, or for its success output.",
        "items": {
            "type": "object",
            "properties": {
                "from": { "type": "string" },
                "fromOutput": { "type": "string" },
                "to": { "type": "string" }
            },
            "required": ["from", "to"]
        }
    })
}

/// The two reads, as the model is offered them (`FindWorkflowComponentsTool`,
/// `CheckWorkflowDraftTool`).
pub fn read_definitions() -> Vec<LLMToolDefinition> {
    vec![
        LLMToolDefinition {
            name: FIND_WORKFLOW_COMPONENTS.to_string(),
            description: FIND_DESCRIPTION.to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Words to find: 'incident created', 'slack message', 'if else', 'webhook'."
                    },
                    "trigger": {
                        "type": "boolean",
                        "description": "true for triggers only, false for steps only."
                    },
                    "componentIds": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The components to get in full, by their id."
                    }
                }
            }),
        },
        LLMToolDefinition {
            name: CHECK_WORKFLOW_DRAFT.to_string(),
            description: CHECK_DESCRIPTION.to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "steps": steps_schema(),
                    "connections": connections_schema()
                },
                "required": ["steps", "connections"]
            }),
        },
    ]
}

/// Whether `name` is one of the two reads.
pub fn is_workflow_read(name: &str) -> bool {
    name == FIND_WORKFLOW_COMPONENTS || name == CHECK_WORKFLOW_DRAFT
}

/// What a read gives the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRead {
    /// What the model is shown.
    pub text: String,
    /// The rows it counts.
    pub row_count: usize,
}

/// A setting as the model reads it (`describeSetting`).
fn describe_setting(argument: &Argument) -> Value {
    let mut setting = Map::new();
    setting.insert("id".to_string(), json!(argument.id));
    setting.insert("name".to_string(), json!(argument.name));
    setting.insert("type".to_string(), json!(argument.input_type));
    setting.insert("required".to_string(), json!(argument.required));
    setting.insert("description".to_string(), json!(argument.description));
    if let Some(placeholder) = argument
        .placeholder
        .as_ref()
        .filter(|text| !text.is_empty())
    {
        setting.insert("example".to_string(), json!(placeholder));
    }
    if let Some(choices) = &argument.choices {
        setting.insert(
            "choices".to_string(),
            json!(choices
                .iter()
                .map(|choice| &choice.value)
                .collect::<Vec<_>>()),
        );
    }
    if let Some(table) = argument
        .linked_table
        .as_ref()
        .filter(|text| !text.is_empty())
    {
        setting.insert("takesIdOf".to_string(), json!(table));
    }
    if let Some(rule) = &argument.shown_when {
        setting.insert(
            "onlyWhen".to_string(),
            json!({ "setting": rule.argument_id, "isOneOf": rule.values }),
        );
    }
    Value::Object(setting)
}

/// The table a record's custom fields are defined in, and how the Builder sorts them
/// (`CUSTOM_FIELD_RECORD_KINDS`, `CUSTOM_FIELD_READERS`): only an incident's have an order of
/// their own.
fn custom_field_definitions(record_table: &str) -> Option<(&'static str, &'static str)> {
    let definition_table = match record_table {
        "Incident" | "IncidentTemplate" => "IncidentCustomField",
        "Alert" => "AlertCustomField",
        "Monitor" | "MonitorTemplate" => "MonitorCustomField",
        "ScheduledMaintenance" | "ScheduledMaintenanceTemplate" => {
            "ScheduledMaintenanceCustomField"
        }
        "StatusPage" => "StatusPageCustomField",
        "OnCallDutyPolicy" => "OnCallDutyPolicyCustomField",
        "Team" => "TeamCustomField",
        "ProjectUserProfile" => "TeamMemberCustomField",
        "InventoryItem" => "InventoryItemCustomField",
        "SecurityCase" => "SecurityCaseCustomField",
        "Service" => "ServiceCustomField",
        _ => return None,
    };
    let sort = if definition_table == "IncidentCustomField" {
        "sortOrder"
    } else {
        "createdAt"
    };
    Some((definition_table, sort))
}

/// A dropdown custom field's options, by their values (`parseCustomFieldDropdownOptions`): a
/// JSON list with colors, or one per line.
fn dropdown_option_values(serialized: Option<&str>) -> Vec<String> {
    let Some(serialized) = serialized.map(str::trim).filter(|text| !text.is_empty()) else {
        return Vec::new();
    };
    let option_value = |option: &Value| -> Option<String> {
        let value = match option {
            Value::String(text) => Some(text.as_str()),
            Value::Object(fields) => fields
                .get("value")
                .filter(|value| !value.is_null())
                .or_else(|| fields.get("label"))
                .and_then(Value::as_str),
            _ => None,
        }?;
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    };
    if serialized.starts_with('[') {
        if let Ok(Value::Array(options)) = serde_json::from_str::<Value>(serialized) {
            let is_structured = options.iter().any(|option| {
                option
                    .as_object()
                    .is_some_and(|fields| fields.contains_key("color"))
            });
            if is_structured {
                return options.iter().filter_map(option_value).collect();
            }
        }
    }
    serialized
        .split('\n')
        .filter_map(|line| option_value(&json!(line)))
        .collect()
}

/// The project's custom fields of a table's records, read as the person, as the Builder
/// lists them (`describeCustomFields`); none when they cannot be read - the person may not
/// read them, or the project's plan has none - or when no person asks.
async fn describe_custom_fields(table: &str, ctx: Option<&SetupActionContext>) -> Vec<Value> {
    let (Some(ctx), Some((definition_table, sort))) = (ctx, custom_field_definitions(table)) else {
        return Vec::new();
    };
    let Ok(rows) = read_as_person(
        ctx,
        definition_table,
        Map::new(),
        &["name", "customFieldType", "dropdownOptions"],
        Some((sort, "ASC")),
        MAX_CUSTOM_FIELDS,
    )
    .await
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let name = row.get("name").and_then(Value::as_str)?;
            if name.trim().is_empty() {
                return None;
            }
            let mut field = Map::new();
            field.insert("name".to_string(), json!(name));
            field.insert(
                "type".to_string(),
                json!(row
                    .get("customFieldType")
                    .and_then(Value::as_str)
                    .filter(|kind| !kind.is_empty())
                    .unwrap_or("Text")),
            );
            let options =
                dropdown_option_values(row.get("dropdownOptions").and_then(Value::as_str));
            if !options.is_empty() {
                field.insert("options".to_string(), json!(options));
            }
            Some(Value::Object(field))
        })
        .collect()
}

/// A component in full, as the model reads it to write a step of it (`describeComponent`).
async fn describe_component(component: &Component, ctx: Option<&SetupActionContext>) -> Value {
    let mut described = Map::new();
    described.insert("id".to_string(), json!(component.id));
    described.insert("title".to_string(), json!(component.title));
    described.insert("kind".to_string(), json!(component.component_type.as_str()));
    described.insert("category".to_string(), json!(component.category));
    described.insert("description".to_string(), json!(component.description));
    described.insert(
        "settings".to_string(),
        Value::Array(component.arguments.iter().map(describe_setting).collect()),
    );
    described.insert(
        "outputs".to_string(),
        json!(component
            .out_ports
            .iter()
            .map(|port| &port.id)
            .collect::<Vec<_>>()),
    );
    described.insert(
        "returnValues".to_string(),
        Value::Array(
            component
                .return_values
                .iter()
                .map(
                    |value| json!({ "id": value.id, "name": value.name, "type": value.value_type }),
                )
                .collect(),
        ),
    );
    if let Some(table) = &component.table_name {
        described.insert(
            "recordColumns".to_string(),
            json!(catalog().record_columns(table)),
        );
        let custom_fields = describe_custom_fields(table, ctx).await;
        if !custom_fields.is_empty() {
            described.insert("customFields".to_string(), Value::Array(custom_fields));
            described.insert(
                "customFieldsAreWritten".to_string(),
                json!("Under the column customFields, by name: {\"customFields\": {\"Priority\": \"P1\"}}. A trigger or a step passes them on when its select names customFields."),
            );
        }
    }
    Value::Object(described)
}

/// The non-empty texts of a list argument, as written (`ToolArgs.getStringArray`).
fn arg_string_array(args: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let strings: Vec<String> = args
        .get(key)?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .collect();
    (!strings.is_empty()).then_some(strings)
}

/// What a workflow can be made of (`FindWorkflowComponentsTool.execute`): a search by
/// `query`, or up to eight components read in full by `componentIds`, each record step with
/// its record's columns and the project's custom fields read as the person in `ctx`. As one
/// document: this is the product's own catalog, with the project's custom field names, so
/// nothing in it is a secret, and nothing is redacted from it.
pub async fn find_workflow_components(
    args: &Map<String, Value>,
    ctx: Option<&SetupActionContext>,
) -> Result<WorkflowRead, String> {
    let rows: Vec<Value> = match arg_string_array(args, "componentIds") {
        Some(component_ids) => {
            let mut rows = Vec::new();
            let mut unknown = Vec::new();
            for component_id in component_ids.iter().take(MAX_COMPONENTS_IN_DETAIL) {
                match catalog().component(component_id) {
                    Some(component) => rows.push(describe_component(component, ctx).await),
                    None => unknown.push(component_id.clone()),
                }
            }
            if !unknown.is_empty() {
                rows.push(
                    json!({ "notFound": unknown, "whatToDo": "Search for them with query." }),
                );
            }
            rows
        }
        None => {
            let query = arg_string(args, "query").ok_or_else(|| {
                "Pass query to search for a component, or componentIds to read some.".to_string()
            })?;
            catalog()
                .search(query, arg_bool(args, "trigger"))
                .into_iter()
                .take(MAX_SEARCH_RESULTS)
                .map(|component| {
                    json!({
                        "id": component.id,
                        "title": component.title,
                        "kind": component.component_type.as_str(),
                        "category": component.category,
                        "description": component.description,
                    })
                })
                .collect()
        }
    };
    Ok(WorkflowRead {
        text: Value::Array(rows.clone()).to_string(),
        row_count: rows.len(),
    })
}

/// The Builder's issues, as the model is told them (`describeIssues`).
fn describe_issues(issues: &[WorkflowLintIssue]) -> String {
    issues
        .iter()
        .take(MAX_ISSUES_TOLD)
        .map(|issue| match &issue.component_id {
            Some(step) => format!("- {step}: {}", issue.message),
            None => format!("- {}", issue.message),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A new id, as the Builder's (`UUID.generate`).
fn generate_id() -> String {
    Uuid::new_v4().to_string()
}

/// What the Builder says of a draft's graph (`getLintIssues(buildGraphFromDraft(...))`).
fn lint_draft(draft: &WorkflowDraft) -> Vec<WorkflowLintIssue> {
    lint_graph(&build_graph_from_draft(draft, &mut generate_id))
}

/// Whether a draft can be saved, and what the Builder would say of it
/// (`CheckWorkflowDraftTool.execute`). It changes nothing.
pub fn check_workflow_draft_text(args: &Map<String, Value>) -> WorkflowRead {
    let draft = read_workflow_draft(args);
    let problems = check_workflow_draft(&draft);
    let text = if problems.is_empty() {
        let issues = lint_draft(&draft);
        if issues.is_empty() {
            "This draft can be saved, and the Builder finds nothing to say of it.".to_string()
        } else {
            format!(
                "This draft can be saved. The Builder would say:\n{}",
                describe_issues(&issues)
            )
        }
    } else {
        format!(
            "This draft cannot be saved yet:\n{}",
            problems
                .iter()
                .map(|problem| format!("- {problem}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    WorkflowRead {
        text,
        row_count: problems.len(),
    }
}

/// A draft's steps in the Builder's words: the trigger, then what follows
/// (`describeStepTitles`).
pub(super) fn describe_step_titles(draft: &WorkflowDraft) -> String {
    draft
        .steps
        .iter()
        .map(|step| title_of_step(&step.component_id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The workflow's name, as the model gave it (`readWorkflowName`).
pub(super) fn read_workflow_name(args: &Map<String, Value>) -> Result<&str, ActionFailure> {
    let name = arg_string(args, "name").ok_or_else(|| {
        ActionFailure::BadData("name is required to create a workflow.".to_string())
    })?;
    if name.encode_utf16().count() > MAX_WORKFLOW_NAME_LENGTH {
        return Err(ActionFailure::BadData(format!(
            "A workflow's name can be {MAX_WORKFLOW_NAME_LENGTH} characters at most."
        )));
    }
    Ok(name)
}

/// The start of `text`, at most `units` UTF-16 units of it, on a whole character
/// (`slice(0, units)`).
pub(super) fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, c) in text.char_indices() {
        used += c.len_utf16();
        if used > units {
            return text.get(..index).unwrap_or(text);
        }
    }
    text
}

/// What the model is told of a workflow it made or changed (`describeSaved`), `saved` first.
pub(super) fn describe_saved(
    saved: &str,
    id: &str,
    is_on: bool,
    issues: &[WorkflowLintIssue],
) -> String {
    let runs = if is_on {
        "It is turned on, so its next run uses this."
    } else {
        "It is turned off: nothing starts it until someone turns it on, with the Enabled switch at the top of its Builder. Tell the user to read it there first, and that you cannot turn it on."
    };
    let mut text = format!("{saved} Its id is {id}. {runs}");
    if !issues.is_empty() {
        text.push_str(&format!(
            "\nThe Builder says:\n{}\nTell the user which settings they have to fill in, by step. Do not ask them for a password, token or webhook URL here.",
            describe_issues(issues)
        ));
    }
    text
}

/// A workflow's card (`AI_ACTION_CARD_KINDS.workflow`, `AI_ACTION_CARD_LINES.workflowTurnedOff`,
/// `AI_ACTION_CARD_FACTS`).
const WORKFLOW_CREATED: &str = "Workflow created";
const WORKFLOW_KIND: &str = "Workflow";
pub(super) const WORKFLOW_TURNED_OFF: &str = "Turned off until someone turns it on";
const WORKFLOW_STEPS_FACT: &str = "Workflow steps";
const TO_FILL_IN_FACT: &str = "Still to fill in";

/// A workflow's steps on its card, and the settings still to fill in (`getCardFacts`).
pub(super) fn card_facts(draft: &WorkflowDraft, issues: &[WorkflowLintIssue]) -> Vec<CardFact> {
    let mut facts = vec![CardFact::text(
        WORKFLOW_STEPS_FACT,
        describe_step_titles(draft),
    )];
    let to_fill_in = settings_to_fill_in(issues);
    if !to_fill_in.is_empty() {
        facts.push(CardFact::text(TO_FILL_IN_FACT, to_fill_in.join(" ")));
    }
    facts
}

/// The card a workflow leaves once it is made or changed (`WidgetBuilder.actionCard`).
pub(super) fn workflow_card(
    title: &'static str,
    name: &str,
    id: &str,
    line: Vec<LinePart>,
    facts: Option<Vec<CardFact>>,
) -> ActionCard {
    ActionCard {
        title,
        heading: name.to_string(),
        kind: WORKFLOW_KIND,
        line,
        facts,
        link: Some(json!({
            "type": "WorkflowBuilder",
            "params": { "workflowId": id }
        })),
        test_page: None,
    }
}

/// The key of the fingerprints that steps are told apart by, of this installation's own.
pub(crate) async fn step_fingerprints(
    pool: &PgPool,
    service: &PgService,
) -> Result<StepFingerprints, DbError> {
    let signing_key = token_signing_key(pool, Some(service.encryption_secret())).await?;
    Ok(StepFingerprints::new(&signing_key))
}

/// What a person is left to fill in, as opposed to what is wrong with the draft (`isToFillIn`).
fn settings_to_fill_in(issues: &[WorkflowLintIssue]) -> Vec<String> {
    issues
        .iter()
        .filter(|issue| issue.rule == WorkflowLintRule::MissingRequiredArgument)
        .map(|issue| issue.message.clone())
        .collect()
}

/// The revision a workflow's graph is at: 0 for one saved before they were counted
/// (`getGraphRevision`).
pub(crate) fn graph_revision_of(workflow: &Map<String, Value>) -> i64 {
    workflow
        .get("graphRevision")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// `create_workflow` (Node's `CreateWorkflowTool`): a new workflow from a draft, turned off.
#[derive(Debug)]
pub struct CreateWorkflow;

#[async_trait]
impl SetupAction for CreateWorkflow {
    fn name(&self) -> &'static str {
        CREATE_WORKFLOW
    }

    fn description(&self) -> &'static str {
        CREATE_DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": format!("What the workflow is called, in {MAX_WORKFLOW_NAME_LENGTH} characters at most.")
                },
                "description": {
                    "type": "string",
                    "description": "What it does, in a sentence."
                },
                "steps": steps_schema(),
                "connections": connections_schema()
            },
            "required": ["name", "steps", "connections"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("Workflow")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Workflows]
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        Sentence::of(
            TITLE,
            vec![(
                "name",
                arg_string(args, "name").map_or_else(|| term(UNTITLED), text),
            )],
        )
    }

    async fn prepare(&self, args: Map<String, Value>, _ctx: &SetupActionContext) -> Prepared {
        // The steps and connections read as what they are, not as a line of JSON.
        let steps = describe_step_titles(&read_workflow_draft(&args));
        Prepared {
            arguments: args,
            words: CardWords {
                title: None,
                description: vec![
                    Sentence::of(WORKFLOW_STEPS, vec![("steps", text(steps))]),
                    Sentence::plain(WORKFLOW_STARTS_OFF),
                ],
                // Named by its title only where the prepare titles it (`prepareMutation`).
                named_arguments: Vec::new(),
                described_arguments: vec!["steps".to_string(), "connections".to_string()],
                ..CardWords::default()
            },
            not_run_without_approval: None,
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
        let name = read_workflow_name(args)?.to_string();
        let draft = read_workflow_draft(args);
        // What the model made a mistake in comes back to it, in words it can act on.
        let problems = check_workflow_draft(&draft);
        if !problems.is_empty() {
            return Err(ActionFailure::BadData(format!(
                "Nothing was saved. Fix these and try again: {}",
                problems.join(" ")
            )));
        }
        let graph = build_graph_from_draft(&draft, &mut generate_id);
        let table = find_table("Workflow")
            .ok_or_else(|| ActionFailure::Failed("the Workflow table is not known".to_string()))?;
        let mut workflow = Map::new();
        workflow.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        workflow.insert("name".to_string(), json!(name));
        workflow.insert("graph".to_string(), graph.clone());
        if let Some(description) = arg_string(args, "description") {
            workflow.insert(
                "description".to_string(),
                json!(utf16_prefix(description, MAX_WORKFLOW_DESCRIPTION_LENGTH)),
            );
        }
        // As the person: what they may not create in the Builder, this does not. Saying the
        // workflow is Ask AI's work, for its first version.
        let mut props = ctx.props.clone();
        props.tenant_id = Some(ctx.project_id.to_string());
        props.write_source = Some(WriteSource::AskAi);
        let created = ctx
            .service
            .create_with(table, CreateBy::new(workflow, props))
            .await?;
        let id = row_id(&created.record, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new workflow has no id".to_string()))?
            .to_string();
        let issues = lint_graph(&graph);
        // It wrote every step itself, so it knows them all. The workflow is made: where no
        // record of that can be kept, a change of it is only written after reading it again.
        let record_seen =
            step_fingerprints(&ctx.pool, &ctx.service)
                .await
                .ok()
                .map(|fingerprints| {
                    let revision = graph_revision_of(&created.record);
                    vec![see_workflow(&id, Some(&graph), revision, &fingerprints)]
                });
        Ok(ActionResult {
            text_for_llm: describe_saved(
                &format!("Created workflow \"{name}\"."),
                &id,
                false,
                &issues,
            ),
            row_count: 1,
            citation: Sentence::of(CREATED_WORKFLOW_CITATION, vec![("name", text(&name))]),
            citation_target: Some(json!({
                "type": "WorkflowBuilder",
                "params": { "workflowId": id }
            })),
            card: Some(workflow_card(
                WORKFLOW_CREATED,
                &name,
                &id,
                vec![LinePart::Sentence(Sentence::plain(WORKFLOW_TURNED_OFF))],
                Some(card_facts(&draft, &issues)),
            )),
            record_seen,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_search_lists_components_and_an_id_reads_one_in_full() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|error| error.to_string());
        let Ok(runtime) = runtime else {
            return;
        };
        let found = runtime.block_on(find_workflow_components(
            &object(json!({ "query": "slack message" })),
            None,
        ));
        let found = found.unwrap_or_else(|error| WorkflowRead {
            text: error,
            row_count: 0,
        });
        let rows: Vec<Value> = serde_json::from_str(&found.text).unwrap_or_default();
        assert_eq!(rows.len(), found.row_count);
        assert_eq!(rows[0]["id"], "slack-send-message-to-channel");
        assert_eq!(rows[0]["kind"], "Component");

        let read = runtime.block_on(find_workflow_components(
            &object(json!({ "componentIds": ["incident-create-one", "no-such-step", " "] })),
            None,
        ));
        let read = read.unwrap_or_else(|error| WorkflowRead {
            text: error,
            row_count: 0,
        });
        let rows: Vec<Value> = serde_json::from_str(&read.text).unwrap_or_default();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["title"], "Create One Incident");
        assert!(rows[0]["recordColumns"]
            .as_array()
            .is_some_and(|columns| columns
                .iter()
                .any(|column| column == "title: Long Text, required")));
        assert!(rows[0]["settings"]
            .as_array()
            .is_some_and(|settings| settings.iter().any(|setting| setting["id"] == "json")));
        assert_eq!(
            rows[1],
            json!({ "notFound": ["no-such-step"], "whatToDo": "Search for them with query." })
        );

        let refused = runtime.block_on(find_workflow_components(&Map::new(), None));
        assert_eq!(
            refused,
            Err("Pass query to search for a component, or componentIds to read some.".to_string())
        );
    }

    #[test]
    fn a_draft_is_checked_and_the_builder_says_what_is_left() {
        let broken = check_workflow_draft_text(&object(json!({ "steps": [], "connections": [] })));
        assert_eq!(
            broken.text,
            "This draft cannot be saved yet:\n- A workflow needs a trigger and at least one step: steps is empty."
        );
        assert_eq!(broken.row_count, 1);
        let unfinished = check_workflow_draft_text(&object(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "tell", "componentId": "slack-send-message-to-channel", "arguments": { "text": "Hello" } }
            ],
            "connections": [{ "from": "start", "to": "tell" }]
        })));
        assert_eq!(
            unfinished.text,
            "This draft can be saved. The Builder would say:\n- tell: \"Slack Incoming Webhook URL\" is required but empty."
        );
        assert_eq!(unfinished.row_count, 0);
        let complete = check_workflow_draft_text(&object(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "note", "componentId": "log", "arguments": { "value": "{{local.components.start.returnValues.value}}" } }
            ],
            "connections": [{ "from": "start", "to": "note" }]
        })));
        assert_eq!(
            complete.text,
            "This draft can be saved, and the Builder finds nothing to say of it."
        );
    }

    #[test]
    fn the_card_names_the_workflow_and_its_steps() {
        let action = CreateWorkflow;
        assert!(!action.is_setup_action());
        assert_eq!(
            action
                .title(&object(json!({ "name": "Page on new incidents" })))
                .english(),
            "Create workflow: Page on new incidents"
        );
        let untitled = action.title(&Map::new());
        assert_eq!(untitled.english(), "Create workflow: Untitled");
        assert_eq!(
            untitled.to_json(),
            json!({ "template": "Create workflow: {{name}}", "values": { "name": { "term": "Untitled" } } })
        );
        assert_eq!(
            describe_step_titles(&read_workflow_draft(&object(json!({
                "steps": [
                    { "id": "start", "componentId": "incident-on-create" },
                    { "id": "tell", "componentId": "slack-send-message-to-channel" },
                    { "id": "x", "componentId": "nope" }
                ]
            })))),
            "On Create Incident, Send Message to Slack, nope"
        );
    }

    #[test]
    fn dropdown_options_are_read_by_their_values() {
        assert_eq!(
            dropdown_option_values(Some("P1\n P2 \n\nP3")),
            ["P1", "P2", "P3"]
        );
        assert_eq!(
            dropdown_option_values(Some(
                "[{\"value\": \"High\", \"color\": \"#ff0000\"}, {\"label\": \"Low\"}]"
            )),
            ["High", "Low"]
        );
        // A list with no color is read line by line, as written.
        assert_eq!(dropdown_option_values(Some("[\"a\"]")), ["[\"a\"]"]);
        assert!(dropdown_option_values(None).is_empty());
    }

    #[test]
    fn a_long_description_is_cut_as_javascript_cuts_it() {
        assert_eq!(utf16_prefix("abc", 2), "ab");
        assert_eq!(utf16_prefix("a\u{1f600}", 2), "a");
        assert_eq!(utf16_prefix("abc", 10), "abc");
    }
}

#[cfg(test)]
#[path = "workflow_tests.rs"]
mod coverage_tests;
