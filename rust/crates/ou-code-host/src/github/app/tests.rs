//! [`GitHubApp`] against a GitHub of the test's own, on a local port: what it asks (method,
//! path, query, headers, body) and what it makes of the answers.

use super::*;
use crate::hosts::writes::CodeHostFileContent;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::signature::KeyPair as _;
use aws_lc_rs::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use std::sync::{Arc, Mutex};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request the mock GitHub was sent.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: String,
    authorization: String,
    api_version: String,
    body: Value,
}

/// How the mock GitHub answers.
#[derive(Debug, Clone)]
struct Behavior {
    /// The repository of `acme` the installation knows, by its name now.
    repository: &'static str,
    /// The name it had before it was renamed: GitHub answers it with the repository.
    renamed_from: Option<&'static str>,
    /// What `POST /repos/acme/{repository}/pulls` answers.
    open: (u16, Value),
    /// The pull requests open for the branch.
    already_open: Vec<Value>,
    /// Whether the reviews' inline comments are refused (HTTP 422).
    refuses_review_comments: bool,
    /// Whether the App is no longer installed (tokens answered HTTP 404).
    uninstalled: bool,
    /// Who is no collaborator of the repository: GitHub refuses to ask them, and everyone
    /// asked with them (HTTP 422).
    strangers: Vec<&'static str>,
    /// Whether the installation has not accepted Checks: write (tokens asking for it are
    /// answered HTTP 422).
    refuses_checks: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            repository: "web",
            renamed_from: None,
            open: (
                201,
                json!({
                    "id": 9_000_000_001_i64,
                    "number": 41,
                    "html_url": "https://github.com/acme/web/pull/41",
                    "title": "Fix the checkout",
                }),
            ),
            already_open: Vec::new(),
            refuses_review_comments: false,
            uninstalled: false,
            strangers: Vec::new(),
            refuses_checks: false,
        }
    }
}

#[derive(Clone)]
struct MockGitHub {
    seen: Arc<Mutex<Vec<Seen>>>,
    behavior: Arc<Behavior>,
}

fn header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

impl MockGitHub {
    fn new(behavior: Behavior) -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            behavior: Arc::new(behavior),
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn answer(&self, method: &Method, path: &str, body: &Value) -> Response {
        let behavior = &self.behavior;
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method.as_str(), segments.as_slice()) {
            ("POST", ["app", "installations", _, "access_tokens"]) => {
                if behavior.uninstalled {
                    return answer(404, json!({ "message": "Not Found" }));
                }
                if behavior.refuses_checks
                    && body
                        .get("permissions")
                        .and_then(|permissions| permissions.get("checks"))
                        .is_some()
                {
                    return answer(
                        422,
                        json!({ "message": "The permissions requested are not granted to this installation." }),
                    );
                }
                if body.get("repository_ids").is_some() {
                    return answer(201, json!({ "token": "token-by-id" }));
                }
                match body
                    .get("repositories")
                    .and_then(Value::as_array)
                    .and_then(|names| names.first())
                    .and_then(Value::as_str)
                {
                    Some(name) if name == behavior.repository => {
                        answer(201, json!({ "token": format!("token-for-{name}") }))
                    }
                    Some(_) => answer(
                        422,
                        json!({ "message": "There is at least one repository that does not exist or is not accessible to the parent installation." }),
                    ),
                    None => answer(201, json!({ "token": "token-metadata" })),
                }
            }
            ("GET", ["repos", "acme", name]) => {
                if Some(*name) == behavior.renamed_from || *name == behavior.repository {
                    answer(
                        200,
                        json!({ "id": 777, "name": behavior.repository, "visibility": "private" }),
                    )
                } else {
                    answer(404, json!({ "message": "Not Found" }))
                }
            }
            ("POST", ["repos", "acme", _, "pulls"]) => {
                answer(behavior.open.0, behavior.open.1.clone())
            }
            ("GET", ["repos", "acme", _, "pulls"]) => {
                answer(200, Value::Array(behavior.already_open.clone()))
            }
            // A pull request a person linked: 41 open, 42 merged, 43 a failing GitHub.
            ("GET", ["repos", "acme", _, "pulls", "41"]) => answer(
                200,
                json!({ "number": 41, "state": "open", "merged": false }),
            ),
            ("GET", ["repos", "acme", _, "pulls", "42"]) => answer(
                200,
                json!({
                    "number": 42,
                    "state": "closed",
                    "merged": true,
                    "merge_commit_sha": "0123456789abcdef0123456789abcdef01234567",
                    "merged_at": "2026-12-01T09:30:00Z",
                }),
            ),
            ("GET", ["repos", "acme", _, "pulls", "43"]) => {
                answer(502, json!({ "message": "Bad Gateway" }))
            }
            ("POST", ["repos", "acme", _, "pulls", number, "reviews"]) => {
                if behavior.refuses_review_comments && body.get("comments").is_some() {
                    return answer(
                        422,
                        json!({ "message": "Unprocessable Entity", "errors": ["Line could not be resolved"] }),
                    );
                }
                answer(
                    200,
                    json!({ "html_url": format!("https://github.com/acme/web/pull/{number}#pullrequestreview-5") }),
                )
            }
            ("POST", ["repos", "acme", _, "pulls", _, "requested_reviewers"]) => {
                let asks = |key: &str| {
                    let names = body.get(key).and_then(Value::as_array);
                    names.into_iter().flatten().any(|name| {
                        name.as_str()
                            .is_some_and(|name| behavior.strangers.contains(&name))
                    })
                };
                if asks("reviewers") || asks("team_reviewers") {
                    return answer(
                        422,
                        json!({ "message": "Reviews may only be requested from collaborators." }),
                    );
                }
                answer(201, json!({ "number": 41 }))
            }
            ("GET", ["repos", "acme", _, "branches"]) => answer(
                200,
                json!([{ "name": "main" }, { "name": "release" }, { "name": "main" }, { "name": 7 }]),
            ),
            ("GET", ["repos", "acme", _, "git", "matching-refs", "heads", "feature", ..]) => {
                answer(
                    200,
                    json!([
                        { "ref": "refs/heads/feature/cart" },
                        { "ref": "refs/tags/feature/cart" },
                        { "ref": "refs/heads/feature/checkout" },
                    ]),
                )
            }
            // How a deploy's commit relates to a fix's: a later one, one GitHub does not know,
            // two with no history in common, and one GitHub fails on; any other compare answers
            // a range of commits.
            ("GET", ["repos", "acme", _, "compare", range]) => match *range {
                "fix0001...deploy01" => {
                    answer(200, json!({ "status": "ahead", "total_commits": 2 }))
                }
                "fix0001...deploy02" => answer(200, json!({ "status": "behind" })),
                "fix0001...unknown1" => answer(404, json!({ "message": "Not Found" })),
                "fix0001...orphan01" => answer(
                    422,
                    json!({ "message": "No common ancestor between fix0001 and orphan01." }),
                ),
                "fix0001...broken01" => answer(502, json!({ "message": "Server Error" })),
                _ => answer(
                    200,
                    json!({
                        "status": "ahead",
                        "total_commits": 2,
                        "commits": [
                            { "sha": "aaaa111", "commit": { "message": "older", "author": { "name": "Ada" } } },
                            { "sha": "head222", "commit": { "message": "Fix the cart (#12)", "author": { "name": "Ada" } }, "author": { "login": "ada" } },
                        ],
                        "files": [{ "filename": "src/a.ts", "status": "modified", "additions": 2, "deletions": 1 }],
                    }),
                ),
            },
            ("GET", ["repos", "acme", _, "commits", _, "pulls"]) => answer(
                200,
                json!([{ "number": 12, "title": "Fix the cart", "user": { "login": "ada" }, "html_url": "https://github.com/acme/web/pull/12" }]),
            ),
            ("GET", ["repos", "acme", _, "commits", sha]) => answer(
                200,
                json!({
                    "sha": sha,
                    "commit": { "message": "Fix the cart (#12)\n\nbody", "author": { "name": "Ada", "date": "2026-12-01T10:00:00Z" } },
                    "files": [{ "filename": "src/a.ts", "status": "modified", "additions": 2, "deletions": 1, "patch": "@@ -40,2 +40,3 @@\n-a\n+b\n+c" }],
                }),
            ),
            ("GET", ["repos", "acme", _, "commits"]) => answer(
                200,
                json!([
                    { "sha": "cccc333", "commit": { "message": "one" } },
                    { "sha": "dddd444", "commit": { "message": "two" } },
                    { "commit": { "message": "no sha" } },
                ]),
            ),
            ("GET", ["repos", "acme", _, "contents", "docs"]) => answer(200, json!([])),
            ("GET", ["repos", "acme", _, "contents", "big.bin"]) => answer(
                200,
                json!({ "type": "file", "encoding": "none", "size": 5_000_000, "content": "" }),
            ),
            ("GET", ["repos", "acme", _, "contents", "docs", "CODE%20OWNERS"]) => answer(
                200,
                json!({ "type": "file", "encoding": "base64", "content": "KiBA\nYWxp\nY2UK\n", "sha": "e1f2" }),
            ),
            ("POST", ["repos", "acme", _, "check-runs"]) => answer(
                201,
                json!({ "id": 501, "html_url": "https://github.com/acme/web/runs/501" }),
            ),
            ("PATCH", ["repos", "acme", _, "check-runs", "404"]) => {
                answer(404, json!({ "message": "Not Found" }))
            }
            ("PATCH", ["repos", "acme", _, "check-runs", id]) => answer(
                200,
                json!({ "id": id.parse::<i64>().unwrap_or(0), "html_url": format!("https://github.com/acme/web/runs/{id}") }),
            ),
            ("POST", ["repos", "acme", _, "issues", number, "comments"]) => answer(
                201,
                json!({ "id": 31, "html_url": format!("https://github.com/acme/web/pull/{number}#issuecomment-31") }),
            ),
            ("PATCH", ["repos", "acme", _, "issues", "comments", "404"]) => {
                answer(404, json!({ "message": "Not Found" }))
            }
            ("PATCH", ["repos", "acme", _, "issues", "comments", id]) => answer(
                200,
                json!({ "id": id.parse::<i64>().unwrap_or(0), "html_url": format!("https://github.com/acme/web/pull/7#issuecomment-{id}") }),
            ),
            _ => answer(404, json!({ "message": "Not Found" })),
        }
    }

    async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        async fn github(
            State(mock): State<MockGitHub>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> Response {
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            mock.seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Seen {
                    method: method.to_string(),
                    path: uri.path().to_string(),
                    query: uri.query().unwrap_or_default().to_string(),
                    authorization: header(&headers, "authorization"),
                    api_version: header(&headers, "x-github-api-version"),
                    body: body.clone(),
                });
            mock.answer(&method, uri.path(), &body)
        }

        let router = Router::new().fallback(github).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{address}"))
    }
}

/// An App with a freshly made RSA key, and its public key, asking the mock at `base`.
fn app_of(base: &str) -> Result<(GitHubApp, Vec<u8>), Box<dyn std::error::Error>> {
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make an RSA key")?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    let public_key = key.public_key().as_ref().to_vec();
    Ok((GitHubApp::new("10001", pem).with_api_base(base), public_key))
}

fn fix_pull_request() -> FixPullRequest<'static> {
    FixPullRequest {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
        base_branch_name: "main",
        head_branch_name: "oneuptime/fix-0f8fad5b",
        title: "Fix the checkout",
        body: "Guards a null cart.",
    }
}

#[test]
fn an_app_is_configured_only_with_its_id_and_its_key() {
    assert!(GitHubApp::from_settings(Some("1"), Some("key")).is_some());
    assert!(GitHubApp::from_settings(None, Some("key")).is_none());
    assert!(GitHubApp::from_settings(Some(" "), Some("key")).is_none());
    assert!(GitHubApp::from_settings(Some("1"), None).is_none());
    let app = GitHubApp::new("1", "secret-key");
    assert!(!format!("{app:?}").contains("secret-key"));
}

#[test]
fn a_key_that_is_not_one_cannot_sign() {
    let app = GitHubApp::new("1", "not a key");
    assert!(matches!(app.app_jwt(), Err(GitHubAppError::Key(_))));
}

#[tokio::test]
async fn the_apps_jwt_is_signed_with_its_key_and_names_the_app() -> TestResult {
    let (app, public_key) = app_of("http://127.0.0.1:9")?;
    let jwt = app.app_jwt()?;
    let parts: Vec<&str> = jwt.split('.').collect();
    let [header, payload, signature] = parts.as_slice() else {
        return Err("a JWT has three parts".into());
    };
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header)?)?;
    let payload: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?;
    assert_eq!(header, json!({ "alg": "RS256", "typ": "JWT" }));
    assert_eq!(payload["iss"], json!("10001"));
    let issued = payload["iat"].as_i64().ok_or("iat")?;
    let expires = payload["exp"].as_i64().ok_or("exp")?;
    assert_eq!(expires - issued, 600);
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public_key)
        .verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &URL_SAFE_NO_PAD.decode(signature)?,
        )
        .map_err(|_| "the signature does not verify")?;
    Ok(())
}

#[tokio::test]
async fn a_fix_pull_request_is_opened_with_a_token_for_its_repository_alone() -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;

    let opened = app.open_fix_pull_request(&fix_pull_request()).await?;
    assert_eq!(
        opened,
        OpenedPullRequest {
            id: 9_000_000_001,
            number: 41,
            html_url: "https://github.com/acme/web/pull/41".to_string(),
            title: "Fix the checkout".to_string(),
            is_new: true,
        }
    );

    let seen = mock.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/app/installations/4242/access_tokens");
    assert!(seen[0].authorization.starts_with("Bearer "));
    assert_eq!(seen[0].authorization.matches('.').count(), 2);
    assert_eq!(seen[0].api_version, "2022-11-28");
    assert_eq!(
        seen[0].body,
        json!({
            "permissions": { "pull_requests": "write", "metadata": "read" },
            "repositories": ["web"],
        })
    );
    assert_eq!(seen[1].method, "POST");
    assert_eq!(seen[1].path, "/repos/acme/web/pulls");
    assert_eq!(seen[1].authorization, "Bearer token-for-web");
    assert_eq!(seen[1].api_version, "2022-11-28");
    assert_eq!(
        seen[1].body,
        json!({
            "base": "main",
            "head": "oneuptime/fix-0f8fad5b",
            "title": "Fix the checkout",
            "body": "Guards a null cart.",
            "draft": false,
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_pull_request_open_for_the_branch_already_is_answered_not_opened_again() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        open: (
            422,
            json!({
                "message": "Validation Failed",
                "errors": [{ "resource": "PullRequest", "code": "custom", "message": "A pull request already exists for acme:oneuptime/fix-0f8fad5b." }],
            }),
        ),
        already_open: vec![json!({
            "id": 8_000_000_002_i64,
            "number": 12,
            "html_url": "https://github.com/acme/web/pull/12",
            "title": "Fix the checkout (first ask)",
        })],
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;

    let opened = app.open_fix_pull_request(&fix_pull_request()).await?;
    assert_eq!(opened.number, 12);
    assert_eq!(opened.id, 8_000_000_002);
    assert_eq!(opened.html_url, "https://github.com/acme/web/pull/12");
    assert_eq!(opened.title, "Fix the checkout (first ask)");
    assert!(!opened.is_new);

    let seen = mock.seen();
    let listed = seen.last().ok_or("nothing asked")?;
    assert_eq!(listed.method, "GET");
    assert_eq!(listed.path, "/repos/acme/web/pulls");
    assert_eq!(
        listed.query,
        "head=acme%3Aoneuptime%2Ffix-0f8fad5b&base=main&state=open"
    );
    assert_eq!(listed.authorization, "Bearer token-for-web");
    Ok(())
}

#[tokio::test]
async fn a_refusal_fails_the_call_with_what_github_said_and_nothing_is_made_up() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        open: (
            422,
            json!({
                "message": "Validation Failed",
                "errors": [{ "resource": "PullRequest", "code": "custom", "message": "No commits between main and oneuptime/fix-0f8fad5b" }],
            }),
        ),
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    assert_eq!(
        app.open_fix_pull_request(&fix_pull_request()).await,
        Err(GitHubAppError::Failed(
            "GitHub did not open the pull request. Validation Failed (No commits between main and oneuptime/fix-0f8fad5b)".to_string()
        ))
    );

    // A 422 that is no pull request open already is not looked for as one.
    assert!(mock.seen().iter().all(|seen| seen.method != "GET"));

    let mock = MockGitHub::new(Behavior {
        open: (
            403,
            json!({ "message": "Resource not accessible by integration" }),
        ),
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    assert_eq!(
        app.open_fix_pull_request(&fix_pull_request()).await,
        Err(GitHubAppError::Failed(
            "GitHub did not open the pull request. Resource not accessible by integration"
                .to_string()
        ))
    );

    // An answer that is no pull request is not read as one.
    let mock = MockGitHub::new(Behavior {
        open: (201, json!({ "id": 3 })),
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    assert_eq!(
        app.open_fix_pull_request(&fix_pull_request()).await,
        Err(GitHubAppError::Failed(
            NOT_A_PULL_REQUEST_MESSAGE.to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn a_renamed_repository_gets_its_token_by_the_id_github_answers_for_its_old_name(
) -> TestResult {
    let mock = MockGitHub::new(Behavior {
        repository: "storefront",
        renamed_from: Some("web"),
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;

    let token = app
        .repository_token("4242", "acme", "web", PULL_REQUEST_PERMISSIONS)
        .await?;
    assert_eq!(token, "token-by-id");

    let seen = mock.seen();
    let asked: Vec<(String, String, Value)> = seen
        .iter()
        .map(|seen| (seen.method.clone(), seen.path.clone(), seen.body.clone()))
        .collect();
    assert_eq!(
        asked,
        vec![
            (
                "POST".to_string(),
                "/app/installations/4242/access_tokens".to_string(),
                json!({ "permissions": { "pull_requests": "write", "metadata": "read" }, "repositories": ["web"] }),
            ),
            (
                "POST".to_string(),
                "/app/installations/4242/access_tokens".to_string(),
                json!({ "permissions": { "metadata": "read" } }),
            ),
            (
                "GET".to_string(),
                "/repos/acme/web".to_string(),
                Value::Null
            ),
            (
                "POST".to_string(),
                "/app/installations/4242/access_tokens".to_string(),
                json!({ "permissions": { "pull_requests": "write", "metadata": "read" }, "repository_ids": [777] }),
            ),
        ]
    );
    assert_eq!(seen[2].authorization, "Bearer token-metadata");

    // A name GitHub answers no repository for gets no token at all.
    let refused = app
        .repository_token("4242", "acme", "gone", PULL_REQUEST_PERMISSIONS)
        .await;
    assert_eq!(
        refused,
        Err(GitHubAppError::Failed(
            "GitHub refused a token for acme/gone. There is at least one repository that does not exist or is not accessible to the parent installation.".to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn an_uninstalled_app_is_told_apart_and_nothing_else_is_asked() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        uninstalled: true,
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let refused = app.open_fix_pull_request(&fix_pull_request()).await;
    assert_eq!(refused, Err(GitHubAppError::InstallationNotFound));
    assert_eq!(
        refused.err().map(|error| error.to_string()).as_deref(),
        Some(INSTALLATION_NOT_FOUND_MESSAGE)
    );
    assert_eq!(mock.seen().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_review_is_posted_as_a_comment_and_without_the_inline_comments_github_refuses(
) -> TestResult {
    let comments = vec![ReviewComment {
        path: "src/cart.ts".to_string(),
        line: 12,
        body: "This can be null.".to_string(),
    }];
    let review = PullRequestReview {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
        pull_request_number: 7,
        body: "One thing to look at.",
        comments: &comments,
    };

    let mock = MockGitHub::new(Behavior::default());
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let url = app.create_pull_request_review(&review).await?;
    assert_eq!(
        url,
        "https://github.com/acme/web/pull/7#pullrequestreview-5"
    );
    let seen = mock.seen();
    let posted = seen.last().ok_or("nothing posted")?;
    assert_eq!(posted.path, "/repos/acme/web/pulls/7/reviews");
    assert_eq!(posted.authorization, "Bearer token-for-web");
    assert_eq!(
        posted.body,
        json!({
            "body": "One thing to look at.",
            "event": "COMMENT",
            "comments": [{ "path": "src/cart.ts", "line": 12, "side": "RIGHT", "body": "This can be null." }],
        })
    );

    let mock = MockGitHub::new(Behavior {
        refuses_review_comments: true,
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let url = app.create_pull_request_review(&review).await?;
    assert_eq!(
        url,
        "https://github.com/acme/web/pull/7#pullrequestreview-5"
    );
    let reviews: Vec<Value> = mock
        .seen()
        .into_iter()
        .filter(|seen| seen.path.ends_with("/reviews"))
        .map(|seen| seen.body)
        .collect();
    assert_eq!(reviews.len(), 2);
    assert_eq!(
        reviews[1],
        json!({ "body": "One thing to look at.", "event": "COMMENT" })
    );
    Ok(())
}

#[test]
fn a_name_is_encoded_as_one_segment_of_a_path() {
    assert_eq!(encode("acme"), "acme");
    assert_eq!(encode("a b/c"), "a%20b%2Fc");
    assert_eq!(encode("x.y-z_(1)!~*'"), "x.y-z_(1)!~*'");
}

fn web() -> conversation::ConversationRepository<'static> {
    conversation::ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
    }
}

#[tokio::test]
async fn a_repositorys_branches_and_files_are_read_with_a_token_for_its_contents() -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;
    let reader = app.code_reader(web()).await?;
    assert!(!format!("{reader:?}").contains("token-for-web"));

    let first = reader.branch_names(" ", 30).await?;
    assert_eq!(first.names, vec!["main", "release"]);
    assert!(first.is_complete);
    assert!(!reader.branch_names("", 2).await?.is_complete);
    let found = reader.branch_names("feature/c", 1).await?;
    assert_eq!(found.names, vec!["feature/cart"]);
    assert!(!found.is_complete);

    assert_eq!(
        reader.file_content("main", "docs/CODE OWNERS").await?,
        Some(CodeHostFileContent {
            content: "* @alice\n".to_string(),
            blob_sha: Some("e1f2".to_string()),
        })
    );
    assert_eq!(reader.file_content("main", "docs").await?, None);
    assert_eq!(reader.file_content("main", "gone.ts").await?, None);
    let refused = reader.file_content("main", "big.bin").await;
    assert!(
        matches!(&refused, Err(GitHubAppError::Failed(said)) if said.contains("big.bin")),
        "{refused:?}"
    );

    let seen = mock.seen();
    assert_eq!(
        seen[0].body["permissions"],
        json!({ "contents": "read", "metadata": "read" })
    );
    let asked: Vec<String> = seen[1..]
        .iter()
        .map(|seen| format!("{}?{}", seen.path, seen.query))
        .collect();
    assert_eq!(
        asked[..4],
        [
            "/repos/acme/web/branches?per_page=30",
            "/repos/acme/web/branches?per_page=2",
            "/repos/acme/web/git/matching-refs/heads/feature/c?",
            "/repos/acme/web/contents/docs/CODE%20OWNERS?ref=main",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn one_reviewer_github_refuses_does_not_cost_the_others() -> TestResult {
    let asked = crate::code_owners::CodeOwnerReviewers {
        reviewers: vec!["alice".to_string(), "mallory".to_string()],
        team_reviewers: vec!["backend".to_string()],
    };
    // All at once, when GitHub takes them all.
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;
    assert_eq!(app.request_reviewers(web(), 41, &asked).await?, asked);
    let seen = mock.seen();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[1].path, "/repos/acme/web/pulls/41/requested_reviewers");
    assert_eq!(
        seen[1].body,
        json!({ "reviewers": ["alice", "mallory"], "team_reviewers": ["backend"] })
    );

    // One at a time, when it refuses one of them.
    let mock = MockGitHub::new(Behavior {
        strangers: vec!["mallory"],
        ..Behavior::default()
    });
    let (app, _) = app_of(&mock.serve().await?)?;
    let taken = app.request_reviewers(web(), 41, &asked).await?;
    assert_eq!(taken.reviewers, vec!["alice"]);
    assert_eq!(taken.team_reviewers, vec!["backend"]);
    // Alone and refused, it is said.
    let alone = crate::code_owners::CodeOwnerReviewers {
        reviewers: vec!["mallory".to_string()],
        team_reviewers: Vec::new(),
    };
    let refused = app.request_reviewers(web(), 41, &alone).await;
    assert!(
        matches!(&refused, Err(GitHubAppError::Failed(said)) if said.contains("collaborators")),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_deploys_commit_is_compared_with_a_fixs_on_github_with_a_token_that_reads_commits(
) -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let token = app.commit_read_token("4242").await?;
    assert_eq!(
        app.compare_commits(&token, "acme", "web", "fix0001", "deploy01")
            .await?,
        commit_compare::CommitComparison::Answered("ahead".to_string())
    );
    assert_eq!(
        app.compare_commits(&token, "acme", "web", "fix0001", "deploy02")
            .await?,
        commit_compare::CommitComparison::Answered("behind".to_string())
    );
    // A commit GitHub does not know, or two with no history in common: an answer for good.
    for unrelated in ["unknown1", "orphan01"] {
        assert_eq!(
            app.compare_commits(&token, "acme", "web", "fix0001", unrelated)
                .await?,
            commit_compare::CommitComparison::Unrelated
        );
    }
    // Any other refusal fails the call, saying what GitHub said.
    let failed = app
        .compare_commits(&token, "acme", "web", "fix0001", "broken01")
        .await;
    assert!(
        matches!(&failed, Err(GitHubAppError::Failed(message)) if message.contains("Server Error")),
        "{failed:?}"
    );

    let seen = mock.seen();
    // One installation-wide token, reading contents, metadata and pull requests alone.
    let minted: Vec<&Seen> = seen
        .iter()
        .filter(|request| request.path == "/app/installations/4242/access_tokens")
        .collect();
    assert_eq!(minted.len(), 1);
    assert_eq!(
        minted[0].body,
        json!({ "permissions": { "contents": "read", "metadata": "read", "pull_requests": "read" } })
    );
    let compared = seen
        .iter()
        .find(|request| request.path == "/repos/acme/web/compare/fix0001...deploy01")
        .ok_or("the compare was not asked")?;
    assert_eq!(compared.method, "GET");
    assert_eq!(compared.authorization, "Bearer token-metadata");
    assert_eq!(compared.api_version, "2022-11-28");
    Ok(())
}

#[tokio::test]
async fn an_uninstalled_app_mints_no_token_to_compare_commits_with() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        uninstalled: true,
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    assert!(matches!(
        app.commit_read_token("4242").await,
        Err(GitHubAppError::InstallationNotFound)
    ));
    Ok(())
}

#[tokio::test]
async fn a_linked_pull_request_is_read_with_a_token_that_reads_pull_requests_alone() -> TestResult {
    use super::pull_request_sync::{LinkedPullRequestMerge, PullRequestMerge};
    use crate::pull_request_state::PullRequestState;

    let mock = MockGitHub::new(Behavior::default());
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    assert_eq!(
        app.linked_pull_request_merge("4242", "acme", "web", 41)
            .await?,
        LinkedPullRequestMerge::Read(PullRequestMerge {
            state: PullRequestState::Open,
            merge_commit_sha: None,
            merged_at: None,
        })
    );
    let merged = app
        .linked_pull_request_merge("4242", "acme", "web", 42)
        .await?;
    let LinkedPullRequestMerge::Read(merged) = merged else {
        return Err("the merged pull request was not read".into());
    };
    assert_eq!(merged.state, PullRequestState::Merged);
    assert_eq!(
        merged.merge_commit_sha.as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    assert_eq!(
        merged.merged_at.map(|at| at.to_rfc3339()),
        Some("2026-12-01T09:30:00+00:00".to_string())
    );
    // None the installation sees, and a GitHub that fails, are told apart.
    assert_eq!(
        app.linked_pull_request_merge("4242", "acme", "web", 44)
            .await?,
        LinkedPullRequestMerge::NotFound
    );
    assert!(matches!(
        app.linked_pull_request_merge("4242", "acme", "web", 43)
            .await,
        Err(GitHubAppError::Failed(_))
    ));

    let seen = mock.seen();
    let tokens: Vec<&Seen> = seen
        .iter()
        .filter(|seen| seen.path == "/app/installations/4242/access_tokens")
        .collect();
    assert_eq!(tokens.len(), 4);
    for token in tokens {
        assert_eq!(
            token.body,
            json!({ "permissions": { "pull_requests": "read", "metadata": "read" } })
        );
    }
    let reads: Vec<&Seen> = seen
        .iter()
        .filter(|seen| seen.path.starts_with("/repos/acme/web/pulls/"))
        .collect();
    assert_eq!(reads.len(), 4);
    assert!(reads
        .iter()
        .all(|read| read.method == "GET" && read.authorization == "Bearer token-metadata"));
    Ok(())
}

#[tokio::test]
async fn a_repositorys_history_is_read_with_one_token_minted_at_the_first_read() -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let history = commits::CommitHistory::new(Arc::new(app), "4242", "acme", "web");
    assert!(
        mock.seen().is_empty(),
        "nothing is asked of GitHub before the first read"
    );

    let range = history.compare("base111", "head222").await?;
    assert_eq!(
        range
            .commits
            .iter()
            .map(|commit| (commit.message.as_str(), commit.pull_request_numbers.clone()))
            .collect::<Vec<_>>(),
        [("Fix the cart (#12)", vec![12]), ("older", vec![])]
    );
    assert_eq!(
        range.files.first().map(|file| file.additions),
        Some(Some(2))
    );
    let (commit, files) = history.commit("head222").await?;
    assert_eq!((commit.sha.as_str(), files.len()), ("head222", 1));
    let (_, patched) = history.commit_with_patches("head222").await?;
    assert_eq!(
        patched.first().and_then(|file| file.patch.as_deref()),
        Some("@@ -40,2 +40,3 @@\n-a\n+b\n+c")
    );
    let of_file = history
        .commits_of_file("src/a.ts", Some(" main "), Some(3))
        .await?;
    assert_eq!(
        of_file
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect::<Vec<_>>(),
        ["cccc333", "dddd444"]
    );
    let pull_requests = history.pull_requests_of_commit("head222").await?;
    assert_eq!(pull_requests.first().map(|pull| pull.number), Some(12));

    let seen = mock.seen();
    let mints: Vec<&Seen> = seen
        .iter()
        .filter(|seen| seen.path.ends_with("/access_tokens"))
        .collect();
    assert_eq!(mints.len(), 1, "{seen:?}");
    assert_eq!(
        mints[0].body,
        json!({
            "permissions": { "contents": "read", "pull_requests": "read", "metadata": "read" },
            "repositories": ["web"],
        })
    );
    let reads: Vec<&Seen> = seen
        .iter()
        .filter(|seen| !seen.path.ends_with("/access_tokens"))
        .collect();
    assert_eq!(reads.len(), 5);
    assert!(reads
        .iter()
        .all(|seen| seen.authorization == "Bearer token-for-web" && seen.method == "GET"));
    assert!(reads
        .iter()
        .any(|seen| seen.path == "/repos/acme/web/commits"
            && seen.query == "path=src%2Fa.ts&per_page=3&sha=main"));
    assert!(reads
        .iter()
        .any(|seen| seen.path == "/repos/acme/web/compare/base111...head222"));
    Ok(())
}

#[tokio::test]
async fn a_history_read_through_an_uninstalled_app_says_so() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        uninstalled: true,
        ..Behavior::default()
    });
    let base = mock.serve().await?;
    let (app, _) = app_of(&base)?;
    let history = commits::CommitHistory::new(Arc::new(app), "4242", "acme", "web");
    assert_eq!(
        history.commit("head222").await.err(),
        Some(GitHubAppError::InstallationNotFound)
    );
    Ok(())
}

fn review_repository() -> conversation::ConversationRepository<'static> {
    conversation::ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
    }
}

fn check_content(head_sha: &str) -> check_runs::CheckRunContent {
    check_runs::CheckRunContent {
        name: "OneUptime production review".to_string(),
        head_sha: head_sha.to_string(),
        conclusion: check_runs::CheckRunConclusion::Neutral,
        title: "Something in production is worth a look".to_string(),
        summary: "2 exceptions in or around the changed code.".to_string(),
        details_url: "https://oneuptime.example.com/dashboard/p/ai-agent-tasks/r".to_string(),
        external_id: "run-1".to_string(),
    }
}

#[tokio::test]
async fn a_check_run_is_written_once_per_head_and_edited_while_the_head_is_the_same() -> TestResult
{
    use check_runs::{CheckRunWrite, CheckRunWritten};
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;
    let repository = review_repository();

    // None before: written on the head.
    let written = app
        .write_check_run(repository, None, None, &check_content("abc"))
        .await?;
    assert_eq!(
        written,
        CheckRunWrite::Written(CheckRunWritten {
            check_run_id: 501,
            html_url: "https://github.com/acme/web/runs/501".to_string()
        })
    );
    let seen = mock.seen();
    let token = seen
        .iter()
        .find(|seen| seen.path.ends_with("/access_tokens"))
        .map(|seen| seen.body.clone())
        .unwrap_or_default();
    assert_eq!(
        token,
        json!({ "permissions": { "checks": "write", "metadata": "read" }, "repositories": ["web"] })
    );
    let posted = seen
        .iter()
        .find(|seen| seen.method == "POST" && seen.path == "/repos/acme/web/check-runs")
        .cloned();
    let posted = posted
        .map(|seen| (seen.authorization, seen.body))
        .unwrap_or_default();
    assert_eq!(posted.0, "Bearer token-for-web");
    assert_eq!(posted.1["head_sha"], json!("abc"));
    assert_eq!(posted.1["status"], json!("completed"));
    assert_eq!(posted.1["conclusion"], json!("neutral"));
    assert_eq!(posted.1["external_id"], json!("run-1"));
    assert_eq!(
        posted.1["output"]["summary"],
        json!("2 exceptions in or around the changed code.")
    );

    // The same head: edited in place, and the edit names no head.
    let edited = app
        .write_check_run(repository, Some(77), Some("abc"), &check_content("abc"))
        .await?;
    assert!(matches!(edited, CheckRunWrite::Written(ref written) if written.check_run_id == 77));
    let patch = mock
        .seen()
        .into_iter()
        .find(|seen| seen.method == "PATCH" && seen.path == "/repos/acme/web/check-runs/77");
    assert_eq!(
        patch.map(|seen| seen.body.get("head_sha").cloned()),
        Some(None)
    );

    // A new head: written anew. One that is gone: written anew too.
    for (check_run_id, head) in [(77, "old"), (404, "abc")] {
        let written = app
            .write_check_run(
                repository,
                Some(check_run_id),
                Some(head),
                &check_content("abc"),
            )
            .await?;
        assert!(
            matches!(written, CheckRunWrite::Written(ref written) if written.check_run_id == 501),
            "{check_run_id} {head}"
        );
    }
    let posts = mock
        .seen()
        .iter()
        .filter(|seen| seen.method == "POST" && seen.path == "/repos/acme/web/check-runs")
        .count();
    assert_eq!(posts, 3);
    Ok(())
}

#[tokio::test]
async fn an_installation_that_grants_no_checks_writes_no_check() -> TestResult {
    let mock = MockGitHub::new(Behavior {
        refuses_checks: true,
        ..Behavior::default()
    });
    let (app, _) = app_of(&mock.serve().await?)?;
    let written = app
        .write_check_run(review_repository(), None, None, &check_content("abc"))
        .await?;
    assert_eq!(written, check_runs::CheckRunWrite::PermissionMissing);
    assert!(!mock
        .seen()
        .iter()
        .any(|seen| seen.path.contains("check-runs")));

    let uninstalled = MockGitHub::new(Behavior {
        uninstalled: true,
        ..Behavior::default()
    });
    let (app, _) = app_of(&uninstalled.serve().await?)?;
    assert_eq!(
        app.write_check_run(review_repository(), None, None, &check_content("abc"))
            .await,
        Err(GitHubAppError::InstallationNotFound)
    );
    Ok(())
}

#[tokio::test]
async fn a_reviews_comment_is_posted_or_edited_and_answered_with_its_page() -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;
    let writer = app.conversation_writer(review_repository()).await?;
    assert_eq!(
        writer.post_comment(7, "The review").await?,
        replies::WrittenComment {
            comment_id: 31,
            html_url: "https://github.com/acme/web/pull/7#issuecomment-31".to_string()
        }
    );
    assert_eq!(writer.edit_comment(55, "The review").await?.comment_id, 55);
    // A comment someone deleted is refused, as GitHub answered.
    assert!(matches!(
        writer.edit_comment(404, "The review").await,
        Err(replies::ReplyError::Refused(ref refusal)) if refusal.status == 404
    ));
    assert_eq!(writer.is_repository_public().await, Some(false));
    let seen = mock.seen();
    let posted = seen
        .iter()
        .find(|seen| seen.method == "POST" && seen.path == "/repos/acme/web/issues/7/comments");
    assert_eq!(
        posted.map(|seen| seen.body.clone()),
        Some(json!({ "body": "The review" }))
    );
    Ok(())
}

#[tokio::test]
async fn suggested_changes_are_one_review_on_their_lines_never_posted_without_them() -> TestResult {
    let comments = [ReviewComment {
        path: "src/a.ts".to_string(),
        line: 12,
        body: "```suggestion\nlog(id)\n```".to_string(),
    }];
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;
    let writer = app.conversation_writer(review_repository()).await?;
    let url = writer
        .create_review_of_lines(7, "abc", "Suggested changes", &comments)
        .await?;
    assert_eq!(
        url,
        "https://github.com/acme/web/pull/7#pullrequestreview-5"
    );
    let review = mock
        .seen()
        .into_iter()
        .find(|seen| seen.path == "/repos/acme/web/pulls/7/reviews")
        .map(|seen| seen.body)
        .unwrap_or_default();
    assert_eq!(
        review,
        json!({
            "body": "Suggested changes",
            "event": "COMMENT",
            "commit_id": "abc",
            "comments": [{ "path": "src/a.ts", "line": 12, "side": "RIGHT", "body": "```suggestion\nlog(id)\n```" }]
        })
    );

    // Refused: refused whole, not posted again without its comments.
    let refusing = MockGitHub::new(Behavior {
        refuses_review_comments: true,
        ..Behavior::default()
    });
    let (app, _) = app_of(&refusing.serve().await?)?;
    let writer = app.conversation_writer(review_repository()).await?;
    assert!(writer
        .create_review_of_lines(7, "abc", "Suggested changes", &comments)
        .await
        .is_err());
    let reviews = refusing
        .seen()
        .iter()
        .filter(|seen| seen.path.ends_with("/reviews"))
        .count();
    assert_eq!(reviews, 1);
    Ok(())
}

#[tokio::test]
async fn installation_access_token_mints_for_whole_installation_with_or_without_permissions(
) -> TestResult {
    let mock = MockGitHub::new(Behavior::default());
    let (app, _) = app_of(&mock.serve().await?)?;

    let full = app.installation_access_token("4242", None).await?;
    assert_eq!(full.token, "token-metadata");

    let narrowed = app
        .installation_access_token("4242", Some(&[("metadata", "read")]))
        .await?;
    assert_eq!(narrowed.token, "token-metadata");

    let seen = mock.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/app/installations/4242/access_tokens");
    assert_eq!(seen[0].body, json!({}));
    assert_eq!(
        seen[1].body,
        json!({ "permissions": { "metadata": "read" } })
    );

    let uninstalled = MockGitHub::new(Behavior {
        uninstalled: true,
        ..Behavior::default()
    });
    let (app, _) = app_of(&uninstalled.serve().await?)?;
    assert_eq!(
        app.installation_access_token("gone", None).await,
        Err(GitHubAppError::InstallationNotFound)
    );

    let refused_checks = MockGitHub::new(Behavior {
        refuses_checks: true,
        ..Behavior::default()
    });
    let (app, _) = app_of(&refused_checks.serve().await?)?;
    let Err(GitHubAppError::Failed(message)) = app
        .installation_access_token("4242", Some(&[("checks", "read")]))
        .await
    else {
        return Err("expected Failed on HTTP 422".into());
    };
    assert!(
        message.contains("installation 4242") && message.contains("not granted"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn open_fix_pull_request_retries_429_and_avoids_duplicate_pr_on_503() -> TestResult {
    use axum::routing::{get, post};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. First POST /pulls returns 429 with Retry-After: 0; pre-retry GET /pulls returns [];
    //    second POST /pulls succeeds with 201.
    let posts1 = Arc::new(AtomicUsize::new(0));
    let posts1_bg = Arc::clone(&posts1);
    let router1 = axum::Router::new()
        .route(
            "/app/installations/4242/access_tokens",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    json!({"token": "ghs_tok", "expires_at": "2099-01-01T00:00:00Z"}).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/pulls",
            get(|| async { (axum::http::StatusCode::OK, "[]".to_string()) }).post(move || {
                let posts = Arc::clone(&posts1_bg);
                async move {
                    if posts.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            json!({"message": "rate limited"}).to_string(),
                        )
                    } else {
                        (
                            axum::http::StatusCode::CREATED,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            json!({
                                "id": 5001,
                                "number": 44,
                                "html_url": "https://github.com/acme/web/pull/44",
                                "title": "Fix it"
                            })
                            .to_string(),
                        )
                    }
                }
            }),
        );
    let listener1 = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr1 = listener1.local_addr()?;
    let srv1 = tokio::spawn(async move {
        let _ = axum::serve(listener1, router1).await;
    });
    let (app1, _) = app_of(&format!("http://{addr1}"))?;
    let opened1 = app1.open_fix_pull_request(&fix_pull_request()).await?;
    assert_eq!(opened1.number, 44);
    assert!(opened1.is_new);
    assert_eq!(posts1.load(Ordering::SeqCst), 2);
    srv1.abort();

    // 2. First POST /pulls returns 503 with Retry-After: 0 after GitHub created the PR;
    //    pre-retry GET /pulls finds the open PR and returns it without a second POST.
    let posts2 = Arc::new(AtomicUsize::new(0));
    let posts2_bg = Arc::clone(&posts2);
    let router2 = axum::Router::new()
        .route(
            "/app/installations/4242/access_tokens",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    json!({"token": "ghs_tok", "expires_at": "2099-01-01T00:00:00Z"}).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/pulls",
            get(|| async {
                (
                    axum::http::StatusCode::OK,
                    json!([{
                        "id": 5002,
                        "number": 45,
                        "html_url": "https://github.com/acme/web/pull/45",
                        "title": "Fix it"
                    }])
                    .to_string(),
                )
            })
            .post(move || {
                let posts = Arc::clone(&posts2_bg);
                async move {
                    posts.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::RETRY_AFTER, "0")],
                        json!({"message": "temporarily unavailable"}).to_string(),
                    )
                }
            }),
        );
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr2 = listener2.local_addr()?;
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, router2).await;
    });
    let (app2, _) = app_of(&format!("http://{addr2}"))?;
    let opened2 = app2.open_fix_pull_request(&fix_pull_request()).await?;
    assert_eq!(opened2.number, 45);
    assert!(!opened2.is_new);
    assert_eq!(posts2.load(Ordering::SeqCst), 1);
    srv2.abort();
    Ok(())
}
