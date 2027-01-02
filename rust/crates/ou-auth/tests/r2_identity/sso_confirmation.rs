//! Confirming a project's single sign-on provider from the mailbox on
//! OneUptime's cloud: the sign-in's answer never carries the link, the link
//! goes to the address the provider asserted, and it works once. What the
//! consent it gives covers is in `sso_consents`.

use crate::common::{
    query_value, saml_provider, user, App, Idp, NoFetcher, TestResult, HOST, PROJECT, PROVIDER,
    SECRET, TEAM,
};
use crate::first_sign_ins::{oidc_sign_in, LONG_NAME, SHORTENED};
use crate::oidc_checks::{project_provider, Es256, Provider};
use crate::sso_links_and_sign_up_invitation::unclaimed_user;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_mail::{AccountMailKind, ExtendedAccountMailKind};
use ou_auth::crypto_tokens::JsonWebToken;
use ou_auth::passkeys::{FailingChallengeStore, InMemoryChallengeStore};
use ou_auth::project_sso_confirmation::{
    account_link, check_link, confirmation_signature, request_confirmation,
    request_confirmation_for_new_account, spend_link, LinkKind, ProjectSsoConfirmationOutcome,
};
use ou_auth::request_origin::RequestOrigin;
use ou_auth::router::{
    build_identity_router, EmailVerificationTokenRecord, GlobalAuthSettings, IdentityAppState,
    IdentityStore, InMemoryIdentityStore, OidcProviderConfig,
};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::sso_consent::{AskedConsent, ProjectSsoConsent, ProviderToConfirm, OIDC, SAML};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_security::disposable_email::{
    DISPOSABLE_EMAIL_SIGN_IN_TITLE, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
};
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

const CONFIRM: &str = "/api/identity/sso-sign-in-confirmation";

/// What a page that asks for a code tells whoever has none any more.
pub const NO_CODE_HINT: &str = "No longer have a code? Ask a Project Owner to clear your sign-in settings, or write to support@oneuptime.com.";

/// The test's own provider, as the email and the page name it.
pub const IDP_IN_WORDS: &str = "\"Project IdP\" (idp.example.com)";

pub fn confirm_uri(kind: &str, provider: &str) -> String {
    format!("{CONFIRM}/{kind}/{PROJECT}/{provider}")
}

/// The provider `id` of the test's project, as it is set up now.
pub async fn provider_now(
    app: &App,
    kind: &str,
    id: &str,
) -> Result<ProviderToConfirm, Box<dyn std::error::Error>> {
    let found = match kind {
        SAML => {
            let provider = app.store.find_saml_provider(id).await?;
            provider.as_ref().map(ProviderToConfirm::from)
        }
        _ => {
            let provider = app.store.find_oidc_provider(id).await?;
            provider.as_ref().map(ProviderToConfirm::from)
        }
    };
    Ok(found.ok_or("no provider")?)
}

/// What lets the provider `id` sign `email`'s account in, if anything does.
pub async fn consent_of(
    app: &App,
    email: &str,
    (kind, id): (&str, &str),
) -> Result<Option<ProjectSsoConsent>, Box<dyn std::error::Error>> {
    let account = app.account(email).await?;
    let provider = provider_now(app, kind, id).await?.consent;
    let consent = app
        .store
        .find_project_sso_consent(PROJECT, &account.id, &provider);
    Ok(consent.await?)
}

/// Stores a link for `email`'s account, as a sign-in `age` ago would have; answers its token and
/// signature.
pub async fn stored_link(
    app: &App,
    email: &str,
    kind: &str,
    provider: &str,
    age: Duration,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let account = app.account(email).await?;
    let asked = AskedConsent {
        token: Uuid::new_v4().to_string(),
        user_id: account.id,
        project_id: PROJECT.to_string(),
        provider: provider_now(app, kind, provider).await?.consent,
        asked_at: Utc::now() - age,
    };
    app.store.ask_project_sso_consent(&asked).await?;
    let link = account_link(&app.state, LinkKind::Mailbox, &asked, email);
    Ok((
        query_value(&link, "token")?,
        query_value(&link, "signature")?,
    ))
}

/// What a confirmation page shows, read back from its HTML as the view's
/// variables (`SsoSignInConfirmation.ejs`): its title and message, its
/// form's action, fields and button, and its link.
pub fn page_vars(html: &[u8]) -> Result<Value, Box<dyn std::error::Error>> {
    let html = std::str::from_utf8(html)?;
    let unescape = |text: &str| {
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&#34;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&")
    };
    // What follows `marker`, between `start` and `end`.
    let read = |marker: &str, start: &str, end: &str| -> Option<String> {
        let after = &html[html.find(marker)? + marker.len()..];
        let from = after.find(start)? + start.len();
        let to = after[from..].find(end)? + from;
        Some(unescape(after[from..to].trim()))
    };
    let mut vars = Map::new();
    for (name, marker, start, end) in [
        (
            "title",
            "data-testid=\"sso-confirmation-title\"",
            ">",
            "</h2>",
        ),
        (
            "message",
            "data-testid=\"sso-confirmation-message\"",
            ">",
            "</p>",
        ),
        ("formAction", "<form method=\"POST\"", "action=\"", "\""),
        ("token", "name=\"token\"", "value=\"", "\""),
        ("signature", "name=\"signature\"", "value=\"", "\""),
        ("secondStep", "name=\"secondStep\"", "value=\"", "\""),
        ("mobile", "name=\"mobile\"", "value=\"", "\""),
        ("state", "name=\"state\"", "value=\"", "\""),
        ("codeChallenge", "name=\"codeChallenge\"", "value=\"", "\""),
        (
            "codeChallengeMethod",
            "name=\"codeChallengeMethod\"",
            "value=\"",
            "\"",
        ),
        (
            "reauthenticate",
            "name=\"reauthenticate\"",
            "value=\"",
            "\"",
        ),
        ("account", "name=\"account\"", "value=\"", "\""),
        (
            "codeLabel",
            "<label for=\"sso-confirmation-code\"",
            ">",
            "</label>",
        ),
        (
            "codeRefusal",
            "data-testid=\"sso-confirmation-code-error\"",
            ">",
            "</p>",
        ),
        (
            "noCodeHint",
            "data-testid=\"sso-confirmation-no-code\"",
            ">",
            "</p>",
        ),
        (
            "buttonText",
            "data-testid=\"sso-confirmation-submit\"",
            "\">",
            "</button>",
        ),
        ("linkUrl", "<a href=\"", "", "\""),
        (
            "linkText",
            "data-testid=\"sso-confirmation-link\"",
            "\">",
            "</a>",
        ),
    ] {
        if let Some(value) = read(marker, start, end) {
            vars.insert(name.to_string(), Value::String(value));
        }
    }
    Ok(Value::Object(vars))
}

/// The page `request` is answered, as Node renders it: `200`, as HTML.
async fn page(
    app: &App,
    request: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, headers, html) = app.send(request).await?;
    let content_type = headers.get(header::CONTENT_TYPE).ok_or("no Content-Type")?;
    assert_eq!(content_type, "text/html; charset=utf-8");
    Ok((status, page_vars(&html)?))
}

/// The page a link to `uri` opens.
pub async fn open_page(
    app: &App,
    uri: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    page(
        app,
        Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())?,
    )
    .await
}

pub async fn confirm_page(
    app: &App,
    kind: &str,
    provider: &str,
    body: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(confirm_uri(kind, provider))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let (status, page) = page(app, request).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(page)
}

/// A new account's claim, signed as the sign-in signs it, `age` ago.
async fn new_account_claim(
    app: &App,
    email: &str,
    provider: &str,
    age: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut claims = Map::new();
    claims.insert(
        "purpose".into(),
        "project-sso-new-account-confirmation".into(),
    );
    claims.insert("email".into(), email.into());
    claims.insert("name".into(), "  Grace  ".into());
    claims.insert("kind".into(), "saml".into());
    claims.insert("projectId".into(), PROJECT.to_uppercase().into());
    claims.insert("providerId".into(), provider.into());
    let now = provider_now(app, SAML, provider).await;
    let fingerprint = now.map_or(String::new(), |provider| provider.consent.fingerprint);
    claims.insert("providerFingerprint".into(), fingerprint.into());
    let key = &app.state.config.token_signing_key;
    Ok(JsonWebToken::sign_json_payload(
        key,
        claims,
        24 * 60 * 60,
        Some(Utc::now() - age),
    )?)
}

/// The mailbox gets the link; the sign-in's answer is the same "check your
/// email" for every address and never carries it. Before, the answer
/// carried a token that, posted back, let whoever held the provider's
/// assertion confirm in the account owner's place.
async fn a_cloud_sign_in_mails_the_link_and_never_answers_it() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;

    let (status, headers, body) = app.saml_sign_in(&idp, "ada@example.com").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let html = String::from_utf8(body)?;
    assert!(html.contains("Check your email."));
    assert!(html.contains("If this address can sign in through this project&#39;s single sign-on, we have emailed it a link to finish signing in. You only need to do this once for this provider. Please do not forget to check spam."));

    let outbox = app.extended_outbox().await?;
    assert_eq!(outbox.len(), 1);
    let mail = &outbox[0];
    assert_eq!(mail.kind, ExtendedAccountMailKind::ConfirmProjectSsoSignIn);
    assert_eq!(mail.to, "ada@example.com");
    assert_eq!(
        mail.subject,
        "Confirm single sign-on for your OneUptime account"
    );
    let link = mail.link.clone().ok_or("link")?;
    let prefix = format!(
        "https://{HOST}/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}?token="
    );
    assert!(link.starts_with(&prefix));
    let (token, signature) = (
        query_value(&link, "token")?,
        query_value(&link, "signature")?,
    );
    let key = &app.state.config.token_signing_key;
    assert_eq!(
        signature,
        confirmation_signature(
            LinkKind::Mailbox,
            key,
            &token,
            (SAML, PROJECT, PROVIDER),
            "ada@example.com"
        )
    );
    assert!(!format!("{mail:?}").contains(&token));

    // The page the link opens asks to confirm, and spends nothing.
    let (status, page) = open_page(
        &app,
        &format!(
            "{}?token={token}&signature={signature}",
            confirm_uri("saml", PROVIDER)
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["title"], "Confirm single sign-on.");
    assert_eq!(page["token"], token.as_str());
    assert_eq!(page["signature"], signature.as_str());
    assert_eq!(
        page["formAction"],
        format!("/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}")
    );

    let body = json!({ "token": token, "signature": signature });
    let page = confirm_page(&app, "saml", PROVIDER, body.clone()).await?;
    assert_eq!(page["title"], "Single sign-on confirmed.");
    assert_eq!(
        page["linkUrl"],
        format!("/identity/sso/{PROJECT}/{PROVIDER}")
    );
    let ada = app.account("ada@example.com").await?;
    let given = consent_of(&app, "ada@example.com", (SAML, PROVIDER)).await?;
    let given = given.ok_or("no consent")?;
    assert!(!given.is_second_step_passed);
    // It says who may sign Ada in, and adds her to nothing.
    assert!(app.store.user_projects(&ada.id).await?.is_empty());
    assert!(app.refreshed.users().is_empty());

    // Once: the same link again is one already used.
    let page = confirm_page(&app, "saml", PROVIDER, body).await?;
    assert_eq!(page["title"], "This link is not valid.");

    // And the provider now signs Ada in, which adds her to its project.
    let (status, _, _) = app.saml_sign_in(&idp, "ada@example.com").await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(app.store.user_projects(&ada.id).await?.contains(PROJECT));
    assert_eq!(app.refreshed.users(), [ada.id]);
    assert_eq!(app.refreshed.projects(), [[PROJECT]]);
    Ok(())
}

/// A blocked account and a OneUptime administrator get the same answer,
/// and no email.
async fn blocked_and_administrator_accounts_get_the_answer_and_no_email() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    let mut admin = user("boss@example.com", "Boss-Password-1")?;
    admin.is_master_admin = true;
    app.store.upsert_user(admin).await?;
    for email in ["blocked@example.com", "boss@example.com"] {
        let (status, headers, body) = app.saml_sign_in(&idp, email).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let html = String::from_utf8(body)?;
        assert!(html.contains("Check your email."));
    }
    assert!(app.extended_outbox().await?.is_empty());
    Ok(())
}

/// Whoever administers a project can name any address there: the email says which provider of
/// which project asks, and when, from where and on which device its sign-in came, on the clock of
/// the account's person - in UTC for an address with no account, which is told that confirming
/// sets one up.
async fn the_email_names_the_provider_and_where_its_sign_in_came_from() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store.name_project(PROJECT, "Acme");
    let mut ada = user("ada@example.com", "Ada-Password-1")?;
    ada.timezone = Some("Asia/Kolkata".to_string());
    app.store.upsert_user(ada).await?;
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    for email in ["ada@example.com", "new@example.com"] {
        let answer = STANDARD.encode(idp.response(&sp, email)?);
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("SAMLResponse", &answer)
            .finish();
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-forwarded-for", "203.0.113.24")
            .header(header::USER_AGENT, "curl/8.5.0")
            .body(Body::from(form))?;
        assert_eq!(app.send(request).await?.0, StatusCode::OK);
    }
    let mut outbox = app.extended_outbox().await?;
    outbox.sort_by(|one, other| one.to.cmp(&other.to));
    let [ada, new] = &outbox[..] else {
        return Err(format!("{outbox:?}").into());
    };
    for (mail, kind, zone) in [
        (ada, ExtendedAccountMailKind::ConfirmProjectSsoSignIn, "IST"),
        (
            new,
            ExtendedAccountMailKind::ConfirmProjectSsoNewAccount,
            "UTC",
        ),
    ] {
        assert_eq!(
            (mail.kind, mail.resource_name.as_deref()),
            (kind, Some("Acme"))
        );
        let provider = provider_now(&app, SAML, PROVIDER).await?;
        assert_eq!(mail.sso_provider, Some(provider.in_words()));
        assert_eq!(provider.in_words(), IDP_IN_WORDS);
        let origin = mail.origin.as_ref().ok_or("no origin")?;
        assert!(origin.requested_at.ends_with(zone), "{origin:?}");
        assert_eq!(
            (
                origin.request_ip_address.as_str(),
                origin.request_device.as_str()
            ),
            ("203.0.113.24", "curl")
        );
    }
    Ok(())
}

/// At most one email per account and provider, and per new address and
/// provider, in five minutes, and at most three for all of a project's
/// providers: its admins can add and change as many as they like.
async fn a_mailbox_gets_one_email_a_provider_and_three_a_project_in_five_minutes() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;
    for email in [
        "ada@example.com",
        "ada@example.com",
        "new@example.com",
        "NEW@example.com",
    ] {
        let (status, _, _) = app.saml_sign_in(&idp, email).await?;
        assert_eq!(status, StatusCode::OK);
    }
    // The emails are sent after the answers, in no set order.
    let sent_to = || async {
        let sent = app.extended_outbox().await?.into_iter();
        let mut sent: Vec<String> = sent.map(|mail| mail.to).collect();
        sent.sort();
        Ok::<_, Box<dyn std::error::Error>>(sent)
    };
    assert_eq!(sent_to().await?, ["ada@example.com", "new@example.com"]);

    // The same provider set up anew is another one, and a mailbox hears of three.
    for turn in 1..=4 {
        let mut provider = saml_provider(PROVIDER, &idp, &[TEAM]);
        provider.sign_on_url = format!("https://idp.example.com/{turn}");
        app.store.seed_saml_provider(provider);
        let (status, _, _) = app.saml_sign_in(&idp, "ada@example.com").await?;
        assert_eq!(status, StatusCode::OK);
    }
    let sent = sent_to().await?;
    assert_eq!(sent.iter().filter(|to| *to == "ada@example.com").count(), 3);
    Ok(())
}

/// A failure while asking (here, the store that keeps the five-minute
/// slots) sends nothing and reaches no answer: Node logs it.
async fn a_failure_while_asking_sends_nothing() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_challenges(config, Arc::new(FailingChallengeStore))?;
    let ada = user("ada@example.com", "Ada-Password-1")?;
    let origin = RequestOrigin::default();
    let provider = ProviderToConfirm::from(&saml_provider(PROVIDER, &Idp::new()?, &[TEAM]));
    request_confirmation(&app.state, &ada, PROJECT, &provider, &origin).await;
    let new = "new@example.com";
    request_confirmation_for_new_account(&app.state, new, None, PROJECT, &provider, &origin).await;
    assert!(app.extended_outbox().await?.is_empty());
    Ok(())
}

/// Somebody new whose provider gives them a name longer than an account holds confirms with the
/// link they are sent, and their account has as much of the name as fits.
async fn a_name_too_long_for_an_account_is_cut_when_its_owner_confirms() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let app = App::with_fetcher(config, idp.clone())?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let person = ("ada@example.com", LONG_NAME);
    let (status, page) = oidc_sign_in(&app, &idp, &es256, &provider, person).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    let outbox = app.extended_outbox().await?;
    let link = outbox.first().and_then(|mail| mail.link.as_deref());
    let account = query_value(link.ok_or("no link")?, "account")?;
    let confirmed = confirm_page(&app, "oidc", &provider.id, json!({ "account": account })).await?;
    assert_eq!(
        confirmed["title"], "Single sign-on confirmed.",
        "{confirmed}"
    );
    assert_eq!(app.account("ada@example.com").await?.name, SHORTENED);
    Ok(())
}

/// The account's link is checked in Node's order, and each refusal ends on
/// Node's page; only a confirmation spends it.
async fn an_accounts_link_is_checked_as_node_checks_it() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 1);
    let now = Duration::zero();
    for email in ["ada@example.com", "moved@example.com", "late@example.com"] {
        app.store
            .upsert_user(user(email, "Some-Password-1")?)
            .await?;
    }
    let mut boss = user("boss@example.com", "Boss-Password-1")?;
    boss.is_master_admin = true;
    app.store.upsert_user(boss).await?;
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;

    let invalid = "This link is not valid.";
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", PROVIDER, now).await?;
    for (kind, token, signature) in [
        ("ldap", token.as_str(), signature.as_str()),
        ("saml", "not-a-uuid", signature.as_str()),
        ("saml", token.as_str(), "0".repeat(64).as_str()),
    ] {
        let body = json!({ "token": token, "signature": signature });
        assert_eq!(
            confirm_page(&app, kind, PROVIDER, body).await?["title"],
            invalid
        );
    }
    let (status, page) = open_page(
        &app,
        &format!(
            "{}?token={token}&signature=00",
            confirm_uri("saml", PROVIDER)
        ),
    )
    .await?;
    assert_eq!(
        (status, page["title"].as_str()),
        (StatusCode::OK, Some(invalid))
    );

    // Signed, but never stored.
    let unknown = Uuid::new_v4().to_string();
    let key = &app.state.config.token_signing_key;
    let address = (SAML, PROJECT, PROVIDER);
    let unknown_signature =
        confirmation_signature(LinkKind::Mailbox, key, &unknown, address, "ada@example.com");
    let body = json!({ "token": unknown, "signature": unknown_signature });
    assert_eq!(
        confirm_page(&app, "saml", PROVIDER, body).await?["title"],
        invalid
    );

    // Past its time, the link says so, and stays so.
    let a_day_ago = Duration::hours(24) + Duration::seconds(1);
    let (token, signature) =
        stored_link(&app, "late@example.com", "saml", PROVIDER, a_day_ago).await?;
    let body = json!({ "token": token, "signature": signature });
    for _ in 0..2 {
        let page = confirm_page(&app, "saml", PROVIDER, body.clone()).await?;
        assert_eq!(page["title"], "This link has expired.");
    }

    // The account no longer has the address the link went to.
    let (token, signature) = stored_link(&app, "moved@example.com", "saml", PROVIDER, now).await?;
    let mut moved = app.account("moved@example.com").await?;
    moved.email = "elsewhere@example.com".to_string();
    app.store.upsert_user(moved).await?;
    let body = json!({ "token": token, "signature": signature });
    assert_eq!(
        confirm_page(&app, "saml", PROVIDER, body).await?["title"],
        invalid
    );

    // A OneUptime administrator never signs in through a project's provider.
    let (token, signature) = stored_link(&app, "boss@example.com", "saml", PROVIDER, now).await?;
    let body = json!({ "token": token, "signature": signature });
    assert_eq!(
        confirm_page(&app, "saml", PROVIDER, body).await?["title"],
        invalid
    );

    let (token, signature) =
        stored_link(&app, "blocked@example.com", "saml", PROVIDER, now).await?;
    let body = json!({ "token": token, "signature": signature });
    assert_eq!(
        confirm_page(&app, "saml", PROVIDER, body).await?["title"],
        "Account blocked."
    );

    // A provider turned off, or another project's, is not available.
    let off = Uuid::new_v4().to_string();
    let mut provider = saml_provider(&off, &idp, &[TEAM]);
    provider.is_enabled = false;
    app.store.seed_saml_provider(provider);
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", &off, now).await?;
    let body = json!({ "token": token, "signature": signature });
    let page = confirm_page(&app, "saml", &off, body.clone()).await?;
    assert_eq!(page["title"], "Single sign-on is not available.");

    // A provider with no teams of its project has nowhere to add Ada.
    let teamless = Uuid::new_v4().to_string();
    app.store
        .seed_saml_provider(saml_provider(&teamless, &idp, &["another-projects-team"]));
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", &teamless, now).await?;
    let body = json!({ "token": token, "signature": signature });
    assert_eq!(
        confirm_page(&app, "saml", &teamless, body).await?["title"],
        "No teams added."
    );

    // Ada confirms, and takes the project's one seat with her next sign-in. The next newcomer
    // confirms as well, and is told at theirs that there is no room.
    for (email, status) in [
        ("ada@example.com", StatusCode::FOUND),
        ("late@example.com", StatusCode::OK),
    ] {
        let (token, signature) = stored_link(&app, email, "saml", PROVIDER, now).await?;
        let body = json!({ "token": token, "signature": signature });
        assert_eq!(
            confirm_page(&app, "saml", PROVIDER, body).await?["title"],
            "Single sign-on confirmed."
        );
        let (answered, _, answer) = app.saml_sign_in(&idp, email).await?;
        let answer = String::from_utf8_lossy(&answer);
        assert_eq!(answered, status, "{email}: {answer}");
        if status != StatusCode::FOUND {
            assert!(answer.contains("Ask a Project Owner"), "{answer}");
        }
    }
    Ok(())
}

/// An OIDC provider's link confirms the same way, and continues to its own
/// sign-in; an unverified account is verified by the link, which ends a
/// password that was chosen for it before.
async fn an_oidc_providers_link_confirms_too() -> TestResult {
    let app = App::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    let oidc = Uuid::new_v4().to_string();
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: oidc.clone(),
        owner_id: Some(PROJECT.to_string()),
        name: "Project OIDC".to_string(),
        description: String::new(),
        is_enabled: true,
        discovery_url: "https://oidc.example.com/.well-known/openid-configuration".to_string(),
        issuer_url: "https://oidc.example.com".to_string(),
        authorization_endpoint: "https://oidc.example.com/authorize".to_string(),
        client_id: "client".to_string(),
        client_secret: "client-secret".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![TEAM.to_string()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
        sign_out_of_identity_provider: false,
    });
    let mut ada = user("ada@example.com", "Ada-Password-1")?;
    ada.is_email_verified = false;
    let ada = app.store.upsert_user(ada).await?;
    app.store
        .add_user_to_project_teams(PROJECT, &ada.id, &[TEAM.to_string()])
        .await?;
    let now = Duration::zero();
    let (token, signature) = stored_link(&app, "ada@example.com", "oidc", &oidc, now).await?;
    let body = json!({ "token": token, "signature": signature });
    let page = confirm_page(&app, "oidc", &oidc, body).await?;
    assert_eq!(page["title"], "Single sign-on confirmed.");
    assert_eq!(page["linkUrl"], format!("/identity/oidc/{PROJECT}/{oidc}"));
    let ada = app.account("ada@example.com").await?;
    assert!(ada.is_email_verified && ada.is_password_generated);
    let given = consent_of(&app, "ada@example.com", (OIDC, &oidc)).await?;
    assert!(given.is_some());
    let sent = app.outbox().await?;
    let told: Vec<_> = sent.iter().map(|mail| (&*mail.to, mail.kind)).collect();
    assert_eq!(
        told,
        [("ada@example.com", AccountMailKind::SignUpPasswordRemoved)]
    );
    Ok(())
}

/// An address with no account gets a signed claim instead of a stored
/// token: it sets the account up, works for 24 hours and once - while there
/// is no account at the address - and is read only for its own kind, project
/// and provider.
async fn an_address_with_no_account_confirms_with_a_signed_claim() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let (status, _, _) = app.saml_sign_in(&idp, "grace@example.com").await?;
    assert_eq!(status, StatusCode::OK);
    let outbox = app.extended_outbox().await?;
    let link = outbox
        .iter()
        .find(|mail| mail.to == "grace@example.com")
        .and_then(|mail| mail.link.clone())
        .ok_or("link")?;
    let account = query_value(&link, "account")?;

    let (status, page) = open_page(
        &app,
        &format!("{}?account={account}", confirm_uri("saml", PROVIDER)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["title"], "Confirm single sign-on.");
    assert_eq!(page["account"], account.as_str());

    let body = json!({ "account": account });
    let page = confirm_page(&app, "saml", PROVIDER, body.clone()).await?;
    assert_eq!(page["title"], "Single sign-on confirmed.");
    let grace = app.account("grace@example.com").await?;
    assert!(grace.is_email_verified && grace.is_password_generated);
    let given = consent_of(&app, "grace@example.com", (SAML, PROVIDER)).await?;
    assert!(given.is_some());
    // Its account is there now: the link is one already used.
    let invalid = "This link is not valid.";
    let page = confirm_page(&app, "saml", PROVIDER, body).await?;
    assert_eq!(page["title"], invalid);
    // Grace is in the project with the sign-in that follows.
    assert!(app.store.user_projects(&grace.id).await?.is_empty());
    let (status, _, _) = app.saml_sign_in(&idp, "grace@example.com").await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(app.store.user_projects(&grace.id).await?.contains(PROJECT));
    // The link proved the address, which a project's own provider alone does not.
    assert!(!app.store.is_address_unproved(&grace.id).await?);

    // A claim read for its own link only, and one past its 24 hours.
    let (now, a_day_ago) = (Duration::zero(), Duration::hours(25));
    let expired = new_account_claim(&app, "late@example.com", PROVIDER, a_day_ago).await?;
    let other_provider = Uuid::new_v4().to_string();
    for (claim, kind, path_provider, title) in [
        (expired.as_str(), "saml", PROVIDER, "This link has expired."),
        ("not-a-claim", "saml", PROVIDER, invalid),
        (account.as_str(), "saml", other_provider.as_str(), invalid),
        (account.as_str(), "ldap", PROVIDER, invalid),
    ] {
        let uri = format!("{}?account={claim}", confirm_uri(kind, path_provider));
        assert_eq!(open_page(&app, &uri).await?.1["title"], title);
        let body = json!({ "account": claim });
        assert_eq!(
            confirm_page(&app, kind, path_provider, body).await?["title"],
            title
        );
    }

    // An account somebody made at the address since is not the claim's to let in, and a provider
    // that is gone sets none up.
    app.store
        .upsert_user(user("made.since@example.com", "Made-Password-1")?)
        .await?;
    for (email, provider, title) in [
        ("made.since@example.com", PROVIDER, invalid),
        (
            "gone@example.com",
            other_provider.as_str(),
            "Single sign-on is not available.",
        ),
    ] {
        let claim = new_account_claim(&app, email, provider, now).await?;
        let body = json!({ "account": claim });
        assert_eq!(
            confirm_page(&app, "saml", provider, body).await?["title"],
            title
        );
    }
    let made_since = consent_of(&app, "made.since@example.com", (SAML, PROVIDER)).await?;
    assert!(made_since.is_none());
    let teamless = Uuid::new_v4().to_string();
    app.store
        .seed_saml_provider(saml_provider(&teamless, &idp, &["another-projects-team"]));
    let claim = new_account_claim(&app, "lin@example.com", &teamless, now).await?;
    let body = json!({ "account": claim });
    assert_eq!(
        confirm_page(&app, "saml", &teamless, body).await?["title"],
        "No teams added."
    );
    Ok(())
}

/// A project's single sign-on makes no account that a sign-up would be
/// refused, nor opens one that was made there for somebody: whoever opens
/// the link reads why.
async fn single_sign_on_opens_no_account_that_may_not_sign_up() -> TestResult {
    let app = App::cloud()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store.set_global_settings(GlobalAuthSettings {
        blocked_email_domains: Some("blocked-mail.test".to_string()),
        ..GlobalAuthSettings::default()
    });
    for (email, reason) in [
        ("someone@euploading.com", DISPOSABLE_EMAIL_SIGN_UP_MESSAGE),
        (
            "someone@blocked-mail.test",
            BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE,
        ),
    ] {
        let refused = (json!(DISPOSABLE_EMAIL_SIGN_IN_TITLE), json!(reason));
        let told = |page: Value| (page["title"].clone(), page["message"].clone());
        let claim = new_account_claim(&app, email, PROVIDER, Duration::zero()).await?;
        let body = json!({ "account": claim });
        let page = confirm_page(&app, "saml", PROVIDER, body).await?;
        assert_eq!(told(page), refused);
        assert!(app.store.find_user_by_email(email).await?.is_none());

        app.store.upsert_user(unclaimed_user(email)).await?;
        let now = Duration::zero();
        let link = stored_link(&app, email, "saml", PROVIDER, now);
        let (token, signature) = link.await?;
        let body = json!({ "token": token, "signature": signature });
        let page = confirm_page(&app, "saml", PROVIDER, body).await?;
        assert_eq!(told(page), refused);
        let given = consent_of(&app, email, (SAML, PROVIDER)).await?;
        assert!(given.is_none());
        assert!(!app.account(email).await?.is_email_verified);
    }
    Ok(())
}

/// Two confirmations of one link that both pass the checks before either
/// spends it: only the first lets the provider in. And what ends an
/// account's links ends one that was checked just before.
async fn a_link_spent_since_it_was_checked_is_one_already_used() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;
    let now = Duration::zero();
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", PROVIDER, now).await?;
    let address = (SAML, PROJECT, PROVIDER);
    let check = || check_link(&app.state, (LinkKind::Mailbox, &token, &signature), address);
    let first = check().await?.map_err(|o| format!("{o:?}"))?;
    let second = check().await?.map_err(|o| format!("{o:?}"))?;
    assert!(!format!("{first:?}").contains(&token));
    let outcome = spend_link(&app.state, first, false).await?;
    assert_eq!(outcome, ProjectSsoConfirmationOutcome::Confirmed);
    let outcome = spend_link(&app.state, second, false).await?;
    assert_eq!(outcome, ProjectSsoConfirmationOutcome::InvalidLink);

    app.store
        .upsert_user(user("lin@example.com", "Lin-Password-1")?)
        .await?;
    let (token, signature) = stored_link(&app, "lin@example.com", "saml", PROVIDER, now).await?;
    let checked = check_link(&app.state, (LinkKind::Mailbox, &token, &signature), address).await?;
    let checked = checked.map_err(|o| format!("{o:?}"))?;
    let lin = app.account("lin@example.com").await?;
    let mut with_second_step = lin.clone();
    with_second_step.enable_two_factor_auth = true;
    app.store.update_user(&lin, &with_second_step).await?;
    let outcome = spend_link(&app.state, checked, false).await?;
    assert_eq!(outcome, ProjectSsoConfirmationOutcome::InvalidLink);
    let given = consent_of(&app, "lin@example.com", (SAML, PROVIDER)).await?;
    assert!(given.is_none());
    Ok(())
}

/// A server with no mail delivery set up sends nothing, and says so in its
/// log without the link; the stored link names its account, not its token.
async fn a_server_that_cannot_email_sends_nothing() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    let store = Arc::new(InMemoryIdentityStore::new());
    let state = IdentityAppState::new(
        config,
        store.clone(),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(NoFetcher),
    )?;
    let _router = build_identity_router(Arc::new(state.clone()));
    let ada = store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;
    let origin = RequestOrigin::default();
    let provider = ProviderToConfirm::from(&saml_provider(PROVIDER, &Idp::new()?, &[TEAM]));
    request_confirmation(&state, &ada, PROJECT, &provider, &origin).await;

    let asked = AskedConsent {
        token: "c0ffee00-0000-4000-8000-000000000001".to_string(),
        user_id: ada.id.clone(),
        project_id: PROJECT.to_string(),
        provider: provider.consent,
        asked_at: Utc::now(),
    };
    let printed = format!("{asked:?}");
    assert!(!printed.contains("c0ffee00") && printed.contains(&ada.id));
    let record = EmailVerificationTokenRecord {
        token: "c0ffee00-0000-4000-8000-000000000001".to_string(),
        user_id: ada.id,
        email: ada.email,
        expires_at: Utc::now(),
        created_at: Utc::now(),
    };
    let printed = format!("{record:?}");
    assert!(!printed.contains("c0ffee00") && printed.contains("ada@example.com"));
    Ok(())
}

/// The page posts its form as a browser posts one, and the fields are read
/// as Express's body parsers leave them: a field sent more than once is a
/// list, which reads as no text, so the link is not valid and stays unspent;
/// a body that is neither a form nor JSON has no fields; a JSON body that
/// does not parse is refused.
async fn a_posted_form_is_read_as_express_reads_it() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;
    let now = Duration::zero();
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", PROVIDER, now).await?;
    let (token, signature) = (token.as_str(), signature.as_str());
    let uri = confirm_uri("saml", PROVIDER);
    let page_of = |bytes: Vec<u8>| page_vars(&bytes);

    for fields in [
        vec![("token", token), ("token", token), ("signature", signature)],
        vec![
            ("token", token),
            ("signature", signature),
            ("signature", signature),
            ("signature", signature),
        ],
    ] {
        let (status, _, page) = app.post_form(&uri, &fields).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page_of(page)?["title"], "This link is not valid.");
    }

    let as_text = Request::builder()
        .method(Method::POST)
        .uri(&uri)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(format!("token={token}&signature={signature}")))?;
    let (status, _, page) = app.send(as_text).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page_of(page)?["title"], "This link is not valid.");

    let broken = Request::builder()
        .method(Method::POST)
        .uri(&uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"token\":"))?;
    let (status, _, refusal) = app.send(broken).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let refusal: Value = serde_json::from_slice(&refusal)?;
    let message = refusal["message"].as_str().unwrap_or_default();
    let not_json = "The request body is not valid JSON, ";
    assert!(message.starts_with(not_json), "{message}");

    let fields = [("token", token), ("signature", signature)];
    let (status, _, page) = app.post_form(&uri, &fields).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page_of(page)?["title"], "Single sign-on confirmed.");
    Ok(())
}

/// The page a link opens names the provider it confirms, with the host its
/// people sign in at, and the provider's project - "your organization" when
/// the project has no name - escaped, and carries the link back in its form.
async fn a_links_page_names_the_provider_and_its_project() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    app.store
        .upsert_user(user("ada@example.com", "Ada-Password-1")?)
        .await?;
    let now = Duration::zero();
    let (token, signature) = stored_link(&app, "ada@example.com", "saml", PROVIDER, now).await?;
    let uri = format!(
        "{}?token={token}&signature={signature}",
        confirm_uri("saml", PROVIDER)
    );
    let asks = |name: &str| {
        format!("Allow {IDP_IN_WORDS}, a single sign-on provider of the OneUptime project \"{name}\", to sign you in? It can then sign you in to your whole OneUptime account, not only to this project. You only need to do this once for this provider. If you did not just try to sign in through it, close this page.")
    };
    for (name, named) in [("", "your organization"), ("Acme <\"&'>", "Acme <'&'>")] {
        app.store.name_project(PROJECT, name);
        let (status, page) = open_page(&app, &uri).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["message"], asks(named), "{name}");
    }
    let request = Request::builder().uri(&uri).body(Body::empty())?;
    let (_, _, html) = app.send(request).await?;
    let html = String::from_utf8(html)?;
    let action = format!("/identity/sso-sign-in-confirmation/saml/{PROJECT}/{PROVIDER}");
    for shown in [
        "<title> Confirm single sign-on. </title>".to_string(),
        "project &#34;Acme &lt;&#39;&amp;&#39;&gt;&#34;, to sign you in".to_string(),
        format!("<form method=\"POST\" action=\"{action}\" class=\"mt-6\">\n"),
        format!("    <input type=\"hidden\" name=\"token\" value=\"{token}\" />\n"),
        format!("    <input type=\"hidden\" name=\"signature\" value=\"{signature}\" />\n"),
        "hover:bg-indigo-700\">\n                                Confirm Sign-In\n".to_string(),
    ] {
        assert!(html.contains(&shown), "{shown}");
    }

    // A new account's page names them as well.
    let claim = new_account_claim(&app, "grace@example.com", PROVIDER, now).await?;
    let uri = format!("{}?account={claim}", confirm_uri("saml", PROVIDER));
    let (_, page) = open_page(&app, &uri).await?;
    let asks_new = format!("Allow {IDP_IN_WORDS}, a single sign-on provider of the OneUptime project \"Acme <'&'>\", to set up your OneUptime account and sign you in? If you did not just try to sign in through it, close this page.");
    assert_eq!(page["message"], asks_new);
    assert_eq!(page["account"], claim.as_str());

    // The same link, sent to another provider's page, is none.
    let other = Uuid::new_v4().to_string();
    let uri = format!(
        "{}?token={token}&signature={signature}",
        confirm_uri("saml", &other)
    );
    let (_, page) = open_page(&app, &uri).await?;
    assert_eq!(page["title"], "This link is not valid.");
    Ok(())
}

ou_auth::twin_tests!(
    a_cloud_sign_in_mails_the_link_and_never_answers_it,
    a_links_page_names_the_provider_and_its_project,
    blocked_and_administrator_accounts_get_the_answer_and_no_email,
    the_email_names_the_provider_and_where_its_sign_in_came_from,
    a_mailbox_gets_one_email_a_provider_and_three_a_project_in_five_minutes,
    a_failure_while_asking_sends_nothing,
    a_name_too_long_for_an_account_is_cut_when_its_owner_confirms,
    an_accounts_link_is_checked_as_node_checks_it,
    an_oidc_providers_link_confirms_too,
    an_address_with_no_account_confirms_with_a_signed_claim,
    single_sign_on_opens_no_account_that_may_not_sign_up,
    a_link_spent_since_it_was_checked_is_one_already_used,
    a_server_that_cannot_email_sends_nothing,
    a_posted_form_is_read_as_express_reads_it,
);
