//! A Forgejo or Gitea server - Codeberg among them - read with an access token through
//! its v1 API (Node's `ForgejoApi`): Forgejo keeps Gitea's API, so one client reads both.
//! Who the token is, what the server is, the repositories it can push to, a repository, its
//! branches and a file's text and version, a branch made and files committed to it, a pull
//! request opened or found open, its reviewers, its state, and the CI on a ref.

use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Map, Value};

use super::address::encode_path;
use super::api::{BackOff, CodeHostApiClient};
use super::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod, CodeHostTransport,
};
use super::types::{
    decode_base64_text, is_commit_sha, js_number, positive_integer, read_blob_paths, read_id,
    read_moment, read_string, CodeHostAccount, CodeHostBranchNames, CodeHostComment,
    CodeHostOpenedPullRequest, CodeHostPullRequestDetails, CodeHostPullRequestStatus,
    CodeHostRepository, CodeHostRepositoryPage, CodeHostServerInfo, MAX_BRANCH_NAMES,
};
use super::writes::{
    expected_of, files_moved_message, CodeHostBranch, CodeHostCommitMade, CodeHostFileContent,
    CodeHostFileExpected, CodeHostFileWrite,
};
use crate::ci_status::{CodeHostCiSummary, FixPullRequestCiCheckRunCounts};
use crate::code_owners::CodeOwnerReviewers;
use crate::pull_request_state::PullRequestState;

/// What a Forgejo or Gitea token needs, said when the server refuses it a request
/// (`FORGEJO_TOKEN_SCOPE_HINT`).
pub const FORGEJO_TOKEN_SCOPE_HINT: &str = "The token needs read and write access to repositories (write:repository) and issues (write:issue), and read access to the user (read:user).";

/// Forgejo's and Gitea's largest page (`FORGEJO_PAGE_SIZE`).
pub const FORGEJO_PAGE_SIZE: i64 = 50;

/// The files of one page of a repository's tree (`TREE_PAGE_SIZE`).
const TREE_PAGE_SIZE: i64 = 1000;

/// The pages of a repository's tree read (`MAX_TREE_PAGES`).
const MAX_TREE_PAGES: i64 = 100;

/// The pages of branches looked through for a name (`MAX_BRANCH_PAGES`).
const MAX_BRANCH_PAGES: i64 = 6;

/// The pages of open pull requests looked through for one (`MAX_OPEN_PULL_REQUEST_PAGES`).
const MAX_OPEN_PULL_REQUEST_PAGES: i64 = 5;

/// What Forgejo and Gitea say when they refuse a commit held to the files as they were read
/// (issue #6331): an update whose blob is no longer the one read, a create of a file made
/// meanwhile, an update of one deleted (`FILE_MOVED_REFUSALS`).
const FORGEJO_FILE_MOVED_REFUSALS: [&str; 3] =
    ["sha does not match", "already exists", "does not exist"];

/// A server that writes this into its version is Forgejo (`readForgejoServerProduct`).
const FORGEJO_VERSION_MARK: &str = "+gitea";

/// A Forgejo or Gitea server's API, as one token reads it.
#[derive(Debug, Clone)]
pub struct ForgejoApi {
    client: CodeHostApiClient,
    host_url: String,
}

impl ForgejoApi {
    /// The API of the server at `host_url`, read with `token` through `transport`;
    /// messages name it `provider_name`: `Forgejo`, `Gitea` or `Codeberg`.
    pub fn new(
        host_url: &str,
        token: &str,
        transport: Arc<dyn CodeHostTransport>,
        provider_name: Option<&str>,
    ) -> Self {
        Self {
            client: CodeHostApiClient::new(
                provider_name
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Forgejo"),
                format!("{host_url}/api/v1"),
                vec![("Authorization".to_string(), format!("token {token}"))],
                vec![token.to_string()],
                transport,
            )
            .with_scope_hint(FORGEJO_TOKEN_SCOPE_HINT),
            host_url: host_url.to_string(),
        }
    }

    /// The API, waiting between retries as `back_off` says.
    pub fn with_back_off(mut self, back_off: BackOff) -> Self {
        self.client = self.client.with_back_off(back_off);
        self
    }

    /// The client every request goes through.
    pub fn client(&self) -> &CodeHostApiClient {
        &self.client
    }

    /// Who the token acts as - and that the server takes it at all (`getAccount`).
    pub async fn get_account(&self) -> Result<CodeHostAccount, CodeHostHttpError> {
        let answer = self.client.get_json("/user", Vec::new()).await?;
        let user = as_object(answer.json.as_ref(), "/user")?;
        let login = read_string(user.get("login"));
        if login.is_empty() {
            return Err(bad_answer("who the access token is"));
        }
        let name = Some(read_string(user.get("full_name")))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| login.clone());
        Ok(CodeHostAccount {
            id: read_id(user.get("id")),
            login,
            name,
        })
    }

    /// What the server says it is: Forgejo writes `+gitea-` into its version
    /// (`getServerInfo`). Nothing when it does not say.
    pub async fn get_server_info(&self) -> CodeHostServerInfo {
        let Ok(answer) = self.client.get_json("/version", Vec::new()).await else {
            return CodeHostServerInfo::default();
        };
        let version = read_string(answer.json.as_ref().and_then(|json| json.get("version")));
        CodeHostServerInfo {
            product: Some(server_product(&version).to_string()),
            version: Some(version).filter(|version| !version.is_empty()),
        }
    }

    /// The repositories the token's account owns or works in, most recently updated
    /// first - or those whose names hold `search` (`listRepositories`).
    pub async fn list_repositories(
        &self,
        account_id: &str,
        search: &str,
        page: i64,
    ) -> Result<CodeHostRepositoryPage, CodeHostHttpError> {
        let page = page.max(1);
        let answer = self
            .client
            .get_json(
                "/repos/search",
                vec![
                    ("uid", Some(account_id.into())),
                    ("q", Some(search).filter(|q| !q.is_empty()).map(Into::into)),
                    ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ("page", Some(page.into())),
                    ("sort", Some("updated".into())),
                    ("order", Some("desc".into())),
                ],
            )
            .await?;
        let body = as_object(answer.json.as_ref(), "/repos/search")?;
        let entries = match body.get("data") {
            Some(Value::Array(entries)) => entries.as_slice(),
            _ => &[],
        };
        let repositories = entries
            .iter()
            .filter_map(|entry| self.read_repository(entry))
            .collect();
        let total = answer
            .headers
            .get("x-total-count")
            .and_then(|total| js_number(Some(&Value::String(total.clone()))));
        let has_more = match total {
            Some(total) => ((page * FORGEJO_PAGE_SIZE) as f64) < total,
            None => entries.len() as i64 == FORGEJO_PAGE_SIZE,
        };
        Ok(CodeHostRepositoryPage {
            repositories,
            has_more,
        })
    }

    /// A repository by the server's own id for it (`getRepositoryById`).
    pub async fn get_repository_by_id(
        &self,
        id: &str,
    ) -> Result<CodeHostRepository, CodeHostHttpError> {
        let Some(id) = positive_integer(Some(&Value::String(id.to_string()))) else {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::NotFound,
                "That is not a repository of this server.",
            ));
        };
        let answer = self
            .client
            .get_json(&format!("/repositories/{id}"), Vec::new())
            .await?;
        answer
            .json
            .as_ref()
            .and_then(|json| self.read_repository(json))
            .ok_or_else(|| bad_answer("the repository"))
    }

    /// Opens a pull request of `head_branch` into `base_branch` (`createPullRequest`).
    pub async fn create_pull_request(
        &self,
        owner: &str,
        name: &str,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
    ) -> Result<CodeHostOpenedPullRequest, CodeHostHttpError> {
        let answer = self
            .client
            .post_json(
                &format!("{}/pulls", repository_path(owner, name)),
                &json!({
                    "head": head_branch,
                    "base": base_branch,
                    "title": title,
                    "body": body,
                }),
            )
            .await?;
        let pull_request = as_object(answer.json.as_ref(), "the pull request it opened")?;
        let number = positive_integer(pull_request.get("number"))
            .ok_or_else(|| bad_answer("the pull request it opened"))?;
        let state = if pull_request.get("merged") == Some(&Value::Bool(true)) {
            PullRequestState::Merged
        } else if read_string(pull_request.get("state")) == "closed" {
            PullRequestState::Closed
        } else {
            PullRequestState::Open
        };
        Ok(CodeHostOpenedPullRequest {
            id: positive_integer(pull_request.get("id")).unwrap_or(number),
            number,
            html_url: read_string(pull_request.get("html_url")),
            state,
        })
    }

    /// A repository by its owner and name (`getRepository`).
    pub async fn get_repository(
        &self,
        owner: &str,
        name: &str,
    ) -> Result<CodeHostRepository, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(&repository_path(owner, name), Vec::new())
            .await?;
        answer
            .json
            .as_ref()
            .and_then(|json| self.read_repository(json))
            .ok_or_else(|| bad_answer("the repository"))
    }

    /// The branch the repository itself says is the default, not a stored copy
    /// (`getDefaultBranchName`).
    pub async fn default_branch_name(
        &self,
        owner: &str,
        name: &str,
    ) -> Result<String, CodeHostHttpError> {
        Ok(self.get_repository(owner, name).await?.default_branch)
    }

    /// One branch's head and protection, or none when it is not there (`getBranch`).
    pub async fn branch(
        &self,
        owner: &str,
        name: &str,
        branch_name: &str,
    ) -> Result<Option<CodeHostBranch>, CodeHostHttpError> {
        let path = format!(
            "{}/branches/{}",
            repository_path(owner, name),
            encode_path(branch_name)
        );
        let answer = match self.client.get_json(&path, Vec::new()).await {
            Ok(answer) => answer,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let branch = as_object(answer.json.as_ref(), "the branch")?;
        Ok(Some(CodeHostBranch {
            name: Some(read_string(branch.get("name")))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| branch_name.to_string()),
            head_sha: read_string(
                branch
                    .get("commit")
                    .and_then(Value::as_object)
                    .and_then(|commit| commit.get("id")),
            ),
            is_protected: branch.get("protected") == Some(&Value::Bool(true)),
        }))
    }

    /// A branch made from another (`createBranch`): true when it was made, false when a branch
    /// of that name is there already (409). The branch it is made from is sent under both of
    /// the API's names for it: `old_ref_name`, and the `old_branch_name` a server older than it
    /// reads.
    pub async fn create_branch(
        &self,
        owner: &str,
        name: &str,
        branch_name: &str,
        from_branch_name: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let made = self
            .client
            .post_json(
                &format!("{}/branches", repository_path(owner, name)),
                &json!({
                    "new_branch_name": branch_name,
                    "old_ref_name": from_branch_name,
                    "old_branch_name": from_branch_name,
                }),
            )
            .await;
        match made {
            Ok(_) => Ok(true),
            Err(error) if error.kind == CodeHostHttpErrorKind::Conflict => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The text of the file at `file_path` on `reference`, with its blob SHA
    /// (`getFileContent`): none when there is no such file, it is a folder, or it is binary.
    pub async fn file_content(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileContent>, CodeHostHttpError> {
        let Some(file) = self
            .contents_answer(owner, name, reference, file_path)
            .await?
        else {
            return Ok(None);
        };
        // A folder is a list of its entries.
        if file.get("type").and_then(Value::as_str) != Some("file") {
            return Ok(None);
        }
        let Some(encoded) = file.get("content").and_then(Value::as_str) else {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                format!("{file_path} is more than the server returns at once."),
            ));
        };
        Ok(
            decode_base64_text(encoded).map(|content| CodeHostFileContent {
                content,
                blob_sha: Some(read_string(file.get("sha"))).filter(|sha| !sha.is_empty()),
            }),
        )
    }

    /// The SHA of the file at `file_path` on `reference` - what an update of it names - or
    /// none when there is none (`getFileSha`). A folder there cannot be written as a file.
    pub async fn file_sha(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        let Some(entry) = self
            .contents_answer(owner, name, reference, file_path)
            .await?
        else {
            return Ok(None);
        };
        if !entry.is_object() || entry.get("type").and_then(Value::as_str) != Some("file") {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::Rejected,
                format!("{file_path} is a folder in the repository, not a file."),
            ));
        }
        let sha = read_string(entry.get("sha"));
        if sha.is_empty() {
            return Err(bad_answer("the file"));
        }
        Ok(Some(sha))
    }

    /// The contents API's answer for `file_path` on `reference`; none when there is nothing
    /// there.
    async fn contents_answer(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<Value>, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/contents/{}",
                    repository_path(owner, name),
                    encode_path(file_path)
                ),
                vec![("ref", Some(reference.into()))],
            )
            .await;
        match answer {
            Ok(answer) => Ok(Some(answer.json.unwrap_or(Value::Null))),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// One commit on `branch_name` that writes each file whole (`commitFiles`): the contents
    /// API's several files at once (Forgejo and Gitea 1.20 and later). Each is created, or
    /// updated where it is there already - with the SHA of the file it replaces, as the API
    /// asks - and sent in base64.
    ///
    /// A file held to how it was read (`expected`, issue #6331) is not read again: its update
    /// names the blob that was read, and its create needs the file still not there. The server
    /// refuses the whole commit otherwise - a push that landed since - and nothing is written
    /// ([`files_moved_message`]). A file it is not held to is read here and written over as it
    /// is now.
    pub async fn commit_files(
        &self,
        owner: &str,
        name: &str,
        branch_name: &str,
        commit_message: &str,
        files: &[CodeHostFileWrite],
        expected: &[CodeHostFileExpected],
    ) -> Result<CodeHostCommitMade, CodeHostHttpError> {
        let mut operations: Vec<Value> = Vec::with_capacity(files.len());
        let mut held: Vec<String> = Vec::new();
        for file in files {
            let expectation = expected_of(expected, &file.file_path);
            if expectation.is_some() {
                held.push(file.file_path.clone());
            }
            let sha = match expectation {
                Some(expectation) => expectation.blob_sha.clone(),
                None => {
                    self.file_sha(owner, name, branch_name, &file.file_path)
                        .await?
                }
            };
            let mut operation = json!({
                "operation": if sha.is_some() { "update" } else { "create" },
                "path": file.file_path,
                "content": base64::engine::general_purpose::STANDARD.encode(file.content.as_bytes()),
            });
            if let Some(sha) = sha {
                operation["sha"] = json!(sha);
            }
            operations.push(operation);
        }
        let provider = self.client.provider_name().to_string();
        let answer = match self
            .client
            .post_json(
                &format!("{}/contents", repository_path(owner, name)),
                &json!({
                    "branch": branch_name,
                    "message": commit_message,
                    "files": operations,
                }),
            )
            .await
        {
            Ok(answer) => answer,
            // A file it was held to moved since it was read: refused, nothing written.
            Err(error)
                if !held.is_empty()
                    && FORGEJO_FILE_MOVED_REFUSALS
                        .iter()
                        .any(|refusal| error.message.contains(refusal)) =>
            {
                let status = error.status;
                let moved = CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Rejected,
                    files_moved_message(
                        &held,
                        &format!("{provider} refused the commit: a file it writes changed on the branch after it was read."),
                    ),
                );
                return Err(match status {
                    Some(status) => moved.with_status(status),
                    None => moved,
                });
            }
            // The branch was just read, so a server that does not know the route is one older
            // than 1.20, which writes one file at a time.
            Err(error)
                if error.kind == CodeHostHttpErrorKind::NotFound || error.status == Some(405) =>
            {
                let status = error.status;
                let refused = CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Rejected,
                    format!("{provider} did not take the commit. Writing several files in one commit needs Forgejo or Gitea 1.20 or later."),
                );
                return Err(match status {
                    Some(status) => refused.with_status(status),
                    None => refused,
                });
            }
            Err(error) => return Err(error),
        };
        let body = as_object(answer.json.as_ref(), "the commit it made")?;
        let commit = as_object(body.get("commit"), "the commit it made")?;
        let commit_sha = read_string(commit.get("sha"));
        if !is_commit_sha(&commit_sha) {
            return Err(bad_answer("the commit it made"));
        }
        Ok(CodeHostCommitMade {
            commit_sha,
            html_url: read_string(commit.get("html_url")),
        })
    }

    /// A repository's branch names (`listBranchNames`): the first page the server lists, or -
    /// given what a person typed - those whose names start with it, looked for over the first
    /// few pages.
    pub async fn branch_names(
        &self,
        owner: &str,
        name: &str,
        search: &str,
        limit: usize,
    ) -> Result<CodeHostBranchNames, CodeHostHttpError> {
        let search = search.trim();
        let limit = limit.clamp(1, MAX_BRANCH_NAMES);
        let page_size = usize::try_from(FORGEJO_PAGE_SIZE).unwrap_or(usize::MAX);
        let mut names: Vec<String> = Vec::new();
        let mut is_complete = false;
        for page in 1..=MAX_BRANCH_PAGES {
            let answer = self
                .client
                .get_json(
                    &format!("{}/branches", repository_path(owner, name)),
                    vec![
                        ("page", Some(page.into())),
                        ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ],
                )
                .await?;
            let entries = match &answer.json {
                Some(Value::Array(entries)) => entries.as_slice(),
                _ => &[],
            };
            for entry in entries {
                let branch = read_string(entry.get("name"));
                if !branch.is_empty() && branch.starts_with(search) && !names.contains(&branch) {
                    names.push(branch);
                }
            }
            if entries.len() < page_size {
                is_complete = names.len() <= limit;
                break;
            }
            if names.len() > limit || (search.is_empty() && names.len() >= limit) {
                break;
            }
        }
        names.truncate(limit);
        Ok(CodeHostBranchNames { names, is_complete })
    }

    /// Whether the repository has the branch `branch` now (`getBranch`).
    pub async fn has_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let path = format!(
            "{}/branches/{}",
            repository_path(owner, name),
            encode_path(branch)
        );
        match self.client.get_json(&path, Vec::new()).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether `containing` holds `commit` - is it, or descends from it (`containsCommit`):
    /// the server's compare from `containing` to `commit` counts no commit then. Gitea before
    /// 1.23 compares branches and tags only, and answers a commit as not found: the history of
    /// `containing` is looked through instead ([`Self::history_contains`]).
    pub async fn contains_commit(
        &self,
        owner: &str,
        name: &str,
        commit: &str,
        containing: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let path = format!(
            "{}/compare/{}...{}",
            repository_path(owner, name),
            encode_path(containing),
            encode_path(commit)
        );
        let answer = match self.client.get_json(&path, Vec::new()).await {
            Ok(answer) => answer,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                return self.history_contains(owner, name, commit, containing).await;
            }
            Err(error) => return Err(error),
        };
        let compare = as_object(answer.json.as_ref(), "how the two commits compare")?;
        if let Some(total) = compare.get("total_commits").and_then(Value::as_f64) {
            return Ok(total == 0.0);
        }
        compare
            .get("commits")
            .and_then(Value::as_array)
            .map(Vec::is_empty)
            .ok_or_else(|| bad_answer("how the two commits compare"))
    }

    /// Every file in the repository at `reference`, by its path (`getTreePaths`), read a page
    /// at a time. Cut at [`MAX_TREE_PAGES`].
    pub async fn tree_paths(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
    ) -> Result<Vec<String>, CodeHostHttpError> {
        let mut paths = Vec::new();
        for page in 1..=MAX_TREE_PAGES {
            let answer = self
                .client
                .get_json(
                    &format!(
                        "{}/git/trees/{}",
                        repository_path(owner, name),
                        crate::js::encode_uri_component(reference)
                    ),
                    vec![
                        ("recursive", Some(true.into())),
                        ("page", Some(page.into())),
                        ("per_page", Some(TREE_PAGE_SIZE.into())),
                    ],
                )
                .await?;
            let body = answer.json.unwrap_or(Value::Null);
            let tree = body
                .get("tree")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            paths.extend(read_blob_paths(tree));
            if body.get("truncated") != Some(&Value::Bool(true)) || tree.is_empty() {
                break;
            }
        }
        Ok(paths)
    }

    /// The text of the file at `file_path` on `reference` (`getFileContent`): none when there
    /// is no such file, it is a folder, or it is binary.
    pub async fn file_text(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/contents/{}",
                    repository_path(owner, name),
                    encode_path(file_path)
                ),
                vec![("ref", Some(reference.into()))],
            )
            .await;
        let file = match answer {
            Ok(answer) => answer.json.unwrap_or(Value::Null),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // A folder is a list of its entries.
        if file.get("type").and_then(Value::as_str) != Some("file") {
            return Ok(None);
        }
        match file.get("content").and_then(Value::as_str) {
            Some(encoded) => Ok(decode_base64_text(encoded)),
            None => Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                format!("{file_path} is more than the server returns at once."),
            )),
        }
    }

    /// Asks `asked` to review pull request `number` (`requestPullRequestReviewers`).
    pub async fn request_reviewers(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        asked: &CodeOwnerReviewers,
    ) -> Result<(), CodeHostHttpError> {
        let mut body = json!({});
        if !asked.reviewers.is_empty() {
            body["reviewers"] = json!(asked.reviewers);
        }
        if !asked.team_reviewers.is_empty() {
            body["team_reviewers"] = json!(asked.team_reviewers);
        }
        self.client
            .post_json(
                &format!(
                    "{}/pulls/{number}/requested_reviewers",
                    repository_path(owner, name)
                ),
                &body,
            )
            .await?;
        Ok(())
    }

    /// The open pull request of `head_branch` into `base_branch` from the repository
    /// itself - never a fork's - if there is one, looked for over the first pages
    /// (`findOpenPullRequest`).
    pub async fn find_open_pull_request(
        &self,
        owner: &str,
        name: &str,
        head_branch: &str,
        base_branch: &str,
    ) -> Result<Option<CodeHostOpenedPullRequest>, CodeHostHttpError> {
        for page in 1..=MAX_OPEN_PULL_REQUEST_PAGES {
            let answer = self
                .client
                .get_json(
                    &format!("{}/pulls", repository_path(owner, name)),
                    vec![
                        ("state", Some("open".into())),
                        ("sort", Some("newest".into())),
                        ("page", Some(page.into())),
                        ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ],
                )
                .await?;
            let entries = match &answer.json {
                Some(Value::Array(entries)) => entries.as_slice(),
                _ => &[],
            };
            for raw in entries {
                let Some(found) = read_open_pull_request(raw, head_branch, base_branch) else {
                    continue;
                };
                return Ok(Some(found));
            }
            if (entries.len() as i64) < FORGEJO_PAGE_SIZE {
                break;
            }
        }
        Ok(None)
    }

    /// A pull request's state, with its merge commit once merged (`getPullRequestState`).
    pub async fn get_pull_request_state(
        &self,
        owner: &str,
        name: &str,
        number: i64,
    ) -> Result<CodeHostPullRequestStatus, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/pulls/{number}", repository_path(owner, name)),
                Vec::new(),
            )
            .await?;
        let pull_request = as_object(answer.json.as_ref(), "the pull request")?;
        if pull_request.get("merged") == Some(&Value::Bool(true)) {
            let merge_commit_sha = Some(read_string(pull_request.get("merge_commit_sha")))
                .filter(|sha| is_commit_sha(sha));
            return Ok(CodeHostPullRequestStatus {
                state: PullRequestState::Merged,
                merge_commit_sha,
                merged_at: read_moment(pull_request.get("merged_at")),
                ci: None,
            });
        }
        Ok(CodeHostPullRequestStatus {
            state: if pull_request.get("state") == Some(&Value::String("open".to_string())) {
                PullRequestState::Open
            } else {
                PullRequestState::Closed
            },
            merge_commit_sha: None,
            merged_at: None,
            ci: None,
        })
    }

    /// A pull request, as a command on it is carried out (`getPullRequest`).
    pub async fn get_pull_request(
        &self,
        owner: &str,
        name: &str,
        number: i64,
    ) -> Result<CodeHostPullRequestDetails, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/pulls/{number}", repository_path(owner, name)),
                Vec::new(),
            )
            .await?;
        answer
            .json
            .as_ref()
            .and_then(read_pull_request)
            .ok_or_else(|| bad_answer("the pull request"))
    }

    /// What a user may do in the repository (`getUserPermission`): `owner`, `admin`, `write`,
    /// `read` or `none`, owners and organization teams included - `none` for a user the
    /// server does not know. `None` when the server will not say: it tells another user's
    /// permission only to the repository's administrators, so a token whose account only
    /// writes to the repository is refused.
    pub async fn get_user_permission(
        &self,
        owner: &str,
        name: &str,
        login: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        if login.is_empty() {
            return Ok(Some("none".to_string()));
        }
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/collaborators/{}/permission",
                    repository_path(owner, name),
                    crate::js::encode_uri_component(login)
                ),
                Vec::new(),
            )
            .await;
        match answer {
            Ok(answer) => Ok(Some(
                Some(
                    read_string(answer.json.as_ref().and_then(|json| json.get("permission")))
                        .to_lowercase(),
                )
                .filter(|permission| !permission.is_empty())
                .unwrap_or_else(|| "none".to_string()),
            )),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                Ok(Some("none".to_string()))
            }
            Err(error) if error.kind == CodeHostHttpErrorKind::Forbidden => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// A comment on an issue or pull request, written as the token's account
    /// (`createIssueComment`).
    pub async fn create_issue_comment(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        body: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        let answer = self
            .client
            .post_json(
                &format!("{}/issues/{number}/comments", repository_path(owner, name)),
                &json!({ "body": body }),
            )
            .await?;
        read_comment(answer.json.as_ref())
    }

    /// A comment OneUptime wrote, edited in place (`updateIssueComment`).
    pub async fn update_issue_comment(
        &self,
        owner: &str,
        name: &str,
        comment_id: i64,
        body: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        let answer = self
            .client
            .request(
                CodeHostHttpMethod::Patch,
                &format!(
                    "{}/issues/comments/{comment_id}",
                    repository_path(owner, name)
                ),
                Vec::new(),
                Some(&json!({ "body": body })),
                false,
            )
            .await?;
        read_comment(answer.json.as_ref())
    }

    /// The CI on a ref, from its commit statuses (what Forgejo Actions, Woodpecker or
    /// Drone report) (`getCiSummary`).
    pub async fn get_ci_summary(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
    ) -> Result<CodeHostCiSummary, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/commits/{}/status",
                    repository_path(owner, name),
                    encode_path(reference)
                ),
                Vec::new(),
            )
            .await?;
        let combined = as_object(answer.json.as_ref(), "the commit's status")?;
        let statuses = match combined.get("statuses") {
            Some(Value::Array(statuses)) => statuses.as_slice(),
            _ => &[],
        };
        Ok(summarize_statuses(statuses))
    }

    /// A repository as the API answers it, or `None` for an entry that is not one
    /// (`readRepository`).
    pub fn read_repository(&self, raw: &Value) -> Option<CodeHostRepository> {
        let repository = raw.as_object()?;
        let owner = repository.get("owner").and_then(Value::as_object);
        let name = read_string(repository.get("name"));
        let owner_path = read_string(owner.and_then(|owner| owner.get("login")));
        if name.is_empty() || owner_path.is_empty() {
            return None;
        }
        let permissions = repository.get("permissions").and_then(Value::as_object);
        let is_true = |value: Option<&Value>| value == Some(&Value::Bool(true));
        let page = format!(
            "{}/{}",
            self.host_url,
            encode_path(&format!("{owner_path}/{name}"))
        );
        Some(CodeHostRepository {
            id: read_id(repository.get("id")),
            full_name: Some(read_string(repository.get("full_name")))
                .filter(|full| !full.is_empty())
                .unwrap_or_else(|| format!("{owner_path}/{name}")),
            description: Some(read_string(repository.get("description")))
                .filter(|description| !description.is_empty()),
            default_branch: Some(read_string(repository.get("default_branch")))
                .filter(|branch| !branch.is_empty())
                .unwrap_or_else(|| "main".to_string()),
            web_url: Some(read_string(repository.get("html_url")))
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| page.clone()),
            clone_url: Some(read_string(repository.get("clone_url")))
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| format!("{page}.git")),
            is_private: is_true(repository.get("private")),
            can_push: is_true(permissions.and_then(|p| p.get("push")))
                && !is_true(repository.get("archived"))
                && !is_true(repository.get("mirror")),
            name,
            owner_path,
        })
    }
}

/// A pull request the server listed, when it is the open one of `head_branch` into
/// `base_branch` from the repository itself (`readPullRequest`, as
/// `findOpenPullRequest` reads it).
fn read_open_pull_request(
    raw: &Value,
    head_branch: &str,
    base_branch: &str,
) -> Option<CodeHostOpenedPullRequest> {
    let pull_request = raw.as_object()?;
    let number = positive_integer(pull_request.get("number"))?;
    let head = pull_request.get("head").and_then(Value::as_object);
    let base = pull_request.get("base").and_then(Value::as_object);
    let repository_id = |side: Option<&Map<String, Value>>| {
        read_id(
            side.and_then(|side| side.get("repo"))
                .and_then(Value::as_object)
                .and_then(|repo| repo.get("id")),
        )
    };
    let head_repository = repository_id(head);
    let base_repository = repository_id(base);
    let head_ref = read_string(head.and_then(|head| head.get("ref")));
    let is_merged = pull_request.get("merged") == Some(&Value::Bool(true));
    let is_open =
        pull_request.get("state") == Some(&Value::String("open".to_string())) && !is_merged;
    // One opened with AGit has the server's own ref as its head, which anyone who may read
    // the repository can push: like a fork's, it is not the branch's.
    let is_from_fork = head_repository.is_empty()
        || base_repository.is_empty()
        || head_repository != base_repository
        || head_ref.is_empty()
        || head_ref.starts_with("refs/");
    let matches = is_open
        && !is_from_fork
        && head_ref == head_branch
        && read_string(base.and_then(|base| base.get("ref"))) == base_branch;
    matches.then(|| CodeHostOpenedPullRequest {
        id: positive_integer(pull_request.get("id")).unwrap_or(number),
        number,
        html_url: read_string(pull_request.get("html_url")),
        state: PullRequestState::Open,
    })
}

/// A ref's commit statuses rolled up: none is NoCiConfigured, any pending Pending, any
/// error or failure Red, else Green (`summarizeStatuses`).
pub fn summarize_statuses(statuses: &[Value]) -> CodeHostCiSummary {
    let mut pending = 0u32;
    let mut failed = 0u32;
    for status in statuses {
        let entry = status.as_object();
        let state = entry
            .and_then(|entry| {
                entry
                    .get("status")
                    .filter(|value| !value.is_null())
                    .or_else(|| entry.get("state"))
            })
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        if state == "pending" {
            pending += 1;
        } else if state == "error" || state == "failure" {
            failed += 1;
        }
    }
    let total = u32::try_from(statuses.len()).unwrap_or(u32::MAX);
    CodeHostCiSummary::of(FixPullRequestCiCheckRunCounts {
        total,
        completed: total.saturating_sub(pending),
        failed,
        pending,
    })
}

/// A pull request as the API answers it, or `None` for one that is not (`readPullRequest`).
pub(crate) fn read_pull_request(raw: &Value) -> Option<CodeHostPullRequestDetails> {
    let pull_request = raw.as_object()?;
    let number = positive_integer(pull_request.get("number"))?;
    let part = |key: &str| pull_request.get(key).and_then(Value::as_object);
    let repository_id = |side: Option<&Map<String, Value>>| {
        read_id(
            side.and_then(|side| side.get("repo"))
                .and_then(|repository| repository.get("id")),
        )
    };
    let is_true = |key: &str| pull_request.get(key) == Some(&Value::Bool(true));
    let (head, base, user) = (part("head"), part("base"), part("user"));
    let (head_repository, base_repository) = (repository_id(head), repository_id(base));
    let title = read_string(pull_request.get("title"));
    let head_ref_name = read_string(head.and_then(|head| head.get("ref")));
    let is_merged = is_true("merged");
    // `Math.max(0, Number(value) || 0)`.
    let count = |key: &str| {
        super::types::js_number(pull_request.get(key))
            .filter(|count| *count > 0.0)
            .map_or(0, |count| count.floor() as u64)
    };
    Some(CodeHostPullRequestDetails {
        number,
        is_open: read_string(pull_request.get("state")) == "open" && !is_merged,
        is_merged,
        is_draft: is_true("draft") || is_work_in_progress(&title),
        title,
        html_url: read_string(pull_request.get("html_url")),
        author_login: read_string(user.and_then(|user| user.get("login"))),
        author_id: read_id(user.and_then(|user| user.get("id"))),
        head_sha: read_string(head.and_then(|head| head.get("sha"))),
        is_from_fork: head_repository.is_empty()
            || base_repository.is_empty()
            || head_repository != base_repository
            || !is_branch_head(&head_ref_name),
        head_ref_name,
        base_ref_name: read_string(base.and_then(|base| base.get("ref"))),
        changed_files_count: count("changed_files"),
        changed_line_count: count("additions") + count("deletions"),
        updated_at: read_string(pull_request.get("updated_at")),
        labels: Vec::new(),
        body: None,
        diff_refs: None,
    })
}

/// Whether a pull request's head is a branch of a repository (`isBranchHead`). One opened with
/// AGit (`git push origin HEAD:refs/for/main`) has none: its head is the server's own ref,
/// which anyone who may read the repository can push - so, like a fork's, its code need not
/// come from someone who can write.
pub fn is_branch_head(head_ref_name: &str) -> bool {
    !head_ref_name.is_empty() && !head_ref_name.starts_with("refs/")
}

/// A title the server's own work-in-progress prefixes mark as a draft (`isWorkInProgress`), as
/// a server older than its `draft` field marks one.
pub fn is_work_in_progress(title: &str) -> bool {
    let start = title.trim_start().to_uppercase();
    start.starts_with("WIP:") || start.starts_with("[WIP]")
}

/// Whether a permission may push to the repository (`canPush`).
pub fn can_push(permission: &str) -> bool {
    matches!(
        permission.to_lowercase().as_str(),
        "write" | "admin" | "owner"
    )
}

/// A comment as the server answers one it wrote (`readComment`).
fn read_comment(raw: Option<&Value>) -> Result<CodeHostComment, CodeHostHttpError> {
    let comment = raw.and_then(Value::as_object);
    let comment_id = positive_integer(comment.and_then(|comment| comment.get("id")))
        .ok_or_else(|| bad_answer("the comment it wrote"))?;
    Ok(CodeHostComment {
        comment_id,
        html_url: read_string(comment.and_then(|comment| comment.get("html_url"))),
    })
}

/// Forgejo or Gitea, by the version the server says (`readForgejoServerProduct`).
pub fn server_product(version: &str) -> &'static str {
    if version.is_empty() || version.to_lowercase().contains(FORGEJO_VERSION_MARK) {
        "Forgejo"
    } else {
        "Gitea"
    }
}

/// A repository's API path (`repositoryPath`).
pub fn repository_path(owner: &str, name: &str) -> String {
    format!(
        "/repos/{}/{}",
        crate::js::encode_uri_component(owner),
        crate::js::encode_uri_component(name)
    )
}

fn as_object<'a>(
    raw: Option<&'a Value>,
    what: &str,
) -> Result<&'a Map<String, Value>, CodeHostHttpError> {
    raw.and_then(Value::as_object)
        .ok_or_else(|| bad_answer(what))
}

fn bad_answer(what: &str) -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::BadResponse,
        format!("The server did not say {what} as Forgejo's and Gitea's API do. Check the server's address."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci_status::FixPullRequestCiStatus;

    fn api() -> ForgejoApi {
        #[derive(Debug)]
        struct Nowhere;
        #[async_trait::async_trait]
        impl CodeHostTransport for Nowhere {
            async fn send(
                &self,
                _request: super::super::http::CodeHostHttpRequest,
            ) -> Result<super::super::http::CodeHostHttpResponse, CodeHostHttpError> {
                Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::NotAllowed,
                    "no",
                ))
            }
        }
        ForgejoApi::new("https://codeberg.org", "token-x", Arc::new(Nowhere), None)
    }

    #[test]
    fn a_repository_is_read_as_the_server_answers_it() {
        let read = api().read_repository(&json!({
            "id": 12,
            "name": "app",
            "full_name": "acme/app",
            "owner": {"login": "acme"},
            "html_url": "https://codeberg.org/acme/app",
            "clone_url": "https://codeberg.org/acme/app.git",
            "private": true,
            "default_branch": "trunk",
            "permissions": {"push": true},
        }));
        assert_eq!(
            read.map(|r| (
                r.id,
                r.full_name,
                r.default_branch,
                r.is_private,
                r.can_push
            )),
            Some((
                "12".to_string(),
                "acme/app".to_string(),
                "trunk".to_string(),
                true,
                true
            ))
        );
        let mirror = api().read_repository(&json!({"name": "m", "owner": {"login": "o"}, "permissions": {"push": true}, "mirror": true}));
        assert_eq!(
            mirror.map(|r| (r.can_push, r.web_url, r.clone_url, r.full_name)),
            Some((
                false,
                "https://codeberg.org/o/m".to_string(),
                "https://codeberg.org/o/m.git".to_string(),
                "o/m".to_string()
            ))
        );
        assert_eq!(api().read_repository(&json!({"name": "m"})), None);
    }

    #[test]
    fn only_the_repositorys_own_open_pull_request_of_the_branch_is_found() {
        let entry = |state: &str, head_repo: i64, head_ref: &str| {
            json!({
                "number": 4, "id": 40, "state": state, "html_url": "https://codeberg.org/acme/app/pulls/4",
                "head": {"ref": head_ref, "repo": {"id": head_repo}},
                "base": {"ref": "main", "repo": {"id": 1}},
            })
        };
        assert_eq!(
            read_open_pull_request(&entry("open", 1, "fix"), "fix", "main")
                .map(|pr| (pr.id, pr.number)),
            Some((40, 4))
        );
        assert_eq!(
            read_open_pull_request(&entry("closed", 1, "fix"), "fix", "main"),
            None
        );
        assert_eq!(
            read_open_pull_request(&entry("open", 2, "fix"), "fix", "main"),
            None
        );
        assert_eq!(
            read_open_pull_request(&entry("open", 1, "refs/for/main"), "refs/for/main", "main"),
            None
        );
        assert_eq!(
            read_open_pull_request(&entry("open", 1, "other"), "fix", "main"),
            None
        );
    }

    #[test]
    fn statuses_roll_up_as_githubs_check_runs_do() {
        let conclusion = |raw: Value| match raw {
            Value::Array(statuses) => summarize_statuses(&statuses).conclusion,
            _ => FixPullRequestCiStatus::NoCiConfigured,
        };
        assert_eq!(
            conclusion(json!([])),
            FixPullRequestCiStatus::NoCiConfigured
        );
        assert_eq!(
            conclusion(json!([{"status": "success"}, {"status": "pending"}])),
            FixPullRequestCiStatus::Pending
        );
        assert_eq!(
            conclusion(json!([{"state": "failure"}, {"status": "success"}])),
            FixPullRequestCiStatus::Red
        );
        assert_eq!(
            conclusion(json!([{"status": "success"}, {"status": "warning"}])),
            FixPullRequestCiStatus::Green
        );
    }

    #[test]
    fn the_server_says_what_it_is_by_its_version() {
        assert_eq!(server_product("11.0.1+gitea-1.22.0"), "Forgejo");
        assert_eq!(server_product("1.22.3"), "Gitea");
        assert_eq!(server_product(""), "Forgejo");
        assert_eq!(repository_path("ac me", "app"), "/repos/ac%20me/app");
    }

    /// Answers each request by the first rule whose text its address holds, and keeps the
    /// addresses asked.
    #[derive(Debug, Default)]
    struct ByAddress {
        rules: Vec<(&'static str, u16, &'static str)>,
        asked: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl CodeHostTransport for ByAddress {
        async fn send(
            &self,
            request: super::super::http::CodeHostHttpRequest,
        ) -> Result<super::super::http::CodeHostHttpResponse, CodeHostHttpError> {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(request.url.clone());
            }
            let (status, body) = self
                .rules
                .iter()
                .find(|(part, _, _)| request.url.contains(part))
                .map_or((404, "{}"), |(_, status, body)| (*status, *body));
            Ok(super::super::http::CodeHostHttpResponse::new(
                status,
                body.to_string(),
                std::collections::BTreeMap::new(),
            ))
        }
    }

    #[tokio::test]
    async fn a_commit_is_contained_where_the_compare_to_it_counts_no_commit(
    ) -> Result<(), CodeHostHttpError> {
        let transport = Arc::new(ByAddress {
            rules: vec![
                (
                    "/compare/deploy01...fix0001",
                    200,
                    r#"{"total_commits": 0, "commits": []}"#,
                ),
                (
                    "/compare/deploy02...fix0001",
                    200,
                    r#"{"total_commits": 3}"#,
                ),
                ("/compare/deploy03...fix0001", 200, r#"{"commits": []}"#),
                ("/compare/deploy04...fix0001", 200, r#"{"files": []}"#),
            ],
            ..ByAddress::default()
        });
        let forgejo = ForgejoApi::new("https://codeberg.org", "token-x", transport.clone(), None);
        assert!(
            forgejo
                .contains_commit("acme", "app", "fix0001", "deploy01")
                .await?
        );
        assert!(
            !forgejo
                .contains_commit("acme", "app", "fix0001", "deploy02")
                .await?
        );
        assert!(
            forgejo
                .contains_commit("acme", "app", "fix0001", "deploy03")
                .await?
        );
        assert_eq!(
            forgejo
                .contains_commit("acme", "app", "fix0001", "deploy04")
                .await
                .map_err(|error| error.kind),
            Err(CodeHostHttpErrorKind::BadResponse)
        );
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default();
        assert_eq!(
            asked.first().map(String::as_str),
            Some("https://codeberg.org/api/v1/repos/acme/app/compare/deploy01...fix0001")
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_old_gitea_that_compares_no_commits_has_the_history_looked_through(
    ) -> Result<(), CodeHostHttpError> {
        // Gitea before 1.23 answers a commit's compare as not found: the deploy's history is
        // read a page at a time, and holds the fix by its full or abbreviated sha.
        let transport = Arc::new(ByAddress {
            rules: vec![
                (
                    "sha=deploy01&page=1",
                    200,
                    r#"[{"sha": "AAAA1111"}, {"sha": "fix0001ffff"}]"#,
                ),
                ("sha=deploy02&page=1", 200, r#"[{"sha": "aaaa1111"}]"#),
            ],
            ..ByAddress::default()
        });
        let gitea = ForgejoApi::new(
            "https://gitea.example.com",
            "token-x",
            transport.clone(),
            Some("Gitea"),
        );
        assert!(
            gitea
                .contains_commit("acme", "app", "FIX0001", "deploy01")
                .await?
        );
        assert!(
            !gitea
                .contains_commit("acme", "app", "fix0001", "deploy02")
                .await?
        );
        // A deploy commit the repository does not have.
        assert_eq!(
            gitea
                .contains_commit("acme", "app", "fix0001", "unknown1")
                .await
                .map_err(|error| error.kind),
            Err(CodeHostHttpErrorKind::NotFound)
        );
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default();
        assert!(
            asked.contains(&"https://gitea.example.com/api/v1/repos/acme/app/commits?sha=deploy01&page=1&limit=50&stat=false&verification=false&files=false".to_string()),
            "{asked:?}"
        );
        Ok(())
    }
}
