//! Integration tests for team invitation rate limits (`#14689`):
//! - `TeamMemberHooks::on_before_create` counts pending invitations per project (429) and
//!   globally across all projects (503, `INVITATION_NOT_NOW_MESSAGE`) without leaving orphan
//!   `User` rows behind on refusal.
//! - Duplicate invites and already-accepted members do not burn invitation allowance.
//! - `POST /api/team-member/{id}/resend-invitation` enforces the same per-project (429 +
//!   `Retry-After`) and global (503) invitation counters.
//! - On OneUptime Cloud an invitation makes no account that a sign-up would be refused.

use super::account_emails_pg::mail_service;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::message_limits::{
    invitation_refusal, MessageLimitConfig, MessageLimits, INVITATION_NOT_NOW_MESSAGE,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    find_table, CreateBy, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::hooks::TeamMemberHooks;
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, InMemoryCoreStore, ProjectRecord,
    ProjectStore as _, TeamMemberRecord, UserRecord, UserStore as _,
};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use ou_security::{ClientIpResolver, InMemoryRateLimitStore, ManualClock};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn seed_project_and_teams(pool: &PgPool, team_count: usize) -> TestResult<(Uuid, Vec<Uuid>)> {
    let project_id = Uuid::new_v4();
    let slug = format!("inv-proj-{}", &project_id.simple().to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Invite Limit Co', $2, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(&slug)
    .execute(pool)
    .await?;

    let mut team_ids = Vec::with_capacity(team_count);
    for idx in 0..team_count {
        let team_id = Uuid::new_v4();
        let tslug = format!("team-{idx}-{}", &team_id.simple().to_string()[..8]);
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, now(), now())"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("Team {idx}"))
        .bind(&tslug)
        .execute(pool)
        .await?;
        team_ids.push(team_id);
    }
    Ok((project_id, team_ids))
}

#[tokio::test]
async fn team_member_create_enforces_per_project_and_global_invitation_limits() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let rl_store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let limits = Arc::new(MessageLimits::new(
        rl_store,
        MessageLimitConfig {
            invitations_per_address_in_project: 2,
            invitations_per_address: 3,
            ..MessageLimitConfig::default()
        },
        ClientIpResolver::default(),
    ));

    let mut registry = PgHookRegistry::new();
    registry.register(
        "TeamMember",
        Arc::new(
            TeamMemberHooks::with_billing_enabled(false)
                .with_message_limits(Arc::clone(&limits))
                // One that is not sent is not counted.
                .with_mail_service(mail_service().0),
        ),
    )?;
    let cfg = PgServiceConfig {
        hooks: registry,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let tm_table = find_table("TeamMember").ok_or("TeamMember table missing")?;

    let (proj_a, teams_a) = seed_project_and_teams(&pool, 4).await?;
    let (proj_b, teams_b) = seed_project_and_teams(&pool, 2).await?;

    let invite = |project_id: Uuid, team_id: Uuid, email: &str| {
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("teamId".to_string(), json!(team_id.to_string()));
        let mut create_by = CreateBy::new(data, InteractionProps::root());
        create_by
            .misc_data_props
            .insert("email".to_string(), json!(email));
        create_by
    };

    // 1. Two pending invitations to ada@example.com in Project A succeed.
    service
        .create_with(tm_table, invite(proj_a, teams_a[0], "ada@example.com"))
        .await?;
    service
        .create_with(tm_table, invite(proj_a, teams_a[1], "ada+tag@example.com"))
        .await?;

    // 2. Duplicate invite to the same team fails as BadData, says how to send the first one again,
    //    and does NOT consume the cap.
    let dup_err = service
        .create_with(tm_table, invite(proj_a, teams_a[0], "ada@example.com"))
        .await
        .err()
        .ok_or("expected duplicate error")?;
    assert_eq!(
        dup_err,
        DbError::BadData(
            "This person has already been invited to this team, or is a member of it. If they have not joined yet, use Resend Invitation on their row to send their invitation email again."
                .to_string()
        )
    );

    // 3. Third pending invite to ada@example.com in Project A hits the per-project cap (429).
    let per_proj_err = service
        .create_with(tm_table, invite(proj_a, teams_a[2], "ada@example.com"))
        .await
        .err()
        .ok_or("expected per-project rate limit")?;
    match per_proj_err {
        // With the time after which it can be sent, which the API answers in `Retry-After`.
        DbError::TooManyRequestsWithRetryAfter {
            message,
            retry_after_secs,
        } => {
            assert_eq!(message, invitation_refusal("ada@example.com"));
            assert!((1..=3600).contains(&retry_after_secs), "{retry_after_secs}");
        }
        other => return Err(format!("expected TooManyRequests, got {other:?}").into()),
    }

    // 4. Project B invites ada@example.com once (global count reaches 3), then a second
    //    invite in Project B hits the global cap (503, naming no other project).
    service
        .create_with(tm_table, invite(proj_b, teams_b[0], "ada@example.com"))
        .await?;
    let global_err = service
        .create_with(tm_table, invite(proj_b, teams_b[1], "ada@example.com"))
        .await
        .err()
        .ok_or("expected global invitation cap")?;
    match global_err {
        DbError::ServiceUnavailable(msg) => {
            assert_eq!(msg, INVITATION_NOT_NOW_MESSAGE);
        }
        other => return Err(format!("expected ServiceUnavailable, got {other:?}").into()),
    }

    // 5. A refused invite to a brand-new address leaves NO orphan User row behind.
    let tight_limits = Arc::new(MessageLimits::new(
        Arc::new(InMemoryRateLimitStore::new()),
        MessageLimitConfig {
            invitations_per_address_in_project: 1,
            invitations_per_address: 5,
            ..MessageLimitConfig::default()
        },
        ClientIpResolver::default(),
    ));
    let _ = tight_limits
        .assert_project_may_invite(&proj_a.to_string(), "orphan@example.com")
        .await?;
    let mut reg2 = PgHookRegistry::new();
    reg2.register(
        "TeamMember",
        Arc::new(TeamMemberHooks::with_billing_enabled(false).with_message_limits(tight_limits)),
    )?;
    let svc2 = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reg2,
            ..PgServiceConfig::default()
        },
    );
    let refused = svc2
        .create_with(tm_table, invite(proj_a, teams_a[3], "orphan@example.com"))
        .await;
    assert!(matches!(
        refused,
        Err(DbError::TooManyRequestsWithRetryAfter { .. })
    ));
    let user_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "email" = $1"#)
        .bind("orphan@example.com")
        .fetch_one(&pool)
        .await?;
    assert_eq!(user_count, 0, "refused invitation must not create User row");

    Ok(())
}

/// An invitation makes the account of an address that has none. OneUptime Cloud makes none that a
/// sign-up would be refused: whoever invites reads why, and nothing is written. An address that
/// has an account is invited as before, and a self-hosted server's people invite whom they like.
#[tokio::test]
async fn on_cloud_an_invitation_makes_no_account_that_may_not_sign_up() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, teams) = seed_project_and_teams(&pool, 1).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "blockedEmailDomains")
           VALUES ($1, 1, 'blocked-mail.test')
           ON CONFLICT ("_id") DO UPDATE SET "blockedEmailDomains" = EXCLUDED."blockedEmailDomains""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (version, email, slug) VALUES (1, 'member@euploading.com', 'member')"#,
    )
    .execute(&pool)
    .await?;
    let service = |is_billing_enabled: bool| -> TestResult<PgService> {
        let mut hooks = PgHookRegistry::new();
        let invitations = TeamMemberHooks::with_billing_enabled(is_billing_enabled);
        hooks.register("TeamMember", Arc::new(invitations))?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(pool.clone(), None);
        Ok(PgService::new(Arc::new(executor), config))
    };
    let members = find_table("TeamMember").ok_or("TeamMember table missing")?;
    let invite = |email: &str| {
        let data = Map::from_iter([
            ("projectId".to_string(), json!(project.to_string())),
            ("teamId".to_string(), json!(teams[0].to_string())),
        ]);
        let mut create = CreateBy::new(data, InteractionProps::root());
        create
            .misc_data_props
            .insert("email".to_string(), json!(email));
        create
    };
    let accounts = || async {
        sqlx::query_scalar::<_, String>(r#"SELECT "email" FROM "User" ORDER BY "email""#)
            .fetch_all(&pool)
            .await
    };

    let cloud = service(true)?;
    for (email, reason) in [
        ("someone@euploading.com", DISPOSABLE_EMAIL_SIGN_UP_MESSAGE),
        (
            "Someone@Mail.Blocked-Mail.test",
            BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
        ),
    ] {
        let refused = cloud.create_with(members, invite(email)).await.err();
        let reason = DbError::BadData(reason.to_string());
        assert_eq!(refused, Some(reason), "{email}");
    }
    assert_eq!(accounts().await?, ["member@euploading.com"]);
    cloud
        .create_with(members, invite("member@euploading.com"))
        .await?;
    cloud
        .create_with(members, invite("someone@example.com"))
        .await?;
    service(false)?
        .create_with(members, invite("someone@euploading.com"))
        .await?;
    assert_eq!(
        accounts().await?,
        [
            "member@euploading.com",
            "someone@euploading.com",
            "someone@example.com"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn resend_invitation_enforces_per_project_429_with_retry_after_and_global_503() -> TestResult
{
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let rl_store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let auth = Arc::new(InMemoryAuthResolver::new("test-secret-key"));
    let store = Arc::new(InMemoryCoreStore::new());

    let admin_id = Uuid::new_v4().to_string();
    let invitee_id = Uuid::new_v4().to_string();
    let proj_a = Uuid::new_v4().to_string();
    let proj_b = Uuid::new_v4().to_string();
    let team_a = Uuid::new_v4().to_string();
    let team_b = Uuid::new_v4().to_string();
    let member_a = Uuid::new_v4().to_string();
    let member_b = Uuid::new_v4().to_string();

    store
        .upsert_user(UserRecord::new(&admin_id, "admin@example.com", "Admin"))
        .await?;
    store
        .upsert_user(UserRecord::new(
            &invitee_id,
            "invitee@example.com",
            "Invitee",
        ))
        .await?;
    store
        .upsert_project(ProjectRecord::new(&proj_a, "Project A"))
        .await?;
    store
        .upsert_project(ProjectRecord::new(&proj_b, "Project B"))
        .await?;
    store
        .upsert_team_member(TeamMemberRecord {
            id: member_a.clone(),
            project_id: proj_a.clone(),
            team_id: team_a,
            user_id: Some(invitee_id.clone()),
            email: "invitee@example.com".to_string(),
            name: "Invitee".to_string(),
            has_accepted_invitation: false,
            has_signed_up: false,
            invitation_email_sent: false,
            invitation_token: String::new(),
        })
        .await?;
    store
        .upsert_team_member(TeamMemberRecord {
            id: member_b.clone(),
            project_id: proj_b.clone(),
            team_id: team_b,
            user_id: Some(invitee_id),
            email: "invitee@example.com".to_string(),
            name: "Invitee".to_string(),
            has_accepted_invitation: false,
            has_signed_up: false,
            invitation_email_sent: false,
            invitation_token: String::new(),
        })
        .await?;

    for proj in [&proj_a, &proj_b] {
        auth.add_project(ProjectAuthState {
            project_id: proj.clone(),
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            is_blocked: false,
            requires_sso: false,
        });
    }
    auth.set_user_global_permissions(
        &admin_id,
        UserGlobalAccessPermission {
            project_ids: vec![proj_a.clone(), proj_b.clone()],
            global_permissions: vec!["CurrentUserShouldAccess".to_string()],
        },
    );
    for proj in [&proj_a, &proj_b] {
        auth.set_user_tenant_permissions(
            &admin_id,
            proj,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.clone(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let mut state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);
    state.message_limits = Arc::new(MessageLimits::new(
        rl_store,
        MessageLimitConfig {
            invitations_per_address_in_project: 2,
            invitations_per_address: 3,
            ..MessageLimitConfig::default()
        },
        ClientIpResolver::default(),
    ));
    let app = build_router(Arc::new(state));

    let resend = |project_id: &str, member_id: &str| {
        let app = app.clone();
        let jwt = jwt.clone();
        let project_id = project_id.to_string();
        let member_id = member_id.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("/api/team-member/{member_id}/resend-invitation"))
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .header("tenantid", project_id)
                .body(Body::empty())?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let retry_after = resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let bytes = resp.into_body().collect().await?.to_bytes();
            let body: Value = serde_json::from_slice(&bytes)?;
            TestResult::Ok((status, retry_after, body))
        }
    };

    // 2 resends in Project A succeed; 3rd returns 429 with Retry-After and exact message.
    assert_eq!(resend(&proj_a, &member_a).await?.0, StatusCode::OK);
    assert_eq!(resend(&proj_a, &member_a).await?.0, StatusCode::OK);
    let (status, retry_after, body) = resend(&proj_a, &member_a).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(retry_after.as_deref(), Some("2800"));
    assert_eq!(body["message"], invitation_refusal("invitee@example.com"));

    // 1 resend in Project B succeeds (global = 3); 2nd returns 503 with INVITATION_NOT_NOW_MESSAGE.
    assert_eq!(resend(&proj_b, &member_b).await?.0, StatusCode::OK);
    let (status, retry_after, body) = resend(&proj_b, &member_b).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after, None);
    assert_eq!(body["message"], INVITATION_NOT_NOW_MESSAGE);

    Ok(())
}
