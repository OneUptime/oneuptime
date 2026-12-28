//! The runs OneUptime AI works about a security case: its triage, and each look while OneUptime
//! AI works it. The queue's worker hands a run here once it has claimed it, and the playbook engine
//! says here that a step OneUptime AI started has ended.

use crate::security_case_ai_look;
use crate::security_case_ai_response::nudge_ai_look_now;
use crate::security_case_ai_triage;
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::security_case_runs::{SecurityCaseRun, SecurityCaseRunKind};
use ou_ai::QueuedRunServices;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// What such a run works with.
#[derive(Debug, Clone)]
pub struct CaseRunServices {
    /// The model, its tools and its limits.
    pub runs: QueuedRunServices,
    /// The server's stores, its records' service and the name it goes by.
    pub deps: ExecutorDeps,
    /// The playbook engine, which takes the steps that change something.
    pub starter: Arc<dyn AiStepStarter>,
}

/// One step OneUptime AI has the playbook engine take on a case.
#[derive(Debug, Clone)]
pub struct AiStep {
    /// The id its run gets: the case's log names the run before it is there, so a look that is cut
    /// short finds it.
    pub run_id: Uuid,
    /// The case's project.
    pub project_id: Uuid,
    /// The case.
    pub security_case_id: Uuid,
    /// The step, as a playbook stores one.
    pub step: Value,
    /// What it acts on, as a run stores it; none for a step about the case itself.
    pub targets: Option<Vec<Value>>,
}

/// The playbook engine, which is built on this crate, as OneUptime AI has it take a step.
#[async_trait]
pub trait AiStepStarter: std::fmt::Debug + Send + Sync {
    /// Starts `step`'s run; `Err` says why it was refused.
    async fn start(&self, step: AiStep) -> Result<(), String>;
}

/// The name OneUptime AI goes by on this server.
pub(crate) async fn ai_name(deps: &ExecutorDeps) -> String {
    let product = deps.branding.product_name().await;
    let product = product.filter(|name| !name.trim().is_empty());
    format!("{} AI", product.as_deref().unwrap_or("OneUptime"))
}

/// Works the claimed `run`, whose activity says how it went. It writes and does something for its
/// case only while the run is still its own, so it may be dropped once the run is handed back.
pub async fn run_security_case(services: &CaseRunServices, run: SecurityCaseRun) {
    let (what, worked) = match run.kind {
        SecurityCaseRunKind::Triage => (
            "triage",
            security_case_ai_triage::execute(services, run).await,
        ),
        SecurityCaseRunKind::Look => ("look", security_case_ai_look::execute(services, run).await),
    };
    if let Err(error) = worked {
        tracing::warn!(
            run_id = %run.run_id,
            case_id = %run.security_case_id,
            "AI: a security case's {what} failed: {error}"
        );
    }
}

/// A step OneUptime AI started on the case has ended, or waits for a person now, whichever way it
/// went: OneUptime AI looks at the case again at once, and what follows a close of its own is done.
/// Never fails the engine.
pub async fn ai_step_changed(
    deps: &ExecutorDeps,
    starter: &dyn AiStepStarter,
    project_id: Uuid,
    case_id: Uuid,
) {
    nudge_ai_look_now(&deps.pool, project_id, case_id, Utc::now()).await;
    let followed =
        security_case_ai_look::after_close::follow_up(deps, starter, project_id, case_id);
    if let Err(error) = followed.await {
        tracing::error!(%project_id, %case_id, %error, "OneUptime AI could not do what follows its close of a case");
    }
}
