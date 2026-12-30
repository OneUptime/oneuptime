use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct MockWebhookCodeHostTransport {
    mr_state: &'static str,
    is_fork: bool,
    access_level: i64,
}

#[async_trait]
impl CodeHostTransport for MockWebhookCodeHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        let body = if url.contains("/members/all") {
            json!([{"username": "alice", "access_level": self.access_level}])
        } else if url.contains("/merge_requests/") && url.contains("/notes") {
            json!({"id": 701, "body": "ok"})
        } else if url.contains("/issues/") && url.contains("/notes") {
            json!({"id": 702, "body": "ok"})
        } else if url.contains("/merge_requests/") {
            json!({
                "iid": 10,
                "title": "Fix checkout",
                "state": self.mr_state,
                "web_url": "https://gitlab.example.test/acme/api/-/merge_requests/10",
                "source_branch": "fix-1",
                "target_branch": "main",
                "source_project_id": if self.is_fork { 999 } else { 42 },
                "target_project_id": 42,
                "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": {"username": "alice"}
            })
        } else if url.contains("/collaborators/") && url.contains("/permission") {
            json!({"permission": "write"})
        } else if url.contains("/pulls/") {
            json!({
                "number": 5,
                "title": "Forgejo PR",
                "state": self.mr_state,
                "html_url": "https://code.example.test/acme/api/pulls/5",
                "head": {"ref": "fix-fg", "sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "repo": {"full_name": if self.is_fork { "other/api" } else { "acme/api" }}},
                "base": {"ref": "main", "repo": {"full_name": "acme/api"}},
                "user": {"login": "alice"}
            })
        } else if url.contains("/comments") {
            json!({"id": 801, "html_url": "https://code.example.test/acme/api/issues/5#comment-801"})
        } else {
            json!({})
        };
        Ok(CodeHostHttpResponse::new(
            200,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn code_host_webhooks_cover_gitlab_and_forgejo_commands_refusals_and_pr_events() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wh-codehost-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let gl_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'WHProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("wh-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let conn_table = find_table("CodeRepositoryConnection").ok_or("no conn table")?;
    for (cid, prov, host, tok) in [
        (gl_conn, "GitLab", "https://gitlab.example.test", "glpat-wh"),
        (fg_conn, "Forgejo", "https://code.example.test", "fg-wh"),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "provider": prov,
                "hostUrl": host,
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": tok, "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId",
               "isGitHubCommandsEnabled"
           ) VALUES
           ($1, 1, $3, 'gl', 'gl', 'GitLab', 'acme', 'api', 'main', $4, 'https://gitlab.example.test/acme/api', '42', TRUE),
           ($2, 1, $3, 'fg', 'fg', 'Forgejo', 'acme', 'api', 'main', $5, 'https://code.example.test/acme/api', NULL, TRUE)"#,
    )
    .bind(gl_repo)
    .bind(fg_repo)
    .bind(project_id)
    .bind(gl_conn)
    .bind(fg_conn)
    .execute(&pool)
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(256));
    let make_wh = |mr_state: &'static str, is_fork: bool, access_level: i64| {
        CodeWebhooks::new(
            pool.clone(),
            Arc::clone(&db),
            cache.clone(),
            "https://dash.example.com",
        )
        .with_code_hosts(CodeHosts::new(
            Arc::clone(&db),
            Arc::new(MockWebhookCodeHostTransport {
                mr_state,
                is_fork,
                access_level,
            }),
        ))
    };

    let gl_note_payload = |note: &str, noteable_type: &str, author: &str| {
        json!({
            "object_kind": "note",
            "user": {"username": author},
            "object_attributes": {
                "id": 99,
                "note": note,
                "noteable_type": noteable_type,
                "url": "https://gitlab.example.test/acme/api/-/merge_requests/10#note_99"
            },
            "merge_request": {
                "iid": 10,
                "title": "Fix checkout",
                "url": "https://gitlab.example.test/acme/api/-/merge_requests/10"
            },
            "issue": {
                "iid": 3,
                "title": "Bug report",
                "url": "https://gitlab.example.test/acme/api/-/issues/3"
            }
        })
    };

    // 1. Unknown repository -> not handled
    let wh_open = make_wh("opened", false, 30);
    let out_missing = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: Uuid::new_v4(),
            event: "Note Hook",
            delivery_id: Some("d-0"),
            payload: &gl_note_payload("@oneuptime help", "MergeRequest", "alice"),
        })
        .await?;
    assert!(!out_missing.handled);

    // 2. GitLab commands: help, cancel, implement (issue), review (open MR), closed MR refusal, fork revise refusal, Code product off refusal, unauthorized user!
    for (note, kind, delivery_id) in [
        ("@oneuptime help", "MergeRequest", "d-help"),
        ("@oneuptime cancel", "MergeRequest", "d-cancel"),
        ("@oneuptime implement fix null check", "Issue", "d-impl"),
        ("@oneuptime review", "MergeRequest", "d-rev"),
    ] {
        let out = wh_open
            .handle_code_host_event(CodeHostDelivery {
                provider: CodeHostProvider::GitLab,
                repository_id: gl_repo,
                event: "Note Hook",
                delivery_id: Some(delivery_id),
                payload: &gl_note_payload(note, kind, "alice"),
            })
            .await?;
        assert!(out.handled, "expected handled for {note}: {out:?}");
    }

    // Closed MR refusal
    let wh_closed = make_wh("closed", false, 30);
    let out_closed = wh_closed
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("d-closed"),
            payload: &gl_note_payload("@oneuptime review", "MergeRequest", "alice"),
        })
        .await?;
    assert_eq!(out_closed.outcome, "pull-request-not-open");

    // Fork revise refusal
    let wh_fork = make_wh("opened", true, 30);
    let out_fork = wh_fork
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("d-fork"),
            payload: &gl_note_payload("@oneuptime revise fix style", "MergeRequest", "alice"),
        })
        .await?;
    assert_eq!(out_fork.outcome, "pull-request-from-fork");

    // Code product switched off -> refused
    let wh_off = make_wh("opened", false, 30).with_server_products(ServerProducts::new(
        Arc::clone(&db),
        "alerts",
        false,
    ));
    let out_off = wh_off
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("d-off"),
            payload: &gl_note_payload("@oneuptime review", "MergeRequest", "alice"),
        })
        .await?;
    assert_eq!(out_off.outcome, "refused");

    // GitLab Merge Request Hook (closed / merged / update)
    for (action, state) in [
        ("merge", "merged"),
        ("close", "closed"),
        ("update", "opened"),
    ] {
        let _ = wh_open
            .handle_code_host_event(CodeHostDelivery {
                provider: CodeHostProvider::GitLab,
                repository_id: gl_repo,
                event: "Merge Request Hook",
                delivery_id: None,
                payload: &json!({
                    "object_kind": "merge_request",
                    "object_attributes": {
                        "iid": 10,
                        "action": action,
                        "state": state,
                        "merge_commit_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "last_commit": {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
                    }
                }),
            })
            .await?;
    }

    // Forgejo comment + pull_request events
    let fg_comment = json!({
        "action": "created",
        "sender": {"login": "alice"},
        "comment": {"id": 55, "body": "@oneuptime help", "html_url": "https://code.example.test/acme/api/issues/5#issuecomment-55"},
        "issue": {"number": 5, "title": "Forgejo PR", "pull_request": {}, "html_url": "https://code.example.test/acme/api/pulls/5"}
    });
    let out_fg = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::Forgejo,
            repository_id: fg_repo,
            event: "issue_comment",
            delivery_id: Some("fg-1"),
            payload: &fg_comment,
        })
        .await?;
    assert!(out_fg.handled);

    // #21722: Close -> Reopen -> Merge on a tracked AI fix merge request (GitLab) updates the row
    // back to open with nextSyncAt set and then records merged + mergeCommitSha + mergedAt.
    let pr301 = Uuid::new_v4();
    let pr302 = Uuid::new_v4();
    for (id, num, state) in [(pr301, 301i32, "open"), (pr302, 302i32, "closed")] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId", "pullRequestId",
                   "pullRequestNumber", "pullRequestUrl", "pullRequestState", "title",
                   "headRefName", "baseRefName", "repoOrganizationName", "repoName"
               ) VALUES ($1, 1, $2, $3, $4, $4, $5, $6, 'Fix bug', $7, 'main', 'acme', 'api')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(gl_repo)
        .bind(num)
        .bind(format!(
            "https://gitlab.example.test/acme/api/-/merge_requests/{num}"
        ))
        .bind(state)
        .bind(format!("oneuptime-fix-{num}"))
        .execute(&pool)
        .await?;
    }

    // 1. Close MR 301 -> row transitions to closed.
    let close_out = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Merge Request Hook",
            delivery_id: Some("mr-301-close"),
            payload: &json!({
                "object_kind": "merge_request",
                "object_attributes": {
                    "iid": 301,
                    "action": "close",
                    "state": "closed",
                    "last_commit": {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
                }
            }),
        })
        .await?;
    assert!(close_out.handled, "{close_out:?}");
    let (st_closed,): (String,) = sqlx::query_as(
        r#"SELECT "pullRequestState" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr301)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_closed, "closed");

    // 2. Reopen MR 301 -> row returns to open and nextSyncAt is scheduled.
    let reopen_out = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Merge Request Hook",
            delivery_id: Some("mr-301-reopen"),
            payload: &json!({
                "object_kind": "merge_request",
                "object_attributes": {
                    "iid": 301,
                    "action": "reopen",
                    "state": "opened",
                    "last_commit": {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
                }
            }),
        })
        .await?;
    assert!(reopen_out.handled, "{reopen_out:?}");
    let (st_reopened, has_next_sync): (String, bool) = sqlx::query_as(
        r#"SELECT "pullRequestState", "nextSyncAt" IS NOT NULL FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr301)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_reopened, "open");
    assert!(has_next_sync, "reopened PR should schedule nextSyncAt");

    // 3. Merge MR 301 -> row becomes merged with mergeCommitSha & mergedAt.
    let merge_sha = "cccccccccccccccccccccccccccccccccccccccc";
    let merge_out = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Merge Request Hook",
            delivery_id: Some("mr-301-merge"),
            payload: &json!({
                "object_kind": "merge_request",
                "object_attributes": {
                    "iid": 301,
                    "action": "merge",
                    "state": "merged",
                    "merge_commit_sha": merge_sha,
                    "last_commit": {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
                }
            }),
        })
        .await?;
    assert!(merge_out.handled, "{merge_out:?}");
    let (st_merged, sha_merged, has_merged_at): (String, Option<String>, bool) = sqlx::query_as(
        r#"SELECT "pullRequestState", "mergeCommitSha", "mergedAt" IS NOT NULL FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr301)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_merged, "merged");
    assert_eq!(sha_merged.as_deref(), Some(merge_sha));
    assert!(has_merged_at);

    // 4. Merge MR 302 directly from closed state (missed reopen event) -> still records merged.
    let merge_closed_out = wh_open
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Merge Request Hook",
            delivery_id: Some("mr-302-merge"),
            payload: &json!({
                "object_kind": "merge_request",
                "object_attributes": {
                    "iid": 302,
                    "action": "merge",
                    "state": "merged",
                    "merge_commit_sha": merge_sha,
                    "last_commit": {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
                }
            }),
        })
        .await?;
    assert!(merge_closed_out.handled, "{merge_closed_out:?}");
    let (st_302,): (String,) = sqlx::query_as(
        r#"SELECT "pullRequestState" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr302)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_302, "merged");

    Ok(())
}
