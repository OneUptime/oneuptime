//! What `ou-auth` writes to PostgreSQL besides its store: the notification settings of a person
//! new in a project, what the hooks of sign-on providers do and refuse, and the routes of an
//! account's profile (`#16214`).

use async_trait::async_trait;
use axum::body::Body;
use chrono::{DateTime, Duration, Utc};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use ou_auth::account_mail::{AccountSecurityEvent, EmailAddressChanger, InMemoryAccountMailer};
use ou_auth::attribution::SignUpAttribution;
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::{AccountCreatedObserver, PgIdentityStore};
use ou_auth::router::{
    build_identity_router, managing_sso_provider_names, names_on_a_profile,
    EmailVerificationTokenRecord, IdentityAppState, IdentityStore, InMemoryIdentityStore,
    InvitationRecord, OidcProviderConfig, SamlProviderConfig, SsoManagedBy, UserRecord,
};
use ou_auth::server_sending::ServerEmailConfig;
use ou_auth::sso_hooks::register_sso_model_hooks;
use ou_auth::sso_provider_writes::register_sign_in_rule_announcements;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, DeleteBy, InteractionProps,
    PgHookRegistry, PgService, PgServiceConfig, ProjectMilestones, SqlxPgExecutor, UpdateBy,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct RecordingAnnouncer(Mutex<Vec<AccessChange>>);

#[async_trait]
impl AccessChangeAnnouncer for RecordingAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

#[derive(Debug, Default)]
struct CapturingAccountObserver(Mutex<Vec<(String, bool)>>);

fn test_user(id: &str, email: &str, name: &str) -> UserRecord {
    UserRecord {
        id: id.to_string(),
        email: email.to_string(),
        name: name.to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: String::new(),
        password_salt: None,
        is_password_generated: false,
        is_email_verified: false,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    }
}

impl AccountCreatedObserver for CapturingAccountObserver {
    fn on_account_created(
        &self,
        user: &UserRecord,
        has_password: bool,
        _attribution: Option<&SignUpAttribution>,
    ) {
        self.0.lock().push((user.id.clone(), has_password));
    }
}

async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    post_json_with(app, uri, "", body).await
}

/// The same, from a browser that keeps `cookie`.
async fn post_json_with(
    app: &axum::Router,
    uri: &str,
    cookie: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .header("cookie", cookie)
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[tokio::test]
async fn pg_seed_default_notification_settings_for_user_is_complete_and_idempotent() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let seed = |project: Uuid, user: Uuid| {
        seed_default_notification_settings_for_user(&pool, project, user)
    };

    let proj_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'NotifyProj', 'notify-proj')"#,
    )
    .bind(proj_id)
    .execute(&pool)
    .await?;

    // Missing user -> 0.
    assert_eq!(seed(proj_id, Uuid::new_v4()).await?, 0);

    // Unverified user -> 0.
    let unv_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Unverified', 'unv@example.com', 'unv-user', false)"#,
    )
    .bind(unv_id)
    .execute(&pool)
    .await?;
    assert_eq!(seed(proj_id, unv_id).await?, 0);

    // Verified user -> seeds UserEmail + 6 UserNotificationRule + 1 ShiftReminder + 56 NotificationSettings.
    let ver_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Verified', 'ver@example.com', 'ver-user', true)"#,
    )
    .bind(ver_id)
    .execute(&pool)
    .await?;
    assert_eq!(seed(proj_id, ver_id).await?, 56);

    // Second call is idempotent (reuses existing UserEmail and skips all existing rows).
    assert_eq!(seed(proj_id, ver_id).await?, 0);
    Ok(())
}

#[tokio::test]
async fn pg_sso_provider_writes_announcements_and_lockout_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let announcer = Arc::new(RecordingAnnouncer::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(announcer.clone());

    let mut hooks = PgHookRegistry::new();
    register_sso_model_hooks(&mut hooks)?;
    register_sign_in_rule_announcements(&mut hooks, &relay)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();

    let proj_id = Uuid::new_v4();
    let other_proj = Uuid::new_v4();
    let dash_id = Uuid::new_v4();
    let team_ok = Uuid::new_v4();
    let team_other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "requireSsoForLogin")
           VALUES ($1, 1, 'Alpha', 'alpha-sso', false), ($2, 1, 'Beta', 'beta-sso', false)"#,
    )
    .bind(proj_id)
    .bind(other_proj)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Ops', 'ops'), ($3, 1, $4, 'Other', 'other')"#,
    )
    .bind(team_ok)
    .bind(proj_id)
    .bind(team_other)
    .bind(other_proj)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Dashboard" (_id, version, "projectId", name, slug, "dashboardViewConfig")
           VALUES ($1, 1, $2, 'MainDash', 'main-dash', '{}'::jsonb)"#,
    )
    .bind(dash_id)
    .bind(proj_id)
    .execute(&pool)
    .await?;

    // 1. DashboardSSO & DashboardOIDC get defaults via ResourceProviderDefaultsHooks,
    //    and turning DashboardSSO off stamps signInsEndedAt via Database clock.
    let dash_sso_table = find_table("DashboardSSO").ok_or("DashboardSSO")?;
    let mut dash_sso_data = Map::new();
    dash_sso_data.insert("projectId".into(), json!(proj_id.to_string()));
    dash_sso_data.insert("dashboardId".into(), json!(dash_id.to_string()));
    dash_sso_data.insert("name".into(), json!("DashOkta"));
    dash_sso_data.insert("signOnURL".into(), json!("https://idp.example/sso"));
    dash_sso_data.insert("issuerURL".into(), json!("https://idp.example"));
    dash_sso_data.insert("publicCertificate".into(), json!("CERT"));
    dash_sso_data.insert("isEnabled".into(), json!(true));
    let created_dash_sso = service
        .create(dash_sso_table, dash_sso_data, &root, Vec::new())
        .await?;
    assert_eq!(
        created_dash_sso.record.get("signatureMethod"),
        Some(&json!("RSA-SHA256"))
    );
    let dash_sso_id = created_dash_sso.record["_id"]
        .as_str()
        .ok_or("dash sso id")?
        .to_string();

    // Update without isEnabled: false leaves signInsEndedAt untouched.
    let mut noop_upd = Map::new();
    noop_upd.insert("name".into(), json!("DashOkta2"));
    let mut q_dash = Map::new();
    q_dash.insert("_id".into(), json!(dash_sso_id));
    service
        .update_by(
            dash_sso_table,
            UpdateBy::new(q_dash.clone(), noop_upd, root.clone()),
        )
        .await?;

    // Turning off stamps signInsEndedAt via Database clock.
    let mut off_upd = Map::new();
    off_upd.insert("isEnabled".into(), json!(false));
    service
        .update_by(dash_sso_table, UpdateBy::new(q_dash, off_upd, root.clone()))
        .await?;
    let stamped: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "signInsEndedAt" FROM "DashboardSSO" WHERE _id = $1"#)
            .bind(Uuid::parse_str(&dash_sso_id)?)
            .fetch_one(&pool)
            .await?;
    assert!(stamped.is_some());

    let dash_oidc_table = find_table("DashboardOIDC").ok_or("DashboardOIDC")?;
    let mut dash_oidc_data = Map::new();
    dash_oidc_data.insert("projectId".into(), json!(proj_id.to_string()));
    dash_oidc_data.insert("dashboardId".into(), json!(dash_id.to_string()));
    dash_oidc_data.insert("name".into(), json!("DashOIDC"));
    dash_oidc_data.insert("issuerURL".into(), json!("https://idp.example/"));
    dash_oidc_data.insert("clientId".into(), json!("cid"));
    dash_oidc_data.insert("clientSecret".into(), json!("csec"));
    let created_dash_oidc = service
        .create(dash_oidc_table, dash_oidc_data, &root, Vec::new())
        .await?;
    assert_eq!(
        created_dash_oidc.record.get("scopes"),
        Some(&json!("openid email profile"))
    );

    // 2. GlobalSSO create/update/delete/hard-delete announces SignInRulesChanged { project_id: None }
    //    and stamps signInsEndedAt via App clock when turned off.
    announcer.0.lock().clear();
    let global_sso_table = find_table("GlobalSSO").ok_or("GlobalSSO")?;
    let mut gsso_data = Map::new();
    gsso_data.insert("name".into(), json!("GlobalOkta"));
    gsso_data.insert("signOnURL".into(), json!("https://idp.example/sso"));
    gsso_data.insert("issuerURL".into(), json!("https://idp.example"));
    gsso_data.insert("publicCertificate".into(), json!("CERT"));
    gsso_data.insert("isEnabled".into(), json!(true));
    let created_gsso = service
        .create(global_sso_table, gsso_data, &root, Vec::new())
        .await?;
    let gsso_id = created_gsso.record["_id"]
        .as_str()
        .ok_or("gsso id")?
        .to_string();
    assert!(announcer
        .0
        .lock()
        .contains(&AccessChange::SignInRulesChanged { project_id: None }));

    // GlobalSsoAttachmentHooks validates teams belong to project.
    let gsp_table = find_table("GlobalSSOProject").ok_or("GlobalSSOProject")?;
    let mut bad_att = Map::new();
    bad_att.insert("globalSsoId".into(), json!(gsso_id));
    bad_att.insert("projectId".into(), json!(proj_id.to_string()));
    bad_att.insert("teams".into(), json!([team_other.to_string()]));
    let bad_att_res = service.create(gsp_table, bad_att, &root, Vec::new()).await;
    assert!(matches!(bad_att_res, Err(DbError::BadData(_))));

    // ProjectSsoLockoutHooks create with requireSsoForLogin: true + required provider (reachable vs unreachable).
    let proj_table = find_table("Project").ok_or("Project")?;
    let mut bad_proj = Map::new();
    bad_proj.insert("name".into(), json!("BadReq"));
    bad_proj.insert("slug".into(), json!("bad-req"));
    bad_proj.insert("requireSsoForLogin".into(), json!(true));
    bad_proj.insert(
        "requireSsoWithSsoProviderId".into(),
        json!(Uuid::new_v4().to_string()),
    );
    assert!(matches!(
        service
            .create(proj_table, bad_proj, &root, Vec::new())
            .await,
        Err(DbError::BadData(_))
    ));

    let mut good_proj = Map::new();
    good_proj.insert("name".into(), json!("GoodReq"));
    good_proj.insert("slug".into(), json!("good-req"));
    good_proj.insert("requireSsoForLogin".into(), json!(true));
    good_proj.insert("requireSsoWithSsoProviderId".into(), json!(gsso_id));
    let created_req_proj = service
        .create(proj_table, good_proj, &root, Vec::new())
        .await?;
    // Clean up project requiring GlobalSSO before disabling GlobalSSO.
    let mut del_req = Map::new();
    del_req.insert("_id".into(), created_req_proj.record["_id"].clone());
    service
        .delete_by(proj_table, DeleteBy::new(del_req, root.clone()))
        .await?;

    // Turn off GlobalSSO -> announces None and stamps App signInsEndedAt; then delete -> announces None.
    announcer.0.lock().clear();
    let mut q_gsso = Map::new();
    q_gsso.insert("_id".into(), json!(gsso_id));
    let mut off_gsso = Map::new();
    off_gsso.insert("isEnabled".into(), json!(false));
    service
        .update_by(
            global_sso_table,
            UpdateBy::new(q_gsso.clone(), off_gsso, root.clone()),
        )
        .await?;
    assert_eq!(
        *announcer.0.lock(),
        vec![AccessChange::SignInRulesChanged { project_id: None }]
    );
    announcer.0.lock().clear();
    service
        .delete_by(global_sso_table, DeleteBy::new(q_gsso, root.clone()))
        .await?;
    assert_eq!(
        *announcer.0.lock(),
        vec![AccessChange::SignInRulesChanged { project_id: None }]
    );

    // 3. ProjectSSO create, update (root with teams + toggle isEnabled -> announces Some(proj_id)),
    //    no-op isEnabled update -> no announcement, delete enabled -> announces Some(proj_id).
    let psso_table = find_table("ProjectSSO").ok_or("ProjectSSO")?;
    let mut psso_data = Map::new();
    psso_data.insert("projectId".into(), json!(proj_id.to_string()));
    psso_data.insert("name".into(), json!("ProjSaml"));
    psso_data.insert("signOnURL".into(), json!("https://idp.example/p"));
    psso_data.insert("issuerURL".into(), json!("https://idp.example"));
    psso_data.insert("publicCertificate".into(), json!("CERT"));
    psso_data.insert("isEnabled".into(), json!(false));
    psso_data.insert("teams".into(), json!([team_ok.to_string()]));
    let created_psso = service
        .create(psso_table, psso_data, &root, Vec::new())
        .await?;
    let psso_id = created_psso.record["_id"]
        .as_str()
        .ok_or("psso id")?
        .to_string();

    // Update teams + flip isEnabled false -> true -> announces project_id.
    announcer.0.lock().clear();
    let mut q_psso = Map::new();
    q_psso.insert("_id".into(), json!(psso_id));
    let mut on_psso = Map::new();
    on_psso.insert("isEnabled".into(), json!(true));
    on_psso.insert("teams".into(), json!([team_ok.to_string()]));
    service
        .update_by(
            psso_table,
            UpdateBy::new(q_psso.clone(), on_psso, root.clone()),
        )
        .await?;
    assert_eq!(
        *announcer.0.lock(),
        vec![AccessChange::SignInRulesChanged {
            project_id: Some(proj_id.to_string())
        }]
    );

    // Updating with same isEnabled=true announces nothing.
    announcer.0.lock().clear();
    let mut same_psso = Map::new();
    same_psso.insert("isEnabled".into(), json!(true));
    service
        .update_by(
            psso_table,
            UpdateBy::new(q_psso.clone(), same_psso, root.clone()),
        )
        .await?;
    assert!(announcer.0.lock().is_empty());

    // Deleting enabled ProjectSSO announces project_id.
    service
        .delete_by(psso_table, DeleteBy::new(q_psso, root.clone()))
        .await?;
    assert_eq!(
        *announcer.0.lock(),
        vec![AccessChange::SignInRulesChanged {
            project_id: Some(proj_id.to_string())
        }]
    );

    // Verify PgIdentityStore builders & pg_store/sso_private edge paths on the same fresh DB.
    let auth_cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret-key");
    let observer = Arc::new(CapturingAccountObserver::default());
    let milestones = Arc::new(ProjectMilestones::new(pool.clone(), relay.clone(), None));
    let pg_store = PgIdentityStore::new(pool.clone(), &auth_cfg)
        .with_account_created_observer(observer.clone())
        .with_milestones(milestones);
    assert!(pg_store.find_oidc_name_claim("not-a-uuid").await?.is_none());
    assert!(pg_store
        .find_oidc_name_claim(&Uuid::new_v4().to_string())
        .await?
        .is_none());
    assert!(pg_store
        .get_project_sso_binding("not-a-uuid", "also-bad")
        .await?
        .is_none());
    assert!(
        !pg_store
            .bind_project_sso_identity("not-a-uuid", "also-bad", "obj")
            .await?
    );

    let goidc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GlobalOIDC" (_id, version, name, description, "clientId", "clientSecret", "issuerURL", "discoveryURL", scopes, "emailClaimName", "nameClaimName", "isEnabled")
           VALUES ($1, 1, 'G-OIDC', 'Global OIDC', 'c', 's', 'https://idp.example', 'https://idp.example/.well-known/openid-configuration', 'openid email', 'email', '  given_name  ', true)"#,
    )
    .bind(goidc_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        pg_store
            .find_oidc_name_claim(&goidc_id.to_string())
            .await?
            .as_deref(),
        Some("given_name")
    );

    let new_uid = Uuid::new_v4().to_string();
    let mut new_user = test_user(&new_uid, "obs@example.com", "Observer");
    new_user.password_hash = "hash".into();
    pg_store
        .create_user_with_attribution(new_user, None)
        .await?;
    assert_eq!(observer.0.lock().as_slice(), &[(new_uid, true)]);

    Ok(())
}

#[tokio::test]
async fn router_account_signup_profile_email_change_and_sso_provider_names() -> TestResult {
    let store = Arc::new(InMemoryIdentityStore::new());
    let mailer = Arc::new(InMemoryAccountMailer::default());
    let challenges = Arc::new(InMemoryChallengeStore::new());
    let fetcher = Arc::new(SsrfGuardedOidcHttpFetcher::from_env(
        &ou_config::EnvSource::new(),
    ));
    let mut cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret");
    cfg.is_billing_enabled = false;
    let state = Arc::new(
        IdentityAppState::new(cfg, store.clone(), challenges, fetcher)?.with_mailer(mailer.clone()),
    );
    let app = build_identity_router(state.clone());

    let existing = test_user("u-admin", "admin@example.com", "Admin");
    store.upsert_user(existing).await?;
    let invited = test_user(
        "11111111-1111-4111-8111-111111111111",
        "invited@example.com",
        "Invited User",
    );
    store.upsert_user(invited.clone()).await?;
    let proj_id = "22222222-2222-4222-8222-222222222222";
    store.seed_project(proj_id, Vec::new(), None);
    store.name_project(proj_id, "Acme Project");
    store.seed_invitation_with_details(
        InvitationRecord {
            token: "inv-1".into(),
            project_id: proj_id.into(),
            team_id: "33333333-3333-4333-8333-333333333333".into(),
            email: "invited@example.com".into(),
            accepted: false,
        },
        Some("u-admin".into()),
        None,
    );
    store.set_server_email_config(Some(ServerEmailConfig {
        email_server_type: Some("Resend".into()),
        resend_api_key: Some("re_test".into()),
        resend_from_email: Some("noreply@example.com".into()),
        ..Default::default()
    }));
    let (status, _) = post_json(
        &app,
        "/signup",
        json!({
            "data": {
                "email": "profile@example.com",
                "password": "StrongPassword123!",
                "name": "Profile User",
                "companyName": "Acme Corp",
                "companyPhoneNumber": "+15550100",
                "jobRole": "SRE",
                "companySize": "50-100",
                "referral": "friend"
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    state.after_answer.wait().await;
    let created_profile_user = store
        .find_user_by_email("profile@example.com")
        .await?
        .ok_or("created profile user")?;
    let kept = store.kept_of_sign_up(&created_profile_user.id);
    assert_eq!(kept["companyName"], "Acme Corp");

    let reg_tok = Uuid::new_v4().to_string();
    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: reg_tok.clone(),
            user_id: invited.id.clone(),
            email: invited.email.clone(),
            expires_at: Utc::now() + Duration::days(1),
            created_at: Utc::now(),
        })
        .await?;
    let (st_inv, body_inv) = post_json(
        &app,
        "/sign-up-invitation",
        json!({ "data": { "email": "invited@example.com", "token": reg_tok } }),
    )
    .await?;
    assert_eq!(st_inv, StatusCode::OK);
    assert_eq!(body_inv["invitation"]["name"], json!("Invited User"));
    assert!(body_inv["invitation"]["ssoSignIn"].is_null());

    let change_tok = Uuid::new_v4().to_string();
    store
        .set_user_pending_email_change(&created_profile_user.id, Some("newaddr@example.com"))
        .await?;
    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: change_tok.clone(),
            user_id: created_profile_user.id.clone(),
            email: "newaddr@example.com".into(),
            expires_at: Utc::now() + Duration::hours(1),
            created_at: Utc::now(),
        })
        .await?;
    let session = store.create_session(&created_profile_user.id, true, None, None);
    let signed_in = format!("user-refresh-token={}", session.await?.refresh_token);
    let opened = json!({ "token": change_tok });
    let (st_ver, body_ver) = post_json_with(&app, "/verify-email", &signed_in, opened).await?;
    assert_eq!(st_ver, StatusCode::OK);
    assert_eq!(body_ver["_miscData"]["emailChanged"], json!(true));
    assert_eq!(body_ver["_miscData"]["email"], json!("newaddr@example.com"));
    // The address the account left is told that it did, and where to, masked.
    state.after_answer.wait().await;
    let told = mailer.sent_security();
    let told = told.last().ok_or("nobody was told of the change")?;
    let moved = AccountSecurityEvent::EmailAddressChanged {
        changed_by: EmailAddressChanger::AccountOwner,
        masked_address: "n•••@e•••.com".to_string(),
    };
    assert_eq!(
        (told.to.as_str(), &told.event),
        ("profile@example.com", &moved)
    );

    let clash_tok = Uuid::new_v4().to_string();
    store
        .set_user_pending_email_change(&created_profile_user.id, Some("admin@example.com"))
        .await?;
    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: clash_tok.clone(),
            user_id: created_profile_user.id.clone(),
            email: "admin@example.com".into(),
            expires_at: Utc::now() + Duration::hours(1),
            created_at: Utc::now(),
        })
        .await?;
    let (st_clash, _) = post_json(&app, "/verify-email", json!({ "token": clash_tok })).await?;
    assert_eq!(st_clash, StatusCode::BAD_REQUEST);

    let of_project = |id: &str| SsoManagedBy::Projects(vec![id.to_string()]);
    let unknown = of_project("unknown-proj");
    assert!(managing_sso_provider_names(store.as_ref(), &unknown)
        .await?
        .is_empty());
    store.seed_saml_provider(SamlProviderConfig {
        id: "gsaml-1".into(),
        owner_id: None,
        name: "Global SAML".into(),
        description: "Sign in with Global SAML".into(),
        is_enabled: true,
        sign_on_url: "https://idp.example/g".into(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example".into(),
        public_certificate_pem: String::new(),
        signature_method: None,
        digest_method: None,
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        global_attachments: Vec::new(),
    });
    store.seed_oidc_provider(OidcProviderConfig {
        id: "goidc-1".into(),
        owner_id: None,
        name: "Global OIDC".into(),
        description: "Sign in with Global OIDC".into(),
        is_enabled: true,
        discovery_url: "https://idp.example/.well-known/openid-configuration".into(),
        issuer_url: "https://idp.example".into(),
        authorization_endpoint: "https://idp.example/authorize".into(),
        client_id: "cid".into(),
        client_secret: "csec".into(),
        scopes: "openid email".into(),
        email_claim: "email".into(),
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        sign_out_of_identity_provider: false,
        global_attachments: Vec::new(),
    });
    for managed_by in [SsoManagedBy::Server, of_project(proj_id)] {
        let names = managing_sso_provider_names(store.as_ref(), &managed_by).await?;
        assert_eq!(names, vec!["Global OIDC", "Global SAML"], "{managed_by:?}");
    }

    Ok(())
}

/// A profile names at most ten providers, or projects: each once whatever its case, and no more
/// than a hundred characters of it.
#[test]
fn names_on_a_profile_are_few_short_and_each_there_once() {
    let long = "X".repeat(150);
    let given = [long.as_str(), "  ", " Okta ", "okta", "Entra ID"].map(str::to_string);
    let shown = [&*"X".repeat(100), "Okta", "Entra ID"].map(str::to_string);
    assert_eq!(names_on_a_profile(given), shown);
    let many = (1..=12).map(|n| format!("Provider {n}"));
    assert_eq!(names_on_a_profile(many).len(), 10);
}
