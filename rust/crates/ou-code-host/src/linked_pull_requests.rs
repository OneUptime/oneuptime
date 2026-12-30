//! A PULL REQUEST A PERSON LINKED to what it fixes, read through its repository (Node's
//! `LinkedPullRequestReader`, #10604): its state - open, merged with the commit it merged as
//! and when, or closed - through the repository's own reader: a GitHub repository's as the
//! OneUptime GitHub App installed on the project, a GitLab, Forgejo or Gitea repository's
//! through its connection. A repository OneUptime has no such reader for is not followed.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use uuid::Uuid;

use crate::github::app::pull_request_sync::LinkedPullRequestMerge;
use crate::github::app::GitHubApp;
use crate::github::binding::bound_installation_id;
use crate::hosts::connection_api::CodeHostConnectionApi;
use crate::hosts::http::{CodeHostHttpErrorKind, CodeHostTransport};
use crate::kind::CodeRepositoryType;
use crate::pull_request_state::PullRequestState;

/// Why a linked pull request could not be read (`LinkedPullRequestReadProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedPullRequestReadProblem {
    /// The repository's connection cannot read its pull requests: OneUptime has no reader for
    /// it, or the reader cannot follow pull requests.
    NotFollowed,
    /// The host has no such pull request, or the repository's connection cannot see it.
    NotFound,
    /// Reading it failed, for the reason given (for the log, never for the person).
    ReadFailed(String),
}

/// A connected repository, as a pull request linked in it is read (`CodeRepository`, with
/// what `CODE_HOST_REPOSITORY_SELECT` reads of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRepository {
    /// The repository.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Where it is hosted (`repositoryHostedAt`, read as `CodeHost.readType` reads it).
    pub kind: CodeRepositoryType,
    /// Its owner and name on the host.
    pub organization_name: Option<String>,
    pub repository_name: Option<String>,
    /// The GitHub App installation it was connected through, for a GitHub repository.
    pub github_app_installation_id: Option<String>,
}

/// A linked pull request's state, as its host answered (`CodeHostPullRequestState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPullRequestState {
    /// Open, merged or closed.
    pub state: PullRequestState,
    /// The commit it merged as, once merged, when the host says one.
    pub merge_commit_sha: Option<String>,
    /// When it merged, when the host says.
    pub merged_at: Option<DateTime<Utc>>,
}

/// What reads a linked pull request's state (`LinkedPullRequestReader.readState`).
#[async_trait]
pub trait LinkedPullRequestStates: Send + Sync + fmt::Debug {
    /// The state of the pull request `number` of `repository`, or why it could not be read.
    async fn read_state(
        &self,
        repository: &LinkedRepository,
        number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem>;
}

/// The reader the model hooks are handed before the database service it reads exists: the
/// server fills it once it has built the service. Until then every read fails saying so; a
/// clone shares what fills it.
#[derive(Debug, Clone, Default)]
pub struct LinkedPullRequestsRelay {
    reader: Arc<OnceLock<Arc<dyn LinkedPullRequestStates>>>,
}

impl LinkedPullRequestsRelay {
    /// A relay not filled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay with `reader`, for every clone of it: `false`, and nothing changes, when
    /// it was filled already.
    pub fn fill(&self, reader: Arc<dyn LinkedPullRequestStates>) -> bool {
        self.reader.set(reader).is_ok()
    }
}

#[async_trait]
impl LinkedPullRequestStates for LinkedPullRequestsRelay {
    async fn read_state(
        &self,
        repository: &LinkedRepository,
        number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem> {
        match self.reader.get() {
            Some(reader) => reader.read_state(repository, number).await,
            None => Err(LinkedPullRequestReadProblem::ReadFailed(
                "no reader of linked pull requests is set up in this process".to_string(),
            )),
        }
    }
}

/// The reader OneUptime's server reads linked pull requests with: GitHub through the GitHub
/// App, when this server is configured with one; GitLab, Forgejo and Gitea through each
/// repository's connection, over `transport`.
pub struct LinkedPullRequestReader {
    db: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
    github: Option<Arc<GitHubApp>>,
}

impl fmt::Debug for LinkedPullRequestReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkedPullRequestReader")
            .field("has_github_app", &self.github.is_some())
            .finish_non_exhaustive()
    }
}

impl LinkedPullRequestReader {
    /// Reads connections and installations with `db`, reaches Git servers through `transport`.
    pub fn new(db: Arc<PgService>, transport: Arc<dyn CodeHostTransport>) -> Self {
        Self {
            db,
            transport,
            github: None,
        }
    }

    /// The same, reading GitHub repositories as `app`.
    pub fn with_github_app(mut self, app: Arc<GitHubApp>) -> Self {
        self.github = Some(app);
        self
    }

    /// A GitHub repository's pull request, as the installation bound to its project, which
    /// must be the one it was connected through (`createGitHubReader`).
    async fn read_on_github(
        &self,
        repository: &LinkedRepository,
        number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem> {
        let Some(app) = &self.github else {
            return Err(LinkedPullRequestReadProblem::NotFollowed);
        };
        let bound = bound_installation_id(&self.db, repository.project_id)
            .await
            .map_err(|error| LinkedPullRequestReadProblem::ReadFailed(error.to_string()))?;
        let Some(installation_id) = bound.filter(|bound| {
            repository.github_app_installation_id.as_deref() == Some(bound.as_str())
        }) else {
            return Err(LinkedPullRequestReadProblem::NotFollowed);
        };
        let read = app
            .linked_pull_request_merge(
                &installation_id,
                repository.organization_name.as_deref().unwrap_or_default(),
                repository.repository_name.as_deref().unwrap_or_default(),
                number,
            )
            .await
            .map_err(|error| LinkedPullRequestReadProblem::ReadFailed(error.to_string()))?;
        match read {
            LinkedPullRequestMerge::Read(merge) => Ok(LinkedPullRequestState {
                state: merge.state,
                merge_commit_sha: merge.merge_commit_sha,
                merged_at: merge.merged_at,
            }),
            LinkedPullRequestMerge::NotFound => Err(LinkedPullRequestReadProblem::NotFound),
        }
    }

    /// A GitLab, Forgejo or Gitea repository's pull (or merge) request, through its connection
    /// (`canTrackPullRequests`: one OneUptime's server reaches, with GitLab's or Forgejo's API).
    async fn read_through_connection(
        &self,
        repository: &LinkedRepository,
        number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem> {
        let api = CodeHostConnectionApi::for_repository(
            Arc::clone(&self.db),
            Arc::clone(&self.transport),
            repository.id,
        )
        .await
        .map_err(|error| LinkedPullRequestReadProblem::ReadFailed(error.to_string()))?;
        let Some(mut api) = api.filter(|api| api.gitlab.is_some() || api.forgejo.is_some()) else {
            return Err(LinkedPullRequestReadProblem::NotFollowed);
        };
        match api.pull_request_state(number).await {
            Ok(read) => Ok(LinkedPullRequestState {
                state: read.state,
                merge_commit_sha: read.merge_commit_sha,
                merged_at: read.merged_at,
            }),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                Err(LinkedPullRequestReadProblem::NotFound)
            }
            Err(error) => Err(LinkedPullRequestReadProblem::ReadFailed(error.to_string())),
        }
    }
}

#[async_trait]
impl LinkedPullRequestStates for LinkedPullRequestReader {
    async fn read_state(
        &self,
        repository: &LinkedRepository,
        number: i64,
    ) -> Result<LinkedPullRequestState, LinkedPullRequestReadProblem> {
        match repository.kind {
            CodeRepositoryType::GitHub => self.read_on_github(repository, number).await,
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => {
                self.read_through_connection(repository, number).await
            }
            // A plain Git server has no pull requests to follow.
            CodeRepositoryType::Git => Err(LinkedPullRequestReadProblem::NotFollowed),
        }
    }
}
