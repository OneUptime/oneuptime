//! AI Results, as `get_ai_outcomes` reads them (Node's `AiOutcomesReader`, which the tool called
//! as its caller): what OneUptime AI's work came to across the caller's project, and the records
//! one of its numbers counts.
//!
//! The app hands the MCP server the readers its own AI Results routes call
//! (`ou_domain_incidents::incidents_api::read_ai_outcomes` and `read_ai_outcome_records`), so a
//! tool and the Dashboard's page count the same rows with the same checks. The routes take a
//! person signed in to the dashboard; the tool reads as its caller, an API key too, as Node's did.

use async_trait::async_trait;
use ou_db_pg::InteractionProps;
use serde_json::Value;
use std::fmt;

/// A read AI Results refused, or could not make: the status code and words its route answers
/// with (a part the caller may not read is a 422, `NotAuthorizedException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiOutcomesReadError {
    /// The HTTP status code.
    pub status: u16,
    /// What the caller is told.
    pub message: String,
}

/// What a records read asks for (`AiOutcomesRecordsReadOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiOutcomeRecordsAsk {
    /// One of `AI_OUTCOMES_PARTS`.
    pub part: String,
    /// One of the part's outcomes.
    pub outcome: String,
    /// The records the caller already has.
    pub skip: usize,
    /// How many to list.
    pub page_size: usize,
}

/// Reads AI Results as a caller may read them.
#[async_trait]
pub trait McpAiOutcomes: Send + Sync + fmt::Debug {
    /// `AiOutcomesReader.read`: the twelve weeks of `AiOutcomes` of `project_id`, each part as
    /// `props` may read it - one they may not read null.
    async fn outcomes(
        &self,
        props: &InteractionProps,
        project_id: &str,
    ) -> Result<Value, AiOutcomesReadError>;

    /// `AiOutcomesReader.readRecords`: the `AiOutcomesRecords` one number counts, newest first,
    /// a page at a time; refused for a part `props` may not read.
    async fn records(
        &self,
        props: &InteractionProps,
        project_id: &str,
        ask: &AiOutcomeRecordsAsk,
    ) -> Result<Value, AiOutcomesReadError>;
}
