//! What somebody agrees to when they confirm, from their mailbox, that a project's single sign-on
//! may sign them in on OneUptime's cloud: one provider, as it is set up then. It signs in nobody
//! past their account's second step, and ends when they reset their password by email and when
//! they turn two-factor authentication on.
//!
//! Asked and answered as people do: at the provider, in the mailbox, and on the page its email
//! opens.

use crate::account_links::token_of;
use crate::common::{query_value, saml_provider, sends_email, user, App, Idp, TestResult};
use crate::common::{HOST, PROJECT, PROVIDER, SECRET, TEAM};
use crate::first_sign_ins::oidc_sign_in;
use crate::oidc_checks::{project_provider, Es256, Fallible, Provider, DISCOVERY};
use crate::second_step_codes::{
    ada_with_an_app, now, sets_up_an_app, with_password, wrong_code, APP_CODE,
};
use crate::sso_confirmation::{confirm_page, confirm_uri, page_vars, NO_CODE_HINT};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::account_mail::{AccountSecurityEvent, BackupCodeUse, SignInBegunWith};
use ou_auth::crypto_tokens::{generate_backup_codes, generate_totp_code};
use ou_auth::invitation_sso_sign_in::mint_invitation_sso_sign_in_link;
use ou_auth::router::{IdentityStore, InvitationRecord};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

pub const ADA: &str = "ada@example.com";
const OTHER: &str = "6f4a5b7c-8d9e-4f0a-91b2-3d4e5f6a7b8c";
const CONFIRMED: &str = "Single sign-on confirmed.";
const NOT_VALID: &str = "This link is not valid.";

/// Whether a sign-in's answer asks its person to look at their mailbox.
pub fn is_check_your_email(status: StatusCode, page: &str) -> bool {
    status == StatusCode::OK && page.contains("Check your email.")
}

/// Whether a sign-in's answer signs its person in, or asks for more first: in their mailbox, or on
/// the page that it sends their browser to.
fn is_signed_in(status: StatusCode, headers: &HeaderMap, page: &str) -> Fallible<bool> {
    let to = headers.get(header::LOCATION).map(|to| to.to_str());
    let to = to.transpose()?.unwrap_or_default();
    match status {
        StatusCode::FOUND if to.ends_with(&format!("/dashboard/{PROJECT}")) => Ok(true),
        StatusCode::FOUND if to.contains("/identity/sso-sign-in-confirmation/") => Ok(false),
        _ if is_check_your_email(status, page) => Ok(false),
        _ => Err(format!("{status}, to {to:?}: {page}").into()),
    }
}

/// Whether the SAML provider `id`, whose answers `idp` signs, signs Ada in.
pub async fn signs_in(app: &App, idp: &Idp, id: &str) -> Fallible<bool> {
    signs_in_as(app, idp, id, ADA).await
}

async fn signs_in_as(app: &App, idp: &Idp, id: &str, email: &str) -> Fallible<bool> {
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, id);
    let response = STANDARD.encode(idp.response(&sp, email)?);
    let uri = format!("/api/identity/idp-login/{PROJECT}/{id}");
    let fields = [("SAMLResponse", response.as_str())];
    let (status, headers, page) = app.post_form(&uri, &fields).await?;
    // The email goes out after the answer. Two that are on their way at once arrive in any order,
    // and the last one is then not the one that was asked for last.
    app.extended_outbox().await?;
    is_signed_in(status, &headers, &String::from_utf8(page)?)
}

/// What the link Ada was emailed last carries.
pub async fn last_link(app: &App) -> Fallible<Value> {
    let outbox = app.extended_outbox().await?;
    let link = outbox.last().and_then(|mail| mail.link.as_deref());
    let link = link.ok_or("no link")?;
    Ok(json!({
        "token": query_value(link, "token")?,
        "signature": query_value(link, "signature")?,
    }))
}

fn with_code(link: &Value, code: &str) -> Value {
    let mut body = link.clone();
    body["code"] = code.into();
    body
}

/// Ada confirms the provider `id` from her mailbox, as its first sign-in asks her to: it signs her
/// in from then on.
async fn confirms(app: &App, idp: &Idp, id: &str) -> TestResult {
    assert!(!signs_in(app, idp, id).await?);
    let page = confirm_page(app, "saml", id, last_link(app).await?).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(signs_in(app, idp, id).await?);
    Ok(())
}

/// The cloud, where Ada is in a project whose provider she confirmed.
async fn ada_confirmed() -> Fallible<(App, Idp)> {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    sends_email(&app);
    app.seed_project_saml(&idp, 10);
    app.store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    confirms(&app, &idp, PROVIDER).await?;
    Ok((app, idp))
}

/// A project's admins can add a provider whenever they like: it asks the mailbox itself, whatever
/// was agreed to about another one.
async fn each_provider_is_confirmed_on_its_own() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let added = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(OTHER, &added, &[TEAM]));
    confirms(&app, &added, OTHER).await?;
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// And they can point the one that was confirmed at another identity server: it is another
/// provider then, and the mailbox is asked again.
async fn a_provider_pointed_somewhere_else_is_confirmed_again() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let other = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &other, &[TEAM]));
    assert!(!signs_in(&app, &other, PROVIDER).await?);

    let mut moved = saml_provider(PROVIDER, &idp, &[TEAM]);
    moved.sign_on_url = "https://idp.example.com/another-tenant/sso".to_string();
    app.store.seed_saml_provider(moved);
    confirms(&app, &idp, PROVIDER).await?;
    // She agreed to what it is now, no longer to what it was.
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &idp, &[TEAM]));
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// A link is for the provider that asked: changed since, it is confirmed with a link of its own.
async fn a_link_does_not_confirm_what_its_provider_became() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    app.store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let link = last_link(&app).await?;

    let other = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &other, &[TEAM]));
    let page = confirm_page(&app, "saml", PROVIDER, link).await?;
    assert_eq!(page["title"], "This provider has changed.");
    confirms(&app, &other, PROVIDER).await
}

/// What a provider is called, whom it adds to which teams and where it signs people out say
/// nothing of who answers for them.
async fn a_new_name_or_other_teams_ask_nobody_again() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let mut renamed = saml_provider(PROVIDER, &idp, &["another-projects-team", TEAM]);
    renamed.name = "Acme's own".to_string();
    renamed.description = "For everybody at Acme".to_string();
    renamed.sign_out_url = Some("https://idp.example.com/slo".to_string());
    app.store.seed_saml_provider(renamed);
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// The same of an OpenID Connect provider, whose client secret is between it and OneUptime.
async fn an_openid_connect_provider_is_confirmed_as_it_is_set_up_too() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_fetcher(config, idp.clone())?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    let mut provider = project_provider("https://idp.example.com");

    app.store.seed_oidc_provider(provider.clone());
    let person = (ADA, "Ada");
    let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
    assert!(is_check_your_email(status, &page));
    let page = confirm_page(&app, "oidc", &provider.id, last_link(&app).await?).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");

    provider.name = "Acme's own".to_string();
    provider.client_secret = "another-secret".to_string();
    app.store.seed_oidc_provider(provider.clone());
    let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
    assert_eq!(status, StatusCode::FOUND, "{page}");

    let elsewhere = "https://login.example.com/acme/.well-known/openid-configuration";
    let document: Value = idp.get(DISCOVERY)?;
    idp.set(elsewhere, &document)?;
    provider.discovery_url = elsewhere.to_string();
    app.store.seed_oidc_provider(provider.clone());
    let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
    assert!(is_check_your_email(status, &page));
    Ok(())
}

/// The mailbox is the first step of signing in, and the consent it gives signs in with nothing
/// else asked: an account that has a second step is asked for it here. Until it passes, the link
/// stays as it is.
async fn confirming_asks_for_the_accounts_second_step() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    let (_, secret) = ada_with_an_app(&app, |_| ()).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let link = last_link(&app).await?;
    let wrong = wrong_code(&secret)?;
    for (code, refusal) in [
        (
            "",
            "Enter a code from your authenticator app, or a backup code, to confirm.",
        ),
        (
            wrong.as_str(),
            "That code is not right. Enter the 6-digit code your authenticator app shows now.",
        ),
        (
            "ABCDE-FGHJK",
            "That backup code is not right, or it was already used. Each backup code works once.",
        ),
    ] {
        let page = confirm_page(&app, "saml", PROVIDER, with_code(&link, code)).await?;
        assert_eq!(page["title"], "Confirm single sign-on.", "{page}");
        assert_eq!(page["codeRefusal"], refusal);
        assert_eq!(page["noCodeHint"], NO_CODE_HINT);
        assert_eq!(page["token"], link["token"]);
        assert!(!signs_in(&app, &idp, PROVIDER).await?);
    }

    // The code her app shows, as its app shows it.
    let code = generate_totp_code(&secret, now()?)?;
    let (one, two) = code.split_at(3);
    let typed = with_code(&link, &format!("{one} {two}"));
    let page = confirm_page(&app, "saml", PROVIDER, typed).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// A backup code does as well, once, and its owner is told. Wrong codes wait as they do when
/// somebody signs in, and a right one is not checked meanwhile.
async fn the_second_step_is_held_to_what_it_is_when_signing_in() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    let (ada, secret) = ada_with_an_app(&app, |_| ()).await?;
    let codes = generate_backup_codes(&ada.id, SECRET);
    let hashes: Vec<String> = codes.iter().map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(&ada.id, &hashes).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let link = last_link(&app).await?;

    let wrong = wrong_code(&secret)?;
    for _ in 1..=5 {
        let page = confirm_page(&app, "saml", PROVIDER, with_code(&link, &wrong)).await?;
        assert_eq!(page["title"], "Confirm single sign-on.", "{page}");
    }
    let right = generate_totp_code(&secret, now()?)?;
    let page = confirm_page(&app, "saml", PROVIDER, with_code(&link, &right)).await?;
    let refusal = page["codeRefusal"].as_str().unwrap_or_default();
    assert!(
        refusal.starts_with("Too many wrong codes have been entered for this account."),
        "{page}"
    );

    // Backup codes are counted apart.
    let (code, _) = codes.first().ok_or("no backup code")?;
    let page = confirm_page(&app, "saml", PROVIDER, with_code(&link, code)).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    app.outbox().await?;
    let told = app.mailer.sent_security();
    let told: Vec<_> = told.into_iter().map(|mail| (mail.to, mail.event)).collect();
    let waits = AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row: 5,
        begun_with: SignInBegunWith::EmailedLink,
    };
    let used = AccountSecurityEvent::BackupCodeUsed {
        remaining: codes.len() - 1,
        used_for: BackupCodeUse::SignIn,
    };
    assert_eq!(told, [(ADA.to_string(), waits), (ADA.to_string(), used)]);
    Ok(())
}

/// The page `link` opens, in a browser with `headers`: read, or with its form sent as a form.
async fn in_browser(
    app: &App,
    link: &Value,
    method: Method,
    headers: &HeaderMap,
) -> Fallible<Value> {
    let text = |name: &str| link[name].as_str().unwrap_or_default().to_string();
    let fields = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("token", &text("token"))
        .append_pair("signature", &text("signature"))
        .append_pair("code", "")
        .finish();
    let uri = confirm_uri("saml", PROVIDER);
    let mut request = Request::builder().method(&method);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let request = match method {
        Method::GET => request.uri(format!("{uri}?{fields}")).body(Body::empty())?,
        _ => request
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(fields))?,
    };
    let (status, _, page) = app.send(request).await?;
    assert_eq!(status, StatusCode::OK);
    page_vars(&page)
}

/// Somebody who passed their second step to sign in, with a security key for one, is not asked for
/// a code in that browser: the page opened from the email asks as OneUptime's own page does. A
/// form of another site, which the browser sends with the same cookies, passes nothing.
async fn a_browser_signed_in_past_the_second_step_needs_no_code() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    let (_, secret) = ada_with_an_app(&app, |_| ()).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let link = last_link(&app).await?;

    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HOST.parse()?);
    let page = in_browser(&app, &link, Method::GET, &headers).await?;
    assert_eq!(page["codeLabel"], "Two-Factor Code");

    let code = with_password("code", &generate_totp_code(&secret, now()?)?);
    let (status, answer, _) = app.post(APP_CODE, code).await?;
    assert_eq!(status, StatusCode::OK);
    let cookies = answer.get_all(header::SET_COOKIE).iter();
    let cookies: Vec<&str> = cookies
        .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
        .collect();
    headers.insert(header::COOKIE, cookies.join("; ").parse()?);
    let page = in_browser(&app, &link, Method::GET, &headers).await?;
    assert_eq!(page["title"], "Confirm single sign-on.", "{page}");
    assert_eq!(page["codeLabel"], Value::Null);

    for site in [None, Some("cross-site"), Some("same-site")] {
        headers.remove("sec-fetch-site");
        if let Some(site) = site {
            headers.insert("sec-fetch-site", site.parse()?);
        }
        let page = in_browser(&app, &link, Method::POST, &headers).await?;
        assert_eq!(page["codeLabel"], "Two-Factor Code", "{site:?}: {page}");
    }
    headers.insert("sec-fetch-site", "same-origin".parse()?);
    let page = in_browser(&app, &link, Method::POST, &headers).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// A consent from before somebody turned two-factor authentication on was given without it: the
/// provider asks for both, also once it is turned off again.
async fn a_second_step_turned_on_later_is_asked_for() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let without = app.account(ADA).await?;
    let mut with = without.clone();
    with.enable_two_factor_auth = true;
    app.store.update_user(&without, &with).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let with = app.account(ADA).await?;
    app.store.update_user(&with, &without).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);

    // One that something else turned on, which ends nothing, is asked for no less: once there is
    // something to pass it with.
    let page = confirm_page(&app, "saml", PROVIDER, last_link(&app).await?).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    let mut with = app.account(ADA).await?;
    with.enable_two_factor_auth = true;
    let with = app.store.upsert_user(with).await?;
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    sets_up_an_app(&app, &with.id, true).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// Somebody who resets their password by email takes their account back: what let single sign-on
/// in before, and every link that would, ends with it.
async fn a_password_reset_by_email_ends_every_consent() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let added = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(OTHER, &added, &[TEAM]));
    assert!(!signs_in(&app, &added, OTHER).await?);
    let waiting = last_link(&app).await?;

    let asked = json!({ "data": { "email": ADA } });
    app.post("/api/identity/forgot-password", asked).await?;
    let sent = app.outbox().await?;
    let reset = token_of(sent.last().ok_or("no email")?, "reset-password")?;
    let chosen = json!({ "resetPasswordToken": reset, "password": "a quiet harbour at dusk" });
    let (status, _, body) = app
        .post("/api/identity/reset-password", json!({ "data": chosen }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // And the provider asks her mailbox again at once.
    confirms(&app, &idp, PROVIDER).await?;
    let page = confirm_page(&app, "saml", OTHER, waiting).await?;
    assert_eq!(page["title"], NOT_VALID);
    assert!(!signs_in(&app, &added, OTHER).await?);
    Ok(())
}

/// A sign-in that is under way when the consent it came by ends gets no session either: it would
/// be one that the reset did not end.
async fn a_sign_in_under_way_ends_with_its_consent() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    let ada = app.account(ADA).await?;
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);

    app.refreshed.resets_password.store(true, Ordering::SeqCst);
    let (status, _, body) = app.saml_sign_in(&idp, ADA).await?;
    let left = app.store.list_user_sessions(&ada.id).await?.len();
    assert_eq!((status, left), (StatusCode::BAD_REQUEST, 0));
    let told: Value = serde_json::from_slice(&body)?;
    let told = told["message"].as_str().ok_or("no message")?;
    assert!(told.contains("has to be confirmed again"), "{told}");
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// Nor does one that had found its consent a moment before the reset.
async fn a_sign_in_whose_consent_has_just_ended_gets_no_session() -> TestResult {
    let (app, idp) = ada_confirmed().await?;
    app.store.set_passwords_before_sessions(true);
    let (status, _, body) = app.saml_sign_in(&idp, ADA).await?;
    let told: Value = serde_json::from_slice(&body)?;
    let refused = json!({
        "message": "Your password was changed while you were signing in. Sign in again.",
    });
    assert_eq!((status, told), (StatusCode::BAD_REQUEST, refused));
    let ada = app.account(ADA).await?;
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// A link says who may sign its person in, and nothing of the project: it may be older than the
/// day they were removed. It is the provider's next sign-in that adds them.
async fn a_link_adds_nobody_to_a_project() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    let ada = app.store.upsert_user(user(ADA, "Ada-Password-1")?).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let page = confirm_page(&app, "saml", PROVIDER, last_link(&app).await?).await?;
    assert_eq!(page["title"], CONFIRMED, "{page}");
    assert!(app.store.user_projects(&ada.id).await?.is_empty());
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    assert!(app.store.user_projects(&ada.id).await?.contains(PROJECT));
    Ok(())
}

/// The link of an invitation confirms the provider its person picks on the page it opens, and no
/// other of the project's. It brings them into the project either way: somebody with a second
/// step, where two-factor authentication is on and set up, passes it from the email that their
/// first sign-in sends.
async fn an_invitations_link_confirms_the_provider_that_was_picked() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    app.seed_project_saml(&idp, 10);
    app.store.seed_project_managing_sign_in_with_sso(PROJECT);
    app.store
        .seed_saml_provider(saml_provider(OTHER, &idp, &[TEAM]));
    let picked = json!({ "providerType": "ProjectSSO", "providerId": PROVIDER });
    for (email, picks, (is_on, is_set_up), confirms) in [
        ("ada@example.com", &picked, (false, false), true),
        ("bo@example.com", &json!({}), (false, false), false),
        (
            "cy@example.com",
            &json!({ "providerType": "ProjectOIDC", "providerId": PROVIDER }),
            (false, false),
            false,
        ),
        ("di@example.com", &picked, (true, true), false),
        ("ed@example.com", &picked, (true, false), true),
    ] {
        let mut account = user(email, "Some-Password-1")?;
        account.enable_two_factor_auth = is_on;
        let account = app.store.upsert_user(account).await?;
        sets_up_an_app(&app, &account.id, is_set_up).await?;
        app.store.seed_invitation(InvitationRecord {
            token: Uuid::new_v4().to_string(),
            project_id: PROJECT.to_string(),
            team_id: TEAM.to_string(),
            email: email.to_string(),
            accepted: false,
        });
        let (store, config) = (app.store.as_ref(), &app.state.config);
        let link =
            mint_invitation_sso_sign_in_link(store, config, &account.id, email, PROJECT).await?;
        let mut asked = json!({
            "token": query_value(&link, "invitation")?,
            "signature": query_value(&link, "signature")?,
            "projectId": PROJECT,
        });
        for name in ["providerType", "providerId"] {
            asked[name] = picks[name].clone();
        }
        let route = "/api/identity/invitation-sso-sign-in";
        let (status, _, answer) = app.post(route, asked).await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})));
        assert!(app
            .store
            .user_projects(&account.id)
            .await?
            .contains(PROJECT));
        assert!(!signs_in_as(&app, &idp, OTHER, email).await?, "{email}");
        let signs_in = signs_in_as(&app, &idp, PROVIDER, email).await?;
        assert_eq!(signs_in, confirms, "{email}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    each_provider_is_confirmed_on_its_own,
    a_provider_pointed_somewhere_else_is_confirmed_again,
    a_link_does_not_confirm_what_its_provider_became,
    a_new_name_or_other_teams_ask_nobody_again,
    an_openid_connect_provider_is_confirmed_as_it_is_set_up_too,
    confirming_asks_for_the_accounts_second_step,
    the_second_step_is_held_to_what_it_is_when_signing_in,
    a_browser_signed_in_past_the_second_step_needs_no_code,
    a_second_step_turned_on_later_is_asked_for,
    a_password_reset_by_email_ends_every_consent,
    a_sign_in_under_way_ends_with_its_consent,
    a_sign_in_whose_consent_has_just_ended_gets_no_session,
    a_link_adds_nobody_to_a_project,
    an_invitations_link_confirms_the_provider_that_was_picked,
);
