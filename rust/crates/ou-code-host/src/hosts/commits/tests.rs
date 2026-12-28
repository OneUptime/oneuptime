use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::*;
use crate::hosts::http::{CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport};

/// A server of the test's own: each answer is given to the first request whose address
/// holds its key; anything else is a 404.
#[derive(Debug, Default)]
struct Scripted {
    answers: Vec<(String, u16, String)>,
    asked: Mutex<Vec<String>>,
}

impl Scripted {
    fn new(answers: &[(&str, u16, Value)]) -> Arc<Self> {
        Arc::new(Self {
            answers: answers
                .iter()
                .map(|(key, status, body)| {
                    let text = match body {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    ((*key).to_string(), *status, text)
                })
                .collect(),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl CodeHostTransport for Scripted {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(request.url.clone());
        }
        let (status, body) = self
            .answers
            .iter()
            .find(|(key, _, _)| request.url.contains(key.as_str()))
            .map_or((404, "{}".to_string()), |(_, status, body)| {
                (*status, body.clone())
            });
        Ok(CodeHostHttpResponse::new(status, body, BTreeMap::new()))
    }
}

fn no_wait(_: u32) -> std::time::Duration {
    std::time::Duration::ZERO
}

fn gitlab(server: &Arc<Scripted>) -> GitLabApi {
    GitLabApi::new("https://gitlab.example.com", "glpat-x", server.clone()).with_back_off(no_wait)
}

fn forgejo(server: &Arc<Scripted>) -> ForgejoApi {
    ForgejoApi::new(
        "https://code.example.com",
        "token-x",
        server.clone(),
        Some("Forgejo"),
    )
    .with_back_off(no_wait)
}

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn gitlab_commit(sha: &str, message: &str) -> Value {
    json!({
        "id": sha,
        "title": "ignored when there is a message",
        "message": message,
        "author_name": "Ada",
        "authored_date": "2026-12-01T10:00:00Z",
    })
}

#[test]
fn a_gitlab_merge_commit_names_its_merge_request() {
    assert_eq!(
        read_merge_request_numbers("Merge branch 'x' into 'main'\n\nSee merge request acme/checkout!482\nSee Merge Request other!7 more\nmerge request !0\nmerge request x!1234567890"),
        [482, 7]
    );
    assert_eq!(
        read_merge_request_numbers("no reference"),
        Vec::<u64>::new()
    );
    let commit = read_gitlab_commit(&gitlab_commit(
        SHA_A,
        "Fix the cart\n\nSee merge request acme/checkout!12",
    ));
    assert_eq!(
        commit,
        Some(CodeHostCommitSummary {
            sha: SHA_A.to_string(),
            message: "Fix the cart".to_string(),
            author_name: "Ada".to_string(),
            author_login: None,
            date: Some("2026-12-01T10:00:00Z".to_string()),
            pull_request_numbers: vec![12],
        })
    );
    // Its title when it has no message, its committed date when it has no authored one.
    let sparse = read_gitlab_commit(
        &json!({ "id": SHA_B, "title": "Only a title", "committed_date": "2026-12-02T00:00:00Z" }),
    );
    assert_eq!(
        sparse.map(|commit| (commit.message, commit.author_name, commit.date)),
        Some((
            "Only a title".to_string(),
            "unknown".to_string(),
            Some("2026-12-02T00:00:00Z".to_string())
        ))
    );
    assert_eq!(read_gitlab_commit(&json!({ "id": "not-a-sha" })), None);
}

#[tokio::test]
async fn gitlab_compares_two_commits_newest_first_and_tells_a_rollback() {
    let server = Scripted::new(&[
        (
            &format!("/repository/compare?from={SHA_A}&to={SHA_C}"),
            200,
            json!({
                "commits": [gitlab_commit(SHA_A, "older"), gitlab_commit(SHA_B, "newer (#3)")],
                "diffs": [
                    { "old_path": "a.ts", "new_path": "a.ts", "diff": "@@ -1 +1,2 @@\n-x\n+y\n+z\n" },
                    { "old_path": "gone.ts", "new_path": "gone.ts", "deleted_file": true, "diff": "" },
                ],
                "compare_timeout": false,
            }),
        ),
        (
            &format!("/repository/compare?from={SHA_C}&to={SHA_A}"),
            200,
            json!({ "commits": [] }),
        ),
        (
            &format!("/repository/compare?from={SHA_B}&to={SHA_A}"),
            200,
            json!({ "commits": [] }),
        ),
        (
            &format!("/repository/compare?from={SHA_A}&to={SHA_B}"),
            200,
            json!({ "commits": [gitlab_commit(SHA_B, "x")] }),
        ),
    ]);
    let api = gitlab(&server);
    let range = api.compare_commits("acme/checkout", SHA_A, SHA_C).await;
    assert!(range.is_ok(), "{range:?}");
    let Ok(range) = range else {
        return;
    };
    assert_eq!(range.status, "ahead");
    assert_eq!(range.total_commits, 2);
    assert_eq!(
        range
            .commits
            .iter()
            .map(|commit| commit.message.as_str())
            .collect::<Vec<_>>(),
        ["newer (#3)", "older"]
    );
    assert_eq!(
        range
            .files
            .iter()
            .map(|file| (
                file.path.as_str(),
                file.status.as_str(),
                file.additions,
                file.deletions
            ))
            .collect::<Vec<_>>(),
        [
            ("a.ts", "modified", Some(2), Some(1)),
            ("gone.ts", "removed", Some(0), Some(0))
        ]
    );
    assert!(!range.is_truncated);
    // Nothing forward, something back: the head is older than the base.
    let behind = api.compare_commits("acme/checkout", SHA_B, SHA_A).await;
    assert_eq!(behind.map(|range| range.status), Ok("behind".to_string()));
    assert!(server
        .asked()
        .iter()
        .all(|url| url.starts_with("https://gitlab.example.com/api/v4/projects/acme%2Fcheckout/")));
}

#[tokio::test]
async fn gitlab_reads_a_commit_its_diffs_a_files_history_and_its_merge_requests() {
    let server = Scripted::new(&[
        (
            &format!("/repository/commits/{SHA_A}/diff?per_page=100&page=1"),
            200,
            json!([
                { "old_path": "a.ts", "new_path": "b.ts", "renamed_file": true, "diff": "@@ -1 +1 @@\n-x\n+y\n" },
                { "old_path": "big.ts", "new_path": "big.ts", "diff": "", "too_large": true },
            ]),
        ),
        (
            &format!("/repository/commits/{SHA_A}/merge_requests"),
            200,
            json!([
                { "iid": 12, "title": "Fix the cart", "author": { "username": "ada" }, "merged_at": "2026-12-01T11:00:00Z", "web_url": "https://gitlab.example.com/acme/checkout/-/merge_requests/12" },
                { "iid": 0, "title": "no number" },
                "not an object",
            ]),
        ),
        (
            &format!("/repository/commits/{SHA_A}"),
            200,
            gitlab_commit(SHA_A, "Fix the cart"),
        ),
        (
            "/repository/commits?path=src%2Fa.ts&per_page=2&page=1&ref_name=main",
            200,
            json!([
                gitlab_commit(SHA_B, "two"),
                gitlab_commit(SHA_C, "three"),
                gitlab_commit(SHA_A, "past the limit"),
            ]),
        ),
    ]);
    let api = gitlab(&server);
    let read = api.get_commit("acme/checkout", SHA_A).await;
    assert_eq!(
        read.as_ref().map(|(commit, files)| (
            commit.message.as_str(),
            files
                .iter()
                .map(|file| (file.path.as_str(), file.status.as_str()))
                .collect::<Vec<_>>()
        )),
        Ok((
            "Fix the cart",
            vec![("b.ts", "renamed"), ("big.ts", "modified")]
        ))
    );
    let patches = api.get_commit_with_patches("acme/checkout", SHA_A).await;
    assert_eq!(
        patches.map(|(_, files)| files
            .into_iter()
            .map(|file| (file.filename, file.previous_filename, file.patch))
            .collect::<Vec<_>>()),
        Ok(vec![
            (
                "b.ts".to_string(),
                Some("a.ts".to_string()),
                Some("@@ -1 +1 @@\n-x\n+y".to_string())
            ),
            ("big.ts".to_string(), None, None),
        ])
    );
    let history = api
        .list_commits_for_file("acme/checkout", "src/a.ts", Some(" main "), Some(2))
        .await;
    assert_eq!(
        history.map(|commits| commits
            .into_iter()
            .map(|commit| commit.message)
            .collect::<Vec<_>>()),
        Ok(vec!["two".to_string(), "three".to_string()])
    );
    let merge_requests = api
        .list_merge_requests_of_commit("acme/checkout", SHA_A)
        .await;
    assert_eq!(
        merge_requests,
        Ok(vec![CodeHostPullRequestSummary {
            number: 12,
            title: "Fix the cart".to_string(),
            author_login: Some("ada".to_string()),
            merged_at: Some("2026-12-01T11:00:00Z".to_string()),
            url: "https://gitlab.example.com/acme/checkout/-/merge_requests/12".to_string(),
        }])
    );
    // A commit that is not one is an answer GitLab's API does not give.
    let missing = gitlab(&Scripted::new(&[(
        "/repository/commits/",
        200,
        json!({ "id": "x" }),
    )]))
    .get_commit("acme/checkout", SHA_B)
    .await;
    assert!(missing.is_err_and(|error| error.kind == CodeHostHttpErrorKind::BadResponse));
}

fn forgejo_commit(sha: &str, message: &str, files: Value) -> Value {
    json!({
        "sha": sha,
        "commit": { "message": message, "author": { "name": "", "date": "2026-12-03T09:00:00Z" } },
        "author": { "login": "grace" },
        "files": files,
    })
}

#[test]
fn forgejos_commits_and_their_files_are_read_as_the_change_they_make_together() {
    let commit = read_forgejo_commit(&forgejo_commit(
        SHA_A,
        "Merge pull request 'Cart' (#12) from fix into main\n\nbody (#13)",
        json!([]),
    ));
    assert_eq!(
        commit,
        Some(CodeHostCommitSummary {
            sha: SHA_A.to_string(),
            message: "Merge pull request 'Cart' (#12) from fix into main".to_string(),
            author_name: "grace".to_string(),
            author_login: Some("grace".to_string()),
            date: Some("2026-12-03T09:00:00Z".to_string()),
            pull_request_numbers: vec![12, 13],
        })
    );
    // Newest first: added then changed is added; added then removed is gone; removed then
    // added again is changed; renamed then changed is still renamed.
    let combined = combine_commit_files(&[
        forgejo_commit(
            SHA_C,
            "3",
            json!([
                { "filename": "new.ts", "status": "modified" },
                { "filename": "temp.ts", "status": "removed" },
                { "filename": "back.ts", "status": "added" },
                { "filename": "moved.ts", "status": "modified" },
            ]),
        ),
        forgejo_commit(
            SHA_B,
            "2",
            json!([
                { "filename": "temp.ts", "status": "added" },
                { "filename": "back.ts", "status": "deleted" },
            ]),
        ),
        forgejo_commit(
            SHA_A,
            "1",
            json!([
                { "filename": "new.ts", "status": "added" },
                { "filename": "moved.ts", "status": "renamed" },
                { "filename": "", "status": "added" },
            ]),
        ),
    ]);
    assert_eq!(
        combined
            .iter()
            .map(|file| (file.path.as_str(), file.status.as_str()))
            .collect::<Vec<_>>(),
        [
            ("new.ts", "added"),
            ("moved.ts", "renamed"),
            ("back.ts", "modified")
        ]
    );
}

#[test]
fn a_file_that_was_removed_and_is_added_again_is_a_new_one() {
    let combined = combine_commit_files(&[
        forgejo_commit(
            SHA_C,
            "3",
            json!([{ "filename": "a.ts", "status": "added" }]),
        ),
        forgejo_commit(
            SHA_B,
            "2",
            json!([{ "filename": "a.ts", "status": "removed" }]),
        ),
        forgejo_commit(
            SHA_A,
            "1",
            json!([
                { "filename": "a.ts", "status": "added" },
                { "filename": "b.ts", "status": "added" },
            ]),
        ),
    ]);
    let files: Vec<_> = combined
        .iter()
        .map(|file| (file.path.as_str(), file.status.as_str()))
        .collect();
    assert_eq!(files, [("b.ts", "added"), ("a.ts", "added")]);
}

#[test]
fn the_files_of_large_commits_are_joined_in_a_time_in_line_with_their_number() {
    const MANY: usize = 100_000;
    let files = |status: &str| -> Value {
        let file = |n| json!({ "filename": format!("src/{n:06}.ts"), "status": status });
        (0..MANY).map(file).collect()
    };
    let combined = combine_commit_files(&[
        forgejo_commit(SHA_B, "2", files("modified")),
        forgejo_commit(SHA_A, "1", files("added")),
    ]);
    assert_eq!(combined.len(), MANY);
    assert!(combined.iter().all(|file| file.status == "added"));
    assert_eq!(combined[MANY - 1].path, "src/099999.ts");
}

#[tokio::test]
async fn forgejo_compares_commits_or_reads_an_old_giteas_history_back_to_the_base() {
    let server = Scripted::new(&[
        (
            &format!("/compare/{SHA_A}...{SHA_C}"),
            200,
            json!({
                "total_commits": 2,
                "commits": [
                    forgejo_commit(SHA_C, "newest", json!([{ "filename": "a.ts", "status": "modified" }])),
                    forgejo_commit(SHA_B, "older", json!([{ "filename": "b.ts", "status": "added" }])),
                ],
            }),
        ),
        (
            &format!("/compare/{SHA_C}...{SHA_A}"),
            200,
            json!({ "total_commits": 0, "commits": [] }),
        ),
        (
            &format!("/compare/{SHA_B}...{SHA_A}"),
            200,
            json!({ "total_commits": 1, "commits": [] }),
        ),
        (
            &format!("/compare/{SHA_A}...{SHA_B}"),
            200,
            json!({ "total_commits": 0, "commits": [] }),
        ),
    ]);
    let api = forgejo(&server);
    let range = api.compare_commits("acme", "checkout", SHA_A, SHA_C).await;
    assert_eq!(
        range.as_ref().map(|range| (
            range.status.as_str(),
            range.total_commits,
            range
                .commits
                .iter()
                .map(|commit| commit.message.as_str())
                .collect::<Vec<_>>(),
            range
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.status.as_str(), file.additions))
                .collect::<Vec<_>>(),
        )),
        Ok((
            "ahead",
            2,
            vec!["newest", "older"],
            vec![("b.ts", "added", None), ("a.ts", "modified", None)]
        ))
    );
    let behind = api.compare_commits("acme", "checkout", SHA_A, SHA_B).await;
    assert_eq!(behind.map(|range| range.status), Ok("behind".to_string()));

    // A Gitea that compares branches only: the head's history, back to the base.
    let old_gitea = Scripted::new(&[(
        &format!("/commits?sha={SHA_C}&page=1"),
        200,
        json!([
            forgejo_commit(
                SHA_C,
                "newest",
                json!([{ "filename": "a.ts", "status": "modified" }])
            ),
            forgejo_commit(SHA_B, "older", json!([])),
            forgejo_commit(SHA_A, "the base", json!([])),
        ]),
    )]);
    let history = forgejo(&old_gitea)
        .compare_commits("acme", "checkout", SHA_A, SHA_C)
        .await;
    assert_eq!(
        history.map(|range| (range.status, range.commits.len(), range.is_truncated)),
        Ok(("ahead".to_string(), 2, false))
    );
}

#[tokio::test]
async fn forgejo_reads_a_commit_with_its_diff_a_files_history_and_its_pull_request() {
    let diff = "diff --git a/src/a.ts b/src/a.ts\nindex 1..2 100644\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-x\n+y\n";
    let server = Scripted::new(&[
        (&format!("/git/commits/{SHA_A}.diff"), 200, json!(diff)),
        (
            &format!("/git/commits/{SHA_A}?stat=false&verification=false&files=true"),
            200,
            forgejo_commit(
                SHA_A,
                "Fix (#4)",
                json!([{ "filename": "src/a.ts", "status": "modified" }]),
            ),
        ),
        (
            &format!("/git/commits/{SHA_B}?"),
            200,
            forgejo_commit(
                SHA_B,
                "No diff here",
                json!([{ "filename": "src/b.ts", "status": "deleted" }]),
            ),
        ),
        (
            &format!("/commits/{SHA_A}/pull"),
            200,
            json!({ "number": 4, "title": "Fix", "user": { "login": "grace" }, "html_url": "https://code.example.com/acme/checkout/pulls/4" }),
        ),
        (
            "/commits?path=src%2Fa.ts&page=1&limit=10&stat=false&verification=false&files=false",
            200,
            json!([
                forgejo_commit(SHA_A, "one", json!([])), { "sha": "nope" },
            ]),
        ),
    ]);
    let api = forgejo(&server);
    let patched = api.get_commit_with_patches("acme", "checkout", SHA_A).await;
    assert_eq!(
        patched.map(|(commit, files)| (
            commit.pull_request_numbers,
            files
                .into_iter()
                .map(|file| (file.filename, file.patch.is_some()))
                .collect::<Vec<_>>()
        )),
        Ok((vec![4], vec![("src/a.ts".to_string(), true)]))
    );
    // No diff route: the file list, without diffs.
    let unpatched = api.get_commit_with_patches("acme", "checkout", SHA_B).await;
    assert_eq!(
        unpatched.map(|(_, files)| files
            .into_iter()
            .map(|file| (file.filename, file.status, file.patch))
            .collect::<Vec<_>>()),
        Ok(vec![("src/b.ts".to_string(), "removed".to_string(), None)])
    );
    let history = api
        .list_commits_for_file("acme", "checkout", "src/a.ts", None, None)
        .await;
    assert_eq!(history.map(|commits| commits.len()), Ok(1));
    let pull_requests = api
        .get_pull_request_of_commit("acme", "checkout", SHA_A)
        .await;
    assert_eq!(
        pull_requests.map(|pull_requests| pull_requests
            .into_iter()
            .map(|pull_request| (pull_request.number, pull_request.author_login))
            .collect::<Vec<_>>()),
        Ok(vec![(4, Some("grace".to_string()))])
    );
    // A server without the API answers none.
    let none = api
        .get_pull_request_of_commit("acme", "checkout", SHA_C)
        .await;
    assert_eq!(none, Ok(Vec::new()));

    // A non-object Forgejo commit answer triggers forgejo_bad_answer.
    let bad = Scripted::new(&[(&format!("/git/commits/{SHA_A}"), 200, json!([]))]);
    let bad_err = forgejo(&bad)
        .get_commit_with_patches("acme", "checkout", SHA_A)
        .await;
    assert!(matches!(
        bad_err,
        Err(err) if err.kind == CodeHostHttpErrorKind::BadResponse && err.message.contains("Forgejo's and Gitea's API")
    ));
}
