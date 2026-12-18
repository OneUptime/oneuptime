//! A Git server on this machine that answers as GitLab's v4 API, Forgejo's and Gitea's v1
//! API, an Azure DevOps Server's Git REST API, and Git's smart HTTP do - to the tokens the
//! tests name, refusing any other - and keeps what it was asked.

use std::sync::{Arc, Mutex, PoisonError};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

/// The token GitLab takes.
pub fn gitlab_token() -> String {
    ["glpat", "good", "token", "0001"].join("-")
}

/// The token Forgejo takes.
pub fn forgejo_token() -> String {
    ["forgejo", "good", "token", "0002"].join("-")
}

/// The project access token GitLab makes when asked.
pub fn minted_gitlab_token() -> String {
    ["glpat", "minted", "token", "0004"].join("-")
}

/// The password Git takes, for `ada`.
pub fn git_password() -> String {
    ["git", "good", "password", "0003"].join("-")
}

/// The head of the Git repository's branches.
pub const GIT_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// One request the server was sent.
#[derive(Debug, Clone)]
pub struct Asked {
    pub method: String,
    pub path_and_query: String,
    pub body: Value,
}

/// The server: what it was asked, and what it answers.
#[derive(Debug, Clone, Default)]
pub struct FakeGit {
    asked: Arc<Mutex<Vec<Asked>>>,
    /// Pull requests the Forgejo repository has open, as its API lists them.
    pub forgejo_open_pulls: Arc<Mutex<Vec<Value>>>,
    /// Merge requests the GitLab project has open, as its API lists them.
    pub gitlab_open_merge_requests: Arc<Mutex<Vec<Value>>>,
    /// Whether a pull or merge request of the branch is there already (409).
    pub is_pull_request_there: Arc<Mutex<bool>>,
    /// What GitLab answers when asked to make a project access token, when not the token
    /// it made: its status and body.
    pub gitlab_access_token_refusal: Arc<Mutex<Option<(u16, Value)>>>,
    /// Whether GitLab refuses to revoke project access tokens (403).
    pub is_revoking_refused: Arc<Mutex<bool>>,
}

impl FakeGit {
    /// What it was asked, in order.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Serves it on 127.0.0.1; returns its address.
    pub async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        let router = Router::new().fallback(answer).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{address}"))
    }
}

fn header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

fn json_answer(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn gitlab_project(
    id: i64,
    path: &str,
    namespace: &str,
    base: &str,
    access: i64,
    archived: bool,
) -> Value {
    json!({
        "id": id,
        "path": path,
        "path_with_namespace": format!("{namespace}/{path}"),
        "namespace": {"full_path": namespace},
        "web_url": format!("{base}/{namespace}/{path}"),
        "http_url_to_repo": format!("{base}/{namespace}/{path}.git"),
        "visibility": "private",
        "default_branch": "develop",
        "description": format!("The {path} project"),
        "archived": archived,
        "permissions": {"project_access": {"access_level": access}},
    })
}

fn forgejo_repository(id: i64, owner: &str, name: &str, base: &str, push: bool) -> Value {
    json!({
        "id": id,
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "owner": {"login": owner},
        "html_url": format!("{base}/{owner}/{name}"),
        "clone_url": format!("{base}/{owner}/{name}.git"),
        "private": false,
        "default_branch": "main",
        "permissions": {"push": push},
    })
}

fn pkt(line: &str) -> String {
    format!("{:04x}{line}", line.len() + 4)
}

async fn answer(
    State(fake): State<FakeGit>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_default();
    fake.asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Asked {
            method: method.to_string(),
            path_and_query: path_and_query.clone(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        });
    let host = header(&headers, "host");
    let base = format!("http://{host}");
    let path = uri.path();
    let query = format!("{}&", uri.query().unwrap_or_default());

    if let Some(api) = path.strip_prefix("/api/v4") {
        if header(&headers, "private-token") != gitlab_token() {
            return json_answer(
                StatusCode::UNAUTHORIZED,
                json!({"message": "401 Unauthorized"}),
            );
        }
        return match (method.as_str(), api) {
            ("GET", "/user") => json_answer(
                StatusCode::OK,
                json!({"id": 9, "username": "oneuptime-bot", "name": "OneUptime Bot"}),
            ),
            ("GET", "/projects") => {
                let mut response = json_answer(
                    StatusCode::OK,
                    json!([
                        gitlab_project(101, "api", "acme/backend", &base, 30, false),
                        gitlab_project(102, "web", "acme", &base, 20, false),
                    ]),
                );
                if let Ok(next) = "2".parse() {
                    response.headers_mut().insert("x-next-page", next);
                }
                response
            }
            ("GET", "/projects/101") => json_answer(
                StatusCode::OK,
                gitlab_project(101, "api", "acme/backend", &base, 30, false),
            ),
            ("GET", "/projects/102") => json_answer(
                StatusCode::OK,
                gitlab_project(102, "web", "acme", &base, 20, false),
            ),
            ("GET", "/projects/103") => json_answer(
                StatusCode::OK,
                gitlab_project(103, "api", "other", &base, 40, false),
            ),
            ("POST", "/projects/101/merge_requests") => {
                if *fake
                    .is_pull_request_there
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_answer(
                        StatusCode::CONFLICT,
                        json!({"message": ["Another open merge request already exists for this source branch: !7"]}),
                    );
                }
                json_answer(
                    StatusCode::CREATED,
                    json!({"id": 5007, "iid": 7, "state": "opened", "web_url": format!("{base}/acme/backend/api/-/merge_requests/7")}),
                )
            }
            ("POST", "/projects/101/access_tokens") => {
                let refusal = fake
                    .gitlab_access_token_refusal
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some((status, body)) = refusal {
                    return json_answer(
                        StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN),
                        body,
                    );
                }
                let asked: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                json_answer(
                    StatusCode::CREATED,
                    json!({"id": 77, "name": asked["name"], "scopes": asked["scopes"], "access_level": asked["access_level"], "expires_at": asked["expires_at"], "token": minted_gitlab_token()}),
                )
            }
            ("DELETE", token) if token.starts_with("/projects/101/access_tokens/") => {
                if *fake
                    .is_revoking_refused
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_answer(StatusCode::FORBIDDEN, json!({"message": "403 Forbidden"}));
                }
                if token.ends_with("/404") {
                    return json_answer(StatusCode::NOT_FOUND, json!({"message": "404 Not Found"}));
                }
                StatusCode::NO_CONTENT.into_response()
            }
            ("GET", "/projects/101/repository/branches") => {
                // GitLab's search matches inside names too, on older versions.
                let all = ["develop", "feature/cart", "old-feature"];
                let names: Vec<Value> = all
                    .iter()
                    .filter(|name| !query.contains("search=") || name.contains("feature"))
                    .map(|name| json!({"name": name}))
                    .collect();
                json_answer(StatusCode::OK, Value::Array(names))
            }
            ("GET", "/projects/101/repository/branches/feature%2Fcart") => {
                json_answer(StatusCode::OK, json!({"name": "feature/cart"}))
            }
            ("GET", "/projects/101/repository/tree") => {
                let is_second = query.contains("page_token=src%2Fa.ts");
                let entries = if is_second {
                    json!([{"type": "blob", "path": "src/b.ts"}])
                } else {
                    json!([{"type": "tree", "path": "src"}, {"type": "blob", "path": "src/a.ts"}])
                };
                let mut response = json_answer(StatusCode::OK, entries);
                let next = format!(
                    "<{base}/api/v4/projects/101/repository/tree?page_token=src%2Fa.ts>; rel=\"next\", <{base}/first>; rel=\"first\""
                );
                if let (false, Ok(next)) = (is_second, next.parse()) {
                    response.headers_mut().insert("link", next);
                }
                response
            }
            // Merge requests people linked: 7 merged (as a squash), 8 open.
            ("GET", "/projects/101/merge_requests/7") => json_answer(
                StatusCode::OK,
                json!({
                    "iid": 7,
                    "state": "merged",
                    "merge_commit_sha": null,
                    "squash_commit_sha": "89abcdef0123456789abcdef0123456789abcdef",
                    "merged_at": "2026-12-02T10:00:00Z",
                }),
            ),
            ("GET", "/projects/101/merge_requests/8") => {
                json_answer(StatusCode::OK, json!({"iid": 8, "state": "opened"}))
            }
            ("GET", "/projects/101/repository/files/src%2Fa.ts")
                if query.contains("ref=develop&") =>
            {
                json_answer(
                    StatusCode::OK,
                    json!({"file_path": "src/a.ts", "encoding": "base64", "content": STANDARD.encode("export const a = 1;\n")}),
                )
            }
            ("GET", "/projects/101/merge_requests") => json_answer(
                StatusCode::OK,
                Value::Array(
                    fake.gitlab_open_merge_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone(),
                ),
            ),
            _ => json_answer(StatusCode::NOT_FOUND, json!({"message": "404 Not Found"})),
        };
    }

    if let Some(api) = path.strip_prefix("/api/v1") {
        if header(&headers, "authorization") != format!("token {}", forgejo_token()) {
            return json_answer(
                StatusCode::UNAUTHORIZED,
                json!({"message": "token is required"}),
            );
        }
        return match (method.as_str(), api) {
            ("GET", "/user") => json_answer(
                StatusCode::OK,
                json!({"id": 3, "login": "ada", "full_name": ""}),
            ),
            ("GET", "/version") => json_answer(StatusCode::OK, json!({"version": "1.22.3"})),
            ("GET", "/repos/search") => {
                let mut response = json_answer(
                    StatusCode::OK,
                    json!({"ok": true, "data": [forgejo_repository(201, "ada", "app", &base, true), forgejo_repository(202, "ada", "mirror", &base, false)]}),
                );
                if let Ok(total) = "2".parse() {
                    response.headers_mut().insert("x-total-count", total);
                }
                response
            }
            ("GET", "/repositories/201") => json_answer(
                StatusCode::OK,
                forgejo_repository(201, "ada", "app", &base, true),
            ),
            ("POST", "/repos/ada/app/pulls") => {
                if *fake
                    .is_pull_request_there
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_answer(
                        StatusCode::CONFLICT,
                        json!({"message": "pull request already exists for these targets"}),
                    );
                }
                json_answer(
                    StatusCode::CREATED,
                    json!({"id": 4012, "number": 12, "state": "open", "html_url": format!("{base}/ada/app/pulls/12")}),
                )
            }
            ("GET", "/repos/ada/app/branches") => json_answer(
                StatusCode::OK,
                json!([{"name": "main"}, {"name": "release/1"}, {"name": "release/2"}]),
            ),
            ("GET", "/repos/ada/app/branches/release/1") => {
                json_answer(StatusCode::OK, json!({"name": "release/1"}))
            }
            ("GET", "/repos/ada/app/git/trees/release%2F1") => {
                let is_first = query.contains("page=1&");
                let file = if is_first { "main.go" } else { "jobs/run.go" };
                json_answer(
                    StatusCode::OK,
                    json!({"tree": [{"type": "blob", "path": file}], "truncated": is_first}),
                )
            }
            // A pull request a person linked: 12, open.
            ("GET", "/repos/ada/app/pulls/12") => json_answer(
                StatusCode::OK,
                json!({"number": 12, "state": "open", "merged": false}),
            ),
            ("GET", "/repos/ada/app/contents/jobs/run.go")
                if query.contains("ref=release%2F1&") =>
            {
                json_answer(
                    StatusCode::OK,
                    json!({"type": "file", "path": "jobs/run.go", "encoding": "base64", "content": STANDARD.encode("package jobs\n")}),
                )
            }
            ("GET", "/repos/ada/app/pulls") => json_answer(
                StatusCode::OK,
                Value::Array(
                    fake.forgejo_open_pulls
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone(),
                ),
            ),
            _ => json_answer(
                StatusCode::NOT_FOUND,
                json!({"message": "The target couldn't be found."}),
            ),
        };
    }

    // An Azure DevOps Server's repository `checkout` in its project `Shop`: one file in it.
    if path == "/tfs/DefaultCollection/Shop/_apis/git/repositories/checkout/items" {
        let expected = format!(
            "Basic {}",
            STANDARD.encode(format!("ada:{}", git_password()))
        );
        if header(&headers, "authorization") != expected {
            return json_answer(StatusCode::UNAUTHORIZED, json!({"message": "Unauthorized"}));
        }
        if query.contains("path=%2Fsrc%2FProgram.cs&")
            && query.contains("versionDescriptor.version=develop&")
            && query.contains("includeContent=true&")
        {
            return json_answer(
                StatusCode::OK,
                json!({"gitObjectType": "blob", "path": "/src/Program.cs", "content": "class Program {}\n"}),
            );
        }
        return json_answer(
            StatusCode::NOT_FOUND,
            json!({"message": "TF401174: The item could not be found in the repository 'checkout'."}),
        );
    }

    if path == "/team/app.git/info/refs" {
        let expected = format!(
            "Basic {}",
            STANDARD.encode(format!("ada:{}", git_password()))
        );
        if header(&headers, "authorization") != expected {
            return (StatusCode::UNAUTHORIZED, "Authentication failed").into_response();
        }
        let body = [
            pkt("# service=git-upload-pack\n"),
            "0000".to_string(),
            pkt(&format!(
                "{GIT_HEAD} HEAD\0multi_ack symref=HEAD:refs/heads/trunk\n"
            )),
            pkt(&format!("{GIT_HEAD} refs/heads/trunk\n")),
            "0000".to_string(),
        ]
        .concat();
        return (
            StatusCode::OK,
            [(
                "content-type",
                "application/x-git-upload-pack-advertisement",
            )],
            body,
        )
            .into_response();
    }

    (StatusCode::NOT_FOUND, "not found").into_response()
}
