//! What Home's checklist asks Setup Health, whose findings the incidents domain works out: why
//! a step is still open. The core domain, which answers the checklist, cannot reach it, so the
//! server hands it the one that answers.

use std::fmt;

use async_trait::async_trait;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::Value;
use uuid::Uuid;

/// The incidents domain's Setup Health.
#[async_trait]
pub trait SetupFindings: Send + Sync + fmt::Debug {
    /// The findings that are open in the project, as its Setup Health page lists them to
    /// `props`: about what they may read, and without those the team dismissed.
    async fn open_findings(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Vec<Value>, DbError>;
}
