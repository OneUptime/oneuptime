//! The Identity routes' refusals and alternate field names, each as the
//! route answers it.
use crate::f5_common::{cookies_of, private_user, user, App, TestResult};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use ou_auth::crypto_tokens::cookie_names;
use ou_auth::first_admin;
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
const TEAM: &str = "8b9c0d1e-2f3a-4b4c-9d6e-7f8a9b0c1d2e";
const GLOBAL_SAML: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const GLOBAL_OIDC: &str = "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e";
const PROJECT_SAML: &str = "3c4d5e6f-7a8b-4c9d-8e1f-2a3b4c5d6e7f";
const PROJECT_OIDC: &str = "4d5e6f7a-8b9c-4d0e-9f2a-3b4c5d6e7f8a";
const DASHBOARD_SAML: &str = "5e6f7a8b-9c0d-4e1f-8a3b-4c5d6e7f8a9b";
/// Invitations, as Node names them: by their team membership's ID.
const WITH_ACCOUNT: &str = "6f7a8b9c-0d1e-4f2a-9b4c-5d6e7f8a9b0c";
const WITHOUT: &str = "7a8b9c0d-1e2f-4a3b-8c5d-6e7f8a9b0c1d";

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
        signature_method: None,
        digest_method: None,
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
        issuer_url: "https://idp.example.com".to_string(),
        authorization_endpoint: "https://idp.example.com/authorize".to_string(),
        client_id: "client".to_string(),
        client_secret: "secret".to_string(),
        scopes: "openid email profile".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        sign_out_of_identity_provider: false,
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

async fn every_token_route_refuses_a_missing_token_and_reads_its_other_name() -> TestResult {
    let app = App::new()?;
    let bad = StatusCode::BAD_REQUEST;
    let routes = [
        ("/api/identity/login-with-magic-link", "magicLinkToken"),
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
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: DASHBOARD.to_string(),
        project_id: DASHBOARD.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://dashboards.example.com/d".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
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
    let token = signed_in["_miscData"]["accessToken"]
        .as_str()
        .ok_or("token")?;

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
    Ok(())
}

async fn sign_in_methods_list_the_providers_of_their_scope() -> TestResult {
    let app = App::new()?;
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: DASHBOARD.to_string(),
        project_id: DASHBOARD.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://dashboards.example.com/d".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    app.store.seed_project(PROJECT, vec![], None);
    app.store.seed_saml_provider(saml(GLOBAL_SAML, None));
    app.store.seed_oidc_provider(oidc(GLOBAL_OIDC, None));
    app.store
        .seed_saml_provider(saml(PROJECT_SAML, Some(PROJECT)));
    app.store
        .seed_oidc_provider(oidc(PROJECT_OIDC, Some(PROJECT)));
    app.store
        .seed_saml_provider(saml(DASHBOARD_SAML, Some(DASHBOARD)));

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
    // Node's shape: one list, each provider with its type, by name.
    let listed = |body: &Value| -> Vec<(String, String)> {
        body["ssoProviders"]
            .as_array()
            .map(|providers| {
                providers
                    .iter()
                    .map(|p| (p["type"].to_string(), p["id"].to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let pair = |kind: &str, id: &str| (json!(kind).to_string(), json!(id).to_string());
    let (_, _, global) = app.get("/api/identity/sign-in-methods", &[]).await?;
    let server_wide = [
        pair("GlobalOIDC", GLOBAL_OIDC),
        pair("GlobalSSO", GLOBAL_SAML),
    ];
    assert_eq!(listed(&read(global)), server_wide);
    let uri = format!("/api/identity/project-sign-in-methods/{PROJECT}");
    let (_, _, project) = app.get(&uri, &[]).await?;
    let mut offered = vec![
        pair("ProjectOIDC", PROJECT_OIDC),
        pair("ProjectSSO", PROJECT_SAML),
    ];
    offered.extend(server_wide);
    assert_eq!(listed(&read(project)), offered);
    let uri = format!("/api/dashboard/private-user/sign-in-methods/{DASHBOARD}");
    let (_, _, dashboard) = app.post(&uri, json!({}), &[]).await?;
    assert_eq!(names(&dashboard, "samlProviders"), [DASHBOARD_SAML]);

    // An invitation lists its project's providers, and confirming it for
    // an address with no account has no one to record.
    app.store
        .upsert_user(user("invited@example.com", "Invited-Password-1")?)
        .await?;
    for (token, email) in [
        (WITH_ACCOUNT, "invited@example.com"),
        (WITHOUT, "new@example.com"),
    ] {
        app.store.seed_invitation(InvitationRecord {
            token: token.to_string(),
            project_id: PROJECT.to_string(),
            team_id: TEAM.to_string(),
            email: email.to_string(),
            accepted: false,
        });
    }
    let (st, _, sso) = app
        .post(
            "/api/identity/sign-up-invitation/sso",
            json!({ "email": "invited@example.com", "token": WITH_ACCOUNT, "projectId": PROJECT }),
            &[],
        )
        .await?;
    // Node answers every /sign-up-invitation/sso request alike (`200 OK {}`, #13904).
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sso, json!({}));
    for token in [WITH_ACCOUNT, WITHOUT] {
        let body = json!({ "data": { "token": token } });
        let confirmed = status(&app, "/api/identity/invitation-sso-sign-in", body, &[]).await;
        assert_eq!(confirmed, StatusCode::OK);
    }
    Ok(())
}

async fn unconfigured_providers_and_setup_tokens_are_refused() -> TestResult {
    let app = App::new()?;
    // A provider the server does not offer is a page that says so
    // (r2_identity's provider_pages reads it).
    for route in [
        "/api/identity/google/sign-in",
        "/api/identity/google/callback?code=c&state=s",
        "/api/identity/microsoft/sign-in",
        "/api/identity/microsoft/callback?code=c&state=s",
    ] {
        assert_eq!(get_status(&app, route).await, StatusCode::OK, "{route}");
    }

    // /first-account only says the server awaits its first account, which
    // signs up with the server's setup token.
    let first = "/api/identity/first-account";
    let (awaits, _, answer) = app.post(first, json!({ "data": {} }), &[]).await?;
    assert_eq!(awaits, StatusCode::OK);
    assert_eq!(answer, json!({ "isAwaitingFirstAccount": true }));
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some("setup-secret".to_string()),
        ..GlobalAuthSettings::default()
    });
    let wrong = json!({
        "data": { "email": "a@example.com", "password": "First-Password-1", "name": "A" },
        "miscDataProps": { "setupToken": "wrong" },
    });
    let (refused, _, why) = app.post("/api/identity/signup", wrong, &[]).await?;
    assert_eq!(refused, StatusCode::BAD_REQUEST);
    assert_eq!(why["message"], first_admin::SETUP_TOKEN_WRONG_MESSAGE);

    // A private session whose person is gone refreshes nothing, and a
    // sign-out with no session has nothing to end.
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: DASHBOARD.to_string(),
        project_id: DASHBOARD.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://dashboards.example.com/d".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    let kind = PrivateResourceKind::Dashboard;
    let gone = private_user(kind, DASHBOARD, "gone@example.com", "Gone-Password-1")?;
    let gone = app.store.upsert_private_user(gone).await?;
    let session = app
        .store
        .create_private_session(kind, DASHBOARD, &gone.id)
        .await?;
    app.store.remove_private_user(&gone.id);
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

ou_auth::twin_tests!(
    every_token_route_refuses_a_missing_token_and_reads_its_other_name,
    second_factor_routes_refuse_a_missing_code_and_read_it_by_its_node_name,
    passkey_routes_refuse_another_origin_and_an_unreadable_or_unknown_key,
    sign_out_ends_what_it_can_read_and_nothing_else,
    sign_in_methods_list_the_providers_of_their_scope,
    unconfigured_providers_and_setup_tokens_are_refused,
);
