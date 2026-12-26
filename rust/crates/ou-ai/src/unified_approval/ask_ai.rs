//! Ask AI answers waiting for their person to approve the actions they proposed
//! (`AskAiApprovalAdapter`): listed only to the person whose conversation it is. Deciding one
//! resumes the answer's turn with the decisions, as Ask AI's own Approve does
//! ([`crate::ask_ai`]); an inbox given no way to resume turns offers no Approve for them and
//! refuses a decision in words.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::{DatabaseRequestType, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::ApprovalError;
use super::{
    compute_approval_fingerprint, is_same_approval_user, row_text, row_time, subject_type,
    truncate_text, ApprovalContext, ApprovalPage, ApprovalSource, UnifiedApprovalDecisionAction,
    UnifiedApprovalDecisionRequest, UnifiedApprovalDecisionResult, UnifiedApprovalEngine,
    UnifiedApprovalItem, UnifiedApprovalRiskLevel, UnifiedApprovalStatus, PREVIEW_MAX_LENGTH,
};
use crate::ask_ai::actions::ActionDecision;
use crate::pipelines::AiState;
use crate::AiError;

/// The model the answers are read as.
const TABLE: &str = "AIConversationMessage";
/// The model of the conversations they are in.
const CONVERSATION_TABLE: &str = "AIConversation";

/// The Ask AI tool that calls an external MCP server's tool once a person approves it
/// (`CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME`).
const CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME: &str = "call_mcp_tool_with_approval";

/// What the inbox says of an Ask AI approval on this server, and what a decision on one answers.
pub const ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE: &str = "Approving or rejecting Ask AI's actions from the approval inbox is not available on this server yet. Answer them in the Ask AI conversation that proposed them. Nothing was changed.";

/// The columns an answer is read with (`MESSAGE_SELECT`).
const SELECT: [&str; 8] = [
    "_id",
    "projectId",
    "conversationId",
    "userId",
    "status",
    "aiRunId",
    "toolActions",
    "createdAt",
];

/// Ask AI answers waiting for approval, on PostgreSQL.
#[derive(Debug, Clone)]
pub struct AskAiApprovals {
    service: Arc<PgService>,
    /// What resumes a decided answer's turn; without it a decision is refused in words.
    turns: Option<Arc<AiState>>,
}

impl AskAiApprovals {
    /// Reads answers through `service`, as the caller may read them.
    pub fn new(service: Arc<PgService>) -> Self {
        Self {
            service,
            turns: None,
        }
    }

    /// Resumes a decided answer's turn through Ask AI's own engine, on `state`.
    #[must_use]
    pub fn with_turns(mut self, state: Arc<AiState>) -> Self {
        self.turns = Some(state);
        self
    }

    async fn read_rows(
        &self,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<Map<String, Value>>, ApprovalError> {
        let table = ou_db_pg::find_table(TABLE)
            .ok_or_else(|| AiError::Internal(format!("{TABLE} is not a known table")))?;
        let select: Map<String, Value> = SELECT
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let mut sort = Map::new();
        sort.insert("createdAt".to_string(), json!("DESC"));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                &context.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// The page of the incident or alert each shared thread among the answers in `rows` is
    /// about, by its conversation. Read as OneUptime: a thread is no one person's conversation.
    async fn pages_of_threads(
        &self,
        context: &ApprovalContext,
        rows: &[Map<String, Value>],
    ) -> Result<HashMap<String, String>, ApprovalError> {
        let conversations: Vec<String> = rows
            .iter()
            .filter_map(|row| row_text(row, "conversationId"))
            .collect();
        if conversations.is_empty() {
            return Ok(HashMap::new());
        }
        let table = ou_db_pg::find_table(CONVERSATION_TABLE).ok_or_else(|| {
            AiError::Internal(format!("{CONVERSATION_TABLE} is not a known table"))
        })?;
        let select: Map<String, Value> = ["_id", "incidentId", "alertId"]
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let limit = u32::try_from(conversations.len()).unwrap_or(u32::MAX);
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(context.project_id));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": conversations }),
        );
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let page_of = |row: &Map<String, Value>| {
            if let Some(incident) = row_text(row, "incidentId") {
                return Some(ApprovalPage::Incident(&incident).path(&context.project_id));
            }
            let alert = row_text(row, "alertId")?;
            Some(ApprovalPage::Alert(&alert).path(&context.project_id))
        };
        Ok(found
            .rows
            .iter()
            .filter_map(|row| Some((row_text(row, "_id")?, page_of(row)?)))
            .collect())
    }
}

/// The actions of an answer that wait for its person (`getPendingActions`).
fn pending_actions(row: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    row.get("toolActions")
        .and_then(Value::as_array)
        .map(|actions| {
            actions
                .iter()
                .filter_map(Value::as_object)
                .filter(|action| {
                    action.get("status").and_then(Value::as_str) == Some("Pending")
                        && action.get("requiresApproval").and_then(Value::as_bool) == Some(true)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn text_of<'a>(action: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    action
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// High for an action that deletes, removes, runs a runbook or kubectl, or calls an MCP tool;
/// Medium otherwise (`inferRiskLevel`).
fn risk_of(actions: &[&Map<String, Value>]) -> UnifiedApprovalRiskLevel {
    let is_high = actions.iter().any(|action| {
        let name = text_of(action, "toolName").unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        name == CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME
            || ["delete", "remove", "runbook", "kubectl"]
                .iter()
                .any(|word| lower.contains(word))
    });
    if is_high {
        UnifiedApprovalRiskLevel::High
    } else {
        UnifiedApprovalRiskLevel::Medium
    }
}

/// An answer as the inbox shows it (`normalizeMessage`): only the caller's own; with no way to
/// resume its turn (`can_decide`), without an Approve. It links to its conversation, or to the
/// page among `pages_of_threads` for a question asked on an incident or an alert.
fn normalize(
    row: &Map<String, Value>,
    pages_of_threads: &HashMap<String, String>,
    context: &ApprovalContext,
    can_decide: bool,
) -> Option<UnifiedApprovalItem> {
    if row_text(row, "status").as_deref() != Some("WaitingForApproval") {
        return None;
    }
    let ai_run_id = row_text(row, "aiRunId")?;
    let conversation_id = row_text(row, "conversationId")?;
    let actions = pending_actions(row);
    let first = *actions.first()?;
    // An Ask AI conversation is its person's own.
    let owner = row_text(row, "userId");
    if owner
        .as_deref()
        .is_some_and(|owner| !is_same_approval_user(owner, &context.user_id))
    {
        return None;
    }
    let message_id = row_text(row, "_id")?;
    let project_id = row_text(row, "projectId").unwrap_or_else(|| context.project_id.clone());
    let source_record_id = format!("{conversation_id}:{message_id}");
    let fingerprint = compute_approval_fingerprint(&json!({
        "engine": UnifiedApprovalEngine::AskAi.as_str(),
        "conversationId": conversation_id.to_ascii_lowercase(),
        "messageId": message_id.to_ascii_lowercase(),
        "aiRunId": ai_run_id.to_ascii_lowercase(),
        "actions": actions.iter().map(|action| json!({
            "id": action.get("id").cloned().unwrap_or(Value::Null),
            "toolName": action.get("toolName").cloned().unwrap_or(Value::Null),
            "arguments": action
                .get("arguments")
                .filter(|arguments| arguments.is_object())
                .cloned()
                .unwrap_or_else(|| json!({})),
        })).collect::<Vec<_>>(),
    }));
    let tool_name =
        |action: &Map<String, Value>| text_of(action, "toolName").unwrap_or_default().to_string();
    let title = if actions.len() == 1 {
        truncate_text(
            &text_of(first, "title").map_or_else(
                || format!("Approve AI action: {}", tool_name(first)),
                ToString::to_string,
            ),
            160,
        )
    } else {
        format!("Approve {} Ask AI actions", actions.len())
    };
    let summary = if actions.len() == 1 {
        truncate_text(
            &text_of(first, "description")
                .or_else(|| text_of(first, "title"))
                .map_or_else(|| tool_name(first), ToString::to_string),
            PREVIEW_MAX_LENGTH,
        )
    } else {
        truncate_text(
            &actions
                .iter()
                .map(|action| {
                    text_of(action, "title").map_or_else(|| tool_name(action), ToString::to_string)
                })
                .collect::<Vec<_>>()
                .join("; "),
            PREVIEW_MAX_LENGTH,
        )
    };
    let preview = actions
        .iter()
        .map(|action| {
            format!(
                "{}: {}",
                tool_name(action),
                text_of(action, "title").unwrap_or_default()
            )
            .trim()
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");

    let created_at = row_time(row, "createdAt").unwrap_or(context.now);
    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AskAi,
        &source_record_id,
        &project_id,
        title,
        created_at,
    );
    item.summary = summary;
    item.risk_level = risk_of(&actions);
    item.requested_by_user_id = owner;
    item.plan_fingerprint = Some(fingerprint);
    item.subject_type = Some(subject_type::AI_CONVERSATION.to_string());
    item.subject_id = Some(conversation_id.clone());
    item.action_preview = Some(truncate_text(&preview, PREVIEW_MAX_LENGTH));
    item.deep_link_path = Some(
        pages_of_threads
            .get(&conversation_id)
            .cloned()
            .unwrap_or_else(|| ApprovalPage::Conversation(&conversation_id).path(&project_id)),
    );
    let mut metadata = Map::new();
    metadata.insert("conversationId".to_string(), json!(conversation_id));
    metadata.insert("assistantMessageId".to_string(), json!(message_id));
    metadata.insert("aiRunId".to_string(), json!(ai_run_id));
    metadata.insert("pendingToolCount".to_string(), json!(actions.len()));
    metadata.insert(
        "toolCallIds".to_string(),
        json!(actions
            .iter()
            .filter_map(|action| action.get("id").and_then(Value::as_str))
            .collect::<Vec<_>>()),
    );
    item.metadata = Some(metadata);
    item.set_eligibility(context, None, None);
    // An inbox that cannot carry the decision out says where it can be.
    if item.can_current_user_approve && !can_decide {
        item.can_current_user_approve = false;
        item.cannot_approve_reason = Some(ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE.to_string());
    }
    Some(item)
}

/// The conversation and the answer a source record ID names (`parseAskAiSourceRecordId`):
/// `<conversationId>:<messageId>`, or the answer's ID alone.
fn parse_source_record_id(source_record_id: &str) -> Option<(Option<String>, String)> {
    let trimmed = source_record_id.trim();
    let valid = |id: &str| Uuid::parse_str(id).is_ok();
    match trimmed.split_once(':') {
        None => valid(trimmed).then(|| (None, trimmed.to_string())),
        Some((conversation, message)) => {
            let (conversation, message) = (conversation.trim(), message.trim());
            (valid(conversation) && valid(message))
                .then(|| (Some(conversation.to_string()), message.to_string()))
        }
    }
}

#[async_trait]
impl ApprovalSource for AskAiApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::AskAi
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        if !context.holds_table_permission(TABLE, DatabaseRequestType::Read) {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(context.project_id));
        query.insert("status".to_string(), json!("WaitingForApproval"));
        let rows = self
            .read_rows(context, query, u32::try_from(limit).unwrap_or(u32::MAX))
            .await?;
        let pages = self.pages_of_threads(context, &rows).await?;
        Ok(rows
            .iter()
            .filter_map(|row| normalize(row, &pages, context, self.turns.is_some()))
            .collect())
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        if !context.holds_table_permission(TABLE, DatabaseRequestType::Read) {
            return Ok(None);
        }
        let Some((conversation_id, message_id)) = parse_source_record_id(source_record_id) else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(message_id));
        query.insert("projectId".to_string(), json!(context.project_id));
        let Some(row) = self.read_rows(context, query, 1).await?.into_iter().next() else {
            return Ok(None);
        };
        if conversation_id.is_some_and(|conversation| {
            !row_text(&row, "conversationId")
                .is_some_and(|found| found.eq_ignore_ascii_case(&conversation))
        }) {
            return Ok(None);
        }
        let pages = self
            .pages_of_threads(context, std::slice::from_ref(&row))
            .await?;
        Ok(normalize(&row, &pages, context, self.turns.is_some()))
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        _current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        let Some(state) = &self.turns else {
            return Err(ApprovalError::bad_data(ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE));
        };
        let (conversation_id, message_id) = parse_source_record_id(source_record_id)
            .ok_or_else(|| {
                ApprovalError::bad_data("Ask AI approval sourceRecordId must be \"<conversationId>:<assistantMessageId>\" or \"<assistantMessageId>\".")
            })?;
        let parse = |id: &str| Uuid::parse_str(id).ok();
        let message_id = parse(&message_id)
            .ok_or_else(|| ApprovalError::not_found("Ask AI approval message not found."))?;
        let conversation_id = conversation_id.as_deref().and_then(parse);
        let project_id = parse(&context.project_id)
            .ok_or_else(|| ApprovalError::not_found("Ask AI approval message not found."))?;
        let user_id = parse(&context.user_id)
            .ok_or_else(|| ApprovalError::not_found("Ask AI approval message not found."))?;
        let is_approve = request.action == UnifiedApprovalDecisionAction::Approve;
        let tool_decisions = request.tool_decisions.clone().unwrap_or_default();
        let (conversation_id, message_id, ai_run_id) = crate::ask_ai::routes::resume_from_inbox(
            state,
            &context.props,
            (project_id, user_id),
            (conversation_id, message_id),
            |pending| {
                // Per-tool decisions when sent, each approved only by an Approve; else one for
                // every action that waits.
                if tool_decisions.is_empty() {
                    pending
                        .iter()
                        .map(|id| ActionDecision {
                            tool_call_id: id.clone(),
                            approved: is_approve,
                        })
                        .collect()
                } else {
                    tool_decisions
                        .iter()
                        .map(|decision| ActionDecision {
                            tool_call_id: decision.tool_call_id.clone(),
                            approved: is_approve && decision.approved,
                        })
                        .collect()
                }
            },
        )
        .await?;
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::AskAi,
            source_record_id,
            request,
            context,
            if is_approve {
                UnifiedApprovalStatus::Approved
            } else {
                UnifiedApprovalStatus::Dismissed
            },
            if is_approve {
                "Ask AI actions approved and turn resumed."
            } else {
                "Ask AI actions denied and turn resumed."
            },
        );
        result.received_approvals = u32::from(is_approve);
        result.engine_result = Some(json!({
            "conversationId": conversation_id.to_string(),
            "assistantMessageId": message_id.to_string(),
            "aiRunId": ai_run_id.to_string(),
        }));
        Ok(result)
    }
}
