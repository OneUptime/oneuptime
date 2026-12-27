//! Comprehensive mock-GitHub test matrix covering `GitHubApp`'s `code_writer`,
//! `pull_request_lessons`, `failing_checks`, `replies`, `conversation`, `pull_request_sync`,
//! and `commit_compare` modules across success, pagination, fallback, conflict, and error paths.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::github::app::check_runs::{CheckRunConclusion, CheckRunContent, CheckRunWrite};
use ou_code_host::github::app::commit_compare::CommitComparison;
use ou_code_host::github::app::conversation::{ConversationRepository, RepositoryPermission};
use ou_code_host::github::app::failing_checks::{is_log_address, FailingChecksAsk};
use ou_code_host::github::app::pull_request_sync::LinkedPullRequestMerge;
use ou_code_host::github::app::replies::{
    read_is_public, GitHubCommentKind, GitHubReaction, ReplyError,
};
use ou_code_host::github::app::{GitHubApp, GitHubAppError, PullRequestReview, ReviewComment};
use ou_code_host::github::oauth::{GitHubOAuthClient, GitHubOAuthConfig, GitHubOAuthError};
use ou_code_host::hosts::writes::{
    CodeHostFileBlob, CodeHostFileExpected, CodeHostFileWrite, FILES_MOVED_MESSAGE,
};
use ou_code_host::pull_request_state::PullRequestState;
use serde_json::{json, Value};

use crate::support::TestResult;

fn make_app(base: &str) -> Result<GitHubApp, Box<dyn std::error::Error>> {
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make RSA key")?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode RSA key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(base))
}

fn json_resp(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn repo() -> ConversationRepository<'static> {
    ConversationRepository {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
    }
}

async fn serve_handler<F, S>(state: S, handler: F) -> Result<String, Box<dyn std::error::Error>>
where
    S: Clone + Send + Sync + 'static,
    F: Fn(S, Method, String, String, Value) -> Response + Clone + Send + Sync + 'static,
{
    let router = Router::new()
        .fallback(
            move |State(st): State<S>, method: Method, uri: Uri, body: Bytes| {
                let h = handler.clone();
                async move {
                    let path = uri.path().to_string();
                    let query = uri.query().unwrap_or_default().to_string();
                    let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    h(st, method, path, query, json_body)
                }
            },
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{addr}"))
}

#[tokio::test]
async fn code_writer_covers_branches_files_blobs_commits_conflicts_and_errors() -> TestResult {
    #[derive(Clone, Default)]
    struct WriterState {
        patch_failures_left: Arc<AtomicUsize>,
        patch_non_ff_error: Arc<Mutex<Option<(u16, Value)>>>,
        tree_truncated: Arc<Mutex<bool>>,
        tree_entries: Arc<Mutex<Value>>,
        fail_stage: Arc<Mutex<Option<&'static str>>>,
    }

    let state = WriterState {
        patch_failures_left: Arc::new(AtomicUsize::new(0)),
        patch_non_ff_error: Arc::new(Mutex::new(None)),
        tree_truncated: Arc::new(Mutex::new(false)),
        tree_entries: Arc::new(Mutex::new(json!([
            { "path": "src/app.ts", "mode": "100644", "type": "blob", "sha": "blob-old-1" },
            { "path": "link.txt", "mode": "120000", "type": "blob", "sha": "blob-link" },
            { "path": "submod", "mode": "160000", "type": "commit", "sha": "blob-sub" },
        ]))),
        fail_stage: Arc::new(Mutex::new(None)),
    };

    let base = serve_handler(state.clone(), |st, method, path, query, body| {
        let stage = *st.fail_stage.lock().unwrap_or_else(PoisonError::into_inner);
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => {
                json_resp(201, json!({ "token": "ghs_writer_token" }))
            }
            ("GET", "/repos/acme/web") => {
                if stage == Some("default_branch") {
                    return json_resp(500, json!({ "message": "boom" }));
                }
                json_resp(200, json!({ "default_branch": "main" }))
            }
            ("GET", "/repos/acme/web/branches/main") => json_resp(
                200,
                json!({
                    "name": "main",
                    "commit": { "sha": "head-main-sha" },
                    "protected": true
                }),
            ),
            ("GET", "/repos/acme/web/branches/missing") => {
                json_resp(404, json!({ "message": "Branch not found" }))
            }
            ("GET", "/repos/acme/web/branches/broken") => {
                json_resp(502, json!({ "message": "Bad Gateway" }))
            }
            ("POST", "/repos/acme/web/git/refs") => {
                let target = body["ref"].as_str().unwrap_or_default();
                if target.ends_with("/exists") {
                    json_resp(422, json!({ "message": "Reference already exists" }))
                } else if target.ends_with("/err") {
                    json_resp(500, json!({ "message": "server err" }))
                } else {
                    json_resp(201, json!({ "ref": target }))
                }
            }
            ("GET", "/repos/acme/web/contents/src/app.ts") => json_resp(
                200,
                json!({
                    "type": "file",
                    "encoding": "base64",
                    "sha": "blob-old-1",
                    "content": STANDARD.encode("console.log('hi');\n")
                }),
            ),
            ("GET", "/repos/acme/web/contents/missing.ts") => {
                json_resp(404, json!({ "message": "Not Found" }))
            }
            ("GET", "/repos/acme/web/contents/folder") => {
                json_resp(200, json!([{ "name": "child.ts", "type": "file" }]))
            }
            ("GET", "/repos/acme/web/contents/huge.bin") => json_resp(
                200,
                json!({ "type": "file", "encoding": "none", "content": "", "sha": "" }),
            ),
            ("GET", "/repos/acme/web/contents/nosha.txt") => json_resp(
                200,
                json!({ "type": "file", "encoding": "base64", "content": "aGk=" }),
            ),
            ("GET", "/repos/acme/web/contents/err.txt") => {
                json_resp(500, json!({ "message": "internal" }))
            }
            ("GET", "/repos/acme/web/git/ref/heads/fix") => {
                if stage == Some("git_ref") {
                    return json_resp(500, json!({ "message": "ref err" }));
                }
                json_resp(200, json!({ "object": { "sha": "base-commit-sha" } }))
            }
            ("GET", "/repos/acme/web/git/commits/base-commit-sha") => {
                if stage == Some("git_commit_read") {
                    return json_resp(500, json!({ "message": "commit err" }));
                }
                json_resp(200, json!({ "tree": { "sha": "base-tree-sha" } }))
            }
            ("GET", "/repos/acme/web/git/trees/base-tree-sha") if query == "recursive=1" => {
                if stage == Some("git_tree_read") {
                    return json_resp(500, json!({ "message": "tree err" }));
                }
                let truncated = *st
                    .tree_truncated
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let entries = st
                    .tree_entries
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                json_resp(200, json!({ "truncated": truncated, "tree": entries }))
            }
            ("POST", "/repos/acme/web/git/blobs") => {
                if stage == Some("git_blob") {
                    return json_resp(500, json!({ "message": "blob err" }));
                }
                json_resp(201, json!({ "sha": "new-blob-sha" }))
            }
            ("POST", "/repos/acme/web/git/trees") => {
                if stage == Some("git_tree_write") {
                    return json_resp(500, json!({ "message": "new tree err" }));
                }
                json_resp(201, json!({ "sha": "new-tree-sha" }))
            }
            ("POST", "/repos/acme/web/git/commits") => {
                if stage == Some("git_commit_write") {
                    return json_resp(500, json!({ "message": "new commit err" }));
                }
                json_resp(201, json!({ "sha": "new-commit-sha" }))
            }
            ("PATCH", "/repos/acme/web/git/refs/heads/fix") => {
                if let Some((status, err_body)) = st
                    .patch_non_ff_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
                {
                    return json_resp(status, err_body);
                }
                if st.patch_failures_left.load(Ordering::SeqCst) > 0 {
                    st.patch_failures_left.fetch_sub(1, Ordering::SeqCst);
                    return json_resp(422, json!({ "message": "Update is not a fast forward" }));
                }
                json_resp(200, json!({ "ref": "refs/heads/fix" }))
            }
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;

    let app = make_app(&base)?;
    let writer = app.code_writer(repo()).await?;
    assert!(!format!("{writer:?}").contains("ghs_writer_token"));

    // default_branch_name + error
    assert_eq!(writer.default_branch_name().await?, "main");
    *state
        .fail_stage
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some("default_branch");
    assert!(writer.default_branch_name().await.is_err());
    *state
        .fail_stage
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;

    // branch: found, 404 None, 502 error
    let main_branch = writer.branch("main").await?.ok_or("missing main")?;
    assert_eq!(main_branch.head_sha, "head-main-sha");
    assert!(main_branch.is_protected);
    assert!(writer.branch("missing").await?.is_none());
    assert!(writer.branch("broken").await.is_err());

    // create_branch: created, already exists (422 -> false), missing source, 500 error
    assert!(writer.create_branch("fix", "main").await?);
    assert!(!writer.create_branch("exists", "main").await?);
    assert!(writer.create_branch("fix", "missing").await.is_err());
    assert!(writer.create_branch("err", "main").await.is_err());

    // file_content: file, 404, folder, unsupported encoding, 500 error
    let fc = writer
        .file_content("main", "src/app.ts")
        .await?
        .ok_or("missing file")?;
    assert_eq!(fc.content, "console.log('hi');\n");
    assert_eq!(fc.blob_sha.as_deref(), Some("blob-old-1"));
    assert!(writer.file_content("main", "missing.ts").await?.is_none());
    assert!(writer.file_content("main", "folder").await?.is_none());
    assert!(writer.file_content("main", "huge.bin").await.is_err());
    assert!(writer.file_content("main", "err.txt").await.is_err());

    // file_blob_shas: found, 404 missing, folder, missing sha, 500
    let blobs = writer
        .file_blob_shas(
            "main",
            &[
                "src/app.ts".to_string(),
                "missing.ts".to_string(),
                "folder".to_string(),
                "nosha.txt".to_string(),
                "err.txt".to_string(),
            ],
        )
        .await;
    assert!(matches!(
        &blobs[0],
        CodeHostFileBlob::Found {
            blob_sha: Some(s),
            ..
        } if s == "blob-old-1"
    ));
    assert!(matches!(
        &blobs[1],
        CodeHostFileBlob::Found { blob_sha: None, .. }
    ));
    assert!(matches!(
        &blobs[2],
        CodeHostFileBlob::Unreadable { failure, .. } if failure.contains("folder")
    ));
    assert!(matches!(
        &blobs[3],
        CodeHostFileBlob::Unreadable { failure, .. } if failure.contains("version")
    ));
    assert!(matches!(
        &blobs[4],
        CodeHostFileBlob::Unreadable { failure, .. } if failure.contains("500")
    ));

    // commit_files: empty refused
    assert!(writer.commit_files("fix", "msg", &[], &[]).await.is_err());

    // commit_files: happy path with matching expected blob + new file
    let files = vec![
        CodeHostFileWrite {
            file_path: "src/app.ts".to_string(),
            content: "console.log('fixed');\n".to_string(),
        },
        CodeHostFileWrite {
            file_path: "src/new.ts".to_string(),
            content: "export const x = 1;\n".to_string(),
        },
    ];
    let expected = vec![
        CodeHostFileExpected {
            file_path: "src/app.ts".to_string(),
            blob_sha: Some("blob-old-1".to_string()),
            last_commit_id: None,
        },
        // Non-written expected entry is ignored
        CodeHostFileExpected {
            file_path: "untouched.ts".to_string(),
            blob_sha: Some("other".to_string()),
            last_commit_id: None,
        },
    ];
    let made = writer
        .commit_files("fix", "fix null", &files, &expected)
        .await?;
    assert_eq!(made.commit_sha, "new-commit-sha");
    assert!(made.html_url.ends_with("/acme/web/commit/new-commit-sha"));

    // commit_files: optimistic concurrency mismatch refused
    let stale_expected = vec![CodeHostFileExpected {
        file_path: "src/app.ts".to_string(),
        blob_sha: Some("stale-sha".to_string()),
        last_commit_id: None,
    }];
    let moved = writer
        .commit_files("fix", "msg", &files, &stale_expected)
        .await;
    assert!(
        matches!(&moved, Err(GitHubAppError::FilesMoved { file_paths, .. }) if file_paths == &["src/app.ts"]),
        "{moved:?}"
    );

    // commit_files: truncated tree resolves missing paths via Contents API instead of skipping checks
    *state
        .tree_truncated
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let truncated_moved = vec![CodeHostFileExpected {
        file_path: "src/new.ts".to_string(),
        blob_sha: Some("deep-sha".to_string()),
        last_commit_id: None,
    }];
    let err = writer
        .commit_files("fix", "msg", &files, &truncated_moved)
        .await
        .err()
        .ok_or("expected moved-file error on truncated tree")?;
    assert!(
        err.to_string().contains(FILES_MOVED_MESSAGE),
        "expected FILES_MOVED_MESSAGE, got: {err}"
    );
    let truncated_absent = vec![CodeHostFileExpected {
        file_path: "src/new.ts".to_string(),
        blob_sha: None,
        last_commit_id: None,
    }];
    assert!(writer
        .commit_files("fix", "msg", &files, &truncated_absent)
        .await
        .is_ok());
    *state
        .tree_truncated
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = false;

    // commit_files: symlink & submodule rewrite refused
    for (bad_path, kind) in [("link.txt", "symlink"), ("submod", "submodule")] {
        let err = writer
            .commit_files(
                "fix",
                "msg",
                &[CodeHostFileWrite {
                    file_path: bad_path.to_string(),
                    content: "x".to_string(),
                }],
                &[],
            )
            .await
            .err()
            .ok_or("expected symlink/submodule error")?;
        assert!(err.to_string().contains(kind), "{err}");
    }

    // commit_files: fast-forward 422 retries once when expected is non-empty, then succeeds
    state.patch_failures_left.store(1, Ordering::SeqCst);
    let retried = writer
        .commit_files("fix", "retry ok", &files, &expected)
        .await?;
    assert_eq!(retried.commit_sha, "new-commit-sha");

    // commit_files: fast-forward 422 twice fails with moved message
    state.patch_failures_left.store(2, Ordering::SeqCst);
    assert!(writer
        .commit_files("fix", "retry fail", &files, &expected)
        .await
        .is_err());
    state.patch_failures_left.store(0, Ordering::SeqCst);

    // commit_files: non-fast-forward 422 fails immediately
    *state
        .patch_non_ff_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        Some((422, json!({ "message": "Protected branch update failed" })));
    assert!(writer
        .commit_files("fix", "protected", &files, &expected)
        .await
        .is_err());
    *state
        .patch_non_ff_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;

    // commit_files: error at every intermediate git API stage
    for stage in [
        "git_ref",
        "git_commit_read",
        "git_tree_read",
        "git_blob",
        "git_tree_write",
        "git_commit_write",
    ] {
        *state
            .fail_stage
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(stage);
        assert!(
            writer
                .commit_files("fix", "stage err", &files, &[])
                .await
                .is_err(),
            "expected error for stage {stage}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn code_writer_truncated_tree_enforces_expected_symlink_and_executable_mode() -> TestResult {
    let created_trees: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let base = serve_handler(created_trees.clone(), |trees, method, path, query, body| {
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => {
                json_resp(201, json!({ "token": "ghs_trunc_token" }))
            }
            ("GET", "/repos/acme/web/git/ref/heads/fix") => {
                json_resp(200, json!({ "object": { "sha": "base-commit-sha" } }))
            }
            ("GET", "/repos/acme/web/git/commits/base-commit-sha") => {
                json_resp(200, json!({ "tree": { "sha": "root-tree-sha" } }))
            }
            // Recursive tree returns truncated=true and empty entries.
            ("GET", "/repos/acme/web/git/trees/root-tree-sha") if query == "recursive=1" => {
                json_resp(200, json!({ "truncated": true, "tree": [] }))
            }
            // Non-recursive directory trees expose exact file modes.
            ("GET", "/repos/acme/web/git/trees/root-tree-sha") if query.is_empty() => json_resp(
                200,
                json!({
                    "truncated": false,
                    "tree": [
                        { "path": "scripts", "mode": "040000", "type": "tree", "sha": "scripts-tree-sha" }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/git/trees/scripts-tree-sha") if query.is_empty() => json_resp(
                200,
                json!({
                    "truncated": false,
                    "tree": [
                        { "path": "deploy.sh", "mode": "100755", "type": "blob", "sha": "exec-sha-1" }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/contents/scripts/deploy.sh")
                if query == "ref=base-commit-sha" =>
            {
                json_resp(
                    200,
                    json!({ "type": "file", "sha": "exec-sha-1", "encoding": "base64", "content": "" }),
                )
            }
            ("GET", "/repos/acme/web/contents/deep/link.txt") if query == "ref=base-commit-sha" => {
                json_resp(200, json!({ "type": "symlink", "sha": "sym-sha-1" }))
            }
            ("GET", "/repos/acme/web/contents/deep/submod") if query == "ref=base-commit-sha" => {
                json_resp(200, json!({ "type": "submodule", "sha": "sub-sha-1" }))
            }
            ("GET", "/repos/acme/web/contents/deep/dir") if query == "ref=base-commit-sha" => {
                json_resp(200, json!([{ "name": "a.txt", "type": "file" }]))
            }
            ("GET", "/repos/acme/web/contents/deep/error.ts") if query == "ref=base-commit-sha" => {
                json_resp(502, json!({ "message": "upstream unavailable" }))
            }
            ("POST", "/repos/acme/web/git/blobs") => {
                json_resp(201, json!({ "sha": "new-blob-sha" }))
            }
            ("POST", "/repos/acme/web/git/trees") => {
                trees
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(body);
                json_resp(201, json!({ "sha": "new-tree-sha" }))
            }
            ("POST", "/repos/acme/web/git/commits") => {
                json_resp(201, json!({ "sha": "new-commit-sha" }))
            }
            ("PATCH", "/repos/acme/web/git/refs/heads/fix") => {
                json_resp(200, json!({ "ref": "refs/heads/fix" }))
            }
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;

    let app = make_app(&base)?;
    let writer = app.code_writer(repo()).await?;

    // 1. Moved SHA must still be rejected with FILES_MOVED_MESSAGE when tree is truncated.
    let err = writer
        .commit_files(
            "fix",
            "update deploy",
            &[CodeHostFileWrite {
                file_path: "scripts/deploy.sh".to_string(),
                content: "#!/bin/sh\necho ok\n".to_string(),
            }],
            &[CodeHostFileExpected {
                file_path: "scripts/deploy.sh".to_string(),
                blob_sha: Some("stale-sha".to_string()),
                last_commit_id: None,
            }],
        )
        .await
        .err()
        .ok_or("expected moved error on truncated tree")?;
    assert!(
        err.to_string().contains(FILES_MOVED_MESSAGE),
        "expected FILES_MOVED_MESSAGE, got: {err}"
    );

    // 2. Symlink, submodule, folder, and 502 error must all fail closed on truncated tree.
    for (path, needle) in [
        ("deep/link.txt", "symlink"),
        ("deep/submod", "submodule"),
        ("deep/dir", "folder"),
        ("deep/error.ts", "upstream unavailable"),
    ] {
        let err = writer
            .commit_files(
                "fix",
                "bad rewrite",
                &[CodeHostFileWrite {
                    file_path: path.to_string(),
                    content: "x".to_string(),
                }],
                &[],
            )
            .await
            .err()
            .ok_or("expected refusal on truncated tree")?;
        assert!(
            err.to_string().contains(needle),
            "expected '{needle}' in error for {path}, got: {err}"
        );
    }

    // 3. Matching SHA succeeds AND preserves executable mode 100755 via directory tree lookup.
    let made = writer
        .commit_files(
            "fix",
            "update deploy",
            &[CodeHostFileWrite {
                file_path: "scripts/deploy.sh".to_string(),
                content: "#!/bin/sh\necho updated\n".to_string(),
            }],
            &[CodeHostFileExpected {
                file_path: "scripts/deploy.sh".to_string(),
                blob_sha: Some("exec-sha-1".to_string()),
                last_commit_id: None,
            }],
        )
        .await?;
    assert_eq!(made.commit_sha, "new-commit-sha");
    let recorded = created_trees.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["tree"][0]["path"], "scripts/deploy.sh");
    assert_eq!(recorded[0]["tree"][0]["mode"], "100755");
    Ok(())
}

#[tokio::test]
async fn pull_request_lessons_reads_commits_diffs_comments_and_handles_permission_fallback(
) -> TestResult {
    #[derive(Clone, Default)]
    struct LessonState {
        refuse_issues_token: Arc<Mutex<bool>>,
        refuse_all_tokens: Arc<Mutex<bool>>,
        fail_issue_comments: Arc<Mutex<bool>>,
        fail_commits: Arc<Mutex<bool>>,
    }

    let state = LessonState::default();
    let base = serve_handler(state.clone(), |st, method, path, _query, body| {
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => {
                if *st
                    .refuse_all_tokens
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(422, json!({ "message": "not granted" }));
                }
                let asks_issues = body
                    .get("permissions")
                    .and_then(|p| p.get("issues"))
                    .is_some();
                if asks_issues
                    && *st
                        .refuse_issues_token
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(422, json!({ "message": "issues not granted" }));
                }
                json_resp(201, json!({ "token": "ghs_learn_tok" }))
            }
            ("GET", "/repos/acme/web/pulls/15/commits") => {
                if *st
                    .fail_commits
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(500, json!({ "message": "err" }));
                }
                json_resp(
                    200,
                    json!([
                        {
                            "sha": "aaa111",
                            "commit": { "message": "Initial fix\n\nbody", "author": { "name": "OneUptime", "email": "bot@ou" } },
                            "author": { "login": "oneuptime[bot]", "type": "Bot" }
                        },
                        {
                            "sha": "bbb222",
                            "commit": { "message": "Human tweak", "author": { "name": "", "email": "" } },
                            "author": { "login": "ada", "type": "User" }
                        },
                        {
                            "sha": "ccc333",
                            "commit": { "message": "No author" },
                            "author": null
                        },
                        { "commit": { "message": "missing sha" } }
                    ]),
                )
            }
            ("GET", "/repos/acme/web/compare/aaa111...bbb222") => json_resp(
                200,
                json!({
                    "files": [
                        { "filename": "src/a.ts", "status": "renamed", "previous_filename": "src/old.ts", "additions": 3, "deletions": 1, "patch": "@@ -1 +1 @@" },
                        { "filename": "", "status": "modified" }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/commits/bbb222") => json_resp(
                200,
                json!({
                    "files": [
                        { "filename": "src/b.ts", "status": "added", "additions": 5, "deletions": 0, "patch": "+x" }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/pulls/15/comments") => json_resp(
                200,
                json!([
                    { "body": "Use unwrap_or here", "path": "src/a.ts", "user": { "login": "ada", "type": "User" } },
                    { "body": "   ", "path": "src/a.ts", "user": { "login": "ada" } }
                ]),
            ),
            ("GET", "/repos/acme/web/pulls/15/reviews") => json_resp(
                200,
                json!([
                    { "body": "Needs null guard", "state": "CHANGES_REQUESTED", "user": { "login": "bob", "type": "User" } },
                    { "body": "", "state": "COMMENTED", "user": { "login": "bob" } }
                ]),
            ),
            ("GET", "/repos/acme/web/issues/15/comments") => {
                if *st
                    .fail_issue_comments
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(403, json!({ "message": "Forbidden" }));
                }
                json_resp(
                    200,
                    json!([
                        { "body": "Newer comment", "user": { "login": "ci[bot]", "type": "User" } },
                        { "body": "Older comment", "user": { "login": "ada", "type": "User" } }
                    ]),
                )
            }
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;

    let app = make_app(&base)?;
    // Token fallback without issues permission
    *state
        .refuse_issues_token
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let token = app
        .pull_request_learning_token("4242")
        .await
        .ok_or("expected fallback token")?;
    assert_eq!(format!("{token:?}"), "PullRequestLearningToken");

    let commits = app.pull_request_commits(&token, "acme", "web", 15).await?;
    assert_eq!(commits.len(), 3);
    assert!(commits[0].is_bot);
    assert_eq!(commits[0].message, "Initial fix");
    assert_eq!(commits[1].author_name.as_deref(), Some("ada"));
    assert_eq!(commits[2].author_name.as_deref(), Some("unknown"));

    let diff_files = app
        .compare_with_patches(&token, "acme", "web", "aaa111", "bbb222")
        .await?;
    assert_eq!(diff_files.len(), 1);
    assert_eq!(diff_files[0].previous_path.as_deref(), Some("src/old.ts"));

    let commit_files = app
        .commit_files_with_patches(&token, "acme", "web", "bbb222")
        .await?;
    assert_eq!(commit_files.len(), 1);
    assert_eq!(commit_files[0].path, "src/b.ts");

    let comments = app
        .pull_request_review_comments(&token, "acme", "web", 15)
        .await;
    assert_eq!(comments.len(), 4);
    assert_eq!(comments[0].file_path.as_deref(), Some("src/a.ts"));
    assert_eq!(
        comments[1].review_state.as_deref(),
        Some("CHANGES_REQUESTED")
    );
    // Conversation comments reversed from desc to oldest-first
    assert_eq!(comments[2].body, "Older comment");
    assert_eq!(comments[3].body, "Newer comment");
    assert!(comments[3].is_bot);

    // Partial failure on conversation comments still returns inline + review comments
    *state
        .fail_issue_comments
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let partial = app
        .pull_request_review_comments(&token, "acme", "web", 15)
        .await;
    assert_eq!(partial.len(), 2);

    // Error on commits propagates
    *state
        .fail_commits
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(app
        .pull_request_commits(&token, "acme", "web", 15)
        .await
        .is_err());

    // All tokens refused -> None
    *state
        .refuse_all_tokens
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(app.pull_request_learning_token("4242").await.is_none());
    Ok(())
}

#[tokio::test]
async fn failing_checks_covers_jobs_annotations_log_redirects_and_permission_fallback() -> TestResult
{
    assert!(!is_log_address("not a url", "https://api.github.com"));
    assert!(!is_log_address(
        "https://user:pass@pipelines.actions.githubusercontent.com/log",
        "https://api.github.com"
    ));
    assert!(is_log_address(
        "https://pipelines.actions.githubusercontent.com/log",
        "https://api.github.com"
    ));
    assert!(is_log_address(
        "https://acct.blob.core.windows.net/logs/1",
        "https://api.github.com"
    ));
    assert!(!is_log_address(
        "http://pipelines.actions.githubusercontent.com/log",
        "https://api.github.com"
    ));
    assert!(!is_log_address(
        "https://evil.example/log",
        "https://api.github.com"
    ));

    #[derive(Clone, Default)]
    struct ChecksState {
        base_url: Arc<Mutex<String>>,
        refuse_actions: Arc<Mutex<bool>>,
        uninstalled: Arc<Mutex<bool>>,
    }

    let state = ChecksState::default();
    let base = serve_handler(state.clone(), |st, method, path, _query, body| {
        let base_url = st
            .base_url
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => {
                if *st
                    .uninstalled
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(404, json!({ "message": "Not Found" }));
                }
                let asks_actions = body
                    .get("permissions")
                    .and_then(|p| p.get("actions"))
                    .is_some();
                if asks_actions
                    && *st
                        .refuse_actions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(422, json!({ "message": "actions not granted" }));
                }
                json_resp(201, json!({ "token": "ghs_checks_tok" }))
            }
            ("GET", "/repos/acme/web/actions/runs/900/jobs") => json_resp(
                200,
                json!({
                    "jobs": [
                        {
                            "id": 101,
                            "name": "test",
                            "status": "completed",
                            "conclusion": "failure",
                            "steps": [
                                { "name": "Checkout", "conclusion": "success" },
                                { "name": "cargo test", "conclusion": "failure" }
                            ]
                        },
                        { "id": 102, "name": "lint", "status": "completed", "conclusion": "success" }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/actions/jobs/101/logs") => (
                StatusCode::FOUND,
                [("location", format!("{base_url}/signed-log/101"))],
            )
                .into_response(),
            ("GET", "/signed-log/101") => {
                (StatusCode::OK, "FAIL src/cart.test.ts: TypeError").into_response()
            }
            ("GET", "/repos/acme/web/actions/jobs/202/logs") => {
                (StatusCode::OK, "direct job 202 log").into_response()
            }
            ("GET", "/repos/acme/web/actions/jobs/203/logs") => (
                StatusCode::FOUND,
                [("location", "https://evil.example/stolen-log")],
            )
                .into_response(),
            ("GET", "/repos/acme/web/commits/head-sha/check-runs") => json_resp(
                200,
                json!({
                    "check_runs": [
                        { "id": 101, "name": "test", "status": "completed", "conclusion": "failure", "app": { "slug": "github-actions" } },
                        { "id": 202, "name": "build", "status": "completed", "conclusion": "failure", "app": { "slug": "ci" } },
                        { "id": 203, "name": "evil-redirect", "status": "completed", "conclusion": "failure", "app": { "slug": "ci" } },
                        { "id": 204, "name": "own-check", "status": "completed", "conclusion": "failure", "app": { "slug": "oneuptime" } }
                    ]
                }),
            ),
            ("GET", "/repos/acme/web/check-runs/101/annotations") => json_resp(
                200,
                json!([
                    { "path": "src/cart.ts", "start_line": 42, "annotation_level": "failure", "message": "Null pointer", "title": "TS2531" }
                ]),
            ),
            ("GET", "/repos/acme/web/check-runs/202/annotations") => {
                json_resp(500, json!({ "message": "unavailable" }))
            }
            ("GET", "/repos/acme/web/check-runs/203/annotations") => json_resp(200, json!([])),
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;
    *state
        .base_url
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = base.clone();

    let app = make_app(&base)?;
    let result = app
        .failing_checks(FailingChecksAsk {
            repository: repo(),
            git_ref: "head-sha",
            workflow_run_id: Some(900),
            except_app_slug: Some("oneuptime"),
        })
        .await?;
    assert_eq!(result.jobs.len(), 1);
    assert_eq!(result.jobs[0].failed_steps, vec!["cargo test"]);
    assert_eq!(
        result.jobs[0].log.as_deref(),
        Some("FAIL src/cart.test.ts: TypeError")
    );
    assert_eq!(result.checks.len(), 3);
    assert_eq!(result.checks[0].annotations.len(), 1);
    assert!(result.checks[0].log.is_none()); // already read via job 101
    assert_eq!(result.checks[1].log.as_deref(), Some("direct job 202 log"));
    assert!(result.checks[2].log.is_none()); // disallowed redirect rejected

    // Permission fallback when actions:read is refused -> reads check runs without logs
    *state
        .refuse_actions
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let fallback = app
        .failing_checks(FailingChecksAsk {
            repository: repo(),
            git_ref: "head-sha",
            workflow_run_id: Some(900),
            except_app_slug: Some("oneuptime"),
        })
        .await?;
    assert!(fallback.jobs.is_empty());
    assert_eq!(fallback.checks.len(), 3);
    assert!(fallback.checks.iter().all(|c| c.log.is_none()));

    // Uninstalled app propagates InstallationNotFound immediately
    *state
        .uninstalled
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(matches!(
        app.failing_checks(FailingChecksAsk {
            repository: repo(),
            git_ref: "head-sha",
            workflow_run_id: None,
            except_app_slug: None,
        })
        .await,
        Err(GitHubAppError::InstallationNotFound)
    ));
    Ok(())
}

#[tokio::test]
async fn replies_conversation_sync_and_commit_compare_cover_all_branches() -> TestResult {
    #[derive(Clone, Default)]
    struct MiscState {
        refuse_checks_sync: Arc<Mutex<bool>>,
        uninstalled: Arc<Mutex<bool>>,
        too_many_check_pages: Arc<Mutex<bool>>,
        repo_visibility: Arc<Mutex<Value>>,
        fail_reactions: Arc<Mutex<bool>>,
    }

    let state = MiscState {
        repo_visibility: Arc::new(Mutex::new(json!({ "visibility": "public" }))),
        ..MiscState::default()
    };

    let base = serve_handler(state.clone(), |st, method, path, query, body| {
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => {
                if *st
                    .uninstalled
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(404, json!({ "message": "Not Found" }));
                }
                let asks_checks = body
                    .get("permissions")
                    .and_then(|p| p.get("checks"))
                    .is_some();
                if asks_checks
                    && *st
                        .refuse_checks_sync
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                {
                    return json_resp(422, json!({ "message": "checks not granted" }));
                }
                json_resp(201, json!({ "token": "ghs_misc_tok" }))
            }
            ("POST", "/app/installations/9999/access_tokens") => {
                json_resp(422, json!({ "message": "no permissions" }))
            }
            ("GET", "/repos/acme/web") => {
                let v = st
                    .repo_visibility
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if v.is_null() {
                    json_resp(500, json!({ "message": "err" }))
                } else {
                    json_resp(200, v)
                }
            }
            ("GET", "/repos/acme/web/issues/5") => json_resp(
                200,
                json!({ "number": 5, "title": "Bug", "body": "Details", "state": "open", "user": { "login": "ada" } }),
            ),
            ("GET", "/repos/acme/web/issues/5/comments") => json_resp(
                200,
                json!([
                    { "id": 2, "body": "Second", "user": { "login": "bob" } },
                    { "id": 1, "body": "First", "user": { "login": "ada" } }
                ]),
            ),
            ("POST", "/repos/acme/web/issues/5/comments") => {
                if body["body"].as_str() == Some("bad-answer") {
                    json_resp(201, json!({ "id": 0 }))
                } else {
                    json_resp(
                        201,
                        json!({ "id": 77, "html_url": "https://github.com/acme/web/issues/5#issuecomment-77" }),
                    )
                }
            }
            ("PATCH", "/repos/acme/web/issues/comments/77") => json_resp(
                200,
                json!({ "id": 77, "html_url": "https://github.com/acme/web/issues/5#issuecomment-77" }),
            ),
            ("POST", "/repos/acme/web/issues/comments/77/reactions")
            | ("POST", "/repos/acme/web/pulls/comments/88/reactions")
            | ("POST", "/repos/acme/web/issues/5/reactions") => {
                if *st
                    .fail_reactions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    json_resp(403, json!({ "message": "Forbidden" }))
                } else {
                    json_resp(201, json!({ "id": 1 }))
                }
            }
            ("GET", "/repos/acme/web/collaborators/ada/permission") => {
                json_resp(200, json!({ "permission": "write" }))
            }
            ("GET", "/repos/acme/web/collaborators/stranger/permission") => {
                json_resp(404, json!({ "message": "Not Found" }))
            }
            ("GET", "/repos/acme/web/collaborators/erruser/permission") => {
                json_resp(500, json!({ "message": "boom" }))
            }
            ("GET", "/repos/acme/web/pulls/5") => json_resp(
                200,
                json!({
                    "number": 5,
                    "title": "Fix PR",
                    "body": "Body",
                    "state": "closed",
                    "merged": true,
                    "merge_commit_sha": "abcdef1234567890abcdef1234567890abcdef12",
                    "merged_at": "2026-12-20T00:00:00Z",
                    "head": { "ref": "fix", "sha": "headsha" },
                    "base": { "ref": "main" },
                    "user": { "login": "ada" }
                }),
            ),
            ("GET", "/repos/acme/web/pulls/404") => {
                json_resp(404, json!({ "message": "Not Found" }))
            }
            ("GET", "/repos/acme/web/pulls/500") => {
                json_resp(500, json!({ "message": "Server Error" }))
            }
            ("GET", "/repos/acme/web/pulls/5/files") => {
                if !query.contains("&page=2") && !query.starts_with("page=2") {
                    let page1: Vec<Value> = (0..100)
                        .map(|i| json!({ "filename": format!("src/f{i}.ts"), "status": "modified", "patch": "@@ -1 +1 @@" }))
                        .collect();
                    json_resp(200, Value::Array(page1))
                } else {
                    json_resp(
                        200,
                        json!([{ "filename": "src/last.ts", "status": "added", "patch": "+a" }]),
                    )
                }
            }
            ("GET", "/repos/acme/web/pulls/404/files") => {
                json_resp(404, json!({ "message": "Not Found" }))
            }
            ("GET", "/repos/acme/web/pulls/500/files") => {
                json_resp(500, json!({ "message": "err" }))
            }
            ("POST", "/repos/acme/web/pulls/5/reviews") => json_resp(
                200,
                json!({ "html_url": "https://github.com/acme/web/pull/5#pullrequestreview-1" }),
            ),
            ("GET", "/repos/acme/web/commits/fix/check-runs") => {
                if *st
                    .too_many_check_pages
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                {
                    let full: Vec<Value> = (0..100)
                        .map(|i| json!({ "name": format!("c{i}"), "status": "completed", "conclusion": "success" }))
                        .collect();
                    return json_resp(200, json!({ "check_runs": full }));
                }
                json_resp(
                    200,
                    json!({
                        "check_runs": [
                            { "name": "build", "status": "completed", "conclusion": "success" }
                        ]
                    }),
                )
            }
            ("GET", "/repos/acme/web/compare/base1...head1") => {
                json_resp(200, json!({ "status": "ahead" }))
            }
            ("GET", "/repos/acme/web/compare/base1...unrelated") => {
                json_resp(404, json!({ "message": "Not Found" }))
            }
            ("GET", "/repos/acme/web/compare/base1...err") => {
                json_resp(500, json!({ "message": "err" }))
            }
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;

    let app = make_app(&base)?;

    // ConversationReader
    let reader = app.conversation_reader(repo()).await?;
    assert!(!format!("{reader:?}").contains("ghs_misc_tok"));
    assert_eq!(reader.issue(5).await?.title, "Bug");
    assert_eq!(reader.pull_request(5).await?.title, "Fix PR");
    let reader_files = reader.pull_request_files(5, 101).await?;
    assert_eq!(reader_files.len(), 101);
    let reader_comments = reader.comments(5, 10).await?;
    assert_eq!(reader_comments.len(), 2);
    assert_eq!(reader_comments[0].body, "First");
    assert!(reader.pull_request(500).await.is_err());

    // ConversationWriter (replies)
    let writer = app.conversation_writer(repo()).await?;
    assert!(!format!("{writer:?}").contains("ghs_misc_tok"));
    assert_eq!(writer.pull_request(5).await?.number, 5);
    assert_eq!(
        writer.user_permission("ada").await?,
        RepositoryPermission::Write
    );
    assert_eq!(
        writer.user_permission("stranger").await?,
        RepositoryPermission::None
    );
    assert!(writer.user_permission("erruser").await.is_err());
    assert_eq!(writer.create_issue_comment(5, "hello").await?, 77);
    writer.update_issue_comment(77, "edited").await?;
    let posted = writer.post_comment(5, "posted").await?;
    assert_eq!(posted.comment_id, 77);
    assert!(writer.post_comment(5, "bad-answer").await.is_err());
    assert_eq!(writer.edit_comment(77, "re-edited").await?.comment_id, 77);
    assert!(
        writer
            .add_reaction_to_comment(5, 77, GitHubCommentKind::IssueComment, GitHubReaction::Eyes)
            .await
    );
    assert!(
        writer
            .add_reaction_to_comment(
                5,
                88,
                GitHubCommentKind::ReviewComment,
                GitHubReaction::Rocket
            )
            .await
    );
    assert!(
        writer
            .add_reaction_to_comment(5, 0, GitHubCommentKind::Review, GitHubReaction::Confused)
            .await
    );
    *state
        .fail_reactions
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(!writer.add_reaction_to_issue(5, GitHubReaction::Eyes).await);
    assert_eq!(writer.pull_request_files(5, 101).await?.len(), 101);
    assert_eq!(writer.is_repository_public().await, Some(true));
    assert_eq!(
        read_is_public(&json!({ "visibility": "internal" })),
        Some(false)
    );
    assert_eq!(read_is_public(&json!({ "private": true })), Some(false));
    assert_eq!(read_is_public(&json!({})), None);
    *state
        .repo_visibility
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Value::Null;
    assert_eq!(writer.is_repository_public().await, None);
    let review_url = writer
        .create_review_of_lines(
            5,
            "headsha",
            "Suggestions",
            &[ReviewComment {
                path: "src/a.ts".to_string(),
                line: 10,
                body: "Fix".to_string(),
            }],
        )
        .await?;
    assert!(review_url.contains("pullrequestreview-1"));
    assert_eq!(GitHubCommentKind::Review.as_str(), "Review");

    // PullRequestSync
    let sync_token = app.pull_request_sync_token("4242").await?;
    assert!(sync_token.reads_check_runs);
    let merged = app
        .pull_request_merge(&sync_token, "acme", "web", 5)
        .await?;
    assert_eq!(merged.state, PullRequestState::Merged);
    assert!(app
        .pull_request_merge(&sync_token, "acme", "web", 500)
        .await
        .is_err());

    let linked = app
        .linked_pull_request_merge("4242", "acme", "web", 5)
        .await?;
    assert!(matches!(linked, LinkedPullRequestMerge::Read(_)));
    let linked_missing = app
        .linked_pull_request_merge("4242", "acme", "web", 404)
        .await?;
    assert_eq!(linked_missing, LinkedPullRequestMerge::NotFound);
    assert!(app
        .linked_pull_request_merge("4242", "acme", "web", 500)
        .await
        .is_err());
    assert!(app
        .linked_pull_request_merge("9999", "acme", "web", 5)
        .await
        .is_err());

    let ci = app
        .check_runs_conclusion(&sync_token, "acme", "web", "fix")
        .await?;
    assert_eq!(ci.conclusion, FixPullRequestCiStatus::Green);
    let commit_ci = app
        .commit_check_runs_conclusion("4242", "acme", "web", "fix")
        .await?;
    assert_eq!(commit_ci.conclusion, FixPullRequestCiStatus::Green);

    // > MAX_CHECK_RUN_PAGES returns error
    *state
        .too_many_check_pages
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(app
        .check_runs_conclusion(&sync_token, "acme", "web", "fix")
        .await
        .is_err());
    *state
        .too_many_check_pages
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = false;

    // Fallback sync token without checks permission -> check_runs_conclusion refused
    *state
        .refuse_checks_sync
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let fallback_sync = app.pull_request_sync_token("4242").await?;
    assert!(!fallback_sync.reads_check_runs);
    assert!(app
        .check_runs_conclusion(&fallback_sync, "acme", "web", "fix")
        .await
        .is_err());
    assert!(app.pull_request_sync_token("9999").await.is_err());

    // CommitCompare
    let commit_tok = app.commit_read_token("4242").await?;
    assert!(format!("{commit_tok:?}").contains("CommitReadToken"));
    assert!(app.commit_read_token("9999").await.is_err());
    assert_eq!(
        app.compare_commits(&commit_tok, "acme", "web", "base1", "head1")
            .await?,
        CommitComparison::Answered("ahead".to_string())
    );
    assert_eq!(
        app.compare_commits(&commit_tok, "acme", "web", "base1", "unrelated")
            .await?,
        CommitComparison::Unrelated
    );
    assert!(app
        .compare_commits(&commit_tok, "acme", "web", "base1", "err")
        .await
        .is_err());
    let patches = app
        .pull_request_file_patches(&commit_tok, "acme", "web", 5)
        .await?
        .ok_or("expected patches")?;
    assert_eq!(patches.len(), 101);
    assert!(app
        .pull_request_file_patches(&commit_tok, "acme", "web", 404)
        .await?
        .is_none());
    assert!(app
        .pull_request_file_patches(&commit_tok, "acme", "web", 500)
        .await
        .is_err());

    // Uninstalled app refuses conversation_writer & sync token with InstallationNotFound
    *state
        .uninstalled
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert!(matches!(
        app.conversation_writer(repo()).await,
        Err(ReplyError::InstallationNotFound)
    ));
    assert!(matches!(
        app.pull_request_sync_token("4242").await,
        Err(GitHubAppError::InstallationNotFound)
    ));
    Ok(())
}

#[tokio::test]
async fn github_oauth_and_app_error_paths_cover_remaining_branches() -> TestResult {
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make RSA key")?;
    let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode RSA key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der.as_ref())
    );

    let review_calls = Arc::new(AtomicUsize::new(0));
    let base = serve_handler(review_calls, |calls, method, path, query, body| {
        let plain = |status: u16, text: String| {
            (
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                [("content-type", "text/plain")],
                text,
            )
                .into_response()
        };
        match (method.as_str(), path.as_str()) {
            ("POST", "/login/oauth/access_token") => match body.get("code").and_then(Value::as_str) {
                Some("err-desc") => json_resp(
                    400,
                    json!({ "error": "bad_code", "error_description": "invalid secret-123 err-desc" }),
                ),
                Some("err-only") => json_resp(200, json!({ "error": "expired_code" })),
                Some("desc-only") => json_resp(200, json!({ "error_description": "only desc" })),
                Some("empty-200") => json_resp(200, json!({})),
                Some("non-json") => plain(200, "<html>not json</html>".into()),
                Some("too-big") => plain(200, "a".repeat(4 * 1024 * 1024 + 32)),
                _ => json_resp(200, json!({ "access_token": "ghu_ok" })),
            },
            ("GET", "/user") => {
                if query.contains("err") {
                    json_resp(500, json!({ "message": "boom" }))
                } else {
                    json_resp(200, json!({ "id": 7 }))
                }
            }
            ("GET", "/user/installations") => json_resp(
                200,
                json!({
                    "installations": [
                        { "id": "42", "account": { "id": 7, "login": "ada", "type": "Bot" } }
                    ]
                }),
            ),
            ("POST", "/app/installations/4242/access_tokens") => {
                json_resp(201, json!({ "token": "ghs_tok", "expires_at": "2026-12-30T00:00:00Z" }))
            }
            ("GET", "/installation/repositories") => json_resp(200, json!({ "repositories": [] })),
            ("POST", "/repos/acme/web/pulls/10/reviews") => {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    json_resp(
                        422,
                        json!({
                            "message": "Unprocessable",
                            "errors": ["bad line", { "field": "path", "code": "invalid" }, { "message": "detail" }]
                        }),
                    )
                } else if n == 1 {
                    json_resp(200, json!({ "html_url": "https://github.com/acme/web/pull/10#review-1" }))
                } else {
                    json_resp(500, json!({}))
                }
            }
            _ => json_resp(404, json!({ "message": "Not Found" })),
        }
    })
    .await?;

    // Missing client_id / client_secret
    let missing_cid = GitHubOAuthClient::new(GitHubOAuthConfig {
        app_id: Some("10001".into()),
        client_id: None,
        client_secret: Some("secret-123".into()),
        private_key: Some(pem.clone()),
    })
    .with_api_base(&base, &base);
    assert!(matches!(
        missing_cid.list_installations_for_oauth_code("c").await,
        Err(GitHubOAuthError::BadData(_))
    ));
    let missing_secret = GitHubOAuthClient::new(GitHubOAuthConfig {
        app_id: Some("10001".into()),
        client_id: Some("cid".into()),
        client_secret: None,
        private_key: Some(pem.clone()),
    })
    .with_api_base(&base, &base);
    assert!(matches!(
        missing_secret.list_installations_for_oauth_code("c").await,
        Err(GitHubOAuthError::BadData(_))
    ));

    // OAuth error branches & redaction
    let oauth = GitHubOAuthClient::new(GitHubOAuthConfig {
        app_id: Some("10001".into()),
        client_id: Some("cid".into()),
        client_secret: Some("secret-123".into()),
        private_key: Some(pem.clone()),
    })
    .with_api_base(&base, &base);
    assert!(!oauth.mint_app_jwt()?.is_empty());
    let err_desc = oauth
        .list_installations_for_oauth_code("err-desc")
        .await
        .err()
        .ok_or("expected err-desc failure")?;
    assert!(!err_desc.to_string().contains("secret-123"));
    assert!(oauth
        .list_installations_for_oauth_code("err-only")
        .await
        .is_err());
    assert!(oauth
        .list_installations_for_oauth_code("desc-only")
        .await
        .is_err());
    assert!(oauth
        .list_installations_for_oauth_code("empty-200")
        .await
        .is_err());
    assert!(matches!(
        oauth.list_installations_for_oauth_code("non-json").await,
        Err(GitHubOAuthError::Internal(_))
    ));
    assert!(oauth
        .list_installations_for_oauth_code("too-big")
        .await
        .is_err());
    // Bot account_type returns false from administers
    assert!(oauth
        .list_installations_for_oauth_code("ok")
        .await?
        .is_empty());
    assert!(!oauth.verify_user_controls_installation("ok", "42").await?);
    assert!(!oauth.verify_user_controls_installation("ok", "999").await?);
    assert!(oauth
        .list_installation_repositories_raw("4242")
        .await?
        .is_empty());

    // GitHubApp key error formats + Debug redaction + post_pull_request_review 422 fallback & 500
    let app = GitHubApp::new("10001", pem).with_api_base(&base);
    assert!(!format!("{app:?}").contains("BEGIN PRIVATE KEY"));
    let tok = app.installation_access_token("4242", None).await?;
    assert!(!format!("{tok:?}").contains("ghs_tok"));
    let comments = vec![ReviewComment {
        path: "src/a.rs".into(),
        line: 1,
        body: "nit".into(),
    }];
    let review = PullRequestReview {
        installation_id: "4242",
        organization_name: "acme",
        repository_name: "web",
        pull_request_number: 10,
        body: "Looks good",
        comments: &comments,
    };
    let review_url = app.create_pull_request_review(&review).await?;
    assert!(review_url.contains("#review-1"));
    assert!(app.create_pull_request_review(&review).await.is_err());

    // Invalid key formats
    for bad_key in [
        "not!base64!!!",
        &STANDARD.encode([0xffu8, 0xfe, 0xfd]),
        "-----BEGIN PRIVATE KEY-----\nnot!base64\n-----END PRIVATE KEY-----",
        "-----BEGIN PRIVATE KEY-----\nYWJj\n-----END PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----\nYWJj\n-----END RSA PRIVATE KEY-----",
    ] {
        let bad_app = GitHubApp::new("10001", bad_key.to_string()).with_api_base(&base);
        assert!(matches!(bad_app.app_jwt(), Err(GitHubAppError::Key(_))));
    }

    // RepositoryPermission::as_str wire names across all variants.
    for (perm, wire) in [
        (RepositoryPermission::None, "none"),
        (RepositoryPermission::Read, "read"),
        (RepositoryPermission::Triage, "triage"),
        (RepositoryPermission::Write, "write"),
        (RepositoryPermission::Maintain, "maintain"),
        (RepositoryPermission::Admin, "admin"),
    ] {
        assert_eq!(perm.as_str(), wire);
    }

    Ok(())
}

#[tokio::test]
async fn write_check_run_exercises_token_minting_status_and_error_paths() -> TestResult {
    let mode = Arc::new(Mutex::new("ok"));
    let base = serve_handler(Arc::clone(&mode), |mode, method, path, _query, body| {
        let current = *mode.lock().unwrap_or_else(PoisonError::into_inner);
        match (method.as_str(), path.as_str()) {
            ("POST", "/app/installations/4242/access_tokens") => match current {
                "404" => json_resp(404, json!({ "message": "Not Found" })),
                "403" => json_resp(403, json!({ "message": "Forbidden" })),
                "422_then_ok" => {
                    if body.get("repositories").is_some() {
                        json_resp(422, json!({ "message": "Validation Failed" }))
                    } else {
                        json_resp(201, json!({ "token": "ghs_checks_by_id" }))
                    }
                }
                "empty_token" => json_resp(201, json!({ "token": "" })),
                "500" => json_resp(500, json!({ "message": "Server Error" })),
                _ => json_resp(201, json!({ "token": "ghs_checks_tok" })),
            },
            ("GET", "/repos/acme/web") => json_resp(200, json!({ "id": 9876 })),
            ("POST", "/repos/acme/web/check-runs") => json_resp(
                201,
                json!({ "id": 555, "html_url": "https://github.com/acme/web/runs/555" }),
            ),
            _ => json_resp(404, json!({})),
        }
    })
    .await?;

    let app = make_app(&base)?;
    let content = CheckRunContent {
        name: "OneUptime Review".to_string(),
        head_sha: "abc123".to_string(),
        conclusion: CheckRunConclusion::Success,
        title: "Looks good".to_string(),
        summary: "No regressions".to_string(),
        details_url: "https://oneuptime.test/review/1".to_string(),
        external_id: "rev-1".to_string(),
    };

    *mode.lock().unwrap_or_else(PoisonError::into_inner) = "404";
    assert!(matches!(
        app.write_check_run(repo(), None, None, &content).await,
        Err(GitHubAppError::InstallationNotFound)
    ));

    *mode.lock().unwrap_or_else(PoisonError::into_inner) = "403";
    assert_eq!(
        app.write_check_run(repo(), None, None, &content).await?,
        CheckRunWrite::PermissionMissing
    );

    *mode.lock().unwrap_or_else(PoisonError::into_inner) = "422_then_ok";
    assert!(matches!(
        app.write_check_run(repo(), None, None, &content).await?,
        CheckRunWrite::Written(w) if w.check_run_id == 555
    ));

    *mode.lock().unwrap_or_else(PoisonError::into_inner) = "empty_token";
    assert!(matches!(
        app.write_check_run(repo(), None, None, &content).await,
        Err(GitHubAppError::Failed(msg)) if msg.contains("no token")
    ));

    *mode.lock().unwrap_or_else(PoisonError::into_inner) = "500";
    assert!(matches!(
        app.write_check_run(repo(), None, None, &content).await,
        Err(GitHubAppError::Failed(msg)) if msg.contains("refused a token")
    ));

    Ok(())
}
