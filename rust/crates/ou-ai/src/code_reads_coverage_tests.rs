use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_telemetry::source_maps::ResolvedStackFrame;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::code_fix::pull_request_opener::CodeHosts;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockGitLabCodeTransport;

#[async_trait]
impl CodeHostTransport for MockGitLabCodeTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        let b64 = |text: &str| {
            json!({
                "encoding": "base64",
                "content": base64::engine::general_purpose::STANDARD.encode(text),
                "blob_id": "1111111111111111111111111111111111111111",
                "last_commit_id": "2222222222222222222222222222222222222222"
            })
            .to_string()
        };
        let (status, body) = if url.contains("/repository/tree") {
            let mut items: Vec<Value> = vec![
                json!({"path": "src/app.ts", "type": "blob"}),
                json!({"path": "src/empty.ts", "type": "blob"}),
                json!({"path": "src/long.ts", "type": "blob"}),
                json!({"path": "src/secrets.env", "type": "blob"}),
            ];
            for i in 0..25 {
                items.push(json!({"path": format!("src/match_file_{i:02}.ts"), "type": "blob"}));
            }
            (200, Value::Array(items).to_string())
        } else if url.contains("/repository/files/src%2Fempty.ts") {
            (200, b64(""))
        } else if url.contains("/repository/files/src%2Flong.ts") {
            let lines: Vec<String> = (1..=450)
                .map(|i| format!("export const line_{i} = {i};"))
                .collect();
            (200, b64(&lines.join("\n")))
        } else if url.contains("/repository/files/src%2Fsecrets.env") {
            (
                200,
                b64("DB_HOST=db.internal\nGITHUB_TOKEN=ghp_1234567890abcdefghijklmnopqrstuvwxyz1234\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAnFakeKeyMaterialLineOne1234567890\nMIIEowIBAAKCAQEAnFakeKeyMaterialLineTwo1234567890\n-----END RSA PRIVATE KEY-----\nPORT=5432\n"),
            )
        } else if url.contains("/repository/files/src%2Fapp.ts") {
            (
                200,
                b64("export function run() {\n  throw new Error('boom');\n}\n"),
            )
        } else {
            (404, json!({"message": "404 File Not Found"}).to_string())
        };
        Ok(CodeHostHttpResponse::new(status, body, BTreeMap::new()))
    }
}

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn user_props(project_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_code_reads_helpers_cover_errors_frames_lists_and_range_caps() {
    assert!(is_code_read_tool(FIND_CODE_FOR_EXCEPTION));
    assert!(is_code_read_tool(SEARCH_CODE));
    assert!(is_code_read_tool(READ_CODE_FILE));
    assert!(!is_code_read_tool("query_logs"));

    let out = CodeReadOutput {
        result: Serialized {
            text: "ok".to_string(),
            row_count: 1,
            redaction_count: 0,
            is_truncated: false,
        },
        label: "lbl".into(),
        citation_page: Some("Exceptions"),
        file: None,
    }
    .into_outcome();
    assert!(out.success);
    assert_eq!(out.row_count, Some(1));

    assert_eq!(CodeReadError::bad_data("bad").to_string(), "bad");
    assert!(CodeReadError::from(DbError::NotFound("gone".into()))
        .to_string()
        .contains("gone"));

    assert_eq!(english_list(&[]), "");
    assert_eq!(english_list(&["a".to_string()]), "a");
    assert_eq!(
        english_list(&["a".to_string(), "b".to_string(), "c".to_string()]),
        "a, b and c"
    );

    // >20 line runs triggers "N more runs of lines"
    let runs: Vec<LineRange> = (1..=22)
        .map(|i| LineRange {
            first: i * 2,
            last: i * 2,
        })
        .collect();
    assert!(describe_line_ranges(&runs).contains("2 more runs of lines"));
    assert!(describe_values_hidden(&[], &[]).is_none());

    // 2 plain git repositories plural branch
    let plain_repo = |name: &str| CodeToolRepository {
        id: Uuid::new_v4(),
        name: Some(name.to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some(name.to_string()),
        hosted_at: crate::change_code::CodeRepositoryType::Git,
        repository_url: None,
        main_branch_name: None,
        description: None,
        github_app_installation_id: None,
    };
    assert!(
        describe_plain_git_repositories(&[plain_repo("a"), plain_repo("b")])
            .contains("are plain Git repositories")
    );

    // frame_row: resolved & openable vs unresolved
    let resolved = ResolvedStackFrame {
        file_name: "dist/app.min.js".to_string(),
        line_number: 1,
        column_number: Some(10),
        function_name: "a".to_string(),
        in_app: true,
        resolved: true,
        original_file_name: Some("src/app.ts".to_string()),
        original_line_number: Some(42),
        original_column_number: Some(4),
        original_function_name: Some("charge".to_string()),
        source_code_snippet: None,
    };
    let (row, openable) = frame_row(&resolved, &["src/app.ts".to_string()]);
    assert!(openable);
    assert!(row
        .iter()
        .any(|(k, v)| *k == "sourceMapResolved" && *v == json!(true)));
}

#[tokio::test]
async fn code_reads_run_search_read_and_find_exception_cover_all_branches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "code-reads-cov-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let readers = Arc::new(
        RepositoryReaders::new(Arc::clone(&service)).with_code_hosts(CodeHosts::new(
            Arc::clone(&service),
            Arc::new(MockGitLabCodeTransport),
        )),
    );

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CodeReadsProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("codereads-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let owner = user_props(project_id, &["ProjectOwner"]);

    // Non-code tool returns None
    assert!(run(
        Some(Arc::clone(&readers)),
        project_id,
        &owner,
        "other_tool",
        &Map::new()
    )
    .await
    .is_none());

    // No repos yet: search_code returns helpful error; missing query / missing filePath / missing exceptionId
    assert!(
        search_code(&service, &readers, project_id, &owner, &Map::new())
            .await
            .is_err()
    );
    assert!(search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "app"}))
    )
    .await
    .is_err());
    assert!(
        read_code_file(&service, &readers, project_id, &owner, &Map::new())
            .await
            .is_err()
    );
    assert!(
        find_code_for_exception(&service, &readers, project_id, &owner, &Map::new())
            .await
            .is_err()
    );
    assert!(find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": "not-a-uuid"}))
    )
    .await
    .is_err());

    // Plain Git repository only -> specific plain-git error message (with & without repositoryId)
    let plain_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'plain-git', 'plain-git', 'Git', 'acme', 'plain', 'main')"#,
    )
    .bind(plain_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let plain_err = search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "app"})),
    )
    .await
    .err()
    .ok_or("expected plain git error")?;
    assert!(plain_err.to_string().contains("plain Git"));
    let plain_id_err = search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "app", "repositoryId": plain_id.to_string()})),
    )
    .await
    .err()
    .ok_or("expected plain git by id error")?;
    assert!(plain_id_err.to_string().contains("cannot read the code"));

    // Seed a GitLab connection + readable repository
    let conn_id = Uuid::new_v4();
    let conn_table = find_table("CodeRepositoryConnection").ok_or("missing table")?;
    service
        .create(
            conn_table,
            map_of(json!({
                "_id": conn_id.to_string(),
                "projectId": project_id.to_string(),
                "provider": "GitLab",
                "hostUrl": "https://gitlab.example.test",
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": "glpat-test", "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           ) VALUES ($1, 1, $2, 'checkout', 'checkout', 'GitLab', 'acme', 'checkout', 'main', $3, 'https://gitlab.example.test/acme/checkout', '101')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    // search_code: no match, truncated match, unknown repositoryId
    let none_found = search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "nonexistent_xyz"})),
    )
    .await?;
    assert!(none_found.result.text.contains("no file paths"));

    let trunc = search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "match_file", "limit": 5})),
    )
    .await?;
    assert!(trunc.result.is_truncated);
    assert_eq!(trunc.result.row_count, 5);

    assert!(search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "app", "repositoryId": Uuid::new_v4().to_string()}))
    )
    .await
    .is_err());

    // read_code_file: empty file, missing file, long file (>400 lines truncation & aroundLine), secrets redaction
    let empty_out = read_code_file(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"filePath": "src/empty.ts"})),
    )
    .await?;
    assert!(empty_out.result.text.contains("empty"));

    assert!(read_code_file(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"filePath": "src/does_not_exist.ts"}))
    )
    .await
    .is_err());

    let long_trunc = read_code_file(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"filePath": "src/long.ts", "branchName": "refs/heads/main"})),
    )
    .await?;
    assert!(long_trunc.result.is_truncated);
    assert!(long_trunc.result.text.contains("startLine="));

    let around_out = read_code_file(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"filePath": "src/long.ts", "aroundLine": 200})),
    )
    .await?;
    assert!(around_out.result.text.contains("showing lines 140-260"));

    let secret_out = run(
        Some(Arc::clone(&readers)),
        project_id,
        &owner,
        READ_CODE_FILE,
        &map_of(json!({"filePath": "src/secrets.env"})),
    )
    .await
    .ok_or("expected Some")??;
    assert!(secret_out.success);
    assert!(secret_out.text.contains("hidden from you"));

    // find_code_for_exception: no stack trace, raw unparseable trace, and parsed trace matching src/app.ts
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let exc_empty = Uuid::new_v4();
    let exc_raw = Uuid::new_v4();
    let exc_match = Uuid::new_v4();
    for (eid, fp, trace) in [
        (exc_empty, "fp-empty", ""),
        (exc_raw, "fp-raw", "just some unparseable text"),
        (
            exc_match,
            "fp-match",
            "Error: boom\n    at run (/app/src/app.ts:2:9)",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "version", "projectId", "primaryEntityId", "exceptionType",
                   "message", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, 1, $2, $3, 'Error', 'boom', $4, $5, 3, NOW(), NOW())"#,
        )
        .bind(eid)
        .bind(project_id)
        .bind(svc_id)
        .bind(trace)
        .bind(fp)
        .execute(&pool)
        .await?;
    }

    let out_empty = find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": exc_empty.to_string()})),
    )
    .await?;
    assert!(out_empty.result.text.contains("no stack trace"));

    let out_raw = find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": exc_raw.to_string()})),
    )
    .await?;
    assert!(out_raw.result.text.contains("could not be parsed"));

    let out_match = run(
        Some(Arc::clone(&readers)),
        project_id,
        &owner,
        FIND_CODE_FOR_EXCEPTION,
        &map_of(json!({"exceptionId": exc_match.to_string()})),
    )
    .await
    .ok_or("expected Some")??;
    assert!(out_match.text.contains("openableWithReadCodeFile"));
    assert!(out_match.text.contains("src/app.ts"));

    // Exercise find_code_for_exception validation errors, library-only stack trace (app_frames == 0),
    // and non-tree runtime path (openable == 0)!
    assert!(
        find_code_for_exception(&service, &readers, project_id, &owner, &Map::new())
            .await
            .is_err()
    );
    assert!(find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": "not-a-uuid"}))
    )
    .await
    .is_err());
    let exc_lib = Uuid::new_v4();
    let exc_miss_path = Uuid::new_v4();
    for (eid, fp, trace) in [
        (
            exc_lib,
            "fp-lib-only",
            "Error: middleware\n    at next (/app/node_modules/express/lib/router/index.js:284:10)",
        ),
        (
            exc_miss_path,
            "fp-miss-path",
            "Error: missing\n    at unknownFn (/app/src/does_not_exist_in_tree.ts:12:3)",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "version", "projectId", "primaryEntityId", "exceptionType",
                   "message", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, 1, $2, $3, 'Error', 'boom', $4, $5, 2, NOW(), NOW())"#,
        )
        .bind(eid)
        .bind(project_id)
        .bind(svc_id)
        .bind(trace)
        .bind(fp)
        .execute(&pool)
        .await?;
    }
    let out_lib = find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": exc_lib.to_string()})),
    )
    .await?;
    assert!(out_lib.result.text.contains("NOT application code"));
    let out_miss = find_code_for_exception(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"exceptionId": exc_miss_path.to_string()})),
    )
    .await?;
    assert!(out_miss.result.text.contains("raw runtime paths"));

    // Multiple readable repositories without repositoryId -> helpful refusal
    let repo2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           ) VALUES ($1, 1, $2, 'billing', 'billing', 'GitLab', 'acme', 'billing', 'main', $3, 'https://gitlab.example.test/acme/billing', '102')"#,
    )
    .bind(repo2_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;
    let multi_err = search_code(
        &service,
        &readers,
        project_id,
        &owner,
        &map_of(json!({"query": "app"})),
    )
    .await
    .err()
    .ok_or("expected multiple repos error")?;
    assert!(multi_err.to_string().contains("several repositories"));

    Ok(())
}
