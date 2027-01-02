//! Setting up a second step while signing in is only ever the completion of a
//! requirement: every enrolment asks first whether the account must have a
//! second step, has none yet, and is not one whose sign-in single sign-on
//! manages (Node's `getEnrolmentRefusal` and `assertMayEnrolASecondStep`).
//! Each refusal is checked by what it leaves behind: no key, no app, no
//! session, and a sign-in link still unspent.

use crate::client_bodies::SecurityKey;
use crate::common::{user, App, Idp, TestResult, HOST, PROJECT, SECRET, TEAM};
use crate::sign_in_permissions::attached_global_provider;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, totp_otp_url,
};
use ou_auth::passkeys::{
    is_valid_b64url_32, ChallengeStore, InMemoryChallengeStore, StoredWebAuthnCredential,
};
use ou_auth::reauthentication::reauthentication_confirmed_key;
use ou_auth::router::{
    build_identity_router, GlobalAuthSettings, IdentityStore, InvitationRecord,
    TotpAuthenticatorRecord, UserRecord,
};
use ou_auth::testing::TwinStore;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

const ADA: &str = "ada@example.com";
const OTHER_PROJECT: &str = "8a1b2c3d-4e5f-4061-8273-94a5b6c7d8e9";

const NOT_REQUIRED: &str = "Two factor authentication is not required for this account.";
const ALREADY_SET_UP: &str = "Two factor authentication is already set up for this account.";
const SSO_MANAGED: &str = "Your organization signs you in with single sign-on (SSO), so your password, passkeys and two-factor authentication are managed by your identity provider, not by OneUptime.";

const APP_GONE: &str =
    "This authenticator is no longer set up for your account. Go back and sign in again.";
const WRONG_CODE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";
const WRONG_BACKUP_CODE: &str =
    "That backup code is not right, or it was already used. Each backup code works once.";

const KEY_OPTIONS: &str = "/api/identity/security-key-enrolment-options";
const KEY_ANSWER: &str = "/api/identity/verify-security-key-enrolment";
const APP_CODE: &str = "/api/identity/verify-totp-enrolment";

/// The password the accounts here have, made at run time.
fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

/// How a request proves the account: by its password, or by a sign-in link.
#[derive(Clone, Copy, Debug)]
enum Proof {
    Password,
    Link,
}

/// An account that must use two-factor authentication or not, with a live
/// sign-in link whose token is `link`.
async fn seed_account(
    app: &App,
    email: &str,
    is_required: bool,
    link: &str,
) -> Result<UserRecord, Box<dyn std::error::Error>> {
    let mut ada = user(email, &password())?;
    ada.enable_two_factor_auth = is_required;
    ada.magic_link_token = Some(hash_link_token(link, SECRET));
    ada.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
    Ok(app.store.upsert_user(ada).await?)
}

/// An authenticator app of `user`'s, finished or not: its secret.
async fn seed_app(
    app: &App,
    user: &UserRecord,
    id: &str,
    is_verified: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: id.to_string(),
            user_id: user.id.clone(),
            name: "Phone".to_string(),
            otp_url: totp_otp_url(&secret, &user.email),
            secret: secret.clone(),
            is_verified,
        })
        .await?;
    Ok(secret)
}

fn credentials(proof: Proof, email: &str, link: &str) -> Value {
    match proof {
        Proof::Password => json!({ "email": email, "password": password() }),
        Proof::Link => json!({ "magicLinkToken": link }),
    }
}

fn is_signed_in(headers: &HeaderMap, answer: &Value) -> bool {
    headers.contains_key(header::SET_COOKIE) || answer["_miscData"]["accessToken"].is_string()
}

/// What a sign-in by `proof` offers the account at `email` to set up: the app's ID, and the secret
/// that the code it shows stands for.
async fn offered_app(
    app: &App,
    proof: Proof,
    email: &str,
    link: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let route = match proof {
        Proof::Password => "/api/identity/login",
        Proof::Link => "/api/identity/login-with-magic-link",
    };
    let ask = json!({ "data": credentials(proof, email, link) });
    let (status, headers, answer) = app.post(route, ask).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    let offered = &answer["_miscData"];
    let id = offered["twoFactorAuthId"].as_str().ok_or("no app")?;
    let address = offered["twoFactorOtpUrl"].as_str().ok_or("no address")?;
    let address = url::Url::parse(address)?;
    let secret = address.query_pairs().find(|(name, _)| name == "secret");
    let (_, secret) = secret.ok_or("no secret")?;
    Ok((id.to_string(), secret.into_owned()))
}

/// Sends the code that `secret` shows now to `route`, for the app `id`, as whoever `proved` who
/// they are does.
async fn send_code(
    app: &App,
    route: &str,
    mut proved: Value,
    (id, secret): (&str, &str),
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let now = u64::try_from(Utc::now().timestamp())?;
    proved["twoFactorAuthId"] = json!(id);
    proved["code"] = json!(generate_totp_code(secret, now)?);
    app.post(route, json!({ "data": proved })).await
}

/// Asks each enrolment of `email` as whoever holds `proof` would - a key of
/// their own for the browser's prompt, and the right code of an app the first
/// step offered - and checks that each is refused with `message` and leaves
/// the account as it was.
async fn assert_every_enrolment_refused(
    app: &App,
    email: &str,
    proof: Proof,
    link: &str,
    message: &str,
) -> TestResult {
    let account = app.account(email).await?;
    let id = Uuid::new_v4().to_string();
    let secret = seed_app(app, &account, &id, false).await?;
    let keys = app
        .store
        .list_webauthn_credentials(&account.id)
        .await?
        .len();
    let apps = app.store.list_totp_authenticators(&account.id).await?;
    let sessions = app.store.list_user_sessions(&account.id).await?.len();
    let refused = (StatusCode::BAD_REQUEST, json!({ "message": message }));

    for hand_off in [false, true] {
        let mut ask = json!({ "data": credentials(proof, email, link) });
        ask["mobileHandOff"] = json!(hand_off);
        let (status, headers, answer) = app.post(KEY_OPTIONS, ask).await?;
        assert!(!is_signed_in(&headers, &answer), "{answer}");
        assert_eq!((status, answer), refused, "{proof:?} {hand_off}");
    }

    // A key made by a script, answering any challenge there may be.
    let mut data = credentials(proof, email, link);
    data["credential"] = SecurityKey::new()?.register("bm8tY2hhbGxlbmdlLXdhcy1tYWRl");
    let (status, headers, answer) = app.post(KEY_ANSWER, json!({ "data": data })).await?;
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    assert_eq!((status, answer), refused, "{proof:?}");

    let mut data = credentials(proof, email, link);
    data["twoFactorAuthId"] = json!(id);
    data["code"] = json!(generate_totp_code(
        &secret,
        u64::try_from(Utc::now().timestamp())?
    )?);
    let (status, headers, answer) = app.post(APP_CODE, json!({ "data": data })).await?;
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    assert_eq!((status, answer), refused, "{proof:?}");

    let after = app.account(email).await?;
    assert_eq!(after.enable_two_factor_auth, account.enable_two_factor_auth);
    assert_eq!(after.magic_link_token, account.magic_link_token);
    let kept = app.store.list_webauthn_credentials(&account.id).await?;
    assert_eq!(kept.len(), keys);
    assert_eq!(app.store.list_totp_authenticators(&account.id).await?, apps);
    let kept = app.store.list_user_sessions(&account.id).await?;
    assert_eq!(kept.len(), sessions);
    assert_eq!(app.store.count_unused_backup_codes(&account.id).await?, 0);
    Ok(())
}

async fn an_account_with_a_second_step_takes_no_other_while_signing_in() -> TestResult {
    let app = App::new()?;
    for proof in [Proof::Password, Proof::Link] {
        // An authenticator app is set up.
        let email = format!("app-{proof:?}@example.com").to_ascii_lowercase();
        let link = Uuid::new_v4().to_string();
        let with_app = seed_account(&app, &email, true, &link).await?;
        seed_app(&app, &with_app, &Uuid::new_v4().to_string(), true).await?;
        assert_every_enrolment_refused(&app, &email, proof, &link, ALREADY_SET_UP).await?;

        // A security key is.
        let email = format!("key-{proof:?}@example.com").to_ascii_lowercase();
        let link = Uuid::new_v4().to_string();
        let with_key = seed_account(&app, &email, true, &link).await?;
        app.store
            .save_webauthn_credential(StoredWebAuthnCredential {
                id: Uuid::new_v4().to_string(),
                user_id: with_key.id.clone(),
                credential_id: URL_SAFE_NO_PAD.encode(&email),
                public_key_cose_b64: "cHVibGljLWtleQ".to_string(),
                counter: 0,
                is_passkey: Some(false),
                name: "Desk key".to_string(),
                transports: Vec::new(),
            })
            .await?;
        assert_every_enrolment_refused(&app, &email, proof, &link, ALREADY_SET_UP).await?;
    }
    Ok(())
}

async fn an_account_that_needs_no_second_step_is_given_none_while_signing_in() -> TestResult {
    let app = App::new()?;
    let link = Uuid::new_v4().to_string();
    seed_account(&app, ADA, false, &link).await?;
    for proof in [Proof::Password, Proof::Link] {
        assert_every_enrolment_refused(&app, ADA, proof, &link, NOT_REQUIRED).await?;
    }
    Ok(())
}

/// A master admin whose own two-factor authentication is on is asked for it,
/// and one the server asks it of with nothing set up may set one up.
async fn a_master_admin_the_server_requires_it_of_may_set_one_up_once() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        require_two_factor_for_master_admins: true,
        ..GlobalAuthSettings::default()
    });
    let link = Uuid::new_v4().to_string();
    let mut ada = seed_account(&app, ADA, false, &link).await?;
    ada.is_master_admin = true;
    let ada = app.store.upsert_user(ada).await?;

    let ask = || json!({ "data": credentials(Proof::Password, ADA, &link) });
    let (status, _, answer) = app.post(KEY_OPTIONS, ask()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let challenge = answer["options"]["challenge"].as_str().ok_or("challenge")?;
    let mut data = credentials(Proof::Password, ADA, &link);
    data["credential"] = SecurityKey::new()?.register(challenge);
    data["name"] = json!("A name the request chose");
    let (status, headers, answer) = app.post(KEY_ANSWER, json!({ "data": data })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    let keys = app.store.list_webauthn_credentials(&ada.id).await?;
    let names: Vec<&str> = keys.iter().map(|key| key.name.as_str()).collect();
    assert_eq!(names, ["Security Key"]);
    assert!(app.account(ADA).await?.enable_two_factor_auth);

    // The key is what signs them in from now on.
    let refused = json!({ "message": ALREADY_SET_UP });
    let (status, _, answer) = app.post(KEY_OPTIONS, ask()).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    Ok(())
}

/// A challenge store in whose server an admin resets the two-factor authentication of `person`
/// at the moment a code is used up: after the app it is of was read, and before it is saved.
#[derive(Debug)]
struct ResetMeanwhile {
    kept: InMemoryChallengeStore,
    store: Arc<TwinStore>,
    person: String,
}

#[async_trait]
impl ChallengeStore for ResetMeanwhile {
    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<(), AuthError> {
        self.kept.set(key, value, ttl).await
    }

    async fn set_nx(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<bool, AuthError> {
        self.store
            .delete_unverified_totp_authenticators(&self.person, 0)
            .await?;
        self.kept.set_nx(key, value, ttl).await
    }

    async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.kept.get(key).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
        self.kept.take(key).await
    }

    async fn take_if_json_matches(
        &self,
        key: &str,
        expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        self.kept.take_if_json_matches(key, expected).await
    }

    async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
        self.kept.take_if_equals(key, expected).await
    }
}

/// An app that is removed while its first code is checked stays removed: the code finishes
/// nothing, and the account has no app that its owner knows nothing of.
async fn an_app_removed_while_it_is_set_up_does_not_come_back() -> TestResult {
    let app = App::new()?;
    for proof in [Proof::Password, Proof::Link] {
        let email = format!("gone-{proof:?}@example.com").to_ascii_lowercase();
        let link = Uuid::new_v4().to_string();
        let ada = seed_account(&app, &email, true, &link).await?;
        let id = Uuid::new_v4().to_string();
        let secret = seed_app(&app, &ada, &id, false).await?;
        let mut state = (*app.state).clone();
        state.challenges = Arc::new(ResetMeanwhile {
            kept: InMemoryChallengeStore::new(),
            store: app.store.clone(),
            person: ada.id.clone(),
        });
        let state = Arc::new(state);
        let meanwhile = App {
            router: build_identity_router(state.clone()),
            state,
            store: app.store.clone(),
            mailer: app.mailer.clone(),
            refreshed: app.refreshed.clone(),
        };

        let mut data = credentials(proof, &email, &link);
        data["twoFactorAuthId"] = json!(id);
        let now = u64::try_from(Utc::now().timestamp())?;
        data["code"] = json!(generate_totp_code(&secret, now)?);
        let (status, headers, answer) = meanwhile.post(APP_CODE, json!({ "data": data })).await?;
        assert!(!is_signed_in(&headers, &answer), "{answer}");
        let gone = (StatusCode::BAD_REQUEST, json!({ "message": APP_GONE }));
        assert_eq!((status, answer), gone, "{proof:?}");

        let apps = app.store.list_totp_authenticators(&ada.id).await?;
        assert_eq!(apps, [], "{proof:?}");
        assert_eq!(app.store.count_unused_backup_codes(&ada.id).await?, 0);
        assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    }
    Ok(())
}

/// The server requires a second step of every master admin who opens a sign-in link, also of one
/// whose account single sign-on made: no identity provider has a part in that sign-in. Single
/// sign-on itself signs them in without one.
async fn a_sign_in_link_asks_a_master_admin_single_sign_on_made_for_a_second_step() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let (sp, acs) = attached_global_provider(&app, &idp);
    let requires = |is_required: bool, is_unreadable: bool| GlobalAuthSettings {
        require_two_factor_for_master_admins: is_required,
        simulate_config_outage: is_unreadable,
        ..GlobalAuthSettings::default()
    };
    let route = "/api/identity/login-with-magic-link";
    let link = Uuid::new_v4().to_string();
    let open = || json!({ "data": credentials(Proof::Link, ADA, &link) });
    let mut ada = seed_account(&app, ADA, false, &link).await?;
    (ada.is_master_admin, ada.is_password_generated) = (true, true);
    app.store.upsert_user(ada).await?;

    app.store.set_global_settings(requires(true, false));
    let response = STANDARD.encode(idp.response(&sp, ADA)?);
    let (status, headers, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(headers.contains_key(header::SET_COOKIE), "{headers:?}");

    // While nobody can say whether it is required, the link signs nobody in.
    app.store.set_global_settings(requires(true, true));
    let (status, headers, answer) = app.post(route, open()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(!is_signed_in(&headers, &answer), "{answer}");

    // She sets one up first, and the link signs her in with it.
    app.store.set_global_settings(requires(true, false));
    let (status, headers, answer) = app.post(route, open()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    assert_eq!(
        answer["_miscData"]["twoFactorEnrolmentRequired"],
        json!(true)
    );
    let (status, _, answer) = app.post(KEY_OPTIONS, open()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let challenge = answer["options"]["challenge"].as_str().ok_or("challenge")?;
    let mut data = credentials(Proof::Link, ADA, &link);
    data["credential"] = SecurityKey::new()?.register(challenge);
    let (status, headers, answer) = app.post(KEY_ANSWER, json!({ "data": data })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    assert!(app.account(ADA).await?.enable_two_factor_auth);

    // A server that does not require it asks for none.
    app.store.set_global_settings(requires(false, false));
    let grace = "grace@example.com";
    let link = Uuid::new_v4().to_string();
    let mut account = seed_account(&app, grace, false, &link).await?;
    (account.is_master_admin, account.is_password_generated) = (true, true);
    app.store.upsert_user(account).await?;
    let opened = json!({ "data": credentials(Proof::Link, grace, &link) });
    let (status, headers, answer) = app.post(route, opened).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    Ok(())
}

async fn single_sign_on_that_manages_a_sign_in_sets_up_no_second_step() -> TestResult {
    let app = App::new()?;
    let link = Uuid::new_v4().to_string();
    let ada = seed_account(&app, ADA, true, &link).await?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    app.store.seed_project_managing_sign_in_with_sso(PROJECT);
    app.store
        .add_user_to_project_teams(PROJECT, &ada.id, &[TEAM.to_string()])
        .await?;

    // Not offered one at the first step, and nothing is made for her.
    let sign_in = || json!({ "data": credentials(Proof::Password, ADA, &link) });
    let managed = (StatusCode::BAD_REQUEST, json!({ "message": SSO_MANAGED }));
    let (status, headers, answer) = app.post("/api/identity/login", sign_in()).await?;
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    assert_eq!((status, answer), managed);
    assert!(app
        .store
        .list_totp_authenticators(&ada.id)
        .await?
        .is_empty());
    for proof in [Proof::Password, Proof::Link] {
        assert_every_enrolment_refused(&app, ADA, proof, &link, SSO_MANAGED).await?;
    }

    // An invitation to a project that does not manage its people's sign-in
    // gives her her own settings back at once.
    let other_team = Uuid::new_v4().to_string();
    app.store
        .seed_project(OTHER_PROJECT, vec![other_team.clone()], None);
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        project_id: OTHER_PROJECT.to_string(),
        team_id: other_team,
        email: ADA.to_string(),
        accepted: false,
    });
    let (status, _, answer) = app.post("/api/identity/login", sign_in()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["_miscData"]["twoFactorEnrolmentRequired"],
        json!(true)
    );
    let (status, _, answer) = app.post(KEY_OPTIONS, sign_in()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// Whoever knows the password, or reads the mailbox, can begin to sign in before the owner sets up
/// a second step. What they were shown opens nothing once the owner has set one up, nor does an app
/// that was begun in a session and never finished: each sign-in sets up one of its own.
async fn each_sign_in_sets_up_an_app_of_its_own() -> TestResult {
    let app = App::new()?;
    for proof in [Proof::Password, Proof::Link] {
        let email = format!("own-{proof:?}@example.com").to_ascii_lowercase();
        let link = Uuid::new_v4().to_string();
        let ada = seed_account(&app, &email, true, &link).await?;
        let begun_in_a_session = seed_app(&app, &ada, &Uuid::new_v4().to_string(), false).await?;
        let (earlier, earlier_secret) = offered_app(&app, proof, &email, &link).await?;
        let (own, own_secret) = offered_app(&app, proof, &email, &link).await?;
        let secrets = BTreeSet::from([&begun_in_a_session, &earlier_secret, &own_secret]);
        assert_eq!(secrets.len(), 3, "{proof:?}");

        let proved = credentials(proof, &email, &link);
        let (status, headers, answer) =
            send_code(&app, APP_CODE, proved, (&own, &own_secret)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(is_signed_in(&headers, &answer), "{answer}");
        let apps = app.store.list_totp_authenticators(&ada.id).await?;
        let kept: Vec<_> = apps
            .iter()
            .map(|app| (app.id.as_str(), app.is_verified))
            .collect();
        assert_eq!(kept, [(own.as_str(), true)], "{proof:?}");

        let known = || credentials(Proof::Password, &email, &link);
        for secret in [&begun_in_a_session, &earlier_secret] {
            let second_step = "/api/identity/verify-totp-auth";
            let (status, headers, answer) =
                send_code(&app, second_step, known(), (&own, secret)).await?;
            assert!(!is_signed_in(&headers, &answer), "{answer}");
            let wrong = (StatusCode::BAD_REQUEST, json!({ "message": WRONG_CODE }));
            assert_eq!((status, answer), wrong, "{proof:?}");
        }
        let (status, headers, answer) =
            send_code(&app, APP_CODE, known(), (&earlier, &earlier_secret)).await?;
        assert!(!is_signed_in(&headers, &answer), "{answer}");
        let set_up = (
            StatusCode::BAD_REQUEST,
            json!({ "message": ALREADY_SET_UP }),
        );
        assert_eq!((status, answer), set_up, "{proof:?}");
    }
    Ok(())
}

/// A sign-in can wait in another tab while a later one begins, and is finished all the same. Of an
/// account that nobody sets up to the end, the apps of its last few sign-ins are kept.
async fn an_app_is_set_up_beside_those_of_later_sign_ins() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    let (link, grace) = (Uuid::new_v4().to_string(), "grace@example.com");
    let ada = seed_account(&app, ADA, true, &link).await?;
    let other = seed_account(&app, grace, true, &Uuid::new_v4().to_string()).await?;
    offered_app(&app, Proof::Password, grace, "").await?;
    let mut offered = Vec::new();
    for _ in 0..7 {
        offered.push(offered_app(&app, Proof::Password, ADA, &link).await?);
    }
    let kept = app.store.list_totp_authenticators(&ada.id).await?;
    let kept: Vec<&str> = kept.iter().map(|app| app.id.as_str()).collect();
    let latest: Vec<&str> = offered.iter().rev().map(|(id, _)| id.as_str()).collect();
    assert_eq!(kept, latest[..5]);

    let proved = || credentials(Proof::Password, ADA, &link);
    let (id, secret) = &offered[0];
    let (status, headers, answer) = send_code(&app, APP_CODE, proved(), (id, secret)).await?;
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    let gone = (StatusCode::BAD_REQUEST, json!({ "message": APP_GONE }));
    assert_eq!((status, answer), gone);
    let (id, secret) = &offered[3];
    let (status, headers, answer) = send_code(&app, APP_CODE, proved(), (id, secret)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    let kept = app.store.list_totp_authenticators(&ada.id).await?;
    let kept: Vec<&str> = kept.iter().map(|app| app.id.as_str()).collect();
    assert_eq!(kept, [id]);
    let of_another = app.store.list_totp_authenticators(&other.id).await?;
    assert_eq!(of_another.len(), 1);
    Ok(())
}

/// What the profile answers `user`, whose password signs them in, once they have confirmed it's
/// them and added a security key.
async fn add_key_in_profile(
    app: &App,
    user: &UserRecord,
) -> Result<Value, Box<dyn std::error::Error>> {
    let sign_in = json!({ "data": credentials(Proof::Password, &user.email, "") });
    let (status, _, answer) = app.post("/api/identity/login", sign_in).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let token = answer["_miscData"]["accessToken"].as_str();
    let bearer = format!("Bearer {}", token.ok_or("not signed in")?);
    for session in app.store.list_user_sessions(&user.id).await? {
        let key = reauthentication_confirmed_key(&session.id);
        let now = Utc::now().timestamp_millis();
        let confirmed = json!({ "userId": user.id, "confirmedAt": now }).to_string();
        let lasts = std::time::Duration::from_secs(600);
        app.state.challenges.set(&key, confirmed, lasts).await?;
    }
    let ask = |step: &str, body: Value| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/user-webauthn/{step}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &bearer)
            .body(Body::from(body.to_string()))
    };
    let request = ask("generate-registration-options", json!({}))?;
    let (status, _, answer) = app.send(request).await?;
    let answer: Value = serde_json::from_slice(&answer)?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let challenge = answer["challenge"].as_str().ok_or("challenge")?;
    let credential = SecurityKey::new()?.register(challenge);
    let request = ask("verify-registration", json!({ "credential": credential }))?;
    let (status, _, answer) = app.send(request).await?;
    let answer: Value = serde_json::from_slice(&answer)?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(answer)
}

/// Gives `user` backup codes, as they are shown.
async fn seed_codes(
    app: &App,
    user: &UserRecord,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let codes = generate_backup_codes(&user.id, SECRET);
    let (shown, hashes): (Vec<String>, Vec<String>) = codes.into_iter().unzip();
    app.store.add_backup_codes(&user.id, &hashes).await?;
    Ok(shown)
}

/// Signs in to the account at `email` with its password and a backup `code`.
async fn recover(
    app: &App,
    email: &str,
    code: &str,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut data = credentials(Proof::Password, email, "");
    data["backupCode"] = json!(code);
    let route = "/api/identity/verify-backup-code";
    app.post(route, json!({ "data": data })).await
}

/// Backup codes sign nobody in to an account without an app or a key. Those made before the first
/// one were made while the password alone opened it, by whoever knew that: they end as it gets one,
/// wherever it does, and its owner is shown new ones.
async fn codes_from_before_a_first_second_step_end_with_it() -> TestResult {
    let app = App::new()?;
    for (first, email) in [
        ("an app at sign-in", ADA),
        ("a key at sign-in", "grace@example.com"),
        ("a key in the profile", "joan@example.com"),
    ] {
        let (is_at_sign_in, link) = (first != "a key in the profile", Uuid::new_v4().to_string());
        let person = seed_account(&app, email, is_at_sign_in, &link).await?;
        let earlier = seed_codes(&app, &person).await?;
        let proved = || credentials(Proof::Password, email, "");
        let answer = match first {
            "an app at sign-in" => {
                let (id, secret) = offered_app(&app, Proof::Password, email, "").await?;
                let (status, _, answer) =
                    send_code(&app, APP_CODE, proved(), (&id, &secret)).await?;
                assert_eq!(status, StatusCode::OK, "{answer}");
                answer["_miscData"].clone()
            }
            "a key at sign-in" => {
                let (status, _, answer) =
                    app.post(KEY_OPTIONS, json!({ "data": proved() })).await?;
                assert_eq!(status, StatusCode::OK, "{answer}");
                let challenge = answer["options"]["challenge"].as_str().ok_or("challenge")?;
                let mut data = proved();
                data["credential"] = SecurityKey::new()?.register(challenge);
                let (status, _, answer) = app.post(KEY_ANSWER, json!({ "data": data })).await?;
                assert_eq!(status, StatusCode::OK, "{answer}");
                answer["_miscData"].clone()
            }
            _ => add_key_in_profile(&app, &person).await?,
        };
        assert_eq!(answer.get("hasBackupCodes"), None, "{first}");
        let shown: Vec<String> = serde_json::from_value(answer["backupCodes"].clone())?;
        assert_eq!(shown.len(), 10, "{first}");
        let kept = app.store.count_unused_backup_codes(&person.id).await?;
        assert_eq!(kept, 10, "{first}");

        // Who adds a key in the profile turns two-factor authentication on apart.
        let mut account = app.account(email).await?;
        account.enable_two_factor_auth = true;
        app.store.upsert_user(account).await?;
        let (status, headers, answer) = recover(&app, email, &earlier[0]).await?;
        assert!(!is_signed_in(&headers, &answer), "{answer}");
        let wrong = (
            StatusCode::BAD_REQUEST,
            json!({ "message": WRONG_BACKUP_CODE }),
        );
        assert_eq!((status, answer), wrong, "{first}");
        let (status, headers, answer) = recover(&app, email, &shown[0]).await?;
        assert_eq!(status, StatusCode::OK, "{first}: {answer}");
        assert!(is_signed_in(&headers, &answer), "{first}: {answer}");
    }
    Ok(())
}

/// A key that is added to an app leaves the backup codes alone: its owner has them on paper.
async fn codes_stay_when_another_second_step_is_added() -> TestResult {
    let app = App::new()?;
    let ada = seed_account(&app, ADA, false, "a link").await?;
    seed_app(&app, &ada, &Uuid::new_v4().to_string(), true).await?;
    let codes = seed_codes(&app, &ada).await?;
    let answer = add_key_in_profile(&app, &ada).await?;
    assert_eq!(answer, json!({ "backupCodes": [] }));
    let mut account = app.account(ADA).await?;
    account.enable_two_factor_auth = true;
    app.store.upsert_user(account).await?;
    let (status, headers, answer) = recover(&app, ADA, &codes[0]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    assert_eq!(app.store.count_unused_backup_codes(&ada.id).await?, 9);
    Ok(())
}

/// Only a server reached over HTTPS can run the phone's passkey prompt; a
/// security key in the browser is another matter (it may be on localhost).
async fn a_phones_passkey_needs_https() -> TestResult {
    let app = App::with_config(AuthConfig::new(HOST, HttpProtocol::Http, SECRET))?;
    let link = Uuid::new_v4().to_string();
    seed_account(&app, ADA, true, &link).await?;
    let mut ask = json!({ "data": credentials(Proof::Password, ADA, &link) });
    ask["mobileHandOff"] = json!(true);
    let (status, _, answer) = app.post(KEY_OPTIONS, ask.clone()).await?;
    let message = "This server is not reached over HTTPS, so a passkey cannot be set up for it. Set up an authenticator app instead.";
    let refused = json!({ "message": message });
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    ask["mobileHandOff"] = json!(false);
    let (status, _, answer) = app.post(KEY_OPTIONS, ask).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// The page in the phone's browser reads the options kept for `hand_off_id`.
async fn read_by_the_page(
    app: &App,
    hand_off_id: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/mobile-passkey-enrolment-options")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, format!("https://{HOST}"))
        .body(Body::from(json!({ "handOffId": hand_off_id }).to_string()))?;
    let (status, _, answer) = app.send(request).await?;
    Ok((status, serde_json::from_slice(&answer)?))
}

/// What the mobile app sends for a passkey (`requestPasskeyEnrolment`): `mobileHandOff` beside
/// `data`. It is answered an id alone, which the page in the phone's browser reads the options
/// with, and the passkey made there signs its person in (#17226).
async fn the_mobile_app_sets_up_a_passkey_and_is_signed_in() -> TestResult {
    let app = App::new()?;
    let link = Uuid::new_v4().to_string();
    let ada = seed_account(&app, ADA, true, &link).await?;
    let proof = || credentials(Proof::Password, ADA, &link);
    let ask = json!({ "mobileHandOff": true, "data": proof() });
    let (status, headers, answer) = app.post(KEY_OPTIONS, ask).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!is_signed_in(&headers, &answer), "{answer}");
    let hand_off_id = answer["handOffId"].as_str().ok_or("handOffId")?;
    assert_eq!(answer, json!({ "handOffId": hand_off_id }));
    // `HAND_OFF_ID_PATTERN` of the app and of the page: neither goes on with another id.
    assert!(is_valid_b64url_32(hand_off_id), "{hand_off_id}");

    let gone =
        "This passkey setup has expired or was already used. Return to the app and start again.";
    let refused = (StatusCode::BAD_REQUEST, json!({ "error": gone }));
    assert_eq!(read_by_the_page(&app, &"A".repeat(43)).await?, refused);
    let (status, read) = read_by_the_page(&app, hand_off_id).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    let options = &read["options"];
    assert_eq!(
        options["authenticatorSelection"],
        json!({ "residentKey": "required", "requireResidentKey": true, "userVerification": "required" })
    );
    assert_eq!(options["extensions"], json!({ "credProps": true }));
    assert_eq!(options["user"]["name"], json!(ADA));
    assert_eq!(read_by_the_page(&app, hand_off_id).await?, refused);

    let challenge = options["challenge"].as_str().ok_or("challenge")?;
    let mut data = proof();
    data["credential"] = SecurityKey::new()?.register_passkey(challenge);
    let (status, headers, answer) = app.post(KEY_ANSWER, json!({ "data": data })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    let keys = app.store.list_webauthn_credentials(&ada.id).await?;
    let kept: Vec<_> = keys
        .iter()
        .map(|key| (key.name.as_str(), key.is_passkey))
        .collect();
    assert_eq!(kept, [("Passkey", Some(true))]);
    Ok(())
}

/// The web page asks for a security key. Only the app's own `true` asks for the phone's browser.
async fn without_the_apps_hand_off_a_security_key_is_asked_for() -> TestResult {
    let app = App::new()?;
    let link = Uuid::new_v4().to_string();
    let mut ada = seed_account(&app, ADA, true, &link).await?;
    ada.name = String::new();
    app.store.upsert_user(ada).await?;
    let plain = json!({ "data": credentials(Proof::Password, ADA, &link) });
    let with = |field: &str, value: Value| {
        let mut ask = plain.clone();
        match field {
            "data" => ask["data"]["mobileHandOff"] = value,
            _ => ask["mobileHandOff"] = value,
        }
        ask
    };
    for ask in [
        plain.clone(),
        with("top", json!(false)),
        with("top", json!("true")),
        with("data", json!(true)),
    ] {
        let (status, _, answer) = app.post(KEY_OPTIONS, ask).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer.get("handOffId"), None);
        let options = &answer["options"];
        assert_eq!(
            options["authenticatorSelection"],
            json!({ "residentKey": "discouraged", "requireResidentKey": false, "userVerification": "preferred" })
        );
        // Somebody without a name is shown by their address.
        assert_eq!(options["user"]["displayName"], json!(ADA));
    }
    Ok(())
}

ou_auth::twin_tests!(
    an_account_with_a_second_step_takes_no_other_while_signing_in,
    an_account_that_needs_no_second_step_is_given_none_while_signing_in,
    a_master_admin_the_server_requires_it_of_may_set_one_up_once,
    an_app_removed_while_it_is_set_up_does_not_come_back,
    a_sign_in_link_asks_a_master_admin_single_sign_on_made_for_a_second_step,
    single_sign_on_that_manages_a_sign_in_sets_up_no_second_step,
    each_sign_in_sets_up_an_app_of_its_own,
    an_app_is_set_up_beside_those_of_later_sign_ins,
    codes_from_before_a_first_second_step_end_with_it,
    codes_stay_when_another_second_step_is_added,
    a_phones_passkey_needs_https,
    the_mobile_app_sets_up_a_passkey_and_is_signed_in,
    without_the_apps_hand_off_a_security_key_is_asked_for,
);
