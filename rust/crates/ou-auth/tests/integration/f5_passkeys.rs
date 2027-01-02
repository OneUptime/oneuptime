//! Passkeys as the routes and `passkeys` take them: signed assertions, the
//! mobile app's hand-off, keys and stores that refuse, and challenges taken
//! in one step on the cache, as Node takes them: of the servers answering one
//! challenge at once - this server's replicas, or a Node server sharing the
//! Valkey during a rolling update - one gets it.
use crate::f5_common::{cookies_of, user, App, TestResult, HOST};
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::http::header::SET_COOKIE;
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_auth::crypto_tokens::cookie_names;
use ou_auth::passkeys::{
    challenge_keys, generate_registration_options, generate_security_key_authentication_options,
    parse_cose_public_key, CacheChallengeStore, ChallengeStore, InMemoryChallengeStore,
    MobilePasskeyContext, MobilePasskeyExchangeRequest, MobilePasskeyLogin, RelyingPartyConfig,
    StoredWebAuthnCredential, PASSKEY_LOGIN_ERROR,
};
use ou_auth::router::{GlobalAuthSettings, IdentityStore};
use ou_auth::{AuthError, HttpProtocol};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend, ValkeyCacheBackend,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

const ORIGIN: &str = "https://oneuptime.example.com";
const PERSON: &str = "3c8e2f4a-5b6d-4e7f-8a9b-0c1d2e3f4a5b";
const MOBILE_EXCHANGE: &str = "/api/identity/mobile-passkey-exchange";

/// What an authenticator says of the person at it: somebody touched it.
const PRESENT: u8 = 0x01;
/// It checked who they are, with their finger, face or PIN.
const VERIFIED: u8 = 0x04;

struct Authenticator {
    key: EcdsaKeyPair,
    credential_id: String,
}

impl Authenticator {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &SystemRandom::new()).map_err(|_| "key")?;
        let key = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref()).map_err(|_| "key")?;
        let credential_id = URL_SAFE_NO_PAD.encode(b"f5-passkey-1");
        Ok(Self { key, credential_id })
    }

    /// The passkey as registered for `user_id`, its key in COSE.
    fn credential(&self, user_id: &str) -> StoredWebAuthnCredential {
        let point = self.key.public_key().as_ref();
        let mut cose = vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
        cose.extend(point.iter().skip(1).take(32));
        cose.extend([0x22, 0x58, 0x20]);
        cose.extend(point.iter().skip(33));
        StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            credential_id: self.credential_id.clone(),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose),
            counter: 0,
            is_passkey: Some(true),
            name: "Phone".to_string(),
            transports: vec!["internal".to_string()],
        }
    }

    /// A user-verified assertion of `challenge` at OneUptime's origin, by
    /// the passkey of `user_id`.
    fn assert(
        &self,
        user_id: &str,
        challenge: &str,
        counter: u32,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        self.assert_with(PRESENT | VERIFIED, user_id, challenge, counter)
    }

    fn assert_with(
        &self,
        flags: u8,
        user_id: &str,
        challenge: &str,
        counter: u32,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let client_data =
            json!({ "type": "webauthn.get", "challenge": challenge, "origin": ORIGIN }).to_string();
        let mut auth_data = Sha256::digest(HOST.as_bytes()).to_vec();
        auth_data.push(flags);
        auth_data.extend(counter.to_be_bytes());
        let mut signed = auth_data.clone();
        signed.extend(Sha256::digest(client_data.as_bytes()));
        let rng = SystemRandom::new();
        let signature = self.key.sign(&rng, &signed).map_err(|_| "sign")?;
        // `WebAuthn.authenticate`'s answer, as the browser posts it.
        Ok(json!({
            "id": self.credential_id,
            "rawId": self.credential_id,
            "type": "public-key",
            "clientExtensionResults": {},
            "response": {
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "authenticatorData": URL_SAFE_NO_PAD.encode(auth_data),
                "signature": URL_SAFE_NO_PAD.encode(signature.as_ref()),
                "userHandle": URL_SAFE_NO_PAD.encode(user_id),
            },
        }))
    }
}

/// The challenge and cookie of a passkey sign-in.
async fn options(app: &App, body: Value) -> Result<(String, String), Box<dyn std::error::Error>> {
    let (status, headers, options) = app
        .post(
            "/api/identity/passkey-login-options",
            body,
            &[("origin", ORIGIN)],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let challenge = options["options"]["challenge"]
        .as_str()
        .ok_or("challenge")?;
    Ok((challenge.to_string(), cookies_of(&headers)))
}

async fn sign_in(
    app: &App,
    (authenticator, user_id): (&Authenticator, &str),
    body: Value,
    counter: u32,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (challenge, cookie) = options(app, body).await?;
    let credential = authenticator.assert(user_id, &challenge, counter)?;
    sign_in_as(app, credential, &cookie).await
}

/// Signs in with `credential` and `cookie`, which the answer takes away, whatever it is: it was
/// good for one sign-in.
async fn sign_in_as(
    app: &App,
    credential: Value,
    cookie: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, headers, answer) = app
        .post(
            "/api/identity/passkey-login",
            json!({ "data": { "credential": credential } }),
            &[("origin", ORIGIN), ("cookie", cookie)],
        )
        .await?;
    let spent = format!("{}=;", cookie_names::PASSKEY_LOGIN);
    let mut set = headers.get_all(SET_COOKIE).iter();
    assert!(
        set.any(|cookie| cookie
            .to_str()
            .is_ok_and(|cookie| cookie.starts_with(&spent))),
        "{headers:?}"
    );
    Ok((status, answer))
}

/// A sign-in of the mobile app, as far as its browser gets: what the app then asks its tokens
/// with, the code it was handed and the secret it kept.
async fn handed_to_the_app(
    app: &App,
    person: (&Authenticator, &str),
    counter: u32,
) -> Result<Value, Box<dyn std::error::Error>> {
    let verifier = "v".repeat(64);
    let state = "s".repeat(48);
    let mobile = json!({ "mobileAuth": {
        "codeChallenge": challenge_keys::sha256_b64url(&verifier),
        "codeChallengeMethod": "S256",
        "state": state,
    } });
    let (status, handed) = sign_in(app, person, mobile, counter).await?;
    assert_eq!(status, StatusCode::OK, "{handed}");
    // The page sends the app to Node's callback, the code in its query.
    let callback = handed["mobileAuth"]["callbackUrl"]
        .as_str()
        .ok_or("callback")?;
    let code = url::Url::parse(callback)?
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or("code")?;
    Ok(json!({ "code": code, "codeVerifier": verifier, "state": state }))
}

/// The app sends no `Origin`. A browser does, and only on OneUptime's own page is it answered:
/// a page of another site gets nothing, and the code stays the app's.
async fn a_page_of_another_site_does_not_finish_the_apps_sign_in() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let refused = json!({ "error": PASSKEY_LOGIN_ERROR });
    for (counter, own) in [(1, &[][..]), (2, &[("origin", ORIGIN)][..])] {
        let exchange = handed_to_the_app(&app, (&authenticator, &account.id), counter).await?;
        for origin in ["https://example.org", "null", ""] {
            let elsewhere = [("origin", origin)];
            let (status, _, answer) = app
                .post(MOBILE_EXCHANGE, exchange.clone(), &elsewhere)
                .await?;
            let expected = (StatusCode::BAD_REQUEST, refused.clone());
            assert_eq!((status, answer), expected, "{origin}");
        }
        let (status, _, answer) = app.post(MOBILE_EXCHANGE, exchange, own).await?;
        assert_eq!(status, StatusCode::OK, "{own:?}: {answer}");
    }
    Ok(())
}

/// A sign-in the app started is the app's: the cookie says so, as Node's does, and one that says
/// otherwise signs nobody in. A hand-off that is no hand-off is refused, `null` too: it began a
/// sign-in of the browser's own.
async fn a_passkey_sign_in_is_the_apps_or_the_browsers_and_never_the_other() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let mobile = json!({ "mobileAuth": {
        "codeChallenge": challenge_keys::sha256_b64url(&"v".repeat(64)),
        "codeChallengeMethod": "S256",
        "state": "s".repeat(48),
    } });
    let mark = format!("{}=mobile.", cookie_names::PASSKEY_LOGIN);
    let unmarked = format!("{}=", cookie_names::PASSKEY_LOGIN);
    for (body, from, to, counter) in [
        (mobile, &mark, &unmarked, 1),
        (json!({}), &unmarked, &mark, 2),
    ] {
        let (challenge, cookie) = options(&app, body).await?;
        assert!(cookie.contains(from.as_str()), "{cookie}");
        assert_eq!(cookie.contains(&mark), from == &mark, "{cookie}");
        let credential = authenticator.assert(&account.id, &challenge, counter)?;
        let (status, answer) =
            sign_in_as(&app, credential, &cookie.replace(from.as_str(), to)).await?;
        let refused = json!({ "error": PASSKEY_LOGIN_ERROR });
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    }
    let (status, _, answer) = app
        .post(
            "/api/identity/passkey-login-options",
            json!({ "mobileAuth": null }),
            &[("origin", ORIGIN)],
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    Ok(())
}

/// Whoever asks has proved nothing yet, so they are not told what did not hold.
async fn a_passkey_that_does_not_hold_is_refused_without_saying_why() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let refused = json!({ "error": PASSKEY_LOGIN_ERROR });
    for (flags, another_challenge) in [(PRESENT, false), (PRESENT | VERIFIED, true)] {
        let (challenge, cookie) = options(&app, json!({})).await?;
        let signed = if another_challenge {
            options(&app, json!({})).await?.0
        } else {
            challenge
        };
        let credential = authenticator.assert_with(flags, &account.id, &signed, 1)?;
        let (status, answer) = sign_in_as(&app, credential, &cookie).await?;
        let expected = (StatusCode::BAD_REQUEST, refused.clone());
        assert_eq!((status, answer), expected, "{another_challenge}");
    }
    Ok(())
}

async fn a_blocked_person_signs_in_with_no_passkey() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 1).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // The mobile app's hand-off: a code for the app, which a person blocked
    // since cannot redeem.
    let exchange = handed_to_the_app(&app, (&authenticator, &account.id), 2).await?;

    let mut blocked = account.clone();
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    let (status, _, _) = app.post(MOBILE_EXCHANGE, exchange, &[]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = sign_in(&app, (&authenticator, &account.id), json!({}), 3).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// The app has a while to trade its code in. The code is for the passkey that its person signed in
/// with, and signs nobody in once the account has lost that one: a stranger's goes as the owner
/// first proves the address. No passkey that the owner adds makes the code good again.
async fn a_code_for_a_passkey_that_is_gone_signs_nobody_in() -> TestResult {
    let app = App::new()?;
    // As a sign-up makes it on a server that cannot send email.
    let account = app
        .store
        .create_user_with_attribution(user("key@example.com", "Key-Password-1")?, None)
        .await?;
    let authenticator = Authenticator::new()?;
    let person = (&authenticator, account.id.as_str());
    let adds_a_passkey = || {
        let passkey = authenticator.credential(&account.id);
        app.store.save_webauthn_credential(passkey)
    };
    adds_a_passkey().await?;
    let first = handed_to_the_app(&app, person, 1).await?;
    let second = handed_to_the_app(&app, person, 2).await?;

    // A new password, by a link that was emailed to the owner.
    let mut changed = account.clone();
    changed.password_hash = user("key@example.com", "Key-Password-2")?.password_hash;
    let store = &app.store;
    let is_set = store.set_password_and_end_sessions(&account, &changed, None);
    assert!(is_set.await?);
    let keys = store.list_webauthn_credentials(&account.id).await?;
    assert!(keys.is_empty(), "{keys:?}");

    let refused = json!({ "error": PASSKEY_LOGIN_ERROR });
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, first, &[]).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused.clone()));
    adds_a_passkey().await?;
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, second, &[]).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    let owners = handed_to_the_app(&app, person, 1).await?;
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, owners, &[]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// A passkey sign-in builds its person's permissions before it makes their
/// session (`refreshUserAllPermissions`); the mobile app's hand-off builds
/// none when it hands the app its code, and builds them once the app
/// redeems it, as Node's do.
async fn a_passkey_sign_in_builds_its_persons_permissions_first() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 1).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.refreshed.users(), vec![account.id.clone()]);

    let exchange = handed_to_the_app(&app, (&authenticator, &account.id), 2).await?;
    assert_eq!(app.refreshed.users(), vec![account.id.clone()]);
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, exchange, &[]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.refreshed.users(), [account.id.clone(), account.id]);
    Ok(())
}

/// A new password signs every device out, and with an address that nobody had proved it takes the
/// passkeys too. So whoever is signing in with one just then gets no session, in a browser or in
/// the app.
async fn a_passkey_sign_in_that_a_new_password_overtakes_gets_no_session() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    let person = (&authenticator, account.id.as_str());
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let exchange = handed_to_the_app(&app, person, 1).await?;

    app.store.set_passwords_before_sessions(true);
    let refused = json!({
        "error": "Your password was changed while you were signing in. Sign in again.",
    });
    let (status, answer) = sign_in(&app, person, json!({}), 2).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused.clone()));
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, exchange, &[]).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    assert!(app.store.list_user_sessions(&account.id).await?.is_empty());

    app.store.set_passwords_before_sessions(false);
    let (status, answer) = sign_in(&app, person, json!({}), 3).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// A key registered before OneUptime recorded what for (13.0.1) may be a passkey. Like Node, a
/// key signs its person in on its own whatever was recorded, once its device has checked them,
/// and no sign-in writes down what it was registered as (#17003).
async fn a_key_signs_in_on_its_own_whatever_it_was_registered_as() -> TestResult {
    let app = App::new()?;
    for (address, registered_as) in [
        ("passkey@example.com", Some(true)),
        ("older-key@example.com", None),
        ("security-key@example.com", Some(false)),
    ] {
        let mut account = user(address, "Key-Password-1")?;
        account.enable_two_factor_auth = true;
        let account = app.store.upsert_user(account).await?;
        let mut authenticator = Authenticator::new()?;
        authenticator.credential_id = URL_SAFE_NO_PAD.encode(address);
        let mut key = authenticator.credential(&account.id);
        key.is_passkey = registered_as;
        app.store.save_webauthn_credential(key.clone()).await?;

        let (challenge, cookie) = options(&app, json!({})).await?;
        let touched = authenticator.assert_with(PRESENT, &account.id, &challenge, 1)?;
        let (status, _, answer) = app
            .post(
                "/api/identity/passkey-login",
                json!({ "data": { "credential": touched } }),
                &[("origin", ORIGIN), ("cookie", cookie.as_str())],
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

        let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 2).await?;
        assert_eq!(status, StatusCode::OK, "{registered_as:?}: {answer}");
        key.counter = 2;
        assert_eq!(
            app.store.list_webauthn_credentials(&account.id).await?,
            [key.clone()]
        );

        // As the second step after the password.
        let password = json!({ "email": address, "password": "Key-Password-1" });
        let (status, _, answer) = app
            .post("/api/identity/login", json!({ "data": password }), &[])
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer["_miscData"]["webAuthnList"][0]["isPasskey"],
            json!(registered_as)
        );
        let (status, _, asked) = app
            .post(
                "/api/identity/security-key-sign-in-options",
                json!({ "data": password }),
                &[],
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{asked}");
        let challenge = asked["options"]["challenge"].as_str().ok_or("challenge")?;
        let mut second_step = password;
        second_step["credential"] = authenticator.assert(&account.id, challenge, 3)?;
        let (status, _, answer) = app
            .post(
                "/api/identity/verify-webauthn-auth",
                json!({ "data": second_step }),
                &[],
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        key.counter = 3;
        assert_eq!(
            app.store.list_webauthn_credentials(&account.id).await?,
            [key]
        );
    }
    Ok(())
}

/// Until #17003, using a key wrote "a security key" over one that said nothing. Nobody could say
/// what a key is before the day the column came: those say nothing again.
#[tokio::test]
async fn a_key_from_before_its_purpose_was_recorded_says_nothing_again() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let person = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "slug", "email")
           VALUES ($1, 1, 'somebody', 'somebody@example.com')"#,
    )
    .bind(person)
    .execute(&pool)
    .await?;
    let keys = [
        ("2026-08-01", Some(false), None),
        ("2026-08-02", None, None),
        ("2026-08-03", Some(true), Some(true)),
        ("2026-09-11 11:00+00", Some(false), None),
        ("2026-09-11 12:00+00", Some(false), Some(false)),
        ("2026-09-12", Some(true), Some(true)),
    ];
    for (registered_at, was, _) in keys {
        sqlx::query(
            r#"INSERT INTO "UserWebAuthn" ("version", "userId", "name", "credentialId", "publicKey", "counter", "isVerified", "isPasskey", "createdAt")
               VALUES (1, $1, $2, $2, 'a-key', '1', true, $3, $2::text::timestamptz)"#,
        )
        .bind(person)
        .bind(registered_at)
        .bind(was)
        .execute(&pool)
        .await?;
    }
    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809355100000-OlderWebAuthnKeysSayNothingOfTheirPurpose.sql"
    );
    for _ in 0..2 {
        sqlx::raw_sql(migration).execute(&pool).await?;
        let now: Vec<(String, Option<bool>)> =
            sqlx::query_as(r#"SELECT "name", "isPasskey" FROM "UserWebAuthn" ORDER BY "name""#)
                .fetch_all(&pool)
                .await?;
        let expected = keys.map(|(registered_at, _, is)| (registered_at.to_string(), is));
        assert_eq!(now, expected);
    }
    Ok(())
}

/// Node signs in with a passkey only an account whose address is verified:
/// one unverified is refused, on the page and in the mobile app alike.
async fn a_person_whose_address_is_unverified_signs_in_with_no_passkey() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("unproved@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let exchange = handed_to_the_app(&app, (&authenticator, &account.id), 1).await?;

    let mut unverified = account.clone();
    unverified.is_email_verified = false;
    app.store.upsert_user(unverified).await?;
    let refused = json!({ "error": PASSKEY_LOGIN_ERROR });
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, exchange, &[]).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused.clone()));
    let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 2).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    Ok(())
}

/// `SsoRequiredSignIn`: a passkey is not single sign-on, so while the server
/// requires SSO only a master admin signs in with one - on the page, and in
/// the mobile app with a code it was handed before SSO was turned on.
async fn while_sso_is_required_only_a_master_admin_signs_in_with_a_passkey() -> TestResult {
    let app = App::new()?;
    let account = app
        .store
        .upsert_user(user("key@example.com", "Key-Password-1")?)
        .await?;
    let authenticator = Authenticator::new()?;
    app.store
        .save_webauthn_credential(authenticator.credential(&account.id))
        .await?;
    let exchange = handed_to_the_app(&app, (&authenticator, &account.id), 1).await?;

    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    let refused = json!({
        "error": "This server requires single sign-on (SSO). Sign in with SSO instead.",
    });
    let (status, _, answer) = app.post(MOBILE_EXCHANGE, exchange, &[]).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused.clone()));
    let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 2).await?;
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));

    let mut admin = account.clone();
    admin.is_master_admin = true;
    app.store.upsert_user(admin).await?;
    let (status, answer) = sign_in(&app, (&authenticator, &account.id), json!({}), 3).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// A store with no room for anything new.
#[derive(Debug)]
struct FullStore;

#[async_trait]
impl ChallengeStore for FullStore {
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), AuthError> {
        Ok(())
    }
    async fn set_nx(&self, _key: &str, _value: String, _ttl: Duration) -> Result<bool, AuthError> {
        Ok(false)
    }
    async fn get(&self, _key: &str) -> Result<Option<String>, AuthError> {
        Ok(None)
    }
    async fn take(&self, _key: &str) -> Result<Option<String>, AuthError> {
        Ok(None)
    }
    async fn take_if_json_matches(
        &self,
        _key: &str,
        _expected: &[(&str, &str)],
    ) -> Result<Option<String>, AuthError> {
        Ok(None)
    }
    async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
        Ok(false)
    }
}

async fn the_mobile_hand_off_refuses_what_it_cannot_keep_or_read() -> TestResult {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, HOST)?;
    let context = MobilePasskeyContext {
        code_challenge: "c".repeat(43),
        code_challenge_method: "S256".to_string(),
        state: "s".repeat(43),
        server_origin: rp.origin.clone(),
    };
    // Only over https, for this server, into a store with room for it.
    let http = RelyingPartyConfig::from_host(HttpProtocol::Http, HOST)?;
    let store = InMemoryChallengeStore::new();
    let create = MobilePasskeyLogin::create_authorization_code;
    let signed_in = ("u", "the-passkey");
    assert!(create(&store, signed_in, &context, &http).await.is_err());
    assert!(create(&FullStore, signed_in, &context, &rp).await.is_err());
    let (_, callback) = create(&store, signed_in, &context, &rp).await?;
    assert!(callback.starts_with("oneuptime://passkey?code="));

    // A code redeemed: over https only, matching its record, which must
    // name a person by id and the passkey they signed in with.
    let exchange = MobilePasskeyLogin::exchange_authorization_code;
    let (code_verifier, state) = ("v".repeat(43), "s".repeat(43));
    let request = |byte: u8| MobilePasskeyExchangeRequest {
        code: URL_SAFE_NO_PAD.encode([byte; 32]),
        code_verifier: code_verifier.clone(),
        state: state.clone(),
    };
    for (byte, names) in [
        (1u8, json!({ "passkeyId": "the-passkey" })),
        (
            2,
            json!({ "userId": "not-an-id", "passkeyId": "the-passkey" }),
        ),
        (3, json!({ "userId": PERSON, "passkeyId": "the-passkey" })),
        (4, json!({ "userId": PERSON })),
    ] {
        let mut record = json!({
            "codeChallenge": challenge_keys::sha256_b64url(&code_verifier),
            "codeChallengeMethod": "S256",
            "state": state,
            "serverOrigin": rp.origin,
        });
        if let (Value::Object(names), Some(fields)) = (names, record.as_object_mut()) {
            fields.extend(names);
        }
        let key = challenge_keys::mobile_passkey_code(&request(byte).code);
        store
            .set(&key, record.to_string(), Duration::from_secs(60))
            .await?;
    }
    assert!(exchange(&store, &request(3), &http).await.is_err());
    assert!(exchange(&store, &request(9), &rp).await.is_err());
    assert!(exchange(&store, &request(1), &rp).await.is_err());
    assert!(exchange(&store, &request(2), &rp).await.is_err());
    assert!(exchange(&store, &request(4), &rp).await.is_err());
    let (user_id, passkey_id) = exchange(&store, &request(3), &rp).await?;
    assert_eq!(
        (user_id.as_str(), passkey_id.as_str()),
        (PERSON, "the-passkey")
    );
    Ok(())
}

#[test]
fn cose_keys_that_cannot_be_read_are_refused() {
    let mut too_large = vec![0xa1, 0x01, 0x1b];
    too_large.extend([0xff; 8]);
    let mut too_small = vec![0xa1, 0x01, 0x3b];
    too_small.extend([0xff; 8]);
    for key in [vec![0xa1, 0x01, 0x02], too_large, too_small] {
        assert!(matches!(
            parse_cose_public_key(&key),
            Err(AuthError::BadData(_))
        ));
    }
}

async fn options_name_each_keys_transports() -> TestResult {
    let rp = RelyingPartyConfig::from_host(HttpProtocol::Https, HOST)?;
    let store = InMemoryChallengeStore::new();
    let key = Authenticator::new()?.credential("user-1");
    let mut bare = key.clone();
    bare.credential_id = "bare".to_string();
    bare.transports = vec![];
    let keys = [key, bare];
    let (registration, _) =
        generate_registration_options(&store, &rp, "user-1", "a@example.com", "A", true, &keys)
            .await?;
    let (authentication, _) =
        generate_security_key_authentication_options(&store, &rp, "user-1", &keys).await?;
    for options in [registration, authentication] {
        assert!(options.to_string().contains(r#""transports":["internal"]"#));
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_blocked_person_signs_in_with_no_passkey,
    a_code_for_a_passkey_that_is_gone_signs_nobody_in,
    a_key_signs_in_on_its_own_whatever_it_was_registered_as,
    a_page_of_another_site_does_not_finish_the_apps_sign_in,
    a_passkey_sign_in_is_the_apps_or_the_browsers_and_never_the_other,
    a_passkey_that_does_not_hold_is_refused_without_saying_why,
    a_passkey_sign_in_builds_its_persons_permissions_first,
    a_passkey_sign_in_that_a_new_password_overtakes_gets_no_session,
    a_person_whose_address_is_unverified_signs_in_with_no_passkey,
    while_sso_is_required_only_a_master_admin_signs_in_with_a_passkey,
    the_mobile_hand_off_refuses_what_it_cannot_keep_or_read,
    options_name_each_keys_transports,
);

const TTL: Duration = Duration::from_secs(30);
const CHALLENGE: &str = r#"{"challenge":"abc","userId":"u1"}"#;
const MATCHING: [(&str, &str); 1] = [("challenge", "abc")];

/// What a Node server does with the challenge, in one step of its own.
#[derive(Debug, Clone)]
enum NodeStep {
    /// Its `GET`+`DEL` script (`consumeChallenge`).
    Take,
    /// `deleteKeyIfValue`.
    DeleteIfValue(String),
    /// `SET NX`.
    SetIfAbsent(String),
}

/// A cache a Node server shares, which acts on the same key the moment this
/// server reads it - or, when this server reads nothing apart from its own
/// step, right after that step.
#[derive(Debug)]
struct SharedWithNode {
    cache: LocalCacheBackend,
    key: String,
    step: Mutex<Option<NodeStep>>,
    node_won: Mutex<Option<bool>>,
}

impl SharedWithNode {
    fn new(key: &str, step: NodeStep) -> Arc<Self> {
        Arc::new(Self {
            cache: LocalCacheBackend::new(100),
            key: key.to_string(),
            step: Mutex::new(Some(step)),
            node_won: Mutex::new(None),
        })
    }

    /// The Node server's step, once.
    async fn node_acts(&self) -> Result<(), CacheError> {
        let Some(step) = self.step.lock().take() else {
            return Ok(());
        };
        let won = match step {
            NodeStep::Take => self.cache.take(&self.key).await?.is_some(),
            NodeStep::DeleteIfValue(held) => self.cache.delete_if_value(&self.key, &held).await?,
            NodeStep::SetIfAbsent(value) => self.cache.set_if_absent(&self.key, value, TTL).await?,
        };
        *self.node_won.lock() = Some(won);
        Ok(())
    }

    /// Whether the Node server's step did what it asked, once it has acted.
    async fn node_won(&self) -> Result<bool, CacheError> {
        self.node_acts().await?;
        Ok(self.node_won.lock().unwrap_or_default())
    }
}

#[async_trait]
impl CacheBackend for SharedWithNode {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let read = self.cache.get(key).await?;
        self.node_acts().await?;
        Ok(read)
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.cache.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(key).await
    }
}

#[async_trait]
impl AtomicCacheBackend for SharedWithNode {
    async fn set_if_absent(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<bool, CacheError> {
        self.cache.set_if_absent(key, value, ttl).await
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.cache.take(key).await
    }

    async fn delete_if_value(&self, key: &str, expected: &str) -> Result<bool, CacheError> {
        self.cache.delete_if_value(key, expected).await
    }
}

/// A challenge one server takes while a Node server takes it too: one of the
/// two gets it, however the steps fall.
#[tokio::test]
async fn a_challenge_answered_on_two_servers_at_once_goes_to_one() -> TestResult {
    let shared = SharedWithNode::new("take", NodeStep::Take);
    shared.cache.set("take", CHALLENGE.to_string(), TTL).await?;
    let store = CacheChallengeStore::new(Arc::clone(&shared));
    let ours = store.take("take").await?.is_some();
    assert_eq!(usize::from(ours) + usize::from(shared.node_won().await?), 1);

    // The JSON-matching take reads first: Node's take lands right then.
    let shared = SharedWithNode::new("matching", NodeStep::Take);
    shared
        .cache
        .set("matching", CHALLENGE.to_string(), TTL)
        .await?;
    let store = CacheChallengeStore::new(Arc::clone(&shared));
    let ours = store.take_if_json_matches("matching", &MATCHING).await?;
    assert_eq!(ours, None);
    assert!(shared.node_won().await?);

    let shared = SharedWithNode::new("fence", NodeStep::DeleteIfValue("1:ours".to_string()));
    shared.cache.set("fence", "1:ours".to_string(), TTL).await?;
    let store = CacheChallengeStore::new(Arc::clone(&shared));
    let ours = store.take_if_equals("fence", "1:ours").await?;
    assert_eq!(usize::from(ours) + usize::from(shared.node_won().await?), 1);

    let shared = SharedWithNode::new("claim", NodeStep::SetIfAbsent("node".to_string()));
    let store = CacheChallengeStore::new(Arc::clone(&shared));
    let ours = store.set_nx("claim", "rust".to_string(), TTL).await?;
    assert_eq!(usize::from(ours) + usize::from(shared.node_won().await?), 1);
    assert_eq!(shared.cache.get("claim").await?.as_deref(), Some("rust"));
    Ok(())
}

/// Of this server's takes of one challenge at once, one gets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_takes_at_once_one_gets_the_challenge() -> TestResult {
    let store = Arc::new(CacheChallengeStore::new(Arc::new(LocalCacheBackend::new(
        1_000,
    ))));
    for round in 0..50 {
        let key = format!("race-{round}");
        store.set(&key, CHALLENGE.to_string(), TTL).await?;
        let takers: Vec<_> = (0..8)
            .map(|taker| {
                let (store, key) = (Arc::clone(&store), key.clone());
                tokio::spawn(async move {
                    match taker % 2 {
                        0 => store.take(&key).await,
                        _ => store.take_if_json_matches(&key, &MATCHING).await,
                    }
                })
            })
            .collect();
        let mut taken = 0;
        for taker in takers {
            taken += usize::from(timeout(Duration::from_secs(10), taker).await???.is_some());
        }
        assert_eq!(taken, 1, "round {round}");
    }
    Ok(())
}

/// The Valkey to test against, from `OU_TEST_VALKEY_URL`, or `None` (after
/// saying so) when there is none, unless `OU_TEST_REQUIRE_SERVICES=1`.
fn valkey_url() -> Result<Option<String>, Box<dyn std::error::Error>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => {
            Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into())
        }
        _ => {
            println!("skipped: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            Ok(None)
        }
    }
}

/// Over a real Valkey: this server's takes, and a Node server's `GET`+`DEL`
/// script on a connection of its own, at once. Each round's key is taken by
/// one of them, so none is left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn over_valkey_a_challenge_answered_at_once_goes_to_one() -> TestResult {
    let Some(url) = valkey_url()? else {
        return Ok(());
    };
    let ours = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let node = ValkeyCacheBackend::connect(&url).await?;
    let store = CacheChallengeStore::new(Arc::clone(&ours));
    let prefix = format!("ou-auth-test:{}:", Uuid::new_v4());
    for round in 0..50 {
        let key = format!("{prefix}{round}");
        ours.set(&key, CHALLENGE.to_string(), TTL).await?;
        let mine = async {
            match round % 2 {
                0 => store.take(&key).await,
                _ => store.take_if_json_matches(&key, &MATCHING).await,
            }
        };
        let (mine, theirs) = timeout(Duration::from_secs(10), async {
            tokio::join!(mine, node.take(&key))
        })
        .await?;
        let taken = usize::from(mine?.is_some()) + usize::from(theirs?.is_some());
        assert_eq!(taken, 1, "round {round}");
    }
    Ok(())
}
