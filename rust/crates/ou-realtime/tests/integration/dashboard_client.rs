//! The dashboard's own live-update client against this server: Common's
//! `Tests/UI/Utils/RealtimeAgainstRustServer.test.ts`, run by jest against a server started here.
//! A member of a project, signed in, hears an incident made through the database layer over a
//! WebSocket and over long-polling, and keeps an edit of a postmortem. Skipped locally where
//! Common's packages are not installed (`npm ci` in `packages/Common`), and fails when
//! `OU_TEST_REQUIRE_SERVICES=1` asks for every service.

use axum::http::StatusCode;
use axum::routing::post;
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey, UserSessionClaims};
use ou_auth::store::{IdentityStore, InMemoryIdentityStore, UserRecord};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_db_pg::{
    find_table, InMemoryPgExecutor, InteractionProps, PgRow, PgService, PgServiceConfig,
    UserPermission, UserTenantAccessPermission,
};
use ou_realtime::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The client's suite, from Common's root.
const CLIENT_SUITE: &str = "Tests/UI/Utils/RealtimeAgainstRustServer.test.ts";

/// How long jest may take, compiling the client included.
const JEST_TIMEOUT: Duration = Duration::from_secs(900);

/// Makes an incident of `project` through the database layer, as the API makes one: its id.
async fn make_incident(service: &PgService, project: &str) -> Result<String, String> {
    let table = find_table("Incident").ok_or("Incident is a model")?;
    let row: PgRow = serde_json::from_value(json!({
        "projectId": project,
        "title": "Made for the dashboard's client",
    }))
    .map_err(|e| e.to_string())?;
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.to_string());
    let created = service
        .create(table, row, &props, Vec::new())
        .await
        .map_err(|e| e.to_string())?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "the record's id".to_string())
}

/// Locates `packages/Common`'s jest binary, skipping locally if absent and failing when
/// `require_services` (`OU_TEST_REQUIRE_SERVICES=1`) demands every dependency be present.
fn resolve_common_jest(common: &Path, require_services: bool) -> Result<Option<PathBuf>, String> {
    let jest = common.join("node_modules/.bin/jest");
    if jest.exists() {
        return Ok(Some(jest));
    }
    if require_services {
        return Err(format!(
            "Common's packages are not installed (missing {}); run `npm ci` in packages/Common, or unset {}",
            jest.display(),
            ou_testkit::REQUIRE_SERVICES_VAR
        ));
    }
    eprintln!("skipped: Common's packages are not installed (npm ci in packages/Common)");
    Ok(None)
}

#[test]
fn missing_common_packages_fail_when_services_are_required() -> TestResult {
    let root = std::env::temp_dir().join(format!("ou-realtime-jest-check-{}", Uuid::new_v4()));
    let bin_dir = root.join("node_modules/.bin");
    std::fs::create_dir_all(&bin_dir)?;

    let err = resolve_common_jest(&root, true)
        .err()
        .ok_or("expected missing jest to fail when services are required")?;
    assert!(
        err.contains(ou_testkit::REQUIRE_SERVICES_VAR),
        "error should name {}: {err}",
        ou_testkit::REQUIRE_SERVICES_VAR
    );
    assert_eq!(resolve_common_jest(&root, false)?, None);

    let fake_jest = bin_dir.join("jest");
    std::fs::write(&fake_jest, "#!/bin/sh\n")?;
    assert_eq!(resolve_common_jest(&root, true)?, Some(fake_jest));

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn the_dashboard_s_own_client_hears_what_is_made_and_keeps_its_edits() -> TestResult {
    let common = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/Common");
    let Some(jest) = resolve_common_jest(&common, ou_testkit::services_required())? else {
        return Ok(());
    };

    // A member of a project, signed in.
    let key =
        TokenSigningKey::from_encryption_secret(Some(&format!("dashboard-{}", Uuid::new_v4())));
    let identities = Arc::new(InMemoryIdentityStore::new());
    let resolver = Arc::new(InMemoryAuthResolver::new(format!(
        "unused-{}",
        Uuid::new_v4()
    )));
    let executor = Arc::new(InMemoryPgExecutor::new());
    let project = Uuid::new_v4().to_string();
    resolver.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let user = Uuid::new_v4().to_string();
    identities
        .upsert_user(UserRecord {
            id: user.clone(),
            email: format!("{user}@example.com"),
            name: "Member".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: format!("unused-{}", Uuid::new_v4()),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let session = identities.create_session(&user, true, None, None).await?;
    resolver.set_user_tenant_permissions(
        &user,
        &project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = JsonWebToken::sign_user_login_token(
        &key,
        &UserSessionClaims {
            user_id: user.clone(),
            email: format!("{user}@example.com"),
            name: "Member".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session.id,
            signed_in_at: None,
            last_active_at: None,
        },
        15 * 60,
        None,
    )?;

    // The server, its database layer telling the pages what it writes.
    let bus = RealtimeBus::in_memory();
    let config = PgServiceConfig {
        realtime_emitter: Some(Arc::new(RealtimeModelEventEmitter::new(&bus))),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(executor, config));
    let provider = Arc::new(PgRealtimeAuthProvider::new(RealtimeAuthSources {
        signing_key: key,
        identities,
        resolver,
        service: service.clone(),
    }));
    let server = RealtimeServerBuilder::new(
        provider,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus,
    )
    .start()
    .await?;
    let maker = (service.clone(), project.clone());
    let router = server.router().route(
        "/test/incidents",
        post(move || async move {
            match make_incident(&maker.0, &maker.1).await {
                Ok(id) => (StatusCode::OK, id),
                Err(why) => (StatusCode::INTERNAL_SERVER_ERROR, why),
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // The dashboard's client, told where the server is and who is signed in.
    let run = tokio::process::Command::new("node")
        .arg("--max-old-space-size=4096")
        .arg(&jest)
        .args(["--runTestsByPath", CLIENT_SUITE, "--forceExit", "--ci"])
        .current_dir(&common)
        .env("OU_RUST_REALTIME_PORT", port.to_string())
        .env("OU_RUST_REALTIME_TOKEN", &token)
        .env("OU_RUST_REALTIME_PROJECT", &project)
        .kill_on_drop(true)
        .output();
    let ran = tokio::time::timeout(JEST_TIMEOUT, run).await;
    serving.abort();
    let output = ran??;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{said}");
    assert!(said.contains("Tests:       3 passed, 3 total"), "{said}");
    Ok(())
}
