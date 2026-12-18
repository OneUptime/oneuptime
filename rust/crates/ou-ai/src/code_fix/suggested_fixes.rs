//! What the fixes OneUptime AI offers outside Code read - the fix pull request of an
//! incident's or alert's investigation ([`super::fix_from_incident`]), a trace's performance
//! fix ([`super::fix_performance`]) and a profile's slow function ([`super::profile_fix`]) - and
//! start when a person asks: Code's gate, the repositories a person may use in Code, Code's
//! runs, the traces and profiles a person may read, and the repositories a fix's facts resolve
//! to.

use std::fmt;
use std::sync::Arc;

use ou_db_pg::PgService;
use sqlx::PgPool;
use uuid::Uuid;

use super::start_gate::StartGate;
use crate::code_task::readiness::CodeFixReadiness;
use crate::code_task::reads::Runs;
use crate::code_task::telemetry::TelemetryReads;
use crate::code_task::CodeTaskApiState;
use crate::policy_gateway::PolicyGateway;
use crate::production_review::scope::ProductionReviewScope;

/// What the offered fixes read: Code's state, the readiness checks that resolve a fix's
/// repository, and the policy gateway a fix is asked of before it starts.
#[derive(Clone)]
pub struct SuggestedFixes {
    code: Arc<CodeTaskApiState>,
    readiness: Arc<CodeFixReadiness>,
    policy: Arc<PolicyGateway>,
}

/// Nothing of the stores is printed.
impl fmt::Debug for SuggestedFixes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuggestedFixes")
            .field("readiness", &self.readiness)
            .finish_non_exhaustive()
    }
}

impl SuggestedFixes {
    /// The fixes read through Code's `code` state, their repositories resolved by `readiness`,
    /// each asked of the policy gateway (one for these fixes, keeping their decisions).
    pub fn new(code: Arc<CodeTaskApiState>, readiness: Arc<CodeFixReadiness>) -> Self {
        let scope = Arc::new(ProductionReviewScope::new(Arc::new(code.telemetry_scope())));
        let policy =
            Arc::new(PolicyGateway::new(code.pool().clone()).with_production_review_scope(scope));
        Self {
            code,
            readiness,
            policy,
        }
    }

    /// The records, written through the model service.
    pub(crate) fn db(&self) -> &PgService {
        self.code.db()
    }

    /// The statements Node writes by hand run on it.
    pub(crate) fn pool(&self) -> &PgPool {
        self.code.pool()
    }

    /// Code's gate and the repositories a person may use, asked of a fix.
    pub(crate) fn start_gate(&self) -> StartGate<'_> {
        StartGate {
            db: self.code.db(),
            gate: self.code.gate(),
            readiness: &self.readiness,
            policy: &self.policy,
        }
    }

    /// What reads a trace's spans as a person may read them; none on a server that reads no
    /// telemetry for Code.
    pub(crate) fn telemetry(&self) -> Option<&Arc<dyn TelemetryReads>> {
        self.code.telemetry()
    }

    /// The readiness checks, which resolve a fix's repository by its stack trace too.
    pub(crate) fn readiness(&self) -> &CodeFixReadiness {
        &self.readiness
    }

    /// Code's own state: its repositories, its gate, and the tasks it starts.
    pub(crate) fn code(&self) -> &CodeTaskApiState {
        &self.code
    }

    /// Code's runs of `project_id`.
    pub(crate) fn runs(&self, project_id: Uuid) -> Runs<'_> {
        Runs {
            pool: self.code.pool(),
            project_id,
        }
    }
}
