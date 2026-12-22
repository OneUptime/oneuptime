//! A repository's Git server, reached through the repository's connection (Node's
//! `CodeHostAccess.getConnectionApi`): GitLab's or Forgejo's API with the connection's
//! token, while the connection is usable - the repository's project's, of its host, with
//! credentials, and not refused - and OneUptime's server reaches the server. What each call
//! answered is settled on the connection (`callThroughConnection`): a refused token marks
//! it refused, so its repositories show as not connected, and an answer after one clears
//! that.
//!
//! A plain Git repository has no such API: what is read of one - its branches - is read with
//! Git's own protocol, through its connection too ([`CodeHostConnectionApi::for_reading`]). One
//! on Azure DevOps has its file API beside it, which takes the credentials Git signs in with:
//! its tree is read there ([`crate::hosts::azure_devops`]).

use std::fmt;
use std::sync::Arc;

use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connections::{
    mark_accepted, mark_refused, read_credentials, CodeRepositoryConnection, CONNECTION_COLUMNS,
    CONNECTION_TABLE,
};
use crate::hosts::address::trim_trailing_slashes;
use crate::hosts::azure_devops::AzureDevOpsApi;
use crate::hosts::failing_ci::HostFailingCi;
use crate::hosts::forgejo::ForgejoApi;
use crate::hosts::gitlab::GitLabApi;
use crate::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind, CodeHostTransport};
use crate::hosts::smart_http::GitSmartHttp;
use crate::hosts::types::CodeHostOpenedPullRequest;
use crate::hosts::types::{
    is_commit_sha, CodeHostBranchNames, CodeHostChangedFile, CodeHostChangedFiles,
    CodeHostCommitFile, CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestDetails,
    CodeHostPullRequestStatus, CodeHostPullRequestSummary, MAX_BRANCH_NAMES,
};
use crate::hosts::writes::{
    CodeHostBranch, CodeHostCommitMade, CodeHostFileBlob, CodeHostFileContent,
    CodeHostFileExpected, CodeHostFileVersion, CodeHostFileWrite,
};
use crate::kind::CodeRepositoryType;
use crate::{object, table, uuid_of};

/// The table repositories are kept in.
const REPOSITORY_TABLE: &str = "CodeRepository";

/// What of a repository its server is reached with (`CODE_HOST_REPOSITORY_SELECT`).
const REPOSITORY_COLUMNS: [&str; 8] = [
    "_id",
    "projectId",
    "repositoryHostedAt",
    "organizationName",
    "repositoryName",
    "repositoryUrl",
    "gitLabProjectId",
    "codeRepositoryConnectionId",
];

/// A repository's server, reached through its connection (`CodeHostConnectionApi`).
pub struct CodeHostConnectionApi {
    /// The repository.
    pub repository_id: Uuid,
    /// Its host: GitLab, or Forgejo (which reads Gitea too) - or Git, when it is only read.
    pub kind: CodeRepositoryType,
    /// Where a person reads it.
    pub web_url: String,
    /// Who the connection's token is on the server.
    pub account_login: Option<String>,
    /// What the server said it is (Forgejo, Gitea, Codeberg).
    pub host_product: Option<String>,
    /// GitLab's API, for a GitLab repository.
    pub gitlab: Option<GitLabApi>,
    /// The GitLab project: its id, else its path.
    pub gitlab_project: String,
    /// Forgejo's and Gitea's API, for one of theirs.
    pub forgejo: Option<ForgejoApi>,
    /// A plain Git repository, read with Git's own protocol.
    pub git: Option<GitSmartHttp>,
    /// A Git repository on Azure DevOps: its files, through the file API beside it.
    pub azure_devops: Option<AzureDevOpsApi>,
    /// The repository's owner path.
    pub owner: String,
    /// Its own name.
    pub name: String,
    connection: CodeRepositoryConnection,
    db: Arc<PgService>,
}

/// What this repository's server has no API for.
fn not_read() -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::Rejected,
        "This repository's Git server has no API OneUptime reads that with.",
    )
}

/// What this repository's server has no API OneUptime writes through for.
fn not_written() -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::Rejected,
        "This repository's Git server has no API OneUptime writes through.",
    )
}

/// The token is the connection's, which is never printed.
impl fmt::Debug for CodeHostConnectionApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHostConnectionApi")
            .field("repository_id", &self.repository_id)
            .field("kind", &self.kind)
            .field("web_url", &self.web_url)
            .field("account_login", &self.account_login)
            .field("host_product", &self.host_product)
            .field("gitlab_project", &self.gitlab_project)
            .field("owner", &self.owner)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CodeHostConnectionApi {
    /// The server of repository `repository_id`, read as OneUptime itself - or none while it
    /// cannot be reached through its connection: not GitLab's, Forgejo's or Gitea's, on no
    /// connection or one that is not usable, or on a server only a project's own Runner
    /// reaches (`getConnectionApi`).
    pub async fn for_repository(
        db: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        repository_id: Uuid,
    ) -> Result<Option<Self>, DbError> {
        let api = Self::for_reading(db, transport, repository_id).await?;
        Ok(api.filter(|api| api.kind.uses_access_token()))
    }

    /// As [`Self::for_repository`], for reading the repository's code alone, which a plain Git
    /// repository's server answers too (`CodeHostAccess.getReader`).
    pub async fn for_reading(
        db: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        repository_id: Uuid,
    ) -> Result<Option<Self>, DbError> {
        let root = InteractionProps::root();
        let found = db
            .find_by(
                table(REPOSITORY_TABLE)?,
                object([("_id", json!(repository_id.to_string()))]),
                Some(&select(&REPOSITORY_COLUMNS)),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?;
        let Some(repository) = found.rows.first() else {
            return Ok(None);
        };
        let kind =
            CodeRepositoryType::read(repository.get("repositoryHostedAt").and_then(Value::as_str));
        let (Some(project_id), Some(connection_id)) = (
            uuid_of(repository.get("projectId")),
            uuid_of(repository.get("codeRepositoryConnectionId")),
        ) else {
            return Ok(None);
        };
        if kind == CodeRepositoryType::GitHub {
            return Ok(None);
        }
        let found = db
            .find_by(
                table(CONNECTION_TABLE)?,
                object([
                    ("_id", json!(connection_id.to_string())),
                    ("projectId", json!(project_id.to_string())),
                ]),
                Some(&select(&CONNECTION_COLUMNS)),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?;
        let Some(connection) = found.rows.first().map(CodeRepositoryConnection::from_row) else {
            return Ok(None);
        };
        let Some(credentials) = read_credentials(connection.credentials.as_deref()) else {
            return Ok(None);
        };
        let is_usable = connection.id.is_some()
            && connection.project_id == Some(project_id)
            && connection.provider.as_deref() == Some(kind.as_str())
            && connection.refused_at.is_none()
            && connection.is_reachable_from_server != Some(false);
        if !is_usable {
            return Ok(None);
        }
        let host_url = connection.host_url.clone().unwrap_or_default();
        let owner = text(repository, "organizationName");
        let name = text(repository, "repositoryName");
        let repository_url = text(repository, "repositoryUrl");
        let web_url = if repository_url.is_empty() {
            format!("{host_url}/{owner}/{name}")
        } else {
            repository_url
        };
        // What git clones is the address the repository was connected with.
        let clone_url = web_url.clone();
        let gitlab_project = match text(repository, "gitLabProjectId") {
            id if !id.is_empty() => id,
            _ if !owner.is_empty() && !name.is_empty() => format!("{owner}/{name}"),
            _ => String::new(),
        };
        let host_product = connection
            .host_product
            .clone()
            .filter(|product| !product.is_empty());
        Ok(Some(Self {
            repository_id,
            kind,
            web_url,
            account_login: connection
                .account_login
                .clone()
                .filter(|login| !login.is_empty()),
            gitlab: (kind == CodeRepositoryType::GitLab)
                .then(|| GitLabApi::new(&host_url, &credentials.token, transport.clone())),
            gitlab_project,
            forgejo: (kind == CodeRepositoryType::Forgejo).then(|| {
                ForgejoApi::new(
                    &host_url,
                    &credentials.token,
                    transport.clone(),
                    host_product.as_deref(),
                )
            }),
            git: (kind == CodeRepositoryType::Git).then(|| {
                GitSmartHttp::new(
                    &clone_url,
                    &credentials.username,
                    &credentials.token,
                    transport.clone(),
                )
            }),
            // A Git repository on Azure DevOps (Services, or a Server of the project's own):
            // its files, with the credentials Git signs in with. None for any other Git server.
            azure_devops: (kind == CodeRepositoryType::Git)
                .then(|| {
                    AzureDevOpsApi::for_clone_url(
                        &clone_url,
                        &credentials.username,
                        &credentials.token,
                        transport.clone(),
                    )
                })
                .flatten(),
            host_product,
            owner,
            name,
            connection,
            db,
        }))
    }

    /// The repository's branch names, as its server lists them (`listBranchNames`): those
    /// whose names start with `search`, at most `limit`.
    pub async fn branch_names(
        &mut self,
        search: &str,
        limit: usize,
    ) -> Result<CodeHostBranchNames, CodeHostHttpError> {
        let listed = match (&self.gitlab, &self.forgejo, &self.git) {
            (Some(gitlab), _, _) => {
                gitlab
                    .branch_names(&self.gitlab_project, search, limit)
                    .await
            }
            (None, Some(forgejo), _) => {
                forgejo
                    .branch_names(&self.owner, &self.name, search, limit)
                    .await
            }
            (None, None, Some(git)) => git.get_refs().await.map(|refs| {
                let limit = limit.clamp(1, MAX_BRANCH_NAMES);
                let mut names: Vec<String> = refs
                    .branches
                    .into_iter()
                    .map(|branch| branch.name)
                    .filter(|name| name.starts_with(search.trim()))
                    .collect();
                let is_complete = names.len() <= limit;
                names.truncate(limit);
                CodeHostBranchNames { names, is_complete }
            }),
            (None, None, None) => Err(not_read()),
        };
        self.settle(listed).await
    }

    /// Whether the repository has the branch `name` now (`getBranch`).
    pub async fn has_branch(&mut self, name: &str) -> Result<bool, CodeHostHttpError> {
        let found = match (&self.gitlab, &self.forgejo, &self.git) {
            (Some(gitlab), _, _) => gitlab.has_branch(&self.gitlab_project, name).await,
            (None, Some(forgejo), _) => forgejo.has_branch(&self.owner, &self.name, name).await,
            (None, None, Some(git)) => git
                .get_refs()
                .await
                .map(|refs| refs.branches.iter().any(|branch| branch.name == name)),
            (None, None, None) => Err(not_read()),
        };
        self.settle(found).await
    }

    /// Whether OneUptime reads here which commits contain which (`canCompareCommits`): on
    /// GitLab, Forgejo and Gitea. A plain Git server has no API for it.
    pub fn can_compare_commits(&self) -> bool {
        self.gitlab.is_some() || self.forgejo.is_some()
    }

    /// Whether `containing` holds `commit` - is it, or descends from it (`containsCommit`). A
    /// commit the repository does not have is a `NotFound` error.
    pub async fn contains_commit(
        &mut self,
        commit: &str,
        containing: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let contains = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .contains_commit(&self.gitlab_project, commit, containing)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .contains_commit(&self.owner, &self.name, commit, containing)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(contains).await
    }

    /// Every file in the repository at `reference`, by its path (`getTreePaths`). A plain Git
    /// server has no API that lists them.
    pub async fn tree_paths(&mut self, reference: &str) -> Result<Vec<String>, CodeHostHttpError> {
        // Azure DevOps' file API takes the credentials Git signs in with, but it is not Git:
        // whether the server refuses them is for Git's own reads to say, so a read it refuses
        // fails on its own and marks nothing on the connection.
        if let Some(azure_devops) = &self.azure_devops {
            return azure_devops
                .tree_paths(reference, is_commit_sha(reference))
                .await;
        }
        let paths = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.tree_paths(&self.gitlab_project, reference).await,
            (None, Some(forgejo)) => forgejo.tree_paths(&self.owner, &self.name, reference).await,
            (None, None) => Err(not_read()),
        };
        self.settle(paths).await
    }

    /// The text of the file at `file_path` on `reference`, a branch or a commit
    /// (`getFileContent`): none when there is no such file, it is a folder, or it is binary. A
    /// plain Git server has no API that reads one.
    pub async fn file_text(
        &mut self,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        // As for its tree: Azure DevOps' file API is not Git, and a read it refuses marks
        // nothing on the connection.
        if let Some(azure_devops) = &self.azure_devops {
            return azure_devops
                .file_text(reference, is_commit_sha(reference), file_path)
                .await;
        }
        let text = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .file_text(&self.gitlab_project, reference, file_path)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .file_text(&self.owner, &self.name, reference, file_path)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(text).await
    }

    /// The pull (or merge) request `number`, as a command on it is carried out.
    pub async fn pull_request(
        &mut self,
        number: i64,
    ) -> Result<CodeHostPullRequestDetails, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.get_merge_request(&self.gitlab_project, number).await,
            (None, Some(forgejo)) => {
                forgejo
                    .get_pull_request(&self.owner, &self.name, number)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The pull (or merge) request `number`'s state, with the commit it landed as once merged
    /// (`CodeHostReader.getPullRequestState`, its CI left unread): a linked pull request
    /// followed to its merge.
    pub async fn pull_request_state(
        &mut self,
        number: i64,
    ) -> Result<CodeHostPullRequestStatus, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .get_merge_request_state(&self.gitlab_project, number)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .get_pull_request_state(&self.owner, &self.name, number)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The files the pull (or merge) request `number` changes, as far as `max_files`.
    pub async fn pull_request_files(
        &mut self,
        number: i64,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .merge_request_files(&self.gitlab_project, number, max_files)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .pull_request_files(&self.owner, &self.name, number, max_files)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// What the failing CI of the pull (or merge) request `number`, whose branch is
    /// `head_ref_name`, said.
    pub async fn failing_ci(
        &mut self,
        number: i64,
        head_ref_name: &str,
    ) -> Result<HostFailingCi, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.failing_pipeline(&self.gitlab_project, number).await,
            (None, Some(forgejo)) => {
                forgejo
                    .failing_statuses(&self.owner, &self.name, head_ref_name)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The commits from `base` to `head`, newest first, and the files they changed
    /// (`compareCommits`).
    pub async fn compare_commits(
        &mut self,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .compare_commits(&self.gitlab_project, base, head)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .compare_commits(&self.owner, &self.name, base, head)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// One commit, and the files it changed (`getCommit`).
    pub async fn commit(
        &mut self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.get_commit(&self.gitlab_project, sha).await,
            (None, Some(forgejo)) => forgejo.get_commit(&self.owner, &self.name, sha).await,
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// One commit, and the files it changed with their diffs where the server gives them
    /// (`getCommitWithPatches`).
    pub async fn commit_with_patches(
        &mut self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostChangedFile>), CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .get_commit_with_patches(&self.gitlab_project, sha)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .get_commit_with_patches(&self.owner, &self.name, sha)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The recent commits that touched `file_path`, newest first, at `reference` when one is
    /// given (`listCommitsForFile`).
    pub async fn commits_of_file(
        &mut self,
        file_path: &str,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CodeHostCommitSummary>, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .list_commits_for_file(&self.gitlab_project, file_path, reference, limit)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .list_commits_for_file(&self.owner, &self.name, file_path, reference, limit)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The pull (or merge) requests a commit came from (`listMergeRequestsOfCommit`,
    /// `getPullRequestOfCommit`).
    pub async fn pull_requests_of_commit(
        &mut self,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .list_merge_requests_of_commit(&self.gitlab_project, sha)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .get_pull_request_of_commit(&self.owner, &self.name, sha)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// The branch the server itself says is the default, not a stored copy
    /// (`CodeHostWriter.getDefaultBranchName`).
    pub async fn default_branch_name(&mut self) -> Result<String, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.default_branch_name(&self.gitlab_project).await,
            (None, Some(forgejo)) => forgejo.default_branch_name(&self.owner, &self.name).await,
            (None, None) => Err(not_written()),
        };
        self.settle(read).await
    }

    /// A branch's head and protection, or none when it is not there
    /// (`CodeHostWriter.getBranch`).
    pub async fn branch(
        &mut self,
        branch_name: &str,
    ) -> Result<Option<CodeHostBranch>, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => gitlab.branch(&self.gitlab_project, branch_name).await,
            (None, Some(forgejo)) => forgejo.branch(&self.owner, &self.name, branch_name).await,
            (None, None) => Err(not_written()),
        };
        self.settle(read).await
    }

    /// A branch made from `from_branch_name` (`CodeHostWriter.createBranch`): false when one of
    /// its name is there already.
    pub async fn create_branch(
        &mut self,
        branch_name: &str,
        from_branch_name: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let made = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .create_branch(&self.gitlab_project, branch_name, from_branch_name)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .create_branch(&self.owner, &self.name, branch_name, from_branch_name)
                    .await
            }
            (None, None) => Err(not_written()),
        };
        self.settle(made).await
    }

    /// The text of the file at `file_path` on `reference`, a branch or a commit, with its blob
    /// SHA (`CodeHostReader.getFileContent`): none when there is no such file, it is a folder,
    /// or it is binary.
    pub async fn file_content(
        &mut self,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileContent>, CodeHostHttpError> {
        let read = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .file_content(&self.gitlab_project, reference, file_path)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .file_content(&self.owner, &self.name, reference, file_path)
                    .await
            }
            (None, None) => Err(not_read()),
        };
        self.settle(read).await
    }

    /// What a commit made on `reference` now would find at each path
    /// (`CodeHostWriter.getFileBlobShas`): one answer per path, in their order - the file's blob
    /// SHA (and on GitLab the last commit that changed it), none where there is no file, or why
    /// it could not be read, in the words the server's API gave. One path that cannot be read
    /// never stops the others.
    pub async fn file_blobs(
        &mut self,
        reference: &str,
        file_paths: &[String],
    ) -> Vec<CodeHostFileBlob> {
        let mut blobs = Vec::with_capacity(file_paths.len());
        for file_path in file_paths {
            let read = match (&self.gitlab, &self.forgejo) {
                (Some(gitlab), _) => {
                    gitlab
                        .file_version(&self.gitlab_project, reference, file_path)
                        .await
                }
                (None, Some(forgejo)) => forgejo
                    .file_sha(&self.owner, &self.name, reference, file_path)
                    .await
                    .map(|sha| {
                        sha.map(|blob_sha| CodeHostFileVersion {
                            blob_sha,
                            last_commit_id: None,
                        })
                    }),
                (None, None) => Err(not_written()),
            };
            blobs.push(match self.settle(read).await {
                Ok(version) => CodeHostFileBlob::Found {
                    file_path: file_path.clone(),
                    last_commit_id: version
                        .as_ref()
                        .and_then(|version| version.last_commit_id.clone()),
                    blob_sha: version.map(|version| version.blob_sha),
                },
                Err(error) => CodeHostFileBlob::Unreadable {
                    file_path: file_path.clone(),
                    failure: Some(error.message)
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| "The server could not be reached.".to_string()),
                },
            });
        }
        blobs
    }

    /// One commit on `branch_name` that writes each file whole, held to the files as they were
    /// read (`CodeHostWriter.commitFiles`): GitLab by the last commit of each, Forgejo and Gitea
    /// by its blob. A file that moved refuses it, and nothing is written.
    pub async fn commit_files(
        &mut self,
        branch_name: &str,
        commit_message: &str,
        files: &[CodeHostFileWrite],
        expected: &[CodeHostFileExpected],
    ) -> Result<CodeHostCommitMade, CodeHostHttpError> {
        let made = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .commit_files(
                        &self.gitlab_project,
                        branch_name,
                        commit_message,
                        files,
                        expected,
                    )
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .commit_files(
                        &self.owner,
                        &self.name,
                        branch_name,
                        commit_message,
                        files,
                        expected,
                    )
                    .await
            }
            (None, None) => Err(not_written()),
        };
        self.settle(made).await
    }

    /// A pull (or merge) request of `head_branch_name` into `base_branch_name`, ready for review
    /// (`CodeHostWriter.openPullRequest`); its address made from the repository's when the
    /// server answered none.
    pub async fn open_pull_request(
        &mut self,
        base_branch_name: &str,
        head_branch_name: &str,
        title: &str,
        body: &str,
    ) -> Result<CodeHostOpenedPullRequest, CodeHostHttpError> {
        let opened = match (&self.gitlab, &self.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .create_merge_request(
                        &self.gitlab_project,
                        head_branch_name,
                        base_branch_name,
                        title,
                        body,
                    )
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .create_pull_request(
                        &self.owner,
                        &self.name,
                        head_branch_name,
                        base_branch_name,
                        title,
                        body,
                    )
                    .await
            }
            (None, None) => Err(not_written()),
        };
        let mut opened = self.settle(opened).await?;
        if opened.html_url.is_empty() {
            opened.html_url = self.pull_request_url(opened.number);
        }
        Ok(opened)
    }

    /// Settles what one call to the server answered on the connection: a refused token
    /// marks it refused, any answer clears that (`callThroughConnection`).
    pub async fn settle<T>(
        &mut self,
        answer: Result<T, CodeHostHttpError>,
    ) -> Result<T, CodeHostHttpError> {
        match &answer {
            Ok(_) => mark_accepted(&self.db, &mut self.connection).await,
            Err(error) if error.is_credential_refusal() => {
                mark_refused(&self.db, &mut self.connection).await;
            }
            Err(_) => {}
        }
        answer
    }

    /// Where a person reads the pull (or merge) request `number`, when the server answered
    /// none.
    pub fn pull_request_url(&self, number: i64) -> String {
        let path = if self.kind == CodeRepositoryType::GitLab {
            "-/merge_requests"
        } else {
            "pulls"
        };
        format!("{}/{path}/{number}", trim_trailing_slashes(&self.web_url))
    }
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

fn text(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}
