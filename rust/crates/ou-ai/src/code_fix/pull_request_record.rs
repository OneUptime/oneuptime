//! HOW A PULL REQUEST A WORKER OPENED ITSELF BECOMES ITS RUN'S ROW (Node's
//! `CodeFixPullRequestRecord`): the row the open pull request cap counts, the pull request
//! sync keeps current, and the run's pages list.
//!
//! A worker that opens a pull (or merge) request itself - on a Git server only its Runner
//! reaches - records it as soon as the host has opened it (`record-pull-request`),
//! retrying a record whose answer it did not get. One that still could not be recorded
//! goes with the run's Completed status (`update-task-status`), which records it here too.
//! So the same pull request can arrive more than once - even while the first record is
//! still being written - and is recorded once: a run that recorded a pull request with this
//! number in this repository already gets that row back, and nothing new
//! ([`AiPipelineStore::record_opened_pull_request`]).
//!
//! Only a repository of the run's project is recorded in, and only one the worker may work in
//! beside its run's own: the row is what the open pull request cap counts, and is taken for one
//! of OneUptime AI's own pull requests of that repository. And only while the run is at work and
//! for a day after it ended, which is time enough to ask again for an answer that did not come.

use chrono::{DateTime, Duration, Utc};
use ou_code_host::reproduction::FixReproductionEvidence;
use ou_db_pg::typed_values::web_address;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::code_fix::pull_request_opener::read_verification_status;
use crate::investigation_report::TERMINAL_RUN_STATUSES;
use crate::store::{
    AiPipelineStore, AiRunRecord, AppendRunEventInput, CodeWorkerKind, PullRequestRecord,
    CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL,
};
use crate::AiError;

/// The most pull requests one Completed report records (`MAX_REPORTED_PULL_REQUESTS`).
pub const MAX_REPORTED_PULL_REQUESTS: usize = 10;

/// The longest title the row keeps (the column is `varchar(100)`).
const MAX_TITLE_LENGTH: usize = 100;

/// The longest description and verification summary the row keeps.
const MAX_TEXT_LENGTH: usize = 500;

/// The largest whole number JavaScript counts exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// For how many hours after its run ended a worker may still record a pull request on it.
const HOURS_TO_RECORD_AFTER_THE_END: i64 = 24;

/// What a worker is told that records a pull request on a run that ended before that.
pub const RUN_ENDED_TOO_LONG_AGO_MESSAGE: &str =
    "This task ended more than a day ago, so no new pull request is recorded for it.";

/// What a record names when its repository is not one of the run's project.
pub const REPOSITORY_NOT_FOUND_MESSAGE: &str = "Code repository not found";

/// A reported pull request's fields (`OpenedPullRequestFields`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedPullRequest {
    /// The repository it was opened in, as the worker named it.
    pub code_repository_id: String,
    /// Its page.
    pub pull_request_url: String,
    /// Its number in the repository.
    pub pull_request_number: Option<i64>,
    /// The host's id for it.
    pub pull_request_id: Option<i64>,
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: Option<String>,
    /// The branch the run pushed.
    pub head_ref_name: Option<String>,
    /// The branch it is to be merged into.
    pub base_ref_name: Option<String>,
    /// How the worker's build and test of the change went, in a word this server knows.
    pub runner_verification_status: Option<String>,
    /// What that verification says.
    pub runner_verification_summary: Option<String>,
    /// Whether a test reproduced the problem before the fix.
    pub reproduction: Option<FixReproductionEvidence>,
}

/// A string the worker sent, as it sent it (`readText`).
fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(ToString::to_string)
}

/// A positive whole number JavaScript counts exactly, as the worker sent it
/// (`readPositiveInteger`): anything else is left out.
fn positive_integer(value: Option<&Value>) -> Option<i64> {
    let number = value.filter(|value| value.is_number())?;
    let whole = match number.as_i64() {
        Some(whole) => whole,
        None => {
            let float = number.as_f64()?;
            if float.fract() != 0.0 || float.abs() > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            // Exact: a whole number within the safe range.
            float as i64
        }
    };
    (whole > 0 && whole <= MAX_SAFE_INTEGER).then_some(whole)
}

impl ReportedPullRequest {
    /// The fields `data` reports (`readFields`): the repository, the URL - of a page of the web,
    /// as it is shown as a link - and the title are required; any other value that is missing or
    /// of the wrong type is left out of the record rather than refusing it, and so is a
    /// verification word this server does not know.
    pub fn read(data: &Map<String, Value>) -> Result<Self, AiError> {
        let required = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
                .ok_or_else(|| AiError::BadData(format!("{key} is required")))
        };
        let code_repository_id = required("codeRepositoryId")?;
        let page = Value::String(required("pullRequestUrl")?);
        let title = required("title")?;
        Ok(Self {
            code_repository_id,
            pull_request_url: web_address(Some(&page)).ok_or_else(|| {
                AiError::BadData(
                    "pullRequestUrl must be an address that starts with http:// or https://"
                        .to_string(),
                )
            })?,
            title,
            pull_request_number: positive_integer(data.get("pullRequestNumber")),
            pull_request_id: positive_integer(data.get("pullRequestId")),
            description: text(data.get("description")),
            head_ref_name: text(data.get("headRefName")),
            base_ref_name: text(data.get("baseRefName")),
            runner_verification_status: read_verification_status(
                data.get("runnerVerificationStatus"),
            ),
            runner_verification_summary: text(data.get("runnerVerificationSummary")),
            reproduction: data
                .get("reproductionEvidence")
                .and_then(FixReproductionEvidence::parse),
        })
    }
}

/// `text`, cut to `max` characters, when it says anything.
fn kept(text: Option<&str>, max: usize) -> Option<String> {
    text.filter(|text| !text.is_empty())
        .map(|text| text.chars().take(max).collect())
}

/// Whether `run` ended too long before `now` for a pull request to be recorded on it.
fn ended_too_long_ago(run: &AiRunRecord, now: DateTime<Utc>) -> bool {
    TERMINAL_RUN_STATUSES.contains(&run.status.as_str())
        && run
            .completed_at
            .is_none_or(|ended| now - ended > Duration::hours(HOURS_TO_RECORD_AFTER_THE_END))
}

/// Records `fields` on `run`, once (`CodeFixPullRequestRecord.record`): the row, and whether
/// it is new - or `None` when the repository is not one of the run's project, and nothing
/// is recorded. A new one is refused on a run that ended more than a day ago, and in a repository
/// whose AI work another worker than `worker` does (its kind, and its id), as its token is, but
/// for the run's own: the pull request may have been opened before the repository picked another
/// Runner. `ai_agent_id` names an `"AIAgent"` row only (the column's foreign key): a Runner
/// leaves it empty. A new row goes on the run's trail, as the pull request is the run's headline
/// action, and is told to `opened` (`DeclaredCodeChanges.onPullRequestOpened`).
pub async fn record(
    store: &dyn AiPipelineStore,
    run: &AiRunRecord,
    worker: (CodeWorkerKind, Option<&str>),
    ai_agent_id: Option<String>,
    fields: &ReportedPullRequest,
    opened: Option<&dyn PullRequestOpened>,
) -> Result<Option<(PullRequestRecord, bool)>, AiError> {
    if Uuid::parse_str(&fields.code_repository_id).is_err() {
        return Ok(None);
    }
    let Some(repository) = store
        .get_code_repository(&fields.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
    else {
        return Ok(None);
    };
    let is_the_runs = run
        .code_repository_id
        .as_deref()
        .is_some_and(|own| own.eq_ignore_ascii_case(&repository.id));
    let refusal = if ended_too_long_ago(run, Utc::now()) {
        Some(RUN_ENDED_TOO_LONG_AGO_MESSAGE)
    } else if is_the_runs {
        None
    } else {
        let (kind, worker_id) = worker;
        let decision = store.repository_runner_decision(&repository.id).await?;
        decision
            .is_some_and(|decision| !decision.lets_work(kind, worker_id))
            .then_some(CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL)
    };
    let pull_request_number = fields
        .pull_request_number
        .and_then(|number| i32::try_from(number).ok());
    if let Some(refusal) = refusal {
        // One recorded before is answered as ever.
        let recorded = match pull_request_number {
            Some(_) => {
                store
                    .find_recorded_pull_request(&run.id, &repository.id, pull_request_number)
                    .await?
            }
            None => None,
        };
        return recorded
            .map(|row| Some((row, false)))
            .ok_or_else(|| AiError::BadData(refusal.to_string()));
    }
    let mut pull_request = PullRequestRecord::new_open(
        Uuid::new_v4().to_string(),
        run.project_id.clone(),
        fields
            .title
            .chars()
            .take(MAX_TITLE_LENGTH)
            .collect::<String>(),
    );
    pull_request.ai_run_id = Some(run.id.clone());
    pull_request.ai_agent_id = ai_agent_id;
    pull_request.code_repository_id = Some(repository.id.clone());
    pull_request.pull_request_url = Some(fields.pull_request_url.clone());
    pull_request.pull_request_number = pull_request_number;
    pull_request.pull_request_id = fields.pull_request_id;
    pull_request.description = kept(fields.description.as_deref(), MAX_TEXT_LENGTH);
    // The branches are copied whole: a branch name cut to fit is another branch.
    pull_request.head_ref_name = fields
        .head_ref_name
        .clone()
        .filter(|branch| !branch.is_empty());
    pull_request.base_ref_name = fields
        .base_ref_name
        .clone()
        .filter(|branch| !branch.is_empty());
    pull_request.repo_organization_name =
        Some(repository.organization_name.clone()).filter(|organization| !organization.is_empty());
    pull_request.repo_name =
        Some(repository.repository_name.clone()).filter(|name| !name.is_empty());
    pull_request.runner_verification_status = fields.runner_verification_status.clone();
    pull_request.runner_verification_summary = kept(
        fields.runner_verification_summary.as_deref(),
        MAX_TEXT_LENGTH,
    );
    pull_request.reproduction = fields
        .reproduction
        .as_ref()
        .map(FixReproductionEvidence::to_json);
    let (recorded, created) = store.record_opened_pull_request(pull_request).await?;
    if created {
        store
            .append_run_event(AppendRunEventInput {
                id: None,
                project_id: run.project_id.clone(),
                ai_run_id: run.id.clone(),
                event_type: "ActionExecuted".to_string(),
                sequence: None,
                tool_name: Some("open_pull_request".to_string()),
                tool_arguments: None,
                result_summary: Some(json!({
                    "message": format!(
                        "Opened pull request: {} \u{2014} {}",
                        fields.title, fields.pull_request_url
                    ),
                })),
                content_payload: None,
                citation_id: None,
                user_id: None,
            })
            .await?;
        if let Some(opened) = opened {
            opened
                .opened(
                    &run.project_id,
                    &run.id,
                    &fields.pull_request_url,
                    &fields.title,
                )
                .await;
        }
    }
    Ok(Some((recorded, created)))
}

/// Records the pull requests a Completed report says the run opened but could not record
/// (`recordReportedPullRequests`), at most [`MAX_REPORTED_PULL_REQUESTS`]. Only one that
/// carries its number is recorded: the worker may have missed the answer to a record the
/// server made, and without the number there is no telling the two apart.
///
/// Never fails: a pull request that cannot be recorded is logged, and the report goes on to
/// the run's status, which is what it is for.
pub async fn record_reported(
    store: &dyn AiPipelineStore,
    run: &AiRunRecord,
    worker: (CodeWorkerKind, Option<&str>),
    ai_agent_id: Option<&str>,
    reported: &Value,
    opened: Option<&dyn PullRequestOpened>,
) {
    let Some(reported) = reported.as_array() else {
        return;
    };
    for item in reported.iter().take(MAX_REPORTED_PULL_REQUESTS) {
        let outcome = async {
            let fields = item
                .as_object()
                .ok_or_else(|| AiError::BadData("a pull request must be an object".to_string()))
                .and_then(ReportedPullRequest::read)?;
            if fields.pull_request_number.is_none() {
                return Err(AiError::BadData(
                    "pullRequestNumber is required".to_string(),
                ));
            }
            match record(
                store,
                run,
                worker,
                ai_agent_id.map(ToString::to_string),
                &fields,
                opened,
            )
            .await?
            {
                None => Err(AiError::BadData(REPOSITORY_NOT_FOUND_MESSAGE.to_string())),
                Some((_, created)) => {
                    if created {
                        tracing::info!(
                            run_id = %run.id,
                            pull_request = %fields.pull_request_url,
                            "Recorded a pull request from the run's Completed report"
                        );
                    }
                    Ok(())
                }
            }
        }
        .await;
        if let Err(error) = outcome {
            tracing::warn!(
                run_id = %run.id,
                error = %error,
                "Could not record a pull request reported with the run's Completed status"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(value: Value) -> Result<ReportedPullRequest, String> {
        match value {
            Value::Object(map) => {
                ReportedPullRequest::read(&map).map_err(|error| error.to_string())
            }
            _ => Err("not an object".to_string()),
        }
    }

    #[test]
    fn a_report_needs_its_repository_address_and_title_and_keeps_what_else_it_can() {
        let read = fields(json!({
            "codeRepositoryId": "0f8fad5b-d9cb-469f-a165-70867728950e",
            "pullRequestUrl": "https://gitlab.example.com/team/app/-/merge_requests/7",
            "pullRequestNumber": 7,
            "pullRequestId": 7.0,
            "title": "Fix the checkout",
            "description": 12,
            "headRefName": "oneuptime/fix-0f8fad5b",
            "runnerVerificationStatus": "Flaky",
            "runnerVerificationSummary": "Build and tests passed.",
        }));
        assert_eq!(
            read,
            Ok(ReportedPullRequest {
                code_repository_id: "0f8fad5b-d9cb-469f-a165-70867728950e".to_string(),
                pull_request_url: "https://gitlab.example.com/team/app/-/merge_requests/7"
                    .to_string(),
                pull_request_number: Some(7),
                pull_request_id: Some(7),
                title: "Fix the checkout".to_string(),
                description: None,
                head_ref_name: Some("oneuptime/fix-0f8fad5b".to_string()),
                base_ref_name: None,
                runner_verification_status: None,
                runner_verification_summary: Some("Build and tests passed.".to_string()),
                reproduction: None,
            })
        );
        for (missing, report) in [
            (
                "codeRepositoryId",
                json!({"pullRequestUrl": "u", "title": "t"}),
            ),
            (
                "pullRequestUrl",
                json!({"codeRepositoryId": "r", "title": "t"}),
            ),
            (
                "title",
                json!({"codeRepositoryId": "r", "pullRequestUrl": "u", "title": ""}),
            ),
        ] {
            assert_eq!(fields(report), Err(format!("{missing} is required")));
        }
    }

    #[test]
    fn the_page_of_a_pull_request_is_an_address_of_the_web() {
        let report = |url: &str| {
            let report = json!({"codeRepositoryId": "r", "title": "t", "pullRequestUrl": url});
            fields(report).map(|read| read.pull_request_url)
        };
        // As a Git server of a local network names it too.
        for url in [
            "https://github.com/acme/app/pull/7",
            "http://git_server:3000/acme/app/pulls/7",
            "http://[fd00::7]:8929/team/app/-/merge_requests/7",
        ] {
            assert_eq!(report(url), Ok(url.to_string()));
        }
        for url in ["javascript:alert(1)", "data:text/html,7", "ssh://git/7"] {
            assert_eq!(
                report(url),
                Err(
                    "pullRequestUrl must be an address that starts with http:// or https://"
                        .to_string()
                ),
                "{url}"
            );
        }
    }

    #[test]
    fn only_positive_whole_numbers_javascript_counts_exactly_are_kept() {
        assert_eq!(positive_integer(Some(&json!(42))), Some(42));
        assert_eq!(positive_integer(Some(&json!(42.0))), Some(42));
        for value in [
            json!(0),
            json!(-3),
            json!(4.5),
            json!("42"),
            json!(9_007_199_254_740_992_i64),
        ] {
            assert_eq!(positive_integer(Some(&value)), None, "{value}");
        }
    }
}
