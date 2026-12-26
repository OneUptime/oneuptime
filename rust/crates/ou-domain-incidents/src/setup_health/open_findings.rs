//! A project's open findings for Home's checklist ([`SetupFindings`]), as the Setup Health page
//! lists them to the same person: kept the same minute, so that the two say the same.

use super::service::answer_for_caller;
use crate::state::IncidentsDomainState;
use async_trait::async_trait;
use ou_db_pg::{DbError, InteractionProps};
use ou_notifications::setup_findings::SetupFindings;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// [`SetupFindings`] of the projects of `state`.
#[derive(Debug, Clone)]
pub struct DomainSetupFindings {
    state: Arc<IncidentsDomainState>,
}

impl DomainSetupFindings {
    pub fn new(state: Arc<IncidentsDomainState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl SetupFindings for DomainSetupFindings {
    async fn open_findings(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Vec<Value>, DbError> {
        let answer = answer_for_caller(&self.state, project_id, props, false)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        answer
            .findings
            .iter()
            .map(|finding| {
                serde_json::to_value(finding).map_err(|error| DbError::Database(error.to_string()))
            })
            .collect()
    }
}
