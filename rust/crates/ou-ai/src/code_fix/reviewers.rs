//! THE OWNERS OF THE CODE A FIX CHANGES, ASKED TO REVIEW ITS PULL REQUEST (Node's
//! `CodeOwnersResolver`, and `CodeFixPullRequestOpener`'s `requestReviewersOnGitHub` and
//! `requestReviewersOnCodeHost`).
//!
//! A pull request OneUptime opened asks those the repository's CODEOWNERS names for the files
//! it changes, as the branch it goes into has it: at most a handful, those who own the most
//! of it first, never a bot. The pull request is open by then, so nothing here fails it: a
//! repository with no such file, or a host that does not answer, asks nobody.

use std::fmt::Display;

use ou_code_host::code_owners::{
    code_owners_search_paths, parse_code_owners, reviewers_of_paths, CodeOwnerReviewers,
    ReviewersAsk,
};
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::Value;

/// The most changed files a worker's ask is read for (`MAX_CHANGED_FILES_FOR_REVIEWERS`).
pub const MAX_CHANGED_FILES_FOR_REVIEWERS: usize = 200;

/// The longest path of one, in characters (`MAX_CHANGED_FILE_PATH_LENGTH`).
const MAX_CHANGED_FILE_PATH_LENGTH: usize = 1000;

/// The files a worker says its change touches (`readChangedFiles`), each once.
pub fn read_changed_files(value: Option<&Value>) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for path in value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
    {
        if files.len() >= MAX_CHANGED_FILES_FOR_REVIEWERS {
            break;
        }
        let fits = !path.is_empty() && path.chars().count() <= MAX_CHANGED_FILE_PATH_LENGTH;
        if fits && !files.iter().any(|known| known == path) {
            files.push(path.to_string());
        }
    }
    files
}

/// A new pull request whose reviewers are asked.
#[derive(Debug, Clone, Copy)]
pub struct NewPullRequest<'a> {
    /// Its number.
    pub number: i64,
    /// The branch it goes into, whose CODEOWNERS decides.
    pub base_ref_name: &'a str,
    /// The files it changes.
    pub changed_files: &'a [String],
}

/// Says why nobody was asked, for whoever runs the server.
fn not_asked(number: i64, error: &dyn Display) -> CodeOwnerReviewers {
    tracing::warn!("Could not ask the code owners to review pull request #{number}: {error}");
    CodeOwnerReviewers::default()
}

/// Asks the code owners of `pull_request`, opened on GitHub in `repository`: who was asked.
pub async fn ask_on_github(
    app: &GitHubApp,
    repository: ConversationRepository<'_>,
    pull_request: NewPullRequest<'_>,
) -> CodeOwnerReviewers {
    if pull_request.changed_files.is_empty() {
        return CodeOwnerReviewers::default();
    }
    let number = pull_request.number;
    let reader = match app.code_reader(repository).await {
        Ok(reader) => reader,
        Err(error) => return not_asked(number, &error),
    };
    for path in code_owners_search_paths(CodeRepositoryType::GitHub) {
        let text = match reader.file_text(pull_request.base_ref_name, path).await {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(error) => return not_asked(number, &error),
        };
        // It opened the pull request as the App, whose account is a bot's.
        let asked = reviewers_of_paths(
            &parse_code_owners(&text),
            &ReviewersAsk {
                kind: CodeRepositoryType::GitHub,
                organization_name: repository.organization_name,
                file_paths: pull_request.changed_files,
                author_login: None,
            },
        );
        if asked.is_empty() {
            break;
        }
        return match app.request_reviewers(repository, number, &asked).await {
            Ok(asked) => asked,
            Err(error) => not_asked(number, &error),
        };
    }
    CodeOwnerReviewers::default()
}

/// Asks the code owners of `pull_request`, opened on the GitLab, Forgejo or Gitea server `api`
/// reaches: who was asked. The connection's own account opened it, so it is never asked.
pub async fn ask_on_code_host(
    api: &mut CodeHostConnectionApi,
    kind: CodeRepositoryType,
    pull_request: NewPullRequest<'_>,
) -> CodeOwnerReviewers {
    if pull_request.changed_files.is_empty() {
        return CodeOwnerReviewers::default();
    }
    let number = pull_request.number;
    for path in code_owners_search_paths(kind) {
        let read = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .file_text(&api.gitlab_project, pull_request.base_ref_name, path)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .file_text(&api.owner, &api.name, pull_request.base_ref_name, path)
                    .await
            }
            (None, None) => return CodeOwnerReviewers::default(),
        };
        let text = match api.settle(read).await {
            Ok(Some(text)) => text,
            Ok(None) => continue,
            Err(error) => return not_asked(number, &error),
        };
        let asked = reviewers_of_paths(
            &parse_code_owners(&text),
            &ReviewersAsk {
                kind,
                organization_name: &api.owner,
                file_paths: pull_request.changed_files,
                author_login: api.account_login.as_deref(),
            },
        );
        if asked.is_empty() {
            break;
        }
        let taken = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => gitlab
                .request_reviewers(&api.gitlab_project, number, &asked.reviewers)
                .await
                .map(|reviewers| CodeOwnerReviewers {
                    reviewers,
                    team_reviewers: Vec::new(),
                }),
            (None, Some(forgejo)) => forgejo
                .request_reviewers(&api.owner, &api.name, number, &asked)
                .await
                .map(|()| asked),
            (None, None) => return CodeOwnerReviewers::default(),
        };
        return match api.settle(taken).await {
            Ok(asked) => asked,
            Err(error) => not_asked(number, &error),
        };
    }
    CodeOwnerReviewers::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changed_files_are_read_once_each_and_only_so_many() {
        let long = "x".repeat(MAX_CHANGED_FILE_PATH_LENGTH + 1);
        assert_eq!(
            read_changed_files(Some(&json!([" src/a.ts ", "src/a.ts", "", 7, long, "b"]))),
            vec!["src/a.ts", "b"]
        );
        let many: Vec<String> = (0..300).map(|n| format!("f{n}")).collect();
        assert_eq!(
            read_changed_files(Some(&json!(many))).len(),
            MAX_CHANGED_FILES_FOR_REVIEWERS
        );
        assert!(read_changed_files(Some(&json!("src/a.ts"))).is_empty());
        assert!(read_changed_files(None).is_empty());
    }
}

#[cfg(test)]
#[path = "reviewers_tests.rs"]
mod coverage_tests;
