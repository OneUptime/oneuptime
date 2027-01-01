//! Somebody whose provider is confirmed, but not with the second step that their account has: what
//! they agreed to is from before that was asked for. Signing in asks them for it on a page, once
//! for each provider, and sends no email. The provider's word alone signs nobody in, and everybody
//! else is asked in their mailbox as ever.

use crate::account_links::token_of;
use crate::browser_after_the_app::{app_starts, providers, Browser, EXPIRED};
use crate::common::{query_value, saml_provider, sends_email, user, App, Idp, TestResult};
use crate::common::{HOST, PROJECT, PROVIDER, SECRET, TEAM};
use crate::oidc_checks::{
    finish_on_page, project_provider, start, Es256, Fallible, Provider, TOKEN,
};
use crate::second_step_codes::{
    ada_with_an_app, now, sets_up_an_app, with_password, wrong_code, APP_CODE,
};
use crate::sso_confirmation::{confirm_page, consent_of, open_page, page_vars, provider_now};
use crate::sso_confirmation::{IDP_IN_WORDS, NO_CODE_HINT};
use crate::sso_consents::{is_check_your_email, last_link, signs_in, ADA};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_mail::{AccountSecurityEvent, SignInBegunWith};
use ou_auth::crypto_tokens::{generate_backup_codes, generate_totp_code};
use ou_auth::passkeys::StoredWebAuthnCredential;
use ou_auth::project_sso_confirmation::{confirmation_signature, LinkKind};
use ou_auth::router::{IdentityStore, TotpAuthenticatorRecord};
use ou_auth::sso_consent::{AskedConsent, OIDC, SAML};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What the page says of itself once it does nothing any more.
const NOT_VALID: &str = "This page is no longer valid.";
const EXPIRED_PAGE: &str = "This page has expired.";

/// Where signing in through the provider starts.
fn start_address() -> String {
    format!("/identity/sso/{PROJECT}/{PROVIDER}")
}

/// The cloud, where Ada has an authenticator app, and let the provider sign her in from her
/// mailbox alone: what anybody else who got a consent in the past holds too. Her app's secret.
async fn ada_without_her_second_step() -> Fallible<(App, Idp, String)> {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    sends_email(&app);
    app.seed_project_saml(&idp, 10);
    let (_, secret) = ada_with_an_app(&app, |_| ()).await?;
    agrees_from_her_mailbox_alone(&app, SAML, PROVIDER).await?;
    Ok((app, idp, secret))
}

async fn agrees_from_her_mailbox_alone(app: &App, kind: &str, id: &str) -> TestResult {
    let (ada, provider) = (app.account(ADA).await?, provider_now(app, kind, id).await?);
    let store = &app.store;
    let given = store.give_project_sso_consent(PROJECT, &ada.id, &provider.consent, false, None);
    assert!(given.await?);
    Ok(())
}

/// The address of the page that an answer sends its browser to, as the router is asked for it.
fn page_in(status: StatusCode, headers: &HeaderMap) -> Fallible<String> {
    assert_eq!(status, StatusCode::FOUND);
    assert!(headers.get(header::SET_COOKIE).is_none(), "{headers:?}");
    let to = headers.get(header::LOCATION).ok_or("no address")?;
    let to = to.to_str()?;
    let page = to.strip_prefix(&format!("https://{HOST}")).ok_or(to)?;
    assert!(
        page.starts_with("/identity/sso-sign-in-confirmation/"),
        "{to}"
    );
    Ok(format!("/api{page}"))
}

/// The page that Ada's sign-in is answered with, and no email.
pub async fn asked_on_a_page(app: &App, idp: &Idp) -> Fallible<String> {
    let sent = app.extended_outbox().await?.len();
    let (status, headers, _) = app.saml_sign_in(idp, ADA).await?;
    let page = page_in(status, &headers)?;
    assert_eq!(app.extended_outbox().await?.len(), sent);
    Ok(page)
}

/// Where a form leads, or the page that answers it.
#[derive(Debug, PartialEq)]
pub enum Answer {
    To(String),
    Page(Value),
}

/// Sends `page`'s form back with `code`, as its browser does, with `headers`.
async fn sends_with(app: &App, page: &Value, code: &str, headers: &HeaderMap) -> Fallible<Answer> {
    let action = page["formAction"].as_str().ok_or("no form")?;
    let hidden = [
        "token",
        "secondStep",
        "signature",
        "mobile",
        "state",
        "codeChallenge",
        "codeChallengeMethod",
        "reauthenticate",
    ];
    let fields = hidden
        .iter()
        .filter_map(|name| Some((*name, page[name].as_str()?)));
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .append_pair("code", code)
        .finish();
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api{action}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let (status, headers, html) = app.send(request.body(Body::from(body))?).await?;
    if let Some(to) = headers.get(header::LOCATION) {
        assert_eq!(status, StatusCode::FOUND);
        return Ok(Answer::To(to.to_str()?.to_string()));
    }
    assert_eq!(status, StatusCode::OK);
    Ok(Answer::Page(page_vars(&html)?))
}

pub async fn sends(app: &App, page: &Value, code: &str) -> Fallible<Answer> {
    sends_with(app, page, code, &HeaderMap::new()).await
}

/// What `answer` says, which is a page and leads nowhere by itself.
fn page(answer: Answer) -> Fallible<Value> {
    match answer {
        Answer::Page(page) => Ok(page),
        Answer::To(to) => Err(format!("it leads to {to}").into()),
    }
}

/// The page asks for it in place of an email, and says why. Nobody is signed in by the provider's
/// word alone, nor by a wrong code. The right one leads back to the provider, whose next answer
/// signs Ada in: this once.
async fn a_provider_confirmed_without_it_asks_for_it_on_a_page() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let ada = app.account(ADA).await?;
    let address = asked_on_a_page(&app, &idp).await?;
    let (_, asked) = open_page(&app, &address).await?;
    assert_eq!(asked["title"], "Confirm single sign-on.");
    let says = asked["message"].as_str().unwrap_or_default();
    let why = "You use two-factor authentication, so from now on we ask for your second step once for each single sign-on provider.";
    assert!(says.starts_with(why), "{says}");
    assert!(says.contains(IDP_IN_WORDS), "{says}");
    assert_eq!(asked["codeLabel"], "Two-Factor Code");
    assert_eq!(asked["noCodeHint"], NO_CODE_HINT);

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
    ] {
        let again = page(sends(&app, &asked, code).await?)?;
        assert_eq!(again["codeRefusal"], refusal);
        assert_eq!(again["secondStep"], asked["secondStep"]);
        assert!(!signs_in(&app, &idp, PROVIDER).await?);
    }
    let sessions = || app.store.list_user_sessions(&ada.id);
    assert!(sessions().await?.is_empty());
    let holds = consent_of(&app, ADA, (SAML, PROVIDER)).await?;
    assert!(holds.is_some_and(|consent| !consent.is_second_step_passed));

    let code = generate_totp_code(&secret, now()?)?;
    let answer = sends(&app, &asked, &code).await?;
    assert_eq!(answer, Answer::To(start_address()));
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    assert_eq!(sessions().await?.len(), 2);

    // The page has done its part, and says how to go on.
    let (_, opened) = open_page(&app, &address).await?;
    for used in [opened, page(sends(&app, &asked, &code).await?)?] {
        assert_eq!(used["title"], NOT_VALID, "{used}");
        assert_eq!(used["formAction"], Value::Null);
        assert_eq!(used["linkUrl"], start_address());
        assert_eq!(used["linkText"], "Sign in again");
    }
    assert!(app.extended_outbox().await?.is_empty());
    Ok(())
}

/// Has the app of `user_id` show its first code, or takes that back.
async fn app_is_set_up(app: &App, user_id: &str, is_verified: bool) -> TestResult {
    let phone = app.store.list_totp_authenticators(user_id).await?;
    let phone = phone.into_iter().next().ok_or("no app")?;
    let phone = TotpAuthenticatorRecord {
        is_verified,
        ..phone
    };
    app.store.save_totp_authenticator(phone).await?;
    Ok(())
}

/// Two-factor authentication can be on with nothing behind it: staff asked for it, or reset it.
/// Then there is nothing to ask for, and signing in goes on as it did. Whatever does pass a second
/// step is asked for.
async fn only_a_second_step_that_is_set_up_is_asked_for() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    sends_email(&app);
    app.seed_project_saml(&idp, 10);
    let mut ada = user(ADA, "Ada-Password-1")?;
    ada.enable_two_factor_auth = true;
    let ada = app.store.upsert_user(ada).await?;
    agrees_from_her_mailbox_alone(&app, SAML, PROVIDER).await?;
    assert!(signs_in(&app, &idp, PROVIDER).await?, "nothing");

    sets_up_an_app(&app, &ada.id, false).await?;
    assert!(
        signs_in(&app, &idp, PROVIDER).await?,
        "an app without a code"
    );
    app_is_set_up(&app, &ada.id, true).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?, "an app");
    app_is_set_up(&app, &ada.id, false).await?;

    let code = generate_backup_codes(&ada.id, SECRET).remove(0).1;
    app.store
        .add_backup_codes(&ada.id, std::slice::from_ref(&code))
        .await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?, "a backup code");
    assert!(app.store.consume_backup_code(&ada.id, &code).await?);
    assert!(signs_in(&app, &idp, PROVIDER).await?, "one that is used");

    let key = StoredWebAuthnCredential {
        id: Uuid::new_v4().to_string(),
        user_id: ada.id.clone(),
        credential_id: "c2VjdXJpdHkta2V5".to_string(),
        public_key_cose_b64: "cHVibGljLWtleQ".to_string(),
        counter: 0,
        is_passkey: Some(false),
        name: "Security key".to_string(),
        transports: Vec::new(),
    };
    app.store.save_webauthn_credential(key).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?, "a security key");
    assert!(app.extended_outbox().await?.is_empty());
    Ok(())
}

/// The link in an email asks for none that is not set up either, and keeps that none was passed:
/// one that is set up later is asked for on the page. One that staff take away while its page is
/// open is not waited for.
async fn a_second_step_set_up_after_confirming_is_asked_for() -> TestResult {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    sends_email(&app);
    app.seed_project_saml(&idp, 10);
    let (ada, _) = ada_with_an_app(&app, |_| ()).await?;
    app_is_set_up(&app, &ada.id, false).await?;
    assert!(!signs_in(&app, &idp, PROVIDER).await?);
    let link = app.extended_outbox().await?;
    let link = link.last().and_then(|mail| mail.link.as_deref());
    let link = link.ok_or("no link")?;
    let address = link.replace(&format!("https://{HOST}"), "/api");
    let (_, opened) = open_page(&app, &address).await?;
    assert_eq!(opened["title"], "Confirm single sign-on.");
    for asks in ["codeLabel", "noCodeHint"] {
        assert_eq!(opened[asks], Value::Null, "{opened}");
    }
    let confirmed = confirm_page(&app, SAML, PROVIDER, last_link(&app).await?).await?;
    assert_eq!(confirmed["title"], "Single sign-on confirmed.");
    assert!(signs_in(&app, &idp, PROVIDER).await?);

    app_is_set_up(&app, &ada.id, true).await?;
    let (_, asked) = open_page(&app, &asked_on_a_page(&app, &idp).await?).await?;
    assert_eq!(asked["codeLabel"], "Two-Factor Code");
    app_is_set_up(&app, &ada.id, false).await?;
    let answer = sends(&app, &asked, "").await?;
    assert_eq!(answer, Answer::To(start_address()));
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// Wrong codes are counted for the account, whichever page they are entered on. Its owner is told
/// which provider somebody came through as her: nobody entered her password or read her mailbox.
async fn another_page_gives_no_more_tries() -> TestResult {
    wrong_codes_wait_and_their_owner_is_told(false).await
}

/// The same where single sign-on manages how she signs in: she is told what she can do then.
async fn an_owner_with_managed_sign_in_is_told_of_wrong_codes() -> TestResult {
    wrong_codes_wait_and_their_owner_is_told(true).await
}

async fn wrong_codes_wait_and_their_owner_is_told(is_managed: bool) -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    app.store.name_project(PROJECT, "Acme");
    let (ada, teams) = (app.account(ADA).await?, [TEAM.to_string()]);
    let joins = app
        .store
        .add_user_to_project_teams(PROJECT, &ada.id, &teams);
    joins.await?;
    if is_managed {
        app.store.seed_project_managing_sign_in_with_sso(PROJECT);
    }
    let wrong = wrong_code(&secret)?;
    for _ in 1..=5 {
        let address = asked_on_a_page(&app, &idp).await?;
        let (_, asked) = open_page(&app, &address).await?;
        page(sends(&app, &asked, &wrong).await?)?;
    }
    let address = asked_on_a_page(&app, &idp).await?;
    let (_, asked) = open_page(&app, &address).await?;
    let right = generate_totp_code(&secret, now()?)?;
    let waits = page(sends(&app, &asked, &right).await?)?;
    let refusal = waits["codeRefusal"].as_str().unwrap_or_default();
    assert!(
        refusal.starts_with("Too many wrong codes have been entered for this account."),
        "{waits}"
    );
    assert!(!signs_in(&app, &idp, PROVIDER).await?);

    app.outbox().await?;
    let told = app.mailer.sent_security();
    let told: Vec<_> = told.into_iter().map(|mail| (mail.to, mail.event)).collect();
    let waits = AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row: 5,
        begun_with: SignInBegunWith::ProjectSso {
            provider: IDP_IN_WORDS.to_string(),
            project_name: "Acme".to_string(),
            is_managed,
        },
    };
    assert_eq!(told, [(ADA.to_string(), waits)]);
    Ok(())
}

/// The address of a link of `kind` that Ada was given `age` ago.
async fn link_from(app: &App, kind: LinkKind, age: Duration) -> Fallible<String> {
    let asked = AskedConsent {
        token: Uuid::new_v4().to_string(),
        user_id: app.account(ADA).await?.id,
        project_id: PROJECT.to_string(),
        provider: provider_now(app, SAML, PROVIDER).await?.consent,
        asked_at: Utc::now() - age,
    };
    app.store.ask_project_sso_consent(&asked).await?;
    let key = &app.state.config.token_signing_key;
    let signature = confirmation_signature(kind, key, &asked.token, (SAML, PROJECT, PROVIDER), ADA);
    Ok(format!(
        "/api/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}?{}={}&signature={signature}",
        kind.token_parameter(),
        asked.token,
    ))
}

/// It waits for ten minutes, where the link in an email waits for a day. Neither passes for the
/// other.
async fn the_page_waits_for_ten_minutes() -> TestResult {
    let (app, _, secret) = ada_without_her_second_step().await?;
    for (kind, minutes, title) in [
        (LinkKind::SecondStep, 9, "Confirm single sign-on."),
        (LinkKind::SecondStep, 11, EXPIRED_PAGE),
        (LinkKind::Mailbox, 11, "Confirm single sign-on."),
        (LinkKind::Mailbox, 24 * 60 + 1, "This link has expired."),
    ] {
        let address = link_from(&app, kind, Duration::minutes(minutes)).await?;
        let (_, opened) = open_page(&app, &address).await?;
        assert_eq!(opened["title"], title, "{kind:?}, {minutes} minutes");
    }

    // One that was opened in time and sent too late confirms nothing.
    let address = link_from(&app, LinkKind::SecondStep, Duration::minutes(11)).await?;
    let address = format!("https://{HOST}{address}");
    let late = json!({
        "formAction": format!("/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}"),
        "secondStep": query_value(&address, "secondStep")?,
        "signature": query_value(&address, "signature")?,
    });
    let code = generate_totp_code(&secret, now()?)?;
    let answer = page(sends(&app, &late, &code).await?)?;
    assert_eq!(answer["title"], EXPIRED_PAGE);
    assert_eq!(answer["linkUrl"], start_address());
    let holds = consent_of(&app, ADA, (SAML, PROVIDER)).await?;
    assert!(holds.is_some_and(|consent| !consent.is_second_step_passed));

    for (kind, other, title) in [
        (LinkKind::SecondStep, "token", "This link is not valid."),
        (LinkKind::Mailbox, "secondStep", NOT_VALID),
    ] {
        let address = link_from(&app, kind, Duration::zero()).await?;
        let named = format!("?{}=", kind.token_parameter());
        let address = address.replace(&named, &format!("?{other}="));
        let (_, opened) = open_page(&app, &address).await?;
        assert_eq!(opened["title"], title, "{kind:?}");
    }
    Ok(())
}

/// Another identity server behind the provider ends the page that was asked before, and the mailbox
/// is asked about it.
async fn the_page_ends_with_what_the_provider_was() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let address = asked_on_a_page(&app, &idp).await?;
    let (_, asked) = open_page(&app, &address).await?;
    let other = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &other, &[TEAM]));
    let code = generate_totp_code(&secret, now()?)?;
    let changed = page(sends(&app, &asked, &code).await?)?;
    assert_eq!(changed["title"], "This provider has changed.");
    assert_eq!(changed["linkUrl"], start_address());
    let (status, _, body) = app.saml_sign_in(&other, ADA).await?;
    assert!(is_check_your_email(status, &String::from_utf8(body)?));
    Ok(())
}

/// A password reset by email ends the page, as it ends what Ada agreed to.
async fn the_page_ends_with_a_password_reset() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let address = asked_on_a_page(&app, &idp).await?;
    let (_, asked) = open_page(&app, &address).await?;
    let forgot = json!({ "data": { "email": ADA } });
    app.post("/api/identity/forgot-password", forgot).await?;
    let sent = app.outbox().await?;
    let reset = token_of(sent.last().ok_or("no email")?, "reset-password")?;
    let chosen = json!({ "resetPasswordToken": reset, "password": "a quiet harbour at dusk" });
    let (status, _, body) = app
        .post("/api/identity/reset-password", json!({ "data": chosen }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let code = generate_totp_code(&secret, now()?)?;
    let ended = page(sends(&app, &asked, &code).await?)?;
    assert_eq!(ended["title"], NOT_VALID);
    assert_eq!(consent_of(&app, ADA, (SAML, PROVIDER)).await?, None);
    Ok(())
}

/// Only what Ada agreed to for this provider, as it is now, spares her mailbox. An account with a
/// second step that did not agree, that agreed to what the provider was, whose address nobody has
/// verified, or that may not sign in at all gets the answer that every address gets.
async fn everybody_else_is_asked_in_their_mailbox() -> TestResult {
    let id = Uuid::new_v4().to_string();
    for (what, emails) in [
        ("did not agree", 1),
        ("agreed to what it was", 1),
        ("address not verified", 1),
        ("blocked", 0),
        ("administrator", 0),
    ] {
        let (app, mut idp) = (App::cloud()?, Idp::new()?);
        sends_email(&app);
        app.seed_project_saml(&idp, 10);
        ada_with_an_app(&app, |ada| {
            ada.id.clone_from(&id);
            ada.is_email_verified = what != "address not verified";
            ada.is_blocked = what == "blocked";
            ada.is_master_admin = what == "administrator";
        })
        .await?;
        if what != "did not agree" {
            agrees_from_her_mailbox_alone(&app, SAML, PROVIDER).await?;
        }
        if what == "agreed to what it was" {
            idp = Idp::new()?;
            app.store
                .seed_saml_provider(saml_provider(PROVIDER, &idp, &[TEAM]));
        }
        let (status, _, body) = app.saml_sign_in(&idp, ADA).await?;
        let body = String::from_utf8(body)?;
        assert!(is_check_your_email(status, &body), "{what}: {status}");
        assert_eq!(app.extended_outbox().await?.len(), emails, "{what}");
    }
    Ok(())
}

/// Somebody who passed their second step in that browser, with a security key for one, has a
/// button to press and no code to enter.
async fn a_browser_past_the_second_step_is_asked_for_no_code() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let code = with_password("code", &generate_totp_code(&secret, now()?)?);
    let (status, answer, _) = app.post(APP_CODE, code).await?;
    assert_eq!(status, StatusCode::OK);
    let cookies = answer.get_all(header::SET_COOKIE).iter();
    let cookies: Vec<&str> = cookies
        .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
        .collect();
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HOST.parse()?);
    headers.insert(header::COOKIE, cookies.join("; ").parse()?);

    let address = asked_on_a_page(&app, &idp).await?;
    let mut request = Request::builder().method(Method::GET).uri(&address);
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    let (_, _, html) = app.send(request.body(Body::empty())?).await?;
    let asked = page_vars(&html)?;
    assert_eq!(asked["title"], "Confirm single sign-on.");
    assert_eq!(asked["codeLabel"], Value::Null);
    let other_site = page(sends_with(&app, &asked, "", &headers).await?)?;
    assert_eq!(other_site["codeLabel"], "Two-Factor Code");
    headers.insert("sec-fetch-site", "same-origin".parse()?);
    let answer = sends_with(&app, &asked, "", &headers).await?;
    assert_eq!(answer, Answer::To(start_address()));
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

/// The mobile app signs in through the phone's browser. Its page leads on to the app: the provider
/// is asked once more with what the app asked with, and a page that does nothing any more sends
/// its person back there. Nobody stays on a page of the browser's.
async fn the_apps_sign_in_goes_on_to_the_app() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let [provider, _] = providers(&app, &idp);
    let (verifier, state) = ("v".repeat(64), "s".repeat(48));
    let mut browser = Browser::default();
    let relay = app_starts(&app, &mut browser, &provider, &verifier, &state).await?;
    let answered = || Fallible::Ok(STANDARD.encode(idp.response(&provider.sp, ADA)?));
    let (response, callback) = (answered()?, provider.callback.as_str());
    let form = [("SAMLResponse", response.as_str()), ("RelayState", &relay)];
    let to = browser.goes(&app, Method::POST, callback, &form).await?;
    let of_the_app = [
        ("mobile", "true"),
        ("state", state.as_str()),
        ("codeChallengeMethod", "S256"),
    ];
    for (name, value) in of_the_app {
        assert_eq!(query_value(&to, name)?, value, "{to}");
    }

    let address = to.replace(&format!("https://{HOST}"), "/api");
    let (_, asked) = open_page(&app, &address).await?;
    let asked = page(sends(&app, &asked, &wrong_code(&secret)?).await?)?;
    assert!(asked["codeRefusal"].is_string(), "{asked}");
    let code = generate_totp_code(&secret, now()?)?;
    let Answer::To(again) = sends(&app, &asked, &code).await? else {
        return Err("the right code leads nowhere".into());
    };
    assert!(
        again.starts_with(&format!("{}?", start_address())),
        "{again}"
    );
    let to = browser
        .goes(&app, Method::GET, &format!("/api{again}"), &[])
        .await?;
    let (response, relay) = (answered()?, query_value(&to, "RelayState")?);
    let form = [("SAMLResponse", response.as_str()), ("RelayState", &relay)];
    let to = browser.goes(&app, Method::POST, callback, &form).await?;
    assert!(to.starts_with("oneuptime://sso-callback?code="), "{to}");
    assert_eq!(query_value(&to, "state")?, state);
    let exchange = json!({
        "code": query_value(&to, "code")?,
        "codeVerifier": verifier,
        "state": state,
    });
    let (status, _, answer) = app
        .post("/api/identity/mobile-sso-exchange", exchange)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["email"], ADA);

    // The page again, opened or sent: back to the app, which says why.
    let Answer::To(sent) = sends(&app, &asked, &code).await? else {
        return Err("it ends on a page".into());
    };
    let opened = browser.goes(&app, Method::GET, &address, &[]).await?;
    for back in [sent, opened] {
        let said = query_value(&back, "errorDescription")?;
        assert!(
            back.starts_with("oneuptime://sso-callback?error="),
            "{back}"
        );
        assert!(
            said.contains("Sign in with single sign-on again."),
            "{said}"
        );
    }
    Ok(())
}

/// An app that is too old to be handed a sign-in, or whose sign-in has run out at the provider, is
/// told so at once, before anybody enters a code for nothing.
async fn an_app_that_cannot_go_on_is_told_before_the_page() -> TestResult {
    let (app, idp, _) = ada_without_her_second_step().await?;
    let [provider, _] = providers(&app, &idp);
    let response = || Fallible::Ok(STANDARD.encode(idp.response(&provider.sp, ADA)?));
    let mut browser = Browser::default();
    let start = format!("{}?mobile=true", provider.start);
    browser.goes(&app, Method::GET, &start, &[]).await?;
    let form = [
        ("SAMLResponse", response()?),
        ("RelayState", "mobile".into()),
    ];
    let form = form.each_ref().map(|(name, value)| (*name, value.as_str()));
    let callback = provider.callback.as_str();
    let to = browser.goes(&app, Method::POST, callback, &form).await?;
    assert_eq!(query_value(&to, "error")?, "sso_mobile_sign_in_expired");
    assert_ne!(query_value(&to, "errorDescription")?, EXPIRED);

    let (verifier, state) = ("v".repeat(64), "s".repeat(48));
    let relay = app_starts(&app, &mut browser, &provider, &verifier, &state).await?;
    let flow = relay.strip_prefix("mobile:").ok_or("no flow")?;
    let challenges = app.state.challenges.as_ref();
    ou_auth::oidc::MobileSsoHandOff::take_flow(challenges, flow).await?;
    let response = response()?;
    let form = [("SAMLResponse", response.as_str()), ("RelayState", &relay)];
    let to = browser.goes(&app, Method::POST, callback, &form).await?;
    assert_eq!(query_value(&to, "error")?, "sso_mobile_sign_in_expired");
    assert_eq!(query_value(&to, "errorDescription")?, EXPIRED);
    Ok(())
}

/// An OpenID Connect provider's sign-in is asked the same. What it was started with goes on: for
/// the app, and for somebody who signs in again to confirm that it is them.
async fn an_openid_connect_sign_in_goes_on_as_it_was_started() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_fetcher(config, idp.clone())?;
    sends_email(&app);
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let (_, secret) = ada_with_an_app(&app, |_| ()).await?;
    agrees_from_her_mailbox_alone(&app, OIDC, &provider.id).await?;

    let (begins, returns) = (
        format!("/identity/oidc/{PROJECT}/{}", provider.id),
        format!("/api/identity/oidc-callback/{PROJECT}/{}", provider.id),
    );
    let (state, challenge) = ("s".repeat(48), "c".repeat(43));
    let of_the_app =
        format!("?mobile=true&state={state}&codeChallenge={challenge}&codeChallengeMethod=S256");
    for asked_with in ["", "?reauthenticate=true", of_the_app.as_str()] {
        let started = start(&app, &format!("/api{begins}{asked_with}")).await?;
        let now = Utc::now().timestamp();
        let id_token = es256.sign(&json!({
            "iss": "https://idp.example.com",
            "sub": "ada-1",
            "aud": "client-1",
            "exp": now + 300,
            "iat": now,
            "auth_time": now,
            "nonce": started.nonce,
            "email": ADA,
            "email_verified": true,
        }))?;
        let tokens = json!({ "id_token": id_token, "access_token": "at-1" });
        idp.set(TOKEN, &tokens)?;
        let (status, headers, _) = finish_on_page(&app, &returns, &started).await?;
        let to = headers.get(header::LOCATION).ok_or("no address")?;
        let to = to.to_str()?.replace(&format!("https://{HOST}"), "/api");
        assert_eq!(status, StatusCode::FOUND);
        let (_, asked) = open_page(&app, &to).await?;
        assert!(app.extended_outbox().await?.is_empty());

        // Each code works once: this one is entered once, however often the page is asked for.
        if asked_with != of_the_app {
            let wrong = page(sends(&app, &asked, &wrong_code(&secret)?).await?)?;
            let carries = wrong["reauthenticate"].as_str();
            assert_eq!(carries, asked_with.ends_with("=true").then_some("true"));
            continue;
        }
        let code = generate_totp_code(&secret, crate::second_step_codes::now()?)?;
        let answer = sends(&app, &asked, &code).await?;
        assert_eq!(answer, Answer::To(format!("{begins}{asked_with}")));
        let holds = consent_of(&app, ADA, (OIDC, &provider.id)).await?;
        assert!(holds.is_some_and(|consent| consent.is_second_step_passed));
    }
    Ok(())
}

/// Somebody who confirms from their mailbox meanwhile is in by that, and the page is done too.
async fn the_mailboxs_link_takes_the_pages_place() -> TestResult {
    let (app, idp, secret) = ada_without_her_second_step().await?;
    let address = asked_on_a_page(&app, &idp).await?;
    let link = link_from(&app, LinkKind::Mailbox, Duration::minutes(1)).await?;
    let (_, asked) = open_page(&app, &link).await?;
    let code = generate_totp_code(&secret, now()?)?;
    let confirmed = page(sends(&app, &asked, &code).await?)?;
    assert_eq!(confirmed["title"], "Single sign-on confirmed.");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    let (_, opened) = open_page(&app, &address).await?;
    assert_eq!(opened["title"], NOT_VALID);
    assert!(last_link(&app).await.is_err());
    Ok(())
}

ou_auth::twin_tests!(
    a_provider_confirmed_without_it_asks_for_it_on_a_page,
    only_a_second_step_that_is_set_up_is_asked_for,
    a_second_step_set_up_after_confirming_is_asked_for,
    another_page_gives_no_more_tries,
    an_owner_with_managed_sign_in_is_told_of_wrong_codes,
    the_page_waits_for_ten_minutes,
    the_page_ends_with_what_the_provider_was,
    the_page_ends_with_a_password_reset,
    everybody_else_is_asked_in_their_mailbox,
    a_browser_past_the_second_step_is_asked_for_no_code,
    the_apps_sign_in_goes_on_to_the_app,
    an_app_that_cannot_go_on_is_told_before_the_page,
    an_openid_connect_sign_in_goes_on_as_it_was_started,
    the_mailboxs_link_takes_the_pages_place,
);
