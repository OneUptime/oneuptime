//! Comprehensive mock-server test matrix covering `GitLabApi`, `ForgejoApi`, `learning`,
//! `changed_files`, `failing_ci`, and `CodeHostConnectionApi` delegation across GitLab,
//! Forgejo, and plain-Git connections.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::code_owners::CodeOwnerReviewers;
use ou_code_host::connections::CONNECTION_TABLE;
use ou_code_host::github::app::{bot_login, slugify_app_name};
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::forgejo::ForgejoApi;
use ou_code_host::hosts::gitlab::{GitLabApi, ProjectAccessTokenRequest};
use ou_code_host::hosts::http::{CodeHostHttpErrorKind, UnguardedTransportForTests};
use ou_code_host::hosts::writes::{CodeHostFileBlob, CodeHostFileExpected, CodeHostFileWrite};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{InteractionProps, PgHookRegistry};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connection_api::{connection, repository};
use crate::support::{table, Db, TestResult, PROJECT};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn json_resp(status: u16, body: Value) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        code,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn json_resp_with_header(
    status: u16,
    body: Value,
    name: &'static str,
    value: &'static str,
) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        code,
        [("content-type", "application/json"), (name, value)],
        body.to_string(),
    )
        .into_response()
}

fn text_resp(status: u16, body: &str) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, [("content-type", "text/plain")], body.to_string()).into_response()
}

async fn start_mock<F>(handler: F) -> Result<String, Box<dyn std::error::Error>>
where
    F: Fn(Method, String, String, Value) -> Response + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    let app = Router::new()
        .fallback(
            |State(handler): State<Arc<F>>, method: Method, uri: Uri, body: Bytes| async move {
                let path = uri.path().to_string();
                let query = uri.query().unwrap_or("").to_string();
                let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                handler(method, path, query, parsed)
            },
        )
        .with_state(handler);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn mock_host_router(method: Method, path: String, query: String, body: Value) -> Response {
    match (method.as_str(), path.as_str()) {
        // ---- GitLab v4 endpoints ----
        ("GET", "/api/v4/users") => {
            if query.contains("username=ada") {
                json_resp(200, json!([{ "id": 11, "username": "Ada", "state": "active" }]))
            } else if query.contains("username=blocked") {
                json_resp(200, json!([{ "id": 12, "username": "blocked", "state": "blocked" }]))
            } else {
                json_resp(200, json!([]))
            }
        }
        ("PUT", "/api/v4/projects/101/merge_requests/10") => json_resp(200, json!({ "iid": 10 })),
        ("GET", "/api/v4/projects/101/merge_requests") => {
            if query.contains("source_branch=fix") {
                json_resp(
                    200,
                    json!([
                        "not-an-object",
                        { "state": "opened" },
                        {
                            "iid": 1, "id": 1001, "state": "opened",
                            "source_project_id": 999, "target_project_id": 101,
                            "source_branch": "fix", "target_branch": "main"
                        },
                        {
                            "iid": 2, "id": 1002, "state": "closed",
                            "source_project_id": 101, "target_project_id": 101,
                            "source_branch": "fix", "target_branch": "main"
                        },
                        {
                            "iid": 10, "id": 1010, "state": "locked",
                            "source_project_id": 101, "target_project_id": 101,
                            "source_branch": "fix", "target_branch": "main",
                            "web_url": "https://gitlab.example/acme/api/-/merge_requests/10"
                        }
                    ]),
                )
            } else {
                json_resp(200, json!([]))
            }
        }
        ("GET", "/api/v4/projects/101/merge_requests/10") => json_resp(
            200,
            json!({
                "iid": 10,
                "title": "Fix null pointer",
                "state": "merged",
                "draft": false,
                "web_url": "https://gitlab.example/acme/api/-/merge_requests/10",
                "author": { "id": 11, "username": "ada" },
                "sha": SHA_A,
                "merge_commit_sha": SHA_B,
                "merged_at": "2026-12-20T00:00:00Z",
                "source_branch": "fix",
                "target_branch": "main",
                "source_project_id": 101,
                "target_project_id": 101,
                "head_pipeline": { "id": 500, "sha": SHA_A, "status": "failed" }
            }),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/11") => json_resp(
            200,
            json!({
                "iid": 11,
                "state": "merged",
                "squash_commit_sha": SHA_A,
                "head_pipeline": { "id": 501, "sha": SHA_A, "status": "success" }
            }),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/12") => json_resp(
            200,
            json!({
                "iid": 12,
                "state": "opened",
                "head_pipeline": { "id": 502, "status": "running" }
            }),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/13") => json_resp(
            200,
            json!({
                "iid": 13,
                "state": "closed"
            }),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/99") => json_resp(200, json!({})),
        ("GET", "/api/v4/projects/101/members/all/42") => {
            json_resp(200, json!({ "access_level": 40, "state": "active" }))
        }
        ("GET", "/api/v4/projects/101/members/all/404") => {
            json_resp(404, json!({ "message": "404 Not found" }))
        }
        ("GET", "/api/v4/projects/101/members/all/500") => {
            json_resp(500, json!({ "message": "server error" }))
        }
        ("GET", "/api/v4/projects/101/members/all") => {
            if query.contains("query=ada") {
                json_resp(
                    200,
                    json!([
                        { "username": "Ada", "access_level": 20, "state": "active" },
                        { "username": "ada", "access_level": 40, "state": "active" },
                        { "username": "other", "access_level": 50, "state": "active" }
                    ]),
                )
            } else if query.contains("query=missing") {
                json_resp(404, json!({ "message": "Not Found" }))
            } else {
                json_resp(500, json!({ "message": "boom" }))
            }
        }
        ("POST", "/api/v4/projects/101/merge_requests/10/notes")
        | ("POST", "/api/v4/projects/101/issues/10/notes")
        | ("PUT", "/api/v4/projects/101/merge_requests/10/notes/55")
        | ("PUT", "/api/v4/projects/101/issues/10/notes/56") => {
            if body.get("body").and_then(Value::as_str) == Some("bad") {
                json_resp(200, json!({}))
            } else {
                json_resp(201, json!({ "id": 55 }))
            }
        }
        ("GET", "/api/v4/projects/101/merge_requests/10/diffs") => {
            if query.split('&').any(|p| p == "page=1") {
                json_resp_with_header(
                    200,
                    json!([{ "new_path": "src/a.ts", "old_path": "src/a.ts", "new_file": true, "diff": "+a\n" }]),
                    "x-next-page",
                    "2",
                )
            } else {
                json_resp(
                    200,
                    json!([
                        { "new_path": "src/b.ts", "old_path": "src/b.ts", "diff": "+b\n-c\n" },
                        { "new_path": "src/c.ts", "old_path": "src/c.ts", "diff": "+d\n" }
                    ]),
                )
            }
        }
        ("GET", "/api/v4/projects/101/merge_requests/11/diffs") => {
            json_resp(404, json!({ "message": "404 Not Found" }))
        }
        ("GET", "/api/v4/projects/101/merge_requests/11/changes") => json_resp(
            200,
            json!({
                "overflow": true,
                "changes": [{ "new_path": "legacy.ts", "old_path": "legacy.ts", "diff": "+x\n" }]
            }),
        ),
        ("GET", "/api/v4/projects/101/pipelines/500/jobs") => json_resp(
            200,
            json!([
                { "id": 701, "name": "unit", "stage": "test", "status": "failed", "failure_reason": "script_failure" },
                { "id": 702, "name": "lint", "stage": "check", "status": "failed" },
                { "id": 703, "name": "blank", "stage": "check", "status": "failed" }
            ]),
        ),
        ("GET", "/api/v4/projects/101/jobs/701/trace") => {
            text_resp(200, "ERROR with glpat-secret-token-value in log\nline 2")
        }
        ("GET", "/api/v4/projects/101/jobs/702/trace") => {
            json_resp(403, json!({ "message": "Forbidden" }))
        }
        ("GET", "/api/v4/projects/101/jobs/703/trace") => text_resp(200, "   \n  "),
        ("GET", "/api/v4/projects/101/merge_requests/10/commits") => json_resp(
            200,
            json!([
                { "id": SHA_B, "message": "Second", "author_name": "Ada", "author_email": "ada@example.com" },
                { "id": SHA_A, "title": "First", "author_name": "Bob" }
            ]),
        ),
        ("GET", "/api/v4/projects/101/merge_requests/10/notes") => json_resp(
            200,
            json!([
                { "body": "Please fix", "author": { "username": "ada" }, "position": { "new_path": "src/a.ts" } }
            ]),
        ),
        ("GET", "/api/v4/projects/101/repository/compare") => {
            if query.contains("from=main") {
                json_resp(200, json!({ "commits": [], "diffs": [] }))
            } else {
                json_resp(
                    200,
                    json!({
                        "commits": [{ "id": SHA_B, "title": "Commit B", "author_name": "Ada", "created_at": "2026-12-20T00:00:00Z" }],
                        "diffs": [{ "new_path": "src/a.ts", "old_path": "src/a.ts", "diff": "+line\n" }]
                    }),
                )
            }
        }
        ("GET", "/api/v4/projects/101/repository/commits") => json_resp(
            200,
            json!([{ "id": SHA_A, "title": "Touched file", "author_name": "Ada", "created_at": "2026-12-20T00:00:00Z" }]),
        ),
        ("GET", p) if p == format!("/api/v4/projects/101/repository/commits/{SHA_A}") => json_resp(
            200,
            json!({ "id": SHA_A, "title": "Commit A", "author_name": "Ada", "created_at": "2026-12-20T00:00:00Z" }),
        ),
        ("GET", p) if p == format!("/api/v4/projects/101/repository/commits/{SHA_A}/diff") => {
            json_resp(
                200,
                json!([{ "new_path": "src/a.ts", "old_path": "src/a.ts", "diff": "+x\n-y\n" }]),
            )
        }
        ("GET", p)
            if p == format!("/api/v4/projects/101/repository/commits/{SHA_A}/merge_requests") =>
        {
            json_resp(
                200,
                json!([{ "iid": 10, "title": "MR 10", "web_url": "https://gitlab.example/mr/10", "state": "merged" }]),
            )
        }
        ("GET", "/api/v4/projects/101") => json_resp(
            200,
            json!({
                "id": 101, "path": "api", "path_with_namespace": "acme/backend/api",
                "namespace": { "full_path": "acme/backend" }, "default_branch": "develop",
                "visibility": "private"
            }),
        ),
        ("GET", "/api/v4/projects/101/repository/branches/develop") => json_resp(
            200,
            json!({ "name": "develop", "protected": true, "commit": { "id": SHA_A } }),
        ),
        ("POST", "/api/v4/projects/101/repository/branches") => {
            json_resp(201, json!({ "name": "fix-1" }))
        }
        ("GET", "/api/v4/projects/101/repository/files/src%2Fa.ts") => json_resp(
            200,
            json!({
                "encoding": "base64",
                "content": STANDARD.encode("hello\n"),
                "blob_id": SHA_A,
                "last_commit_id": SHA_B
            }),
        ),
        ("GET", "/api/v4/projects/101/repository/files/bad_encoding.txt") => json_resp(
            200,
            json!({ "encoding": "utf-16", "content": "abc" }),
        ),
        ("GET", "/api/v4/projects/101/repository/files/err.txt") => {
            json_resp(403, json!({ "message": "forbidden" }))
        }
        ("POST", "/api/v4/projects/101/repository/commits") => {
            json_resp(201, json!({ "id": SHA_B }))
        }
        ("POST", "/api/v4/projects/101/merge_requests") => json_resp(
            201,
            json!({ "id": 1020, "iid": 20, "state": "opened", "web_url": "" }),
        ),
        ("POST", "/api/v4/projects/101/access_tokens") => {
            match body.get("name").and_then(Value::as_str) {
                Some("bad") => json_resp(201, json!({ "id": 1 })),
                Some("fallback-exp") => {
                    json_resp(201, json!({ "id": 77, "token": "glpat-minted", "expires_at": "" }))
                }
                _ => json_resp(
                    201,
                    json!({ "id": 77, "token": "glpat-minted", "expires_at": "2026-12-30" }),
                ),
            }
        }
        ("DELETE", "/api/v4/projects/101/access_tokens/77") => text_resp(204, ""),
        ("DELETE", "/api/v4/projects/101/access_tokens/404") => {
            json_resp(404, json!({ "message": "Not Found" }))
        }
        ("DELETE", "/api/v4/projects/101/access_tokens/500") => {
            json_resp(500, json!({ "message": "boom" }))
        }
        ("GET", "/api/v4/projects/101/repository/files/unauth.ts") => {
            json_resp(401, json!({ "message": "401 Unauthorized" }))
        }

        // ---- Forgejo v1 endpoints ----
        ("GET", "/api/v1/repositories/99") | ("GET", "/api/v1/repos/ada/app") => json_resp(
            200,
            json!({
                "id": 99,
                "name": "app",
                "full_name": "ada/app",
                "owner": { "login": "ada" },
                "default_branch": "main",
                "private": true,
                "permissions": { "push": true }
            }),
        ),
        ("GET", "/api/v1/repositories/98") => json_resp(200, json!({})),
        ("POST", "/api/v1/repos/ada/app/pulls") => match body.get("title").and_then(Value::as_str) {
            Some("merged") => json_resp(201, json!({ "id": 1, "number": 7, "merged": true })),
            Some("closed") => json_resp(201, json!({ "id": 2, "number": 8, "state": "closed" })),
            Some("bad") => json_resp(201, json!({})),
            _ => json_resp(
                201,
                json!({ "id": 3, "number": 9, "state": "open", "html_url": "" }),
            ),
        },
        ("POST", "/api/v1/repos/ada/app/pulls/7/requested_reviewers") => json_resp(201, json!({})),
        ("GET", "/api/v1/repos/ada/app/pulls") => {
            if query.split('&').any(|p| p == "page=1") {
                let mut entries: Vec<Value> = (0..50)
                    .map(|i| {
                        json!({
                            "number": 100 + i,
                            "state": "open",
                            "head": { "ref": "other", "repo": { "id": 99 } },
                            "base": { "ref": "main", "repo": { "id": 99 } }
                        })
                    })
                    .collect();
                entries[0] = json!({
                    "number": 50,
                    "state": "open",
                    "head": { "ref": "fix", "repo": { "id": 888 } },
                    "base": { "ref": "main", "repo": { "id": 99 } }
                });
                json_resp(200, Value::Array(entries))
            } else {
                json_resp(
                    200,
                    json!([{
                        "id": 700,
                        "number": 7,
                        "state": "open",
                        "html_url": "https://forgejo.example/ada/app/pulls/7",
                        "head": { "ref": "fix", "repo": { "id": 99 } },
                        "base": { "ref": "main", "repo": { "id": 99 } }
                    }]),
                )
            }
        }
        ("GET", "/api/v1/repos/ada/app/pulls/7") => json_resp(
            200,
            json!({
                "number": 7,
                "title": "Forgejo Fix",
                "state": "closed",
                "merged": true,
                "merge_commit_sha": SHA_B,
                "merged_at": "2026-12-20T00:00:00Z",
                "html_url": "https://forgejo.example/ada/app/pulls/7",
                "user": { "id": 5, "login": "ada" },
                "head": { "ref": "fix", "sha": SHA_A, "repo": { "id": 99 } },
                "base": { "ref": "main", "repo": { "id": 99 } }
            }),
        ),
        ("GET", "/api/v1/repos/ada/app/pulls/8") => json_resp(200, json!({ "state": "open" })),
        ("GET", "/api/v1/repos/ada/app/pulls/9") => json_resp(200, json!({ "state": "closed" })),
        ("GET", "/api/v1/repos/ada/app/pulls/99") => json_resp(200, json!({})),
        ("GET", "/api/v1/repos/ada/app/collaborators/ada/permission") => {
            json_resp(200, json!({ "permission": "Write" }))
        }
        ("GET", "/api/v1/repos/ada/app/collaborators/empty/permission") => {
            json_resp(200, json!({ "permission": "" }))
        }
        ("GET", "/api/v1/repos/ada/app/collaborators/unknown/permission") => {
            json_resp(404, json!({ "message": "Not Found" }))
        }
        ("GET", "/api/v1/repos/ada/app/collaborators/forbidden/permission") => {
            json_resp(403, json!({ "message": "Forbidden" }))
        }
        ("GET", "/api/v1/repos/ada/app/collaborators/err/permission") => {
            json_resp(500, json!({ "message": "boom" }))
        }
        ("POST", "/api/v1/repos/ada/app/issues/7/comments")
        | ("PATCH", "/api/v1/repos/ada/app/issues/comments/77") => {
            if body.get("body").and_then(Value::as_str) == Some("bad") {
                json_resp(200, json!({}))
            } else {
                json_resp(
                    201,
                    json!({ "id": 77, "html_url": "https://forgejo.example/ada/app/issues/7#issuecomment-77" }),
                )
            }
        }
        ("GET", "/api/v1/repos/ada/app/commits/main/status") => json_resp(
            200,
            json!({
                "sha": SHA_A,
                "statuses": [
                    { "status": "failure", "context": "unit", "description": "failed 1" },
                    { "status": "success", "context": "lint" }
                ]
            }),
        ),
        ("GET", "/api/v1/repos/ada/app/commits/empty/status") => json_resp(200, json!({})),
        ("GET", "/api/v1/repos/ada/app/pulls/7.diff") => text_resp(
            200,
            "diff --git a/a.go b/a.go\n--- a/a.go\n+++ b/a.go\n@@ -1 +1 @@\n-old\n+new\n",
        ),
        ("GET", "/api/v1/repos/ada/app/pulls/8.diff") => {
            json_resp(401, json!({ "message": "Unauthorized" }))
        }
        ("GET", "/api/v1/repos/ada/app/pulls/9.diff") => {
            json_resp(500, json!({ "message": "diff too large" }))
        }
        ("GET", "/api/v1/repos/ada/app/pulls/9/files") => {
            if query.split('&').any(|p| p == "page=1") {
                let page1: Vec<Value> = (0..50)
                    .map(|i| {
                        json!({
                            "filename": format!("src/f{i}.go"),
                            "status": if i == 0 { "added" } else if i == 1 { "renamed" } else { "changed" },
                            "previous_filename": if i == 1 { "src/old.go" } else { "" },
                            "additions": 2,
                            "deletions": 1
                        })
                    })
                    .collect();
                json_resp(200, Value::Array(page1))
            } else {
                json_resp(
                    200,
                    json!([{ "filename": "src/last.go", "status": "deleted", "additions": 0, "deletions": 5 }]),
                )
            }
        }
        ("GET", "/api/v1/repos/ada/app/pulls/7/commits") => json_resp(
            200,
            json!([{
                "sha": SHA_A,
                "commit": { "message": "Fix\ndetails", "author": { "name": "Ada", "email": "ada@example.com" } },
                "author": { "login": "ada" }
            }]),
        ),
        ("GET", "/api/v1/repos/ada/app/pulls/7/reviews") => json_resp(
            200,
            json!([{ "body": "LGTM", "state": "APPROVED", "user": { "login": "bob", "is_bot": false } }]),
        ),
        ("GET", "/api/v1/repos/ada/app/issues/7/comments") => json_resp(
            200,
            json!([{ "body": "Bot note", "user": { "login": "ci", "is_bot": true } }]),
        ),
        ("GET", "/api/v1/repos/ada/app/contents/folder") => {
            json_resp(200, json!({ "type": "dir" }))
        }
        ("GET", "/api/v1/repos/ada/app/contents/too_big") => {
            json_resp(200, json!({ "type": "file" }))
        }
        ("GET", "/api/v1/repos/ada/app/contents/src/a.go") => json_resp(
            200,
            json!({ "type": "file", "sha": SHA_A, "content": STANDARD.encode("package main\n") }),
        ),
        ("GET", "/api/v1/repos/ada/app/contents/err.go") => {
            json_resp(403, json!({ "message": "forbidden" }))
        }
        ("GET", "/api/v1/repos/ada/app/branches/main") => json_resp(
            200,
            json!({ "name": "main", "protected": true, "commit": { "id": SHA_A } }),
        ),
        ("POST", "/api/v1/repos/ada/app/branches") => json_resp(201, json!({ "name": "fix-1" })),
        ("POST", "/api/v1/repos/ada/app/contents") => {
            json_resp(201, json!({ "commit": { "sha": SHA_B } }))
        }
        ("GET", p) if p.starts_with("/api/v1/repos/ada/app/compare/") => {
            if p.contains("/compare/main...") {
                json_resp(200, json!({ "total_commits": 0, "commits": [], "files": [] }))
            } else {
                json_resp(
                    200,
                    json!({
                        "commits": [{ "sha": SHA_B, "commit": { "message": "C", "author": { "name": "Ada", "date": "2026-12-20T00:00:00Z" } } }],
                        "files": [{ "filename": "src/a.go", "status": "modified", "additions": 1, "deletions": 0 }]
                    }),
                )
            }
        }
        ("GET", p) if p == format!("/api/v1/repos/ada/app/git/commits/{SHA_A}") => json_resp(
            200,
            json!({
                "sha": SHA_A,
                "commit": { "message": "Commit A", "author": { "name": "Ada", "date": "2026-12-20T00:00:00Z" } },
                "files": [{ "filename": "src/a.go", "status": "modified", "additions": 1, "deletions": 0 }]
            }),
        ),
        ("GET", p) if p == format!("/api/v1/repos/ada/app/git/commits/{SHA_A}.diff") => text_resp(
            200,
            "diff --git a/src/a.go b/src/a.go\n--- a/src/a.go\n+++ b/src/a.go\n@@ -1 +1 @@\n-a\n+b\n",
        ),
        ("GET", "/api/v1/repos/ada/app/commits") => json_resp(
            200,
            json!([{ "sha": SHA_A, "commit": { "message": "Touched", "author": { "name": "Ada", "date": "2026-12-20T00:00:00Z" } } }]),
        ),
        ("GET", p) if p == format!("/api/v1/repos/ada/app/commits/{SHA_A}/pull") => json_resp(
            200,
            json!({ "number": 7, "title": "PR 7", "html_url": "https://forgejo.example/ada/app/pulls/7", "state": "closed", "merged": true }),
        ),
        _ => json_resp(404, json!({ "message": format!("unhandled {method} {path}") })),
    }
}

#[tokio::test]
async fn gitlab_api_covers_reviewers_mrs_members_notes_diffs_pipelines_learning_and_tokens(
) -> TestResult {
    let base = start_mock(mock_host_router).await?;
    let api = GitLabApi::new(
        &base,
        "glpat-secret-token-value",
        Arc::new(UnguardedTransportForTests),
    )
    .with_back_off(|_| std::time::Duration::ZERO);

    // Reviewers: active kept, blocked/unknown skipped, empty does no PUT
    let asked = api
        .request_reviewers(
            "101",
            10,
            &["ada".into(), "blocked".into(), "nobody".into()],
        )
        .await?;
    assert_eq!(asked, vec!["Ada".to_string()]);
    assert!(api
        .request_reviewers("101", 10, &["nobody".into()])
        .await?
        .is_empty());

    // Open MR search skips forks and closed MRs, accepts locked same-project MR
    let found = api.find_open_merge_request("101", "fix", "main").await?;
    assert_eq!(found.as_ref().map(|mr| mr.number), Some(10));
    assert!(api
        .find_open_merge_request("101", "none", "main")
        .await?
        .is_none());

    // MR states: merged (merge_commit_sha, squash_commit_sha), open, closed + details
    let st10 = api.get_merge_request_state("101", 10).await?;
    assert_eq!(st10.state, PullRequestState::Merged);
    assert_eq!(st10.merge_commit_sha.as_deref(), Some(SHA_B));
    let st11 = api.get_merge_request_state("101", 11).await?;
    assert_eq!(st11.state, PullRequestState::Merged);
    assert_eq!(st11.merge_commit_sha.as_deref(), Some(SHA_A));
    assert_eq!(
        api.get_merge_request_state("101", 12).await?.state,
        PullRequestState::Open
    );
    assert_eq!(
        api.get_merge_request_state("101", 13).await?.state,
        PullRequestState::Closed
    );
    let details = api.get_merge_request("101", 10).await?;
    assert_eq!(details.number, 10);
    assert!(api.get_merge_request("101", 99).await.is_err());

    // Member access level by id and username
    assert_eq!(api.get_member_access_level("101", "not-num").await?, -1);
    assert_eq!(api.get_member_access_level("101", "42").await?, 40);
    assert_eq!(api.get_member_access_level("101", "404").await?, -1);
    assert!(api.get_member_access_level("101", "500").await.is_err());
    assert_eq!(
        api.get_member_access_level_by_username("101", "  ").await?,
        -1
    );
    assert_eq!(
        api.get_member_access_level_by_username("101", "Ada")
            .await?,
        40
    );
    assert_eq!(
        api.get_member_access_level_by_username("101", "missing")
            .await?,
        -1
    );
    assert!(api
        .get_member_access_level_by_username("101", "err")
        .await
        .is_err());

    // Notes create & update (MR + issue, URL suffix + empty URL + bad answer)
    let n1 = api
        .create_merge_request_note("101", 10, "hi", "https://gitlab.example/mr/10/")
        .await?;
    assert_eq!(n1.html_url, "https://gitlab.example/mr/10#note_55");
    let n2 = api.create_issue_note("101", 10, "hi", "").await?;
    assert!(n2.html_url.is_empty());
    let n3 = api
        .update_merge_request_note("101", 10, 55, "edited", "https://gitlab.example/mr/10")
        .await?;
    assert_eq!(n3.comment_id, 55);
    let n4 = api
        .update_issue_note("101", 10, 56, "edited", "https://gitlab.example/issues/10")
        .await?;
    assert_eq!(n4.comment_id, 55);
    assert!(api
        .create_merge_request_note("101", 10, "bad", "")
        .await
        .is_err());

    // Merge request files: paginated /diffs + truncation + pre-15.7 404 -> /changes overflow
    let diffs = api.merge_request_files("101", 10, 2).await?;
    assert_eq!(diffs.files.len(), 2);
    assert!(diffs.has_more);
    let legacy = api.merge_request_files("101", 11, 10).await?;
    assert_eq!(legacy.files.len(), 1);
    assert!(legacy.has_more);

    // Failing pipeline: redacts secret from trace, tolerates 403 trace and blank trace; passing returns empty
    let fail_ci = api.failing_pipeline("101", 10).await?;
    assert_eq!(fail_ci.checks.len(), 3);
    let log0 = fail_ci.checks[0].log.as_deref().unwrap_or("");
    assert!(!log0.contains("glpat-secret-token-value"));
    assert!(fail_ci.checks[1].log.is_none());
    assert!(fail_ci.checks[2].log.is_none());
    let pass_ci = api.failing_pipeline("101", 11).await?;
    assert!(pass_ci.checks.is_empty());

    // Learning endpoints
    assert_eq!(api.list_merge_request_commits("101", 10).await?.len(), 2);
    assert_eq!(
        api.compare_commits_with_patches("101", "base", "head")
            .await?
            .len(),
        1
    );
    assert_eq!(api.commit_files_with_patches("101", SHA_A).await?.len(), 1);
    assert_eq!(api.list_merge_request_notes("101", 10).await?.len(), 1);

    // A file in an encoding OneUptime does not read
    assert_eq!(
        api.file_content("101", "main", "bad_encoding.txt")
            .await
            .err()
            .map(|e| e.kind),
        Some(CodeHostHttpErrorKind::BadResponse)
    );

    // Project access token mint + Debug redaction + revoke
    let minted = api
        .create_project_access_token(&ProjectAccessTokenRequest {
            project: "101",
            name: "run-1",
            description: "desc",
            scopes: &["write_repository"],
            access_level: 30,
            expires_at: "2026-12-30",
        })
        .await?;
    assert!(!format!("{minted:?}").contains("glpat-minted"));
    let minted_fallback = api
        .create_project_access_token(&ProjectAccessTokenRequest {
            project: "101",
            name: "fallback-exp",
            description: "desc",
            scopes: &["write_repository"],
            access_level: 30,
            expires_at: "2026-12-31",
        })
        .await?;
    assert_eq!(minted_fallback.expires_at, "2026-12-31");
    assert!(api
        .create_project_access_token(&ProjectAccessTokenRequest {
            project: "101",
            name: "bad",
            description: "desc",
            scopes: &["write_repository"],
            access_level: 30,
            expires_at: "2026-12-31",
        })
        .await
        .is_err());
    assert!(!api.revoke_project_access_token("101", "bad").await?);
    assert!(api.revoke_project_access_token("101", "77").await?);
    assert!(!api.revoke_project_access_token("101", "404").await?);
    assert!(api.revoke_project_access_token("101", "500").await.is_err());
    Ok(())
}

#[tokio::test]
async fn forgejo_api_covers_repos_prs_reviewers_permissions_comments_ci_files_and_learning(
) -> TestResult {
    let base = start_mock(mock_host_router).await?;
    let api = ForgejoApi::new(
        &base,
        "forgejo-secret-token",
        Arc::new(UnguardedTransportForTests),
        Some("Forgejo"),
    )
    .with_back_off(|_| std::time::Duration::ZERO);

    // Repository reads
    assert_eq!(api.default_branch_name("ada", "app").await?, "main");
    assert_eq!(api.get_repository_by_id("99").await?.name, "app");
    assert_eq!(
        api.get_repository_by_id("not-num")
            .await
            .err()
            .map(|e| e.kind),
        Some(CodeHostHttpErrorKind::NotFound)
    );
    assert!(api.get_repository_by_id("98").await.is_err());

    // Create pull requests: merged, closed, open, bad
    assert_eq!(
        api.create_pull_request("ada", "app", "fix", "main", "merged", "")
            .await?
            .state,
        PullRequestState::Merged
    );
    assert_eq!(
        api.create_pull_request("ada", "app", "fix", "main", "closed", "")
            .await?
            .state,
        PullRequestState::Closed
    );
    assert_eq!(
        api.create_pull_request("ada", "app", "fix", "main", "open", "")
            .await?
            .state,
        PullRequestState::Open
    );
    assert!(api
        .create_pull_request("ada", "app", "fix", "main", "bad", "")
        .await
        .is_err());

    // Reviewers + paginated open PR search skipping forks
    api.request_reviewers(
        "ada",
        "app",
        7,
        &CodeOwnerReviewers {
            reviewers: vec!["ada".into()],
            team_reviewers: vec!["core".into()],
        },
    )
    .await?;
    let open = api
        .find_open_pull_request("ada", "app", "fix", "main")
        .await?;
    assert_eq!(open.as_ref().map(|pr| pr.number), Some(7));
    assert!(api
        .find_open_pull_request("ada", "app", "missing", "main")
        .await?
        .is_none());

    // PR states + details
    let st7 = api.get_pull_request_state("ada", "app", 7).await?;
    assert_eq!(st7.state, PullRequestState::Merged);
    assert_eq!(st7.merge_commit_sha.as_deref(), Some(SHA_B));
    assert_eq!(
        api.get_pull_request_state("ada", "app", 8).await?.state,
        PullRequestState::Open
    );
    assert_eq!(
        api.get_pull_request_state("ada", "app", 9).await?.state,
        PullRequestState::Closed
    );
    assert_eq!(api.get_pull_request("ada", "app", 7).await?.number, 7);
    assert!(api.get_pull_request("ada", "app", 99).await.is_err());

    // User permission edge cases
    assert_eq!(
        api.get_user_permission("ada", "app", "").await?.as_deref(),
        Some("none")
    );
    assert_eq!(
        api.get_user_permission("ada", "app", "ada")
            .await?
            .as_deref(),
        Some("write")
    );
    assert_eq!(
        api.get_user_permission("ada", "app", "empty")
            .await?
            .as_deref(),
        Some("none")
    );
    assert_eq!(
        api.get_user_permission("ada", "app", "unknown")
            .await?
            .as_deref(),
        Some("none")
    );
    assert_eq!(
        api.get_user_permission("ada", "app", "forbidden").await?,
        None
    );
    assert!(api.get_user_permission("ada", "app", "err").await.is_err());

    // Comments create/update
    assert_eq!(
        api.create_issue_comment("ada", "app", 7, "hello")
            .await?
            .comment_id,
        77
    );
    assert_eq!(
        api.update_issue_comment("ada", "app", 77, "edited")
            .await?
            .comment_id,
        77
    );
    assert!(api
        .create_issue_comment("ada", "app", 7, "bad")
        .await
        .is_err());

    // CI summary + failing statuses
    let ci = api.get_ci_summary("ada", "app", "main").await?;
    assert_eq!(ci.conclusion, FixPullRequestCiStatus::Red);
    let empty_ci = api.get_ci_summary("ada", "app", "empty").await?;
    assert_eq!(empty_ci.conclusion, FixPullRequestCiStatus::NoCiConfigured);
    let failing = api.failing_statuses("ada", "app", "main").await?;
    assert_eq!(failing.head_sha.as_deref(), Some(SHA_A));
    assert_eq!(failing.checks.len(), 1);

    // Pull request files: .diff success, .diff 401 propagated, .diff 500 -> paginated /files
    let diff_files = api.pull_request_files("ada", "app", 7, 10).await?;
    assert_eq!(diff_files.files.len(), 1);
    assert_eq!(
        api.pull_request_files("ada", "app", 8, 10)
            .await
            .err()
            .map(|e| e.kind),
        Some(CodeHostHttpErrorKind::Unauthorized)
    );
    let paged_files = api.pull_request_files("ada", "app", 9, 51).await?;
    assert_eq!(paged_files.files.len(), 51);
    assert!(!paged_files.has_more);
    let cut_files = api.pull_request_files("ada", "app", 9, 2).await?;
    assert_eq!(cut_files.files.len(), 2);
    assert!(cut_files.has_more);

    // Learning endpoints
    assert_eq!(
        api.list_pull_request_commits("ada", "app", 7).await?.len(),
        1
    );
    assert_eq!(
        api.list_pull_request_comments("ada", "app", 7).await.len(),
        2
    );

    // A folder, and a file the server does not return at once
    assert_eq!(
        api.file_content("ada", "app", "main", "folder").await?,
        None
    );
    assert_eq!(
        api.file_content("ada", "app", "main", "too_big")
            .await
            .err()
            .map(|e| e.kind),
        Some(CodeHostHttpErrorKind::BadResponse)
    );

    // GitHub App helper coverage
    assert_eq!(
        slugify_app_name("  OneUptime AI -- Prod! "),
        Some("oneuptime-ai-prod".to_string())
    );
    assert_eq!(slugify_app_name("!!!"), None);
    assert_eq!(bot_login("OneUptime"), "oneuptime[bot]");
    Ok(())
}

async fn make_connection_api(
    db: &Db,
    provider: &str,
    base: &str,
    owner: &str,
    name: &str,
) -> Result<(Uuid, CodeHostConnectionApi), Box<dyn std::error::Error>> {
    let conn_id = connection(db, PROJECT, provider, base, true).await?;
    db.service
        .update_one_by_id(
            table(CONNECTION_TABLE)?,
            conn_id,
            row(json!({
                "credentials": json!({"token": "glpat-secret-token-value", "username": "ada"}).to_string(),
            })),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let url = format!("{base}/{owner}/{name}.git");
    let repo_url = (provider == "Git").then_some(url.as_str());
    let repo_id = repository(db, PROJECT, provider, Some(conn_id), repo_url).await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "organizationName" = $2, "repositoryName" = $3 WHERE "_id" = $1"#,
    )
    .bind(repo_id)
    .bind(owner)
    .bind(name)
    .execute(&db.pool)
    .await?;
    let api = CodeHostConnectionApi::for_reading(
        db.service.clone(),
        Arc::new(UnguardedTransportForTests),
        repo_id,
    )
    .await?
    .ok_or("expected usable connection api")?;
    Ok((conn_id, api))
}

#[tokio::test]
async fn connection_api_delegates_every_method_across_gitlab_forgejo_and_plain_git() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let base = start_mock(mock_host_router).await?;

    // GitLab delegation
    let (_, mut gl) = make_connection_api(&db, "GitLab", &base, "acme/backend", "api").await?;
    assert!(gl.can_compare_commits());
    assert!(gl.contains_commit(SHA_B, "main").await?);
    assert_eq!(gl.pull_request(10).await?.number, 10);
    assert_eq!(
        gl.pull_request_state(10).await?.state,
        PullRequestState::Merged
    );
    assert_eq!(gl.pull_request_files(10, 2).await?.files.len(), 2);
    assert_eq!(gl.failing_ci(10, "fix").await?.checks.len(), 3);
    assert_eq!(gl.compare_commits("base", "head").await?.commits.len(), 1);
    assert_eq!(gl.commit(SHA_A).await?.0.sha, SHA_A);
    assert_eq!(gl.commit_with_patches(SHA_A).await?.1.len(), 1);
    assert_eq!(
        gl.commits_of_file("src/a.ts", Some("main"), Some(5))
            .await?
            .len(),
        1
    );
    assert_eq!(gl.pull_requests_of_commit(SHA_A).await?.len(), 1);
    assert_eq!(gl.default_branch_name().await?, "develop");
    assert!(gl.branch("develop").await?.is_some());
    assert!(gl.create_branch("fix-1", "develop").await?);
    assert!(gl.file_content("develop", "src/a.ts").await?.is_some());
    let gl_blobs = gl
        .file_blobs("develop", &["src/a.ts".into(), "err.txt".into()])
        .await;
    assert!(matches!(gl_blobs[0], CodeHostFileBlob::Found { .. }));
    assert!(matches!(gl_blobs[1], CodeHostFileBlob::Unreadable { .. }));
    let gl_commit = gl
        .commit_files(
            "fix-1",
            "msg",
            &[CodeHostFileWrite {
                file_path: "src/a.ts".into(),
                content: "new\n".into(),
            }],
            &[CodeHostFileExpected {
                file_path: "src/a.ts".into(),
                blob_sha: Some(SHA_A.into()),
                last_commit_id: Some(SHA_B.into()),
            }],
        )
        .await?;
    assert_eq!(gl_commit.commit_sha, SHA_B);
    let gl_pr = gl
        .open_pull_request("develop", "fix-1", "Fix", "Body")
        .await?;
    assert!(gl_pr.html_url.ends_with("/-/merge_requests/20"));
    // Trigger 401 refusal and confirm settle marks connection refused, then recovery clears it
    assert!(gl.file_content("develop", "unauth.ts").await.is_err());
    assert!(gl.file_content("develop", "src/a.ts").await?.is_some());

    // Forgejo delegation
    let (_, mut fj) = make_connection_api(&db, "Forgejo", &base, "ada", "app").await?;
    assert!(fj.can_compare_commits());
    assert!(fj.contains_commit(SHA_B, "main").await?);
    assert_eq!(fj.pull_request(7).await?.number, 7);
    assert_eq!(
        fj.pull_request_state(7).await?.state,
        PullRequestState::Merged
    );
    assert_eq!(fj.pull_request_files(7, 5).await?.files.len(), 1);
    assert_eq!(fj.failing_ci(7, "main").await?.checks.len(), 1);
    assert_eq!(fj.compare_commits("base", "head").await?.commits.len(), 1);
    assert_eq!(fj.commit(SHA_A).await?.0.sha, SHA_A);
    assert_eq!(fj.commit_with_patches(SHA_A).await?.1.len(), 1);
    assert_eq!(
        fj.commits_of_file("src/a.go", Some("main"), Some(5))
            .await?
            .len(),
        1
    );
    assert_eq!(fj.pull_requests_of_commit(SHA_A).await?.len(), 1);
    assert_eq!(fj.default_branch_name().await?, "main");
    assert!(fj.branch("main").await?.is_some());
    assert!(fj.create_branch("fix-1", "main").await?);
    assert!(fj.file_content("main", "src/a.go").await?.is_some());
    let fj_blobs = fj
        .file_blobs("main", &["src/a.go".into(), "err.go".into()])
        .await;
    assert!(matches!(fj_blobs[0], CodeHostFileBlob::Found { .. }));
    assert!(matches!(fj_blobs[1], CodeHostFileBlob::Unreadable { .. }));
    let fj_commit = fj
        .commit_files(
            "fix-1",
            "msg",
            &[CodeHostFileWrite {
                file_path: "src/a.go".into(),
                content: "package main\n".into(),
            }],
            &[CodeHostFileExpected {
                file_path: "src/a.go".into(),
                blob_sha: Some(SHA_A.into()),
                last_commit_id: None,
            }],
        )
        .await?;
    assert_eq!(fj_commit.commit_sha, SHA_B);
    let fj_pr = fj
        .open_pull_request("main", "fix-1", "open", "Body")
        .await?;
    assert!(fj_pr.html_url.ends_with("/pulls/9"));

    // Plain Git refusals for every API-only method
    let (_, mut git) = make_connection_api(&db, "Git", &base, "team", "app").await?;
    assert!(!git.can_compare_commits());
    assert!(git.contains_commit(SHA_A, "main").await.is_err());
    assert!(git.pull_request(1).await.is_err());
    assert!(git.pull_request_state(1).await.is_err());
    assert!(git.pull_request_files(1, 5).await.is_err());
    assert!(git.failing_ci(1, "main").await.is_err());
    assert!(git.compare_commits("a", "b").await.is_err());
    assert!(git.commit(SHA_A).await.is_err());
    assert!(git.commit_with_patches(SHA_A).await.is_err());
    assert!(git.commits_of_file("a", None, None).await.is_err());
    assert!(git.pull_requests_of_commit(SHA_A).await.is_err());
    assert!(git.default_branch_name().await.is_err());
    assert!(git.branch("main").await.is_err());
    assert!(git.create_branch("fix", "main").await.is_err());
    assert!(git.file_content("main", "a").await.is_err());
    let git_blobs = git.file_blobs("main", &["a".into()]).await;
    assert!(matches!(git_blobs[0], CodeHostFileBlob::Unreadable { .. }));
    assert!(git.commit_files("fix", "m", &[], &[]).await.is_err());
    assert!(git
        .open_pull_request("main", "fix", "t", "b")
        .await
        .is_err());
    Ok(())
}
