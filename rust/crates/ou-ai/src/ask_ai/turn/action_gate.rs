//! What decides each call of an Ask AI turn's actions before it runs, and the calls of the tools
//! of the project's own MCP servers that may change something: proposed on a card in every
//! permission mode, and made for whoever approved it (#10879, `ChatExtraTool` with
//! `alwaysAsksForApproval`). OneUptime can neither see nor undo what they change outside it.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use crate::agentic::{ActionGate, ActionVerdict, CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME};
use crate::external_mcp::toolkit::McpRunToolkit;
use crate::llm::LLMToolCall;
use crate::setup_actions::words::{text as sentence_text, CardWords, Sentence};
use crate::setup_actions::{
    arguments_the_schema_takes, check_before_approval, setup_action, ActionOutcome, PlannedCall,
    ToolRefusal,
};

use super::super::actions::{
    is_action, not_served_told_model, ActionStatus, PermissionMode, READ_ONLY_SUMMARY,
    READ_ONLY_TOLD_MODEL,
};
use super::super::records_seen::unseen_files_guard;
use super::super::store::RunEvent;
use super::{Turn, TurnTools};

/// Whether `name` calls a tool of the project's MCP servers that may change something.
pub(super) fn is_mcp_change(name: &str) -> bool {
    name == CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME
}

impl TurnTools {
    /// Makes a call of an MCP server's tool which a person approved: with the servers as they
    /// are now, for whoever approved it.
    pub(super) async fn make_mcp_change(&self, arguments: &Map<String, Value>) -> ActionOutcome {
        if let Some(mcp) = &self.mcp {
            return mcp.call_approved_change(arguments).await;
        }
        let (why, refusal) = if self.turn.request.may_use_mcp_servers {
            ("Error: none of the project's MCP servers can be used now. Nothing was sent. Tell the person so.", None)
        } else {
            ("Refused: the person asking may not use the project's MCP servers - their role does not let them read its External MCP Servers. Nothing was sent. Tell them so.", Some(ToolRefusal::Permission))
        };
        ActionOutcome::refused(why.to_string(), why.to_string(), refusal)
    }
}

/// Decides each call of the turn's actions before it runs (Node's `runAgentLoop` mutation
/// gate): refused in a read-only conversation; prepared - the arguments it runs with written
/// out, its card's words read as the person; then, where it asks for approval - a setup action
/// in every mode, any other action in Ask for approval - checked before any card is shown and
/// left on the answer for the person to approve. In Auto-run an action that is no setup action
/// runs at once, with no card: running it asks the same checks. A call of a tool of the
/// project's MCP servers that may change something asks in every mode.
#[derive(Debug)]
pub(super) struct TurnActionGate {
    pub(super) turn: Arc<Turn>,
    /// The project's MCP servers the person asking may use.
    pub(super) mcp: Option<Arc<McpRunToolkit>>,
}

impl TurnActionGate {
    /// Says on the run's activity that an action was not proposed, and why.
    async fn refused(&self, call: &LLMToolCall, error_message: &str, refusal: Option<&str>) {
        let mut summary = json!({ "errorMessage": error_message, "isAction": true });
        if let Some(refusal) = refusal {
            summary["refusal"] = json!(refusal);
        }
        self.turn
            .emit(RunEvent {
                event_type: "ToolCallFailed",
                tool_name: Some(call.name.clone()),
                tool_arguments: Some(Value::Object(call.arguments.clone())),
                result_summary: Some(summary),
                ..RunEvent::default()
            })
            .await;
    }

    /// The verdict on an action this server does not make here.
    async fn not_served(&self, call: &LLMToolCall) -> ActionVerdict {
        let text = not_served_told_model(&call.name);
        self.refused(call, &text, None).await;
        ActionVerdict::Refused {
            text,
            counted: true,
        }
    }

    /// The verdict on an action refused before any card is shown for it.
    async fn refused_before_approval(
        &self,
        call: &LLMToolCall,
        refused: ActionOutcome,
    ) -> ActionVerdict {
        let error_message = refused
            .error_message
            .clone()
            .unwrap_or_else(|| refused.text_for_llm.clone());
        self.refused(
            call,
            &error_message,
            refused.refusal.map(|refusal| refusal.as_str()),
        )
        .await;
        ActionVerdict::Refused {
            text: refused.text_for_llm,
            counted: true,
        }
    }

    /// Asks the person for a call of a tool of the project's MCP servers that may change
    /// something: checked first, so no card is shown for a call that cannot be made, and with
    /// the arguments written out, so what the person approves is what is sent.
    async fn propose_mcp_change(
        &self,
        mcp: &McpRunToolkit,
        call: &mut LLMToolCall,
    ) -> ActionVerdict {
        let prepared = match mcp.prepare_change(&call.arguments).await {
            Ok(prepared) => prepared,
            Err(refused) => return self.refused_before_approval(call, *refused).await,
        };
        call.arguments = prepared.arguments;
        self.turn.tally.lock().tool_actions.upsert(
            call,
            true,
            ActionStatus::Pending,
            None,
            &prepared.words,
        );
        ActionVerdict::Pause
    }

    /// The title of a call that has no card: of a call of an MCP server's tool, the tool and the
    /// server; any other action says its own.
    fn title_without_card(&self, call: &LLMToolCall) -> CardWords {
        CardWords {
            title: self
                .mcp
                .as_ref()
                .filter(|_| is_mcp_change(&call.name))
                .map(|mcp| mcp.change_title(&call.arguments)),
            ..CardWords::default()
        }
    }
}

#[async_trait]
impl ActionGate for TurnActionGate {
    fn is_action(&self, name: &str) -> bool {
        is_action(name) || is_mcp_change(name)
    }

    async fn gate(&self, call: &mut LLMToolCall, round: &[LLMToolCall]) -> ActionVerdict {
        let turn = &self.turn;
        // Withheld in a read-only conversation, and never run should the model ask anyway.
        if turn.request.permission_mode == PermissionMode::ReadOnly {
            turn.tally.lock().tool_actions.upsert(
                call,
                false,
                ActionStatus::Denied,
                Some(READ_ONLY_SUMMARY),
                &self.title_without_card(call),
            );
            return ActionVerdict::Refused {
                text: READ_ONLY_TOLD_MODEL.to_string(),
                counted: false,
            };
        }
        let mcp = self.mcp.as_ref().filter(|_| is_mcp_change(&call.name));
        let action = turn.offered_action(&call.name);
        // Arguments that did not parse are never run, nor shown to be approved.
        let parse_error = call
            .arguments_parse_error
            .as_ref()
            .filter(|_| action.is_some() || mcp.is_some());
        if let Some(parse_error) = parse_error {
            return ActionVerdict::Refused {
                text: format!(
                    "Error calling {}: {parse_error} Emit the tool call again with valid JSON arguments.",
                    call.name
                ),
                counted: true,
            };
        }
        if let Some(mcp) = mcp {
            return self.propose_mcp_change(mcp, call).await;
        }
        let Some(action) = action else {
            return self.not_served(call).await;
        };
        // The setup actions of this answer: one plan, whose parts a prepare and a check read.
        let planned: Vec<PlannedCall> = round
            .iter()
            .filter(|asked| {
                asked.arguments_parse_error.is_none() && setup_action(&asked.name).is_some()
            })
            .map(|asked| PlannedCall {
                name: asked.name.clone(),
                arguments: asked.arguments.clone(),
            })
            .collect();
        let Some(ctx) = turn.action_context(planned) else {
            return self.not_served(call).await;
        };
        // A setup action or Data Security action takes from the model only what its schema
        // takes, then what its prepare works out, read as the person: what the person approves
        // is what runs.
        let arguments = if action.takes_only_its_schema() {
            arguments_the_schema_takes(action, &call.arguments)
        } else {
            call.arguments.clone()
        };
        let mut prepared = action.prepare(arguments, &ctx).await;
        call.arguments = prepared.arguments;
        let records_seen = ctx.records_seen.as_deref().unwrap_or_default();
        let unseen_files =
            unseen_files_guard(&call.name, &call.arguments, &ctx, records_seen).await;
        if let Some(note) = &unseen_files {
            prepared.words.description.push(Sentence::of(
                "{{note}}",
                vec![("note", sentence_text(note))],
            ));
        }
        // Asked for approval: every action in Ask for approval, plus setup actions, high-risk
        // Data Security actions, and edits of unseen code files in every mode. Auto-run runs
        // any other at once, recorded as approved just before it runs.
        let asks_for_approval = unseen_files.is_some()
            || turn.request.permission_mode == PermissionMode::AskForApproval
            || action.asks_in_every_mode(&call.arguments, &prepared.words);
        if !asks_for_approval {
            if let Some(unseen) = prepared.not_run_without_approval {
                // Nobody would read on a card what it undoes, so it is not made.
                turn.tally.lock().tool_actions.upsert(
                    call,
                    false,
                    ActionStatus::Skipped,
                    Some(unseen.summary),
                    &prepared.words,
                );
                self.refused(call, unseen.summary, None).await;
                return ActionVerdict::Refused {
                    text: unseen.told_model,
                    counted: true,
                };
            }
            turn.tally.lock().tool_actions.upsert(
                call,
                false,
                ActionStatus::Approved,
                None,
                &prepared.words,
            );
            return ActionVerdict::Run;
        }
        if let Some(refused) = check_before_approval(action, &call.arguments, &ctx).await {
            return self.refused_before_approval(call, refused).await;
        }
        // It waits for the person's approval.
        turn.tally.lock().tool_actions.upsert(
            call,
            true,
            ActionStatus::Pending,
            None,
            &prepared.words,
        );
        ActionVerdict::Pause
    }
}
