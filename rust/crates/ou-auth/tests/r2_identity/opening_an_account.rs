//! Nobody opens an account at an address whose domain may not sign up, whichever way it was made:
//! every way an account is made for somebody, at every way they could open it first, on OneUptime
//! Cloud and on a server of one's own. An account somebody uses keeps its every way in.

use crate::common::{sends_email, user, App, Idp, Logs, TestResult, SECRET};
use crate::oidc_checks::Fallible;
use crate::provider_pages::{assert_page, location, Providers};
use crate::sso_links_and_sign_up_invitation::unclaimed_user;
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::AccountMailKind;
use ou_auth::router::{GlobalAuthSettings, IdentityStore, MarketplaceAccount, UserRecord};
use ou_security::disposable_email::{
    DISPOSABLE_EMAIL_SIGN_IN_TITLE, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
};
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use serde_json::json;
use uuid::Uuid;

/// A disposable email service's domain, and one the server's master admin blocked.
const DISPOSABLE: &str = "euploading.com";
const BLOCKED: &str = "mail.blocked-mail.test";

/// Where an address is, on OneUptime Cloud or not, and what whoever would open an account there
/// is told; `None` where anybody may.
const PLACES: [(bool, &str, Option<&str>); 6] = [
    (true, DISPOSABLE, Some(DISPOSABLE_EMAIL_SIGN_UP_MESSAGE)),
    (true, BLOCKED, Some(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)),
    (true, "example.com", None),
    (false, DISPOSABLE, None),
    (false, BLOCKED, Some(BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)),
    (false, "example.com", None),
];

/// What makes an account for somebody, and how it leaves it: with a password nobody knows or
/// without one, its address taken as theirs or not.
const MAKERS: [(&str, bool, bool); 3] = [
    ("invitation", false, false),
    ("user-sync", true, true),
    ("single-sign-on", true, false),
];

/// An address at `domain` that no other server of the run has: over PostgreSQL they share one
/// database.
fn address(name: &str, is_cloud: bool, domain: &str) -> String {
    let server = if is_cloud { "cloud" } else { "own" };
    format!("{name}.{server}@{domain}")
}

/// An account of each maker at each place of a server, which nobody has opened, for `way` to open
/// it, and what whoever does is told.
fn made_for_somebody(is_cloud: bool, way: &str) -> Vec<(UserRecord, Option<&'static str>)> {
    let places = PLACES.iter().filter(|place| place.0 == is_cloud);
    let accounts = places.flat_map(|(_, domain, refusal)| {
        MAKERS
            .iter()
            .map(move |(maker, has_password, is_verified)| {
                let email = address(&format!("{maker}.{way}"), is_cloud, domain);
                let mut account = unclaimed_user(&email);
                if *has_password {
                    account.password_hash = "one-nobody-knows".to_string();
                    account.is_password_generated = true;
                }
                account.is_email_verified = *is_verified;
                (account, *refusal)
            })
    });
    accounts.collect()
}

/// A server on OneUptime Cloud or of one's own, which sends email and offers both providers.
fn server(is_cloud: bool) -> Fallible<Providers> {
    let providers = Providers::on(is_cloud)?.without_attempt_limits()?;
    sends_email(&providers.app);
    Ok(providers)
}

/// The server's master admin blocks [`BLOCKED`]'s domain.
fn block_a_domain(app: &App) {
    app.store.set_global_settings(GlobalAuthSettings {
        blocked_email_domains: Some("blocked-mail.test".to_string()),
        ..GlobalAuthSettings::default()
    });
}

/// "Forgot password" answers every address alike. Where it sent nothing for that reason, the
/// server's log says so, with the domain and not with whose address it was.
async fn a_link_opens_an_account_where_its_person_may_sign_up() -> TestResult {
    for is_cloud in [true, false] {
        let app = server(is_cloud)?.app;
        block_a_domain(&app);
        for (account, refusal) in made_for_somebody(is_cloud, "link") {
            let email = account.email.clone();
            app.store.upsert_user(account).await?;
            let (logs, recording) = Logs::record();
            let asked = json!({ "data": { "email": email } });
            let (status, _, body) = app.post("/api/identity/forgot-password", asked).await?;
            assert_eq!((status, body), (StatusCode::OK, json!({})), "{email}");
            let sent = app.outbox().await?;
            drop(recording);
            let is_sent = sent.iter().any(|mail| mail.to == email);
            assert_eq!(is_sent, refusal.is_none(), "{email}");
            let kept = app.account(&email).await?;
            assert_eq!(kept.reset_password_token.is_some(), is_sent, "{email}");

            let log = logs.text();
            assert_eq!(log.contains("No password link was sent"), !is_sent, "{log}");
            if !is_sent {
                let domain = email.rsplit('@').next().unwrap_or_default();
                assert!(log.contains(domain) && !log.contains(&email), "{log}");
            }
        }
    }
    Ok(())
}

/// A sign-in with a provider, and one a marketplace vouches for, give the reason a sign-up there
/// is given.
async fn a_provider_opens_an_account_where_its_person_may_sign_up() -> TestResult {
    for is_cloud in [true, false] {
        let providers = server(is_cloud)?;
        let app = &providers.app;
        block_a_domain(app);
        for provider in ["google", "microsoft"] {
            for (account, refusal) in made_for_somebody(is_cloud, provider) {
                let (id, email) = (account.id.clone(), account.email.clone());
                app.store.upsert_user(account).await?;
                let answer = providers.sign_in(provider, &email).await?;
                match refusal {
                    Some(reason) => assert_page(&answer, DISPOSABLE_EMAIL_SIGN_IN_TITLE, reason),
                    None => assert_eq!(location(&answer.1), Some("/dashboard"), "{email}"),
                }
                let is_open = app.store.has_been_signed_in_to(&id).await?;
                assert_eq!(is_open, refusal.is_none(), "{provider}: {email}");
            }
        }
        for (account, refusal) in made_for_somebody(is_cloud, "marketplace") {
            let email = account.email.clone();
            app.store.upsert_user(account).await?;
            let told = match app.state.marketplace_account(&email, None).await? {
                MarketplaceAccount::Found(_) => None,
                MarketplaceAccount::Refused { message, .. } => Some(message),
            };
            assert_eq!(told.as_deref(), refusal, "{email}");
        }
    }
    Ok(())
}

/// One with a password its person chose, and one they signed in to with a provider before the
/// domain was blocked.
async fn an_account_in_use_keeps_its_every_way_in() -> TestResult {
    for is_cloud in [true, false] {
        let providers = server(is_cloud)?;
        let app = &providers.app;
        app.store.set_global_settings(GlobalAuthSettings::default());
        let with_password = [
            address("password", is_cloud, BLOCKED),
            address("password", is_cloud, DISPOSABLE),
        ];
        for email in &with_password {
            let account = user(email, "Member-Password-1")?;
            app.store.upsert_user(account).await?;
        }
        let with_provider = address("provider", is_cloud, BLOCKED);
        providers.sign_in("google", &with_provider).await?;
        block_a_domain(app);

        for email in with_password.iter().chain([&with_provider]) {
            for provider in ["google", "microsoft"] {
                let answer = providers.sign_in(provider, email).await?;
                assert_eq!(location(&answer.1), Some("/dashboard"), "{email}");
            }
            for ask in ["forgot-password", "send-magic-link"] {
                let asked = json!({ "data": { "email": email } });
                let (status, _, _) = app.post(&format!("/api/identity/{ask}"), asked).await?;
                assert_eq!(status, StatusCode::OK, "{ask}: {email}");
            }
            let sent = app.outbox().await?;
            for kind in [AccountMailKind::ForgotPassword, AccountMailKind::MagicLink] {
                let mut sent = sent.iter();
                let is_sent = sent.any(|mail| mail.to == *email && mail.kind == kind);
                assert!(is_sent, "{kind:?}: {email}");
            }
        }
        for email in &with_password {
            let sign_in = json!({ "data": { "email": email, "password": "Member-Password-1" } });
            let (status, _, _) = app.post("/api/identity/login", sign_in).await?;
            assert_eq!(status, StatusCode::OK, "{email}");
        }
    }
    Ok(())
}

/// Whoever is invited at a blocked domain of a server of one's own comes in through its identity
/// provider, and so does somebody nobody invited.
async fn a_servers_own_single_sign_on_opens_an_account_at_any_address() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 20);
    block_a_domain(&app);
    for (account, _) in made_for_somebody(false, "saml") {
        let (id, email) = (account.id.clone(), account.email.clone());
        app.store.upsert_user(account).await?;
        let (status, _, _) = app.saml_sign_in(&idp, &email).await?;
        assert_eq!(status, StatusCode::FOUND, "{email}");
        assert!(app.store.has_been_signed_in_to(&id).await?, "{email}");
    }
    let newcomer = address("newcomer", false, BLOCKED);
    let (status, _, _) = app.saml_sign_in(&idp, &newcomer).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(app.account(&newcomer).await?.is_email_verified);
    Ok(())
}

/// The link a master admin gives somebody sets their first password at any address.
async fn a_master_admins_link_opens_an_account_at_any_address() -> TestResult {
    let app = App::new()?;
    block_a_domain(&app);
    let email = address("invited", false, BLOCKED);
    let token = Uuid::new_v4().to_string();
    let mut account = unclaimed_user(&email);
    account.reset_password_token = Some(hash_link_token(&token, SECRET));
    account.reset_password_expires_at = Some(Utc::now() + Duration::days(7));
    app.store.upsert_user(account).await?;

    let password = "First-Password-2026!";
    let chosen = json!({ "data": { "resetPasswordToken": token, "password": password } });
    let (status, _, body) = app.post("/api/identity/reset-password", chosen).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    let sign_in = json!({ "data": { "email": email, "password": password } });
    let (status, _, _) = app.post("/api/identity/login", sign_in).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

ou_auth::twin_tests!(
    a_link_opens_an_account_where_its_person_may_sign_up,
    a_provider_opens_an_account_where_its_person_may_sign_up,
    an_account_in_use_keeps_its_every_way_in,
    a_servers_own_single_sign_on_opens_an_account_at_any_address,
    a_master_admins_link_opens_an_account_at_any_address,
);
