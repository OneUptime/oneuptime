//! An automatic response decision's job (`Workers/Jobs/SecurityAutomaticResponse/DecideAutomaticResponse.ts`):
//! one decision, written with its detection (`ou_domain_platform`'s case ingest) - the policy's
//! guardrails in order under the project's lock, then what it does: records it in its trial run,
//! or blocks through the playbook engine, as a one-step run of Block the address started here.
//!
//! A decision that could not be made is made again, for about forty minutes; one that could not
//! be made by its last try is left to a person, and its case says so.

use crate::playbook::run_hooks::{start_one_step_run_with, OneStepRunRequest};
use async_trait::async_trait;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgService};
use ou_domain_platform::security_automatic_response::decide::{
    decide, leave_to_a_person, worker_protected_addresses, DecideDeps, DecideJob, NotDecided,
    OneStepBlock, OneStepBlockStarter,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What a job is refused with when it names no decision (`decideAutomaticResponse`).
pub const NO_DECISION_MESSAGE: &str =
    "An automatic response decision names its project, policy, case, detection and address.";

/// How long a decision waits before it asks for the project's lock again.
const NEXT_TURN: Duration = Duration::from_secs(5);

/// The tries that ask again for what a check could not read, about a minute's: an address that is
/// still not known to be safe to block after them is a person's to decide about.
const TRIES_THAT_ASK_AGAIN: i32 = 4;

/// Starts a policy's block as a one-step run of Block the address, through the engine as a
/// person's block from a case is (`SecurityPlaybookRunService.startOneStepRun`).
#[derive(Debug, Clone, Copy)]
pub struct EngineBlockStarter<'a> {
    /// The records' service, the run's hooks and all.
    pub service: &'a PgService,
}

#[async_trait]
impl OneStepBlockStarter for EngineBlockStarter<'_> {
    async fn start(
        &self,
        request: OneStepBlock,
        record: Arc<dyn WritesWithRecord>,
    ) -> Result<Uuid, DbError> {
        let created = start_one_step_run_with(
            self.service,
            &OneStepRunRequest {
                project_id: request.project_id,
                security_case_id: request.security_case_id,
                user_id: None,
                automatic_response_policy_id: Some(request.policy_id),
                policy_name: Some(request.policy_name),
                step: request.step,
                targets: request.targets,
            },
            vec![record],
        )
        .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| {
                DbError::Database("The block's run was started without an id.".to_string())
            })
    }
}

/// The decision a job names: `data` of the queue's envelope, as Node queued it.
pub fn decision_of(ctx: &WorkerJobContext) -> Result<DecideJob, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    DecideJob::read(data).ok_or_else(|| HandlerError::Failed(NO_DECISION_MESSAGE.to_string()))
}

/// Runs one decision (`decideAutomaticResponse`): what it came to, for the job's log.
///
/// # Errors
///
/// The job names no decision, or the decision could not be made; after its last try its case says
/// that a person has to look at the address.
pub async fn run_decision(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<String, HandlerError> {
    let job = decision_of(ctx)?;
    let protected = worker_protected_addresses(deps);
    let starter = EngineBlockStarter {
        service: &deps.service,
    };
    let decided = decide(
        &DecideDeps {
            deps,
            protected: &protected,
            starter: &starter,
            asks_again: ctx.attempt <= TRIES_THAT_ASK_AGAIN && !ctx.is_last_attempt(),
        },
        &job,
    )
    .await;
    let decided = match decided {
        Ok(decided) => decided,
        Err(NotDecided::NotItsTurn) => {
            return Err(HandlerError::NotItsTurn {
                wait: NEXT_TURN,
                reason: "The project's other decisions come first.".to_string(),
            })
        }
        Err(NotDecided::Failed(error)) => {
            if ctx.is_last_attempt() {
                leave_to_a_person(deps, &job, &error).await;
            }
            return Err(HandlerError::Failed(error));
        }
    };
    Ok(match decided {
        Some(decision) => format!(
            "{} {}{}",
            decision.outcome.as_str(),
            decision.address,
            if decision.is_trial_run {
                " (trial run)"
            } else {
                ""
            }
        ),
        None => format!("Nothing to decide about {}", job.address),
    })
}
