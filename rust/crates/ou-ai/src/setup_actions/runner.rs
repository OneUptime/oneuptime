//! Ask AI's setup actions, one call each, outside the chat (Node's `SetupActionRunner`,
//! `SetupActionAPI`, #7241, #10041): what the MCP server's setup tools run, through
//! `POST /api/setup-actions/run`, with the very actions Ask AI runs - nothing of what they read,
//! check or make is written twice:
//!
//! 1. the action's `prepare`, as Ask AI's turn prepares a call before its card: the names it was
//!    handed resolved to the project's records, as the person, and what it will do in the card's
//!    words;
//! 2. [`check_before_approval`], the checks Ask AI makes before a setup action's card is shown:
//!    the request is this project's, a person is signed in, they hold the permissions, the
//!    products are on, and the action's own check of what is missing. A refusal is answered
//!    with what is needed;
//! 3. [`execute`], as an approved card runs it: the same gates again, then the records, written
//!    as the person.
//!
//! There is no approval card: an MCP client asks the person before a tool that changes
//! something, by itself, and the tool's description says what it makes. The result says what was
//! made in the card's words instead.
//!
//! Every write acts for a signed-in person, as Ask AI's do, so a project API key is refused a
//! setup action, in words that say why for that action ([`api_key_refusal`]), and so is a
//! connection authorized as read-only, before anything is read for it. A caller hands an action
//! only what its schema takes ([`arguments_the_schema_takes`]).

use ou_db_pg::server_products::{product_off_message, ProductKey};
use ou_db_pg::RbacEngine;
use serde_json::{json, Map, Value};

use super::words::Sentence;
use super::{
    arg_string, arguments_the_schema_takes, check_before_approval, execute, holds_any_of,
    is_scoped_to_project, permission_refusal, read_permissions, setup_action, ActionOutcome,
    PlannedCall, SetupActionContext, ToolRefusal,
};
use crate::incidents_tool_reads::{read as read_incidents_tool, WHO_IS_TOLD};

/// The route that runs one of them, under the API's base (`SETUP_ACTION_RUN_ROUTE`).
pub const SETUP_ACTION_RUN_ROUTE: &str = "/setup-actions/run";

/// The setup actions run outside Ask AI's chat (`SETUP_ACTIONS_RUN_OUTSIDE_CHAT`), and the read
/// beside them.
pub const SETUP_ACTIONS_RUN_OUTSIDE_CHAT: [&str; 12] = [
    "set_up_website_monitoring",
    "set_up_monitor",
    "set_up_service_monitor",
    "set_up_slo",
    "apply_setup_health_fix",
    "set_up_paging",
    "add_to_on_call_policy",
    "invite_people",
    "set_how_to_reach_me",
    "publish_status_page",
    "add_monitors_to_status_page",
    "who_is_told",
];

/// How a setup action's own check begins, before a card - and here instead.
const NOTHING_PROPOSED: &str = "Nothing proposed:";
const NOTHING_SET_UP: &str = "Nothing was set up:";

/// The connection may read and not write: nothing is set up for it
/// (`READ_ONLY_CONNECTION_REFUSAL`).
pub const READ_ONLY_CONNECTION_REFUSAL: &str = "This connection was authorized as read-only, and setting things up makes changes. Connect again with read and write access to set things up.";

/// What a caller is told to do instead of a project API key.
const SIGN_IN_INSTEAD: &str = "Connect this MCP client by signing in to OneUptime (OAuth)";

/// Whether `action` is one of the setup actions run outside the chat
/// (`isSetupActionRunOutsideChat`).
pub fn is_run_outside_chat(action: &str) -> bool {
    SETUP_ACTIONS_RUN_OUTSIDE_CHAT.contains(&action)
}

/// What a project API key is told when it asks a setup action to make something
/// (`getSetupActionApiKeyRefusal`): each acts as the person signed in, and a key is no person.
pub fn api_key_refusal(action: &str) -> String {
    match action {
        "invite_people" => format!("{action} sends each invitation in the name of the person signed in to OneUptime: the email says who invited them, and a reply reaches that person. A project API key is not a person, so it cannot invite anyone. {SIGN_IN_INSTEAD} to invite people."),
        "set_how_to_reach_me" => format!("{action} sets how pages reach the person signed in to OneUptime: their own How to Reach Me. A project API key is not a person, so there is nobody whose How to Reach Me it could set. {SIGN_IN_INSTEAD} as the person to be reached."),
        _ => format!("{action} acts as the person signed in to OneUptime, as Ask AI's setup actions do: what it makes is theirs, made with their permissions, and a policy it changes can page them. A project API key is not a person, so it cannot set things up. {SIGN_IN_INSTEAD} to use it, or create the records one by one with the create tools."),
    }
}

/// What a run answers with (`SetupActionRunResult`): the action, what it made - as the approval
/// card titles it, and the card's line under that title, in English - and the action's own words
/// for the agent; `record` is the record it made, by the page it opens and that page's ids.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub action: String,
    pub title: Option<String>,
    pub details: Vec<String>,
    pub message: String,
    pub record: Option<Value>,
}

impl RunResult {
    /// As the route answers it.
    pub fn to_json(&self) -> Value {
        let mut answer = Map::new();
        answer.insert("action".to_owned(), json!(self.action));
        if let Some(title) = &self.title {
            answer.insert("title".to_owned(), json!(title));
        }
        answer.insert("details".to_owned(), json!(self.details));
        answer.insert("message".to_owned(), json!(self.message));
        if let Some(record) = &self.record {
            answer.insert("record".to_owned(), record.clone());
        }
        Value::Object(answer)
    }
}

/// Why a run made nothing (`SetupActionRunner.toException`): its kind says the status the route
/// answers with - a permission, a team's block, a switched-off product or a caller who is not
/// this project's person (403); the plan (402); a record that moved on before it ran (409);
/// anything else, what is missing included (400) - and its words what is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRefusal {
    BadData(String),
    Forbidden(String),
    PaymentRequired(String),
    Conflict(String),
}

impl RunRefusal {
    /// The status code the route answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::BadData(_) => 400,
            Self::Forbidden(_) => 403,
            Self::PaymentRequired(_) => 402,
            Self::Conflict(_) => 409,
        }
    }

    /// What the caller reads.
    pub fn message(&self) -> &str {
        match self {
            Self::BadData(message)
            | Self::Forbidden(message)
            | Self::PaymentRequired(message)
            | Self::Conflict(message) => message,
        }
    }
}

/// What the agent reads of a refusal (`describeOutcome`): the words Ask AI's model is told,
/// which say what is needed and who can change it - with nothing "proposed", since outside the
/// chat there is no card to propose.
fn describe_outcome(outcome: &ActionOutcome) -> String {
    let text = [Some(&outcome.text_for_llm), outcome.error_message.as_ref()]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty())
        .map_or("Not done.", String::as_str)
        .trim();
    match text.strip_prefix(NOTHING_PROPOSED) {
        Some(rest) => format!("{NOTHING_SET_UP}{rest}"),
        None => text.to_owned(),
    }
}

/// A refusal or a failure, as the route answers it (`toException`).
fn refusal_of(outcome: &ActionOutcome) -> RunRefusal {
    let message = describe_outcome(outcome);
    match outcome.refusal {
        Some(ToolRefusal::Plan) => RunRefusal::PaymentRequired(message),
        Some(
            ToolRefusal::ProductOff
            | ToolRefusal::Permission
            | ToolRefusal::TeamBlock
            | ToolRefusal::NotAllowed,
        ) => RunRefusal::Forbidden(message),
        // `executeTool`'s words for a ConflictException: the record moved on.
        None => match &outcome.error_message {
            Some(error) if outcome.text_for_llm == format!("Not done: {error}") => {
                RunRefusal::Conflict(message)
            }
            _ => RunRefusal::BadData(message),
        },
    }
}

/// The record a result opens, by the kind of page and its ids (`citationTarget`).
fn record_of(target: &Value) -> Option<Value> {
    let kind = target.get("type").and_then(Value::as_str)?;
    let params = target
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some(json!({ "type": kind, "params": params }))
}

/// Runs read-only `who_is_told` outside Ask AI's chat: checks project scope, Monitor read
/// permissions, and the Monitors product, allowing read-only OAuth credentials and project API
/// keys alike.
async fn run_who_is_told(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<RunResult, RunRefusal> {
    if !is_scoped_to_project(ctx) {
        return Err(RunRefusal::Forbidden(format!(
            "Error: {WHO_IS_TOLD} can only run inside the single project this request is authorized for. Answer with the data you already have."
        )));
    }
    if !(ctx.props.is_root || ctx.props.is_master_admin) {
        let held = RbacEngine::held_permissions_for(&ctx.props, Some(&ctx.project_id.to_string()));
        let groups = vec![read_permissions("Monitor")];
        let permitted = groups.iter().all(|group| holds_any_of(&held, group));
        if !permitted {
            let (text, _refusal) = permission_refusal(WHO_IS_TOLD, &held, &groups);
            return Err(RunRefusal::Forbidden(text));
        }
    }
    if let Some(products) = &ctx.products {
        if let Some(off) = products.first_off(&[ProductKey::Monitors]).await {
            let message = product_off_message(off);
            return Err(RunRefusal::Forbidden(format!(
                "Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."
            )));
        }
    }

    let monitor = arg_string(args, "monitor").unwrap_or_default();
    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());
    let answer = read_incidents_tool(
        None,
        ctx.project_id,
        &props,
        WHO_IS_TOLD,
        &json!({ "monitor": monitor }),
    )
    .await
    .unwrap_or_else(|| Err(crate::incidents_tool_reads::NOT_READ_HERE.to_string()));

    match answer {
        Ok(read) => Ok(RunResult {
            action: WHO_IS_TOLD.to_owned(),
            title: None,
            details: Vec::new(),
            message: read.text,
            record: read.found_monitor.map(|monitor| {
                json!({
                    "type": "MonitorView",
                    "params": { "monitorId": monitor.id.to_string() }
                })
            }),
        }),
        Err(message) => Err(RunRefusal::BadData(message)),
    }
}

/// Runs the setup action `action` with `args`, as the person `ctx` acts for (`run`): its prepare,
/// the checks before a card, then the action. `is_read_only_credential` is a connection
/// authorized to read and not to write.
pub async fn run(
    action: &str,
    args: &Value,
    ctx: &SetupActionContext,
    is_read_only_credential: bool,
) -> Result<RunResult, RunRefusal> {
    if !is_run_outside_chat(action) {
        return Err(RunRefusal::BadData(format!(
            "Unknown setup action \"{action}\". It is one of: {}.",
            SETUP_ACTIONS_RUN_OUTSIDE_CHAT.join(", ")
        )));
    }
    let Some(args) = args.as_object() else {
        return Err(RunRefusal::BadData(format!(
            "The arguments of {action} must be a JSON object."
        )));
    };
    if action == WHO_IS_TOLD {
        return run_who_is_told(args, ctx).await;
    }
    let Some(tool) = setup_action(action) else {
        return Err(RunRefusal::BadData(format!(
            "Unknown setup action \"{action}\". It is one of: {}.",
            SETUP_ACTIONS_RUN_OUTSIDE_CHAT.join(", ")
        )));
    };
    // Every other action makes something (`isMutation`).
    if is_read_only_credential {
        return Err(RunRefusal::Forbidden(
            READ_ONLY_CONNECTION_REFUSAL.to_owned(),
        ));
    }
    if ctx.props.user_id.as_deref().is_none_or(str::is_empty) && !ctx.props.is_root {
        return Err(RunRefusal::Forbidden(api_key_refusal(action)));
    }

    // What runs is what was prepared, as on Ask AI's card.
    let taken = arguments_the_schema_takes(tool, args);
    let planned = SetupActionContext {
        planned: vec![PlannedCall {
            name: action.to_owned(),
            arguments: taken.clone(),
        }],
        ..ctx.clone()
    };
    let prepared = tool.prepare(taken, &planned).await;
    let args = prepared.arguments;
    let title: Sentence = prepared.words.title.unwrap_or_else(|| tool.title(&args));
    let details: Vec<String> = prepared
        .words
        .description
        .iter()
        .map(Sentence::english)
        .collect();
    let planned = SetupActionContext {
        planned: vec![PlannedCall {
            name: action.to_owned(),
            arguments: args.clone(),
        }],
        ..ctx.clone()
    };

    // Nothing is made that would be refused, or that is missing something.
    if let Some(refused) = check_before_approval(tool, &args, &planned).await {
        return Err(refusal_of(&refused));
    }
    let outcome = execute(tool, &args, ctx).await;
    let Some(result) = outcome.result.as_ref() else {
        return Err(refusal_of(&outcome));
    };
    Ok(RunResult {
        action: action.to_owned(),
        title: Some(title.english()),
        details,
        message: result.text_for_llm.clone(),
        record: result.citation_target.as_ref().and_then(record_of),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(text: &str, error: Option<&str>, refusal: Option<ToolRefusal>) -> ActionOutcome {
        ActionOutcome {
            text_for_llm: text.to_owned(),
            result: None,
            error_message: error.map(ToOwned::to_owned),
            refusal,
        }
    }

    #[test]
    fn a_refusal_is_answered_with_its_status_and_what_is_needed() {
        let cases = [
            (
                outcome(
                    "Not allowed: you need Create Monitor.",
                    None,
                    Some(ToolRefusal::Permission),
                ),
                RunRefusal::Forbidden("Not allowed: you need Create Monitor.".to_owned()),
            ),
            (
                outcome("Not allowed.", None, Some(ToolRefusal::TeamBlock)),
                RunRefusal::Forbidden("Not allowed.".to_owned()),
            ),
            (
                outcome(
                    "Not done: Monitors is switched off.",
                    None,
                    Some(ToolRefusal::ProductOff),
                ),
                RunRefusal::Forbidden("Not done: Monitors is switched off.".to_owned()),
            ),
            (
                outcome("Upgrade the plan.", None, Some(ToolRefusal::Plan)),
                RunRefusal::PaymentRequired("Upgrade the plan.".to_owned()),
            ),
            (
                outcome("Not done: it moved on.", Some("it moved on."), None),
                RunRefusal::Conflict("Not done: it moved on.".to_owned()),
            ),
            (
                outcome("Nothing proposed: example is not an address.", None, None),
                RunRefusal::BadData("Nothing was set up: example is not an address.".to_owned()),
            ),
            (
                outcome("", None, None),
                RunRefusal::BadData("Not done.".to_owned()),
            ),
            (
                outcome("", Some("It failed."), None),
                RunRefusal::BadData("It failed.".to_owned()),
            ),
        ];
        for (outcome, refusal) in cases {
            assert_eq!(refusal_of(&outcome), refusal, "{outcome:?}");
        }
        assert_eq!(RunRefusal::PaymentRequired(String::new()).status(), 402);
        assert_eq!(RunRefusal::Conflict(String::new()).status(), 409);
    }

    #[test]
    fn a_project_api_key_is_told_why_in_each_actions_own_words() {
        assert!(api_key_refusal("invite_people").starts_with(
            "invite_people sends each invitation in the name of the person signed in to OneUptime"
        ));
        assert!(api_key_refusal("set_how_to_reach_me")
            .contains("there is nobody whose How to Reach Me it could set"));
        assert_eq!(
            api_key_refusal("set_up_slo"),
            "set_up_slo acts as the person signed in to OneUptime, as Ask AI's setup actions do: what it makes is theirs, made with their permissions, and a policy it changes can page them. A project API key is not a person, so it cannot set things up. Connect this MCP client by signing in to OneUptime (OAuth) to use it, or create the records one by one with the create tools."
        );
    }

    #[test]
    fn a_result_is_answered_as_node_answers_it() {
        let result = RunResult {
            action: "set_up_website_monitoring".to_owned(),
            title: Some("Set up monitoring for example.com".to_owned()),
            details: vec!["A website monitor checks https://example.com every minute.".to_owned()],
            message: "Created the Website monitor \"example.com\".".to_owned(),
            record: record_of(&json!({ "type": "MonitorView", "params": { "monitorId": "m1" } })),
        };
        assert_eq!(
            result.to_json(),
            json!({
                "action": "set_up_website_monitoring",
                "title": "Set up monitoring for example.com",
                "details": ["A website monitor checks https://example.com every minute."],
                "message": "Created the Website monitor \"example.com\".",
                "record": { "type": "MonitorView", "params": { "monitorId": "m1" } },
            })
        );
        assert_eq!(
            record_of(&json!({ "type": "StatusPages" })),
            Some(json!({ "type": "StatusPages", "params": {} }))
        );
        assert_eq!(record_of(&json!({ "params": {} })), None);
    }
}
