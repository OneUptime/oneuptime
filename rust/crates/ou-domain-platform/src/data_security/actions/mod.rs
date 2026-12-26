//! Ask AI's Data Security actions, run one call at a time outside the chat (Node's
//! `Types/AI/AIDataSecurityActions.ts`, `DataSecurityActionAPI` and `DataSecurityActionRunner`,
//! #10378, #10889, at `9d77202ce4e`): the buttons of Data Security as actions - each calls the
//! server code its button calls, as the person who asked, with their permissions - which the MCP
//! server's Data Security tools post to `POST /api/data-security-actions/run`.
//!
//! What a request asks is read first, before anything is read for it: an action this server
//! knows, its arguments as one JSON object, and - for one that changes something - a person
//! signed in on a connection that may write. A project API key is not a person, so it may run
//! the two reads and nothing else.
//!
//! In the chat Ask AI presses the same buttons through [`ask_ai`], where each change is shown on a
//! card first.

pub mod ask_ai;
pub mod findings;
pub mod gates;
pub mod issues;
pub mod people;
pub mod proposals;
pub mod route;
pub mod rows;
pub mod rules;
pub mod runner;
pub mod stores;
pub mod words;

use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};

/// `SCRUB_DATA_SECURITY_FINDING_TOOL_NAME`: Scrub It, with its proven rule.
pub const SCRUB_DATA_SECURITY_FINDING: &str = "scrub_data_security_finding";
/// `JUDGE_DATA_SECURITY_FINDING_TOOL_NAME`: Confirm, or Not Sensitive with a reason.
pub const JUDGE_DATA_SECURITY_FINDING: &str = "judge_data_security_finding";
/// `CHANGE_DATA_SECURITY_ISSUE_TOOL_NAME`: Accept Risk, Not an Issue, Reopen, Assign.
pub const CHANGE_DATA_SECURITY_ISSUE: &str = "change_data_security_issue";
/// `SET_DATA_STORE_OWNERS_TOOL_NAME`: a store's owners, added or removed.
pub const SET_DATA_STORE_OWNERS: &str = "set_data_store_owners";
/// `DRAFT_DATA_SECURITY_RULE_TOOL_NAME`: a rule drafted from a sentence (a read).
pub const DRAFT_DATA_SECURITY_RULE: &str = "draft_data_security_rule";
/// `SAVE_DATA_SECURITY_RULE_TOOL_NAME`: that rule, saved.
pub const SAVE_DATA_SECURITY_RULE: &str = "save_data_security_rule";
/// `RESPOND_ON_DATA_STORE_TOOL_NAME`: a response action through the store's cloud connection.
pub const RESPOND_ON_DATA_STORE: &str = "respond_on_data_store";
/// `FIX_DATA_SECURITY_ISSUE_WITH_AI_TOOL_NAME`: Fix with AI, a pull request.
pub const FIX_DATA_SECURITY_ISSUE_WITH_AI: &str = "fix_data_security_issue_with_ai";
/// `QUERY_DATA_SECURITY_PROPOSALS_TOOL_NAME`: what OneUptime AI proposes (a read).
pub const QUERY_DATA_SECURITY_PROPOSALS: &str = "query_data_security_proposals";
/// `DECIDE_DATA_SECURITY_PROPOSAL_TOOL_NAME`: Approve or Dismiss one of them.
pub const DECIDE_DATA_SECURITY_PROPOSAL: &str = "decide_data_security_proposal";

/// `DATA_SECURITY_ACTION_TOOL_NAMES`: the actions that change something.
pub const DATA_SECURITY_ACTION_TOOL_NAMES: [&str; 8] = [
    SCRUB_DATA_SECURITY_FINDING,
    JUDGE_DATA_SECURITY_FINDING,
    CHANGE_DATA_SECURITY_ISSUE,
    SET_DATA_STORE_OWNERS,
    SAVE_DATA_SECURITY_RULE,
    RESPOND_ON_DATA_STORE,
    FIX_DATA_SECURITY_ISSUE_WITH_AI,
    DECIDE_DATA_SECURITY_PROPOSAL,
];

/// `DATA_SECURITY_ACTION_READ_TOOL_NAMES`: the reads beside them.
pub const DATA_SECURITY_ACTION_READ_TOOL_NAMES: [&str; 2] =
    [DRAFT_DATA_SECURITY_RULE, QUERY_DATA_SECURITY_PROPOSALS];

/// `DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT`: the reads, then the actions.
pub const DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT: [&str; 10] = [
    DRAFT_DATA_SECURITY_RULE,
    QUERY_DATA_SECURITY_PROPOSALS,
    SCRUB_DATA_SECURITY_FINDING,
    JUDGE_DATA_SECURITY_FINDING,
    CHANGE_DATA_SECURITY_ISSUE,
    SET_DATA_STORE_OWNERS,
    SAVE_DATA_SECURITY_RULE,
    RESPOND_ON_DATA_STORE,
    FIX_DATA_SECURITY_ISSUE_WITH_AI,
    DECIDE_DATA_SECURITY_PROPOSAL,
];

/// `DATA_SECURITY_ACTION_RUN_ROUTE`: under the API's base.
pub const DATA_SECURITY_ACTION_RUN_ROUTE: &str = "/data-security-actions/run";

/// `READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL`.
pub const READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL: &str = "This connection was authorized as read-only, and this changes Data Security. Connect again with read and write access to change it.";

/// What a request that names no action is refused with (`DataSecurityActionAPI`).
pub const NO_ACTION_NAMED: &str =
    "Name the Data Security action to run in action, such as scrub_data_security_finding.";

/// `isDataSecurityActionRunOutsideChat`.
pub fn is_run_outside_chat(action: &str) -> bool {
    DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT.contains(&action)
}

/// `isDataSecurityAction`: one that changes something.
pub fn is_action(action: &str) -> bool {
    DATA_SECURITY_ACTION_TOOL_NAMES.contains(&action)
}

/// `getDataSecurityActionApiKeyRefusal`: each acts as the person signed in, with their
/// permissions, and a key is no person.
pub fn api_key_refusal(action: &str) -> String {
    format!("{action} acts as the person signed in to OneUptime, as Data Security's buttons do: what it changes is changed with their permissions, and its record says they did it. A project API key is not a person, so it cannot change Data Security. Connect this MCP client by signing in to OneUptime (OAuth) to use it.")
}

/// A run's request, read as the route and the runner read it before anything else: the action,
/// and its arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    /// The action, trimmed.
    pub action: String,
    /// Its arguments.
    pub arguments: Map<String, Value>,
}

/// What the route and the runner refuse a request with before anything is read for it: no
/// action named (`DataSecurityActionAPI`), an action this server does not know, arguments that
/// are not one JSON object, and - for an action that changes something - a connection that may
/// only read, or a project API key (`DataSecurityActionRunner.run`).
pub fn read_run_request(body: &Value, props: &InteractionProps) -> Result<RunRequest, DbError> {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .map(ou_database_agent::js::js_trim)
        .filter(|action| !action.is_empty())
        .ok_or_else(|| DbError::BadData(NO_ACTION_NAMED.to_string()))?;
    if !is_run_outside_chat(action) {
        return Err(DbError::BadData(format!(
            "Unknown Data Security action \"{action}\". It is one of: {}.",
            DATA_SECURITY_ACTIONS_RUN_OUTSIDE_CHAT.join(", ")
        )));
    }
    let arguments = match body.get("arguments") {
        None => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => {
            return Err(DbError::BadData(format!(
                "The arguments of {action} must be a JSON object."
            )))
        }
    };
    if is_action(action) {
        if props.is_read_only_credential {
            return Err(DbError::Forbidden(
                READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL.to_string(),
            ));
        }
        if props.user_id.is_none() && !props.is_root {
            return Err(DbError::Forbidden(api_key_refusal(action)));
        }
    }
    Ok(RunRequest {
        action: action.to_string(),
        arguments,
    })
}

/// What a run answers with (`DataSecurityActionRunResult`): the action, what it did - as the
/// approval card titles it, and the card's effects in English - and the action's own words for
/// the agent; `record` is the record it changed or read, by the kind of page it opens and that
/// page's ids.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunResult {
    /// The action.
    pub action: String,
    /// The card's title, for an action that changes something.
    pub title: Option<String>,
    /// The card's line under its title.
    pub details: Vec<String>,
    /// What changed.
    pub changes: Vec<String>,
    /// What stopped working.
    pub stops_working: Vec<String>,
    /// What it cost.
    pub costs: Vec<String>,
    /// The action's own words for the agent.
    pub message: String,
    /// The record it changed or read: `{ type, params }`.
    pub record: Option<Value>,
}

impl RunResult {
    /// As the route answers it.
    pub fn to_json(&self) -> Value {
        let mut answer = Map::new();
        answer.insert("action".to_string(), json!(self.action));
        if let Some(title) = &self.title {
            answer.insert("title".to_string(), json!(title));
        }
        answer.insert("details".to_string(), json!(self.details));
        answer.insert("changes".to_string(), json!(self.changes));
        answer.insert("stopsWorking".to_string(), json!(self.stops_working));
        answer.insert("costs".to_string(), json!(self.costs));
        answer.insert("message".to_string(), json!(self.message));
        if let Some(record) = &self.record {
            answer.insert("record".to_string(), record.clone());
        }
        Value::Object(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> InteractionProps {
        InteractionProps {
            user_id: Some(uuid::Uuid::new_v4().to_string()),
            ..InteractionProps::default()
        }
    }

    #[test]
    fn a_request_names_an_action_this_server_knows_with_its_arguments_as_one_object() {
        let read = |body: Value| read_run_request(&body, &person());
        assert_eq!(
            read(json!({ "action": " query_data_security_proposals " })),
            Ok(RunRequest {
                action: QUERY_DATA_SECURITY_PROPOSALS.to_string(),
                arguments: Map::new(),
            })
        );
        assert_eq!(
            read(json!({ "action": "decide_data_security_proposal", "arguments": { "decision": "approve" } }))
                .map(|request| request.arguments),
            Ok(Map::from_iter([("decision".to_string(), json!("approve"))]))
        );
        for body in [json!({}), json!({ "action": "  " }), json!({ "action": 7 })] {
            assert_eq!(
                read(body),
                Err(DbError::BadData(NO_ACTION_NAMED.to_string()))
            );
        }
        assert_eq!(
            read(json!({ "action": "delete_everything" })),
            Err(DbError::BadData(
                "Unknown Data Security action \"delete_everything\". It is one of: draft_data_security_rule, query_data_security_proposals, scrub_data_security_finding, judge_data_security_finding, change_data_security_issue, set_data_store_owners, save_data_security_rule, respond_on_data_store, fix_data_security_issue_with_ai, decide_data_security_proposal.".to_string()
            ))
        );
        for arguments in [json!([]), json!("x"), json!(null)] {
            assert_eq!(
                read(json!({ "action": "draft_data_security_rule", "arguments": arguments })),
                Err(DbError::BadData(
                    "The arguments of draft_data_security_rule must be a JSON object.".to_string()
                ))
            );
        }
    }

    #[test]
    fn a_change_takes_a_person_on_a_connection_that_may_write() {
        let body = json!({ "action": "set_data_store_owners" });
        let read_only = InteractionProps {
            is_read_only_credential: true,
            ..person()
        };
        assert_eq!(
            read_run_request(&body, &read_only),
            Err(DbError::Forbidden(
                READ_ONLY_DATA_SECURITY_CONNECTION_REFUSAL.to_string()
            ))
        );
        let api_key = InteractionProps::default();
        assert_eq!(
            read_run_request(&body, &api_key),
            Err(DbError::Forbidden(api_key_refusal("set_data_store_owners")))
        );
        // The two reads answer a key.
        let read = json!({ "action": "query_data_security_proposals" });
        assert!(read_run_request(&read, &api_key).is_ok());
        assert!(api_key_refusal("x").starts_with("x acts as the person signed in to OneUptime"));
    }

    #[test]
    fn a_result_is_answered_as_the_mcp_server_reads_it() {
        let result = RunResult {
            action: DECIDE_DATA_SECURITY_PROPOSAL.to_string(),
            title: Some("Approve \"Scrub emails\"".to_string()),
            message: "Approved.".to_string(),
            record: Some(json!({ "type": "Page", "params": { "path": "/x" } })),
            ..RunResult::default()
        };
        assert_eq!(
            result.to_json(),
            json!({
                "action": "decide_data_security_proposal",
                "title": "Approve \"Scrub emails\"",
                "details": [],
                "changes": [],
                "stopsWorking": [],
                "costs": [],
                "message": "Approved.",
                "record": { "type": "Page", "params": { "path": "/x" } },
            })
        );
        let read = RunResult {
            action: QUERY_DATA_SECURITY_PROPOSALS.to_string(),
            ..RunResult::default()
        };
        assert!(read.to_json().get("title").is_none());
        assert!(read.to_json().get("record").is_none());
    }
}
