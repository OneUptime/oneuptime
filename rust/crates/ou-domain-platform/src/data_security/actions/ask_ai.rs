//! Data Security's buttons as Ask AI presses them in the chat: this server's own code behind them,
//! handed to `ou-ai`, which shows each change on a card and asks the person first.

use super::gates::{ActionContext, ActionRefusal, RefusalReason};
use super::runner::{
    asks_in_every_mode, check_action, execute_action, fallback_title, prepare_action,
};
use super::words::CitationTarget;
use crate::state::PlatformDomainState;
use async_trait::async_trait;
use ou_ai::data_security_actions::{DataSecurityButtons, PressedBy};
use ou_ai::setup_actions::words::{CardWords, Sentence};
use ou_ai::setup_actions::{ActionFailure, ActionResult, Prepared, SetupRefusal, ToolRefusal};
use ou_db_pg::DbError;
use serde_json::{Map, Value};
use std::sync::Arc;

/// Data Security's buttons, as Ask AI presses them.
pub struct AskAiButtons {
    state: Arc<PlatformDomainState>,
}

impl AskAiButtons {
    /// The buttons of the server `state` belongs to.
    pub fn new(state: Arc<PlatformDomainState>) -> Self {
        Self { state }
    }

    fn pressed<'a>(&'a self, by: PressedBy<'a>) -> ActionContext<'a> {
        ActionContext {
            state: &self.state,
            service: by.service,
            pool: by.pool,
            project_id: by.project_id,
            props: by.props,
        }
    }
}

impl std::fmt::Debug for AskAiButtons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskAiButtons").finish_non_exhaustive()
    }
}

#[async_trait]
impl DataSecurityButtons for AskAiButtons {
    fn title(&self, action: &str, args: &Map<String, Value>) -> Sentence {
        fallback_title(action, args)
    }

    fn asks_in_every_mode(
        &self,
        action: &str,
        args: &Map<String, Value>,
        words: &CardWords,
    ) -> bool {
        asks_in_every_mode(action, args, words.effects.as_ref())
    }

    async fn prepare(&self, action: &str, args: Map<String, Value>, by: PressedBy<'_>) -> Prepared {
        match prepare_action(action, &args, &self.pressed(by)).await {
            Ok(prepared) => Prepared {
                arguments: prepared.arguments,
                words: CardWords {
                    title: prepared.title,
                    description: prepared.description,
                    effects: prepared.effects,
                    named_arguments: owned(prepared.named_arguments),
                    described_arguments: owned(prepared.described_arguments),
                },
                not_run_without_approval: None,
            },
            // Its card then lists the arguments as they were given, and asks.
            Err(error) => {
                tracing::error!(action, %error, "Data Security action could not be prepared");
                Prepared {
                    arguments: args,
                    ..Prepared::default()
                }
            }
        }
    }

    async fn check(
        &self,
        action: &str,
        args: &Map<String, Value>,
        by: PressedBy<'_>,
    ) -> Option<SetupRefusal> {
        match check_action(action, args, &self.pressed(by)).await {
            Ok(refused) => refused.map(refusal_in_chat),
            // What could not be looked up refuses nothing yet: running the action looks again.
            Err(error) => {
                tracing::warn!(
                    action,
                    %error,
                    "Data Security action could not be checked before it was shown"
                );
                None
            }
        }
    }

    async fn run(
        &self,
        action: &str,
        args: &Map<String, Value>,
        by: PressedBy<'_>,
    ) -> Result<ActionResult, ActionFailure> {
        let done = execute_action(action, args, &self.pressed(by))
            .await
            .map_err(failure_in_chat)?;
        Ok(ActionResult {
            text_for_llm: done.data_for_llm,
            row_count: done.row_count,
            citation: done.citation,
            citation_target: done.citation_target.as_ref().map(CitationTarget::to_json),
            card: done.card,
            record_seen: None,
        })
    }
}

fn owned(keys: &[&str]) -> Vec<String> {
    keys.iter().map(ToString::to_string).collect()
}

fn refusal_in_chat(refused: ActionRefusal) -> SetupRefusal {
    SetupRefusal {
        told_model: refused.message,
        refusal: match refused.reason {
            RefusalReason::Permission => Some(ToolRefusal::Permission),
            RefusalReason::TeamBlock => Some(ToolRefusal::TeamBlock),
            RefusalReason::Plan => Some(ToolRefusal::Plan),
            RefusalReason::ProductOff => Some(ToolRefusal::ProductOff),
            RefusalReason::NotAllowed => Some(ToolRefusal::NotAllowed),
            RefusalReason::Conflict | RefusalReason::BadData => None,
        },
    }
}

fn failure_in_chat(error: DbError) -> ActionFailure {
    match error {
        DbError::Forbidden(message) => ActionFailure::NotAuthorized(message),
        DbError::Conflict(message) => ActionFailure::Conflict(message),
        other => other.into(),
    }
}
