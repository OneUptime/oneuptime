//! GitLab.com or a self-managed GitLab, read with an access token through its v4 API
//! (Node's `GitLabApi`): who the token is, the projects it can push to, a project, its
//! branches and a file's text and version, a branch made and files committed to it, a merge
//! request opened or found open, its reviewers, its state and pipeline, and a project access
//! token OneUptime made revoked.

use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Map, Value};

use super::address::{encode_path, trim_trailing_slashes};
use super::api::{BackOff, CodeHostApiClient, CodeHostQuery};
use super::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod, CodeHostTransport,
};
use super::types::{
    decode_base64_text, is_commit_sha, positive_integer, read_blob_paths, read_id, read_moment,
    read_string, CodeHostAccount, CodeHostBranchNames, CodeHostComment, CodeHostOpenedPullRequest,
    CodeHostPullRequestDetails, CodeHostPullRequestStatus, CodeHostRepository,
    CodeHostRepositoryPage, MAX_BRANCH_NAMES,
};
use super::writes::{
    expected_of, files_moved_message, CodeHostBranch, CodeHostCommitMade, CodeHostFileContent,
    CodeHostFileExpected, CodeHostFileVersion, CodeHostFileWrite,
};
use crate::ci_status::{CodeHostCiSummary, FixPullRequestCiCheckRunCounts};
use crate::pull_request_state::PullRequestState;

/// What a GitLab token needs, said when GitLab refuses it a request
/// (`GITLAB_TOKEN_SCOPE_HINT`).
pub const GITLAB_TOKEN_SCOPE_HINT: &str = "The token needs the api and write_repository scopes, and at least the Developer role in the project.";

/// GitLab's largest page (`GITLAB_PAGE_SIZE`).
pub const GITLAB_PAGE_SIZE: i64 = 100;

/// The pages of a project's tree read (`MAX_TREE_PAGES`).
const MAX_TREE_PAGES: usize = 100;

/// What GitLab says when it refuses a commit held to the files as they were read (issue
/// #6331): an update whose last commit is no longer the one read, a create of a file made
/// meanwhile, an update of one deleted (`FILE_MOVED_REFUSALS`).
const GITLAB_FILE_MOVED_REFUSALS: [&str; 4] = [
    "has changed since you started editing it",
    "already exists",
    "doesn't exist",
    "does not exist",
];

/// The longest description GitLab keeps on a project access token.
const MAX_ACCESS_TOKEN_DESCRIPTION_LENGTH: usize = 255;

/// A project access token GitLab made (`GitLabProjectAccessToken`). The token itself is
/// never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct GitLabProjectAccessToken {
    /// GitLab's id for it, which revokes it.
    pub id: String,
    /// The token itself: GitLab shows it once, on the answer that made it.
    pub token: String,
    /// The date it ends at the start of, as GitLab says it (`YYYY-MM-DD`).
    pub expires_at: String,
}

impl std::fmt::Debug for GitLabProjectAccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLabProjectAccessToken")
            .field("id", &self.id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// What a project access token is asked for (`createProjectAccessToken`'s data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAccessTokenRequest<'a> {
    /// The project: its id, else its path.
    pub project: &'a str,
    /// The token's name, which its bot user is named after.
    pub name: &'a str,
    /// What it is for.
    pub description: &'a str,
    /// What it may do.
    pub scopes: &'a [&'a str],
    /// Its role in the project.
    pub access_level: i64,
    /// The date it ends at the start of (`YYYY-MM-DD`).
    pub expires_at: &'a str,
}

/// The least role a token's account needs to push a branch: Developer.
const DEVELOPER_ACCESS_LEVEL: i64 = 30;

/// A pipeline in one of these has not finished.
const PENDING_PIPELINE_STATUSES: [&str; 7] = [
    "created",
    "waiting_for_resource",
    "preparing",
    "pending",
    "running",
    "scheduled",
    "manual",
];

/// A pipeline that ended in one of these did not pass.
const FAILED_PIPELINE_STATUSES: [&str; 2] = ["failed", "canceled"];

/// GitLab's API, as one token reads it.
#[derive(Debug, Clone)]
pub struct GitLabApi {
    client: CodeHostApiClient,
    host_url: String,
}

impl GitLabApi {
    /// The API of the GitLab at `host_url`, read with `token` through `transport`.
    pub fn new(host_url: &str, token: &str, transport: Arc<dyn CodeHostTransport>) -> Self {
        Self {
            client: CodeHostApiClient::new(
                "GitLab",
                format!("{host_url}/api/v4"),
                vec![("PRIVATE-TOKEN".to_string(), token.to_string())],
                vec![token.to_string()],
                transport,
            )
            .with_scope_hint(GITLAB_TOKEN_SCOPE_HINT),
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

    /// Who the token acts as - and that GitLab takes it at all (`getAccount`).
    pub async fn get_account(&self) -> Result<CodeHostAccount, CodeHostHttpError> {
        let answer = self.client.get_json("/user", Vec::new()).await?;
        let user = as_object(answer.json.as_ref(), "/user")?;
        let login = read_string(user.get("username"));
        if login.is_empty() {
            return Err(bad_answer("who the access token is"));
        }
        let name = Some(read_string(user.get("name")))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| login.clone());
        Ok(CodeHostAccount {
            id: read_id(user.get("id")),
            login,
            name,
        })
    }

    /// The projects the token's account can push to (Developer or more), most recently
    /// active first - or those whose names or groups hold `search` (`listRepositories`).
    pub async fn list_repositories(
        &self,
        search: &str,
        page: i64,
    ) -> Result<CodeHostRepositoryPage, CodeHostHttpError> {
        let page = page.max(1);
        let mut query: CodeHostQuery = vec![
            ("membership", Some(true.into())),
            ("min_access_level", Some(DEVELOPER_ACCESS_LEVEL.into())),
            ("archived", Some(false.into())),
            ("order_by", Some("last_activity_at".into())),
            ("sort", Some("desc".into())),
            ("per_page", Some(GITLAB_PAGE_SIZE.into())),
            ("page", Some(page.into())),
        ];
        if !search.is_empty() {
            query.push(("search", Some(search.into())));
            query.push(("search_namespaces", Some(true.into())));
        }
        let answer = self.client.get_json("/projects", query).await?;
        let entries = match &answer.json {
            Some(Value::Array(entries)) => entries.as_slice(),
            _ => &[],
        };
        let repositories = entries
            .iter()
            .filter_map(|entry| self.read_repository(entry))
            .collect();
        let next_page = answer
            .headers
            .get("x-next-page")
            .map(|next| crate::js::trim(next).to_string());
        let has_more = match next_page.as_deref() {
            Some(next) if !next.is_empty() => {
                next.parse::<f64>().is_ok_and(|next| next > page as f64)
            }
            Some(_) => false,
            None => entries.len() as i64 == GITLAB_PAGE_SIZE,
        };
        Ok(CodeHostRepositoryPage {
            repositories,
            has_more,
        })
    }

    /// A project, by its id or its path `group/subgroup/project` (`getRepository`).
    pub async fn get_repository(
        &self,
        project: &str,
    ) -> Result<CodeHostRepository, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(&project_path(project), Vec::new())
            .await?;
        answer
            .json
            .as_ref()
            .and_then(|json| self.read_repository(json))
            .ok_or_else(|| bad_answer("the project"))
    }

    /// Opens a merge request of `source_branch` into `target_branch`
    /// (`createMergeRequest`).
    pub async fn create_merge_request(
        &self,
        project: &str,
        source_branch: &str,
        target_branch: &str,
        title: &str,
        description: &str,
    ) -> Result<CodeHostOpenedPullRequest, CodeHostHttpError> {
        let answer = self
            .client
            .post_json(
                &format!("{}/merge_requests", project_path(project)),
                &json!({
                    "source_branch": source_branch,
                    "target_branch": target_branch,
                    "title": title,
                    "description": description,
                    "remove_source_branch": false,
                }),
            )
            .await?;
        let merge_request = as_object(answer.json.as_ref(), "the merge request it opened")?;
        let number = positive_integer(merge_request.get("iid"))
            .ok_or_else(|| bad_answer("the merge request it opened"))?;
        let state = match read_string(merge_request.get("state")).as_str() {
            "merged" => PullRequestState::Merged,
            "closed" => PullRequestState::Closed,
            _ => PullRequestState::Open,
        };
        Ok(CodeHostOpenedPullRequest {
            id: positive_integer(merge_request.get("id")).unwrap_or(number),
            number,
            html_url: read_string(merge_request.get("web_url")),
            state,
        })
    }

    /// The branch the project itself says is the default, not a stored copy
    /// (`getDefaultBranchName`).
    pub async fn default_branch_name(&self, project: &str) -> Result<String, CodeHostHttpError> {
        Ok(self.get_repository(project).await?.default_branch)
    }

    /// One branch's head and protection, or none when it is not there (`getBranch`).
    pub async fn branch(
        &self,
        project: &str,
        branch_name: &str,
    ) -> Result<Option<CodeHostBranch>, CodeHostHttpError> {
        let path = format!(
            "{}/repository/branches/{}",
            project_path(project),
            crate::js::encode_uri_component(branch_name)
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
    /// of that name is there already.
    pub async fn create_branch(
        &self,
        project: &str,
        branch_name: &str,
        from_branch_name: &str,
    ) -> Result<bool, CodeHostHttpError> {
        if self.branch(project, branch_name).await?.is_some() {
            return Ok(false);
        }
        let made = self
            .client
            .post_json(
                &format!("{}/repository/branches", project_path(project)),
                &json!({ "branch": branch_name, "ref": from_branch_name }),
            )
            .await;
        match made {
            Ok(_) => Ok(true),
            // GitLab answers 400 for a branch made since it was looked for.
            Err(error) if error.kind == CodeHostHttpErrorKind::Rejected => {
                if self.branch(project, branch_name).await?.is_some() {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    /// The text of the file at `file_path` on `reference`, with its blob SHA
    /// (`getFileContent`): none when there is no such file, or it is binary.
    pub async fn file_content(
        &self,
        project: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileContent>, CodeHostHttpError> {
        let Some(file) = self.file_answer(project, reference, file_path).await? else {
            return Ok(None);
        };
        let encoding = read_string(file.get("encoding"));
        if !matches!(encoding.as_str(), "" | "base64") {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                format!("{file_path} came back in an encoding OneUptime does not read (\"{encoding}\")."),
            ));
        }
        Ok(
            decode_base64_text(&read_string(file.get("content"))).map(|content| {
                CodeHostFileContent {
                    content,
                    blob_sha: Some(read_string(file.get("blob_id"))).filter(|sha| !sha.is_empty()),
                }
            }),
        )
    }

    /// The file at `file_path` on `reference` as a commit made there now would find it, or
    /// none where there is none (`getFileVersion`): its git blob SHA, and the last commit that
    /// changed it, which a commit of it is held to - both from the one answer GitLab gives.
    pub async fn file_version(
        &self,
        project: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<CodeHostFileVersion>, CodeHostHttpError> {
        let Some(file) = self.file_answer(project, reference, file_path).await? else {
            return Ok(None);
        };
        let blob_sha = read_string(file.get("blob_id"));
        if blob_sha.is_empty() {
            return Err(bad_answer("the file"));
        }
        let last_commit_id = read_string(file.get("last_commit_id"));
        Ok(Some(CodeHostFileVersion {
            blob_sha,
            last_commit_id: is_commit_sha(&last_commit_id).then_some(last_commit_id),
        }))
    }

    /// GitLab's answer for the file at `file_path` on `reference`; none when there is none.
    async fn file_answer(
        &self,
        project: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<Value>, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/repository/files/{}",
                    project_path(project),
                    crate::js::encode_uri_component(file_path)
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

    /// One commit on `branch_name` that writes each file whole (`commitFiles`): GitLab's
    /// commits API, which takes several files at once. Each is created, or updated where it is
    /// there already - which GitLab needs said - and sent in base64, so no text changes on its
    /// way.
    ///
    /// A file held to how it was read (`expected`, issue #6331) is not looked for again: it is
    /// created only if it was not there, and updated only while the last commit that changed it
    /// is still the one read (`last_commit_id`). GitLab refuses the whole commit otherwise - a
    /// push that landed since - and nothing is written ([`files_moved_message`]). A file it is
    /// not held to is looked for here and written as GitLab has it now; so is one whose read
    /// named no last commit, which a GitLab that says none cannot hold.
    pub async fn commit_files(
        &self,
        project: &str,
        branch_name: &str,
        commit_message: &str,
        files: &[CodeHostFileWrite],
        expected: &[CodeHostFileExpected],
    ) -> Result<CodeHostCommitMade, CodeHostHttpError> {
        let mut actions: Vec<Value> = Vec::with_capacity(files.len());
        let mut held: Vec<String> = Vec::new();
        for file in files {
            let expectation = expected_of(expected, &file.file_path);
            let is_there = match expectation {
                Some(expectation) => expectation.blob_sha.is_some(),
                None => self
                    .file_answer(project, branch_name, &file.file_path)
                    .await?
                    .is_some(),
            };
            if expectation.is_some() {
                held.push(file.file_path.clone());
            }
            let mut action = json!({
                "action": if is_there { "update" } else { "create" },
                "file_path": file.file_path,
                "content": base64::engine::general_purpose::STANDARD.encode(file.content.as_bytes()),
                "encoding": "base64",
            });
            if let (true, Some(last_commit_id)) = (
                is_there,
                expectation.and_then(|expectation| expectation.last_commit_id.as_deref()),
            ) {
                action["last_commit_id"] = json!(last_commit_id);
            }
            actions.push(action);
        }
        let answer = match self
            .client
            .post_json(
                &format!("{}/repository/commits", project_path(project)),
                &json!({
                    "branch": branch_name,
                    "commit_message": commit_message,
                    "actions": actions,
                }),
            )
            .await
        {
            Ok(answer) => answer,
            Err(error)
                if !held.is_empty()
                    && error.status == Some(400)
                    && GITLAB_FILE_MOVED_REFUSALS
                        .iter()
                        .any(|refusal| error.message.contains(refusal)) =>
            {
                return Err(CodeHostHttpError::new(
                    CodeHostHttpErrorKind::Rejected,
                    files_moved_message(
                        &held,
                        "GitLab refused the commit: a file it writes changed on the branch after it was read.",
                    ),
                )
                .with_status(400));
            }
            Err(error) => return Err(error),
        };
        let commit = as_object(answer.json.as_ref(), "the commit it made")?;
        let commit_sha = read_string(commit.get("id"));
        if !is_commit_sha(&commit_sha) {
            return Err(bad_answer("the commit it made"));
        }
        Ok(CodeHostCommitMade {
            commit_sha,
            html_url: read_string(commit.get("web_url")),
        })
    }

    /// A project's branch names (`listBranchNames`): the first page GitLab lists, or those
    /// whose names start with what a person typed (GitLab's `^term` search).
    pub async fn branch_names(
        &self,
        project: &str,
        search: &str,
        limit: usize,
    ) -> Result<CodeHostBranchNames, CodeHostHttpError> {
        let search = search.trim();
        let limit = limit.clamp(1, MAX_BRANCH_NAMES);
        let per_page = i64::try_from(limit).unwrap_or(GITLAB_PAGE_SIZE);
        let answer = self
            .client
            .get_json(
                &format!("{}/repository/branches", project_path(project)),
                vec![
                    ("per_page", Some(per_page.into())),
                    ("page", Some(1i64.into())),
                    (
                        "search",
                        (!search.is_empty()).then(|| format!("^{search}").into()),
                    ),
                ],
            )
            .await?;
        let entries = match &answer.json {
            Some(Value::Array(entries)) => entries.as_slice(),
            _ => &[],
        };
        let mut names: Vec<String> = Vec::new();
        for entry in entries {
            let name = read_string(entry.get("name"));
            // GitLab's search matches inside names too, on older versions.
            if !name.is_empty() && name.starts_with(search) && !names.contains(&name) {
                names.push(name);
            }
        }
        let has_next_page = answer
            .headers
            .get("x-next-page")
            .is_some_and(|page| !page.trim().is_empty());
        Ok(CodeHostBranchNames {
            names,
            is_complete: !has_next_page && entries.len() < limit,
        })
    }

    /// Whether the project has the branch `name` now (`getBranch`).
    pub async fn has_branch(&self, project: &str, name: &str) -> Result<bool, CodeHostHttpError> {
        let path = format!(
            "{}/repository/branches/{}",
            project_path(project),
            crate::js::encode_uri_component(name)
        );
        match self.client.get_json(&path, Vec::new()).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether `containing` holds `commit` - is it, or descends from it (`containsCommit`):
    /// GitLab's compare from `containing` to `commit` lists no commit then. A commit the
    /// project does not have, or two with no history in common, is a `NotFound` error.
    pub async fn contains_commit(
        &self,
        project: &str,
        commit: &str,
        containing: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/repository/compare", project_path(project)),
                vec![
                    ("from", Some(containing.into())),
                    ("to", Some(commit.into())),
                ],
            )
            .await?;
        let compare = as_object(answer.json.as_ref(), "how the two commits compare")?;
        compare
            .get("commits")
            .and_then(Value::as_array)
            .map(Vec::is_empty)
            .ok_or_else(|| bad_answer("how the two commits compare"))
    }

    /// Every file in the project at `reference`, by its path (`getTreePaths`), read a page at
    /// a time: each page names the next. Cut at [`MAX_TREE_PAGES`].
    pub async fn tree_paths(
        &self,
        project: &str,
        reference: &str,
    ) -> Result<Vec<String>, CodeHostHttpError> {
        let mut paths = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_TREE_PAGES {
            let answer = self
                .client
                .get_json(
                    &format!("{}/repository/tree", project_path(project)),
                    vec![
                        ("ref", Some(reference.into())),
                        ("recursive", Some(true.into())),
                        ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                        ("pagination", Some("keyset".into())),
                        ("page_token", page_token.take().map(Into::into)),
                    ],
                )
                .await?;
            let entries = match &answer.json {
                Some(Value::Array(entries)) => entries.as_slice(),
                _ => &[],
            };
            paths.extend(read_blob_paths(entries));
            page_token = answer
                .headers
                .get("link")
                .and_then(|link| next_page_token(link));
            if page_token.is_none() || entries.is_empty() {
                break;
            }
        }
        Ok(paths)
    }

    /// The text of the file at `file_path` on `reference` (`getFileContent`): none when there
    /// is no such file, or it is binary.
    pub async fn file_text(
        &self,
        project: &str,
        reference: &str,
        file_path: &str,
    ) -> Result<Option<String>, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!(
                    "{}/repository/files/{}",
                    project_path(project),
                    crate::js::encode_uri_component(file_path)
                ),
                vec![("ref", Some(reference.into()))],
            )
            .await;
        let file = match answer {
            Ok(answer) => answer.json.unwrap_or(Value::Null),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let encoding = read_string(file.get("encoding"));
        if !matches!(encoding.as_str(), "" | "base64") {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                format!("{file_path} came back in an encoding OneUptime does not read (\"{encoding}\")."),
            ));
        }
        Ok(decode_base64_text(&read_string(file.get("content"))))
    }

    /// Asks `reviewers` to review merge request `number` (`requestPullRequestReviewers`):
    /// GitLab takes their ids, so each is looked up by username first. Who was asked: an
    /// account GitLab does not know, or that is not active, is left out.
    pub async fn request_reviewers(
        &self,
        project: &str,
        number: i64,
        reviewers: &[String],
    ) -> Result<Vec<String>, CodeHostHttpError> {
        let mut found: Vec<(String, i64)> = Vec::new();
        for reviewer in reviewers {
            let answer = self
                .client
                .get_json("/users", vec![("username", Some(reviewer.as_str().into()))])
                .await?;
            let user = answer
                .json
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|user| {
                    let state = read_string(user.get("state"));
                    read_string(user.get("username")).eq_ignore_ascii_case(reviewer)
                        && matches!(state.as_str(), "" | "active")
                });
            if let Some((user, id)) =
                user.and_then(|user| Some((user, positive_integer(user.get("id"))?)))
            {
                found.push((read_string(user.get("username")), id));
            }
        }
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = found.iter().map(|(_, id)| *id).collect();
        self.client
            .request(
                CodeHostHttpMethod::Put,
                &format!("{}/merge_requests/{number}", project_path(project)),
                Vec::new(),
                Some(&json!({ "reviewer_ids": ids })),
                false,
            )
            .await?;
        Ok(found.into_iter().map(|(username, _)| username).collect())
    }

    /// The open merge request of `source_branch` into `target_branch` in the project
    /// itself - never a fork's - if there is one (`findOpenMergeRequest`).
    pub async fn find_open_merge_request(
        &self,
        project: &str,
        source_branch: &str,
        target_branch: &str,
    ) -> Result<Option<CodeHostOpenedPullRequest>, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/merge_requests", project_path(project)),
                vec![
                    ("state", Some("opened".into())),
                    ("source_branch", Some(source_branch.into())),
                    ("target_branch", Some(target_branch.into())),
                    ("per_page", Some(20i64.into())),
                ],
            )
            .await?;
        let entries = match &answer.json {
            Some(Value::Array(entries)) => entries.as_slice(),
            _ => &[],
        };
        for raw in entries {
            let Some(merge_request) = raw.as_object() else {
                continue;
            };
            let Some(number) = positive_integer(merge_request.get("iid")) else {
                continue;
            };
            let state = read_string(merge_request.get("state"));
            let source_project = read_id(merge_request.get("source_project_id"));
            let target_project = read_id(merge_request.get("target_project_id"));
            let is_open = state == "opened" || state == "locked";
            let is_from_fork = source_project.is_empty()
                || target_project.is_empty()
                || source_project != target_project;
            if !is_open
                || is_from_fork
                || read_string(merge_request.get("source_branch")) != source_branch
                || read_string(merge_request.get("target_branch")) != target_branch
            {
                continue;
            }
            return Ok(Some(CodeHostOpenedPullRequest {
                id: positive_integer(merge_request.get("id")).unwrap_or(number),
                number,
                html_url: read_string(merge_request.get("web_url")),
                state: PullRequestState::Open,
            }));
        }
        Ok(None)
    }

    /// A merge request's state, with the commit it landed as once merged - its merge
    /// commit, its squash commit, or for a fast-forward merge its head - and its head
    /// pipeline (`getMergeRequestState`).
    pub async fn get_merge_request_state(
        &self,
        project: &str,
        iid: i64,
    ) -> Result<CodeHostPullRequestStatus, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/merge_requests/{iid}", project_path(project)),
                Vec::new(),
            )
            .await?;
        let merge_request = as_object(answer.json.as_ref(), "the merge request")?;
        let ci = summarize_pipeline(merge_request.get("head_pipeline"));
        let state = read_string(merge_request.get("state"));
        if state == "merged" {
            let merge_commit_sha = ["merge_commit_sha", "squash_commit_sha", "sha"]
                .into_iter()
                .map(|key| read_string(merge_request.get(key)))
                .find(|sha| is_commit_sha(sha));
            return Ok(CodeHostPullRequestStatus {
                state: PullRequestState::Merged,
                merge_commit_sha,
                merged_at: read_moment(merge_request.get("merged_at")),
                ci: Some(ci),
            });
        }
        Ok(CodeHostPullRequestStatus {
            state: if state == "opened" || state == "locked" {
                PullRequestState::Open
            } else {
                PullRequestState::Closed
            },
            merge_commit_sha: None,
            merged_at: None,
            ci: Some(ci),
        })
    }

    /// A merge request, as a command on it is carried out (`getMergeRequest`).
    pub async fn get_merge_request(
        &self,
        project: &str,
        iid: i64,
    ) -> Result<CodeHostPullRequestDetails, CodeHostHttpError> {
        let answer = self
            .client
            .get_json(
                &format!("{}/merge_requests/{iid}", project_path(project)),
                Vec::new(),
            )
            .await?;
        answer
            .json
            .as_ref()
            .and_then(read_merge_request)
            .ok_or_else(|| bad_answer("the merge request"))
    }

    /// A user's role in the project, their own or one a group gives them, as GitLab's access
    /// level (`getMemberAccessLevel`): -1 when they are no member, or their membership is
    /// blocked or not yet accepted.
    pub async fn get_member_access_level(
        &self,
        project: &str,
        user_id: &str,
    ) -> Result<i64, CodeHostHttpError> {
        let Some(user_id) = positive_integer(Some(&Value::String(user_id.to_string()))) else {
            return Ok(-1);
        };
        let answer = self
            .client
            .get_json(
                &format!("{}/members/all/{user_id}", project_path(project)),
                Vec::new(),
            )
            .await;
        match answer {
            Ok(answer) => Ok(read_member_access_level(answer.json.as_ref())),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => Ok(-1),
            Err(error) => Err(error),
        }
    }

    /// The same by username (`getMemberAccessLevelByUsername`), for a payload that names no
    /// user id: the highest role of an active membership of exactly that username.
    pub async fn get_member_access_level_by_username(
        &self,
        project: &str,
        username: &str,
    ) -> Result<i64, CodeHostHttpError> {
        let wanted = username.trim().to_lowercase();
        if wanted.is_empty() {
            return Ok(-1);
        }
        let answer = self
            .client
            .get_json(
                &format!("{}/members/all", project_path(project)),
                vec![
                    ("query", Some(wanted.as_str().into())),
                    ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await;
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(-1),
            Err(error) => return Err(error),
        };
        let members = match &answer.json {
            Some(Value::Array(members)) => members.as_slice(),
            _ => &[],
        };
        Ok(members
            .iter()
            .filter(|member| read_string(member.get("username")).to_lowercase() == wanted)
            .map(|member| read_member_access_level(Some(member)))
            .fold(-1, i64::max))
    }

    /// A note (comment) on a merge request, written as the token's account
    /// (`createMergeRequestNote`).
    pub async fn create_merge_request_note(
        &self,
        project: &str,
        iid: i64,
        body: &str,
        merge_request_url: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        self.write_note(
            CodeHostHttpMethod::Post,
            &format!("{}/merge_requests/{iid}/notes", project_path(project)),
            body,
            merge_request_url,
        )
        .await
    }

    /// A note (comment) on an issue, written as the token's account (`createIssueNote`).
    pub async fn create_issue_note(
        &self,
        project: &str,
        iid: i64,
        body: &str,
        issue_url: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        self.write_note(
            CodeHostHttpMethod::Post,
            &format!("{}/issues/{iid}/notes", project_path(project)),
            body,
            issue_url,
        )
        .await
    }

    /// A note OneUptime wrote on a merge request, edited in place (`updateMergeRequestNote`).
    pub async fn update_merge_request_note(
        &self,
        project: &str,
        iid: i64,
        note_id: i64,
        body: &str,
        merge_request_url: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        self.write_note(
            CodeHostHttpMethod::Put,
            &format!(
                "{}/merge_requests/{iid}/notes/{note_id}",
                project_path(project)
            ),
            body,
            merge_request_url,
        )
        .await
    }

    /// A note OneUptime wrote on an issue, edited in place.
    pub async fn update_issue_note(
        &self,
        project: &str,
        iid: i64,
        note_id: i64,
        body: &str,
        issue_url: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        self.write_note(
            CodeHostHttpMethod::Put,
            &format!("{}/issues/{iid}/notes/{note_id}", project_path(project)),
            body,
            issue_url,
        )
        .await
    }

    /// Writes one note, and answers it with its page: GitLab gives none, and it is the
    /// conversation's, at `#note_<id>` (`readNote`).
    async fn write_note(
        &self,
        method: CodeHostHttpMethod,
        path: &str,
        body: &str,
        conversation_url: &str,
    ) -> Result<CodeHostComment, CodeHostHttpError> {
        let answer = self
            .client
            .request(
                method,
                path,
                Vec::new(),
                Some(&json!({ "body": body })),
                false,
            )
            .await?;
        let comment_id = positive_integer(answer.json.as_ref().and_then(|note| note.get("id")))
            .ok_or_else(|| bad_answer("the note it wrote"))?;
        Ok(CodeHostComment {
            comment_id,
            html_url: if conversation_url.is_empty() {
                String::new()
            } else {
                format!(
                    "{}#note_{comment_id}",
                    trim_trailing_slashes(conversation_url)
                )
            },
        })
    }

    /// A project access token for one code-fix run (`createProjectAccessToken`, issue
    /// #8912): made with the connection's token, on the one project, for the scopes and role
    /// asked - the least a Runner needs to push the run's branch - and until the date given,
    /// at the start of which (midnight UTC) GitLab ends it.
    ///
    /// GitLab makes one only for the token of someone with the Maintainer or Owner role in
    /// the project, and on GitLab.com only on Premium and Ultimate; a group may forbid
    /// them. It refuses otherwise (403, or 404 where the plan has none), and this answers
    /// GitLab's refusal, which the caller reads as "GitLab makes none for this repository".
    pub async fn create_project_access_token(
        &self,
        request: &ProjectAccessTokenRequest<'_>,
    ) -> Result<GitLabProjectAccessToken, CodeHostHttpError> {
        let description: String = request
            .description
            .chars()
            .take(MAX_ACCESS_TOKEN_DESCRIPTION_LENGTH)
            .collect();
        let answer = self
            .client
            .post_json(
                &format!("{}/access_tokens", project_path(request.project)),
                &json!({
                    "name": request.name,
                    "description": description,
                    "scopes": request.scopes,
                    "access_level": request.access_level,
                    "expires_at": request.expires_at,
                }),
            )
            .await?;
        let made = as_object(answer.json.as_ref(), "the access token it made")?;
        let id = read_id(made.get("id"));
        let token = read_string(made.get("token"));
        if id.is_empty() || token.is_empty() {
            return Err(bad_answer("the access token it made"));
        }
        let expires_at = Some(read_string(made.get("expires_at")))
            .filter(|date| !date.is_empty())
            .unwrap_or_else(|| request.expires_at.to_string());
        Ok(GitLabProjectAccessToken {
            id,
            token,
            expires_at,
        })
    }

    /// Revokes a project access token OneUptime made: `true` once GitLab revoked it,
    /// `false` when GitLab has no such token any more (`revokeProjectAccessToken`).
    pub async fn revoke_project_access_token(
        &self,
        project: &str,
        token_id: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let Some(token_id) = positive_integer(Some(&Value::String(token_id.to_string()))) else {
            return Ok(false);
        };
        let revoked = self
            .client
            .request(
                CodeHostHttpMethod::Delete,
                &format!("{}/access_tokens/{token_id}", project_path(project)),
                Vec::new(),
                None,
                false,
            )
            .await;
        match revoked {
            Ok(_) => Ok(true),
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// A project as the API lists it, or `None` for an entry that is not one
    /// (`readRepository`).
    pub fn read_repository(&self, raw: &Value) -> Option<CodeHostRepository> {
        let project = raw.as_object()?;
        let namespace = project.get("namespace").and_then(Value::as_object);
        let path_with_namespace = read_string(project.get("path_with_namespace"));
        let last_slash = path_with_namespace.rfind('/');
        let name = Some(read_string(project.get("path")))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| match last_slash {
                Some(slash) => path_with_namespace[slash + 1..].to_string(),
                None => path_with_namespace.clone(),
            });
        let owner_path = Some(read_string(namespace.and_then(|n| n.get("full_path"))))
            .filter(|owner| !owner.is_empty())
            .unwrap_or_else(|| match last_slash {
                Some(slash) if slash > 0 => path_with_namespace[..slash].to_string(),
                _ => String::new(),
            });
        if name.is_empty() || owner_path.is_empty() {
            return None;
        }
        let web_url = Some(read_string(project.get("web_url")))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "{}/{}",
                    self.host_url,
                    encode_path(&format!("{owner_path}/{name}"))
                )
            });
        let clone_url = Some(read_string(project.get("http_url_to_repo")))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| format!("{web_url}.git"));
        // A Developer or more pushes to an unprotected branch; a project whose own
        // permissions name no role is taken as one it may push to, and a push it may not
        // make fails on the Runner, saying so.
        let access_level = read_access_level(project.get("permissions"));
        let full_name = if path_with_namespace.is_empty() {
            format!("{owner_path}/{name}")
        } else {
            path_with_namespace.clone()
        };
        Some(CodeHostRepository {
            id: read_id(project.get("id")),
            description: Some(read_string(project.get("description")))
                .filter(|description| !description.is_empty()),
            default_branch: Some(read_string(project.get("default_branch")))
                .filter(|branch| !branch.is_empty())
                .unwrap_or_else(|| "main".to_string()),
            is_private: read_string(project.get("visibility")) != "public",
            can_push: project.get("archived") != Some(&Value::Bool(true))
                && !(0..DEVELOPER_ACCESS_LEVEL).contains(&access_level),
            name,
            owner_path,
            full_name,
            web_url,
            clone_url,
        })
    }
}

/// A merge request as the API answers it, or `None` for one that is not
/// (`readMergeRequest`).
pub(crate) fn read_merge_request(raw: &Value) -> Option<CodeHostPullRequestDetails> {
    let merge_request = raw.as_object()?;
    let number = positive_integer(merge_request.get("iid"))?;
    let author = merge_request.get("author").and_then(Value::as_object);
    let state = read_string(merge_request.get("state"));
    let source_project = read_id(merge_request.get("source_project_id"));
    let target_project = read_id(merge_request.get("target_project_id"));
    let is_true = |key: &str| merge_request.get(key) == Some(&Value::Bool(true));
    Some(CodeHostPullRequestDetails {
        number,
        title: read_string(merge_request.get("title")),
        is_open: state == "opened" || state == "locked",
        is_merged: state == "merged",
        is_draft: is_true("draft") || is_true("work_in_progress"),
        html_url: read_string(merge_request.get("web_url")),
        author_login: read_string(author.and_then(|author| author.get("username"))),
        author_id: read_id(author.and_then(|author| author.get("id"))),
        head_sha: read_string(merge_request.get("sha")),
        head_ref_name: read_string(merge_request.get("source_branch")),
        base_ref_name: read_string(merge_request.get("target_branch")),
        is_from_fork: source_project.is_empty()
            || target_project.is_empty()
            || source_project != target_project,
        changed_files_count: read_changes_count(merge_request.get("changes_count")),
        changed_line_count: 0,
        updated_at: read_string(merge_request.get("updated_at")),
        labels: Vec::new(),
        body: None,
        diff_refs: read_diff_refs(merge_request.get("diff_refs")),
    })
}

/// GitLab's count of a merge request's files (`readChangesCount`): a text (`"12"`), or
/// `"1000+"` past what it counts - read as that many. 0 when it says nothing.
pub fn read_changes_count(raw: Option<&Value>) -> u64 {
    let text = match raw {
        Some(Value::Number(number)) => number.to_string(),
        other => read_string(other),
    };
    let digits = text.strip_suffix('+').unwrap_or(&text);
    super::types::safe_integer(super::types::js_number(Some(&Value::String(
        digits.to_string(),
    ))))
    .filter(|count| *count > 0)
    .and_then(|count| u64::try_from(count).ok())
    .unwrap_or(0)
}

/// A full commit SHA, as GitLab names a diff's commits (`COMMIT_SHA`): 40 or 64 hexadecimal
/// characters.
fn is_full_commit_sha(sha: &str) -> bool {
    (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A merge request diff's three commits, as GitLab answers them (`readDiffRefs`), or none for
/// an answer that does not have all three: nothing can be placed on a line of a diff not
/// known.
pub fn read_diff_refs(raw: Option<&Value>) -> Option<super::types::CodeHostDiffRefs> {
    let refs = raw?.as_object()?;
    let sha = |key: &str| read_string(refs.get(key));
    let (base_sha, start_sha, head_sha) = (sha("base_sha"), sha("start_sha"), sha("head_sha"));
    [&base_sha, &start_sha, &head_sha]
        .iter()
        .all(|sha| is_full_commit_sha(sha))
        .then_some(super::types::CodeHostDiffRefs {
            base_sha,
            start_sha,
            head_sha,
        })
}

/// A membership's access level: -1 for none, or one that is not active.
fn read_member_access_level(member: Option<&Value>) -> i64 {
    let state = read_string(member.and_then(|member| member.get("state")));
    if !state.is_empty() && state != "active" {
        return -1;
    }
    super::types::js_number(member.and_then(|member| member.get("access_level")))
        .filter(|level| level.is_finite())
        .map_or(-1, |level| level as i64)
}

/// The `page_token` of the next page a `Link` header names (`readNextPageToken`).
fn next_page_token(link: &str) -> Option<String> {
    let next = link
        .split(',')
        .find(|part| part.contains(r#"rel="next""#))?;
    let address = next.split_once('<')?.1.split_once('>')?.0;
    reqwest::Url::parse(address)
        .ok()?
        .query_pairs()
        .find(|(key, value)| key == "page_token" && !value.is_empty())
        .map(|(_, value)| value.into_owned())
}

/// Whether a role may push to the project: Developer or more (`canPush`).
pub fn can_push(access_level: i64) -> bool {
    access_level >= DEVELOPER_ACCESS_LEVEL
}

/// The token's role in a project, from its permissions: the higher of its own and its
/// group's - or -1 when they name neither (`readAccessLevel`).
pub fn read_access_level(raw: Option<&Value>) -> i64 {
    let Some(permissions) = raw.and_then(Value::as_object) else {
        return -1;
    };
    ["project_access", "group_access"]
        .into_iter()
        .filter_map(|key| permissions.get(key).and_then(Value::as_object))
        .filter_map(|access| super::types::js_number(access.get("access_level")))
        .filter(|level| level.is_finite())
        .fold(-1, |level, value| level.max(value as i64))
}

/// A merge request's head pipeline, rolled up the way GitHub's check runs are: none (or
/// one that was skipped) is NoCiConfigured, still going Pending, failed or canceled Red,
/// passed Green (`summarizePipeline`).
pub fn summarize_pipeline(raw: Option<&Value>) -> CodeHostCiSummary {
    let status = raw
        .and_then(Value::as_object)
        .map(|pipeline| read_string(pipeline.get("status")).to_lowercase())
        .unwrap_or_default();
    let counts = if status.is_empty() || status == "skipped" {
        FixPullRequestCiCheckRunCounts::default()
    } else if PENDING_PIPELINE_STATUSES.contains(&status.as_str()) {
        FixPullRequestCiCheckRunCounts {
            total: 1,
            completed: 0,
            failed: 0,
            pending: 1,
        }
    } else {
        FixPullRequestCiCheckRunCounts {
            total: 1,
            completed: 1,
            failed: u32::from(FAILED_PIPELINE_STATUSES.contains(&status.as_str())),
            pending: 0,
        }
    };
    CodeHostCiSummary::of(counts)
}

/// A project's API path, by id or by its URL-encoded path (`projectPath`).
pub fn project_path(project: &str) -> String {
    format!("/projects/{}", crate::js::encode_uri_component(project))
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
        format!("The server did not say {what} as GitLab's API does. Check the server's address."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci_status::FixPullRequestCiStatus;

    fn api() -> GitLabApi {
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
        GitLabApi::new("https://gitlab.example.com", "glpat-x", Arc::new(Nowhere))
    }

    #[test]
    fn a_project_is_read_as_gitlab_lists_it() {
        let read = api().read_repository(&json!({
            "id": 7,
            "path": "api",
            "path_with_namespace": "acme/backend/api",
            "namespace": {"full_path": "acme/backend"},
            "web_url": "https://gitlab.example.com/acme/backend/api",
            "http_url_to_repo": "https://gitlab.example.com/acme/backend/api.git",
            "visibility": "internal",
            "default_branch": "develop",
            "description": "The API",
            "permissions": {"project_access": {"access_level": 30}, "group_access": null},
        }));
        assert_eq!(
            read,
            Some(CodeHostRepository {
                id: "7".to_string(),
                name: "api".to_string(),
                owner_path: "acme/backend".to_string(),
                full_name: "acme/backend/api".to_string(),
                description: Some("The API".to_string()),
                default_branch: "develop".to_string(),
                web_url: "https://gitlab.example.com/acme/backend/api".to_string(),
                clone_url: "https://gitlab.example.com/acme/backend/api.git".to_string(),
                is_private: true,
                can_push: true,
            })
        );
        // What it leaves out is made from what it says.
        let sparse = api().read_repository(&json!({
            "id": "8",
            "path_with_namespace": "acme/web app",
            "visibility": "public",
            "permissions": {"project_access": {"access_level": 20}},
        }));
        assert_eq!(
            sparse.map(|r| (
                r.name,
                r.owner_path,
                r.web_url,
                r.clone_url,
                r.default_branch,
                r.is_private,
                r.can_push
            )),
            Some((
                "web app".to_string(),
                "acme".to_string(),
                "https://gitlab.example.com/acme/web%20app".to_string(),
                "https://gitlab.example.com/acme/web%20app.git".to_string(),
                "main".to_string(),
                false,
                false
            ))
        );
        // An archived project is not pushed to; a role named nowhere is taken as one.
        let archived = api().read_repository(
            &json!({"path": "a", "namespace": {"full_path": "b"}, "archived": true}),
        );
        assert_eq!(archived.map(|r| r.can_push), Some(false));
        let unnamed_role =
            api().read_repository(&json!({"path": "a", "namespace": {"full_path": "b"}}));
        assert_eq!(unnamed_role.map(|r| r.can_push), Some(true));
        assert_eq!(api().read_repository(&json!({"path": "a"})), None);
        assert_eq!(api().read_repository(&json!([])), None);
    }

    #[test]
    fn a_pipeline_rolls_up_as_githubs_check_runs_do() {
        let conclusion = |raw: Value| summarize_pipeline(Some(&raw)).conclusion;
        assert_eq!(
            conclusion(json!(null)),
            FixPullRequestCiStatus::NoCiConfigured
        );
        assert_eq!(
            conclusion(json!({"status": "skipped"})),
            FixPullRequestCiStatus::NoCiConfigured
        );
        assert_eq!(
            conclusion(json!({"status": "RUNNING"})),
            FixPullRequestCiStatus::Pending
        );
        assert_eq!(
            conclusion(json!({"status": "manual"})),
            FixPullRequestCiStatus::Pending
        );
        assert_eq!(
            conclusion(json!({"status": "canceled"})),
            FixPullRequestCiStatus::Red
        );
        assert_eq!(
            conclusion(json!({"status": "success"})),
            FixPullRequestCiStatus::Green
        );
    }

    #[test]
    fn roles_and_paths_are_read_as_gitlab_writes_them() {
        assert_eq!(
            read_access_level(Some(
                &json!({"project_access": {"access_level": 30}, "group_access": {"access_level": 40}})
            )),
            40
        );
        assert_eq!(
            read_access_level(Some(&json!({"project_access": null}))),
            -1
        );
        assert_eq!(read_access_level(None), -1);
        assert_eq!(
            project_path("acme/backend/api"),
            "/projects/acme%2Fbackend%2Fapi"
        );
        assert_eq!(project_path("42"), "/projects/42");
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
    async fn a_commit_is_contained_where_gitlabs_compare_to_it_lists_no_commit(
    ) -> Result<(), CodeHostHttpError> {
        let transport = Arc::new(ByAddress {
            rules: vec![
                (
                    "from=deploy01&to=fix0001",
                    200,
                    r#"{"commits": [], "diffs": []}"#,
                ),
                (
                    "from=deploy02&to=fix0001",
                    200,
                    r#"{"commits": [{"id": "fix0001"}]}"#,
                ),
                ("from=deploy03&to=fix0001", 200, r#"{"diffs": []}"#),
            ],
            ..ByAddress::default()
        });
        let gitlab = GitLabApi::new("https://gitlab.example.com", "glpat-x", transport.clone());
        assert!(gitlab.contains_commit("42", "fix0001", "deploy01").await?);
        assert!(!gitlab.contains_commit("42", "fix0001", "deploy02").await?);
        // An answer that lists no commits is not one.
        assert_eq!(
            gitlab
                .contains_commit("42", "fix0001", "deploy03")
                .await
                .map_err(|error| error.kind),
            Err(CodeHostHttpErrorKind::BadResponse)
        );
        // A commit the project does not have.
        assert_eq!(
            gitlab
                .contains_commit("42", "fix0001", "unknown1")
                .await
                .map_err(|error| error.kind),
            Err(CodeHostHttpErrorKind::NotFound)
        );
        let asked = transport
            .asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default();
        assert_eq!(
            asked.first().map(String::as_str),
            Some("https://gitlab.example.com/api/v4/projects/42/repository/compare?from=deploy01&to=fix0001")
        );
        Ok(())
    }
}
