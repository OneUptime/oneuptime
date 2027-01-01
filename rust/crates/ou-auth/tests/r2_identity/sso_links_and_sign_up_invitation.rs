//! `#13904` twin tests (in-memory + real PostgreSQL):
//! - `POST /api/identity/send-sso-sign-in-links`
//! - `POST /api/identity/sign-up-invitation`
//! - `POST /api/identity/sign-up-invitation/sso`
//! - `POST /api/identity/signup` claiming an unclaimed invited account via
//!   `miscDataProps.registrationToken` and `miscDataProps.invitationProjectId`

use crate::common::{no_text, saml_provider, sends_email, App, Idp, TestResult, HOST, SECRET};
use crate::sso_confirmation::provider_now;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::account_mail::ExtendedAccountMailKind;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::invitation_sso_sign_in::{
    mint_registration_token, MAX_EMAILED_SSO_PROJECTS, SIGN_UP_INVITATION_PROJECT_KEY,
};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::request_origin::{EmailReader, RequestOriginEmailVars};
use ou_auth::router::{
    EmailVerificationTokenRecord, GlobalAuthSettings, IdentityStore, InvitationRecord, UserRecord,
};
use ou_auth::server_sending::{ServerEmailConfig, SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
use ou_security::{ClientIpResolver, InMemoryRateLimitStore};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The account an invitation makes for its person, who has not signed up yet.
pub fn unclaimed_user(email: &str) -> UserRecord {
    UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_string(),
        name: String::new(),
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

fn claimed_user(email: &str, name: &str) -> Result<UserRecord, Box<dyn std::error::Error>> {
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash("Strong-Existing-Password-99!", &salt, SECRET)?;
    Ok(UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_string(),
        name: name.to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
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
}

async fn send_sso_sign_in_links_emails_only_joined_sso_projects_and_answers_alike() -> TestResult {
    let limits = MessageLimits::new(
        Arc::new(InMemoryRateLimitStore::new()),
        MessageLimitConfig::default(),
        ClientIpResolver::new(1),
    );
    let app = App::with_message_limits(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), limits)?;
    let idp = Idp::new()?;

    // 1. When server email is positively known not set up, refuse up front before lookup.
    app.store
        .set_server_email_config(Some(ServerEmailConfig::default()));
    let (st, _, ans) = app
        .post(
            "/api/identity/send-sso-sign-in-links",
            json!({ "data": { "email": "nobody@example.com" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{ans}");
    assert_eq!(
        ans,
        json!({ "error": SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE })
    );

    // 2. Configure SMTP and seed accounts & projects.
    sends_email(&app);
    let (st, _, ans) = app
        .post(
            "/api/identity/send-sso-sign-in-links",
            json!({ "data": {} }),
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{ans}");
    assert_eq!(ans, json!({ "error": "Email is required." }));

    let ada = app
        .store
        .upsert_user(claimed_user("ada@example.com", "Ada")?)
        .await?;
    let mut blocked = claimed_user("blocked@example.com", "Blocked")?;
    blocked.is_blocked = true;
    let blocked = app.store.upsert_user(blocked).await?;
    let mut admin = claimed_user("admin@example.com", "Admin")?;
    admin.is_master_admin = true;
    let admin = app.store.upsert_user(admin).await?;

    // Seed 22 SSO projects Ada has joined (to verify alphabetical sort + 20-project cap + has_more).
    let mut expected_first_20 = Vec::new();
    for i in 0..22 {
        let proj = Uuid::new_v4().to_string();
        let team = Uuid::new_v4().to_string();
        let name = format!("Org {:02}", 22 - i);
        app.store.seed_project(&proj, vec![team.clone()], None);
        app.store.name_project(&proj, &name);
        let mut p = saml_provider(&Uuid::new_v4().to_string(), &idp, &[&team]);
        p.owner_id = Some(proj.clone());
        app.store.seed_saml_provider(p);
        app.store
            .add_user_to_project_teams(&proj, &ada.id, std::slice::from_ref(&team))
            .await?;
        if i == 0 {
            app.store
                .add_user_to_project_teams(&proj, &blocked.id, std::slice::from_ref(&team))
                .await?;
            app.store
                .add_user_to_project_teams(&proj, &admin.id, std::slice::from_ref(&team))
                .await?;
        }
        expected_first_20.push((name, proj));
    }
    expected_first_20.sort_by(|a, b| a.0.cmp(&b.0));

    // Seed a pending-only SSO project (must NEVER be emailed) and a joined project with disabled SSO.
    let pending_proj = Uuid::new_v4().to_string();
    let pending_team = Uuid::new_v4().to_string();
    app.store
        .seed_project(&pending_proj, vec![pending_team.clone()], None);
    app.store.name_project(&pending_proj, "AAA Pending Only");
    let mut pending_saml = saml_provider(&Uuid::new_v4().to_string(), &idp, &[&pending_team]);
    pending_saml.owner_id = Some(pending_proj.clone());
    app.store.seed_saml_provider(pending_saml);
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        project_id: pending_proj,
        team_id: pending_team,
        email: "ada@example.com".to_string(),
        accepted: false,
    });

    let disabled_proj = Uuid::new_v4().to_string();
    let disabled_team = Uuid::new_v4().to_string();
    app.store
        .seed_project(&disabled_proj, vec![disabled_team.clone()], None);
    app.store.name_project(&disabled_proj, "AAA Disabled SSO");
    let mut disabled_saml = saml_provider(&Uuid::new_v4().to_string(), &idp, &[&disabled_team]);
    disabled_saml.owner_id = Some(disabled_proj.clone());
    disabled_saml.is_enabled = false;
    app.store.seed_saml_provider(disabled_saml);
    app.store
        .add_user_to_project_teams(&disabled_proj, &ada.id, &[disabled_team])
        .await?;

    // Every non-eligible address receives identical `200 OK {}` and sends ZERO emails.
    for addr in [
        "unknown@example.com",
        "blocked@example.com",
        "admin@example.com",
    ] {
        let (st, _, ans) = app
            .post(
                "/api/identity/send-sso-sign-in-links",
                json!({ "data": { "email": addr } }),
            )
            .await?;
        assert_eq!((st, ans), (StatusCode::OK, json!({})), "{addr}");
    }
    assert!(app.extended_outbox().await?.is_empty());

    // Ada receives identical `200 OK {}` and ONE SsoSignInLinks email with top 20 sorted projects + origin.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/send-sso-sign-in-links")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "198.51.100.55")
        .header(
            header::USER_AGENT,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/120.0.0.0 Safari/537.36",
        )
        .body(Body::from(
            json!({ "data": { "email": "ada@example.com" } }).to_string(),
        ))?;
    let (st, _, bytes) = app.send(req).await?;
    let ans: Value = serde_json::from_slice(&bytes)?;
    assert_eq!((st, ans), (StatusCode::OK, json!({})));

    let sent = app.extended_outbox().await?;
    assert_eq!(sent.len(), 1);
    let mail = &sent[0];
    assert_eq!(mail.kind, ExtendedAccountMailKind::SsoSignInLinks);
    assert_eq!(mail.to, "ada@example.com");
    assert_eq!(mail.subject, "Your OneUptime SSO sign-in links");
    assert!(mail.has_more_sso_projects);
    assert_eq!(mail.sso_projects.len(), MAX_EMAILED_SSO_PROJECTS);
    for (idx, link) in mail.sso_projects.iter().enumerate() {
        let (expected_name, expected_id) = &expected_first_20[idx];
        assert_eq!(&link.project_name, expected_name);
        assert_eq!(
            link.sign_in_url,
            format!("https://{HOST}/accounts/sso/{expected_id}")
        );
    }
    let origin = mail.origin.as_ref().ok_or("missing origin")?;
    assert_eq!(origin.request_ip_address, "198.51.100.55");
    Ok(())
}

/// The email with the sign-in links is in the language on the account, and in English without one:
/// its subject, when the links were asked for, and what a device that nobody knows is called.
async fn sso_sign_in_links_are_emailed_in_the_language_on_the_account() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let (project, team) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    app.store.seed_project(&project, vec![team.clone()], None);
    app.store.name_project(&project, "Walk Co");
    let mut saml = saml_provider(&Uuid::new_v4().to_string(), &Idp::new()?, &[&team]);
    saml.owner_id = Some(project.clone());
    app.store.seed_saml_provider(saml);

    for (address, language, subject, device) in [
        (
            "ada@example.com",
            None,
            "Your OneUptime SSO sign-in links",
            "Unknown device",
        ),
        (
            "bea@example.com",
            Some("de"),
            "Ihre OneUptime-SSO-Anmeldelinks",
            "Unbekanntes Gerät",
        ),
        (
            "salma@example.com",
            Some("ar"),
            "روابط تسجيل الدخول الموحّد (SSO) الخاصة بك في OneUptime",
            "جهاز غير معروف",
        ),
    ] {
        let mut user = claimed_user(address, "Somebody")?;
        user.language = language.map(str::to_string);
        user.timezone = Some("Europe/Berlin".to_string());
        let user = app.store.upsert_user(user).await?;
        app.store
            .add_user_to_project_teams(&project, &user.id, std::slice::from_ref(&team))
            .await?;
        let on_their_clock = |language| {
            let reader = EmailReader {
                timezone: Some("Europe/Berlin"),
                clock_format: None,
                language,
            };
            RequestOriginEmailVars::written_for(reader, None, Utc::now()).requested_at
        };
        let before = on_their_clock(language);
        let (status, _, answer) = app
            .post(
                "/api/identity/send-sso-sign-in-links",
                json!({ "data": { "email": address } }),
            )
            .await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})), "{address}");

        let sent = app.extended_outbox().await?;
        let mail = sent.last().ok_or("no email")?;
        assert_eq!(mail.to, address);
        assert_eq!(mail.subject, subject);
        assert_eq!(mail.language.as_deref(), language);
        let origin = mail.origin.as_ref().ok_or("no origin")?;
        assert_eq!(origin.request_device, device);
        let asked_at = &origin.requested_at;
        assert!([&before, &on_their_clock(language)].contains(&asked_at));
        if language.is_some() {
            assert_ne!(asked_at, &on_their_clock(None));
        }
    }
    Ok(())
}

async fn sign_up_invitation_reads_metadata_and_sso_providers_without_spending_token() -> TestResult
{
    let app = App::cloud()?.without_attempt_limits()?;
    let idp = Idp::new()?;

    let inviter = app
        .store
        .upsert_user(claimed_user("inviter@example.com", "Grace Hopper")?)
        .await?;
    let invitee = app
        .store
        .upsert_user(unclaimed_user("newcomer@example.com"))
        .await?;

    let proj_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_id, vec![team_id.clone()], None);
    app.store.name_project(&proj_id, "Walk Co");
    app.store.seed_project_managing_sign_in_with_sso(&proj_id);
    let mut saml = saml_provider(&Uuid::new_v4().to_string(), &idp, &[&team_id]);
    saml.owner_id = Some(proj_id.clone());
    saml.name = "Walk Okta".to_string();
    let saml_id = saml.id.clone();
    app.store.seed_saml_provider(saml);

    app.store.seed_invitation_with_details(
        InvitationRecord {
            token: Uuid::new_v4().to_string(),
            project_id: proj_id.clone(),
            team_id: team_id.clone(),
            email: "newcomer@example.com".to_string(),
            accepted: false,
        },
        Some(inviter.id.clone()),
        Some("Alan Turing".to_string()),
    );

    let reg_token =
        mint_registration_token(app.store.as_ref(), &invitee.id, &invitee.email).await?;

    // Valid read returns invitation metadata + SSO providers, with Cache-Control: no-store.
    let (st, hdrs, ans) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "email": "newcomer@example.com", "token": reg_token }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{ans}");
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    let inv = &ans["invitation"];
    assert_eq!(inv["projectId"], json!(proj_id));
    assert_eq!(inv["projectName"], json!("Walk Co"));
    assert_eq!(inv["inviterName"], json!("Grace Hopper"));
    assert_eq!(inv["name"], json!("Alan Turing"));
    assert_eq!(inv["isAccepted"], json!(false));
    let providers = inv["ssoSignIn"]["providers"]
        .as_array()
        .ok_or("missing ssoSignIn.providers")?;
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["type"], json!("ProjectSSO"));
    assert_eq!(providers[0]["id"], json!(saml_id));
    assert_eq!(providers[0]["name"], json!("Walk Okta"));

    // Reading never spends the token: a second read succeeds identically.
    let (st2, _, ans2) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "email": "newcomer@example.com", "token": reg_token }),
        )
        .await?;
    assert_eq!((st2, ans2), (StatusCode::OK, ans));

    // Wrong email, wrong token, or expired token all return `200 OK { "invitation": null }`.
    let (st, _, ans) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "email": "other@example.com", "token": reg_token }),
        )
        .await?;
    assert_eq!((st, ans), (StatusCode::OK, json!({ "invitation": null })));
    // So does what is no text.
    for value in no_text() {
        for field in ["email", "token"] {
            let mut asked = json!({ "email": "newcomer@example.com", "token": reg_token });
            asked[field] = value.clone();
            let (st, _, ans) = app.post("/api/identity/sign-up-invitation", asked).await?;
            let nothing = json!({ "invitation": null });
            assert_eq!((st, ans), (StatusCode::OK, nothing), "{field}: {value}");
        }
    }

    let expired_token = Uuid::new_v4().to_string();
    app.store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: expired_token.clone(),
            user_id: invitee.id.clone(),
            email: invitee.email.clone(),
            expires_at: Utc::now() - Duration::minutes(1),
            created_at: Utc::now() - Duration::days(8),
        })
        .await?;
    let (st, _, ans) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "email": "newcomer@example.com", "token": expired_token }),
        )
        .await?;
    assert_eq!((st, ans), (StatusCode::OK, json!({ "invitation": null })));

    // Where nobody signs up at the address's domain, single sign-on opens no account there either.
    let confirm = json!({
        "email": "newcomer@example.com",
        "token": reg_token,
        "projectId": proj_id,
        "providerType": "ProjectSSO",
        "providerId": saml_id,
    });
    let provider = provider_now(&app, "saml", &saml_id).await?.consent;
    let consent = || {
        let store = &app.store;
        store.find_project_sso_consent(&proj_id, &invitee.id, &provider)
    };
    app.store.set_global_settings(GlobalAuthSettings {
        blocked_email_domains: Some("example.com".to_string()),
        ..GlobalAuthSettings::default()
    });
    let (st, _, ans) = app
        .post("/api/identity/sign-up-invitation/sso", confirm.clone())
        .await?;
    assert_eq!((st, ans), (StatusCode::OK, json!({})));
    assert!(consent().await?.is_none());
    app.store.set_global_settings(GlobalAuthSettings::default());

    // Confirming SSO on Cloud consumes token, accepts invitation, verifies email, and records consent.
    let (st, hdrs, ans) = app
        .post("/api/identity/sign-up-invitation/sso", confirm)
        .await?;
    assert_eq!((st, ans), (StatusCode::OK, json!({})));
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    assert!(consent().await?.is_some());
    assert!(app.account("newcomer@example.com").await?.is_email_verified);
    assert!(app
        .store
        .find_pending_invitations("newcomer@example.com")
        .await?
        .is_empty());
    assert!(app
        .store
        .find_email_verification_token(&reg_token)
        .await?
        .is_none());
    // Token is spent: reading again returns `{ "invitation": null }`.
    let (st, _, ans) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "email": "newcomer@example.com", "token": reg_token }),
        )
        .await?;
    assert_eq!((st, ans), (StatusCode::OK, json!({ "invitation": null })));
    Ok(())
}

async fn signup_with_registration_token_claims_unclaimed_account_even_when_signup_is_off(
) -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });

    let invitee = app
        .store
        .upsert_user(unclaimed_user("invited@example.com"))
        .await?;
    let proj_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_id, vec![team_id.clone()], None);
    app.store.name_project(&proj_id, "Acme Inc");
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        project_id: proj_id.clone(),
        team_id,
        email: "invited@example.com".to_string(),
        accepted: false,
    });
    let reg_token =
        mint_registration_token(app.store.as_ref(), &invitee.id, &invitee.email).await?;

    // Bogus token is refused while sign-up is turned off.
    let (st, _, _) = app
        .post(
            "/api/identity/signup",
            json!({
                "data": {
                    "email": "invited@example.com",
                    "name": "Invited Person",
                    "password": "Very-Strong-Invited-Pass-42!",
                },
                "miscDataProps": {
                    "registrationToken": Uuid::new_v4().to_string(),
                    SIGN_UP_INVITATION_PROJECT_KEY: proj_id,
                }
            }),
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Valid registration token claims the unclaimed account, verifies email, accepts project
    // invitation, and signs them in!
    let (st, hdrs, ans) = app
        .post(
            "/api/identity/signup",
            json!({
                "data": {
                    "email": "invited@example.com",
                    "name": "Invited Person",
                    "password": "Very-Strong-Invited-Pass-42!",
                },
                "miscDataProps": {
                    "registrationToken": reg_token,
                    SIGN_UP_INVITATION_PROJECT_KEY: proj_id,
                }
            }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{ans}");
    assert!(hdrs.get(header::SET_COOKIE).is_some());

    let claimed = app.account("invited@example.com").await?;
    assert_eq!(claimed.id, invitee.id);
    assert!(claimed.is_email_verified);
    assert!(!claimed.password_hash.is_empty());
    assert!(app
        .store
        .find_pending_invitations("invited@example.com")
        .await?
        .is_empty());
    assert!(app
        .store
        .user_projects(&claimed.id)
        .await?
        .contains(&proj_id));
    // Token was spent (cannot be replayed).
    assert!(app
        .store
        .find_email_verification_token(&reg_token)
        .await?
        .is_none());
    Ok(())
}

/// On OneUptime Cloud an invitation to an address at a disposable email
/// service does not make its account either (`DisposableEmailDomain`): the
/// sign-up is refused before its registration token is spent, and the
/// account and the invitation are left as they were.
async fn on_cloud_an_invitation_to_a_disposable_address_makes_no_account() -> TestResult {
    let app = App::cloud()?;
    let invitee = app
        .store
        .upsert_user(unclaimed_user("invited@euploading.com"))
        .await?;
    let proj_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_id, vec![team_id.clone()], None);
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        project_id: proj_id.clone(),
        team_id,
        email: "invited@euploading.com".to_string(),
        accepted: false,
    });
    let reg_token =
        mint_registration_token(app.store.as_ref(), &invitee.id, &invitee.email).await?;

    let (st, hdrs, ans) = app
        .post(
            "/api/identity/signup",
            json!({
                "data": {
                    "email": "invited@euploading.com",
                    "name": "Invited Person",
                    "password": "Very-Strong-Invited-Pass-42!",
                },
                "miscDataProps": {
                    "registrationToken": reg_token,
                    SIGN_UP_INVITATION_PROJECT_KEY: proj_id,
                }
            }),
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{ans}");
    assert_eq!(ans, json!({ "error": DISPOSABLE_EMAIL_SIGN_UP_MESSAGE }));
    assert!(hdrs.get(header::SET_COOKIE).is_none());

    let after = app.account("invited@euploading.com").await?;
    assert_eq!(
        serde_json::to_value(&after)?,
        serde_json::to_value(&invitee)?
    );
    assert!(app
        .store
        .find_email_verification_token(&reg_token)
        .await?
        .is_some());
    assert_eq!(
        app.store
            .find_pending_invitations("invited@euploading.com")
            .await?
            .len(),
        1
    );
    assert!(!app
        .store
        .user_projects(&invitee.id)
        .await?
        .contains(&proj_id));
    Ok(())
}

ou_auth::twin_tests!(
    on_cloud_an_invitation_to_a_disposable_address_makes_no_account,
    send_sso_sign_in_links_emails_only_joined_sso_projects_and_answers_alike,
    sign_up_invitation_reads_metadata_and_sso_providers_without_spending_token,
    sso_sign_in_links_are_emailed_in_the_language_on_the_account,
    signup_with_registration_token_claims_unclaimed_account_even_when_signup_is_off,
);
