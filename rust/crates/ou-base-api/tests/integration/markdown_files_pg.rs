//! Live PostgreSQL tests for [`PgMarkdownFilesResolver`] and
//! `GET /api/<model>/:id/markdown-files`.

use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;

use axum::body::Body;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, MarkdownFilesResolver, PgAuthResolver, PgAuthSettings,
    PgMarkdownFilesResolver,
};
use ou_db_pg::{InteractionProps, PgServiceConfig, SqlxPgExecutor};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const SIGNING_KEY: &str = concat!("markdown-", "files-", "signing-", "test-key");

fn minimal_png() -> Vec<u8> {
    let mut bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend_from_slice(b"test-png-payload");
    bytes
}

fn minimal_jpeg() -> Vec<u8> {
    vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F']
}

async fn insert_project(pool: &PgPool, id: Uuid, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{id}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_file(
    pool: &PgPool,
    project_id: Uuid,
    token: &str,
    name: &str,
    file_type: &str,
    bytes: &[u8],
    deleted: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "File" (
            "_id", "version", "file", "name", "fileType", "slug",
            "isPublic", "imageAccessToken", "projectId", "deletedAt"
        )
        VALUES (
            $1, 1, $2, $3, $4, $5,
            false, $6, $7, CASE WHEN $8 THEN NOW() ELSE NULL END
        )
        "#,
    )
    .bind(id)
    .bind(bytes)
    .bind(name)
    .bind(file_type)
    .bind(format!("file-{id}"))
    .bind(token)
    .bind(project_id)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn pg_markdown_files_resolver_enforces_tenant_isolation_magic_bytes_and_limits() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    insert_project(&pool, project_a, "Project A").await?;
    insert_project(&pool, project_b, "Project B").await?;

    let png_bytes = minimal_png();
    let jpg_bytes = minimal_jpeg();

    insert_file(
        &pool,
        project_a,
        "aa0001",
        "diagram.png",
        "image/png",
        &png_bytes,
        false,
    )
    .await?;
    insert_file(
        &pool,
        project_a,
        "aa0002",
        "photo.jpg",
        "image/jpg",
        &jpg_bytes,
        false,
    )
    .await?;
    // SVG is never handed out (can carry script).
    insert_file(
        &pool,
        project_a,
        "aa0003",
        "vector.svg",
        "image/svg+xml",
        b"<svg><script>alert(1)</script></svg>",
        false,
    )
    .await?;
    // Spoofed HTML stored as image/png fails magic-byte verification.
    insert_file(
        &pool,
        project_a,
        "aa0004",
        "spoof.png",
        "image/png",
        b"<!DOCTYPE html><html></html>",
        false,
    )
    .await?;
    // Soft-deleted file is left out.
    insert_file(
        &pool,
        project_a,
        "aa0005",
        "deleted.png",
        "image/png",
        &png_bytes,
        true,
    )
    .await?;
    // File belonging to another project is strictly isolated.
    insert_file(
        &pool,
        project_b,
        "bb0001",
        "other-tenant.png",
        "image/png",
        &png_bytes,
        false,
    )
    .await?;

    let resolver = PgMarkdownFilesResolver::new(pool.clone());
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_a.to_string());

    let tokens: Vec<String> = [
        "aa0001", "aa0002", "aa0003", "aa0004", "aa0005", "bb0001", "not-hex!", "deadbeef",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let (files, left_out) = resolver.resolve_tokens(&tokens, &props).await?;
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].token, "aa0001");
    assert_eq!(files[0].name, "diagram.png");
    assert_eq!(files[0].content_type, "image/png");
    assert_eq!(files[0].data_base64, BASE64_STD.encode(&png_bytes));

    assert_eq!(files[1].token, "aa0002");
    assert_eq!(files[1].name, "photo.jpg");
    assert_eq!(files[1].content_type, "image/jpeg");
    assert_eq!(files[1].data_base64, BASE64_STD.encode(&jpg_bytes));

    assert_eq!(
        left_out,
        vec![
            "aa0003".to_string(),
            "aa0004".to_string(),
            "aa0005".to_string(),
            "bb0001".to_string(),
            "not-hex!".to_string(),
            "deadbeef".to_string(),
        ]
    );

    // Without a project ID, nothing is handed out.
    let (none_files, all_left_out) = resolver
        .resolve_tokens(&["aa0001".to_string()], &InteractionProps::root())
        .await?;
    assert!(none_files.is_empty());
    assert_eq!(all_left_out, vec!["aa0001".to_string()]);

    // Enforces count, per-file size, total size, and reference caps.
    let capped =
        PgMarkdownFilesResolver::new(pool).with_limits(png_bytes.len(), png_bytes.len(), 1, 2);
    let (capped_files, capped_left) = capped
        .resolve_tokens(
            &[
                "aa0001".to_string(),
                "aa0002".to_string(),
                "aa0003".to_string(),
            ],
            &props,
        )
        .await?;
    assert_eq!(capped_files.len(), 1);
    assert_eq!(capped_files[0].token, "aa0001");
    assert_eq!(
        capped_left,
        vec!["aa0002".to_string(), "aa0003".to_string()]
    );

    Ok(())
}

#[tokio::test]
async fn base_api_markdown_files_route_serves_real_pg_images_scoped_to_record_project() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    insert_project(&pool, project_a, "Project A").await?;
    insert_project(&pool, project_b, "Project B").await?;

    let user_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isBlocked", "isEmailVerified") VALUES ($1, 1, 'admin@example.com', 'Admin', 'admin-slug', true, false, true)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt") VALUES ($1, 1, $2, 'tok-refresh-hash', NOW() + INTERVAL '1 day')"#,
    )
    .bind(session_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let png_bytes = minimal_png();
    insert_file(
        &pool,
        project_a,
        "cafe0001",
        "inline.png",
        "image/png",
        &png_bytes,
        false,
    )
    .await?;
    insert_file(
        &pool,
        project_b,
        "cafe0002",
        "foreign.png",
        "image/png",
        &png_bytes,
        false,
    )
    .await?;

    let template_id = Uuid::new_v4();
    let markdown =
        "![ok](/file/image/access-token/cafe0001) ![foreign](/file/image/access-token/cafe0002)";
    sqlx::query(
        r#"
        INSERT INTO "IncidentNoteTemplate" (
            "_id", "version", "projectId", "note", "templateName", "templateDescription"
        )
        VALUES ($1, 1, $2, $3, 'Runbook note', 'Template description')
        "#,
    )
    .bind(template_id)
    .bind(project_a)
    .bind(markdown)
    .execute(&pool)
    .await?;

    let settings = PgAuthSettings {
        encryption_secret: Some(SIGNING_KEY.to_string()),
        previous_encryption_secret: None,
        billing_enabled: false,
        subscription_plans: Vec::new(),
        mcp_oauth_enabled: false,
        enterprise_edition: false,
    };
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            SIGNING_KEY.to_string(),
        )),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: Some(Arc::new(PgMarkdownFilesResolver::new(pool))),
        mount_prefix: "/api".to_string(),
    });

    let now = chrono::Utc::now().timestamp();
    let token = sign_session_token(
        SIGNING_KEY,
        &SessionTokenFields {
            user_id: user_id.to_string(),
            email: "admin@example.com".to_string(),
            name: "Admin".to_string(),
            timezone: None,
            is_master_admin: true,
            is_global_login: true,
            session_id: session_id.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        now - 60,
        900,
    );

    // Master admin without tenantid header: record's own projectId still scopes file lookup!
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/incident-note-template/{template_id}/markdown-files"
        ))
        .header("cookie", format!("user-token={token}"))
        .body(Body::empty())?;
    let response = app.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(body["files"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["files"][0]["token"], "cafe0001");
    assert_eq!(body["files"][0]["name"], "inline.png");
    assert_eq!(body["files"][0]["contentType"], "image/png");
    assert_eq!(
        body["files"][0]["dataBase64"],
        BASE64_STD.encode(&png_bytes)
    );
    assert_eq!(body["leftOut"], serde_json::json!(["cafe0002"]));

    Ok(())
}
