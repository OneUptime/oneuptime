//! What the failing CI of a commit on GitHub said (Node's `GitHubUtil.getFailingCheckDetails`):
//! the check runs that failed with what they report and the lines they point at, and - where
//! the installation lets its App read Actions - the ends of the failed jobs' logs.
//!
//! What is read is what GitHub answered, credentials and all that a build printed included: it
//! is for `ou_ai`'s CI repair, which hides what must be hidden before it keeps any of it.
//!
//! An installation that has not accepted the App's Actions permission is refused a token with
//! it (GitHub answers 422): its checks are read without their logs.

use std::time::Duration;

use serde_json::Value;

use super::conversation::ConversationRepository;
use super::pull_request_sync::CHECK_RUNS_READ_PERMISSIONS;
use super::{encode, GitHubApp, GitHubAppError};

/// The permissions a commit's failing checks and the logs of their jobs are read with.
pub const FAILING_CHECKS_READ_PERMISSIONS: &[(&str, &str)] = &[
    ("checks", "read"),
    ("actions", "read"),
    ("metadata", "read"),
];

/// The conclusions a change of the code can mend (`REPAIRABLE_CHECK_RUN_CONCLUSIONS`): a check
/// that was cancelled, skipped or superseded says nothing about the code.
const REPAIRABLE_CONCLUSIONS: [&str; 3] = ["failure", "timed_out", "startup_failure"];

/// How many failing checks of a commit are read (`MAX_FAILING_CHECKS_TO_INSPECT`).
const MAX_CHECKS: usize = 5;

/// How many of the lines a check points at are (`MAX_ANNOTATIONS_PER_CHECK`).
const MAX_ANNOTATIONS: usize = 20;

/// How many failed jobs of a workflow run are (`MAX_FAILING_ACTIONS_JOBS`).
const MAX_JOBS: usize = 3;

/// How many of a job's failed steps are named.
const MAX_FAILED_STEPS: usize = 10;

/// The longest log read (`MAX_ACTIONS_JOB_LOG_BYTES`): a longer one is left unread.
const MAX_LOG_BYTES: usize = 2 * 1024 * 1024;

/// How long one read may take (`ACTIONS_LOG_TIMEOUT_MS`).
const READ_TIMEOUT: Duration = Duration::from_secs(15);

/// A line a failing check points at (`GitHubCheckRunAnnotation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckAnnotation {
    /// The file, or nothing.
    pub path: String,
    /// The line.
    pub start_line: i64,
    /// `failure`, `warning` or `notice`.
    pub level: String,
    /// What is said of it.
    pub message: String,
    /// Its title, when it has one.
    pub title: Option<String>,
}

/// A failing check run (`GitHubFailingCheckDetail`), as GitHub answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingCheck {
    /// Its id, which is its job's when GitHub Actions ran it.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub conclusion: String,
    /// The commit it ran on.
    pub head_sha: Option<String>,
    /// The title of what it reports.
    pub output_title: Option<String>,
    /// The summary of it.
    pub output_summary: Option<String>,
    /// The text of it.
    pub output_text: Option<String>,
    /// The lines it points at.
    pub annotations: Vec<CheckAnnotation>,
    /// Its job's log, when it can be read.
    pub log: Option<String>,
}

/// A failed job of a workflow run (`GitHubFailingJobLog`), as GitHub answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingJob {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub conclusion: String,
    /// The steps that failed.
    pub failed_steps: Vec<String>,
    /// Its log, when it can be read.
    pub log: Option<String>,
}

/// What failed on a commit (`GitHubFailingChecksReport`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FailingChecks {
    /// The failed jobs of the workflow run asked for.
    pub jobs: Vec<FailingJob>,
    /// The failing check runs.
    pub checks: Vec<FailingCheck>,
}

impl FailingChecks {
    /// The commit the checks ran on.
    pub fn head_sha(&self) -> Option<&str> {
        self.checks
            .iter()
            .find_map(|check| check.head_sha.as_deref())
    }
}

/// Which checks of a repository are asked for.
#[derive(Debug, Clone, Copy)]
pub struct FailingChecksAsk<'a> {
    /// The repository, and the installation it is read through.
    pub repository: ConversationRepository<'a>,
    /// The commit, or the branch whose head it is.
    pub git_ref: &'a str,
    /// The workflow run whose failed jobs are read first.
    pub workflow_run_id: Option<i64>,
    /// The App whose own checks are left out: OneUptime's.
    pub except_app_slug: Option<&'a str>,
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn id_of(value: &Value) -> Option<i64> {
    value.get("id").and_then(Value::as_i64).filter(|id| *id > 0)
}

/// How a check run, a job or a step ended, when a change of the code can mend it.
fn repairable_conclusion(value: &Value) -> Option<String> {
    let conclusion = value.get("conclusion")?.as_str()?.to_lowercase();
    REPAIRABLE_CONCLUSIONS
        .contains(&conclusion.as_str())
        .then_some(conclusion)
}

/// The failing check runs of GitHub's list, but those of the App named `except_app_slug`
/// (`extractFailingCheckRuns`).
pub fn read_failing_checks(
    check_runs: &[Value],
    except_app_slug: Option<&str>,
) -> Vec<FailingCheck> {
    let except = except_app_slug
        .map(str::trim)
        .filter(|slug| !slug.is_empty());
    check_runs
        .iter()
        .filter(|run| run.get("status").and_then(Value::as_str) == Some("completed"))
        .filter(|run| {
            let app = run.pointer("/app/slug").and_then(Value::as_str);
            !matches!((app, except), (Some(app), Some(except)) if app.trim().eq_ignore_ascii_case(except))
        })
        .filter_map(|run| {
            let conclusion = repairable_conclusion(run)?;
            let id = id_of(run)?;
            let output = run.get("output").unwrap_or(&Value::Null);
            let owned = |key: &str| text_of(output, key).map(str::to_string);
            Some(FailingCheck {
                id,
                name: text_of(run, "name")
                    .map_or_else(|| format!("Check #{id}"), str::to_string),
                conclusion,
                head_sha: text_of(run, "head_sha").map(str::to_string),
                output_title: owned("title"),
                output_summary: owned("summary"),
                output_text: owned("text"),
                annotations: Vec::new(),
                log: None,
            })
        })
        .take(MAX_CHECKS)
        .collect()
}

fn read_annotations(answer: &Value) -> Vec<CheckAnnotation> {
    answer
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|annotation| {
            Some(CheckAnnotation {
                path: text_of(annotation, "path").unwrap_or_default().to_string(),
                start_line: annotation
                    .get("start_line")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                level: text_of(annotation, "annotation_level")
                    .unwrap_or("failure")
                    .to_string(),
                message: text_of(annotation, "message")?.to_string(),
                title: text_of(annotation, "title").map(str::to_string),
            })
        })
        .take(MAX_ANNOTATIONS)
        .collect()
}

fn read_failing_jobs(answer: &Value) -> Vec<FailingJob> {
    answer
        .get("jobs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|job| job.get("status").and_then(Value::as_str) == Some("completed"))
        .filter_map(|job| {
            let conclusion = repairable_conclusion(job)?;
            let id = id_of(job)?;
            Some(FailingJob {
                id,
                name: text_of(job, "name").map_or_else(|| format!("Job #{id}"), str::to_string),
                conclusion,
                failed_steps: job
                    .get("steps")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|step| repairable_conclusion(step).is_some())
                    .filter_map(|step| text_of(step, "name"))
                    .take(MAX_FAILED_STEPS)
                    .map(str::to_string)
                    .collect(),
                log: None,
            })
        })
        .take(MAX_JOBS)
        .collect()
}

/// Whether a job's log may be fetched from `location`, where GitHub redirects for it
/// (`isAllowedActionsLogRedirectUrl`): a signed address of GitHub's own or of Azure's blob
/// storage, over HTTPS. Elsewhere only the API's own server, `api_base`, is (a GitHub
/// Enterprise Server's).
pub fn is_log_address(location: &str, api_base: &str) -> bool {
    let Ok(location) = reqwest::Url::parse(location) else {
        return false;
    };
    if !location.username().is_empty() || location.password().is_some() {
        return false;
    }
    if reqwest::Url::parse(api_base).is_ok_and(|api| api.origin() == location.origin()) {
        return true;
    }
    let host = location.host_str().unwrap_or_default().to_ascii_lowercase();
    location.scheme() == "https"
        && (host == "github.com"
            || [
                ".github.com",
                ".githubusercontent.com",
                ".blob.core.windows.net",
            ]
            .iter()
            .any(|suffix| host.ends_with(suffix)))
}

/// The text of `response`, unless it is longer than a log that is read.
async fn read_text(mut response: reqwest::Response) -> Option<String> {
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_LOG_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(String::from_utf8_lossy(&body).into_owned()).filter(|text| !text.is_empty())
}

/// A repository's failing checks, with a token for them.
struct ChecksReader<'a> {
    app: &'a GitHubApp,
    token: String,
    repository_url: String,
    /// The client a job's log is fetched with: it follows no redirect by itself, as the App's
    /// token goes to no other server. None where the App may not read Actions.
    logs: Option<reqwest::Client>,
}

impl ChecksReader<'_> {
    async fn get(&self, path: &str) -> Option<Value> {
        let request = self
            .app
            .http()
            .ok()?
            .get(format!("{}{path}", self.repository_url))
            .timeout(READ_TIMEOUT)
            .bearer_auth(&self.token);
        match self
            .app
            .send(
                request,
                "OneUptime asked GitHub for its failing checks, and",
            )
            .await
        {
            Ok(answer) if answer.is_success() => Some(answer.body),
            Ok(answer) => {
                tracing::debug!(status = answer.status, "GitHub did not answer {path}");
                None
            }
            Err(error) => {
                tracing::debug!("GitHub did not answer {path}: {error}");
                None
            }
        }
    }

    /// A job's whole log (`getActionsJobLogTailWithToken`): GitHub answers where it is, for a
    /// few minutes, and it is fetched from there without the App's token.
    async fn job_log(&self, job_id: i64) -> Option<String> {
        let logs = self.logs.as_ref()?;
        let answer = logs
            .get(format!(
                "{}/actions/jobs/{job_id}/logs",
                self.repository_url
            ))
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", super::GITHUB_API_VERSION)
            .send()
            .await
            .ok()?;
        if answer.status().is_success() {
            return read_text(answer).await;
        }
        if !answer.status().is_redirection() {
            return None;
        }
        let location = answer
            .headers()
            .get(reqwest::header::LOCATION)?
            .to_str()
            .ok()?;
        if !is_log_address(location, &self.app.api_base) {
            tracing::debug!("GitHub sent a job's log to an address it is not fetched from");
            return None;
        }
        let log = logs
            .get(location)
            .header("Accept", "text/plain")
            .send()
            .await
            .ok()?;
        match log.status().is_success() {
            true => read_text(log).await,
            false => None,
        }
    }
}

impl GitHubApp {
    /// What failed on a commit (`getFailingCheckDetails`): the failed jobs of the workflow run
    /// asked for, and the failing check runs with the lines they point at and their jobs' logs.
    /// What GitHub does not answer is left out.
    pub async fn failing_checks(
        &self,
        ask: FailingChecksAsk<'_>,
    ) -> Result<FailingChecks, GitHubAppError> {
        let repository = ask.repository;
        let token = |permissions: &'static [(&'static str, &'static str)]| {
            self.repository_token(
                repository.installation_id,
                repository.organization_name,
                repository.repository_name,
                permissions,
            )
        };
        let (token, reads_logs) = match token(FAILING_CHECKS_READ_PERMISSIONS).await {
            Ok(token) => (token, true),
            Err(error @ (GitHubAppError::InstallationNotFound | GitHubAppError::Key(_))) => {
                return Err(error)
            }
            Err(GitHubAppError::Failed(_)) => (token(CHECK_RUNS_READ_PERMISSIONS).await?, false),
        };
        let logs = reads_logs
            .then(|| {
                ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .timeout(READ_TIMEOUT)
                    .user_agent("OneUptime-GitHub-App")
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()
            })
            .flatten();
        let reader = ChecksReader {
            app: self,
            token,
            repository_url: format!(
                "{}/repos/{}/{}",
                self.api_base,
                encode(repository.organization_name),
                encode(repository.repository_name)
            ),
            logs,
        };

        let mut jobs = match ask.workflow_run_id.filter(|id| reads_logs && *id > 0) {
            Some(run_id) => reader
                .get(&format!("/actions/runs/{run_id}/jobs?per_page=50"))
                .await
                .map(|answer| read_failing_jobs(&answer))
                .unwrap_or_default(),
            None => Vec::new(),
        };
        for job in &mut jobs {
            job.log = reader.job_log(job.id).await;
        }

        let mut checks = reader
            .get(&format!(
                "/commits/{}/check-runs?per_page=100",
                encode(ask.git_ref)
            ))
            .await
            .and_then(|answer| answer.get("check_runs").and_then(Value::as_array).cloned())
            .map(|runs| read_failing_checks(&runs, ask.except_app_slug))
            .unwrap_or_default();
        for check in &mut checks {
            check.annotations = reader
                .get(&format!(
                    "/check-runs/{}/annotations?per_page={MAX_ANNOTATIONS}",
                    check.id
                ))
                .await
                .map(|answer| read_annotations(&answer))
                .unwrap_or_default();
            // A job read already is not read twice.
            if !jobs.iter().any(|job| job.id == check.id) {
                check.log = reader.job_log(check.id).await;
            }
        }
        Ok(FailingChecks { jobs, checks })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_checks_a_change_can_mend_are_read_and_never_oneuptimes_own() {
        let run = |id: i64, conclusion: &str, app: &str| {
            json!({ "id": id, "name": format!("check {id}"), "status": "completed",
                    "conclusion": conclusion, "app": { "slug": app }, "head_sha": "abc" })
        };
        let mut running = run(9, "failure", "ci");
        running["status"] = json!("in_progress");
        let checks = read_failing_checks(
            &[
                run(1, "success", "ci"),
                run(2, "cancelled", "ci"),
                run(3, "Failure", "OneUptime-AI"),
                run(4, "TIMED_OUT", "ci"),
                running,
                run(0, "failure", "ci"),
                json!({ "id": 5, "status": "completed", "conclusion": "failure",
                        "output": { "title": " Lint ", "summary": "  ", "text": "2 problems" } }),
            ],
            Some("oneuptime-ai"),
        );
        assert_eq!(
            checks.iter().map(|check| check.id).collect::<Vec<_>>(),
            vec![4, 5]
        );
        assert_eq!(checks[0].conclusion, "timed_out");
        assert_eq!(checks[1].name, "Check #5");
        assert_eq!(checks[1].output_title.as_deref(), Some("Lint"));
        assert_eq!(checks[1].output_summary, None);
        assert_eq!(checks[1].output_text.as_deref(), Some("2 problems"));
        let many: Vec<Value> = (1..=9).map(|id| run(id, "failure", "ci")).collect();
        assert_eq!(read_failing_checks(&many, None).len(), MAX_CHECKS);
    }

    #[test]
    fn a_log_is_fetched_from_github_and_its_storage_alone() {
        let api = "https://api.github.com";
        for (address, allowed) in [
            ("https://github.com/a/b", true),
            (
                "https://pipelines.actions.githubusercontent.com/x?sig=1",
                true,
            ),
            (
                "https://productionresults.blob.core.windows.net/logs?se=1",
                true,
            ),
            ("http://productionresults.blob.core.windows.net/logs", false),
            ("https://evilgithub.com/x", false),
            ("https://github.com.evil.test/x", false),
            ("https://user@github.com/x", false),
            ("https://169.254.169.254/latest", false),
            ("/relative", false),
        ] {
            assert_eq!(is_log_address(address, api), allowed, "{address}");
        }
        // A GitHub Enterprise Server keeps its logs itself.
        let server = "https://github.acme.test/api/v3";
        assert!(is_log_address(
            "https://github.acme.test/_services/x",
            server
        ));
        assert!(!is_log_address("https://github.acme.test:8443/x", server));
    }
}
