//! How far the first proof of an address reaches, on an account whose address nobody had proved
//! ([`crate::unproved_address`]). Whoever is turned away in the end keeps what they had. The own
//! provider of a project, which whoever signs up may have, proves nothing that lasts: it takes
//! nothing, and what was added to an account that it made ends with the first proof. What is saved
//! stays while the server requires single sign-on, and whoever signs in with the mobile app reads
//! what went, too.

use crate::browser_after_the_app::{app_starts, providers, Browser, EXPIRED};
use crate::client_bodies::SecurityKey;
use crate::common::{
    query_value, saml_provider, sends_email, user, App, Idp, NoFetcher, TestResult, HOST, PROJECT,
    PROVIDER, SECRET, TEAM,
};
use crate::oidc_checks::{finish_on_page, start, Fallible};
use crate::proved_address::{chosen, is_signed_in, Server, Way, PROOFS};
use crate::provider_pages::{Providers, GOOGLE_CALLBACK};
use crate::sign_in_permissions::ATTACHED;
use crate::unproved_address::{
    add_ways_in, connect_a_client, goes_on, is_told_of, server, session_of, sets_a_password,
    sign_up, signs_in_with, told, turn_on_two_factor, ways_in, PAGE,
};
use crate::verification_link::kept;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_auth::account_mail::NewPassword;
use ou_auth::crypto_tokens::generate_totp_code;
use ou_auth::oidc::MobileSsoHandOff;
use ou_auth::passkeys::challenge_keys::sha256_b64url;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::request_origin::create_saml_sign_in_again_request_id;
use ou_auth::router::{
    build_identity_router, GlobalAuthSettings, IdentityAppState, IdentityStore, SamlProviderConfig,
    UserRecord,
};
use ou_auth::saml::{GlobalSsoAttachment, SamlServiceProvider};
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// Another project, with a provider and a team of its own.
const OTHER: &str = "7a3b9c1d-2e4f-4a5b-8c6d-9e0f1a2b3c4d";
const OTHER_TEAM: &str = "6b2c8d0e-1f3a-4b4c-9d5e-8f9a0b1c2d3e";
const OTHER_PROVIDER: &str = "5c1d7e9f-0a2b-4c3d-8e4f-7a8b9c0d1e2f";

/// A self-hosted server that cannot send email and has its admin, and an identity provider.
async fn server_and_idp() -> Fallible<(App, Idp)> {
    let app = App::new()?;
    let admin = user("admin@example.com", &chosen())?;
    app.store.upsert_user(admin).await?;
    Ok((app, Idp::new()?))
}

/// What `idp`'s answer for `email`, made for a provider's `sp`, is answered with at its `acs`.
async fn answers(
    (app, idp): (&App, &Idp),
    (sp, acs): (&SamlServiceProvider, &str),
    email: &str,
) -> Fallible<(StatusCode, HeaderMap, String)> {
    let response = STANDARD.encode(idp.response(sp, email)?);
    let answer = app.post_form(acs, &[("SAMLResponse", &response)]).await?;
    Ok((answer.0, answer.1, String::from_utf8(answer.2)?))
}

/// Where the own SAML provider of a project signs in, and whom its answers are made for.
fn at(project: &str, provider: &str) -> (SamlServiceProvider, String) {
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, project, provider);
    (sp, format!("/api/identity/idp-login/{project}/{provider}"))
}

/// Asserts that `account`, made with [`chosen`], has lost nothing: neither the session of
/// `refresh_token`, nor its password, nor what [`add_ways_in`] added.
async fn assert_untouched(app: &App, account: &UserRecord, refresh_token: &str) -> TestResult {
    let email = &account.email;
    assert!(goes_on(app, refresh_token).await?, "{email}");
    assert_eq!(ways_in(app, account).await?, [1; 4], "{email}");
    assert!(signs_in_with(app, email, &chosen()).await?, "{email}");
    assert!(!told(app).await?.contains(email), "{email}");
    Ok(())
}

/// A single sign-on that turns somebody away in the end takes nothing from them: a project's
/// whose provider adds people to no team, and the server's, of somebody in no project or in none
/// that it is for.
async fn whoever_is_turned_away_keeps_everything() -> TestResult {
    let (app, idp) = server_and_idp().await?;
    let team = [TEAM.to_string()];
    app.store.seed_project(PROJECT, team.to_vec(), Some(10));
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &idp, &[]));
    for (name, title) in [
        ("teamless", "No teams added."),
        ("projectless", "No project access."),
        ("elsewhere", "No project access."),
    ] {
        let email = format!("{name}@example.com");
        let (account, hers) = sign_up(&app, &email).await?;
        add_ways_in(&app, &account).await?;
        let global = Uuid::new_v4().to_string();
        let (sp, acs) = if name == "teamless" {
            at(PROJECT, PROVIDER)
        } else {
            let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global);
            (sp, format!("/api/identity/global-idp-login/{global}"))
        };
        let mut provider = SamlProviderConfig {
            owner_id: None,
            ..saml_provider(&global, &idp, &[])
        };
        if name == "elsewhere" {
            let joins = app
                .store
                .add_user_to_project_teams(PROJECT, &account.id, &team);
            joins.await?;
            provider.global_attachments = vec![GlobalSsoAttachment {
                project_id: PROJECT.to_string(),
                is_enabled: false,
                valid_team_ids: team.to_vec(),
            }];
        }
        app.store.seed_saml_provider(provider);
        if name == "elsewhere" {
            app.store.keep_to_attached_projects(&global);
        }
        let (status, headers, page) = answers((&app, &idp), (&sp, &acs), &email).await?;
        assert!(!is_signed_in(&headers), "{name}: {status} {page}");
        assert!(page.contains(title), "{name}: {status} {page}");
        assert_untouched(&app, &account, &hers).await?;
    }
    Ok(())
}

/// Nor does a sign-in of the mobile app's that has run out by the time the provider answers.
async fn a_sign_in_the_app_waits_for_no_longer_takes_nothing() -> TestResult {
    let (app, idp) = server_and_idp().await?;
    let (verifier, state) = ("v".repeat(64), "s".repeat(48));
    for (number, provider) in providers(&app, &idp).iter().enumerate() {
        let email = format!("ada{number}@example.com");
        let (account, hers) = sign_up(&app, &email).await?;
        add_ways_in(&app, &account).await?;
        let mut browser = Browser::default();
        let relay = app_starts(&app, &mut browser, provider, &verifier, &state).await?;
        let flow = relay.strip_prefix("mobile:").ok_or("no flow")?;
        let run_out = MobileSsoHandOff::take_flow(app.state.challenges.as_ref(), flow);
        assert!(run_out.await?.is_some());
        let response = STANDARD.encode(idp.response(&provider.sp, &email)?);
        let form = [
            ("SAMLResponse", response.as_str()),
            ("RelayState", relay.as_str()),
        ];
        let link = browser.goes(&app, Method::POST, &provider.callback, &form);
        let link = link.await?;
        assert_eq!(query_value(&link, "errorDescription")?, EXPIRED, "{link}");
        assert_untouched(&app, &account, &hers).await?;
    }
    Ok(())
}

/// What a Sign In Again through the own SAML `provider` of `project` is answered with, which says
/// that it has just signed `email` in afresh.
async fn signs_in_again(
    (app, idp): (&App, &Idp),
    (project, provider): (&str, &str),
    email: &str,
) -> Fallible<(StatusCode, HeaderMap, String)> {
    let (sp, acs) = at(project, provider);
    let key = &app.state.config.token_signing_key;
    let request = create_saml_sign_in_again_request_id(key, provider, Utc::now());
    let response = STANDARD.encode(idp.answer(&sp, email, &request, Some(Utc::now()))?);
    let answer = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    Ok((answer.0, answer.1, String::from_utf8(answer.2)?))
}

/// Whether the browser that an answer with `headers` signed in may change how its account signs in
/// with no other confirmation: here, add a passkey.
async fn has_confirmed_its_them(app: &App, headers: &HeaderMap) -> Fallible<bool> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/user-webauthn/generate-registration-options")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, kept(headers).join("; "))
        .body(Body::from(json!({ "isPasskey": true }).to_string()))?;
    let (status, _, answer) = app.send(request).await?;
    let answer: Value = serde_json::from_slice(&answer)?;
    let is_refused = answer["refusalCode"] == "reauthentication_required";
    assert!(is_refused || status == StatusCode::OK, "{status} {answer}");
    Ok(!is_refused)
}

/// Signs `email` in in a `way` that proves the address: what the answer carries, and its page.
async fn proves(server: &Server, way: Way, email: &str) -> Fallible<(HeaderMap, String)> {
    if way == Way::EmailedLink {
        sends_email(server.app());
    }
    let token = server.link(email).await?;
    let (status, headers, page) = server.answer(way, email, &token).await?;
    assert!(is_signed_in(&headers), "{way:?}: {status} {page}");
    Ok((headers, page))
}

/// Asserts that what the owner of `account` adds after that proof, which gave them the session of
/// `refresh_token`, stays, whoever signs them in from then on.
async fn assert_what_comes_next_stays(
    server: &Server,
    way: Way,
    account: &UserRecord,
    refresh_token: &str,
) -> TestResult {
    let (app, email) = (server.app(), &account.email);
    let password = sets_a_password(app, email).await?;
    add_ways_in(app, account).await?;
    let again = signs_in_again((app, &server.idp), (PROJECT, PROVIDER), email);
    assert!(is_signed_in(&again.await?.1), "{email}");
    proves(server, way, email).await?;
    assert!(goes_on(app, refresh_token).await?, "{email}");
    assert_eq!(ways_in(app, account).await?, [1; 4], "{email}");
    assert!(signs_in_with(app, email, &password).await?, "{email}");
    Ok(())
}

/// Whoever signs up may have a project with a provider of their own, which vouches for anybody. So
/// what it says takes nothing from an account, through however many projects and however often, and
/// a Sign In Again through it changes nothing about how the account signs in: the account's own
/// password is asked for. Whoever proves the address in a way that lasts still ends all there was
/// before, that provider's sessions too.
async fn a_projects_provider_proves_nothing_that_lasts() -> TestResult {
    let server = server().await?;
    let (app, idp) = (server.app(), &server.idp);
    app.store
        .seed_project(OTHER, vec![OTHER_TEAM.to_string()], Some(100));
    app.store.seed_saml_provider(SamlProviderConfig {
        owner_id: Some(OTHER.to_string()),
        ..saml_provider(OTHER_PROVIDER, idp, &[OTHER_TEAM])
    });
    let (own, other) = ((PROJECT, PROVIDER), (OTHER, OTHER_PROVIDER));
    for lasting in PROOFS {
        app.store.set_server_email_config(None);
        let email = lasting.address("ada");
        let (account, hers) = sign_up(app, &email).await?;
        add_ways_in(app, &account).await?;
        let mut sessions = Vec::new();
        for project in [own, own, other] {
            let (status, headers, page) = signs_in_again((app, idp), project, &email).await?;
            let of = format!("{lasting:?}, {project:?}: {status} {page}");
            assert!(is_signed_in(&headers), "{of}");
            assert_eq!(status, StatusCode::FOUND, "{of}");
            assert_untouched(app, &account, &hers).await?;
            assert!(!has_confirmed_its_them(app, &headers).await?, "{of}");
            sessions.push(session_of(&headers)?);
        }
        sessions.push(hers);

        let (headers, _) = proves(&server, lasting, &email).await?;
        for session in &sessions {
            assert!(!goes_on(app, session).await?, "{lasting:?}");
        }
        assert_eq!(ways_in(app, &account).await?, [0; 4], "{lasting:?}");
        assert!(!signs_in_with(app, &email, &chosen()).await?, "{lasting:?}");
        let now = session_of(&headers)?;
        assert_what_comes_next_stays(&server, lasting, &account, &now).await?;
    }
    Ok(())
}

/// What an account is before the own provider of a project first signs somebody in to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// There is none: this sign-in makes it.
    None,
    /// Signed up for with [`chosen`], its address still to be confirmed.
    Waiting,
    /// The same, used before a server admin gave it this address.
    Moved,
    /// Made for an invitation, which counts the address as confirmed, and not used yet.
    Invited,
}

impl Before {
    async fn make(self, app: &App, email: &str) -> TestResult {
        let mut account = user(email, &chosen())?;
        account.is_email_verified = self == Self::Invited;
        if self == Self::Invited {
            (account.password_hash, account.password_salt) = (String::new(), None);
        }
        if self != Self::None {
            app.store.upsert_user(account.clone()).await?;
        }
        if self == Self::Moved {
            let used = app.store.create_session(&account.id, true, None, None);
            used.await?;
        }
        Ok(())
    }
}

/// An account that the own provider of a project makes, confirms or is the first to sign in to is
/// nobody's for certain yet, whether or not the server can send email: whatever is added to it goes
/// once somebody proves the address in a way that lasts, and they are told.
async fn what_a_projects_provider_was_first_to_open_waits_for_a_proof() -> TestResult {
    let server = server().await?;
    let app = server.app();
    for lasting in PROOFS {
        for (before, is_emailed) in [
            (Before::None, false),
            (Before::None, true),
            (Before::Waiting, false),
            (Before::Moved, false),
            (Before::Invited, true),
        ] {
            app.store.set_server_email_config(None);
            if is_emailed {
                sends_email(app);
            }
            let email = lasting.address(&format!("{before:?}.{is_emailed}"));
            before.make(app, &email).await?;
            let signed_in = signs_in_again((app, &server.idp), (PROJECT, PROVIDER), &email);
            let (status, headers, page) = signed_in.await?;
            assert!(is_signed_in(&headers), "{email}: {status} {page}");
            let account = app.account(&email).await?;
            assert!(account.is_email_verified, "{email}");
            // Only the one that was used has a password to ask for.
            let has_confirmed = has_confirmed_its_them(app, &headers).await?;
            assert_eq!(has_confirmed, before != Before::Moved, "{email}");
            let strangers = session_of(&headers)?;
            let password = sets_a_password(app, &email).await?;
            add_ways_in(app, &account).await?;

            let (headers, page) = proves(&server, lasting, &email).await?;
            assert!(!goes_on(app, &strangers).await?, "{email}");
            assert_eq!(ways_in(app, &account).await?, [0; 4], "{email}");
            assert!(!signs_in_with(app, &email, &password).await?, "{email}");
            let is_told = page.contains(PAGE) || told(app).await?.contains(&email);
            assert!(is_told, "{email}: {page}");
            let now = session_of(&headers)?;
            assert_what_comes_next_stays(&server, lasting, &account, &now).await?;
        }
    }
    Ok(())
}

/// While the server requires single sign-on, what people have saved to sign in with stays: an
/// admin turns the requirement off when the provider fails. Only what was signed in to without
/// single sign-on ends. Once nothing requires it any more, the first proof does the rest.
async fn a_server_that_requires_single_sign_on_keeps_what_is_saved() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let requires = |is_sso_required: bool| {
        app.store.set_global_settings(GlobalAuthSettings {
            is_sso_required,
            ..GlobalAuthSettings::default()
        });
    };
    // In memory the clients count as the passkeys do.
    let clients = usize::from(app.store.postgres().is_none());
    let way = Way::TheServersSso;
    let email = way.address("ada");
    let (account, hers) = sign_up(app, &email).await?;
    add_ways_in(app, &account).await?;
    requires(true);
    let mut before = None;
    for _ in 0..2 {
        let (status, headers, page) = server.answer(way, &email, "").await?;
        assert!(is_signed_in(&headers), "{page}");
        assert_eq!(status, StatusCode::FOUND, "{page}");
        assert!(!goes_on(app, &hers).await?);
        assert_eq!(ways_in(app, &account).await?, [1, 1, 1, clients]);
        if let Some(before) = before.replace(session_of(&headers)?) {
            assert!(goes_on(app, &before).await?);
        }
    }
    assert!(!told(app).await?.contains(&email));

    requires(false);
    assert!(signs_in_with(app, &email, &chosen()).await?);
    let (_, headers, page) = server.answer(way, &email, "").await?;
    assert!(is_signed_in(&headers) && page.contains(PAGE), "{page}");
    assert_eq!(ways_in(app, &account).await?, [0; 4]);
    assert!(!signs_in_with(app, &email, &chosen()).await?);
    Ok(())
}

/// Whoever is in a project that leaves no sign-in but single sign-on could sign in with the
/// password too, so it goes, and they are told. How to set another they are not: they cannot.
async fn whoever_their_project_signs_in_is_told_without_the_advice() -> TestResult {
    let server = server().await?;
    let app = server.app();
    // The server's provider makes people members of this one.
    app.store.seed_project_managing_sign_in_with_sso(ATTACHED);
    for is_emailed in [false, true] {
        app.store.set_server_email_config(None);
        let email = format!("ada.{is_emailed}@example.com");
        sign_up(app, &email).await?;
        if is_emailed {
            sends_email(app);
        }
        let (status, headers, page) = server.answer(Way::TheServersSso, &email, "").await?;
        assert!(is_signed_in(&headers), "{status} {page}");
        assert!(!signs_in_with(app, &email, &chosen()).await?);
        assert!(!page.contains("password-management"), "{page}");
        if is_emailed {
            assert_eq!(status, StatusCode::FOUND, "{page}");
            assert!(is_told_of(app, &email, NewPassword::NotTheirs).await?);
        } else {
            assert!(page.contains(PAGE), "{status} {page}");
        }
    }
    Ok(())
}

/// Somebody who was made a master admin after they signed up loses what was there as well, also
/// while the server requires single sign-on: that keeps it for everybody else. A password is how
/// they get in when the provider fails, so they are told to set a new one at once.
async fn a_master_admin_is_told_to_set_a_new_password_at_once() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let way = Way::TheServersSso;
    for (is_sso_required, is_emailed) in [(false, false), (true, false), (true, true)] {
        let requires = |is_sso_required: bool| GlobalAuthSettings {
            is_sso_required,
            ..GlobalAuthSettings::default()
        };
        app.store.set_global_settings(requires(false));
        app.store.set_server_email_config(None);
        let email = way.address(&format!("boss.{is_sso_required}.{is_emailed}"));
        let (mut account, _) = sign_up(app, &email).await?;
        add_ways_in(app, &account).await?;
        account.is_master_admin = true;
        let account = app.store.upsert_user(account).await?;
        app.store.set_global_settings(requires(is_sso_required));
        if is_emailed {
            sends_email(app);
        }
        let (status, headers, page) = server.answer(way, &email, "").await?;
        assert!(is_signed_in(&headers), "{email}: {status} {page}");
        assert_eq!(ways_in(app, &account).await?, [0; 4], "{email}");
        assert!(!signs_in_with(app, &email, &chosen()).await?, "{email}");
        assert!(is_told_of(app, &email, NewPassword::Now).await?, "{email}");
        if is_emailed {
            assert_eq!(status, StatusCode::FOUND, "{page}");
        } else {
            let advice = format!(
                r#"You are a master admin of this server and need a password to get in when single sign-on does not work. Set a new one now in <a href="https://{HOST}/dashboard/user-profile/password-management""#
            );
            assert!(page.contains(PAGE) && page.contains(&advice), "{page}");
        }
        let password = sets_a_password(app, &email).await?;
        assert!(signs_in_with(app, &email, &password).await?, "{email}");
    }
    Ok(())
}

/// The link that the button of `page` leads to.
fn button_of(page: &str) -> Fallible<String> {
    let (before, _) = page
        .split_once(r#"" data-testid="sso-message-button""#)
        .ok_or_else(|| format!("no button: {page}"))?;
    let (_, link) = before.rsplit_once(r#"href=""#).ok_or("no link")?;
    Ok(link.replace("&amp;", "&"))
}

/// Whoever signs in with the mobile app reads what went in the browser that it opened, which is
/// signed in to nothing itself, and goes on to the app from there. Where an email tells them, or
/// nothing went, as with a project's own provider, the browser goes on at once.
async fn the_app_goes_on_from_the_page_that_says_what_went() -> TestResult {
    let google = Providers::new()?;
    let (app, idp) = (&google.app, Idp::new()?);
    let admin = user("admin@example.com", &chosen())?;
    app.store.upsert_user(admin).await?;
    let sso = providers(app, &idp);
    let (verifier, state) = ("v".repeat(64), "s".repeat(48));
    let challenge = sha256_b64url(&verifier);
    for is_emailed in [false, true] {
        for provider in [Some(&sso[0]), Some(&sso[1]), None] {
            app.store.set_server_email_config(None);
            let email = format!("{}@example.com", Uuid::new_v4().simple());
            let (account, before) = sign_up(app, &email).await?;
            add_ways_in(app, &account).await?;
            if is_emailed {
                sends_email(app);
            }
            let (status, headers, page) = if let Some(provider) = provider {
                let mut browser = Browser::default();
                let relay = app_starts(app, &mut browser, provider, &verifier, &state).await?;
                let response = STANDARD.encode(idp.response(&provider.sp, &email)?);
                let form = [
                    ("SAMLResponse", response.as_str()),
                    ("RelayState", relay.as_str()),
                ];
                let answer = browser.asks(app, Method::POST, &provider.callback, &form);
                answer.await?
            } else {
                let asked = format!("/api/identity/google/sign-in?mobile=true&state={state}&codeChallenge={challenge}&codeChallengeMethod=S256");
                let started = start(app, &asked).await?;
                google.google_answers(&started, &email, json!({}))?;
                finish_on_page(app, GOOGLE_CALLBACK, &started).await?
            };
            assert!(!is_signed_in(&headers), "{headers:?}");
            let is_projects = provider.is_some_and(|provider| provider.start == sso[0].start);
            if is_projects {
                assert_untouched(app, &account, &before).await?;
            } else {
                assert!(!goes_on(app, &before).await?, "{email}");
                assert_eq!(ways_in(app, &account).await?, [0; 4], "{email}");
            }
            let link = if is_emailed || is_projects {
                assert_eq!(status, StatusCode::FOUND, "{page}");
                let link = headers.get(header::LOCATION).ok_or("no redirect")?;
                link.to_str()?.to_string()
            } else {
                assert_eq!(status, StatusCode::OK, "{headers:?}");
                assert!(page.contains(PAGE) && page.contains(&email), "{page}");
                assert!(!page.contains("/dashboard"), "{page}");
                button_of(&page)?
            };
            assert!(link.starts_with("oneuptime://sso-callback?"), "{link}");
            assert_eq!(query_value(&link, "state")?, state);
            let code = query_value(&link, "code")?;
            let exchange = json!({ "code": code, "codeVerifier": verifier, "state": state });
            let (status, _, answer) = app
                .post("/api/identity/mobile-sso-exchange", exchange)
                .await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(answer["email"], email);
        }
    }
    Ok(())
}

/// A link proves who reads the mailbox, not who made the account. Whoever sets its first second
/// step up from one has passed none that was there before: the stranger's things go, and the new
/// second step stays.
async fn a_second_step_set_up_from_a_link_is_all_that_stays() -> TestResult {
    let server = server().await?;
    let app = server.app();
    for has_key in [false, true] {
        app.store.set_server_email_config(None);
        let email = format!("ada.{has_key}@example.com");
        let (account, strangers) = sign_up(app, &email).await?;
        connect_a_client(app, &account).await?;
        turn_on_two_factor(app, &email).await?;
        sends_email(app);
        let token = server.link(&email).await?;
        let (_, headers, answer) = server.answer(Way::EmailedLink, &email, &token).await?;
        assert!(!is_signed_in(&headers), "{answer}");
        let mut data = json!({ "magicLinkToken": token });
        let route = if has_key {
            let options = "/api/identity/security-key-enrolment-options";
            let (_, _, answer) = app.post(options, json!({ "data": data })).await?;
            let challenge = answer["options"]["challenge"].as_str();
            data["credential"] = SecurityKey::new()?.register(challenge.ok_or("no challenge")?);
            "/api/identity/verify-security-key-enrolment"
        } else {
            let apps = app.store.list_totp_authenticators(&account.id).await?;
            let offered = apps.first().ok_or("no app was offered")?;
            let now = u64::try_from(Utc::now().timestamp())?;
            data["twoFactorAuthId"] = json!(offered.id);
            data["code"] = json!(generate_totp_code(&offered.secret, now)?);
            "/api/identity/verify-totp-enrolment"
        };
        let (status, headers, answer) = app.post(route, json!({ "data": data })).await?;
        assert!(is_signed_in(&headers), "{status} {answer}");

        assert!(!goes_on(app, &strangers).await?, "has a key: {has_key}");
        let now = app.account(&email).await?;
        assert!(now.is_password_generated && now.enable_two_factor_auth);
        let apps = app.store.list_totp_authenticators(&account.id).await?;
        assert!(apps.iter().all(|app| app.is_verified));
        // Backup codes came with it, the only ones.
        let codes = answer["_miscData"]["backupCodes"].as_array();
        let codes = codes.ok_or("no backup codes")?.len();
        let keys = usize::from(has_key);
        let clients = if app.store.postgres().is_some() {
            0
        } else {
            keys
        };
        let left = ways_in(app, &account).await?;
        assert_eq!(left, [keys, 1 - keys, codes, clients]);
    }
    Ok(())
}

/// A second step that is not passed proves nothing beside the link: the next proof of the address
/// still ends what a stranger left.
async fn a_wrong_second_step_after_the_link_proves_nothing() -> TestResult {
    let server = server().await?;
    let app = server.app();
    let email = Way::TheServersSso.address("ada");
    let (account, strangers) = sign_up(app, &email).await?;
    add_ways_in(app, &account).await?;
    turn_on_two_factor(app, &email).await?;
    sends_email(app);
    let token = server.link(&email).await?;
    let step = json!({ "data": { "magicLinkToken": token, "backupCode": "AAAA-BBBB-CCCC" } });
    let route = "/api/identity/verify-backup-code";
    let (status, headers, answer) = app.post(route, step).await?;
    assert!(!is_signed_in(&headers), "{status} {answer}");
    assert!(goes_on(app, &strangers).await?);
    assert_eq!(ways_in(app, &account).await?, [1; 4]);

    let (status, headers, page) = server.answer(Way::TheServersSso, &email, "").await?;
    assert!(is_signed_in(&headers), "{status} {page}");
    assert!(!goes_on(app, &strangers).await?);
    assert_eq!(ways_in(app, &account).await?, [0; 4]);
    Ok(())
}

/// The check of an Enterprise licence, in which a stranger signs up with `email` at `server`: after
/// the sign-in that it is asked for has looked for an account, and before it makes one.
#[derive(Debug)]
struct StrangerFirst {
    server: axum::Router,
    email: String,
    session: Mutex<Option<String>>,
}

impl StrangerFirst {
    async fn signs_up(&self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let form = json!({
            "data": { "name": "Ada", "email": self.email, "password": chosen() },
            "miscDataProps": {},
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/identity/signup")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(form.to_string()))?;
        let answer = self.server.clone().oneshot(request).await?;
        session_of(answer.headers()).map_err(|error| error.to_string().into())
    }
}

#[async_trait::async_trait]
impl SeatLimitChecker for StrangerFirst {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        let session = self.signs_up().await;
        *self.session.lock() =
            Some(session.map_err(|error| AuthError::BadData(error.to_string()))?);
        Ok(())
    }
}

/// A stranger who signs up in the very moment of the owner's first sign-in has made the account
/// that it signs in to: nothing of theirs stays there either.
async fn a_stranger_who_is_a_moment_faster_keeps_nothing() -> TestResult {
    for way in [Way::TheServersSso, Way::Google] {
        let mut providers = Providers::new()?;
        let email = way.address("ada");
        let another = IdentityAppState::new(
            AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
            providers.app.store.clone(),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(NoFetcher),
        )?;
        let stranger = Arc::new(StrangerFirst {
            server: build_identity_router(Arc::new(another)),
            email: email.clone(),
            session: Mutex::new(None),
        });
        let checker = stranger.clone();
        let changed = |state: IdentityAppState| state.with_seat_limit_checker(checker);
        providers.app = providers.app.changed(changed)?;
        let server = Server::with(providers)?;
        let app = server.app();
        let admin = user(&way.address("admin"), &chosen())?;
        app.store.upsert_user(admin).await?;
        let (status, headers, page) = server.answer(way, &email, "").await?;
        assert!(is_signed_in(&headers), "{way:?}: {status} {page}");
        let strangers = stranger.session.lock().take().ok_or("nobody signed up")?;
        assert!(!goes_on(app, &strangers).await?, "{way:?}");
        assert!(!signs_in_with(app, &email, &chosen()).await?, "{way:?}");
        assert!(page.contains(PAGE), "{way:?}: {status} {page}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    whoever_is_turned_away_keeps_everything,
    a_sign_in_the_app_waits_for_no_longer_takes_nothing,
    a_projects_provider_proves_nothing_that_lasts,
    what_a_projects_provider_was_first_to_open_waits_for_a_proof,
    a_server_that_requires_single_sign_on_keeps_what_is_saved,
    whoever_their_project_signs_in_is_told_without_the_advice,
    a_master_admin_is_told_to_set_a_new_password_at_once,
    the_app_goes_on_from_the_page_that_says_what_went,
    a_second_step_set_up_from_a_link_is_all_that_stays,
    a_wrong_second_step_after_the_link_proves_nothing,
    a_stranger_who_is_a_moment_faster_keeps_nothing,
);
