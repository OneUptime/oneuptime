//! OneUptime AI's setup actions (Node's `Toolbox/SetupTools`, #6829): the actions Ask AI
//! proposes when a person asks it to set something up - a monitor, a status page, an SLO, a
//! workflow - each made as the person, with their permissions, through the app's own service,
//! so every hook of a create runs.
//!
//! Each action has Node's arguments and its parts:
//! - `prepare`: the arguments it runs with, written out before anyone approves it, and what its
//!   card says (`prepareMutation`);
//! - `check`: why it cannot be proposed at all, said before a card is shown
//!   (`checkBeforeApproval`), after the toolbox's own gates ([`check_gates`]): a person in the
//!   project, their permissions, the product switched on;
//! - `execute`: the records it makes once approved.
//!
//! A setup action waits for the person's approval in every permission mode, Auto-run included,
//! and the actions one answer asks for run in their plan's order ([`SetupAction::plan_order`]).
//!
//! Ask AI's other actions ([`ACTIONS`]) are made the same way, but are no setup action
//! ([`SetupAction::is_setup_action`]): the conversation's permission mode decides whether one
//! waits for the person's approval or runs at once, as Node's ordinary mutations did -
//! `create_workflow` ([`workflow`]).

pub mod cards;
pub mod health_fix;
pub mod invite;
pub mod ladder;
pub mod monitor;
pub mod monitor_records;
pub mod paging;
pub mod plan_limits;
pub mod reads;
pub mod runner;
pub mod service_monitor;
pub mod service_recommendations;
pub mod slo;
pub mod status_page;
pub mod website;
pub mod words;
pub mod workflow;
pub mod workflow_change;

use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::server_products::{product_off_message, ServerProducts};
use ou_db_pg::table_permission::{refused_column, ModelPermissions};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, HeldPermissions, InteractionProps, PgService,
    RbacEngine,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::ask_ai::page_context::PageContext;
use crate::ask_ai::records_seen::RecordSeen;
use crate::llm::LLMToolDefinition;
use crate::service::ProjectLlm;
use words::{CardWords, Sentence};

/// Where a setup action runs (Node's `ToolContext`): the project of the request, never an
/// argument, and the person it acts for.
#[derive(Clone)]
pub struct SetupActionContext {
    /// The project the request is for.
    pub project_id: Uuid,
    /// The conversation it is asked for in (`ToolContext.conversationId`); none outside Ask
    /// AI's chat.
    pub conversation: Option<ConversationSoFar>,
    /// The person, as the request authenticated them, pinned to the project.
    pub props: InteractionProps,
    /// The app's service, its hooks registered: every read and create as the person.
    pub service: Arc<PgService>,
    /// The database, for what Node read as OneUptime.
    pub pool: PgPool,
    /// The language the person reads the Dashboard in, which a record's words are written in.
    pub language: Option<&'static str>,
    /// The setup actions of the same answer, in the order the model asked for them: one plan.
    /// Handed to a prepare and a check only.
    pub planned: Vec<PlannedCall>,
    /// Whether the server bills its projects (OneUptime Cloud).
    pub billing_enabled: bool,
    /// The products the server switched off; none means every product is on.
    pub products: Option<ServerProducts>,
    /// Where the server is reached (`<protocol>://<host>`), for the link of what it publishes.
    pub public_origin: Option<String>,
    /// What the project's plan holds a setup to before its card is shown.
    pub plan_limits: plan_limits::PlanLimits,
    /// Whether it runs outside Ask AI's chat (`isOutsideChat`): an MCP client's, which draws no
    /// card, so what a card offers is said in words.
    pub is_outside_chat: bool,
    /// Active Enterprise Edition features (used to gate SCIM Push Groups team locks).
    pub enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    /// The page the conversation is about, which an action goes by where its call does not say
    /// (`ToolContext.pageContext`); none outside Ask AI's chat.
    pub page: Option<PageContext>,
    /// The projects' AI service, which an investigation is started for; none while the server
    /// has none.
    pub project_llm: Option<Arc<dyn ProjectLlm>>,
    /// What the conversation has shown the model of the records its actions change
    /// (`ToolContext.recordsSeen`); none where nobody keeps that, outside Ask AI's chat.
    pub records_seen: Option<Vec<RecordSeen>>,
}

/// The conversation an action is asked for in, with what the answer being written has read and
/// shown so far. What its earlier answers did is on their messages.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversationSoFar {
    /// The conversation.
    pub id: Uuid,
    /// What the answer cites.
    pub citations: Vec<Value>,
    /// The lists and cards it shows.
    pub widgets: Vec<Value>,
}

impl std::fmt::Debug for SetupActionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupActionContext")
            .field("project_id", &self.project_id)
            .field("user_id", &self.props.user_id)
            .field("language", &self.language)
            .field("planned", &self.planned.len())
            .finish_non_exhaustive()
    }
}

impl SetupActionContext {
    /// The person's id, when a person asked.
    pub fn user_id(&self) -> Option<Uuid> {
        self.props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
    }
}

/// One setup action of an answer (`PlannedToolCall`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedCall {
    /// The action.
    pub name: String,
    /// What the model asked it with.
    pub arguments: Map<String, Value>,
}

/// What an action will do, settled before it is shown for approval (`PreparedMutation`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Prepared {
    /// The arguments that run once approved.
    pub arguments: Map<String, Value>,
    /// What its card says. Without a title of the prepare's own, the action's title stands.
    pub words: CardWords,
    /// Set when it would undo what was saved after the model last saw the record: it is then
    /// made only once a person approved it, whatever the permission mode
    /// (`notRunWithoutApproval`).
    pub not_run_without_approval: Option<NotRunWithoutApproval>,
}

/// Why an action was not made without a person's approval.
#[derive(Debug, Clone, PartialEq)]
pub struct NotRunWithoutApproval {
    /// What the model is told instead of a result.
    pub told_model: String,
    /// What the answer's record of the action says of it, in English.
    pub summary: String,
    /// The same as a sentence the Dashboard says in the reader's language, under the action's
    /// title. Without one, its row is its title and that it was skipped.
    pub reason: Option<Sentence>,
}

/// Why a call was refused (`AIToolRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolRefusal {
    /// The person's role grants none of the permissions it needs.
    Permission,
    /// A team the person belongs to blocks a permission it needs.
    TeamBlock,
    /// The project's plan does not include it.
    Plan,
    /// It is not the person's to do here.
    NotAllowed,
    /// Its product is switched off on this server.
    ProductOff,
}

impl ToolRefusal {
    /// As the run's activity keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "Permission",
            Self::TeamBlock => "TeamBlock",
            Self::Plan => "Plan",
            Self::NotAllowed => "NotAllowed",
            Self::ProductOff => "ProductOff",
        }
    }
}

/// Why a setup action is not proposed at all (`SetupActionRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupRefusal {
    /// What the model is told instead of a card.
    pub told_model: String,
    /// Set when it is the person's permissions or the project's plan.
    pub refusal: Option<ToolRefusal>,
}

impl SetupRefusal {
    /// A refusal that is neither the person's permissions nor the plan.
    pub fn told(told_model: impl Into<String>) -> Self {
        Self {
            told_model: told_model.into(),
            refusal: None,
        }
    }
}

/// What an action made (`ToolExecutionResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionResult {
    /// What the model is told.
    pub text_for_llm: String,
    /// The records it counts.
    pub row_count: usize,
    /// The chip under the answer that opens what it made (`citationWords`).
    pub citation: Sentence,
    /// The page the chip opens (`citationTarget`).
    pub citation_target: Option<Value>,
    /// The card it leaves under the answer (`widget`, `WidgetBuilder.actionCard`).
    pub card: Option<cards::ActionCard>,
    /// What the model has seen of the records it made or changed (`recordSeen`).
    pub record_seen: Option<Vec<RecordSeen>>,
}

/// Why an action failed when it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionFailure {
    /// What it was asked with is not something it can make.
    BadData(String),
    /// The person may not make it (`NotAuthorizedException`), or may not write one of its columns.
    NotAuthorized(String),
    /// The project's plan does not include it (`PaymentRequiredException`).
    PaymentRequired(String),
    /// It was not done, for a reason that is no failure (`ConflictException`).
    Conflict(String),
    /// It failed.
    Failed(String),
}

impl From<DbError> for ActionFailure {
    fn from(error: DbError) -> Self {
        let message = error.to_string();
        if refused_column(&error).is_some() {
            return Self::NotAuthorized(message);
        }
        match error {
            DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::Forbidden(_) => {
                Self::NotAuthorized(message)
            }
            DbError::PaymentRequired(_) => Self::PaymentRequired(message),
            DbError::Conflict(_) => Self::Conflict(message),
            DbError::BadData(_) | DbError::NameTaken { .. } | DbError::ValueTaken { .. } => {
                Self::BadData(message)
            }
            _ => Self::Failed(message),
        }
    }
}

/// What a call of an action came to (`ToolCallOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionOutcome {
    /// What the model is told: the result, or an error it can correct from.
    pub text_for_llm: String,
    /// What it made, when it ran.
    pub result: Option<ActionResult>,
    /// What went wrong, when it did not.
    pub error_message: Option<String>,
    /// Why it was refused, when it was.
    pub refusal: Option<ToolRefusal>,
}

impl ActionOutcome {
    /// Whether it ran.
    pub fn is_success(&self) -> bool {
        self.result.is_some()
    }

    /// One that was refused, or that failed.
    pub(crate) fn refused(
        text_for_llm: String,
        error_message: String,
        refusal: Option<ToolRefusal>,
    ) -> Self {
        Self {
            text_for_llm,
            result: None,
            error_message: Some(error_message),
            refusal,
        }
    }
}

/// One of OneUptime AI's setup actions.
#[async_trait]
pub trait SetupAction: Send + Sync + std::fmt::Debug {
    /// Its name, as the model calls it.
    fn name(&self) -> &'static str;
    /// What the model is told it does.
    fn description(&self) -> &'static str;
    /// The JSON Schema of what it takes.
    fn input_schema(&self) -> Value;
    /// The permissions it needs: every group, one of each (`getRequiredPermissionGroups`).
    fn required_permission_groups(&self, args: &Map<String, Value>) -> Vec<Vec<&'static str>>;
    /// The products it makes records of (`ToolProducts`).
    fn products(&self) -> &'static [ou_db_pg::server_products::ProductKey];
    /// Where it runs in its plan once approved, lowest first (`SETUP_PLAN_ORDER`).
    fn plan_order(&self) -> u32;
    /// Whether it is one of the setup actions (`ObservabilityTool.setupAction`): it asks for
    /// the person's approval in every permission mode, Auto-run included, takes from the model
    /// only what its schema takes, and is part of its answer's plan. An action that is not
    /// one asks only in Ask for approval, and runs at once in Auto-run unless
    /// [`Self::asks_in_every_mode`] says otherwise.
    fn is_setup_action(&self) -> bool {
        true
    }
    /// Whether the action strips arguments outside its schema before preparing and running
    /// (`ObservabilityTool.takesOnlyItsSchema`).
    fn takes_only_its_schema(&self) -> bool {
        self.is_setup_action()
    }
    /// Whether this call asks for the person's approval in every permission mode, Auto-run
    /// included (`ObservabilityTool.asksInEveryMode`), by its arguments and by what its card
    /// says of it.
    fn asks_in_every_mode(&self, _args: &Map<String, Value>, _words: &CardWords) -> bool {
        self.is_setup_action()
    }
    /// Its card's title, from its arguments (`buildActionTitle`).
    fn title(&self, args: &Map<String, Value>) -> Sentence;
    /// The arguments it runs with and what its card says (`prepareMutation`). Reads only, as
    /// the person; never fails for the model's mistakes - running it reports those.
    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared;
    /// Why it cannot be proposed, read before any card is shown (`checkBeforeApproval`): a
    /// read that fails lets the card show, and running it says what went wrong.
    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal>;
    /// What it makes, once approved.
    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure>;

    /// Its definition, as the model is offered it.
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            input_schema: self.input_schema(),
        }
    }
}

/// The actions Ask AI makes on this server, in the toolbox's order: the setup actions, then
/// `create_workflow`.
pub static ACTIONS: [&dyn SetupAction; 12] = [
    &invite::InvitePeople,
    &paging::SetUpPaging,
    &paging::AddToOnCallPolicy,
    &health_fix::ApplySetupHealthFix,
    &ladder::SetHowToReachMe,
    &website::SetUpWebsiteMonitoring,
    &monitor::SetUpMonitor,
    &service_monitor::SetUpServiceMonitor,
    &slo::SetUpSlo,
    &status_page::PublishStatusPage,
    &status_page::AddMonitorsToStatusPage,
    &workflow::CreateWorkflow,
];

/// The action of this name.
pub fn action(name: &str) -> Option<&'static dyn SetupAction> {
    ACTIONS.iter().copied().find(|action| action.name() == name)
}

/// The setup action of this name (`AIToolbox.isSetupAction`).
pub fn setup_action(name: &str) -> Option<&'static dyn SetupAction> {
    action(name).filter(|action| action.is_setup_action())
}

/// The order a turn's approved calls run in (`orderForRun`): as asked, except setup actions,
/// which run in their plan's order; calls of the same order keep theirs.
pub fn order_for_run<T>(calls: Vec<T>, name_of: impl Fn(&T) -> &str) -> Vec<T> {
    let mut ordered: Vec<(u32, usize, T)> = calls
        .into_iter()
        .enumerate()
        .map(|(index, call)| {
            let order = setup_action(name_of(&call)).map_or(u32::MAX, |action| action.plan_order());
            (order, index, call)
        })
        .collect();
    ordered.sort_by_key(|(order, index, _)| (*order, *index));
    ordered.into_iter().map(|(_, _, call)| call).collect()
}

/// The arguments of a call its schema takes, and nothing else (`readArgumentsTheSchemaTakes`):
/// what its prepare fills in is never the caller's to hand it.
pub fn arguments_the_schema_takes(
    action: &dyn SetupAction,
    args: &Map<String, Value>,
) -> Map<String, Value> {
    let schema = action.input_schema();
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Map::new();
    };
    properties
        .keys()
        .filter_map(|key| args.get(key).map(|value| (key.clone(), value.clone())))
        .collect()
}

/// The permissions any of which lets one read `table` (`getReadPermissions`).
pub fn read_permissions(table: &str) -> Vec<&'static str> {
    find_table(table)
        .map(|descriptor| ModelPermissions::for_table(descriptor).names(DatabaseRequestType::Read))
        .unwrap_or_default()
}

/// The permissions any of which lets one create `table` (`getCreatePermissions`).
pub fn create_permissions(table: &str) -> Vec<&'static str> {
    find_table(table)
        .map(|descriptor| {
            ModelPermissions::for_table(descriptor).names(DatabaseRequestType::Create)
        })
        .unwrap_or_default()
}

/// The permissions any of which lets one update `table` (`getUpdatePermissions`).
pub fn update_permissions(table: &str) -> Vec<&'static str> {
    find_table(table)
        .map(|descriptor| {
            ModelPermissions::for_table(descriptor).names(DatabaseRequestType::Update)
        })
        .unwrap_or_default()
}

/// The permissions any of which lets one delete `table` (`getDeletePermissions`).
pub fn delete_permissions(table: &str) -> Vec<&'static str> {
    find_table(table)
        .map(|descriptor| {
            ModelPermissions::for_table(descriptor).names(DatabaseRequestType::Delete)
        })
        .unwrap_or_default()
}

/// Whether a block refuses the group (`labelledBlocksRefuse`: a block on some labels too).
fn is_blocked_from_any(held: &HeldPermissions, group: &[&str]) -> bool {
    group.iter().any(|permission| {
        held.blocked.contains(*permission) || held.blocked_for_some_labels.contains(*permission)
    })
}

/// Whether one of the group is granted (`isGrantedAny`).
pub(crate) fn is_granted_any(held: &HeldPermissions, group: &[&str]) -> bool {
    !group.is_empty()
        && group
            .iter()
            .any(|permission| held.allowed.contains(*permission))
}

/// Whether the person holds one of the group, and no block on any of it (`holdsAnyOf` with
/// `labelledBlocksRefuse`).
pub fn holds_any_of(held: &HeldPermissions, group: &[&str]) -> bool {
    !is_blocked_from_any(held, group) && is_granted_any(held, group)
}

/// Whether the request is for this project alone (`isContextScopedToOneProject`).
pub(crate) fn is_scoped_to_project(ctx: &SetupActionContext) -> bool {
    if ctx.props.is_root || ctx.props.is_master_admin {
        return true;
    }
    if ctx.props.is_multi_tenant_request {
        return false;
    }
    ctx.props
        .normalized_tenant_id()
        .is_some_and(|tenant| tenant == ctx.project_id.to_string())
}

/// Whether a person asked (`hasPerson`): a user's request, not OneUptime's own.
fn has_person(ctx: &SetupActionContext) -> bool {
    ctx.props.user_id.is_some() && !ctx.props.is_root
}

/// The titles of `permissions`, as a person reads them (`getPermissionTitles`).
pub(crate) fn permission_titles(permissions: &[&str]) -> String {
    permissions
        .iter()
        .map(|permission| ou_schema_ir::permission_display_title(permission))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the model is told when the person may not use the tool `name`, and why
/// (`describePermissionRefusal`, `getPermissionRefusal`).
pub fn permission_refusal(
    name: &str,
    held: &HeldPermissions,
    groups: &[Vec<&'static str>],
) -> (String, ToolRefusal) {
    let refused = format!(
        "Error: the current user does not have permission to use {name}. Answer with the data you already have"
    );
    let missing = groups.iter().find(|group| !holds_any_of(held, group));
    let Some(missing) = missing.filter(|missing| !missing.is_empty()) else {
        return (
            format!("{refused}, and tell the user which permission is missing."),
            ToolRefusal::Permission,
        );
    };
    if !is_granted_any(held, missing) {
        return (
            format!(
                "{refused}, and tell the user which permission is missing. It needs one of these permissions: {}.",
                permission_titles(missing)
            ),
            ToolRefusal::Permission,
        );
    }
    let blocked: Vec<&str> = missing
        .iter()
        .copied()
        .filter(|permission| {
            held.blocked.contains(*permission) || held.blocked_for_some_labels.contains(*permission)
        })
        .collect();
    let on_some_labels_only = blocked
        .iter()
        .all(|permission| !held.blocked.contains(*permission));
    (
        format!(
            "{refused}, and tell the user why: they hold a permission it needs, but a team they belong to blocks {}{}, and a block on any permission this tool accepts refuses it{}.",
            permission_titles(&blocked),
            if on_some_labels_only { " on some labels" } else { "" },
            if on_some_labels_only { " everywhere" } else { "" },
        ),
        ToolRefusal::TeamBlock,
    )
}

/// The toolbox's own gates, asked before an action is proposed and again when it runs
/// (`refuseByGates`, `refuseProductsOffOnServer`): the request is for this project, a person
/// asked, they hold the permissions it needs, and its products are switched on.
pub async fn check_gates(
    action: &dyn SetupAction,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Option<ActionOutcome> {
    let name = action.name();
    if !is_scoped_to_project(ctx) {
        return Some(ActionOutcome::refused(
            format!("Error: {name} can only run inside the single project this request is authorized for. Answer with the data you already have."),
            format!("Permission denied for tool: {name} (the request is not scoped to this project)"),
            Some(ToolRefusal::NotAllowed),
        ));
    }
    let is_person_context = has_person(ctx)
        && ctx
            .props
            .normalized_tenant_id()
            .is_some_and(|tenant| tenant == ctx.project_id.to_string());
    if !is_person_context {
        return Some(if has_person(ctx) {
            ActionOutcome::refused(
                format!("Error: {name} changes the project, and only runs inside the project the request is for. Answer with the data you already have."),
                format!("Permission denied for tool: {name} (the request is not for this project)"),
                Some(ToolRefusal::NotAllowed),
            )
        } else {
            ActionOutcome::refused(
                format!("Error: {name} changes the project, and only runs for a signed-in person who asked for it. Answer with the data you already have."),
                format!("Permission denied for tool: {name} (no signed-in person to act as)"),
                Some(ToolRefusal::NotAllowed),
            )
        });
    }
    if !(ctx.props.is_root || ctx.props.is_master_admin) {
        let held = RbacEngine::held_permissions_for(&ctx.props, Some(&ctx.project_id.to_string()));
        let groups = action.required_permission_groups(args);
        let permitted = !groups.is_empty() && groups.iter().all(|group| holds_any_of(&held, group));
        if !permitted {
            let (text, refusal) = permission_refusal(name, &held, &groups);
            return Some(ActionOutcome::refused(
                text,
                format!("Permission denied for tool: {name}"),
                Some(refusal),
            ));
        }
    }
    if let Some(products) = &ctx.products {
        if let Some(off) = products.first_off(action.products()).await {
            let message = product_off_message(off);
            return Some(ActionOutcome::refused(
                format!("Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."),
                message,
                Some(ToolRefusal::ProductOff),
            ));
        }
    }
    None
}

/// Why a setup action is not proposed, before a card is shown (`AIToolbox.checkBeforeApproval`):
/// the gates running it asks, then the action's own check.
pub async fn check_before_approval(
    action: &dyn SetupAction,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Option<ActionOutcome> {
    if let Some(refused) = check_gates(action, args, ctx).await {
        return Some(refused);
    }
    let refused = action.check(args, ctx).await?;
    Some(ActionOutcome::refused(
        refused.told_model.clone(),
        refused.told_model,
        refused.refusal,
    ))
}

/// Runs an approved setup action (`AIToolbox.executeTool`): the gates again, then the action,
/// its failure said as Node said it to the model.
pub async fn execute(
    action: &dyn SetupAction,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> ActionOutcome {
    if let Some(refused) = check_gates(action, args, ctx).await {
        return refused;
    }
    let name = action.name();
    let ran = tokio::time::timeout(
        crate::toolbox::TOOL_EXECUTION_TIMEOUT,
        action.execute(args, ctx),
    )
    .await
    .unwrap_or_else(|_| {
        Err(ActionFailure::Failed(
            "Tool execution timed out.".to_string(),
        ))
    });
    match ran {
        Ok(result) => ActionOutcome {
            text_for_llm: result.text_for_llm.clone(),
            result: Some(result),
            error_message: None,
            refusal: None,
        },
        Err(ActionFailure::NotAuthorized(message)) => ActionOutcome::refused(
            format!("Refused: {name} was not allowed for the current user. {message} Do not retry it. Tell the user plainly that it was not done, and why."),
            message,
            Some(ToolRefusal::NotAllowed),
        ),
        Err(ActionFailure::PaymentRequired(message)) => ActionOutcome::refused(
            format!("Refused: {name} was not allowed for the current user. {message} Do not retry it. Tell the user plainly that it was not done, and why."),
            message,
            Some(ToolRefusal::Plan),
        ),
        Err(ActionFailure::Conflict(message)) => {
            ActionOutcome::refused(format!("Not done: {message}"), message, None)
        }
        Err(ActionFailure::BadData(message) | ActionFailure::Failed(message)) => {
            tracing::error!("AI toolbox tool {name} failed: {message}");
            ActionOutcome::refused(
                format!("Error executing {name}: {message}. Adjust the arguments and try again, or answer with the data you already have."),
                message,
                None,
            )
        }
    }
}

/// A string argument, trimmed, when it is one and not empty (`ToolArgs.getString`).
pub(crate) fn arg_string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// A list of string arguments (`ToolArgs.getStringArray`).
pub(crate) fn arg_string_array(args: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let items = args.get(key)?.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    )
}

/// A boolean argument, from `true`/`false` or their text (`ToolArgs.getBoolean`).
pub(crate) fn arg_bool(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(flag)) => Some(*flag),
        Some(Value::String(text)) if text == "true" => Some(true),
        Some(Value::String(text)) if text == "false" => Some(false),
        _ => None,
    }
}

/// A number argument, when the call has one (`ToolArgs.getOptionalNumber`): none for nothing,
/// null or "", the number of a number or of text, and NaN for anything else.
pub(crate) fn arg_optional_number(args: &Map<String, Value>, key: &str) -> Option<f64> {
    match args.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::Number(number)) => Some(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(text)) if !text.trim().is_empty() => Some(js_number_of(text.trim())),
        Some(_) => Some(f64::NAN),
    }
}

/// The number JavaScript reads from trimmed text (`Number(text)`): decimal, with an exponent,
/// `Infinity`, or hexadecimal, octal or binary digits after `0x`, `0o` or `0b`; NaN otherwise.
fn js_number_of(text: &str) -> f64 {
    let radix = |prefix: &str, radix: u32| {
        let digits = text
            .strip_prefix(prefix)
            .or_else(|| text.strip_prefix(&prefix.to_uppercase()))?;
        u64::from_str_radix(digits, radix)
            .ok()
            .map(|value| value as f64)
    };
    if let Some(value) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return value;
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads "inf" and "nan", which JavaScript does not.
    let is_decimal = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !is_decimal {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// A whole number argument, clamped, `default` when there is none (`ToolArgs.getNumber`).
pub(crate) fn arg_number(
    args: &Map<String, Value>,
    key: &str,
    default: i64,
    min: i64,
    max: i64,
) -> i64 {
    let parsed = match args.get(key) {
        Some(Value::Number(number)) => number.as_f64().filter(|value| value.is_finite()),
        Some(Value::String(text)) if !text.trim().is_empty() => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite()),
        _ => None,
    };
    // A cast from a float saturates at i64's ends.
    let value = parsed.map_or(default, |value| value.floor() as i64);
    value.clamp(min, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_plan_runs_who_is_paged_then_what_is_checked_then_where_it_is_shown() {
        let calls = vec![
            "create_incident",
            "add_monitors_to_status_page",
            "publish_status_page",
            "set_up_slo",
            "set_up_service_monitor",
            "set_up_monitor",
            "set_up_website_monitoring",
            "set_how_to_reach_me",
            "apply_setup_health_fix",
            "add_to_on_call_policy",
            "set_up_paging",
            "invite_people",
            "query_monitors",
        ];
        let ordered = order_for_run(calls, |name| name);
        assert_eq!(
            ordered,
            vec![
                "invite_people",
                "set_up_paging",
                "add_to_on_call_policy",
                "apply_setup_health_fix",
                "set_how_to_reach_me",
                "set_up_website_monitoring",
                "set_up_monitor",
                "set_up_service_monitor",
                "set_up_slo",
                "publish_status_page",
                "add_monitors_to_status_page",
                "create_incident",
                "query_monitors"
            ]
        );
    }

    #[test]
    fn an_action_takes_only_what_its_schema_takes() {
        let args =
            object(json!({ "address": "example.com", "monitorId": "smuggled", "isApi": true }));
        let taken = arguments_the_schema_takes(&website::SetUpWebsiteMonitoring, &args);
        assert_eq!(
            Value::Object(taken),
            json!({ "address": "example.com", "isApi": true })
        );
    }

    #[test]
    fn numbers_are_read_as_node_reads_them() {
        let args = object(json!({ "a": 7.9, "b": "12", "c": "x", "d": 99999 }));
        assert_eq!(arg_number(&args, "a", 5, 1, 1440), 7);
        assert_eq!(arg_number(&args, "b", 5, 1, 1440), 12);
        assert_eq!(arg_number(&args, "c", 5, 1, 1440), 5);
        assert_eq!(arg_number(&args, "d", 5, 1, 1440), 1440);
        assert_eq!(arg_number(&args, "missing", 5, 1, 1440), 5);
    }

    #[test]
    fn an_optional_number_is_read_as_node_reads_it() {
        let args = object(json!({
            "a": 5432, "b": " 443 ", "c": "", "d": null, "e": "x", "f": true, "g": "0x10",
            "h": "   ", "i": "1e3", "j": "inf"
        }));
        let read = |key: &str| arg_optional_number(&args, key);
        assert_eq!(read("a"), Some(5432.0));
        assert_eq!(read("b"), Some(443.0));
        assert_eq!(read("c"), None);
        assert_eq!(read("d"), None);
        assert_eq!(read("missing"), None);
        assert!(read("e").is_some_and(f64::is_nan));
        assert!(read("f").is_some_and(f64::is_nan));
        assert_eq!(read("g"), Some(16.0));
        assert!(read("h").is_some_and(f64::is_nan));
        assert_eq!(read("i"), Some(1000.0));
        assert!(read("j").is_some_and(f64::is_nan));
    }

    #[test]
    fn a_team_block_is_named_and_a_missing_permission_listed() {
        let mut held = HeldPermissions::default();
        let groups = vec![vec!["ProjectOwner", "CreateProjectMonitor"]];
        let (text, refusal) = permission_refusal("set_up_website_monitoring", &held, &groups);
        assert_eq!(refusal, ToolRefusal::Permission);
        assert!(
            text.contains("It needs one of these permissions:"),
            "{text}"
        );
        held.allowed.insert("CreateProjectMonitor".to_string());
        held.blocked_for_some_labels
            .insert("CreateProjectMonitor".to_string());
        assert!(!holds_any_of(&held, &groups[0]));
        let (text, refusal) = permission_refusal("set_up_website_monitoring", &held, &groups);
        assert_eq!(refusal, ToolRefusal::TeamBlock);
        assert!(text.contains("on some labels"), "{text}");
        assert!(text.ends_with("refuses it everywhere."), "{text}");
    }

    #[test]
    fn action_failure_from_db_error_preserves_conflict_value_taken_and_forbidden() {
        assert!(matches!(
            ActionFailure::from(DbError::Conflict("already running".into())),
            ActionFailure::Conflict(ref m) if m == "already running"
        ));
        assert!(matches!(
            ActionFailure::from(DbError::ValueTaken {
                message: "already exists".into(),
                key_columns: vec!["slug".into()],
                constraint: None,
                field: Some("slug".into()),
                taken_by: None,
            }),
            ActionFailure::BadData(ref m) if m == "already exists"
        ));
        assert!(matches!(
            ActionFailure::from(DbError::Forbidden("project blocked".into())),
            ActionFailure::NotAuthorized(ref m) if m == "project blocked"
        ));
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;
