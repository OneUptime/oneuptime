use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::TimeZone;
use serde_json::json;

use super::*;
use crate::hosts::http::{
    CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};

/// A server of the test's own: each answer is given to the first request whose method and
/// address hold its key; anything else is a 404. It keeps what it was asked, with the body.
#[derive(Debug, Default)]
struct Recorded {
    answers: Vec<(CodeHostHttpMethod, String, u16, String)>,
    asked: Mutex<Vec<(CodeHostHttpMethod, String, Option<Value>)>>,
}

impl Recorded {
    fn new(answers: &[(CodeHostHttpMethod, &str, u16, Value)]) -> Arc<Self> {
        Arc::new(Self {
            answers: answers
                .iter()
                .map(|(method, key, status, body)| {
                    (*method, (*key).to_string(), *status, body.to_string())
                })
                .collect(),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<(CodeHostHttpMethod, String, Option<Value>)> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl CodeHostTransport for Recorded {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((
                request.method,
                request.url.clone(),
                request
                    .body
                    .as_deref()
                    .and_then(|body| serde_json::from_str(body).ok()),
            ));
        }
        let (status, body) = self
            .answers
            .iter()
            .find(|(method, key, _, _)| {
                *method == request.method && request.url.contains(key.as_str())
            })
            .map_or((404, "{}".to_string()), |(_, _, status, body)| {
                (*status, body.clone())
            });
        Ok(CodeHostHttpResponse::new(status, body, BTreeMap::new()))
    }
}

fn no_wait(_: u32) -> std::time::Duration {
    std::time::Duration::ZERO
}

fn gitlab(server: &Arc<Recorded>) -> GitLabApi {
    GitLabApi::new("https://gitlab.example.com", "glpat-x", server.clone()).with_back_off(no_wait)
}

fn forgejo(server: &Arc<Recorded>) -> ForgejoApi {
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

#[test]
fn a_repositorys_visibility_is_read_as_each_host_says_it() {
    assert_eq!(
        read_gitlab_visibility(Some(&json!({ "visibility": "Public" }))),
        Some(true)
    );
    assert_eq!(
        read_gitlab_visibility(Some(&json!({ "visibility": "internal" }))),
        Some(false)
    );
    assert_eq!(
        read_gitlab_visibility(Some(&json!({ "visibility": "private" }))),
        Some(false)
    );
    assert_eq!(read_gitlab_visibility(Some(&json!({}))), None);
    assert_eq!(read_gitlab_visibility(None), None);

    let forgejo = |repository: Value| read_forgejo_visibility(Some(&repository));
    assert_eq!(forgejo(json!({ "private": false })), Some(true));
    assert_eq!(forgejo(json!({ "private": true })), Some(false));
    assert_eq!(
        forgejo(json!({ "private": false, "internal": true })),
        Some(false)
    );
    // An organization only its members, or signed-in users, see.
    assert_eq!(
        forgejo(json!({ "private": false, "owner": { "visibility": "limited" } })),
        Some(false)
    );
    assert_eq!(
        forgejo(json!({ "private": false, "owner": { "visibility": "Private" } })),
        Some(false)
    );
    assert_eq!(
        forgejo(json!({ "private": false, "owner": { "visibility": "public" } })),
        Some(true)
    );
    // A server that does not say is no answer.
    assert_eq!(forgejo(json!({ "private": "no" })), None);
    assert_eq!(forgejo(json!([])), None);
}

#[test]
fn forgejo_applies_a_suggestion_from_version_18_and_gitea_never() {
    let info = |product: &str, version: &str| CodeHostServerInfo {
        product: Some(product.to_string()),
        version: Some(version.to_string()),
    };
    assert!(applies_suggestions(&info("Forgejo", "18.0.1+gitea-1.22.0")));
    assert!(applies_suggestions(&info("Forgejo", "v19.1.0")));
    assert!(!applies_suggestions(&info(
        "Forgejo",
        "11.0.3+gitea-1.22.0"
    )));
    assert!(!applies_suggestions(&info("Gitea", "1.24.0")));
    assert!(!applies_suggestions(&info("Forgejo", "nightly")));
    assert!(!applies_suggestions(&CodeHostServerInfo::default()));
}

#[test]
fn a_discussion_says_whether_gitlab_placed_it_on_its_line() {
    assert_eq!(
        read_discussion(Some(&json!({
            "id": "6a9c",
            "notes": [{ "type": "DiffNote", "position": { "new_line": 4 } }]
        }))),
        Ok(GitLabDiscussion {
            discussion_id: "6a9c".to_string(),
            is_on_its_line: true
        })
    );
    assert_eq!(
        read_discussion(Some(&json!({ "id": "6a9d", "notes": [{ "type": null }] })))
            .map(|discussion| discussion.is_on_its_line),
        Ok(false)
    );
    assert!(read_discussion(Some(&json!({ "notes": [] }))).is_err());
}

#[test]
fn a_merge_request_and_a_pull_request_carry_their_counts_time_and_diff() {
    let merge_request = read_merge_request(&json!({
        "iid": 12,
        "state": "opened",
        "source_project_id": 7,
        "target_project_id": 7,
        "changes_count": "1000+",
        "updated_at": "2026-12-18T10:00:00.000Z",
        "diff_refs": { "base_sha": SHA_A, "start_sha": SHA_B, "head_sha": SHA_C }
    }));
    assert!(merge_request.is_some(), "the merge request is read");
    let Some(merge_request) = merge_request else {
        return;
    };
    assert_eq!(merge_request.changed_files_count, 1000);
    assert_eq!(merge_request.updated_at, "2026-12-18T10:00:00.000Z");
    assert_eq!(
        merge_request.diff_refs,
        Some(CodeHostDiffRefs {
            base_sha: SHA_A.to_string(),
            start_sha: SHA_B.to_string(),
            head_sha: SHA_C.to_string(),
        })
    );
    // A diff whose commits are not all whole is none.
    let partial = read_merge_request(&json!({
        "iid": 13, "diff_refs": { "base_sha": SHA_A, "start_sha": "abc", "head_sha": SHA_C }
    }));
    assert_eq!(
        partial.and_then(|merge_request| merge_request.diff_refs),
        None
    );
    assert_eq!(crate::hosts::gitlab::read_changes_count(Some(&json!(7))), 7);
    assert_eq!(
        crate::hosts::gitlab::read_changes_count(Some(&json!("x"))),
        0
    );
    assert_eq!(crate::hosts::gitlab::read_changes_count(None), 0);

    let pull_request = read_pull_request(&json!({
        "number": 5,
        "state": "open",
        "changed_files": 3,
        "additions": 10,
        "deletions": "4",
        "updated_at": "2026-12-18T11:00:00Z"
    }));
    assert_eq!(
        pull_request.map(|pull_request| (
            pull_request.changed_files_count,
            pull_request.changed_line_count,
            pull_request.updated_at
        )),
        Some((3, 14, "2026-12-18T11:00:00Z".to_string()))
    );
}

#[tokio::test]
async fn gitlab_lists_the_open_merge_requests_changed_since_oldest_first() {
    let server = Recorded::new(&[
        (
            CodeHostHttpMethod::Get,
            "/merge_requests?",
            200,
            json!([
                { "iid": 4, "state": "opened", "updated_at": "2026-12-18T10:01:00.000Z" },
                { "not": "a merge request" },
                { "iid": 9, "state": "opened", "updated_at": "2026-12-18T10:02:00.000Z" }
            ]),
        ),
        (
            CodeHostHttpMethod::Get,
            "/projects/42",
            200,
            json!({ "visibility": "private" }),
        ),
    ]);
    let api = gitlab(&server);
    let after = Utc
        .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
        .single()
        .unwrap_or_default();
    let listed = api.list_updated_merge_requests("42", after, 500).await;
    assert_eq!(
        listed.map(|merge_requests| merge_requests
            .iter()
            .map(|merge_request| merge_request.number)
            .collect::<Vec<_>>()),
        Ok(vec![4, 9])
    );
    let asked = server.asked();
    let url = &asked[0].1;
    for part in [
        "state=opened",
        "updated_after=2026-12-18T10%3A00%3A00.000Z",
        "order_by=updated_at",
        "sort=asc",
        "per_page=100",
        "page=1",
    ] {
        assert!(url.contains(part), "{url} holds {part}");
    }
    assert_eq!(api.is_project_public("42").await, Some(false));
    // A project GitLab will not answer for cannot be told.
    assert_eq!(api.is_project_public("43").await, None);
}

#[tokio::test]
async fn gitlab_writes_a_commit_status_and_a_suggestion_on_its_line() {
    let server = Recorded::new(&[
        (
            CodeHostHttpMethod::Post,
            "/statuses/",
            201,
            json!({ "id": 1 }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/merge_requests/12/discussions",
            201,
            json!({ "id": "d1", "notes": [{ "type": "DiffNote", "position": {} }] }),
        ),
    ]);
    let api = gitlab(&server);
    let long_name = "n".repeat(300);
    assert_eq!(
        api.set_commit_status(
            "acme/shop",
            SHA_A,
            true,
            &long_name,
            "Sensitive data fails the check.",
            "https://oneuptime.example.com/r"
        )
        .await,
        Ok(())
    );
    let refs = CodeHostDiffRefs {
        base_sha: SHA_A.to_string(),
        start_sha: SHA_B.to_string(),
        head_sha: SHA_C.to_string(),
    };
    let comment = CodeHostLineComment {
        path: "src/new.ts".to_string(),
        old_path: Some("src/old.ts".to_string()),
        line: 14,
        body: "```suggestion:-0+0\nlog(id)\n```".to_string(),
    };
    let discussion = api
        .create_merge_request_diff_discussion("acme/shop", 12, &comment.body, &refs, &comment)
        .await;
    assert_eq!(
        discussion.map(|discussion| discussion.is_on_its_line),
        Ok(true)
    );
    let asked = server.asked();
    assert!(asked[0].1.contains("/projects/acme%2Fshop/statuses/"));
    let status = asked[0].2.clone().unwrap_or_default();
    assert_eq!(status["state"], json!("failed"));
    assert_eq!(status["name"].as_str().map(str::len), Some(255));
    assert_eq!(
        status["target_url"],
        json!("https://oneuptime.example.com/r")
    );
    let position = asked[1].2.clone().unwrap_or_default()["position"].clone();
    assert_eq!(
        position,
        json!({
            "position_type": "text",
            "base_sha": SHA_A,
            "start_sha": SHA_B,
            "head_sha": SHA_C,
            "old_path": "src/old.ts",
            "new_path": "src/new.ts",
            "new_line": 14
        })
    );
}

#[tokio::test]
async fn forgejo_reads_the_changed_pull_requests_back_to_the_last_poll() {
    let server = Recorded::new(&[
        (
            CodeHostHttpMethod::Get,
            "/pulls?",
            200,
            json!([
                { "number": 8, "state": "open", "updated_at": "2026-12-18T10:05:00Z" },
                { "number": 7, "state": "open", "updated_at": "2026-12-18T10:01:00Z" },
                { "number": 6, "state": "open", "updated_at": "2026-12-18T09:59:00Z" },
                { "number": 5, "state": "open", "updated_at": "2026-12-18T09:00:00Z" }
            ]),
        ),
        (
            CodeHostHttpMethod::Get,
            "/repos/acme/shop",
            200,
            json!({ "private": false, "owner": { "visibility": "public" } }),
        ),
    ]);
    let api = forgejo(&server);
    let after = Utc
        .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
        .single()
        .unwrap_or_default();
    let listed = api
        .list_updated_pull_requests("acme", "shop", after, 3)
        .await;
    assert_eq!(
        listed.map(|pull_requests| pull_requests
            .iter()
            .map(|pull_request| pull_request.number)
            .collect::<Vec<_>>()),
        Ok(vec![8, 7])
    );
    // It stopped at the first older one: one page read.
    let asked = server.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].1.contains("sort=recentupdate") && asked[0].1.contains("limit=50"));
    assert_eq!(api.is_repository_public("acme", "shop").await, Some(true));
}

#[tokio::test]
async fn forgejo_writes_a_commit_status_and_one_review_of_the_suggestions() {
    let server = Recorded::new(&[
        (
            CodeHostHttpMethod::Post,
            "/statuses/",
            201,
            json!({ "id": 3 }),
        ),
        (
            CodeHostHttpMethod::Post,
            "/pulls/5/reviews",
            200,
            json!({ "id": 77 }),
        ),
        (CodeHostHttpMethod::Post, "/pulls/6/reviews", 200, json!({})),
    ]);
    let api = forgejo(&server);
    assert_eq!(
        api.set_commit_status(
            "acme",
            "shop",
            SHA_A,
            false,
            "OneUptime production review",
            "No leak fails the check.",
            "https://oneuptime.example.com/r"
        )
        .await,
        Ok(())
    );
    let comments = [CodeHostLineComment {
        path: "src/a.ts".to_string(),
        old_path: None,
        line: 3,
        body: "Mask the email.".to_string(),
    }];
    assert_eq!(
        api.create_pull_request_review("acme", "shop", 5, SHA_B, "Suggested changes", &comments)
            .await,
        Ok(77)
    );
    // A review the server answers no id for was not written as asked.
    assert!(api
        .create_pull_request_review("acme", "shop", 6, SHA_B, "Suggested changes", &comments)
        .await
        .is_err());
    let asked = server.asked();
    let status = asked[0].2.clone().unwrap_or_default();
    assert_eq!(
        status,
        json!({
            "state": "success",
            "context": "OneUptime production review",
            "description": "No leak fails the check.",
            "target_url": "https://oneuptime.example.com/r"
        })
    );
    let review = asked[1].2.clone().unwrap_or_default();
    assert_eq!(
        review,
        json!({
            "body": "Suggested changes",
            "commit_id": SHA_B,
            "event": "COMMENT",
            "comments": [{ "path": "src/a.ts", "body": "Mask the email.", "new_position": 3, "old_position": 0 }]
        })
    );
}
