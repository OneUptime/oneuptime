//! The engines Run now applies a rule with ([`RuleRuns`]): the label and owner rules of incidents,
//! alerts, their episodes and scheduled maintenance events.

use async_trait::async_trait;
use ou_db_pg::PgService;
use ou_domain_incidents::rule_run::{rule_of, run_pass, RuleRunPass};
use ou_domain_platform::rule_run::{RuleRunRefusal, RuleRunRequest, RuleRuns};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

/// Runs rules over the records in a PostgreSQL database, saved through its tables' own hooks.
#[derive(Clone)]
pub struct RecordRuleRuns {
    pool: PgPool,
    service: Arc<PgService>,
}

impl RecordRuleRuns {
    /// Over the records in `pool`, written with `service`.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self { pool, service }
    }
}

impl std::fmt::Debug for RecordRuleRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordRuleRuns").finish_non_exhaustive()
    }
}

#[async_trait]
impl RuleRuns for RecordRuleRuns {
    fn runs(&self, rule_type: &str) -> bool {
        rule_of(rule_type).is_some()
    }

    async fn run_pass(&self, request: RuleRunRequest) -> Result<Value, RuleRunRefusal> {
        let rule = rule_of(&request.rule_type).ok_or_else(|| RuleRunRefusal {
            code: ExceptionCode::BadDataException,
            message: "This rule cannot be run.".to_string(),
        })?;
        let pass = RuleRunPass {
            rule,
            rule_id: request.rule_id,
            project_id: request.project_id,
            cursor: request.cursor,
            notify_owners: request.notify_owners,
            props: request.props,
        };
        run_pass(&self.pool, &self.service, &pass)
            .await
            .map(|done| json!(done))
            .map_err(|error| RuleRunRefusal {
                code: error.exception_code(),
                message: error.to_string(),
            })
    }
}
