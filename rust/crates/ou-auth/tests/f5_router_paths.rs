//! The Identity routes' refusals and alternate field names, each as the
//! route answers it.

mod f5_common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use f5_common::{cookies_of, user, App, TestResult};
use ou_auth::crypto_tokens::cookie_names;
use ou_auth::passkeys::{challenge_keys, ChallengeStore};
use ou_auth::router::{
    GlobalAuthSettings, IdentityStore, InvitationRecord, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceKind, SamlProviderConfig,
};
use serde_json::{json, Value};
use std::time::Duration;

const ORIGIN: &str = "https://oneuptime.example.com";
const PROJECT: &str = "8a3c7d9e-0f1b-4c2d-be4f-5a6b7c8d9e0f";
const DASHBOARD: &str = "9b4d8e0f-1a2c-4d3e-8f5a-6b7c8d9e0f1a";

fn saml(id: &str, owner_id: Option<&str>) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id.to_string(),
        owner_id: owner_id.map(str::to_string),
        name: format!("SAML {id}"),
        description: "SAML".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: String::new(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

fn oidc(id: &str, owner_id: Option<&str>) -> OidcProviderConfig {
    OidcProviderConfig {
        id: id.to_string(),
        owner_id: owner_id.map(str::to_string),
        name: format!("OIDC {id}"),
        description: "OIDC".to_string(),
        is_enabled: true,
        discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
        authorization_endpoint: "https://idp.example.com/authorize".to_string(),
        client_id: "client".to_string(),
        client_secret: "secret".to_string(),
        scopes: "openid email profile".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

async fn status(app: &App, uri: &str, body: Value, headers: &[(&str, &str)]) -> StatusCode {
    match app.post(uri, body, headers).await {
        Ok((status, _, _)) => status,
        Err(_) => StatusCode::IM_A_TEAPOT,
    }
}

async fn get_status(app: &App, uri: &str) -> StatusCode {
    match app.get(uri, &[]).await {
        Ok((status, _, _)) => status,
        Err(_) => StatusCode::IM_A_TEAPOT,
    }
}

#[tokio::test]
async fn every_token_route_refuses_a_missing_token_and_reads_its_other_name() -> TestResult {
    let app = App::new()?;
    let bad = StatusCode::BAD_REQUEST;
    let routes = [
        ("/api/identity/login-with-magic-link", "magicLinkToken"),
        ("/api/identity/sign-up-invitation", "invitationToken"),
        ("/api/identity/sign-up-invitation/sso", "invitationToken"),
        ("/api/identity/verify-email", "verificationToken"),
        ("/api/identity/reset-password", "resetPasswordToken"),
    ];
    for (route, other_name) in routes {
        assert_eq!(status(&app, route, json!({ "data": {} }), &[]).await, bad);
        let body = json!({ "data": { other_name: "no-such-token", "password": "Pass-1" } });
        assert_eq!(status(&app, route, body, &[]).await, bad, "{route}");
    }
    let dashboard = "/api/dashboard/private-user";
    let reset = format!("{dashboard}/reset-password/{DASHBOARD}");
    assert_eq!(status(&app, &reset, json!({ "data": {} }), &[]).await, bad);

    // A sign-in link's code: missing, unknown, and naming nobody.
    let exchange = format!("{dashboard}/exchange-login-code/{DASHBOARD}");
    assert_eq!(
        status(&app, &exchange, json!({ "data": {} }), &[]).await,
        bad
    );
    let unknown = json!({ "data": { "code": "unknown" } });
    assert_eq!(status(&app, &exchange, unknown, &[]).await, bad);
    let key = format!("private-login-code-Dashboard-{DASHBOARD}-ghost");
    app.challenges
        .set(&key, "no-such-user".to_string(), Duration::from_secs(60))
        .await?;
    let ghost = json!({ "data": { "loginCode": "ghost" } });
    let ghost_status = status(&app, &exchange, ghost, &[]).await;
    assert_eq!(ghost_status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn second_factor_routes_refuse_a_missing_code_and_read_it_by_its_node_name() -> TestResult {
    let app = App::new()?;
    app.store
        .upsert_user(user("two@example.com", "Two-Password-1")?)
        .await?;
    let credentials = |extra: Value| {
        let mut data = json!({ "email": "two@example.com", "password": "Two-Password-1" });
        if let (Some(data), Value::Object(extra)) = (data.as_object_mut(), extra) {
            data.extend(extra);
        }
        json!({ "data": data })
    };
    for (route, name) in [
        ("/api/identity/verify-totp-auth", "code"),
        ("/api/identity/verify-totp-enrolment", "code"),
        ("/api/identity/verify-backup-code", "backupCode"),
    ] {
        let missing = status(&app, route, credentials(json!({})), &[]).await;
        assert_eq!(missing, StatusCode::BAD_REQUEST, "{route}");
        let named = credentials(json!({ name: "000000" }));
        assert_eq!(
            status(&app, route, named, &[]).await,
            StatusCode::BAD_REQUEST
        );
    }

    // A security key the account never registered.
    let account = app
        .store
        .find_user_by_email("two@example.com")
        .await?
        .ok_or("account")?;
    let key = challenge_keys::security_key_login(&account.id);
    app.challenges
        .set(&key, "challenge".to_string(), Duration::from_secs(60))
        .await?;
    let assertion = json!({
        "id": "not-registered",
        "rawId": "not-registered",
        "type": "public-key",
        "response": { "clientDataJSON": "e30", "authenticatorData": "AA", "signature": "AA" },
    });
    let body = credentials(json!({ "credential": assertion }));
    let unregistered = status(&app, "/api/identity/verify-webauthn-auth", body, &[]).await;
    assert_eq!(unregistered, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn passkey_routes_refuse_another_origin_and_an_unreadable_or_unknown_key() -> TestResult {
    let app = App::new()?;
    let elsewhere = [("origin", "https://elsewhere.example.com")];
    for route in [
        "/api/identity/passkey-login",
        "/api/identity/mobile-passkey-enrolment-options",
    ] {
        let refused = status(&app, route, json!({ "data": {} }), &elsewhere).await;
        assert_ne!(refused, StatusCode::OK, "{route}");
    }
    for credential in [
        json!("unreadable"),
        json!({
            "id": "unknown",
            "rawId": "unknown",
            "type": "public-key",
            "response": { "clientDataJSON": "e30", "authenticatorData": "AA", "signature": "AA" },
        }),
    ] {
        let (_, headers, _) = app
            .post(
                "/api/identity/passkey-login-options",
                json!({}),
                &[("origin", ORIGIN)],
            )
            .await?;
        let cookie = cookies_of(&headers);
        assert!(cookie.contains(cookie_names::PASSKEY_LOGIN));
        let body = json!({ "data": { "credential": credential } });
        let headers = [("origin", ORIGIN), ("cookie", cookie.as_str())];
        let refused = status(&app, "/api/identity/passkey-login", body, &headers).await;
        assert_eq!(refused, StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[tokio::test]
async fn sign_out_ends_what_it_can_read_and_nothing_else() -> TestResult {
    let app = App::new()?;
    app.store
        .upsert_user(user("out@example.com", "Out-Password-1")?)
        .await?;
    let (_, _, signed_in) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "out@example.com", "password": "Out-Password-1" } }),
            &[],
        )
        .await?;
    let token = signed_in["token"].as_str().ok_or("token")?;

    // Lower-case "bearer" is read as Node's header parser reads it.
    let bearer = format!("bearer {token}");
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/sessions")
        .header(header::AUTHORIZATION, bearer)
        .body(Body::empty())?;
    assert_eq!(app.send(request).await?.0, StatusCode::OK);

    let unreadable_sign_out = format!("{}=not-a-token", cookie_names::USER_SIGN_OUT);
    for headers in [
        vec![("cookie", unreadable_sign_out.as_str())],
        vec![("authorization", "Bearer not-a-token")],
        vec![],
    ] {
        let signed_out = status(&app, "/api/identity/logout", json!({}), &headers).await;
        assert_eq!(signed_out, StatusCode::OK);
    }
    let account = app
        .store
        .find_user_by_email("out@example.com")
        .await?
        .ok_or("account")?;
    assert_eq!(app.store.list_user_sessions(&account.id).await?.len(), 1);
    app.store.mark_session_reauthenticated("no-such-session");

    // Nor does an address with no account, or one already verified.
    let nobody = json!({ "data": { "email": "nobody@example.com" } });
    let resent = status(&app, "/api/identity/resend-verification-email", nobody, &[]).await;
    assert_eq!(resent, StatusCode::OK);
    let resend = json!({ "data": { "email": "out@example.com" } });
    let resent = status(&app, "/api/identity/resend-verification-email", resend, &[]).await;
    assert_eq!(resent, StatusCode::OK);
    let account = app
        .store
        .find_user_by_email("out@example.com")
        .await?
        .ok_or("account")?;
    assert!(account.email_verification_token.is_none());
    Ok(())
}

#[tokio::test]
async fn sign_in_methods_list_the_providers_of_their_scope() -> TestResult {
    let app = App::new()?;
    app.store.seed_saml_provider(saml("global-saml", None));
    app.store.seed_oidc_provider(oidc("global-oidc", None));
    app.store
        .seed_saml_provider(saml("project-saml", Some(PROJECT)));
    app.store
        .seed_oidc_provider(oidc("project-oidc", Some(PROJECT)));
    app.store
        .seed_saml_provider(saml("dashboard-saml", Some(DASHBOARD)));
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: DASHBOARD.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://dashboards.example.com/d".to_string(),
    });

    let names = |body: &Value, list: &str| -> Vec<String> {
        body[list]
            .as_array()
            .map(|providers| {
                providers
                    .iter()
                    .filter_map(|p| p["_id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let read = |bytes: Vec<u8>| serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
    let (_, _, global) = app.get("/api/identity/sign-in-methods", &[]).await?;
    let global = read(global);
    assert_eq!(names(&global, "globalSamlProviders"), ["global-saml"]);
    assert_eq!(names(&global, "globalOidcProviders"), ["global-oidc"]);
    let uri = format!("/api/identity/project-sign-in-methods/{PROJECT}");
    let (_, _, project) = app.get(&uri, &[]).await?;
    let project = read(project);
    assert_eq!(names(&project, "samlProviders"), ["project-saml"]);
    assert_eq!(names(&project, "oidcProviders"), ["project-oidc"]);
    let uri = format!("/api/dashboard/private-user/sign-in-methods/{DASHBOARD}");
    let (_, _, dashboard) = app.post(&uri, json!({}), &[]).await?;
    assert_eq!(names(&dashboard, "samlProviders"), ["dashboard-saml"]);

    // An invitation lists its project's providers, and confirming it for
    // an address with no account has no one to record.
    for (token, email) in [
        ("with-account", "invited@example.com"),
        ("without", "new@example.com"),
    ] {
        app.store.seed_invitation(InvitationRecord {
            token: token.to_string(),
            project_id: PROJECT.to_string(),
            team_id: "team".to_string(),
            email: email.to_string(),
            accepted: false,
        });
    }
    app.store
        .upsert_user(user("invited@example.com", "Invited-Password-1")?)
        .await?;
    let (_, _, sso) = app
        .post(
            "/api/identity/sign-up-invitation/sso",
            json!({ "data": { "token": "with-account" } }),
            &[],
        )
        .await?;
    assert_eq!(names(&sso, "samlProviders"), ["project-saml"]);
    assert_eq!(names(&sso, "oidcProviders"), ["project-oidc"]);
    for token in ["with-account", "without"] {
        let body = json!({ "data": { "token": token } });
        let confirmed = status(&app, "/api/identity/invitation-sso-sign-in", body, &[]).await;
        assert_eq!(confirmed, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn unconfigured_providers_and_setup_tokens_are_refused() -> TestResult {
    let app = App::new()?;
    for route in [
        "/api/identity/google/sign-in",
        "/api/identity/google/callback?code=c&state=s",
        "/api/identity/microsoft/sign-in",
        "/api/identity/microsoft/callback?code=c&state=s",
    ] {
        assert_eq!(
            get_status(&app, route).await,
            StatusCode::BAD_REQUEST,
            "{route}"
        );
    }

    // With no setup token set, the first account needs none.
    let first = "/api/identity/first-account";
    let none_needed = status(&app, first, json!({ "data": {} }), &[]).await;
    assert_eq!(none_needed, StatusCode::BAD_REQUEST);
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some("setup-secret".to_string()),
        ..GlobalAuthSettings::default()
    });
    assert_eq!(
        status(&app, first, json!({ "data": {} }), &[]).await,
        StatusCode::BAD_REQUEST
    );
    let wrong = json!({ "data": { "token": "wrong", "email": "a@example.com" } });
    let (refused, _, why) = app.post(first, wrong, &[]).await?;
    assert_eq!(refused, StatusCode::BAD_REQUEST);
    assert_eq!(why["message"], "Invalid setup token.");

    // A private session whose person is gone refreshes nothing, and a
    // sign-out with no session has nothing to end.
    let session = app
        .store
        .create_private_session(PrivateResourceKind::Dashboard, DASHBOARD, "gone")
        .await?;
    let cookie = format!(
        "{}={}",
        cookie_names::dashboard_private_user_refresh_token_cookie(DASHBOARD),
        session.refresh_token
    );
    let refresh = format!("/api/dashboard/private-user/refresh-token/{DASHBOARD}");
    let refreshed = status(&app, &refresh, json!({}), &[("cookie", cookie.as_str())]).await;
    assert_eq!(refreshed, StatusCode::UNAUTHORIZED);
    let logout = format!("/api/dashboard/private-user/logout/{DASHBOARD}");
    assert_eq!(status(&app, &logout, json!({}), &[]).await, StatusCode::OK);
    Ok(())
}
