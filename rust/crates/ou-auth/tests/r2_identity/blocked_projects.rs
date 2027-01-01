//! A project a master admin has blocked signs nobody in through its own providers, and its single
//! sign-on manages nobody's sign-in: its people go on in their other projects. Whoever signed in
//! before the block signs out as ever.

use crate::account_links::token_of;
use crate::common::{query_value, sends_email, user, App, Idp, TestResult};
use crate::common::{HOST, PROJECT, PROVIDER, SECRET, TEAM};
use crate::oidc_checks::{finish_on_page, project_provider, start, Es256, Fallible, Provider};
use crate::oidc_checks::{Started, DISCOVERY, TOKEN};
use crate::sso_confirmation::confirm_page;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use bytes::Bytes;
use chrono::Utc;
use http::HeaderMap;
use ou_auth::oidc::{OidcHttpFetcher, OidcHttpResponse};
use ou_auth::router::{GlobalAuthSettings, IdentityStore, OidcProviderConfig, SsoDomainRecord};
use ou_auth::testing::{TwinResult, TwinStore};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

const ADA: &str = "ada@example.com";
const OTHER: &str = "6f4a5b7c-8d9e-4f0a-91b2-3d4e5f6a7b8c";

/// The identity provider of `PROJECT`, which a master admin blocks while it is asked for a token,
/// where the test gave it the store to do so in.
#[derive(Debug, Default)]
struct IdentityProvider {
    answers: Provider,
    blocks_in: OnceLock<Arc<TwinStore>>,
}

#[async_trait]
impl OidcHttpFetcher for IdentityProvider {
    async fn fetch(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        if let Some(store) = self.blocks_in.get().filter(|_| url == TOKEN) {
            store.set_project_blocked(PROJECT, true);
        }
        self.answers.fetch(method, url, headers, body).await
    }
}

/// `PROJECT` with a SAML and an OpenID Connect provider of its own.
struct Server {
    app: App,
    saml: Idp,
    idp: Arc<IdentityProvider>,
    es256: Es256,
    oidc: OidcProviderConfig,
}

impl Server {
    fn new() -> Fallible<Self> {
        Self::with(AuthConfig::new(HOST, HttpProtocol::Https, SECRET))
    }

    fn cloud() -> Fallible<Self> {
        let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
        config.is_billing_enabled = true;
        Self::with(config)
    }

    fn with(config: AuthConfig) -> Fallible<Self> {
        let idp = Arc::new(IdentityProvider::default());
        let es256 = Es256::new(&idp.answers)?;
        let app = App::with_fetcher(config, idp.clone())?;
        let saml = Idp::new()?;
        app.seed_project_saml(&saml, 10);
        let oidc = project_provider("https://idp.example.com");
        app.store.seed_oidc_provider(oidc.clone());
        Ok(Self {
            app,
            saml,
            idp,
            es256,
            oidc,
        })
    }

    /// How many sessions `email`'s account has.
    async fn sessions(&self, email: &str) -> Fallible<usize> {
        let account = self.app.account(email).await?;
        Ok(self.app.store.list_user_sessions(&account.id).await?.len())
    }

    /// What `uri` is answered: its status, and the refusal it says, or its JSON.
    async fn get(&self, uri: &str) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::HOST, HOST)
            .body(Body::empty())?;
        let (status, _, body) = self.app.send(request).await?;
        Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
    }

    /// Where the OpenID Connect provider's sign-in starts.
    fn oidc_start(&self) -> String {
        format!("/api/identity/oidc/{PROJECT}/{}", self.oidc.id)
    }

    /// The OpenID Connect provider sends Ada back from the sign-in `started`.
    async fn oidc_sends_back(
        &self,
        started: &Started,
    ) -> Fallible<(StatusCode, HeaderMap, String)> {
        let now = Utc::now().timestamp();
        let id_token = self.es256.sign(&json!({
            "iss": "https://idp.example.com",
            "sub": "ada-1",
            "aud": "client-1",
            "exp": now + 300,
            "iat": now,
            "nonce": started.nonce,
            "email": ADA,
            "email_verified": true,
        }))?;
        let answer = json!({ "id_token": id_token, "access_token": "at-1" });
        self.idp.answers.set(TOKEN, &answer)?;
        let callback = format!("/api/identity/oidc-callback/{PROJECT}/{}", self.oidc.id);
        finish_on_page(&self.app, &callback, started).await
    }
}

/// What a refusal says.
fn refusal(body: &[u8]) -> Option<String> {
    let answer: Value = serde_json::from_slice(body).ok()?;
    answer["message"].as_str().map(ToString::to_string)
}

/// Neither where a person sets out nor where the provider sends them back, one who had set out
/// before the block included. Unblocked, the project signs its people in again.
async fn nobody_signs_in_through_a_blocked_projects_providers() -> TestResult {
    let server = Server::new()?;
    let (app, store) = (&server.app, &server.app.store);
    store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    let (saml_start, oidc_start) = (
        format!("/api/identity/sso/{PROJECT}/{PROVIDER}"),
        server.oidc_start(),
    );
    let started = start(app, &oidc_start).await?;

    store.set_project_blocked(PROJECT, true);
    for (uri, words) in [
        (&saml_start, "SSO Config not found"),
        (&oidc_start, "OIDC Config not found"),
    ] {
        let refused = (StatusCode::BAD_REQUEST, json!({ "message": words }));
        assert_eq!(server.get(uri).await?, refused, "{uri}");
    }
    let (status, _, body) = app.saml_sign_in(&server.saml, ADA).await?;
    let told = refusal(&body);
    assert_eq!(
        (status, told.as_deref()),
        (StatusCode::BAD_REQUEST, Some("SSO Config not found"))
    );
    let (status, _, body) = server.oidc_sends_back(&started).await?;
    let told = refusal(body.as_bytes());
    assert_eq!(
        (status, told.as_deref()),
        (StatusCode::BAD_REQUEST, Some("OIDC Config not found"))
    );
    assert_eq!(server.sessions(ADA).await?, 0);

    store.set_project_blocked(PROJECT, false);
    assert_eq!(server.get(&saml_start).await?.0, StatusCode::FOUND);
    let (status, _, _) = app.saml_sign_in(&server.saml, ADA).await?;
    assert_eq!(status, StatusCode::FOUND);
    let started = start(app, &oidc_start).await?;
    let (status, _, body) = server.oidc_sends_back(&started).await?;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    assert_eq!(server.sessions(ADA).await?, 2);
    Ok(())
}

/// The identity provider decides how long its answer takes: a project blocked meanwhile signs
/// nobody in with it.
async fn a_project_blocked_while_its_provider_answers_signs_nobody_in() -> TestResult {
    let server = Server::new()?;
    let (app, store) = (&server.app, &server.app.store);
    store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    let started = start(app, &server.oidc_start()).await?;
    let blocks_in = server.idp.blocks_in.set(store.clone());
    blocks_in.map_err(|_| "it has a store already")?;
    let (status, headers, body) = server.oidc_sends_back(&started).await?;
    assert_eq!(server.sessions(ADA).await?, 0, "{status} {headers:?}");
    let told = refusal(body.as_bytes());
    assert_eq!(
        (status, told.as_deref()),
        (StatusCode::BAD_REQUEST, Some("OIDC Config not found"))
    );
    Ok(())
}

/// A session its provider gave before the block is signed out of the provider too, as the
/// provider asks.
async fn a_blocked_projects_people_sign_out_of_their_provider_as_before() -> TestResult {
    let server = Server::new()?;
    let (app, store) = (&server.app, &server.app.store);
    let sign_out = "https://idp.example.com/logout";
    let mut discovery = server.idp.answers.get(DISCOVERY)?;
    discovery["end_session_endpoint"] = json!(sign_out);
    server.idp.answers.set(DISCOVERY, &discovery)?;
    store.seed_oidc_provider(OidcProviderConfig {
        sign_out_of_identity_provider: true,
        ..server.oidc.clone()
    });
    let started = start(app, &server.oidc_start()).await?;
    let (status, headers, body) = server.oidc_sends_back(&started).await?;
    assert_eq!(status, StatusCode::FOUND, "{body}");
    let cookies: Vec<&str> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
        .collect();

    store.set_project_blocked(PROJECT, true);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/logout")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookies.join("; "))
        .body(Body::from("{}"))?;
    let (status, _, body) = app.send(request).await?;
    let answer: Value = serde_json::from_slice(&body)?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let url = answer["identityProviderSignOutUrl"].as_str();
    assert!(url.is_some_and(|url| url.starts_with(sign_out)), "{answer}");
    assert_eq!(server.sessions(ADA).await?, 0);
    Ok(())
}

/// Asks for a link to choose a new password for `email`'s account, and answers its token, if one
/// was sent.
async fn password_link(app: &App, email: &str) -> Fallible<Option<String>> {
    let before = app.outbox().await?.len();
    let asked = json!({ "data": { "email": email } });
    let (status, _, answer) = app.post("/api/identity/forgot-password", asked).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})), "{email}");
    let sent = app.outbox().await?;
    let link = sent
        .get(before)
        .map(|mail| token_of(mail, "reset-password"));
    link.transpose()
}

/// Whoever a blocked project managed chooses a password and signs in with it, for their other
/// projects. Whom another project manages has none, as before; and nobody gets to be managed by a
/// block: a project that leaves its people their own sign-in does so while it is blocked too.
async fn a_blocked_projects_single_sign_on_manages_nobodys_sign_in() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    sends_email(&app);
    let store = &app.store;
    let (other_team, open) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let open_team = Uuid::new_v4().to_string();
    for (project, team) in [
        (PROJECT, TEAM),
        (OTHER, other_team.as_str()),
        (open.as_str(), open_team.as_str()),
    ] {
        store.seed_project(project, vec![team.to_string()], None);
    }
    store.seed_project_managing_sign_in_with_sso(PROJECT);
    store.seed_project_managing_sign_in_with_sso(OTHER);
    let mut accounts = Vec::new();
    for (email, projects) in [
        (ADA, vec![(PROJECT, TEAM)]),
        (
            "bo@example.com",
            vec![(PROJECT, TEAM), (OTHER, other_team.as_str())],
        ),
        (
            "cy@example.com",
            vec![
                (open.as_str(), open_team.as_str()),
                (OTHER, other_team.as_str()),
            ],
        ),
    ] {
        let account = store.upsert_user(user(email, "Old-Password-1")?).await?;
        for (project, team) in projects {
            let teams = [team.to_string()];
            store
                .add_user_to_project_teams(project, &account.id, &teams)
                .await?;
        }
        accounts.push(account);
    }
    let [ada, bo, cy] = accounts.as_slice() else {
        return Err("three accounts".into());
    };
    let is_managed = async || {
        Ok::<_, AuthError>((
            store.is_user_managed_by_sso(ada).await?,
            store.is_user_managed_by_sso(bo).await?,
            store.is_user_managed_by_sso(cy).await?,
        ))
    };
    assert_eq!(is_managed().await?, (true, true, false));
    assert_eq!(password_link(&app, ADA).await?, None);

    store.set_project_blocked(PROJECT, true);
    store.set_project_blocked(&open, true);
    assert_eq!(is_managed().await?, (false, true, false));
    let token = password_link(&app, ADA).await?.ok_or("no link for Ada")?;
    assert_eq!(password_link(&app, "bo@example.com").await?, None);
    let chosen = json!({ "resetPasswordToken": token, "password": "New-Password-2027!" });
    let (status, _, answer) = app
        .post("/api/identity/reset-password", json!({ "data": chosen }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let sign_in = json!({ "email": ADA, "password": "New-Password-2027!" });
    let (status, _, answer) = app
        .post("/api/identity/login", json!({ "data": sign_in }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    store.set_project_blocked(PROJECT, false);
    store.set_project_blocked(&open, false);
    assert_eq!(is_managed().await?, (true, true, false));
    Ok(())
}

/// Nor are they offered: not to an address of its domain, not on its sign-in page, not in the
/// email with somebody's sign-in links, and not by the server's sign-in page.
async fn a_blocked_projects_providers_are_offered_to_nobody() -> TestResult {
    let server = Server::new()?;
    let (app, store) = (&server.app, &server.app.store);
    sends_email(app);
    store.name_project(PROJECT, "Acme");
    store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    store.seed_sso_domain(SsoDomainRecord {
        project_id: PROJECT.to_string(),
        domain: "example.com".to_string(),
        is_verified: true,
        saml_provider_ids: vec![PROVIDER.to_string()],
        oidc_provider_ids: vec![server.oidc.id.clone()],
    });
    let ada = store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    store
        .add_user_to_project_teams(PROJECT, &ada.id, &[TEAM.to_string()])
        .await?;
    for is_blocked in [false, true, false] {
        store.set_project_blocked(PROJECT, is_blocked);
        let offered = usize::from(!is_blocked);
        for route in ["service-provider-login", "service-provider-login-oidc"] {
            let uri = format!("/api/identity/{route}?email={ADA}");
            let (status, answer) = server.get(&uri).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let found = answer["data"].as_array().map(Vec::len);
            assert_eq!(found, Some(offered), "{route} {is_blocked}");
        }
        let uri = format!("/api/identity/project-sign-in-methods/{PROJECT}");
        let (status, answer) = server.get(&uri).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let listed = answer["ssoProviders"].as_array().map(Vec::len);
        assert_eq!(listed, Some(2 * offered), "{answer}");
        let (status, answer) = server.get("/api/identity/sign-in-methods").await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["hasProjectSsoProviders"], json!(!is_blocked));
        let before = app.extended_outbox().await?.len();
        let asked = json!({ "data": { "email": ADA } });
        let (status, _, answer) = app
            .post("/api/identity/send-sso-sign-in-links", asked)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let sent = app.extended_outbox().await?.len() - before;
        assert_eq!(sent, offered, "{is_blocked}");
    }
    Ok(())
}

/// A link that was emailed before the block confirms nothing.
async fn a_link_emailed_before_the_block_confirms_nothing() -> TestResult {
    let server = Server::cloud()?;
    let (app, store) = (&server.app, &server.app.store);
    let ada = store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    let (status, _, _) = app.saml_sign_in(&server.saml, ADA).await?;
    assert_eq!(status, StatusCode::OK);
    let sent = app.extended_outbox().await?;
    let link = sent.last().and_then(|mail| mail.link.clone());
    let link = link.ok_or("no link")?;
    let (token, signature) = (
        query_value(&link, "token")?,
        query_value(&link, "signature")?,
    );
    store.set_project_blocked(PROJECT, true);
    let body = json!({ "token": token, "signature": signature });
    let page = confirm_page(app, "saml", PROVIDER, body).await?;
    assert_eq!(page["title"], "Single sign-on is not available.");
    assert!(store.user_projects(&ada.id).await?.is_empty());
    Ok(())
}

/// A project that builds from before it was removed with its rows only marked as deleted signs
/// nobody in either. Removed, its providers go with it.
async fn a_deleted_projects_providers_sign_nobody_in() -> TestResult {
    let server = Server::new()?;
    let (app, store) = (&server.app, &server.app.store);
    store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    assert_eq!(server.sessions(ADA).await?, 0);
    let pool = store.postgres().ok_or("not over PostgreSQL")?.pool();
    for change in [
        r#"UPDATE "Project" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#,
        r#"DELETE FROM "Project" WHERE "_id" = $1::uuid"#,
    ] {
        sqlx::query(change).bind(PROJECT).execute(pool).await?;
        let (status, _, body) = app.saml_sign_in(&server.saml, ADA).await?;
        let told = refusal(&body);
        assert_eq!(
            (status, told.as_deref()),
            (StatusCode::BAD_REQUEST, Some("SSO Config not found"))
        );
        let (status, answer) = server.get(&server.oidc_start()).await?;
        assert_eq!(
            (status, answer["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some("OIDC Config not found"))
        );
    }
    assert_eq!(server.sessions(ADA).await?, 0);
    let left: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT count(*) FROM "ProjectSSO") + (SELECT count(*) FROM "ProjectOIDC")"#,
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

#[tokio::test]
async fn a_project_that_is_gone_signs_nobody_in() -> TwinResult {
    ou_auth::testing::postgres(a_deleted_projects_providers_sign_nobody_in()).await
}

ou_auth::twin_tests!(
    nobody_signs_in_through_a_blocked_projects_providers,
    a_project_blocked_while_its_provider_answers_signs_nobody_in,
    a_blocked_projects_people_sign_out_of_their_provider_as_before,
    a_blocked_projects_single_sign_on_manages_nobodys_sign_in,
    a_blocked_projects_providers_are_offered_to_nobody,
    a_link_emailed_before_the_block_confirms_nothing,
);
