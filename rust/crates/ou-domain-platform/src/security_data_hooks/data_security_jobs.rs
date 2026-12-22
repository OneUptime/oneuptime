//! Data Security's work a hook queues on the worker queue, as Node's
//! `Server/Utils/DataSecurity/DataSecurityJobs.ts` queues it: one job per project, keyed by
//! what it is about, so a person saving five settings in a row queues one evaluation. Queueing
//! is best effort and never fails what queues it: the schedules reach every project anyway.

use super::common::{enqueue, worker_job};
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;

/// The job that evaluates a project's stores again: sensitivity, checks, issues, risk
/// (`DATA_SECURITY_EVALUATE_PROJECT_JOB`).
pub const DATA_SECURITY_EVALUATE_PROJECT_JOB: &str = "DataSecurity:EvaluateProject";

/// The job that has OneUptime AI look at what the project's decisions say of its scans
/// (`DATA_SECURITY_TUNE_SCANS_JOB`).
pub const DATA_SECURITY_TUNE_SCANS_JOB: &str = "DataSecurity:TuneScans";

/// How long the scans' tuning waits after a finding is marked not sensitive: a person marks
/// several in a row, and one look over all of them proposes what they say of the scans
/// (`TUNE_SCANS_DELAY_IN_MS`).
pub const TUNE_SCANS_DELAY: Duration = Duration::from_secs(3 * 60);

/// The key a project's evaluation is queued under (`evaluationOf`).
pub fn evaluation_key(project_id: &str) -> String {
    format!("data-security-evaluate-{project_id}")
}

/// The key a project's scan tuning is queued under (`queueDataSecurityScanTuning`).
pub fn scan_tuning_key(project_id: &str) -> String {
    format!("data-security-tune-scans-{project_id}")
}

/// Queues the evaluation of `project_id`'s stores on the worker queue in `postgres`; whether it
/// was queued, or waits already (`queueDataSecurityEvaluation`).
pub async fn queue_data_security_evaluation(postgres: Option<&PgPool>, project_id: &str) -> bool {
    let job = worker_job(
        DATA_SECURITY_EVALUATE_PROJECT_JOB,
        json!({ "projectId": project_id }),
        Duration::ZERO,
        Some(evaluation_key(project_id)),
    );
    let what = format!("DataSecurity: could not queue the evaluation of project {project_id}:");
    enqueue(postgres, &job, &what).await
}

/// Queues one evaluation for each project `project_ids` names, however many times it names it
/// (the services' `queueEvaluations`).
pub async fn queue_data_security_evaluations<'a>(
    postgres: Option<&PgPool>,
    project_ids: impl IntoIterator<Item = &'a str>,
) {
    for project_id in distinct(project_ids) {
        queue_data_security_evaluation(postgres, project_id).await;
    }
}

/// Queues OneUptime AI's tuning of `project_id`'s scans, a few minutes on
/// (`queueDataSecurityScanTuning`).
pub async fn queue_data_security_scan_tuning(postgres: Option<&PgPool>, project_id: &str) -> bool {
    let job = worker_job(
        DATA_SECURITY_TUNE_SCANS_JOB,
        json!({ "projectId": project_id }),
        TUNE_SCANS_DELAY,
        Some(scan_tuning_key(project_id)),
    );
    let what = format!(
        "DataSecurity: could not queue OneUptime AI's tuning of the scans of project {project_id}:"
    );
    enqueue(postgres, &job, &what).await
}

/// `ids`, each once, in the order first named; the same id in another case is the same id, as
/// PostgreSQL writes a uuid lower-case.
pub(crate) fn distinct<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.to_ascii_lowercase()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_named_once_whatever_the_case_of_its_id() {
        assert_eq!(
            distinct(["a-1", "b-2", "A-1", "b-2", "c-3"]),
            vec!["a-1", "b-2", "c-3"]
        );
        assert!(distinct(Vec::<&str>::new()).is_empty());
    }

    #[test]
    fn the_jobs_are_keyed_as_node_keys_them() {
        assert_eq!(evaluation_key("p"), "data-security-evaluate-p");
        assert_eq!(scan_tuning_key("p"), "data-security-tune-scans-p");
        assert_eq!(TUNE_SCANS_DELAY, Duration::from_secs(180));
    }
}
