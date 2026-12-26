//! Runs one of Ask AI's Data Security actions outside the chat
//! (Node's `DataSecurityActionRunner.ts` at `9d77202ce4e`).
//!
//! Each call passes through the exact pipeline Ask AI uses in the chat, where
//! [`super::ask_ai`] hands it the same actions:
//! 1. Request validation, read-only connection check, API-key refusal on mutations
//!    ([`super::read_run_request`]);
//! 2. Schema filtering ([`filter_schema_arguments`]) so caller-forged prepared fields are
//!    dropped before anything is read;
//! 3. `prepareMutation` (for mutations): resolves records as the caller and prepares the
//!    approval card's title, details, effects and button page;
//! 4. Toolbox gates (`refuse_by_gates`: single-project scope, signed-in person for mutations,
//!    required permissions with `labelledBlocksRefuse: true`, server product switches) and
//!    the action's own `checkBeforeApproval`;
//! 5. `asksInEveryMode`: actions Ask AI asks about in every mode are refused here (403) with
//!    the card's reason and the Dashboard page URL;
//! 6. Execution: runs the tool's server code as the caller and returns [`RunResult`].

use super::findings::{
    build_judge_title, build_scrub_title, check_judge_finding, check_scrub_finding,
    execute_judge_finding, execute_scrub_finding, judge_finding_always_asks, prepare_judge_finding,
    prepare_scrub_finding, FindingDecision,
};
use super::gates::{
    arg_string, asks_when_its_card_says_so, filter_schema_arguments, refuse_by_gates,
    ActionContext, ActionEffects, ActionExecutionResult, ActionRefusal, PreparedAction,
    DATA_SECURITY_AI_PROPOSAL_PERMISSIONS, DATA_SECURITY_READ_PERMISSIONS,
};
use super::issues::{
    build_change_issue_title, build_fix_title, change_issue_always_asks, check_change_issue,
    check_fix_with_ai, execute_change_issue, execute_fix_with_ai, prepare_change_issue,
    prepare_fix_with_ai, IssueChange,
};
use super::proposals::{
    build_decide_title, check_decide_proposal, execute_decide_proposal, execute_query_proposals,
    prepare_decide_proposal, QUERY_PROPOSALS_SCHEMA_KEYS,
};
use super::rules::{
    build_save_title, check_save_rule, execute_draft_rule, execute_save_rule, parse_rule_draft,
    prepare_save_rule, DRAFT_RULE_SCHEMA_KEYS,
};
use super::stores::{
    build_owners_title, build_respond_title, check_respond_on_store, check_set_owners,
    execute_respond_on_store, execute_set_owners, prepare_respond_on_store, prepare_set_owners,
};
use super::words::{asks_in_every_mode_refusal, data_security_page_url};
use super::{
    read_run_request, RunResult, CHANGE_DATA_SECURITY_ISSUE, DECIDE_DATA_SECURITY_PROPOSAL,
    DRAFT_DATA_SECURITY_RULE, FIX_DATA_SECURITY_ISSUE_WITH_AI, JUDGE_DATA_SECURITY_FINDING,
    QUERY_DATA_SECURITY_PROPOSALS, RESPOND_ON_DATA_STORE, SAVE_DATA_SECURITY_RULE,
    SCRUB_DATA_SECURITY_FINDING, SET_DATA_STORE_OWNERS,
};
use crate::data_security::response::actions::ResponseAction;
use ou_ai::data_security_actions::data_security_action;
use ou_ai::setup_actions::arguments_the_schema_takes;
use ou_ai::setup_actions::words::Sentence;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use serde_json::{Map, Value};

const DATA_SECURITY_ONLY: &[ProductKey] = &[ProductKey::DataSecurity];

/// What an action takes of what it was given, and what it needs.
struct ActionSpec {
    is_mutation: bool,
    arguments: Map<String, Value>,
    /// Any one permission of each group.
    required_permissions: Vec<Vec<&'static str>>,
    products: &'static [ProductKey],
}

/// An action that changes something takes and needs outside the chat what it does in the chat,
/// where Ask AI is offered it; the two reads are written here.
fn action_spec(action: &str, given: &Map<String, Value>) -> Option<ActionSpec> {
    if let Some(button) = data_security_action(action) {
        let arguments = arguments_the_schema_takes(button, given);
        return Some(ActionSpec {
            is_mutation: true,
            required_permissions: button.required_permission_groups(&arguments),
            products: button.products(),
            arguments,
        });
    }
    let (schema_keys, permissions) = match action {
        DRAFT_DATA_SECURITY_RULE => (DRAFT_RULE_SCHEMA_KEYS, DATA_SECURITY_READ_PERMISSIONS),
        QUERY_DATA_SECURITY_PROPOSALS => (
            QUERY_PROPOSALS_SCHEMA_KEYS,
            DATA_SECURITY_AI_PROPOSAL_PERMISSIONS,
        ),
        _ => return None,
    };
    Some(ActionSpec {
        is_mutation: false,
        arguments: filter_schema_arguments(given, schema_keys),
        required_permissions: vec![permissions.to_vec()],
        products: DATA_SECURITY_ONLY,
    })
}

/// Finds, as the person, what an action is about, and says on its card what it does.
pub(super) async fn prepare_action(
    action: &str,
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    match action {
        SCRUB_DATA_SECURITY_FINDING => prepare_scrub_finding(args, ctx).await,
        JUDGE_DATA_SECURITY_FINDING => prepare_judge_finding(args, ctx).await,
        CHANGE_DATA_SECURITY_ISSUE => prepare_change_issue(args, ctx).await,
        SET_DATA_STORE_OWNERS => prepare_set_owners(args, ctx).await,
        SAVE_DATA_SECURITY_RULE => prepare_save_rule(args, ctx).await,
        RESPOND_ON_DATA_STORE => prepare_respond_on_store(args, ctx).await,
        FIX_DATA_SECURITY_ISSUE_WITH_AI => prepare_fix_with_ai(args, ctx).await,
        DECIDE_DATA_SECURITY_PROPOSAL => prepare_decide_proposal(args, ctx).await,
        _ => Ok(PreparedAction::unchanged(args.clone())),
    }
}

/// The title of an action's card where nothing could be read for it.
pub(super) fn fallback_title(action: &str, args: &Map<String, Value>) -> Sentence {
    match action {
        SCRUB_DATA_SECURITY_FINDING => build_scrub_title(None),
        JUDGE_DATA_SECURITY_FINDING => build_judge_title(FindingDecision::parse(args), None),
        CHANGE_DATA_SECURITY_ISSUE => {
            build_change_issue_title(IssueChange::parse(args), None, None, None)
        }
        SET_DATA_STORE_OWNERS => build_owners_title(None),
        SAVE_DATA_SECURITY_RULE => {
            let draft = parse_rule_draft(&Value::Object(args.clone()));
            build_save_title(draft.as_ref())
        }
        RESPOND_ON_DATA_STORE => {
            let change = arg_string(args, "action")
                .as_deref()
                .and_then(ResponseAction::parse);
            build_respond_title(change, None)
        }
        FIX_DATA_SECURITY_ISSUE_WITH_AI => build_fix_title(None),
        DECIDE_DATA_SECURITY_PROPOSAL => {
            build_decide_title(arg_string(args, "decision").as_deref(), None)
        }
        _ => Sentence::plain("Run Data Security action"),
    }
}

/// Why an action cannot be done now; nobody is then asked for it.
pub(super) async fn check_action(
    action: &str,
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    match action {
        SCRUB_DATA_SECURITY_FINDING => check_scrub_finding(args, ctx).await,
        JUDGE_DATA_SECURITY_FINDING => check_judge_finding(args, ctx).await,
        CHANGE_DATA_SECURITY_ISSUE => check_change_issue(args, ctx).await,
        SET_DATA_STORE_OWNERS => check_set_owners(args, ctx).await,
        SAVE_DATA_SECURITY_RULE => check_save_rule(args, ctx).await,
        RESPOND_ON_DATA_STORE => check_respond_on_store(args, ctx).await,
        FIX_DATA_SECURITY_ISSUE_WITH_AI => check_fix_with_ai(args, ctx).await,
        DECIDE_DATA_SECURITY_PROPOSAL => check_decide_proposal(args, ctx).await,
        _ => Ok(None),
    }
}

/// Whether an action asks a person first in every permission mode: by what it is, by its
/// arguments, or by what its card says (none: it could not be worked out).
pub(super) fn asks_in_every_mode(
    action: &str,
    args: &Map<String, Value>,
    card: Option<&ActionEffects>,
) -> bool {
    match action {
        SET_DATA_STORE_OWNERS
        | SAVE_DATA_SECURITY_RULE
        | RESPOND_ON_DATA_STORE
        | DECIDE_DATA_SECURITY_PROPOSAL => true,
        CHANGE_DATA_SECURITY_ISSUE => {
            asks_when_its_card_says_so(change_issue_always_asks(args), card)
        }
        JUDGE_DATA_SECURITY_FINDING => {
            asks_when_its_card_says_so(judge_finding_always_asks(args), card)
        }
        SCRUB_DATA_SECURITY_FINDING | FIX_DATA_SECURITY_ISSUE_WITH_AI => {
            asks_when_its_card_says_so(false, card)
        }
        _ => false,
    }
}

/// Does an action with the code behind its button, or answers one of the two reads, as the person.
pub(super) async fn execute_action(
    action: &str,
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    match action {
        DRAFT_DATA_SECURITY_RULE => execute_draft_rule(args, ctx).await,
        QUERY_DATA_SECURITY_PROPOSALS => execute_query_proposals(args, ctx).await,
        SCRUB_DATA_SECURITY_FINDING => execute_scrub_finding(args, ctx).await,
        JUDGE_DATA_SECURITY_FINDING => execute_judge_finding(args, ctx).await,
        CHANGE_DATA_SECURITY_ISSUE => execute_change_issue(args, ctx).await,
        SET_DATA_STORE_OWNERS => execute_set_owners(args, ctx).await,
        SAVE_DATA_SECURITY_RULE => execute_save_rule(args, ctx).await,
        RESPOND_ON_DATA_STORE => execute_respond_on_store(args, ctx).await,
        FIX_DATA_SECURITY_ISSUE_WITH_AI => execute_fix_with_ai(args, ctx).await,
        DECIDE_DATA_SECURITY_PROPOSAL => execute_decide_proposal(args, ctx).await,
        _ => Err(DbError::BadData(format!(
            "Unknown Data Security action \"{action}\"."
        ))),
    }
}

fn map_execution_error(action: &str, err: DbError) -> DbError {
    match err {
        DbError::PaymentRequired(msg) => {
            tracing::debug!(action, message = %msg, "AI toolbox tool refused (plan)");
            DbError::PaymentRequired(format!(
                "Refused: {action} was not allowed for the current user. {msg} Do not retry it. Tell the user plainly that it was not done, and why."
            ))
        }
        DbError::NotAuthorized(msg) | DbError::Forbidden(msg) => {
            tracing::debug!(action, message = %msg, "AI toolbox tool refused");
            DbError::Forbidden(format!(
                "Refused: {action} was not allowed for the current user. {msg} Do not retry it. Tell the user plainly that it was not done, and why."
            ))
        }
        DbError::Conflict(msg) => {
            tracing::debug!(action, message = %msg, "AI toolbox tool conflict");
            DbError::Conflict(format!("Not done: {msg}"))
        }
        other => {
            let msg = other.to_string();
            tracing::error!(action, error = %msg, "AI toolbox tool failed");
            DbError::BadData(format!(
                "Error executing {action}: {msg}. Adjust the arguments and try again, or answer with the data you already have."
            ))
        }
    }
}

fn in_english(sentences: Option<&[Sentence]>) -> Vec<String> {
    sentences
        .map(|list| list.iter().map(Sentence::english).collect())
        .unwrap_or_default()
}

/// Runs one of Ask AI's Data Security actions (`DataSecurityActionRunner.run`).
pub async fn run_data_security_action(
    ctx: &ActionContext<'_>,
    body: &Value,
) -> Result<RunResult, DbError> {
    let req = read_run_request(body, ctx.props)?;
    let spec = action_spec(&req.action, &req.arguments).ok_or_else(|| {
        DbError::BadData(format!("Unknown Data Security action \"{}\".", req.action))
    })?;

    let mut args = spec.arguments;
    let mut prepared: Option<PreparedAction> = None;

    if spec.is_mutation {
        match prepare_action(&req.action, &args, ctx).await {
            Ok(p) => {
                args = p.arguments.clone();
                prepared = Some(p);
            }
            Err(err) => {
                tracing::error!(
                    action = %req.action,
                    %err,
                    "Data Security action could not be prepared"
                );
            }
        }
    }

    let title = if spec.is_mutation {
        prepared
            .as_ref()
            .and_then(|p| p.title.clone())
            .or_else(|| Some(fallback_title(&req.action, &args)))
    } else {
        None
    };

    // Toolbox gates: single-project scope, signed-in person on mutations, required permissions
    // (with team blocks refusing everywhere), and server product switches.
    if let Some(refusal) = refuse_by_gates(
        ctx,
        &req.action,
        spec.is_mutation,
        &spec.required_permissions,
        spec.products,
    )
    .await
    {
        return Err(refusal.to_db_error());
    }

    // Action's own pre-approval check (missing arguments, record not found, unchanged state, etc.).
    if spec.is_mutation {
        match check_action(&req.action, &args, ctx).await {
            Ok(Some(refusal)) => return Err(refusal.to_db_error()),
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(
                    action = %req.action,
                    %err,
                    "AI toolbox could not check Data Security action before its approval"
                );
            }
        }
    }

    // Actions Ask AI asks about in every mode are refused outside the chat, with why and where.
    let effects = prepared.as_ref().and_then(|p| p.effects.as_ref());
    if spec.is_mutation && asks_in_every_mode(&req.action, &args, effects) {
        let reason = effects
            .and_then(|e| e.asks_because.as_ref())
            .map(Sentence::english);
        let dashboard_url = ctx.dashboard_url();
        let page_url = data_security_page_url(
            &dashboard_url,
            ctx.project_id,
            prepared.as_ref().and_then(|p| p.button_page.as_ref()),
        );
        return Err(DbError::Forbidden(asks_in_every_mode_refusal(
            &req.action,
            reason.as_deref(),
            page_url.as_deref(),
        )));
    }

    let outcome = execute_action(&req.action, &args, ctx)
        .await
        .map_err(|err| map_execution_error(&req.action, err))?;

    Ok(RunResult {
        action: req.action,
        title: if spec.is_mutation {
            title.as_ref().map(Sentence::english)
        } else {
            None
        },
        details: in_english(prepared.as_ref().map(|p| p.description.as_slice())),
        changes: in_english(effects.map(|e| e.changes.as_slice())),
        stops_working: in_english(effects.map(|e| e.stops_working.as_slice())),
        costs: in_english(effects.map(|e| e.costs.as_slice())),
        message: outcome.data_for_llm,
        record: outcome.citation_target.as_ref().map(|t| t.to_json()),
    })
}
