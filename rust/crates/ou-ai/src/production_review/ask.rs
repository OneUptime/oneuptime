//! One pull request, reviewed because someone asked in Code (Node's `ProductionReviewAsk`): the
//! words its route answers with, and the pull request's number as a person gives it
//! (`ProductionReviewUtil.readPullRequestNumber`).
//!
//! [`ProductionReviewAsk::ask`] asks for a review of any of a repository's open pull (merge)
//! requests by number - also one from a fork, a bot or anyone who cannot write to the
//! repository, which is never reviewed on its own. The repository must be on a host with pull
//! requests, reached the way it was connected, and the pull request open. Its next pushes are
//! reviewed on their own only when its author is trusted the way the host's own reviews trust
//! one. Code's `review-pull-request` route asks it, and `review-again` asks its queue; a server
//! composed without it answers [`PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE`].

use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::hosts::types::CodeHostPullRequestDetails;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::Value;
use uuid::Uuid;

use super::github_trigger::ProductionReviewGitHubTrigger;
use super::host::{
    is_bot_login, AuthorWriteAccess, GitHubReviewedRepository, PolledReviewHost,
    ProductionReviewHost, ProductionReviewHosts,
};
use super::poller::ProductionReviewPoller;
use super::queue::{ProductionReviewQueue, ProductionReviewRequest, ReviewRun, ReviewedHost};
use super::report::ProductionReviewTrigger;

/// What a request for a production review is answered with by a server that does not review
/// pull requests: one composed without [`ProductionReviewAsk`].
pub const PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE: &str =
    "Production reviews of pull requests are not served by this OneUptime server yet.";

/// A Git server has no pull requests for a review to read
/// (`PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE`).
pub const PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE: &str = "A Git server has no pull requests for OneUptime to review. Production reviews work in GitHub, GitLab, Forgejo and Gitea repositories.";

/// The most digits of a pull request's number a person may give: 1 to 999,999,999
/// (`maxPullRequestNumberDigits`).
pub const MAX_PULL_REQUEST_NUMBER_DIGITS: usize = 9;

/// The marks a pull request's number may be written after: `#12`, GitLab's `!12`, and the
/// full-width `＃` and `！` a Japanese or Chinese input method may type
/// (`PULL_REQUEST_NUMBER_MARKS`).
pub const PULL_REQUEST_NUMBER_MARKS: [char; 4] = ['#', '!', '\u{FF03}', '\u{FF01}'];

/// The largest whole number JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A pull request as its host writes it: GitLab's `!12`, everyone else's `#12`
/// (`getPullRequestLabel`).
pub fn pull_request_label(provider: CodeRepositoryType, number: u64) -> String {
    let mark = if provider == CodeRepositoryType::GitLab {
        '!'
    } else {
        '#'
    };
    format!("{mark}{number}")
}

/// What a number that is none says, in the host's words (`getPullRequestNumberRefusedMessage`).
pub fn pull_request_number_refused_message(provider: CodeRepositoryType) -> String {
    format!(
        "Enter the number of a {}, such as {}.",
        provider.pull_request_term(),
        pull_request_label(provider, 12)
    )
}

/// One character's digit, 0 to 9: a Latin one, a Persian one (U+06F0 to U+06F9), an
/// Arabic-Indic one (U+0660 to U+0669) or a full-width one (U+FF10 to U+FF19) (`readDigit`).
fn read_digit(character: char) -> Option<u32> {
    [0x30, 0x06F0, 0x0660, 0xFF10].into_iter().find_map(|zero| {
        u32::from(character)
            .checked_sub(zero)
            .filter(|digit| *digit <= 9)
    })
}

/// A pull request's number as a person gives it - `12`, `"12"`, `"#12"`, or GitLab's `"!12"` -
/// or none for anything else: a whole number from 1 up, of at most
/// [`MAX_PULL_REQUEST_NUMBER_DIGITS`] digits, which may be Persian, Arabic-Indic or full-width
/// ones (`readPullRequestNumber`). Read character by character, never with a pattern.
pub fn read_pull_request_number(raw: Option<&Value>) -> Option<u64> {
    let text = match raw? {
        Value::Number(number) => {
            return number
                .as_u64()
                .filter(|number| (1..=MAX_SAFE_INTEGER).contains(number))
                .or_else(|| {
                    // A whole number written as one with a fraction of zero (`12.0`).
                    number
                        .as_f64()
                        .filter(|value| value.fract() == 0.0 && *value >= 1.0)
                        .filter(|value| *value <= MAX_SAFE_INTEGER as f64)
                        .map(|value| value as u64)
                });
        }
        Value::String(text) => text.trim(),
        _ => return None,
    };
    let text = match text.strip_prefix(PULL_REQUEST_NUMBER_MARKS) {
        Some(rest) => rest.trim(),
        None => text,
    };
    // JavaScript's length: UTF-16 units.
    let length = text.encode_utf16().count();
    if length == 0 || length > MAX_PULL_REQUEST_NUMBER_DIGITS {
        return None;
    }
    let mut number: u64 = 0;
    for character in text.chars() {
        number = number * 10 + u64::from(read_digit(character)?);
    }
    (number > 0).then_some(number)
}

/// Why a GitHub repository's review was not done: it is no longer reached through the App's
/// installation (`REPOSITORY_NOT_CONNECTED_MESSAGE`).
pub const REPOSITORY_NOT_CONNECTED_MESSAGE: &str =
    "This repository is no longer connected to the project through the GitHub App.";

/// "The merge request is closed" on GitLab (`getPullRequestClosedMessage`).
pub fn pull_request_closed_message(term: &str) -> String {
    format!("The {term} is closed, so it was not reviewed.")
}

/// `getRepositoryNotConnectedMessage`: its GitHub App installation, or the connection of a
/// repository on GitLab, Forgejo or Gitea, no longer reaches it.
pub fn repository_not_connected_message(provider: CodeRepositoryType) -> String {
    match provider {
        CodeRepositoryType::GitHub => REPOSITORY_NOT_CONNECTED_MESSAGE.to_string(),
        CodeRepositoryType::GitLab => "This repository's connection to GitLab no longer works - its access token was refused, or the connection is gone - so it was not reviewed.".to_string(),
        CodeRepositoryType::Forgejo => "This repository's connection to Forgejo no longer works - its access token was refused, or the connection is gone - so it was not reviewed.".to_string(),
        CodeRepositoryType::Git => "This repository's connection to Git no longer works - its access token was refused, or the connection is gone - so it was not reviewed.".to_string(),
    }
}

/// What a pull request the host does not know says (`getPullRequestNotFoundMessage`).
pub fn pull_request_not_found_message(provider: CodeRepositoryType, number: u64) -> String {
    format!(
        "There is no {} {} in this repository.",
        provider.pull_request_term(),
        pull_request_label(provider, number)
    )
}

/// Why a review could not be asked for: a sentence a person can act on, or a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskRefused {
    /// The person can act on it: no such pull request, a closed one, a repository not reached.
    BadData(String),
    /// A host or a store that could not be reached.
    Failed(String),
}

impl std::fmt::Display for AskRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadData(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl From<sqlx::Error> for AskRefused {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<ou_db_pg::DbError> for AskRefused {
    fn from(error: ou_db_pg::DbError) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The repository a review is asked for, as the route read it (`CODE_HOST_REPOSITORY_SELECT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedRepository {
    pub id: Uuid,
    pub provider: CodeRepositoryType,
    pub github_app_installation_id: Option<String>,
    pub organization_name: Option<String>,
    pub repository_name: Option<String>,
}

/// One pull request, reviewed because someone asked in Code (`ProductionReviewAsk`).
#[derive(Debug, Clone)]
pub struct ProductionReviewAsk {
    db: std::sync::Arc<ou_db_pg::PgService>,
    hosts: ProductionReviewHosts,
    queue: ProductionReviewQueue,
    trigger: Option<ProductionReviewGitHubTrigger>,
    poller: ProductionReviewPoller,
}

impl ProductionReviewAsk {
    pub fn new(
        db: std::sync::Arc<ou_db_pg::PgService>,
        hosts: ProductionReviewHosts,
        queue: ProductionReviewQueue,
        trigger: Option<ProductionReviewGitHubTrigger>,
        poller: ProductionReviewPoller,
    ) -> Self {
        Self {
            db,
            hosts,
            queue,
            trigger,
            poller,
        }
    }

    /// The queue reviews are asked on: a review asked again goes straight to it.
    pub fn queue(&self) -> &ProductionReviewQueue {
        &self.queue
    }

    /// `ask`: a review of the repository's pull request asked for now - its review task, created
    /// or asked again. Refused with a sentence a person can act on when it cannot be asked.
    pub async fn ask(
        &self,
        project_id: Uuid,
        repository: &AskedRepository,
        pull_request_number: u64,
        requested_by_user_id: Option<Uuid>,
    ) -> Result<ReviewRun, AskRefused> {
        if !repository.provider.has_production_review() {
            return Err(AskRefused::BadData(
                PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE.to_string(),
            ));
        }
        if repository.provider == CodeRepositoryType::GitHub {
            return self
                .ask_on_github(
                    project_id,
                    repository,
                    pull_request_number,
                    requested_by_user_id,
                )
                .await;
        }
        self.ask_through_connection(
            project_id,
            repository,
            pull_request_number,
            requested_by_user_id,
        )
        .await
    }

    /// A GitHub pull request, through the installation the project is bound to.
    async fn ask_on_github(
        &self,
        project_id: Uuid,
        repository: &AskedRepository,
        pull_request_number: u64,
        requested_by_user_id: Option<Uuid>,
    ) -> Result<ReviewRun, AskRefused> {
        let not_connected =
            || AskRefused::BadData(repository_not_connected_message(CodeRepositoryType::GitHub));
        let installation_id = bound_installation_id(&self.db, project_id).await?;
        let organization_name = repository.organization_name.clone().unwrap_or_default();
        let repository_name = repository.repository_name.clone().unwrap_or_default();
        let Some(installation_id) = installation_id.filter(|bound| {
            repository.github_app_installation_id.as_deref() == Some(bound.as_str())
        }) else {
            return Err(not_connected());
        };
        if organization_name.is_empty() || repository_name.is_empty() {
            return Err(not_connected());
        }
        let github = GitHubReviewedRepository {
            installation_id: installation_id.clone(),
            organization_name: organization_name.clone(),
            repository_name: repository_name.clone(),
        };
        let Some(host) = self.hosts.github(github) else {
            return Err(not_connected());
        };
        let pull_request = read_open_pull_request(&host, pull_request_number).await?;
        // Its pushes are reviewed on their own when its author can write.
        let is_author_trusted = match &self.trigger {
            Some(trigger) if !is_bot_login(Some(&pull_request.author_login)) => {
                trigger
                    .can_write(
                        &installation_id,
                        &organization_name,
                        &repository_name,
                        &pull_request.author_login,
                    )
                    .await
            }
            _ => false,
        };
        Ok(self
            .queue
            .request(&ProductionReviewRequest {
                project_id,
                code_repository_id: repository.id,
                pull_request_number: u64::try_from(pull_request.number)
                    .unwrap_or(pull_request_number),
                pull_request_title: pull_request.title.clone(),
                head_sha: pull_request.head_sha.clone(),
                is_from_fork: pull_request.is_from_fork,
                trigger: ProductionReviewTrigger::OneUptime,
                is_author_trusted,
                requested_by_login: None,
                requested_by_user_id,
                is_immediate: true,
                host: ReviewedHost::GitHub {
                    installation_id,
                    organization_name,
                    repository_name,
                },
            })
            .await?)
    }

    /// A merge request on GitLab, or a pull request on Forgejo or Gitea.
    async fn ask_through_connection(
        &self,
        project_id: Uuid,
        repository: &AskedRepository,
        pull_request_number: u64,
        requested_by_user_id: Option<Uuid>,
    ) -> Result<ReviewRun, AskRefused> {
        let Some(host) = self.hosts.open_polled(repository.id).await? else {
            return Err(AskRefused::BadData(repository_not_connected_message(
                repository.provider,
            )));
        };
        let pull_request = read_open_pull_request(&host, pull_request_number).await?;
        // Its pushes are reviewed on their own when the poll would review it: a branch of the
        // repository itself, neither a bot's nor OneUptime's own, whose author the host does not
        // say cannot write.
        let is_author_trusted = !pull_request.is_from_fork
            && !is_bot_login(Some(&pull_request.author_login))
            && !host.is_own_pull_request(&pull_request)
            && self
                .poller
                .author_write_access(repository.id, &host, &pull_request)
                .await
                != AuthorWriteAccess::CannotWrite;
        Ok(self
            .queue
            .request(&ProductionReviewRequest {
                project_id,
                code_repository_id: repository.id,
                pull_request_number: u64::try_from(pull_request.number)
                    .unwrap_or(pull_request_number),
                pull_request_title: pull_request.title.clone(),
                head_sha: pull_request.head_sha.clone(),
                is_from_fork: pull_request.is_from_fork,
                trigger: ProductionReviewTrigger::OneUptime,
                is_author_trusted,
                requested_by_login: None,
                requested_by_user_id,
                is_immediate: true,
                host: ReviewedHost::CodeHost {
                    provider: host.provider(),
                    pull_request_url: Some(pull_request.html_url.clone())
                        .filter(|url| !url.is_empty()),
                },
            })
            .await?)
    }
}

/// `readOpenPullRequest`: the pull request, read from its host now - one the host does not
/// know, or one that is closed, said plainly.
async fn read_open_pull_request(
    host: &dyn ProductionReviewHost,
    number: u64,
) -> Result<CodeHostPullRequestDetails, AskRefused> {
    let pull_request = host.get_pull_request(number).await.map_err(|error| {
        if error.is_not_found() {
            AskRefused::BadData(pull_request_not_found_message(host.provider(), number))
        } else {
            AskRefused::Failed(error.message)
        }
    })?;
    if !pull_request.is_open {
        return Err(AskRefused::BadData(pull_request_closed_message(
            host.pull_request_term(),
        )));
    }
    Ok(pull_request)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pull_requests_number_is_read_as_a_person_gives_it() {
        for (raw, number) in [
            (json!(12), Some(12)),
            (json!(12.0), Some(12)),
            (json!("12"), Some(12)),
            (json!(" #12 "), Some(12)),
            (json!("!12"), Some(12)),
            (json!("# 12"), Some(12)),
            (json!("۱۲"), Some(12)),
            (json!("٤٢"), Some(42)),
            (json!("＃１２"), Some(12)),
            (json!("！７"), Some(7)),
            (json!("999999999"), Some(999_999_999)),
            (json!("1000000000"), None),
            (json!("0"), None),
            (json!(0), None),
            (json!(-3), None),
            (json!(1.5), None),
            (json!("12a"), None),
            (json!("1 2"), None),
            (json!("##12"), None),
            (json!(""), None),
            (json!("#"), None),
            (json!(true), None),
            (json!(null), None),
            (json!(9_007_199_254_740_992_u64), None),
        ] {
            assert_eq!(read_pull_request_number(Some(&raw)), number, "{raw}");
        }
        assert_eq!(read_pull_request_number(None), None);
    }

    #[test]
    fn a_number_that_is_none_is_refused_in_the_hosts_words() {
        assert_eq!(
            pull_request_number_refused_message(CodeRepositoryType::GitHub),
            "Enter the number of a pull request, such as #12."
        );
        assert_eq!(
            pull_request_number_refused_message(CodeRepositoryType::GitLab),
            "Enter the number of a merge request, such as !12."
        );
        assert_eq!(pull_request_label(CodeRepositoryType::Forgejo, 7), "#7");
    }
}

#[cfg(test)]
#[path = "ask_tests.rs"]
mod coverage_tests;
