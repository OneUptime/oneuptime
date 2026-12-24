//! HOW A REPOSITORY IS WRITTEN WITH NO CLONE (Node's `CodeHostWriters`, with `CodeHostAccess`'
//! file reader beside it): a branch, one commit of whole files, and a pull (or merge) request,
//! the same wherever the repository is hosted.
//!
//! A GitHub repository is written through the App's installation, once that is the project's; a
//! GitLab, Forgejo or Gitea one through its connection. A Git server has no API for any of it.
//! What may be written, and to which branch, is the caller's rule. A commit held to the files as
//! they were read is made by the host only while each still is.

use std::fmt;
use std::sync::Arc;

use ou_code_host::code_owners::CodeOwnerReviewers;
use ou_code_host::github::app::code_writer::CodeWriter;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::{FixPullRequest, GitHubApp, GitHubAppError};
use ou_code_host::github::binding::is_installation_bound_to_project;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use ou_code_host::hosts::types::CodeHostOpenedPullRequest;
use ou_code_host::hosts::writes::{
    CodeHostBranch, CodeHostCommitMade, CodeHostFileBlob, CodeHostFileContent,
    CodeHostFileExpected, CodeHostFileWrite,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::pull_request_state::PullRequestState;
use uuid::Uuid;

use super::host::RepositoryReaders;
use crate::code_fix::reviewers::{ask_on_code_host, ask_on_github, NewPullRequest};

/// A repository to write to, as its row names it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WrittenRepository<'a> {
    pub(crate) id: Uuid,
    pub(crate) kind: CodeRepositoryType,
    pub(crate) organization_name: Option<&'a str>,
    pub(crate) repository_name: Option<&'a str>,
    /// The GitHub App installation it was connected through.
    pub(crate) installation_id: Option<&'a str>,
}

/// Why a repository cannot be written now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotOpened {
    /// OneUptime does not reach it (`CodeHostWriterGap.NotReached`): its connection is not
    /// usable, or its installation is not the project's.
    NotReached,
    /// It could not be told, or its host refused, in these words.
    Failed(String),
}

impl fmt::Display for NotOpened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotReached => f.write_str("Code host writer unavailable (NotReached)."),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// Why a commit was not made. Nothing was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotCommitted {
    /// Files it was held to changed after they were read.
    FilesMoved {
        /// Those files: every one it was held to where the host does not say which.
        file_paths: Vec<String>,
        /// The host's words.
        message: String,
    },
    /// Another reason, in the host's words.
    Failed(String),
}

impl fmt::Display for NotCommitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FilesMoved { message, .. } | Self::Failed(message) => f.write_str(message),
        }
    }
}

/// The writer of one repository.
pub(crate) enum RepositoryWriter<'a> {
    /// On GitHub, through the App's installation bound to the project.
    GitHub(Box<GitHubWriter<'a>>),
    /// On GitLab, Forgejo or Gitea, through the repository's connection.
    Connection(Box<CodeHostConnectionApi>),
}

/// A GitHub repository's side of [`RepositoryWriter`].
pub(crate) struct GitHubWriter<'a> {
    pub(super) app: &'a Arc<GitHubApp>,
    writer: CodeWriter<'a>,
    pub(super) installation_id: String,
    pub(super) organization_name: String,
    pub(super) repository_name: String,
}

impl GitHubWriter<'_> {
    fn repository(&self) -> ConversationRepository<'_> {
        ConversationRepository {
            installation_id: &self.installation_id,
            organization_name: &self.organization_name,
            repository_name: &self.repository_name,
        }
    }
}

fn on_github(error: GitHubAppError) -> String {
    error.to_string()
}

fn on_code_host(error: CodeHostHttpError) -> String {
    error.message
}

impl RepositoryReaders {
    /// The writer of `repository`, one of the project's (`CodeHostWriters.open`), or why there
    /// is none.
    pub(crate) async fn writer(
        &self,
        project_id: Uuid,
        repository: WrittenRepository<'_>,
    ) -> Result<RepositoryWriter<'_>, NotOpened> {
        let failed = |why: String| NotOpened::Failed(why);
        if repository.kind != CodeRepositoryType::GitHub {
            let code_hosts = self.code_hosts().ok_or(NotOpened::NotReached)?;
            let api = code_hosts
                .connection_api(&repository.id.to_string())
                .await
                .map_err(|error| failed(error.to_string()))?
                .ok_or(NotOpened::NotReached)?;
            return Ok(RepositoryWriter::Connection(Box::new(api)));
        }
        let app = self.github_app().ok_or(NotOpened::NotReached)?;
        let named = |name: Option<&str>| {
            name.filter(|name| !name.is_empty())
                .map(str::to_string)
                .ok_or(NotOpened::NotReached)
        };
        let installation_id = named(repository.installation_id)?;
        let organization_name = named(repository.organization_name)?;
        let repository_name = named(repository.repository_name)?;
        // A row merely names an installation: it is written through only when it is this
        // project's.
        if !is_installation_bound_to_project(self.service(), project_id, &installation_id)
            .await
            .map_err(|error| failed(error.to_string()))?
        {
            return Err(NotOpened::NotReached);
        }
        let writer = app
            .code_writer(ConversationRepository {
                installation_id: &installation_id,
                organization_name: &organization_name,
                repository_name: &repository_name,
            })
            .await
            .map_err(|error| failed(on_github(error)))?;
        Ok(RepositoryWriter::GitHub(Box::new(GitHubWriter {
            app,
            writer,
            installation_id,
            organization_name,
            repository_name,
        })))
    }
}

impl RepositoryWriter<'_> {
    /// The host's kind.
    fn kind(&self) -> CodeRepositoryType {
        match self {
            Self::GitHub(_) => CodeRepositoryType::GitHub,
            Self::Connection(api) => api.kind,
        }
    }

    /// The host's word for a pull request: "merge request" on GitLab.
    pub(crate) fn pull_request_term(&self) -> &'static str {
        self.kind().pull_request_term()
    }

    /// The branch the host itself says is the default (`getDefaultBranchName`): not the copy
    /// OneUptime keeps.
    pub(crate) async fn default_branch_name(&mut self) -> Result<String, String> {
        match self {
            Self::GitHub(github) => github.writer.default_branch_name().await.map_err(on_github),
            Self::Connection(api) => api.default_branch_name().await.map_err(on_code_host),
        }
    }

    /// The branch of this name, with whether the host protects it; none when it is not there
    /// (`getBranch`).
    pub(crate) async fn branch(
        &mut self,
        branch_name: &str,
    ) -> Result<Option<CodeHostBranch>, String> {
        match self {
            Self::GitHub(github) => github.writer.branch(branch_name).await.map_err(on_github),
            Self::Connection(api) => api.branch(branch_name).await.map_err(on_code_host),
        }
    }

    /// The file at `file_path` on `reference`, a branch or a commit, with its version
    /// (`CodeHostReader.getFileContent`): none when there is no such file, it is a folder, or it
    /// is binary.
    pub(crate) async fn file_content(
        &mut self,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileContent>, String> {
        match self {
            Self::GitHub(github) => github
                .writer
                .file_content(reference, file_path)
                .await
                .map_err(on_github),
            Self::Connection(api) => api
                .file_content(reference, file_path)
                .await
                .map_err(on_code_host),
        }
    }

    /// What a commit on `branch_name` would find at each path now (`getFileBlobShas`).
    pub(crate) async fn file_blobs(
        &mut self,
        branch_name: &str,
        file_paths: &[String],
    ) -> Vec<CodeHostFileBlob> {
        match self {
            Self::GitHub(github) => github.writer.file_blob_shas(branch_name, file_paths).await,
            Self::Connection(api) => api.file_blobs(branch_name, file_paths).await,
        }
    }

    /// A branch made from another: false when one of its name is there (`createBranch`).
    pub(crate) async fn create_branch(
        &mut self,
        branch_name: &str,
        from_branch_name: &str,
    ) -> Result<bool, String> {
        match self {
            Self::GitHub(github) => github
                .writer
                .create_branch(branch_name, from_branch_name)
                .await
                .map_err(on_github),
            Self::Connection(api) => api
                .create_branch(branch_name, from_branch_name)
                .await
                .map_err(on_code_host),
        }
    }

    /// One commit writing each file whole, held to `expected` (`commitFiles`).
    pub(crate) async fn commit_files(
        &mut self,
        branch_name: &str,
        commit_message: &str,
        files: &[CodeHostFileWrite],
        expected: &[CodeHostFileExpected],
    ) -> Result<CodeHostCommitMade, NotCommitted> {
        match self {
            Self::GitHub(github) => github
                .writer
                .commit_files(branch_name, commit_message, files, expected)
                .await
                .map_err(|error| match error {
                    GitHubAppError::FilesMoved {
                        file_paths,
                        message,
                    } => NotCommitted::FilesMoved {
                        file_paths,
                        message,
                    },
                    error => NotCommitted::Failed(on_github(error)),
                }),
            Self::Connection(api) => api
                .commit_files(branch_name, commit_message, files, expected)
                .await
                .map_err(|error| match error.kind {
                    CodeHostHttpErrorKind::FilesMoved => NotCommitted::FilesMoved {
                        file_paths: expected.iter().map(|file| file.file_path.clone()).collect(),
                        message: error.message,
                    },
                    _ => NotCommitted::Failed(on_code_host(error)),
                }),
        }
    }

    /// The pull (or merge) request, ready for review (`openPullRequest`).
    pub(crate) async fn open_pull_request(
        &mut self,
        base_branch_name: &str,
        head_branch_name: &str,
        title: &str,
        body: &str,
    ) -> Result<CodeHostOpenedPullRequest, String> {
        match self {
            Self::GitHub(github) => github
                .app
                .open_fix_pull_request(&FixPullRequest {
                    installation_id: &github.installation_id,
                    organization_name: &github.organization_name,
                    repository_name: &github.repository_name,
                    base_branch_name,
                    head_branch_name,
                    title,
                    body,
                })
                .await
                .map(|opened| CodeHostOpenedPullRequest {
                    id: opened.id,
                    number: opened.number,
                    html_url: opened.html_url,
                    state: PullRequestState::Open,
                })
                .map_err(on_github),
            Self::Connection(api) => api
                .open_pull_request(base_branch_name, head_branch_name, title, body)
                .await
                .map_err(on_code_host),
        }
    }

    /// Asks the owners of the files a pull request changes for a review
    /// ([`crate::code_fix::reviewers`]): who was asked. Nothing here fails it.
    pub(crate) async fn ask_code_owners(
        &mut self,
        pull_request: NewPullRequest<'_>,
    ) -> CodeOwnerReviewers {
        let kind = self.kind();
        match self {
            Self::GitHub(github) => {
                ask_on_github(github.app, github.repository(), pull_request).await
            }
            Self::Connection(api) => ask_on_code_host(api, kind, pull_request).await,
        }
    }
}
