//! The runs OneUptime AI works about a security case: its triage, and each look while OneUptime
//! AI works it. The queue's worker hands a run here once it has claimed it.

use crate::security_case_ai_response::{stop_working, HandOffRequest};
use crate::security_case_ai_triage;
use chrono::Utc;
use ou_ai::security_case_runs::{SecurityCaseAttempt, SecurityCaseRun, SecurityCaseRunKind};
use ou_ai::QueuedRunServices;
use ou_workers::ExecutorDeps;
use serde_json::json;

/// What such a run works with.
#[derive(Debug, Clone)]
pub struct CaseRunServices {
    /// The model, its tools and its limits.
    pub runs: QueuedRunServices,
    /// The server's stores, its records' service and the name it goes by.
    pub deps: ExecutorDeps,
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
        SecurityCaseRunKind::Look => ("look", look(services, run).await),
    };
    if let Err(error) = worked {
        tracing::warn!(
            run_id = %run.run_id,
            case_id = %run.security_case_id,
            "AI: a security case's {what} failed: {error}"
        );
    }
}

/// A look at a case OneUptime AI works. None of the steps left on a case is one it takes, so its
/// work on the case ends here: people get the case, saying so, and no further look follows.
async fn look(services: &CaseRunServices, run: SecurityCaseRun) -> Result<(), String> {
    let deps = &services.deps;
    let attempt = SecurityCaseAttempt::begin(&services.runs, run).await?;
    let ended = async {
        stop_working(&HandOffRequest {
            pool: &deps.pool,
            service: &deps.service,
            project_id: run.project_id,
            case_id: run.security_case_id,
            reason: "OnlyPeopleCanDo",
            by_user_id: None,
            ai_name: &ai_name(deps).await,
            now: Utc::now(),
        })
        .await?;
        let mut connection = deps
            .pool
            .acquire()
            .await
            .map_err(|error| error.to_string())?;
        let completed = attempt.complete(&mut connection, None, Utc::now()).await;
        completed.map_err(|error| error.to_string())
    };
    match ended.await {
        Ok(true) => {
            let message = "Handed the case to people: what is left on it is theirs to do.";
            attempt.finish(json!({ "message": message })).await;
            Ok(())
        }
        Ok(false) => Err(SecurityCaseAttempt::superseded()),
        Err(error) => {
            let error = format!("OneUptime AI could not finish its look at the case: {error}");
            Err(attempt.fail(error, false).await)
        }
    }
}
