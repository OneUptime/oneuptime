//! What Ask AI may change for a person (Node's `ChatAgentRunner` mutations, #15375): the
//! actions a conversation's permission mode offers, the record each call leaves on the answer
//! (`AIChatToolAction`) as it is proposed, approved, denied, run or refused, and the decisions a
//! person sends on an answer that waits for them.
//!
//! The actions are the 12 setup actions ([`crate::setup_actions::ACTIONS`]) plus all 28
//! operational write actions ([`super::operational_actions::operational_actions`]). Setup
//! actions and high-risk Data Security actions wait for the person's approval in every mode;
//! other operational actions wait in Ask for approval and run at once in Auto-run.

use serde_json::{json, Map, Value};

use super::operational_actions::{operational_action, operational_actions};
use crate::llm::{LLMToolCall, LLMToolDefinition};
use crate::setup_actions::words::CardWords;
use crate::setup_actions::{action, NotRunWithoutApproval, SetupAction, ACTIONS};
use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

/// How much a conversation may change (`AIChatPermissionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Every action waits for the person's approval on a card (the default).
    #[default]
    AskForApproval,
    /// Actions run at once, but for the setup actions, which always ask.
    AutoRun,
    /// Nothing is changed: no action is offered.
    ReadOnly,
}

impl PermissionMode {
    /// The mode a conversation keeps (`AIChatPermissionModeHelper.parse`): Ask for approval for
    /// anything it does not name.
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("AutoRun") => Self::AutoRun,
            Some("ReadOnly") => Self::ReadOnly,
            _ => Self::AskForApproval,
        }
    }

    /// As a conversation keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AskForApproval => "AskForApproval",
            Self::AutoRun => "AutoRun",
            Self::ReadOnly => "ReadOnly",
        }
    }
}

/// Finds any Ask AI write action (setup or operational) by tool name.
pub fn ask_ai_action(name: &str) -> Option<&'static dyn SetupAction> {
    action(name).or_else(|| operational_action(name))
}

/// The actions a conversation in `mode` is offered (`AIToolbox.getLlmToolDefinitions(mode)`):
/// every setup and operational action this server runs, and none in a read-only conversation.
/// Who may make each is asked before its card is shown, and again when it runs.
pub fn offered_actions(mode: PermissionMode) -> Vec<LLMToolDefinition> {
    if mode == PermissionMode::ReadOnly {
        return Vec::new();
    }
    ACTIONS
        .into_iter()
        .chain(operational_actions())
        .map(|action| action.definition())
        .collect()
}

/// Whether `name` is a tool that changes the project (`AIToolbox.isMutationTool`).
pub fn is_action(name: &str) -> bool {
    ask_ai_action(name).is_some() || ALL_AI_WRITE_TOOL_NAMES.contains(&name)
}

/// What the model is told of an action in a read-only conversation.
pub const READ_ONLY_TOLD_MODEL: &str = "This conversation is READ-ONLY. This action was NOT performed. Tell the user you can only read data in this mode.";
/// What a read-only conversation's action says on the answer.
pub const READ_ONLY_SUMMARY: &str = "This conversation is read-only.";
/// What the model is told of an action a person denied.
pub const DENIED_TOLD_MODEL: &str = "The user DENIED this action, so it was NOT performed. Do not attempt it again. Acknowledge that it was not done and continue helping with everything else you can.";
/// What a denied action says on the answer.
pub const DENIED_SUMMARY: &str = "Denied by the user.";

/// What the model is told of a tool that would change something and is not run on this server.
pub fn not_served_told_model(name: &str) -> String {
    format!(
        "Error: {name} is not available on this OneUptime server yet, so it was NOT performed. Do not retry it. Tell the user plainly that OneUptime AI cannot make this change here, and that they can make it themselves in the OneUptime Dashboard."
    )
}

/// Where an action of an answer stands (`AIChatToolActionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionStatus {
    /// It waits for the person's decision.
    Pending,
    /// The person approved it, or the mode runs it; it has not run yet.
    Approved,
    /// The person denied it, or the mode refused it.
    Denied,
    /// It ran.
    Executed,
    /// It ran and failed.
    Failed,
    /// It was not run.
    Skipped,
}

impl ActionStatus {
    /// As the answer keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Approved => "Approved",
            Self::Denied => "Denied",
            Self::Executed => "Executed",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
        }
    }
}

/// The actions of a turn, as its answer keeps them (`state.toolActions`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolActions {
    actions: Vec<Map<String, Value>>,
}

impl ToolActions {
    /// The actions an answer keeps.
    pub fn from_json(value: Option<&Value>) -> Self {
        Self {
            actions: value
                .and_then(Value::as_array)
                .map(|actions| {
                    actions
                        .iter()
                        .filter_map(Value::as_object)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// The actions, as the answer keeps them.
    pub fn to_json(&self) -> Value {
        Value::Array(self.actions.iter().cloned().map(Value::Object).collect())
    }

    /// Whether the turn has none.
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Records a call of an action, or moves the one it records on (`upsertToolAction`): its
    /// title and line in English and as sentences, the arguments it runs with, whether it asks
    /// the person, and where it stands.
    pub fn upsert(
        &mut self,
        call: &LLMToolCall,
        requires_approval: bool,
        status: ActionStatus,
        result_summary: Option<&str>,
        words: &CardWords,
    ) {
        if let Some(existing) = self.find_mut(&call.id) {
            existing.insert("status".to_string(), json!(status.as_str()));
            existing.insert("requiresApproval".to_string(), json!(requires_approval));
            if let Some(summary) = result_summary {
                existing.insert("resultSummary".to_string(), json!(summary));
            }
            return;
        }
        // A tool with no title of its own is named by its name, as written.
        let mut card = words.clone();
        if card.title.is_none() {
            card.title = ask_ai_action(&call.name).map(|action| action.title(&call.arguments));
        }
        let (title, description) = card.english(&call.name);
        let mut action = Map::new();
        action.insert("id".to_string(), json!(call.id));
        action.insert("toolName".to_string(), json!(call.name));
        action.insert("title".to_string(), json!(title));
        if let Some(description) = description {
            action.insert("description".to_string(), json!(description));
        }
        if let Some(words) = card.to_json() {
            action.insert("words".to_string(), words);
        }
        action.insert(
            "arguments".to_string(),
            Value::Object(call.arguments.clone()),
        );
        action.insert("isMutation".to_string(), json!(true));
        action.insert("requiresApproval".to_string(), json!(requires_approval));
        action.insert("status".to_string(), json!(status.as_str()));
        if let Some(summary) = result_summary {
            action.insert("resultSummary".to_string(), json!(summary));
        }
        self.actions.push(action);
    }

    /// Records a call that is not made, since nobody is asked about it, with why: in English,
    /// and as the sentence its row says under its title (`words.reason`).
    pub fn skip(&mut self, call: &LLMToolCall, why: &NotRunWithoutApproval, words: &CardWords) {
        let summary = Some(why.summary.as_str());
        self.upsert(call, false, ActionStatus::Skipped, summary, words);
        let Some(reason) = &why.reason else {
            return;
        };
        if let Some(Value::Object(words)) = self
            .find_mut(&call.id)
            .and_then(|action| action.get_mut("words"))
        {
            words.insert("reason".to_string(), reason.to_json());
        }
    }

    /// Moves an action on (`setToolActionStatus`).
    pub fn set_status(&mut self, id: &str, status: ActionStatus, result_summary: Option<&str>) {
        if let Some(action) = self.find_mut(id) {
            action.insert("status".to_string(), json!(status.as_str()));
            if let Some(summary) = result_summary {
                action.insert("resultSummary".to_string(), json!(summary));
            }
        }
    }

    /// Records the card an action left once it ran (`setToolActionStatus`'s `widgetId`): the
    /// action's own line is not drawn again under it.
    pub fn set_widget(&mut self, id: &str, widget_id: &str) {
        if let Some(action) = self.find_mut(id) {
            action.insert("widgetId".to_string(), json!(widget_id));
        }
    }

    /// Where an action stands (`getToolActionStatus`); `None` for no such action.
    pub fn status_of(&self, id: &str) -> Option<&str> {
        self.actions
            .iter()
            .find(|action| action.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|action| action.get("status"))
            .and_then(Value::as_str)
    }

    /// The id of the action of `tool_name` with these arguments that was approved and has not
    /// run yet: a call the mode runs at once, recorded Approved just before it runs.
    pub fn approved_call(&self, tool_name: &str, arguments: &Value) -> Option<String> {
        self.actions
            .iter()
            .find(|action| {
                action.get("toolName").and_then(Value::as_str) == Some(tool_name)
                    && action.get("status").and_then(Value::as_str) == Some("Approved")
                    && action.get("arguments") == Some(arguments)
            })
            .and_then(|action| action.get("id").and_then(Value::as_str))
            .map(str::to_string)
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut Map<String, Value>> {
        self.actions
            .iter_mut()
            .find(|action| action.get("id").and_then(Value::as_str) == Some(id))
    }
}

/// The ids of the actions of an answer that wait for its person (`getPendingActions`).
pub fn pending_action_ids(tool_actions: &[Value]) -> Vec<String> {
    tool_actions
        .iter()
        .filter(|action| {
            action.get("status").and_then(Value::as_str) == Some("Pending")
                && action
                    .get("requiresApproval")
                    .is_some_and(|value| value.as_bool() == Some(true))
        })
        .map(|action| {
            action
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// A person's decision on one action a paused turn waits on (`ResumeToolDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionDecision {
    /// The call it decides.
    pub tool_call_id: String,
    /// Whether it is approved.
    pub approved: bool,
}

/// The decisions a request sends (`respond-to-approval`): a `decisions` list, one per call, or
/// one `approved` for every action that waits; `None` when it sends neither. An action left
/// without a decision is denied when the turn resumes: approvals are always explicit.
pub fn decisions_of(body: &Map<String, Value>, pending: &[String]) -> Option<Vec<ActionDecision>> {
    if let Some(decisions) = body.get("decisions").and_then(Value::as_array) {
        return Some(
            decisions
                .iter()
                .filter_map(|decision| {
                    let tool_call_id = decision
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())?;
                    Some(ActionDecision {
                        tool_call_id: tool_call_id.to_string(),
                        approved: decision.get("approved") == Some(&Value::Bool(true)),
                    })
                })
                .collect(),
        );
    }
    let approve_all = body.get("approved").and_then(Value::as_bool)?;
    Some(
        pending
            .iter()
            .map(|id| ActionDecision {
                tool_call_id: id.clone(),
                approved: approve_all,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_actions::words::Sentence;

    fn call(id: &str, name: &str, arguments: Value) -> LLMToolCall {
        LLMToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
            arguments_parse_error: None,
        }
    }

    #[test]
    fn a_read_only_conversation_is_offered_no_action_and_the_others_every_setup_action() {
        assert!(offered_actions(PermissionMode::ReadOnly).is_empty());
        for mode in [PermissionMode::AskForApproval, PermissionMode::AutoRun] {
            let names: Vec<String> = offered_actions(mode)
                .into_iter()
                .map(|definition| definition.name)
                .collect();
            assert!(names.contains(&"set_up_website_monitoring".to_string()));
            assert!(names.contains(&"create_workflow".to_string()));
            assert!(names.contains(&"create_incident".to_string()));
            assert!(names.contains(&"acknowledge_incident".to_string()));
            assert!(names.contains(&"page_on_call_policy".to_string()));
            assert!(names.contains(&"update_workflow".to_string()));
            assert!(names.contains(&"change_data_security_issue".to_string()));
            assert_eq!(names.len(), ALL_AI_WRITE_TOOL_NAMES.len());
        }
        assert_eq!(
            PermissionMode::parse(Some("nonsense")),
            PermissionMode::AskForApproval
        );
        assert_eq!(PermissionMode::parse(Some("ReadOnly")).as_str(), "ReadOnly");
        assert!(is_action("create_incident"));
        assert!(!is_action("query_incidents"));
    }

    #[test]
    fn an_action_is_recorded_with_its_card_and_moved_on() {
        let mut actions = ToolActions::default();
        let asked = call(
            "call-1",
            "set_up_website_monitoring",
            json!({ "address": "example.com" }),
        );
        let words = CardWords {
            description: vec![Sentence::plain(
                "You own this monitor, so you are emailed when its status changes.",
            )],
            described_arguments: vec!["address".to_string()],
            ..CardWords::default()
        };
        actions.upsert(&asked, true, ActionStatus::Pending, None, &words);
        let kept = actions.to_json();
        assert_eq!(kept[0]["title"], "Set up monitoring for example.com");
        assert_eq!(
            kept[0]["description"],
            "You own this monitor, so you are emailed when its status changes."
        );
        assert_eq!(
            kept[0]["words"]["title"]["template"],
            "Set up monitoring for {{address}}"
        );
        assert_eq!(kept[0]["words"]["describedArguments"], json!(["address"]));
        assert_eq!(kept[0]["status"], "Pending");
        assert_eq!(kept[0]["requiresApproval"], true);
        assert_eq!(
            pending_action_ids(kept.as_array().map_or(&[][..], Vec::as_slice)),
            vec!["call-1"]
        );

        actions.set_status(
            "call-1",
            ActionStatus::Executed,
            Some("Set up monitor \"example.com\""),
        );
        assert_eq!(actions.status_of("call-1"), Some("Executed"));
        assert_eq!(
            actions.to_json()[0]["resultSummary"],
            "Set up monitor \"example.com\""
        );
    }

    #[test]
    fn decisions_are_read_as_node_reads_them() {
        let pending = vec!["a".to_string(), "b".to_string()];
        let body = json!({ "decisions": [
            { "toolCallId": "a", "approved": true },
            { "toolCallId": "b", "approved": "yes" },
            { "approved": true }
        ]});
        let body = body.as_object().cloned().unwrap_or_default();
        assert_eq!(
            decisions_of(&body, &pending),
            Some(vec![
                ActionDecision {
                    tool_call_id: "a".to_string(),
                    approved: true
                },
                ActionDecision {
                    tool_call_id: "b".to_string(),
                    approved: false
                },
            ])
        );
        let body = json!({ "approved": false });
        let body = body.as_object().cloned().unwrap_or_default();
        assert_eq!(
            decisions_of(&body, &pending)
                .map(|decisions| decisions.iter().all(|decision| !decision.approved)),
            Some(true)
        );
        assert_eq!(decisions_of(&Map::new(), &pending), None);
    }
}
