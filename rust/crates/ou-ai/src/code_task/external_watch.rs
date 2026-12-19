//! A pull request OneUptime follows to a production verdict (Node's `ExternalPullRequestWatch`,
//! #13203). `POST /ai-agent-task-pull-request/watch-pull-request` registers one OneUptime AI did
//! not open - a person's, or an outside coding agent's - to be followed through its merge and
//! deploy ([`register`]); `POST /ai-agent-task-pull-request/get-production-verdict` answers where
//! a pull request is - waiting for its deploy, watched, or decided - for one OneUptime AI opened
//! as for one registered, asked after by its address, its repository and number, or its row, as
//! the caller may read it.

use ou_code_host::pull_request_link::{
    is_repository_of_link, parse_pull_request_link, repository_page_address, PullRequestLink,
    PULL_REQUEST_NUMBER_MAX,
};
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::access::{select_of, table, uuid_at, Access, Repository};
use super::present::{js_trim, utf16_len};
use super::{is_uuid, CodeTaskApiState};
use crate::code_fix::fix_production::check::{FixProductionCheck, FixProductionStatus};
use crate::daily_limits::to_iso_string;

mod register;

pub(crate) use register::watch_pull_request;
pub use register::EXTERNAL_REPO_WRITE_REFUSED_MESSAGE;

/// What a pull request OneUptime does not follow, or one the caller may not read, is answered
/// with (`EXTERNAL_PR_NOT_FOUND_MESSAGE`).
pub const EXTERNAL_PR_NOT_FOUND_MESSAGE: &str =
    "Tracked pull request not found in this project, or you do not have access to it.";

/// What an address no repository the caller may read holds is answered with
/// (`EXTERNAL_REPO_NOT_FOUND_MESSAGE`).
pub const EXTERNAL_REPO_NOT_FOUND_MESSAGE: &str = "Connected code repository not found for this pull request in this project, or you do not have access to it.";

/// A verdict asked for nothing it could be read by.
const VERDICT_TARGET_REQUIRED_MESSAGE: &str =
    "Provide pullRequestId, pullRequestUrl, or both codeRepositoryId and pullRequestNumber.";

/// An address that is not a pull request's page.
const INVALID_PULL_REQUEST_URL_MESSAGE: &str = "Invalid pullRequestUrl. Expected a GitHub (/pull/<number>), GitLab (/-/merge_requests/<number>), or Forgejo/Gitea (/pulls/<number>) URL.";

/// A pull request named neither by its address nor by its repository and number.
const REFERENCE_REQUIRED_MESSAGE: &str =
    "Provide either pullRequestUrl or both codeRepositoryId and pullRequestNumber.";

/// The longest address read (`readOptionalTrimmedString(raw, "pullRequestUrl", 2000)`).
const MAX_PULL_REQUEST_URL_LENGTH: usize = 2000;

/// The longest id read before it is held to a UUID (`readOptionalUuidString`).
const MAX_UUID_TEXT_LENGTH: usize = 64;

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `readOptionalTrimmedString`: the text `raw` holds at `key`, trimmed; `None` when it holds
/// none, `null` or only spaces.
fn read_optional_trimmed_string(
    raw: &Map<String, Value>,
    key: &str,
    max_length: usize,
) -> Result<Option<String>, DbError> {
    let text = match raw.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text,
        Some(_) => return Err(bad(format!("'{key}' must be a string."))),
    };
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Ok(None);
    }
    if utf16_len(trimmed) > max_length {
        return Err(bad(format!(
            "'{key}' exceeds maximum length of {max_length} characters."
        )));
    }
    Ok(Some(trimmed.to_string()))
}

/// `readOptionalUuidString`: the UUID `raw` holds at `key`, if any.
fn read_optional_uuid(raw: &Map<String, Value>, key: &str) -> Result<Option<Uuid>, DbError> {
    let Some(text) = read_optional_trimmed_string(raw, key, MAX_UUID_TEXT_LENGTH)? else {
        return Ok(None);
    };
    if !is_uuid(&text) {
        return Err(bad(format!("'{key}' must be a valid UUID.")));
    }
    Ok(Uuid::parse_str(&text).ok())
}

/// `readOptionalPullRequestNumber`: the pull request number `raw` holds, as a number or as one
/// to ten digits.
fn read_optional_pull_request_number(raw: &Map<String, Value>) -> Result<Option<i64>, DbError> {
    const KEY: &str = "pullRequestNumber";
    let number = match raw.get(KEY) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) if text.is_empty() => return Ok(None),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let digits = js_trim(text);
            if !digits.is_empty()
                && digits.len() <= 10
                && digits.bytes().all(|b| b.is_ascii_digit())
            {
                digits.parse::<f64>().ok()
            } else {
                None
            }
        }
        Some(_) => None,
    };
    match number {
        Some(number)
            if number.fract() == 0.0
                && number > 0.0
                && number <= PULL_REQUEST_NUMBER_MAX as f64 =>
        {
            // A whole number from one to `PULL_REQUEST_NUMBER_MAX`: held exactly.
            Ok(Some(number as i64))
        }
        _ => Err(bad(format!(
            "'{KEY}' must be a positive integer pull request number."
        ))),
    }
}

/// A verdict asked for (`GetPullRequestVerdictInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerdictAsked {
    pull_request_id: Option<Uuid>,
    pull_request_url: Option<String>,
    code_repository_id: Option<Uuid>,
    pull_request_number: Option<i64>,
}

/// `parseGetPullRequestVerdictInput`: the pull request a verdict is asked for, by its row, its
/// address, or its repository and number.
fn parse_get_pull_request_verdict_input(raw: &Map<String, Value>) -> Result<VerdictAsked, DbError> {
    let pull_request_id = read_optional_uuid(raw, "pullRequestId")?;
    let pull_request_url =
        read_optional_trimmed_string(raw, "pullRequestUrl", MAX_PULL_REQUEST_URL_LENGTH)?;
    let code_repository_id = read_optional_uuid(raw, "codeRepositoryId")?;
    let pull_request_number = read_optional_pull_request_number(raw)?;
    if pull_request_id.is_none()
        && pull_request_url.is_none()
        && (code_repository_id.is_none() || pull_request_number.is_none())
    {
        return Err(bad(VERDICT_TARGET_REQUIRED_MESSAGE));
    }
    Ok(VerdictAsked {
        pull_request_id,
        pull_request_url,
        code_repository_id,
        pull_request_number,
    })
}

/// A pull request as it was named (`ParsedExternalPullRequestReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PullRequestReference {
    /// By its address, and perhaps the repository it is in.
    Url {
        link: PullRequestLink,
        code_repository_id: Option<Uuid>,
    },
    /// By its repository and number.
    Repository {
        code_repository_id: Uuid,
        number: i64,
    },
}

impl PullRequestReference {
    /// Its number.
    fn number(&self) -> i64 {
        match self {
            Self::Url { link, .. } => link.number,
            Self::Repository { number, .. } => *number,
        }
    }
}

/// `parseExternalPullRequestReference`: a pull request named by its address on GitHub, GitLab
/// (subgroups and all), Forgejo or Gitea, or by its repository and number - or both, which must
/// agree.
fn parse_external_pull_request_reference(
    pull_request_url: Option<&str>,
    code_repository_id: Option<Uuid>,
    pull_request_number: Option<i64>,
) -> Result<PullRequestReference, DbError> {
    if let Some(url) = pull_request_url.map(js_trim).filter(|url| !url.is_empty()) {
        let link = parse_pull_request_link(Some(url))
            .ok_or_else(|| bad(INVALID_PULL_REQUEST_URL_MESSAGE))?;
        if let Some(number) = pull_request_number.filter(|number| *number != link.number) {
            return Err(bad(format!(
                "The pullRequestNumber ({number}) does not match pullRequestUrl (#{}).",
                link.number
            )));
        }
        return Ok(PullRequestReference::Url {
            link,
            code_repository_id,
        });
    }
    match (code_repository_id, pull_request_number) {
        (Some(code_repository_id), Some(number)) => Ok(PullRequestReference::Repository {
            code_repository_id,
            number,
        }),
        _ => Err(bad(REFERENCE_REQUIRED_MESSAGE)),
    }
}

/// `text`, unless it is empty (JavaScript's `text || ...`).
fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

/// `isRepositoryOfLink`: whether `link` is in `repository`.
fn is_repository_of(repository: &Repository, link: &PullRequestLink) -> bool {
    let page = repository_page_address(
        repository.repository_url.as_deref(),
        repository.repository_hosted_at.as_deref(),
        repository.organization_name.as_deref(),
        repository.repository_name.as_deref(),
    );
    is_repository_of_link(&page, link)
}

/// `verifyRepositoryMatchesPullRequestLink`: `link` is a pull request of `repository`, on the
/// same kind of host - so a pull request of another repository is not watched as its.
fn verify_repository_matches_pull_request_link(
    repository: &Repository,
    link: &PullRequestLink,
) -> Result<(), DbError> {
    if !is_repository_of(repository, link) {
        let owner = non_empty(repository.organization_name.as_deref()).unwrap_or_default();
        let name = non_empty(repository.repository_name.as_deref())
            .or_else(|| non_empty(repository.name.as_deref()))
            .map_or_else(|| repository.id.to_string(), str::to_string);
        return Err(bad(format!(
            "Pull request URL ({}/{}#{}) does not match connected repository {owner}/{name}.",
            link.owner, link.repository, link.number
        )));
    }
    let hosted_at = repository.provider();
    if hosted_at != link.kind {
        return Err(bad(format!(
            "Pull request URL host type ({}) does not match connected repository host type ({}).",
            link.kind.as_str(),
            hosted_at.as_str()
        )));
    }
    Ok(())
}

/// `resolveReadableRepository`: the repository the pull request is in, of those the caller may
/// read - the one named, which must hold its address when one is given, else the first that
/// holds it.
async fn resolve_readable_repository(
    access: &Access<'_>,
    reference: &PullRequestReference,
) -> Result<Repository, DbError> {
    match reference {
        PullRequestReference::Repository {
            code_repository_id, ..
        } => access.get_readable_repository(*code_repository_id).await,
        PullRequestReference::Url {
            link,
            code_repository_id: Some(code_repository_id),
        } => {
            let repository = access.get_readable_repository(*code_repository_id).await?;
            verify_repository_matches_pull_request_link(&repository, link)?;
            Ok(repository)
        }
        PullRequestReference::Url {
            link,
            code_repository_id: None,
        } => access
            .list_readable_repositories()
            .await?
            .into_iter()
            .find(|repository| {
                is_repository_of(repository, link) && repository.provider() == link.kind
            })
            .ok_or_else(|| DbError::NotFound(EXTERNAL_REPO_NOT_FOUND_MESSAGE.to_string())),
    }
}

/// `mapProductionStatusToVerdictStatus`: where a pull request is, as an agent polling it reads
/// it.
fn verdict_status(status: Option<FixProductionStatus>) -> &'static str {
    match status {
        Some(FixProductionStatus::AwaitingDeploy) => "WaitingForDeploy",
        Some(FixProductionStatus::Watching) => "Watching",
        Some(FixProductionStatus::Verified) => "Verified",
        Some(FixProductionStatus::Regressed) => "Regressed",
        Some(FixProductionStatus::Unverifiable) => "Unverifiable",
        None => "NotStarted",
    }
}

/// What the verdict reads of a pull request (`VERDICT_READABLE_SELECT`), and what of its
/// baseline the caller is told: how it is watched and where its verdict was posted.
const VERDICT_SQL: &str = r#"SELECT "_id", "codeRepositoryId",
       "pullRequestNumber"::bigint AS "pullRequestNumber", "pullRequestUrl", "pullRequestState",
       "mergedAt", "mergeCommitSha", "deployedAt", "deployedVersion", "deployedCommitSha",
       "productionCheck", "productionStatus", "productionStatusAt", "productionSummary",
       "productionBaseline" -> 'externalWatch' -> 'mode' AS "watchMode",
       "productionBaseline" -> 'verdictComment' -> 'commentUrl' AS "verdictCommentUrl"
FROM "AIAgentTaskPullRequest"
WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

/// Whether JavaScript takes `value` as true.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "Reading a pull request's production verdict failed: {error}"
    ))
}

/// The verdict of the pull request `pull_request_id`, as the server reads it.
async fn read_verdict(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    pull_request_id: Uuid,
) -> Result<Option<Map<String, Value>>, DbError> {
    let Some(row) = sqlx::query(VERDICT_SQL)
        .bind(pull_request_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    let text = |column: &str| -> Result<Option<String>, DbError> {
        Ok(row
            .try_get::<Option<String>, _>(column)
            .map_err(failed)?
            .filter(|text| !text.is_empty()))
    };
    let at = |column: &str| -> Result<Option<String>, DbError> {
        Ok(row
            .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>(column)
            .map_err(failed)?
            .map(to_iso_string))
    };
    let id: Uuid = row.try_get("_id").map_err(failed)?;
    let code_repository_id: Option<Uuid> = row.try_get("codeRepositoryId").map_err(failed)?;
    let number: Option<i64> = row.try_get("pullRequestNumber").map_err(failed)?;
    let status = FixProductionStatus::from_database_value(text("productionStatus")?.as_deref());
    let check = text("productionCheck")?
        .and_then(|check| FixProductionCheck::from_database_value(Some(&check)));
    let watch_mode: Option<Value> = row.try_get("watchMode").map_err(failed)?;
    let comment_url: Option<Value> = row.try_get("verdictCommentUrl").map_err(failed)?;

    let mut verdict = Map::new();
    verdict.insert("pullRequestId".to_string(), json!(id.to_string()));
    if let Some(repository_id) = code_repository_id {
        verdict.insert(
            "codeRepositoryId".to_string(),
            json!(repository_id.to_string()),
        );
    }
    if let Some(number) = number {
        verdict.insert("pullRequestNumber".to_string(), json!(number));
    }
    if let Some(url) = text("pullRequestUrl")? {
        verdict.insert("pullRequestUrl".to_string(), json!(url));
    }
    verdict.insert(
        "pullRequestState".to_string(),
        json!(text("pullRequestState")?.unwrap_or_else(|| "open".to_string())),
    );
    verdict.insert("status".to_string(), json!(verdict_status(status)));
    if let Some(status) = status {
        verdict.insert("productionStatus".to_string(), json!(status.as_str()));
    }
    if let Some(check) = check {
        verdict.insert("productionCheck".to_string(), json!(check.as_str()));
    }
    if let Some(mode) = watch_mode.filter(is_truthy) {
        verdict.insert("watchMode".to_string(), mode);
    }
    for (key, value) in [
        ("productionSummary", text("productionSummary")?),
        ("mergedAt", at("mergedAt")?),
        ("mergeCommitSha", text("mergeCommitSha")?),
        ("deployedAt", at("deployedAt")?),
        ("deployedVersion", text("deployedVersion")?),
        ("deployedCommitSha", text("deployedCommitSha")?),
        ("productionCheckedAt", at("productionStatusAt")?),
    ] {
        if let Some(value) = value {
            verdict.insert(key.to_string(), json!(value));
        }
    }
    if let Some(url) = comment_url.filter(is_truthy) {
        verdict.insert("verdictCommentUrl".to_string(), url);
    }
    verdict.insert(
        "isFinal".to_string(),
        json!(status.is_some_and(FixProductionStatus::is_final)),
    );
    Ok(Some(verdict))
}

/// `ExternalPullRequestWatch.getPullRequestVerdict`: the production verdict of a pull request
/// OneUptime follows in `project_id`, read as `props` may read it - the pull request itself,
/// every private record it carries, and its repository.
pub(crate) async fn get_pull_request_verdict(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    raw: &Map<String, Value>,
) -> Result<Value, DbError> {
    let asked = parse_get_pull_request_verdict_input(raw)?;
    let access = state.access(props, project_id);
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut checked_repository_id = None;
    if let Some(pull_request_id) = asked.pull_request_id {
        query.insert("_id".to_string(), json!(pull_request_id.to_string()));
    } else {
        let reference = parse_external_pull_request_reference(
            asked.pull_request_url.as_deref(),
            asked.code_repository_id,
            asked.pull_request_number,
        )?;
        let repository = resolve_readable_repository(&access, &reference).await?;
        checked_repository_id = Some(repository.id);
        query.insert(
            "codeRepositoryId".to_string(),
            json!(repository.id.to_string()),
        );
        query.insert("pullRequestNumber".to_string(), json!(reference.number()));
    }

    // The caller may read it: its run, and every private record it carries.
    let readable = state
        .db
        .find_by(
            table("AIAgentTaskPullRequest")?,
            query,
            Some(&select_of(&["_id"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    let pull_request_id = readable
        .rows
        .first()
        .and_then(|row| uuid_at(row, "_id"))
        .ok_or_else(|| DbError::NotFound(EXTERNAL_PR_NOT_FOUND_MESSAGE.to_string()))?;
    let verdict = read_verdict(state.pool(), project_id, pull_request_id)
        .await?
        .ok_or_else(|| DbError::NotFound(EXTERNAL_PR_NOT_FOUND_MESSAGE.to_string()))?;

    // And its repository, when it was not the one it was asked by.
    let repository_id = verdict
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    if let Some(repository_id) = repository_id.filter(|id| Some(*id) != checked_repository_id) {
        access.get_readable_repository(repository_id).await?;
    }
    Ok(Value::Object(verdict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_code_host::kind::CodeRepositoryType;

    type TestResult = Result<(), String>;

    const REPO_ID: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

    fn raw(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// What `result` was refused with, or what it was instead.
    fn message(result: Result<impl std::fmt::Debug, DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("not refused as bad data: {other:?}"),
        }
    }

    fn repo_id() -> Uuid {
        Uuid::parse_str(REPO_ID).unwrap_or_default()
    }

    fn reference(url: &str) -> Result<PullRequestReference, DbError> {
        parse_external_pull_request_reference(Some(url), None, None)
    }

    fn link(url: &str) -> Result<PullRequestLink, String> {
        match reference(url) {
            Ok(PullRequestReference::Url { link, .. }) => Ok(link),
            other => Err(format!("{url}: {other:?}")),
        }
    }

    /// acme/checkout on GitHub (`makeRepo`).
    fn repo() -> Repository {
        Repository {
            id: repo_id(),
            name: Some("checkout".to_string()),
            repository_hosted_at: Some("GitHub".to_string()),
            organization_name: Some("acme".to_string()),
            repository_name: Some("checkout".to_string()),
            repository_url: Some("https://github.com/acme/checkout".to_string()),
            ..Repository::default()
        }
    }

    #[test]
    fn github_gitlab_with_nested_groups_and_forgejo_or_gitea_addresses_are_read() -> TestResult {
        let github = link("https://github.com/acme/checkout/pull/482/files?w=1#diff-123")?;
        assert_eq!(github.kind, CodeRepositoryType::GitHub);
        assert_eq!(
            (github.owner.as_str(), github.repository.as_str()),
            ("acme", "checkout")
        );
        assert_eq!(github.number, 482);
        assert_eq!(github.url, "https://github.com/acme/checkout/pull/482");

        let gitlab = link(
            "https://gitlab.example.com/acme/platform/payments/api/-/merge_requests/91/diffs",
        )?;
        assert_eq!(gitlab.kind, CodeRepositoryType::GitLab);
        assert_eq!(gitlab.owner, "acme/platform/payments");
        assert_eq!(gitlab.repository, "api");
        assert_eq!(gitlab.number, 91);
        assert_eq!(
            gitlab.url,
            "https://gitlab.example.com/acme/platform/payments/api/-/merge_requests/91"
        );

        let forgejo = link("codeberg.org/acme/checkout/pulls/17")?;
        assert_eq!(forgejo.kind, CodeRepositoryType::Forgejo);
        assert_eq!(forgejo.number, 17);
        assert_eq!(forgejo.url, "https://codeberg.org/acme/checkout/pulls/17");
        Ok(())
    }

    #[test]
    fn a_repository_and_number_name_a_pull_request_without_its_address() {
        assert_eq!(
            parse_external_pull_request_reference(None, Some(repo_id()), Some(55)).ok(),
            Some(PullRequestReference::Repository {
                code_repository_id: repo_id(),
                number: 55,
            })
        );
    }

    #[test]
    fn a_number_its_address_contradicts_an_address_of_no_pull_request_and_half_a_name_are_refused()
    {
        assert_eq!(
            message(parse_external_pull_request_reference(
                Some("https://github.com/acme/checkout/pull/42"),
                None,
                Some(99),
            )),
            "The pullRequestNumber (99) does not match pullRequestUrl (#42)."
        );
        for url in [
            "https://github.com/acme/checkout/issues/42",
            "https://user:pass@github.com/acme/checkout/pull/42",
        ] {
            assert_eq!(
                message(reference(url)),
                INVALID_PULL_REQUEST_URL_MESSAGE,
                "{url}"
            );
        }
        assert_eq!(
            message(parse_external_pull_request_reference(
                None,
                Some(repo_id()),
                None
            )),
            REFERENCE_REQUIRED_MESSAGE
        );
        // Node's own checks of a malformed id or number are the readers' here.
        assert_eq!(
            message(parse_get_pull_request_verdict_input(&raw(json!({
                "codeRepositoryId": "not-a-uuid",
                "pullRequestNumber": 12,
            })))),
            "'codeRepositoryId' must be a valid UUID."
        );
        assert_eq!(
            message(parse_get_pull_request_verdict_input(&raw(json!({
                "codeRepositoryId": REPO_ID,
                "pullRequestNumber": 0,
            })))),
            "'pullRequestNumber' must be a positive integer pull request number."
        );
    }

    #[test]
    fn a_repository_holds_its_own_pull_requests_on_github_gitlab_forgejo_and_gitea() -> TestResult {
        verify_repository_matches_pull_request_link(
            &repo(),
            &link("https://github.com/ACME/Checkout/pull/10")?,
        )
        .map_err(|error| error.to_string())?;
        let gitlab = Repository {
            repository_hosted_at: Some("GitLab".to_string()),
            organization_name: Some("org/sub".to_string()),
            repository_name: Some("api".to_string()),
            repository_url: Some("https://gitlab.corp.io/org/sub/api.git".to_string()),
            ..repo()
        };
        verify_repository_matches_pull_request_link(
            &gitlab,
            &link("https://gitlab.corp.io/org/sub/api/-/merge_requests/5")?,
        )
        .map_err(|error| error.to_string())?;
        let gitea = Repository {
            repository_hosted_at: Some("Forgejo".to_string()),
            organization_name: Some("team".to_string()),
            repository_name: Some("web".to_string()),
            repository_url: Some("https://git.corp.io/team/web".to_string()),
            ..repo()
        };
        verify_repository_matches_pull_request_link(
            &gitea,
            &link("https://git.corp.io/team/web/pulls/3")?,
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    #[test]
    fn another_repositorys_host_or_kind_of_host_is_refused() -> TestResult {
        assert_eq!(
            message(verify_repository_matches_pull_request_link(
                &repo(),
                &link("https://github.com/acme/payments/pull/10")?
            )),
            "Pull request URL (acme/payments#10) does not match connected repository acme/checkout."
        );
        assert_eq!(
            message(verify_repository_matches_pull_request_link(
                &repo(),
                &link("https://evil.example.com/acme/checkout/pull/10")?
            )),
            "Pull request URL (acme/checkout#10) does not match connected repository acme/checkout."
        );
        assert_eq!(
            message(verify_repository_matches_pull_request_link(
                &repo(),
                &link("https://github.com/acme/checkout/pulls/10")?
            )),
            "Pull request URL host type (Forgejo) does not match connected repository host type (GitHub)."
        );
        // A repository with no owner or name is named by its id.
        let unnamed = Repository {
            name: None,
            organization_name: None,
            repository_name: None,
            ..repo()
        };
        assert_eq!(
            message(verify_repository_matches_pull_request_link(
                &unnamed,
                &link("https://github.com/acme/payments/pull/10")?
            )),
            format!("Pull request URL (acme/payments#10) does not match connected repository /{REPO_ID}.")
        );
        Ok(())
    }

    #[test]
    fn a_verdict_is_asked_by_a_row_an_address_or_a_repository_and_number() {
        assert_eq!(
            message(parse_get_pull_request_verdict_input(&raw(json!({})))),
            VERDICT_TARGET_REQUIRED_MESSAGE
        );
        assert_eq!(
            message(parse_get_pull_request_verdict_input(&raw(json!({
                "codeRepositoryId": REPO_ID,
            })))),
            VERDICT_TARGET_REQUIRED_MESSAGE
        );
        assert_eq!(
            parse_get_pull_request_verdict_input(&raw(json!({
                "pullRequestUrl": "  https://github.com/acme/checkout/pull/7  ",
                "codeRepositoryId": format!(" {} ", REPO_ID.to_uppercase()),
                "pullRequestNumber": " 0007 ",
            })))
            .ok(),
            Some(VerdictAsked {
                pull_request_id: None,
                pull_request_url: Some("https://github.com/acme/checkout/pull/7".to_string()),
                code_repository_id: Some(repo_id()),
                pull_request_number: Some(7),
            })
        );
        // Blank is none; a number written as 7.0 is 7.
        assert_eq!(
            parse_get_pull_request_verdict_input(&raw(json!({
                "pullRequestId": REPO_ID,
                "pullRequestUrl": "   ",
                "pullRequestNumber": "",
            })))
            .ok(),
            Some(VerdictAsked {
                pull_request_id: Some(repo_id()),
                pull_request_url: None,
                code_repository_id: None,
                pull_request_number: None,
            })
        );
        assert_eq!(
            read_optional_pull_request_number(&raw(json!({ "pullRequestNumber": 7.0 }))).ok(),
            Some(Some(7))
        );
    }

    #[test]
    fn what_a_verdict_is_asked_by_is_held_to_its_kind_and_length() {
        for (body, refusal) in [
            (
                json!({ "pullRequestId": 7 }),
                "'pullRequestId' must be a string.",
            ),
            (
                json!({ "pullRequestId": "nope" }),
                "'pullRequestId' must be a valid UUID.",
            ),
            (
                json!({ "pullRequestId": "x".repeat(65) }),
                "'pullRequestId' exceeds maximum length of 64 characters.",
            ),
            (
                json!({ "pullRequestUrl": format!("https://github.com/{}", "a".repeat(2000)) }),
                "'pullRequestUrl' exceeds maximum length of 2000 characters.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": -3 }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": 1.5 }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": "12345678901" }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": 2_147_483_648_i64 }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": "4 2" }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
            (
                json!({ "codeRepositoryId": REPO_ID, "pullRequestNumber": true }),
                "'pullRequestNumber' must be a positive integer pull request number.",
            ),
        ] {
            assert_eq!(
                message(parse_get_pull_request_verdict_input(&raw(body.clone()))),
                refusal,
                "{body}"
            );
        }
    }

    #[test]
    fn each_production_status_is_told_as_a_verdict_status() {
        assert_eq!(verdict_status(None), "NotStarted");
        for (status, told) in [
            (FixProductionStatus::AwaitingDeploy, "WaitingForDeploy"),
            (FixProductionStatus::Watching, "Watching"),
            (FixProductionStatus::Verified, "Verified"),
            (FixProductionStatus::Regressed, "Regressed"),
            (FixProductionStatus::Unverifiable, "Unverifiable"),
        ] {
            assert_eq!(verdict_status(Some(status)), told);
        }
    }
}
