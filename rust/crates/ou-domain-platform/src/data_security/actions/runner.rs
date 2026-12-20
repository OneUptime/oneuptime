//! Runs one of Ask AI's Data Security actions outside the chat
//! (Node's `DataSecurityActionRunner.ts` at `9d77202ce4e`).
//!
//! Each call passes through the exact pipeline Ask AI uses:
//! 1. Request validation, read-only connection check, API-key refusal on mutations
//!    ([`super::read_run_request`]);
//! 2. Schema filtering ([`filter_schema_arguments`]) so caller-forged prepared fields are
//!    dropped before anything is read;
//! 3. `prepareMutation` (for mutations) — resolves records as the caller and prepares the
//!    approval card's title, details, effects and button page;
//! 4. Toolbox gates (`refuse_by_gates`: single-project scope, signed-in person for mutations,
//!    required permissions with `labelledBlocksRefuse: true`, server product switches) and
//!    the action's own `checkBeforeApproval`;
//! 5. `asksInEveryMode` — actions Ask AI asks about in every mode are refused here (403) with
//!    the card's reason and the Dashboard page URL;
//! 6. Execution — runs the tool's server code as the caller and returns [`RunResult`].

use super::findings::{
    build_judge_title, build_scrub_title, check_judge_finding, check_scrub_finding,
    execute_judge_finding, execute_scrub_finding, judge_finding_always_asks, prepare_judge_finding,
    prepare_scrub_finding, FindingDecision, JUDGE_FINDING_SCHEMA_KEYS, SCRUB_FINDING_SCHEMA_KEYS,
};
use super::gates::{
    arg_string, asks_when_its_card_says_so, filter_schema_arguments, refuse_by_gates,
    ActionContext, ActionExecutionResult, ActionRefusal, PreparedAction,
    DATA_SECURITY_AI_PROPOSAL_PERMISSIONS, DATA_SECURITY_FINDING_UPDATE_PERMISSIONS,
    DATA_SECURITY_ISSUE_PERMISSIONS, DATA_SECURITY_OPERATE_PERMISSIONS,
    DATA_SECURITY_READ_PERMISSIONS, DATA_SECURITY_SAVE_RULE_PERMISSIONS,
    DATA_SECURITY_SCRUB_PERMISSIONS, DATA_SECURITY_SET_OWNERS_PERMISSIONS,
};
use super::issues::{
    build_change_issue_title, build_fix_title, change_issue_always_asks, check_change_issue,
    check_fix_with_ai, execute_change_issue, execute_fix_with_ai, prepare_change_issue,
    prepare_fix_with_ai, IssueChange, CHANGE_ISSUE_SCHEMA_KEYS, FIX_ISSUE_WITH_AI_SCHEMA_KEYS,
};
use super::proposals::{
    build_decide_title, check_decide_proposal, execute_query_proposals, prepare_decide_proposal,
    DECIDE_PROPOSAL_SCHEMA_KEYS, QUERY_PROPOSALS_SCHEMA_KEYS,
};
use super::rules::{
    build_save_title, check_save_rule, execute_draft_rule, parse_rule_draft, prepare_save_rule,
    DRAFT_RULE_SCHEMA_KEYS, SAVE_RULE_SCHEMA_KEYS,
};
use super::stores::{
    build_owners_title, build_respond_title, check_respond_on_store, check_set_owners,
    prepare_respond_on_store, prepare_set_owners, RESPOND_ON_STORE_SCHEMA_KEYS,
    SET_OWNERS_SCHEMA_KEYS,
};
use super::words::{asks_in_every_mode_refusal, data_security_page_url};
use super::{
    read_run_request, RunResult, CHANGE_DATA_SECURITY_ISSUE, DECIDE_DATA_SECURITY_PROPOSAL,
    DRAFT_DATA_SECURITY_RULE, FIX_DATA_SECURITY_ISSUE_WITH_AI, JUDGE_DATA_SECURITY_FINDING,
    QUERY_DATA_SECURITY_PROPOSALS, RESPOND_ON_DATA_STORE, SAVE_DATA_SECURITY_RULE,
    SCRUB_DATA_SECURITY_FINDING, SET_DATA_STORE_OWNERS,
};
use ou_ai::setup_actions::words::Sentence;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use serde_json::{Map, Value};

const DATA_SECURITY_ONLY: &[ProductKey] = &[ProductKey::DataSecurity];
const DATA_SECURITY_AND_CODE: &[ProductKey] = &[ProductKey::DataSecurity, ProductKey::Code];

struct ActionSpec {
    is_mutation: bool,
    schema_keys: &'static [&'static str],
    required_permissions: &'static [&'static str],
    products: &'static [ProductKey],
}

fn action_spec(action: &str) -> Option<ActionSpec> {
    match action {
        DRAFT_DATA_SECURITY_RULE => Some(ActionSpec {
            is_mutation: false,
            schema_keys: DRAFT_RULE_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_READ_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        QUERY_DATA_SECURITY_PROPOSALS => Some(ActionSpec {
            is_mutation: false,
            schema_keys: QUERY_PROPOSALS_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_AI_PROPOSAL_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        SCRUB_DATA_SECURITY_FINDING => Some(ActionSpec {
            is_mutation: true,
            schema_keys: SCRUB_FINDING_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_SCRUB_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        JUDGE_DATA_SECURITY_FINDING => Some(ActionSpec {
            is_mutation: true,
            schema_keys: JUDGE_FINDING_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_FINDING_UPDATE_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        CHANGE_DATA_SECURITY_ISSUE => Some(ActionSpec {
            is_mutation: true,
            schema_keys: CHANGE_ISSUE_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_ISSUE_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        SET_DATA_STORE_OWNERS => Some(ActionSpec {
            is_mutation: true,
            schema_keys: SET_OWNERS_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_SET_OWNERS_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        SAVE_DATA_SECURITY_RULE => Some(ActionSpec {
            is_mutation: true,
            schema_keys: SAVE_RULE_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_SAVE_RULE_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        RESPOND_ON_DATA_STORE => Some(ActionSpec {
            is_mutation: true,
            schema_keys: RESPOND_ON_STORE_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_OPERATE_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        FIX_DATA_SECURITY_ISSUE_WITH_AI => Some(ActionSpec {
            is_mutation: true,
            schema_keys: FIX_ISSUE_WITH_AI_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_ISSUE_PERMISSIONS,
            products: DATA_SECURITY_AND_CODE,
        }),
        DECIDE_DATA_SECURITY_PROPOSAL => Some(ActionSpec {
            is_mutation: true,
            schema_keys: DECIDE_PROPOSAL_SCHEMA_KEYS,
            required_permissions: DATA_SECURITY_AI_PROPOSAL_PERMISSIONS,
            products: DATA_SECURITY_ONLY,
        }),
        _ => None,
    }
}

async fn prepare_action(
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

fn fallback_title(action: &str, args: &Map<String, Value>) -> Sentence {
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
        RESPOND_ON_DATA_STORE => build_respond_title(arg_string(args, "action").as_deref(), None),
        FIX_DATA_SECURITY_ISSUE_WITH_AI => build_fix_title(None),
        DECIDE_DATA_SECURITY_PROPOSAL => {
            build_decide_title(arg_string(args, "decision").as_deref(), None)
        }
        _ => Sentence::plain("Run Data Security action"),
    }
}

async fn check_action(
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

fn asks_in_every_mode(
    action: &str,
    args: &Map<String, Value>,
    prepared: Option<&PreparedAction>,
) -> bool {
    match action {
        SET_DATA_STORE_OWNERS
        | SAVE_DATA_SECURITY_RULE
        | RESPOND_ON_DATA_STORE
        | DECIDE_DATA_SECURITY_PROPOSAL => true,
        CHANGE_DATA_SECURITY_ISSUE => {
            asks_when_its_card_says_so(change_issue_always_asks(args), prepared)
        }
        JUDGE_DATA_SECURITY_FINDING => {
            asks_when_its_card_says_so(judge_finding_always_asks(args), prepared)
        }
        SCRUB_DATA_SECURITY_FINDING | FIX_DATA_SECURITY_ISSUE_WITH_AI => {
            asks_when_its_card_says_so(false, prepared)
        }
        _ => false,
    }
}

async fn execute_action(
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
        FIX_DATA_SECURITY_ISSUE_WITH_AI => execute_fix_with_ai(args, ctx).await,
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
    let spec = action_spec(&req.action).ok_or_else(|| {
        DbError::BadData(format!("Unknown Data Security action \"{}\".", req.action))
    })?;

    let mut args = filter_schema_arguments(&req.arguments, spec.schema_keys);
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
        spec.required_permissions,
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
    if spec.is_mutation && asks_in_every_mode(&req.action, &args, prepared.as_ref()) {
        let reason = prepared
            .as_ref()
            .and_then(|p| p.effects.as_ref())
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

    let effects = prepared.as_ref().and_then(|p| p.effects.as_ref());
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
