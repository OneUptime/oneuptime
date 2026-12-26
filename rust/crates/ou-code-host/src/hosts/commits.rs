//! What a deploy shipped, read from GitLab, Forgejo and Gitea (Node's `GitLabApi` and
//! `ForgejoApi` commit reads, as `CodeHostCommits.gitLab` and `.forgejo` hand them on): the
//! commits from one commit to another and the files they changed, one commit with its files
//! (and their diffs when the server gives them), a file's recent commits, and the pull (or
//! merge) requests a commit came from.
//!
//! Each server answers its own way: GitLab compares from the two commits' merge base and
//! counts lines per file from its diffs; Forgejo and Gitea compare commits - or, on a Gitea
//! older than 1.23 that compares branches only, `head`'s history is read back to `base` - and
//! say which files changed and how, not how many lines. None from `base` to `head` is the same
//! commit, or an older one (a rollback), which the compare the other way tells apart.

use serde_json::{Map, Value};
use std::collections::HashMap;

use super::address::encode_path;
use super::changed_files::read_gitlab_diff;
use super::forgejo::{repository_path, ForgejoApi, FORGEJO_PAGE_SIZE};
use super::gitlab::{project_path, GitLabApi, GITLAB_PAGE_SIZE};
use super::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use super::types::{
    is_commit_sha, js_number, read_parenthesized_numbers, read_string, safe_integer,
    CodeHostChangedFile, CodeHostCommitFile, CodeHostCommitRange, CodeHostCommitSummary,
    CodeHostPullRequestSummary, CODE_HOST_MAX_COMMITS, CODE_HOST_MAX_FILES,
};
use super::unified_diff::split_files;

/// The pages of a Forgejo or Gitea history read for a commit (`MAX_HISTORY_PAGES`).
const MAX_HISTORY_PAGES: i64 = 10;

/// The commits a file's history is read for by default.
const DEFAULT_FILE_COMMITS: usize = 10;

/// `Math.max(1, Math.min(CODE_HOST_MAX_COMMITS, Math.floor(limit ?? 10)))`.
fn commits_per_page(limit: Option<usize>) -> usize {
    limit
        .unwrap_or(DEFAULT_FILE_COMMITS)
        .clamp(1, CODE_HOST_MAX_COMMITS)
}

/// `count` as a page size the API takes.
fn page_size(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// The entries of an answer that is a list.
fn entries(answer: Option<&Value>) -> &[Value] {
    answer.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A reference a read is made at, when one is given (`ref && ref.trim()`).
fn reference_of(reference: Option<&str>) -> Option<String> {
    reference
        .map(str::trim)
        .filter(|reference| !reference.is_empty())
        .map(str::to_string)
}

/// The first line of a message, trimmed.
fn first_line(message: &str) -> String {
    message
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// A text the server sent, when it sent one that is not empty.
fn non_empty(raw: Option<&Value>) -> Option<String> {
    Some(read_string(raw)).filter(|text| !text.is_empty())
}

fn gitlab_bad_answer(what: &str) -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::BadResponse,
        format!("The server did not say {what} as GitLab's API does. Check the server's address."),
    )
}

fn forgejo_bad_answer(what: &str) -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::BadResponse,
        format!(
            "The server did not say {what} as Forgejo's and Gitea's API do. Check the server's address."
        ),
    )
}

/// A range with nothing in it: the same commit (`identical`), or an older one (`behind`).
fn empty_range(status: &str) -> CodeHostCommitRange {
    CodeHostCommitRange {
        status: status.to_string(),
        total_commits: 0,
        commits: Vec::new(),
        files: Vec::new(),
        is_truncated: false,
    }
}

/// One file of a diff a merge request's or a commit's: its path, what happened to it and its
/// lines counted.
fn commit_file_of(file: CodeHostChangedFile) -> CodeHostCommitFile {
    CodeHostCommitFile {
        path: file.filename,
        status: file.status,
        additions: Some(file.additions),
        deletions: Some(file.deletions),
    }
}

/// The merge requests a commit's message names, as GitLab writes a merge commit's: "See merge
/// request acme/checkout!482" (`readMergeRequestNumbers`), read line by line.
pub fn read_merge_request_numbers(message: &str) -> Vec<u64> {
    const MARKER: &str = "merge request ";
    let mut numbers: Vec<u64> = Vec::new();
    for line in message.split('\n') {
        let Some(at) = line.char_indices().map(|(at, _)| at).find(|at| {
            line.get(*at..at + MARKER.len())
                .is_some_and(|window| window.eq_ignore_ascii_case(MARKER))
        }) else {
            continue;
        };
        // The reference: the text after the marker, up to the next space.
        let rest = line.get(at + MARKER.len()..).unwrap_or_default().trim();
        let reference = rest.split(' ').next().unwrap_or_default();
        let Some(digits) = reference
            .rfind('!')
            .and_then(|bang| reference.get(bang + 1..))
        else {
            continue;
        };
        if digits.is_empty()
            || digits.len() > 9
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            continue;
        }
        if let Ok(number) = digits.parse::<u64>() {
            if number > 0 && !numbers.contains(&number) {
                numbers.push(number);
            }
        }
    }
    numbers
}

/// One commit as GitLab answers it, or none for one that is not (`GitLabApi.readCommit`).
pub fn read_gitlab_commit(raw: &Value) -> Option<CodeHostCommitSummary> {
    let commit = raw.as_object()?;
    let sha = read_string(commit.get("id"));
    if !is_commit_sha(&sha) {
        return None;
    }
    let message =
        non_empty(commit.get("message")).unwrap_or_else(|| read_string(commit.get("title")));
    let date =
        non_empty(commit.get("authored_date")).or_else(|| non_empty(commit.get("committed_date")));
    Some(CodeHostCommitSummary {
        sha,
        message: first_line(&message),
        author_name: non_empty(commit.get("author_name")).unwrap_or_else(|| "unknown".to_string()),
        author_login: None,
        date,
        pull_request_numbers: read_merge_request_numbers(&message),
    })
}

/// Commits as GitLab's compare lists them - oldest first - newest first (`readCommits`).
pub fn read_gitlab_commits(raw: Option<&Value>) -> Vec<CodeHostCommitSummary> {
    let mut commits: Vec<CodeHostCommitSummary> =
        entries(raw).iter().filter_map(read_gitlab_commit).collect();
    commits.reverse();
    commits
}

/// The files of a diff GitLab lists (a compare's, a commit's), counted (`readDiffFiles`).
pub fn read_gitlab_diff_files(raw: Option<&Value>) -> Vec<CodeHostCommitFile> {
    entries(raw)
        .iter()
        .filter_map(read_gitlab_diff)
        .map(commit_file_of)
        .collect()
}

impl GitLabApi {
    /// GitLab's compare of two commits, as it answers it (`readCompare`).
    pub(crate) async fn read_compare(
        &self,
        project: &str,
        from: &str,
        to: &str,
    ) -> Result<Map<String, Value>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!("{}/repository/compare", project_path(project)),
                vec![("from", Some(from.into())), ("to", Some(to.into()))],
            )
            .await?;
        answer
            .json
            .and_then(|json| json.as_object().cloned())
            .ok_or_else(|| gitlab_bad_answer("how the two commits compare"))
    }

    /// The commits from `base` to `head` and the files they changed (`compareCommits`),
    /// from their merge base: none is the same commit, or an older one (`behind`).
    pub async fn compare_commits(
        &self,
        project: &str,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CodeHostHttpError> {
        let forward = self.read_compare(project, base, head).await?;
        let commits = read_gitlab_commits(forward.get("commits"));
        if commits.is_empty() {
            let backward = self.read_compare(project, head, base).await?;
            let is_behind = !read_gitlab_commits(backward.get("commits")).is_empty();
            return Ok(empty_range(if is_behind { "behind" } else { "identical" }));
        }
        let files = read_gitlab_diff_files(forward.get("diffs"));
        let is_truncated = commits.len() > CODE_HOST_MAX_COMMITS
            || files.len() > CODE_HOST_MAX_FILES
            || forward.get("compare_timeout") == Some(&Value::Bool(true));
        Ok(CodeHostCommitRange {
            status: "ahead".to_string(),
            total_commits: u64::try_from(commits.len()).unwrap_or(u64::MAX),
            commits: commits.into_iter().take(CODE_HOST_MAX_COMMITS).collect(),
            files: files.into_iter().take(CODE_HOST_MAX_FILES).collect(),
            is_truncated,
        })
    }

    /// A commit and the first page of its diff.
    async fn commit_and_diff(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Option<Value>), CodeHostHttpError> {
        let path = format!(
            "{}/repository/commits/{}",
            project_path(project),
            crate::js::encode_uri_component(sha)
        );
        let answer = self.client().get_json(&path, Vec::new()).await?;
        let commit = answer
            .json
            .as_ref()
            .and_then(read_gitlab_commit)
            .ok_or_else(|| gitlab_bad_answer("the commit"))?;
        let diff = self
            .client()
            .get_json(
                &format!("{path}/diff"),
                vec![
                    ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await?;
        Ok((commit, diff.json))
    }

    /// One commit, and the files it changed with their lines counted (`getCommit`).
    pub async fn get_commit(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CodeHostHttpError> {
        let (commit, diff) = self.commit_and_diff(project, sha).await?;
        let mut files = read_gitlab_diff_files(diff.as_ref());
        files.truncate(CODE_HOST_MAX_FILES);
        Ok((commit, files))
    }

    /// One commit, and the files it changed with their diffs where GitLab gives them
    /// (`getCommitWithPatches`).
    pub async fn get_commit_with_patches(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostChangedFile>), CodeHostHttpError> {
        let (commit, diff) = self.commit_and_diff(project, sha).await?;
        let files = entries(diff.as_ref())
            .iter()
            .filter_map(read_gitlab_diff)
            .take(CODE_HOST_MAX_FILES)
            .collect();
        Ok((commit, files))
    }

    /// The recent commits that touched `file_path`, newest first (`listCommitsForFile`): at
    /// most `limit` (10 when none, at most [`CODE_HOST_MAX_COMMITS`]), at `reference` when one
    /// is given.
    pub async fn list_commits_for_file(
        &self,
        project: &str,
        file_path: &str,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CodeHostCommitSummary>, CodeHostHttpError> {
        let per_page = commits_per_page(limit);
        let answer = self
            .client()
            .get_json(
                &format!("{}/repository/commits", project_path(project)),
                vec![
                    ("path", Some(file_path.into())),
                    ("per_page", Some(page_size(per_page).into())),
                    ("page", Some(1i64.into())),
                    ("ref_name", reference_of(reference).map(Into::into)),
                ],
            )
            .await?;
        Ok(entries(answer.json.as_ref())
            .iter()
            .filter_map(read_gitlab_commit)
            .take(per_page)
            .collect())
    }

    /// The merge requests a commit is in, as GitLab lists them (`listMergeRequestsOfCommit`).
    pub async fn list_merge_requests_of_commit(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!(
                    "{}/repository/commits/{}/merge_requests",
                    project_path(project),
                    crate::js::encode_uri_component(sha)
                ),
                Vec::new(),
            )
            .await?;
        Ok(entries(answer.json.as_ref())
            .iter()
            .filter_map(|entry| {
                let merge_request = entry.as_object()?;
                let number = safe_integer(js_number(merge_request.get("iid")))
                    .filter(|number| *number > 0)
                    .and_then(|number| u64::try_from(number).ok())?;
                Some(CodeHostPullRequestSummary {
                    number,
                    title: read_string(merge_request.get("title")),
                    author_login: non_empty(
                        merge_request
                            .get("author")
                            .and_then(|author| author.get("username")),
                    ),
                    merged_at: non_empty(merge_request.get("merged_at")),
                    url: read_string(merge_request.get("web_url")),
                })
            })
            .collect())
    }
}

/// A file's status in the words GitHub's lists use (`readFileStatus`).
fn read_forgejo_file_status(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "added" => "added",
        "removed" | "deleted" => "removed",
        "renamed" => "renamed",
        _ => "modified",
    }
}

/// One commit as Forgejo or Gitea answers it, or none for one that is not
/// (`ForgejoApi.readCommit`).
pub fn read_forgejo_commit(raw: &Value) -> Option<CodeHostCommitSummary> {
    let entry = raw.as_object()?;
    let sha = read_string(entry.get("sha"));
    if !is_commit_sha(&sha) {
        return None;
    }
    let commit = entry.get("commit");
    let author = commit.and_then(|commit| commit.get("author"));
    let message = read_string(commit.and_then(|commit| commit.get("message")));
    let login = non_empty(entry.get("author").and_then(|author| author.get("login")));
    Some(CodeHostCommitSummary {
        sha,
        message: first_line(&message),
        author_name: non_empty(author.and_then(|author| author.get("name")))
            .or_else(|| login.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        author_login: login,
        date: non_empty(author.and_then(|author| author.get("date"))),
        // "Title (#12)", and "Merge pull request 'Title' (#12) from ...".
        pull_request_numbers: read_parenthesized_numbers(&message),
    })
}

/// What is left of a file's change `before` once its next one is `status`: nothing of a file that
/// was added and is removed again.
fn joined_status(before: &'static str, status: &'static str) -> Option<&'static str> {
    match (before, status) {
        ("added", "removed") => None,
        // Renamed, then changed: still the rename it was.
        ("added", _) | ("renamed", "modified") => Some(before),
        (_, "added") => Some("modified"),
        _ => Some(status),
    }
}

/// The files of commits as Forgejo lists them (newest first, each with the files it changed),
/// as the change they make together (`combineCommitFiles`): a file added and then changed was
/// added, one added and then removed is left out, and one removed and added again was changed.
pub fn combine_commit_files(entries: &[Value]) -> Vec<CodeHostCommitFile> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut statuses: Vec<(String, Option<&'static str>)> = Vec::new();
    for entry in entries.iter().rev() {
        let Some(files) = entry.get("files").and_then(Value::as_array) else {
            continue;
        };
        for file in files {
            let path = read_string(file.get("filename"));
            if path.is_empty() {
                continue;
            }
            let status = read_forgejo_file_status(&read_string(file.get("status")));
            match places.get(&path).and_then(|at| statuses.get_mut(*at)) {
                Some((_, known @ Some(_))) => {
                    *known = known.and_then(|before| joined_status(before, status));
                }
                // New, or gone with the commits before this one.
                _ => {
                    places.insert(path.clone(), statuses.len());
                    statuses.push((path, Some(status)));
                }
            }
        }
    }
    statuses
        .into_iter()
        .filter_map(|(path, status)| {
            Some(CodeHostCommitFile {
                path,
                status: status?.to_string(),
                additions: None,
                deletions: None,
            })
        })
        .collect()
}

/// Commits as Forgejo lists them (newest first), as a deploy's range (`toRange`).
fn to_range(
    status: &str,
    entries: &[Value],
    total_commits: u64,
    is_truncated: bool,
) -> CodeHostCommitRange {
    let commits: Vec<CodeHostCommitSummary> =
        entries.iter().filter_map(read_forgejo_commit).collect();
    let files = combine_commit_files(entries);
    let listed = u64::try_from(commits.len()).unwrap_or(u64::MAX);
    let is_truncated = is_truncated
        || commits.len() > CODE_HOST_MAX_COMMITS
        || total_commits > listed
        || files.len() > CODE_HOST_MAX_FILES;
    CodeHostCommitRange {
        status: status.to_string(),
        total_commits: total_commits.max(listed),
        commits: commits.into_iter().take(CODE_HOST_MAX_COMMITS).collect(),
        files: files.into_iter().take(CODE_HOST_MAX_FILES).collect(),
        is_truncated,
    }
}

/// Whether `sha` is the commit `wanted` names (in full, or abbreviated).
fn is_wanted(sha: &str, wanted: &str) -> bool {
    !sha.is_empty() && !wanted.is_empty() && (sha == wanted || sha.starts_with(wanted))
}

impl ForgejoApi {
    /// The compare of two commits, as the server answers it (`readCompare`).
    async fn read_compare(
        &self,
        owner: &str,
        name: &str,
        from: &str,
        to: &str,
    ) -> Result<Map<String, Value>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!(
                    "{}/compare/{}...{}",
                    repository_path(owner, name),
                    encode_path(from),
                    encode_path(to)
                ),
                Vec::new(),
            )
            .await?;
        answer
            .json
            .and_then(|json| json.as_object().cloned())
            .ok_or_else(|| forgejo_bad_answer("how the two commits compare"))
    }

    /// A page of `reference`'s history, newest first, with the files of each commit when
    /// `with_files`.
    async fn history_page(
        &self,
        owner: &str,
        name: &str,
        reference: &str,
        page: i64,
        with_files: bool,
    ) -> Result<Vec<Value>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!("{}/commits", repository_path(owner, name)),
                vec![
                    ("sha", Some(reference.into())),
                    ("page", Some(page.into())),
                    ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ("stat", Some(false.into())),
                    ("verification", Some(false.into())),
                    ("files", Some(with_files.into())),
                ],
            )
            .await?;
        Ok(entries(answer.json.as_ref()).to_vec())
    }

    /// Whether `commit` is in the history of `containing`, a page at a time, newest first, as
    /// far as [`MAX_HISTORY_PAGES`] pages (`historyContains`): past them, not contained - a
    /// deploy that old is no deploy of the fix ([`ForgejoApi::contains_commit`]).
    pub(super) async fn history_contains(
        &self,
        owner: &str,
        name: &str,
        commit: &str,
        containing: &str,
    ) -> Result<bool, CodeHostHttpError> {
        let wanted = commit.trim().to_lowercase();
        for page in 1..=MAX_HISTORY_PAGES {
            let commits = self
                .history_page(owner, name, containing, page, false)
                .await?;
            if commits
                .iter()
                .any(|entry| is_wanted(&read_string(entry.get("sha")).to_lowercase(), &wanted))
            {
                return Ok(true);
            }
            if page_size(commits.len()) < FORGEJO_PAGE_SIZE {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// The commits from `base` to `head` on a server that cannot compare commits: `head`'s
    /// history, newest first, until `base` - as far as [`MAX_HISTORY_PAGES`] pages
    /// (`readRangeFromHistory`). A history that ends without it is a rollback when `head` is
    /// in `base`'s history, and otherwise one that took another way (diverged).
    async fn read_range_from_history(
        &self,
        owner: &str,
        name: &str,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CodeHostHttpError> {
        let wanted = base.trim().to_lowercase();
        let mut listed: Vec<Value> = Vec::new();
        for page in 1..=MAX_HISTORY_PAGES {
            let page_entries = self.history_page(owner, name, head, page, true).await?;
            let is_last = page_size(page_entries.len()) < FORGEJO_PAGE_SIZE;
            for entry in page_entries {
                if is_wanted(&read_string(entry.get("sha")).to_lowercase(), &wanted) {
                    let total = u64::try_from(listed.len()).unwrap_or(u64::MAX);
                    return Ok(if listed.is_empty() {
                        empty_range("identical")
                    } else {
                        to_range("ahead", &listed, total, false)
                    });
                }
                listed.push(entry);
            }
            if is_last {
                // The whole history, and no `base` in it.
                let total = u64::try_from(listed.len()).unwrap_or(u64::MAX);
                let is_behind = self.history_contains(owner, name, head, base).await?;
                return Ok(if is_behind {
                    empty_range("behind")
                } else {
                    to_range("diverged", &listed, total, false)
                });
            }
        }
        // More commits than were read: those read, and that there are more.
        let total = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        Ok(to_range("ahead", &listed, total, true))
    }

    /// The commits from `base` to `head`, newest first, and the files they changed - which
    /// and how (`compareCommits`). A server whose compare takes branches only (Gitea before
    /// 1.23, which answers 404) has `head`'s history read back to `base` instead.
    pub async fn compare_commits(
        &self,
        owner: &str,
        name: &str,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CodeHostHttpError> {
        let compare = match self.read_compare(owner, name, base, head).await {
            Ok(compare) => compare,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                return self.read_range_from_history(owner, name, base, head).await;
            }
            Err(error) => return Err(error),
        };
        let listed = entries(compare.get("commits"));
        let total = safe_integer(js_number(compare.get("total_commits")))
            .and_then(|total| u64::try_from(total).ok());
        let total_commits =
            total.unwrap_or_else(|| u64::try_from(listed.len()).unwrap_or(u64::MAX));
        if total_commits == 0 && listed.is_empty() {
            let backward = self.read_compare(owner, name, head, base).await?;
            let is_behind = match safe_integer(js_number(backward.get("total_commits"))) {
                Some(total) => total > 0,
                None => !entries(backward.get("commits")).is_empty(),
            };
            return Ok(empty_range(if is_behind { "behind" } else { "identical" }));
        }
        let listed_count = u64::try_from(listed.len()).unwrap_or(u64::MAX);
        Ok(to_range(
            "ahead",
            listed,
            total_commits.max(listed_count),
            false,
        ))
    }

    /// A commit as the server answers it, with its files.
    async fn commit_answer(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<Value, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!(
                    "{}/git/commits/{}",
                    repository_path(owner, name),
                    crate::js::encode_uri_component(sha)
                ),
                vec![
                    ("stat", Some(false.into())),
                    ("verification", Some(false.into())),
                    ("files", Some(true.into())),
                ],
            )
            .await?;
        Ok(answer.json.unwrap_or(Value::Null))
    }

    /// One commit, and the files it changed - which and how; the server counts lines for the
    /// whole commit only (`getCommit`).
    pub async fn get_commit(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CodeHostHttpError> {
        let answer = self.commit_answer(owner, name, sha).await?;
        let commit =
            read_forgejo_commit(&answer).ok_or_else(|| forgejo_bad_answer("the commit"))?;
        let mut files = combine_commit_files(std::slice::from_ref(&answer));
        files.truncate(CODE_HOST_MAX_FILES);
        Ok((commit, files))
    }

    /// One commit and its files with their diffs, from `/git/commits/{sha}.diff` where the
    /// server serves it, else its file list without them (`getCommitWithPatches`).
    pub async fn get_commit_with_patches(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostChangedFile>), CodeHostHttpError> {
        let (commit, files) = self.get_commit(owner, name, sha).await?;
        let diff = self
            .client()
            .get_text(&format!(
                "{}/git/commits/{}.diff",
                repository_path(owner, name),
                crate::js::encode_uri_component(sha)
            ))
            .await;
        match diff {
            Ok(answer) => {
                let parsed = split_files(&answer.text, CODE_HOST_MAX_FILES);
                if !parsed.files.is_empty() {
                    return Ok((commit, parsed.files));
                }
            }
            Err(error) if error.is_credential_refusal() => return Err(error),
            Err(_) => {}
        }
        Ok((
            commit,
            files
                .into_iter()
                .map(|file| CodeHostChangedFile {
                    filename: file.path,
                    previous_filename: None,
                    status: if file.status.is_empty() {
                        "modified".to_string()
                    } else {
                        file.status
                    },
                    additions: file.additions.unwrap_or(0),
                    deletions: file.deletions.unwrap_or(0),
                    patch: None,
                })
                .collect(),
        ))
    }

    /// The recent commits that touched `file_path`, newest first (`listCommitsForFile`): at
    /// most `limit` (10 when none, at most [`CODE_HOST_MAX_COMMITS`]), at `reference` when one
    /// is given.
    pub async fn list_commits_for_file(
        &self,
        owner: &str,
        name: &str,
        file_path: &str,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CodeHostCommitSummary>, CodeHostHttpError> {
        let limit = commits_per_page(limit);
        let answer = self
            .client()
            .get_json(
                &format!("{}/commits", repository_path(owner, name)),
                vec![
                    ("path", Some(file_path.into())),
                    ("page", Some(1i64.into())),
                    ("limit", Some(page_size(limit).into())),
                    ("stat", Some(false.into())),
                    ("verification", Some(false.into())),
                    ("files", Some(false.into())),
                    ("sha", reference_of(reference).map(Into::into)),
                ],
            )
            .await?;
        Ok(entries(answer.json.as_ref())
            .iter()
            .filter_map(read_forgejo_commit)
            .take(limit)
            .collect())
    }

    /// The pull request a commit was merged with (`getPullRequestOfCommit`): the server knows
    /// it for a pull request's merge (or squash) commit and for no other; none when it says
    /// nothing, as a server older than the API does with a 404.
    pub async fn get_pull_request_of_commit(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CodeHostHttpError> {
        let answer = match self
            .client()
            .get_json(
                &format!(
                    "{}/commits/{}/pull",
                    repository_path(owner, name),
                    crate::js::encode_uri_component(sha)
                ),
                Vec::new(),
            )
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let Some(pull_request) = answer.json.as_ref().and_then(Value::as_object) else {
            return Ok(Vec::new());
        };
        let Some(number) = safe_integer(js_number(pull_request.get("number")))
            .filter(|number| *number > 0)
            .and_then(|number| u64::try_from(number).ok())
        else {
            return Ok(Vec::new());
        };
        Ok(vec![CodeHostPullRequestSummary {
            number,
            title: read_string(pull_request.get("title")),
            author_login: non_empty(pull_request.get("user").and_then(|user| user.get("login"))),
            merged_at: non_empty(pull_request.get("merged_at")),
            url: read_string(pull_request.get("html_url")),
        }])
    }
}

#[cfg(test)]
mod tests;
