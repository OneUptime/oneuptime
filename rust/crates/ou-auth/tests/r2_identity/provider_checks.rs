//! What a provider must be before anybody is sent to it or let in by it, and what its visitors
//! read when it is not.

use crate::common::{query_value, App, Idp, Logs, TestResult, HOST, PROJECT, SECRET, TEAM};
use crate::first_sign_ins::oidc_sign_in;
use crate::oidc_checks::{
    finish_on_page, project_provider, start, Es256, Fallible, Provider, DISCOVERY, TOKEN,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use http::HeaderMap;
use ou_auth::message_page;
use ou_auth::oidc::{OidcHttpFetcher, OidcHttpResponse};
use ou_auth::router::{
    IdentityStore, OidcProviderConfig, PrivateResourceConfig, PrivateResourceKind,
    SamlProviderConfig,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

const KEYS: &str = "https://idp.example.com/jwks";

/// What a `GET` of `uri` is answered: its status, and where it sends the browser or the JSON it
/// says.
async fn get(app: &App, uri: &str) -> Fallible<(StatusCode, String)> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, body) = app.send(request).await?;
    if let Some(location) = headers.get(header::LOCATION) {
        return Ok((status, location.to_str()?.to_string()));
    }
    let answer: Value = serde_json::from_slice(&body)?;
    let message = answer["message"].as_str().ok_or("no message")?;
    Ok((status, message.to_string()))
}

/// An OpenID Connect provider of each kind a server has, as `change` leaves it, and where a person
/// starts to sign in with it: `PROJECT`'s, the server's own, and a status page's, a dashboard's
/// and a form's, in that order.
fn seed_oidc_of_every_kind(app: &App, change: impl Fn(&mut OidcProviderConfig)) -> Vec<String> {
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let owners = [
        (Some(PROJECT.to_string()), "oidc", None),
        (None, "global-oidc", None),
        (
            Some(Uuid::new_v4().to_string()),
            "status-page-oidc",
            Some(PrivateResourceKind::StatusPage),
        ),
        (
            Some(Uuid::new_v4().to_string()),
            "dashboard-oidc",
            Some(PrivateResourceKind::Dashboard),
        ),
        (
            Some(Uuid::new_v4().to_string()),
            "form-oidc",
            Some(PrivateResourceKind::Form),
        ),
    ];
    let mut starts = Vec::new();
    for (owner, route, kind) in owners {
        if let (Some(kind), Some(resource)) = (kind, owner.as_deref()) {
            seed_page(app, kind, resource);
        }
        let mut provider = project_provider("https://idp.example.com");
        provider.owner_id = owner.clone();
        change(&mut provider);
        let owner = owner.map(|id| format!("/{id}")).unwrap_or_default();
        starts.push(format!("/api/identity/{route}{owner}/{}", provider.id));
        app.store.seed_oidc_provider(provider);
    }
    starts
}

/// A status page, dashboard or form that asks its visitors to sign in.
fn seed_page(app: &App, kind: PrivateResourceKind, resource: &str) {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource.to_string(),
        project_id: PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: "https://private.example.com/".to_string(),
        name: "Private".to_string(),
    });
}

fn app_with(fetcher: Arc<dyn OidcHttpFetcher>) -> Fallible<App> {
    App::with_fetcher(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), fetcher)
}

/// A provider that signs its ID tokens in ways OneUptime takes from nobody could sign nobody in:
/// its visitors read so at once, rather than after they signed in there.
async fn nobody_is_sent_to_a_provider_whose_tokens_could_not_be_checked() -> TestResult {
    let idp = Arc::new(Provider::default());
    Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    // The document says where to sign in, so each start reads it.
    let starts = seed_oidc_of_every_kind(&app, |provider| provider.authorization_endpoint.clear());
    let mut document = idp.get(DISCOVERY)?;
    for (signed_with, is_usable) in [
        (json!(["HS256"]), false),
        (json!(["none", "HS512"]), false),
        (json!(["HS256", "RS256"]), true),
        (Value::Null, true),
    ] {
        document["id_token_signing_alg_values_supported"] = signed_with.clone();
        idp.set(DISCOVERY, &document)?;
        for uri in &starts {
            let (status, answer) = get(&app, uri).await?;
            if is_usable {
                assert_eq!(status, StatusCode::FOUND, "{uri} {signed_with}: {answer}");
                assert!(answer.starts_with("https://idp.example.com/authorize?"));
            } else {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {signed_with}");
                assert_eq!(answer, "OIDC provider does not advertise any supported asymmetric ID token signing algorithm.");
            }
        }
    }
    Ok(())
}

/// The form of a provider shows the usual scopes and the usual claim in place of ones left empty:
/// its sign-ins ask for those scopes, and find the address in that claim.
async fn a_provider_without_scopes_or_a_claim_signs_people_in_with_the_usual_ones() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    for (empty, person) in [
        ("", ("ada@example.com", "Ada")),
        ("  ", ("bo@example.com", "Bo")),
    ] {
        let starts = seed_oidc_of_every_kind(&app, |provider| provider.scopes = empty.to_string());
        for uri in starts {
            let (status, location) = get(&app, &uri).await?;
            assert_eq!(status, StatusCode::FOUND, "{uri}: {location}");
            let asked = query_value(&location, "scope")?;
            assert_eq!(asked, "openid email profile", "{uri}");
        }
        let mut provider = project_provider("https://idp.example.com");
        provider.email_claim = empty.to_string();
        app.store.seed_oidc_provider(provider.clone());
        let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
        assert_eq!(status, StatusCode::FOUND, "{page}");
    }
    Ok(())
}

/// A provider that no request reaches.
#[derive(Debug)]
struct Unreachable(fn() -> AuthError);

#[async_trait]
impl OidcHttpFetcher for Unreachable {
    async fn fetch(
        &self,
        _method: Method,
        _url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        Err(self.0())
    }
}

/// Why a provider could not be reached is in the server's log. Its visitor, whom nobody has
/// signed in yet, reads what to do, and nothing of the server's network.
async fn a_provider_that_cannot_be_reached_is_told_without_its_address() -> TestResult {
    let refused = || {
        AuthError::ServiceUnavailable(
            "HTTP request failed: connect ECONNREFUSED 10.20.30.40:443".to_string(),
        )
    };
    let blocked = || AuthError::BadData("10.20.30.40 is an address of this server.".to_string());
    for why in [refused as fn() -> AuthError, blocked] {
        let app = app_with(Arc::new(Unreachable(why)))?;
        let starts = seed_oidc_of_every_kind(&app, |p| p.authorization_endpoint.clear());
        for uri in starts {
            let (logs, recording) = Logs::record();
            let (status, answer) = get(&app, &uri).await?;
            drop(recording);
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {answer}");
            assert_eq!(answer, "OneUptime could not reach this OpenID Connect provider, so nobody can sign in through it right now. Try again in a few minutes. If it keeps failing, ask your administrator to check the provider's Discovery URL.");
            assert!(logs.text().contains("10.20.30.40"), "{}", logs.text());
        }
    }
    Ok(())
}

/// A token is taken only when everything its header asks of a reader is understood here, and only
/// by a key that is for its algorithm.
async fn a_token_is_taken_as_its_header_and_its_key_say() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let plain = json!({"alg": "ES256", "typ": "JWT", "kid": "k1"});
    let asking = json!({
        "alg": "ES256", "typ": "JWT", "kid": "k1", "crit": ["valid-for"], "valid-for": 60,
    });
    let unknown = "The ID token's header names a critical extension that OneUptime does not know.";
    let no_key = "No matching public signing key found in JWKS.";
    let mut keys = idp.get(KEYS)?;
    for (header, key_is_for, refusal) in [
        (&plain, json!("ES256"), None),
        (&plain, Value::Null, None),
        (&plain, json!("ES384"), Some(no_key)),
        (&asking, json!("ES256"), Some(unknown)),
    ] {
        keys["keys"][0]["alg"] = key_is_for;
        idp.set(KEYS, &keys)?;
        let id = &provider.id;
        let started = start(&app, &format!("/api/identity/oidc/{PROJECT}/{id}")).await?;
        let now = Utc::now().timestamp();
        let claims = json!({
            "iss": "https://idp.example.com",
            "sub": "ada-1",
            "aud": "client-1",
            "exp": now + 300,
            "iat": now,
            "nonce": started.nonce,
            "email": "ada@example.com",
            "email_verified": true,
        });
        let id_token = es256.sign_with(header, &claims)?;
        idp.set(TOKEN, &json!({ "id_token": id_token }))?;
        let callback = format!("/api/identity/oidc-callback/{PROJECT}/{id}");
        let (logs, recording) = Logs::record();
        let (status, _, page) = finish_on_page(&app, &callback, &started).await?;
        drop(recording);
        let Some(refusal) = refusal else {
            assert_eq!(status, StatusCode::FOUND, "{header}: {page}");
            continue;
        };
        assert_eq!(status, StatusCode::BAD_REQUEST, "{header}");
        assert!(logs.text().contains(refusal), "{}", logs.text());
    }
    Ok(())
}

/// `uri` with its IDs in capital letters, as an address copied from another system may have them.
fn in_capitals(uri: &str) -> String {
    let parts: Vec<String> = uri
        .split('/')
        .map(|part| match Uuid::parse_str(part) {
            Ok(_) => part.to_uppercase(),
            Err(_) => part.to_string(),
        })
        .collect();
    parts.join("/")
}

/// An ID in capital letters names the record it names in small ones, wherever a sign-in through a
/// provider begins and ends.
async fn an_id_in_capital_letters_names_the_same_provider() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    app.knows("ada@example.com").await?;
    let mut starts = seed_oidc_of_every_kind(&app, |_| {});
    let saml = Idp::new()?;
    for place in app.seed_saml_of_every_kind(&saml) {
        starts.push(
            place
                .acs
                .replace("idp-login", "sso")
                .replace("/sso-sso", "/sso"),
        );
        let response = STANDARD.encode(saml.response(&place.sp, "ada@example.com")?);
        let acs = in_capitals(&place.acs);
        let (status, _, body) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
        let body = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::FOUND, "{acs}: {body}");
    }
    assert_eq!(starts.len(), 10);
    for uri in &starts {
        let uri = in_capitals(uri);
        assert!(uri.chars().any(|c| c.is_ascii_uppercase()), "{uri}");
        let (status, answer) = get(&app, &uri).await?;
        assert_eq!(status, StatusCode::FOUND, "{uri}: {answer}");
        assert!(answer.starts_with("https://idp.example.com/"), "{answer}");
    }

    // The provider sends the browser back to the address in small letters, whatever it came by.
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let id = &provider.id;
    let begin = in_capitals(&format!("/api/identity/oidc/{PROJECT}/{id}"));
    let callback = format!("/api/identity/oidc-callback/{PROJECT}/{id}");
    for callback in [callback.clone(), in_capitals(&callback)] {
        let started = start(&app, &begin).await?;
        let now = Utc::now().timestamp();
        let id_token = es256.sign(&json!({
            "iss": "https://idp.example.com",
            "sub": "ada-1",
            "aud": "client-1",
            "exp": now + 300,
            "iat": now,
            "nonce": started.nonce,
            "email": "ada@example.com",
            "email_verified": true,
        }))?;
        idp.set(TOKEN, &json!({ "id_token": id_token }))?;
        let (status, _, page) = finish_on_page(&app, &callback, &started).await?;
        assert_eq!(status, StatusCode::FOUND, "{callback}: {page}");
    }
    Ok(())
}

/// A SAML provider of `resource`, set up but for what `unset` names.
fn saml_provider_of(resource: &str, unset: &[&str]) -> SamlProviderConfig {
    let keep = |field: &str, value: &str| match unset.contains(&field) {
        true => String::new(),
        false => value.to_string(),
    };
    SamlProviderConfig {
        id: Uuid::new_v4().to_string(),
        owner_id: Some(resource.to_string()),
        name: "IdP".to_string(),
        description: String::new(),
        is_enabled: !unset.contains(&"on"),
        sign_on_url: keep("Sign On URL", "https://idp.example.com/sso"),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: keep("Issuer URL", "https://idp.example.com"),
        public_certificate_pem: keep("public certificate", "a certificate"),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

/// The visitors of a dashboard and of a form belong to no project's team: what is wrong with its
/// provider is told in words that say whom to ask (`DashboardSSO.ts`, `FormSSO.ts`,
/// `DashboardOIDC.ts`, `FormOIDC.ts`).
async fn a_dashboards_and_a_forms_visitors_read_what_is_wrong_and_whom_to_ask() -> TestResult {
    let app = App::new()?;
    for (kind, page) in [
        (PrivateResourceKind::Dashboard, "dashboard"),
        (PrivateResourceKind::Form, "form"),
    ] {
        let resource = Uuid::new_v4().to_string();
        seed_page(&app, kind, &resource);
        let refused = |words: String| (StatusCode::BAD_REQUEST, words);
        let names_none = |provider: &str| {
            refused(format!("This sign-in link names no {provider} provider. Open the {page}'s link and sign in from there."))
        };
        let off = |provider: &str| {
            refused(format!("This {provider} provider is not set up for this {page}, or is turned off. Ask the {page}'s team to check its Single Sign-On settings."))
        };
        let lacks = |provider: &str, part: &str, it: &str| {
            refused(format!("This {provider} provider has no {part}. Ask the {page}'s team to add {it} on the {page}'s Single Sign-On page."))
        };

        // SAML: where its sign-in starts, and where its answer is posted.
        let begin = |id: &str| format!("/api/identity/{page}-sso/{resource}/{id}");
        let acs = |id: &str| format!("/api/identity/{page}-idp-login/{resource}/{id}");
        let saml = "single sign-on";
        let gone = Uuid::new_v4().to_string();
        let told = [("not-an-id", names_none(saml)), (gone.as_str(), off(saml))];
        for (id, words) in &told {
            assert_eq!(get(&app, &begin(id)).await?, *words);
            assert_eq!(posted(&app, &acs(id), true).await?, *words);
        }
        for (unset, at_start, at_answer) in [
            (vec!["on"], Some(off(saml)), off(saml)),
            (
                vec!["Issuer URL", "Sign On URL", "public certificate"],
                Some(lacks(saml, "Sign On URL", "it")),
                lacks(saml, "Issuer URL", "it"),
            ),
            (
                vec!["Sign On URL", "public certificate"],
                Some(lacks(saml, "Sign On URL", "it")),
                lacks(saml, "Sign On URL", "it"),
            ),
            (
                vec!["public certificate"],
                None,
                lacks(saml, "public certificate", "it"),
            ),
        ] {
            let provider = saml_provider_of(&resource, &unset);
            app.store.seed_saml_provider(provider.clone());
            let answer = get(&app, &begin(&provider.id)).await?;
            match at_start {
                Some(words) => assert_eq!(answer, words, "{unset:?}"),
                None => assert_eq!(answer.0, StatusCode::FOUND, "{unset:?}"),
            }
            let answer = posted(&app, &acs(&provider.id), true).await?;
            assert_eq!(answer, at_answer, "{unset:?}");
        }
        let nothing = format!("The identity provider sent no SAML response. Open the {page}'s link and sign in again.");
        let answer = posted(&app, &acs(&gone), false).await?;
        assert_eq!(answer, refused(nothing));

        // OpenID Connect: where its sign-in starts.
        let begin = |id: &str| format!("/api/identity/{page}-oidc/{resource}/{id}");
        let oidc = "OpenID Connect";
        for (id, words) in [("not-an-id", names_none(oidc)), (gone.as_str(), off(oidc))] {
            assert_eq!(get(&app, &begin(id)).await?, words);
        }
        let mut provider = project_provider("https://idp.example.com");
        provider.owner_id = Some(resource.clone());
        provider.client_secret.clear();
        app.store.seed_oidc_provider(provider.clone());
        let no_client = lacks(oidc, "client ID or client secret", "them");
        assert_eq!(get(&app, &begin(&provider.id)).await?, no_client);
        provider.discovery_url.clear();
        app.store.seed_oidc_provider(provider.clone());
        let no_document = lacks(oidc, "Discovery URL", "it");
        assert_eq!(get(&app, &begin(&provider.id)).await?, no_document);
    }
    Ok(())
}

/// What a form posted to `acs`, with a SAML response (`answers`) or without, is answered.
async fn posted(app: &App, acs: &str, answers: bool) -> Fallible<(StatusCode, String)> {
    let response = STANDARD.encode("<samlp:Response/>");
    let fields = [("SAMLResponse", response.as_str()), ("RelayState", "x")];
    let fields = if answers { &fields[..] } else { &fields[1..] };
    let (status, _, body) = app.post_form(acs, fields).await?;
    let answer: Value = serde_json::from_slice(&body)?;
    let message = answer["message"].as_str().ok_or("no message")?;
    Ok((status, message.to_string()))
}

/// Somebody new whom an OpenID Connect provider without teams sends reads which kind of provider
/// their admin has to add teams to.
async fn a_provider_without_teams_is_named_by_its_kind() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let mut provider = project_provider("https://idp.example.com");
    provider.default_team_ids.clear();
    app.store.seed_oidc_provider(provider.clone());
    let person = ("ada@example.com", "Ada");
    let answer = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
    let page = message_page::render(
        "No teams added.",
        "No teams have been added to this OIDC config. Please contact your admin and have default teams added.",
    );
    assert_eq!(answer, (StatusCode::OK, page));
    Ok(())
}

/// A session keeps the name and the session its SAML provider gave only for a provider whose
/// **Sign Out of the Identity Provider Too** is on: nothing else reads them.
async fn a_session_keeps_what_its_provider_gave_only_to_sign_out_there() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let places = app.seed_saml_of_every_kind(&idp);
    let email = "ada@example.com";
    app.knows(email).await?;
    let mut known = HashSet::new();
    // A project's provider, which joins her to the project, and the server's own sign people in to
    // the Dashboard.
    for place in places.iter().take(2) {
        let mut provider = crate::common::saml_provider(&place.provider, &idp, &[TEAM]);
        provider.owner_id = place.owner.clone();
        for signs_out in [false, true] {
            provider.sign_out_of_identity_provider = signs_out;
            provider.sign_out_url = Some("https://idp.example.com/slo".to_string());
            app.store.seed_saml_provider(provider.clone());
            let response = STANDARD.encode(idp.response(&place.sp, email)?);
            let fields = [("SAMLResponse", response.as_str())];
            let (status, _, body) = app.post_form(&place.acs, &fields).await?;
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, StatusCode::FOUND, "{}: {body}", place.acs);
            let account = app.account(email).await?;
            let sessions = app.store.list_user_sessions(&account.id).await?;
            let kept: Vec<bool> = sessions
                .into_iter()
                .filter(|session| known.insert(session.id.clone()))
                .map(|session| session.saml_sign_in.is_some())
                .collect();
            assert_eq!(kept, [signs_out], "{}", place.acs);
        }
    }
    Ok(())
}

/// The code a provider's sign-in brings a page works once. Whoever comes with it again reads so,
/// and at a dashboard or a form also what to do (`DashboardPrivateUserSignIn.ts`,
/// `FormPrivateUserSignIn.ts`).
async fn a_used_sign_in_code_is_refused_in_the_words_of_its_page() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let spent = "This sign-in link is not valid or has expired.";
    let again = format!("{spent} Sign in again.");
    let pages = [
        ("/status-page/exchange-login-code", spent),
        (
            "/api/dashboard/private-user/exchange-login-code",
            again.as_str(),
        ),
        ("/api/form/private-user/exchange-login-code", again.as_str()),
    ];
    let places = app.seed_saml_of_every_kind(&idp);
    for (place, (exchange, words)) in places.iter().skip(2).zip(pages) {
        let response = STANDARD.encode(idp.response(&place.sp, "ada@example.com")?);
        let fields = [("SAMLResponse", response.as_str())];
        let (status, headers, _) = app.post_form(&place.acs, &fields).await?;
        assert_eq!(status, StatusCode::FOUND, "{}", place.acs);
        let location = headers.get(header::LOCATION).ok_or("no location")?;
        let code = crate::common::query_value(location.to_str()?, "loginCode")?;
        let uri = format!("{exchange}/{}", place.owner.as_deref().ok_or("no page")?);
        let mut answers = Vec::new();
        for _ in 0..2 {
            let request = Request::builder()
                .method(Method::POST)
                .uri(&uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "loginCode": code }).to_string()))?;
            let (status, _, body) = app.send(request).await?;
            let answer: Value = serde_json::from_slice(&body)?;
            answers.push((status, answer["message"].as_str().map(str::to_string)));
        }
        assert_eq!(answers[0].0, StatusCode::OK, "{uri}");
        let refused = (StatusCode::BAD_REQUEST, Some(words.to_string()));
        assert_eq!(answers[1], refused, "{uri}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_used_sign_in_code_is_refused_in_the_words_of_its_page,
    nobody_is_sent_to_a_provider_whose_tokens_could_not_be_checked,
    a_provider_without_scopes_or_a_claim_signs_people_in_with_the_usual_ones,
    a_provider_that_cannot_be_reached_is_told_without_its_address,
    a_token_is_taken_as_its_header_and_its_key_say,
    an_id_in_capital_letters_names_the_same_provider,
    a_dashboards_and_a_forms_visitors_read_what_is_wrong_and_whom_to_ask,
    a_provider_without_teams_is_named_by_its_kind,
    a_session_keeps_what_its_provider_gave_only_to_sign_out_there,
);
