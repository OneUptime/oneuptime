//! AI SRE - the instrumentation fix of an inconclusive investigation (Node's
//! `InstrumentationTaskTrigger`, the `ImproveInstrumentation` recipe).
//!
//! When an investigation of an incident or an alert ends INCONCLUSIVE - by its structured
//! confidence, never its prose: no tool read anything, or the classification positively said
//! so - the telemetry itself is the bug: the code paths involved were not observable enough to
//! diagnose. While the record's fixing switch ("Fix new incidents automatically", or alerts) is
//! on and the AI rules let it - no rule for the record's kind, or a matching rule with
//! "Telemetry pull requests" on ([`super::automatic_pull_requests`]) - the inconclusive analysis
//! becomes a fix run that the Runner turns into a pull request adding the missing observability,
//! so the next investigation of a similar signal can reach a conclusion. It opens in one of the
//! repositories the rules allow, with the provider they pick, for review: never merged.
//!
//! Called once the analysis is posted. It never fails the investigation: every failure, and
//! every gate that says no, is logged.

use ou_code_host::allowance::to_stored_code_repository_ids;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, PgService};
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;

use super::automatic_pull_requests::AutomaticFixPullRequest;
use super::fix_budget::{budget_refusal, FixLane};
use super::fix_from_incident::{
    automatic_gate, project_switches, resolve_repository, AutoFixDecision, AutoFixGateInput,
    FixSubject,
};
use super::on_its_way::{find_turn_on_its_way, Problem};
use super::subject_run::{enqueue, has_connected_repository, SubjectRun};
use crate::ai_rules::pull_request_rules;

/// `shouldEnqueueInstrumentationTask`: Enable AI, the record's fixing switch and the AI rules'
/// telemetry pull requests, a repository they allow that the agent can open a pull request in,
/// and no instrumentation fix of the record on its way - repeated inconclusive investigations of
/// one record never fan out into duplicate pull requests.
pub fn should_enqueue(input: AutoFixGateInput<'_>) -> AutoFixDecision {
    automatic_gate(
        input,
        AutomaticFixPullRequest::MissingTelemetry,
        CodeFixTaskType::ImproveInstrumentation,
    )
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "an instrumentation fix could not be queued: {error}"
    ))
}

/// `enqueueForInconclusiveInvestigation`: queues the instrumentation fix of an incident or an
/// alert whose investigation ended inconclusive, when the project lets OneUptime AI open it on
/// its own. Never fails: every failure is logged, as a follow-up must not fail the
/// investigation.
pub async fn enqueue_for_inconclusive_investigation(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    subject: FixSubject,
) {
    match enqueue_instrumentation_fix(db, pool, project_id, subject).await {
        Ok(Ok(run_id)) => tracing::info!(
            %project_id,
            %run_id,
            "AI: queued the instrumentation fix of {} {} after an inconclusive investigation.",
            subject.kind.name(),
            subject.id
        ),
        Ok(Err(reason)) => tracing::debug!(
            %project_id,
            "AI: not enqueueing instrumentation task - {reason}."
        ),
        Err(error) => tracing::error!(
            %project_id,
            "AI: failed to enqueue instrumentation task: {error}"
        ),
    }
}

/// The gates, cheapest first, in Node's order: the run, or why none was queued.
async fn enqueue_instrumentation_fix(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    subject: FixSubject,
) -> Result<Result<Uuid, String>, DbError> {
    let entity = subject.entity();
    let project = project_switches(pool, project_id, entity)
        .await
        .map_err(failed)?;
    // The project's switches, before the rules are read and the repositories counted (fixing
    // starts off).
    let switches_only = should_enqueue(AutoFixGateInput {
        project,
        entity: Some(entity),
        rules: None,
        has_connected_repository: true,
        has_fix_on_its_way: false,
    });
    if !switches_only.enqueue {
        return Ok(Err(switches_only.reason));
    }
    // The day's limits of the record's lane: over them is a skip, never an error.
    let mut connection = pool.acquire().await.map_err(failed)?;
    let lane = FixLane::of(subject.incident_id(), subject.alert_id());
    if let Some(reason) = budget_refusal(&mut connection, project_id, lane)
        .await
        .map_err(failed)?
    {
        return Ok(Err(reason));
    }
    // With no rule for the record's kind, any connected repository; with some, only a record a
    // rule with telemetry pull requests on matches, in the repositories those rules name.
    let rules = pull_request_rules(pool, project_id, entity, subject.id).await;
    let with_rules = should_enqueue(AutoFixGateInput {
        project,
        entity: Some(entity),
        rules: Some(rules.as_ref()),
        has_connected_repository: true,
        has_fix_on_its_way: false,
    });
    if !with_rules.enqueue {
        return Ok(Err(with_rules.reason));
    }
    let has_connected =
        has_connected_repository(db, pool, project_id, Some(&with_rules.repositories)).await?;
    let on_its_way = match Problem::of_subject(
        CodeFixTaskType::ImproveInstrumentation,
        subject.incident_id(),
        subject.alert_id(),
    ) {
        Some(problem) => find_turn_on_its_way(&mut connection, project_id, &problem)
            .await
            .map_err(failed)?
            .is_some(),
        None => false,
    };
    drop(connection);
    let decision = should_enqueue(AutoFixGateInput {
        project,
        entity: Some(entity),
        rules: Some(rules.as_ref()),
        has_connected_repository: has_connected,
        has_fix_on_its_way: on_its_way,
    });
    if !decision.enqueue {
        return Ok(Err(decision.reason));
    }
    let mut task_context = Map::new();
    if let Some(ids) = to_stored_code_repository_ids(&decision.repositories) {
        task_context.insert("allowedCodeRepositoryIds".to_string(), json!(ids));
    }
    let code_repository_id = resolve_repository(
        db,
        pool,
        project_id,
        (subject, CodeFixTaskType::ImproveInstrumentation),
        &task_context,
    )
    .await;
    let run_id = enqueue(
        db,
        pool,
        SubjectRun {
            project_id,
            task_type: Some(CodeFixTaskType::ImproveInstrumentation),
            incident_id: subject.incident_id(),
            alert_id: subject.alert_id(),
            user_id: None,
            task_context,
            llm_provider_id: decision.llm_provider_id,
            code_repository_id,
            ..SubjectRun::default()
        },
    )
    .await?;
    Ok(Ok(run_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_rules::{PullRequestRule, PullRequestRules, RuleEntity};
    use crate::code_fix::fix_from_incident::ProjectSwitches;
    use ou_code_host::allowance::EVERY_CODE_REPOSITORY;

    const ON: ProjectSwitches = ProjectSwitches {
        is_ai_on: true,
        is_fixing_on: true,
    };

    fn gate(
        project: Option<ProjectSwitches>,
        rules: Option<Option<&PullRequestRules>>,
        has_connected_repository: bool,
        has_fix_on_its_way: bool,
    ) -> AutoFixDecision {
        should_enqueue(AutoFixGateInput {
            project,
            entity: Some(RuleEntity::Incident),
            rules,
            has_connected_repository,
            has_fix_on_its_way,
        })
    }

    #[test]
    fn an_inconclusive_investigations_fix_follows_fixing_and_the_rules_telemetry_pull_requests() {
        let passed = gate(Some(ON), None, true, false);
        assert!(passed.enqueue, "{}", passed.reason);
        assert_eq!(passed.repositories, EVERY_CODE_REPOSITORY);
        for (project, why) in [
            (None, "project not found"),
            (
                Some(ProjectSwitches {
                    is_ai_on: false,
                    ..ON
                }),
                "AI is disabled for the project",
            ),
        ] {
            let skipped = gate(project, None, true, false);
            assert!(!skipped.enqueue);
            assert_eq!(skipped.reason, why);
        }
        let fixing_off = gate(
            Some(ProjectSwitches {
                is_fixing_on: false,
                ..ON
            }),
            None,
            true,
            false,
        );
        assert!(!fixing_off.enqueue);
        // A matching rule with telemetry pull requests off keeps it closed, whatever it says of
        // fix pull requests.
        let rules = PullRequestRules {
            rules_set_up: true,
            matching_rules: vec![PullRequestRule {
                opens_code_fix_pull_requests: true,
                opens_telemetry_pull_requests: false,
                ..PullRequestRule::default()
            }],
        };
        let closed = gate(Some(ON), Some(Some(&rules)), true, false);
        assert!(!closed.enqueue);
        assert!(
            closed.reason.contains("telemetry pull requests"),
            "{}",
            closed.reason
        );
        assert_eq!(
            gate(Some(ON), None, false, false).reason,
            "project has no connected repository the AI rules allow"
        );
        assert_eq!(
            gate(Some(ON), None, true, true).reason,
            "a non-terminal ImproveInstrumentation run already exists for this subject"
        );
    }
}
