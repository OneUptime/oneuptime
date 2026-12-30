//! What the failing CI of a pull (or merge) request said (Node's
//! `GitLabApi.getFailingPipelineReport` and `ForgejoApi.getFailingStatuses`): on GitLab, the
//! failed jobs of its head pipeline with their logs; on Forgejo and Gitea, the commit statuses
//! that failed, with what each says.
//!
//! What is read is what the server answered, with the connection's own token cut out of it and
//! nothing else: it is for `ou_ai`'s CI repair, which hides what must be hidden before it
//! keeps any of it.

use serde_json::Value;

use super::address::encode_path;
use super::forgejo::{repository_path, ForgejoApi};
use super::gitlab::{project_path, GitLabApi, GITLAB_PAGE_SIZE};
use super::http::CodeHostHttpError;
use super::types::{positive_integer, read_string};

/// How many failed jobs of a pipeline are read (`MAX_GITLAB_FAILING_JOBS`).
const MAX_JOBS: usize = 3;

/// How many failed statuses of a commit are.
const MAX_STATUSES: usize = 5;

/// A failed job, or a commit's failed status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFailingCheck {
    /// Its name.
    pub name: String,
    /// What the server says of it, a line each: its stage, its status, why it failed.
    pub facts: Vec<(&'static str, String)>,
    /// The job's log, when it can be read.
    pub log: Option<String>,
}

/// What failed on a pull request's head (`GitLabFailingPipelineReport`,
/// `ForgejoFailingStatusReport`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFailingCi {
    /// The commit it failed on.
    pub head_sha: Option<String>,
    /// What failed.
    pub checks: Vec<HostFailingCheck>,
}

/// The failed jobs of GitLab's list that a pipeline does not allow to fail.
fn failed_jobs(jobs: &[Value]) -> Vec<(i64, HostFailingCheck)> {
    jobs.iter()
        .filter(|job| read_string(job.get("status")).eq_ignore_ascii_case("failed"))
        .filter(|job| job.get("allow_failure") != Some(&Value::Bool(true)))
        .filter_map(|job| {
            let id = positive_integer(job.get("id"))?;
            let text = |key: &str, other: &str| {
                Some(read_string(job.get(key)).trim().to_string())
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| other.to_string())
            };
            let mut facts = vec![
                ("Stage", text("stage", "test")),
                ("Status", "failed".to_string()),
            ];
            let reason = text("failure_reason", "");
            if !reason.is_empty() {
                facts.push(("Failure reason", reason));
            }
            Some((
                id,
                HostFailingCheck {
                    name: text("name", &format!("Job #{id}")),
                    facts,
                    log: None,
                },
            ))
        })
        .take(MAX_JOBS)
        .collect()
}

impl GitLabApi {
    /// What failed in a merge request's head pipeline, with each failed job's log: nothing,
    /// while the pipeline has not failed.
    pub async fn failing_pipeline(
        &self,
        project: &str,
        iid: i64,
    ) -> Result<HostFailingCi, CodeHostHttpError> {
        let project = project_path(project);
        let answer = self
            .client()
            .get_json(&format!("{project}/merge_requests/{iid}"), Vec::new())
            .await?;
        let merge_request = answer.json.unwrap_or(Value::Null);
        let pipeline = merge_request.get("head_pipeline").unwrap_or(&Value::Null);
        let head_sha = [pipeline.get("sha"), merge_request.get("sha")]
            .into_iter()
            .map(read_string)
            .find(|sha| !sha.is_empty());
        let pipeline_id = positive_integer(pipeline.get("id"))
            .filter(|_| read_string(pipeline.get("status")).eq_ignore_ascii_case("failed"));
        let Some(pipeline_id) = pipeline_id else {
            return Ok(HostFailingCi {
                head_sha,
                checks: Vec::new(),
            });
        };
        let answer = self
            .client()
            .get_json(
                &format!("{project}/pipelines/{pipeline_id}/jobs"),
                vec![("per_page", Some(GITLAB_PAGE_SIZE.into()))],
            )
            .await?;
        let jobs = answer.json.unwrap_or(Value::Null);
        let mut checks = Vec::new();
        for (id, mut check) in failed_jobs(jobs.as_array().map_or(&[], Vec::as_slice)) {
            // An erased log, or a token that may not read it, still leaves the job's name and
            // why it failed. The log keeps its lines: Node's `getJobLogTail` cleaned it as a
            // message, one line of its first 300 characters, so the tail a repair was told was
            // the start of the job's setup, not where it failed.
            check.log = self
                .client()
                .get_text(&format!("{project}/jobs/{id}/trace"))
                .await
                .ok()
                .map(|answer| self.client().without_secrets(&answer.text))
                .filter(|log| !log.trim().is_empty());
            checks.push(check);
        }
        Ok(HostFailingCi { head_sha, checks })
    }
}

/// The failed statuses of a commit, as Forgejo lists them.
fn failed_statuses(statuses: &[Value]) -> Vec<HostFailingCheck> {
    statuses
        .iter()
        .filter_map(|status| {
            let state = [status.get("status"), status.get("state")]
                .into_iter()
                .flatten()
                .find(|state| !state.is_null());
            let state = read_string(state).to_lowercase();
            if state != "error" && state != "failure" {
                return None;
            }
            let text = |key: &str| {
                Some(read_string(status.get(key)).trim().to_string())
                    .filter(|text| !text.is_empty())
            };
            let mut facts = vec![("State", state)];
            facts.extend(text("description").map(|description| ("Description", description)));
            Some(HostFailingCheck {
                name: text("context").unwrap_or_else(|| "CI check".to_string()),
                facts,
                log: None,
            })
        })
        .take(MAX_STATUSES)
        .collect()
}

impl ForgejoApi {
    /// The statuses that failed on the commit `reference` names - what Forgejo Actions,
    /// Woodpecker and Drone report.
    pub async fn failing_statuses(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
    ) -> Result<HostFailingCi, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!(
                    "{}/commits/{}/status",
                    repository_path(owner, name),
                    encode_path(reference)
                ),
                Vec::new(),
            )
            .await?;
        let combined = answer.json.unwrap_or(Value::Null);
        let statuses = combined.get("statuses").and_then(Value::as_array);
        Ok(HostFailingCi {
            head_sha: Some(read_string(combined.get("sha"))).filter(|sha| !sha.is_empty()),
            checks: failed_statuses(statuses.map_or(&[], Vec::as_slice)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_job_that_may_fail_or_did_not_is_left_out() {
        let jobs = failed_jobs(&[
            json!({ "id": 1, "name": "lint", "stage": "check", "status": "success" }),
            json!({ "id": 2, "name": "canary", "status": "failed", "allow_failure": true }),
            json!({ "id": 3, "name": "unit", "stage": "test", "status": "Failed", "failure_reason": "script_failure" }),
            json!({ "id": 4, "status": "failed" }),
            json!({ "name": "no id", "status": "failed" }),
        ]);
        assert_eq!(
            jobs,
            vec![
                (
                    3,
                    HostFailingCheck {
                        name: "unit".to_string(),
                        facts: vec![
                            ("Stage", "test".to_string()),
                            ("Status", "failed".to_string()),
                            ("Failure reason", "script_failure".to_string()),
                        ],
                        log: None,
                    }
                ),
                (
                    4,
                    HostFailingCheck {
                        name: "Job #4".to_string(),
                        facts: vec![
                            ("Stage", "test".to_string()),
                            ("Status", "failed".to_string()),
                        ],
                        log: None,
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_commits_failed_statuses_say_what_they_say() {
        let statuses = failed_statuses(&[
            json!({ "status": "success", "context": "lint" }),
            json!({ "status": "failure", "context": "unit", "description": "2 tests failed" }),
            json!({ "status": null, "state": "ERROR" }),
            json!({ "status": "pending", "state": "failure", "context": "deploy" }),
        ]);
        assert_eq!(
            statuses,
            vec![
                HostFailingCheck {
                    name: "unit".to_string(),
                    facts: vec![
                        ("State", "failure".to_string()),
                        ("Description", "2 tests failed".to_string()),
                    ],
                    log: None,
                },
                HostFailingCheck {
                    name: "CI check".to_string(),
                    facts: vec![("State", "error".to_string())],
                    log: None,
                },
            ]
        );
        let many: Vec<Value> = (0..9).map(|_| json!({ "status": "error" })).collect();
        assert_eq!(failed_statuses(&many).len(), MAX_STATUSES);
    }
}
