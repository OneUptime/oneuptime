//! An account whose address waits to be confirmed, when its owner signs in another way than with
//! its password: with a provider that vouches for the address, or with a link emailed to it. That
//! confirms the address, and a password nobody has signed in with yet goes: whoever chose it need
//! not be who reads the mailbox.

use crate::common::{user, App, Idp, TestResult, PROJECT, SECRET};
use crate::oidc_checks::{finish_on_page, start, Fallible};
use crate::provider_pages::{set_cookies, Providers, MICROSOFT_CALLBACK};
use crate::sign_in_permissions::attached_global_provider;
use axum::http::{HeaderMap, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::AccountMailKind;
use ou_auth::router::{IdentityStore, UserRecord};
use ou_auth::saml::SamlServiceProvider;
use serde_json::json;
use uuid::Uuid;

/// What each account was signed up for with.
pub fn chosen() -> String {
    ["Chosen", "At", "Sign", "Up", "31"].join("-")
}

/// The ways to sign in that say whose address it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Google,
    Microsoft,
    TheServersSso,
    AProjectsSso,
    EmailedLink,
}

pub const WAYS: [Way; 5] = [
    Way::Google,
    Way::Microsoft,
    Way::TheServersSso,
    Way::AProjectsSso,
    Way::EmailedLink,
];

/// Those that prove it for good. The own provider of a project does not: whoever signs up may have
/// a project with one.
pub const PROOFS: [Way; 4] = [
    Way::Google,
    Way::Microsoft,
    Way::TheServersSso,
    Way::EmailedLink,
];

impl Way {
    /// An address of `name`'s that this way can sign in.
    pub fn address(self, name: &str) -> String {
        let host = match self {
            Self::Microsoft => "outlook.com",
            _ => "example.com",
        };
        format!("{name}.{self:?}@{host}").to_lowercase()
    }
}

/// A server on which people can sign in in each of these ways.
pub struct Server {
    providers: Providers,
    pub idp: Idp,
    global: (SamlServiceProvider, String),
}

impl Server {
    pub fn new() -> Fallible<Self> {
        Self::with(Providers::new()?)
    }

    /// The same of the server of `providers`, which may have accounts already.
    pub fn with(providers: Providers) -> Fallible<Self> {
        let idp = Idp::new()?;
        providers.app.seed_project_saml(&idp, 100);
        let global = attached_global_provider(&providers.app, &idp);
        Ok(Self {
            providers,
            idp,
            global,
        })
    }

    pub fn app(&self) -> &App {
        &self.providers.app
    }

    /// The account at `email`, signed up for with [`chosen`], its address not confirmed.
    async fn waiting(&self, email: &str) -> Fallible<UserRecord> {
        let mut account = user(email, &chosen())?;
        account.is_email_verified = false;
        Ok(self.app().store.upsert_user(account).await?)
    }

    /// Has a sign-in link sent to `email`, and gives its token.
    pub async fn link(&self, email: &str) -> Fallible<String> {
        let token = Uuid::new_v4().to_string();
        let mut account = self.app().account(email).await?;
        account.magic_link_token = Some(hash_link_token(&token, SECRET));
        account.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
        self.app().store.upsert_user(account).await?;
        Ok(token)
    }

    async fn sign_in(
        &self,
        way: Way,
        email: &str,
        token: &str,
    ) -> Fallible<(StatusCode, HeaderMap)> {
        let (status, headers, _) = self.answer(way, email, token).await?;
        Ok((status, headers))
    }

    /// What signing in as `email` in this `way`, with `token` where it takes a link, answers.
    pub async fn answer(
        &self,
        way: Way,
        email: &str,
        token: &str,
    ) -> Fallible<(StatusCode, HeaderMap, String)> {
        let app = self.app();
        Ok(match way {
            Way::Google => self.providers.google_sign_in(email, json!({})).await?,
            Way::Microsoft => {
                let started = start(app, "/api/identity/microsoft/sign-in").await?;
                let named = json!({ "email": email });
                self.providers.microsoft_answers(&started, named)?;
                finish_on_page(app, MICROSOFT_CALLBACK, &started).await?
            }
            Way::TheServersSso => {
                let (sp, acs) = &self.global;
                let response = STANDARD.encode(self.idp.response(sp, email)?);
                let answer = app.post_form(acs, &[("SAMLResponse", &response)]).await?;
                (answer.0, answer.1, String::from_utf8(answer.2)?)
            }
            Way::AProjectsSso => {
                let answer = app.saml_sign_in(&self.idp, email).await?;
                (answer.0, answer.1, String::from_utf8(answer.2)?)
            }
            Way::EmailedLink => {
                let link = json!({ "data": { "magicLinkToken": token } });
                let route = "/api/identity/login-with-magic-link";
                let answer = app.post(route, link).await?;
                (answer.0, answer.1, answer.2.to_string())
            }
        })
    }

    /// Whether `email` signs in with the password of its sign-up.
    pub async fn takes_the_chosen_password(&self, email: &str) -> Fallible<bool> {
        let credentials = json!({ "data": { "email": email, "password": chosen() } });
        let login = self.app().post("/api/identity/login", credentials);
        Ok(login.await?.0 == StatusCode::OK)
    }
}

pub fn is_signed_in(headers: &HeaderMap) -> bool {
    let mut cookies = set_cookies(headers).into_iter();
    cookies.any(|cookie| cookie.starts_with("user-token=") && !cookie.contains("1970"))
}

/// In every way: the owner is signed in at once and the address is confirmed. A password nobody
/// had signed in with goes, and the owner is told; an account somebody had signed in to keeps it,
/// and one that never had a password still has none.
async fn the_first_sign_in_another_way_confirms_the_address_and_ends_the_password() -> TestResult {
    let server = Server::new()?;
    let app = server.app();
    let mut told = Vec::new();
    for way in WAYS {
        let (waiting, used, invited) = (
            way.address("waiting"),
            way.address("used"),
            way.address("invited"),
        );
        server.waiting(&waiting).await?;
        // Moved to another address by a server admin since its person last signed out.
        let known = server.waiting(&used).await?;
        let session = app.store.create_session(&known.id, true, None, None);
        let session = session.await?;
        app.store.revoke_session(&session.id, None, None).await?;
        let mut unclaimed = server.waiting(&invited).await?;
        (unclaimed.password_hash, unclaimed.password_salt) = (String::new(), None);
        app.store.upsert_user(unclaimed).await?;

        for email in [&waiting, &used, &invited] {
            // Nobody is emailed a sign-in link for an account they have not set up.
            if way == Way::EmailedLink && email == &invited {
                continue;
            }
            assert!(!server.takes_the_chosen_password(email).await?, "{email}");
            let token = server.link(email).await?;
            let (status, headers) = server.sign_in(way, email, &token).await?;
            assert!(is_signed_in(&headers), "{email}: {status} {headers:?}");
            assert!(app.account(email).await?.is_email_verified, "{email}");
        }
        assert!(!server.takes_the_chosen_password(&waiting).await?);
        assert!(app.account(&waiting).await?.is_password_generated);
        assert!(server.takes_the_chosen_password(&used).await?, "{used}");
        assert!(app.account(&invited).await?.password_hash.is_empty());
        told.push(waiting);
    }
    let mut removed: Vec<String> = Vec::new();
    for mail in app.outbox().await? {
        if mail.kind == AccountMailKind::SignUpPasswordRemoved {
            assert_eq!(mail.subject, "Your OneUptime password was removed");
            removed.push(mail.to);
        }
    }
    removed.sort();
    told.sort();
    assert_eq!(removed, told);
    Ok(())
}

/// Whoever their project signs in with its own provider has no use for a password, and is not
/// asked to set one.
async fn whoever_their_project_signs_in_is_not_told_of_the_password() -> TestResult {
    let server = Server::new()?;
    let app = server.app();
    app.store.seed_project_managing_sign_in_with_sso(PROJECT);
    server.waiting("ada@example.com").await?;
    let signed_in = server.sign_in(Way::AProjectsSso, "ada@example.com", "");
    let (status, headers) = signed_in.await?;
    assert!(is_signed_in(&headers), "{status} {headers:?}");
    let ada = app.account("ada@example.com").await?;
    assert!(ada.is_email_verified && ada.is_password_generated);
    assert_eq!(app.outbox().await?.len(), 0);
    Ok(())
}

/// While the account cannot be written nobody is signed in to it: the password that somebody else
/// may have chosen would go on working.
async fn an_account_that_cannot_be_written_signs_nobody_in() -> TestResult {
    let server = Server::new()?;
    let app = server.app();
    for way in [Way::TheServersSso, Way::AProjectsSso, Way::EmailedLink] {
        let email = way.address("ada");
        let ada = server.waiting(&email).await?;
        let token = server.link(&email).await?;
        app.store.simulate_account_store_outage(true);
        let answer = server.sign_in(way, &email, &token).await;
        app.store.simulate_account_store_outage(false);
        let (status, headers) = answer?;
        assert!(!is_signed_in(&headers), "{way:?}: {status} {headers:?}");
        assert!(status.is_server_error(), "{way:?}: {status}");
        assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 0);
        let kept = app.account(&email).await?;
        assert!(!kept.is_email_verified && !kept.is_password_generated);
    }
    assert_eq!(app.outbox().await?.len(), 0);
    Ok(())
}

ou_auth::twin_tests!(
    the_first_sign_in_another_way_confirms_the_address_and_ends_the_password,
    whoever_their_project_signs_in_is_not_told_of_the_password,
    an_account_that_cannot_be_written_signs_nobody_in,
);
